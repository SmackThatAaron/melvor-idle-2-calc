import { BarChart3, Coins, Sparkles, Sprout, X } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  formatCompact,
  formatGp,
  formatHours,
  formatNumber,
  formatRate,
  formatSignedDelta,
  formatXp,
  shortEntityId,
} from "../../lib/format";
import {
  MAX_LIVE_SKILL_LEVEL,
  standardLevelFromXp,
  standardXpForLevel,
  type CatalogIndexDto,
  type ChainSimulationReport,
  type DistributionSummary,
  type PlayerProfile,
} from "../../lib/types";
import { resolveIconForEntity } from "./TargetPicker";

export interface HistogramDrawerProps {
  open: boolean;
  report: ChainSimulationReport | null;
  profile: PlayerProfile;
  catalog: CatalogIndexDto | null;
  onClose: () => void;
}

type DistMetricKey = "time" | "netGp" | "targetXp" | "totalXp" | "food";

function clampStartXpForLevel(startLvl: number, rawXp: number | undefined): number {
  const clampedLvl = Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(1, Math.floor(startLvl)));
  const minXp = standardXpForLevel(clampedLvl);
  const candidate = rawXp != null && Number.isFinite(rawXp) ? rawXp : minXp;
  if (clampedLvl >= MAX_LIVE_SKILL_LEVEL) {
    return Math.max(minXp, candidate);
  }
  const nextLvlXp = standardXpForLevel(clampedLvl + 1);
  if (candidate < minXp) return minXp;
  if (candidate >= nextLvlXp) return Math.max(minXp, nextLvlXp - 1);
  return candidate;
}

