import { prewarmSkillRankings, prewarmUpgradeRoi } from "./ipc";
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
    label: "Money Guide (No Bank · Craft-Ups)",
    skill_id: null,
    objective: "TrueNetGpPerHr",
    use_bank_stock: false,
  },
];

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
 * so Combat Leveling, Combat Money, Use-Bank & No-Bank Money Guides (including all craft-up chains
 * and stopping points), and Upgrades ROI for the top methods are immediately ready when the player
 * visits any view. Already-cached steps are skipped in 0ms unless `forceRefresh` is true.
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

  const totalSteps = builtRankingSpecs.length + 1; // 4 ranking buckets + top Upgrades ROI step
  let completedSteps = 0;
  let populated = 0;
  let skippedCached = 0;
  let topBankTarget: ChainTarget | null = null;
  let topNoBankTarget: ChainTarget | null = null;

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

    onStatus({
      running: true,
      completedSteps,
      totalSteps,
      currentLabel: item.spec.label,
    });

    try {
      const rows = await prewarmSkillRankings(item.req);
      if (isCancelled()) {
        onStatus(null);
        return { populated, skippedCached };
      }
      // Gracefully exit in non-Tauri / mock test environments where prewarm command returns null
      if (!Array.isArray(rows)) {
        onStatus(null);
        return { populated, skippedCached };
      }
      setCachedRankings(item.cacheKey, profile.id, rows);
      populated += 1;
      completedSteps += 1;
      if (item.spec.skill_id === null && item.spec.use_bank_stock) {
        topBankTarget = pickTopRow(rows)?.target ?? null;
      } else if (item.spec.skill_id === null && !item.spec.use_bank_stock) {
        topNoBankTarget = pickTopRow(rows)?.target ?? null;
      }
    } catch {
      // Stop silently on cancellation or unavailable backend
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
      onStatus({
        running: true,
        completedSteps,
        totalSteps,
        currentLabel: "Upgrades ROI (Top Methods)",
      });
      for (const rt of roiTargets) {
        if (isCancelled()) break;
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

  onStatus(null);
  return { populated, skippedCached };
}
