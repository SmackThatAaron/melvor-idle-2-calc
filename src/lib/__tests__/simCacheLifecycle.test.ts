import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createDefaultProfile, type CatalogIndexDto, type PlayerProfile } from "../types";
import { rememberRoute, rememberedRoutes, type PlannerGoal, type PlannerSettings } from "../planner";

const disk = vi.hoisted(() => ({
  loadSimCacheBucket: vi.fn(async (_bucket: string): Promise<string | null> => null),
  saveSimCacheBucket: vi.fn(async (_bucket: string, _json: string) => {}),
  deleteSimCacheBucket: vi.fn(async (_bucket: string) => {}),
  clearNativeSimCache: vi.fn(async () => {}),
  clearNativeSimCacheForProfile: vi.fn(async (_profileId: string) => {}),
}));
vi.mock("../ipc", () => disk);

const data = (md5 = "base") => ({
  namespace: "game",
  fingerprint: { melvor_base_md5: md5 },
}) as CatalogIndexDto;
const settings = (goal: PlannerGoal): PlannerSettings => ({
  goal, max_upgrades: 2, excluded_skills: ["one", "two"], setup_hours: 8,
});

beforeEach(() => {
  vi.resetModules();
  vi.resetAllMocks();
  const session = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => session.get(key) ?? null,
    setItem: (key: string, value: string) => session.set(key, value),
    removeItem: (key: string) => session.delete(key),
  });
});
afterEach(() => vi.unstubAllGlobals());

it("uses one history and cache slot for equivalent goals and distinct slots for changed assumptions", async () => {
  const cache = await import("../simCache");
  const profile = createDefaultProfile("planner", "Planner");
  const key = (goal: PlannerGoal, deep = false) =>
    cache.buildPlannerCacheKey({ ...settings(goal), profile, deep }, data());
  const pairs: [PlannerGoal, PlannerGoal, PlannerGoal][] = [
    [
      { Mastery: { skill_id: "Thieving" } },
      { Mastery: { skill_id: "Thieving", rank_id: null, min_thieving_success_chance: 0 } },
      { Mastery: { skill_id: "Thieving", rank_id: null, min_thieving_success_chance: 0.85 } },
    ],
    [
      { Level: { skill_id: "Crafting", level: 60 } },
      { Level: { pin: null, level: 60, skill_id: "Crafting" } },
      { Level: { skill_id: "Crafting", level: 61 } },
    ],
    [
      { Combat: { target: { Enemy: "wolf" } } },
      { Combat: { target: { Enemy: "wolf" }, duration_hours: null, loadout_override: null, fighting_slayer_task: false } },
      { Combat: { target: { Enemy: "wolf" }, fighting_slayer_task: true } },
    ],
  ];
  for (const [first, equivalent, other] of pairs) {
    expect(key(first)).toEqual(key(equivalent));
    expect(key(first)).not.toEqual(key(other));
    expect(key(first)).not.toEqual(key(first, true));
    rememberRoute(profile.id, settings(first));
    rememberRoute(profile.id, { ...settings(equivalent), excluded_skills: ["two", "one"] });
  }
  expect(rememberedRoutes(profile.id).map((s) => Object.keys(s.goal)[0]))
    .toEqual(["Combat", "Level", "Mastery"]);
  const mastery = (include_locked?: boolean) =>
    cache.buildMasteryRushCacheKey({ profile, skill_id: "Hunting", include_locked }, data());
  expect(mastery()).toEqual(mastery(false));
  expect(mastery()).not.toEqual(mastery(true));
});

it("prevents prior results from crossing game revisions, changed gear or schedules", async () => {
  const cache = await import("../simCache");
  const profile = createDefaultProfile("saved", "Saved");
  const key = (p: PlayerProfile, catalog = data()) =>
    cache.buildRankingsCacheKey({ profile: p, schedule_aware: true }, catalog);
  cache.setCachedRankings(key(profile), profile.id, []);
  for (const k of [
    key(profile, data("patch")),
    key({ ...profile, afk_schedule: { Repeating: [4, 8] } }),
    key({ ...profile, equipped_items: { "new armor": 1 } }),
    key({ ...profile, mastery_guild_bonuses: ["new bonus"] }),
  ]) {
    expect(cache.getCachedOrPriorRankings(k, profile.id)).toBeNull();
  }
});

