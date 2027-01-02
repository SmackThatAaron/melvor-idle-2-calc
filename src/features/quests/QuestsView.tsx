import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  Clock,
  Compass,
  Lock,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Swords,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  ThievingAdvisoryBadge,
  ThievingMinSuccessFilterBar,
} from "../../components/ThievingAdvisoryCard";
import { formatCompact, formatHours, formatNumber, shortEntityId } from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import { cancelSim, planQuestProgression } from "../../lib/ipc";
import {
  buildQuestProgressionCacheKey,
  formatCacheAge,
  getCachedQuestProgression,
  setCachedQuestProgression,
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
  CombatTarget,
  PlayerProfile,
  QuestPlanSummary,
  QuestProgressionReport,
  QuestStatus,
} from "../../lib/types";

export interface QuestsViewProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  onOpenTargetInCalculator: (target: ChainTarget, quantity?: number) => void;
  onOpenCombatTarget: (target: CombatTarget) => void;
}

type QuestFilter = "all" | "incomplete" | "act1" | "act2";

function statusBadge(status: QuestStatus, stepIdx: number, totalSteps: number) {
  switch (status) {
    case "Completed":
      return {
        label: "Completed",
        cls: "border-emerald-500/40 bg-emerald-500/15 text-emerald-200",
      };
    case "Claimable":
      return {
        label: "Reward claimable",
        cls: "border-violet-400/45 bg-violet-500/15 text-violet-200",
      };
    case "InProgress":
      return {
        label: `Step ${Math.min(stepIdx + 1, totalSteps)}/${totalSteps}`,
        cls: "border-amber-400/50 bg-amber-500/20 text-amber-200",
      };
    case "Available":
      return {
        label: "Ready Next",
        cls: "border-sky-400/45 bg-sky-500/15 text-sky-200",
      };
    default:
      return {
        label: "Locked",
        cls: "border-slate-700 bg-slate-800/70 text-slate-400",
      };
  }
}

