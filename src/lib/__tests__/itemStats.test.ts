import { describe, expect, it } from "vitest";
import { foodStats, gearStats } from "../itemStats";
import type { FoodModifier, ItemSummaryDto } from "../types";

function food(...modifiers: FoodModifier[]): ItemSummaryDto {
  return {
    is_food: true,
    base_healing: 45,
    food_scope: "MelvorBase:Combat",
    food_modifiers: modifiers,
  } as ItemSummaryDto;
}

const stat = (name: string, stats_type = "MelvorBase:Character") => ({ name, stats_type });

describe("item bonuses", () => {
  it("distinguishes healing, flat protection, percent stats and damage types", () => {
    expect(foodStats(food())).toBe("45 base HP per portion");
    expect(foodStats(food(
      { stat: stat("PercentEvasionRating"), value: 0.08 },
      { stat: stat("FlatProtectionRating"), value: 45, local_context: { DamageType: "MelvorBase:Normal" } },
    ))).toBe("45 base HP per portion · Combat · +8% Evasion Rating, +45 Protection Rating (Normal damage)");
  });

  it("keeps area restrictions and distinguishes damage from combat effects", () => {
    expect(foodStats(food({
      stat: stat("PercentEvasionRating"), value: 0.12,
      condition: { kind: "MelvorBase:CombatInArea", data: { Category: "MelvorBase:StandardDungeons" } },
    }))).toContain("+12% Evasion Rating in Standard Dungeons");
    expect(foodStats(food({
      stat: stat("PercentDamageTaken", "MelvorBase:CombatEffect"), value: -0.1,
    }))).toContain("-10% damage from combat effects");
  });

  it("formats attack effects and noncombat chances in their own skill", () => {
    expect(foodStats(food({ stat: stat("MinHitBasedOnMaxHit"), value: 0.01 })))
      .toContain("+1% of max hit added to minimum hit");
    const snack = food({ stat: stat("DamageAvoidanceChance", "MelvorBase:Thieving"), value: 0.05 });
    snack.food_scope = "MelvorBase:Thieving";
    expect(foodStats(snack)).toContain("Thieving · +5 percentage points to Damage Avoidance Chance");
  });

  it("separates additive chances from relative gains and flat ratings", () => {
    expect(foodStats(food(
      { stat: stat("FlatLight"), value: 15 },
      { stat: stat("FlatCriticalHitChance"), value: 0.03 },
      { stat: stat("FlatPowerRating"), value: 125 },
    ))).toContain("+15 Light, +3 percentage points to Critical Hit Chance, +125 Power Rating");
    expect(foodStats({ ...food(
      { stat: stat("PercentXPGained", "MelvorBase:Experience"), value: 0.02 },
      { stat: stat("FlatObstacleDifficulty", "MelvorBase:Agility"), value: -1 },
      { stat: stat("RepeatFailedObstacleChance", "MelvorBase:Agility"), value: 0.02 },
    ), food_scope: "MelvorBase:Agility" })).toContain(
      "Agility · +2% XP gained, -1 Obstacle Difficulty, +2 percentage points to Repeat Failed Obstacle Chance",
    );
  });

  it("keeps gear timings in seconds and shows signed changes", () => {
    expect(gearStats({ ...food(), equipment_ratings: [
      { label: "Attack interval", value: 2.4, unit: "s" },
      { label: "Accuracy", value: -4, unit: "%" },
    ] })).toEqual(["Attack interval 2.4s", "Accuracy -4%"]);
  });
});