function pendingRankings() {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  let resolve!: (json: string | null) => void;
  const rankings = new Promise<string | null>((done) => { resolve = done; });
  disk.loadSimCacheBucket.mockImplementation(async (bucket) =>
    bucket.endsWith("_rankings") ? rankings : null);
  return resolve;
}

it("merges a result obtained before disk hydration without overwriting other players or the current slot", async () => {
  const resolve = pendingRankings();
  const cache = await import("../simCache");
  const a = createDefaultProfile("a", "A");
  const b = createDefaultProfile("b", "B");
  const key = (profile: PlayerProfile) => cache.buildRankingsCacheKey({ profile }, data());
  const oldKey = key({ ...a, is_demo: true });
  const loading = cache.initSimCachePersistence();
  cache.setCachedRankings(key(a), a.id, []);
  await vi.waitFor(() => expect(disk.loadSimCacheBucket).toHaveBeenCalled());
  expect(disk.saveSimCacheBucket).not.toHaveBeenCalled();
  resolve(JSON.stringify([
    { key: key(b), profileId: b.id, savedAtMs: 10, value: [] },
    { key: oldKey, profileId: a.id, savedAtMs: 12, value: [] },
  ]));
  await loading;
  await vi.waitFor(() => expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(1));
  expect(cache.getCachedRankings(oldKey)).toBeNull();
  const written = JSON.parse(disk.saveSimCacheBucket.mock.calls[0][1]);
  expect(written.map((e: { key: string }) => e.key)).toEqual([key(b), key(a)]);
});

it("keeps a deleted profile out of pending reads", async () => {
  const resolve = pendingRankings();
  const cache = await import("../simCache");
  const profile = createDefaultProfile("remove", "Remove");
  const key = cache.buildRankingsCacheKey({ profile }, data());
  const loading = cache.initSimCachePersistence();
  cache.invalidateSimCacheForProfile(profile.id);
  resolve(JSON.stringify([{ key, profileId: profile.id, savedAtMs: 12, value: [] }]));
  await loading;
  expect(cache.getCachedRankings(key)).toBeNull();
  await vi.waitFor(() => expect(disk.saveSimCacheBucket)
    .toHaveBeenCalledWith(expect.stringMatching(/_rankings$/), "[]"));
});

it("drops late reads and pending writes after an explicit clear", async () => {
  const resolve = pendingRankings();
  const cache = await import("../simCache");
  const profile = createDefaultProfile("clear", "Clear");
  const key = cache.buildRankingsCacheKey({ profile }, data());
  const loading = cache.initSimCachePersistence();
  await vi.waitFor(() => expect(disk.loadSimCacheBucket).toHaveBeenCalled());
  cache.setCachedRankings(key, profile.id, []);
  cache.clearSimCache();
  resolve(JSON.stringify([{ key, profileId: profile.id, savedAtMs: 12, value: [] }]));
  await loading;
  expect(cache.getCachedRankings(key)).toBeNull();
  expect(disk.saveSimCacheBucket).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(disk.deleteSimCacheBucket)
    .toHaveBeenCalledWith(expect.stringMatching(/_rankings$/)));
});

