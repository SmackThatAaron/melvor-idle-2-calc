import { getActiveBackgroundSimKey } from "./simScheduler";
import {
  canonicalSettings,
  GUIDE_MODEL,
  type PlannerRequest,
  type PlannerReport,
  type PlannerSettings,
} from "./planner";
import {
  buildProfileCatalogFingerprintInternal,
  createFingerprintPlan,
  sortedStrings,
  stableHash,
  type FingerprintProjectionOptions,
} from "./fingerprint";
import type {
  AfkSchedule,
  AfkScheduleReport,
  CatalogIndexDto,
  ChainRequest,
  ChainSimulationReport,
  ChainTarget,
  CombatLabReport,
  CombatLabRequest,
  MasteryRushReport,
  MasteryRushRequest,
  PlayerProfile,
  QuestProgressionReport,
  RankingRequest,
  SeedFinderReport,
  SeedFinderRequest,
  SkillRankingRow,
  SkillLoadout,
  ThievingSafetyAdvisory,
  UpgradeRoiReport,
  UpgradeRoiRequest,
} from "./types";

function isTauriDesktop(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

// Reports from earlier engines cannot be used as provisional results either.
const CACHE_VERSION = 53;
const STORAGE_PREFIX = `mi2.simCache.v${CACHE_VERSION}`;
const DISK_BUCKET_PREFIX = `v${CACHE_VERSION}_`;

// Room for Companion's per-skill results plus the global warm set for
// two active profiles. Keep a global bound for large native reports.
const MAX_RANKINGS_ENTRIES = 64;
const MAX_CHAIN_ENTRIES = 80;
const MAX_ROI_ENTRIES = 50;
const MAX_MASTERY_ENTRIES = 120;
const MAX_QUESTS_ENTRIES = 16;
const MAX_COMBAT_ENTRIES = 40;
const MAX_AFK_ENTRIES = 40;
const MAX_THIEVING_ENTRIES = 20;
const MAX_SEEDS_ENTRIES = 32;

export type CacheBucketName =
  | "rankings"
  | "chain"
  | "roi"
  | "mastery"
  | "quests"
  | "combat"
  | "afk"
  | "thieving"
  | "planner"
  | "seeds";

const ALL_BUCKETS: Array<[CacheBucketName, number]> = [
  ["rankings", MAX_RANKINGS_ENTRIES],
  ["chain", MAX_CHAIN_ENTRIES],
  ["roi", MAX_ROI_ENTRIES],
  ["mastery", MAX_MASTERY_ENTRIES],
  ["quests", MAX_QUESTS_ENTRIES],
  ["combat", MAX_COMBAT_ENTRIES],
  ["afk", MAX_AFK_ENTRIES],
  ["thieving", MAX_THIEVING_ENTRIES],
  ["seeds", MAX_SEEDS_ENTRIES],
  ["planner", 48],
];

const BUCKET_LIMITS: Record<CacheBucketName, number> = Object.fromEntries(
  ALL_BUCKETS,
) as Record<CacheBucketName, number>;

export interface CachedEntry<T> {
  key: string;
  /** Logical slot key independent of profile/catalog fingerprint: `<prefix>:<profileId>:<reqSig>` */
  slotKey: string;
  /** Profile+catalog fingerprint this entry was computed against */
  fingerprint: string;
  profileId: string;
  savedAtMs: number;
  value: T;
}

export interface CacheLookupResult<T> {
  entry: CachedEntry<T>;
  /** `true` when this entry came from a prior profile/catalog fingerprint and is awaiting fresh replacement. */
  isPrior: boolean;
}

const memoryBuckets: Record<CacheBucketName, Map<string, CachedEntry<unknown>>> = {
  rankings: new Map(),
  chain: new Map(),
  roi: new Map(),
  mastery: new Map(),
  quests: new Map(),
  combat: new Map(),
  afk: new Map(),
  thieving: new Map(),
  seeds: new Map(),
  planner: new Map(),
};

const hydratedBuckets = new Set<CacheBucketName>();
const cacheListeners = new Set<(bucket: CacheBucketName, key: string) => void>();
const entryJsonCache = new WeakMap<CachedEntry<unknown>, string>();

function serializeBucketEntries(entries: Iterable<CachedEntry<unknown>>): string {
  const parts: string[] = [];
  for (const entry of entries) {
    let json = entryJsonCache.get(entry);
    if (json === undefined) {
      json = JSON.stringify(entry);
      entryJsonCache.set(entry, json);
    }
    parts.push(json);
  }
  return `[${parts.join(",")}]`;
}

// Serialized per-bucket disk write queues so rapid cache updates never race or overlap.
const DISK_WRITE_DEBOUNCE_MS = 150;
// Group adjacent mastery/route updates but never slide a checkpoint forward
// indefinitely while new results keep arriving.
const BACKGROUND_CHECKPOINT_MS = 1500;
const diskWriteChains = new Map<CacheBucketName, Promise<void>>();
type DiskBucketPendingOp = "write" | "delete" | "delete_then_write";
// Coalesced pending disk ops: serialize lazily on flush so burst updates skip redundant JSON.stringify work.
const diskWritePending = new Map<CacheBucketName, DiskBucketPendingOp>();
const forceFlushBuckets = new Set<CacheBucketName>();
const diskWriteTimers = new Map<CacheBucketName, ReturnType<typeof setTimeout>>();
let diskWriteSuspendDepth = 0;
let lifecycleHooksInstalled = false;
let ipcModulePromise: Promise<typeof import("./ipc")> | null = null;
const dirtyDuringLoad = new Set<CacheBucketName>();
const deletedDuringLoad = new Set<string>();
let generation = 0;
let diskInitPromise: Promise<void> | null = null;
let diskHydrated = false;

function loadIpcModule(): Promise<typeof import("./ipc")> {
  if (!ipcModulePromise) {
    ipcModulePromise = import("./ipc").catch((err) => {
      ipcModulePromise = null;
      throw err;
    });
  }
  return ipcModulePromise;
}

export function subscribeSimCache(
  listener: (bucket: CacheBucketName, key: string) => void,
): () => void {
  cacheListeners.add(listener);
  return () => {
    cacheListeners.delete(listener);
  };
}

function notifySimCacheListeners(bucket: CacheBucketName, key: string) {
  for (const fn of [...cacheListeners]) {
    try {
      fn(bucket, key);
    } catch {
      // Ignore listener errors
    }
  }
}

function getStorage(): Storage | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    const ls = window.localStorage;
    if (typeof ls.getItem !== "function" || typeof ls.setItem !== "function") {
      return null;
    }
    return ls;
  } catch {
    return null;
  }
}

function parseCacheKeyParts(
  key: string,
): { prefix: string; fingerprint: string; reqSig: string } | null {
  const parts = key.split(":");
  if (parts.length !== 3) return null;
  return { prefix: parts[0], fingerprint: parts[1], reqSig: parts[2] };
}

