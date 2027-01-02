import {
  AlertTriangle,
  CalendarClock,
  CheckCircle2,
  Clock,
  Coins,
  RefreshCw,
  ShieldAlert,
  SlidersHorizontal,
  Sparkles,
  Sprout,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  formatAfkScheduleSummary,
  formatCompact,
  formatHours,
  formatNumber,
  formatPercent,
  formatSignedDelta,
  shortEntityId,
} from "../../lib/format";
import { cancelSim, optimizeAfkSchedule } from "../../lib/ipc";
import {
  buildAfkScheduleCacheKey,
  formatCacheAge,
  getCachedAfkSchedule,
  setCachedAfkSchedule,
  subscribeSimCache,
} from "../../lib/simCache";
import { acquireForegroundSim, type ForegroundReleaseFn } from "../../lib/simScheduler";
import type {
  BlockSupplies,
  AfkScheduleReport,
  BlockStockRequirement,
  CatalogIndexDto,
  ChainRequest,
  ChainSimulationReport,
  PlayerProfile,
} from "../../lib/types";
import { resolveIconForEntity } from "./TargetPicker";

function stockName(id: string, catalog: CatalogIndexDto | null) {
  if (id === "MelvorBase:GP" || id === "MelvorBase:GoldPieces") return "GP";
  return catalog?.items.find(item => item.id === id)?.display_name ?? shortEntityId(id);
}

function stockList(stock: Record<string, number>, catalog: CatalogIndexDto | null) {
  return Object.entries(stock).map(([id, qty]) =>
    `${formatNumber(qty)} ${stockName(id, catalog)}`).join(", ") || "None";
}

function meanQuantity(value: number) {
  return value > 0 && value < 0.01 ? "<0.01" : formatNumber(value, Number.isInteger(value) ? 0 : 2);
}