function DistributionChart({
  title,
  dist,
  formatValue,
  lowerIsBetter = false,
}: {
  title: string;
  dist: DistributionSummary;
  formatValue: (v: number) => string;
  lowerIsBetter?: boolean;
}) {
  const bins = dist.histogram;
  const maxFrac = Math.max(0.01, ...bins.map((b) => (Number.isFinite(b.fraction) ? b.fraction : 0)));
  const isZeroVariance =
    bins.length === 0 ||
    !Number.isFinite(dist.min) ||
    !Number.isFinite(dist.max) ||
    dist.max - dist.min <= 1e-12;

  return (
    <div className="rounded-xl border border-slate-800 bg-slate-950/75 p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-xs font-bold text-slate-100">{title}</h2>
        <span className="text-[11px] text-slate-400 tabular-nums">
          {formatNumber(dist.sample_count)} trials
        </span>
      </div>

      {/* Key Percentile Cards */}
      <div className="mt-2.5 grid grid-cols-2 gap-2 text-xs sm:grid-cols-4 tabular-nums">
        <div className="rounded-lg border border-slate-800 bg-slate-900/90 px-2.5 py-1.5">
          <div className="text-[10px] text-slate-400">Mean</div>
          <div className="font-bold text-slate-100">{formatValue(dist.mean)}</div>
        </div>
        <div className="rounded-lg border border-slate-800 bg-slate-900/90 px-2.5 py-1.5">
          <div className="text-[10px] text-slate-400">P50 (Median)</div>
          <div className="font-bold text-sky-300">{formatValue(dist.p50)}</div>
        </div>
        <div
          className={`rounded-lg border px-2.5 py-1.5 ${
            lowerIsBetter
              ? "border-emerald-500/30 bg-emerald-500/10"
              : "border-amber-500/30 bg-amber-500/10"
          }`}
        >
          <div className={`text-[10px] ${lowerIsBetter ? "text-emerald-300" : "text-amber-300"}`}>
            {lowerIsBetter ? "P10 (Lucky)" : "P10 (Unlucky)"}
          </div>
          <div className={`font-bold ${lowerIsBetter ? "text-emerald-200" : "text-amber-200"}`}>
            {formatValue(dist.p10)}
          </div>
        </div>
        <div
          className={`rounded-lg border px-2.5 py-1.5 ${
            lowerIsBetter
              ? "border-amber-500/30 bg-amber-500/10"
              : "border-emerald-500/30 bg-emerald-500/10"
          }`}
        >
          <div className={`text-[10px] ${lowerIsBetter ? "text-amber-300" : "text-emerald-300"}`}>
            {lowerIsBetter ? "P90 (Unlucky)" : "P90 (Lucky)"}
          </div>
          <div className={`font-bold ${lowerIsBetter ? "text-amber-200" : "text-emerald-200"}`}>
            {formatValue(dist.p90)}
          </div>
        </div>
      </div>

      {/* SVG Histogram Bars */}
      <div className="mt-3">
        {isZeroVariance ? (
          <div className="rounded bg-slate-900 py-6 text-center text-xs text-slate-500">
            Zero variance across simulated trials.
          </div>
        ) : (
          <svg
            viewBox={`0 0 ${Math.max(240, bins.length * 16)} 110`}
            role="img"
            aria-label={`${title} Monte Carlo distribution histogram`}
            className="h-32 w-full"
          >
            {bins.map((bin, idx) => {
              if (bin.count === 0 || !Number.isFinite(bin.fraction) || bin.fraction <= 0) {
                return null;
              }
              const barWidth = Math.max(8, Math.floor(Math.max(240, bins.length * 16) / bins.length) - 3);
              const step = Math.max(240, bins.length * 16) / bins.length;
              const h = Math.max(3, (bin.fraction / maxFrac) * 86);
              const x = idx * step + 1.5;
              const y = 94 - h;
              const mid = (bin.min + bin.max) * 0.5;
              const inCoreBand = mid >= dist.p10 && mid <= dist.p90;
              return (
                <g key={idx}>
                  <rect
                    x={x}
                    y={y}
                    width={barWidth}
                    height={h}
                    rx={2}
                    fill={inCoreBand ? "#38bdf8" : "#475569"}
                    fillOpacity={inCoreBand ? 0.85 : 0.6}
                  >
                    <title>
                      {formatValue(bin.min)} – {formatValue(bin.max)}: {bin.count} trials (
                      {(bin.fraction * 100).toFixed(1)}%)
                    </title>
                  </rect>
                </g>
              );
            })}
            <line x1={0} y1={96} x2={Math.max(240, bins.length * 16)} y2={96} stroke="#334155" strokeWidth={1} />
          </svg>
        )}
        <div className="mt-1 flex justify-between text-[10px] text-slate-400 tabular-nums">
          <span>Min: {formatValue(dist.min)}</span>
          <span>Max: {formatValue(dist.max)}</span>
        </div>
      </div>
    </div>
  );
}

