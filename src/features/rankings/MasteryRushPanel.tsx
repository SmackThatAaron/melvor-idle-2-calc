import { PlannerLink } from "../planner/PlannerLink";
import {
  AlertTriangle,
  ArrowRight,
  Award,
  CheckCircle2,
  Clock,
  Lock,
  RefreshCw,
  Search,
  Sparkles,
  Zap,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  ThievingAdvisoryBadge,
  ThievingMinSuccessFilterBar,
} from "../../components/ThievingAdvisoryCard";
import { formatHours, formatNumber } from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import { cancelSim, planMasteryRush, planRoute } from "../../lib/ipc";
import { initialSpecificRoute, rememberRoute, type PlannerGoal } from "../../lib/planner";
import {
  buildMasteryRushCacheKey,
  buildPlannerCacheKey,
  type CacheLookupResult,
  formatCacheAge,
  getCachedMasteryRush,
  getCachedOrPriorMasteryRush,
  lookupPlanner,
  setCachedMasteryRush,
  storePlanner,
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
  MasteryRushReport,
  MasteryRushRequest,
  MasteryRushTaskRow,
  PlayerProfile,
} from "../../lib/types";

export interface MasteryRushPanelProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  initialSkillId?: string | null;
  /** When set (e.g. inside the per-skill Calculator view), locks the panel to this skill and hides the skill picker. */
  lockedSkillId?: string | null;
  /** Compact embedded styling without redundant outer card chrome. */
  compact?: boolean;
  useBankStock?: boolean;
  onChangeUseBankStock?: (useBank: boolean) => void;
  onOpenTargetInCalculator?: (target: ChainTarget) => void;
}

/**
 * Resolves a sidebar skill ID to its corresponding Mastery Guild skill ID.
 * Individual combat skills (Attack, Strength, Defence, etc.) map to `MelvorBase:Combat`
 * when they don't have their own separate Mastery Guild ranks.
 */
export function resolveMasterySkillId(
  catalog: CatalogIndexDto | null,
  skillId: string | null | undefined,
): string | null {
  if (!skillId) return null;
  const ranks = catalog?.mastery_guild_ranks ?? [];
  if (ranks.length > 0) {
    if (ranks.some((r) => r.skill_id === skillId)) return skillId;
    const summary = catalog?.skills.find((s) => s.id === skillId);
    if (summary?.is_combat && ranks.some((r) => r.skill_id === "MelvorBase:Combat")) {
      return "MelvorBase:Combat";
    }
  }
  return skillId;
}

type TaskSortKey = "eta" | "ptsPerHr" | "points" | "progressPct";

function categoryBadgeClass(catName: string): string {
  const lower = catName.toLowerCase();
  if (lower.includes("novice")) {
    return "border-slate-600/60 bg-slate-800/70 text-slate-200";
  }
  if (lower.includes("easy")) {
    return "border-emerald-500/45 bg-emerald-500/15 text-emerald-200";
  }
  if (lower.includes("adept")) {
    return "border-sky-500/45 bg-sky-500/15 text-sky-200";
  }
  if (lower.includes("intermediate")) {
    return "border-indigo-500/45 bg-indigo-500/15 text-indigo-200";
  }
  if (lower.includes("hard")) {
    return "border-amber-500/45 bg-amber-500/15 text-amber-200";
  }
  return "border-rose-500/45 bg-rose-500/15 text-rose-200";
}

function masteryGoal(req: MasteryRushRequest): PlannerGoal {
  return { Mastery: {
    skill_id: req.skill_id,
    rank_id: req.target_rank_id,
    min_thieving_success_chance: req.min_thieving_success_chance,
  } };
}

function validSchedule(schedule: PlayerProfile["afk_schedule"]) {
  const positive = (hours: number) => Number.isFinite(hours) && hours > 0;
  if (schedule === "Continuous") return true;
  if ("Repeating" in schedule) return schedule.Repeating.length > 0 && schedule.Repeating.every(positive);
  const { hours, offline_cap_hours } = schedule.SingleWindow;
  return positive(hours) && (offline_cap_hours == null || positive(offline_cap_hours));
}

function useScheduledRank(request: MasteryRushRequest, catalog: CatalogIndexDto) {
  const { profile } = request;
  const settings = useMemo(() => initialSpecificRoute(profile, catalog, masteryGoal(request)),
    [catalog, profile, request]);
  const keys = useMemo(() => [true, false].map((deep) =>
    buildPlannerCacheKey({ ...settings, profile, deep }, catalog)), [catalog, profile, settings]);
  const subscribe = useCallback((refresh: () => void) =>
    subscribeSimCache((bucket, key) => {
      if (bucket === "planner" && keys.includes(key)) refresh();
    }), [keys]);
  const planned = useSyncExternalStore(subscribe, () => {
    for (const key of keys) {
      const hit = lookupPlanner(key, profile);
      if (hit && !hit.stale) return hit.report;
    }
    return null;
  });
  return { keys, settings, planned };
}

// The tab and the expanded panel must agree when a funded route is cached.
// A partial rate projection cannot tell the player when a rank will finish.
export function NextRankTime({ catalog, profile, skillId }: {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  skillId: string;
}) {
  const request = useMemo<MasteryRushRequest>(() => ({
    profile,
    skill_id: skillId,
    target_rank_id: null,
    use_bank_stock: true,
    include_locked: true,
    min_thieving_success_chance: null,
  }), [profile, skillId]);
  const { planned } = useScheduledRank(request, catalog);
  const key = useMemo(() => buildMasteryRushCacheKey(request, catalog), [catalog, request]);
  const subscribe = useCallback((refresh: () => void) =>
    subscribeSimCache((bucket, changed) => {
      if (bucket === "mastery" && key === changed) refresh();
    }), [key]);
  const preview = useSyncExternalStore(subscribe, () => getCachedMasteryRush(key)?.value ?? null);
  if (!validSchedule(profile.afk_schedule)) return null;
  const route = planned?.fewer_switches ?? planned?.fastest;
  const hours = planned ? route?.hours : preview?.can_reach_target && preview.points_needed > 0
    ? preview.total_rush_hours : null;
  if (hours == null || !Number.isFinite(hours) || hours <= 0) return null;
  return (
    <span
      className="mi2-mono rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] leading-none text-amber-200"
      title={route ? "Uses your bank and check-in schedule" : "Training and supply rates only. Open the tier to estimate with your schedule."}
    >
      {formatHours(hours)} {route ? "incl. waits" : "by rate"}
    </span>
  );
}

