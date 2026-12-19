import type {
  CatalogIndexDto,
  ChainRequest,
  ChainSimulationReport,
  MasteryRushReport,
  MasteryRushRequest,
  PlayerProfile,
  QuestProgressionReport,
  RankingRequest,
  SkillRankingRow,
  UpgradeRoiReport,
  UpgradeRoiRequest,
} from "./types";

const CACHE_VERSION = 9;
const STORAGE_PREFIX = `mi2.simCache.v${CACHE_VERSION}`;

const MAX_RANKINGS_ENTRIES = 20;
const MAX_CHAIN_ENTRIES = 60;
const MAX_ROI_ENTRIES = 40;
const MAX_MASTERY_ENTRIES = 80;
const MAX_QUESTS_ENTRIES = 12;

export interface CachedEntry<T> {
  key: string;
  profileId: string;
  savedAtMs: number;
  value: T;
}

type CacheBucketName = "rankings" | "chain" | "roi" | "mastery" | "quests";

const memoryBuckets: Record<CacheBucketName, Map<string, CachedEntry<unknown>>> = {
  rankings: new Map(),
  chain: new Map(),
  roi: new Map(),
  mastery: new Map(),
  quests: new Map(),
};

const hydratedBuckets = new Set<CacheBucketName>();
const cacheListeners = new Set<(bucket: CacheBucketName, key: string) => void>();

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
    // Probe availability (jsdom / Node warnings or private mode)
    const ls = window.localStorage;
    if (typeof ls.getItem !== "function" || typeof ls.setItem !== "function") {
      return null;
    }
    return ls;
  } catch {
    return null;
  }
}

function stableStringify(value: unknown): string {
  if (value === null || value === undefined) return "null";
  if (typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) {
    return `[${value.map((v) => stableStringify(v)).join(",")}]`;
  }
  const obj = value as Record<string, unknown>;
  const keys = Object.keys(obj)
    .filter((k) => obj[k] !== undefined)
    .sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${stableStringify(obj[k])}`).join(",")}}`;
}

/** Deterministic 64-bit dual FNV-1a hash encoded in base36 for compact cache keys. */
function fastHash(input: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (let i = 0; i < input.length; i += 1) {
    const c = input.charCodeAt(i);
    h1 ^= c;
    h1 = Math.imul(h1, 0x01000193);
    h2 ^= c + ((i & 0xff) << 1);
    h2 = Math.imul(h2, 0x85ebca6b);
  }
  return `${(h1 >>> 0).toString(36)}_${(h2 >>> 0).toString(36)}_${input.length.toString(36)}`;
}

/**
 * Computes a deterministic fingerprint over all character stats, unlocks, gear, consumables,
 * keep list, schedule, weather, and synced game catalog version.
 * Any save import, stat edit, gear change, or game patch produces a new fingerprint.
 */
export function buildProfileCatalogFingerprint(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
): string {
  const payload = {
    v: CACHE_VERSION,
    catalog: catalog?.fingerprint
      ? {
          md5: catalog.fingerprint.melvor_base_md5,
          size: catalog.fingerprint.binary_size,
          mtime: catalog.fingerprint.binary_mtime_secs,
          entries: catalog.fingerprint.pck_entry_count,
        }
      : catalog?.namespace ?? "none",
    profile: {
      id: profile.id,
      gamemode: profile.gamemode,
      saveVer: profile.source_save_version ?? null,
      skills: profile.skills,
      shop: profile.shop_purchases,
      quests: profile.completed_quests,
      questSteps: profile.active_quest_steps,
      mgRanks: profile.mastery_guild_ranks,
      mgTasks: profile.mastery_guild_task_progress ?? null,
      mgBonuses: profile.mastery_guild_bonuses,
      pets: profile.owned_pets,
      eq: profile.equipped_items,
      tb: profile.equipped_toolbelt_items,
      huntJournal: profile.hunting_journal,
      agilityTech: profile.agility_techniques,
      agilityShortcuts: profile.agility_shortcuts,
      astro: profile.astrology_constellations,
      astroEv: profile.active_astrology_bonus_event ?? null,
      rareEv: profile.active_rare_bonus_events ?? null,
      farmPlots: profile.unlocked_farming_plots,
      ranchLands: profile.unlocked_ranching_lands,
      ranchEnc: profile.unlocked_ranching_enclosures,
      thievDist: profile.thieving_distractions,
      thievHeist: profile.thieving_heist_bonuses,
      prefSources: profile.preferred_sources,
      keepItems: profile.keep_items ?? [],
      demo: profile.is_demo,
      ownedPool: profile.owned_pool,
      loadouts: profile.skill_loadouts,
      slayer: profile.slayer_preferences,
      farming: profile.farming,
      ranching: profile.ranching,
      afk: profile.afk_schedule,
      offlineCap: profile.offline_cap_hours ?? null,
      weather: profile.time_weather,
    },
  };
  return fastHash(stableStringify(payload));
}