export function HistogramDrawer({
  open,
  report,
  profile,
  catalog,
  onClose,
}: HistogramDrawerProps) {
  const [activeMetric, setActiveMetric] = useState<DistMetricKey>("time");
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const pressedOutsideRef = useRef(false);
  const titleId = useId();

  useEffect(() => {
    const dialog = dialogRef.current;
    if (open) {
      if (dialog && !dialog.open) dialog.showModal();
    } else {
      setActiveMetric("time");
      if (dialog && dialog.open) dialog.close();
    }
  }, [open]);

  // Light-dismiss fallback for WebKitGTK
  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog || typeof HTMLDialogElement === "undefined" || "closedBy" in HTMLDialogElement.prototype) {
      return;
    }
    const isOutside = (e: PointerEvent) => {
      const r = dialog.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    const onDown = (e: PointerEvent) => {
      pressedOutsideRef.current = isOutside(e);
    };
    const onUp = (e: PointerEvent) => {
      if (pressedOutsideRef.current && isOutside(e)) dialog.close();
      pressedOutsideRef.current = false;
    };
    dialog.addEventListener("pointerdown", onDown);
    dialog.addEventListener("pointerup", onUp);
    return () => {
      dialog.removeEventListener("pointerdown", onDown);
      dialog.removeEventListener("pointerup", onUp);
    };
  }, []);

  const skillRows = useMemo(() => {
    if (!report) return [];
    return Object.entries(report.xp_by_skill)
      .filter(([, xp]) => xp > 0)
      .sort((a, b) => b[1] - a[1])
      .map(([skillId, xpGained]) => {
        const skill = catalog?.skills.find((s) => s.id === skillId);
        const start = profile.skills[skillId];
        const startLvl = Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(1, Math.floor(start?.level ?? 1)));
        const startXp = clampStartXpForLevel(startLvl, start?.xp);
        const endLvl = standardLevelFromXp(startXp + xpGained);
        return {
          skillId,
          displayName: skill?.display_name ?? shortEntityId(skillId),
          iconUrl: skill?.icon_url ?? null,
          xpGained,
          xpPerHr: report.xp_per_hr_by_skill[skillId] ?? 0,
          startLvl,
          endLvl,
        };
      });
  }, [report, catalog, profile.skills]);

  const itemNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const item of catalog?.items ?? []) map.set(item.id, item.display_name);
    return map;
  }, [catalog?.items]);

  const closedByAny = { closedby: "any" } as Record<string, string>;

  return (
    <dialog
      ref={dialogRef}
      data-testid="histogram-drawer"
      aria-labelledby={titleId}
      onClose={() => {
        if (dialogRef.current) dialogRef.current.returnValue = "";
        onClose();
      }}
      className="mi2-drawer-dialog w-full max-w-3xl text-slate-100"
      {...closedByAny}
    >
      <div className="flex h-full max-h-[calc(100vh-2rem)] flex-col">
        {/* Drawer Header */}
        <div className="flex items-center justify-between border-b border-slate-700 px-5 py-3.5">
          <div className="flex items-center gap-2">
            <BarChart3 className="h-4 w-4 text-violet-400" aria-hidden="true" />
            <h1 id={titleId} className="text-sm font-bold text-slate-100">
              Distributions, Multi-Skill XP &amp; Cost Ledger
            </h1>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close distributions drawer"
            className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        {/* Scrollable Body */}
        <div className="flex-1 space-y-4 overflow-y-auto p-5">
          {!open ? null : !report ? (
            <p className="text-xs text-slate-400">Run a simulation to inspect distributions.</p>
          ) : (
            <>
              {/* Distribution Switcher */}
              <div
                role="group"
                aria-label="Distribution metric"
                className="inline-flex flex-wrap overflow-hidden rounded-lg border border-slate-700 bg-slate-950 text-xs"
              >
                {(
                  [
                    { id: "time", label: "Total Time" },
                    { id: "netGp", label: "True Net GP/hr" },
                    { id: "targetXp", label: "Effective XP/hr" },
                    { id: "totalXp", label: "Total XP/hr" },
                    { id: "food", label: "Food/hr" },
                  ] as const
                ).map((tab) => (
                  <button
                    key={tab.id}
                    type="button"
                    aria-pressed={activeMetric === tab.id}
                    onClick={() => setActiveMetric(tab.id)}
                    className={`px-3 py-1.5 font-medium transition ${
                      activeMetric === tab.id
                        ? "bg-violet-500/25 text-violet-100"
                        : "text-slate-400 hover:text-slate-200"
                    }`}
                  >
                    {tab.label}
                  </button>
                ))}
              </div>

              {activeMetric === "time" && (
                <DistributionChart
                  title="Total Active / Chain Time"
                  dist={report.time_hours_dist}
                  formatValue={formatHours}
                  lowerIsBetter
                />
              )}
              {activeMetric === "netGp" && (
                <DistributionChart
                  title="True Net GP/hr"
                  dist={report.net_gp_per_hr_dist}
                  formatValue={(v) => formatRate(v, "GP")}
                />
              )}
              {activeMetric === "targetXp" && (
                <DistributionChart
                  title="Effective Target Skill XP/hr"
                  dist={report.target_xp_per_hr_dist}
                  formatValue={(v) => formatRate(v, "XP")}
                />
              )}
              {activeMetric === "totalXp" && (
                <DistributionChart
                  title="Total Multi-Skill XP/hr"
                  dist={report.total_xp_per_hr_dist}
                  formatValue={(v) => formatRate(v, "XP")}
                />
              )}
              {activeMetric === "food" && (
                <DistributionChart
                  title="Food Consumed / hr"
                  dist={report.food_per_hr_dist}
                  formatValue={(v) => `${formatCompact(v)}/hr`}
                  lowerIsBetter
                />
              )}

              {/* Multi-Skill XP & Level Milestones */}
              <div className="rounded-xl border border-slate-800 bg-slate-950/75 p-3.5">
                <div className="mb-2 flex items-center gap-1.5 text-xs font-bold text-slate-100">
                  <Sparkles className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                  Multi-Skill XP &amp; Mid-Run Level Milestones
                </div>
                {skillRows.length === 0 ? (
                  <p className="text-xs text-slate-400">No skill XP gained in this chain.</p>
                ) : (
                  <table className="w-full border-separate border-spacing-0 text-left text-xs tabular-nums">
                    <thead className="text-[11px] text-slate-400 uppercase">
                      <tr>
                        <th scope="col" className="border-b border-slate-800 px-2 py-1.5">
                          Skill
                        </th>
                        <th scope="col" className="border-b border-slate-800 px-2 py-1.5 text-right">
                          XP Gained
                        </th>
                        <th scope="col" className="border-b border-slate-800 px-2 py-1.5 text-right">
                          Effective XP/hr
                        </th>
                        <th scope="col" className="border-b border-slate-800 px-2 py-1.5 text-right">
                          Level Milestone
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      {skillRows.map((row) => (
                        <tr key={row.skillId}>
                          <td className="border-b border-slate-800/60 px-2 py-1.5">
                            <div className="flex items-center gap-2">
                              <GameIcon
                                iconUrl={row.iconUrl}
                                label={row.displayName}
                                size={18}
                                decorative
                              />
                              <span className="font-medium text-slate-100">{row.displayName}</span>
                            </div>
                          </td>
                          <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-emerald-300">
                            +{formatXp(row.xpGained)}
                          </td>
                          <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-200">
                            {formatRate(row.xpPerHr, "XP")}
                          </td>
                          <td className="border-b border-slate-800/60 px-2 py-1.5 text-right">
                            {row.endLvl > row.startLvl ? (
                              <span className="rounded bg-emerald-500/20 px-1.5 py-0.5 text-[11px] font-semibold text-emerald-200">
                                Lv {row.startLvl} → {row.endLvl} (+{row.endLvl - row.startLvl})
                              </span>
                            ) : (
                              <span className="text-slate-400">Lv {row.startLvl}</span>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
              </div>

              {/* GP & Opportunity Cost Ledger */}
              <div className="rounded-xl border border-slate-800 bg-slate-950/75 p-3.5 text-xs tabular-nums">
                <div className="mb-2 flex items-center gap-1.5 font-bold text-slate-100">
                  <Coins className="h-3.5 w-3.5 text-amber-400" aria-hidden="true" />
                  GP &amp; Opportunity Cost Ledger
                </div>
                <dl className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                  <div className="flex justify-between rounded bg-slate-900/90 px-3 py-1.5">
                    <dt className="text-slate-400">Gross Output GP</dt>
                    <dd className="font-semibold text-emerald-300">+{formatGp(report.output_gp)}</dd>
                  </div>
                  <div className="flex justify-between rounded bg-slate-900/90 px-3 py-1.5">
                    <dt className="text-slate-400">Byproduct GP</dt>
                    <dd className="font-semibold text-emerald-300">
                      +{formatGp(report.byproduct_gp)}
                    </dd>
                  </div>
                  <div className="flex justify-between rounded bg-slate-900/90 px-3 py-1.5">
                    <dt className="text-slate-400">Direct Shop GP Cost</dt>
                    <dd className="font-semibold text-rose-300">-{formatGp(report.direct_gp)}</dd>
                  </div>
                  <div className="flex justify-between rounded bg-slate-900/90 px-3 py-1.5">
                    <dt className="text-slate-400">Banked Input Cost</dt>
                    <dd className="font-semibold text-rose-300">-{formatGp(report.banked_gp)}</dd>
                  </div>
                  <div className="flex justify-between rounded bg-slate-900/90 px-3 py-1.5">
                    <dt className="text-slate-400">Non-Self-Farmed Consumables</dt>
                    <dd className="font-semibold text-rose-300">
                      -{formatGp(report.gp_non_self_farmed_consumables)}
                    </dd>
                  </div>
                  <div className="flex justify-between rounded bg-slate-900/90 px-3 py-1.5">
                    <dt className="text-slate-400">Raw Farmed Inputs Value</dt>
                    <dd className="font-semibold text-slate-200">
                      {formatGp(report.raw_farmed_inputs_gp)}
                    </dd>
                  </div>
                  <div className="flex justify-between rounded border border-amber-500/35 bg-amber-500/10 px-3 py-1.5 sm:col-span-2">
                    <dt className="font-semibold text-amber-200">
                      Opportunity Cost Margin (vs Selling Raw)
                    </dt>
                    <dd
                      className={`font-bold ${
                        report.opportunity_cost_margin_total >= 0
                          ? "text-emerald-300"
                          : "text-rose-300"
                      }`}
                    >
                      {formatSignedDelta(report.opportunity_cost_margin_total, "GP")} (
                      {formatSignedDelta(report.opportunity_cost_margin_per_hr, "GP/hr")})
                    </dd>
                  </div>
                </dl>

                {/* Surplus Byproducts & Side Drops */}
                {(Object.keys(report.net_surplus_byproducts).length > 0 ||
                  Object.keys(report.side_drops_credited).length > 0) && (
                  <div className="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
                    {Object.keys(report.net_surplus_byproducts).length > 0 && (
                      <div className="rounded bg-slate-900/80 p-2.5">
                        <div className="mb-1 text-[11px] font-semibold text-slate-300">
                          Net Surplus Byproducts
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {Object.entries(report.net_surplus_byproducts).map(([id, qty]) => (
                            <span
                              key={id}
                              className="inline-flex items-center gap-1 rounded bg-slate-800 px-1.5 py-0.5 text-[11px] text-slate-200"
                            >
                              <GameIcon
                                iconUrl={resolveIconForEntity(catalog, id)}
                                label={itemNameMap.get(id) ?? shortEntityId(id)}
                                size={14}
                                decorative
                              />
                              {itemNameMap.get(id) ?? shortEntityId(id)} ×{formatCompact(qty)}
                            </span>
                          ))}
                        </div>
                      </div>
                    )}

                    {Object.keys(report.side_drops_credited).length > 0 && (
                      <div className="rounded bg-slate-900/80 p-2.5">
                        <div className="mb-1 text-[11px] font-semibold text-slate-300">
                          Side Drops Credited to Chain
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {Object.entries(report.side_drops_credited).map(([id, qty]) => (
                            <span
                              key={id}
                              className="inline-flex items-center gap-1 rounded bg-emerald-500/10 px-1.5 py-0.5 text-[11px] text-emerald-200"
                            >
                              <GameIcon
                                iconUrl={resolveIconForEntity(catalog, id)}
                                label={itemNameMap.get(id) ?? shortEntityId(id)}
                                size={14}
                                decorative
                              />
                              {itemNameMap.get(id) ?? shortEntityId(id)} ×{formatCompact(qty)}
                            </span>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                )}

                {(report.displaced_farming_plots.length > 0 ||
                  report.displaced_ranching_lands.length > 0) && (
                  <div className="mt-3 flex items-start gap-2 rounded border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-200">
                    <Sprout className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                    <span>
                      Displaced global passive buff slots:{" "}
                      {[...report.displaced_farming_plots, ...report.displaced_ranching_lands]
                        .map(shortEntityId)
                        .join(", ")}
                    </span>
                  </div>
                )}
              </div>
            </>
          )}
        </div>
      </div>
    </dialog>
  );
}
