# Melvor Idle 2 item effects

[Open the item effects CSV](2026-12-19-item-effects.csv) and filter by `item_id` or `item_name`. The 1,792 rows match the enabled calculator catalog for Steam build 27492932. Each row describes one item definition. A blank cell means the corresponding effect or capability is absent from that definition. The inventory includes 478 items without an intrinsic capability.

## Reading the columns

| Column | Meaning |
| --- | --- |
| `base_heal_hp` | Base HP per food portion. Effective healing depends on active healing modifiers and Auto-Eat efficiency. |
| `food_bonus_slot`, `food_bonuses` | The food selection that activates the bonus, its effect, and any filter. The in-game food component grants the bonus while that food is selected for that activity and at least one portion remains. |
| `equipment_stats`, `equipment_bonuses`, `weapon_and_slot` | Equipped ratings, additional modifiers, weapon and damage types, ammunition, and slots. Damage-type and other context filters appear next to the affected stat. |
| `combat_effect_triggers`, `special_attacks` | Proc or attack-selection chances, event and target, hit sequence, and effect details where present. Damage formula percentages describe the base roll before the target and combat system apply modifiers. |
| `tool_and_consumable_bonuses`, `consumption_triggers` | Toolbelt and fishing bait bonuses, Hunting bonuses from the active trap and failed attempts, compost, and events that spend quantities. |
| `equipment_set_tiers`, `requirements`, `use_results` | Set effects at the required equipped piece counts, eligibility conditions, and burial or container contents. Container weights are in the form entry weight / sum of weights. |

`pp` means percentage points added to a rate. `%` is used for relative modifiers, formula fractions, and standalone proc chances. Intervals are in seconds. `|` separates entries within a cell. Equipment and food effects can depend on the selected activity, an enemy, a damage type, a spell, or an equipped set.

## Food examples

| Item | Base HP | Bonus while selected and stocked |
| --- | ---: | --- |
| Mango Pancake | 416 | Combat. 20% less damage from combat effects. |
| Pumpkin Pie | 223 | Combat. 15% more evasion rating. |
| Strawberry Cake | 286 | Combat. +15 protection rating. |
| Lasagna | 1,143 | Combat. 8% more evasion rating and +45 protection rating against Normal damage. |
| Minnow Pie | 119 | Combat. 12% more evasion rating in Standard Dungeons. |
| Mullet Stew | 78 | Agility. 2% more XP, −1 obstacle difficulty and +2 percentage points to repeat a failed obstacle. |
| Combination Pizza | 184 | Thieving. +20 percentage points to avoid damage, +100 stealth and +20 fortune. |

All 57 foods have base healing values. Of these, 34 provide passive bonuses, with 21 in Combat, 6 in Agility and 7 in Thieving. All 34 food bonuses are component modifiers in this build. The live catalog carries their values and conditions, and the item summary can expose food scope, component modifiers and equipment ratings. [Catalog types](../../crates/mi2-data/src/lib.rs#L253) · [Item summary DTO](../../src-tauri/src/catalog_dto.rs#L85)

## Coverage and verification

The inventory pairs item IDs from the live Tier-1 catalog with the installed `MelvorBase.json` (`bcda0d4c6df935f7d465ed7b92085d8a`). It resolves the included item, attack, combat effect, and set-tier definitions against the same build. Combat food activation and the combat-effect damage scope were checked against `FoodComponent` and `CharacterComponent` in the installed game assembly. Per-profile damage, healing, and total stats depend on the applicable characters, equipment, eligibility conditions, and active effects. [Mechanics review](2026-12-19-mechanics.md)

Nineteen package definitions were filtered from the live catalog. All use the `MelvorBase:` prefix. `Baarley`, `BlackGrape`, `DefaultWeapon`, `DustRune`, `EmptyDrakeNest`, `GoldKeyDeepMine`, `GoldKeyForbiddenLibrary`, `GoldKeyPalaceVault`, `GoldKeyStolenGoods`, `LavaRune`, `MistRune`, `MudRune`, `Rivergrass`, `SmokeRune`, `SteamRune`, `TaintedTreantLeaf`, `ToolbeltOPnessItem`, `ToragTrap`, `TreasureChest`.
