import type {
  AfkSchedule,
  AfkScheduleReport,
  CatalogIndexDto,
  ChainRequest,
  ChainSimulationReport,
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

const CACHE_VERSION = 12;
const STORAGE_PREFIX = `mi2.simCache.v${CACHE_VERSION}`;
const DISK_BUCKET_PREFIX = `v${CACHE_VERSION}_`;

const MAX_RANKINGS_ENTRIES = 24;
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
];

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
};

const hydratedBuckets = new Set<CacheBucketName>();
const cacheListeners = new Set<(bucket: CacheBucketName, key: string) => void>();

// Serialized per-bucket disk write queues so rapid cache updates never race or overlap.
const diskWriteChains = new Map<CacheBucketName, Promise<void>>();
const diskWritePending = new Map<CacheBucketName, string>();
let diskInitPromise: Promise<void> | null = null;
let diskHydrated = false;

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

function sortedStrings(arr: readonly string[] | null | undefined): string[] {
  if (!arr || arr.length === 0) return [];
  return [...arr].sort();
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
 * Non-gameplay metadata (`name`, `updated_at_epoch_ms`, `source_save_path`) is excluded so
 * re-importing an unchanged save or restarting the app never triggers spurious recomputation.
 */
export function buildProfileCatalogFingerprint(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
): string {
  const normalizedMasteryRanks: Record<string, string[]> = {};
  for (const [k, v] of Object.entries(profile.mastery_guild_ranks ?? {})) {
    normalizedMasteryRanks[k] = sortedStrings(v);
  }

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
      quests: sortedStrings(profile.completed_quests),
      questSteps: profile.active_quest_steps,
      mgRanks: normalizedMasteryRanks,
      mgTasks: profile.mastery_guild_task_progress ?? null,
      mgBonuses: sortedStrings(profile.mastery_guild_bonuses),
      pets: sortedStrings(profile.owned_pets),
      eq: profile.equipped_items,
      tb: profile.equipped_toolbelt_items,
      discovered: sortedStrings(profile.discovered_items),
      itemStats: profile.item_statistics ?? null,
      enemyStats: profile.enemy_statistics ?? null,
      dungeonStats: profile.dungeon_statistics ?? null,
      slayerStats: profile.slayer_master_statistics ?? null,
      agilityCourseStats: profile.agility_course_statistics ?? null,
      astroEventStats: profile.astrology_event_statistics ?? null,
      huntAnimalStats: profile.hunting_animal_statistics ?? null,
      huntSpeciesStats: profile.hunting_species_statistics ?? null,
      farmRecipeStats: profile.farming_recipe_statistics ?? null,
      currencyStats: profile.currency_statistics ?? null,
      ranchAnimalStats: profile.ranching_animal_statistics ?? null,
      simpleStats: profile.simple_statistics ?? null,
      huntRareFound: profile.hunting_unique_rare_species_found ?? 0,
      huntCollectablesFound: profile.hunting_unique_collectables_found ?? 0,
      huntJournal: profile.hunting_journal,
      agilityTech: profile.agility_techniques,
      agilityShortcuts: sortedStrings(profile.agility_shortcuts),
      agilityCourse: profile.active_agility_course ?? null,
      agilityPath: profile.active_agility_path ?? null,
      astro: profile.astrology_constellations,
      astroEv: profile.active_astrology_bonus_event ?? null,
      rareEv: profile.active_rare_bonus_events ?? null,
      farmPlots: sortedStrings(profile.unlocked_farming_plots),
      ranchLands: sortedStrings(profile.unlocked_ranching_lands),
      ranchEnc: profile.unlocked_ranching_enclosures,
      thievDist: sortedStrings(profile.thieving_distractions),
      thievHeist: sortedStrings(profile.thieving_heist_bonuses),
      prefSources: profile.preferred_sources,
      keepItems: sortedStrings(profile.keep_items),
      demo: profile.is_demo,
      ownedPool: {
        owned_items: sortedStrings(profile.owned_pool?.owned_items),
        bank_quantities: profile.owned_pool?.bank_quantities ?? {},
        consumable_quantities: profile.owned_pool?.consumable_quantities ?? {},
        currencies: profile.owned_pool?.currencies ?? {},
      },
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
      ...(req.self_supply_quantity ? { self_supply_quantity: true } : {}),
      node_overrides: req.node_overrides ?? {},
      keep_byproducts: sortedStrings(req.keep_byproducts),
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

export function buildSeedFinderCacheKey(
  req: SeedFinderRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog);
  const normalizedTargets = [...req.targets]
    .filter((t) => t.quantity > 0)
    .sort((a, b) => a.item_id.localeCompare(b.item_id));
  const reqSig = fastHash(
    stableStringify({
      targets: normalizedTargets,
      use_bank_stock: req.use_bank_stock ?? true,
      allow_shop_purchases: Boolean(req.allow_shop_purchases),
      include_locked: Boolean(req.include_locked),
      min_thieving_success_chance: Math.round((req.min_thieving_success_chance ?? 0) * 1000),
    }),
  );
  return `sf:${pf}:${reqSig}`;
}

export function buildCombatLabCacheKey(
  req: CombatLabRequest,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(req.profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      target: req.target,
      loadout_override: req.loadout_override ?? null,
      duration_hours: req.duration_hours ?? 1,
      trials: req.trials ?? 1000,
      progression_mode: req.progression_mode ?? "FrozenSnapshot",
      fighting_slayer_task: Boolean(req.fighting_slayer_task),
      slayer_master_id: req.slayer_master_id ?? null,
      time_weather: req.time_weather ?? null,
    }),
  );
  return `cl:${pf}:${reqSig}`;
}

