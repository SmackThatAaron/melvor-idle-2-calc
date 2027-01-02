import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { syncGuideWithProfile } from "../guideSync";
import type { GuideStrategy } from "../planner";
import {
  createDefaultProfile,
  evaluateRequirementsLocal,
  type CatalogIndexDto,
  type RanchingEnclosureSummaryDto,
} from "../types";

function makeRanchStrategy(): GuideStrategy {
  return {
    label: "Ranch Guide",
    route: {
      label: "Ranch Guide",
      hours: 10,
      setup_hours: 1,
      manual_switches: 2,
      next_interaction_hours: 10,
      wait_hours: 0,
      check_ins: 2,
      phases: [],
      steps: [],
      crafts: [],
      upgrades: [],
      buffers: [],
      completed: 16,
      trials: 16,
      p10: 9.5,
      p90: 10.5,
      warnings: [],
      final_levels: { "MelvorBase:Ranching": 50 },
    },
    macro_phases: [
      {
        id: "phase-land-build",
        title: "Build Small Pen",
        summary: "1 unlock",
        kind: "Unlock",
        start_hours: 0,
        finish_hours: 1,
        duration_hours: 1,
        active_step_start: 0,
        active_step_end: 0,
        skills_advanced: {},
        target_checkpoints: {},
        synergies: [],
        unlocks_gained: [
          {
            id: "ranch:land_build:MelvorBase:Meadow:MelvorBase:SmallPen",
            kind: "Ranch",
            label: "Unlock Meadow + Small Pen",
            affected_skills: ["MelvorBase:Ranching"],
            setup_hours: 0.5,
            saved_hours: 2,
            net_hours: 1.5,
            prereq_levels: {},
          },
        ],
        passive_directives: [],
      },
      {
        id: "phase-upgrade-med",
        title: "Upgrade to Medium Pen",
        summary: "1 unlock",
        kind: "Unlock",
        start_hours: 1,
        finish_hours: 3,
        duration_hours: 2,
        active_step_start: 0,
        active_step_end: 0,
        skills_advanced: {},
        target_checkpoints: {},
        synergies: [],
        unlocks_gained: [
          {
            id: "ranch:upgrade_enclosure:MelvorBase:Meadow:MelvorBase:MediumPen",
            kind: "Ranch",
            label: "Upgrade to Medium Pen",
            affected_skills: ["MelvorBase:Ranching"],
            setup_hours: 0.5,
            saved_hours: 3,
            net_hours: 2.5,
            prereq_levels: {},
          },
        ],
        passive_directives: [],
      },
      {
        id: "phase-train",
        title: "Ranching to 50",
        summary: "Finish leveling",
        kind: "Train",
        start_hours: 3,
        finish_hours: 10,
        duration_hours: 7,
        active_step_start: 0,
        active_step_end: 0,
        skills_advanced: { "MelvorBase:Ranching": [1, 50] },
        target_checkpoints: { "MelvorBase:Ranching": 50 },
        synergies: [],
        unlocks_gained: [],
        passive_directives: [],
      },
    ],
    unlock_summary: [],
    synergy_highlights: [],
    passive_summary: [],
    total_hours: 10,
    active_hours: 10,
    passive_hours: 0,
    is_preview: false,
  };
}

function makeEnclosure(id: string, upgradesTo: string | null): RanchingEnclosureSummaryDto {
  return {
    id,
    display_name: id,
    icon_url: null,
    animals: [],
    animal_limit: 2,
    costs: { items: [], currencies: [] },
    upgrades_to: upgradesTo,
    requirements: [],
  };
}

