import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App";
import { isMasteryRankSatisfied, syncGuideWithProfile } from "../lib/guideSync";
import { deleteProfile, saveProfile } from "../lib/ipc";
import { foodStats } from "../lib/itemStats";
import { remainingMasterySteps, routeIngredients, rushIngredients } from "../lib/masteryIngredients";
import type { GuideStrategy, PlanStep } from "../lib/planner";
import { prewarmProfileCache } from "../lib/prewarmCache";
import {
  buildRankingsCacheKey,
  clearSimCache,
  initSimCachePersistence,
  setCachedRankings,
} from "../lib/simCache";
import { resetSimScheduler } from "../lib/simScheduler";
import * as updater from "../lib/updater";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  equippedItemQuantityLocal,
  evaluateRequirementsLocal,
  toolbeltEquippedQuantityLocal,
  type CatalogIndexDto,
  type ItemSummaryDto,
  type SkillRankingRow,
  type SyncStatusDto,
} from "../lib/types";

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

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 2048,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "fe-core-md5",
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

function makeSyncStatus(catalog: CatalogIndexDto, synced: boolean, message: string): SyncStatusDto {
  return {
    synced,
    patch_updated: false,
    install: null,
    fingerprint: synced ? catalog.fingerprint : null,
    cache_dir: "/tmp/cache",
    icons_cached: 0,
    item_count: synced ? catalog.items.length : 0,
    skill_count: synced ? catalog.skills.length : 0,
    enemy_count: 0,
    dungeon_count: 0,
    unmodeled_schema_warnings: [],
    tier1_stats: synced ? catalog.tier1_stats : null,
    synced_at_epoch_ms: synced ? 1700000000000 : null,
    message,
  };
}

function makePlanStep(overrides: Partial<PlanStep>): PlanStep {
  return {
    activity_id: "act:1",
    skill_id: "MelvorBase:Herblore",
    label: "Step",
    setup_key: "setup",
    start_hours: 0,
    finish_hours: 1,
    next_interaction_hours: 1,
    active_hours: 1,
    passive_hours: 0,
    wait_hours: 0,
    actions: 10,
    inputs: {},
    outputs: {},
    currencies_spent: {},
    currencies_gained: {},
    bank_withdrawals: {},
    leftovers: {},
    xp_by_skill: {},
    complete: true,
    ...overrides,
  };
}

