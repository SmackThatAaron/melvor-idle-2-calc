import { goalOutputSummary, goalShortfall, orderGpSummary, preparationXpSummary } from "./goalOutputSummary";
import {
  Activity,
  AlertTriangle,
  BarChart3,
  Clock,
  Coins,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Utensils,
} from "lucide-react";

import {
  formatCompact,
  formatHours,
  formatNumber,
  formatPercent,
  formatRate,
  formatSignedDelta,
} from "../../lib/format";
import type { ChainSimulationReport, NodeReport, RateDenominator } from "../../lib/types";

export interface KpiStripProps {
  report: ChainSimulationReport | null;
  denominator: RateDenominator;
  isStage1Preview: boolean;
  stale?: boolean;
  onOpenHistogram: () => void;
  onOpenStatInspector: () => void;
}

export function formatSignedHours(deltaHours: number): string {
  if (!Number.isFinite(deltaHours)) return "—";
  if (Math.abs(deltaHours) < 1 / 7200) return "0s";
  const sign = deltaHours > 0 ? "+" : "-";
  return `${sign}${formatHours(Math.abs(deltaHours))}`;
}

export function formatSignedDeathPct(deltaPct: number): string {
  if (!Number.isFinite(deltaPct)) return "—";
  const rounded = Math.round(deltaPct * 10) / 10;
  const normalized = Object.is(rounded, -0) || Math.abs(rounded) === 0 ? 0 : rounded;
  const sign = normalized > 0 ? "+" : normalized < 0 ? "-" : "";
  return `${sign}${Math.abs(normalized).toFixed(1)}% Death`;
}

export function hasCombatOrDamageNode(node: NodeReport): boolean {
  if (
    (Number.isFinite(node.death_probability) && node.death_probability > 0) ||
    (Number.isFinite(node.auto_eat_triggers_per_hr) && node.auto_eat_triggers_per_hr > 0) ||
    (Number.isFinite(node.food_per_hr) && node.food_per_hr > 0) ||
    node.lethal_oneshot_warning
  ) {
    return true;
  }
  if (
    typeof node.source_kind === "object" &&
    ("CombatDrop" in node.source_kind ||
      "DungeonReward" in node.source_kind ||
      "CombatAreaReward" in node.source_kind ||
      "SlayerMaster" in node.source_kind ||
      "AgilityReward" in node.source_kind)
  ) {
    return true;
  }
  if (node.skill_id === "MelvorBase:Thieving" || node.skill_id === "MelvorBase:Agility") {
    return true;
  }
  return node.children.some(hasCombatOrDamageNode);
}

