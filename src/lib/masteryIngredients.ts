import { masteryStepDone, type GuideSyncState } from "./guideSync";
import type { GuideStrategy, PlanStep } from "./planner";
import { getEffectiveConsumableQty, type ChainTarget, type MasteryRushTaskRow, type PlayerProfile } from "./types";

export interface Ingredient {
  id: string;
  name?: string;
  icon?: string | null;
  target?: ChainTarget | null;
  covered: number;
  missing: number;
  sources: Set<string>;
  craft: boolean;
  depth: number;
}

function ingredient(rows: Map<string, Ingredient>, id: string) {
  let row = rows.get(id);
  if (!row) {
    row = { id, covered: 0, missing: 0, sources: new Set(), craft: false, depth: 0 };
    rows.set(id, row);
  }
  return row;
}

function ordered(rows: Map<string, Ingredient>) {
  // Show raw inputs before their intermediate products. Preserve route order for ties.
  return Array.from(rows.values()).sort((a, b) =>
    Number(a.craft) - Number(b.craft) || b.depth - a.depth);
}

export function rushIngredients(steps: MasteryRushTaskRow[]) {
  const rows = new Map<string, Ingredient>();
  const produced = new Map<string, number>();
  const prepDemand = new Map<string, number>();
  // These bills are incremental across linked milestones. Direct starting-bank
  // allocations and the supply chain for the remainder are separate quantities;
  // in-plan carryover from earlier steps' reserves or lot surplus counts toward
  // demand without inflating starting-bank coverage.
  for (const step of steps) {
    for (const input of step.bank_inputs ?? []) {
      if (!(input.qty_from_bank > 0)) continue;
      const row = ingredient(rows, input.item_id);
      row.name = input.item_name;
      row.icon = input.icon;
      row.covered += input.qty_from_bank;
    }
    for (const carried of step.carryover_inputs ?? []) {
      if (!(carried.qty_from_bank > 0)) continue;
      prepDemand.set(
        carried.item_id,
        (prepDemand.get(carried.item_id) ?? 0) + carried.qty_from_bank,
      );
    }
    for (const prep of step.prep_steps ?? []) {
      const fromBank = prep.qty_from_bank > 0 ? prep.qty_from_bank : 0;
      const toProduce = prep.qty_to_produce > 0 ? prep.qty_to_produce : 0;
      if (!fromBank && !toProduce) continue;
      const row = ingredient(rows, prep.item_id);
      row.name = prep.item_name;
      row.icon = prep.icon;
      row.covered += fromBank;
      if (!toProduce) continue;
      const needed = prep.qty_needed > 0 ? prep.qty_needed : 0;
      const demand = needed > 0 ? Math.max(0, needed - fromBank) : toProduce;
      produced.set(prep.item_id, (produced.get(prep.item_id) ?? 0) + toProduce);
      prepDemand.set(prep.item_id, (prepDemand.get(prep.item_id) ?? 0) + demand);
      row.sources.add(prep.source_label);
      row.craft ||= prep.kind === "craft" || prep.kind === "cook";
      row.depth = Math.max(row.depth, prep.depth);
      row.target ??= prep.target;
    }
  }
  for (const [id, prod] of produced) {
    const row = rows.get(id);
    if (!row) continue;
    const demand = prepDemand.get(id) ?? prod;
    row.missing = Math.min(prod, demand);
  }
  return ordered(rows);
}

