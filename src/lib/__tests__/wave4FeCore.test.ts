import React from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  buildProfileCatalogFingerprintInternal,
  createFingerprintPlan,
} from "../fingerprint";
import type { PlannerReport } from "../planner";
import {
  acquireForegroundSim,
  beginBackgroundSim,
  getActiveBackgroundSimKey,
  hasActiveForegroundSim,
  resetSimScheduler,
  subscribeBackgroundSimKey,
} from "../simScheduler";
import {
  createDefaultProfile,
  type CatalogIndexDto,
  type ChainNodeOverride,
  type PlayerProfile,
  type QuestProgressionReport,
  type RankingRequest,
  type SkillRankingRow,
  type SyncStatusDto,
} from "../types";

function makeMinimalCatalog(md5 = "w4-md5"): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 4096,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: md5,
      pck_entry_count: 100,
    },
    skills: [
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        icon_url: "",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Hunting",
        display_name: "Hunting",
        icon_url: "",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Combat",
        display_name: "Combat",
        icon_url: "",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
    ],
    currencies: [],
    items: [],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [],
    enemies: [],
    combat_areas: [],
    dungeons: [],
    slayer_masters: [],
    shop_categories: [],
    shop_purchases: [],
    quests: [],
    pets: [],
    mastery_guild_ranks: [],
    mastery_guild_bonuses: [],
    hunting_animals: [],
    agility_techniques: [],
    agility_courses: [],
    agility_obstacles: [],
    astrology_constellations: [],
    astrology_nodes: [],
    thieving_distractions: [],
    thieving_heist_bonuses: [],
    farming_categories: [],
    farming_plots: [],
    ranching_lands: [],
    ranching_enclosures: [],
    ranching_enclosure_upgrades: [],
    ranching_animals: [],
    ranching_animal_variants: [],
    day_segments: [],
    weather_types: [],
    prayers: [],
    prayer_slots: [],
    magic_spells: [],
    imbuements: [],
    attack_stances: [],
    weapon_types: [],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    statistic_inputs: {
      gates: {
        "MelvorBase:ItemsGained": ["MelvorBase:GateItem"],
      },
      mastery: {
        null: {
          "MelvorBase:ItemsGained": ["MelvorBase:NullSkillItem"],
        },
        "MelvorBase:Hunting": {
          "MelvorBase:ItemsGained": ["MelvorBase:HuntItem"],
        },
      },
    },
    tier1_stats: {
      raw_items: 0,
      live_items: 0,
      stripped_items: [],
      reachability_iterations: 0,
      raw_bonfires: 0,
      live_bonfires: 0,
      raw_shop_purchases: 0,
      live_shop_purchases: 0,
      raw_enemies: 0,
      live_enemies: 0,
      raw_combat_areas: 0,
      live_combat_areas: 0,
      raw_dungeons: 0,
      live_dungeons: 0,
      raw_quests: 0,
      live_quests: 0,
      raw_pets: 0,
      live_pets: 0,
      raw_imbuements: 0,
      live_imbuements: 0,
      raw_artisan_recipes: 0,
      live_artisan_recipes: 0,
      raw_equipment_slots: 0,
      live_equipment_slots: 0,
      raw_prayer_slots: 0,
      live_prayer_slots: 0,
      raw_farming_categories: 0,
      live_farming_categories: 0,
    },
  };
}

function makePlannerReport(label: string): PlannerReport {
  return {
    goal: { Level: { skill_id: "MelvorBase:Woodcutting", level: 50 } },
    fastest: null,
    fewer_switches: null,
    rejected: [],
    warnings: [label],
    combat: [],
    alternatives: [],
    guide: null,
  } as unknown as PlannerReport;
}

