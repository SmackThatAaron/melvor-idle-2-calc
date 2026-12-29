import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { version as bundledVersion } from "../../package.json";
import { App } from "../App";
import { observedTraining, recordTrainingImport } from "../test/importedTraining";
import {
  buildRankingsCacheKey,
  clearSimCache,
  getCachedRankings,
} from "../lib/simCache";
import { acquireForegroundSim, resetSimScheduler } from "../lib/simScheduler";
import type {
  CatalogIndexDto,
  ChainRequest,
  PlayerProfile,
  SkillRankingRow,
  SyncStatusDto,
} from "../lib/types";
import { createDefaultProfile, createEmptySkillLoadout } from "../lib/types";

const mockInvoke = vi.fn();
const mockListen = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

type EventHandler = (event: { payload: unknown }) => void;
let eventListeners: Map<string, Set<EventHandler>>;

function emitEvent(name: string, payload: unknown) {
  const set = eventListeners.get(name);
  if (!set) return;
  for (const h of [...set]) h({ payload });
}

function makeCatalog(md5 = "sync-md5-v1"): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1024,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: md5,
      pck_entry_count: 200,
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

function makeSyncStatus(catalog: CatalogIndexDto, patchUpdated = false): SyncStatusDto {
  return {
    synced: true,
    patch_updated: patchUpdated,
    install: null,
    fingerprint: catalog.fingerprint,
    cache_dir: "/tmp/cache",
    icons_cached: 0,
    item_count: catalog.items.length,
    skill_count: catalog.skills.length,
    enemy_count: catalog.enemies.length,
    dungeon_count: catalog.dungeons.length,
    unmodeled_schema_warnings: [],
    tier1_stats: catalog.tier1_stats,
    synced_at_epoch_ms: 1700000000000,
    message: "Synced cleanly.",
  };
}

function makeRankingRows(targetId: string, displayName: string, gpPerHr: number): SkillRankingRow[] {
  return [
    {
      target: { SkillAction: { Hunting: { animal_id: targetId } } },
      skill_id: "MelvorBase:Hunting",
      target_id: targetId,
      display_name: displayName,
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: gpPerHr,
      effective_target_xp_per_hr: 12_000,
      total_combined_xp_per_hr: 12_000,
      step_only_xp_per_hr: 12_000,
      step_only_gp_per_hr: gpPerHr,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      rank_score: gpPerHr,
    },
  ];
}

function stubMemoryLocalStorage(initial?: Record<string, string>) {
  const map = new Map<string, string>(Object.entries(initial ?? {}));
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
    removeItem: (key: string) => {
      map.delete(key);
    },
  });
  return map;
}