export function buildSlotKeyFromCacheKey(key: string, profileId: string): string {
  const parts = parseCacheKeyParts(key);
  if (!parts) return `${key}:${profileId}`;
  return `${parts.prefix}:${profileId}:${parts.reqSig}`;
}

function extractFingerprintFromCacheKey(key: string): string {
  return parseCacheKeyParts(key)?.fingerprint ?? "";
}

/**
 * Computes a deterministic fingerprint over all gameplay-relevant character stats, unlocks,
 * discoveries, statistics, gear, consumables, bank stock, keep list, schedule, weather,
 * and synced game catalog version.
 *
 * Import metadata (name, timestamp, source path and source save version) is excluded so
 * re-importing an unchanged save or restarting the app never triggers spurious recomputation.
 */
export function buildProfileCatalogFingerprint(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  // Startup observes all counters. Only Mastery Rush reads individual task
  // progress, and only for its own skill. Ranks and bonuses still affect all sims.
  taskScope?: string | null,
  scheduleSensitive = true,
): string {
  return buildProfileCatalogFingerprintInternal(profile, catalog, CACHE_VERSION, {
    taskScope,
    scheduleSensitive,
  });
}

// Version only requests whose results include the AFK simulation.
const scheduleModel = { schedule_model: 6 };

function extractRoiTargetItem(target: UpgradeRoiRequest["target"]): string | undefined {
  return "Item" in target
    ? target.Item.item_id
    : "Passive" in target && "Ranching" in target.Passive
      ? target.Passive.Ranching.target_item_id ?? undefined
      : "SkillAction" in target && "Fishing" in target.SkillAction
        ? target.SkillAction.Fishing.priority_product_id ?? undefined
        : undefined;
}

function rankingsReqSig(req: RankingRequest): string {
  return stableHash({
    skill_id: req.skill_id ?? null,
    objective: req.objective ?? "TrueNetGpPerHr",
    schedule_aware: Boolean(req.schedule_aware),
    ...(req.schedule_aware || req.objective === "BestAfkSchedule" ? scheduleModel : {}),
    preview_locked: Boolean(req.preview_locked),
    use_bank_stock: Boolean(req.use_bank_stock),
    optimize_owned_gear: req.optimize_owned_gear !== false,
    include_craft_ups: req.include_craft_ups !== false,
  });
}

function roiReqSig(req: UpgradeRoiRequest): string {
  return stableHash({
    target: req.target,
    objective: req.objective ?? "TrueNetGpPerHr",
    use_bank_stock: req.use_bank_stock !== false,
    include_unaffordable: req.include_unaffordable !== false,
    max_results: req.max_results ?? 12,
    seed: req.seed ?? null,
  });
}

function masteryRushReqSig(req: MasteryRushRequest): string {
  return stableHash({
    skill_id: req.skill_id,
    mastery_model: 11,
    // Toggling schedules must not evict the last compatible estimate.
    // Bank and XP changes still replace the corresponding schedule's slot.
    schedule: req.profile.afk_schedule,
    offlineCap: req.profile.offline_cap_hours ?? null,
    target_rank_id: req.target_rank_id ?? null,
    use_bank_stock: req.use_bank_stock !== false,
    include_locked: Boolean(req.include_locked),
    min_thieving_success_chance:
      req.skill_id === "MelvorBase:Thieving"
        ? req.min_thieving_success_chance ?? 0
        : 0,
  });
}

function questProgressionReqSig(
  useBankStock: boolean,
  minThievingSuccessChance: number,
): string {
  return stableHash({
    use_bank_stock: useBankStock,
    min_thieving_success_chance: minThievingSuccessChance,
  });
}

function plannerReqSig(req: PlannerRequest, catalog: CatalogIndexDto): string {
  return stableHash({
    ...canonicalSettings(req),
    deep: req.deep,
    schema:
      "Guide" in req.goal
        ? GUIDE_MODEL
        : "Next" in req.goal
          ? 15
          : "Mastery" in req.goal
            ? 13
            : 11,
    warnings: catalog.unmodeled_schema_warnings,
    profileSchema: req.profile.schema_version,
  });
}

function plannerProjectionOpts(req: PlannerRequest): FingerprintProjectionOptions {
  if ("Next" in req.goal || "Guide" in req.goal) {
    return { projectOutputStock: false, taskScope: undefined };
  }
  return {
    projectOutputStock: true,
    target: "Item" in req.goal ? req.goal.Item.item_id : undefined,
    override: "Combat" in req.goal ? req.goal.Combat.loadout_override : undefined,
    // Any funded route can traverse another skill's guild gate or buy a
    // rank for a faster method. Include saved tasks and their live counters.
    mastery: null,
    taskScope: undefined,
  };
}

// Match RankingRequest::runner even when a passive optimizer reads the
// schedule directly. Do not project away either field for AFK comparisons.
export function continuousProfile(profile: PlayerProfile): PlayerProfile {
  return profile.afk_schedule === "Continuous" && profile.offline_cap_hours == null
    ? profile
    : { ...profile, afk_schedule: "Continuous", offline_cap_hours: null };
}

/** Run an upgrade comparison under the same loadout and schedule as its row. */
export function rankingRoiProfile(
  profile: PlayerProfile,
  row: SkillRankingRow | undefined,
  scheduleAware = false,
): PlayerProfile {
  const base = !scheduleAware
    ? continuousProfile(profile)
    : profile.afk_schedule !== "Continuous" ? profile : {
        ...profile,
        afk_schedule: { SingleWindow: { hours: 24, offline_cap_hours: profile.offline_cap_hours } },
      };
  if (!row?.recommended_loadout) return base;
  return withRoiLoadout(base, row.target, row.skill_id, row.recommended_loadout);
}

export function withRoiLoadout(
  profile: PlayerProfile, target: ChainTarget, skillId: string, loadout: SkillLoadout,
): PlayerProfile {
  const combat = "Combat" in target ? target.Combat : null;
  const skill = combat ? "MelvorBase:Combat" : skillId;
  const enemy = combat && ("Enemy" in combat ? combat.Enemy
    : "EnemyInArea" in combat ? combat.EnemyInArea.enemy_id : null);
  const prefs = profile.slayer_preferences;
  // An enemy-specific saved kit overrides the skill default in the native simulator.
  return {
    ...profile,
    skill_loadouts: { ...profile.skill_loadouts, [skill]: loadout },
    ...(enemy && prefs.enemy_loadouts[enemy] && {
      slayer_preferences: { ...prefs, enemy_loadouts: { ...prefs.enemy_loadouts, [enemy]: loadout } },
    }),
  };
}

