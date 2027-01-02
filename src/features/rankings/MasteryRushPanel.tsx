import { PlannerLink } from "../planner/PlannerLink";
import { MasteryIngredients } from "../planner/MasteryIngredients";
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
import { memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  ThievingAdvisoryBadge,
  ThievingMinSuccessFilterBar,
} from "../../components/ThievingAdvisoryCard";
import { formatHours, formatNumber } from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import { cancelSim, onMasteryProgress, planMasteryRush, planRoute } from "../../lib/ipc";
import { initialSpecificRoute, rememberRoute, type PlannerGoal } from "../../lib/planner";
import {
  buildMasteryRushCacheKey,
  buildPlannerCacheKeyPair,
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
  MasteryBankInput,
  MasteryPrepStep,
  MasteryProgressPayload,
  MasteryRushReport,
  MasteryRushRequest,
  MasteryRushTaskRow,
  PlayerProfile,
  ThievingSafetyAdvisory,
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
  minThievingSuccess?: number;
  onChangeMinThievingSuccess?: (chance: number) => void;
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

const TASK_BATCH_SIZE = 25;

type TaskSortKey = "eta" | "ptsPerHr" | "points" | "progressPct";

function petChance(chance: number): string {
  if (chance < 0.01) return "under 1%";
  if (chance > 0.99) return "over 99%";
  return "about " + Math.round(100 * chance) + "%";
}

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

function validSchedule({ afk_schedule: schedule, offline_cap_hours: cap }: PlayerProfile) {
  const positive = (hours: number) => Number.isFinite(hours) && hours > 0;
  if (cap != null && !positive(cap)) return false;
  if (schedule === "Continuous") return true;
  if ("Repeating" in schedule) return schedule.Repeating.length > 0 && schedule.Repeating.every(positive);
  const { hours, offline_cap_hours } = schedule.SingleWindow;
  return positive(hours) && (offline_cap_hours == null || positive(offline_cap_hours));
}

function useScheduledRank(request: MasteryRushRequest, catalog: CatalogIndexDto) {
  const { profile } = request;
  const settings = useMemo(() => initialSpecificRoute(profile, catalog, masteryGoal(request)),
    [catalog, profile, request]);
  const keys = useMemo(() => {
    const { deepKey, quickKey } = buildPlannerCacheKeyPair(settings, profile, catalog);
    return [deepKey, quickKey];
  }, [catalog, profile, settings]);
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
export function NextRankTime({ catalog, profile, skillId, useBankStock, minThievingSuccess }: {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  skillId: string;
  useBankStock: boolean;
  minThievingSuccess: number;
}) {
  const request = useMemo<MasteryRushRequest>(() => ({
    profile,
    skill_id: skillId,
    target_rank_id: null,
    use_bank_stock: useBankStock,
    include_locked: true,
    min_thieving_success_chance: skillId === "MelvorBase:Thieving" && minThievingSuccess > 0
      ? minThievingSuccess : null,
  }), [profile, skillId, useBankStock, minThievingSuccess]);
  const scheduled = useScheduledRank(request, catalog);
  const planned = useBankStock ? scheduled.planned : null;
  const key = useMemo(() => buildMasteryRushCacheKey(request, catalog), [catalog, request]);
  const subscribe = useCallback((refresh: () => void) =>
    subscribeSimCache((bucket, changed) => {
      if (bucket === "mastery" && key === changed) refresh();
    }), [key]);
  const preview = useSyncExternalStore(subscribe, () => getCachedMasteryRush(key)?.value ?? null);
  if (!validSchedule(profile)) return null;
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
      {route && route.completed < route.trials && ` · ${route.completed}/${route.trials}`}
    </span>
  );
}

/** Reuse either pass. Only an explicit request starts a quick foreground replay. */
export function ScheduledMasteryTime({ request, catalog }: {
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
  const foregroundReleaseRef = useRef<(() => void) | null>(null);
  const releaseForegroundSlot = () => {
    const release = foregroundReleaseRef.current;
    foregroundReleaseRef.current = null;
    release?.();
  };
  useEffect(() => () => {
    releaseForegroundSlot();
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
    foregroundReleaseRef.current = acquireForegroundSim();
    try {
      const report = await planRoute({ ...settings, profile, deep });
      if (!running.current) return;
      storePlanner(key, profile, report);
      rememberRoute(profile.id, settings);
    } catch (err) {
      const msg = String(err);
      if (running.current && !/cancel/i.test(msg)) setError(msg);
    } finally {
      releaseForegroundSlot();
      if (running.current) {
        running.current = false;
        setBusy(false);
      }
    }
  }
  if (!validSchedule(profile)) {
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
        <span>{route.completed < route.trials ? "Estimate with your bank and schedule" : "Validated with your bank and schedule"}</span>
        <strong className="mi2-mono text-2xl font-bold text-[#f5d388]">{formatHours(route.hours)}</strong>
      </div>
      <div className="text-[var(--mi2-text-muted)]">
        Includes {formatHours(route.wait_hours)} waiting · {route.check_ins} check-in{route.check_ins === 1 ? "" : "s"}
        {planned.deep ? " · Refined" : " · Quick estimate"}
      </div>
      {route.completed < route.trials && (
        <p className="text-amber-200">
          {route.completed}/{route.trials} replays reached the rank. Time averages completed replays only.
        </p>
      )}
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

function mergeBankInputs(steps: MasteryRushTaskRow[]): MasteryBankInput[] {
  const merged = new Map<string, MasteryBankInput>();
  for (const step of steps) {
    for (const input of step.bank_inputs ?? []) {
      const existing = merged.get(input.item_id);
      if (existing) {
        existing.qty_needed += input.qty_needed;
        existing.qty_from_bank += input.qty_from_bank;
      } else {
        merged.set(input.item_id, { ...input });
      }
    }
  }
  return [...merged.values()].filter((b) => b.qty_from_bank > 0);
}

function prepStepKey(p: MasteryPrepStep): string {
  return JSON.stringify([p.item_id, p.source_label, p.kind, p.depth, p.parent_item_id ?? null]);
}

function mergePrepSteps(steps: MasteryRushTaskRow[]): MasteryPrepStep[] {
  const merged = new Map<string, MasteryPrepStep>();
  for (const step of steps) {
    for (const prep of step.prep_steps ?? []) {
      const key = prepStepKey(prep);
      const existing = merged.get(key);
      if (existing) {
        existing.qty_needed += prep.qty_needed;
        existing.qty_from_bank += prep.qty_from_bank;
        existing.qty_to_produce += prep.qty_to_produce;
        existing.hours += prep.hours;
        existing.gp_cost += prep.gp_cost;
        existing.is_passive ||= prep.is_passive;
      } else {
        merged.set(key, { ...prep });
      }
    }
  }
  return [...merged.values()];
}

function PrepBreakdownBox({
  title,
  prepSteps,
  bankInputs,
  currentSkillId,
  onOpenTargetInCalculator,
}: {
  title: string;
  prepSteps: MasteryPrepStep[];
  bankInputs: MasteryBankInput[];
  currentSkillId: string;
  onOpenTargetInCalculator?: (target: ChainTarget) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  if (prepSteps.length === 0 && bankInputs.length === 0) return null;
  const longList = prepSteps.length + bankInputs.length > 6;
  const showDetails = !longList || expanded;
  const actionCount = prepSteps.filter((p) => p.kind !== "bank").length;
  return (
    <div
      data-testid="mastery-prep-breakdown"
      className="mt-2 rounded-lg border border-sky-500/25 bg-sky-950/20 px-2.5 py-2 text-[11px]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 text-[10.5px] font-semibold text-sky-200">
        <span>
          {title}
          {actionCount > 0 && ` (${actionCount} ${actionCount === 1 ? "step" : "steps"})`}
        </span>
        {longList && (
          <button
            type="button"
            aria-expanded={expanded}
            className="rounded border border-sky-500/40 px-2 py-1 hover:bg-sky-500/15"
            onClick={() => setExpanded(!expanded)}
          >
            {expanded ? "Hide prep details" : "Show prep details"}
          </button>
        )}
      </div>
      {showDetails && prepSteps.length > 0 && (
        <ul className="mt-1.5 space-y-1">
          {prepSteps.map((prep) => {
            const isBank = prep.kind === "bank";
            const isSameSkill = !isBank && prep.skill_id === currentSkillId;
            const qty = isBank ? prep.qty_from_bank : prep.qty_to_produce;
            return (
              <li
                key={prepStepKey(prep)}
                className={`flex flex-wrap items-center justify-between gap-2 rounded px-1.5 py-0.5 ${
                  isBank
                    ? "text-[var(--mi2-text-dim)]"
                    : "bg-[var(--mi2-bg)]/45 text-[var(--mi2-text)]"
                }`}
                style={{ paddingLeft: `${6 + Math.min(prep.depth, 4) * 14}px` }}
              >
                <div className="flex min-w-0 flex-1 items-center gap-1.5">
                  {prep.icon && (
                    <GameIcon
                      iconUrl={prep.icon}
                      label={prep.item_name}
                      size={14}
                      decorative
                      className="mi2-sprite shrink-0"
                    />
                  )}
                  <span className="truncate font-medium">
                    {prep.source_label}
                    {qty > 0 && (
                      <span className="mi2-mono ml-1 text-[10.5px] opacity-90">
                        ×{formatNumber(qty)}
                        {isBank && !/\(from bank\)\s*$/i.test(prep.source_label)
                          ? " from bank"
                          : ""}
                      </span>
                    )}
                    {!isBank && prep.qty_from_bank > 0 && (
                      <span className="mi2-mono ml-1 text-[10px] text-[var(--mi2-text-dim)]">
                        ({formatNumber(prep.qty_from_bank)} bank)
                      </span>
                    )}
                  </span>
                  {isSameSkill && prep.skill_name && (
                    <span className="rounded border border-amber-400/40 bg-amber-500/15 px-1 py-0.2 text-[9.5px] font-semibold text-amber-200">
                      {prep.skill_name}
                    </span>
                  )}
                  {prep.is_passive && !isBank && (
                    <span className="rounded border border-indigo-400/40 bg-indigo-500/15 px-1 py-0.2 text-[9.5px] font-semibold text-indigo-200">
                      Passive
                    </span>
                  )}
                </div>
                <div className="mi2-mono flex shrink-0 items-center gap-2 text-[10.5px] tabular-nums">
                  {!isBank && prep.hours > 1e-6 && (
                    <span className="text-sky-200">{formatHours(prep.hours)}</span>
                  )}
                  {!isBank && prep.gp_cost > 0 && (
                    <span className="text-[#f5d388]">{formatNumber(Math.ceil(prep.gp_cost))} GP</span>
                  )}
                  {!isBank && prep.target && onOpenTargetInCalculator && (
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        onOpenTargetInCalculator(prep.target!);
                      }}
                      className="rounded border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-1.5 py-0.2 text-[9.5px] font-medium text-[var(--mi2-text-muted)] hover:border-sky-400/50 hover:text-sky-200"
                    >
                      Open
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {showDetails && bankInputs.length > 0 && (
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[10px] text-[var(--mi2-text-muted)]">
          <span className="font-semibold text-[var(--mi2-text-dim)]">From bank:</span>
          {bankInputs.map((b) => (
            <span
              key={b.item_id}
              className="inline-flex items-center gap-1 rounded border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/50 px-1.5 py-0.2"
            >
              {b.icon && (
                <GameIcon
                  iconUrl={b.icon}
                  label={b.item_name}
                  size={12}
                  decorative
                  className="mi2-sprite shrink-0"
                />
              )}
              <span>{b.item_name}</span>
              <span className="mi2-mono">×{formatNumber(b.qty_from_bank)}</span>
            </span>
          ))}
        </div>
      )}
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
  minThievingSuccess: controlledThievingSuccess,
  onChangeMinThievingSuccess,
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
  const resolvedInitialSkillId = useMemo(
    () => resolveMasterySkillId(catalog, initialSkillId),
    [catalog, initialSkillId],
  );

  const [selectedSkillId, setSelectedSkillId] = useState<string>(() => {
    if (resolvedLockedSkillId) return resolvedLockedSkillId;
    if (resolvedInitialSkillId) return resolvedInitialSkillId;
    return masterySkills[0]?.id ?? "MelvorBase:Woodcutting";
  });
  const effectiveSkillId = resolvedLockedSkillId ?? selectedSkillId;
  const [targetRankSelection, setTargetRankSelection] = useState<{
    skillId: string;
    profileId: string;
    rankId: string;
  } | null>(null);
  const effectiveTargetRankId =
    targetRankSelection &&
    targetRankSelection.skillId === effectiveSkillId &&
    targetRankSelection.profileId === profile.id
      ? targetRankSelection.rankId
      : "";
  const [includeLocked, setIncludeLocked] = useState(false);
  const [localThievingSuccess, setLocalThievingSuccess] = useState(0);
  const minThievingSuccess = controlledThievingSuccess ?? localThievingSuccess;
  const setMinThievingSuccess = onChangeMinThievingSuccess ?? setLocalThievingSuccess;
  const [searchQuery, setSearchQuery] = useState("");
  const [sortBy, setSortBy] = useState<TaskSortKey>("eta");
  const [taskLimit, setTaskLimit] = useState(TASK_BATCH_SIZE);

  const [plan, setPlan] = useState<(CacheLookupResult<MasteryRushReport> & {
    requestKey: string;
  }) | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [liveProgress, setLiveProgress] = useState<MasteryProgressPayload | null>(null);
  const [solveElapsedSec, setSolveElapsedSec] = useState(0);
  const [isAttachedBg, setIsAttachedBg] = useState(false);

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

  const runningKeyRef = useRef<string | null>(null);
  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      const wasLoading = runningKeyRef.current !== null;
      isMountedRef.current = false;
      runningKeyRef.current = null;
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
    }
  }, [resolvedLockedSkillId]);

  const lastSyncedInitialSkillRef = useRef<string | null>(resolvedInitialSkillId);
  useEffect(() => {
    if (!resolvedLockedSkillId && resolvedInitialSkillId) {
      if (lastSyncedInitialSkillRef.current !== resolvedInitialSkillId) {
        lastSyncedInitialSkillRef.current = resolvedInitialSkillId;
        setSelectedSkillId(resolvedInitialSkillId);
      }
    }
  }, [resolvedInitialSkillId, resolvedLockedSkillId]);

  useEffect(() => {
    setTaskLimit(TASK_BATCH_SIZE);
  }, [effectiveSkillId, effectiveTargetRankId, searchQuery, includeLocked, sortBy]);

  const currentRequest = useMemo<MasteryRushRequest | null>(() => {
    if (!effectiveSkillId) return null;
    // Always fetch with include_locked=true so toggling "Show locked tasks" is instant
    // and shares the exact prewarmed cache key for every skill!
    return {
      profile,
      skill_id: effectiveSkillId,
      target_rank_id: effectiveTargetRankId || null,
      use_bank_stock: useBankStock,
      include_locked: true,
      min_thieving_success_chance:
        effectiveSkillId === "MelvorBase:Thieving" && minThievingSuccess > 0
          ? minThievingSuccess
          : null,
    };
  }, [profile, effectiveSkillId, effectiveTargetRankId, useBankStock, minThievingSuccess]);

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
        const wasLoading = runningKeyRef.current !== null;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        runningKeyRef.current = null;
        if (wasLoading) {
          void cancelSim("mastery_rush").catch(() => {});
        }
        releaseForegroundSlot();
        setPlan(null);
        setError(null);
        setLoading(false);
        setLiveProgress(null);
        setIsAttachedBg(false);
        return;
      }
      // A sync can replace the DTOs while this same calculation is in flight.
      // Reissuing it on the shared channel would cancel the first solve.
      if (!forceRefresh && runningKeyRef.current === currentCacheKey) return;
      const lookup = getCachedOrPriorMasteryRush(currentCacheKey, profile.id);
      setPlan(lookup && { ...lookup, requestKey: currentCacheKey });
      if (!forceRefresh && lookup && !lookup.isPrior) {
        const wasLoading = runningKeyRef.current !== null;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        runningKeyRef.current = null;
        setIsAttachedBg(false);
        if (wasLoading) {
          void cancelSim("mastery_rush").catch(() => {});
        }
        releaseForegroundSlot();
        setError(null);
        setLoading(false);
        setLiveProgress(null);
        return;
      }

      if (!forceRefresh && isKeyComputingInBackground(currentCacheKey)) {
        const wasLoading = runningKeyRef.current !== null;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = currentCacheKey;
        runningKeyRef.current = null;
        setIsAttachedBg(true);
        setLiveProgress(null);
        if (wasLoading) {
          void cancelSim("mastery_rush").catch(() => {});
        }
        releaseForegroundSlot();
        setLoading(true);
        setError(null);
        return;
      }

      attachedBgKeyRef.current = null;
      setIsAttachedBg(false);
      setLiveProgress(null);
      const seq = ++reqSeqRef.current;
      const release = acquireForegroundSim();
      const prevRelease = foregroundReleaseRef.current;
      foregroundReleaseRef.current = release;
      prevRelease?.();
      runningKeyRef.current = currentCacheKey;
      setLoading(true);
      setError(null);
      try {
        const res = await planMasteryRush(currentRequest);
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        runningKeyRef.current = null;
        const stored = setCachedMasteryRush(currentCacheKey, profile.id, res);
        setPlan({ entry: stored, requestKey: currentCacheKey, isPrior: false });
        setLoading(false);
        setLiveProgress(null);
        setIsAttachedBg(false);
      } catch (err) {
        if (!isMountedRef.current || seq !== reqSeqRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setPlan((prev) => (prev?.isPrior ? null : prev));
        if (!msg.toLowerCase().includes("cancel")) {
          setError(msg);
        }
      } finally {
        if (foregroundReleaseRef.current === release) {
          foregroundReleaseRef.current = null;
        }
        release();
        if (isMountedRef.current && seq === reqSeqRef.current) {
          runningKeyRef.current = null;
          setLoading(false);
          setLiveProgress(null);
          setIsAttachedBg(false);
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
      // An explicit foreground solve (including Recalculate / forceRefresh) must not be
      // cancelled or overwritten by a late background prewarm publication for the same key.
      if (
        runningKeyRef.current === currentCacheKey &&
        attachedBgKeyRef.current !== currentCacheKey
      ) {
        return;
      }
      const hit = getCachedMasteryRush(currentCacheKey);
      if (hit && hit.profileId === profile.id && isMountedRef.current) {
        const wasLoading = runningKeyRef.current !== null;
        reqSeqRef.current += 1;
        attachedBgKeyRef.current = null;
        runningKeyRef.current = null;
        if (wasLoading) {
          void cancelSim("mastery_rush").catch(() => {});
        }
        releaseForegroundSlot();
        setPlan({ entry: hit, requestKey: currentCacheKey, isPrior: false });
        setLoading(false);
        setLiveProgress(null);
        setIsAttachedBg(false);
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

  // Listen for live mastery solver progress events for the currently viewed skill
  useEffect(() => {
    if (!effectiveSkillId || report) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void onMasteryProgress((payload) => {
      if (!active || !runningKeyRef.current || payload.skill_id !== effectiveSkillId) return;
      setLiveProgress(payload);
    }).then((fn) => {
      if (active) unlisten = fn;
      else fn();
    }).catch(() => {});
    return () => {
      active = false;
      setLiveProgress(null);
      unlisten?.();
    };
  }, [effectiveSkillId, report]);

  useEffect(() => {
    if (!loading || report) {
      setSolveElapsedSec(0);
      return;
    }
    const started = Date.now();
    setSolveElapsedSec(0);
    const id = window.setInterval(() => {
      setSolveElapsedSec(Math.floor((Date.now() - started) / 1000));
    }, 1000);
    return () => {
      window.clearInterval(id);
    };
  }, [loading, report]);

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

  const selectableRanks = useMemo(
    () =>
      report
        ? report.all_ranks.filter((r) => !r.unlocked || r.id === report.target_rank?.id)
        : [],
    [report],
  );


  return (
    <div
      className={compact ? "mastery-rush-compact space-y-3 p-3.5" : "space-y-4"}
      data-testid="mastery-rush-panel"
    >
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
                  setTargetRankSelection(null);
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
                disabled={selectableRanks.length === 0}
                value={
                  selectableRanks.length === 0
                    ? ""
                    : effectiveTargetRankId || report.target_rank?.id || ""
                }
                onChange={(e) =>
                  setTargetRankSelection(
                    e.target.value
                      ? {
                          skillId: effectiveSkillId,
                          profileId: profile.id,
                          rankId: e.target.value,
                        }
                      : null,
                  )
                }
                className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1.5 text-xs font-medium text-[var(--mi2-text)] disabled:cursor-not-allowed disabled:opacity-60"
              >
                {selectableRanks.length === 0 ? (
                  <option value="" disabled>
                    All ranks unlocked
                  </option>
                ) : (
                  selectableRanks.map((r) => (
                    <option key={r.id} value={r.id}>
                      {r.display_name} ({Math.round(r.point_percent_required * 100)}% ·{" "}
                      {r.required_points} pts)
                    </option>
                  ))
                )}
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

      {loading && !report && (
        <div
          data-testid="mastery-rush-progress"
          aria-live="polite"
          className="mi2-card space-y-2 border-[var(--mi2-gold-border)] bg-[var(--mi2-bg)]/75 p-4 text-xs"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="inline-flex items-center gap-2 font-semibold text-[#f5d388]">
              <RefreshCw className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              {isAttachedBg
                ? "Waiting for background pre-calculation…"
                : liveProgress?.phase || "Calculating mastery tasks and supply chains…"}
            </span>
            <span className="mi2-mono text-[11px] text-[var(--mi2-text-muted)] tabular-nums">
              {!isAttachedBg && liveProgress && liveProgress.total > 0
                ? `${liveProgress.done} / ${liveProgress.total} · `
                : ""}
              {solveElapsedSec}s
            </span>
          </div>
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--mi2-surface)]">
            {!isAttachedBg && liveProgress && liveProgress.total > 0 ? (
              <div
                className="h-full rounded-full bg-gradient-to-r from-[var(--mi2-gold)] to-[var(--mi2-emerald)] transition-[width] duration-200"
                style={{
                  width: `${Math.max(4, Math.min(100, Math.round((liveProgress.done / liveProgress.total) * 100)))}%`,
                }}
              />
            ) : (
              <div className="h-full w-2/5 animate-pulse rounded-full bg-[var(--mi2-gold)]/70" />
            )}
          </div>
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
                  {Number.isFinite(report.earned_percent)
                    ? `${report.earned_percent.toFixed(1)}%`
                    : "—"}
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
              {report.points_needed > 0 && report.pending_pets?.map((pet, index) => (
                pet.required_for_target || pet.estimated_chance != null ? (
                  <div key={`${pet.pet_id}-${index}`} className="mt-2 text-[11px] leading-relaxed text-[var(--mi2-text-muted)]">
                    {pet.required_for_target && (
                      <p className="text-amber-200">
                        {report.target_rank?.display_name ?? "This rank"} requires {pet.pet_name}.
                        Without this pet you can earn at most {report.total_points - pet.points} of the{" "}
                        {report.target_rank?.required_points ?? report.total_points} required points.
                      </p>
                    )}
                    {pet.estimated_chance != null && (
                      <p>
                        Estimated chance to unlock {pet.pet_name} across {formatNumber(Math.round(pet.projected_xp))} projected{" "}
                        {report.skill_name} XP is {petChance(pet.estimated_chance)}, assuming many small XP gains.
                        The route excludes the pet’s {pet.points} points.
                      </p>
                    )}
                  </div>
                ) : null
              ))}
              {catalog && currentRequest && useBankStock && report.points_needed > 0 && !visiblePlan?.isPrior &&
                !report.pending_pets?.some((pet) => pet.required_for_target) && (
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
          {!visiblePlan?.isPrior && report.recommended_steps.length > 0 && (
            <MasteryIngredients catalog={catalog} rush={report} useBank={useBankStock}
              partial={!report.can_reach_target} onOpen={onOpenTargetInCalculator} />
          )}
          {report.recommended_steps.length > 0 && (
            <RecommendedPath report={report} onOpenTargetInCalculator={onOpenTargetInCalculator} />
          )}

          {/* Full Incomplete Tasks Comparison Table */}
          <section className="mi2-card" aria-label="All incomplete mastery tasks">
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-t-[5px] border-b border-[var(--mi2-border)] px-4 py-2.5">
              <div>
                <div className="text-xs font-semibold text-[var(--mi2-text)]">
                  All Incomplete Tasks ({filteredTasks.length})
                </div>
                <div className="text-[10.5px] text-[var(--mi2-text-dim)]">
                  ★ Planned rows reflect sequential route bank stock; other rows are standalone estimates from current bank.
                </div>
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
                  {filteredTasks.slice(0, taskLimit).map((row) => (
                    <tr
                      key={row.task_id}
                      onClick={(e) => {
                        if ((e.target as HTMLElement).closest("button, a, input, [data-no-row-nav]")) return;
                        if (row.best_activity_target && onOpenTargetInCalculator) {
                          onOpenTargetInCalculator(row.best_activity_target);
                        }
                      }}
                      className={`${
                        row.best_activity_target && onOpenTargetInCalculator ? "cursor-pointer" : ""
                      } ${
                        row.in_recommended_plan
                          ? "bg-[#2e2a20] hover:bg-[#383326]"
                          : "hover:bg-[#302e28]"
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
                        {Number.isFinite(row.points_per_hour) && row.points_per_hour > 0
                          ? row.points_per_hour.toFixed(2)
                          : "—"}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            {filteredTasks.length > taskLimit && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--mi2-border)] bg-[var(--mi2-bg)]/40 px-3 py-2 text-xs text-[var(--mi2-text-dim)]">
                <span>
                  Showing {taskLimit} of {filteredTasks.length} tasks
                </span>
                <button
                  type="button"
                  onClick={() => setTaskLimit((limit) => limit + TASK_BATCH_SIZE)}
                  className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)] hover:text-[#f5d388]"
                >
                  Show {Math.min(TASK_BATCH_SIZE, filteredTasks.length - taskLimit)} more tasks
                </button>
              </div>
            )}
          </section>
        </>
      )}
    </div>
  );
}

// Task filters, sort order and solve progress change independently of the route.
const RecommendedPath = memo(function RecommendedPath({
  report,
  onOpenTargetInCalculator,
}: {
  report: MasteryRushReport;
  onOpenTargetInCalculator: MasteryRushPanelProps["onOpenTargetInCalculator"];
}) {
  // Group consecutive recommended steps that share the same activity/spot so they render
  // bundled cleanly together with zero unnecessary backtracking.
  const spotBundles = useMemo(() => {
    const steps = report.recommended_steps;
    const bundles: Array<{
      key: string;
      activityName: string;
      activityIcon: string | null;
      activityTarget: ChainTarget | null;
      sharedPriorityFish: string | null;
      hasMixedPriorityFish: boolean;
      sharedThievingAdvisory: ThievingSafetyAdvisory | null;
      sharedThievingAdvisoryKey: string | null;
      hasMixedThievingAdvisory: boolean;
      totalSpotHours: number;
      totalActiveHours: number;
      totalPrepHours: number;
      totalSpotPoints: number;
      startIndex: number;
      steps: MasteryRushTaskRow[];
      stepRunningHours: number[];
      bankInputs: MasteryBankInput[];
      prepSteps: MasteryPrepStep[];
    }> = [];
    const spotKeyOf = (s: MasteryRushTaskRow): string => {
      const tgt = s.best_activity_target;
      return JSON.stringify([tgt, s.best_activity_name ?? s.task_id]);
    };
    const stepSplit = (s: MasteryRushTaskRow) => {
      const prep = s.prep_hours ?? 0;
      const active =
        s.active_hours != null && (s.active_hours > 0 || prep > 0 || s.incremental_hours === 0)
          ? s.active_hours
          : Math.max(0, s.incremental_hours - prep);
      return { active, prep };
    };
    for (let i = 0; i < steps.length; i += 1) {
      const s = steps[i];
      const actKey = spotKeyOf(s);
      const { active, prep } = stepSplit(s);
      const last = bundles[bundles.length - 1];
      if (last && last.key === actKey) {
        last.steps.push(s);
        last.totalSpotHours += s.incremental_hours;
        last.totalActiveHours += active;
        last.totalPrepHours += prep;
        last.totalSpotPoints += s.points;
        last.stepRunningHours.push(last.totalSpotHours);
        const fish = s.priority_fish_name ?? null;
        if (fish && last.sharedPriorityFish && fish !== last.sharedPriorityFish) {
          last.hasMixedPriorityFish = true;
          last.sharedPriorityFish = null;
        } else if (fish && !last.sharedPriorityFish && !last.hasMixedPriorityFish) {
          last.sharedPriorityFish = fish;
        }
        const advisory = s.thieving_advisory ?? null;
        if (advisory) {
          const advisoryKey = JSON.stringify(advisory);
          if (last.sharedThievingAdvisoryKey && advisoryKey !== last.sharedThievingAdvisoryKey) {
            last.hasMixedThievingAdvisory = true;
            last.sharedThievingAdvisory = null;
            last.sharedThievingAdvisoryKey = null;
          } else if (!last.sharedThievingAdvisoryKey && !last.hasMixedThievingAdvisory) {
            last.sharedThievingAdvisory = advisory;
            last.sharedThievingAdvisoryKey = advisoryKey;
          }
        }
      } else {
        const advisory = s.thieving_advisory ?? null;
        bundles.push({
          key: actKey,
          activityName: s.best_activity_name ?? s.title,
          activityIcon: s.best_activity_icon ?? null,
          activityTarget: s.best_activity_target ?? null,
          sharedPriorityFish: s.priority_fish_name ?? null,
          hasMixedPriorityFish: false,
          sharedThievingAdvisory: advisory,
          sharedThievingAdvisoryKey: advisory ? JSON.stringify(advisory) : null,
          hasMixedThievingAdvisory: false,
          totalSpotHours: s.incremental_hours,
          totalActiveHours: active,
          totalPrepHours: prep,
          totalSpotPoints: s.points,
          startIndex: i,
          steps: [s],
          stepRunningHours: [s.incremental_hours],
          bankInputs: [],
          prepSteps: [],
        });
      }
    }
    for (const bundle of bundles) {
      if (bundle.steps.length === 1) continue; // Single spots read directly from the step.
      bundle.bankInputs = mergeBankInputs(bundle.steps);
      bundle.prepSteps = mergePrepSteps(bundle.steps);
    }
    return bundles;
  }, [report.recommended_steps]);
  return (
    <section className="mi2-card" aria-label="Recommended mastery path">
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-t-[5px] border-b border-[var(--mi2-border)] bg-[#302b1f] px-4 py-2.5">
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

      <div className="divide-y divide-[var(--mi2-border)] [&>*]:[contain:layout_style]">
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
                className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 hover:bg-[#302e28]"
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
                        {formatNumber(Math.ceil(step.target_progress))} (
                        {Number.isFinite(pct) ? `${pct.toFixed(0)}%` : "—"})
                      </span>
                    </div>
                    {step.thieving_advisory && (
                      <div className="mt-1.5" onClick={(e) => e.stopPropagation()}>
                        <ThievingAdvisoryBadge advisory={step.thieving_advisory} />
                      </div>
                    )}
                    <PrepBreakdownBox
                      title="Prep needed"
                      prepSteps={step.prep_steps ?? []}
                      bankInputs={step.bank_inputs ?? []}
                      currentSkillId={report.skill_id}
                      onOpenTargetInCalculator={onOpenTargetInCalculator}
                    />
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-4">
                  <div className="text-right tabular-nums">
                    <div className="mi2-mono flex items-center justify-end gap-1 text-xs font-bold text-[var(--mi2-emerald)]">
                      <Clock className="h-3 w-3" aria-hidden="true" />
                      <span>+{formatHours(step.incremental_hours)}</span>
                    </div>
                    {(step.prep_hours ?? 0) > 1e-6 && (
                      <div className="mi2-mono text-[10px] text-sky-200">
                        {formatHours(
                          step.active_hours ??
                            Math.max(0, step.incremental_hours - (step.prep_hours ?? 0)),
                        )}{" "}
                        {report.skill_name.toLowerCase()} · {formatHours(step.prep_hours ?? 0)} prep
                      </div>
                    )}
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
              key={`bundle-${bundle.startIndex}-${bundle.key}`}
              data-testid={`mastery-rush-bundle-${bundleIdx + 1}`}
              className="border-l-2 border-l-[var(--mi2-gold)] bg-[#2a2720] px-4 py-2.5"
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
                      {bundle.totalPrepHours > 1e-6 && bundle.totalSpotHours > 1e-6 && (
                        <span className="rounded border border-sky-500/35 bg-sky-500/10 px-1.5 py-0.5 text-[10px] text-sky-200">
                          incl. {Math.round((bundle.totalPrepHours / bundle.totalSpotHours) * 100)}% prep
                        </span>
                      )}
                    </div>
                    {bundle.sharedThievingAdvisory && (
                      <div className="mt-1.5" onClick={(e) => e.stopPropagation()}>
                        <ThievingAdvisoryBadge advisory={bundle.sharedThievingAdvisory} />
                      </div>
                    )}
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-4">
                  <div className="text-right tabular-nums">
                    <div className="mi2-mono flex items-center justify-end gap-1 text-xs font-bold text-[var(--mi2-emerald)]">
                      <Clock className="h-3 w-3" aria-hidden="true" />
                      <span>
                        {formatHours(bundle.totalSpotHours)}{" "}
                        {bundle.totalPrepHours > 1e-6 ? "total" : "at spot"}
                      </span>
                    </div>
                    {bundle.totalPrepHours > 1e-6 && (
                      <div className="mi2-mono text-[10px] text-sky-200">
                        {formatHours(bundle.totalActiveHours)} active ·{" "}
                        {formatHours(bundle.totalPrepHours)} prep
                      </div>
                    )}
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
                            {formatNumber(Math.ceil(step.target_progress))} (
                            {Number.isFinite(pct) ? `${pct.toFixed(0)}%` : "—"})
                          </span>
                        </div>
                        {bundle.hasMixedThievingAdvisory && step.thieving_advisory && (
                          <div className="mt-1.5" onClick={(e) => e.stopPropagation()}>
                            <ThievingAdvisoryBadge advisory={step.thieving_advisory} />
                          </div>
                        )}
                      </div>
                      <div className="mi2-mono shrink-0 text-right text-[11px] tabular-nums">
                        <span className="font-semibold text-[var(--mi2-emerald)]">
                          {subIdx === 0
                            ? formatHours(step.incremental_hours)
                            : `+${formatHours(step.incremental_hours)} more`}
                        </span>
                        <div className="text-[10px] text-[var(--mi2-text-dim)]">
                          at {formatHours(bundle.stepRunningHours[subIdx])} total here
                        </div>
                      </div>
                    </div>
                  );
                })}
                <PrepBreakdownBox
                  title="Prep needed for this spot"
                  prepSteps={bundle.prepSteps}
                  bankInputs={bundle.bankInputs}
                  currentSkillId={report.skill_id}
                  onOpenTargetInCalculator={onOpenTargetInCalculator}
                />
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );
});