describe("IPC-10: guideSync upgraded ranch enclosure chain matching", () => {
  it("keeps prior build phases done when enclosure is upgraded along catalog chain", () => {
    const strategy = makeRanchStrategy();
    const profile = createDefaultProfile("ranch-chain", "Ranch Chain");
    profile.skills["MelvorBase:Ranching"] = { level: 20, xp: 5000 };
    profile.ranching.unlocked_lands = ["MelvorBase:Meadow"];
    // Upgraded two tiers past SmallPen -> LargePen (beyond even what the guide planned)
    profile.ranching.enclosures["MelvorBase:Meadow"] = {
      enclosure_id: "MelvorBase:LargePen",
      active_upgrades: [],
      animals: [],
      auto_buy_animals: [],
    };
    const catalogSlice = {
      ranching_enclosures: [
        makeEnclosure("MelvorBase:SmallPen", "MelvorBase:MediumPen"),
        makeEnclosure("MelvorBase:MediumPen", "MelvorBase:LargePen"),
        makeEnclosure("MelvorBase:LargePen", null),
      ],
    };

    const synced = syncGuideWithProfile(
      strategy,
      { "MelvorBase:Ranching": 50 },
      profile,
      null,
      {},
      catalogSlice,
    );
    expect(synced.phaseStatus["phase-land-build"]).toBe("done");
    expect(synced.phaseStatus["phase-upgrade-med"]).toBe("done");
    expect(synced.phaseStatus["phase-train"]).toBe("active");
  });

  it("does not mark future upgrade phases done while still on base enclosure, and infers chain without catalog", () => {
    const strategy = makeRanchStrategy();
    const baseProfile = createDefaultProfile("ranch-base", "Ranch Base");
    baseProfile.skills["MelvorBase:Ranching"] = { level: 10, xp: 1200 };
    baseProfile.ranching.unlocked_lands = ["MelvorBase:Meadow"];
    baseProfile.ranching.enclosures["MelvorBase:Meadow"] = {
      enclosure_id: "MelvorBase:SmallPen",
      active_upgrades: [],
      animals: [],
      auto_buy_animals: [],
    };

    const atBase = syncGuideWithProfile(
      strategy,
      { "MelvorBase:Ranching": 50 },
      baseProfile,
      null,
    );
    expect(atBase.phaseStatus["phase-land-build"]).toBe("done");
    expect(atBase.phaseStatus["phase-upgrade-med"]).toBe("active");

    const upgradedProfile = createDefaultProfile("ranch-med", "Ranch Med");
    upgradedProfile.skills["MelvorBase:Ranching"] = { level: 20, xp: 5000 };
    upgradedProfile.ranching.unlocked_lands = ["MelvorBase:Meadow"];
    upgradedProfile.ranching.enclosures["MelvorBase:Meadow"] = {
      enclosure_id: "MelvorBase:MediumPen",
      active_upgrades: [],
      animals: [],
      auto_buy_animals: [],
    };

    const atMedium = syncGuideWithProfile(
      strategy,
      { "MelvorBase:Ranching": 50 },
      upgradedProfile,
      null,
    );
    expect(atMedium.phaseStatus["phase-land-build"]).toBe("done");
    expect(atMedium.phaseStatus["phase-upgrade-med"]).toBe("done");
    expect(atMedium.phaseStatus["phase-train"]).toBe("active");
  });
});

describe("IPC-11: planner event listeners route through safeListen", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.resetModules();
  });

  it("returns no-op unlisten functions instead of rejecting when listen fails", async () => {
    vi.resetModules();
    vi.doMock("@tauri-apps/api/event", () => ({
      listen: vi.fn().mockRejectedValue(new Error("no webview")),
    }));
    const ipc = await import("../ipc");
    const unsubProgress = await ipc.onPlannerProgress(() => {});
    const unsubPreview = await ipc.onPlannerPreview(() => {});
    expect(typeof unsubProgress).toBe("function");
    expect(typeof unsubPreview).toBe("function");
    expect(() => unsubProgress()).not.toThrow();
    expect(() => unsubPreview()).not.toThrow();
    vi.doUnmock("@tauri-apps/api/event");
  });
});

