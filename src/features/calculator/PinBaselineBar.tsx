import {
  AlertTriangle,
  BarChart3,
  GitCompare,
  Pin,
  PinOff,
  Sliders,
} from "lucide-react";

import { formatSignedDelta } from "../../lib/format";
import { stableStringify } from "../../lib/stableStringify";
import type { ChainSimulationReport } from "../../lib/types";
import { formatSignedDeathPct, formatSignedHours } from "./KpiStrip";

export interface PinnedBaseline {
  label: string;
  report: ChainSimulationReport;
}

export interface PinBaselineBarProps {
  currentReport: ChainSimulationReport | null;
  pinnedBaseline: PinnedBaseline | null;
  onPinBaseline: () => void;
  onClearBaseline: () => void;
  onOpenHistogram: () => void;
  onOpenStatInspector: () => void;
  warningCount: number;
}

function deltaToneClass(
  value: number,
  lowerIsBetter = false,
  neutralThreshold = 1e-6,
): string {
  if (!Number.isFinite(value) || Math.abs(value) < neutralThreshold) {
    return "border-slate-700 bg-slate-800/80 text-slate-300";
  }
  const favorable = lowerIsBetter ? value < 0 : value > 0;
  return favorable
    ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-200"
    : "border-rose-500/40 bg-rose-500/15 text-rose-200";
}

export function PinBaselineBar({
  currentReport,
  pinnedBaseline,
  onPinBaseline,
  onClearBaseline,
  onOpenHistogram,
  onOpenStatInspector,
  warningCount,
}: PinBaselineBarProps) {
  const modeMatches =
    pinnedBaseline && currentReport
      ? stableStringify(currentReport.mode) === stableStringify(pinnedBaseline.report.mode)
      : true;
  const denomMatches =
    pinnedBaseline && currentReport
      ? currentReport.denominator === pinnedBaseline.report.denominator
      : true;
  const isSteadyState =
    currentReport?.mode === "SteadyState" || pinnedBaseline?.report.mode === "SteadyState";
  const showDeltaTime = !isSteadyState && modeMatches && denomMatches;

  const diff =
    pinnedBaseline && currentReport && !pinnedBaseline.report.blocked_reason && !currentReport.blocked_reason
      ? {
          deltaTime: currentReport.denominator_hours - pinnedBaseline.report.denominator_hours,
          deltaGp: currentReport.true_net_gp_per_hr - pinnedBaseline.report.true_net_gp_per_hr,
          deltaTargetXp:
            currentReport.effective_target_xp_per_hr -
            pinnedBaseline.report.effective_target_xp_per_hr,
          deltaTotalXp:
            currentReport.total_combined_xp_per_hr - pinnedBaseline.report.total_combined_xp_per_hr,
          deltaDeathPct:
            (currentReport.death_probability - pinnedBaseline.report.death_probability) * 100,
        }
      : null;

  return (
    <div className="mi2-card flex flex-wrap items-center justify-between gap-2.5 px-3.5 py-2 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          disabled={!currentReport}
          onClick={onPinBaseline}
          className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs font-semibold transition disabled:cursor-not-allowed disabled:opacity-50 ${
            pinnedBaseline
              ? "border-amber-500/50 bg-amber-500/15 text-amber-200 hover:bg-amber-500/25"
              : "border-slate-700 bg-slate-800 text-slate-200 hover:border-amber-500/50 hover:text-amber-200"
          }`}
        >
          <Pin className="h-3.5 w-3.5" aria-hidden="true" />
          {pinnedBaseline ? "Re-Pin Baseline" : "Pin Baseline"}
        </button>

        {pinnedBaseline && (
          <button
            type="button"
            onClick={onClearBaseline}
            className="inline-flex items-center gap-1 rounded-md border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-300 hover:border-rose-500/40 hover:text-rose-200"
          >
            <PinOff className="h-3.5 w-3.5" aria-hidden="true" />
            Clear
          </button>
        )}

        {diff && pinnedBaseline && (
          <div
            data-testid="baseline-diff-strip"
            className="flex flex-wrap items-center gap-1.5 tabular-nums"
          >
            <span className="inline-flex items-center gap-1 text-[11px] font-medium text-slate-400">
              <GitCompare className="h-3.5 w-3.5 text-amber-400" aria-hidden="true" />
              vs {pinnedBaseline.label}:
            </span>
            {(!modeMatches || !denomMatches) && (
              <span
                data-testid="baseline-mismatch-badge"
                className="rounded-md border border-amber-500/45 bg-amber-500/10 px-2 py-0.5 text-[11px] font-semibold text-amber-200"
              >
                {!modeMatches && !denomMatches
                  ? "Mode & Denom differ"
                  : !modeMatches
                    ? "Mode differs"
                    : "Denom differs"}
              </span>
            )}
            {showDeltaTime && (
              <span
                className={`rounded-md border px-2 py-0.5 text-[11px] font-semibold ${deltaToneClass(
                  diff.deltaTime,
                  true,
                  1 / 7200,
                )}`}
              >
                Δ Time {formatSignedHours(diff.deltaTime)}
              </span>
            )}
            {denomMatches ? (
              <>
                <span
                  className={`rounded-md border px-2 py-0.5 text-[11px] font-semibold ${deltaToneClass(
                    diff.deltaGp,
                    false,
                    0.5,
                  )}`}
                >
                  {formatSignedDelta(diff.deltaGp, "GP/hr")}
                </span>
                <span
                  className={`rounded-md border px-2 py-0.5 text-[11px] font-semibold ${deltaToneClass(
                    diff.deltaTargetXp,
                    false,
                    0.5,
                  )}`}
                >
                  {formatSignedDelta(diff.deltaTargetXp, "XP/hr")}
                </span>
                <span
                  className={`rounded-md border px-2 py-0.5 text-[11px] font-semibold ${deltaToneClass(
                    diff.deltaTotalXp,
                    false,
                    0.5,
                  )}`}
                >
                  {formatSignedDelta(diff.deltaTotalXp, "Total XP/hr")}
                </span>
              </>
            ) : (
              <span className="text-[11px] text-slate-400">
                Rate deltas hidden (time basis differs)
              </span>
            )}
            <span
              className={`rounded-md border px-2 py-0.5 text-[11px] font-semibold ${deltaToneClass(
                diff.deltaDeathPct,
                true,
                0.05,
              )}`}
            >
              {formatSignedDeathPct(diff.deltaDeathPct)}
            </span>
          </div>
        )}
      </div>

      {/* Drawer triggers */}
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          disabled={!currentReport}
          onClick={onOpenHistogram}
          className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-800/90 px-2.5 py-1 text-xs font-medium text-slate-200 transition hover:border-violet-500/60 hover:text-violet-200 disabled:opacity-50"
        >
          <BarChart3 className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
          Distributions &amp; Ledger
        </button>

        <button
          type="button"
          disabled={!currentReport}
          onClick={onOpenStatInspector}
          className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-800/90 px-2.5 py-1 text-xs font-medium text-slate-200 transition hover:border-sky-500/60 hover:text-sky-200 disabled:opacity-50"
        >
          <Sliders className="h-3.5 w-3.5 text-sky-400" aria-hidden="true" />
          Stat Inspector
          {warningCount > 0 && (
            <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-bold text-amber-300">
              <AlertTriangle className="h-3 w-3" aria-hidden="true" />
              {warningCount}
            </span>
          )}
        </button>
      </div>
    </div>
  );
}