/** Reuse either pass. Only an explicit request starts a quick foreground replay. */
function ScheduledMasteryTime({ request, catalog }: {
  request: MasteryRushRequest;
  catalog: CatalogIndexDto;
}) {
  const { profile } = request;
  const { keys, settings, planned } = useScheduledRank(request, catalog);
  const warming = useSyncExternalStore(subscribeBackgroundSimKey,
    () => keys.some(isKeyComputingInBackground));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const running = useRef(false);
  useEffect(() => () => {
    if (running.current) {
      running.current = false;
      void cancelSim("planner").catch(() => {});
    }
  }, []);
  async function estimate(deep = false) {
    const key = keys[deep ? 0 : 1];
    if (running.current || keys.some(isKeyComputingInBackground) ||
        lookupPlanner(key, profile)?.stale === false) return;
    running.current = true;
    setBusy(true);
    setError("");
    const release = acquireForegroundSim();
    try {
      const report = await planRoute({ ...settings, profile, deep });
      if (!running.current) return;
      storePlanner(key, profile, report);
      rememberRoute(profile.id, settings);
    } catch (err) {
      if (running.current) setError(String(err));
    } finally {
      release();
      if (running.current) {
        running.current = false;
        setBusy(false);
      }
    }
  }
  if (!validSchedule(profile.afk_schedule)) {
    return <p className="mt-2 text-xs text-amber-200">Set positive AFK windows and offline caps to estimate elapsed time.</p>;
  }
  if (!planned) {
    if (settings.max_upgrades < 0 || !Number.isSafeInteger(settings.max_upgrades) ||
        settings.setup_hours < 0 || settings.excluded_skills.some((id) => typeof id !== "string")) {
      return <p className="mt-2 text-xs text-amber-200">Check optional upgrade limits in Route Planner.</p>;
    }
    return <div className="mt-2 text-xs" aria-live="polite">
      {busy || warming ? "Checking supplies and schedule…" : (
        <>
          <button type="button" className="route-link" onClick={() => estimate()}>
            Estimate with my schedule
          </button>
          {error && <p role="alert" className="text-amber-200">{error}</p>}
        </>
      )}
    </div>;
  }
  const route = planned.fewer_switches ?? planned.fastest;
  if (!route) {
    const [first, ...others] = planned.rejected;
    return <div className="mt-2 text-xs text-amber-200" aria-live="polite">
      <p>No validated route in this {planned.deep ? "refined" : "quick"} search.</p>
      <p>{first ?? planned.warnings[0] ?? "Open the rank plan to review what blocked it."}</p>
      {others.length > 0 && (
        <details className="mt-1">
          <summary className="cursor-pointer">Other blocked routes ({others.length})</summary>
          <ul className="list-disc space-y-1 pl-4">
            {others.map((reason, index) => <li key={index}>{reason}</li>)}
          </ul>
        </details>
      )}
      {!planned.deep && (busy || warming ? "Checking supplies and schedule…" : (
        <button type="button" className="route-link mt-1" onClick={() => estimate(true)}>
          Try a deeper search
        </button>
      ))}
      {error && <p role="alert">{error}</p>}
    </div>;
  }
  const warning = planned.warnings[0] ?? route.warnings[0];
  return (
    <div className="mt-3 border-t border-[var(--mi2-border)] pt-2 text-xs" aria-label="Scheduled rank plan">
      <div className="flex flex-wrap items-baseline justify-between gap-1">
        <span>Validated with your bank and schedule</span>
        <strong className="mi2-mono text-2xl font-bold text-[#f5d388]">{formatHours(route.hours)}</strong>
      </div>
      <div className="text-[var(--mi2-text-muted)]">
        Includes {formatHours(route.wait_hours)} waiting · {route.check_ins} check-in{route.check_ins === 1 ? "" : "s"}
        {planned.deep ? " · Refined" : " · Quick estimate"}
      </div>
      {planned.fewer_switches && planned.fastest && (
        <>
          <div>Fewer switches · {route.manual_switches} within 5% of fastest</div>
          <div>Fastest option · {formatHours(planned.fastest.hours)} with {planned.fastest.manual_switches} switches</div>
        </>
      )}
      {warning && <p className="text-amber-200">{warning}</p>}
    </div>
  );
}