describe("IPC-15: simCache clearSimCache + write race while suspended", () => {
  beforeEach(() => {
    vi.resetModules();
    const session = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => session.get(key) ?? null,
      setItem: (key: string, value: string) => session.set(key, value),
      removeItem: (key: string) => session.delete(key),
    });
    vi.stubGlobal("__TAURI_INTERNALS__", {});
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.doUnmock("../ipc");
    vi.resetModules();
  });

  it("still flushes delete immediately and defers subsequent write until flushDiskCacheWrites", async () => {
    const calls: string[] = [];
    const deleteSimCacheBucket = vi.fn(async (bucket: string) => {
      if (bucket.endsWith("_rankings")) calls.push("delete:rankings");
    });
    const saveSimCacheBucket = vi.fn(async (bucket: string, _payload: string) => {
      if (bucket.endsWith("_rankings")) calls.push("save:rankings");
    });
    const loadSimCacheBucket = vi.fn(async (_bucket: string) => null);

    vi.doMock("../ipc", () => ({
      loadSimCacheBucket,
      saveSimCacheBucket,
      deleteSimCacheBucket,
    }));

    const cache = await import("../simCache");

    const profile = createDefaultProfile("race-prof", "Race Prof");
    const cat = {
      namespace: "MelvorBase",
      fingerprint: {
        binary_size: 1,
        binary_mtime_secs: 1,
        melvor_base_md5: "abc",
        pck_entry_count: 1,
      },
    } as unknown as CatalogIndexDto;
    const key = cache.buildRankingsCacheKey({ profile }, cat);

    // ipcModulePromise is still null here, so clearSimCache() suspends on await loadIpcModule()
    // before setCachedRankings() queues a write while diskWriteSuspendDepth > 0.
    cache.suspendDiskCacheWrites();
    cache.clearSimCache();
    cache.setCachedRankings(key, profile.id, []);

    await vi.waitFor(() => {
      expect(calls).toContain("delete:rankings");
    });
    // The subsequent write must remain suspended until flushDiskCacheWrites().
    expect(saveSimCacheBucket).not.toHaveBeenCalled();

    cache.flushDiskCacheWrites();
    await vi.waitFor(() => {
      expect(calls).toContain("save:rankings");
    });
    expect(calls.indexOf("delete:rankings")).toBeLessThan(
      calls.indexOf("save:rankings"),
    );
  });
});

describe("IPC-16: updater isInstalling guard and handle close", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.doUnmock("../ipc");
    vi.doUnmock("@tauri-apps/api/app");
    vi.doUnmock("@tauri-apps/plugin-process");
    vi.doUnmock("@tauri-apps/plugin-updater");
    vi.resetModules();
  });

  it("guards active downloadAndInstall from checkForOtaUpdate and closes handle on completion", async () => {
    vi.resetModules();
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("offline")));

    let finishInstall!: () => void;
    const installDone = new Promise<void>((resolve) => {
      finishInstall = resolve;
    });
    const handle1Close = vi.fn(async () => {});
    const handle1 = {
      version: "0.2.0",
      currentVersion: "0.1.9",
      body: "v0.2.0",
      downloadAndInstall: vi.fn(async () => {
        await installDone;
      }),
      close: handle1Close,
    };
    const check = vi.fn().mockResolvedValue(handle1);
    const relaunch = vi.fn(async () => {});

    vi.doMock("../ipc", () => ({ isTauriRuntime: () => true }));
    vi.doMock("@tauri-apps/api/app", () => ({ getVersion: async () => "0.1.9" }));
    vi.doMock("@tauri-apps/plugin-process", () => ({ relaunch }));
    vi.doMock("@tauri-apps/plugin-updater", () => ({ check }));

    const updater = await import("../updater");
    const avail = await updater.checkForOtaUpdate();
    expect(avail.status).toBe("available");

    const installPromise = updater.downloadAndInstallOtaUpdate("0.2.0", () => {});
    // While installing, a concurrent checkForOtaUpdate must fail cleanly and NOT close handle1.
    const blockedCheck = await updater.checkForOtaUpdate();
    expect(blockedCheck).toMatchObject({ status: "error", phase: "check" });
    expect(handle1Close).not.toHaveBeenCalled();

    // A concurrent install call must also be rejected while installing.
    const blockedInstall = await updater.downloadAndInstallOtaUpdate("0.2.0", () => {});
    expect(blockedInstall).toMatchObject({ status: "error", phase: "install" });

    finishInstall();
    const res = await installPromise;
    expect(res).toMatchObject({ status: "error", phase: "restart", version: "0.2.0" });
    expect(handle1Close).toHaveBeenCalledTimes(1);
    expect(relaunch).toHaveBeenCalledTimes(1);
  });
});