export interface PrewarmKeyPlan {
  buildRankingsCacheKey(req: RankingRequest): string;
  buildMasteryRushCacheKey(req: MasteryRushRequest): string;
  buildQuestProgressionCacheKey(useBankStock?: boolean, minThievingSuccessChance?: number): string;
  buildPlannerCacheKey(req: PlannerRequest): string;
  buildRoiCacheKey(req: UpgradeRoiRequest): string;
}

/**
 * Creates a single-pass key builder scoped strictly to one synchronous prewarm planning phase.
 * Reuses pre-serialized static profile/catalog chunks and projection metadata across all jobs
 * without ever caching by reference across mutable profile snapshots.
 */
export function createPrewarmKeyPlan(
  profile: PlayerProfile,
  catalog: CatalogIndexDto,
): PrewarmKeyPlan {
  const fpPlan = createFingerprintPlan(profile, catalog, CACHE_VERSION);
  const continuous = continuousProfile(profile);
  let ratePlan = continuous === profile ? fpPlan : null;
  return {
    buildRankingsCacheKey(req: RankingRequest): string {
      const scheduled = Boolean(req.schedule_aware || req.objective === "BestAfkSchedule");
      const plan = scheduled ? fpPlan : (ratePlan ??= createFingerprintPlan(continuous, catalog, CACHE_VERSION));
      const pf = plan.fingerprint({
        projectOutputStock: true,
        taskScope: null,
        scheduleSensitive: scheduled,
      });
      return `rk:${pf}:${rankingsReqSig(req)}`;
    },
    buildMasteryRushCacheKey(req: MasteryRushRequest): string {
      const pf = fpPlan.fingerprint({
        projectOutputStock: true,
        target: null,
        override: null,
        mastery: req.skill_id,
        taskScope: req.skill_id,
      });
      return `mr:${pf}:${masteryRushReqSig(req)}`;
    },
    buildQuestProgressionCacheKey(useBankStock = true, minThievingSuccessChance = 0.85): string {
      const pf = fpPlan.fingerprint({
        projectOutputStock: false,
        taskScope: null,
      });
      return `qp:${pf}:${questProgressionReqSig(useBankStock, minThievingSuccessChance)}`;
    },
    buildPlannerCacheKey(req: PlannerRequest): string {
      const pf = fpPlan.fingerprint(plannerProjectionOpts(req));
      return `route:${pf}:${plannerReqSig(req, catalog)}`;
    },
    buildRoiCacheKey(req: UpgradeRoiRequest): string {
      const pf = fpPlan.fingerprint({
        projectOutputStock: true,
        target: extractRoiTargetItem(req.target),
        taskScope: null,
      });
      return `roi:${pf}:${roiReqSig(req)}`;
    },
  };
}

export function buildRankingsCacheKey(
  req: RankingRequest,
  catalog: CatalogIndexDto | null,
): string {
  const scheduled = Boolean(req.schedule_aware || req.objective === "BestAfkSchedule");
  const pf = buildProfileCatalogFingerprintInternal(scheduled ? req.profile : continuousProfile(req.profile), catalog, CACHE_VERSION, {
    projectOutputStock: true,
    taskScope: null,
    scheduleSensitive: scheduled,
  });
  return `rk:${pf}:${rankingsReqSig(req)}`;
}

export function buildChainCacheKey(
  req: ChainRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog, null);
  const reqSig = stableHash({
    target: req.target,
    mode: req.mode,
    ...(req.mode === "AfkSchedule" ? scheduleModel : {}),
    denominator: req.denominator,
    objective: req.objective,
    target_skill_id: req.target_skill_id ?? null,
    progression_mode: req.progression_mode ?? null,
    stage1_trials: req.stage1_trials ?? 150,
    stage2_trials: req.stage2_trials ?? 2000,
    steady_state_hours: req.steady_state_hours ?? 1,
    seed: req.seed ?? null,
    preview_locked: Boolean(req.preview_locked),
    use_bank_for_submaterials: Boolean(req.use_bank_for_submaterials),
    ...(req.no_bank_consumables ? { no_bank_consumables: true } : {}),
    ...(req.self_supply_quantity ? { self_supply_quantity: true } : {}),
    ...(req.fund_gp ? { fund_gp: true, funding_model: 3 } : {}),
    node_overrides: req.node_overrides ?? {},
    keep_byproducts: sortedStrings(req.keep_byproducts),
    afk_schedule: req.afk_schedule ?? null,
    time_weather: req.time_weather ?? null,
    displace_global_buffs: req.displace_global_buffs ?? null,
  });
  return `ch:${pf}:${reqSig}`;
}

export function buildRoiCacheKey(
  req: UpgradeRoiRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprintInternal(req.profile, catalog, CACHE_VERSION, {
    projectOutputStock: true,
    target: extractRoiTargetItem(req.target),
    taskScope: null,
  });
  return `roi:${pf}:${roiReqSig(req)}`;
}

export function buildMasteryRushCacheKey(
  req: MasteryRushRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprintInternal(req.profile, catalog, CACHE_VERSION, {
    projectOutputStock: true,
    target: null,
    override: null,
    mastery: req.skill_id,
    taskScope: req.skill_id,
  });
  return `mr:${pf}:${masteryRushReqSig(req)}`;
}

export function buildQuestProgressionCacheKey(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  useBankStock = true,
  minThievingSuccessChance = 0.85,
): string {
  const pf = buildProfileCatalogFingerprint(profile, catalog, null);
  return `qp:${pf}:${questProgressionReqSig(useBankStock, minThievingSuccessChance)}`;
}

export function buildSeedFinderCacheKey(
  req: SeedFinderRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog, null);
  const normalizedTargets = req.targets
    .filter((t) => t.quantity > 0)
    .sort((a, b) =>
      a.item_id < b.item_id ? -1 : a.item_id > b.item_id ? 1 : a.quantity - b.quantity,
    );
  const reqSig = stableHash({
    targets: normalizedTargets,
    use_bank_stock: req.use_bank_stock ?? true,
    allow_shop_purchases: Boolean(req.allow_shop_purchases),
    include_locked: Boolean(req.include_locked),
    min_thieving_success_chance: req.min_thieving_success_chance ?? 0,
  });
  return `sf:${pf}:${reqSig}`;
}

export function buildCombatLabCacheKey(
  req: CombatLabRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog, null);
  const reqSig = stableHash({
    target: req.target,
    loadout_override: req.loadout_override ?? null,
    food_budget_model: 3,
    duration_hours: req.duration_hours ?? 1,
    trials: req.trials ?? 250,
    seed: req.seed ?? null,
    progression_mode: req.progression_mode ?? "Dynamic",
    fighting_slayer_task: Boolean(req.fighting_slayer_task),
    slayer_master_id: req.slayer_master_id ?? null,
    time_weather: req.time_weather ?? null,
  });
  return `cl:${pf}:${reqSig}`;
}

