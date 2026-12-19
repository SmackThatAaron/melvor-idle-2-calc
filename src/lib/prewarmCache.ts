import {
  onPrewarmProgress,
  prewarmMasteryRush,
  prewarmQuestProgression,
  prewarmSkillRankings,
  prewarmUpgradeRoi,
} from "./ipc";
import {
  buildMasteryRushCacheKey,
  buildQuestProgressionCacheKey,
  buildRankingsCacheKey,
  buildRoiCacheKey,
  getCachedMasteryRush,
  getCachedQuestProgression,
  getCachedRankings,
  getCachedUpgradeRoi,
  setCachedMasteryRush,
  setCachedQuestProgression,
  setCachedRankings,
  setCachedUpgradeRoi,
} from "./simCache";
import type {
  CatalogIndexDto,
  ChainTarget,
  MasteryRushRequest,
  ObjectiveMetric,
  PlayerProfile,
  RankingRequest,
  SkillRankingRow,
  UpgradeRoiRequest,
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
    weight: 0.34,
  },
  {
    label: "Money Guide (No Bank)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: false,
    weight: 0.34,
  },
];

const ROI_STEP_WEIGHT = 0.04;
const MASTERY_STEP_WEIGHT = 0.06;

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

/**
 * Sequentially prewarms the persistent simulation cache on the isolated `prewarm` backend channel
 * across all available CPU cores, streaming live per-candidate progress, overall completion %, and
 * wall-clock ETA. Already-cached steps are skipped in 0ms unless `forceRefresh` is true.
 */