it("limits counter invalidation to eligibility, requested guild conditions and implicit discoveries", async () => {
  const cache = await import("../simCache");
  const profile = createDefaultProfile("counts", "Counts");
  const catalog = data();
  catalog.statistic_inputs = {
    gates: { Gained: ["permit"] },
    mastery: { Crafting: { Gained: ["staff"] }, Fishing: {} },
  };
  const keys = (p: PlayerProfile) => [
    cache.buildRankingsCacheKey({ profile: p }, catalog),
    cache.buildMasteryRushCacheKey({ profile: p, skill_id: "Fishing" }, catalog),
    cache.buildMasteryRushCacheKey({ profile: p, skill_id: "Crafting" }, catalog),
    cache.buildPlannerCacheKey({
      ...settings({ Mastery: { skill_id: "Crafting" } }), profile: p, deep: false,
    }, catalog),
  ];
  const changed = (target: string) => ({ ...profile, item_statistics: { Gained: { [target]: 37 } } });
  const baseline = keys(profile);
  const noise = changed("feather");
  expect(keys(noise)).toEqual(baseline);
  expect(noise.item_statistics.Gained.feather).toBe(37);
  const craft = keys(changed("staff"));
  expect(craft.slice(0, 2)).toEqual(baseline.slice(0, 2));
  expect(craft[2]).not.toBe(baseline[2]);
  expect(craft[3]).not.toBe(baseline[3]);
  for (const p of [
    changed("permit"),
    { ...profile, hunting_species_statistics: { trapped: { rabbit: 1 } } },
    { ...profile, simple_statistics: { unlocked: 1 } },
  ]) {
    keys(p).forEach((key, i) => expect(key).not.toBe(baseline[i]));
  }
  expect(cache.buildQuestProgressionCacheKey(profile, catalog))
    .not.toBe(cache.buildQuestProgressionCacheKey(noise, catalog));
  const other = (p: PlayerProfile) => cache.buildMasteryRushCacheKey({ profile: p, skill_id: "Unknown" }, catalog);
  expect(other(profile)).not.toBe(other(noise));
  const clock = "MelvorBase:CookingOfflineTimeSpent";
  const tick = { ...profile, simple_statistics: { [clock]: 3600 } };
  expect(keys(tick)).not.toEqual(baseline);
  catalog.statistic_inputs.unreferenced_activity_timers = [clock];
  expect(keys(tick)).toEqual(baseline);
  expect(other(tick)).not.toBe(other(profile));
  expect(cache.buildQuestProgressionCacheKey(tick, catalog))
    .not.toBe(cache.buildQuestProgressionCacheKey(profile, catalog));
  const gained = { ...tick, skills: { ...tick.skills, Cooking: { level: 1, xp: 10 } } };
  keys(gained).forEach((key, i) => expect(key).not.toBe(baseline[i]));
  const old = { ...profile, schema_version: profile.schema_version - 1 };
  expect(keys({ ...old, simple_statistics: tick.simple_statistics })).not.toEqual(keys(old));
  catalog.statistic_inputs = null;
  expect(keys(tick)).not.toEqual(keys(profile));
  const full = keys(profile);
  keys(noise).forEach((key, i) => expect(key).not.toBe(full[i]));
});

it("coalesces burst disk writes with debounce, suspend/flush batching, and clear timer cancellation", async () => {
  vi.useFakeTimers();
  try {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const cache = await import("../simCache");
    await cache.initSimCachePersistence();
    const p1 = createDefaultProfile("p1", "P1");
    const p2 = createDefaultProfile("p2", "P2");
    const p3 = createDefaultProfile("p3", "P3");
    const k1 = cache.buildRankingsCacheKey({ profile: p1 }, data());
    const k2 = cache.buildRankingsCacheKey({ profile: p2 }, data());
    const k3 = cache.buildRankingsCacheKey({ profile: p3 }, data());

    // 1. Burst writes coalesce into a single save after the trailing debounce window.
    cache.setCachedRankings(k1, p1.id, []);
    cache.setCachedRankings(k2, p2.id, []);
    await vi.advanceTimersByTimeAsync(100);
    expect(disk.saveSimCacheBucket).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(60);
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(1);
    const saved1 = JSON.parse(disk.saveSimCacheBucket.mock.calls[0][1]);
    expect(saved1.map((e: { key: string }) => e.key)).toEqual([k1, k2]);

    // 2. Reference-counted suspend/flush holds writes past the debounce until the outermost flush.
    disk.saveSimCacheBucket.mockClear();
    cache.suspendDiskCacheWrites();
    cache.suspendDiskCacheWrites();
    cache.setCachedRankings(k3, p3.id, []);
    await vi.advanceTimersByTimeAsync(500);
    expect(disk.saveSimCacheBucket).not.toHaveBeenCalled();
    cache.flushDiskCacheWrites();
    await vi.advanceTimersByTimeAsync(500);
    expect(disk.saveSimCacheBucket).not.toHaveBeenCalled();
    cache.flushDiskCacheWrites();
    await vi.advanceTimersByTimeAsync(0);
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(1);

    // 3. clearSimCache() cancels pending debounced writes and issues deletes immediately.
    disk.saveSimCacheBucket.mockClear();
    disk.deleteSimCacheBucket.mockClear();
    cache.setCachedRankings(k1, p1.id, []);
    cache.clearSimCache();
    await vi.advanceTimersByTimeAsync(500);
    expect(disk.saveSimCacheBucket).not.toHaveBeenCalled();
    expect(disk.deleteSimCacheBucket).toHaveBeenCalledWith(expect.stringMatching(/_rankings$/));
  } finally {
    vi.useRealTimers();
  }
});

