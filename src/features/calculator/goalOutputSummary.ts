import { formatNumber, shortEntityId } from "../../lib/format";
import type { ChainSimulationReport, ChainTarget, NodeReport, RecipeSummaryDto } from "../../lib/types";

export function alternativeRewardId(target: ChainTarget | null) {
  return target && "SkillAction" in target && "Artisan" in target.SkillAction
    ? target.SkillAction.Artisan.alternative_reward_mode_id
    : null;
}

export function isProductlessArtisanRecipe(recipe: RecipeSummaryDto | undefined) {
  return recipe?.kind === "artisan" && recipe.product_item_ids.length === 0;
}

/** The report includes time spent on unsuccessful attempts. */
export function goalShortfall(report: ChainSimulationReport): string | null {
  if (report.blocked_reason) {
    return `${report.blocked_reason} Totals include partial work. Hourly rates are unavailable.`;
  }
  const completed = report.goal_completed_trials;
  if (completed == null || completed >= report.trials_completed) return null;
  return `Goal reached in ${formatNumber(completed)} of ${formatNumber(report.trials_completed)} trials. Times include unfinished attempts.`;
}

/** Explain why an XP objective might choose a longer supply route. Each
 * node reports its own XP, independent of whether the row is expanded. */
export function preparationXpSummary(report: ChainSimulationReport): string | null {
  const { root, target_skill_id: skill, objective } = report;
  if (goalShortfall(report) || !root.children.length) return null;
  const combined = objective === "TotalXpPerHr";
  if (!combined && (objective !== "EffectiveTargetXpPerHr" || !skill || skill === "MelvorBase:Combat")) {
    return null;
  }
  const xp = (bySkill: Record<string, number>) =>
    !combined && skill ? bySkill[skill] ?? 0 : Object.values(bySkill).reduce((sum, n) => sum + n, 0);
  const total = xp(report.xp_by_skill);
  let most = 0;
  let source = "";
  let preparation = 0;
  function visit(step: NodeReport) {
    const amount = xp(step.xp_by_skill);
    preparation += amount;
    if (amount > most) {
      most = amount;
      source = step.display_name;
    }
    step.children.forEach(visit);
  }
  root.children.forEach(visit);
  if (Math.round(preparation) < 1 || preparation > total + 1e-6) return null;
  const kind = combined || !skill ? "total" : shortEntityId(skill);
  const detail = most > preparation / 2 && source ? ` Most came from ${source}.` : "";
  const hint = preparation > total / 2 && typeof report.mode === "object" && "TargetQuantity" in report.mode
    ? " Choose Fastest Time to prioritize finishing the order."
    : "";
  return `Preparing supplies earned ${formatNumber(preparation)} of ${formatNumber(total)} ${kind} XP.${detail}${hint}`;
}

export function orderGpSummary(report: ChainSimulationReport): string | null {
  const { mode, objective, output_quantity, output_gp, byproduct_gp, root } = report;
  if (
    objective !== "TrueNetGpPerHr" ||
    (mode !== "SteadyState" && (typeof mode !== "object" || !("TargetQuantity" in mode))) ||
    "Currency" in report.target || report.output_is_actions ||
    !root.children.length ||
    !(output_quantity > 0 && output_gp > 0 && byproduct_gp > output_gp) ||
    goalShortfall(report)
  ) return null;

  const scale = mode === "SteadyState" ? "For this simulated batch before costs" : "Before costs";
  return `${scale}, finished items are worth ${formatNumber(output_gp)} GP. Extra drops and earned GP add ${formatNumber(byproduct_gp)} GP. Choose Fastest Time if you only need the items.`;
}

/** Actions are executions of the selected recipe. Output can include multiple
 * items per execution, doubling, and overshoot on the last craft. */
export function goalOutputSummary(report: ChainSimulationReport): string | null {
  const { mode, root } = report;
  if (typeof root.source_kind !== "object" || !("Recipe" in root.source_kind)) return null;
  const actionsOnly = report.output_is_actions ?? !!alternativeRewardId(report.target);
  if (!actionsOnly && (typeof mode !== "object" || !("TargetLevel" in mode || "TargetXp" in mode))) return null;
  const crafts = formatNumber(root.actions_completed);
  const prefix = goalShortfall(report) ? "Per attempt" : mode === "SteadyState" ? "Simulated" : "Expected";
  const summary = `${prefix} ${crafts} ${crafts === "1" ? "craft" : "crafts"}`;
  if (actionsOnly) return summary;
  const items = formatNumber(report.output_quantity);
  return `${summary} · ${items} ${items === "1" ? "item" : "items"} produced`;
}
