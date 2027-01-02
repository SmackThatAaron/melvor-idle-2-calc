import { describe, expect, it } from "vitest";
import { routeIngredients, rushIngredients } from "../../../lib/masteryIngredients";
import type { PlanStep } from "../../../lib/planner";
import { createDefaultProfile, type MasteryPrepStep, type MasteryRushTaskRow } from "../../../lib/types";

function step(inputs: PlanStep["inputs"], outputs: PlanStep["outputs"], task?: string) {
  return { activity_id: "smith", label: "Smithing", inputs, outputs,
    mastery: task && { skill_id: "smith", task_ids: [task] } } as PlanStep;
}

describe("Mastery ingredients", () => {
  it("sums incremental supplies across recipes and applies shared bank stock just once", () => {
    function prep(id: string, kind: string, qty: number, bank: number, depth: number) {
      return { item_id: id, kind, source_label: kind, depth, qty_needed: qty,
        qty_from_bank: bank, qty_to_produce: qty - bank } as MasteryPrepStep;
    }
    const rows = rushIngredients([
      { prep_steps: [prep("bar", "craft", 500, 0, 0), prep("ore", "gather", 500, 50, 1)] },
      { prep_steps: [prep("bar", "craft", 500, 0, 0), prep("ore", "gather", 500, 0, 1)] },
    ] as MasteryRushTaskRow[]);
    expect(rows).toMatchObject([
      { id: "ore", missing: 950, covered: 50 },
      { id: "bar", missing: 1000, covered: 0 },
    ]);
  });

  it("separates planned preparation from earlier mastery outputs and respects No Bank", () => {
    const profile = createDefaultProfile("smith", "Smith");
    profile.owned_pool.bank_quantities = { ore: 40, bar: 2 };
    const steps = [
      step({}, { ore: 60 }), step({ ore: 100 }, { bar: 10 }),
      step({ bar: 8 }, { ring: 3 }, "ring"),
      step({ bar: 4, ring: 5 }, {}, "amulet"),
    ];
    expect(routeIngredients(steps, profile, true)).toMatchObject([
      { id: "ore", missing: 60, covered: 40 },
      { id: "ring", missing: 2, covered: 3 },
      { id: "bar", missing: 10, covered: 2 },
    ]);
    expect(routeIngredients(steps, profile, false).map(row => row.missing)).toEqual([100, 2, 12]);
    profile.owned_pool.bank_quantities.bar = 12;
    expect(routeIngredients(steps, profile, true).map(row => row.id)).toEqual(["bar", "ring"]);
  });

  it("does not use future products or the same bank stock to cover earlier batches", () => {
    const profile = createDefaultProfile("smith", "Smith");
    profile.owned_pool.bank_quantities.bar = 5;
    const steps = [step({ bar: 5 }, {}, "a"), step({ ore: 5 }, { bar: 5 }),
      step({ bar: 5 }, { bar: 5 }, "b")];
    expect(routeIngredients(steps, profile, true)).toMatchObject([
      { id: "ore", missing: 5 }, { id: "bar", missing: 5, covered: 5 },
    ]);
  });
});