it("holds follow-up writes arriving during an in-flight flush while suspended, while pagehide still flushes", async () => {
  vi.useFakeTimers();
  try {
    const pagehideListeners: Array<() => void> = [];
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    vi.stubGlobal("window", {
      __TAURI_INTERNALS__: {},
      addEventListener: (event: string, cb: () => void) => {
        if (event === "pagehide") pagehideListeners.push(cb);
      },
    });
    const cache = await import("../simCache");
    await cache.initSimCachePersistence();
    const p1 = createDefaultProfile("f1", "F1");
    const p2 = createDefaultProfile("f2", "F2");
    const p3 = createDefaultProfile("f3", "F3");
    const k1 = cache.buildRankingsCacheKey({ profile: p1 }, data());
    const k2 = cache.buildRankingsCacheKey({ profile: p2 }, data());
    const k3 = cache.buildRankingsCacheKey({ profile: p3 }, data());

    let resolveFirstSave!: () => void;
    disk.saveSimCacheBucket.mockImplementationOnce(
      () => new Promise<void>((resolve) => { resolveFirstSave = resolve; }),
    );
    cache.setCachedRankings(k1, p1.id, []);
    await vi.advanceTimersByTimeAsync(160);
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(1);

    // Suspend while the first save is in flight and enqueue a follow-up write.
    cache.suspendDiskCacheWrites();
    cache.setCachedRankings(k2, p2.id, []);
    resolveFirstSave();
    await vi.advanceTimersByTimeAsync(500);
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(1);

    // Release suspend -> coalesced follow-up write flushes.
    cache.flushDiskCacheWrites();
    await vi.advanceTimersByTimeAsync(0);
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(2);
    const saved2 = JSON.parse(disk.saveSimCacheBucket.mock.calls[1][1]);
    expect(saved2.map((e: { key: string }) => e.key)).toEqual([k1, k2]);

    // pagehide forces a flush even while suspended.
    cache.suspendDiskCacheWrites();
    cache.setCachedRankings(k3, p3.id, []);
    await vi.advanceTimersByTimeAsync(500);
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(2);
    expect(pagehideListeners).toHaveLength(1);
    pagehideListeners[0]();
    await vi.advanceTimersByTimeAsync(0);
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(3);
    const saved3 = JSON.parse(disk.saveSimCacheBucket.mock.calls[2][1]);
    expect(saved3.map((e: { key: string }) => e.key)).toEqual([k1, k2, k3]);
    cache.flushDiskCacheWrites();
  } finally {
    vi.useRealTimers();
  }
});

it("coalesces background results without holding writes until all skills finish", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  const cache = await import("../simCache");
  await cache.initSimCachePersistence();
  const scheduler = await import("../simScheduler");
  const release = scheduler.beginBackgroundSim("background");
  try {
    for (let i = 0; i < 3; i++) {
      const profile = createDefaultProfile(`p${i}`, "Hero");
      cache.setCachedRankings(cache.buildRankingsCacheKey({ profile }, data()), profile.id, []);
      expect(disk.saveSimCacheBucket).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(500);
    }
    expect(disk.saveSimCacheBucket).toHaveBeenCalledTimes(1);
    expect(JSON.parse(disk.saveSimCacheBucket.mock.calls[0][1])).toHaveLength(3);
  } finally {
    release();
    vi.useRealTimers();
  }
});

it("serializes a clear behind an in-flight save so late writes cannot restore old results", async () => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  const cache = await import("../simCache");
  const profile = createDefaultProfile("clear-race", "Clear");
  const key = cache.buildRankingsCacheKey({ profile }, data());
  await cache.initSimCachePersistence();
  let finish!: () => void;
  disk.saveSimCacheBucket.mockImplementationOnce(() => new Promise((done) => { finish = done; }));
  cache.setCachedRankings(key, profile.id, []);
  await vi.waitFor(() => expect(disk.saveSimCacheBucket).toHaveBeenCalled());
  cache.clearSimCache();
  await vi.waitFor(() => expect(disk.deleteSimCacheBucket).toHaveBeenCalled());
  expect(disk.deleteSimCacheBucket).not.toHaveBeenCalledWith(expect.stringMatching(/_rankings$/));
  finish();
  await vi.waitFor(() => expect(disk.deleteSimCacheBucket)
    .toHaveBeenCalledWith(expect.stringMatching(/_rankings$/)));
  await vi.waitFor(() => expect(disk.clearNativeSimCache).toHaveBeenCalledTimes(1));
  cache.invalidateSimCacheForProfile("clear-race");
  await vi.waitFor(() =>
    expect(disk.clearNativeSimCacheForProfile).toHaveBeenCalledWith("clear-race"));
});
