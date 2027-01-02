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
    ] as unknown as MasteryRushTaskRow[]);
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

  it("accounts for carried-over lot surplus and reserves without inflating starting bank stock", () => {
    // Starting bank has 0 soup_base; step 1 crafts 15 (lot surplus of 5 for 10 needed),
    // step 2 consumes the 5 carried-over soup_base and crafts 5 more (plus depth-1 banked onion).
    const rows = rushIngredients([
      {
        bank_inputs: [],
        carryover_inputs: [],
        prep_steps: [
          {
            item_id: "soup_base",
            item_name: "Soup Base",
            kind: "cook",
            source_label: "Cooking: Soup Base",
            depth: 0,
            qty_needed: 10,
            qty_from_bank: 0,
            qty_to_produce: 15,
          } as MasteryPrepStep,
          {
            item_id: "onion",
            item_name: "Onion",
            kind: "bank",
            source_label: "Onion (from bank)",
            depth: 1,
            qty_needed: 15,
            qty_from_bank: 15,
            qty_to_produce: 0,
          } as MasteryPrepStep,
        ],
      },
      {
        bank_inputs: [],
        carryover_inputs: [
          {
            item_id: "soup_base",
            item_name: "Soup Base",
            icon: "",
            qty_needed: 5,
            qty_from_bank: 5,
          },
        ],
        prep_steps: [
          {
            item_id: "soup_base",
            item_name: "Soup Base",
            kind: "cook",
            source_label: "Cooking: Soup Base",
            depth: 0,
            qty_needed: 5,
            qty_from_bank: 0,
            qty_to_produce: 5,
          } as MasteryPrepStep,
        ],
      },
    ] as unknown as MasteryRushTaskRow[]);
    expect(rows).toMatchObject([
      { id: "onion", covered: 15, missing: 0 },
      { id: "soup_base", covered: 0, missing: 20 },
    ]);
  });

  it("does not double-count partial carryover when a later prep step also crafts a new lot", () => {
    // Step 1 crafts 15 Herb for 10 needed (5 surplus, starting bank 0).
    // Step 2 needs 6 Herb: reconcile_starting_bank moves 5 into carryover_inputs and
    // decrements ps.qty_needed from 6 -> 1 (qty_from_bank -> 0, qty_to_produce = 10).
    // Total missing demand across both steps must be 10 + 5 + 1 = 16 (not 21), covered = 0.
    const rows = rushIngredients([
      {
        bank_inputs: [],
        carryover_inputs: [],
        prep_steps: [
          {
            item_id: "herb",
            item_name: "Herb",
            kind: "farm",
            source_label: "Farming: Herb",
            depth: 1,
            qty_needed: 10,
            qty_from_bank: 0,
            qty_to_produce: 15,
          } as MasteryPrepStep,
        ],
      },
      {
        bank_inputs: [],
        carryover_inputs: [
          {
            item_id: "herb",
            item_name: "Herb",
            icon: "",
            qty_needed: 5,
            qty_from_bank: 5,
          },
        ],
        prep_steps: [
          {
            item_id: "herb",
            item_name: "Herb",
            kind: "farm",
            source_label: "Farming: Herb",
            depth: 1,
            qty_needed: 1,
            qty_from_bank: 0,
            qty_to_produce: 10,
          } as MasteryPrepStep,
        ],
      },
    ] as unknown as MasteryRushTaskRow[]);
    expect(rows).toMatchObject([
      { id: "herb", covered: 0, missing: 16 },
    ]);
  });
});