export function QuestsView({
  catalog,
  profile,
  onOpenTargetInCalculator,
  onOpenCombatTarget,
}: QuestsViewProps) {
  const [useBankStock, setUseBankStock] = useState(true);
  const [minThievingSuccess, setMinThievingSuccess] = useState(0.85);
  const [filter, setFilter] = useState<QuestFilter>("all");
  const [reportBundle, setReportBundle] = useState<{
    cacheKey: string;
    profileId: string;
    report: QuestProgressionReport;
    cachedAtMs: number | null;
  } | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selectedQuestId, setSelectedQuestId] = useState<string | null>(null);

  const isMountedRef = useRef(true);
  const loadingRef = useRef(false);
  const reqSeqRef = useRef(0);
  const attachedBgKeyRef = useRef<string | null>(null);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);

  const releaseForegroundSlot = useCallback(() => {
    if (foregroundReleaseRef.current) {
      const release = foregroundReleaseRef.current;
      foregroundReleaseRef.current = null;
      release();
    }
  }, []);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      const wasLoading = loadingRef.current;
      isMountedRef.current = false;
      loadingRef.current = false;
      reqSeqRef.current += 1;
      attachedBgKeyRef.current = null;
      releaseForegroundSlot();
      if (wasLoading) {
        void cancelSim("quest_progression").catch(() => {});
      }
    };
  }, [releaseForegroundSlot]);

  const cacheKey = useMemo(
    () =>
      catalog
        ? buildQuestProgressionCacheKey(
            profile,
            catalog,
            useBankStock,
            minThievingSuccess,
          )
        : null,
    [profile, catalog, useBankStock, minThievingSuccess],
  );

  const matchedBundle =
    cacheKey &&
    reportBundle &&
    reportBundle.cacheKey === cacheKey &&
    reportBundle.profileId === profile.id
      ? reportBundle
      : null;
  const report = matchedBundle?.report ?? null;
  const cachedAtMs = matchedBundle?.cachedAtMs ?? null;

  const loadQuests = useCallback(
    async (forceRefresh = false) => {
      if (!catalog || !cacheKey) {
        const wasLoading = loadingRef.current;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        loadingRef.current = false;
        if (wasLoading) {
          void cancelSim("quest_progression").catch(() => {});
        }
        releaseForegroundSlot();
        setReportBundle(null);
        setError(null);
        setLoading(false);
        return;
      }
      const exact = getCachedQuestProgression(cacheKey);
      if (!forceRefresh && exact && exact.profileId === profile.id) {
        const wasLoading = loadingRef.current;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        loadingRef.current = false;
        if (wasLoading) {
          void cancelSim("quest_progression").catch(() => {});
        }
        releaseForegroundSlot();
        setReportBundle({
          cacheKey,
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
          cacheKey,
          profileId: profile.id,
          report: exact.value,
          cachedAtMs: exact.savedAtMs,
        });
      } else {
        setReportBundle(null);
      }
      if (!forceRefresh && isKeyComputingInBackground(cacheKey)) {
        const wasLoading = loadingRef.current;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = cacheKey;
        loadingRef.current = false;
        if (wasLoading) {
          void cancelSim("quest_progression").catch(() => {});
        }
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
      setLoading(true);
      setError(null);
      try {
        const res = await planQuestProgression({
          profile,
          use_bank_stock: useBankStock,
          min_thieving_success_chance: minThievingSuccess,
        });
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        loadingRef.current = false;
        const stored = setCachedQuestProgression(cacheKey, profile.id, res);
        setReportBundle({
          cacheKey,
          profileId: profile.id,
          report: res,
          cachedAtMs: stored.savedAtMs,
        });
        setLoading(false);
      } catch (err) {
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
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
          setLoading(false);
        }
      }
    },
    [cacheKey, catalog, profile, useBankStock, minThievingSuccess, releaseForegroundSlot],
  );

  useEffect(() => {
    if (!cacheKey) return;
    return subscribeSimCache((bucket, key) => {
      if (bucket !== "quests" || key !== cacheKey) return;
      // An active foreground refresh must not be cancelled/overwritten by background prewarm.
      if (loadingRef.current && attachedBgKeyRef.current !== cacheKey) return;
      const cached = getCachedQuestProgression(cacheKey);
      if (cached && cached.profileId === profile.id && isMountedRef.current) {
        const wasLoading = loadingRef.current;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        loadingRef.current = false;
        if (wasLoading) {
          void cancelSim("quest_progression").catch(() => {});
        }
        releaseForegroundSlot();
        setReportBundle({
          cacheKey,
          profileId: profile.id,
          report: cached.value,
          cachedAtMs: cached.savedAtMs,
        });
        setLoading(false);
        setError(null);
      }
    });
  }, [cacheKey, profile.id, releaseForegroundSlot]);

  // Recover if an attached background prewarm job ends/cancels/is preempted without populating cache.
  useEffect(() => {
    if (!cacheKey) return;
    return subscribeBackgroundSimKey((activeBgKey) => {
      if (attachedBgKeyRef.current !== cacheKey || activeBgKey === cacheKey) return;
      attachedBgKeyRef.current = null;
      const seq = reqSeqRef.current;
      queueMicrotask(() => {
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        const cached = getCachedQuestProgression(cacheKey);
        if (cached && cached.profileId === profile.id) {
          reqSeqRef.current += 1;
          setReportBundle({
            cacheKey,
            profileId: profile.id,
            report: cached.value,
            cachedAtMs: cached.savedAtMs,
          });
          setLoading(false);
          setError(null);
          return;
        }
        void loadQuests(false);
      });
    });
  }, [cacheKey, profile.id, loadQuests]);

  useEffect(() => {
    void loadQuests(false);
  }, [loadQuests]);

  // Default selection to the active/next recommended quest
  useEffect(() => {
    if (!report || report.quests.length === 0) {
      setSelectedQuestId(null);
      return;
    }
    setSelectedQuestId((prev) => {
      if (prev && report.quests.some((q) => q.quest_id === prev)) return prev;
      return report.next_recommended_quest_id ?? report.quests[0]?.quest_id ?? null;
    });
  }, [report]);

  const filteredQuests = useMemo(() => {
    const list = report?.quests ?? [];
    return list.filter((q) => {
      if (filter === "incomplete") return q.status !== "Completed";
      if (filter === "act1") return q.category_id === "MelvorBase:Act1";
      if (filter === "act2") return q.category_id === "MelvorBase:Act2";
      return true;
    });
  }, [report, filter]);

  const currencyById = useMemo(
    () => new Map((catalog?.currencies ?? []).map((c) => [c.id, c])),
    [catalog?.currencies],
  );

  const selectedQuest: QuestPlanSummary | null = useMemo(() => {
    if (!report) return null;
    return (
      report.quests.find((q) => q.quest_id === selectedQuestId) ??
      filteredQuests[0] ??
      report.quests[0] ??
      null
    );
  }, [report, selectedQuestId, filteredQuests]);

  const nextQuest = useMemo(() => {
    if (!report?.next_recommended_quest_id) return null;
    return (
      report.quests.find((q) => q.quest_id === report.next_recommended_quest_id) ?? null
    );
  }, [report]);

  const pctComplete =
    report && report.total_quests > 0
      ? Math.round((report.completed_quests / report.total_quests) * 100)
      : 0;

  return (
    <div className="mx-auto flex w-full max-w-[1440px] flex-col gap-4 pb-8">
      {/* Header & Fast-Progression Hero */}
      <section className="rounded-2xl border border-slate-800 bg-slate-900/80 p-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="flex h-10 w-10 items-center justify-center rounded-xl border border-amber-500/35 bg-amber-500/15">
              <GameIcon
                iconUrl={getGameUiIcon(catalog, "quests")}
                label="Quests"
                size={24}
                decorative
              />
            </div>
            <div>
              <h1 className="text-lg font-semibold text-slate-100">
                Quests
              </h1>
              <p className="text-xs text-slate-400">
                Check your next objective and plan what’s missing.
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-700/80 bg-slate-950/60 px-2.5 py-1.5 text-xs text-slate-200">
              <input
                type="checkbox"
                checked={useBankStock}
                onChange={(e) => setUseBankStock(e.target.checked)}
                className="accent-amber-400"
              />
              Use Bank Stock
            </label>
            {cachedAtMs !== null && !loading && (
              <span
                data-testid="quests-cache-badge"
                className="rounded-md border border-emerald-500/35 bg-emerald-500/10 px-2 py-1 text-[10.5px] font-medium text-emerald-200"
              >
                Cached · {formatCacheAge(cachedAtMs)}
              </span>
            )}
            {cachedAtMs !== null && loading && (
              <span className="rounded-md border border-sky-500/35 bg-sky-500/10 px-2 py-1 text-[10.5px] font-medium text-sky-200">
                Updating cached…
              </span>
            )}
            <button
              type="button"
              onClick={() => void loadQuests(true)}
              disabled={loading || !catalog}
              className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 transition hover:bg-slate-700 disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
              Recalculate
            </button>
          </div>
        </div>

        {/* Progress + Next Recommended Quest Banner */}
        {report && (
          <div className="mt-4 grid gap-3 lg:grid-cols-[1fr_auto]">
            <div className="rounded-xl border border-slate-800/90 bg-slate-950/60 p-3">
              <div className="flex items-center justify-between text-xs">
                <span className="font-medium text-slate-300">
                  Main Story Completion: {report.completed_quests} / {report.total_quests} Quests
                </span>
                <span className="font-mono text-amber-300">{pctComplete}%</span>
              </div>
              <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-slate-800">
                <div
                  className="h-full rounded-full bg-gradient-to-r from-amber-500 to-emerald-400 transition-all"
                  style={{ width: `${pctComplete}%` }}
                />
              </div>
              <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap gap-1.5 text-[11px]">
                  {(
                    [
                      ["all", `All (${report.total_quests})`],
                      [
                        "incomplete",
                        `Incomplete (${report.total_quests - report.completed_quests})`,
                      ],
                      ["act1", "Act 1"],
                      ["act2", "Act 2"],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setFilter(id)}
                      className={`rounded-md px-2.5 py-1 font-medium transition ${
                        filter === id
                          ? "bg-amber-500/20 text-amber-200 ring-1 ring-amber-400/40"
                          : "bg-slate-900 text-slate-400 hover:bg-slate-800 hover:text-slate-200"
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                <ThievingMinSuccessFilterBar
                  value={minThievingSuccess}
                  onChange={setMinThievingSuccess}
                  compact
                />
              </div>
            </div>

            {nextQuest && (
              <button
                type="button"
                onClick={() => setSelectedQuestId(nextQuest.quest_id)}
                className="flex items-center justify-between gap-4 rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-3 text-left transition hover:bg-amber-500/15"
              >
                <div>
                  <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-amber-300">
                    <Sparkles className="h-3.5 w-3.5" />
                    {nextQuest.status === "InProgress" ? "Active Quest" : "Next Recommended"}
                  </div>
                  <div className="mt-0.5 text-sm font-semibold text-slate-100">
                    {nextQuest.display_name}
                  </div>
                  <div className="mt-0.5 text-xs text-slate-300">
                    {nextQuest.category_name} ·{" "}
                    {nextQuest.status === "Claimable"
                      ? "Claim the reward in game"
                      : `Step ${Math.min(nextQuest.current_step_index + 1, nextQuest.total_steps)}/${nextQuest.total_steps} · ${nextQuest.timing_incomplete ? "ETA incomplete" : `Est. ${formatHours(nextQuest.total_estimated_hours)}`}`}
                  </div>
                </div>
                <ArrowRight className="h-4 w-4 shrink-0 text-amber-300" />
              </button>
            )}
          </div>
        )}

        {error && (
          <div className="mt-3 flex items-center gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-200">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <span>{error}</span>
          </div>
        )}
      </section>

      {/* Master-Detail Quest Workspace */}
      <div className="grid gap-4 lg:grid-cols-[320px_1fr]">
        {/* Left Rail: Ordered Quest Track */}
        <aside className="flex max-h-[75vh] flex-col gap-1.5 overflow-y-auto rounded-2xl border border-slate-800 bg-slate-900/75 p-2.5">
          {loading && !report && (
            <div className="p-4 text-center text-xs text-slate-400">
              Analyzing quests, skill paths &amp; combat readiness...
            </div>
          )}
          {filteredQuests.map((q) => {
            const selected = selectedQuest?.quest_id === q.quest_id;
            const badge = statusBadge(q.status, q.current_step_index, q.total_steps);
            return (
              <button
                key={q.quest_id}
                type="button"
                onClick={() => setSelectedQuestId(q.quest_id)}
                className={`flex flex-col gap-1 rounded-xl border p-2.5 text-left transition ${
                  selected
                    ? "border-amber-400/55 bg-amber-500/10 shadow-sm"
                    : "border-slate-800/80 bg-slate-950/40 hover:border-slate-700 hover:bg-slate-800/50"
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0">
                    <div className="truncate text-xs font-semibold text-slate-100">
                      {q.display_name}
                    </div>
                    <div className="text-[11px] text-slate-400">{q.category_name}</div>
                  </div>
                  <span
                    className={`shrink-0 rounded-md border px-1.5 py-0.5 text-[10px] font-medium ${badge.cls}`}
                  >
                    {badge.label}
                  </span>
                </div>
                {q.status !== "Completed" && q.status !== "Claimable" && (
                  <div className="flex items-center justify-between text-[11px] text-slate-400">
                    <span className="inline-flex items-center gap-1">
                      <Clock className="h-3 w-3" />
                      {q.timing_incomplete ? "ETA incomplete" : formatHours(q.total_estimated_hours)}
                    </span>
                    <div className="flex items-center gap-1.5">
                      {q.combat_advisories.some((c) => c.lethal_oneshot_warning) ? (
                        <span className="text-rose-300" title="Combat Auto-Eat / Gear warning">
                          <ShieldAlert className="h-3.5 w-3.5" />
                        </span>
                      ) : q.combat_advisories.some((c) => !c.safe_in_current_gear) ? (
                        <span className="text-amber-300" title="Combat gear unsafe in current loadout">
                          <AlertTriangle className="h-3.5 w-3.5" />
                        </span>
                      ) : null}
                      {q.skill_prep_hours > 0.05 && (
                        <span className="text-amber-300">
                          Prep {formatHours(q.skill_prep_hours)}
                        </span>
                      )}
                    </div>
                  </div>
                )}
              </button>
            );
          })}
        </aside>

        {/* Right Pane: Selected Quest Detailed Fast-Progression Guide */}
        <main className="space-y-4">
          {!selectedQuest ? (
            <div className="rounded-2xl border border-slate-800 bg-slate-900/70 p-8 text-center text-sm text-slate-400">
              Select a quest on the left to inspect its fastest skill training path, combat gear
              prep, and step-by-step objectives.
            </div>
          ) : (
            <>
              {/* Quest Hero */}
              <section className="rounded-2xl border border-slate-800 bg-slate-900/80 p-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div>
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="rounded-md bg-slate-800 px-2 py-0.5 text-[11px] font-medium text-slate-300">
                        {selectedQuest.category_name}
                      </span>
                      <span
                        className={`rounded-md border px-2 py-0.5 text-[11px] font-medium ${
                          statusBadge(
                            selectedQuest.status,
                            selectedQuest.current_step_index,
                            selectedQuest.total_steps,
                          ).cls
                        }`}
                      >
                        {
                          statusBadge(
                            selectedQuest.status,
                            selectedQuest.current_step_index,
                            selectedQuest.total_steps,
                          ).label
                        }
                      </span>
                    </div>
                    <h2 className="mt-1.5 text-lg font-semibold text-slate-100">
                      {selectedQuest.display_name}
                    </h2>
                    {selectedQuest.description && (
                      <p className="mt-1 max-w-2xl text-xs leading-relaxed text-slate-400">
                        {selectedQuest.description}
                      </p>
                    )}
                  </div>

                  {selectedQuest.status === "Claimable" ? (
                    <p className="text-sm text-violet-200">
                      All steps are done. Claim the reward in game to unlock dependent quests.
                    </p>
                  ) : selectedQuest.status !== "Completed" && (
                    <div className="flex gap-2 text-right">
                      <div className="rounded-xl border border-slate-800 bg-slate-950/70 px-3 py-2">
                        <div className="text-[10px] uppercase tracking-wider text-slate-400">
                          Skill Prep
                        </div>
                        <div className="font-mono text-sm font-semibold text-amber-300">
                          {selectedQuest.skill_requirements.some((r) => r.is_required && !r.is_met && r.estimated_hours <= 0)
                            ? "ETA incomplete"
                            : formatHours(selectedQuest.skill_prep_hours)}
                        </div>
                      </div>
                      <div className="rounded-xl border border-slate-800 bg-slate-950/70 px-3 py-2">
                        <div className="text-[10px] uppercase tracking-wider text-slate-400">
                          Quest Steps
                        </div>
                        <div className="font-mono text-sm font-semibold text-sky-300">
                          {selectedQuest.timing_incomplete &&
                          (selectedQuest.execution_hours <= 0 ||
                            !Number.isFinite(selectedQuest.execution_hours) ||
                            selectedQuest.steps.some(
                              (st) =>
                                !st.completed &&
                                st.objectives.some(
                                  (obj) => !obj.is_satisfied && obj.estimated_hours <= 0,
                                ),
                            ) ||
                            !selectedQuest.skill_requirements.some(
                              (r) => r.is_required && !r.is_met && r.estimated_hours <= 0,
                            ))
                            ? "ETA incomplete"
                            : formatHours(selectedQuest.execution_hours)}
                        </div>
                      </div>
                    </div>
                  )}
                </div>

                {/* Fast-Path Action Tips */}
                {selectedQuest.fast_path_tips.length > 0 && (
                  <div className="mt-3 rounded-xl border border-amber-500/30 bg-amber-500/5 p-3">
                    <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-amber-300">
                      <Compass className="h-3.5 w-3.5" />
                      Fastest Progression Path
                    </div>
                    <ul className="mt-1.5 space-y-1 text-xs text-slate-200">
                      {selectedQuest.fast_path_tips.map((tip, i) => (
                        <li key={i} className="flex items-start gap-2">
                          <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-amber-400" />
                          <span>{tip}</span>
                        </li>
                      ))}
                    </ul>
                  </div>
                )}

                {/* Rewards */}
                {(selectedQuest.reward_items.length > 0 ||
                  selectedQuest.reward_currencies.length > 0) && (
                  <div className="mt-3 flex flex-wrap items-center gap-1.5">
                    <span className="text-[11px] font-medium text-slate-400">Rewards:</span>
                    {selectedQuest.reward_currencies.map((rc, idx) => {
                      const cur =
                        currencyById.get(rc.currency_id) ??
                        (rc.currency_id === "MelvorBase:GP"
                          ? currencyById.get("MelvorBase:GoldPieces")
                          : rc.currency_id === "MelvorBase:GoldPieces"
                            ? currencyById.get("MelvorBase:GP")
                            : undefined);
                      const isGp =
                        rc.currency_id === "MelvorBase:GP" ||
                        rc.currency_id === "MelvorBase:GoldPieces";
                      const currencyLabel =
                        cur?.display_name_short ||
                        cur?.display_name ||
                        (isGp ? "GP" : shortEntityId(rc.currency_id));
                      const currencyIcon =
                        cur?.icon_url ?? (isGp ? getGameUiIcon(catalog, "gp") : null);
                      return (
                        <span
                          key={`${rc.currency_id}:${idx}`}
                          className="inline-flex items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium text-amber-200"
                        >
                          {currencyIcon && (
                            <GameIcon
                              iconUrl={currencyIcon}
                              label={currencyLabel}
                              size={14}
                              decorative
                            />
                          )}
                          {formatCompact(rc.quantity)} {currencyLabel}
                        </span>
                      );
                    })}
                    {selectedQuest.reward_items.map((ri) => (
                      <span
                        key={ri.item_id}
                        className="inline-flex items-center gap-1 rounded-md border border-slate-700/80 bg-slate-950/70 px-2 py-0.5 text-[11px] text-slate-200"
                      >
                        {ri.icon && (
                          <GameIcon
                            iconUrl={ri.icon}
                            label={ri.display_name}
                            size={14}
                            decorative
                          />
                        )}
                        {ri.quantity}× {ri.display_name}
                      </span>
                    ))}
                  </div>
                )}
              </section>

              {/* Suggested Skills & Leveling Path */}
              {(selectedQuest.skill_requirements.length > 0 ||
                selectedQuest.custom_requirements.length > 0) && (
                <section className="rounded-2xl border border-slate-800 bg-slate-900/80 p-4">
                  <h3 className="text-sm font-semibold text-slate-100">
                    Suggested Skills &amp; Fastest Leveling Path
                  </h3>
                  <div className="mt-2.5 grid gap-2 sm:grid-cols-2">
                    {selectedQuest.skill_requirements.map((sr) => (
                      <div
                        key={`${sr.skill_id}:${sr.is_required ? "req" : "rec"}:${sr.required_level}`}
                        className={`flex items-center justify-between gap-2 rounded-xl border p-2.5 ${
                          sr.is_met
                            ? "border-emerald-500/30 bg-emerald-500/5"
                            : sr.is_required
                              ? "border-amber-500/40 bg-amber-500/10"
                              : "border-slate-800 bg-slate-950/50"
                        }`}
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <GameIcon
                            iconUrl={getSkillIconUrl(catalog, sr.skill_id)}
                            label={sr.skill_name}
                            size={22}
                            decorative
                            className="shrink-0"
                          />
                          <div className="min-w-0">
                            <div className="flex items-center gap-1.5 text-xs font-semibold text-slate-100">
                              <span>
                                {sr.skill_name} Lv {sr.required_level}
                              </span>
                              <span
                                className={`rounded px-1.5 py-0.2 text-[10px] ${
                                  sr.is_met
                                    ? "bg-emerald-500/20 text-emerald-200"
                                    : sr.is_required
                                      ? "bg-amber-500/20 text-amber-200"
                                      : "bg-slate-800 text-slate-400"
                                }`}
                              >
                                {sr.is_met
                                  ? `Have Lv ${sr.current_level} ✓`
                                  : `Lv ${sr.current_level} → ${sr.required_level}`}
                              </span>
                            </div>
                            {!sr.is_met && !sr.best_method_name && (
                              <div className="text-[11px] text-amber-300">ETA unavailable</div>
                            )}
                            {!sr.is_met && sr.best_method_name && (
                              <div className="truncate text-[11px] text-slate-300">
                                Current rate · {sr.best_method_name} (
                                {formatCompact(sr.best_method_xp_per_hr)} XP/hr ·{" "}
                                {formatHours(sr.estimated_hours)} before supply prep)
                              </div>
                            )}
                          </div>
                        </div>

                        {!sr.is_met && sr.best_method_target && (
                          <button
                            type="button"
                            onClick={() => onOpenTargetInCalculator(sr.best_method_target!)}
                            className="shrink-0 rounded-lg border border-amber-400/40 bg-amber-500/15 px-2.5 py-1 text-[11px] font-medium text-amber-200 transition hover:bg-amber-500/25"
                          >
                            Train
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                  {selectedQuest.custom_requirements.length > 0 && (
                    <div className="mt-2.5 space-y-1 text-xs text-slate-400">
                      {selectedQuest.custom_requirements.map((c, idx) => (
                        <div key={idx} className="flex items-center gap-1.5">
                          <Swords className="h-3.5 w-3.5 shrink-0 text-amber-400/80" />
                          <span>{c}</span>
                        </div>
                      ))}
                    </div>
                  )}
                </section>
              )}

              {/* Combat Gear & Auto-Eat Preparedness */}
              {selectedQuest.combat_advisories.length > 0 && (
                <section className="rounded-2xl border border-slate-800 bg-slate-900/80 p-4">
                  <h3 className="text-sm font-semibold text-slate-100">
                    Combat Gear &amp; Auto-Eat Preparedness
                  </h3>
                  <div className="mt-2.5 grid gap-2.5 md:grid-cols-2">
                    {selectedQuest.combat_advisories.map((ca) => (
                      <div
                        key={ca.enemy_id}
                        className={`rounded-xl border p-3 ${
                          ca.lethal_oneshot_warning
                            ? "border-rose-500/45 bg-rose-500/10"
                            : !ca.safe_in_current_gear
                              ? "border-amber-500/45 bg-amber-500/10"
                              : "border-slate-800 bg-slate-950/60"
                        }`}
                      >
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex items-center gap-2">
                            <GameIcon
                              iconUrl={ca.enemy_icon}
                              label={ca.enemy_name}
                              size={28}
                              decorative
                              className="rounded-md"
                            />
                            <div>
                              <div className="text-xs font-semibold text-slate-100">
                                {ca.enemy_name}{" "}
                                <span className="font-normal text-slate-400">
                                  (Lv {ca.enemy_combat_level} {ca.enemy_style})
                                </span>
                              </div>
                              <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px]">
                                <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-sky-200">
                                  Use {ca.recommended_player_style}
                                </span>
                                {ca.lethal_oneshot_warning ? (
                                  <span className="inline-flex items-center gap-1 rounded bg-rose-500/20 px-1.5 py-0.5 text-rose-200">
                                    <ShieldAlert className="h-3 w-3" />
                                    Lethal ({ca.enemy_max_hit} vs {Math.round(ca.auto_eat_threshold_hp)} AE)
                                  </span>
                                ) : !ca.safe_in_current_gear ? (
                                  <span className="inline-flex items-center gap-1 rounded bg-amber-500/20 px-1.5 py-0.5 text-amber-200">
                                    <AlertTriangle className="h-3 w-3" />
                                    {ca.estimated_kill_time_s <= 0 || !Number.isFinite(ca.estimated_kill_time_s)
                                      ? "Unsafe (0 DPS)"
                                      : `Unsafe (~${Math.round(ca.estimated_kill_time_s)}s/kill)`}
                                  </span>
                                ) : (
                                  <span className="inline-flex items-center gap-1 rounded bg-emerald-500/15 px-1.5 py-0.5 text-emerald-200">
                                    <ShieldCheck className="h-3 w-3" />
                                    Safe (~{Math.round(ca.estimated_kill_time_s)}s/kill)
                                  </span>
                                )}
                              </div>
                            </div>
                          </div>

                          {ca.combat_target && (
                            <button
                              type="button"
                              onClick={() => onOpenCombatTarget(ca.combat_target!)}
                              className="shrink-0 rounded-lg border border-sky-400/40 bg-sky-500/15 px-2.5 py-1 text-[11px] font-medium text-sky-200 transition hover:bg-sky-500/25"
                            >
                              Combat Lab
                            </button>
                          )}
                        </div>
                        {ca.gear_tips.length > 0 && (
                          <ul className="mt-2 space-y-1 text-[11px] text-slate-300">
                            {ca.gear_tips.map((tip, idx) => (
                              <li key={idx}>• {tip}</li>
                            ))}
                          </ul>
                        )}
                      </div>
                    ))}
                  </div>
                </section>
              )}

              {/* Step-by-Step Walkthrough */}
              <section className="rounded-2xl border border-slate-800 bg-slate-900/80 p-4">
                <h3 className="text-sm font-semibold text-slate-100">
                  Step-by-Step Quest Path ({selectedQuest.steps.length} Steps)
                </h3>
                <div className="mt-3 space-y-3">
                  {selectedQuest.steps.map((st) => (
                    <div
                      key={st.step_id}
                      className={`rounded-xl border p-3 ${
                        st.is_current
                          ? "border-amber-400/50 bg-amber-500/5"
                          : st.completed
                            ? "border-emerald-500/25 bg-emerald-500/5 opacity-80"
                            : "border-slate-800 bg-slate-950/50"
                      }`}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          {st.completed ? (
                            <CheckCircle2 className="h-4 w-4 text-emerald-400" />
                          ) : st.is_current ? (
                            <Sparkles className="h-4 w-4 text-amber-300" />
                          ) : (
                            <Lock className="h-3.5 w-3.5 text-slate-500" />
                          )}
                          <span className="text-xs font-semibold text-slate-100">
                            Step {st.step_index + 1}
                            {st.is_current ? " · Current Step" : st.completed ? " · Done" : ""}
                          </span>
                        </div>
                        {!st.completed && st.estimated_hours > 0.005 && (
                          <span className="font-mono text-[11px] text-slate-400">
                            ~{formatHours(st.estimated_hours)}
                          </span>
                        )}
                      </div>
                      {st.description && (
                        <p className="mt-1 text-xs italic text-slate-400">“{st.description}”</p>
                      )}

                      <div className="mt-2.5 space-y-2">
                        {st.objectives.map((obj, oidx) => (
                          <div
                            key={oidx}
                            className="flex flex-col gap-1.5 rounded-lg border border-slate-800/80 bg-slate-900/75 p-2.5"
                          >
                            <div className="flex flex-wrap items-center justify-between gap-2">
                              <div className="flex min-w-0 items-center gap-2">
                                {obj.icon && (
                                  <GameIcon
                                    iconUrl={obj.icon}
                                    label={obj.title}
                                    size={20}
                                    decorative
                                    className="shrink-0 rounded"
                                  />
                                )}
                                <div className="min-w-0">
                                  <div className="text-xs font-medium text-slate-100">
                                    {obj.title}
                                  </div>
                                  <div className="text-[11px] text-slate-400">{obj.detail}</div>
                                </div>
                              </div>
                              <div className="flex items-center gap-2">
                                {obj.is_satisfied && (
                                  <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-200">
                                    Ready ✓
                                  </span>
                                )}
                                {!obj.is_satisfied && obj.estimated_hours > 0.005 && (
                                  <span className="font-mono text-[11px] text-slate-400">
                                    {formatHours(obj.estimated_hours)}
                                  </span>
                                )}
                                {obj.combat_advisory?.combat_target ? (
                                  <button
                                    type="button"
                                    onClick={() =>
                                      onOpenCombatTarget(obj.combat_advisory!.combat_target!)
                                    }
                                    className="rounded-md border border-sky-400/40 bg-sky-500/15 px-2 py-0.5 text-[11px] font-medium text-sky-200 hover:bg-sky-500/25"
                                  >
                                    Combat Lab
                                  </button>
                                ) : (
                                  obj.calculator_target && (
                                    <button
                                      type="button"
                                      onClick={() =>
                                        onOpenTargetInCalculator(obj.calculator_target!, obj.kind==="Provide" && !obj.is_satisfied ? obj.remaining_quantity : undefined)
                                      }
                                      className="rounded-md border border-amber-400/40 bg-amber-500/15 px-2 py-0.5 text-[11px] font-medium text-amber-200 hover:bg-amber-500/25"
                                    >
                                      {obj.kind==="Provide" && !obj.is_satisfied ? `Plan ${formatNumber(obj.remaining_quantity)} more` : "XP Calculator"}
                                    </button>
                                  )
                                )}
                              </div>
                            </div>

                            {obj.thieving_advisory && (
                              <ThievingAdvisoryBadge advisory={obj.thieving_advisory} />
                            )}
                          </div>
                        ))}
                      </div>
                    </div>
                  ))}
                </div>
              </section>
            </>
          )}
        </main>
      </div>
    </div>
  );
}