export function buildAfkScheduleCacheKey(
  chainReq: ChainRequest,
  schedule: AfkSchedule,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(chainReq.profile, catalog, null);
  const reqSig = stableHash({
    ...scheduleModel,
    target: chainReq.target,
    mode: chainReq.mode,
    seed: chainReq.seed ?? null,
    stage1_trials: Math.min(24, Math.max(8, chainReq.stage1_trials ?? 150)),
    target_skill_id: chainReq.target_skill_id ?? null,
    time_weather: chainReq.time_weather ?? null,
    use_bank_for_submaterials: Boolean(chainReq.use_bank_for_submaterials),
    ...(chainReq.no_bank_consumables ? { no_bank_consumables: true } : {}),
    displace_global_buffs: chainReq.displace_global_buffs ?? null,
    steady_state_hours: chainReq.steady_state_hours ?? 1,
    denominator: chainReq.denominator,
    objective: chainReq.objective,
    preview_locked: Boolean(chainReq.preview_locked),
    progression_mode: chainReq.progression_mode ?? null,
    ...(chainReq.self_supply_quantity ? { self_supply_quantity: true } : {}),
    ...(chainReq.fund_gp ? { fund_gp: true } : {}),
    node_overrides: chainReq.node_overrides ?? {},
    keep_byproducts: sortedStrings(chainReq.keep_byproducts),
    schedule,
    offline_cap_hours: chainReq.profile.offline_cap_hours ?? null,
  });
  return `afk:${pf}:${reqSig}`;
}

export function buildThievingAdvisoriesCacheKey(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  minSuccessChance = 0,
): string {
  const pf = buildProfileCatalogFingerprint(profile, catalog, null);
  const reqSig = stableHash({
    min_success_chance: minSuccessChance,
  });
  return `th:${pf}:${reqSig}`;
}

