import { formatCompact, formatHours, formatNumber } from "../../lib/format";
import type { StockEstimate } from "../../lib/types";

/** The ranking sorts and opens the quoted order. The stock window may
 * end inside that order or extend well beyond it. */
export function StockEstimateLine({ estimate, detail = false, metric = "gp" }: {
  estimate: StockEstimate;
  detail?: boolean;
  metric?: "gp" | "xp";
}) {
  const xp = estimate.target_xp;
  if (metric === "xp" && (!(xp && xp > 0) || !(estimate.elapsed_hours > 0))) return null;
  const units = estimate.output_is_actions ? "actions" : "items";
  const label = estimate.before_restock ? "Before restock" : "Longer run";
  const summary = [
    `≈ ${formatNumber(estimate.output_quantity)} ${units}`,
    ...(!estimate.output_is_actions && estimate.actions && Math.abs(estimate.actions - estimate.output_quantity) >= 1
      ? [`≈ ${formatNumber(estimate.actions)} actions`] : []),
    ...(xp && xp > 0 ? [`${formatNumber(xp)} target XP`] : []),
    `${formatHours(estimate.elapsed_hours)} elapsed`,
    `${formatHours(estimate.active_hours)} active`,
    "Fixed levels",
    ...estimate.suppliers,
  ].join(" · ");
  const rate = metric === "xp"
    ? `${formatCompact(xp! / estimate.elapsed_hours)} XP/hr`
    : `${formatCompact(estimate.net_gp_per_hr)} GP/hr`;
  if (detail) {
    return <div className="mt-1 whitespace-normal">
      <strong>{label} · {rate}</strong> · {summary}
    </div>;
  }
  return (
    <small className="block whitespace-normal text-[10px] text-amber-200" title={summary}>
      {label} · {rate}
    </small>
  );
}
