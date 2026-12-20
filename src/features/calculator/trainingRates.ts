import type { SkillRankingRow } from "../../lib/types";

/** Combat rows can award XP to several skills in the same fight. */
export function trainingXp(row: SkillRankingRow, skillId: string) {
  if ("Combat" in row.target && skillId !== "MelvorBase:Combat") {
    return row.combat_xp_per_hr?.[skillId] ?? 0;
  }
  return row.effective_target_xp_per_hr;
}

export function needsRestock(row: SkillRankingRow, skillId: string, remaining: number) {
  if (row.is_endless !== false || row.sustainable_hours == null || row.blocked_reason) return false;
  const rate = trainingXp(row, skillId);
  if (rate <= 0) return false;
  // The whole-stock projection can include later, slower batches. Its XP
  // belongs to the ranking target, which can be all combat skills together.
  const projected = row.skill_id === skillId ? row.bank_target_xp : null;
  return (projected ?? row.sustainable_hours * rate) + 1e-9 < remaining;
}

export function actionsForXp(remaining: number, xpRate: number, actionsPerHour: number) {
  return wholeActions(remaining / (xpRate / actionsPerHour));
}

function wholeActions(actions: number) {
  // Inverting hourly rates can shift a whole number of actions by a few ulps.
  return Math.ceil(actions - 4 * Number.EPSILON * actions);
}

interface TrainingEstimate {
  hours: number | null;
  actions: number | null;
  limited: boolean;
  basis?: "Before restock" | "Includes restock" | "Longer run";
}

/** The input work in a larger order can change both the elapsed time and
 * the XP per finished craft. Interpolate only between comparable, funded
 * observations. Selecting the method still runs the actual level goal. */
export function estimateTrainingGoal(
  row: SkillRankingRow, skillId: string, remaining: number,
): TrainingEstimate {
  const rate = trainingXp(row, skillId);
  const perHour = row.actions_per_hr;
  if (row.blocked_reason || !(rate > 0)) return { hours: null, actions: null, limited: false };
  const baseline = {
    hours: remaining / rate,
    actions: perHour && perHour > 0 ? actionsForXp(remaining, rate, perHour) : null,
    limited: needsRestock(row, skillId, remaining),
  };
  const stock = row.stock_estimate;
  const breaks = row.training_breaks ?? [];
  if (row.stock_warning || row.skill_id !== skillId || !perHour || (!stock && !breaks.length)) return baseline;
  // Intermediate ingredient points exist only for sequential active orders.
  const quoteHours = stock?.quoted_elapsed_hours ?? (breaks.length ? row.active_hours : 0);
  if (!(quoteHours > 0)) return baseline;
  const quote = { hours: quoteHours, actions: quoteHours * perHour, xp: quoteHours * rate };
  const boundary = stock?.target_xp && stock.actions
    ? { hours: stock.elapsed_hours, xp: stock.target_xp, actions: stock.actions }
    : null;
  if (stock && !boundary) return baseline;

  // A shorter, fully sampled stock window can be followed by a funded
  // restock in the main quote. Respect any other supply that ends earlier.
  if (baseline.limited && (!stock?.before_restock || !boundary ||
      (row.sustainable_hours ?? 0) + 1e-9 < boundary.hours)) return baseline;
  const first = stock?.before_restock && boundary ? boundary : quote;
  const last = stock?.before_restock || !boundary ? quote : boundary;
  const increasing = (a: typeof quote, b: typeof quote) =>
    b.xp > a.xp && b.actions > a.actions && b.hours >= a.hours;
  if (!(first.hours > 0 && first.xp > 0 && first.actions > 0 && remaining <= last.xp + 1e-9)
      || (boundary && !increasing(first, last))) return baseline;

  // Begin each ingredient's supply work only after its ready stock is
  // consumed. A 500-plate quote with 600 ready bars still has 100 more
  // plates to go before the first smelt.
  let lo = { actions: 0, hours: 0, xp: 0 };
  let hi = first;
  if (remaining > first.xp + 1e-9) {
    lo = first;
    hi = last;
  } else if (!stock?.before_restock && !breaks.length) return baseline;

  const firstBreak = breaks[0]?.target_xp ?? (stock?.before_restock ? first.xp : 0);
  const basis: TrainingEstimate["basis"] = remaining <= firstBreak + 1e-9 ? "Before restock"
    : remaining > quote.xp + 1e-9 ? "Longer run" : "Includes restock";
  for (const point of breaks) {
    const at = { hours: point.elapsed_hours, xp: point.target_xp, actions: point.actions };
    if (!increasing(lo, at) || !increasing(at, hi)) continue;
    if (remaining <= at.xp + 1e-9) {
      hi = at;
      break;
    }
    lo = at;
  }
  const share = Math.min(1, (remaining - lo.xp) / (hi.xp - lo.xp));
  return {
    hours: lo.hours + share * (hi.hours - lo.hours),
    actions: wholeActions(lo.actions + share * (hi.actions - lo.actions)),
    limited: false,
    basis,
  };
}