export function MasteryRushPanel({
  catalog,
  profile,
  initialSkillId = null,
  lockedSkillId = null,
  compact = false,
  useBankStock: controlledUseBankStock,
  onChangeUseBankStock,
  onOpenTargetInCalculator,
}: MasteryRushPanelProps) {
  const [localUseBankStock, setLocalUseBankStock] = useState(true);
  const useBankStock = controlledUseBankStock ?? localUseBankStock;
  const handleSetUseBankStock = useCallback(
    (next: boolean) => {
      if (onChangeUseBankStock) {
        onChangeUseBankStock(next);
      } else {
        setLocalUseBankStock(next);
      }
    },
    [onChangeUseBankStock],
  );
  const masterySkills = useMemo(() => {
    const skills = catalog?.skills ?? [];
    const rankSkillIds = new Set<string>();
    for (const r of catalog?.mastery_guild_ranks ?? []) {
      if (r.skill_id) rankSkillIds.add(r.skill_id);
    }
    const seen = new Set<string>();
    const list: Array<{ id: string; display_name: string; icon_url: string | null }> = [];
    if (rankSkillIds.size > 0) {
      for (const s of skills) {
        if (rankSkillIds.has(s.id) && !seen.has(s.id)) {
          seen.add(s.id);
          list.push({ id: s.id, display_name: s.display_name, icon_url: s.icon_url });
        }
      }
      for (const id of rankSkillIds) {
        if (!seen.has(id)) {
          seen.add(id);
          list.push({
            id,
            display_name: id.split(":").pop() ?? id,
            icon_url: getSkillIconUrl(catalog, id) ?? getGameUiIcon(catalog, "combat"),
          });
        }
      }
      return list;
    }
    for (const s of skills) {
      if (!seen.has(s.id)) {
        seen.add(s.id);
        list.push({ id: s.id, display_name: s.display_name, icon_url: s.icon_url });
      }
    }
    if (!seen.has("MelvorBase:Combat")) {
      list.push({
        id: "MelvorBase:Combat",
        display_name: "Combat",
        icon_url: getGameUiIcon(catalog, "combat"),
      });
    }
    return list;
  }, [catalog]);

  const resolvedLockedSkillId = useMemo(
    () => resolveMasterySkillId(catalog, lockedSkillId),
    [catalog, lockedSkillId],
  );

  const [selectedSkillId, setSelectedSkillId] = useState<string>(() => {
    if (resolvedLockedSkillId) return resolvedLockedSkillId;
    if (initialSkillId && initialSkillId !== "") return initialSkillId;
    return masterySkills[0]?.id ?? "MelvorBase:Woodcutting";
  });
  const effectiveSkillId = resolvedLockedSkillId ?? selectedSkillId;
  const [targetRankId, setTargetRankId] = useState<string>("");
  const [includeLocked, setIncludeLocked] = useState(false);
  const [minThievingSuccess, setMinThievingSuccess] = useState<number>(0);
  const [searchQuery, setSearchQuery] = useState("");
  const [sortBy, setSortBy] = useState<TaskSortKey>("eta");

  const [plan, setPlan] = useState<(CacheLookupResult<MasteryRushReport> & {
    requestKey: string;
  }) | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const reqSeqRef = useRef(0);
  const attachedBgKeyRef = useRef<string | null>(null);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const isMountedRef = useRef(true);

  const releaseForegroundSlot = useCallback(() => {
    if (foregroundReleaseRef.current) {
      const release = foregroundReleaseRef.current;
      foregroundReleaseRef.current = null;
      release();
    }
  }, []);

  const loadingRef = useRef(false);
  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      const wasLoading = loadingRef.current;
      isMountedRef.current = false;
      loadingRef.current = false;
      attachedBgKeyRef.current = null;
      reqSeqRef.current += 1;
      releaseForegroundSlot();
      if (wasLoading) {
        void cancelSim("mastery_rush").catch(() => {});
      }
    };
  }, [releaseForegroundSlot]);

  useEffect(() => {
    if (resolvedLockedSkillId) {
      setSelectedSkillId(resolvedLockedSkillId);
      setTargetRankId("");
    }
  }, [resolvedLockedSkillId]);

  useEffect(() => {
    if (
      !resolvedLockedSkillId &&
      initialSkillId &&
      initialSkillId !== "" &&
      initialSkillId !== selectedSkillId
    ) {
      setSelectedSkillId(initialSkillId);
      setTargetRankId("");
    }
  }, [initialSkillId, resolvedLockedSkillId]);

  const currentRequest = useMemo<MasteryRushRequest | null>(() => {
    if (!effectiveSkillId) return null;
    // Always fetch with include_locked=true so toggling "Show locked tasks" is instant
    // and shares the exact prewarmed cache key for every skill!
    return {
      profile,
      skill_id: effectiveSkillId,
      target_rank_id: targetRankId || null,
      use_bank_stock: useBankStock,
      include_locked: true,
      min_thieving_success_chance:
        effectiveSkillId === "MelvorBase:Thieving" && minThievingSuccess > 0
          ? minThievingSuccess
          : null,
    };
  }, [profile, effectiveSkillId, targetRankId, useBankStock, minThievingSuccess]);

  const currentCacheKey = useMemo(() => {
    if (!catalog || !currentRequest) return null;
    return buildMasteryRushCacheKey(currentRequest, catalog);
  }, [catalog, currentRequest]);

  const visiblePlan = plan?.requestKey === currentCacheKey ? plan : null;
  const report = visiblePlan?.entry.value ?? null;
  const cachedAtMs = visiblePlan?.entry.savedAtMs ?? null;

  const runPlanner = useCallback(
    async (forceRefresh = false) => {
      if (!catalog || !currentRequest || !currentCacheKey) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        releaseForegroundSlot();
        setPlan(null);
        setError(null);
        setLoading(false);
        return;
      }
      const lookup = getCachedOrPriorMasteryRush(currentCacheKey, profile.id);
      setPlan(lookup && { ...lookup, requestKey: currentCacheKey });
      if (!forceRefresh && lookup && !lookup.isPrior) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        releaseForegroundSlot();
        setError(null);
        setLoading(false);
        return;
      }

      if (!forceRefresh && isKeyComputingInBackground(currentCacheKey)) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = currentCacheKey;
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
        const res = await planMasteryRush(currentRequest);
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        const stored = setCachedMasteryRush(currentCacheKey, profile.id, res);
        setPlan({ entry: stored, requestKey: currentCacheKey, isPrior: false });
      } catch (err) {
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        if (msg.toLowerCase().includes("cancel")) {
          setPlan((prev) => (prev?.isPrior ? null : prev));
        } else {
          setError(msg);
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
    [catalog, currentRequest, currentCacheKey, profile.id, releaseForegroundSlot],
  );

  // Live-hydrate the panel if background startup prewarm finishes this skill while mounted
  useEffect(() => {
    if (!currentCacheKey) return;
    return subscribeSimCache((bucket, key) => {
      if (bucket !== "mastery" || key !== currentCacheKey) return;
      const hit = getCachedMasteryRush(currentCacheKey);
      if (hit && hit.profileId === profile.id && isMountedRef.current) {
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        releaseForegroundSlot();
        setPlan({ entry: hit, requestKey: currentCacheKey, isPrior: false });
        setLoading(false);
        setError(null);
      }
    });
  }, [currentCacheKey, profile.id, releaseForegroundSlot]);

  // Recover in foreground if an attached background prewarm job ends/cancels/is preempted without caching.
  useEffect(() => {
    if (!currentCacheKey) return;
    return subscribeBackgroundSimKey((activeBgKey) => {
      if (attachedBgKeyRef.current !== currentCacheKey || activeBgKey === currentCacheKey) return;
      attachedBgKeyRef.current = null;
      const seq = reqSeqRef.current;
      queueMicrotask(() => {
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        const hit = getCachedMasteryRush(currentCacheKey);
        if (hit && hit.profileId === profile.id) {
          reqSeqRef.current += 1;
          setPlan({ entry: hit, requestKey: currentCacheKey, isPrior: false });
          setLoading(false);
          setError(null);
          return;
        }
        void runPlanner(false);
      });
    });
  }, [currentCacheKey, profile.id, runPlanner]);

  useEffect(() => {
    void runPlanner(false);
  }, [runPlanner]);

  const filteredTasks = useMemo(() => {
    const list = (report?.all_tasks ?? []).filter(
      (t) => includeLocked || t.status !== "Locked",
    );
    const q = searchQuery.trim().toLowerCase();
    const filtered = q
      ? list.filter(
          (t) =>
            t.title.toLowerCase().includes(q) ||
            t.detail.toLowerCase().includes(q) ||
            t.category_name.toLowerCase().includes(q) ||
            (t.best_activity_name ?? "").toLowerCase().includes(q),
        )
      : list;

    return [...filtered].sort((a, b) => {
      const statusOrder = (r: MasteryRushTaskRow) =>
        r.status === "Ready" ? 0 : r.status === "ManualOrRng" ? 1 : 2;
      const so = statusOrder(a) - statusOrder(b);
      if (so !== 0) return so;

      if (sortBy === "eta") {
        const ah = a.estimated_hours >= 0 ? a.estimated_hours : Number.POSITIVE_INFINITY;
        const bh = b.estimated_hours >= 0 ? b.estimated_hours : Number.POSITIVE_INFINITY;
        return ah - bh || b.points - a.points;
      }
      if (sortBy === "ptsPerHr") {
        return b.points_per_hour - a.points_per_hour || b.points - a.points;
      }
      if (sortBy === "points") {
        const ah = a.estimated_hours >= 0 ? a.estimated_hours : Number.POSITIVE_INFINITY;
        const bh = b.estimated_hours >= 0 ? b.estimated_hours : Number.POSITIVE_INFINITY;
        return b.points - a.points || ah - bh;
      }
      const ap = a.target_progress > 0 ? a.current_progress / a.target_progress : 0;
      const bp = b.target_progress > 0 ? b.current_progress / b.target_progress : 0;
      return bp - ap;
    });
  }, [report?.all_tasks, includeLocked, searchQuery, sortBy]);

  const masteryIconUrl = getGameUiIcon(catalog, "mastery");
  const skillIconUrl = getSkillIconUrl(catalog, effectiveSkillId);

  const progressPct =
    report && report.target_rank && report.target_rank.required_points > 0
      ? Math.min(100, (report.earned_points / report.target_rank.required_points) * 100)
      : 100;

  // Group consecutive recommended steps that share the same activity/spot so they render
  // bundled cleanly together with zero unnecessary backtracking.
  const spotBundles = useMemo(() => {
    const steps = report?.recommended_steps ?? [];
    const bundles: Array<{
      key: string;
      activityName: string;
      activityIcon: string | null;
      activityTarget: ChainTarget | null;
      sharedPriorityFish: string | null;
      hasMixedPriorityFish: boolean;
      totalSpotHours: number;
      totalSpotPoints: number;
      startIndex: number;
      steps: MasteryRushTaskRow[];
    }> = [];
    const spotKeyOf = (s: MasteryRushTaskRow): string => {
      const tgt = s.best_activity_target;
      return JSON.stringify([tgt, s.best_activity_name ?? s.task_id]);
    };
    for (let i = 0; i < steps.length; i += 1) {
      const s = steps[i];
      const actKey = spotKeyOf(s);
      const last = bundles[bundles.length - 1];
      if (last && last.key === actKey) {
        last.steps.push(s);
        last.totalSpotHours += s.incremental_hours;
        last.totalSpotPoints += s.points;
        const fish = s.priority_fish_name ?? null;
        if (fish && last.sharedPriorityFish && fish !== last.sharedPriorityFish) {
          last.hasMixedPriorityFish = true;
          last.sharedPriorityFish = null;
        } else if (fish && !last.sharedPriorityFish && !last.hasMixedPriorityFish) {
          last.sharedPriorityFish = fish;
        }
      } else {
        bundles.push({
          key: actKey,
          activityName: s.best_activity_name ?? s.title,
          activityIcon: s.best_activity_icon ?? null,
          activityTarget: s.best_activity_target ?? null,
          sharedPriorityFish: s.priority_fish_name ?? null,
          hasMixedPriorityFish: false,
          totalSpotHours: s.incremental_hours,
          totalSpotPoints: s.points,
          startIndex: i,
          steps: [s],
        });
      }
    }
    return bundles;
  }, [report?.recommended_steps]);

  return (
    <div className={compact ? "space-y-3 p-3.5" : "space-y-4"} data-testid="mastery-rush-panel">
      {/* Control Bar */}
      <div className={compact ? "space-y-2.5 rounded-xl border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/60 p-3" : "mi2-card space-y-3 p-4"}>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <GameIcon
              iconUrl={skillIconUrl ?? masteryIconUrl}
              label={report?.skill_name ?? "Mastery Rush"}
              size={compact ? 22 : 26}
              decorative
              className="mi2-sprite"
            />
            <div>
              <h2 className="text-sm font-bold text-[var(--mi2-text)]">
                {report?.skill_name
                  ? `${report.skill_name} · Next Mastery Tier`
                  : "Next Mastery Unlock Rush Planner"}
              </h2>
              <p className="text-[11px] text-[var(--mi2-text-muted)]">
                Estimates include supply prep and passive production. The scheduled plan checks
                your bank, AFK waits and safety stock and may choose different tasks.
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <PlannerLink text={useBankStock ? "Plan this rank" : "Plan with current bank"}
              goal={currentRequest && masteryGoal(currentRequest)} />
            <div
              role="group"
              aria-label="Mastery rush bank sourcing"
              className="inline-flex overflow-hidden rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] p-0.5 text-[11px]"
            >
              <button
                type="button"
                aria-pressed={useBankStock}
                onClick={() => handleSetUseBankStock(true)}
                className={`rounded-md px-2.5 py-1 font-semibold transition ${
                  useBankStock
                    ? "bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                Use Bank
              </button>
              <button
                type="button"
                aria-pressed={!useBankStock}
                onClick={() => handleSetUseBankStock(false)}
                className={`rounded-md px-2.5 py-1 font-semibold transition ${
                  !useBankStock
                    ? "bg-[var(--mi2-emerald-soft)] text-[var(--mi2-emerald)]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                No Bank
              </button>
            </div>

            {cachedAtMs !== null && visiblePlan?.isPrior && (
              <span className="text-xs text-amber-300">
                Outdated plan · {formatCacheAge(cachedAtMs)}{loading && " · Updating…"}
              </span>
            )}
            {cachedAtMs !== null && !visiblePlan?.isPrior && !loading && (
              <span
                data-testid="mastery-rush-cache-badge"
                className="rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-1 text-[10px] font-semibold text-emerald-300"
                title="Precomputed & cached for your current character stats"
              >
                Cached · {formatCacheAge(cachedAtMs)}
              </span>
            )}
            {cachedAtMs !== null && !visiblePlan?.isPrior && loading && (
              <span className="rounded-md border border-sky-500/35 bg-sky-500/10 px-2 py-1 text-[10px] font-semibold text-sky-200">
                Updating cached…
              </span>
            )}

            <button
              type="button"
              onClick={() => void runPlanner(true)}
              disabled={loading}
              className="mi2-btn-gold inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} aria-hidden="true" />
              {loading ? "Solving…" : "Recalculate"}
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-3">
          {!resolvedLockedSkillId && (
            <label className="flex items-center gap-2 text-xs text-[var(--mi2-text-muted)]">
              <span className="font-medium">Skill</span>
              <select
                aria-label="Mastery rush skill"
                value={effectiveSkillId}
                onChange={(e) => {
                  setSelectedSkillId(e.target.value);
                  setTargetRankId("");
                }}
                className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1.5 text-xs font-medium text-[var(--mi2-text)]"
              >
                {masterySkills.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.display_name}
                  </option>
                ))}
              </select>
            </label>
          )}

          {report && report.all_ranks.length > 0 && (
            <label className="flex items-center gap-2 text-xs text-[var(--mi2-text-muted)]">
              <span className="font-medium">Target Mastery Rank</span>
              <select
                aria-label="Target Mastery rank"
                value={targetRankId || report.target_rank?.id || ""}
                onChange={(e) => setTargetRankId(e.target.value)}
                className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1.5 text-xs font-medium text-[var(--mi2-text)]"
              >
                {report.all_ranks
                  .filter((r) => !r.unlocked || r.id === report.target_rank?.id)
                  .map((r) => (
                    <option key={r.id} value={r.id}>
                      {r.display_name} ({Math.round(r.point_percent_required * 100)}% ·{" "}
                      {r.required_points} pts)
                    </option>
                  ))}
              </select>
            </label>
          )}

          <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-[var(--mi2-text-muted)]">
            <input
              type="checkbox"
              checked={includeLocked}
              onChange={(e) => setIncludeLocked(e.target.checked)}
              className="rounded border-slate-700 accent-[var(--mi2-gold)]"
            />
            <span>Show locked tasks</span>
          </label>

          {effectiveSkillId === "MelvorBase:Thieving" && (
            <ThievingMinSuccessFilterBar
              value={minThievingSuccess}
              onChange={setMinThievingSuccess}
              compact
            />
          )}
        </div>

        {report && !report.has_saved_task_progress && (
          <div className="flex items-center gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-200">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span>
              Tip: Re-import your latest <strong>.sav</strong> file once to load your exact partial
              progress on every individual Mastery Guild task (until then, incomplete tasks assume 0
              partial progress).
            </span>
          </div>
        )}
      </div>

      {error && (
        <div
          role="alert"
          className="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
        >
          Failed to plan Mastery rush: {error}
        </div>
      )}

      {report && (
        <>
          {/* Hero Summary Card */}
          <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
            <div className="mi2-card p-4">
              <div className="flex items-center justify-between text-[11px] text-[var(--mi2-text-dim)]">
                <span className="font-semibold uppercase tracking-wide">Mastery Progress</span>
                <span className="mi2-mono text-[var(--mi2-gold)]">
                  {report.earned_percent.toFixed(1)}%
                </span>
              </div>
              <div className="mt-1.5 flex items-baseline gap-2">
                <span className="mi2-mono text-xl font-bold text-[var(--mi2-text)]">
                  {report.earned_points}
                </span>
                <span className="text-xs text-[var(--mi2-text-muted)]">
                  / {report.target_rank?.required_points ?? report.total_points} pts
                </span>
              </div>
              <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-[var(--mi2-bg)]">
                <div
                  className="h-full rounded-full bg-gradient-to-r from-[var(--mi2-gold)] to-[var(--mi2-emerald)] transition-[width] duration-200"
                  style={{ width: `${Math.max(2, progressPct)}%` }}
                />
              </div>
              <div className="mt-2 flex items-center justify-between text-[11px] text-[var(--mi2-text-muted)]">
                <span>{report.current_rank?.display_name ?? "No Rank"}</span>
                <ArrowRight className="h-3 w-3 text-[var(--mi2-text-dim)]" aria-hidden="true" />
                <span className="font-semibold text-[#f5d388]">
                  {report.target_rank?.display_name ?? "Maxed"}
                </span>
              </div>
            </div>

            <div className="mi2-card p-4">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-[var(--mi2-text-dim)]">
                <Zap className="h-3.5 w-3.5 text-[var(--mi2-emerald)]" aria-hidden="true" />
                <span>{report.can_reach_target ? "Training and supply prep" : "Partial training and prep"}</span>
              </div>
              {report.points_needed <= 0 ? (
                <div className="mt-2 flex items-center gap-2 text-sm font-bold text-[var(--mi2-emerald)]">
                  <CheckCircle2 className="h-5 w-5" aria-hidden="true" />
                  <span>Target Rank Already Unlocked!</span>
                </div>
              ) : report.recommended_steps.length === 0 ? (
                <div className="mt-2 text-xs text-amber-200">
                  No eligible task could be timed with the current setup. Check the task requirements below.
                </div>
              ) : (
                <>
                  <div className="mi2-mono mt-1.5 text-base font-bold text-[var(--mi2-emerald)]">
                    {formatHours(report.total_rush_hours)} <span className="text-xs font-normal">rate estimate</span>
                  </div>
                  <div className="mt-1 text-[11px] text-[var(--mi2-text-muted)]">
                    <strong>{report.recommended_steps.length}</strong> task
                    {report.recommended_steps.length === 1 ? "" : "s"} &rarr;{" "}
                    <strong className="text-[#f5d388]">+{report.rush_points_gained} pts</strong>{" "}
                    (need {report.points_needed} pts)
                    {(report.projected_skill_level ?? 0) > (report.starting_skill_level ?? 0) && (
                      <span className="ml-1.5 inline-flex items-center rounded border border-emerald-500/40 bg-emerald-500/15 px-1.5 py-0.2 text-[10px] font-semibold text-emerald-200">
                        Lv {report.starting_skill_level} &rarr; Lv {report.projected_skill_level}
                        {(report.mid_plan_unlocks_count ?? 0) > 0 &&
                          ` · +${report.mid_plan_unlocks_count} unlocked mid-path`}
                      </span>
                    )}
                    {!report.can_reach_target && (
                      <span className="ml-1 text-amber-300">
                        · still need{" "}
                        {report.points_needed - report.rush_points_gained} pts
                      </span>
                    )}
                  </div>
                </>
              )}
              {catalog && currentRequest && useBankStock && report.points_needed > 0 && !visiblePlan?.isPrior && (
                <ScheduledMasteryTime key={currentCacheKey} request={currentRequest} catalog={catalog} />
              )}
            </div>

            <div className="mi2-card p-4">
              <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wide text-[var(--mi2-text-dim)]">
                <Award className="h-3.5 w-3.5 text-[var(--mi2-gold)]" aria-hidden="true" />
                <span>Next Unlock Rewards</span>
              </div>
              <div className="mt-1.5 text-xs font-semibold text-[#f5d388]">
                {report.target_rank?.display_name ?? "All Ranks Unlocked"}
              </div>
              <div className="mt-1.5 flex flex-wrap gap-1.5">
                {(report.target_rank?.reward_summaries ?? []).length > 0 ? (
                  report.target_rank!.reward_summaries.map((rew, i) => (
                    <span
                      key={i}
                      className="rounded-md border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2 py-0.5 text-[11px] font-medium text-[#f5d388]"
                    >
                      {rew}
                    </span>
                  ))
                ) : (
                  <span className="text-[11px] text-[var(--mi2-text-dim)]">
                    Rank milestone progression
                  </span>
                )}
              </div>
            </div>
          </div>

          {/* Estimated plan */}
          {report.recommended_steps.length > 0 && (
            <section className="mi2-card overflow-hidden" aria-label="Recommended mastery path">
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--mi2-border)] bg-[var(--mi2-gold-soft)]/50 px-4 py-2.5">
                <div className="flex items-center gap-2 text-xs font-bold text-[#f5d388]">
                  <Sparkles className="h-4 w-4" aria-hidden="true" />
                  <span>
                    {report.can_reach_target ? "Suggested route to" : "Partial route toward"} {report.target_rank?.display_name} ({spotBundles.length}{" "}
                    {spotBundles.length === 1 ? "spot" : "spots"} · {report.recommended_steps.length}{" "}
                    {report.recommended_steps.length === 1 ? "task" : "tasks"} ·{" "}
                    {formatHours(report.total_rush_hours)} estimated)
                  </span>
                </div>
                <span className="mi2-mono text-[11px] text-[var(--mi2-text-muted)]">
                  Compatible tasks grouped · unlocks checked between steps
                </span>
              </div>

              <div className="divide-y divide-[var(--mi2-border)]">
                {spotBundles.map((bundle, bundleIdx) => {
                  const prevBundleLastStep =
                    bundleIdx > 0
                      ? spotBundles[bundleIdx - 1].steps[
                          spotBundles[bundleIdx - 1].steps.length - 1
                        ]
                      : null;
                  const levelBeforeBundle =
                    prevBundleLastStep?.level_after_step ??
                    report.starting_skill_level ??
                    0;
                  const levelAfterBundle =
                    bundle.steps[bundle.steps.length - 1]?.level_after_step ?? levelBeforeBundle;
                  const leveledUpHere =
                    levelBeforeBundle > 0 && levelAfterBundle > levelBeforeBundle;

                  const isMulti = bundle.steps.length > 1;
                  if (!isMulti) {
                    const step = bundle.steps[0];
                    const pct =
                      step.target_progress > 0
                        ? Math.min(100, (step.current_progress / step.target_progress) * 100)
                        : 0;
                    return (
                      <div
                        key={step.task_id}
                        data-testid={`mastery-rush-step-${bundle.startIndex + 1}`}
                        className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 hover:bg-[var(--mi2-surface-hover)]/45"
                      >
                        <div className="flex min-w-0 flex-1 items-center gap-3">
                          <span className="mi2-mono flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[11px] font-bold text-[#f5d388]">
                            {bundleIdx + 1}
                          </span>
                          {step.best_activity_icon && (
                            <GameIcon
                              iconUrl={step.best_activity_icon}
                              label={step.best_activity_name ?? step.title}
                              size={24}
                              decorative
                              className="mi2-sprite shrink-0"
                            />
                          )}
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="text-xs font-semibold text-[var(--mi2-text)]">
                                {step.title}
                              </span>
                              <span
                                className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${categoryBadgeClass(
                                  step.category_name,
                                )}`}
                              >
                                {step.category_name} · +{step.points} pt
                                {step.points === 1 ? "" : "s"}
                              </span>
                              {step.unlocked_at_level != null && (
                                <span className="rounded border border-violet-400/45 bg-violet-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-violet-200">
                                  Unlocked at Lv {step.unlocked_at_level}
                                </span>
                              )}
                              {leveledUpHere && (
                                <span className="rounded border border-emerald-400/45 bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-200">
                                  Levels to Lv {levelAfterBundle}
                                </span>
                              )}
                              {step.priority_fish_name && (
                                <span
                                  data-testid={`mastery-priority-fish-${bundle.startIndex + 1}`}
                                  className="rounded border border-sky-400/45 bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-sky-200"
                                >
                                  Priority Fish: {step.priority_fish_name}
                                </span>
                              )}
                              {step.includes_upstream_crafting && (
                                <span className="rounded border border-sky-500/35 bg-sky-500/10 px-1.5 py-0.5 text-[10px] text-sky-200">
                                  incl. {Math.round(step.upstream_time_share * 100)}% gather/craft
                                </span>
                              )}
                            </div>
                            <div className="mt-1 flex flex-wrap items-center gap-3 text-[11px] text-[var(--mi2-text-muted)]">
                              <span>
                                Method ·{" "}
                                <strong className="text-[var(--mi2-text)]">{step.detail}</strong>
                              </span>
                              <span className="mi2-mono text-[10.5px]">
                                {formatNumber(Math.floor(step.current_progress))} /{" "}
                                {formatNumber(Math.ceil(step.target_progress))} ({pct.toFixed(0)}%)
                              </span>
                            </div>
                            {step.thieving_advisory && (
                              <div className="mt-1.5">
                                <ThievingAdvisoryBadge advisory={step.thieving_advisory} />
                              </div>
                            )}
                          </div>
                        </div>

                        <div className="flex shrink-0 items-center gap-4">
                          <div className="text-right tabular-nums">
                            <div className="mi2-mono flex items-center justify-end gap-1 text-xs font-bold text-[var(--mi2-emerald)]">
                              <Clock className="h-3 w-3" aria-hidden="true" />
                              <span>+{formatHours(step.incremental_hours)}</span>
                            </div>
                            <div className="mi2-mono text-[10px] text-[var(--mi2-text-dim)]">
                              Cumul: {formatHours(step.cumulative_hours)} · +{step.cumulative_points}{" "}
                              pts
                            </div>
                          </div>

                          {step.best_activity_target && onOpenTargetInCalculator && (
                            <button
                              type="button"
                              onClick={() => onOpenTargetInCalculator(step.best_activity_target!)}
                              className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)] hover:text-[#f5d388]"
                            >
                              Open
                            </button>
                          )}
                        </div>
                      </div>
                    );
                  }

                  // Bundled multi-task spot card (simultaneous progress at one spot!)
                  const lastStep = bundle.steps[bundle.steps.length - 1];
                  return (
                    <div
                      key={`bundle-${bundle.key}`}
                      data-testid={`mastery-rush-bundle-${bundleIdx + 1}`}
                      className="border-l-2 border-l-[var(--mi2-gold)] bg-[var(--mi2-gold-soft)]/15 px-4 py-2.5"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-3">
                        <div className="flex min-w-0 flex-1 items-center gap-3">
                          <span className="mi2-mono flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[11px] font-bold text-[#f5d388]">
                            {bundleIdx + 1}
                          </span>
                          {bundle.activityIcon && (
                            <GameIcon
                              iconUrl={bundle.activityIcon}
                              label={bundle.activityName}
                              size={24}
                              decorative
                              className="mi2-sprite shrink-0"
                            />
                          )}
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="text-xs font-bold text-[#f5d388]">
                                {bundle.activityName}
                              </span>
                              <span className="rounded border border-emerald-500/40 bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-200">
                                Same spot · {bundle.steps.length} simultaneous tasks · +
                                {bundle.totalSpotPoints} pts
                              </span>
                              {leveledUpHere && (
                                <span className="rounded border border-emerald-400/45 bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-200">
                                  Levels to Lv {levelAfterBundle}
                                </span>
                              )}
                              {bundle.sharedPriorityFish && (
                                <span
                                  data-testid={`mastery-bundle-priority-fish-${bundleIdx + 1}`}
                                  className="rounded border border-sky-400/45 bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-sky-200"
                                >
                                  Priority Fish: {bundle.sharedPriorityFish}
                                </span>
                              )}
                            </div>
                          </div>
                        </div>

                        <div className="flex shrink-0 items-center gap-4">
                          <div className="text-right tabular-nums">
                            <div className="mi2-mono flex items-center justify-end gap-1 text-xs font-bold text-[var(--mi2-emerald)]">
                              <Clock className="h-3 w-3" aria-hidden="true" />
                              <span>{formatHours(bundle.totalSpotHours)} at spot</span>
                            </div>
                            <div className="mi2-mono text-[10px] text-[var(--mi2-text-dim)]">
                              Cumul: {formatHours(lastStep.cumulative_hours)} · +
                              {lastStep.cumulative_points} pts
                            </div>
                          </div>

                          {bundle.activityTarget && onOpenTargetInCalculator && (
                            <button
                              type="button"
                              onClick={() => onOpenTargetInCalculator(bundle.activityTarget!)}
                              className="rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-surface)] px-2.5 py-1 text-[11px] font-semibold text-[#f5d388] hover:brightness-110"
                            >
                              Open
                            </button>
                          )}
                        </div>
                      </div>

                      <div className="mt-2 ml-9 space-y-1.5 border-l border-[var(--mi2-border-strong)] pl-3">
                        {bundle.steps.map((step, subIdx) => {
                          const pct =
                            step.target_progress > 0
                              ? Math.min(100, (step.current_progress / step.target_progress) * 100)
                              : 0;
                          return (
                            <div
                              key={step.task_id}
                              data-testid={`mastery-rush-step-${bundle.startIndex + subIdx + 1}`}
                              className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-[var(--mi2-bg)]/55 px-2.5 py-1.5"
                            >
                              <div className="min-w-0 flex-1">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span className="text-xs font-semibold text-[var(--mi2-text)]">
                                    {step.title}
                                  </span>
                                  <span
                                    className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${categoryBadgeClass(
                                      step.category_name,
                                    )}`}
                                  >
                                    {step.category_name} · +{step.points} pt
                                    {step.points === 1 ? "" : "s"}
                                  </span>
                                  {step.unlocked_at_level != null && (
                                    <span className="rounded border border-violet-400/45 bg-violet-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-violet-200">
                                      Unlocked at Lv {step.unlocked_at_level}
                                    </span>
                                  )}
                                  {bundle.hasMixedPriorityFish && step.priority_fish_name && (
                                    <span className="rounded border border-sky-400/45 bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-sky-200">
                                      Priority Fish: {step.priority_fish_name}
                                    </span>
                                  )}
                                </div>
                                <div className="mt-0.5 flex flex-wrap items-center gap-3 text-[10.5px] text-[var(--mi2-text-muted)]">
                                  <span>{step.detail}</span>
                                  <span className="mi2-mono">
                                    {formatNumber(Math.floor(step.current_progress))} /{" "}
                                    {formatNumber(Math.ceil(step.target_progress))} ({pct.toFixed(0)}%)
                                  </span>
                                </div>
                              </div>
                              <div className="mi2-mono shrink-0 text-right text-[11px] tabular-nums">
                                <span className="font-semibold text-[var(--mi2-emerald)]">
                                  {subIdx === 0
                                    ? formatHours(step.incremental_hours)
                                    : `+${formatHours(step.incremental_hours)} more`}
                                </span>
                                <div className="text-[10px] text-[var(--mi2-text-dim)]">
                                  at {formatHours(step.estimated_hours)} total here
                                </div>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>
          )}

          {/* Full Incomplete Tasks Comparison Table */}
          <section className="mi2-card overflow-hidden" aria-label="All incomplete mastery tasks">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--mi2-border)] px-4 py-2.5">
              <div className="text-xs font-semibold text-[var(--mi2-text)]">
                All Incomplete Tasks ({filteredTasks.length})
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <div className="relative">
                  <Search
                    className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-[var(--mi2-text-dim)]"
                    aria-hidden="true"
                  />
                  <input
                    type="search"
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    placeholder="Filter tasks or activities…"
                    aria-label="Filter mastery tasks"
                    className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] py-1 pr-2.5 pl-8 text-xs text-[var(--mi2-text)] placeholder:text-[var(--mi2-text-dim)]"
                  />
                </div>
                <select
                  aria-label="Sort mastery tasks"
                  value={sortBy}
                  onChange={(e) => setSortBy(e.target.value as TaskSortKey)}
                  className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2 py-1 text-xs text-[var(--mi2-text)]"
                >
                  <option value="eta">Fastest Time (ETA)</option>
                  <option value="ptsPerHr">Best Points / hr</option>
                  <option value="points">Most Points</option>
                  <option value="progressPct">Closest to Done (%)</option>
                </select>
              </div>
            </div>

            <div className="mi2-table-wrapper">
              <table className="w-full border-separate border-spacing-0 text-left text-xs tabular-nums">
                <thead className="bg-[var(--mi2-bg)]/80 text-[10.5px] font-semibold uppercase tracking-wide text-[var(--mi2-text-dim)]">
                  <tr>
                    <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2">
                      Mastery Task
                    </th>
                    <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2">
                      Best Unlocked Method
                    </th>
                    <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                      Remaining
                    </th>
                    <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                      Points
                    </th>
                    <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                      Est. Time
                    </th>
                    <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                      Pts / hr
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--mi2-border)]">
                  {filteredTasks.slice(0, 120).map((row) => (
                    <tr
                      key={row.task_id}
                      onClick={() => {
                        if (row.best_activity_target && onOpenTargetInCalculator) {
                          onOpenTargetInCalculator(row.best_activity_target);
                        }
                      }}
                      className={`${
                        row.best_activity_target && onOpenTargetInCalculator ? "cursor-pointer" : ""
                      } ${
                        row.in_recommended_plan
                          ? "bg-[var(--mi2-gold-soft)]/35 hover:bg-[var(--mi2-gold-soft)]/55"
                          : "hover:bg-[var(--mi2-surface-hover)]/45"
                      }`}
                    >
                      <td className="px-3 py-2">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-medium text-[var(--mi2-text)]">{row.title}</span>
                          {row.in_recommended_plan && (
                            <span className="rounded border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-1.5 py-0.5 text-[9.5px] font-bold text-[#f5d388]">
                              ★ Planned
                            </span>
                          )}
                          <span
                            className={`rounded border px-1.5 py-0.5 text-[9.5px] font-semibold ${categoryBadgeClass(
                              row.category_name,
                            )}`}
                          >
                            {row.category_name}
                          </span>
                        </div>
                      </td>
                      <td className="px-3 py-2 text-[11px] text-[var(--mi2-text-muted)]">
                        <div className="space-y-1">
                          {row.status === "Ready" ? (
                            <div className="flex items-center gap-1.5">
                              {row.best_activity_icon && (
                                <GameIcon
                                  iconUrl={row.best_activity_icon}
                                  label={row.best_activity_name ?? ""}
                                  size={16}
                                  decorative
                                  className="mi2-sprite"
                                />
                              )}
                              <span>{row.detail}</span>
                            </div>
                          ) : row.status === "Locked" ? (
                            <span className="inline-flex items-center gap-1 text-rose-300">
                              <Lock className="h-3 w-3" aria-hidden="true" />
                              {row.lock_reason ?? "Locked"}
                            </span>
                          ) : (
                            <span className="text-[var(--mi2-text-dim)]">{row.detail}</span>
                          )}
                          {row.thieving_advisory && (
                            <ThievingAdvisoryBadge advisory={row.thieving_advisory} />
                          )}
                        </div>
                      </td>
                      <td className="mi2-mono px-3 py-2 text-right text-[11px] text-[var(--mi2-text-muted)]">
                        {formatNumber(Math.ceil(row.remaining_progress))} /{" "}
                        {formatNumber(Math.ceil(row.target_progress))}
                      </td>
                      <td className="mi2-mono px-3 py-2 text-right font-semibold text-[#f5d388]">
                        +{row.points}
                      </td>
                      <td className="mi2-mono px-3 py-2 text-right font-semibold text-[var(--mi2-emerald)]">
                        {row.estimated_hours >= 0 ? formatHours(row.estimated_hours) : "—"}
                      </td>
                      <td className="mi2-mono px-3 py-2 text-right text-[var(--mi2-text-muted)]">
                        {row.points_per_hour > 0 ? row.points_per_hour.toFixed(2) : "—"}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </section>
        </>
      )}
    </div>
  );
}
