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
  // These bills are incremental across linked milestones. Direct bank allocations
  // and the supply chain for the remainder are separate, disjoint quantities.
  for (const step of steps) {
    for (const input of step.bank_inputs ?? []) {
      if (!input.qty_from_bank) continue;
      const row = ingredient(rows, input.item_id);
      row.name = input.item_name;
      row.icon = input.icon;
      row.covered += input.qty_from_bank;
    }
    for (const prep of step.prep_steps ?? []) {
      if (!prep.qty_from_bank && !prep.qty_to_produce) continue;
      const row = ingredient(rows, prep.item_id);
      row.name = prep.item_name;
      row.icon = prep.icon;
      row.covered += prep.qty_from_bank;
      if (!prep.qty_to_produce) continue;
      // A whole lot can yield a surplus. Only list the units the recipe calls for.
      const demand = Math.max(0, prep.qty_needed - prep.qty_from_bank);
      row.missing += demand ? Math.min(prep.qty_to_produce, demand) : prep.qty_to_produce;
      row.sources.add(prep.source_label);
      row.craft ||= prep.kind === "craft" || prep.kind === "cook";
      row.depth = Math.max(row.depth, prep.depth);
      row.target ??= prep.target;
    }
  }
  return ordered(rows);
}

export function remainingMasterySteps(strategy: GuideStrategy, sync: GuideSyncState, profile: PlayerProfile) {
  if (sync.allTargetsReached) return [];
  const steps: PlanStep[] = [];
  for (const phase of strategy.macro_phases) {
    if (phase.kind !== "Mastery" || sync.phaseStatus[phase.id] === "done") continue;
    const next = sync.liveNextAction;
    const start = next?.phase_id === phase.id
      ? Math.max(phase.active_step_start, next.step_index)
      : phase.active_step_start;
    let prepStart = start;
    for (let i = start; i < phase.active_step_end; i++) {
      const step = strategy.route.steps[i];
      if (!step?.mastery) continue;
      // Preparation belongs to the following task. Drop it too when a save skips ahead.
      if (!masteryStepDone(step, profile)) {
        steps.push(...strategy.route.steps.slice(prepStart, i + 1));
      }
      prepStart = i + 1;
    }
  }
  return steps;
}

// A pinned plan can still contain the recipe for a batch the player has since
// stocked. Walk backwards so its own ingredients don't stay on the shopping list.
function coveredPrep(steps: PlanStep[], profile: PlayerProfile) {
  const demand = new Map<string, number>();
  for (const step of steps) {
    for (const [id, n] of Object.entries(step.inputs)) {
      demand.set(id, n + (demand.get(id) ?? 0));
    }
  }
  const skip = new Set<PlanStep>();
  for (let i = steps.length - 1; i >= 0; i--) {
    const step = steps[i];
    const products = Object.entries(step.outputs).filter(([, n]) => n > 0);
    if (!step.mastery && products.length && products.every(([id]) =>
      demand.has(id) && demand.get(id)! <= getEffectiveConsumableQty(profile.owned_pool, id))) {
      skip.add(step);
      for (const [id, n] of Object.entries(step.inputs)) {
        demand.set(id, demand.get(id)! - n);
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
    if (skip?.has(step)) continue;
    for (const [id, count] of Object.entries(step.inputs)) {
      if (!(count > 0)) continue;
      const have = available(id);
      const used = Math.min(have, count);
      stock.set(id, have - used);
      if (step.activity_id.startsWith("sell:")) continue;
      const row = ingredient(rows, id);
      row.covered += used;
      row.missing += count - used;
      const source = sources.get(id);
      if (source && count > used) {
        row.sources.add(source.label);
        row.craft ||= Object.keys(source.inputs).length > 0;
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
