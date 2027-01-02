import { onPrewarmProgress, prewarmSkillRankings } from "./ipc";
import { createPrewarmKeyPlan, getCachedRankings, setCachedRankings } from "./simCache";
import { beginBackgroundSim, hasActiveForegroundSim } from "./simScheduler";
import type {
  CatalogIndexDto,
  ObjectiveMetric,
  PlayerProfile,
  RankingRequest,
  WorkspaceTab,
} from "./types";

export interface PrewarmStatus {
  running: boolean;
  completedSteps: number;
  totalSteps: number;
  currentLabel: string;
  /** Percentage of queued jobs completed, including progress in the active job. */
  overallPercent: number;
  /** Number of methods/items finished in the active step. */
  stepDone: number;
  /** Total methods/items in the active step (`0` when indeterminate). */
  stepTotal: number;
  /** Currently simulating method/enemy name (or phase label). */
  currentItemName: string;
  /** Only set when a time estimate can be justified. */
  etaSeconds: number | null;
}

interface RankingPrewarmSpec {
  label: string;
  skill_id: string | null;
  objective: ObjectiveMetric;
  use_bank_stock: boolean;
}

const RANKING_PREWARM_SPECS: RankingPrewarmSpec[] = [
  {
    label: "Combat Leveling (XP/hr)",
    skill_id: "MelvorBase:Combat",
    objective: "EffectiveTargetXpPerHr",
    use_bank_stock: true,
  },
  {
    label: "Combat Money (GP/hr)",
    skill_id: "MelvorBase:Combat",
    objective: "TrueNetGpPerHr",
    use_bank_stock: true,
  },
  {
    label: "Money Guide (Use Bank)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: true,
  },
  {
    label: "Money Guide (No Bank)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: false,
  },
];

export interface PrewarmPriorityContext {
  activeTab?: WorkspaceTab;
  activeSkillId?: string | null;
}

/**
 * Sequentially prewarms ONLY Gold & XP ranking simulations on the isolated `prewarm`
 * backend channel. Mastery plans, quests, upgrades ROI, and routes are computed on
 * demand only when specifically requested by the user.
 *
 * Exact cache hits are skipped unless `forceRefresh` is true, and background work yields
 * cleanly whenever a foreground view acquires simulation priority.
 */
export async function prewarmProfileCache(opts: {
  profile: PlayerProfile;
  catalog: CatalogIndexDto;
  previewLocked: boolean;
  forceRefresh?: boolean;
  /** Successful exact keys in this refresh, retained over foreground interruptions. */
  refreshedKeys?: Set<string>;
  priority?: PrewarmPriorityContext;
  isCancelled: () => boolean;
  /** Allow a completed result for the same inputs to survive foreground preemption. */
  canKeepResult?: () => boolean;
  onStatus: (status: PrewarmStatus | null) => void;
}): Promise<{ populated: number; skippedCached: number; failed: string[] }> {
  const {
    profile,
    catalog,
    previewLocked,
    forceRefresh = false,
    priority,
    isCancelled,
    onStatus,
  } = opts;

  const isAborted = () => isCancelled() || hasActiveForegroundSim();
  const canPublish = () => !isCancelled() || opts.canKeepResult?.() === true;

  const mustRefresh = (key: string) => forceRefresh && !opts.refreshedKeys?.has(key);
  const result = { populated: 0, skippedCached: 0, failed: [] as string[] };
  const keyPlan = createPrewarmKeyPlan(profile, catalog);
  type Job = () => Promise<void>;
  const rankings: Job[] = [];
  const combat: Job[] = [];

  let completedSteps = 0;
  let activeLabel = "";
  let activeStart = 0;
  let stepDone = 0;
  let stepTotal = 0;
  let itemName = "";
  let unlisten: (() => void) | null = null;

  function emitProgress() {
    if (isAborted() || !activeLabel) return;
    const fraction = stepTotal > 0 ? Math.min(1, stepDone / stepTotal) : 0;
    const elapsed = Math.floor((Date.now() - activeStart) / 1000);
    onStatus({
      running: true,
      completedSteps,
      totalSteps: queue.length,
      currentLabel: activeLabel,
      overallPercent: Math.min(99, Math.floor((100 * (completedSteps + fraction)) / queue.length)),
      stepDone,
      stepTotal,
      currentItemName: elapsed > 0 ? `${elapsed}s · ${itemName}` : itemName,
      // Jobs span wildly different workloads. Job count is not a time estimate.
      etaSeconds: null,
    });
  }

  // One backend channel for all jobs. Keep writes on the regular coalescing
  // timer so a long-running step cannot hold earlier results in memory only.
  const run = async <T>(
    key: string,
    label: string,
    request: () => Promise<T>,
    publish: (reply: T) => void,
  ) => {
    if (isAborted()) return;
    activeLabel = label;
    activeStart = Date.now();
    stepDone = stepTotal = 0;
    itemName = "Working…";
    emitProgress();
    const releaseBackground = beginBackgroundSim(key);
    try {
      const reply = await request();
      if (!canPublish()) return;
      publish(reply);
      result.populated++;
      if (forceRefresh) opts.refreshedKeys?.add(key);
    } catch {
      if (!isAborted()) result.failed.push(label);
    } finally {
      activeLabel = "";
      releaseBackground();
    }
  };

  for (const spec of RANKING_PREWARM_SPECS) {
    const req: RankingRequest = {
      profile,
      skill_id: spec.skill_id,
      objective: spec.objective,
      schedule_aware: false,
      preview_locked: previewLocked,
      use_bank_stock: spec.use_bank_stock,
      optimize_owned_gear: true,
      include_craft_ups: !(spec.skill_id && spec.objective === "EffectiveTargetXpPerHr"),
    };
    const key = keyPlan.buildRankingsCacheKey(req);
    const cached = mustRefresh(key) ? null : getCachedRankings(key);
    if (cached) {
      result.skippedCached++;
      continue;
    }
    if (mustRefresh(key)) req.force_refresh = true;
    (spec.skill_id ? combat : rankings).push(() =>
      run(key, spec.label, () => prewarmSkillRankings(req), (rows) => {
        if (!Array.isArray(rows)) throw new Error("Missing rankings");
        setCachedRankings(key, profile.id, rows);
      }),
    );
  }

  const priorityGroups =
    priority?.activeTab === "rankings" ? [rankings, combat] : [combat, rankings];
  const queue = [...new Set(priorityGroups)].flat();
  if (!queue.length || isAborted()) {
    onStatus(null);
    return result;
  }

  let heartbeat: ReturnType<typeof setInterval> | undefined;
  try {
    try {
      unlisten = await onPrewarmProgress((payload) => {
        if (!activeLabel || isAborted()) return;
        stepDone = payload.done;
        stepTotal = payload.total;
        itemName = payload.current_name;
        emitProgress();
      });
    } catch {
      // Browser previews have no Tauri event transport.
    }
    heartbeat = setInterval(emitProgress, 1000);
    for (const job of queue) {
      if (isAborted()) break;
      await job();
      completedSteps++;
    }
  } finally {
    clearInterval(heartbeat);
    unlisten?.();
    onStatus(null);
  }
  return result;
}