describe("Wave 4 FE Core Hardening", () => {
  afterEach(() => {
    resetSimScheduler();
    vi.unstubAllGlobals();
    vi.doUnmock("../ipc");
    vi.doUnmock("@tauri-apps/api/core");
    vi.doUnmock("@tauri-apps/api/event");
    vi.doUnmock("@tauri-apps/api/app");
    vi.doUnmock("@tauri-apps/plugin-dialog");
    vi.doUnmock("@tauri-apps/plugin-process");
    vi.doUnmock("@tauri-apps/plugin-updater");
    vi.resetModules();
  });

  describe("1. fingerprint.ts: chunk6, mastery===null sentinel, and locked_bank_items in ph & ch", () => {
    it("matches standalone fingerprint on sparse profiles without farming/gamemode/current_hp", () => {
      const catalog = makeMinimalCatalog();
      const sparse = {
        id: "sparse-w4",
        schema_version: createDefaultProfile("s", "S", catalog).schema_version,
      } as unknown as PlayerProfile;

      const standalone = buildProfileCatalogFingerprintInternal(sparse, catalog, 53);
      const planned = createFingerprintPlan(sparse, catalog, 53).fingerprint();
      expect(planned).toBe(standalone);
      expect(buildProfileCatalogFingerprintInternal(sparse, null, 53)).toBe(
        createFingerprintPlan(sparse, null, 53).fingerprint(),
      );
    });

    it("never collides statsKey for mastery === null vs a skill literally named 'null'", () => {
      const catalog = makeMinimalCatalog();
      const profile = createDefaultProfile("sentinel-test", "Sentinel", catalog);
      profile.item_statistics = {
        "MelvorBase:ItemsGained": {
          "MelvorBase:GateItem": 1,
          "MelvorBase:NullSkillItem": 7,
          "MelvorBase:HuntItem": 42,
        },
      };

      const plan = createFingerprintPlan(profile, catalog, 53);
      const fpNullSkill = plan.fingerprint({
        projectOutputStock: true,
        mastery: "null",
        taskScope: null,
      });
      const fpAllMastery = plan.fingerprint({
        projectOutputStock: true,
        mastery: null,
        taskScope: null,
      });

      const standaloneNullSkill = buildProfileCatalogFingerprintInternal(profile, catalog, 53, {
        projectOutputStock: true,
        mastery: "null",
        taskScope: null,
      });
      const standaloneAllMastery = buildProfileCatalogFingerprintInternal(profile, catalog, 53, {
        projectOutputStock: true,
        mastery: null,
        taskScope: null,
      });

      expect(fpNullSkill).toBe(standaloneNullSkill);
      expect(fpAllMastery).toBe(standaloneAllMastery);
      expect(fpAllMastery).not.toBe(fpNullSkill);
    });

    it("hashes locked_bank_items into both payload (ph) and compatible (ch) hashes deterministically", () => {
      const catalog = makeMinimalCatalog();
      const base = createDefaultProfile("locks-test", "Locks", catalog);
      base.locked_bank_items = undefined;

      const emptyLocks: PlayerProfile = { ...base, locked_bank_items: [] };
      const orderA: PlayerProfile = { ...base, locked_bank_items: ["ItemB", "ItemA"] };
      const orderB: PlayerProfile = { ...base, locked_bank_items: ["ItemA", "ItemB"] };

      const fpBase = buildProfileCatalogFingerprintInternal(base, catalog, 53);
      const fpEmpty = buildProfileCatalogFingerprintInternal(emptyLocks, catalog, 53);
      const fpA = buildProfileCatalogFingerprintInternal(orderA, catalog, 53);
      const fpB = buildProfileCatalogFingerprintInternal(orderB, catalog, 53);

      expect(fpEmpty).toBe(fpBase);
      expect(fpA).toBe(fpB);
      expect(createFingerprintPlan(orderA, catalog, 53).fingerprint()).toBe(fpA);

      // Both payload hash (ph) and compatible hash (ch) must change when locks change.
      const [phBase, chBase] = fpBase.split(".");
      const [phA, chA] = fpA.split(".");
      expect(phA).not.toBe(phBase);
      expect(chA).not.toBe(chBase);
    });
  });

  describe("2. simCache.ts: seed target sorting, hydration trimming, unreadable dirty cleanup, storePlanner eviction", () => {
    let storage: Map<string, string>;

    beforeEach(() => {
      vi.resetModules();
      storage = new Map<string, string>();
      vi.stubGlobal("localStorage", {
        getItem: (k: string) => storage.get(k) ?? null,
        setItem: (k: string, v: string) => storage.set(k, v),
        removeItem: (k: string) => storage.delete(k),
      });
    });

    it("sorts normalizedTargets by item_id inside buildSeedFinderCacheKey without mutating caller input", async () => {
      const cache = await import("../simCache");
      const catalog = makeMinimalCatalog();
      const profile = createDefaultProfile("seeds", "Seeds", catalog);

      const input = [
        { item_id: "MelvorBase:SeedC", quantity: 3 },
        { item_id: "MelvorBase:ZeroSeed", quantity: 0 },
        { item_id: "MelvorBase:SeedA", quantity: 10 },
        { item_id: "MelvorBase:SeedB", quantity: 5 },
      ];
      const snapshot = input.map((t) => ({ ...t }));

      const k1 = cache.buildSeedFinderCacheKey({ profile, targets: input }, catalog);
      const k2 = cache.buildSeedFinderCacheKey(
        {
          profile,
          targets: [
            { item_id: "MelvorBase:SeedA", quantity: 10 },
            { item_id: "MelvorBase:SeedB", quantity: 5 },
            { item_id: "MelvorBase:SeedC", quantity: 3 },
          ],
        },
        catalog,
      );
      const kDiffQty = cache.buildSeedFinderCacheKey(
        {
          profile,
          targets: [
            { item_id: "MelvorBase:SeedA", quantity: 11 },
            { item_id: "MelvorBase:SeedB", quantity: 5 },
            { item_id: "MelvorBase:SeedC", quantity: 3 },
          ],
        },
        catalog,
      );

      expect(k1).toBe(k2);
      expect(k1).not.toBe(kDiffQty);
      expect(input).toEqual(snapshot);
    });

    it("trims memoryBuckets[bucket] to maxEntries after hydrateEntriesIntoMap even when !dirtyDuringLoad", async () => {
      vi.stubGlobal("__TAURI_INTERNALS__", {});
      const catalog = makeMinimalCatalog();
      const profile = createDefaultProfile("trim-test", "Trim", catalog);

      // MAX_QUESTS_ENTRIES is 16; hydrate 20 entries from disk with zero dirty writes during load.
      const diskEntries = Array.from({ length: 20 }, (_, i) => ({
        key: `qp:fp_${i}.ch_${i}:req_${i}`,
        profileId: profile.id,
        savedAtMs: 1000 + i,
        value: { quests: [] } as unknown as QuestProgressionReport,
      }));

      const saveSimCacheBucket = vi.fn(async (_bucket: string, _payload: string) => {});
      vi.doMock("../ipc", () => ({
        loadSimCacheBucket: vi.fn(async (bucket: string) =>
          bucket.endsWith("_quests") ? JSON.stringify(diskEntries) : null,
        ),
        saveSimCacheBucket,
        deleteSimCacheBucket: vi.fn(async () => {}),
        clearNativeSimCache: vi.fn(async () => {}),
        clearNativeSimCacheForProfile: vi.fn(async () => {}),
      }));

      const cache = await import("../simCache");
      await cache.initSimCachePersistence();

      // Not dirty -> no disk rewrite triggered, yet in-memory bucket was trimmed to 16 (oldest 4 dropped).
      expect(saveSimCacheBucket).not.toHaveBeenCalled();
      for (let i = 0; i < 4; i += 1) {
        expect(cache.getCachedQuestProgression(`qp:fp_${i}.ch_${i}:req_${i}`)).toBeNull();
      }
      for (let i = 4; i < 20; i += 1) {
        expect(cache.getCachedQuestProgression(`qp:fp_${i}.ch_${i}:req_${i}`)).not.toBeNull();
      }
    });

    it("marks unreadable buckets dirty during initSimCachePersistence when deletedDuringLoad is non-empty", async () => {
      vi.stubGlobal("__TAURI_INTERNALS__", {});
      let resolveOtherBucket!: (v: string | null) => void;
      const otherBucketPromise = new Promise<string | null>((resolve) => {
        resolveOtherBucket = resolve;
      });

      const loadSimCacheBucket = vi.fn(async (bucket: string) => {
        // rankings rejects BEFORE delete; thieving returns corrupt JSON AFTER; mastery waits so delete happens mid-load.
        if (bucket.endsWith("_rankings")) {
          throw new Error("disk read failed");
        }
        if (bucket.endsWith("_thieving")) {
          return "{not-valid-json";
        }
        if (bucket.endsWith("_mastery")) {
          return otherBucketPromise;
        }
        return null;
      });
      const saveSimCacheBucket = vi.fn(async (_bucket: string, _payload: string) => {});

      vi.doMock("../ipc", () => ({
        loadSimCacheBucket,
        saveSimCacheBucket,
        deleteSimCacheBucket: vi.fn(async () => {}),
        clearNativeSimCache: vi.fn(async () => {}),
        clearNativeSimCacheForProfile: vi.fn(async () => {}),
      }));

      const cache = await import("../simCache");
      const initPromise = cache.initSimCachePersistence();

      await vi.waitFor(() =>
        expect(loadSimCacheBucket).toHaveBeenCalledWith(expect.stringMatching(/_mastery$/)),
      );
      cache.invalidateSimCacheForProfile("deleted-profile");
      resolveOtherBucket(null);
      await initPromise;

      await vi.waitFor(() => {
        const savedBuckets = saveSimCacheBucket.mock.calls.map(([b]) => String(b));
        expect(savedBuckets.some((b) => b.endsWith("_rankings"))).toBe(true);
        expect(savedBuckets.some((b) => b.endsWith("_thieving"))).toBe(true);
      });
    });

    it("storePlanner evicts oldest savedAtMs entries in a while loop until within per-profile cap of 12", async () => {
      const catalog = makeMinimalCatalog();
      const p1 = createDefaultProfile("p1", "P1", catalog);
      const p2 = createDefaultProfile("p2", "P2", catalog);

      // Seed localStorage with 15 planner entries for p1 whose savedAtMs are intentionally
      // out-of-order relative to Map insertion order (newest inserted FIRST, oldest LAST),
      // plus 2 entries for p2 that must remain untouched.
      const seededP1 = Array.from({ length: 15 }, (_, i) => ({
        key: `route:fp1.ch1:slot_${i}`,
        profileId: p1.id,
        savedAtMs: 50_000 - i * 100, // slot_14 is oldest (48600), slot_0 is newest (50000)
        value: { report: makePlannerReport(`p1-${i}`), balances: {} },
      }));
      const seededP2 = Array.from({ length: 2 }, (_, i) => ({
        key: `route:fp2.ch2:other_${i}`,
        profileId: p2.id,
        savedAtMs: 1_000 + i, // even older than p1, must NOT be evicted by p1's per-profile cap
        value: { report: makePlannerReport(`p2-${i}`), balances: {} },
      }));
      storage.set("mi2.simCache.v53.planner", JSON.stringify([...seededP1, ...seededP2]));

      const cache = await import("../simCache");
      const newKey = "route:fp1.ch1:slot_new";
      cache.storePlanner(newKey, p1, makePlannerReport("p1-new"));

      // p1 had 15 entries + 1 new = 16 -> while loop must evict the 4 oldest savedAtMs (slot_11..slot_14),
      // keeping slot_0..slot_10 (11 entries) + slot_new (1 entry) = 12 total!
      for (let i = 11; i < 15; i += 1) {
        expect(cache.lookupPlanner(`route:fp1.ch1:slot_${i}`, p1)).toBeNull();
      }
      for (let i = 0; i < 11; i += 1) {
        expect(cache.lookupPlanner(`route:fp1.ch1:slot_${i}`, p1)?.report.warnings).toEqual([
          `p1-${i}`,
        ]);
      }
      expect(cache.lookupPlanner(newKey, p1)?.report.warnings).toEqual(["p1-new"]);

      // p2's entries remain completely untouched.
      expect(cache.lookupPlanner("route:fp2.ch2:other_0", p2)).not.toBeNull();
      expect(cache.lookupPlanner("route:fp2.ch2:other_1", p2)).not.toBeNull();
    });
  });

  describe("3. simScheduler.ts: beginBackgroundSim enforces hasActiveForegroundSim guard", () => {
    it("no-ops while foreground sim holds priority and never disturbs later background owners", () => {
      resetSimScheduler();
      const observed: Array<string | null> = [];
      const unsub = subscribeBackgroundSimKey((k) => observed.push(k));

      const releaseFg = acquireForegroundSim();
      expect(hasActiveForegroundSim()).toBe(true);

      const blockedRelease = beginBackgroundSim("rk:should-not-publish");
      expect(getActiveBackgroundSimKey()).toBeNull();
      expect(observed).toEqual([]);

      releaseFg();
      expect(hasActiveForegroundSim()).toBe(false);

      const realRelease = beginBackgroundSim("rk:real-bg");
      expect(getActiveBackgroundSimKey()).toBe("rk:real-bg");
      expect(observed).toEqual(["rk:real-bg"]);

      // Calling the stale no-op release from the blocked attempt must NOT clear the active background sim.
      blockedRelease();
      expect(getActiveBackgroundSimKey()).toBe("rk:real-bg");

      realRelease();
      expect(getActiveBackgroundSimKey()).toBeNull();
      unsub();
    });
  });

  describe("4. types.ts: ChainNodeOverride.compost_override 3-state semantics", () => {
    it("preserves distinct undefined (inherit), null (force-disable), and string (explicit compost) JSON forms", () => {
      const inherit: ChainNodeOverride = {};
      const disabled: ChainNodeOverride = { compost_override: null };
      const explicit: ChainNodeOverride = { compost_override: "MelvorBase:Compost" };

      expect(JSON.parse(JSON.stringify(inherit))).toEqual({});
      expect("compost_override" in JSON.parse(JSON.stringify(inherit))).toBe(false);
      expect(JSON.parse(JSON.stringify(disabled))).toEqual({ compost_override: null });
      expect(JSON.parse(JSON.stringify(explicit))).toEqual({
        compost_override: "MelvorBase:Compost",
      });
    });
  });

  describe("5. updater.ts: manual-restart fallback when relaunch() resolves without terminating", () => {
    it("transitions from restarting to phase:'restart' error fallback and unlocks subsequent update checks", async () => {
      vi.resetModules();
      vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("offline")));

      const relaunch = vi.fn(async () => {});
      const close = vi.fn(async () => {});
      const check = vi.fn().mockResolvedValue({
        version: "0.2.5",
        currentVersion: "0.2.4",
        body: "Release notes",
        downloadAndInstall: vi.fn(async (emit: (e: { event: string }) => void) => {
          emit({ event: "Finished" });
        }),
        close,
      });

      vi.doMock("../ipc", () => ({ isTauriRuntime: () => true }));
      vi.doMock("@tauri-apps/api/app", () => ({ getVersion: async () => "0.2.4" }));
      vi.doMock("@tauri-apps/plugin-process", () => ({ relaunch }));
      vi.doMock("@tauri-apps/plugin-updater", () => ({ check }));

      const updater = await import("../updater");
      const avail = await updater.checkForOtaUpdate();
      expect(avail.status).toBe("available");

      const states: Array<{ status: string; phase?: string }> = [];
      const result = await updater.downloadAndInstallOtaUpdate("0.2.5", (s) => {
        states.push({ status: s.status, phase: s.status === "error" ? s.phase : undefined });
      });

      expect(relaunch).toHaveBeenCalledTimes(1);
      expect(close).toHaveBeenCalledTimes(1);
      expect(states.map((s) => s.status)).toEqual([
        "downloading",
        "installing",
        "restarting",
        "error",
      ]);
      expect(states[states.length - 1]).toEqual({ status: "error", phase: "restart" });
      expect(result).toMatchObject({
        status: "error",
        phase: "restart",
        version: "0.2.5",
        currentVersion: "0.2.4",
        message: expect.stringMatching(/reopen|restart/i),
      });

      // Because isInstalling was reset in finally, a follow-up check is NOT blocked.
      check.mockResolvedValueOnce(null);
      const nextCheck = await updater.checkForOtaUpdate();
      expect(nextCheck.status).toBe("up-to-date");
    });
  });

  describe("6. App.tsx (R15-F5): prewarmRefreshRef clears on previewLocked or fingerprint change", () => {
    it("clears prewarmRefreshRef when previewLocked changes during a forced refresh so forceRefresh does not leak or inflate toast counts", async () => {
      vi.resetModules();
      const catalog = makeMinimalCatalog("app-r15-f5");
      const profile = createDefaultProfile("hero-r15", "Hero", catalog);
      const syncStatus: SyncStatusDto = {
        synced: true,
        patch_updated: false,
        install: null,
        fingerprint: catalog.fingerprint,
        cache_dir: "/tmp/cache",
        icons_cached: 0,
        item_count: 0,
        skill_count: catalog.skills.length,
        enemy_count: 0,
        dungeon_count: 0,
        message: "Synced",
        unmodeled_schema_warnings: [],
        tier1_stats: catalog.tier1_stats,
        synced_at_epoch_ms: 1700000000000,
      };

      const prewarmCalls: RankingRequest[] = [];
      const pendingPrewarmResolvers: Array<(rows: SkillRankingRow[]) => void> = [];
      let holdNextRefresh = false;

      const invokeMock = vi.fn((cmd: string, args?: { req?: RankingRequest }) => {
        if (cmd === "get_sync_status") return Promise.resolve(syncStatus);
        if (cmd === "get_catalog_index") return Promise.resolve(catalog);
        if (cmd === "list_profiles") {
          return Promise.resolve([
            {
              id: profile.id,
              name: profile.name,
              updated_at_epoch_ms: profile.updated_at_epoch_ms,
              is_demo: false,
              source_save_path: null,
            },
          ]);
        }
        if (cmd === "load_profile") return Promise.resolve(profile);
        if (cmd === "detect_local_save") return Promise.resolve(null);
        if (cmd === "load_sim_cache_bucket") return Promise.resolve(null);
        if (cmd === "save_sim_cache_bucket") return Promise.resolve(undefined);
        if (cmd === "cancel_sim") return Promise.resolve(undefined);
        if (cmd === "prewarm_skill_rankings" && args?.req) {
          prewarmCalls.push(args.req);
          if (holdNextRefresh && args.req.force_refresh) {
            return new Promise<SkillRankingRow[]>((resolve) => {
              pendingPrewarmResolvers.push(resolve);
            });
          }
          return Promise.resolve([]);
        }
        if (cmd === "rank_skills" || cmd === "rank_skill_activities") return Promise.resolve([]);
        return Promise.resolve(null);
      });

      vi.doMock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
      vi.doMock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
      vi.doMock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

      const { clearSimCache } = await import("../simCache");
      clearSimCache();
      const { App } = await import("../../App");

      const view = render(React.createElement(App));
      try {
        // Wait for startup prewarm (4 Gold & XP ranking jobs) to settle.
        await waitFor(() => expect(prewarmCalls.length).toBeGreaterThanOrEqual(4), {
          timeout: 4000,
        });

        // Open Simulation Settings and start a forced refresh, holding its first request in flight.
        prewarmCalls.length = 0;
        holdNextRefresh = true;
        fireEvent.click(screen.getByRole("button", { name: "Simulation Settings" }));
        fireEvent.click(
          await screen.findByRole("button", { name: "Refresh background estimates" }),
        );

        await waitFor(() => expect(prewarmCalls.length).toBe(1));
        expect(prewarmCalls[0].force_refresh).toBe(true);
        expect(prewarmCalls[0].preview_locked).toBe(false);

        // Re-open Simulation Settings and toggle Preview Locked (What-If) while the forced refresh is in flight.
        holdNextRefresh = false;
        fireEvent.click(screen.getByRole("button", { name: "Simulation Settings" }));
        const previewToggle = await screen.findByLabelText("Preview Locked (What-If)");
        fireEvent.click(previewToggle);

        // Release the cancelled forced-refresh request.
        act(() => {
          while (pendingPrewarmResolvers.length > 0) {
            pendingPrewarmResolvers.shift()?.([]);
          }
        });

        // Wait for the new non-forced previewLocked=true prewarm to run its 4 jobs.
        await waitFor(
          () => expect(prewarmCalls.filter((c) => c.preview_locked === true).length).toBe(4),
          { timeout: 4000 },
        );

        // None of the previewLocked=true calls may leak force_refresh = true!
        const previewLockedCalls = prewarmCalls.filter((c) => c.preview_locked === true);
        expect(previewLockedCalls.every((c) => !c.force_refresh)).toBe(true);

        // And no "Refreshed N Gold & XP background estimates" toast should appear.
        expect(screen.queryByText(/Refreshed \d+ Gold & XP background estimates/i)).toBeNull();

        // Also test fingerprint change while a forced refresh is paused by a foreground sim:
        // Start a forced refresh on previewLocked=true, hold step 1, pause with foreground sim,
        // edit the profile (changing Time/Weather -> new fingerprint), then release foreground sim.
        // Settings popover stayed open after toggling Preview Locked, so Refresh button is already visible.
        prewarmCalls.length = 0;
        holdNextRefresh = true;
        fireEvent.click(
          await screen.findByRole("button", { name: "Refresh background estimates" }),
        );
        await waitFor(() => expect(prewarmCalls.length).toBe(1));
        expect(prewarmCalls[0].force_refresh).toBe(true);

        const { acquireForegroundSim: acquireFg } = await import("../simScheduler");
        let releaseFg!: () => void;
        act(() => {
          releaseFg = acquireFg();
        });
        act(() => {
          while (pendingPrewarmResolvers.length > 0) {
            pendingPrewarmResolvers.shift()?.([]);
          }
        });

        // Edit profile fingerprint (switch to Profile tab and bump Woodcutting level).
        holdNextRefresh = false;
        fireEvent.click(screen.getByRole("tab", { name: /Profile/i }));
        const levelInput = await screen.findByLabelText(/Woodcutting level/i);
        fireEvent.change(levelInput, { target: { value: "55" } });

        // Release foreground sim so prewarm resumes for the edited profile (level 55).
        act(() => {
          releaseFg();
        });

        await waitFor(
          () =>
            expect(
              prewarmCalls.filter(
                (c) => c.profile.skills["MelvorBase:Woodcutting"]?.level === 55,
              ).length,
            ).toBe(4),
          { timeout: 4000 },
        );

        const editedCalls = prewarmCalls.filter(
          (c) => c.profile.skills["MelvorBase:Woodcutting"]?.level === 55,
        );
        expect(editedCalls.every((c) => !c.force_refresh)).toBe(true);
        expect(screen.queryByText(/Refreshed \d+ Gold & XP background estimates/i)).toBeNull();
      } finally {
        view.unmount();
      }
    });
  });
});
