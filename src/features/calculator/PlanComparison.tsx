import { Pin, X } from "lucide-react";
import { formatSignedDelta } from "../../lib/format";
import type { ChainSimulationReport } from "../../lib/types";
import { formatSignedHours } from "./KpiStrip";
import { chainTargetKey } from "./TargetPicker";
import type { PlanOptions, SavedPlan } from "./savedPlan";

function Change({ delta, text }: { delta: number; text: string }) {
  return <span className={delta > 0 ? "gain" : delta < 0 ? "loss" : ""}>{text}</span>;
}

export function PlanComparison({
  baseline,
  report,
  onRestore,
  onClear,
}: {
  baseline: NonNullable<SavedPlan["baseline"]>;
  report: ChainSimulationReport | null;
  onRestore: (options: PlanOptions) => void;
  onClear: () => void;
}) {
  const base = baseline.report;
  const sameBasis = base.denominator === report?.denominator;
  const sameGoal =
    report &&
    chainTargetKey(base.target) === chainTargetKey(report.target) &&
    JSON.stringify(base.mode) === JSON.stringify(report.mode);
  const hours = (report?.denominator_hours ?? 0) - base.denominator_hours;
  const gp = (report?.true_net_gp_per_hr ?? 0) - base.true_net_gp_per_hr;
  const xp = (report?.effective_target_xp_per_hr ?? 0) - base.effective_target_xp_per_hr;
  const totalNetGp = (r: ChainSimulationReport) =>
    r.output_gp +
    r.byproduct_gp -
    r.direct_gp -
    r.banked_gp -
    r.gp_non_self_farmed_consumables;
  const net = (report ? totalNetGp(report) : 0) - totalNetGp(base);
  return (
    <div className="plan-comparison" role="region" aria-label="Baseline comparison">
      <Pin size={15} />
      <strong>{baseline.label}</strong>
      {!report ? (
        "Waiting for results"
      ) : report.blocked_reason || base.blocked_reason ? (
        "A blocked route has no hourly rate to compare."
      ) : !sameBasis ? (
        "Time basis changed"
      ) : (
        <>
          {!sameGoal ? (
            <span>Different goals</span>
          ) : (
            base.mode !== "SteadyState" && (
              <>
                <Change delta={-hours} text={formatSignedHours(hours)} />
                <Change delta={net} text={formatSignedDelta(net, "GP total")} />
              </>
            )
          )}
          <Change delta={gp} text={formatSignedDelta(gp, "GP/hr")} />
          <Change delta={xp} text={formatSignedDelta(xp, "XP/hr")} />
        </>
      )}
      {baseline.options && (
        <button onClick={() => onRestore(baseline.options!)} aria-label={"Restore " + baseline.label}>
          Restore
        </button>
      )}
      <button aria-label="Clear baseline" onClick={onClear}>
        <X size={15} />
      </button>
    </div>
  );
}