function isPlainObj(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function isValidChainTarget(target: unknown): boolean {
  if (!isPlainObj(target)) return false;
  if ("Item" in target) {
    return isPlainObj(target.Item) && typeof target.Item.item_id === "string";
  }
  if ("Currency" in target) {
    return (
      isPlainObj(target.Currency) && typeof target.Currency.currency_id === "string"
    );
  }
  if ("Combat" in target) {
    const ct = target.Combat;
    if (!isPlainObj(ct)) return false;
    if ("Enemy" in ct) return typeof ct.Enemy === "string";
    if ("EnemyInArea" in ct) {
      return (
        isPlainObj(ct.EnemyInArea) &&
        typeof ct.EnemyInArea.enemy_id === "string" &&
        typeof ct.EnemyInArea.area_id === "string"
      );
    }
    if ("Dungeon" in ct) return typeof ct.Dungeon === "string";
    if ("SlayerMaster" in ct) return typeof ct.SlayerMaster === "string";
    return false;
  }
  if ("SkillAction" in target) {
    const sa = target.SkillAction;
    if (!isPlainObj(sa)) return false;
    for (const k of [
      "Woodcutting",
      "Mining",
      "Fishing",
      "Cooking",
      "Herblore",
      "Firemaking",
      "Thieving",
    ] as const) {
      if (k in sa) return isPlainObj(sa[k]) && typeof sa[k].recipe_id === "string";
    }
    if ("Artisan" in sa) {
      return (
        isPlainObj(sa.Artisan) &&
        typeof sa.Artisan.skill_id === "string" &&
        typeof sa.Artisan.recipe_id === "string"
      );
    }
    if ("Hunting" in sa) {
      return isPlainObj(sa.Hunting) && typeof sa.Hunting.animal_id === "string";
    }
    if ("Agility" in sa) {
      return (
        isPlainObj(sa.Agility) &&
        typeof sa.Agility.course_id === "string" &&
        typeof sa.Agility.path_id === "string"
      );
    }
    if ("Astrology" in sa) {
      return (
        isPlainObj(sa.Astrology) &&
        typeof sa.Astrology.constellation_id === "string"
      );
    }
    return false;
  }
  if ("Passive" in target) {
    const pa = target.Passive;
    if (!isPlainObj(pa)) return false;
    if ("Farming" in pa) {
      return isPlainObj(pa.Farming) && typeof pa.Farming.recipe_id === "string";
    }
    if ("GrainMill" in pa) {
      return isPlainObj(pa.GrainMill) && typeof pa.GrainMill.recipe_id === "string";
    }
    if ("Ranching" in pa) {
      return isPlainObj(pa.Ranching) && typeof pa.Ranching.animal_id === "string";
    }
    return false;
  }
  return false;
}

function isValidBucketValue(bucket: CacheBucketName, value: unknown): boolean {
  switch (bucket) {
    case "rankings":
      return (
        Array.isArray(value) &&
        value.every(
          (r) =>
            isPlainObj(r) &&
            isValidChainTarget(r.target) &&
            typeof r.skill_id === "string" &&
            typeof r.target_id === "string" &&
            typeof r.display_name === "string" &&
            (r.requirement_status === "Unlocked" ||
              (isPlainObj(r.requirement_status) && Array.isArray(r.requirement_status.Locked))),
        )
      );
    case "chain":
      return (
        isPlainObj(value) &&
        isPlainObj(value.root) &&
        Array.isArray(value.root.children) &&
        isPlainObj(value.xp_by_skill) &&
        isPlainObj(value.xp_per_hr_by_skill) &&
        isPlainObj(value.time_hours_dist) &&
        isPlainObj(value.net_gp_per_hr_dist) &&
        Array.isArray(value.warnings)
      );
    case "roi":
      return isPlainObj(value) && Array.isArray(value.entries);
    case "mastery":
      return (
        isPlainObj(value) &&
        Array.isArray(value.recommended_steps) &&
        Array.isArray(value.all_tasks)
      );
    case "quests":
      return isPlainObj(value) && Array.isArray(value.quests);
    case "combat":
      return (
        isPlainObj(value) &&
        isPlainObj(value.xp_per_hr) &&
        typeof value.total_xp_per_hr === "number" &&
        Number.isFinite(value.total_xp_per_hr) &&
        typeof value.kills_per_hr === "number" &&
        Number.isFinite(value.kills_per_hr) &&
        isPlainObj(value.kills_per_hr_dist) &&
        isPlainObj(value.final_stats) &&
        isPlainObj(value.final_stats.auto_eat_threshold) &&
        isPlainObj(value.final_stats.auto_eat_limit) &&
        isPlainObj(value.final_stats.auto_eat_efficiency)
      );
    case "afk":
      return (
        isPlainObj(value) &&
        Array.isArray(value.blocks) &&
        value.blocks.every((b) => isPlainObj(b) && Array.isArray(b.stock_requirements)) &&
        Array.isArray(value.p90_shortfall_warnings)
      );
    case "thieving":
      return isPlainObj(value);
    case "seeds":
      return (
        isPlainObj(value) &&
        Array.isArray(value.steps) &&
        Array.isArray(value.seed_summaries)
      );
    case "planner":
      return (
        isPlainObj(value) &&
        isPlainObj(value.report) &&
        Array.isArray(value.report.rejected) &&
        Array.isArray(value.report.warnings) &&
        Array.isArray(value.report.combat) &&
        Array.isArray(value.report.alternatives) &&
        (value.report.guide == null ||
          (isPlainObj(value.report.guide) &&
            isPlainObj(value.report.guide.targets) &&
            isPlainObj(value.report.guide.already_complete))) &&
        isPlainObj(value.balances)
      );
  }
}

function trimBucketMap(bucket: CacheBucketName, maxEntries: number): void {
  const map = memoryBuckets[bucket];
  while (map.size > maxEntries) {
    const oldestKey = map.keys().next().value;
    if (oldestKey === undefined) break;
    map.delete(oldestKey);
  }
}

/**
 * Merges persisted JSON entries into `memoryBuckets[bucket]` while keeping current-session
 * writes at the most-recent end and enforcing `BUCKET_LIMITS[bucket]`.
 * Returns `false` when non-empty raw data could not be parsed as a valid array (corrupt/unreadable).
 */
function hydrateEntriesIntoMap(
  bucket: CacheBucketName,
  raw: string | null,
): boolean {
  if (!raw) return true;
  try {
    const parsed = JSON.parse(raw) as Array<Partial<CachedEntry<unknown>>>;
    if (!Array.isArray(parsed)) return false;
    const map = memoryBuckets[bucket];
    // These results were written in the current session. Preserve their
    // order at the recent end of the LRU after older disk entries merge.
    const recent = [...map.values()];
    const recentSlots = new Set(recent.map((entry) => entry.slotKey));
    for (const item of parsed) {
      if (
        item &&
        typeof item.key === "string" &&
        typeof item.profileId === "string" &&
        typeof item.savedAtMs === "number" &&
        "value" in item &&
        isValidBucketValue(bucket, item.value)
      ) {
        if (deletedDuringLoad.has(item.profileId)) {
          dirtyDuringLoad.add(bucket);
          continue;
        }
        const slotKey = buildSlotKeyFromCacheKey(item.key, item.profileId);
        if (recentSlots.has(slotKey)) continue;
        map.set(item.key, {
          key: item.key,
          slotKey,
          fingerprint: extractFingerprintFromCacheKey(item.key),
          profileId: item.profileId,
          savedAtMs: item.savedAtMs,
          value: item.value,
        });
      }
    }
    for (const entry of recent) {
      map.delete(entry.key);
      map.set(entry.key, entry);
    }
    trimBucketMap(bucket, BUCKET_LIMITS[bucket]);
    return true;
  } catch {
    // Ignore corrupted storage entries cleanly, but report unreadable state to callers.
    return false;
  }
}

function hydrateBucketSync(bucket: CacheBucketName) {
  if (hydratedBuckets.has(bucket)) return;
  hydratedBuckets.add(bucket);
  if (isTauriDesktop()) {
    // In Tauri desktop runtime, disk cache is hydrated asynchronously via initSimCachePersistence().
    return;
  }
  const storage = getStorage();
  if (!storage) return;
  try {
    const raw = storage.getItem(`${STORAGE_PREFIX}.${bucket}`);
    hydrateEntriesIntoMap(bucket, raw);
  } catch {
    // Ignore storage read errors.
  }
}

/**
 * Hydrates all persistent simulation cache buckets from the native Rust disk cache
 * (`<cache_dir>/sim_cache/`) on desktop startup so large precomputed caches never hit
 * WebView's ~5MB `localStorage` quota and survive restarts with zero recomputation.
 *
 * Safe to call multiple times (idempotent) and a fast no-op in non-Tauri browser/test runtimes.
 */
export function initSimCachePersistence(): Promise<void> {
  if (diskHydrated) return Promise.resolve();
  if (!isTauriDesktop()) {
    for (const [bucket] of ALL_BUCKETS) {
      hydrateBucketSync(bucket);
    }
    diskHydrated = true;
    return Promise.resolve();
  }
  if (diskInitPromise) return diskInitPromise;

  const currentGeneration = generation;
  const unreadableBuckets = new Set<CacheBucketName>();
  diskInitPromise = loadIpcModule()
    .then(({ loadSimCacheBucket }) =>
      Promise.all(
        ALL_BUCKETS.map(async ([bucket]) => {
          if (generation !== currentGeneration) return;
          hydratedBuckets.add(bucket);
          try {
            const raw = await loadSimCacheBucket(`${DISK_BUCKET_PREFIX}${bucket}`);
            if (generation === currentGeneration && !hydrateEntriesIntoMap(bucket, raw)) {
              unreadableBuckets.add(bucket);
            }
          } catch {
            // Track unreadable buckets so stale disk state can be rewritten if a profile was deleted during load.
            if (generation === currentGeneration) unreadableBuckets.add(bucket);
          }
        }),
      ),
    )
    .catch(() => { /* Keep the in-memory cache when native IPC is unavailable. */ })
    .then(() => {
      if (generation !== currentGeneration) return;
      if (deletedDuringLoad.size > 0) {
        for (const bucket of unreadableBuckets) {
          dirtyDuringLoad.add(bucket);
        }
      }
      diskHydrated = true;
      diskInitPromise = null;
      deletedDuringLoad.clear();
      for (const [bucket, limit] of ALL_BUCKETS) {
        if (dirtyDuringLoad.delete(bucket)) {
          persistBucket(bucket, limit);
        } else {
          trimBucketMap(bucket, limit);
        }
      }
    });

  return diskInitPromise;
}

function cancelDiskWriteTimer(bucket: CacheBucketName) {
  const timer = diskWriteTimers.get(bucket);
  if (timer !== undefined) {
    clearTimeout(timer);
    diskWriteTimers.delete(bucket);
  }
}

function flushPendingDiskBucketsNow(force = false) {
  for (const [bucket] of [...diskWritePending]) {
    startDiskBucketFlush(bucket, force);
  }
}

function ensureLifecycleFlushHooks() {
  if (lifecycleHooksInstalled) return;
  lifecycleHooksInstalled = true;
  if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState === "hidden") {
        flushPendingDiskBucketsNow(true);
      }
    });
  }
  if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
    window.addEventListener("pagehide", () => {
      flushPendingDiskBucketsNow(true);
    });
  }
}