export function buildRankingsCacheKey(
  req: RankingRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      skill_id: req.skill_id ?? null,
      objective: req.objective ?? "TrueNetGpPerHr",
      schedule_aware: Boolean(req.schedule_aware),
      preview_locked: Boolean(req.preview_locked),
      use_bank_stock: Boolean(req.use_bank_stock),
      optimize_owned_gear: req.optimize_owned_gear !== false,
      include_craft_ups: req.include_craft_ups !== false,
    }),
  );
  return `rk:${pf}:${reqSig}`;
}

export function buildChainCacheKey(
  req: ChainRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      target: req.target,
      mode: req.mode,
      denominator: req.denominator,
      objective: req.objective,
      target_skill_id: req.target_skill_id ?? null,
      progression_mode: req.progression_mode ?? null,
      stage2_trials: req.stage2_trials ?? 10000,
      preview_locked: Boolean(req.preview_locked),
      use_bank_for_submaterials: Boolean(req.use_bank_for_submaterials),
      node_overrides: req.node_overrides ?? {},
      keep_byproducts: [...(req.keep_byproducts ?? [])].sort(),
      afk_schedule: req.afk_schedule ?? null,
      time_weather: req.time_weather ?? null,
      displace_global_buffs: req.displace_global_buffs ?? null,
    }),
  );
  return `ch:${pf}:${reqSig}`;
}

export function buildRoiCacheKey(
  req: UpgradeRoiRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      target: req.target,
      objective: req.objective ?? "TrueNetGpPerHr",
      use_bank_stock: req.use_bank_stock !== false,
      include_unaffordable: req.include_unaffordable !== false,
      max_results: req.max_results ?? 12,
    }),
  );
  return `roi:${pf}:${reqSig}`;
}

export function buildMasteryRushCacheKey(
  req: MasteryRushRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      skill_id: req.skill_id,
      target_rank_id: req.target_rank_id ?? null,
      use_bank_stock: req.use_bank_stock !== false,
      include_locked: req.include_locked !== false,
      min_thieving_success_chance:
        req.skill_id === "MelvorBase:Thieving"
          ? Math.round((req.min_thieving_success_chance ?? 0) * 1000)
          : 0,
    }),
  );
  return `mr:${pf}:${reqSig}`;
}

export function buildQuestProgressionCacheKey(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  useBankStock = true,
  minThievingSuccessChance = 0.85,
): string {
  const pf = buildProfileCatalogFingerprint(profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      use_bank_stock: useBankStock,
      min_thieving_success_chance: Math.round(minThievingSuccessChance * 1000),
    }),
  );
  return `qp:${pf}:${reqSig}`;
}

function hydrateBucket(bucket: CacheBucketName) {
  if (hydratedBuckets.has(bucket)) return;
  hydratedBuckets.add(bucket);
  const storage = getStorage();
  if (!storage) return;
  try {
    const raw = storage.getItem(`${STORAGE_PREFIX}.${bucket}`);
    if (!raw) return;
    const parsed = JSON.parse(raw) as Array<CachedEntry<unknown>>;
    if (!Array.isArray(parsed)) return;
    const map = memoryBuckets[bucket];
    for (const entry of parsed) {
      if (entry && typeof entry.key === "string" && typeof entry.savedAtMs === "number") {
        map.set(entry.key, entry);
      }
    }
  } catch {
    // Ignore corrupted storage entries cleanly.
  }
}

function persistBucket(bucket: CacheBucketName, maxEntries: number) {
  const map = memoryBuckets[bucket];
  while (map.size > maxEntries) {
    const oldestKey = map.keys().next().value;
    if (oldestKey === undefined) break;
    map.delete(oldestKey);
  }
  const storage = getStorage();
  if (!storage) return;

  const entries = Array.from(map.values());
  // Try writing full bucket; on QuotaExceededError, drop oldest entries until it fits.
  let sliceStart = 0;
  while (sliceStart <= entries.length) {
    try {
      storage.setItem(`${STORAGE_PREFIX}.${bucket}`, JSON.stringify(entries.slice(sliceStart)));
      return;
    } catch {
      if (sliceStart >= entries.length) return;
      sliceStart = Math.min(entries.length, sliceStart + Math.max(1, Math.ceil((entries.length - sliceStart) / 2)));
    }
  }
}