function SupplyForecast({ supply, catalog }: {
  supply: BlockSupplies;
  catalog: CatalogIndexDto | null;
}) {
  const ids = Object.keys({ ...supply.mean, ...supply.recommended });
  const danger = supply.lethal_hit || supply.deaths > 0 || (supply.calibration_deaths ?? 0) > 0;
  const stocked = supply.stocked_starts ?? 0;
  const starts = supply.replay_trials ?? 0;
  const coverageMet = supply.trials > 0 && supply.covered * 100 >= 95 * supply.trials;
  const buffer = Object.fromEntries(ids.map(id =>
    [id, Math.max(0, (supply.recommended[id] ?? 0) - (supply.mean[id] ?? 0))] as const
  ).filter(([, qty]) => qty > 0));
  const duration = (hours?: number | null) => hours == null ? "unknown" : formatHours(hours);
  return (
    <section className="mt-3 space-y-1.5 border-t border-slate-800 pt-2 text-[11px] text-slate-300">
      <h3 className="font-semibold text-slate-100">Joint supply check · 95% target</h3>
      <p className={supply.meets_target ? "text-sky-200" : "text-amber-200"}>
        {supply.trials > 0
          ? `${supply.covered}/${supply.trials} independent trials had enough of every supply. ${coverageMet ? "Supply target met" : "Supply target missed"}.`
          : "Coverage unverified."}
      </p>
      {starts > 0 && (
        <p className={stocked === starts ? "text-slate-300" : "font-medium text-amber-200"}>
          After shop orders, {stocked}/{starts} simulated starts had the full tested stock in the bank.
          {stocked < starts && " Prepare the shortfall before going AFK."}
        </p>
      )}
      <p>Have shows what remains after setting aside earlier blocks’ tested supplies and paying their prep costs. Add is the shortfall for this block. This estimate excludes drops and unused supplies from earlier play.</p>
      {ids.length > 0 && (
        <div className="overflow-x-auto">
          <table className="w-full text-right tabular-nums">
            <thead className="text-slate-400">
              <tr><th className="text-left">Supply</th><th>Have</th><th>Mean</th><th>Tested</th><th>Add</th></tr>
            </thead>
            <tbody>
              {ids.map(id => {
                const have = supply.available[id] ?? 0;
                const tested = supply.recommended[id] ?? 0;
                const add = Math.max(0, tested - have);
                return (
                  <tr key={id}>
                    <th scope="row" className="pr-2 text-left font-normal">{stockName(id, catalog)}</th>
                    <td>{formatNumber(have)}</td>
                    <td>{formatNumber(supply.mean[id] ?? 0)}</td>
                    <td>{formatNumber(tested)}</td>
                    <td className={add ? "text-amber-200" : ""}>{formatNumber(add)}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      {Object.keys(buffer).length > 0 && (
        <p>Buffer above mean · {stockList(buffer, catalog)}</p>
      )}
      {supply.prep_spent && Object.keys(supply.prep_spent).length > 0 && (
        <p>Prep payments and bank withdrawals · {stockList(supply.prep_spent, catalog)}
          {supply.extra_spent && Object.keys(supply.extra_spent).length > 0 &&
            <> · Extra over mean {stockList(supply.extra_spent, catalog)}</>}
        </p>
      )}
      <p>Estimated prep · Mean {duration(supply.mean_prep_hours)} · Tested {duration(supply.prep_hours)}
        {" "}· Extra {duration(supply.extra_prep_hours)} over mean. This quote includes possible shop orders. The timeline already counts any purchases it made.</p>
      {danger && (
        <p className="font-semibold text-rose-300">
          Avoid AFK. {supply.lethal_hit && "A single hit can be lethal. "}
          {(supply.calibration_deaths ?? 0) > 0 && `Deaths with ample supplies: ${supply.calibration_deaths}. `}
          {supply.deaths > 0 && (supply.trials > 0
            ? `Deaths in validation: ${supply.deaths}.`
            : "A death stopped the supply check.")}
        </p>
      )}
      {supply.warnings.map((warning, i) => <p key={i} className="text-amber-200">{warning}</p>)}
    </section>
  );
}

interface InFlightAfkRun {
  cacheKey: string;
  profileId: string;
  promise: Promise<AfkScheduleReport>;
  subscribers: number;
}

// Coordinate concurrent AfkTimelineTab instances (e.g. afkFocus preset) so they
// share one in-flight optimizeAfkSchedule request on SimChannel::AfkSchedule and
// only cancel the backend channel when the last active subscriber detaches.
let activeAfkRun: InFlightAfkRun | null = null;

export interface AfkTimelineTabProps {
  chainRequest: ChainRequest | null;
  report: ChainSimulationReport | null;
  profile: PlayerProfile;
  catalog: CatalogIndexDto | null;
  isChainRunning?: boolean;
  onOpenAfkScheduleModal: () => void;
}

export function AfkTimelineTab({
  chainRequest,
  report,
  profile,
  catalog,
  isChainRunning = false,
  onOpenAfkScheduleModal,
}: AfkTimelineTabProps) {
  const [fetchedBundle, setFetchedBundle] = useState<{
    request: ChainRequest;
    catalog: CatalogIndexDto | null;
    report: AfkScheduleReport;
  } | null>(null);
  const [loading, setLoading] = useState(false);
  const [cachedFromAtMs, setCachedFromAtMs] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [balanceView, setBalanceView] = useState<"balanced" | "baseline">("balanced");

  const isMountedRef = useRef(true);
  const loadingRef = useRef(false);
  const forceRefreshingRef = useRef(false);
  const reqSeqRef = useRef(0);
  const subscribedRunRef = useRef<InFlightAfkRun | null>(null);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);

  const releaseForegroundSlot = useCallback(() => {
    if (foregroundReleaseRef.current) {
      const release = foregroundReleaseRef.current;
      foregroundReleaseRef.current = null;
      release();
    }
  }, []);

  const detachActiveRun = useCallback((allowCancel = true) => {
    const run = subscribedRunRef.current;
    if (!run) return;
    subscribedRunRef.current = null;
    run.subscribers = Math.max(0, run.subscribers - 1);
    if (allowCancel && run.subscribers === 0 && activeAfkRun === run) {
      activeAfkRun = null;
      void cancelSim("afk_schedule").catch(() => {});
    }
  }, []);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      loadingRef.current = false;
      forceRefreshingRef.current = false;
      reqSeqRef.current += 1;
      releaseForegroundSlot();
      detachActiveRun(true);
    };
  }, [releaseForegroundSlot, detachActiveRun]);

  const effectiveSchedule = chainRequest?.afk_schedule ?? profile.afk_schedule;

  const fundedRequest = useMemo(
    () =>
      chainRequest && {
        ...chainRequest,
        afk_schedule: effectiveSchedule,
        fund_gp: true,
        use_bank_for_submaterials: chainRequest.no_bank_consumables
          ? false
          : (chainRequest.use_bank_for_submaterials ?? true),
      },
    [chainRequest, effectiveSchedule],
  );

  const currentCacheKey = useMemo(
    () =>
      fundedRequest
        ? buildAfkScheduleCacheKey(fundedRequest, effectiveSchedule, catalog)
        : null,
    [fundedRequest, effectiveSchedule, catalog],
  );

  const matchedFetchedReport =
    fetchedBundle &&
    fetchedBundle.request === fundedRequest &&
    fetchedBundle.catalog === catalog
      ? fetchedBundle.report
      : null;

  const activeAfkReport = matchedFetchedReport ?? report?.afk_schedule_report ?? null;

  const runOptimize = useCallback(
    async (forceRefresh = false) => {
      if (!fundedRequest || !currentCacheKey) return;
      const reqSnapshot = fundedRequest;
      const schedSnapshot = effectiveSchedule;
      const cacheKey = currentCacheKey;
      const lookup = forceRefresh ? null : getCachedAfkSchedule(cacheKey);

      if (lookup && lookup.profileId === reqSnapshot.profile.id) {
        reqSeqRef.current += 1;
        loadingRef.current = false;
        forceRefreshingRef.current = false;
        detachActiveRun(true);
        releaseForegroundSlot();
        setFetchedBundle({
          request: reqSnapshot,
          catalog,
          report: lookup.value,
        });
        setCachedFromAtMs(lookup.savedAtMs);
        setLoading(false);
        setError(null);
        return;
      }

      setCachedFromAtMs(null);
      const seq = ++reqSeqRef.current;
      loadingRef.current = true;
      forceRefreshingRef.current = forceRefresh;
      setLoading(true);
      setError(null);
      const release = acquireForegroundSim();
      const prevRelease = foregroundReleaseRef.current;
      foregroundReleaseRef.current = release;
      prevRelease?.();

      let run: InFlightAfkRun;
      if (
        !forceRefresh &&
        activeAfkRun &&
        activeAfkRun.cacheKey === cacheKey &&
        activeAfkRun.profileId === reqSnapshot.profile.id
      ) {
        if (subscribedRunRef.current !== activeAfkRun) {
          detachActiveRun(true);
          activeAfkRun.subscribers += 1;
          subscribedRunRef.current = activeAfkRun;
        }
        run = activeAfkRun;
      } else {
        detachActiveRun(false);
        const created: InFlightAfkRun = {
          cacheKey,
          profileId: reqSnapshot.profile.id,
          promise: optimizeAfkSchedule({
            chain_request: reqSnapshot,
            schedule: schedSnapshot,
          }),
          subscribers: 1,
        };
        activeAfkRun = created;
        subscribedRunRef.current = created;
        void created.promise.then(
          () => {
            if (activeAfkRun === created) activeAfkRun = null;
          },
          () => {
            if (activeAfkRun === created) activeAfkRun = null;
          },
        );
        run = created;
      }

      try {
        const res = await run.promise;
        if (subscribedRunRef.current === run) {
          subscribedRunRef.current = null;
          run.subscribers = Math.max(0, run.subscribers - 1);
        }
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        loadingRef.current = false;
        forceRefreshingRef.current = false;
        setCachedAfkSchedule(cacheKey, reqSnapshot.profile.id, res);
        setCachedFromAtMs(null);
        setFetchedBundle({
          request: reqSnapshot,
          catalog,
          report: res,
        });
        setLoading(false);
      } catch (err) {
        if (subscribedRunRef.current === run) {
          subscribedRunRef.current = null;
          run.subscribers = Math.max(0, run.subscribers - 1);
        }
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        loadingRef.current = false;
        forceRefreshingRef.current = false;
        setLoading(false);
        const msg = err instanceof Error ? err.message : String(err);
        if (/cancelled/i.test(msg)) {
          return;
        }
        setError(msg);
      } finally {
        if (foregroundReleaseRef.current === release) {
          foregroundReleaseRef.current = null;
        }
        release();
      }
    },
    [fundedRequest, effectiveSchedule, catalog, currentCacheKey, detachActiveRun, releaseForegroundSlot],
  );

  // Live-hydrate if another AfkTimelineTab instance or background run populates the afk cache bucket.
  useEffect(() => {
    if (!currentCacheKey || !fundedRequest || report?.afk_schedule_report) return;
    return subscribeSimCache((bucket, key) => {
      if (bucket !== "afk" || key !== currentCacheKey) return;
      if (forceRefreshingRef.current) return;
      const hit = getCachedAfkSchedule(currentCacheKey);
      if (!hit || hit.profileId !== fundedRequest.profile.id || !isMountedRef.current) return;
      reqSeqRef.current += 1;
      loadingRef.current = false;
      detachActiveRun(false);
      releaseForegroundSlot();
      setFetchedBundle({
        request: fundedRequest,
        catalog,
        report: hit.value,
      });
      setCachedFromAtMs(hit.savedAtMs);
      setLoading(false);
      setError(null);
    });
  }, [
    currentCacheKey,
    fundedRequest,
    catalog,
    report?.afk_schedule_report,
    detachActiveRun,
    releaseForegroundSlot,
  ]);

  // Auto-optimize on tab mount / request update if ChainSimulationReport did not already include it.
  // In AfkSchedule mode the parent chain simulation owns AFK schedule optimization, so never
  // auto-launch optimizeAfkSchedule here (including during settleTimer debounce or after cancel).
  useEffect(() => {
    if (report?.afk_schedule_report || !chainRequest || chainRequest.mode === "AfkSchedule") {
      setCachedFromAtMs(null);
      reqSeqRef.current += 1;
      loadingRef.current = false;
      forceRefreshingRef.current = false;
      releaseForegroundSlot();
      detachActiveRun(true);
      setFetchedBundle(null);
      setError(null);
      setLoading(false);
      return;
    }
    void runOptimize();
  }, [
    report?.afk_schedule_report,
    chainRequest,
    runOptimize,
    releaseForegroundSlot,
    detachActiveRun,
  ]);

  const skillNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const s of catalog?.skills ?? []) {
      map.set(s.id, s.display_name);
    }
    return map;
  }, [catalog?.skills]);

  const hasBaseline = Boolean(activeAfkReport?.baseline_evaluation);
  const showingBaseline =
    balanceView === "baseline" && Boolean(activeAfkReport?.baseline_evaluation);

  const displaySummary = useMemo(() => {
    if (!activeAfkReport) return null;
    const base = showingBaseline ? activeAfkReport.baseline_evaluation : null;
    if (base) {
      return {
        blocks: base.blocks,
        orders: base.shop_orders ?? [],
        cycleHours: base.cycle_hours,
        totalActiveHours: base.total_active_hours,
        totalIdleWasteHours: base.total_idle_waste_hours,
        idleWasteFraction: base.idle_waste_fraction,
        trueXpPerDay: base.true_target_xp_per_day,
        trueTotalXpPerDay: base.true_total_xp_per_day,
        trueNetGpPerDay: base.true_net_gp_per_day,
        passiveAligned: base.passive_wall_hours_aligned,
        maxDeathProb: base.max_death_probability,
        shortfallWarnings: base.p90_shortfall_warnings,
      };
    }
    return {
      blocks: activeAfkReport.blocks,
      orders: activeAfkReport.shop_orders ?? [],
      cycleHours: activeAfkReport.cycle_hours,
      totalActiveHours: activeAfkReport.total_active_hours,
      totalIdleWasteHours: activeAfkReport.total_idle_waste_hours,
      idleWasteFraction: activeAfkReport.idle_waste_fraction,
      trueXpPerDay: activeAfkReport.true_xp_per_day,
      trueTotalXpPerDay: activeAfkReport.true_total_xp_per_day,
      trueNetGpPerDay: activeAfkReport.true_net_gp_per_day,
      passiveAligned: activeAfkReport.passive_wall_hours_aligned,
      maxDeathProb: activeAfkReport.max_death_probability,
      shortfallWarnings: activeAfkReport.p90_shortfall_warnings,
    };
  }, [activeAfkReport, showingBaseline]);

  const allStockChecks = useMemo<
    Array<{ blockIndex: number; blockHours: number; req: BlockStockRequirement }>
  >(() => {
    if (!displaySummary) return [];
    const list: Array<{ blockIndex: number; blockHours: number; req: BlockStockRequirement }> = [];
    for (const blk of displaySummary.blocks) {
      for (const req of blk.stock_requirements) {
        list.push({ blockIndex: blk.block_index, blockHours: blk.block_hours, req });
      }
    }
    return list;
  }, [displaySummary]);

  const targetXpPerDayGain = activeAfkReport
    ? activeAfkReport.baseline_evaluation
      ? activeAfkReport.true_xp_per_day -
        activeAfkReport.baseline_evaluation.true_target_xp_per_day
      : activeAfkReport.xp_per_day_gain
    : 0;
  const netGpPerDayGain = activeAfkReport
    ? activeAfkReport.baseline_evaluation
      ? activeAfkReport.true_net_gp_per_day -
        activeAfkReport.baseline_evaluation.true_net_gp_per_day
      : activeAfkReport.net_gp_per_day_gain
    : 0;
  const waitingForParentAfk = Boolean(chainRequest?.mode === "AfkSchedule" && isChainRunning);

  return (
    <div data-testid="afk-timeline-panel" className="space-y-3.5">
      {/* Header Controls */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/70 px-3.5 py-2.5 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <CalendarClock className="h-4 w-4 text-[var(--mi2-gold)]" aria-hidden="true" />
          <span className="font-semibold text-[var(--mi2-text)]">AFK Check-In Schedule:</span>
          <span className="mi2-mono rounded-md border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2 py-0.5 font-semibold text-[#f5d388]">
            {formatAfkScheduleSummary(
              activeAfkReport?.schedule ?? profile.afk_schedule,
              activeAfkReport?.offline_cap_hours ?? profile.offline_cap_hours,
            )}
          </span>
          <button
            type="button"
            onClick={onOpenAfkScheduleModal}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface-elevated)] px-2.5 py-1 text-xs font-medium text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)] hover:text-[#f5d388]"
          >
            <SlidersHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
            Edit AFK Schedule
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {hasBaseline && (
            <div
              role="group"
              aria-label="AFK schedule balancing mode"
              className="inline-flex overflow-hidden rounded-md border border-slate-700 bg-slate-950"
            >
              <button
                type="button"
                aria-pressed={balanceView === "balanced"}
                onClick={() => setBalanceView("balanced")}
                className={`px-2.5 py-1 text-xs font-medium transition ${
                  balanceView === "balanced"
                    ? "bg-emerald-500/20 text-emerald-200"
                    : "text-slate-400 hover:text-slate-200"
                }`}
              >
                Auto-Balanced
              </button>
              <button
                type="button"
                aria-pressed={balanceView === "baseline"}
                onClick={() => setBalanceView("baseline")}
                className={`px-2.5 py-1 text-xs font-medium transition ${
                  balanceView === "baseline"
                    ? "bg-slate-700 text-slate-100"
                    : "text-slate-400 hover:text-slate-200"
                }`}
              >
                Unbalanced Baseline
              </button>
            </div>
          )}

          {matchedFetchedReport && cachedFromAtMs !== null && !loading && (
            <span
              data-testid="afk-cache-badge"
              className="rounded border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 text-[10.5px] font-medium text-emerald-200"
            >
              Cached · {formatCacheAge(cachedFromAtMs)}
            </span>
          )}
          <button
            type="button"
            disabled={loading || waitingForParentAfk || !chainRequest}
            onClick={() => void runOptimize(true)}
            className="inline-flex items-center gap-1 rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 hover:bg-slate-700 disabled:opacity-50"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${loading ? "animate-spin text-amber-300" : ""}`}
              aria-hidden="true"
            />
            {loading ? "Optimizing…" : "Re-Optimize"}
          </button>
        </div>
      </div>

      {chainRequest?.preview_locked && (
        <p className="text-xs text-amber-200">What-if preview · Locked actions may be included.</p>
      )}

      {error && (
        <div
          role="alert"
          className="rounded-xl border border-rose-500/45 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
        >
          AFK schedule optimization failed: {error}
        </div>
      )}

      {(loading || waitingForParentAfk) && !displaySummary && (
        <div className="flex items-center justify-center gap-2 rounded-xl border border-slate-800 bg-slate-900/60 py-10 text-xs text-slate-400">
          <RefreshCw className="h-4 w-4 animate-spin text-amber-400" aria-hidden="true" />
          Auto-balancing supply chain across your AFK check-in blocks…
        </div>
      )}

      {!loading && !waitingForParentAfk && !error && !displaySummary && chainRequest && (
        <div
          data-testid="afk-cancelled-empty-state"
          className="flex flex-col items-center justify-center gap-2 rounded-xl border border-slate-800 bg-slate-900/60 px-4 py-10 text-center text-xs text-slate-400"
        >
          <span>Cancelled — click Re-Optimize</span>
          <button
            type="button"
            onClick={() => void runOptimize(true)}
            className="inline-flex items-center gap-1 rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 hover:bg-slate-700"
          >
            <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
            Re-Optimize
          </button>
        </div>
      )}

      {displaySummary && activeAfkReport && (
        <>
          <p className="text-xs text-slate-400">
            Daily rates average simulated runs and scale the cycle to 24 hours. Repeating it may require replenishing stock.
            When earlier yields vary, shop receipts and prep quotes follow one simulated run.
          </p>
          {/* AFK Daily Headline Cards */}
          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 xl:grid-cols-4 tabular-nums">
            <div className="rounded-xl border border-slate-800 bg-slate-900/80 p-3.5">
              <div className="flex items-center justify-between text-[11px] text-slate-400">
                <span className="inline-flex items-center gap-1">
                  <Sparkles className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                  True XP / Day
                </span>
                {!showingBaseline &&
                  Number.isFinite(targetXpPerDayGain) &&
                  Math.abs(targetXpPerDayGain) >= 0.5 && (
                    <span
                      data-testid="afk-xp-gain-badge"
                      className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${
                        targetXpPerDayGain > 0
                          ? "bg-emerald-500/15 text-emerald-300"
                          : "bg-rose-500/20 text-rose-200"
                      }`}
                    >
                      {formatSignedDelta(targetXpPerDayGain, "XP/d")}
                    </span>
                  )}
              </div>
              <div className="mt-1.5 text-lg font-bold text-emerald-300">
                {formatCompact(displaySummary.trueXpPerDay)} XP/day
              </div>
              <div className="mt-1 text-[11px] text-slate-400">
                Total multi-skill: {formatCompact(displaySummary.trueTotalXpPerDay)} XP/day
              </div>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/80 p-3.5">
              <div className="flex items-center justify-between text-[11px] text-slate-400">
                <span className="inline-flex items-center gap-1">
                  <Coins className="h-3.5 w-3.5 text-amber-400" aria-hidden="true" />
                  True Net GP / Day
                </span>
                {!showingBaseline &&
                  Number.isFinite(netGpPerDayGain) &&
                  Math.abs(netGpPerDayGain) >= 0.5 && (
                    <span
                      data-testid="afk-gp-gain-badge"
                      className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${
                        netGpPerDayGain > 0
                          ? "bg-emerald-500/15 text-emerald-300"
                          : "bg-rose-500/20 text-rose-200"
                      }`}
                    >
                      {formatSignedDelta(netGpPerDayGain, "GP/d")}
                    </span>
                  )}
              </div>
              <div className="mt-1.5 text-lg font-bold text-amber-300">
                {formatCompact(displaySummary.trueNetGpPerDay)} GP/day
              </div>
              <div className="mt-1 text-[11px] text-slate-400">
                Cycle length: {formatHours(displaySummary.cycleHours)}
              </div>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/80 p-3.5">
              <div className="flex items-center justify-between text-[11px] text-slate-400">
                <span className="inline-flex items-center gap-1">
                  <Clock className="h-3.5 w-3.5 text-sky-400" aria-hidden="true" />
                  Idle Waste
                </span>
                <span
                  className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${
                    displaySummary.idleWasteFraction > 0.15
                      ? "bg-rose-500/20 text-rose-200"
                      : displaySummary.idleWasteFraction > 0.02
                        ? "bg-amber-500/20 text-amber-200"
                        : "bg-emerald-500/15 text-emerald-300"
                  }`}
                >
                  {formatPercent(displaySummary.idleWasteFraction, 1)} idle
                </span>
              </div>
              <div className="mt-1.5 text-lg font-bold text-slate-100">
                {formatHours(displaySummary.totalIdleWasteHours)}
              </div>
              <div className="mt-1 text-[11px] text-slate-400">
                Active: {formatHours(displaySummary.totalActiveHours)}
                {!showingBaseline &&
                  Number.isFinite(activeAfkReport.idle_waste_saved_hours) &&
                  activeAfkReport.idle_waste_saved_hours > 1 / 7200 && (
                    <span className="ml-1.5 text-emerald-300">
                      (saved {formatHours(activeAfkReport.idle_waste_saved_hours)})
                    </span>
                  )}
                {!showingBaseline &&
                  Number.isFinite(activeAfkReport.idle_waste_saved_hours) &&
                  activeAfkReport.idle_waste_saved_hours < -1 / 7200 && (
                    <span className="ml-1.5 text-rose-300">
                      (+{formatHours(Math.abs(activeAfkReport.idle_waste_saved_hours))} idle)
                    </span>
                  )}
              </div>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/80 p-3.5">
              <div className="flex items-center justify-between text-[11px] text-slate-400">
                <span className="inline-flex items-center gap-1">
                  <Sprout className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                  Farming &amp; Ranching Align
                </span>
                {displaySummary.blocks.some(b => b.lethal_hit) && (
                  <span className="inline-flex items-center gap-1 text-rose-200">
                    <ShieldAlert className="h-3 w-3" aria-hidden="true" /> Lethal hit possible
                  </span>
                )}
                {displaySummary.maxDeathProb > 0 && (
                  <span className="inline-flex items-center gap-0.5 rounded bg-rose-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-rose-200">
                    <ShieldAlert className="h-3 w-3" aria-hidden="true" />
                    Peak block death risk {formatPercent(displaySummary.maxDeathProb, 1)}
                  </span>
                )}
              </div>
              <div className="mt-1.5 text-lg font-bold text-emerald-200">
                {formatHours(displaySummary.passiveAligned)}
              </div>
              <div className="mt-1 text-[11px] text-slate-400">
                Passive check-in harvest hours aligned
              </div>
            </div>
          </div>

          {/* Visual Timeline Bar */}
          <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3.5">
            <div className="mb-2 flex items-center justify-between text-xs">
              <span className="font-semibold text-slate-200">
                Block-by-Block Cycle Timeline ({formatHours(displaySummary.cycleHours)})
              </span>
              <div className="flex items-center gap-3 text-[11px] text-slate-400">
                <span className="inline-flex items-center gap-1">
                  <span className="h-2.5 w-2.5 rounded-sm bg-emerald-500/80" /> Active
                </span>
                <span className="inline-flex items-center gap-1">
                  <span className="h-2.5 w-2.5 rounded-sm bg-amber-500/80" /> Idle Waste
                </span>
                <span className="inline-flex items-center gap-1">
                  <span className="h-2.5 w-2.5 rounded-sm bg-rose-500/80" /> Offline Cap
                </span>
              </div>
            </div>

            <div className="flex h-10 w-full overflow-hidden rounded-lg border border-slate-700 bg-slate-950">
              {displaySummary.blocks.map((blk) => {
                const widthPct =
                  displaySummary.cycleHours > 0
                    ? (blk.block_hours / displaySummary.cycleHours) * 100
                    : 100 / Math.max(1, displaySummary.blocks.length);
                const activePct =
                  blk.block_hours > 0 ? Math.min(100, (blk.active_hours_used / blk.block_hours) * 100) : 0;
                const capPct =
                  blk.block_hours > 0
                    ? Math.min(100 - activePct, (blk.offline_cap_waste_hours / blk.block_hours) * 100)
                    : 0;
                const idlePct = Math.max(0, 100 - activePct - capPct);

                return (
                  <div
                    key={blk.block_index}
                    style={{ width: `${widthPct}%` }}
                    title={`Block ${blk.block_index + 1} (${formatHours(blk.block_hours)}): ${blk.activity_label}`}
                    className="relative flex h-full flex-col justify-between border-r border-slate-800 last:border-r-0"
                  >
                    <div className="flex h-full w-full">
                      <div style={{ width: `${activePct}%` }} className="bg-emerald-500/35" />
                      <div style={{ width: `${idlePct}%` }} className="bg-amber-500/35" />
                      <div style={{ width: `${capPct}%` }} className="bg-rose-500/35" />
                    </div>
                    <div className="pointer-events-none absolute inset-0 flex items-center justify-between px-2 text-[11px] font-semibold text-slate-100">
                      <span className="truncate">
                        [{formatHours(blk.block_hours)}] {blk.activity_label}
                      </span>
                    </div>
                  </div>
                );
              })}
            </div>

            {/* Block Assignment Cards */}
            <div className="mt-3 grid grid-cols-1 gap-2.5 lg:grid-cols-3">
              {displaySummary.blocks.map((blk) => {
                const iconUrl = resolveIconForEntity(catalog, blk.item_id, blk.skill_id);
                const output = Object.entries(blk.items_produced)
                  .filter(([, qty]) => qty > 0)
                  .sort(([a, n], [b, m]) =>
                    Number(b === blk.item_id) - Number(a === blk.item_id) || m - n,
                  );
                return (
                  <div
                    key={blk.block_index}
                    className="rounded-lg border border-slate-800 bg-slate-950/75 p-3 text-xs"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <GameIcon iconUrl={iconUrl} label={blk.activity_label} size={22} decorative />
                        <div className="min-w-0">
                          <div className="text-[11px] font-semibold text-amber-300 tabular-nums">
                            Block {blk.block_index + 1} · {formatHours(blk.block_hours)}
                          </div>
                          <div className="truncate font-semibold text-slate-100">
                            {blk.activity_label}
                          </div>
                        </div>
                      </div>
                      {blk.is_input_bounded && (
                        <span className="shrink-0 rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-sky-200">
                          Input-Bounded
                        </span>
                      )}
                    </div>

                    <div className="mt-2.5 grid grid-cols-2 gap-1.5 text-[11px] tabular-nums">
                      <div className="rounded bg-slate-900 px-2 py-1">
                        <span className="text-slate-400">Active: </span>
                        <strong className="text-emerald-300">
                          {formatHours(blk.active_hours_used)}
                        </strong>
                      </div>
                      <div className="rounded bg-slate-900 px-2 py-1">
                        <span className="text-slate-400">Idle: </span>
                        <strong
                          className={
                            blk.idle_waste_hours > 0 ? "text-amber-300" : "text-slate-200"
                          }
                        >
                          {formatHours(blk.idle_waste_hours)}
                        </strong>
                      </div>
                      <div className="rounded bg-slate-900 px-2 py-1">
                        <span className="text-slate-400">Net GP: </span>
                        <strong className="text-amber-200">{formatCompact(blk.net_gp)}</strong>
                      </div>
                      <div className="rounded bg-slate-900 px-2 py-1">
                        <span className="text-slate-400">Death: </span>
                        <strong
                          className={
                            blk.lethal_hit || blk.death_probability > 0 ? "text-rose-300" : "text-slate-200"
                          }
                        >
                          {formatPercent(blk.death_probability, 1)}
                          {blk.lethal_hit && " sampled · lethal hit possible"}
                        </strong>
                      </div>
                    </div>

                    {blk.completed_actions != null && (
                      <p className="mt-2 text-[11px] text-slate-300 tabular-nums">
                        Average completed actions {meanQuantity(blk.completed_actions)}
                      </p>
                    )}
                    {output.length > 0 && (
                      <details className="mt-1 text-[11px] text-slate-300 tabular-nums">
                        <summary className="cursor-pointer">
                          Average output · {meanQuantity(output[0][1])} {stockName(output[0][0], catalog)}
                          {output.length > 1 && ` + ${output.length - 1} more`}
                        </summary>
                        <ul className="mt-1 space-y-0.5 pl-3">
                          {output.map(([id, qty]) => (
                            <li key={id}>{meanQuantity(qty)} {stockName(id, catalog)}</li>
                          ))}
                        </ul>
                      </details>
                    )}
                    {Object.keys(blk.xp_by_skill).length > 0 && (
                      <div className="mt-2 flex flex-wrap gap-1 text-[10px] tabular-nums">
                        {Object.entries(blk.xp_by_skill).map(([sid, xp]) => (
                          <span
                            key={sid}
                            className="rounded bg-emerald-500/10 px-1.5 py-0.5 text-emerald-300"
                          >
                            {skillNameMap.get(sid) ?? shortEntityId(sid)} +{formatCompact(xp)} XP
                          </span>
                        ))}
                      </div>
                    )}

                    {blk.supplies && <SupplyForecast supply={blk.supplies} catalog={catalog} />}

                    {blk.stall_reason && (
                      <div className="mt-2 flex items-start gap-1.5 rounded border border-amber-500/35 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-200">
                        <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span>{blk.stall_reason}</span>
                      </div>
                    )}

                    {blk.warnings.length > 0 && (
                      <ul className="mt-1.5 space-y-0.5 text-[11px] text-amber-300">
                        {blk.warnings.map((w, i) => (
                          <li key={i}>• {w}</li>
                        ))}
                      </ul>
                    )}
                  </div>
                );
              })}
            </div>
          </div>

          {displaySummary.orders.length > 0 && (
            <section className="space-y-2 rounded-xl border border-slate-800 bg-slate-900/75 p-3.5 text-xs">
              <h2 className="font-semibold text-slate-200">Shop receipts this cycle</h2>
              {displaySummary.orders.map((order, i) => (
                <div key={i} className="border-t border-slate-800 pt-2 text-slate-300">
                  <strong>{order.name || shortEntityId(order.purchase_id)} × {formatNumber(order.count)}</strong>
                  <p>Paid {stockList(order.paid, catalog)} · Received {stockList(order.received, catalog)}</p>
                  <p className={order.assumed_gp ? "text-amber-200" : "text-slate-400"}>
                    Assumed GP {formatNumber(order.assumed_gp)}{order.assumed_gp > 0 && " (included in paid amount)"}
                  </p>
                </div>
              ))}
            </section>
          )}

          {/* Per-item estimates */}
          <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3.5">
            <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-xs font-bold tracking-wide text-slate-200 uppercase">
                P90 stock by item
              </h2>
              <span className="text-[11px] text-slate-400">
                P90 covers each item separately. Shortfalls compare each run’s needs with its starting stock after purchases. The joint check above tests all supplies together.
              </span>
            </div>

            {displaySummary.shortfallWarnings.length > 0 && (
              <div
                role="alert"
                className="mb-3 rounded-lg border border-rose-500/45 bg-rose-500/10 px-3 py-2 text-xs text-rose-200"
              >
                <div className="mb-1 flex items-center gap-1.5 font-semibold">
                  <AlertTriangle className="h-3.5 w-3.5 text-rose-400" aria-hidden="true" />
                  Schedule warnings
                </div>
                <ul className="space-y-0.5 text-[11px]">
                  {displaySummary.shortfallWarnings.map((warn, i) => (
                    <li key={i}>• {warn}</li>
                  ))}
                </ul>
              </div>
            )}

            {allStockChecks.length === 0 ? (
              <p className="text-xs text-slate-400">
                No per-item P90 estimates reported.
              </p>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full border-separate border-spacing-0 text-left text-xs tabular-nums">
                  <thead className="text-[11px] text-slate-400 uppercase">
                    <tr>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2">
                        Block
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2">
                        Item
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2">
                        Kind
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2 text-right">
                        Mean Used if Stocked
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2 text-right">
                        Mean Needed
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2 text-right">
                        P90 Buffer
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2 text-right">
                        Mean Available
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-2.5 py-2 text-right">
                        Status
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {allStockChecks.map(({ blockIndex, blockHours, req }, idx) => (
                      <tr key={`${blockIndex}-${req.item_id}-${idx}`}>
                        <td className="border-b border-slate-800/60 px-2.5 py-2 text-slate-300">
                          Block {blockIndex + 1} ({formatHours(blockHours)})
                        </td>
                        <td className="border-b border-slate-800/60 px-2.5 py-2">
                          <div className="flex items-center gap-2">
                            <GameIcon
                              iconUrl={resolveIconForEntity(catalog, req.item_id)}
                              label={req.display_name}
                              size={18}
                              decorative
                            />
                            <span className="font-medium text-slate-100">{req.display_name}</span>
                          </div>
                        </td>
                        <td className="border-b border-slate-800/60 px-2.5 py-2 text-slate-400">
                          {req.kind}
                        </td>
                        <td className="border-b border-slate-800/60 px-2.5 py-2 text-right text-slate-300">
                          {req.mean_consumed == null ? "—" : formatNumber(req.mean_consumed, 2)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2.5 py-2 text-right text-slate-300">
                          {formatNumber(req.mean_needed, 2)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2.5 py-2 text-right font-semibold text-amber-200">
                          {formatNumber(Math.ceil(req.p90_needed))}
                        </td>
                        <td className="border-b border-slate-800/60 px-2.5 py-2 text-right text-slate-200">
                          {formatNumber(req.available_at_block_start, 2)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2.5 py-2 text-right">
                          {req.assumed_supply ? (
                            <span className="text-slate-300">Supply assumed</span>
                          ) : req.has_p90_shortfall ? (
                            <span className="inline-flex items-center gap-1 rounded border border-rose-500/45 bg-rose-500/15 px-2 py-0.5 text-[11px] font-semibold text-rose-200">
                              <AlertTriangle className="h-3 w-3" aria-hidden="true" />
                              Shortfall {formatNumber(Math.ceil(req.p90_shortfall))}
                            </span>
                          ) : (
                            <span className="inline-flex items-center gap-1 rounded border border-emerald-500/40 bg-emerald-500/15 px-2 py-0.5 text-[11px] font-semibold text-emerald-200">
                              <CheckCircle2 className="h-3 w-3" aria-hidden="true" />
                              Meets P90
                            </span>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}
