import { RefreshCw, Sparkles, TrendingUp } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatCompact, formatHours } from "../../lib/format";
import { cancelSim, evaluateUpgradeRoi } from "../../lib/ipc";
import {
  buildRoiCacheKey,
  formatCacheAge,
  getCachedUpgradeRoi,
  setCachedUpgradeRoi,
  subscribeSimCache,
} from "../../lib/simCache";
import {
  acquireForegroundSim,
  isKeyComputingInBackground,
  subscribeBackgroundSimKey,
  type ForegroundReleaseFn,
} from "../../lib/simScheduler";
import type {
  CatalogIndexDto,
  ChainTarget,
  ObjectiveMetric,
  PlayerProfile,
  UpgradeKind,
  UpgradeRoiReport,
  UpgradeRoiRequest,
} from "../../lib/types";
import { chainTargetKey, resolveIconForEntity } from "./TargetPicker";

type RoiSourceFilter = "all" | "shop" | "astrology" | "agility_thieving" | "gear" | "mastery_pets";

// Match prewarmCache.ts and simCache.ts default so Calculator & Rankings reuse prewarmed ROI entries.
const ROI_MAX_RESULTS = 12;

interface InFlightRoiRun {
  cacheKey: string;
  profileId: string;
  promise: Promise<UpgradeRoiReport>;
  subscribers: number;
}

// Coordinate concurrent UpgradeRoiWidget instances so they share one in-flight
// evaluateUpgradeRoi request on SimChannel::UpgradeRoi and only cancel the
// backend channel when the last active subscriber detaches.
let activeRoiRun: InFlightRoiRun | null = null;

function formatUpgradeKindLabel(kind: UpgradeKind): string {
  switch (kind) {
    case "ShopPurchase":
      return "Shop Upgrade";
    case "AstrologyNode":
      return "Astrology Node";
    case "AgilityShortcut":
      return "Agility Shortcut";
    case "AgilityTechnique":
      return "Agility Technique";
    case "ThievingDistraction":
      return "Thieving Distraction";
    case "ThievingHeistBonus":
      return "Thieving Heist";
    case "MasteryGuildBonus":
      return "Mastery Guild";
    case "Pet":
      return "Skill / Combat Pet";
    case "EquipmentUpgrade":
      return "Gear / Toolbelt";
  }
}

function matchesRoiSourceFilter(kind: UpgradeKind, filter: RoiSourceFilter): boolean {
  if (filter === "all") return true;
  if (filter === "shop") return kind === "ShopPurchase";
  if (filter === "astrology") return kind === "AstrologyNode";
  if (filter === "agility_thieving") {
    return (
      kind === "AgilityShortcut" ||
      kind === "AgilityTechnique" ||
      kind === "ThievingDistraction" ||
      kind === "ThievingHeistBonus"
    );
  }
  if (filter === "gear") return kind === "EquipmentUpgrade";
  return kind === "MasteryGuildBonus" || kind === "Pet";
}

export interface UpgradeRoiWidgetProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  target: ChainTarget | null;
  objective: ObjectiveMetric;
  useBankStock?: boolean;
  compact?: boolean;
}