function getFromBucket<T>(bucket: CacheBucketName, key: string): CachedEntry<T> | null {
  hydrateBucket(bucket);
  const map = memoryBuckets[bucket];
  const hit = map.get(key) as CachedEntry<T> | undefined;
  if (!hit) return null;
  // Refresh LRU recency
  map.delete(key);
  map.set(key, hit);
  return hit;
}

function setInBucket<T>(
  bucket: CacheBucketName,
  key: string,
  profileId: string,
  value: T,
  maxEntries: number,
): CachedEntry<T> {
  hydrateBucket(bucket);
  const entry: CachedEntry<T> = {
    key,
    profileId,
    savedAtMs: Date.now(),
    value,
  };
  const map = memoryBuckets[bucket];
  map.delete(key);
  map.set(key, entry);
  persistBucket(bucket, maxEntries);
  notifySimCacheListeners(bucket, key);
  return entry;
}

export function getCachedRankings(key: string): CachedEntry<SkillRankingRow[]> | null {
  return getFromBucket<SkillRankingRow[]>("rankings", key);
}

export function setCachedRankings(
  key: string,
  profileId: string,
  rows: SkillRankingRow[],
): CachedEntry<SkillRankingRow[]> {
  return setInBucket("rankings", key, profileId, rows, MAX_RANKINGS_ENTRIES);
}

export function getCachedChainReport(key: string): CachedEntry<ChainSimulationReport> | null {
  return getFromBucket<ChainSimulationReport>("chain", key);
}

export function setCachedChainReport(
  key: string,
  profileId: string,
  report: ChainSimulationReport,
): CachedEntry<ChainSimulationReport> {
  return setInBucket("chain", key, profileId, report, MAX_CHAIN_ENTRIES);
}

export function getCachedUpgradeRoi(key: string): CachedEntry<UpgradeRoiReport> | null {
  return getFromBucket<UpgradeRoiReport>("roi", key);
}

export function setCachedUpgradeRoi(
  key: string,
  profileId: string,
  report: UpgradeRoiReport,
): CachedEntry<UpgradeRoiReport> {
  return setInBucket("roi", key, profileId, report, MAX_ROI_ENTRIES);
}

export function getCachedMasteryRush(key: string): CachedEntry<MasteryRushReport> | null {
  return getFromBucket<MasteryRushReport>("mastery", key);
}

export function setCachedMasteryRush(
  key: string,
  profileId: string,
  report: MasteryRushReport,
): CachedEntry<MasteryRushReport> {
  return setInBucket("mastery", key, profileId, report, MAX_MASTERY_ENTRIES);
}

export function getCachedQuestProgression(
  key: string,
): CachedEntry<QuestProgressionReport> | null {
  return getFromBucket<QuestProgressionReport>("quests", key);
}

export function setCachedQuestProgression(
  key: string,
  profileId: string,
  report: QuestProgressionReport,
): CachedEntry<QuestProgressionReport> {
  return setInBucket("quests", key, profileId, report, MAX_QUESTS_ENTRIES);
}

/** Removes all cached results associated with `profileId` (e.g. upon re-importing a save). */
export function invalidateSimCacheForProfile(profileId: string): void {
  const buckets: Array<[CacheBucketName, number]> = [
    ["rankings", MAX_RANKINGS_ENTRIES],
    ["chain", MAX_CHAIN_ENTRIES],
    ["roi", MAX_ROI_ENTRIES],
    ["mastery", MAX_MASTERY_ENTRIES],
    ["quests", MAX_QUESTS_ENTRIES],
  ];
  for (const [bucket, maxEntries] of buckets) {
    hydrateBucket(bucket);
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

/** Clears every cached simulation result across memory and localStorage. */
export function clearSimCache(): void {
  const storage = getStorage();
  for (const bucket of ["rankings", "chain", "roi", "mastery", "quests"] as CacheBucketName[]) {
    memoryBuckets[bucket].clear();
    hydratedBuckets.delete(bucket);
    try {
      storage?.removeItem(`${STORAGE_PREFIX}.${bucket}`);
    } catch {
      // Ignore storage errors cleanly.
    }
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