function startDiskBucketFlush(bucket: CacheBucketName, force = false) {
  cancelDiskWriteTimer(bucket);
  if (force) {
    forceFlushBuckets.add(bucket);
  }
  if (!diskWritePending.has(bucket) || diskWriteChains.has(bucket)) {
    return;
  }
  const flush = async () => {
    try {
      const { saveSimCacheBucket, deleteSimCacheBucket } = await loadIpcModule();
      while (diskWritePending.has(bucket)) {
        const nextOp = diskWritePending.get(bucket);
        if (nextOp === "delete" || nextOp === "delete_then_write") {
          if (nextOp === "delete_then_write") {
            diskWritePending.set(bucket, "write");
          } else {
            diskWritePending.delete(bucket);
            forceFlushBuckets.delete(bucket);
          }
          try {
            await deleteSimCacheBucket(`${DISK_BUCKET_PREFIX}${bucket}`);
          } catch {
            // Non-fatal disk persistence or serialization error; in-memory cache remains intact.
          }
          continue;
        }
        if (nextOp === "write" && diskWriteSuspendDepth > 0 && !forceFlushBuckets.has(bucket)) {
          break;
        }
        diskWritePending.delete(bucket);
        forceFlushBuckets.delete(bucket);
        try {
          if (nextOp === "write") {
            const payload = serializeBucketEntries(memoryBuckets[bucket].values());
            await saveSimCacheBucket(`${DISK_BUCKET_PREFIX}${bucket}`, payload);
          }
        } catch {
          // Non-fatal disk persistence or serialization error; in-memory cache remains intact.
        }
      }
    } catch {
      // A failed import should not queue itself again indefinitely.
      diskWritePending.delete(bucket);
      forceFlushBuckets.delete(bucket);
    } finally {
      diskWriteChains.delete(bucket);
      const next = diskWritePending.get(bucket);
      if (next === "delete" || next === "delete_then_write") {
        startDiskBucketFlush(bucket);
      } else if (next === "write" && forceFlushBuckets.has(bucket)) {
        startDiskBucketFlush(bucket, true);
      } else if (next === "write" && diskWriteSuspendDepth === 0) {
        scheduleDiskBucketWrite(bucket, next);
      } else {
        forceFlushBuckets.delete(bucket);
      }
    }
  };
  diskWriteChains.set(bucket, flush());
}

/**
 * Reference-counted batching for multi-step background writers (e.g. prewarm).
 * While suspended, `"write"` ops remain coalesced in memory until the outermost
 * `flushDiskCacheWrites()` call (or page hide / visibility hidden). Explicit `"delete"`
 * ops always flush immediately.
 */
export function suspendDiskCacheWrites(): void {
  ensureLifecycleFlushHooks();
  diskWriteSuspendDepth += 1;
}

/** Releases one `suspendDiskCacheWrites()` hold and flushes coalesced writes when depth hits 0. */
export function flushDiskCacheWrites(): void {
  if (diskWriteSuspendDepth > 0) {
    diskWriteSuspendDepth -= 1;
  }
  if (diskWriteSuspendDepth === 0) {
    flushPendingDiskBucketsNow();
  }
}

/**
 * Forces all debounced or suspended desktop disk cache writes to flush immediately
 * and resolves once every in-flight bucket write/delete finishes (used before OTA relaunch).
 */
export async function flushSimCacheDiskWrites(): Promise<void> {
  if (!isTauriDesktop()) return;
  for (let pass = 0; pass < 8; pass += 1) {
    flushPendingDiskBucketsNow(true);
    const active = [...diskWriteChains.values()];
    if (active.length === 0) break;
    await Promise.allSettled(active);
    if (diskWritePending.size === 0 && diskWriteChains.size === 0) break;
  }
}

function scheduleDiskBucketWrite(bucket: CacheBucketName, op: "write" | "delete") {
  ensureLifecycleFlushHooks();
  if (op === "delete") {
    diskWritePending.set(bucket, "delete");
    startDiskBucketFlush(bucket);
    return;
  }
  const prev = diskWritePending.get(bucket);
  if (prev === "delete" || prev === "delete_then_write") {
    diskWritePending.set(bucket, "delete_then_write");
    if (!diskWriteChains.has(bucket)) {
      startDiskBucketFlush(bucket);
    }
    return;
  }
  diskWritePending.set(bucket, "write");
  if (diskWriteChains.has(bucket) || diskWriteSuspendDepth > 0) {
    return;
  }
  const background = getActiveBackgroundSimKey() !== null;
  if (background && diskWriteTimers.has(bucket)) return;
  cancelDiskWriteTimer(bucket);
  const timer = setTimeout(() => {
    diskWriteTimers.delete(bucket);
    startDiskBucketFlush(bucket);
  }, background ? BACKGROUND_CHECKPOINT_MS : DISK_WRITE_DEBOUNCE_MS);
  diskWriteTimers.set(bucket, timer);
}

function persistBucket(bucket: CacheBucketName, maxEntries: number) {
  trimBucketMap(bucket, maxEntries);
  const map = memoryBuckets[bucket];

  if (isTauriDesktop() && !diskHydrated) {
    // Never serialize an incomplete bucket over entries still in flight.
    dirtyDuringLoad.add(bucket);
    void initSimCachePersistence();
    return;
  }
  if (isTauriDesktop()) {
    scheduleDiskBucketWrite(bucket, "write");
    return;
  }

  const storage = getStorage();
  if (!storage) return;

  const entries = Array.from(map.values());
  // Fallback for browser preview / tests: drop oldest entries on QuotaExceededError.
  let sliceStart = 0;
  while (sliceStart <= entries.length) {
    try {
      storage.setItem(`${STORAGE_PREFIX}.${bucket}`, serializeBucketEntries(entries.slice(sliceStart)));
      return;
    } catch {
      if (sliceStart >= entries.length) return;
      sliceStart = Math.min(
        entries.length,
        sliceStart + Math.max(1, Math.ceil((entries.length - sliceStart) / 2)),
      );
    }
  }
}

function getFromBucket<T>(bucket: CacheBucketName, key: string): CachedEntry<T> | null {
  hydrateBucketSync(bucket);
  const map = memoryBuckets[bucket];
  const hit = map.get(key) as CachedEntry<T> | undefined;
  if (!hit) return null;
  // Refresh LRU recency
  map.delete(key);
  map.set(key, hit);
  return hit;
}

function getPriorFromBucket<T>(
  bucket: CacheBucketName,
  key: string,
  profileId: string,
): CachedEntry<T> | null {
  hydrateBucketSync(bucket);
  const slotKey = buildSlotKeyFromCacheKey(key, profileId);
  const compatible = extractFingerprintFromCacheKey(key).split(".")[1];
  const map = memoryBuckets[bucket];
  let best: CachedEntry<T> | null = null;
  for (const entry of map.values()) {
    if (entry.profileId === profileId && entry.slotKey === slotKey) {
      if (!compatible || entry.fingerprint.split(".")[1] !== compatible) continue;
      if (!best || entry.savedAtMs >= best.savedAtMs) {
        best = entry as CachedEntry<T>;
      }
    }
  }
  return best;
}