export function KpiStrip({
  report,
  denominator,
  isStage1Preview,
  stale = false,
  onOpenHistogram,
  onOpenStatInspector,
}: KpiStripProps) {
  if (!report) {
    return null;
  }

  const effectiveDenominator = report.denominator ?? denominator;
  const shortfall = goalShortfall(report);
  const objectiveSummary = stale ? null : preparationXpSummary(report) ?? orderGpSummary(report);
  const deathProbability = Number.isFinite(report.death_probability)
    ? report.death_probability
    : 0;
  const autoEatTriggersPerHr = Number.isFinite(report.auto_eat_triggers_per_hr)
    ? report.auto_eat_triggers_per_hr
    : 0;
  const foodPerHr = Number.isFinite(report.food_per_hr) ? report.food_per_hr : 0;

  const showSurvivalStrip =
    deathProbability > 0 ||
    autoEatTriggersPerHr > 0 ||
    foodPerHr > 0 ||
    report.lethal_oneshot_warning ||
    hasCombatOrDamageNode(report.root);

  const marginVal = report.opportunity_cost_margin_per_hr;
  const marginToneClass =
    !Number.isFinite(marginVal) || Math.abs(marginVal) < 0.5
      ? "text-slate-300"
      : marginVal > 0
        ? "text-emerald-300"
        : "text-rose-300";

  return (
    <section aria-label="Headline simulation KPIs" className="space-y-2.5">
      {shortfall && <p className="text-sm text-amber-300">{shortfall}</p>}
      {objectiveSummary && <p className="text-sm text-[var(--mi2-text-muted)]">{objectiveSummary}</p>}
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 xl:grid-cols-4">
        {/* Card 1: True Net GP/hr */}
        <div className="mi2-card p-3.5">
          <div className="flex items-center justify-between text-[11px] font-medium text-[var(--mi2-text-muted)]">
            <span className="inline-flex items-center gap-1.5">
              <Coins className="h-3.5 w-3.5 text-[var(--mi2-gold)]" aria-hidden="true" />
              True Net GP/hr
            </span>
            <span className="rounded bg-[var(--mi2-surface-elevated)] px-1.5 py-0.5 text-[10px] text-[var(--mi2-text-muted)]">
              {effectiveDenominator === "ActiveTime" ? "Active Denom" : "Wall-Clock"}
            </span>
          </div>
          <div className="mi2-mono mt-1.5 text-xl font-bold tracking-tight text-[var(--mi2-gold)]">
            {report.blocked_reason ? "Unavailable" : formatRate(report.true_net_gp_per_hr, "GP")}
          </div>
          {!report.blocked_reason && <div className="mt-2 flex flex-wrap items-center justify-between gap-1 text-[11px] text-[var(--mi2-text-muted)] tabular-nums">
            <span>Step-only: {formatRate(report.step_only_gp_per_hr, "GP")}</span>
            <span
              className={`font-medium ${marginToneClass}`}
              title="Opportunity cost margin vs selling raw farmed inputs directly"
            >
              Margin: {formatSignedDelta(report.opportunity_cost_margin_per_hr, "GP/hr")}
            </span>
          </div>}
        </div>

        {/* Card 2: Effective Target XP/hr + Total Multi-Skill XP/hr */}
        <div className="mi2-card p-3.5">
          <div className="flex items-center justify-between text-[11px] font-medium text-[var(--mi2-text-muted)]">
            <span className="inline-flex items-center gap-1.5">
              <Sparkles className="h-3.5 w-3.5 text-[var(--mi2-emerald)]" aria-hidden="true" />
              Effective Target XP/hr
            </span>
            <span className="text-[10px] text-[var(--mi2-text-dim)]">
              {Object.keys(report.xp_by_skill).length} skill(s)
            </span>
          </div>
          <div className="mi2-mono mt-1.5 text-xl font-bold tracking-tight text-[var(--mi2-emerald)]">
            {report.blocked_reason ? "Unavailable" : formatRate(report.effective_target_xp_per_hr, "XP")}
          </div>
          {!report.blocked_reason && <div className="mt-2 flex flex-wrap items-center justify-between gap-1 text-[11px] text-[var(--mi2-text-muted)] tabular-nums">
            <span className="text-[var(--mi2-sky)]">
              Total: {formatRate(report.total_combined_xp_per_hr, "XP")}
            </span>
            <span>Step-only: {formatRate(report.step_only_xp_per_hr, "XP")}</span>
          </div>}
        </div>

        {/* Card 3: Active & Passive Wall-Clock Time */}
        <div className="mi2-card p-3.5">
          <div className="flex items-center justify-between text-[11px] font-medium text-[var(--mi2-text-muted)]">
            <span className="inline-flex items-center gap-1.5">
              <Clock className="h-3.5 w-3.5 text-[var(--mi2-sky)]" aria-hidden="true" />
              Active &amp; Passive Time
            </span>
            <span className="rounded bg-[var(--mi2-sky)]/15 px-1.5 py-0.5 text-[10px] font-semibold text-[#9ec5fc] tabular-nums">
              {goalOutputSummary(report) ?? `Out: ${formatCompact(report.output_quantity)}`}
            </span>
          </div>
          <div className="mi2-mono mt-1.5 flex items-baseline gap-2.5">
            <span
              className={`text-xl font-bold tracking-tight ${
                effectiveDenominator === "ActiveTime"
                  ? "text-[var(--mi2-text)]"
                  : "text-[var(--mi2-text-muted)]"
              }`}
            >
              {formatHours(report.active_hours)}
            </span>
            <span className="text-xs text-[var(--mi2-text-dim)]">active</span>
          </div>
          <div className="mt-2 flex flex-wrap items-center justify-between gap-1 text-[11px] text-[var(--mi2-text-muted)] tabular-nums">
            <span
              className={
                effectiveDenominator === "WallClockMax"
                  ? "font-semibold text-[var(--mi2-gold)]"
                  : "text-[var(--mi2-text-muted)]"
              }
            >
              Passive wall: {formatHours(report.passive_wall_hours)}
            </span>
            <span>Denom: {formatHours(report.denominator_hours)}</span>
            {report.wall_clock_hours != null && report.wall_clock_hours > report.active_hours + 1e-9 && (
              <span>{formatHours(report.wall_clock_hours)} elapsed including waits</span>
            )}
          </div>
        </div>

        {/* Card 4: P10–P90 Distribution Band */}
        <div className="mi2-card p-3.5">
          <div className="flex items-center justify-between text-[11px] font-medium text-[var(--mi2-text-muted)]">
            <span className="inline-flex items-center gap-1.5">
              <BarChart3 className="h-3.5 w-3.5 text-[#a78bfa]" aria-hidden="true" />
              {shortfall ? "P10–P90 per attempt" : "P10–P90 Band"}
            </span>
            <span
              className={`rounded px-1.5 py-0.5 text-[10px] font-semibold tabular-nums ${
                isStage1Preview
                  ? "bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                  : "bg-[var(--mi2-emerald-soft)] text-[var(--mi2-emerald)]"
              }`}
            >
              {isStage1Preview
                ? `Stage 1 (${formatNumber(report.trials_completed)})`
                : `${formatNumber(report.trials_completed)} trials`}
            </span>
          </div>
          <div className="mi2-mono mt-1.5 text-sm font-semibold text-[var(--mi2-text)]">
            {formatHours(report.time_hours_dist.p10)} – {formatHours(report.time_hours_dist.p90)}
          </div>
          <div className="mt-2 flex items-center justify-between gap-1 text-[11px] text-[var(--mi2-text-muted)] tabular-nums">
            {!report.blocked_reason && <span>
              GP: {formatCompact(report.net_gp_per_hr_dist.p10)}–
              {formatCompact(report.net_gp_per_hr_dist.p90)}/hr
            </span>}
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={onOpenHistogram}
                className="font-semibold text-[#c4b5fd] hover:underline"
              >
                Histograms
              </button>
              <button
                type="button"
                onClick={onOpenStatInspector}
                className="font-semibold text-[var(--mi2-sky)] hover:underline"
              >
                Stats
              </button>
            </div>
          </div>
        </div>
      </div>

      {/* Conditional Combat / Auto-Eat & Survival Strip */}
      {showSurvivalStrip && (() => {
        const deathRiskHigh =
          report.lethal_oneshot_warning ||
          !Number.isFinite(report.death_probability) ||
          deathProbability > 0.01;
        const deathRiskWarn = !deathRiskHigh && deathProbability > 0.0001;
        return (
          <div
            data-testid="combat-survival-strip"
            className={`flex flex-wrap items-center justify-between gap-3 rounded-xl border px-3.5 py-2.5 text-xs tabular-nums ${
              deathRiskHigh
                ? "border-rose-500/50 bg-rose-500/10 text-rose-100"
                : deathRiskWarn
                  ? "border-amber-500/45 bg-amber-500/10 text-amber-100"
                  : "border-emerald-500/35 bg-emerald-500/10 text-emerald-100"
            }`}
          >
            <div className="flex flex-wrap items-center gap-4">
              <span className="inline-flex items-center gap-1.5 font-semibold">
                {deathRiskHigh ? (
                  <ShieldAlert className="h-4 w-4 text-rose-400" aria-hidden="true" />
                ) : deathRiskWarn ? (
                  <AlertTriangle className="h-4 w-4 text-amber-400" aria-hidden="true" />
                ) : (
                  <ShieldCheck className="h-4 w-4 text-emerald-400" aria-hidden="true" />
                )}
                Survival &amp; Auto-Eat
              </span>
              <span className="inline-flex items-center gap-1 text-slate-200">
                <Activity className="h-3.5 w-3.5 text-sky-300" aria-hidden="true" />
                Auto-Eat: <strong>{formatCompact(report.auto_eat_triggers_per_hr)}/hr</strong>
              </span>
              <span className="inline-flex items-center gap-1 text-slate-200">
                <Utensils className="h-3.5 w-3.5 text-amber-300" aria-hidden="true" />
                Food: <strong>{formatCompact(report.food_per_hr)}/hr</strong>
              </span>
              <span className="text-slate-200">
                Death Risk:{" "}
                <strong
                  className={
                    deathRiskHigh
                      ? "text-rose-300"
                      : deathRiskWarn
                        ? "text-amber-300"
                        : "text-emerald-300"
                  }
                >
                  {formatPercent(report.death_probability, 2)}
                </strong>
              </span>
            </div>

            {report.lethal_oneshot_warning && (
              <span className="inline-flex items-center gap-1 rounded-md border border-rose-500/60 bg-rose-600/25 px-2 py-0.5 text-[11px] font-bold text-rose-200">
                <AlertTriangle className="h-3.5 w-3.5" aria-hidden="true" />
                Lethal One-Shot Risk (Max hit exceeds Auto-Eat threshold)
              </span>
            )}
          </div>
        );
      })()}
    </section>
  );
}
