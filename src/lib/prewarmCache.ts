import { onPrewarmProgress, prewarmSkillRankings, prewarmUpgradeRoi } from "./ipc";
import {
  buildRankingsCacheKey,
  buildRoiCacheKey,
  getCachedRankings,
  getCachedUpgradeRoi,
  setCachedRankings,
  setCachedUpgradeRoi,
} from "./simCache";
import type {
  CatalogIndexDto,
  ChainTarget,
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
    weight: 0.12,
  },
  {
    label: "Combat Money (GP/hr)",
    skill_id: "MelvorBase:Combat",
    objective: "TrueNetGpPerHr",
    use_bank_stock: true,
    weight: 0.12,
  },
  {
    label: "Money Guide (Use Bank)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: true,
    weight: 0.36,
  },
  {
    label: "Money Guide (No Bank)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: false,
    weight: 0.36,
  },
];

const ROI_STEP_WEIGHT = 0.04;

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

  // Check if all ranking buckets + their top ROI entries are already cached -> exit silently in 0ms
  if (!forceRefresh) {
    const allRankingsCached = builtRankingSpecs.every((s) => getCachedRankings(s.cacheKey) !== null);
    if (allRankingsCached) {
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
        return { populated: 0, skippedCached: builtRankingSpecs.length + 1 };
      }
    }
  }

  const totalSteps = builtRankingSpecs.length + 1;
  const uncachedWeightTotal =
    builtRankingSpecs.reduce((acc, s) => {
      const cached = !forceRefresh && getCachedRankings(s.cacheKey) !== null;
      return acc + (cached ? 0 : s.spec.weight);
    }, 0) + ROI_STEP_WEIGHT;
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
      }
    }
  } finally {
    unlisten?.();
  }

  onStatus(null);
  return { populated, skippedCached };
}