function getOrPriorFromBucket<T>(
  bucket: CacheBucketName,
  key: string,
  profileId: string,
): CacheLookupResult<T> | null {
  const exact = getFromBucket<T>(bucket, key);
  if (exact?.profileId === profileId) {
    return { entry: exact, isPrior: false };
  }
  const prior = getPriorFromBucket<T>(bucket, key, profileId);
  if (prior) {
    return { entry: prior, isPrior: true };
  }
  return null;
}

/**
 * Stores a freshly computed simulation entry and atomically replaces any older entry for the
 * same logical slot (`slotKey`), so prior cached items remain available right up until the
 * new computation completes and replaces them.
 */
function setInBucket<T>(
  bucket: CacheBucketName,
  key: string,
  profileId: string,
  value: T,
  maxEntries: number,
): CachedEntry<T> {
  hydrateBucketSync(bucket);
  const slotKey = buildSlotKeyFromCacheKey(key, profileId);
  const fingerprint = extractFingerprintFromCacheKey(key);
  const entry: CachedEntry<T> = {
    key,
    slotKey,
    fingerprint,
    profileId,
    savedAtMs: Date.now(),
    value,
  };
  const map = memoryBuckets[bucket];
  // Atomically replace any older-fingerprint entry for the exact same logical slot.
  for (const [existingKey, existingEntry] of map.entries()) {
    if (existingKey === key || existingEntry.slotKey === slotKey) {
      map.delete(existingKey);
    }
  }
  map.set(key, entry);
  persistBucket(bucket, maxEntries);
  notifySimCacheListeners(bucket, key);
  return entry;
}

// ==================== Rankings Cache ====================

export function getCachedRankings(key: string): CachedEntry<SkillRankingRow[]> | null {
  return getFromBucket<SkillRankingRow[]>("rankings", key);
}

export function getCachedOrPriorRankings(
  key: string,
  profileId: string,
): CacheLookupResult<SkillRankingRow[]> | null {
  return getOrPriorFromBucket<SkillRankingRow[]>("rankings", key, profileId);
}

export function setCachedRankings(
  key: string,
  profileId: string,
  rows: SkillRankingRow[],
): CachedEntry<SkillRankingRow[]> {
  return setInBucket("rankings", key, profileId, rows, MAX_RANKINGS_ENTRIES);
}

// ==================== Chain Simulation Cache ====================

export function getCachedChainReport(key: string): CachedEntry<ChainSimulationReport> | null {
  return getFromBucket<ChainSimulationReport>("chain", key);
}

export function getCachedOrPriorChainReport(
  key: string,
  profileId: string,
): CacheLookupResult<ChainSimulationReport> | null {
  return getOrPriorFromBucket<ChainSimulationReport>("chain", key, profileId);
}

export function setCachedChainReport(
  key: string,
  profileId: string,
  report: ChainSimulationReport,
): CachedEntry<ChainSimulationReport> {
  return setInBucket("chain", key, profileId, report, MAX_CHAIN_ENTRIES);
}

// ==================== Upgrade ROI Cache ====================

export function getCachedUpgradeRoi(key: string): CachedEntry<UpgradeRoiReport> | null {
  return getFromBucket<UpgradeRoiReport>("roi", key);
}

export function getCachedOrPriorUpgradeRoi(
  key: string,
  profileId: string,
): CacheLookupResult<UpgradeRoiReport> | null {
  return getOrPriorFromBucket<UpgradeRoiReport>("roi", key, profileId);
}

export function setCachedUpgradeRoi(
  key: string,
  profileId: string,
  report: UpgradeRoiReport,
): CachedEntry<UpgradeRoiReport> {
  return setInBucket("roi", key, profileId, report, MAX_ROI_ENTRIES);
}

// ==================== Mastery Rush Cache ====================

export function getCachedMasteryRush(key: string): CachedEntry<MasteryRushReport> | null {
  return getFromBucket<MasteryRushReport>("mastery", key);
}

export function getCachedOrPriorMasteryRush(
  key: string,
  profileId: string,
): CacheLookupResult<MasteryRushReport> | null {
  return getOrPriorFromBucket<MasteryRushReport>("mastery", key, profileId);
}

export function setCachedMasteryRush(
  key: string,
  profileId: string,
  report: MasteryRushReport,
): CachedEntry<MasteryRushReport> {
  return setInBucket("mastery", key, profileId, report, MAX_MASTERY_ENTRIES);
}

// ==================== Quest Progression Cache ====================

export function getCachedQuestProgression(
  key: string,
): CachedEntry<QuestProgressionReport> | null {
  return getFromBucket<QuestProgressionReport>("quests", key);
}

export function getCachedOrPriorQuestProgression(
  key: string,
  profileId: string,
): CacheLookupResult<QuestProgressionReport> | null {
  return getOrPriorFromBucket<QuestProgressionReport>("quests", key, profileId);
}

export function setCachedQuestProgression(
  key: string,
  profileId: string,
  report: QuestProgressionReport,
): CachedEntry<QuestProgressionReport> {
  return setInBucket("quests", key, profileId, report, MAX_QUESTS_ENTRIES);
}

// ==================== Combat Lab Cache ====================

export function getCachedCombatLab(key: string): CachedEntry<CombatLabReport> | null {
  return getFromBucket<CombatLabReport>("combat", key);
}

export function getCachedOrPriorCombatLab(
  key: string,
  profileId: string,
): CacheLookupResult<CombatLabReport> | null {
  return getOrPriorFromBucket<CombatLabReport>("combat", key, profileId);
}

export function setCachedCombatLab(
  key: string,
  profileId: string,
  report: CombatLabReport,
): CachedEntry<CombatLabReport> {
  return setInBucket("combat", key, profileId, report, MAX_COMBAT_ENTRIES);
}

// ==================== AFK Schedule Cache ====================

export function getCachedAfkSchedule(key: string): CachedEntry<AfkScheduleReport> | null {
  return getFromBucket<AfkScheduleReport>("afk", key);
}

export function getCachedOrPriorAfkSchedule(
  key: string,
  profileId: string,
): CacheLookupResult<AfkScheduleReport> | null {
  return getOrPriorFromBucket<AfkScheduleReport>("afk", key, profileId);
}

export function setCachedAfkSchedule(
  key: string,
  profileId: string,
  report: AfkScheduleReport,
): CachedEntry<AfkScheduleReport> {
  return setInBucket("afk", key, profileId, report, MAX_AFK_ENTRIES);
}

// ==================== Thieving Advisories Cache ====================

export function getCachedThievingAdvisories(
  key: string,
): CachedEntry<Record<string, ThievingSafetyAdvisory>> | null {
  return getFromBucket<Record<string, ThievingSafetyAdvisory>>("thieving", key);
}