describe("Frontend Core hardening regressions", () => {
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

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("ignores delayed startup sync:status synced=false events after a manual sync already succeeded (R14-F2)", async () => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    let currentSynced = false;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") {
        return makeSyncStatus(catalog, currentSynced, currentSynced ? "Synced cleanly." : "Not synced yet.");
      }
      if (cmd === "sync_steam_data") {
        currentSynced = true;
        return makeSyncStatus(catalog, true, "Manual sync complete.");
      }
      if (cmd === "get_catalog_index") {
        return catalog;
      }
      if (cmd === "list_profiles") {
        return [
          {
            id: profile.id,
            name: profile.name,
            schema_version: profile.schema_version,
            total_level: 11,
            is_demo: false,
            updated_at_epoch_ms: 1700000000000,
          },
        ];
      }
      if (cmd === "load_profile") return profile;
      if (cmd === "discover_local_saves") return [];
      if (cmd === "prewarm_skill_rankings") return [];
      if (cmd === "prewarm_mastery_rush") {
        return {
          skill_id: "MelvorBase:Woodcutting",
          skill_name: "Woodcutting",
          total_points: 10,
          earned_points: 0,
          earned_percent: 0,
          completed_task_count: 0,
          total_task_count: 0,
          has_saved_task_progress: false,
          all_ranks: [],
          points_needed: 0,
          can_reach_target: true,
          total_rush_hours: 0,
          rush_points_gained: 0,
          recommended_steps: [],
          all_tasks: [],
        };
      }
      return null;
    });

    render(<App />);

    // Initial setup prompt appears while unsynced; trigger manual Steam sync.
    const detectBtn = await screen.findByRole("button", { name: "Detect game" });
    await user.click(detectBtn);

    // Wait for manual sync to succeed and switch to synced UI (setup screen gone).
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Detect game" })).not.toBeInTheDocument();
    });

    // Open Profile tab to inspect Sync Status indicator directly.
    await user.click(screen.getByRole("tab", { name: /Profile & Loadouts/ }));
    await waitFor(() => {
      expect(screen.queryByText(/Delayed startup failure/)).not.toBeInTheDocument();
    });

    // Emit a delayed startup sync:status event with synced: false.
    await act(async () => {
      emitEvent(
        "sync:status",
        makeSyncStatus(catalog, false, "Delayed startup failure"),
      );
    });

    // UI must NOT regress to the stale synced=false startup message or unsynced state.
    expect(screen.queryByText(/Delayed startup failure/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Detect game" })).not.toBeInTheDocument();
  });

  it("cancels sims, flushes debounced simCache disk writes before OTA install, and clears stale save error after manual save", async ({
    onTestFinished,
  }) => {
    const win = window as unknown as Record<string, unknown>;
    win.__TAURI_INTERNALS__ = {};
    onTestFinished(() => {
      delete win.__TAURI_INTERNALS__;
    });

    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profile = createDefaultProfile("ota-hero", "OTA Hero", catalog);
    const callOrder: string[] = [];
    let failSave = true;

    const checkSpy = vi.spyOn(updater, "checkForOtaUpdate").mockResolvedValue({
      status: "available",
      version: "0.1.32",
      currentVersion: "0.1.31",
      notes: "Hotfix release",
      pubDate: "2027-01-02",
      releaseNotes: [
        {
          version: "0.1.32",
          date: "2027-01-02",
          title: "Hotfix release",
          highlights: ["Safe restart flush"],
        },
      ],
    });
    const installSpy = vi
      .spyOn(updater, "downloadAndInstallOtaUpdate")
      .mockImplementation(async (version) => {
        callOrder.push("downloadAndInstallOtaUpdate");
        return {
          status: "restarting",
          version,
          currentVersion: "0.1.31",
        };
      });

    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return makeSyncStatus(catalog, true, "Synced.");
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: profile.id,
            name: profile.name,
            schema_version: profile.schema_version,
            total_level: 11,
            is_demo: false,
            updated_at_epoch_ms: 1700000000000,
          },
        ];
      }
      if (cmd === "load_profile") return profile;
      if (cmd === "discover_local_saves") return [];
      if (cmd === "load_sim_cache_bucket") return null;
      if (cmd === "save_sim_cache_bucket") {
        callOrder.push("save_sim_cache_bucket");
        return null;
      }
      if (cmd === "cancel_sim") {
        callOrder.push(`cancel_sim:${String(args?.channel)}`);
        return { channel: args?.channel ?? "all", new_generation: 2 };
      }
      if (cmd === "save_profile") {
        if (failSave) throw new Error("Disk busy");
        return {
          id: profile.id,
          name: profile.name,
          schema_version: profile.schema_version,
          total_level: 11,
          is_demo: false,
          updated_at_epoch_ms: 1700000001000,
        };
      }
      if (cmd === "prewarm_skill_rankings") return [];
      if (cmd === "prewarm_mastery_rush") {
        return {
          skill_id: "MelvorBase:Woodcutting",
          skill_name: "Woodcutting",
          total_points: 10,
          earned_points: 0,
          earned_percent: 0,
          completed_task_count: 0,
          total_task_count: 0,
          has_saved_task_progress: false,
          all_ranks: [],
          points_needed: 0,
          can_reach_target: true,
          total_rush_hours: 0,
          rush_points_gained: 0,
          recommended_steps: [],
          all_tasks: [],
        };
      }
      return null;
    });

    await initSimCachePersistence();
    render(<App />);

    // Wait for initial profile & catalog hydration to settle.
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("get_catalog_index", {});
    });

    // Make profile dirty on Profile tab.
    await user.click(screen.getByRole("tab", { name: /Profile & Loadouts/ }));
    await user.type(await screen.findByLabelText("Profile Name"), " X");

    // Check for updates and trigger a failing save inside UpdateCenter.
    await user.click(screen.getByRole("button", { name: /App updates/ }));
    await user.click(screen.getByRole("button", { name: "Check for updates" }));
    expect(checkSpy).toHaveBeenCalled();
    await screen.findByText("Safe restart flush");

    await user.click(screen.getByRole("button", { name: "Save & restart" }));
    await screen.findByText("Profile save failed");
    expect(installSpy).not.toHaveBeenCalled();

    // Close dialog, fix disk condition, and manually save the profile from ProfileView.
    failSave = false;
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    const saveButtons = screen.getAllByRole("button", { name: /Save Profile/i });
    await user.click(saveButtons[0]);

    // The stale "Profile save failed" badge must clear back to "Update available".
    const updateAvailBtn = await screen.findByRole("button", { name: /Update available/i });
    await user.click(updateAvailBtn);
    await screen.findByText("Safe restart flush");

    // Enqueue a debounced simCache write (150ms timer) right before clicking Install & restart.
    callOrder.length = 0;
    const rkKey = buildRankingsCacheKey(
      { profile, skill_id: null, objective: "TrueNetGpPerHr", schedule_aware: false },
      catalog,
    );
    setCachedRankings(rkKey, profile.id, []);

    await user.click(screen.getByRole("button", { name: /Install & restart/i }));
    await waitFor(() => expect(installSpy).toHaveBeenCalledTimes(1));

    const installIdx = callOrder.indexOf("downloadAndInstallOtaUpdate");
    const cancelIdx = callOrder.indexOf("cancel_sim:all");
    const flushIdx = callOrder.indexOf("save_sim_cache_bucket");
    expect(cancelIdx).toBeGreaterThanOrEqual(0);
    expect(flushIdx).toBeGreaterThanOrEqual(0);
    expect(cancelIdx).toBeLessThan(installIdx);
    expect(flushIdx).toBeLessThan(installIdx);
  });

  it("evaluates acquire: fallback IDs, ammo/bait/trap loadout slots, and negative mastery rank thresholds correctly", () => {
    const profile = createDefaultProfile("guide-sync", "Guide Sync");
    profile.owned_pool.bank_quantities["MelvorBase:CookedShrimp"] = 25;
    profile.owned_pool.bank_quantities["MelvorBase:BronzeArrow"] = 100;
    profile.owned_pool.bank_quantities["MelvorBase:Worm"] = 50;

    const miningLoadout = createEmptySkillLoadout();
    miningLoadout.toolbelt["MelvorBase:MiningTool"] = "MelvorBase:IronPickaxe";

    const combatLoadout = createEmptySkillLoadout();
    combatLoadout.food = {
      item_id: "MelvorBase:CookedShrimp",
      enabled: true,
      depletion_mode: "Deplete",
    };
    combatLoadout.ammo = {
      item_id: "MelvorBase:BronzeArrow",
      enabled: true,
      depletion_mode: "Deplete",
    };

    const fishingLoadout = createEmptySkillLoadout();
    fishingLoadout.bait = {
      item_id: "MelvorBase:Worm",
      enabled: true,
      depletion_mode: "Deplete",
    };

    profile.skill_loadouts["MelvorBase:Mining"] = miningLoadout;
    profile.skill_loadouts["MelvorBase:Combat"] = combatLoadout;
    profile.skill_loadouts["MelvorBase:Fishing"] = fishingLoadout;

    const strategy: GuideStrategy = {
      label: "Fastest",
      route: {
        label: "Fastest",
        hours: 1,
        setup_hours: 0,
        manual_switches: 0,
        next_interaction_hours: 1,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 1,
        trials: 1,
        p10: 1,
        p90: 1,
        warnings: [],
        final_levels: {},
      },
      macro_phases: [
        {
          id: "phase-gear",
          title: "Equip upgrades",
          summary: "",
          kind: "Upgrade",
          start_hours: 0,
          finish_hours: 0,
          duration_hours: 0,
          active_step_start: 0,
          active_step_end: 0,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [
            {
              // No check_items: must extract MelvorBase:IronPickaxe, NOT shop tail MelvorBase:BuyIronPickaxe.
              id: "acquire:MelvorBase:Mining:MelvorBase:MiningTool:MelvorBase:IronPickaxe:shop:MelvorBase:BuyIronPickaxe",
              kind: "Gear",
              label: "Acquire Iron Pickaxe",
              affected_skills: ["MelvorBase:Mining"],
              setup_hours: 0,
              saved_hours: 1,
              net_hours: -1,
              prereq_levels: {},
            },
            {
              id: "acquire:MelvorBase:Combat:food:MelvorBase:CookedShrimp:recipe:MelvorBase:Cooking:MelvorBase:CookShrimp",
              kind: "Gear",
              label: "Acquire Cooked Shrimp",
              affected_skills: ["MelvorBase:Combat"],
              setup_hours: 0,
              saved_hours: 1,
              net_hours: -1,
              prereq_levels: {},
            },
            {
              id: "gear|MelvorBase:Combat|MelvorBase:Ammo|MelvorBase:BronzeArrow",
              kind: "Gear",
              label: "Equip Bronze Arrow",
              affected_skills: ["MelvorBase:Combat"],
              setup_hours: 0,
              saved_hours: 1,
              net_hours: -1,
              prereq_levels: {},
            },
            {
              id: "gear|MelvorBase:Fishing|MelvorBase:FishingBait|MelvorBase:Worm",
              kind: "Gear",
              label: "Equip Worm",
              affected_skills: ["MelvorBase:Fishing"],
              setup_hours: 0,
              saved_hours: 1,
              net_hours: -1,
              prereq_levels: {},
            },
          ],
          passive_directives: [],
        },
      ],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 1,
      active_hours: 1,
      passive_hours: 0,
      is_preview: false,
    };

    const sync = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 99 }, profile, null);
    expect(sync.phaseStatus["phase-gear"]).toBe("done");

    // Negative point_percent_required must never satisfy MasteryGuildRank checks.
    const catalog = makeCatalog();
    catalog.mastery_guild_ranks = [
      {
        id: "MelvorBase:BadRank",
        skill_id: "MelvorBase:Woodcutting",
        display_name: "Bad Rank",
        point_percent_required: -5,
      },
    ];
    expect(
      isMasteryRankSatisfied(profile, "MelvorBase:Woodcutting", "MelvorBase:BadRank", catalog.mastery_guild_ranks),
    ).toBe(false);
    expect(
      evaluateRequirementsLocal(
        [
          {
            is_or: false,
            kind: {
              MasteryGuildRank: {
                skill_id: "MelvorBase:Woodcutting",
                rank_id: "MelvorBase:BadRank",
              },
            },
          },
        ],
        profile,
        catalog,
      ).unlocked,
    ).toBe(false);
  });

  it("retains zero-active-hour passive prep steps in remainingMasterySteps and tolerates float drift in coveredPrep", () => {
    const profile = createDefaultProfile("herblore", "Herblore");
    const passivePrep = makePlanStep({
      activity_id: "farming:MelvorBase:HerbSeed",
      skill_id: "MelvorBase:Farming",
      label: "Grow Herbs",
      start_hours: 0,
      finish_hours: 2,
      next_interaction_hours: 2,
      active_hours: 0,
      passive_hours: 2,
      inputs: { "MelvorBase:HerbSeed": 10 },
      outputs: { "MelvorBase:Herb": 100 },
    });
    const masteryStep = makePlanStep({
      activity_id: "herblore:MelvorBase:Potion",
      skill_id: "MelvorBase:Herblore",
      label: "Brew Potions",
      start_hours: 2,
      finish_hours: 2.5,
      next_interaction_hours: 2.5,
      active_hours: 0.5,
      passive_hours: 0,
      inputs: { "MelvorBase:Herb": 100 },
      outputs: { "MelvorBase:Potion": 100 },
      mastery: { skill_id: "MelvorBase:Herblore", task_ids: ["T1"] },
    });

    const strategy: GuideStrategy = {
      label: "Fastest",
      route: {
        label: "Fastest",
        hours: 2.5,
        setup_hours: 0,
        manual_switches: 1,
        next_interaction_hours: 2,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [passivePrep, masteryStep],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 1,
        trials: 1,
        p10: 2.5,
        p90: 2.5,
        warnings: [],
        final_levels: {},
      },
      macro_phases: [
        {
          id: "phase-mastery",
          title: "Herblore Mastery",
          summary: "",
          kind: "Mastery",
          start_hours: 0,
          finish_hours: 2.5,
          duration_hours: 2.5,
          active_step_start: 0,
          active_step_end: 2,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [
            {
              id: "guild:MelvorBase:HerbloreRank1",
              kind: "MasteryGuild",
              label: "Herblore Rank 1",
              affected_skills: ["MelvorBase:Herblore"],
              setup_hours: 0,
              saved_hours: 0,
              net_hours: 0,
              prereq_levels: {},
            },
          ],
          passive_directives: [],
        },
      ],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 2.5,
      active_hours: 0.5,
      passive_hours: 2,
      is_preview: false,
    };

    const sync = syncGuideWithProfile(strategy, {}, profile, null, {
      "MelvorBase:Herblore": "MelvorBase:HerbloreRank1",
    });
    // R16-F2: passive prep step (passive_hours > 0) must be selected as liveNextAction, not skipped.
    expect(sync.liveNextAction?.step_index).toBe(0);
    expect(sync.liveNextAction?.active_label).toBe("Grow Herbs");

    const remaining = remainingMasterySteps(strategy, sync, profile);
    expect(remaining).toHaveLength(2);
    expect(remaining[0]).toBe(passivePrep);
    expect(remaining[1]).toBe(masteryStep);

    const bom = routeIngredients(remaining, profile, true);
    const seedRow = bom.find((r) => r.id === "MelvorBase:HerbSeed");
    const herbRow = bom.find((r) => r.id === "MelvorBase:Herb");
    expect(seedRow?.missing).toBe(10);
    expect(herbRow?.missing).toBe(100);
    expect([...(herbRow?.sources ?? [])]).toContain("Grow Herbs");

    // Instant 0h shop prep (active_hours: 0, passive_hours: 0) is skipped by liveNextAction,
    // yet remainingMasterySteps still retains it for BOM / coveredPrep.
    const instantShopPrep = makePlanStep({
      activity_id: "shop_buy:MelvorBase:Vial",
      skill_id: "MelvorBase:Shop",
      label: "Buy Vials",
      start_hours: 0,
      finish_hours: 0,
      next_interaction_hours: 0,
      active_hours: 0,
      passive_hours: 0,
      inputs: { "MelvorBase:Token": 5 },
      outputs: { "MelvorBase:Vial": 50 },
    });
    const vialMastery = makePlanStep({
      activity_id: "herblore:MelvorBase:VialPotion",
      skill_id: "MelvorBase:Herblore",
      label: "Brew Vial Potions",
      start_hours: 0,
      finish_hours: 1,
      next_interaction_hours: 1,
      active_hours: 1,
      passive_hours: 0,
      inputs: { "MelvorBase:Vial": 50 },
      outputs: {},
      mastery: { skill_id: "MelvorBase:Herblore", task_ids: ["T_VIAL"] },
    });
    const shopStrategy: GuideStrategy = {
      ...strategy,
      route: { ...strategy.route, steps: [instantShopPrep, vialMastery] },
    };
    const shopSync = syncGuideWithProfile(shopStrategy, {}, profile, null, {
      "MelvorBase:Herblore": "MelvorBase:HerbloreRank1",
    });
    expect(shopSync.liveNextAction?.step_index).toBe(1);
    const shopRemaining = remainingMasterySteps(shopStrategy, shopSync, profile);
    expect(shopRemaining).toEqual([instantShopPrep, vialMastery]);
    const shopBom = routeIngredients(shopRemaining, profile, true);
    expect(shopBom.find((r) => r.id === "MelvorBase:Token")?.missing).toBe(5);
    expect([...(shopBom.find((r) => r.id === "MelvorBase:Vial")?.sources ?? [])]).toContain("Buy Vials");

    // Floating-point demand drift (0.1 + 0.2 - 0.1 - 0.2) must still allow upstream prep skipping.
    const floatProfile = createDefaultProfile("float", "Float");
    floatProfile.owned_pool.bank_quantities["MelvorBase:Bar"] = 1;
    const rawStep = makePlanStep({
      inputs: { "MelvorBase:RawMat": 1 },
      outputs: { "MelvorBase:Ore": 0.3 },
    });
    const mid1 = makePlanStep({
      inputs: { "MelvorBase:Ore": 0.1 },
      outputs: { "MelvorBase:Bar": 0.1 },
    });
    const mid2 = makePlanStep({
      inputs: { "MelvorBase:Ore": 0.2 },
      outputs: { "MelvorBase:Bar": 0.2 },
    });
    const finalStep = makePlanStep({
      inputs: { "MelvorBase:Bar": 0.3 },
      mastery: { skill_id: "MelvorBase:Smithing", task_ids: ["T2"] },
    });
    const floatBom = routeIngredients([rawStep, mid1, mid2, finalStep], floatProfile, true);
    expect(floatBom.find((r) => r.id === "MelvorBase:RawMat")).toBeUndefined();
    expect(floatBom.find((r) => r.id === "MelvorBase:Ore")).toBeUndefined();
  });

  it("handles byproduct outputs in coveredPrep, fully-banked rushIngredients, shared prep before done tasks, and multi-step Prepare phases (#36)", () => {
    // 1. coveredPrep skips bank-covered prep steps that also emit undemanded byproducts,
    //    and guards negative/NaN inputs & zero-qty inputs on craft detection.
    const byprodProfile = createDefaultProfile("byprod", "Byprod");
    byprodProfile.owned_pool.bank_quantities["MelvorBase:Bar"] = 10;
    const mineStep = makePlanStep({
      label: "Mine Ore",
      inputs: { "MelvorBase:ZeroInput": 0, "MelvorBase:BadInput": Number.NaN },
      outputs: { "MelvorBase:Ore": 10, "MelvorBase:Gem": 1 },
    });
    const smeltStep = makePlanStep({
      label: "Smelt Bar",
      inputs: { "MelvorBase:Ore": 10 },
      outputs: { "MelvorBase:Bar": 10, "MelvorBase:Slag": 2 },
    });
    const smithMastery = makePlanStep({
      label: "Smith Dagger",
      inputs: { "MelvorBase:Bar": 10 },
      outputs: {},
      mastery: { skill_id: "MelvorBase:Smithing", task_ids: ["T_DAGGER"] },
    });
    const byprodBom = routeIngredients([mineStep, smeltStep, smithMastery], byprodProfile, true);
    expect(byprodBom.map((r) => ({ id: r.id, covered: r.covered, missing: r.missing }))).toEqual([
      { id: "MelvorBase:Bar", covered: 10, missing: 0 },
    ]);

    // Non-positive source inputs must not classify a gather step as craft.
    const noBankBom = routeIngredients([mineStep, smeltStep, smithMastery], createDefaultProfile("empty", "Empty"), false);
    expect(noBankBom.find((r) => r.id === "MelvorBase:Ore")?.craft).toBe(false);

    // 2. rushIngredients does not double-count qty_to_produce when qty_needed > 0 && qty_from_bank >= qty_needed,
    //    and rejects negative/NaN quantities.
    const rushRows = rushIngredients([
      {
        bank_inputs: [
          { item_id: "MelvorBase:NegBank", item_name: "Neg", icon: "", qty_needed: 5, qty_from_bank: -3 },
        ],
        prep_steps: [
          {
            item_id: "MelvorBase:CoveredBar",
            item_name: "Covered Bar",
            icon: "",
            source_label: "Smithing",
            kind: "craft",
            qty_needed: 5,
            qty_from_bank: 5,
            qty_to_produce: 5,
            hours: 0.1,
            is_passive: false,
            gp_cost: 0,
            depth: 0,
          },
          {
            item_id: "MelvorBase:NanItem",
            item_name: "NaN Item",
            icon: "",
            source_label: "Mining",
            kind: "gather",
            qty_needed: Number.NaN,
            qty_from_bank: Number.NaN,
            qty_to_produce: -2,
            hours: 0,
            is_passive: false,
            gp_cost: 0,
            depth: 0,
          },
        ],
      } as unknown as Parameters<typeof rushIngredients>[0][number],
    ]);
    expect(rushRows).toHaveLength(1);
    expect(rushRows[0]).toMatchObject({
      id: "MelvorBase:CoveredBar",
      covered: 5,
      missing: 0,
    });

    // 3. remainingMasterySteps retains shared prep before a completed mastery task.
    const sharedProfile = createDefaultProfile("shared", "Shared");
    sharedProfile.mastery_guild_task_progress = {
      "MelvorBase:Smithing": {
        T1: { progress: 1, completed: true, trigger_met: false },
      },
    };
    const sharedOre = makePlanStep({
      label: "Mine Shared Ore",
      active_hours: 1,
      inputs: {},
      outputs: { "MelvorBase:Ore": 20 },
    });
    const sharedBar = makePlanStep({
      label: "Smelt Shared Bar",
      active_hours: 1,
      inputs: { "MelvorBase:Ore": 20 },
      outputs: { "MelvorBase:Bar": 20 },
    });
    const task1Done = makePlanStep({
      label: "Done Task 1",
      active_hours: 1,
      inputs: { "MelvorBase:Bar": 10 },
      outputs: {},
      mastery: { skill_id: "MelvorBase:Smithing", task_ids: ["T1"] },
    });
    const task2Todo = makePlanStep({
      label: "Pending Task 2",
      active_hours: 1,
      inputs: { "MelvorBase:Bar": 10 },
      outputs: {},
      mastery: { skill_id: "MelvorBase:Smithing", task_ids: ["T2"] },
    });
    const sharedStrategy: GuideStrategy = {
      label: "Fastest",
      route: {
        label: "Fastest",
        hours: 4,
        setup_hours: 0,
        manual_switches: 3,
        next_interaction_hours: 4,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [sharedOre, sharedBar, task1Done, task2Todo],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 1,
        trials: 1,
        p10: 4,
        p90: 4,
        warnings: [],
        final_levels: {},
      },
      macro_phases: [
        {
          id: "phase-shared",
          title: "Smithing Mastery",
          summary: "",
          kind: "Mastery",
          start_hours: 0,
          finish_hours: 4,
          duration_hours: 4,
          active_step_start: 0,
          active_step_end: 4,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [
            {
              id: "guild:MelvorBase:SmithRank1",
              kind: "MasteryGuild",
              label: "Smith Rank 1",
              affected_skills: ["MelvorBase:Smithing"],
              setup_hours: 0,
              saved_hours: 0,
              net_hours: 0,
              prereq_levels: {},
            },
          ],
          passive_directives: [],
        },
      ],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 4,
      active_hours: 4,
      passive_hours: 0,
      is_preview: false,
    };
    const sharedSync = syncGuideWithProfile(sharedStrategy, {}, sharedProfile, null, {
      "MelvorBase:Smithing": "MelvorBase:SmithRank1",
    });
    const sharedRemaining = remainingMasterySteps(sharedStrategy, sharedSync, sharedProfile);
    expect(sharedRemaining).toEqual([sharedOre, sharedBar, task2Todo]);

    // 4. syncGuideWithProfile prepReady completes multi-step Prepare phases using net outputs
    //    (Mine 100 ore -> Smelt 100 ore into 50 bars only needs 50 bars in bank, not 100 ore too).
    const prepProfile = createDefaultProfile("prep-net", "Prep Net");
    prepProfile.owned_pool.bank_quantities["MelvorBase:Bar"] = 50;
    const prepStrategy: GuideStrategy = {
      ...sharedStrategy,
      route: {
        ...sharedStrategy.route,
        steps: [
          makePlanStep({
            label: "Mine 100 Ore",
            inputs: {},
            outputs: { "MelvorBase:Ore": 100 },
          }),
          makePlanStep({
            label: "Smelt 50 Bars",
            inputs: { "MelvorBase:Ore": 100 },
            outputs: { "MelvorBase:Bar": 50 },
          }),
        ],
      },
      macro_phases: [
        {
          id: "phase-prepare",
          title: "Prepare Bars",
          summary: "",
          kind: "Prepare",
          start_hours: 0,
          finish_hours: 2,
          duration_hours: 2,
          active_step_start: 0,
          active_step_end: 2,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [],
          passive_directives: [],
        },
      ],
    };
    const prepSync = syncGuideWithProfile(prepStrategy, { "MelvorBase:Smithing": 99 }, prepProfile, null);
    expect(prepSync.phaseStatus["phase-prepare"]).toBe("done");
  });

  it("skips NaN ranking rows in prewarm pickTopRow and handles nullable FoodModifier.condition.data", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("nan-test", "NaN Test", catalog);
    const nanRow: SkillRankingRow = {
      target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:BadTree" } } },
      skill_id: "MelvorBase:Woodcutting",
      target_id: "MelvorBase:BadTree",
      display_name: "Bad Tree",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: Number.NaN,
      effective_target_xp_per_hr: 100,
      total_combined_xp_per_hr: 100,
      step_only_xp_per_hr: 100,
      step_only_gp_per_hr: Number.NaN,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      rank_score: Number.NaN,
    };
    const validRow: SkillRankingRow = {
      ...nanRow,
      target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:OakTree" } } },
      target_id: "MelvorBase:OakTree",
      display_name: "Oak Tree",
      true_net_gp_per_hr: 500,
      step_only_gp_per_hr: 500,
      rank_score: 500,
    };

    const roiTargets: unknown[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "prewarm_skill_rankings") return [nanRow, validRow];
      if (cmd === "prewarm_upgrade_roi") {
        roiTargets.push((args?.req as { target?: unknown })?.target);
        return {
          target_label: "Oak Tree",
          baseline_gp_per_hr: 500,
          baseline_xp_per_hr: 100,
          candidates_evaluated: 0,
          entries: [],
        };
      }
      if (cmd === "prewarm_mastery_rush") {
        return {
          skill_id: "MelvorBase:Woodcutting",
          skill_name: "Woodcutting",
          total_points: 10,
          earned_points: 0,
          earned_percent: 0,
          completed_task_count: 0,
          total_task_count: 0,
          has_saved_task_progress: false,
          all_ranks: [],
          points_needed: 0,
          can_reach_target: true,
          total_rush_hours: 0,
          rush_points_gained: 0,
          recommended_steps: [],
          all_tasks: [],
        };
      }
      return null;
    });

    const prewarmRes = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    });

    // Startup prewarm runs Gold & XP rankings only (never background ROI or mastery rush).
    expect(prewarmRes.populated).toBe(4);
    expect(roiTargets).toHaveLength(0);

    // Nullable FoodModifier.condition.data must not throw.
    const foodItem: ItemSummaryDto = {
      id: "MelvorBase:TestPie",
      display_name: "Test Pie",
      description: null,
      icon_url: null,
      sells_for: { currency_id: "MelvorBase:GP", quantity: 10 },
      bank_tags: [],
      is_consumable: true,
      is_equipment: false,
      is_toolbelt: false,
      is_weapon: false,
      is_food: true,
      is_compost: false,
      is_openable: false,
      equipment_slot_type: null,
      occupies_slots: [],
      toolbelt_slot: null,
      weapon_type: null,
      damage_type: null,
      elements: [],
      ammo_type: null,
      base_healing: 50,
      food_modifiers: [
        {
          stat: { stats_type: "MelvorBase:Combat", name: "PercentXPGained" },
          value: 0.05,
          condition: { kind: "MelvorBase:InCombat", data: null },
        },
      ],
      can_equip_quantity: false,
      equipment_requirements: [],
      toolbelt_requirements: [],
    };
    expect(foodStats(foodItem)).toContain("In Combat");
  });

  it("prevents stale cross-slot consumable configs from overriding equippedItemQuantityLocal and toolbeltEquippedQuantityLocal (#74 parity)", () => {
    const profile = createDefaultProfile("slot-parity", "Slot Parity");

    const wc = createEmptySkillLoadout();
    wc.toolbelt = {
      "MelvorBase:WoodcuttingUtility2": "MelvorBase:ItemA",
      "MelvorBase:WoodcuttingPotionSlot": "MelvorBase:NewPotion",
    };
    wc.potion = {
      item_id: "MelvorBase:ItemA",
      depletion_mode: "Deplete",
      quantity_override: 50,
      enabled: true,
    };
    profile.skill_loadouts["MelvorBase:Woodcutting"] = wc;
    expect(toolbeltEquippedQuantityLocal(profile, "MelvorBase:Woodcutting", "MelvorBase:ItemA")).toBe(1);

    const combat = createEmptySkillLoadout();
    combat.equipment = {
      "MelvorBase:Weapon": "MelvorBase:ItemA",
      "MelvorBase:Ammo": "MelvorBase:OtherAmmo",
    };
    combat.ammo = {
      item_id: "MelvorBase:ItemA",
      depletion_mode: "Deplete",
      quantity_override: 50,
      enabled: true,
    };
    profile.skill_loadouts["MelvorBase:Combat"] = combat;
    expect(equippedItemQuantityLocal(profile, "MelvorBase:ItemA")).toBe(1);
  });

  it("back-propagates completed mastery tasks onto preceding timed prep steps (R15-F1)", () => {
    const profile = createDefaultProfile("r15-f1", "R15 F1");
    profile.mastery_guild_task_progress = {
      "MelvorBase:Smithing": {
        t1: { progress: 1, completed: true, trigger_met: false },
      },
    };
    const prep1 = makePlanStep({
      activity_id: "mining:MelvorBase:Ore",
      skill_id: "MelvorBase:Mining",
      label: "Mine Ore for T1",
      start_hours: 0,
      finish_hours: 1,
      next_interaction_hours: 1,
      active_hours: 1,
      inputs: {},
      outputs: { "MelvorBase:Ore": 50 },
      xp_by_skill: { "MelvorBase:Mining": 1000 },
    });
    const task1 = makePlanStep({
      activity_id: "smithing:MelvorBase:Bar",
      skill_id: "MelvorBase:Smithing",
      label: "Smith T1",
      start_hours: 1,
      finish_hours: 2,
      next_interaction_hours: 2,
      active_hours: 1,
      inputs: { "MelvorBase:Ore": 50 },
      outputs: {},
      xp_by_skill: { "MelvorBase:Smithing": 1000 },
      mastery: { skill_id: "MelvorBase:Smithing", task_ids: ["t1"] },
    });
    const singleStrategy: GuideStrategy = {
      label: "Fastest",
      route: {
        label: "Fastest",
        hours: 2,
        setup_hours: 0,
        manual_switches: 1,
        next_interaction_hours: 2,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [prep1, task1],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 1,
        trials: 1,
        p10: 2,
        p90: 2,
        warnings: [],
        final_levels: {},
      },
      macro_phases: [
        {
          id: "phase-m",
          title: "Smithing Mastery",
          summary: "",
          kind: "Mastery",
          start_hours: 0,
          finish_hours: 2,
          duration_hours: 2,
          active_step_start: 0,
          active_step_end: 2,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [
            {
              id: "guild:MelvorBase:SmithRank1",
              kind: "MasteryGuild",
              label: "Smith Rank 1",
              affected_skills: ["MelvorBase:Smithing"],
              setup_hours: 0,
              saved_hours: 0,
              net_hours: 0,
              prereq_levels: {},
            },
          ],
          passive_directives: [],
        },
      ],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 2,
      active_hours: 2,
      passive_hours: 0,
      is_preview: false,
    };

    // All mastery tasks in the phase are done -> prep1 must also be back-propagated done,
    // triggering exhaustedMastery (liveNextAction === null, remainingHours === 0).
    const doneSync = syncGuideWithProfile(singleStrategy, {}, profile, null, {
      "MelvorBase:Smithing": "MelvorBase:SmithRank1",
    });
    expect(doneSync.liveNextAction).toBeNull();
    expect(doneSync.remainingHours).toBe(0);
    expect(doneSync.driftReasons.join(" ")).toContain("rank is still pending");

    // With a second incomplete mastery task and its own prep, liveNextAction must advance to prep2.
    const prep2 = makePlanStep({
      activity_id: "mining:MelvorBase:Coal",
      skill_id: "MelvorBase:Mining",
      label: "Mine Coal for T2",
      start_hours: 2,
      finish_hours: 3,
      next_interaction_hours: 3,
      active_hours: 1,
      inputs: {},
      outputs: { "MelvorBase:Coal": 50 },
    });
    const task2 = makePlanStep({
      activity_id: "smithing:MelvorBase:Steel",
      skill_id: "MelvorBase:Smithing",
      label: "Smith T2",
      start_hours: 3,
      finish_hours: 4.5,
      next_interaction_hours: 4.5,
      active_hours: 1.5,
      inputs: { "MelvorBase:Coal": 50 },
      outputs: {},
      mastery: { skill_id: "MelvorBase:Smithing", task_ids: ["t2"] },
    });
    const twoTaskStrategy: GuideStrategy = {
      ...singleStrategy,
      route: { ...singleStrategy.route, hours: 4.5, steps: [prep1, task1, prep2, task2] },
      macro_phases: [
        {
          ...singleStrategy.macro_phases[0],
          finish_hours: 4.5,
          duration_hours: 4.5,
          active_step_end: 4,
        },
      ],
    };
    const midSync = syncGuideWithProfile(twoTaskStrategy, {}, profile, null, {
      "MelvorBase:Smithing": "MelvorBase:SmithRank1",
    });
    expect(midSync.liveNextAction?.step_index).toBe(2);
    expect(midSync.liveNextAction?.active_label).toBe("Mine Coal for T2");
    expect(midSync.remainingHours).toBeCloseTo(2.5, 5);
  });

  it("excludes sell: steps from debiting bank stock in routeIngredients and inflating coveredPrep demand (R15-F3)", () => {
    const profile = createDefaultProfile("r15-f3", "R15 F3");
    profile.owned_pool.bank_quantities["MelvorBase:Log"] = 50;

    const prepChop = makePlanStep({
      activity_id: "woodcutting:MelvorBase:Log",
      skill_id: "MelvorBase:Woodcutting",
      label: "Chop Logs",
      inputs: { "MelvorBase:Seed": 10 },
      outputs: { "MelvorBase:Log": 100 },
    });
    const sellSurplus = makePlanStep({
      activity_id: "sell:MelvorBase:Log",
      skill_id: "MelvorBase:Shop",
      label: "Sell Surplus Logs",
      inputs: { "MelvorBase:Log": 50 },
      outputs: {},
    });
    const burnMastery = makePlanStep({
      activity_id: "firemaking:MelvorBase:Log",
      skill_id: "MelvorBase:Firemaking",
      label: "Burn Logs",
      inputs: { "MelvorBase:Log": 100 },
      outputs: {},
      mastery: { skill_id: "MelvorBase:Firemaking", task_ids: ["T_LOG"] },
    });

    const partialBom = routeIngredients([prepChop, sellSurplus, burnMastery], profile, true);
    const logRow = partialBom.find((r) => r.id === "MelvorBase:Log");
    expect(logRow).toMatchObject({ covered: 50, missing: 50 });

    // When bank covers all non-sell demand (100 Log), coveredPrep must skip prepChop even with sell: step present.
    profile.owned_pool.bank_quantities["MelvorBase:Log"] = 100;
    const fullBom = routeIngredients([prepChop, sellSurplus, burnMastery], profile, true);
    expect(fullBom.find((r) => r.id === "MelvorBase:Seed")).toBeUndefined();
    expect(fullBom.find((r) => r.id === "MelvorBase:Log")).toMatchObject({ covered: 100, missing: 0 });
  });

  it("serializes deleteProfile behind in-flight saves, cancels queued saves, and bumps profileLoadSeqRef before deleting active profile (R15-F4)", async () => {
    // 1. IPC queue ordering: save1 in-flight, save2 queued, then deleteProfile ->
    //    save1 finishes, save2 is superseded (never invokes save_profile), delete_profile runs strictly after save1,
    //    and a subsequent save3 runs strictly after delete_profile.
    const events: string[] = [];
    let finishSave1!: () => void;
    let finishDelete!: () => void;
    let saveCalls = 0;

    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "save_profile") {
        saveCalls += 1;
        const p = args?.profile as { name: string };
        events.push(`save:start:${p.name}`);
        if (saveCalls === 1) {
          await new Promise<void>((r) => {
            finishSave1 = r;
          });
        }
        events.push(`save:end:${p.name}`);
        return {
          id: "race-id",
          name: p.name,
          schema_version: 1,
          total_level: 10,
          is_demo: false,
          updated_at_epoch_ms: 1700000000000,
        };
      }
      if (cmd === "delete_profile") {
        events.push("delete:start");
        await new Promise<void>((r) => {
          finishDelete = r;
        });
        events.push("delete:end");
        return null;
      }
      return null;
    });

    const p1 = createDefaultProfile("race-id", "Save1");
    const p2 = createDefaultProfile("race-id", "Save2");
    const p3 = createDefaultProfile("race-id", "Save3");

    const s1 = saveProfile(p1);
    const s2 = saveProfile(p2);
    const del = deleteProfile("race-id");
    const s3 = saveProfile(p3);

    await waitFor(() => expect(events).toEqual(["save:start:Save1"]));
    finishSave1();

    await expect(s1).resolves.toMatchObject({ name: "Save1" });
    await expect(s2).rejects.toThrow("Superseded save");
    await waitFor(() => expect(events).toContain("delete:start"));
    expect(events).not.toContain("save:start:Save2");
    expect(events).not.toContain("save:start:Save3");

    finishDelete();
    await del;
    await expect(s3).resolves.toMatchObject({ name: "Save3" });
    expect(events).toEqual([
      "save:start:Save1",
      "save:end:Save1",
      "delete:start",
      "delete:end",
      "save:start:Save3",
      "save:end:Save3",
    ]);

    // 2. App.tsx handleDeleteProfile bumps profileLoadSeqRef BEFORE awaiting deleteProfile so
    //    an in-flight startup reimportLatestLocalSave cannot resurrect the deleted active profile.
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const activeHero = createDefaultProfile("save_uuid-1", "Doomed Hero", catalog);
    activeHero.source_save_path = "/saves/hero.sav";

    let resolveDiscover!: (saves: unknown[]) => void;
    let resolveAppDelete!: () => void;
    let saveProfileInvocations = 0;

    mockInvoke.mockReset();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return makeSyncStatus(catalog, true, "Synced.");
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: activeHero.id,
            name: activeHero.name,
            schema_version: activeHero.schema_version,
            total_level: 11,
            is_demo: false,
            updated_at_epoch_ms: 1700000000000,
          },
        ];
      }
      if (cmd === "load_profile") return activeHero;
      if (cmd === "discover_local_saves") {
        return new Promise<unknown[]>((resolve) => {
          resolveDiscover = resolve;
        });
      }
      if (cmd === "import_local_save") {
        return { profile: activeHero, warnings: [] };
      }
      if (cmd === "save_profile") {
        saveProfileInvocations += 1;
        return null;
      }
      if (cmd === "delete_profile") {
        return new Promise<null>((resolve) => {
          resolveAppDelete = () => resolve(null);
        });
      }
      return null;
    });

    render(<App />);
    await waitFor(() => expect(resolveDiscover).toBeTypeOf("function"));

    // Switch to Profile tab so the Delete Profile button renders while startup reimport is suspended in discover_local_saves.
    await user.click(screen.getByRole("tab", { name: /Profile & Loadouts/i }));
    const deleteTrigger = await screen.findByRole("button", { name: /Delete profile Doomed Hero/i });
    await user.click(deleteTrigger);
    const confirmDeleteBtn = await screen.findByRole("button", { name: "Delete Profile" });
    await user.click(confirmDeleteBtn);

    await waitFor(() => expect(resolveAppDelete).toBeTypeOf("function"));

    // Resolve discover_local_saves WHILE deleteProfile is still awaiting: reimport must see bumped loadSeq and abort.
    await act(async () => {
      resolveDiscover([
        {
          path: "/saves/hero.sav",
          steam_id: "123",
          file_name: "hero.sav",
          is_backup: false,
          modified_epoch_ms: 1700000001000,
          header: {
            version: 1,
            uuid: "uuid-1",
            character_name: "Doomed Hero",
            gamemode: "Standard",
            timestamp_binary: "0",
            active_entity_name: "",
            active_action_name: "",
            total_level: 11,
            gp: 0,
            slayer_coins: 0,
            is_demo: false,
          },
        },
      ]);
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(saveProfileInvocations).toBe(0);

    await act(async () => {
      resolveAppDelete();
    });
    expect(saveProfileInvocations).toBe(0);
  });
});