export async function prewarmProfileCache(opts: {
  profile: PlayerProfile;
  catalog: CatalogIndexDto;
  previewLocked: boolean;
  forceRefresh?: boolean;
  isCancelled: () => boolean;
  onStatus: (status: PrewarmStatus | null) => void;
}): Promise<{ populated: number; skippedCached: number }> {
  const { profile, catalog, previewLocked, forceRefresh = false, isCancelled, onStatus } = opts;

  const builtRankingSpecs = RANKING_PREWARM_SPECS.map((spec) => {
    const req: RankingRequest = {
      profile,
      skill_id: spec.skill_id,
      objective: spec.objective,
      schedule_aware: false,
      preview_locked: previewLocked,
      use_bank_stock: spec.use_bank_stock,
      optimize_owned_gear: true,
      include_craft_ups: true,
    };
    const cacheKey = buildRankingsCacheKey(req, catalog);
    return { spec, req, cacheKey };
  });

  const builtMasterySpecs = collectMasteryPrewarmSkills(catalog).map((skill) => {
    const req: MasteryRushRequest = {
      profile,
      skill_id: skill.id,
      target_rank_id: null,
      use_bank_stock: true,
      include_locked: true,
    };
    const cacheKey = buildMasteryRushCacheKey(req, catalog);
    return { skill, req, cacheKey };
  });

  // Check if all ranking buckets + their top ROI entries + all Mastery Rush skills are already cached -> exit silently in 0ms
  if (!forceRefresh) {
    const allRankingsCached = builtRankingSpecs.every((s) => getCachedRankings(s.cacheKey) !== null);
    const allMasteryCached = builtMasterySpecs.every(
      (m) => getCachedMasteryRush(m.cacheKey) !== null,
    );
    if (allRankingsCached && allMasteryCached) {
      const bankRows = getCachedRankings(builtRankingSpecs[2].cacheKey)?.value ?? [];
      const topBank = pickTopRow(bankRows);
      const bankRoiCached =
        !topBank ||
        getCachedUpgradeRoi(
          buildRoiCacheKey(
            {
              profile,
              target: topBank.target,
              objective: "TrueNetGpPerHr",
              use_bank_stock: true,
              include_unaffordable: true,
              max_results: 12,
            },
            catalog,
          ),
        ) !== null;
      if (bankRoiCached) {
        onStatus(null);
        return {
          populated: 0,
          skippedCached: builtRankingSpecs.length + 1 + builtMasterySpecs.length,
        };
      }
    }
  }

  const hasMasteryStep = builtMasterySpecs.length > 0;
  const masteryUncachedCount = forceRefresh
    ? builtMasterySpecs.length
    : builtMasterySpecs.filter((m) => getCachedMasteryRush(m.cacheKey) === null).length;
  const totalSteps = builtRankingSpecs.length + 1 + (hasMasteryStep ? 1 : 0);
  const uncachedWeightTotal =
    builtRankingSpecs.reduce((acc, s) => {
      const cached = !forceRefresh && getCachedRankings(s.cacheKey) !== null;
      return acc + (cached ? 0 : s.spec.weight);
    }, 0) +
    ROI_STEP_WEIGHT +
    (masteryUncachedCount > 0 ? MASTERY_STEP_WEIGHT : 0);
  const totalWeight = Math.max(0.01, uncachedWeightTotal);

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

  try {
    for (const item of builtRankingSpecs) {
      if (isCancelled()) {
        onStatus(null);
        return { populated, skippedCached };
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
        continue;
      }

      activeLabel = item.spec.label;
      activeStepWeight = item.spec.weight;
      emitProgress(0, 0, "Starting…");

      try {
        const rows = await prewarmSkillRankings(item.req);
        if (isCancelled()) {
          onStatus(null);
          return { populated, skippedCached };
        }
        if (!Array.isArray(rows)) {
          onStatus(null);
          return { populated, skippedCached };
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
      } catch {
        onStatus(null);
        return { populated, skippedCached };
      }
    }

    // Step 5: Prewarm Upgrades ROI for the top Use-Bank and No-Bank methods
    if (!isCancelled()) {
      const roiTargets: Array<{ target: ChainTarget; useBank: boolean }> = [];
      if (topBankTarget) {
        roiTargets.push({ target: topBankTarget, useBank: true });
      }
      if (
        topNoBankTarget &&
        JSON.stringify(topNoBankTarget) !== JSON.stringify(topBankTarget)
      ) {
        roiTargets.push({ target: topNoBankTarget, useBank: false });
      }

      if (roiTargets.length > 0) {
        activeLabel = "Upgrades ROI";
        activeStepWeight = ROI_STEP_WEIGHT;
        for (let idx = 0; idx < roiTargets.length; idx += 1) {
          if (isCancelled()) break;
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
          try {
            const report = await prewarmUpgradeRoi(roiReq);
            if (isCancelled()) break;
            if (report && Array.isArray(report.entries)) {
              setCachedUpgradeRoi(roiKey, profile.id, report);
              populated += 1;
            }
          } catch {
            break;
          }
        }
        completedSteps += 1;
        completedWeight += ROI_STEP_WEIGHT;
      } else {
        completedSteps += 1;
        completedWeight += ROI_STEP_WEIGHT;
      }
    }

    // Step 6: Prewarm Next Mastery Unlock Rush plans across every skill
    if (!isCancelled() && hasMasteryStep) {
      if (masteryUncachedCount === 0) {
        skippedCached += builtMasterySpecs.length;
        completedSteps += 1;
      } else {
        activeLabel = "Mastery Rush (All Skills)";
        activeStepWeight = MASTERY_STEP_WEIGHT;
        for (let idx = 0; idx < builtMasterySpecs.length; idx += 1) {
          if (isCancelled()) break;
          const m = builtMasterySpecs[idx];
          if (!forceRefresh && getCachedMasteryRush(m.cacheKey) !== null) {
            skippedCached += 1;
            continue;
          }
          emitProgress(idx, builtMasterySpecs.length, m.skill.display_name);
          try {
            const report = await prewarmMasteryRush(m.req);
            if (isCancelled()) break;
            if (report && typeof report.skill_id === "string") {
              setCachedMasteryRush(m.cacheKey, profile.id, report);
              populated += 1;
            }
          } catch {
            // Keep prewarming remaining skills even if one skill fails
          }
        }
        completedSteps += 1;
        completedWeight += MASTERY_STEP_WEIGHT;
      }
    }

    // Step 7: Prewarm Quest Progression Planner (fast ~30ms pass)
    if (!isCancelled()) {
      const questCacheKey = buildQuestProgressionCacheKey(profile, catalog, true, 0.85);
      if (forceRefresh || getCachedQuestProgression(questCacheKey) === null) {
        try {
          const qRep = await prewarmQuestProgression({
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: 0.85,
          });
          if (!isCancelled() && qRep && Array.isArray(qRep.quests)) {
            setCachedQuestProgression(questCacheKey, profile.id, qRep);
            populated += 1;
          }
        } catch {
          // Non-fatal prewarm error
        }
      } else {
        skippedCached += 1;
      }
    }
  } finally {
    unlisten?.();
  }

  onStatus(null);
  return { populated, skippedCached };
}
