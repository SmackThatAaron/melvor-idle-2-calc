import { RefreshCw, Sparkles, TrendingUp } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatCompact, formatHours } from "../../lib/format";
import { evaluateUpgradeRoi } from "../../lib/ipc";
import type {
  CatalogIndexDto,
  ChainTarget,
  ObjectiveMetric,
  PlayerProfile,
  UpgradeRoiReport,
} from "../../lib/types";
import { chainTargetKey, resolveIconForEntity } from "./TargetPicker";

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
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [report, setReport] = useState<UpgradeRoiReport | null>(null);

  const isMountedRef = useRef(true);
  const reqSeqRef = useRef(0);
  const targetKey = target ? chainTargetKey(target) : null;

  const runEval = useCallback(async () => {
    if (!target || !catalog) {
      setReport(null);
      setLoading(false);
      return;
    }
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await evaluateUpgradeRoi({
        profile,
        target,
        objective,
        use_bank_stock: useBankStock,
        include_unaffordable: true,
        max_results: compact ? 8 : 12,
      });
      if (!isMountedRef.current || seq !== reqSeqRef.current) return;
      setReport(res);
      setLoading(false);
    } catch (err) {
      if (!isMountedRef.current || seq !== reqSeqRef.current) return;
      setError(err instanceof Error ? err.message : String(err));
      setLoading(false);
    }
  }, [catalog, profile, target, objective, useBankStock, compact]);

  useEffect(() => {
    isMountedRef.current = true;
    void runEval();
    return () => {
      isMountedRef.current = false;
      reqSeqRef.current += 1;
    };
  }, [runEval, targetKey]);

  const visibleEntries = useMemo(() => {
    const entries = report?.entries ?? [];
    if (filterMode === "affordable") {
      return entries.filter((e) => e.affordable_now);
    }
    return entries;
  }, [report, filterMode]);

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
          </div>
          <p className="mt-0.5 text-[11px] text-[var(--mi2-text-muted)]">
            Strictly unlockable Shop Purchases &amp; Astrology Nodes you don&apos;t own yet.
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
            onClick={() => void runEval()}
            title="Re-evaluate upgrade ROI"
            className="rounded-lg border border-slate-700 bg-slate-900 p-1 text-slate-300 hover:text-slate-100 disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} aria-hidden="true" />
          </button>
        </div>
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

      {!loading && visibleEntries.length === 0 && !error && (
        <div className="rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-4 text-center text-[11px] text-slate-400">
          {filterMode === "affordable" && (report?.entries.length ?? 0) > 0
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
                      {entry.kind === "ShopPurchase" ? "Shop Upgrade" : "Astrology Node"} ·{" "}
                      {entry.cost_label}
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
