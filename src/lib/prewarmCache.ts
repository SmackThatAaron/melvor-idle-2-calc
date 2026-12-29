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
  flushDiskCacheWrites,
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
  suspendDiskCacheWrites,
} from "./simCache";
import { beginBackgroundSim, hasActiveForegroundSim } from "./simScheduler";
import type {
  CatalogIndexDto,
  ChainTarget,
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
  /** Overall 0..100 completion percentage weighted by real step size. */
  overallPercent: number;
  /** Number of methods/items finished in the active step. */
  stepDone: number;
  /** Total methods/items in the active step (`0` when indeterminate). */
  stepTotal: number;
  /** Currently simulating method/enemy name (or phase label). */
  currentItemName: string;
  /** Estimated seconds remaining computed from measured wall-clock throughput. */
  etaSeconds: number | null;
}

interface RankingPrewarmSpec {
  label: string;
  skill_id: string | null;
  objective: ObjectiveMetric;
  use_bank_stock: boolean;
  weight: number;
}

const RANKING_PREWARM_SPECS: RankingPrewarmSpec[] = [
  {
    label: "Combat Leveling (XP/hr)",
    skill_id: "MelvorBase:Combat",
    objective: "EffectiveTargetXpPerHr",
    use_bank_stock: true,
    weight: 0.11,
  },
  {
    label: "Combat Money (GP/hr)",
    skill_id: "MelvorBase:Combat",
    objective: "TrueNetGpPerHr",
    use_bank_stock: true,
    weight: 0.11,
  },
  {
    label: "Money Guide (Use Bank)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: true,
    weight: 0.27,
  },
  {
    label: "Money Guide (No Bank)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: false,
    weight: 0.27,
  },
];