export function UpgradeRoiWidget({
  catalog,
  profile,
  target,
  objective,
  useBankStock = true,
  compact = false,
}: UpgradeRoiWidgetProps) {
  const [filterMode, setFilterMode] = useState<"all" | "affordable">("all");
  const [sourceFilter, setSourceFilter] = useState<RoiSourceFilter>("all");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reportBundle, setReportBundle] = useState<{
    cacheKey: string;
    profileId: string;
    report: UpgradeRoiReport;
    cachedAtMs: number | null;
  } | null>(null);

  const isMountedRef = useRef(true);
  const loadingRef = useRef(false);
  const forceRefreshingRef = useRef(false);
  const reqSeqRef = useRef(0);
  const attachedBgKeyRef = useRef<string | null>(null);
  const subscribedRunRef = useRef<InFlightRoiRun | null>(null);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const targetKey = target ? chainTargetKey(target) : null;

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
    if (allowCancel && run.subscribers === 0 && activeRoiRun === run) {
      activeRoiRun = null;
      void cancelSim("upgrade_roi").catch(() => {});
    }
  }, []);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      loadingRef.current = false;
      forceRefreshingRef.current = false;
      reqSeqRef.current += 1;
      attachedBgKeyRef.current = null;
      releaseForegroundSlot();
      detachActiveRun(true);
    };
  }, [releaseForegroundSlot, detachActiveRun]);

  const currentCacheKey = useMemo(() => {
    if (!target || !catalog) return null;
    return buildRoiCacheKey(
      {
        profile,
        target,
        objective,
        use_bank_stock: useBankStock,
        include_unaffordable: true,
        max_results: ROI_MAX_RESULTS,
      },
      catalog,
    );
  }, [catalog, profile, target, objective, useBankStock]);

  const matchedBundle =
    currentCacheKey &&
    reportBundle &&
    reportBundle.cacheKey === currentCacheKey &&
    reportBundle.profileId === profile.id
      ? reportBundle
      : null;
  const report = matchedBundle?.report ?? null;
  const cachedFromAtMs = matchedBundle?.cachedAtMs ?? null;

  const runEval = useCallback(
    async (forceRefresh = false) => {
      if (!target || !catalog || !currentCacheKey) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        loadingRef.current = false;
        forceRefreshingRef.current = false;
        detachActiveRun(true);
        releaseForegroundSlot();
        setReportBundle(null);
        setError(null);
        setLoading(false);
        return;
      }
      const req: UpgradeRoiRequest = {
        profile,
        target,
        objective,
        use_bank_stock: useBankStock,
        include_unaffordable: true,
        max_results: ROI_MAX_RESULTS,
      };
      const exact = getCachedUpgradeRoi(currentCacheKey);
      if (!forceRefresh && exact && exact.profileId === profile.id) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        loadingRef.current = false;
        forceRefreshingRef.current = false;
        detachActiveRun(true);
        releaseForegroundSlot();
        setReportBundle({
          cacheKey: currentCacheKey,
          profileId: profile.id,
          report: exact.value,
          cachedAtMs: exact.savedAtMs,
        });
        setError(null);
        setLoading(false);
        return;
      }

      if (forceRefresh && exact && exact.profileId === profile.id) {
        setReportBundle({
          cacheKey: currentCacheKey,
          profileId: profile.id,
          report: exact.value,
          cachedAtMs: exact.savedAtMs,
        });
      } else {
        setReportBundle(null);
      }

      if (!forceRefresh && isKeyComputingInBackground(currentCacheKey)) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = currentCacheKey;
        loadingRef.current = false;
        forceRefreshingRef.current = false;
        detachActiveRun(true);
        releaseForegroundSlot();
        setLoading(true);
        setError(null);
        return;
      }

      attachedBgKeyRef.current = null;
      const seq = ++reqSeqRef.current;
      const release = acquireForegroundSim();
      const prevRelease = foregroundReleaseRef.current;
      foregroundReleaseRef.current = release;
      prevRelease?.();
      loadingRef.current = true;
      forceRefreshingRef.current = forceRefresh;
      setLoading(true);
      setError(null);

      let run: InFlightRoiRun;
      if (
        !forceRefresh &&
        activeRoiRun &&
        activeRoiRun.cacheKey === currentCacheKey &&
        activeRoiRun.profileId === profile.id
      ) {
        if (subscribedRunRef.current !== activeRoiRun) {
          detachActiveRun(true);
          activeRoiRun.subscribers += 1;
          subscribedRunRef.current = activeRoiRun;
        }
        run = activeRoiRun;
      } else {
        detachActiveRun(false);
        const created: InFlightRoiRun = {
          cacheKey: currentCacheKey,
          profileId: profile.id,
          promise: evaluateUpgradeRoi(req),
          subscribers: 1,
        };
        activeRoiRun = created;
        subscribedRunRef.current = created;
        void created.promise.then(
          () => {
            if (activeRoiRun === created) activeRoiRun = null;
          },
          () => {
            if (activeRoiRun === created) activeRoiRun = null;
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
        const stored = setCachedUpgradeRoi(currentCacheKey, profile.id, res);
        setReportBundle({
          cacheKey: currentCacheKey,
          profileId: profile.id,
          report: res,
          cachedAtMs: stored.savedAtMs,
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
        const msg = err instanceof Error ? err.message : String(err);
        if (!/cancel/i.test(msg)) {
          setError(msg);
        }
        if (!exact || exact.profileId !== profile.id) {
          setReportBundle(null);
        }
      } finally {
        if (foregroundReleaseRef.current === release) {
          foregroundReleaseRef.current = null;
        }
        release();
        if (isMountedRef.current && seq === reqSeqRef.current) {
          loadingRef.current = false;
          forceRefreshingRef.current = false;
          setLoading(false);
        }
      }
    },
    [
      catalog,
      currentCacheKey,
      profile,
      target,
      objective,
      useBankStock,
      detachActiveRun,
      releaseForegroundSlot,
    ],
  );

  // Live-hydrate if another UpgradeRoiWidget instance or background prewarm populates this ROI key while mounted
  useEffect(() => {
    if (!currentCacheKey) return;
    return subscribeSimCache((bucket, key) => {
      if (bucket !== "roi" || key !== currentCacheKey) return;
      // An active explicit foreground refresh must not be cancelled/overwritten by background prewarm or another instance.
      if (forceRefreshingRef.current) return;
      const hit = getCachedUpgradeRoi(currentCacheKey);
      if (hit && hit.profileId === profile.id && isMountedRef.current) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        loadingRef.current = false;
        detachActiveRun(false);
        releaseForegroundSlot();
        setReportBundle({
          cacheKey: currentCacheKey,
          profileId: profile.id,
          report: hit.value,
          cachedAtMs: hit.savedAtMs,
        });
        setLoading(false);
        setError(null);
      }
    });
  }, [currentCacheKey, profile.id, detachActiveRun, releaseForegroundSlot]);

  // Recover if an attached background prewarm job ends/cancels/is preempted without populating cache.
  useEffect(() => {
    if (!currentCacheKey) return;
    return subscribeBackgroundSimKey((activeBgKey) => {
      if (attachedBgKeyRef.current !== currentCacheKey || activeBgKey === currentCacheKey) return;
      attachedBgKeyRef.current = null;
      const seq = reqSeqRef.current;
      queueMicrotask(() => {
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        const hit = getCachedUpgradeRoi(currentCacheKey);
        if (hit && hit.profileId === profile.id) {
          reqSeqRef.current += 1;
          setReportBundle({
            cacheKey: currentCacheKey,
            profileId: profile.id,
            report: hit.value,
            cachedAtMs: hit.savedAtMs,
          });
          setLoading(false);
          setError(null);
          return;
        }
        void runEval(false);
      });
    });
  }, [currentCacheKey, profile.id, runEval]);

  useEffect(() => {
    void runEval(false);
  }, [runEval, targetKey]);

  const visibleEntries = useMemo(() => {
    const entries = report?.entries ?? [];
    return entries.filter((e) => {
      if (filterMode === "affordable" && !e.affordable_now) return false;
      return matchesRoiSourceFilter(e.kind, sourceFilter);
    });
  }, [report, filterMode, sourceFilter]);

  if (!target) {
    return (
      <div className="p-5 text-center text-xs text-[var(--mi2-text-muted)]">
        <TrendingUp className="mx-auto mb-2 h-6 w-6 text-[var(--mi2-gold)]" aria-hidden="true" />
        Select an activity to evaluate which unlockable Shop Upgrades &amp; Astrology Nodes boost it
        most.
      </div>
    );
  }

  return (
    <div data-testid="upgrade-roi-widget" className="space-y-3 p-3.5 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-1.5 font-semibold text-[var(--mi2-text)]">
            <Sparkles className="h-3.5 w-3.5 text-amber-300" aria-hidden="true" />
            <span className="truncate">
              Next Best Upgrades{report?.target_label ? ` — ${report.target_label}` : ""}
            </span>
            {cachedFromAtMs !== null && !loading && (
              <span
                data-testid="roi-cache-badge"
                className="shrink-0 rounded border border-emerald-500/35 bg-emerald-500/10 px-1.5 py-0.5 text-[10px] font-medium text-emerald-200"
              >
                Cached · {formatCacheAge(cachedFromAtMs)}
              </span>
            )}
            {cachedFromAtMs !== null && loading && (
              <span className="shrink-0 rounded border border-sky-500/35 bg-sky-500/10 px-1.5 py-0.5 text-[10px] font-medium text-sky-200">
                Updating cached…
              </span>
            )}
          </div>
          <p className="mt-0.5 text-[11px] text-[var(--mi2-text-muted)]">
            Upgrade comparisons use 16 eight-hour trials with dynamic levels and {useBankStock ? "bank stock" : "self-supplied materials"}. Batch size and trial depth can differ from the selected method.
          </p>
        </div>

        <div className="flex items-center gap-1.5">
          <div
            role="group"
            aria-label="ROI affordability filter"
            className="inline-flex rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] p-0.5 text-[11px]"
          >
            <button
              type="button"
              aria-pressed={filterMode === "affordable"}
              onClick={() => setFilterMode("affordable")}
              className={`rounded-md px-2 py-0.5 font-semibold transition ${
                filterMode === "affordable"
                  ? "bg-emerald-500/25 text-emerald-200"
                  : "text-slate-400 hover:text-slate-200"
              }`}
            >
              Affordable Now
            </button>
            <button
              type="button"
              aria-pressed={filterMode === "all"}
              onClick={() => setFilterMode("all")}
              className={`rounded-md px-2 py-0.5 font-semibold transition ${
                filterMode === "all"
                  ? "bg-amber-500/20 text-amber-200"
                  : "text-slate-400 hover:text-slate-200"
              }`}
            >
              All Unlockable
            </button>
          </div>
          <button
            type="button"
            disabled={loading}
            onClick={() => void runEval(true)}
            aria-label="Recalculate upgrade ROI"
            title="Recalculate upgrade ROI fresh (bypasses cache)"
            className="rounded-lg border border-slate-700 bg-slate-900 p-1 text-slate-300 hover:text-slate-100 disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} aria-hidden="true" />
          </button>
        </div>
      </div>

      {/* Source Category Filter Pills */}
      <div
        role="group"
        aria-label="Upgrade source category filter"
        className="flex flex-wrap items-center gap-1"
      >
        {(
          [
            { id: "all", label: "All Sources" },
            { id: "shop", label: "Shop" },
            { id: "astrology", label: "Astrology" },
            { id: "agility_thieving", label: "Agility & Thieving" },
            { id: "gear", label: "Gear & Toolbelt" },
            { id: "mastery_pets", label: "Mastery & Pets" },
          ] as Array<{ id: RoiSourceFilter; label: string }>
        ).map((pill) => (
          <button
            key={pill.id}
            type="button"
            aria-pressed={sourceFilter === pill.id}
            onClick={() => setSourceFilter(pill.id)}
            className={`rounded-md px-2 py-0.5 text-[10.5px] font-medium transition ${
              sourceFilter === pill.id
                ? "border border-amber-500/45 bg-amber-500/15 text-amber-200"
                : "border border-slate-800 bg-slate-950/60 text-slate-400 hover:text-slate-200"
            }`}
          >
            {pill.label}
          </button>
        ))}
      </div>

      {error && (
        <div className="rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-[11px] text-rose-200">
          {error}
        </div>
      )}

      {loading && !report && (
        <div className="flex items-center gap-2 rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-4 text-[11px] text-slate-400">
          <RefreshCw className="h-3.5 w-3.5 animate-spin text-sky-400" aria-hidden="true" />
          Running differential ROI simulation across unlockable Shop &amp; Astrology upgrades…
        </div>
      )}

      {!loading && !error && !report && (
        <div className="rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-4 text-center text-[11px] text-slate-400">
          Upgrade ROI scan was cancelled or has not run yet. Recalculate to inspect upgrades.
        </div>
      )}

      {!loading && report && visibleEntries.length === 0 && !error && (
        <div className="rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-4 text-center text-[11px] text-slate-400">
          {filterMode === "affordable" && report.entries.length > 0
            ? "No currently affordable upgrades boost this activity — switch to All Unlockable to see upgrades to save for."
            : "You already own every currently unlockable Shop Upgrade & Astrology Node that boosts this activity!"}
        </div>
      )}

      {visibleEntries.length > 0 && (
        <div
          className={`grid grid-cols-1 gap-2 ${
            compact ? "sm:grid-cols-2 lg:grid-cols-4" : "sm:grid-cols-2"
          }`}
        >
          {visibleEntries.map((entry) => {
            const iconUrl =
              entry.icon || resolveIconForEntity(catalog, entry.upgrade_id, null);
            return (
              <div
                key={entry.upgrade_id}
                data-testid={`roi-entry-${entry.upgrade_id}`}
                className="flex flex-col justify-between gap-2 rounded-lg border border-slate-800 bg-slate-950/80 p-2.5"
              >
                <div className="flex items-start gap-2">
                  <GameIcon
                    iconUrl={iconUrl}
                    label={entry.display_name}
                    size={22}
                    decorative
                    className="mi2-sprite shrink-0"
                  />
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-semibold text-slate-100">
                      {entry.display_name}
                    </div>
                    <div className="text-[10px] text-slate-400">
                      {formatUpgradeKindLabel(entry.kind)} · {entry.cost_label}
                    </div>
                  </div>
                </div>

                <div className="flex flex-wrap items-center justify-between gap-1 border-t border-slate-800/80 pt-1.5 tabular-nums">
                  <div className="flex items-center gap-2">
                    {entry.delta_gp_per_hr > 0.5 && (
                      <span className="mi2-mono font-semibold text-emerald-300">
                        +{formatCompact(entry.delta_gp_per_hr)} GP/hr
                      </span>
                    )}
                    {entry.delta_xp_per_hr > 0.5 && (
                      <span className="mi2-mono font-semibold text-sky-300">
                        +{formatCompact(entry.delta_xp_per_hr)} XP/hr
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-1.5 text-[10px]">
                    {entry.payback_hours != null && Number.isFinite(entry.payback_hours) && (
                      <span className="mi2-mono font-semibold text-amber-300">
                        {formatHours(entry.payback_hours)} payback
                      </span>
                    )}
                    <span
                      className={`rounded px-1.5 py-0.5 font-semibold ${
                        entry.affordable_now
                          ? "bg-emerald-500/15 text-emerald-300"
                          : "bg-amber-500/15 text-amber-300"
                      }`}
                    >
                      {entry.affordable_now ? "Affordable" : "Save up"}
                    </span>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
