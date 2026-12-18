# Melvor Idle 2 Formula Calibration Specification

> **Calibrated Against:** `GamesByMalcs.Melvor2.dll` (Godot 4.8.0 / .NET 8, Melvor Idle 2 `v0.11.9` `alpha.5`, `SaveVersion.Alpha0_11_9 = 34`)  
> **Inspection Tool:** `tools/inspect-dll` (strictly read-only `ICSharpCode.Decompiler` audit)  
> **Rule:** Every formula, clamp, rounding mode, tick rule, Tier-1 exclusion, and `.sav` binary layout below is extracted directly from `GamesByMalcs.Melvor2.dll` and verified against `MelvorBase.json`. Zero guessed Melvor Idle 1 mechanics.

---

## 1. Core Simulation Tick, PRNG & Interval Floors

### 1.1 Tick Rate & `TickTimer`
- **Source:** `GamesByMalcs.Melvor2.Core.Constants`, `GamesByMalcs.Melvor2.Core.TickTimer.TickTimer`, `GamesByMalcs.Melvor2.Main.RunOfflineTicks`
- Godot default `Engine.PhysicsTicksPerSecond = 60` (`physics_ticks_per_second` is not overridden in `project.binary`):
  - `TicksPerSecond = 60`
  - `TickInterval = 1000.0 / 60.0 ≈ 16.6666666667 ms`
