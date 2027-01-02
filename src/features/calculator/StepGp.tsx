import { Fragment } from "react";
import { formatNumber } from "../../lib/format";
import type { ChainSimulationReport, NodeReport } from "../../lib/types";

function hasStepGp(node: NodeReport): boolean {
  return node.earned_gp != null || node.surplus_gp != null || node.children.some(hasStepGp);
}

export function StepGp({ node, report }: { node: NodeReport; report: ChainSimulationReport }) {
  const isRoot = node === report.root;
  const output = isRoot ? report.output_gp : 0;
  const legacyByproducts =
    isRoot && report.byproduct_gp !== 0 && !hasStepGp(node) ? report.byproduct_gp : 0;
  const earned = node.earned_gp ?? 0;
  const surplus = node.surplus_gp ?? 0;
  const net = output + legacyByproducts + earned + surplus
    - node.direct_gp_cost - node.banked_gp_cost - node.non_self_farmed_consumable_gp_cost;
  const roundedNet = Number.isFinite(net) ? Math.round(net) : 0;
  const breakdown = [
    { label: "Output value", gp: output },
    { label: "Earned GP", gp: earned },
    {
      label: "Surplus sales",
      gp: surplus,
      title: "Sell value of excess drops and packs after supply use and keep rules.",
    },
    {
      label: "Plan drops and earned GP",
      gp: legacyByproducts,
      title: "This report groups extra drops and earned GP from the whole plan on the goal row.",
    },
    { label: "Direct cost", gp: -node.direct_gp_cost },
    { label: "Bank cost", gp: -node.banked_gp_cost },
    { label: "Consumable cost", gp: -node.non_self_farmed_consumable_gp_cost },
  ]
    .map((entry) => ({
      ...entry,
      roundedGp: Number.isFinite(entry.gp) ? Math.round(entry.gp) : 0,
    }))
    .filter(({ roundedGp }) => roundedGp !== 0);

  return (
    <>
      <span
        className={`font-semibold ${
          roundedNet > 0 ? "text-emerald-300" : roundedNet < 0 ? "text-amber-300" : ""
        }`}
      >
        {roundedNet === 0 ? "—" : `${roundedNet > 0 ? "+" : ""}${formatNumber(roundedNet)}`}
      </span>
      {breakdown.length > 0 && (
        <small className="mt-0.5 block text-[10px] text-slate-400">
          {breakdown.map(({ label, roundedGp, title }, index) => (
            <Fragment key={label}>
              {index > 0 && <br />}
              <span title={title}>
                {label} {roundedGp > 0 ? "+" : ""}
                {formatNumber(roundedGp)}
              </span>
            </Fragment>
          ))}
        </small>
      )}
    </>
  );
}
