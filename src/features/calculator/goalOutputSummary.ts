import { formatNumber } from "../../lib/format";
import type { ChainSimulationReport } from "../../lib/types";

/** Actions are executions of the selected recipe. Output can include multiple
 * items per execution, doubling, and overshoot on the last craft. */
export function goalOutputSummary(report: ChainSimulationReport): string | null {
  const { mode, root } = report;
  if (typeof mode !== "object" || !("TargetLevel" in mode || "TargetXp" in mode)) return null;
  if (typeof root.source_kind !== "object" || !("Recipe" in root.source_kind)) return null;
  const crafts = formatNumber(root.actions_completed);
  const items = formatNumber(report.output_quantity);
  return `Expected ${crafts} ${crafts === "1" ? "craft" : "crafts"} · ${items} ${items === "1" ? "item" : "items"} produced`;
}
