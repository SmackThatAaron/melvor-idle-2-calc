import { rememberedRoutes, type PlannerRequest } from "./planner";
import {
  onPrewarmProgress,
  planRoute,
  prewarmMasteryRush,
  prewarmQuestProgression,
  prewarmSkillRankings,
  prewarmUpgradeRoi,
} from "./ipc";
import {
  buildRoiCacheKey,
  createPrewarmKeyPlan,
  rankingRoiProfile,
  getCachedMasteryRush,
  getCachedQuestProgression,
  getCachedRankings,
  getCachedUpgradeRoi,
  lookupPlanner,
  setCachedMasteryRush,
  setCachedQuestProgression,
  setCachedRankings,
  setCachedUpgradeRoi,
  storePlanner,
} from "./simCache";
import { beginBackgroundSim, hasActiveForegroundSim } from "./simScheduler";
import type {
  CatalogIndexDto,
  MasteryRushRequest,
  ObjectiveMetric,
  PlayerProfile,
  RankingRequest,
  SkillRankingRow,
  UpgradeRoiRequest,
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

function resolveMasterySkillIdForPrewarm(
  catalog: CatalogIndexDto,
  skillId: string | null | undefined,
): string | null {
  if (!skillId) return null;
  const ranks = catalog.mastery_guild_ranks ?? [];
  if (ranks.length > 0) {
    if (ranks.some((r) => r.skill_id === skillId)) return skillId;
    const summary = catalog.skills?.find((s) => s.id === skillId);
    if (summary?.is_combat && ranks.some((r) => r.skill_id === "MelvorBase:Combat")) {
      return "MelvorBase:Combat";
    }
  }
  return skillId;
}

/** Resolves the exact list of skills that have Mastery Guild ranks in the synced catalog. */
function collectMasteryPrewarmSkills(
  catalog: CatalogIndexDto,
): Array<{ id: string; display_name: string }> {
  const rankSkillIds = new Set<string>();
  for (const r of catalog.mastery_guild_ranks ?? []) {
    if (r.skill_id) rankSkillIds.add(r.skill_id);
  }
  const skillNameById = new Map<string, string>();
  for (const s of catalog.skills ?? []) {
    skillNameById.set(s.id, s.display_name);
  }
  const list: Array<{ id: string; display_name: string }> = [];
  const seen = new Set<string>();

  if (rankSkillIds.size > 0) {
    // Preserve catalog skill ordering first, then any additional rank skills (e.g. MelvorBase:Combat)
    for (const s of catalog.skills ?? []) {
      if (rankSkillIds.has(s.id) && !seen.has(s.id)) {
        seen.add(s.id);
        list.push({ id: s.id, display_name: s.display_name });
      }
    }
    for (const id of rankSkillIds) {
      if (!seen.has(id)) {
        seen.add(id);
        list.push({
          id,
          display_name:
            skillNameById.get(id) ?? id.split(":").pop() ?? id,
        });
      }
    }
    return list;
  }

  for (const s of catalog.skills ?? []) {
    if (!seen.has(s.id)) {
      seen.add(s.id);
      list.push({ id: s.id, display_name: s.display_name });
    }
  }
  return list;
}

function pickTopRow(rows: SkillRankingRow[]): SkillRankingRow | null {
  let best: SkillRankingRow | null = null;
  for (const r of rows) {
    if (
      r.blocked_reason ||
      r.requirement_status !== "Unlocked" ||
      !Number.isFinite(r.true_net_gp_per_hr)
    ) {
      continue;
    }
    if (!best || r.true_net_gp_per_hr > best.true_net_gp_per_hr) {
      best = r;
    }
  }
  return best;
}

export interface PrewarmPriorityContext {
  activeTab?: WorkspaceTab;
  activeSkillId?: string | null;
}

/**
 * Sequentially prewarms the persistent simulation cache on the isolated `prewarm` backend channel
 * with per-candidate progress when available and elapsed time for indivisible jobs.
 * Exact cache hits are skipped unless `forceRefresh` is true.
 *
 * Step order adapts dynamically to `priority` (the user's active tab/skill) and yields cleanly
 * whenever a foreground view acquires simulation priority so only ONE simulation runs at a time.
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
  const mastery: Job[] = [];
  const currentSkill: Job[] = [];
  const quests: Job[] = [];
  const quick: Job[] = [];
  const deep: Job[] = [];
  const roi: Job[] = [];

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
      overallPercent: Math.min(99, Math.floor(100 * (completedSteps + fraction) / queue.length)),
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

  const makeRoi = (row: SkillRankingRow, useBank: boolean) => {
    const req: UpgradeRoiRequest = {
      profile: rankingRoiProfile(profile, row),
      target: row.target,
      objective: "TrueNetGpPerHr",
      use_bank_stock: useBank,
      include_unaffordable: true,
      max_results: 12,
    };
    const key = buildRoiCacheKey(req, catalog);
    if (!mustRefresh(key) && getCachedUpgradeRoi(key)) {
      result.skippedCached++;
      return null;
    }
    const label = useBank ? "Top Use-Bank Upgrades" : "Top No-Bank Upgrades";
    return () => run(key, label, () => prewarmUpgradeRoi(req), (report) => {
      if (!Array.isArray(report?.entries)) throw new Error("Missing upgrades");
      setCachedUpgradeRoi(key, profile.id, report);
    });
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
      const top = !spec.skill_id && pickTopRow(cached.value);
      const job = top && makeRoi(top, spec.use_bank_stock);
      if (job) roi.push(job);
      continue;
    }
    if (mustRefresh(key)) req.force_refresh = true;
    let top: SkillRankingRow | null = null;
    (spec.skill_id ? combat : rankings).push(() =>
      run(key, spec.label, () => prewarmSkillRankings(req), (rows) => {
        if (!Array.isArray(rows)) throw new Error("Missing rankings");
        if (!spec.skill_id) top = pickTopRow(rows);
        setCachedRankings(key, profile.id, rows);
      }),
    );
    if (!spec.skill_id) {
      // Reserve one check per money scan. No valid method means no ROI request.
      roi.push(async () => { if (top) await makeRoi(top, spec.use_bank_stock)?.(); });
    }
  }

  const prioritySkill = resolveMasterySkillIdForPrewarm(catalog, priority?.activeSkillId);
  for (const skill of collectMasteryPrewarmSkills(catalog)) {
    const req: MasteryRushRequest = {
      profile,
      skill_id: skill.id,
      target_rank_id: null,
      use_bank_stock: true,
      include_locked: true,
    };
    const key = keyPlan.buildMasteryRushCacheKey(req);
    if (!mustRefresh(key) && getCachedMasteryRush(key)) {
      result.skippedCached++;
      continue;
    }
    (skill.id === prioritySkill ? currentSkill : mastery).push(() =>
      run(key, `Mastery Rush · ${skill.display_name}`, () => prewarmMasteryRush(req), (report) => {
        if (report?.skill_id !== skill.id) throw new Error("Unexpected mastery skill");
        setCachedMasteryRush(key, profile.id, report);
      }),
    );
  }

  if (catalog.quests?.length) {
    const key = keyPlan.buildQuestProgressionCacheKey(true, 0.85);
    if (!mustRefresh(key) && getCachedQuestProgression(key)) result.skippedCached++;
    else quests.push(() =>
      run(key, "Quest progression", () => prewarmQuestProgression({
        profile, use_bank_stock: true, min_thieving_success_chance: 0.85,
      }), (report) => {
        if (!Array.isArray(report?.quests)) throw new Error("Missing quests");
        setCachedQuestProgression(key, profile.id, report);
      }),
    );
  }

  const seen = new Set<string>();
  for (const settings of rememberedRoutes(profile.id)) {
    if ("Next" in settings.goal || "Guide" in settings.goal) continue;
    for (const refine of [false, true]) {
      const req: PlannerRequest = { ...settings, profile, deep: refine };
      const key = keyPlan.buildPlannerCacheKey(req);
      if (seen.has(key)) continue;
      seen.add(key);
      if (!mustRefresh(key) && lookupPlanner(key, profile)?.stale === false) {
        result.skippedCached++;
        continue;
      }
      const label = `${Object.keys(req.goal)[0]} route · ${refine ? "refining" : "first estimate"}`;
      (refine ? deep : quick).push(() => run(key, label, () => planRoute(req, true), (report) => {
        if (!Array.isArray(report?.rejected)) throw new Error("Missing route");
        storePlanner(key, profile, report);
      }));
    }
  }

  // Keep visible work ahead of history. A second pass through the same array
  // references is de-duplicated without reordering any other group.
  const priorityGroups = priority?.activeTab === "rankings" ? [rankings, combat]
    : priority?.activeTab === "quests" ? [quests]
    : priority?.activeTab === "calculator" ? [currentSkill]
    : priority?.activeTab === "combat" ? [combat]
    : [];
  const queue = [...new Set([
    ...priorityGroups, quick, combat, currentSkill, mastery, rankings, roi, quests, deep,
  ])].flat();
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