describe("IPC-12: prewarmProfileCache guarantees onStatus(null) on early route abort", () => {
  beforeEach(() => {
    vi.resetModules();
    const session = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => session.get(key) ?? null,
      setItem: (key: string, value: string) => session.set(key, value),
      removeItem: (key: string) => session.delete(key),
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.doUnmock("../ipc");
    vi.resetModules();
  });

  it("calls onStatus(null) when aborted during Gold/XP ranking prewarm", async () => {
    let aborted = false;
    const planRoute = vi.fn(async () => ({ rejected: [], fastest: null, fewer_switches: null }));
    const prewarmSkillRankings = vi.fn(async () => {
      aborted = true;
      return [];
    });
    vi.doMock("../ipc", () => ({
      isTauriRuntime: () => false,
      onPrewarmProgress: vi.fn(async () => () => {}),
      planRoute,
      prewarmMasteryRush: vi.fn(async () => null),
      prewarmQuestProgression: vi.fn(async () => null),
      prewarmSkillRankings,
      prewarmUpgradeRoi: vi.fn(async () => ({ entries: [] })),
    }));

    const planner = await import("../planner");
    const prewarm = await import("../prewarmCache");

    const profile = createDefaultProfile("abort-prewarm", "Abort Prewarm");
    planner.rememberRoute(profile.id, {
      goal: { Level: { skill_id: "MelvorBase:Mining", level: 50 } },
      max_upgrades: 1,
      excluded_skills: [],
      setup_hours: 2,
    });
    const catalog = {
      namespace: "MelvorBase",
      fingerprint: null,
      skills: [{ id: "MelvorBase:Mining", display_name: "Mining", icon_url: null, category: null, is_combat: false, requirements: [] }],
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
        excluded_bonfires: 0,
        excluded_distillery_categories: 0,
        excluded_distillery_recipes: 0,
        excluded_equipment_slots: 0,
        excluded_missing_artwork_items: 0,
        excluded_unreferenced_items: 0,
        excluded_unreferenced_enemies: 0,
      },
    } as unknown as CatalogIndexDto;

    const statuses: Array<unknown> = [];
    await prewarm.prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => aborted,
      onStatus: (s) => statuses.push(s),
    });

    expect(prewarmSkillRankings).toHaveBeenCalledTimes(1);
    expect(planRoute).not.toHaveBeenCalled();
    expect(statuses[statuses.length - 1]).toBeNull();
  });
});