const ROI_STEP_WEIGHT = 0.04;
const MASTERY_STEP_WEIGHT = 0.20;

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
    if (r.requirement_status !== "Unlocked") continue;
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
 * across all available CPU cores, streaming live per-candidate progress, overall completion %, and
 * wall-clock ETA. Already-cached steps are skipped in 0ms unless `forceRefresh` is true.
 *
 * Step order adapts dynamically to `priority` (the user's active tab/skill) and yields cleanly
 * whenever a foreground view acquires simulation priority so only ONE simulation runs at a time.
 */
export async function prewarmProfileCache(opts: {
  profile: PlayerProfile;
  catalog: CatalogIndexDto;
  previewLocked: boolean;
  forceRefresh?: boolean;
  priority?: PrewarmPriorityContext;
  isCancelled: () => boolean;
  /** Allow a completed result for the same inputs to survive foreground preemption. */
  canKeepResult?: () => boolean;
  onStatus: (status: PrewarmStatus | null) => void;
}): Promise<{ populated: number; skippedCached: number }> {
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

  const orderedRankingSpecs =
    priority?.activeTab === "rankings"
      ? [
          RANKING_PREWARM_SPECS[2], // Money Guide (Use Bank) FIRST when on Money Guide tab
          RANKING_PREWARM_SPECS[3], // Money Guide (No Bank)
          RANKING_PREWARM_SPECS[0], // Combat Leveling (XP/hr)
          RANKING_PREWARM_SPECS[1], // Combat Money (GP/hr)
        ]
      : RANKING_PREWARM_SPECS;

  // Scoped strictly to this synchronous planning phase (never reused across awaits).
  const keyPlan = createPrewarmKeyPlan(profile, catalog);

  const builtRankingSpecs = orderedRankingSpecs.map((spec) => {
    // Match RankingsView's exact `include_craft_ups` rule: single-skill XP/hr rankings disable
    // cross-skill craft-up chains so the prewarmed key hits 100% cleanly on tab open!
    const includeCraftUps = !(
      spec.skill_id !== null && spec.objective === "EffectiveTargetXpPerHr"
    );
    const req: RankingRequest = {
      profile,
      skill_id: spec.skill_id,
      objective: spec.objective,
      schedule_aware: false,
      preview_locked: previewLocked,
      use_bank_stock: spec.use_bank_stock,
      optimize_owned_gear: true,
      include_craft_ups: includeCraftUps,
    };
    const cacheKey = keyPlan.buildRankingsCacheKey(req);
    return { spec, req, cacheKey };
  });

  const bankSpec = builtRankingSpecs.find(
    (s) => s.spec.skill_id === null && s.spec.use_bank_stock,
  )!;
  const noBankSpec = builtRankingSpecs.find(
    (s) => s.spec.skill_id === null && !s.spec.use_bank_stock,
  )!;

  const rawMasterySkills = collectMasteryPrewarmSkills(catalog);
  const prioritizedSkillId = resolveMasterySkillIdForPrewarm(catalog, priority?.activeSkillId);
  const orderedMasterySkills = prioritizedSkillId
    ? [
        ...rawMasterySkills.filter((s) => s.id === prioritizedSkillId),
        ...rawMasterySkills.filter((s) => s.id !== prioritizedSkillId),
      ]
    : rawMasterySkills;

  const builtMasterySpecs = orderedMasterySkills.map((skill) => {
    const req: MasteryRushRequest = {
      profile,
      skill_id: skill.id,
      target_rank_id: null,
      use_bank_stock: true,
      include_locked: true,
    };
    const cacheKey = keyPlan.buildMasteryRushCacheKey(req);
    return { skill, req, cacheKey };
  });

  const hasQuestStep = (catalog.quests?.length ?? 0) > 0;
  const questCacheKey = hasQuestStep
    ? keyPlan.buildQuestProgressionCacheKey(true, 0.85)
    : null;

  // Refresh the active player's recent goals before catalog-wide work. A quick
  // checkpoint stays independently usable if another view interrupts refinement.
  const routes = new Map<string, PlannerRequest>();
  for (const settings of rememberedRoutes(profile.id)) {
    // All-skills history restores the controls only, even on a forced refresh.
    if ("Next" in settings.goal || "Guide" in settings.goal) continue;
    for (const deep of [false, true]) {
      const req = { ...settings, profile, deep };
      const key = keyPlan.buildPlannerCacheKey(req);
      if (forceRefresh || lookupPlanner(key, profile)?.stale !== false) {
        routes.set(key, req);
      }
    }
  }

  // Check if all ranking buckets + top ROI entries + all Mastery Rush skills + Quest plan are already cached -> exit silently in 0ms
  if (!forceRefresh && routes.size === 0) {
    const allRankingsCached = builtRankingSpecs.every((s) => getCachedRankings(s.cacheKey) !== null);
    const allMasteryCached = builtMasterySpecs.every(
      (m) => getCachedMasteryRush(m.cacheKey) !== null,
    );
    const questCached = !questCacheKey || getCachedQuestProgression(questCacheKey) !== null;
    if (allRankingsCached && allMasteryCached && questCached) {
      const bankRows = getCachedRankings(bankSpec.cacheKey)?.value ?? [];
      const noBankRows = getCachedRankings(noBankSpec.cacheKey)?.value ?? [];
      const topBank = pickTopRow(bankRows);
      const topNoBank = pickTopRow(noBankRows);
      const bankRoiCached =
        !topBank ||
        getCachedUpgradeRoi(
          keyPlan.buildRoiCacheKey({
            profile,
            target: topBank.target,
            objective: "TrueNetGpPerHr",
            use_bank_stock: true,
            include_unaffordable: true,
            max_results: 12,
          }),
        ) !== null;
      const noBankRoiCached =
        !topNoBank ||
        getCachedUpgradeRoi(
          keyPlan.buildRoiCacheKey({
            profile,
            target: topNoBank.target,
            objective: "TrueNetGpPerHr",
            use_bank_stock: false,
            include_unaffordable: true,
            max_results: 12,
          }),
        ) !== null;
      if (bankRoiCached && noBankRoiCached) {
        onStatus(null);
        return {
          populated: 0,
          skippedCached:
            builtRankingSpecs.length +
            Number(Boolean(topBank)) +
            Number(Boolean(topNoBank)) +
            builtMasterySpecs.length +
            (hasQuestStep ? 1 : 0),
        };
      }
    }
  }

  const hasMasteryStep = builtMasterySpecs.length > 0;
  const masteryUncachedCount = forceRefresh
    ? builtMasterySpecs.length
    : builtMasterySpecs.filter((m) => getCachedMasteryRush(m.cacheKey) === null).length;
  const totalSteps = builtRankingSpecs.length + 1 + (hasMasteryStep ? 1 : 0) + routes.size;
  const uncachedWeightTotal =
    builtRankingSpecs.reduce((acc, s) => {
      const cached = !forceRefresh && getCachedRankings(s.cacheKey) !== null;
      return acc + (cached ? 0 : s.spec.weight);
    }, 0) +
    ROI_STEP_WEIGHT +
    (masteryUncachedCount > 0 ? MASTERY_STEP_WEIGHT : 0);
  const totalWeight = Math.max(0.01, uncachedWeightTotal + routes.size * MASTERY_STEP_WEIGHT);

  let completedSteps = 0;
  let completedWeight = 0;
  let activeStepWeight = 0;
  let activeLabel = "";
  let populated = 0;
  let skippedCached = 0;
  let topBankTarget: ChainTarget | null = null;
  let topNoBankTarget: ChainTarget | null = null;
  const startedAtMs = Date.now();

  const emitProgress = (stepDone: number, stepTotal: number, currentItemName: string) => {
    if (isCancelled()) return;
    const stepFrac = stepTotal > 0 ? Math.min(1, Math.max(0, stepDone / stepTotal)) : 0;
    const rawFrac = (completedWeight + activeStepWeight * stepFrac) / totalWeight;
    const clampedFrac = Math.min(0.99, Math.max(0, rawFrac));
    const overallPercent = Math.round(clampedFrac * 100);
    const elapsedSec = (Date.now() - startedAtMs) / 1000;
    const etaSeconds =
      clampedFrac >= 0.03 && elapsedSec >= 1.2
        ? Math.max(1, Math.round((elapsedSec * (1 - clampedFrac)) / clampedFrac))
        : null;

    onStatus({
      running: true,
      completedSteps,
      totalSteps,
      currentLabel: activeLabel,
      overallPercent,
      stepDone,
      stepTotal,
      currentItemName,
      etaSeconds,
    });
  };

  let unlisten: (() => void) | null = null;
  try {
    unlisten = await onPrewarmProgress((payload) => {
      if (isCancelled()) return;
      emitProgress(payload.done, payload.total, payload.current_name);
    });
  } catch {
    // Non-Tauri browser preview without event API
  }

  const runQuestStep = async () => {
    if (isAborted() || !questCacheKey) return;
    if (forceRefresh || getCachedQuestProgression(questCacheKey) === null) {
      const releaseBackground = beginBackgroundSim(questCacheKey);
      try {
        const qRep = await prewarmQuestProgression({
          profile,
          use_bank_stock: true,
          min_thieving_success_chance: 0.85,
        });
        if (canPublish() && qRep && Array.isArray(qRep.quests)) {
          setCachedQuestProgression(questCacheKey, profile.id, qRep);
          populated += 1;
        }
      } catch {
        // Non-fatal prewarm error
      } finally {
        releaseBackground();
      }
    } else {
      skippedCached += 1;
    }
  };

  let questStepDone = false;
  let masteryStepDone = false;

  let statusCleared = false;
  const clearStatusOnce = () => {
    if (!statusCleared) {
      statusCleared = true;
      onStatus(null);
    }
  };

  const runRankingSpec = async (item: (typeof builtRankingSpecs)[number]): Promise<boolean> => {
    if (isAborted()) {
      clearStatusOnce();
      return false;
    }

    const existing = !forceRefresh ? getCachedRankings(item.cacheKey) : null;
    if (existing) {
      skippedCached += 1;
      completedSteps += 1;
      if (item.spec.skill_id === null && item.spec.use_bank_stock) {
        topBankTarget = pickTopRow(existing.value)?.target ?? null;
      } else if (item.spec.skill_id === null && !item.spec.use_bank_stock) {
        topNoBankTarget = pickTopRow(existing.value)?.target ?? null;
      }
      return true;
    }

    activeLabel = item.spec.label;
    activeStepWeight = item.spec.weight;
    emitProgress(0, 0, "Starting…");
    const releaseBackground = beginBackgroundSim(item.cacheKey);

    try {
      const rows = await prewarmSkillRankings(item.req);
      if (!canPublish()) {
        clearStatusOnce();
        return false;
      }
      if (!Array.isArray(rows)) {
        return true;
      }
      setCachedRankings(item.cacheKey, profile.id, rows);
      populated += 1;
      completedSteps += 1;
      completedWeight += item.spec.weight;
      if (item.spec.skill_id === null && item.spec.use_bank_stock) {
        topBankTarget = pickTopRow(rows)?.target ?? null;
      } else if (item.spec.skill_id === null && !item.spec.use_bank_stock) {
        topNoBankTarget = pickTopRow(rows)?.target ?? null;
      }
      return true;
    } catch {
      if (isAborted() || !canPublish()) {
        clearStatusOnce();
        return false;
      }
      completedSteps += 1;
      completedWeight += item.spec.weight;
      return true;
    } finally {
      releaseBackground();
    }
  };

  const runMasteryStep = async () => {
    if (masteryStepDone || isAborted() || !hasMasteryStep) return;
    masteryStepDone = true;
    if (masteryUncachedCount === 0) {
      skippedCached += builtMasterySpecs.length;
      completedSteps += 1;
      return;
    }
    activeLabel = "Mastery Rush (All Skills)";
    activeStepWeight = MASTERY_STEP_WEIGHT;
    suspendDiskCacheWrites();
    try {
      for (let idx = 0; idx < builtMasterySpecs.length; idx += 1) {
        if (isAborted()) break;
        const m = builtMasterySpecs[idx];
        if (!forceRefresh && getCachedMasteryRush(m.cacheKey) !== null) {
          skippedCached += 1;
          continue;
        }
        emitProgress(idx, builtMasterySpecs.length, m.skill.display_name);
        const releaseBackground = beginBackgroundSim(m.cacheKey);
        try {
          const report = await prewarmMasteryRush(m.req);
          if (!canPublish()) break;
          if (report && typeof report.skill_id === "string") {
            setCachedMasteryRush(m.cacheKey, profile.id, report);
            populated += 1;
          }
        } catch {
          // Keep prewarming remaining skills even if one skill fails
        } finally {
          releaseBackground();
        }
      }
    } finally {
      flushDiskCacheWrites();
    }
    completedSteps += 1;
    completedWeight += MASTERY_STEP_WEIGHT;
  };

  const runRoutes = async (
    entries: Array<[string, PlannerRequest]>,
  ): Promise<boolean> => {
    if (entries.length === 0) return true;
    suspendDiskCacheWrites();
    try {
      for (const [key, req] of entries) {
        if (isAborted()) return false;
        activeLabel = req.deep
          ? "Route Planner · refining"
          : "Route Planner · first estimate";
        activeStepWeight = MASTERY_STEP_WEIGHT;
        emitProgress(0, 0, Object.keys(req.goal)[0]);
        const releaseBackground = beginBackgroundSim(key);
        try {
          const report = await planRoute(req, true);
          if (!canPublish()) return false;
          if (report && Array.isArray(report.rejected)) {
            storePlanner(key, profile, report);
            populated++;
          }
        } catch {
          /* Continue warming other views if a goal was removed by a patch. */
        } finally {
          releaseBackground();
        }
        completedSteps++;
        completedWeight += activeStepWeight;
      }
    } finally {
      flushDiskCacheWrites();
    }
    return true;
  };

  const quickRoutes = Array.from(routes.entries()).filter(([, req]) => !req.deep);
  const deepRoutes = Array.from(routes.entries()).filter(([, req]) => req.deep);

  try {
    if (!(await runRoutes(quickRoutes))) return { populated, skippedCached };
    if (priority?.activeTab === "quests" && questCacheKey) {
      await runQuestStep();
      questStepDone = true;
    }

    if (priority?.activeTab === "rankings") {
      suspendDiskCacheWrites();
      try {
        for (const item of builtRankingSpecs) {
          if (!(await runRankingSpec(item))) return { populated, skippedCached };
        }
      } finally {
        flushDiskCacheWrites();
      }
    } else {
      // On calculator/default views: warm fast Combat rankings first, then ALL Mastery Rush
      // plans (active skill #1!) before the longer Money Guide scans.
      suspendDiskCacheWrites();
      try {
        for (const item of builtRankingSpecs.filter((s) => s.spec.skill_id === "MelvorBase:Combat")) {
          if (!(await runRankingSpec(item))) return { populated, skippedCached };
        }
      } finally {
        flushDiskCacheWrites();
      }
      await runMasteryStep();
      suspendDiskCacheWrites();
      try {
        for (const item of builtRankingSpecs.filter((s) => s.spec.skill_id !== "MelvorBase:Combat")) {
          if (!(await runRankingSpec(item))) return { populated, skippedCached };
        }
      } finally {
        flushDiskCacheWrites();
      }
    }

    // Prewarm Upgrades ROI for the top Use-Bank and No-Bank methods
    if (!isAborted()) {
      const roiTargets: Array<{ target: ChainTarget; useBank: boolean }> = [];
      if (topBankTarget) {
        roiTargets.push({ target: topBankTarget, useBank: true });
      }
      if (topNoBankTarget) {
        roiTargets.push({ target: topNoBankTarget, useBank: false });
      }

      if (roiTargets.length > 0) {
        activeLabel = "Upgrades ROI";
        activeStepWeight = ROI_STEP_WEIGHT;
        suspendDiskCacheWrites();
        try {
          for (let idx = 0; idx < roiTargets.length; idx += 1) {
            if (isAborted()) break;
            const rt = roiTargets[idx];
            emitProgress(
              idx,
              roiTargets.length,
              rt.useBank ? "Top Use-Bank Upgrades" : "Top No-Bank Upgrades",
            );
            const roiReq: UpgradeRoiRequest = {
              profile,
              target: rt.target,
              objective: "TrueNetGpPerHr",
              use_bank_stock: rt.useBank,
              include_unaffordable: true,
              max_results: 12,
            };
            const roiKey = buildRoiCacheKey(roiReq, catalog);
            if (!forceRefresh && getCachedUpgradeRoi(roiKey) !== null) {
              skippedCached += 1;
              continue;
            }
            const releaseBackground = beginBackgroundSim(roiKey);
            try {
              const report = await prewarmUpgradeRoi(roiReq);
              if (!canPublish()) break;
              if (report && Array.isArray(report.entries)) {
                setCachedUpgradeRoi(roiKey, profile.id, report);
                populated += 1;
              }
            } catch {
              if (isAborted() || !canPublish()) break;
              continue;
            } finally {
              releaseBackground();
            }
          }
        } finally {
          flushDiskCacheWrites();
        }
        completedSteps += 1;
        completedWeight += ROI_STEP_WEIGHT;
      } else {
        completedSteps += 1;
        completedWeight += ROI_STEP_WEIGHT;
      }
    }

    // Prewarm Next Mastery Unlock Rush plans if rankings tab deferred it
    await runMasteryStep();

    // Prewarm Quest Progression Planner (fast ~30ms pass)
    if (!questStepDone) {
      await runQuestStep();
    }

    // Refine remembered deep routes last so fast rankings, Mastery Rush, and Quests
    // populate and persist to disk first without waiting on multi-upgrade deep search.
    if (!(await runRoutes(deepRoutes))) return { populated, skippedCached };
  } finally {
    unlisten?.();
    clearStatusOnce();
  }

  return { populated, skippedCached };
}