export function buildAfkScheduleCacheKey(
  chainReq: ChainRequest,
  schedule: AfkSchedule,
  catalog: CatalogIndexDto | null,
): string {
  const pf = buildProfileCatalogFingerprint(chainReq.profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      target: chainReq.target,
      mode: chainReq.mode,
      denominator: chainReq.denominator,
      objective: chainReq.objective,
      preview_locked: Boolean(chainReq.preview_locked),
      progression_mode: chainReq.progression_mode ?? null,
      ...(chainReq.self_supply_quantity ? { self_supply_quantity: true } : {}),
      node_overrides: chainReq.node_overrides ?? {},
      keep_byproducts: sortedStrings(chainReq.keep_byproducts),
      schedule,
      offline_cap_hours: chainReq.profile.offline_cap_hours ?? null,
    }),
  );
  return `afk:${pf}:${reqSig}`;
}

export function buildThievingAdvisoriesCacheKey(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  minSuccessChance = 0,
): string {
  const pf = buildProfileCatalogFingerprint(profile, catalog);
  const reqSig = fastHash(
    stableStringify({
      min_success_chance: Math.round(minSuccessChance * 1000),
    }),
  );
  return `th:${pf}:${reqSig}`;
}

function hydrateEntriesIntoMap(
  bucket: CacheBucketName,
  raw: string | null,
  preferExisting = false,
) {
  if (!raw) return;
  try {
    const parsed = JSON.parse(raw) as Array<Partial<CachedEntry<unknown>>>;
    if (!Array.isArray(parsed)) return;
    const map = memoryBuckets[bucket];
    for (const item of parsed) {
      if (
        item &&
        typeof item.key === "string" &&
        typeof item.profileId === "string" &&
        typeof item.savedAtMs === "number" &&
        "value" in item
      ) {
        const normalized: CachedEntry<unknown> = {
          key: item.key,
          slotKey:
            typeof item.slotKey === "string" && item.slotKey.length > 0
              ? item.slotKey
              : buildSlotKeyFromCacheKey(item.key, item.profileId),
          fingerprint:
            typeof item.fingerprint === "string" && item.fingerprint.length > 0
              ? item.fingerprint
              : extractFingerprintFromCacheKey(item.key),
          profileId: item.profileId,
          savedAtMs: item.savedAtMs,
          value: item.value,
        };
        const existing = map.get(normalized.key);
        if (preferExisting && existing && existing.savedAtMs >= normalized.savedAtMs) {
          continue;
        }
        map.set(normalized.key, normalized);
      }
    }
  } catch {
    // Ignore corrupted storage entries cleanly.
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
    hydrateEntriesIntoMap(bucket, raw, true);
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

  diskInitPromise = import("./ipc")
    .then(({ loadSimCacheBucket }) =>
      Promise.all(
        ALL_BUCKETS.map(async ([bucket]) => {
          hydratedBuckets.add(bucket);
          try {
            const raw = await loadSimCacheBucket(`${DISK_BUCKET_PREFIX}${bucket}`);
            hydrateEntriesIntoMap(bucket, raw, true);
          } catch {
            // Ignore missing/unreadable disk cache cleanly.
          }
        }),
      ),
    )
    .then(() => {
      diskHydrated = true;
    })
    .finally(() => {
      diskInitPromise = null;
    });

  return diskInitPromise;
}

function scheduleDiskBucketWrite(bucket: CacheBucketName, serialized: string) {
  diskWritePending.set(bucket, serialized);
  if (diskWriteChains.has(bucket)) {
    return;
  }
  const flush = async () => {
    try {
      const { saveSimCacheBucket } = await import("./ipc");
      while (diskWritePending.has(bucket)) {
        const payload = diskWritePending.get(bucket)!;
        diskWritePending.delete(bucket);
        try {
          await saveSimCacheBucket(`${DISK_BUCKET_PREFIX}${bucket}`, payload);
        } catch {
          // Non-fatal disk persistence error; in-memory cache remains intact.
        }
      }
    } catch {
      // Ignore dynamic import errors outside Tauri.
    } finally {
      diskWriteChains.delete(bucket);
      if (diskWritePending.has(bucket)) {
        const next = diskWritePending.get(bucket)!;
        scheduleDiskBucketWrite(bucket, next);
      }
    }
  };
  diskWriteChains.set(bucket, flush());
}

function persistBucket(bucket: CacheBucketName, maxEntries: number) {
  const map = memoryBuckets[bucket];
  while (map.size > maxEntries) {
    const oldestKey = map.keys().next().value;
    if (oldestKey === undefined) break;
    map.delete(oldestKey);
  }

  const entries = Array.from(map.values());
  if (isTauriDesktop()) {
    try {
      scheduleDiskBucketWrite(bucket, JSON.stringify(entries));
    } catch {
      // Ignore serialization errors.
    }
    return;
  }

  const storage = getStorage();
  if (!storage) return;

  // Fallback for browser preview / tests: drop oldest entries on QuotaExceededError.
  let sliceStart = 0;
  while (sliceStart <= entries.length) {
    try {
      storage.setItem(`${STORAGE_PREFIX}.${bucket}`, JSON.stringify(entries.slice(sliceStart)));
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
  const map = memoryBuckets[bucket];
  let best: CachedEntry<T> | null = null;
  for (const entry of map.values()) {
    if (entry.slotKey === slotKey) {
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
  if (exact) {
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
  diskHydrated = false;
  diskInitPromise = null;
  for (const [bucket] of ALL_BUCKETS) {
    memoryBuckets[bucket].clear();
    hydratedBuckets.delete(bucket);
    diskWritePending.delete(bucket);
    try {
      storage?.removeItem(`${STORAGE_PREFIX}.${bucket}`);
    } catch {
      // Ignore storage errors cleanly.
    }
    if (isTauriDesktop()) {
      void import("./ipc")
        .then(({ deleteSimCacheBucket }) =>
          deleteSimCacheBucket(`${DISK_BUCKET_PREFIX}${bucket}`),
        )
        .catch(() => {});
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