- **Interval quantization:**
  - `MSToTicks(interval_ms) = (int)Math.Round(interval_ms / TickInterval)` (C# banker's rounding: `MidpointRounding.ToEven`).
  - `TicksToMS(ticks) = ticks * TickInterval`.
  - `TickTimer.WaitTime` setter enforces `interval_ms >= TickInterval` (`WaitTicks >= 1`).
- **Explicit hard interval floors in stat computers:**
  - **Combat `AttackInterval`:** `Math.Max(Math.Floor(baseAttackInterval * (1.0 + PercentAttackInterval) + FlatAttackInterval), 250.0)` (**250 ms**).
  - **Combat `SpawnInterval`:** `Math.Max((int)(3000.0 * (1.0 + PercentSpawnInterval) + FlatSpawnInterval), 250)` (**250 ms**, base `3000 ms`).
  - **Non-combat skill intervals:** No 250 ms clamp inside `*ActionStats`; the minimum valid `TickTimer` duration is 1 tick (`TickInterval ≈ 16.67 ms`; simulators should guard `max(interval_ms, TickInterval)` so pathological negative modifiers never violate `WaitTicks >= 1`).

### 1.2 PRNG (`Xoshiro256StarStarRandom`)
- **Source:** `GamesByMalcs.Melvor2.Random.Xoshiro256StarStarRandom`
- `NextDouble() = (NextUInt64() >> 11) * 2^-53` in `[0.0, 1.0)`.
- `NextDouble(min, max) = min + (max - min) * NextDouble()`.
- `RollChance(double chance)`:
  - If `chance <= 0.0` -> `false`.
  - If `chance >= 1.0` -> `true`.
  - Otherwise `NextDouble() <= chance` (note `<=` inclusive).

---

## 2. Global & Component Modifier System

- **Source:** `GamesByMalcs.Melvor2.Modifiers.{ModifierSystem, ModifierTable, ModifierQuery, ModifierEntry, ModifierContext}`, `GamesByMalcs.Melvor2.Stats.{ModifiableStat, ComponentStats, StatGroups}`

### 2.1 Global StatGroups (7 constants in `StatGroups`; 5 described in `MelvorBase.json`)
1. `GlobalFlatXpGained`
2. `GlobalPercentXpGained`
3. `GlobalFlatActionInterval`
4. `GlobalPercentActionInterval`
5. `GlobalFlatAutoEatThreshold`
6. `GlobalFlatAutoEatLimit`
7. `GlobalFlatAutoEatEfficiency`

### 2.2 Stacking & Matching Rules
- Every active modifier entry computes:
  ```text
  entry.Value = (Condition == null || Condition.IsMet)
      ? BaseValue.Value * sourceMultiplier * (Scaling?.Factor ?? 1.0)
      : 0.0
  ```
- Every `ModifierQuery` builds a combined context `QueryContext = LocalContext ∪ FromContext` (set union of typed context objects such as Component, Recipe, Category, Item, Currency, CombatStyle, AttackStance, Element, DamageType, RuntimeObject).
- A query attaches `ModifiableStatTables[stat]` PLUS every `StatGroupTables[group]` listed in `stat.StatGroups`.
- An entry matches the query iff `entry.Context.Objects ⊆ QueryContext.Objects` (subset match; an empty context matches everything in that table).
- **Aggregation:** All matching Global and Component entries are summed **purely additively** into `query.Total` (`f64`):
  ```text
  query.Total = Σ matching entry.Value
  ```
- **Flat vs. Percent combination order is per-stat-computer** (critical — Melvor Idle 2 is NOT uniform across skills!):
  - **Group A — Flat BEFORE Percent:** `(base + flat) * (1.0 + percent)`
    - `ExperienceStats.XpToAdd`
    - `CharacterStats.CombatStatStats` (`ModifiedStatTotal`)
    - `CharacterStats.PowerRating`, `ProtectionRating`
    - `ArtisanActionStats.Products`, `CookingActionStats.Products`, `HerbloreActionStats.Products`, `HuntingActionStats.{Products, SurveyingProducts}`, `AgilityActionStats.ObstacleRewards`, `FarmingActionStats.{Product, AutomationItemCost, AutomationCurrencyCost}`, `GrainMillStats.Product`, `RanchingActionStats.{Eats, Products}`
    - `WoodcuttingActionStats.{MaxHealth, Interval}`, `MiningActionStats.Interval`, `FishingActionStats.Interval`, `FiremakingActionStats.Interval`, `HuntingActionStats.{TrackingInterval, TrappingInterval, SurveyInterval}`, `AgilityActionStats.Interval`, `ThievingActionStats.{Interval, StunInterval, CurrencyReward, Stealth, Perception}`, `AstrologyActionStats.{Interval, Knowledge}`, `FarmingActionStats.{Interval, RegrowInterval}`, `GrainMillStats.Interval`, `RanchingActionStats.{Interval, BaseVariantInterval, ProductInterval, MaintenanceInterval, FoodConsumptionInterval}`
    - `MiningActionStats.OnHitItemChances`, `FishingActionStats.FishChance`, `AgilityActionStats.ObstacleRewards` (chance)
    - `TargetCharacterStats.Resistance` (`(baseRes + flatRes) * (1 + percentRes)`)
  - **Group B — Percent BEFORE Flat:** `base * (1.0 + percent) + flat`
    - `ArtisanActionStats.Interval`, `CookingActionStats.Interval`, `HerbloreActionStats.{PreparingInterval, HeatingInterval, StirringInterval, BottlingInterval}`
    - `CombatFoodStats.Healing`
    - `CharacterStats.{MaxHit, AccuracyRating, EvasionRating, AttackInterval, MaxHitpoints, DarknessPenalty}`
    - `CombatActionStats.SpawnInterval`
    - `FiremakingActionStats.CurrencyReward`
    - `AstrologyActionStats.AstrologyEventStats.Chance`
    - `SlayerTasksStats.RewardCurrency`
    - `PrayerStats.Cost`
  - **Group C — Additive-Base-Scaled Chance:** `Clamp(base + flat + base * increased, 0.0, 1.0)`
    - `FishingActionStats.SpecialProductChances`
    - `FiremakingActionStats.ProductChances`
    - `HuntingActionStats.{TrackingSuccessChance, TrappingSuccessChance, RareSpeciesChance}`

### 2.3 Rounding & Truncation Convention
- C# `(int)` / `(long)` casts truncate toward zero; `Math.Floor` / `Math.Ceiling` / `Math.Round` (banker's rounding `ToEven`) are noted explicitly on each formula below.

---

## 3. Experience Curves

### 3.1 Standard Skill XP Curve (`StandardExperienceTable.Default`)
- **Source:** `GamesByMalcs.Melvor2.Components.Experience.StandardExperienceTable`, `BaseExperience`, `ExperienceComponent`
- Parameters: `Scaling = 0.25`, `ExponentScaling = 300.0`, `Base = Math.Pow(2.0, 1.0 / 7.0)`.
- Default `ExperienceComponent` cap: `LevelCap = 99` (table supports arbitrary levels up to and beyond `120`; `BaseExperience` clamps `Level = min(Table.GetLevelFromXp(Xp), LevelCap)`).
- **Exact recurrence (note `(2^(1/7))^i` IEEE-754 evaluation!):**
  ```text
  XP(1) = 0
  XpSum = 0
  for i in 1 ..< level:
      XpSum += floor(i + 300.0 * Base.powi(i))
      XP(i + 1) = floor(0.25 * XpSum)
  ```
- **Exact verified checkpoints (levels 1–120):**

| Level | Exact XP (`StandardExperienceTable.Default`) |
|---:|---:|
| 1 | 0 |
| 2 | 83 |
| 10 | 1,154 |
| 20 | 4,470 |
| 40 | 37,222 |
| 50 | 101,331 |
| 60 | 273,740 |
| 70 | 737,625 |
| 80 | 1,986,065 |
| 90 | 5,346,329 |
| 99 | 13,034,427 |
| 100 | 14,391,157 |
| 110 | 38,737,657 |
| 120 | 104,273,162 |

- **XP Modification (`ExperienceStats.ModifyBaseXP`):**
  ```text
  XpToAdd = (BaseXp + FlatXPGained) * (1.0 + PercentXPGained)
  ```
  (`FlatXPGained` attaches `GlobalFlatXpGained`; `PercentXPGained` attaches `GlobalPercentXpGained`; supports `FromContext`.)

### 3.2 Hunting Journal XP Curve (`HuntingAnimalExperienceTable`)
- **Source:** `GamesByMalcs.Melvor2.Entities.Hunting.HuntingAnimalExperienceTable`, `HuntingAnimalJournalEntry` (`_levelCap = 25`, or `1` if `!animal.LogToJournal`).
- Formula (`level <= 1 -> 0`):
  ```text
  XP(level) = floor((1.0 / 12.0) * (level^2 - level + 100.0 * ((2^(level / 3.5) - 2^(1/7)) / (2^(1/7) - 1.0))))
  ```
- Checkpoints: `L1 = 0`, `L2 = 30`, `L5 = 128`, `L10 = 499`, `L15 = 1,490`, `L20 = 4,146`, `L25 = 11,275`.

### 3.3 Agility Technique XP Curve (`AgilityTechniqueExperienceTable`)
- **Source:** `GamesByMalcs.Melvor2.Components.Experience.AgilityTechniqueExperienceTable`, `ActiveAgilityTechnique` (`levelCap = technique.LevelCap`).
- Formula (`level < 1 -> 0`):
  ```text
  c = 1.0 / 3.25   // 0.3076923076923077
  XP(level) = floor((1.0 / 6.0) * (level^2 - level + 600.0 * ((2^(level / 3.25) - 2^c) / (2^c - 1.0))))
  ```
- Checkpoints: `L1 = 0`, `L2 = 124`, `L5 = 704`, `L10 = 3,043`, `L20 = 29,493`, `L30 = 252,356`, `L40 = 2,132,329`, `L50 = 17,994,955`.

---

## 4. Shared Auto-Eat & Food Mechanics

- **Source:** `GamesByMalcs.Melvor2.Components.CombatFood.{FoodComponent, CombatFoodComponent, CombatFoodStats}`, `GamesByMalcs.Melvor2.Components.Characters.CharacterHealth`, `GamesByMalcs.Melvor2.Entities.Combat.CombatEntity`
- **Shared Health Pool:** `Combat.Player.GlobalHealth` is injected into `AgilityEntity` and `ThievingEntity` (`Game.RegisterEntities`), so Combat, Thieving fail damage, and Agility obstacle/trap damage ALL mutate the exact same `CharacterHealth` instance and trigger the exact same `FoodComponent.AutoEat()` handler!

### 4.1 Base Constants & Stat Formulas
- `BaseAutoEatThreshold = 0.25` (25%)
- `BaseAutoEatLimit = 1.0` (100%)
- `BaseAutoEatEfficiency = 1.0` (100%)
  - Note: Shop upgrades `AutoEat2` and `AutoEat3` each add `+0.05` `GlobalFlatAutoEatThreshold` and `+0.05` `GlobalFlatAutoEatEfficiency` (bringing efficiency above 100% if efficiency modifiers exceed 0!).
- **Stat Computers (`CombatFoodStats`):**
  ```text
  Healing           = max((int)(Food.BaseHealing * (1.0 + PercentHealing) + FlatHealing), 1)
  AutoEatThreshold  = clamp(0.25 + FlatAutoEatThreshold, 0.0, 1.0)     // includes GlobalFlatAutoEatThreshold
  AutoEatLimit      = clamp(1.00 + FlatAutoEatLimit, 0.0, 1.0)         // includes GlobalFlatAutoEatLimit
  AutoEatEfficiency = max(1.00 + FlatAutoEatEfficiency, 0.01)          // includes GlobalFlatAutoEatEfficiency
  AutoEatHealing    = max((int)(Healing * AutoEatEfficiency), 1)
  ```

### 4.2 Exact Trigger Timing & Execution Order (`FoodComponent`)
1. `CharacterHealth.Damage(...)` clamps `actual = min(damage.Modified, Current)` and sets `Current -= actual`.
2. `Health.SelfCurrentChanged` fires synchronously inside `Current`'s setter **before** `Health.Damaged`.
3. `FoodComponent.HealthSelfCurrentChangedHandler`:
   - Triggers `AutoEat()` iff `e.NewValue < e.OldValue && e.NewValue != 0`.
   - **Lethal one-shot rule:** If a single damage instance reduces `Health.Current` to `0`, `e.NewValue == 0` so Auto-Eat **DOES NOT FIRE** and the player dies (`IsDying = true`). Safe survival requires `enemyOrTrapMaxHit < floor/round threshold`, specifically surviving at `Health.Current > 0` after any hit from `ceil(AutoEatThreshold * MaxHP) + 1` (or from whatever HP remains after the previous Auto-Eat up to `AutoEatLimit * MaxHP`).
4. Inside `AutoEat()`:
   ```text
   thresholdHp = Math.Round(AutoEatThreshold * Health.Max)   // banker's rounding ToEven
   if (double)Health.Current > thresholdHp:
       return  // no eat
   avail = Inventory.GetQuantity(SelectedFood.Item)
   if avail <= 0:
       return  // out of food
   neededHp = AutoEatLimit * Health.Max - Health.Current
   qty = (int)max(1.0, floor(neededHp / AutoEatHealing))
   qty = min(qty, avail)
   Health.Heal(qty * AutoEatHealing, HealthChangeCause.AutoEat)
   if !RNG.RollChance(FoodPreservationChance):
       Inventory.RemoveQuantity(SelectedFood.Item, qty)      // single preservation roll for entire batch!
   ```
- **Turn interruption difference:** Manual eating (`isAutoEat == false`) interrupts the player's combat turn (`Player.InteruptTurn()`), whereas **Auto-Eat (`isAutoEat == true`) does NOT interrupt the player's attack turn**.
- **Food passive bonuses:** While `SelectedFood` has `Bonuses != null` and `Inventory.GetQuantity(SelectedFood.Item) > 0`, its modifiers are active; they are automatically removed if quantity hits `0`.

---

## 5. Gathering & Artisan Skill Mechanics

### 5.1 Multi-Step Artisan Skills (Smithing, Fletching, Crafting, Runecrafting, Beastcrafting)
- **Source:** `GamesByMalcs.Melvor2.Components.ArtisanAction.{ArtisanActionStats, ArtisanActionComponent}`
- **Stats:**
  ```text
  Interval     = floor(recipe.BaseInterval * (1.0 + PercentInterval) + FlatInterval)  // Global*ActionInterval
  Steps        = (int)max(1.0, recipe.Steps + FlatSteps)
  ItemCost[i]  = max(1, (int)(baseQty * (1.0 + PercentIngredientCost)))
  CurrCost[i]  = max(1, (long)(baseQty * (1.0 + PercentIngredientCost)))
  Product[i]   = max(1, (int)((baseQty + FlatProductQuantity) * (1.0 + PercentProductQuantity)))
  ```
- **Step Execution (`ActionTimerFiredHandler`):**
  - Each recipe has a `RecipeHealth` initialized to `Steps`.
  - Every `Interval` ms: verifies `recipeCosts` are affordable (stops if not).
  - Step progress: `dmg = 1`; if `health.Current > 1 && RNG.RollChance(SkipStepChance)`, `dmg = 2`. Applies `health.Damage(dmg)`.
  - When `health.IsDead` (`health.Current == 0`): resets `health` to `Steps`, rolls `PreservationChance` (consumes `ItemCost`/`CurrencyCost` if NOT preserved), then for each product in `Products` (ordered by `Chance` asc): rolls `NextDouble(0, 1) <= product.Chance`, rolls `DoublingChance` (`*2`), grants item, and grants `ExperienceStats.XpToAdd`.
  - Alternative reward modes (`SacrificialAnvilRewardMode`, `AstralOfferingsRewardMode`) replace standard product/XP rewards when enabled.

### 5.2 Woodcutting
- **Source:** `GamesByMalcs.Melvor2.Entities.Woodcutting.{WoodcuttingActionStats, WoodcuttingActionComponent}`
- **Stats:**
  ```text
  Interval        = floor((recipe.BaseInterval + FlatInterval) * (1.0 + PercentInterval))
  MaxHealth       = (int)ceil((recipe.BaseMaxHealth + FlatMaxHealth) * (1.0 + PercentMaxHealth))
  ProductQuantity = recipe.Product.Quantity + (int)FlatProductQuantity
  ```
- **Per-Hit Execution:**
  - Rolls `OnHitItemChances` (doubled if `DoublingChance` procs).
  - Damage to tree `Health` (starts at `MaxHealth`):
    - Default `dmg = 1`.
    - If `Health.Current > 1`:
      1. Roll `InstantCutChance` -> `dmg = Health.Current` (tree felled immediately).
      2. Else: roll `WeakSpotChance` -> `dmg = 3 + (int)(0.1 * MaxHealth)`; then roll `DoubleDamageChance` -> `dmg *= 2`.
  - Applies `Health.Damage(dmg)` and rolls `OvergrowthEffects` (`ApplicationChance`).
  - When `Health.IsDead`: rolls `OnCutItemChances`, grants `ProductQuantity * (DoublingChance ? 2 : 1)` of `recipe.Product`, grants `Experience`, resets `Health` to `MaxHealth`.

### 5.3 Mining
- **Source:** `GamesByMalcs.Melvor2.Entities.Mining.{MiningActionStats, MiningActionComponent}`
- **Stats:**
  ```text
  Interval            = floor((recipe.BaseInterval + FlatInterval) * (1.0 + PercentInterval))
  ProductQuantity     = recipe.Product.Quantity + (int)FlatProductQuantity
  MinimumProspecting  = FlatMinimumProspecting
  RockBreakChance     = clamp(recipe.BaseProductChance * (1.0 + PercentIncreaseRockBreakChance), 0.0, 1.0)
  OnHitItemChance[i]  = (baseChance + FlatOnHitItemChance) * (1.0 + PercentOnHitItemChance)
  ```
- **Per-Hit Execution (Prospecting / Pity-Progress + Shatter):**
  1. Rolls `OnHitItemChances` (each doubled on `DoublingChance`), `StoneItemChance` (each stone item, 1 or 2 via `DoublingChance`), and `EssenceItemChance` (each essence item, 1 or 2 via `DoublingChance`).
  2. Rock break check:
     - Rolls `RNG.RollChance(RockBreakChance)` -> if true, rock breaks (`wasEarly = true`) and `CurrentRock.Progress = MinimumProspecting`.
     - Else: `CurrentRock.Progress += RockBreakChance`; if `Progress >= 0.9999`, rock breaks and `Progress = MinimumProspecting`.
  3. On rock break:
     - `qty = ProductQuantity`
     - If `RollChance(AdditionalProductQuantityChance)`: `qty += 1`
     - If `RollChance(DoublingChance)`: `qty *= 2`
     - `xpMult = 1.0`; if `RollChance(ShatterChance)`: `qty *= 3`, `xpMult = 2.0` (`ShatterProductMultiplier = 3`, `ShatterExperienceMultiplier = 2.0`).
     - Grants `qty` of `recipe.Product` and `Experience * xpMult`.
     - If `recipe.BarItem != null && RollChance(BarItemChance)`: grants `1` (or `2` on `DoublingChance`) of `BarItem`.

### 5.4 Fishing
- **Source:** `GamesByMalcs.Melvor2.Entities.Fishing.{FishingActionStats, FishingActionComponent, FishingBaitComponent}`
- **Stats:**
  ```text
  MinInterval = floor((recipe.BaseMinInterval + FlatMinInterval) * (1.0 + PercentMinInterval))
  MaxInterval = floor((recipe.BaseMaxInterval + FlatMaxInterval) * (1.0 + PercentMaxInterval))
  if MaxInterval < MinInterval: MaxInterval = MinInterval
  // Each action rolls uniform interval in [MinInterval, MaxInterval)
  FishChance  = clamp((recipe.FishChance + FlatFishChance) * (1.0 + IncreasedFishChance), 0.0, 1.0)
  JunkChance  = clamp(1.0 - FishChance, 0.0, 1.0)
  SpecialChance[i] = clamp(base.Chance + FlatSpecialProductChance + base.Chance * IncreasedSpecialProductChance, 0.0, 1.0)
  SpecialQty[i]    = base.Quantity + (int)FlatSpecialProductQuantity
  ```
- **Per-Catch Execution:**
  1. Priority product check (if active).
  2. Otherwise: fails fish roll iff `!RollChance(FishChance) && !RollChance(JunkRerollChance)` -> yields `JunkItem` (qty `1`, `+1` if `DoublingChance`; if `JunkToGP > 0`, converts to `(uint)(sellQty * qty * JunkToGP)` currency instead of item).
  3. On fish catch: rolls weighted `recipe.RandomProducts`, quantity `NextInclusiveInt32(minQty, maxQty)`, `*2` if `DoublingChance`.
  4. Special items (ordered by `Chance` asc): `RollForSpecialItem` iterates and checks `NextDouble(0,1) <= chance` (doubled on `DoublingChance`). If first pass drops a special item AND `RollChance(SecondSpecialItemChance)`, runs a second pass.
  5. Always awards `Experience` per catch (even on junk).

### 5.5 Cooking
- **Source:** `GamesByMalcs.Melvor2.Entities.Cooking.{CookingActionStats, CookingActionComponent}`
- **Stats:**
  ```text
  Interval      = floor(recipe.BaseInterval * (1.0 + PercentInterval) + FlatInterval)
  Proficiency   = max(0.0, cookingLevel + FlatProficiency)
  Difficulty    = max(0.0, recipe.Difficulty + FlatDifficulty)
  SuccessChance = clamp((69.0 + Proficiency) / (69.0 + Difficulty), 0.0, 1.0)
  ItemCost[i]   = max(1, (int)(baseQty * (1.0 + PercentIngredientCost)))
  Product[i]    = (int)max(1.0, (baseQty + FlatProductQuantity) * (1.0 + PercentProductQuantity))
  ```
- **Execution:** Rolls `success = RollChance(SuccessChance)`. Ingredients are preserved if `RollChance(PreservationChance)` OR `(!success && RollChance(PreservationChanceOnFail))`. Rewards (`Products` + `Experience`) are granted only if `success == true`.

### 5.6 Herblore (4-Stage Cauldron + 10-Bottle Batch)
- **Source:** `GamesByMalcs.Melvor2.Entities.Herblore.{HerbloreActionStats, HerbloreActionComponent, ActiveHerbloreRecipe}`
- **4-Stage Cycle (`MaxBottledCount = 10`):**
  1. `Preparing` (`PreparingInterval = floor(BasePreparingInterval * (1 + Percent) + Flat)`)
  2. `Heating` (`HeatingInterval = floor(BaseHeatingInterval * (1 + Percent) + Flat)`)
  3. `Stirring` (`StirringInterval = floor(BaseStirringInterval * (1 + Percent) + Flat)`)
  4. `Bottling` × **10** (`BottlingInterval = floor(BaseBottlingInterval * (1 + Percent) + Flat)` per bottle)
  - Total 10-bottle cycle duration:
    ```text
    FullBatchInterval = PreparingInterval + HeatingInterval + StirringInterval + 10.0 * BottlingInterval
    ```
  - Ingredients are validated & consumed (subject to `PreservationChance`), and products (`(int)max(1.0, (baseQty + Flat) * (1 + Percent))` with `DoublingChance`) + `Experience` are awarded **on each of the 10 `Bottling` completions** (10 crafts per Prep+Heat+Stir overhead!).

### 5.7 Firemaking
- **Source:** `GamesByMalcs.Melvor2.Entities.Firemaking.{FiremakingActionStats, FiremakingActionComponent}`
- **Stats:**
  ```text
  Interval         = floor((recipe.BaseInterval + FlatInterval) * (1.0 + PercentInterval))
  ItemCost[i]      = max(1, (int)(baseQty * (1.0 + PercentIngredientCost)))
  ProductChance[i] = clamp(base.Chance + FlatProductChance + base.Chance * IncreasedProductChance, 0.0, 1.0)
  ProductQty[i]    = base.Quantity + (int)FlatProductQuantity
  CurrencyReward   = max(1, (long)(baseQty * (1.0 + PercentCurrencyReward) + FlatCurrencyReward))
  ```
- **Firemaking Events (`FiremakingEvent`):** After each burn, for every `FiremakingEvent` whose category matches (or is null) and requirements are met, rolls `event.Chance`; on proc awards `max((int)(event.Reward.Quantity * (WaitTime / 1000.0)), 1)` of `event.Reward.Item`.
- **Bonfires (`FiremakingBonfireComponent`):** Permanently disabled in Tier-1 (see Section 8).

---

## 6. Complex Non-Combat & Passive Skills

### 6.1 Hunting
- **Source:** `GamesByMalcs.Melvor2.Entities.Hunting.{HuntingActionStats, HuntingActionComponent, ActiveHuntingAnimal, HuntingJournalComponent}`
- **State Machine:** `Surveying -> Tracking (RequiredSteps steps) -> Trapping -> Surveying`
  - **Surveying:** Interval `floor((Location.BaseSurveyInterval + FlatSurvey) * (1 + PercentSurvey))`. `RollForTrack()` succeeds if `_surveyFails >= 2` (hard pity on 3rd survey!) OR `RollChance(TrackingSuccessChance)`. Grants `SurveyingProducts` and `BaseSurveyingExperience`.
  - **Tracking:** Uniform interval in `[MinTrack, MaxTrack]` (`floor((base + flat + flatMin/Max) * (1 + pct + pctMin/Max))`). Required steps rolled uniformly in `[MinSteps, MaxSteps]` (`max(1, base + flat + flatMin/Max)`). Each step awards `Animal.BaseJournalTrackingExperience` (if discovered), advances `CurrentStep` by `+2` if `RequiredSteps - CurrentStep > 1 && RollChance(SkipTrackingStepChance)` else `+1`. When `CurrentStep == RequiredSteps`, enters `Trapping`.
  - **Trapping:** Uniform interval in `[MinTrap, MaxTrap]`.
    - Consumes 1 trap (unless `TraplessEnabled` OR `RollChance(PreservationChance)`); consumes 1 `PreferredBait` if `UseBait && qty > 0` (activating `BaitModifierTemplate` while in stock).
    - Rolls `TrappingSuccessChance = clamp(BaseTrapSuccessChance + Flat + Base * Increased, 0, 1)`.
    - **On success:** Rolls rare species (`RareSpeciesChance = clamp(Base + Flat + Base * Increased, 0, 1)` -> weighted `RareSpecies` table) + grants `Products` (`max(1, (int)((base + Flat) * (1 + Percent)))`, doubled on `DoublingChance`), Hunting `Experience`, and `BaseJournalTrappingExperience`.
    - **On failure:** Increments `TrapFailCount` (adds trap fail bonus if using trap), resets `BaitConsumed`, and rolls `TrappingReattemptChance`: if true, retries trapping directly; if false, adds `TrackingSteps.Min` to `RequiredSteps` and returns to `Tracking`.
- **Hunting Journal Bonuses (`HuntingJournalComponent`):** Levels `1..25` (Section 3.2). Crossing level `L` permanently activates all `HuntingJournalBonus` modifier templates with `UnlockLevel <= L` scoped to that animal's `RuntimeObject`.
- **Trapless Mode:** When `EnableTrapless && TraplessRequirements.AreMet`, removes trap modifiers and applies `Animal.TraplessBonuses`.

### 6.2 Agility
- **Source:** `GamesByMalcs.Melvor2.Entities.Agility.{AgilityActionStats, AgilityActionComponent, ActiveAgilityCoursePath, ActiveAgilityObstacle, AgilityTechniquesComponent}`
- **Stats & Constants:**
  - `BaseTrapSuccessChance = 0.80`, `TrapSuccessChanceCap = 0.95`.
  ```text
  Interval          = floor((Obstacle.BaseInterval + FlatInterval) * (1.0 + PercentInterval))
  TrapSuccessChance = clamp(0.80 + FlatTrapSuccessChance, 0.0, 0.95)
  ObstacleDifficulty = max(0.0, Obstacle.Difficulty + FlatObstacleDifficulty)
  ObstacleDamage    = max(1.0, floor(Obstacle.Damage * (1.0 + PercentDamageTaken)))
  ```
- **Obstacle Success Formula (`ActiveAgilityObstacle.GetSuccessChance()`):**
  - If `ShortcutCreated`: `1.0` (100% — bypasses obstacle).
  - Else if `Obstacle.IsTrap`: `TrapSuccessChance` (`0.80..0.95`).
  - Else if `Obstacle.Technique == null`: `0.60`.
  - Else (`techLevel = Techniques[Obstacle.Technique].Experience.Level`):
    ```text
    deficit = max(0.0, ObstacleDifficulty - techLevel + 1.0)
    successChance = (deficit > 0.0) ? clamp(0.95^(deficit / 2.0), 0.0, 1.0) : 1.0
    ```
- **`DifficultyMetBonuses`:** Active on an obstacle whenever `techLevel >= ObstacleDifficulty`, attaching `Technique.DifficultyMetBonuses` (e.g., `RepeatFailedObstacleChance`) to that obstacle's runtime modifier context.
- **Obstacle Failure & Auto-Eat:**
  - Deals `RNG.NextInclusiveInt32(1, (int)ObstacleDamage)` directly to `Combat.Player.GlobalHealth` (unless `RollChance(AvoidDamageChance)`), invoking **Auto-Eat** identically to Combat!
  - May repeat the failed obstacle if `RollChance(RepeatFailedObstacleChance)` (else advances or resets per path rules); obstacle rewards may be kept if `KeepObstacleRewardOnFail > 0`.
- **Course Entry & Completion:** Consumes `Course.EntryCost` unless `RollChance(EntryCostPreservationChance)`. Completion grants `ItemRewards` (`max(1, (int)(base * (1 + PercentRewardQuantity)))`), `CurrencyRewards`, `Path.BaseExperience` (via `ExperienceStats`), Technique XP (`BaseTechniqueExperience`, Section 3.3), and the fastest qualifying `TimedCompletionRewards` bracket where `CurrentTick * TickInterval <= TimeInMS` and `RollChance(tier.Chance)`.

### 6.3 Thieving
- **Source:** `GamesByMalcs.Melvor2.Entities.Thieving.{ThievingActionStats, ThievingActionComponent}`
- **Constants & Stats:**
  - `BaseStunInterval = 2000 ms`.
  ```text
  Interval          = floor((recipe.BaseInterval + FlatInterval) * (1.0 + PercentInterval))
  StunInterval      = floor((2000.0 + FlatStunInterval) * (1.0 + PercentStunInterval))
  Stealth           = max(floor((thievingLevel + FlatStealth) * (1.0 + PercentStealth)), 0.0)
  Perception        = max(floor((recipe.Perception + FlatPerception) * (1.0 + PercentPerception)), 0.0)
  SuccessChance     = min(1.0, (100.0 + Stealth) / (100.0 + Perception))
  MaxStages         = max(1, recipe.Stages + (int)FlatStages)
  CommonLootChance  = clamp(recipe.BaseCommonLootChance * (1.0 + PercentCommonLootChance), 0.0, 1.0)
  RareLootChance    = clamp(recipe.BaseRareLootChance * (1.0 + PercentRareLootChance), 0.0, 1.0)
  CurrencyChance    = clamp(recipe.BaseCurrencyLootChance * (1.0 + PercentCurrencyLootChance), 0.0, 1.0)
  CurrencyRange     = [max(0, floor((min + Flat) * (1 + Pct))), max(0, floor((max + Flat) * (1 + Pct)))]
  Fortune           = FlatFortune + (SuccessChance < 1.0 ? FlatFortuneUnderSuccess : 0.0)
  ```
- **Execution:**
  - **On failure:** Rolls `dmg = RNG.NextInclusiveInt32(1, recipe.Damage)`. Unless `RollChance(DamageAvoidanceChance)`, applies `dmg` to `Combat.Player.GlobalHealth` (**triggering Auto-Eat**). Unless `RollChance(StunAvoidanceChance)`, enters `Stunned` state for `StunInterval` ms.
  - **On success:** Advances stage (`+2` on `SkipStageChance` if >1 stage remaining), rolls Currency (`NextInclusiveInt64`), Common drop table, and Rare drop table. Item quantities scale by `floor(rolledQty * (1.0 + Fortune / 100.0))` then `*2` on `DoublingChance`. Also rolls `SameAreaPickpocketChance` to grant extra pickpockets from other unlocked targets in the same location. Distractions (`ThievingDistraction`) and Heist bonuses (`ThievingHeistBonus`) apply modifiers via `ModifierSystem`.

### 6.4 Astrology
- **Source:** `GamesByMalcs.Melvor2.Entities.Astrology.{AstrologyActionStats, AstrologyActionComponent, ActiveAstrologyConstellation, AstrologyConstellation}`
- **Stats:**
  ```text
  Interval    = floor((constellation.BaseInterval + FlatInterval) * (1.0 + PercentInterval))
  Knowledge   = max((constellation.BaseKnowledge + FlatKnowledge) * (1.0 + PercentKnowledge), 0.0)
  EventChance = clamp(event.Chance * (1.0 + PercentEventChance) + FlatEventChance, 0.0, 1.0)
  ```
- **Node Unlocks & Scaling:**
  - `AvailableMinorNodeCount = upper_bound(constellation.MinorNodeUnlockKnowledge, (int)Knowledge)` (number of thresholds `<= (int)Knowledge`).
  - `AvailableMajorNodeCount = UnlockedMinorNodes.Count / constellation.MinorNodesPerMajorNode` (integer division).
  - Unlocking minor nodes adds each node's `Bonuses` AND updates `constellation.PerMinorNodeBonuses` with `multiplier = UnlockedMinorNodes.Count`!
  - Every study tick adds `Knowledge`, awards `Experience`, and independently rolls every event in `GlobalEvents ∪ constellation.Events` (`AstrologyObservationEvent`, `AstrologyTableEvent`, `AstrologyItemEvent` with `ItemDoublingChance`, `AstrologyBonusesEvent`).

### 6.5 Farming & Grain Mill
- **Source:** `GamesByMalcs.Melvor2.Entities.Farming.{FarmingActionStats, ActiveFarmingPlot, GrainMillStats, FarmingGrainMillComponent}`
- **Plot Growth & Yield:**
  ```text
  Interval       = floor((recipe.BaseInterval + FlatInterval) * (1.0 + PercentInterval))
  RegrowInterval = floor((recipe.RegrowInterval + FlatInterval) * (1.0 + PercentInterval))
  Regrows        = (int)max(0.0, recipe.Regrows + FlatRegrows)
  DiseaseValue   = recipe.Category.AttractsDisease ? (recipe.DiseaseValueAdjuster + Category.DiseaseValueAdjuster) : 0
  PestValue      = recipe.Category.AttractsPests   ? (recipe.PestValueAdjuster + Category.PestValueAdjuster) : 0
  QtyAdjustment  = 1.0 - (max(0.0, PestValue - FlatPestProtection) + max(0.0, DiseaseValue - FlatDiseaseProtection)) / 100.0
  ProductQty     = max(1, (int)((recipe.Product.Quantity + FlatProductQuantity) * (1.0 + PercentProductQuantity) * QtyAdjustment))
  AutoItemCost   = max(0, (int)ceil((base + FlatAutomationCost) * (1.0 + PercentAutomationCost)))
  ```
- **Lifecycle:** `Empty -> Growing (Interval) -> Grown/ProvidingBonuses -> Harvest (DoublingChance *2 + Experience) -> [if RegrowsRemaining > 0: Regrowing (RegrowInterval) -> Grown] else Empty`.
  - While growing, `BonusesWhenGrown` applies with multiplier `PercentBonusesWhileGrowing` (if > 0); while grown, applies with multiplier `1.0`.
  - Watering attaches `Category.WateringModifierTemplate` (free if `FreeAutoWateringRequirements.AreMet`); Compost attaches `CompostCapability.CompostModifierTemplate` (subject to `CompostPreservationChance`).
- **Grain Mill (`FarmingGrainMillComponent`):**
  - `_baseGrainMillInterval = 300000 ms` (5 minutes).
  - `Interval = floor((300000 + FlatInterval) * (1 + PercentInterval))`, `Product = max(1, (int)((base + Flat) * (1 + Percent)))`, `ItemCost = max(1, (int)(base * (1 + PercentIngredientCost)))`, supports `DoublingChance` & `PreservationChance`.

### 6.6 Ranching
- **Source:** `GamesByMalcs.Melvor2.Entities.Ranching.{RanchingActionStats, RanchingPassiveComponent, ActiveRanchingEnclosure, ActiveRanchingAnimal}`
- **Base Cooldowns:**
  - `BaseMaintenanceCooldown = 3,600,000 ms` (1h; decays `Maintenance` by `-0.01` unless `RollChance(EnclosureMaintenanceSkipChance)`).
  - `BaseProductCooldown = 3,600,000 ms` (1h; animal `ProductInterval` overrides per species).
  - `BaseFoodConsumptionCooldown = 3,600,000 ms` (1h; eats `Eats` qty `max(1, (int)((base + FlatEats) * (1 + PctEats)))`, subject to `FoodPreservationChance`).
  - `BaseTreatCooldown = 86,400,000 ms` (24h).
  - `BreedInterval = 3,600,000 ms` (1h; requires `>= 2` same-species animals and `< AnimalLimit`; chance `= _baseBreedChance * count(Happiness >= req) * avgHappiness`).
- **Note exact DLL stat name typo:** `FlatFoodConsumptionterval` (missing `In`).
- **All Ranching Intervals:** `floor((base + flat) * (1.0 + percent))` for `LifespanInterval`, `BaseVariantInterval`, `ProductInterval`, `MaintenanceInterval`, `FoodConsumptionInterval`.
- **Satisfaction & Happiness (`ActiveRanchingAnimal`):**
  ```text
  Satisfaction = Σ bonus.Satisfaction for bonus in Recipe.PackSatisfactionBonuses where sameSpeciesCount >= bonus.AnimalCount
  effectiveSafety = (Safety >= 0.75) ? 1.0 : Safety
  sickPenalty     = IsSick ? 0.3 : 0.0
  Happiness       = max(0.0, Hunger * 0.3 + effectiveSafety * 0.3 + Satisfaction * 0.4 - sickPenalty + FlatHappiness)
  ```
- **Production:** If `Hunger > 0 && Safety > 0`, produces `max(0.0, (base + Flat) * (1 + Percent)) * Happiness` (multiplied by `2` on `DoublingChance`) every `ProductInterval`.
- **Growth & Variants:** After `BaseVariantInterval`, rolls a weighted variant from `Recipe.Variants` meeting requirements, activating `variant.SelfBonuses` (local) and `variant.GlobalBonuses` (global). Dies after `LifespanInterval`.

### 6.7 Time of Day & Weather
- **Source:** `GamesByMalcs.Melvor2.Entities.TimeAndWeather.{TimeOfDayComponent, WeatherComponent}`, `MelvorBase.json`
- **DaySegments (24h cycle = 86,400s):**
  - `Day`: `StartTime = 28800` (08:00–16:00, 8h = 1/3 of day)
  - `Sunset`: `StartTime = 57600` (16:00–20:00, 4h = 1/6 of day)
  - `Night`: `StartTime = 72000` (20:00–08:00, 12h = 1/2 of day)
- **WeatherTypes:** `Clear` (`Weight = 9`, 90%), `Rain` (`Weight = 1`, 10%). (Used by conditional modifiers / `DaySegmentCondition` / `WeatherCondition`.)

---

## 7. Combat, Status Effects, Prayers, Spells & Slayer

### 7.1 Combat Level (`CombatStyle.ComputeCombatLevel`)
- **Source:** `GamesByMalcs.Melvor2.Entities.Combat.CombatStyle`, `MelvorBase.json`
- Per style: `max(1, (int)floor(Σ level[r.Level] * r.Ratio))`; Enemy Combat Level is the maximum across its available styles:
  - **Melee:** `floor(0.325 * Attack + 0.325 * Strength + 0.25 * Defence)`
  - **Ranged:** `floor(0.4875 * Ranged + 0.25 * Defence)`
  - **Magic:** `floor(0.4875 * Magic + 0.25 * Defence)`

### 7.2 Accuracy, Evasion & Hit Chance (Stab / Slash / Crush / Ranged / Magic)
- **Source:** `GamesByMalcs.Melvor2.Components.Characters.CharacterStats`, `GamesByMalcs.Melvor2.Entities.Combat.TargetCharacterStats`
- **Modified Combat Stats:**
  ```text
  statTotal = (baseTotal + FlatCombatStatValue) * (1.0 + PercentCombatStatValue)
  if !stat.IsPercent: statTotal = Math.Round(statTotal)   // ToEven
  if !stat.AllowNegative: statTotal = max(0.0, statTotal)
  ```
- **Modified Combat Level:** `modLevel = (int)(baseLevel + FlatCombatLevel)`
- **Darkness Penalty:** `darknessPenalty = (int)(areaDarkness * (1.0 + PercentDarkness) + FlatDarkness - FlatLight)`
- **Effective Levels by Style (`CombatStyle`):**
  - `Accuracy`: Melee = `1.0 * Attack`, Ranged = `1.0 * Ranged`, Magic = `1.0 * Magic`.
  - `Evasion`: Melee = `1.0 * Defence`, Ranged = `1.0 * Defence`, Magic = `0.3 * Defence + 0.7 * Magic`.
- **Accuracy Rating (per active `AttackStance`: Stab / Slash / Crush / Ranged / Magic):**
  ```text
  baseAcc = (int)floor((effAccLevel + 9.0) * (combatStats[stance.AccuracyStat] + 64.0))
  Acc     = max((int)(floor(baseAcc * (1.0 + PercentAccuracyRating)) * (1.0 - 0.05 * clamp(darknessPenalty, 0, 20))), 1)
  ```
- **Evasion Rating (indexed per incoming `AttackStance`):**
  ```text
  baseEva = (int)floor((effEvaLevel + 9.0) * (combatStats[stance.EvasionStat] + 64.0))
  Eva     = max((int)(floor(baseEva * (1.0 + PercentEvasionRating) + FlatEvasionRating) * (1.0 - 0.05 * clamp(darknessPenalty, 0, 20))), 1)
  ```
- **Hit Chance (`TargetCharacterStats.ComputeHitChance`):**
  ```text
  rawHit = (Acc >= Eva) ? (1.0 - (Eva / 2.0) / Acc) : ((Acc / 2.0) / Eva)
  HitChance = clamp(rawHit + FlatHitChance, 0.0, 1.0)
  ```
  (Attack automatically misses if `TargetStats.ImmunityFrom > 0`; unavoidable attacks `!attack.IsAvoidable` always hit unless immune.)

### 7.3 Min Hit, Max Hit, Combat Triangle & Elemental Bonuses
- **Source:** `CharacterStats`, `StrengthBonusMaxHitFormula`, `DamageBonusMaxHitFormula`, `CombatActionComponent`, `MelvorBase.json`
- **Base Max Hit:**
  - **Melee / Ranged (`StrengthBonusMaxHitFormula`):**
    `effLvl = Strength` (Melee) or `Ranged` (Ranged)
    ```text
    BaseMaxHit = (int)floor(22.0 + effLvl + (effLvl + 17.0) * StrengthBonus / 64.0)
    ```
  - **Magic (`DamageBonusMaxHitFormula`):**
    ```text
    BaseMaxHit = (int)floor(SpellMaxHit * (1.0 + MagicDamageBonus) * (1.0 + (Magic + 1.0) / 200.0))
    ```
- **Combat Triangle (`CombatTriangleBonus`, applied to Player while Fighting):**
  - Advantage (`Melee vs Ranged`, `Ranged vs Magic`, `Magic vs Melee`): Player gets `+0.10 MaxHitCombatTriangle` and `+0.15 ResistanceCombatTriangle`.
  - Disadvantage (`Ranged vs Melee`, `Magic vs Ranged`, `Melee vs Magic`): Player gets `-0.10 MaxHitCombatTriangle` and `-0.15 ResistanceCombatTriangle`.
- **Elemental Bonuses (`ElementalBonus`, applied to Player while Fighting):**
  - Cycle `Air > Earth > Water > Fire > Air`: Advantage gives Player `+0.15 PercentMaxHit`; Disadvantage gives `-0.15 PercentMaxHit`.
- **Final Max Hit & Min Hit:**
  ```text
  MaxHit = max((int)floor((BaseMaxHit * (1.0 + PercentMaxHit) + FlatMaxHit) * (1.0 + MaxHitCombatTriangle)), 1)
  MinHit = clamp((int)floor(1.0 + FlatMinHit + MaxHit * MinHitBasedOnMaxHit), 1, MaxHit)
  ```
- **Damage Formulas on `AttackHit`:**
  - `NormalDamageFormula(Percent)`: rolls uniform integer in `[(int)(MinHit * Percent), (int)(MaxHit * Percent)]`.
  - `MaxHitDamageFormula(Percent)`: fixed `(int)(MaxHit * Percent)`.
  - Also supported: `FixedDamageFormula`, `FixedRangeDamageFormula`, `CurrentHitpointsDamageFormula`, `MaxHitpointsDamageFormula`, `DamageDealtDamageFormula`.

### 7.4 Resistance (DR), Ward, Armour, Crit, Negation, Reflect & Lifesteal
- **Power & Protection Ratings (per `DamageType`):**
  ```text
  PowerRating      = max((int)((basePower + FlatPowerRating) * (1.0 + PercentPowerRating)), 1)
  ProtectionRating = max((int)((baseProt + FlatProtectionRating) * (1.0 + PercentProtectionRating)), 0)
  ```
- **Resistance (`TargetCharacterStats.ComputeResistance`):**
  ```text
  baseRes    = ProtectionRating / (double)(AttackerPowerRating + ProtectionRating)
  cappedRes  = clamp((baseRes + FlatResistance) * (1.0 + PercentResistance), 0.0, 0.70)
  Resistance = clamp(cappedRes * (1.0 + ResistanceCombatTriangle), 0.0, 1.0)
  ```
- **Hit Resolution Pipeline (`CharacterComponent.PerformAttack` & `ModifyAttackDamage`):**
  1. Apply `attack.PreHitEffects`.
  2. Check immunity / `RollToHit` (unless `!attack.IsAvoidable`).
  3. Sum rolled `AttackDamage` formulas across `attackHit.Damage` -> `raw`.
  4. **Critical Hit:** `CritChance = clamp(FlatCriticalHitChance, 0, 1)`, `CritMult = max(1.5 + FlatCriticalHitMultiplier, 1.0)`. If `RollChance(CritChance)`: `raw = (int)(raw * CritMult)`.
  5. **Negation:** If `RollChance(Target.AttackDamageNegationChance)`: `raw = 0`.
  6. If `raw > 0`, compute `ModifyAttackDamage(raw, damageType)`:
     ```text
     d = raw * (1.0 + Attacker.PercentDamageDealt)
     d *= 1.0 + (Defender.PercentDamageTaken + TargetStats.PercentDamageTakenFrom + TargetStats.PercentDamageTakenFromAttacks)
     d *= 1.0 - TargetStats.DefenderResistances[damageType]
     if Target.Ward.Max > 0:
         d *= 1.0 - (Target.Ward.Current / (double)Target.Ward.Max)
     if !Target.ArmourBroken:
         d -= Target.Stats.Armour
     finalDmg = (int)max(d, 1.0)
     ```
  7. Deal `finalDmg` to `Target.Health` (**triggers Auto-Eat immediately if `Target == Player` and HP > 0!**).
  8. **Lifesteal:** On `Health.Damaged`, if attacker `DisableLifesteal <= 0`, `Lifesteal > 0`, and attacker alive: heals `max((int)(healthDamageDealt * Lifesteal), 1)`.
  9. **Reflect:** If `Target.PercentAttackReflect > 0` and `healthDamage > 0`: reflects `(int)(healthDamage * PercentAttackReflect)` through `ModifyReflectDamage` back to attacker.
  10. **Ward Damage:** If `Target.Ward.Current > 0`, reduces Ward by `1` (or `2` on `DoubleWardDamageChance`). While `Ward.Current > 0`, all negative `CombatEffect` applications are blocked!
  11. **Armour Break:** If `(Target.BaseArmour > 0 || Target.Armour > 0) && finalDmg >= Target.Armour`: sets `Target.ArmourBroken = true` for the remainder of the fight.
  12. Apply `attack.OnHitEffects`.
- **HP & Passive Regeneration:**
  - `BaseMaxHitpoints = HitpointsLevel * 10`; `MaxHitpoints = max((int)floor(BaseMaxHitpoints * (1 + PercentMaxHitpoints) + FlatMaxHitpoints), 1)`.
  - **Zero passive HP regeneration:** `HealthChangeCause` contains only `{ Attack, CombatEffect, Lifesteal, ManualEat, AutoEat, Reflect }`. Player HP resets to `Max` only on death (`PlayerComponent.OnDeath`) and character creation; Ward and `ArmourBroken = false` reset on each new fight (`OnStartFighting`).
- **Combat Experience (`CombatExperienceComponent`):**
  - On every non-miss player hit with `HealthDamage > 0`: for each `DamageExperienceGain` on active `AttackStance`, adds `ExperienceStats(ExperiencePerDamage).XpToAdd * HealthDamage`.
  - On enemy kill: for each `DamageExperienceGain`, adds `ExperienceStats(ExperiencePerDamage * (4.0 * EnemyBaseArmour + 50.0 * EnemyBaseWard)).XpToAdd`.

### 7.5 Combat Tick Ordering, Status Effects & Passives
- **Source:** `CombatEntity.Tick()`, `CharacterComponent.Tick()`, `CombatEffectsComponent`, `CombatPassivesComponent`
- **Exact per-tick order (every `16.667 ms` while `!Action.IsPaused`):**
  1. `CombatEffects.Tick()` — ticks all active `TickTimer`s (e.g. `ActiveDamageOverTimeEffect` procs every `ProcInterval` ms for `ProcCount` procs via `ActiveCombatEffect.Damage`). Per `ActiveCombatEffect.Damage`, **all CombatEffect damage is blocked while `Target.Ward.Current > 0`** (`if (Target.Ward.Current <= 0)`). Once `Target.Ward.Current <= 0`, `ModifyEffectDamage` applies `PercentDamageDealt`, `PercentDamageTaken + EffectStats.PercentDamageTaken + PercentDamageTakenFrom`, `DefenderResistances[damageType]`, and `Armour` (with `wardReduction = 0`), then triggers `Stats.EffectLifesteal` if `> 0`.
  2. `Player.Tick()` — ticks `TurnTimer` (duration `AttackInterval`) and multi-hit `HitTimer` (`attack.Hits[i].Interval`).
  3. `Enemy.Tick()` — ticks Enemy `TurnTimer` and `HitTimer`.
  4. `Player.DeathTick()` — if `Player.IsDying`, clears effects, fires `Died`, resets HP to `Max`.
  5. `Enemy.DeathTick()` — if `Enemy.IsDying`, clears effects, fires `Killed` (rolls loot, combat kill XP, Slayer task progress).
  6. `Action.Tick()` — ticks `SpawnTimer` (`SpawnInterval`, base `3000 ms`, floor `250 ms`) and spawns next enemy / next Dungeon wave (`CombatAreasComponent.MoveNextEnemy()`, firing `DungeonCompleted` on final wave completion).
- **Turn/Event-Driven Effects:**
  - `ActiveStunEffect` & `ActiveTurnCountingEffect`: decrement `TurnsLeft` on `Target.TurnEnded` (skipping the turn on which they were applied if `AppliedDuringTurn == true`); fire `RemovalEffect` on expiration; cleared on `FightEnded`.
  - `ActiveEndOfTurnDamageEffect` & `ActiveEndOfTurnHealingEffect`: trigger on `Target.TurnEnded`; cleared on `FightEnded`.
  - `ActiveAttackChargingEffect`: builds `Stacks` up to `StacksRequired`, enables `Modifiers` once charged, then removes on the next `Target.Attacked` (or on miss if `RemoveOnMiss`).
  - `ActiveAttackCountingEffect`: decrements `AttacksLeft` on `Target.Defended` (skipping the triggering attack).
  - `ActiveStackingEffect`: scales `Modifiers` by `Stacks` (capped at `MaxStacks`) until `FightEnded`.
  - `CombatPassivesComponent`: attaches passive `ModifierValues` directly to `ModifierSystem` for the duration of the fight/area.

### 7.6 Prayers, Spells, Ammo & Slayer Tasks
- **Prayers (`PrayerStats`, `ActivePrayerSlot`, `CombatPrayerComponent`, `PrayerExperienceStats`):**
  - `Cost = max(1, (long)(prayer.Cost.Quantity * (1.0 + PercentPrayerCost) + FlatPrayerCost))`.
  - Cost drains on `prayer.ConsumesOn.BufferStarted` (rolled against `CostPreservationChance`), buffering until `BufferEnded`.
  - **Prayer XP:** On every player hit with `HealthDamage > 0` while `>= 1` prayer is active:
    ```text
    BasePrayerXp = sqrt(3.0 + 0.2 * HealthDamage * Σ(activePrayer.Data.Cost.Quantity))
    ```
    (Passed through `ExperienceStats`.)
- **Magic Spells & Imbuements (`MagicSpellStats`, `MagicSpellsComponent`, `PlayerComponent`):**
  - `RuneCost[i] = max(1, baseQty + (int)FlatRuneCost)`.
  - Attack spell runes are consumed once at start of attack turn (`totalAttackCount == 0`, rolled against `RunePreservationChance`).
  - Imbuement runes are consumed on imbuement proc (`ConsumeImbuementCosts()`, rolled against imbuement's `RunePreservationChance`).
  - Ranged ammo is consumed per `OnAttack` hit unless `RollChance(AmmoPreservationChance)`.
- **Slayer Tasks (`SlayerTasksStats`, `ActiveSlayerMaster`):**
  - **Enemy Selection Weighting:** **Uniform** (`RNG.Next(0, AvailableEnemies.Count)`) over all enemies in `Master.Areas` that are neither blocked nor `DemoLockedCondition`.
  - **Task Length:** Uniform inclusive integer in `[MinTaskLength, MaxTaskLength]`:
    ```text
    MinTaskLength = max(1, (int)(master.BaseTaskLength * (1.0 + PercentTaskLength)))
    MaxTaskLength = max(1, (int)((master.BaseTaskLength + 3 * slayerLevel) * (1.0 + PercentTaskLength)))
    ```
  - **Costs:** `RerollCost = max(1, (long)(base * (1 + PctReroll)))`, `BlockCost = max(1, (long)(base * (1 + PctBlock)))`, `ExtensionCost = max(1, (long)((master.RerollCost.Quantity / 2) * (1 + PctExtension)))` (extending adds `+master.BaseTaskLength`, max once per task).
  - **Per-Kill Rewards (`ProgressTask`):**
    - Rolls `TaskDoublingChance`: if true, counts `2` kills and awards `2x` Slayer Coins and `2x` Slayer XP.
    - `SlayerBaseXp = Enemy.BaseMaxHitpoints / 8.0 + 4.0` (through `ExperienceStats`).
    - `SlayerCoins = max(1, (long)(0.1 * Enemy.BaseMaxHitpoints^1.15 * (1.0 + PercentRewardCurrency) + FlatRewardCurrency))`.

---

## 8. Tier-1 Disabled & Unreleased Early Access Feature List (for `mi2-data`)

Verified by cross-checking `GamesByMalcs.Melvor2.dll` against `MelvorBase.json` (`v0.11.9 alpha.5`):

1. **Impossible-Level (> 120) Hard-Disabled Features (always strip in Tier-1, even when `preview_locked = true`):**
   - `ShopPurchase:UnlockBonfire` (`DisplayRequirements`: Firemaking Level `121`) -> **permanently disables all 8 `FiremakingBonfire` objects** (`Normal`, `Oak`, `Willow`, `Maple`, `Yew`, `Magic`, `HardOak`, `Redwood`) because `FiremakingBonfireComponentStats.BonfireUnlocked` can never become `true`.
   - `EquipmentSlot:RingSlot2` (`UnlockRequirements`: Crafting Level `150`).
   - `PrayerSlot:UniqueCombatSlot` (`UnlockRequirements`: Prayer Level `150`).
2. **Stubbed / Unwired Components:**
   - `FarmingDistilleryComponent` (empty class with no fields/logic) and `FarmingCategory:Distillery` (not in `EntityConfig["MelvorBase:Farming"].Categories`, 0 plots, 0 recipes).
3. **Objects Defined in `MelvorBase.json` `Objects` but Transitively Unreachable from `EntityConfig` (never instantiated by the live game):**
   - `FarmingCategory` (1/8): `Distillery`.
   - `ShopPurchase` (26/500): legacy tool purchases (`CopperAxe`..`DragonAxe`, `CopperPickaxe`..`DragonPickaxe`, `CopperFishingRod`..`DragonFishingRod`), `GrainStarterPack`, `MoonscarredCraterRemoval`.
   - `ShopCategory` (1/23): `GeneralUpgrades`; `ShopSubcategory` (2/55): `General`, `FarmingGeneralUpgrades`.
   - `CombatArea` (24/64): unattached areas (e.g. `TideclawShores`, `SaltwindBay`, `MistyWetlands`, `HauntedGraveyard`, `ForsakenHollow`, etc.).
   - `Imbuement` (16/32): `AsphyxiateI..IV`, `FloodI..IV`, `ShatterI..IV`, `ScorchI..IV`.
   - `Quest` (20/37): unattached side/future quests (`SeedsofSustenance`..`TheSealedGrove`, `MQ18`..`MQ22`, etc.).
   - `Pet` (11/36): all 11 `*MasterPet` entries (`WoodcuttingMasterPet`..`RanchingMasterPet`).
   - `Enemy` (13/192): unattached boss/phase enemies (`KingOyadazminis`, `SoulsmithLieutenant`, `FlamberianDefector`, `ShamblingBeastPhase1/2`, `TriHornedKracken`, `BrambleSerpent`, `SoulsmithCorruptor`, `LunarEntity`, `Rassal`, `MalformedBloodTitanPhase1/2`, etc.).
   - `Item` (18/1811): `DefaultWeapon`, combination runes (`MistRune`, `DustRune`, `MudRune`, `SmokeRune`, `SteamRune`, `LavaRune`), `EmptyDrakeNest`, `TreasureChest`, `BlackGrape`, `Rivergrass`, `Baarley`, etc.
4. **Important nuance on `missing_artwork.png`:**
   - Do **NOT** blindly strip every object with `missing_artwork.png`! In Early Access `v0.11.9`, many **live, playable** objects (`FishingRecipe` spots, `AgilityObstacle`s, `ShopPurchase:AutoEat2`/`AutoEat3`, `CombatArea`s, `Dungeon`s, `CookingRecipe:StripedMullet`/`MinnowPie`/`MulletStew`, `AstrologyObservationEvent`s, `FiremakingEvent`s, `OvergrowthEffect`) carry `res://Assets/Icons/missing_artwork.png` as a placeholder icon field while being actively referenced in `EntityConfig`.
   - Tier-1 stripping in `mi2-data` MUST therefore combine:
     1. Explicit disabled-feature exclusions (`FiremakingBonfire`, `ShopPurchase:UnlockBonfire`, `FarmingCategory:Distillery`, `EquipmentSlot:RingSlot2`, `PrayerSlot:UniqueCombatSlot`),
     2. Any object with a requirement `Level > 120`,
     3. Objects unreachable from `EntityConfig` roots, and
     4. Fixed-point item obtainability reachability from live acquisition roots.

---

## 9. Binary `.sav` File Format Layout (for `mi2-save`, Task 3)

- **Source:** `GamesByMalcs.Melvor2.Saves.{LocalSaveSource, SaveVersion, SaveHeader, SaveWriter, SaveReader}`, `GamesByMalcs.Melvor2.Game`, `GamesByMalcs.Melvor2.Entities.GameEntity`
- **File location & naming:**
  - Linux: `~/.local/share/Games By Malcs/Melvor Idle 2/steam/<steamId>/saves/save_<uuid>.sav` (fallback `.bak`)
  - Windows: `%APPDATA%\Games By Malcs\Melvor Idle 2\steam\<steamId>\saves\save_<uuid>.sav`

### 9.1 Compression Framing (Critical Quirk!)
- `LocalSaveSource.WriteSaveToId` writes through `BrotliStream(memoryStream, CompressionLevel.Optimal)`, calls `brotliStream.Flush()`, and immediately calls `memoryStream.ToArray()` **before** `brotliStream.Dispose()`.
- Therefore, `.sav` files on disk are **raw Brotli streams flushed without a terminating `ISLAST` EOF meta-block**!
- **Decoder requirement:** Use **streaming** Brotli decompression (`brotli::Decompressor`) and stop cleanly when compressed input reaches EOF after draining all flushed output (do NOT reject a stream merely because the Brotli trailer `ISLAST` bit is absent). Verified empirically on live save (`180,305 B -> 3,071,386 B`, all 35 entities parsed cleanly).

### 9.2 Primitive Encodings (.NET `BinaryWriter` / `BinaryReader`, Little-Endian)
- `bool`: 1 byte (`0` / non-zero)
- `int32` / `int64` / `float32` / `float64`: IEEE-754 / two's-complement little-endian (`4` / `8` / `4` / `8` bytes)
- `string`: ULEB128 7-bit-encoded byte length followed by UTF-8 bytes (standard .NET `BinaryWriter.Write(string)`)
- `NamespacedObject`: serialized as `string` full ID (e.g. `"MelvorBase:Woodcutting"`)
- `Region` (`WriteInRegion` / `ReadInRegion`): `int32 byte_length` followed by exactly `byte_length` bytes. Unknown entities, components, or nested objects can always be skipped cleanly by advancing `byte_length` bytes!

### 9.3 Top-Level Stream Layout
1. **`int32 version` (`SaveVersion`):**
   - `Unknown = -1`, `Initial = 0`, `Alpha0_4_4 = 1`, ..., `Localization = 9`, `Alpha0_7_0 = 10`, ..., `Alpha0_11_0 = 24`, `Alpha0_11_1 = 25`, `Alpha0_11_1_1 = 26`, `Alpha0_11_3 = 27`, `Alpha0_11_4 = 28`, `Alpha0_11_5 = 29`, `Alpha0_11_5_4 = 30`, `Alpha0_11_5_5 = 31`, `Alpha0_11_7 = 32`, `Alpha0_11_8 = 33`, **`Alpha0_11_9 = 34`** (latest).
2. **`SaveHeader`:**
   - `bytes[16] uuid` (.NET `Guid.ToByteArray()` mixed-endian bytes)
   - `string characterName`, `string gamemode`, `int64 timestampBinary` (`DateTime.ToBinary()`)
   - If `version < 9`: `string legacyActiveAction`; else: `string activeEntityName`, `string activeEntityIcon`, `string activeActionName`, `string activeActionIcon`
   - `int32 totalLevel`, `int64 gp`, `int64 slayerCoins`
   - If `version >= 24 (Alpha0_11_0)`: `bool isDemo`
3. **`Game` body:**
   - `int32 entityCount` (35 in `v0.11.9`)
   - Repeat `entityCount` times: `string entityId`, `Region(GameEntity)`
     - Inside `GameEntity`: `int32 componentCount`; repeat `componentCount` times: `string componentId`, `Region(GameComponent)`; followed by optional entity-specific trailing fields (e.g. `bool FirstTime` on skill entities for `version >= 25`/`26`).
   - Trailing `Game` fields: `ActionManager`, `RNG`, `[version 7..17: old layout]`, `[version >= 8: EventLog]`, `[version >= 18: PassiveActionManager]`, `[version >= 28: bool OnboardingSkipped]`.

### 9.4 Key Component Binary Layouts for Profile Import (`mi2-save`)
- **`<SkillEntity>::Experience` (`ExperienceComponent` -> `BaseExperience.ReadFrom`):**
  - Always begins with `float64 xp` (8 bytes, clamped to `>= 0.0`).
  - Legacy trailing fields are controlled by two independent version checks (NOT `else if`):
    - `version < 25` (`< Alpha0_11_1`): `float64 xp`, `int32 legacyField1` (discarded), `int32 legacyField2` (discarded) — **16 bytes total**.
    - `25 <= version < 29` (`Alpha0_11_1`..`Alpha0_11_4`): `float64 xp`, `int32 legacyField2` (discarded) — **12 bytes total**.
    - `version >= 29` (`>= Alpha0_11_5`, including current `Alpha0_11_9 = 34`): `float64 xp` only — **8 bytes total**.
- **`MelvorBase:Bank::Inventory` (`BankInventoryComponent`):**
  - `int32 defaultNewItemTab`, `int32 tabCount`; repeat `tabCount` times `BankTabInventory`:
    - `StackableInventory`: `int32 maxStacks`, `int32 minStackQty`, `int32 maxStackQty`, `bool allowCombining`, `bool allowSameItem`, `int32 stackCount`; repeat `stackCount` times: `int32 quantity`, `bool isPlaceholder`, `[version >= 1: bool isLocked]`, `string itemId`.
    - `string label`; `[version >= 13: int32 tagCount, (bool isProd, bool isIngr, string bankTagId)*]`; `[version >= 32: bool hasIcon, (if true: string iconItemId)]`.
  - Followed by locked items, default tabs, custom sort order, placeholders, and config flags.
- **`MelvorBase:Bank::Wallet` (`CurrencyWalletComponent`):**
  - `int32 count`; repeat `count` times: `int64 quantity`, `string currencyId`.
- **`MelvorBase:Shop::Shop` (`ShopComponent`):**
  - `bool showPurchased`, `bool showLocked`, `bool holdToBuy`, `int32 customQuantity`, `int32 purchaseMode`, `int32 count`; repeat `count` times: `int32 purchaseCount`, `string shopPurchaseId`.
- **`MelvorBase:Quests::Quests` (`QuestsComponent`):**
  - `int32 count`; repeat `count` times: `string questId`, `Region(ActiveQuest)`: `int32 state` (`0=Unstarted, 1=InProgress, 2=Completed, 3=Claimed`), `int32 stepCount`, `(string stepId, Region(step))*`.
- **`<Entity>::Pets` (`PetsComponent`):**
  - `int32 count`; repeat `count` times: `string petId`, `Region(ActivePet)`: `bool isUnlocked`, ...
- **`<Entity>::Toolbelt` (`ToolbeltComponent`):**
  - `int32 slotCount`; repeat `slotCount` times: `string slotId`, `Region(ActiveToolbeltSlot)`: `int32 quantity`, `bool hasEquipped`, `(if true: string itemId)`.
  - Followed by `int32 loadoutCount`, `(string loadoutSlotId, Region(ToolbeltLoadout))*`.
- **`MelvorBase:Combat::Equipment` (`EquipmentComponent`):**
  - `int32 slotCount`; repeat `slotCount` times: `string equipSlotId`, `Region(ActiveEquipmentSlot)`: `int32 quantity`, `bool isOccupied`, `bool hasEquipped`, `(if true: string itemId)`.
  - Followed by `int32 loadoutCount`, `(string loadoutSlotId, Region(EquipmentLoadout))*`.
- **`MelvorBase:Combat::Food` (`FoodComponent`):**
  - `bool hasSelected`, `(if true: string foodItemId)`, favourites/hidden/sort/loadouts.
- **`MelvorBase:Hunting::Journal` (`HuntingJournalComponent`):**
  - `int32 entryCount`; repeat: `string animalId`, `Region(HuntingAnimalJournalEntry)`: `bool isDiscovered`, `BaseExperience (f64 xp)`, best stats.
- **`MelvorBase:Agility::Techniques` (`AgilityTechniquesComponent`):**
  - `int32 count`; repeat: `string techniqueId`, `Region(ActiveAgilityTechnique)`: `BaseExperience (f64 xp)`.
- **`MelvorBase:Astrology::Action` (`AstrologyActionComponent`):**
  - `ActionComponent base`, `TickTimer`, `bool showImage`, `bool showLines`, `int32 constellationCount`; repeat: `string constellationId`, `Region(ActiveAstrologyConstellation)`: `float64 knowledge`, `int32 minorCount`, `string minorNodeId*`, `int32 majorCount`, `string majorNodeId*`.
  - Followed by `bool hasSelected`, `bool hasStudied`, `bool hasActiveBonuses` (`string eventId`, `Region(ActiveBonusesEvent)`: `bool isActivated`, `int32 chargesLeft`), `bool showMiniMap`.
- **`<Entity>::RareEvents` (`RareEventsComponent`):**
  - `_timedEventTimerInterval = 60,000 ms` (`3,600` ticks per `RareEventTimerFired` charge; ticks only while `TrackedAction.IsStarted`).
  - `TickTimer timedEventTimer`, `bool hasActiveBonuses` (`string eventId`, `Region(ActiveRareBonusesEvent)`: `bool isActivated`, `int32 chargesLeft`).
  - `RareBonusesEventStats.Charges = max((int)(event.Charges * (1.0 + PercentBonusesEventCharges) + FlatBonusesEventCharges), 1)` (16 live Skill Auroras, 180 base charges = 3h).
- **`MelvorBase:Bank::ItemBurying` (`ItemBuryingStats`):**
  - `LocalContext = (Component: (MelvorBase:Bank, ItemBurying), Item)`.
  - `RewardPerBury = max(0L, (long)(CurrencyGain.Quantity * (1.0 + PercentReward) + FlatReward))`.
- **`MelvorBase:Slayer::Tasks` (`SlayerTasksComponent` -> `ActiveSlayerMaster` / `SlayerTasksStats`):**
  - `BlockCost = max(1L, (long)(Master.BlockCost.Quantity * (1.0 + PercentBlockCost)))` using `BlockCurrencyContext = (Component, Master, Master.BlockCost.Currency)`.
  - `RerollCost = max(1L, (long)(Master.RerollCost.Quantity * (1.0 + PercentRerollCost)))` & `ExtensionCost = max(1L, (long)((Master.RerollCost.Quantity / 2) * (1.0 + PercentExtensionCost)))` using `RerollCurrencyContext`.
  - Per master region: `bool hasCurrentTask`, `(if true: string enemyId)`, `int32 taskLength`, `int32 taskProgress`, `bool isExtended`, `bool autoSlayer`, `int32 blockSlotCount`, `(string blockSlotId, Region(blockSlot))*`.
- **`MelvorBase:Combat::CombatEffectModifierTable` & `CombatAreasComponent.AddCurrentArea`:**
  - `CombatEffectModifierEntry.Chance = Condition.IsMet ? BaseValue.Chance * Multiplier * ScalingFactor : 0.0`.
  - `CombatEffectModifierTable.TotalChance` sums `Chance` across identical `(Character, Modifier)` entries and rolls once via `Character.RNG.RollChance(TotalChance)`.
  - `CombatAreasComponent.AddCurrentArea` applies `CurrentArea.Effect.Modifiers` (including `CombatEffect` entries) with `multiplier = AreaEffectMagnitude` (`0` when `DisableAreaEffect > 0.0`).
- **`<Entity>::Toolbelt` (`ToolbeltStats` & `ActiveToolbeltSlot`):**
  - `LocalContext = (Component, SlotType, SlotType.Category, Item)` — enables `SlotCategory`-scoped preservation bonuses such as `QimicanMajor2` (`+8%` for `MelvorBase:Potion`).
  - Applies uniformly across active skills, Combat, and passive Farming (`FarmingRecipePlanted`, `FarmingRecipeGrown`, `FarmingRecipeHarvested`) / Ranching (`RanchingAnimalFed`) `ConsumesOn` triggers.
- **`<Entity>::MasteryGuild` (`MasteryGuildComponent`):**
  - `bool hasSelectedCategory`, `(if true: string catId)`, `int32 taskCount`, `(string taskId, Region(ActiveMasteryGuildTask))*`.