export function getCachedOrPriorThievingAdvisories(
  key: string,
  profileId: string,
): CacheLookupResult<Record<string, ThievingSafetyAdvisory>> | null {
  return getOrPriorFromBucket<Record<string, ThievingSafetyAdvisory>>("thieving", key, profileId);
}

export function setCachedThievingAdvisories(
  key: string,
  profileId: string,
  advisories: Record<string, ThievingSafetyAdvisory>,
): CachedEntry<Record<string, ThievingSafetyAdvisory>> {
  return setInBucket("thieving", key, profileId, advisories, MAX_THIEVING_ENTRIES);
}

// ==================== Seed Finder Cache ====================

export function getCachedSeedFinder(key: string): CachedEntry<SeedFinderReport> | null {
  return getFromBucket<SeedFinderReport>("seeds", key);
}

export function getCachedOrPriorSeedFinder(
  key: string,
  profileId: string,
): CacheLookupResult<SeedFinderReport> | null {
  return getOrPriorFromBucket<SeedFinderReport>("seeds", key, profileId);
}

export function setCachedSeedFinder(
  key: string,
  profileId: string,
  report: SeedFinderReport,
): CachedEntry<SeedFinderReport> {
  return setInBucket("seeds", key, profileId, report, MAX_SEEDS_ENTRIES);
}

// ==================== Invalidation & Maintenance ====================

/** Removes all cached results associated with `profileId` (e.g. when permanently deleting a profile). */
export function invalidateSimCacheForProfile(profileId: string): void {
  if (isTauriDesktop() && !diskHydrated) {
    deletedDuringLoad.add(profileId);
    void initSimCachePersistence();
  }
  if (isTauriDesktop()) {
    void loadIpcModule()
      .then((m) => m.clearNativeSimCacheForProfile?.(profileId))
      .catch(() => {});
  }
  for (const [bucket, maxEntries] of ALL_BUCKETS) {
    hydrateBucketSync(bucket);
    const map = memoryBuckets[bucket];
    let removed = false;
    for (const [k, entry] of map.entries()) {
      if (entry.profileId === profileId) {
        map.delete(k);
        removed = true;
      }
    }
    if (removed) {
      persistBucket(bucket, maxEntries);
    }
  }
}

/** Clears every cached simulation result across memory, localStorage, and disk cache. */
export function clearSimCache(): void {
  const storage = getStorage();
  generation += 1;
  dirtyDuringLoad.clear();
  deletedDuringLoad.clear();
  // A clear leaves a known empty native cache. Do not re-read the old
  // entries while the asynchronous deletes are still queued.
  diskHydrated = isTauriDesktop();
  diskInitPromise = null;
  for (const [bucket] of ALL_BUCKETS) {
    memoryBuckets[bucket].clear();
    hydratedBuckets.delete(bucket);
    cancelDiskWriteTimer(bucket);
    diskWritePending.delete(bucket);
    forceFlushBuckets.delete(bucket);
    try {
      storage?.removeItem(`${STORAGE_PREFIX}.${bucket}`);
    } catch {
      // Ignore storage errors cleanly.
    }
    if (isTauriDesktop()) scheduleDiskBucketWrite(bucket, "delete");
  }
  if (isTauriDesktop()) {
    void loadIpcModule()
      .then((m) => m.clearNativeSimCache?.())
      .catch(() => {});
  }
}

export function formatCacheAge(savedAtMs: number): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - savedAtMs) / 1000));
  if (diffSec < 60) return "just now";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  const diffDay = Math.floor(diffHr / 24);
  return `${diffDay}d ago`;
}

// A bounded set of requests per profile. Preserve both the quick checkpoint
// and the independently replayed deep result. Only the active revision writes.
interface StoredRoute {
  report: PlannerReport;
  // Guard balances shown on a timeline even if that item has no consumers.
  balances: Record<string, number>;
}
export function buildPlannerCacheKey(
  req: PlannerRequest,
  catalog: CatalogIndexDto,
) {
  const fp = buildProfileCatalogFingerprintInternal(
    req.profile,
    catalog,
    CACHE_VERSION,
    plannerProjectionOpts(req),
  );
  return `route:${fp}:${plannerReqSig(req, catalog)}`;
}

export function buildPlannerCacheKeyPair(
  settings: PlannerSettings,
  profile: PlayerProfile,
  catalog: CatalogIndexDto,
): { quickKey: string; deepKey: string } {
  const quick: PlannerRequest = { ...settings, profile, deep: false };
  const deep: PlannerRequest = { ...settings, profile, deep: true };
  const fp = buildProfileCatalogFingerprintInternal(
    profile,
    catalog,
    CACHE_VERSION,
    plannerProjectionOpts(quick),
  );
  return {
    quickKey: `route:${fp}:${plannerReqSig(quick, catalog)}`,
    deepKey: `route:${fp}:${plannerReqSig(deep, catalog)}`,
  };
}

export function lookupPlanner(
  key: string,
  profile: PlayerProfile,
): { report: PlannerReport; stale: boolean } | null {
  const hit = getOrPriorFromBucket<StoredRoute>("planner", key, profile.id);
  if (!hit) return null;
  const val = hit.entry.value;
  if (
    !val ||
    typeof val !== "object" ||
    !val.report ||
    typeof val.report !== "object" ||
    !val.balances ||
    typeof val.balances !== "object"
  ) {
    return null;
  }
  const { report, balances } = val;
  const stale =
    hit.isPrior ||
    Object.entries(balances).some(
      ([id, n]) => (profile.owned_pool.bank_quantities[id] ?? 0) !== n,
    );
  return { report, stale };
}
export function storePlanner(
  key: string,
  profile: PlayerProfile,
  report: PlannerReport,
) {
  const balances: Record<string, number> = {};
  for (const plan of [report.fastest, report.fewer_switches]) {
    for (const step of plan?.steps ?? []) {
      for (const id of Object.keys(step.leftovers))
        balances[id] = profile.owned_pool.bank_quantities[id] ?? 0;
    }
  }
  hydrateBucketSync("planner");
  const bucket = memoryBuckets.planner;
  const slotKey = buildSlotKeyFromCacheKey(key, profile.id);
  const otherPrior = [...bucket.values()].filter(
    (v) => v.profileId === profile.id && v.key !== key && v.slotKey !== slotKey,
  );
  if (otherPrior.length >= 12) {
    otherPrior.sort((a, b) => a.savedAtMs - b.savedAtMs);
    let idx = 0;
    while (otherPrior.length - idx >= 12) {
      bucket.delete(otherPrior[idx].key);
      idx += 1;
    }
  }
  return setInBucket<StoredRoute>(
    "planner",
    key,
    profile.id,
    { report, balances },
    48,
  );
}