describe("App startup hydration, Steam sync, cancel preservation, and prewarm retention", () => {
  beforeEach(() => {
    eventListeners = new Map();
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockListen.mockImplementation(async (eventName: string, cb: EventHandler) => {
      let set = eventListeners.get(eventName);
      if (!set) {
        set = new Set();
        eventListeners.set(eventName, set);
      }
      set.add(cb);
      return () => {
        set?.delete(cb);
      };
    });
  });

  it("defers setCatalog until disk cache hydration finishes so views hit hydrated cache with zero premature simulations", async ({
    onTestFinished,
  }) => {
    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    stubMemoryLocalStorage({
      "mi2.resumeAfterUpdate.v1": JSON.stringify({
        version: bundledVersion,
        tab: "rankings",
        profileId: "hero-disk",
      }),
    });
    onTestFinished(() => {
      delete win.__TAURI_INTERNALS__;
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog("disk-hydrated-md5");
    const profile = createDefaultProfile("hero-disk", "Disk Hero", catalog);
    const moneyKey = buildRankingsCacheKey(
      {
        profile,
        skill_id: null,
        objective: "TrueNetGpPerHr",
        schedule_aware: false,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: true,
        include_craft_ups: true,
      },
      catalog,
    );
    const hydratedRows = makeRankingRows("MelvorBase:DiskStag", "Disk Cached Stag", 55_000);
    const hydratedPayload = JSON.stringify([
      {
        key: moneyKey,
        profileId: profile.id,
        savedAtMs: Date.now(),
        value: hydratedRows,
      },
    ]);

    const pendingBuckets: Array<{ bucket: string; resolve: (raw: string | null) => void }> = [];
    let catalogLoaded = false;
    let profileLoaded = false;
    let rankingStarts = 0;
    let prewarmStarts = 0;

    mockInvoke.mockImplementation((cmd: string, args?: { bucket?: string }) => {
      if (cmd === "load_sim_cache_bucket") {
        return new Promise<string | null>((resolve) => {
          pendingBuckets.push({ bucket: args?.bucket ?? "", resolve });
        });
      }
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog));
      if (cmd === "get_catalog_index") {
        catalogLoaded = true;
        return Promise.resolve(catalog);
      }
      if (cmd === "list_profiles") {
        return Promise.resolve([
          { id: profile.id, name: profile.name, gamemode: "Normal", total_level: 10, gp: 0 },
        ]);
      }
      if (cmd === "load_profile") {
        profileLoaded = true;
        return Promise.resolve(profile);
      }
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "start_skill_rankings") {
        rankingStarts += 1;
        return Promise.resolve({ job_id: rankingStarts });
      }
      if (cmd.startsWith("prewarm_")) {
        prewarmStarts += 1;
        return Promise.resolve([]);
      }
      return Promise.resolve(null);
    });

    render(<App />);

    // Wait for get_catalog_index and load_profile to complete while disk cache buckets are STILL pending
    await waitFor(() => {
      expect(catalogLoaded).toBe(true);
      expect(profileLoaded).toBe(true);
      expect(pendingBuckets.length).toBeGreaterThan(0);
    });

    // Give effects a tick: NO premature rankings scan or prewarm may have started before cache hydration!
    await new Promise((r) => setTimeout(r, 30));
    expect(rankingStarts).toBe(0);
    expect(prewarmStarts).toBe(0);

    // Now finish disk cache hydration with cached Money Guide rows
    await act(async () => {
      for (const b of pendingBuckets) {
        b.resolve(b.bucket.endsWith("_rankings") ? hydratedPayload : null);
      }
    });

    // RankingsView must immediately display the disk-cached row with ZERO foreground start_skill_rankings!
    expect(await screen.findByTestId("ranking-row-MelvorBase:DiskStag")).toBeInTheDocument();
    expect(rankingStarts).toBe(0);
  });

  it("discards training measurements across different saves, game versions, manual XP edits and rollbacks", () => {
    const catalog = makeCatalog();
    const id = "MelvorBase:Hunting";
    const clock = id + "TotalTimeSpent";
    const before = createDefaultProfile("save_a", "A", catalog);
    before.source_save_version = 1;
    before.simple_statistics = { [clock]: 1000 };
    before.skills[id] = { level: 1, xp: 1 };
    const after = structuredClone(before);
    after.simple_statistics = { [clock]: 3_601_000 };
    after.skills[id].xp = 11;
    const baseline = recordTrainingImport(null, before, catalog);
    const result = recordTrainingImport(baseline, after, catalog);
    expect(observedTraining(result, after, catalog, id)).toEqual({ xp: 10, hours: 1, combatClock: false });
    expect(recordTrainingImport(result, after, catalog)).toBe(result);
    const other = { ...after, id: "save_b" };
    const version = makeCatalog("updated");
    expect(observedTraining(recordTrainingImport(baseline, other, catalog), other, catalog, id)).toBeUndefined();
    expect(observedTraining(recordTrainingImport(baseline, after, version), after, version, id)).toBeUndefined();
    expect(observedTraining(recordTrainingImport(result, before, catalog), before, catalog, id)).toBeUndefined();
    expect(observedTraining(result, other, catalog, id)).toBeUndefined();
    expect(observedTraining(result, after, version, id)).toBeUndefined();
    after.skills[id].xp++;
    expect(observedTraining(result, after, catalog, id)).toBeUndefined();
    expect(observedTraining(recordTrainingImport(result, after, catalog), after, catalog, id)).toBeUndefined();
  });

  it("uses one combat timer across styles and skips skills without a timer", () => {
    const catalog = makeCatalog();
    const add = (name: string, is_combat: boolean) => {
      const id = "MelvorBase:" + name;
      catalog.skills.push({ ...catalog.skills[0], id, display_name: name, is_combat });
      return id;
    };
    const attack = add("Attack", true);
    const strength = add("Strength", true);
    const farm = add("Farming", false);
    const clock = "MelvorBase:CombatTotalTimeSpent";
    const before = createDefaultProfile("save_a", "A", catalog);
    before.source_save_version = 1;
    before.simple_statistics = { [clock]: 0 };
    const after = structuredClone(before);
    after.simple_statistics = { [clock]: 900_000 };
    after.skills[attack].xp += 250;
    after.skills[strength].xp += 500;
    after.skills[farm].xp += 20;
    const base = recordTrainingImport(null, before, catalog);
    const result = recordTrainingImport(base, after, catalog);
    expect(observedTraining(result, after, catalog, attack)).toEqual({ xp: 250, hours: 0.25, combatClock: true });
    expect(observedTraining(result, after, catalog, strength)).toEqual({ xp: 500, hours: 0.25, combatClock: true });
    expect(observedTraining(result, after, catalog, "MelvorBase:Combat"))
      .toEqual({ xp: 750, hours: 0.25, combatClock: true });
    const edited = structuredClone(after);
    edited.skills[strength].xp += 1;
    expect(observedTraining(result, edited, catalog, "MelvorBase:Combat")).toBeUndefined();
    expect(observedTraining(result, after, catalog, farm)).toBeUndefined();
    expect(recordTrainingImport(result, { ...after, simple_statistics: { [clock]: NaN } }, catalog)).toBeNull();
  });

  it("forwards only the latest imported profile to the simulator without showing import comparisons", async ({ onTestFinished }) => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const skill = "MelvorBase:Woodcutting";
    const clock = skill + "TotalTimeSpent";
    const original = createDefaultProfile("save_clock", "Clock", catalog);
    original.source_save_path = "/saves/clock.sav";
    original.source_save_version = 1;
    original.simple_statistics = { [clock]: 10_000 };
    original.skills[skill] = { xp: 10, level: 1 };
    let imported = original;
    let jobs = 0;
    stubMemoryLocalStorage({});
    onTestFinished(() => { vi.unstubAllGlobals(); });
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status" || cmd === "sync_steam_data") return makeSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [{ id: original.id, name: original.name, total_level: 2 }];
      if (cmd === "load_profile") return original;
      if (cmd === "discover_local_saves") return [
        { path: original.source_save_path, header: { uuid: "other" } },
        { path: "/saves/clock-new.sav", header: { uuid: "clock" } },
        { path: "/saves/clock-old.sav", header: { uuid: "clock" } },
      ];
      if (cmd === "import_local_save") return { profile: imported, warnings: [] };
      if (cmd === "start_skill_rankings") return { job_id: ++jobs };
      if (cmd === "prewarm_skill_rankings") return [];
      return null;
    });
    render(<App />);
    await screen.findByRole("region", { name: "Woodcutting training methods" });
    expect(screen.queryByText(/Between imports/)).toBeNull();
    const rankingCalls = () =>
      mockInvoke.mock.calls.filter(([cmd]) => cmd === "start_skill_rankings");
    const importCalls = () =>
      mockInvoke.mock.calls.filter(([cmd]) => cmd === "import_local_save");
    await waitFor(() => {
      expect(rankingCalls().length).toBeGreaterThan(0);
    });
    expect(rankingCalls()[0][1].req.profile.skills[skill]).toEqual({ xp: 10, level: 1 });
    expect(importCalls()[0]?.[1]).toEqual({ path: "/saves/clock-new.sav", save_to_profiles: false });
    expect(mockInvoke).toHaveBeenCalledWith("save_profile", { profile: expect.objectContaining({ id: original.id }) });
    const importsBefore = importCalls().length;
    const callsBefore = rankingCalls().length;
    imported = structuredClone(original);
    imported.skills[skill] = { xp: 610, level: 6 };
    imported.simple_statistics = { [clock]: 1_810_000 };
    await user.click(screen.getByRole("button", { name: /Sync from Steam/i }));
    await waitFor(() => {
      expect(importCalls().length).toBeGreaterThan(importsBefore);
      expect(rankingCalls().length).toBeGreaterThan(callsBefore);
    });
    expect(screen.queryByText(/Between imports/)).toBeNull();
    const postReimportCalls = rankingCalls().slice(callsBefore);
    expect(postReimportCalls.length).toBeGreaterThan(0);
    for (const [, args] of postReimportCalls) {
      expect(args.req.profile.skills[skill]).toEqual({ xp: 610, level: 6 });
      expect(args.req.profile.simple_statistics?.[clock]).toBe(1_810_000);
      expect(args.req.profile).not.toHaveProperty("trainingImports");
      expect(args.req).not.toHaveProperty("observed");
    }
  });

  it("retires quoted gear and schedule on same-ID reimport, including after reopening the calculator", async ({ onTestFinished }) => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const original = createDefaultProfile("save_quote", "Quote", catalog);
    original.source_save_path = "/saves/quote.sav";
    original.owned_pool.owned_items = ["OldHat"];
    original.afk_schedule = { Repeating: [6, 6, 12] };
    const replacement = createDefaultProfile(original.id, original.name, catalog);
    replacement.source_save_path = original.source_save_path;
    replacement.afk_schedule = { Repeating: [12, 12] };
    let profile = original;
    stubMemoryLocalStorage({
      "mi2.resumeAfterUpdate.v1": JSON.stringify({ version: bundledVersion, tab: "rankings", profileId: original.id }),
    });
    onTestFinished(() => { vi.unstubAllGlobals(); });
    const requests: ChainRequest[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args?: { req: ChainRequest }) => {
      if (cmd === "get_sync_status") return makeSyncStatus(catalog);
      if (cmd === "sync_steam_data") return makeSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [{ id: profile.id, name: profile.name, gamemode: "Normal", total_level: 2, gp: 0 }];
      if (cmd === "load_profile") return profile;
      if (cmd === "discover_local_saves") return [{ path: original.source_save_path }];
      if (cmd === "import_local_save") return { profile, warnings: [] };
      if (cmd === "start_skill_rankings") return { job_id: 1 };
      if (cmd === "prewarm_skill_rankings") return [];
      if (cmd === "start_chain_sim") {
        requests.push(args!.req);
        return { job_id: requests.length + 1 };
      }
      return null;
    });
    render(<App />);
    await waitFor(() => expect(mockInvoke.mock.calls.some(([cmd]) => cmd === "start_skill_rankings")).toBe(true));
    const [row] = makeRankingRows("Stag", "Quoted Stag", 100);
    row.recommended_loadout = { ...createEmptySkillLoadout(), equipment: { Head: "OldHat" } };
    row.loadout_node_key = "root";
    row.calculator_settings = {
      mode: { TargetQuantity: 37 }, objective: "TrueNetGpPerHr", denominator: "WallClockMax",
      progression_mode: "Dynamic", afk_schedule: original.afk_schedule, steady_state_hours: 8,
      preview_locked: false, fund_gp: true,
    };
    act(() => emitEvent("rankings:complete", { job_id: 1, total_rows: 1, rows: [row] }));
    await user.click(await screen.findByTestId("ranking-row-Stag"));
    await waitFor(() => expect(requests[0]?.node_overrides?.root?.loadout).toEqual(row.recommended_loadout));
    expect(requests[0].afk_schedule).toEqual(original.afk_schedule);

    profile = structuredClone(original);
    await user.click(screen.getByRole("button", { name: /Sync from Steam/i }));
    await screen.findByText(/no data changes — using cached calculations/i);
    expect(requests.at(-1)?.node_overrides?.root?.loadout).toEqual(row.recommended_loadout);
    expect(requests.at(-1)?.steady_state_hours).toBe(8);

    profile = replacement;
    await user.click(screen.getByRole("button", { name: /Sync from Steam/i }));
    const fresh = () => requests.filter(req => !req.profile.owned_pool.owned_items.includes("OldHat"));
    await waitFor(() => expect(fresh().length).toBeGreaterThan(0));
    const count = fresh().length;
    await user.click(screen.getByRole("tab", { name: /Money Guide/i }));
    await user.click(screen.getByRole("tab", { name: /XP Calculator/i }));
    await waitFor(() => expect(fresh().length).toBeGreaterThan(count));
    for (const req of fresh()) {
      expect(req.target).toEqual(row.target);
      expect(req.mode).toEqual({ TargetQuantity: 37 });
      expect(req.node_overrides).toEqual({});
      expect(req.afk_schedule).toEqual(replacement.afk_schedule);
      expect(req.steady_state_hours).toBeUndefined();
    }
  });

  it("handleSyncSteam lets fresh post-sync simulations complete while GlobalHeader Cancel still stops active runs", async ({
    onTestFinished,
  }) => {
    const user = userEvent.setup();
    stubMemoryLocalStorage({
      "mi2.resumeAfterUpdate.v1": JSON.stringify({
        version: bundledVersion,
        tab: "rankings",
        profileId: "save_uuid-sync",
      }),
    });
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });

    const catalogV1 = makeCatalog("sync-v1");
    const catalogV2 = makeCatalog("sync-v2");
    let revision = 1;

    const makeProfile = (rev: number): PlayerProfile => {
      const base = createDefaultProfile("save_uuid-sync", `Sync Hero v${rev}`, rev === 1 ? catalogV1 : catalogV2);
      base.source_save_path = "/saves/sync.sav";
      base.skills["MelvorBase:Hunting"] = { level: rev === 1 ? 20 : 60, xp: rev === 1 ? 4470 : 273742 };
      return base;
    };

    let nextJobId = 1;
    const startedJobs: Array<{ jobId: number; huntingLevel: number }> = [];
    let cancelAllCalls = 0;

    mockInvoke.mockImplementation(async (cmd: string, args?: { req?: { profile?: PlayerProfile }; channel?: string }) => {
      const cat = revision === 1 ? catalogV1 : catalogV2;
      const prof = makeProfile(revision);
      if (cmd === "get_sync_status") return makeSyncStatus(cat);
      if (cmd === "sync_steam_data") return makeSyncStatus(cat, true);
      if (cmd === "get_catalog_index") return cat;
      if (cmd === "list_profiles") {
        return [{ id: prof.id, name: prof.name, gamemode: "Normal", total_level: 20 * revision, gp: 0 }];
      }
      if (cmd === "load_profile") return prof;
      if (cmd === "discover_local_saves") {
        return [
          {
            path: "/saves/sync.sav",
            steam_id: "76561198000000000",
            file_name: "sync.sav",
            is_backup: false,
            modified_epoch_ms: 1700000000000 + revision * 1000,
            header: {
              uuid: "uuid-sync",
              character_name: prof.name,
              gamemode: "MelvorBase:Normal",
              save_version: 20,
              total_level: 20 * revision,
              tick_timestamp: 100,
            },
          },
        ];
      }
      if (cmd === "import_local_save") return { profile: prof, warnings: [] };
      if (cmd === "start_skill_rankings") {
        const jobId = nextJobId++;
        startedJobs.push({
          jobId,
          huntingLevel: args?.req?.profile?.skills["MelvorBase:Hunting"]?.level ?? 1,
        });
        return { job_id: jobId };
      }
      if (cmd === "prewarm_skill_rankings") return [];
      if (cmd === "cancel_sim") {
        if (args?.channel === "all") cancelAllCalls += 1;
        return { channel: args?.channel ?? "all", new_generation: 1 };
      }
      return null;
    });

    render(<App />);

    // Initial v1 rankings job starts and completes
    await waitFor(() => expect(startedJobs.length).toBeGreaterThanOrEqual(1));
    const job1 = startedJobs[0];
    act(() => {
      emitEvent("rankings:complete", {
        job_id: job1.jobId,
        total_rows: 1,
        rows: makeRankingRows("MelvorBase:StagV1", "V1 Stag", 15_000),
      });
    });
    expect(await screen.findByTestId("ranking-row-MelvorBase:StagV1")).toBeInTheDocument();

    // Advance Steam data & local save to v2 and trigger "Sync from Steam"
    revision = 2;
    await user.click(screen.getByRole("button", { name: /Sync from Steam/i }));

    // Fresh post-sync job for v2 (Hunting Lv 60) must start and STAY ACTIVE (not stopped by simCancelGeneration!)
    await waitFor(() => {
      expect(startedJobs.some((j) => j.huntingLevel === 60)).toBe(true);
    });
    const postSyncJob = startedJobs.find((j) => j.huntingLevel === 60)!;

    // Give React effects a tick to ensure handleSyncSteam did not cancel the fresh post-sync scan
    await new Promise((r) => setTimeout(r, 30));
    expect(cancelAllCalls).toBe(0);
    expect(screen.queryByText(/Scan stopped/i)).not.toBeInTheDocument();

    // Completing the post-sync job MUST render V2 Stag cleanly!
    act(() => {
      emitEvent("rankings:complete", {
        job_id: postSyncJob.jobId,
        total_rows: 1,
        rows: makeRankingRows("MelvorBase:StagV2", "V2 Post-Sync Stag", 88_000),
      });
    });
    expect(await screen.findByTestId("ranking-row-MelvorBase:StagV2")).toBeInTheDocument();

    // Now start a manual Re-Rank and test intentional stop semantics via GlobalHeader Cancel button!
    const refreshBtn = screen.getByRole("button", { name: /Re-Rank/i });
    await user.click(refreshBtn);
    await waitFor(() => expect(startedJobs.length).toBeGreaterThan(postSyncJob.jobId));
    const cancelledJob = startedJobs[startedJobs.length - 1];

    // Emit progress so GlobalHeader displays the active Cancel button
    act(() => {
      emitEvent("rankings:batch", {
        job_id: cancelledJob.jobId,
        completed: 1,
        total: 10,
        rows: [],
      });
    });

    const cancelBtn = await screen.findByRole("button", { name: /Cancel active simulation/i });
    await user.click(cancelBtn);

    expect(cancelAllCalls).toBe(1);
    // Late completion from the intentionally stopped job MUST be ignored
    act(() => {
      emitEvent("rankings:complete", {
        job_id: cancelledJob.jobId,
        total_rows: 1,
        rows: makeRankingRows("MelvorBase:StagLate", "Late Cancelled Stag", 999_000),
      });
    });
    expect(screen.queryByTestId("ranking-row-MelvorBase:StagLate")).not.toBeInTheDocument();
  });

  it("resumes the rest of a forced refresh across foreground work, even on a fully warm profile", async ({ onTestFinished }) => {
    stubMemoryLocalStorage();
    onTestFinished(() => { vi.unstubAllGlobals(); });
    const catalog = makeCatalog("forced-resume");
    const profile = createDefaultProfile("force", "Profile", catalog);
    const user = userEvent.setup();
    const forced: string[] = [];
    let keepGoing!: (rows: SkillRankingRow[]) => void;
    mockInvoke.mockImplementation(async (cmd: string, args) => {
      if (cmd === "get_sync_status") return makeSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [{ id: profile.id, name: profile.name }];
      if (cmd === "load_profile") return profile;
      if (cmd === "discover_local_saves") return [];
      if (cmd === "prewarm_mastery_rush") return { skill_id: args.req.skill_id };
      if (cmd === "prewarm_skill_rankings") {
        if (args.req.force_refresh) {
          forced.push(JSON.stringify([args.req.objective, args.req.skill_id, args.req.use_bank_stock]));
          if (forced.length === 1) return new Promise<SkillRankingRow[]>((resolve) => { keepGoing = resolve; });
          if (forced.length === 3) throw new Error("Test rejection");
        }
        return [];
      }
      return null;
    });
    render(<App />);
    await waitFor(() => expect(mockInvoke.mock.calls.filter(([cmd]) => cmd === "prewarm_skill_rankings")).toHaveLength(4));
    await user.click(screen.getByRole("button", { name: "Simulation Settings" }));
    await user.click(await screen.findByRole("button", { name: "Refresh background estimates" }));
    await waitFor(() => expect(forced).toHaveLength(1));
    let resume!: () => void;
    act(() => { resume = acquireForegroundSim(); });
    await act(async () => { keepGoing([]); });
    expect(forced).toHaveLength(1);
    act(() => { resume(); });
    await waitFor(() => expect(forced).toHaveLength(4));
    expect(new Set(forced).size).toBe(4);
    expect(await screen.findByText(/1 failed, including Money Guide/)).toBeVisible();
    expect(screen.queryByText(/All simulations refreshed/)).toBeNull();
  });

  it("passes canKeepResult to prewarm so foreground preemption preserves completed results while explicit Cancel Prewarm discards them", async ({
    onTestFinished,
  }) => {
    const user = userEvent.setup();
    stubMemoryLocalStorage();
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog("prewarm-keep-md5");
    const profile = createDefaultProfile("hero-keep", "Keep Hero", catalog);
    const combatXpKey = buildRankingsCacheKey(
      {
        profile,
        skill_id: "MelvorBase:Combat",
        objective: "EffectiveTargetXpPerHr",
        schedule_aware: false,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: true,
        include_craft_ups: false,
      },
      catalog,
    );

    const pendingPrewarm: Array<(rows: SkillRankingRow[]) => void> = [];
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") {
        return Promise.resolve([
          { id: profile.id, name: profile.name, gamemode: "Normal", total_level: 10, gp: 0 },
        ]);
      }
      if (cmd === "load_profile") return Promise.resolve(profile);
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "prewarm_skill_rankings") {
        return new Promise<SkillRankingRow[]>((resolve) => {
          pendingPrewarm.push(resolve);
        });
      }
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "prewarm", new_generation: 1 });
      return Promise.resolve(null);
    });

    render(<App />);

    // 1. Prewarm starts its first ranking step (Combat Leveling XP/hr on calculator tab)
    await waitFor(() => expect(pendingPrewarm.length).toBe(1));

    // Preempt prewarm via foreground simulation while profile & catalog remain identical
    let releaseFg!: () => void;
    act(() => {
      releaseFg = acquireForegroundSim();
    });

    // Complete the in-flight prewarm step while paused by foreground -> MUST keep result via canKeepResult!
    await act(async () => {
      pendingPrewarm[0](makeRankingRows("MelvorBase:KeptMob", "Kept After Preempt", 42_000));
    });
    expect(getCachedRankings(combatXpKey)?.value[0]?.target_id).toBe("MelvorBase:KeptMob");

    // 2. Clear cache and release foreground -> prewarm resumes, then user explicitly clicks Cancel Prewarm pill!
    clearSimCache();
    act(() => {
      releaseFg();
    });

    await waitFor(() => expect(pendingPrewarm.length).toBe(2));
    const cancelPill = await screen.findByTestId("prewarm-status-pill");
    await user.click(cancelPill);

    // Complete the explicitly cancelled prewarm step -> MUST NOT keep result!
    await act(async () => {
      pendingPrewarm[1](makeRankingRows("MelvorBase:CancelledMob", "Should Discard", 11_000));
    });
    expect(getCachedRankings(combatXpKey)).toBeNull();
  });

  it("awaits in-flight cancel_sim(prewarm) before starting the next prewarm and prevents superseded prewarms from keeping stale results", async ({
    onTestFinished,
  }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog("prewarm-race-md5");
    const profile = createDefaultProfile("hero-race", "Race Hero", catalog);
    // The calculator can launch its own foreground training scan during startup.
    stubMemoryLocalStorage({
      "mi2.resumeAfterUpdate.v1": JSON.stringify({
        version: bundledVersion,
        tab: "profile",
        profileId: profile.id,
      }),
    });
    const combatXpKey = buildRankingsCacheKey(
      {
        profile,
        skill_id: "MelvorBase:Combat",
        objective: "EffectiveTargetXpPerHr",
        schedule_aware: false,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: true,
        include_craft_ups: false,
      },
      catalog,
    );

    const pendingPrewarm: Array<(rows: SkillRankingRow[]) => void> = [];
    const pendingCancels: Array<() => void> = [];
    let holdNextCancel = false;

    mockInvoke.mockImplementation((cmd: string, args?: { channel?: string }) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") {
        return Promise.resolve([
          { id: profile.id, name: profile.name, gamemode: "Normal", total_level: 10, gp: 0 },
        ]);
      }
      if (cmd === "load_profile") return Promise.resolve(profile);
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "prewarm_skill_rankings") {
        return new Promise<SkillRankingRow[]>((resolve) => {
          pendingPrewarm.push(resolve);
        });
      }
      if (cmd === "cancel_sim" && args?.channel === "prewarm") {
        if (holdNextCancel) {
          holdNextCancel = false;
          return new Promise((resolve) => {
            pendingCancels.push(() => resolve({ channel: "prewarm", new_generation: 2 }));
          });
        }
        return Promise.resolve({ channel: "prewarm", new_generation: 1 });
      }
      return Promise.resolve(null);
    });

    await act(async () => {
      render(<App />);
    });
    expect(pendingPrewarm).toHaveLength(1);

    // Pause prewarm with a slow cancel_sim("prewarm"), then release foreground quickly
    holdNextCancel = true;
    let releaseFg!: () => void;
    act(() => {
      releaseFg = acquireForegroundSim();
    });
    expect(pendingCancels.length).toBe(1);

    act(() => {
      releaseFg();
    });

    // Let the scheduler resume while cancel_sim("prewarm") is still pending.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(120);
    });
    expect(pendingPrewarm).toHaveLength(1);

    // Once cancel_sim("prewarm") settles, the resumed prewarm starts cleanly
    await act(async () => {
      pendingCancels[0]();
    });
    expect(pendingPrewarm).toHaveLength(2);

    // 2. Now pause prewarm #2 via foreground, and resolve the OLD superseded prewarm #1:
    //    prewarm #1 was superseded (not the currently paused seq #2), so its stale result MUST be discarded!
    let releaseFg2!: () => void;
    act(() => {
      releaseFg2 = acquireForegroundSim();
    });
    await act(async () => {
      pendingPrewarm[0](makeRankingRows("MelvorBase:StalePrewarm1", "Stale Prewarm 1", 9_999));
    });
    expect(getCachedRankings(combatXpKey)).toBeNull();

    // Completing the actually-paused prewarm #2 STILL keeps its result
    await act(async () => {
      pendingPrewarm[1](makeRankingRows("MelvorBase:FreshPrewarm2", "Fresh Prewarm 2", 55_000));
    });
    expect(getCachedRankings(combatXpKey)?.value[0]?.target_id).toBe("MelvorBase:FreshPrewarm2");

    act(() => {
      releaseFg2();
    });
  });
});