export function remainingMasterySteps(strategy: GuideStrategy, sync: GuideSyncState, profile: PlayerProfile) {
  if (sync.allTargetsReached) return [];
  const steps: PlanStep[] = [];
  for (const phase of strategy.macro_phases) {
    if (phase.kind !== "Mastery" || sync.phaseStatus[phase.id] === "done") continue;
    const phaseStart = Math.max(0, phase.active_step_start);
    const phaseEnd = Math.min(phase.active_step_end, strategy.route.steps.length);
    const next = sync.liveNextAction;
    const start = next?.phase_id === phase.id
      ? Math.max(phaseStart, next.step_index)
      : phaseStart;
    // liveNextAction skips zero-active-hour prep steps (e.g. passive grows or shop buys)
    // to highlight the first timed step; retain contiguous preceding prep for that task.
    let prepStart = start;
    while (prepStart > phaseStart) {
      const prev = strategy.route.steps[prepStart - 1];
      if (
        !prev ||
        prev.mastery ||
        prev.active_hours > 0 ||
        (prev.passive_hours <= 0 &&
          Object.keys(prev.inputs).length === 0 &&
          Object.keys(prev.outputs).length === 0)
      ) {
        break;
      }
      prepStart -= 1;
    }
    const keep = new Set<number>();
    let lastKept = -1;
    for (let i = start; i < phaseEnd; i++) {
      const step = strategy.route.steps[i];
      if (!step?.mastery) continue;
      // Preparation belongs to the following task. Drop it too when a save skips ahead,
      // unless it supplies an input still needed by a later remaining mastery task.
      if (!masteryStepDone(step, profile)) {
        for (let j = prepStart; j <= i; j++) keep.add(j);
        lastKept = i;
      }
      prepStart = i + 1;
    }
    if (lastKept < 0) continue;
    // Retain shared prep steps earlier in the phase (e.g. before a completed mastery task)
    // when they produce an item demanded directly or transitively by remaining steps.
    const needed = new Set<string>();
    for (const idx of keep) {
      const s = strategy.route.steps[idx];
      if (!s) continue;
      for (const [id, n] of Object.entries(s.inputs)) {
        if (n > 0) needed.add(id);
      }
    }
    for (let j = lastKept - 1; j >= phaseStart; j--) {
      if (keep.has(j)) continue;
      const s = strategy.route.steps[j];
      if (!s || s.mastery) continue;
      const suppliesNeeded = Object.entries(s.outputs).some(([id, n]) => n > 0 && needed.has(id));
      if (!suppliesNeeded) continue;
      keep.add(j);
      for (const [id, n] of Object.entries(s.inputs)) {
        if (n > 0) needed.add(id);
      }
    }
    for (let i = phaseStart; i < phaseEnd; i++) {
      if (keep.has(i)) {
        const s = strategy.route.steps[i];
        if (s) steps.push(s);
      }
    }
  }
  return steps;
}

// A pinned plan can still contain the recipe for a batch the player has since
// stocked. Walk backwards so its own ingredients don't stay on the shopping list.
function coveredPrep(steps: PlanStep[], profile: PlayerProfile) {
  const demand = new Map<string, number>();
  for (const step of steps) {
    if (step.activity_id.startsWith("sell:")) continue;
    for (const [id, n] of Object.entries(step.inputs)) {
      if (!(n > 0)) continue;
      demand.set(id, n + (demand.get(id) ?? 0));
    }
  }
  const skip = new Set<PlanStep>();
  for (let i = steps.length - 1; i >= 0; i--) {
    const step = steps[i];
    if (step.activity_id.startsWith("sell:")) continue;
    const demandedProducts = Object.entries(step.outputs).filter(
      ([id, n]) => n > 0 && demand.has(id),
    );
    if (
      !step.mastery &&
      demandedProducts.length > 0 &&
      demandedProducts.every(
        ([id]) =>
          demand.get(id)! <= getEffectiveConsumableQty(profile.owned_pool, id) + 1e-9,
      )
    ) {
      skip.add(step);
      for (const [id, n] of Object.entries(step.inputs)) {
        if (!(n > 0)) continue;
        demand.set(id, Math.max(0, (demand.get(id) ?? 0) - n));
      }
    }
  }
  return skip;
}

export function routeIngredients(steps: PlanStep[], profile: PlayerProfile, useBank: boolean) {
  const rows = new Map<string, Ingredient>();
  const skip = useBank ? coveredPrep(steps, profile) : null;
  const stock = new Map<string, number>();
  const sources = new Map<string, PlanStep>();
  const available = (id: string) => stock.get(id) ??
    (useBank ? getEffectiveConsumableQty(profile.owned_pool, id) : 0);
  for (const step of steps) {
    if (skip?.has(step) || step.activity_id.startsWith("sell:")) continue;
    for (const [id, count] of Object.entries(step.inputs)) {
      if (!(count > 0)) continue;
      const have = available(id);
      const used = Math.min(have, count);
      stock.set(id, have - used);
      const row = ingredient(rows, id);
      row.covered += used;
      row.missing += count - used;
      const source = sources.get(id);
      if (source && count > used) {
        row.sources.add(source.label);
        row.craft ||= Object.values(source.inputs).some((n) => n > 0);
      }
    }
    for (const [id, count] of Object.entries(step.outputs)) {
      if (!(count > 0)) continue;
      // Products of the mastery work itself are available for subsequent steps.
      // Output from dedicated prep is precisely what the player still has to get.
      if (step.mastery) stock.set(id, available(id) + count);
      else sources.set(id, step);
    }
  }
  return ordered(rows);
}