describe("Wave 3.5: active_quest_step_progress and resolveCombatStyleLocal parity", () => {
  const miniCatalog = {
    namespace: "MelvorBase",
    fingerprint: null,
    skills: [],
    currencies: [],
    items: [
      { id: "test:Bow", display_name: "Bow", weapon_type: "wt:Bow", icon_url: null },
      { id: "test:Sword", display_name: "Sword", weapon_type: "wt:Sword", icon_url: null },
      { id: "test:Helm", display_name: "Helm", weapon_type: null, icon_url: null },
    ],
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
    quests: [{ id: "MelvorBase:MQ5", display_name: "MQ5" }],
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
    attack_stances: [
      { id: "st:Rapid", combat_style: "MelvorBase:Ranged" },
      { id: "st:Stab", combat_style: "MelvorBase:Melee" },
    ],
    weapon_types: [
      { id: "wt:Bow", stances: ["st:Rapid"] },
      { id: "wt:Sword", stances: ["st:Stab"] },
    ],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      excluded_bonfires: 0,
      excluded_distillery_categories: 0,
      excluded_distillery_recipes: 0,
      excluded_equipment_slots: 0,
      excluded_missing_artwork_items: 0,
      excluded_unreferenced_items: 0,
      excluded_unreferenced_enemies: 0,
    },
  } as unknown as CatalogIndexDto;

  it("evaluates QuestStepActive and QuestTaskGoalActive against active_quest_step_progress", () => {
    const profile = createDefaultProfile("q-prog", "Q Prog");
    profile.active_quest_steps = { "MelvorBase:MQ5": 0 };
    profile.active_quest_step_progress = {
      "MelvorBase:MQ5": {
        step: 0,
        tasks: {
          "0": {
            task_index: 0,
            task_id: "0",
            is_active: true,
            is_complete: false,
            goals: { "0": { progress: 0, is_complete: false, is_active: true } },
          },
          "1": {
            task_index: 1,
            task_id: "1",
            is_active: false,
            is_complete: false,
            goals: { "0": { progress: 0, is_complete: false, is_active: false } },
          },
        },
      },
    };

    const reqTask0 = evaluateRequirementsLocal(
      [{ is_or: false, kind: { QuestStepActive: { quest_id: "MelvorBase:MQ5", step: 0, task: 0, goal_id_incomplete: "0" } } }],
      profile,
      miniCatalog,
    );
    const reqTask1 = evaluateRequirementsLocal(
      [{ is_or: false, kind: { QuestStepActive: { quest_id: "MelvorBase:MQ5", step: 0, task: 1, goal_id_incomplete: null } } }],
      profile,
      miniCatalog,
    );
    const reqGoal0 = evaluateRequirementsLocal(
      [{ is_or: false, kind: { QuestTaskGoalActive: { quest_id: "MelvorBase:MQ5", step: 0, task: 0, goal_id: "0" } } }],
      profile,
      miniCatalog,
    );
    const reqGoal1 = evaluateRequirementsLocal(
      [{ is_or: false, kind: { QuestTaskGoalActive: { quest_id: "MelvorBase:MQ5", step: 0, task: 1, goal_id: "0" } } }],
      profile,
      miniCatalog,
    );

    expect(reqTask0.unlocked).toBe(true);
    expect(reqTask1.unlocked).toBe(false);
    expect(reqGoal0.unlocked).toBe(true);
    expect(reqGoal1.unlocked).toBe(false);
  });

  it("matches Rust combat style resolution: weapon beats stale stance, armored unarmed is Melee, empty falls back to stance", () => {
    const rangedReq = [
      { is_or: false, kind: { CharacterUsingCombatStyle: { style_id: "MelvorBase:Ranged" } } },
    ];
    const meleeReq = [
      { is_or: false, kind: { CharacterUsingCombatStyle: { style_id: "MelvorBase:Melee" } } },
    ];

    // 1. Equipped Sword beats stale Rapid stance
    const pSword = createDefaultProfile("cs1", "CS1");
    pSword.skill_loadouts["MelvorBase:Combat"] = {
      equipment: { "MelvorBase:Weapon": "test:Sword" },
      toolbelt: {},
      prayers: {},
      attack_stance: "st:Rapid",
      extra_consumables: {},
      rune_depletion_mode: "Deplete",
      prayer_depletion_mode: "Deplete",
      trapless_enabled: false,
    };
    expect(evaluateRequirementsLocal(meleeReq, pSword, miniCatalog).unlocked).toBe(true);
    expect(evaluateRequirementsLocal(rangedReq, pSword, miniCatalog).unlocked).toBe(false);

    // 2. Armored unarmed (Helm only) ignores stale Rapid stance -> Melee
    const pArmored = createDefaultProfile("cs2", "CS2");
    pArmored.skill_loadouts["MelvorBase:Combat"] = {
      equipment: { "MelvorBase:Helmet": "test:Helm" },
      toolbelt: {},
      prayers: {},
      attack_stance: "st:Rapid",
      extra_consumables: {},
      rune_depletion_mode: "Deplete",
      prayer_depletion_mode: "Deplete",
      trapless_enabled: false,
    };
    expect(evaluateRequirementsLocal(meleeReq, pArmored, miniCatalog).unlocked).toBe(true);
    expect(evaluateRequirementsLocal(rangedReq, pArmored, miniCatalog).unlocked).toBe(false);

    // 3. Empty equipment falls back to stance when no equipped_items weapon exists
    const pEmpty = createDefaultProfile("cs3", "CS3");
    pEmpty.skill_loadouts["MelvorBase:Combat"] = {
      equipment: {},
      toolbelt: {},
      prayers: {},
      attack_stance: "st:Rapid",
      extra_consumables: {},
      rune_depletion_mode: "Deplete",
      prayer_depletion_mode: "Deplete",
      trapless_enabled: false,
    };
    expect(evaluateRequirementsLocal(rangedReq, pEmpty, miniCatalog).unlocked).toBe(true);
  });
});
