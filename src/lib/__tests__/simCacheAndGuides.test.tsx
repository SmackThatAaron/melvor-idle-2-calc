import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { SkillMethodsWidget } from "../../features/calculator/SkillMethodsWidget";
import { UpgradeRoiWidget } from "../../features/calculator/UpgradeRoiWidget";
import { CombatLabView } from "../../features/combat/CombatLabView";
import { QuestsView } from "../../features/quests/QuestsView";
import { RankingsView } from "../../features/rankings/RankingsView";
import { guideConditions, rememberRoute } from "../planner";
import { prewarmProfileCache, type PrewarmStatus } from "../prewarmCache";
import {
  buildAfkScheduleCacheKey,
  buildChainCacheKey,
  buildCombatLabCacheKey,
  buildProfileCatalogFingerprint,
  buildMasteryRushCacheKey,
  buildRankingsCacheKey,
  buildRoiCacheKey,
  buildQuestProgressionCacheKey,
  buildSeedFinderCacheKey,
  buildThievingAdvisoriesCacheKey,
  clearSimCache,
  getCachedCombatLab,
  getCachedOrPriorRankings,
  getCachedRankings,
  invalidateSimCacheForProfile,
  rankingRoiProfile,
  setCachedRankings,
} from "../simCache";
import {
  beginBackgroundSim,
  getActiveBackgroundSimKey,
  registerBackgroundPrewarmController,
  setActiveBackgroundSimKey,
} from "../simScheduler";
import type {
  CatalogIndexDto,
  CombatLabReport,
  CombatTarget,
  PlayerProfile,
  SkillRankingRow,
  UpgradeRoiReport,
} from "../types";
import { createDefaultProfile, createEmptySkillLoadout } from "../types";

const mockInvoke = vi.fn();
const mockListen = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

type EventHandler = (event: { payload: unknown }) => void;
let eventListeners: Map<string, Set<EventHandler>>;

function emitEvent(name: string, payload: unknown) {
  const set = eventListeners.get(name);
  if (!set) return;
  for (const h of [...set]) h({ payload });
}

function buildCatalog(md5 = "cachetest1"): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 12345,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: md5,
      pck_entry_count: 1900,
    },
    skills: [
      {
        id: "MelvorBase:Hunting",
        display_name: "Hunting",
        icon_url: "",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Crafting",
        display_name: "Crafting",
        icon_url: "",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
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
    enemies: [
      {
        id: "MelvorBase:Golbin",
        display_name: "Golbin",
        icon_url: "",
        levels: { "MelvorBase:Attack": 5 },
        damage_type: null,
        element: null,
        area_ids: ["MelvorBase:GolbinVillage"],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:Dragon",
        display_name: "Red Dragon",
        icon_url: "",
        levels: { "MelvorBase:Attack": 75 },
        damage_type: null,
        element: null,
        area_ids: ["MelvorBase:Volcano"],
        drop_item_ids: [],
        requirements: [],
      },
    ],
    combat_areas: [
      {
        id: "MelvorBase:GolbinVillage",
        display_name: "Golbin Village",
        icon_url: "",
        category: "Combat",
        difficulty: null,
        darkness: 0,
        enemies: ["MelvorBase:Golbin"],
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:Volcano",
        display_name: "Volcano",
        icon_url: "",
        category: "Combat",
        difficulty: null,
        darkness: 0,
        enemies: ["MelvorBase:Dragon"],
        unlock_requirements: [],
      },
    ],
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

function buildRows(): SkillRankingRow[] {
  const leatherBodyTarget = {
    SkillAction: {
      Artisan: {
        skill_id: "MelvorBase:Crafting",
        recipe_id: "MelvorBase:StagLeatherBody",
        alternative_reward_mode_id: null,
      },
    },
  } as const;

  return [
    {
      target: { SkillAction: { Hunting: { animal_id: "MelvorBase:Stag" } } },
      skill_id: "MelvorBase:Hunting",
      target_id: "MelvorBase:Stag",
      display_name: "Stag",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 18_000,
      effective_target_xp_per_hr: 12_000,
      total_combined_xp_per_hr: 12_000,
      step_only_xp_per_hr: 12_000,
      step_only_gp_per_hr: 18_000,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 24,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      uses_bank_stock: false,
      chain_steps: [
        {
          skill_id: "MelvorBase:Hunting",
          target_id: "MelvorBase:Stag",
          display_name: "Stag",
          icon: "",
          time_share: 1.0,
          depth: 0,
        },
      ],
      craft_up_options: [
        {
          target: leatherBodyTarget,
          skill_id: "MelvorBase:Crafting",
          target_id: "MelvorBase:StagLeatherBody",
          display_name: "Stag Leather Body",
          icon: "",
          true_net_gp_per_hr: 31_500,
          effective_target_xp_per_hr: 16_000,
          delta_gp_per_hr: 13_500,
          is_endless: true,
          chain_steps: [
            {
              skill_id: "MelvorBase:Hunting",
              target_id: "MelvorBase:Stag",
              display_name: "Stag",
              icon: "",
              time_share: 0.62,
              depth: 1,
            },
            {
              skill_id: "MelvorBase:Crafting",
              target_id: "MelvorBase:StagLeatherBody",
              display_name: "Stag Leather Body",
              icon: "",
              time_share: 0.38,
              depth: 0,
            },
          ],
          is_best_stop: true,
        },
      ],
      is_best_stop: false,
      best_stop_label: "Stag Leather Body",
      best_stop_delta_gp_per_hr: 13_500,
      best_stop_target: leatherBodyTarget,
      rank_score: 18_000,
    },
    {
      target: leatherBodyTarget,
      skill_id: "MelvorBase:Crafting",
      target_id: "MelvorBase:StagLeatherBody",
      display_name: "Stag Leather Body",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 31_500,
      effective_target_xp_per_hr: 16_000,
      total_combined_xp_per_hr: 24_000,
      step_only_xp_per_hr: 22_000,
      step_only_gp_per_hr: 50_000,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 24,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      uses_bank_stock: false,
      chain_steps: [
        {
          skill_id: "MelvorBase:Hunting",
          target_id: "MelvorBase:Stag",
          display_name: "Stag",
          icon: "",
          time_share: 0.62,
          depth: 1,
        },
        {
          skill_id: "MelvorBase:Crafting",
          target_id: "MelvorBase:StagLeatherBody",
          display_name: "Stag Leather Body",
          icon: "",
          time_share: 0.38,
          depth: 0,
        },
      ],
      craft_up_options: [],
      is_best_stop: true,
      rank_score: 31_500,
    },
    {
      target: {
        Combat: {
          EnemyInArea: { enemy_id: "MelvorBase:Golbin", area_id: "MelvorBase:GolbinVillage" },
        },
      },
      skill_id: "MelvorBase:Combat",
      target_id: "MelvorBase:Golbin",
      display_name: "Golbin",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 9_000,
      effective_target_xp_per_hr: 42_000,
      total_combined_xp_per_hr: 55_000,
      step_only_xp_per_hr: 42_000,
      step_only_gp_per_hr: 9_000,
      kills_per_hr: 320,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 24,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      rank_score: 9_000,
    },
    {
      target: {
        Combat: {
          EnemyInArea: { enemy_id: "MelvorBase:Dragon", area_id: "MelvorBase:Volcano" },
        },
      },
      skill_id: "MelvorBase:Combat",
      target_id: "MelvorBase:Dragon",
      display_name: "Red Dragon",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 48_000,
      effective_target_xp_per_hr: 95_000,
      total_combined_xp_per_hr: 120_000,
      step_only_xp_per_hr: 95_000,
      step_only_gp_per_hr: 48_000,
      kills_per_hr: 60,
      death_probability: 0.25,
      lethal_oneshot_warning: true,
      active_hours: 24,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      rank_score: 48_000,
    },
  ];
}

describe("Simulation Cache, Craft-Up Chains, Combat Mob Filters & Expanded ROI", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockListen.mockReset();
    eventListeners = new Map();
    mockListen.mockImplementation(async (name: string, handler: EventHandler) => {
      let set = eventListeners.get(name);
      if (!set) {
        set = new Set();
        eventListeners.set(name, set);
      }
      set.add(handler);
      return () => {
        set?.delete(handler);
      };
    });
  });

  it("recalculates only the affected mastery when one saved task counter changes", () => {
    const catalog = buildCatalog();
    const base = createDefaultProfile("hero", "Hero", catalog);
    const changed = {
      ...base,
      mastery_guild_task_progress: {
        Hunting: { Toad: { progress: 11, completed: false, trigger_met: false } },
      },
    };
    const mastery = (profile: PlayerProfile, skill_id: string) =>
      buildMasteryRushCacheKey({ profile, skill_id }, catalog);
    expect(buildProfileCatalogFingerprint(base, catalog)).not.toBe(buildProfileCatalogFingerprint(changed, catalog));
    expect(mastery(base, "Hunting")).not.toBe(mastery(changed, "Hunting"));
    expect(mastery(base, "Mining")).toBe(mastery(changed, "Mining"));
    expect(buildRankingsCacheKey({ profile: base }, catalog))
      .toBe(buildRankingsCacheKey({ profile: changed }, catalog));
    const bonus = { ...changed, mastery_guild_bonuses: ["GlobalSpeed"] };
    expect(mastery(base, "Mining")).not.toBe(mastery(bonus, "Mining"));
    const req = { profile: base, target: { Item: { item_id: "Toad" } } };
    expect(buildChainCacheKey(req, catalog)).not.toBe(buildChainCacheKey({ ...req, steady_state_hours: 8 }, catalog));
    expect(buildChainCacheKey(req, catalog)).not.toBe(buildChainCacheKey({ ...req, seed: 44 }, catalog));
  });

  it("isolates identical profiles and invalidates stock, AFK and unlock changes locally", () => {
    const catalog = buildCatalog();
    const a = createDefaultProfile("first", "Player", catalog);
    const b = { ...a, id: "second" };
    const key = (profile: PlayerProfile) => buildRankingsCacheKey({ profile, use_bank_stock: true }, catalog);
    const hunting = (profile: PlayerProfile) => buildMasteryRushCacheKey({
      profile, skill_id: "MelvorBase:Hunting",
    }, catalog);
    const fight = (profile: PlayerProfile) => buildCombatLabCacheKey({
      profile, target: { Enemy: "test:Enemy" },
    }, catalog);
    setCachedRankings(key(a), a.id, buildRows());
    expect(getCachedOrPriorRankings(key(a), b.id)).toBeNull();
    expect(getCachedOrPriorRankings(key(b), b.id)).toBeNull();
    expect(hunting(a)).not.toBe(hunting(b));
    expect(fight(a)).not.toBe(fight(b));
    const scheduled: PlayerProfile = { ...a, afk_schedule: { Repeating: [2, 8] }, offline_cap_hours: 12 };
    expect(key(scheduled)).toBe(key(a));
    expect(hunting(scheduled)).not.toBe(hunting(a));
    expect(fight(scheduled)).not.toBe(fight(a));
    const afkKey = (profile: PlayerProfile) => buildRankingsCacheKey({ profile, schedule_aware: true }, catalog);
    expect(afkKey(scheduled)).not.toBe(afkKey(a));
    expect(getCachedOrPriorRankings(key({ ...a, current_hp: 12 }), a.id)).toBeNull();
    expect(afkKey({ ...a, offline_cap_hours: 12 })).not.toBe(afkKey(a));
    const changes: PlayerProfile[] = [
      { ...a, owned_pool: { ...a.owned_pool, bank_quantities: { "test:Supply": 1 } } },
      { ...a, bank_placeholders: ["Reserved"] },
      { ...a, hunting_auto_swap: true },
      { ...a, hunting_survey_blocked: true },
      { ...a, farming: { ...a.farming, bonus_ticks_left: { Plot: 1 } } },
      { ...a, farming: { ...a.farming, grain_mill: { hopper: { Wheat: 1 } } } },
      { ...a, completed_quests: ["test:Unlock"] },
    ];
    for (const changed of changes) {
      expect(hunting(changed)).not.toBe(hunting(a));
      expect(fight(changed)).not.toBe(fight(a));
      expect(getCachedOrPriorRankings(key(changed), a.id)?.isPrior).toBe(true);
      expect(getCachedOrPriorRankings(key(changed), b.id)).toBeNull();
    }
    setCachedRankings(key(b), b.id, buildRows());
    invalidateSimCacheForProfile(a.id);
    expect(getCachedRankings(key(b))?.profileId).toEqual(b.id);
  });

  it("keeps bank-first and self-supplied calculations separate in both plan and AFK caches", () => {
    const catalog = buildCatalog();
    const bank = {
      profile: createDefaultProfile("hero", "Hero", catalog),
      target: { Item: { item_id: "MelvorBase:StagHide" } },
      mode: { TargetQuantity: 100 },
    };
    const self = { ...bank, self_supply_quantity: true };
    const explicitBank = { ...bank, self_supply_quantity: false };
    const funded = { ...bank, fund_gp: true };
    expect(buildChainCacheKey(bank, catalog)).not.toBe(buildChainCacheKey(funded, catalog));
    expect(buildAfkScheduleCacheKey(bank, "Continuous", catalog))
      .not.toBe(buildAfkScheduleCacheKey(funded, "Continuous", catalog));
    expect(buildChainCacheKey(bank, catalog)).not.toBe(buildChainCacheKey(self, catalog));
    expect(buildChainCacheKey(bank, catalog)).toBe(buildChainCacheKey(explicitBank, catalog));
    expect(buildAfkScheduleCacheKey(bank, "Continuous", catalog))
      .not.toBe(buildAfkScheduleCacheKey(self, "Continuous", catalog));
    expect(buildAfkScheduleCacheKey(bank, "Continuous", catalog))
      .toBe(buildAfkScheduleCacheKey(explicitBank, "Continuous", catalog));
  });

  it("distinguishes exact thieving cutoffs, normalized seed targets and AFK verification trials", () => {
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    const lower = 0.8501;
    const higher = 0.8502;
    const masteryKey = (min_thieving_success_chance: number) =>
      buildMasteryRushCacheKey({ profile, skill_id: "MelvorBase:Thieving", min_thieving_success_chance }, catalog);
    expect(masteryKey(lower)).not.toBe(masteryKey(higher));
    expect(buildQuestProgressionCacheKey(profile, catalog, true, lower))
      .not.toBe(buildQuestProgressionCacheKey(profile, catalog, true, higher));
    expect(buildThievingAdvisoriesCacheKey(profile, catalog, lower))
      .not.toBe(buildThievingAdvisoriesCacheKey(profile, catalog, higher));
    const targets = [{ item_id: "a", quantity: 1 }, { item_id: "b", quantity: 2 }];
    const seedKey = (min_thieving_success_chance: number, order = targets) =>
      buildSeedFinderCacheKey({ profile, targets: order, min_thieving_success_chance }, catalog);
    expect(seedKey(lower)).not.toBe(seedKey(higher));
    expect(seedKey(lower)).toBe(seedKey(lower, targets.slice().reverse()));
    expect(seedKey(lower)).not.toBe(seedKey(lower, [{ item_id: "a", quantity: 2 }, { item_id: "b", quantity: 2 }]));
    const afkKey = (stage1_trials: number) => buildAfkScheduleCacheKey({
      profile,
      target: { Item: { item_id: "a" } },
      stage1_trials,
    }, "Continuous", catalog);
    expect(afkKey(8)).not.toBe(afkKey(9));
    expect(afkKey(24)).toBe(afkKey(150));
  });

  it("isolates fingerprintless catalogs in the same namespace", () => {
    const catalog = { ...buildCatalog(), fingerprint: null };
    const profile = createDefaultProfile("hero", "Hero", catalog);
    const patched = { ...catalog, skills: [] };
    expect(catalog.skills.length).toBeGreaterThan(0);
    expect(buildProfileCatalogFingerprint(profile, catalog))
      .not.toBe(buildProfileCatalogFingerprint(profile, patched));
  });

  it("keeps a newer prewarm step registered when the previous step finishes", () => {
    const old = beginBackgroundSim("first-profile");
    const next = beginBackgroundSim("second-profile");
    old();
    expect(getActiveBackgroundSimKey()).toBe("second-profile");
    const refresh = beginBackgroundSim("second-profile");
    next();
    expect(getActiveBackgroundSimKey()).toBe("second-profile");
    refresh();
    expect(getActiveBackgroundSimKey()).toBeNull();
  });

  it("keeps a completed warm result at foreground handoff, but never after a stale import", async () => {
    const catalog = buildCatalog();
    for (const keep of [true, false]) {
      const profile = createDefaultProfile(keep ? "preempted" : "old", "Player", catalog);
      let cancelled = false;
      let key: string | null = null;
      let starts = 0;
      mockInvoke.mockImplementation(async (cmd: string) => {
        if (cmd !== "prewarm_skill_rankings") return null;
        key = getActiveBackgroundSimKey();
        starts++;
        cancelled = true;
        return buildRows();
      });
      const result = await prewarmProfileCache({
        profile, catalog, previewLocked: false, isCancelled: () => cancelled,
        canKeepResult: () => keep, onStatus: () => {},
      });
      expect(starts).toBe(1);
      expect(key).not.toBeNull();
      expect(Boolean(getCachedRankings(key!))).toBe(keep);
      expect(result.populated).toBe(keep ? 1 : 0);
      expect(getActiveBackgroundSimKey()).toBeNull();
    }
  });

  it("keeps the new profile's job visible while a cancelled prewarm is settling", async () => {
    const catalog = buildCatalog();
    const first = createDefaultProfile("first", "First", catalog);
    const second = createDefaultProfile("second", "Second", catalog);
    const pending = new Map<string, (rows: SkillRankingRow[]) => void>();
    mockInvoke.mockImplementation((cmd: string, args: { req: { profile: PlayerProfile } }) => {
      if (cmd === "prewarm_skill_rankings") {
        return new Promise<SkillRankingRow[]>((resolve) => {
          pending.set(args.req.profile.id, resolve);
        });
      }
      return Promise.resolve(null);
    });
    let current = first.id;
    const start = (profile: PlayerProfile) => prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => current !== profile.id,
      onStatus: () => {},
    });
    const older = start(first);
    await waitFor(() => expect(pending.has(first.id)).toBe(true));
    const oldKey = getActiveBackgroundSimKey();
    current = second.id;
    const newer = start(second);
    await waitFor(() => expect(pending.has(second.id)).toBe(true));
    const newKey = getActiveBackgroundSimKey();
    expect(newKey).not.toBeNull();
    expect(newKey).not.toBe(oldKey);
    pending.get(first.id)?.(buildRows());
    await older;
    expect(getActiveBackgroundSimKey()).toBe(newKey);
    current = "";
    pending.get(second.id)?.(buildRows());
    await newer;
    expect(getActiveBackgroundSimKey()).toBeNull();
  });

  it("fingerprints character stats, bank stock, keep list, and catalog MD5 deterministically and invalidates per profile", () => {
    const catalog = buildCatalog("md5_a");
    const profileA: PlayerProfile = createDefaultProfile("hero", "Hero", catalog);
    const profileB: PlayerProfile = {
      ...profileA,
      skills: {
        ...profileA.skills,
        "MelvorBase:Hunting": { level: 72, xp: 900_000 },
      },
    };
    const profileKeep: PlayerProfile = {
      ...profileA,
      keep_items: ["MelvorBase:StagHide"],
    };

    const fpA = buildProfileCatalogFingerprint(profileA, catalog);
    const fpB = buildProfileCatalogFingerprint(profileB, catalog);
    const fpKeep = buildProfileCatalogFingerprint(profileKeep, catalog);
    const fpNewPatch = buildProfileCatalogFingerprint(profileA, buildCatalog("md5_b"));

    expect(fpA).not.toBe(fpB);
    expect(fpA).not.toBe(fpKeep);
    expect(fpA).not.toBe(fpNewPatch);

    const key = buildRankingsCacheKey({ profile: profileA, use_bank_stock: false }, catalog);
    setCachedRankings(key, profileA.id, buildRows());
    expect(getCachedRankings(key)?.value).toHaveLength(4);

    invalidateSimCacheForProfile(profileA.id);
    expect(getCachedRankings(key)).toBeNull();
  });

  it("RankingsView serves cached results across remounts, recalculates on Re-Rank, and auto-recalculates when character stats change", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    let rankingStarts = 0;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") {
        rankingStarts += 1;
        return { job_id: rankingStarts };
      }
      return null;
    });

    const { unmount } = render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(rankingStarts).toBe(1));
    act(() => {
      emitEvent("rankings:complete", {
        job_id: 1,
        total_rows: 4,
        rows: buildRows(),
      });
    });

    await screen.findByTestId("ranking-row-MelvorBase:Stag");
    unmount();

    // Remount with identical profile -> MUST hit cache with ZERO new start_skill_rankings call!
    const view2 = render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await screen.findByTestId("rankings-cache-badge");
    expect(rankingStarts).toBe(1);

    // Manual Re-Rank button MUST bypass cache and trigger a fresh run
    await user.click(screen.getByRole("button", { name: /Re-Rank/i }));
    await waitFor(() => expect(rankingStarts).toBe(2));
    act(() => {
      emitEvent("rankings:complete", {
        job_id: 2,
        total_rows: 4,
        rows: buildRows(),
      });
    });

    // Updating character stats (e.g. new .sav import) MUST automatically miss cache & recalculate
    const updatedProfile: PlayerProfile = {
      ...profile,
      skills: {
        ...profile.skills,
        "MelvorBase:Hunting": { level: 85, xp: 3_300_000 },
      },
    };
    view2.rerender(
      <RankingsView
        catalog={catalog}
        profile={updatedProfile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );
    await waitFor(() => expect(rankingStarts).toBe(3));
  });

  it("displays craft-up pipeline steps, Best Stop badges, expandable craft-up ladder, and Combat mob exclusion & safety filters", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    let nextJob = 0;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") {
        nextJob += 1;
        return { job_id: nextJob };
      }
      return null;
    });

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(nextJob).toBe(1));
    act(() => {
      emitEvent("rankings:complete", {
        job_id: 1,
        total_rows: 4,
        rows: buildRows(),
      });
    });

    // Craft-Up hint on raw Stag row + Best Stop & pipeline steps on Stag Leather Body row
    expect(await screen.findByTestId("craft-up-hint-MelvorBase:Stag")).toHaveTextContent(
      /Craft up: Stag Leather Body/i,
    );
    expect(screen.getByTestId("best-stop-badge-MelvorBase:StagLeatherBody")).toHaveTextContent(
      /Best Stop/i,
    );
    expect(screen.getByTestId("chain-steps-MelvorBase:StagLeatherBody")).toHaveTextContent(
      /Stag 62%.*Stag Leather Body 38%/i,
    );

    // Expand Stag row -> shows Craft-Up Chain · Best Point to Stop ladder
    await user.click(
      screen.getByRole("button", { name: /^Show drop pool & active buffs for Stag$/i }),
    );
    expect(await screen.findByTestId("craft-up-ladder-MelvorBase:Stag")).toHaveTextContent(
      /Stop Here: Stag/i,
    );

    // Switch to Combat Leveling (XP/hr) Quick View -> shows Combat filters
    await user.click(screen.getByRole("button", { name: /Combat Leveling \(XP\/hr\)/i }));
    await waitFor(() => expect(nextJob).toBe(2));
    act(() => {
      emitEvent("rankings:complete", {
        job_id: 2,
        total_rows: 2,
        rows: buildRows().filter((r) => r.skill_id === "MelvorBase:Combat"),
      });
    });

    expect(await screen.findByTestId("combat-mob-filter-bar")).toBeInTheDocument();
    expect(screen.getByTestId("ranking-row-MelvorBase:Dragon")).toBeInTheDocument();
    expect(screen.getByTestId("ranking-row-MelvorBase:Golbin")).toBeInTheDocument();

    // Toggle Safe Only (0% Death) -> hides lethal Red Dragon, keeps safe Golbin
    await user.click(screen.getByRole("button", { name: /Safe Only \(0% Death\)/i }));
    expect(screen.queryByTestId("ranking-row-MelvorBase:Dragon")).not.toBeInTheDocument();
    expect(screen.getByTestId("ranking-row-MelvorBase:Golbin")).toBeInTheDocument();

    // Turn off Safe Only, then explicitly hide Golbin and restore it
    await user.click(screen.getByRole("button", { name: /Safe Only \(0% Death\)/i }));
    await user.click(screen.getByRole("button", { name: /Hide Golbin from combat rankings/i }));
    expect(screen.queryByTestId("ranking-row-MelvorBase:Golbin")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Restore All/i }));
    expect(screen.getByTestId("ranking-row-MelvorBase:Golbin")).toBeInTheDocument();
  });

  it("UpgradeRoiWidget caches results, refreshes manually, and filters Agility/Thieving/Gear/Mastery/Pet upgrades", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    let roiCalls = 0;

    const roiReport: UpgradeRoiReport = {
      target_label: "Stag",
      baseline_gp_per_hr: 18_000,
      baseline_xp_per_hr: 12_000,
      candidates_evaluated: 15,
      entries: [
        {
          upgrade_id: "equip:MelvorBase:ThievingGloves",
          display_name: "Thieving Gloves",
          icon: "",
          kind: "EquipmentUpgrade",
          constellation_name: null,
          cost_label: "Thieving Drop · Merchant",
          cost_gp: 0,
          affordable_now: true,
          baseline_gp_per_hr: 18_000,
          upgraded_gp_per_hr: 21_500,
          delta_gp_per_hr: 3_500,
          baseline_xp_per_hr: 12_000,
          upgraded_xp_per_hr: 13_200,
          delta_xp_per_hr: 1_200,
          payback_hours: null,
        },
        {
          upgrade_id: "shortcut:MelvorBase:RopeSwing",
          display_name: "Shortcut: Rope Swing",
          icon: "",
          kind: "AgilityShortcut",
          constellation_name: null,
          cost_label: "Agility Shortcut · 5.0K GP",
          cost_gp: 5_000,
          affordable_now: true,
          baseline_gp_per_hr: 18_000,
          upgraded_gp_per_hr: 20_000,
          delta_gp_per_hr: 2_000,
          baseline_xp_per_hr: 12_000,
          upgraded_xp_per_hr: 14_000,
          delta_xp_per_hr: 2_000,
          payback_hours: 2.5,
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "evaluate_upgrade_roi") {
        roiCalls += 1;
        return roiReport;
      }
      return null;
    });

    const target = { SkillAction: { Hunting: { animal_id: "MelvorBase:Stag" } } } as const;
    const { unmount } = render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );

    expect(
      await screen.findByTestId("roi-entry-equip:MelvorBase:ThievingGloves"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("roi-entry-shortcut:MelvorBase:RopeSwing")).toBeInTheDocument();
    expect(roiCalls).toBe(1);

    // Filter to Agility & Thieving -> hides Gear, keeps Agility Shortcut
    await user.click(screen.getByRole("button", { name: "Agility & Thieving" }));
    expect(
      screen.queryByTestId("roi-entry-equip:MelvorBase:ThievingGloves"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("roi-entry-shortcut:MelvorBase:RopeSwing")).toBeInTheDocument();
    unmount();

    // Remount -> hits cache with zero extra evaluate_upgrade_roi IPC calls
    render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );
    expect(await screen.findByTestId("roi-cache-badge")).toBeInTheDocument();
    expect(roiCalls).toBe(1);

    // Click Refresh button -> bypasses cache and runs fresh evaluation
    await user.click(screen.getByRole("button", { name: /Recalculate upgrade ROI/i }));
    await waitFor(() => expect(roiCalls).toBe(2));
  });

  it("reuses warmed imports selectively, including both recent route passes but never Next", async ({ onTestFinished }) => {
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
      removeItem: (key: string) => storage.delete(key),
    });
    onTestFinished(() => { vi.unstubAllGlobals(); });
    const catalog = buildCatalog();
    catalog.planner_output_only = ["Junk", "Goal"];
    catalog.quests = [{ id: "Q", display_name: "Q", category: null, step_count: 1, requirements: [] }];
    const profile = createDefaultProfile("import-counts", "Hero", catalog);
    const bank = profile.owned_pool.bank_quantities;
    bank.Junk = 2;
    bank.Goal = 2;
    const settings = { max_upgrades: 0, setup_hours: 0, excluded_skills: [] };
    rememberRoute(profile.id, { ...settings, goal: { Next: {} } });
    rememberRoute(profile.id, { ...settings, goal: { Item: { item_id: "Goal", quantity: 6, final_bank: true } } });
    mockInvoke.mockImplementation(async (cmd, { req }) => {
      if (cmd === "prewarm_skill_rankings") return buildRows();
      if (cmd === "prewarm_upgrade_roi") return { entries: [] };
      if (cmd === "prewarm_mastery_rush") return { skill_id: req.skill_id };
      if (cmd === "prewarm_quest_progression") return { quests: [] };
      if (cmd === "plan_route") return { rejected: [], fastest: { steps: [{ leftovers: { Goal: 6 } }] } };
    });
    const warm = async (forceRefresh = false) => {
      mockInvoke.mockClear();
      await prewarmProfileCache({
        profile, catalog, previewLocked: false, forceRefresh,
        isCancelled: () => false, onStatus: () => {},
      });
      const calls = mockInvoke.mock.calls;
      const routes = calls.filter(([cmd]) => cmd === "plan_route");
      for (const [, { req }] of routes) expect(req.goal).toHaveProperty("Item");
      if (routes.length) expect(routes.map(([, { req }]) => req.deep)).toEqual([false, true]);
      return calls.map(([cmd]) => cmd);
    };
    const cold = await warm();
    expect(cold).toHaveLength(4); // 4 Gold & XP rankings only (no mastery/quest/ROI/routes on loadup)
    expect(cold.every((cmd) => cmd === "prewarm_skill_rankings")).toBe(true);
    profile.updated_at_epoch_ms++;
    expect(await warm()).toEqual([]);
    profile.source_save_version = 123;
    expect(await warm()).toEqual([]);
    bank.Junk++;
    expect(await warm()).toEqual([]);
    expect(bank.Junk).toBe(3);
    profile.mastery_guild_task_progress = {
      "MelvorBase:Hunting": { task: { progress: 1, completed: false, trigger_met: false } },
    };
    // Mastery task edits never trigger background mastery or route prewarm
    expect(await warm()).toEqual([]);
    bank.Goal++;
    expect(await warm()).toEqual([]);
    delete bank.Junk;
    expect(await warm()).toEqual(cold);
    bank.Ore = 2;
    expect(await warm()).toEqual(cold);
    bank.Ore++;
    expect(await warm()).toEqual(cold);
    profile.locked_bank_items = ["Goal"];
    expect(await warm()).toEqual(cold);
    catalog.fingerprint = buildCatalog("new-catalog").fingerprint;
    expect(await warm()).toEqual(cold);
    expect(await warm(true)).toEqual(cold);
  });

  it("keeps direct targets, supplies, unknown schemas and gameplay dependencies exact", () => {
    const catalog = buildCatalog();
    catalog.planner_output_only = ["Junk"];
    const profile = createDefaultProfile("stock-controls", "Hero", catalog);
    const keys = (n: number) => {
      profile.owned_pool.bank_quantities.Junk = n;
      return [
        buildRankingsCacheKey({ profile }, catalog),
        buildRoiCacheKey({ profile, target: { Combat: { Enemy: "Dragon" } } }, catalog),
        buildMasteryRushCacheKey({ profile, skill_id: "Hunting" }, catalog),
      ];
    };
    const exact = () => {
      const before = keys(2);
      keys(3).forEach((key, i) => expect(key).not.toBe(before[i]));
    };
    expect(keys(2)).toEqual(keys(3));
    const rankKey = keys(2)[0];
    setCachedRankings(rankKey, profile.id, buildRows());
    expect(getCachedOrPriorRankings(keys(3)[0], profile.id)?.isPrior).toBe(false);
    expect(getCachedOrPriorRankings(keys(0)[0], profile.id)?.isPrior).toBe(true);
    keys(3);
    const target = { Item: { item_id: "Junk" } };
    const roi = buildRoiCacheKey({ profile, target }, catalog);
    const chain = buildChainCacheKey({ profile, target, fund_gp: true }, catalog);
    const baseline = keys(2);
    expect(buildRoiCacheKey({ profile, target }, catalog)).not.toBe(roi);
    expect(buildChainCacheKey({ profile, target, fund_gp: true }, catalog)).not.toBe(chain);
    profile.schema_version++;
    keys(2).forEach((key, i) => expect(key).not.toBe(baseline[i]));
    exact();
    profile.schema_version--;
    catalog.unmodeled_schema_warnings = [{ kind: "UnknownField", path: "x", key: "x", detail: "unknown" }];
    exact();
    catalog.unmodeled_schema_warnings = [];
    profile.owned_pool.consumable_quantities.Junk = 4;
    exact();
    delete profile.owned_pool.consumable_quantities.Junk;
    const loadout = createEmptySkillLoadout();
    loadout.toolbelt.slot = "Junk";
    profile.skill_loadouts.Hunting = loadout;
    exact();
    delete profile.skill_loadouts.Hunting;
    catalog.planner_output_only = undefined;
    exact();
  });

  it("prewarmProfileCache populates all ranking, ROI, and Mastery Rush buckets on load, skips 0ms when already cached, and supports explicit force refresh", async () => {
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    let prewarmRankCalls = 0;
    const prewarmRoiModes: boolean[] = [];
    let prewarmMasteryCalls = 0;

    mockInvoke.mockImplementation(async (cmd: string, args: unknown) => {
      if (cmd === "prewarm_skill_rankings") {
        prewarmRankCalls += 1;
        return buildRows();
      }
      if (cmd === "prewarm_upgrade_roi") {
        prewarmRoiModes.push(Boolean((args as { req: { use_bank_stock: boolean } }).req.use_bank_stock));
        return {
          target_label: "Red Dragon",
          baseline_gp_per_hr: 48_000,
          baseline_xp_per_hr: 95_000,
          candidates_evaluated: 5,
          entries: [],
        } satisfies UpgradeRoiReport;
      }
      if (cmd === "prewarm_mastery_rush") {
        prewarmMasteryCalls += 1;
        const skillId = (args as { req?: { skill_id?: string } })?.req?.skill_id ?? "MelvorBase:Hunting";
        return {
          skill_id: skillId,
          skill_name: skillId.split(":").pop() ?? skillId,
          total_points: 100,
          earned_points: 10,
          earned_percent: 10,
          completed_task_count: 4,
          total_task_count: 20,
          has_saved_task_progress: true,
          current_rank: null,
          target_rank: null,
          all_ranks: [],
          points_needed: 10,
          can_reach_target: true,
          total_rush_hours: 1.2,
          rush_points_gained: 10,
          recommended_steps: [],
          all_tasks: [],
        };
      }
      return null;
    });

    const statuses: Array<PrewarmStatus | null> = [];
    const first = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: (s) => statuses.push(s),
    });

    expect(prewarmRankCalls).toBe(4);
    expect(prewarmRoiModes).toEqual([]);
    expect(prewarmMasteryCalls).toBe(0);
    expect(first.populated).toBe(4);
    expect(statuses.some((s) => s?.running === true)).toBe(true);
    expect(statuses[statuses.length - 1]).toBeNull();

    // Second run with identical profile -> 100% cache hit, ZERO backend calls!
    const second = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    });
    expect(prewarmRankCalls).toBe(4);
    expect(prewarmRoiModes).toEqual([]);
    expect(prewarmMasteryCalls).toBe(0);
    expect(second.populated).toBe(0);

    // Force refresh -> recalculates all 4 Gold & XP ranking buckets fresh (still zero masteries)
    const third = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      forceRefresh: true,
      isCancelled: () => false,
      onStatus: () => {},
    });
    expect(prewarmRankCalls).toBe(8);
    expect(prewarmRoiModes).toEqual([]);
    expect(prewarmMasteryCalls).toBe(0);
    expect(third.populated).toBe(4);
  });

  it("reports real method progress and per-job failures across Gold & XP prewarm jobs", async () => {
    const catalog = buildCatalog();
    catalog.quests = [{ id: "Quest" } as CatalogIndexDto["quests"][number]];
    const profile = createDefaultProfile("progress", "Player", catalog);
    const statuses: PrewarmStatus[] = [];
    const opts = {
      profile, catalog, previewLocked: false, isCancelled: () => false,
      priority: { activeTab: "rankings" as const },
      onStatus: (status: PrewarmStatus | null) => { if (status) statuses.push(status); },
    };
    let attempt = 0;
    mockInvoke.mockImplementation(async (cmd: string, { req }) => {
      if (cmd === "prewarm_skill_rankings") {
        emitEvent("prewarm:progress", { done: 5, total: 10, current_name: "Evaluating methods" });
        if (req.skill_id === null && req.use_bank_stock === false && attempt++ === 0) {
          throw new Error("Retry");
        }
        return buildRows();
      }
      throw new Error(cmd);
    });
    const first = await prewarmProfileCache(opts);
    expect(first.failed).toEqual(["Money Guide (No Bank)"]);
    expect(statuses[0]).toMatchObject({ currentLabel: "Money Guide (Use Bank)", totalSteps: 4 });
    statuses.length = 0;
    const retry = await prewarmProfileCache(opts);
    expect(retry).toMatchObject({ populated: 1, failed: [] });
    expect(statuses[0]).toMatchObject({ currentLabel: "Money Guide (No Bank)", totalSteps: 1, completedSteps: 0 });
    expect(statuses[1]).toMatchObject({ stepDone: 5, stepTotal: 10, overallPercent: 50 });
  });

  it("compares upgrades with the ranked kit and only applies the offline cap to scheduled runs", () => {
    const profile = createDefaultProfile("roi", "Player", buildCatalog());
    profile.offline_cap_hours = 4;
    const kit = createEmptySkillLoadout();
    kit.equipment.Weapon = "Hammer";
    const row = { ...buildRows()[0], recommended_loadout: kit };
    const continuous = rankingRoiProfile(profile, row, false);
    expect(continuous.offline_cap_hours).toBeNull();
    expect(continuous.afk_schedule).toBe("Continuous");
    expect(continuous.skill_loadouts[row.skill_id]).toEqual(kit);
    expect(rankingRoiProfile(profile, row, true).afk_schedule)
      .toEqual({ SingleWindow: { hours: 24, offline_cap_hours: 4 } });
    expect(profile.offline_cap_hours).toBe(4);
    expect(profile.skill_loadouts[row.skill_id]).not.toBe(kit);
    const saved = createEmptySkillLoadout();
    profile.slayer_preferences.enemy_loadouts.Dragon = saved;
    const combat = rankingRoiProfile(profile, { ...row, target: { Combat: { Enemy: "Dragon" } } });
    expect(combat.slayer_preferences.enemy_loadouts.Dragon).toBe(kit);
    expect(profile.slayer_preferences.enemy_loadouts.Dragon).toBe(saved);
  });

  it("keeps an in-flight continuous ranking during an AFK-only edit and ignores post-completion events", async () => {
    const catalog = buildCatalog();
    const profile = createDefaultProfile("flight", "Hero", catalog);
    const view = (player: PlayerProfile) => (
      <RankingsView catalog={catalog} profile={player} previewLocked={false}
        onSelectTarget={vi.fn()} onOpenAfkSchedule={vi.fn()} />
    );
    let scans = 0;
    mockInvoke.mockImplementation(async (cmd: string) =>
      cmd === "start_skill_rankings" ? { job_id: ++scans } : null);
    const { rerender } = render(view(profile));
    await waitFor(() => expect(scans).toBe(1));
    rerender(view({ ...profile, afk_schedule: { Repeating: [2, 8] }, offline_cap_hours: 8 }));
    expect(scans).toBe(1);
    const rows = buildRows();
    act(() => emitEvent("rankings:complete", { job_id: 1, total_rows: rows.length, rows }));
    act(() => emitEvent("rankings:error", { job_id: 1, message: "Obsolete ranking failure" }));
    expect(screen.queryByText("Obsolete ranking failure")).toBeNull();
    expect(screen.getByTestId("ranking-row-MelvorBase:Stag")).toBeVisible();
  });

  it("keeps prior cached Rankings visible while recomputing on profile change and atomically replaces the old slot on completion", async () => {
    const catalog = buildCatalog();
    const profileV1 = createDefaultProfile("hero", "Hero", catalog);
    const profileV2: PlayerProfile = {
      ...profileV1,
      skills: {
        ...profileV1.skills,
        "MelvorBase:Hunting": { level: 92, xp: 6_600_000 },
      },
    };

    const reqV1 = {
      profile: profileV1,
      skill_id: null,
      objective: "TrueNetGpPerHr" as const,
      schedule_aware: false,
      preview_locked: false,
      use_bank_stock: true,
      optimize_owned_gear: true,
      include_craft_ups: true,
    };
    const keyV1 = buildRankingsCacheKey(reqV1, catalog);
    const keyV2 = buildRankingsCacheKey({ ...reqV1, profile: profileV2 }, catalog);

    setCachedRankings(keyV1, profileV1.id, buildRows());
    expect(getCachedRankings(keyV2)).toBeNull();
    const priorLookup = getCachedOrPriorRankings(keyV2, profileV2.id);
    expect(priorLookup?.isPrior).toBe(true);
    expect(priorLookup?.entry.value).toHaveLength(4);

    let rankingStarts = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") {
        rankingStarts += 1;
        return { job_id: rankingStarts };
      }
      return null;
    });

    // Mount RankingsView with the updated profileV2 -> must immediately display prior cached rows while scanning!
    render(
      <RankingsView
        catalog={catalog}
        profile={profileV2}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(rankingStarts).toBe(1));
    expect(screen.getByTestId("ranking-row-MelvorBase:Stag")).toBeInTheDocument();
    expect(screen.getByText(/Updating cached methods/i)).toBeInTheDocument();

    // Complete fresh scan with higher GP/hr -> replaces prior slot atomically
    const updatedRows = buildRows().map((r) =>
      r.target_id === "MelvorBase:Stag" ? { ...r, true_net_gp_per_hr: 99_000 } : r,
    );
    act(() => {
      emitEvent("rankings:complete", {
        job_id: 1,
        total_rows: updatedRows.length,
        rows: updatedRows,
      });
    });

    await waitFor(() => {
      expect(getCachedRankings(keyV2)?.value[0].true_net_gp_per_hr).toBe(99_000);
    });
    // Old fingerprint entry for the same slot was atomically replaced
    expect(getCachedRankings(keyV1)).toBeNull();
  });

  it("ignores non-gameplay metadata changes in fingerprint and hits prewarmed Combat XP rankings with zero extra scan", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const base = createDefaultProfile("hero", "Hero", catalog);
    const renamedSameData: PlayerProfile = {
      ...base,
      name: "Hero Renamed",
      updated_at_epoch_ms: base.updated_at_epoch_ms + 99_999,
      source_save_path: "/other/path/save.sav",
      completed_quests: ["MelvorBase:Q2", "MelvorBase:Q1"],
    };
    const sameSortedQuests: PlayerProfile = {
      ...base,
      completed_quests: ["MelvorBase:Q1", "MelvorBase:Q2"],
    };
    expect(buildProfileCatalogFingerprint(renamedSameData, catalog)).toBe(
      buildProfileCatalogFingerprint(sameSortedQuests, catalog),
    );
    const withNewDiscovery: PlayerProfile = {
      ...sameSortedQuests,
      discovered_items: ["MelvorBase:RareGem"],
    };
    expect(buildProfileCatalogFingerprint(withNewDiscovery, catalog)).not.toBe(
      buildProfileCatalogFingerprint(sameSortedQuests, catalog),
    );

    // Prewarm all ranking buckets (including Combat Leveling XP/hr with include_craft_ups=false)
    let rankingStarts = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "prewarm_skill_rankings") return buildRows();
      if (cmd === "prewarm_upgrade_roi") {
        return {
          target_label: "Red Dragon",
          baseline_gp_per_hr: 48_000,
          baseline_xp_per_hr: 95_000,
          candidates_evaluated: 1,
          entries: [],
        } satisfies UpgradeRoiReport;
      }
      if (cmd === "prewarm_mastery_rush") {
        return {
          skill_id: "MelvorBase:Hunting",
          skill_name: "Hunting",
          total_points: 100,
          earned_points: 0,
          earned_percent: 0,
          completed_task_count: 0,
          total_task_count: 1,
          has_saved_task_progress: true,
          current_rank: null,
          target_rank: null,
          all_ranks: [],
          points_needed: 10,
          can_reach_target: true,
          total_rush_hours: 1,
          rush_points_gained: 10,
          recommended_steps: [],
          all_tasks: [],
        };
      }
      if (cmd === "start_skill_rankings") {
        rankingStarts += 1;
        return { job_id: rankingStarts };
      }
      return null;
    });

    await prewarmProfileCache({
      profile: base,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    });

    render(
      <RankingsView
        catalog={catalog}
        profile={base}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );
    await screen.findByTestId("rankings-cache-badge");
    // Switch to Combat Leveling (XP/hr) -> MUST hit prewarmed cache with ZERO start_skill_rankings call!
    await user.click(screen.getByRole("button", { name: /Combat Leveling \(XP\/hr\)/i }));
    await screen.findByTestId("combat-mob-filter-bar");
    expect(rankingStarts).toBe(0);
  });

  it("CombatLabView caches results across remounts, keeps prior results while updating, and refreshes on Simulate", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    let combatCalls = 0;

    const makeDist = (v: number) => ({
      mean: v,
      p50: v,
      p10: v,
      p90: v,
      min: v,
      max: v,
      sample_count: 10,
      histogram: [],
    });

    const target = { Enemy: "MelvorBase:Golbin" } as const;
    const makeCombatReport = (kph: number): CombatLabReport => ({
      target,
      trials_completed: 1000,
      loadout_used: createEmptySkillLoadout(),
      encounter_summary: null,
      dungeon_waves: [],
      kills_per_hr: kph,
      dungeon_clears_per_hr: 0,
      death_probability: 0,
      survival_probability: 1,
      lethal_oneshot_warning: false,
      food_exhaustion_death_rate: 0,
      auto_eat_triggers_per_hr: 0,
      food_per_hr: 10,
      food_gp_cost_per_hr: 50,
      prayer_points_per_hr: 0,
      runes_per_hr: {},
      total_runes_per_hr: 0,
      ammo_per_hr: 0,
      consumable_gp_cost_per_hr: 50,
      gross_loot_gp_per_hr: 550,
      net_gp_per_hr: 500,
      xp_per_hr: { "MelvorBase:Attack": 1000 },
      total_xp_per_hr: 1000,
      slayer_coins_per_hr: 0,
      effects_applied_per_hr: {},
      kills_per_hr_dist: makeDist(kph),
      food_per_hr_dist: makeDist(10),
      net_gp_per_hr_dist: makeDist(500),
      final_stats: {
        global_stats: {},
        component_stats: {},
        auto_eat_threshold: {
          stat_key: "MelvorBase:CombatFood::AutoEatThreshold",
          final_value: 0.4,
          clamped_from: null,
          contributions: [],
        },
        auto_eat_limit: {
          stat_key: "MelvorBase:CombatFood::AutoEatLimit",
          final_value: 0.8,
          clamped_from: null,
          contributions: [],
        },
        auto_eat_efficiency: {
          stat_key: "MelvorBase:CombatFood::AutoEatEfficiency",
          final_value: 1,
          clamped_from: null,
          contributions: [],
        },
        unmodeled_modifiers: [],
      },
      slayer_per_enemy: {},
    });

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_combat_lab") {
        combatCalls += 1;
        return makeCombatReport(combatCalls === 1 ? 320 : 450);
      }
      return null;
    });

    const { unmount } = render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={10000}
        selectedTarget={target}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn().mockResolvedValue(undefined)}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => expect(combatCalls).toBe(1));
    const key1 = buildCombatLabCacheKey(
      {
        profile,
        target,
        loadout_override: null,
        duration_hours: 1,
        trials: 1000,
        progression_mode: "Dynamic",
        fighting_slayer_task: false,
        slayer_master_id: null,
        time_weather: profile.time_weather,
      },
      catalog,
    );
    expect(getCachedCombatLab(key1)?.value.kills_per_hr).toBe(320);
    unmount();

    // Remount with identical profile -> MUST hit cache with ZERO extra run_combat_lab IPC call!
    render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={10000}
        selectedTarget={target}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn().mockResolvedValue(undefined)}
        onOpenCalculator={vi.fn()}
      />,
    );
    expect(await screen.findByTestId("combat-cache-badge")).toBeInTheDocument();
    expect(combatCalls).toBe(1);

    // Explicit Simulate click -> bypasses cache and recomputes fresh
    await user.click(screen.getByRole("button", { name: /^Simulate$/i }));
    await waitFor(() => expect(combatCalls).toBe(2));
    expect(getCachedCombatLab(key1)?.value.kills_per_hr).toBe(450);
  });

  it("never shows a previous save's Combat Lab survival result after reimport and cancel", async () => {
    clearSimCache();
    const catalog = buildCatalog();
    const target: CombatTarget = { Enemy: "MelvorBase:Golbin" };
    const foodId = "MelvorBase:CookedShrimp";
    catalog.items.push({
      ...catalog.items[0],
      id: foodId,
      display_name: "Cooked Shrimp",
      icon_url: null,
      sells_for: { currency_id: "MelvorBase:GoldPieces", quantity: 5 },
      is_food: true,
      is_consumable: true,
      base_healing: 30,
    });
    const stocked = createDefaultProfile("hero", "Hero", catalog);
    stocked.owned_pool.bank_quantities[foodId] = 1000;
    stocked.skill_loadouts["MelvorBase:Combat"] = {
      ...createEmptySkillLoadout(),
      food: { item_id: foodId, enabled: true, depletion_mode: "Deplete", quantity_override: null },
    };
    const empty = structuredClone(stocked);
    empty.owned_pool.bank_quantities[foodId] = 0;

    let calls = 0;
    const makeDist = (v: number) => ({
      mean: v, p50: v, p10: v, p90: v, min: v, max: v, sample_count: 10, histogram: [],
    });
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_combat_lab") {
        calls += 1;
        if (calls === 1) {
          return {
            target,
            trials_completed: 1000,
            loadout_used: stocked.skill_loadouts["MelvorBase:Combat"],
            encounter_summary: null,
            dungeon_waves: [],
            kills_per_hr: 777,
            dungeon_clears_per_hr: 0,
            death_probability: 0,
            survival_probability: 1,
            lethal_oneshot_warning: false,
            food_exhaustion_death_rate: 0,
            auto_eat_triggers_per_hr: 5,
            food_per_hr: 10,
            food_gp_cost_per_hr: 50,
            prayer_points_per_hr: 0,
            runes_per_hr: {},
            total_runes_per_hr: 0,
            ammo_per_hr: 0,
            consumable_gp_cost_per_hr: 50,
            gross_loot_gp_per_hr: 550,
            net_gp_per_hr: 500,
            xp_per_hr: { "MelvorBase:Attack": 1000 },
            total_xp_per_hr: 1000,
            slayer_coins_per_hr: 0,
            effects_applied_per_hr: {},
            kills_per_hr_dist: makeDist(777),
            food_per_hr_dist: makeDist(10),
            net_gp_per_hr_dist: makeDist(500),
            final_stats: {
              global_stats: {},
              component_stats: {},
              auto_eat_threshold: { stat_key: "MelvorBase:CombatFood::AutoEatThreshold", final_value: 0.4, clamped_from: null, contributions: [] },
              auto_eat_limit: { stat_key: "MelvorBase:CombatFood::AutoEatLimit", final_value: 0.8, clamped_from: null, contributions: [] },
              auto_eat_efficiency: { stat_key: "MelvorBase:CombatFood::AutoEatEfficiency", final_value: 1, clamped_from: null, contributions: [] },
              unmodeled_modifiers: [],
            },
            slayer_per_enemy: {},
            window: {
              duration_hours: 1,
              average_kills: 777,
              average_clears: 0,
              average_food_consumed: 10,
              average_death_hours: null,
              hit_death_trials: 0,
              stalled_trials: 0,
              food_starting_quantity: 1000,
              food_depleted_trials: 0,
            },
          } satisfies CombatLabReport;
        }
        throw new Error("Simulation cancelled");
      }
      return null;
    });

    const props = {
      catalog,
      syncStatus: null,
      previewLocked: false,
      trialDepth: 10000 as const,
      selectedTarget: target,
      onSelectTarget: vi.fn(),
      onChangeProfile: vi.fn(),
      onSaveProfile: vi.fn().mockResolvedValue(undefined),
      onOpenCalculator: vi.fn(),
    };
    const { rerender, unmount } = render(<CombatLabView {...props} profile={stocked} />);
    await waitFor(() => expect(calls).toBe(1));
    expect(await screen.findByText(/777\.0 average/)).toBeInTheDocument();

    // Same-mount reimport with 0 food and cancelled refresh must clear prior report & badge.
    rerender(<CombatLabView {...props} profile={empty} />);
    await waitFor(() => expect(calls).toBe(2));
    expect(screen.queryByTestId("combat-cache-badge")).toBeNull();
    expect(screen.queryByText(/777/)).toBeNull();
    unmount();

    // Fresh remount with 0 food and cancelled refresh must also stay blank.
    render(<CombatLabView {...props} profile={empty} />);
    await waitFor(() => expect(calls).toBe(3));
    expect(screen.queryByTestId("combat-cache-badge")).toBeNull();
    expect(screen.queryByText(/777/)).toBeNull();
  });

  it("clears prior QuestsView and UpgradeRoiWidget caches on cancel and never fakes all-owned ROI", async () => {
    const catalog = buildCatalog();
    const first = createDefaultProfile("hero", "Hero", catalog);
    const second = createDefaultProfile("hero", "Hero", catalog);
    second.owned_pool.currencies["MelvorBase:GoldPieces"] = 50_000;

    let questCalls = 0;
    let roiCalls = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_quest_progression") {
        questCalls += 1;
        if (questCalls === 1) {
          return {
            total_quests: 1,
            completed_quests: 0,
            in_progress_quests: 0,
            available_quests: 1,
            next_recommended_quest_id: "test:Q1",
            quests: [
              {
                quest_id: "test:Q1",
                display_name: "Alpha Quest",
                category_id: "MelvorBase:Act1",
                category_name: "Act 1",
                description: "Description for Alpha Quest",
                status: "Available",
                current_step_index: 0,
                total_steps: 1,
                prerequisite_quests: [],
                unmet_prerequisites: [],
                skill_requirements: [],
                custom_requirements: [],
                combat_advisories: [],
                thieving_advisories: [],
                steps: [
                  {
                    step_index: 0,
                    step_id: "step-1",
                    description: "Do the first step",
                    completed: false,
                    is_current: true,
                    estimated_hours: 0.5,
                    objectives: [],
                  },
                ],
                reward_items: [],
                reward_currencies: [],
                custom_rewards: null,
                skill_prep_hours: 0,
                execution_hours: 0.5,
                total_estimated_hours: 0.5,
                ready_to_start: true,
                fast_path_tips: [],
              },
            ],
          };
        }
        throw new Error("Simulation cancelled");
      }
      if (cmd === "evaluate_upgrade_roi") {
        roiCalls += 1;
        throw new Error("Simulation cancelled");
      }
      return null;
    });

    const questRender = render(
      <QuestsView
        catalog={catalog}
        profile={first}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );
    await waitFor(() => expect(questCalls).toBe(1));
    expect((await screen.findAllByText(/Alpha Quest/)).length).toBeGreaterThan(0);

    questRender.rerender(
      <QuestsView
        catalog={catalog}
        profile={second}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );
    await waitFor(() => expect(questCalls).toBe(2));
    expect(screen.queryByTestId("quests-cache-badge")).toBeNull();
    expect(screen.queryByText(/Alpha Quest/)).toBeNull();
    questRender.unmount();

    render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={second}
        target={{ Item: { item_id: "MelvorBase:CopperOre" } }}
        objective="TrueNetGpPerHr"
      />,
    );
    await waitFor(() => expect(roiCalls).toBe(1));
    expect(await screen.findByText(/cancelled or has not run yet/i)).toBeInTheDocument();
    expect(screen.queryByText(/already own every currently unlockable/i)).toBeNull();
  });

  it("shows thrown weapon name instead of 'No ammo equipped' in Combat Lab", async () => {
    const catalog = buildCatalog();
    catalog.items.push({
      ...catalog.items[0],
      id: "MelvorBase:CopperJavelin",
      display_name: "Copper Javelin",
      icon_url: null,
      sells_for: { currency_id: "MelvorBase:GoldPieces", quantity: 100 },
      is_food: false,
      is_equipment: true,
      is_weapon: true,
      is_toolbelt: false,
      ammo_type: "MelvorBase:Javelin",
    });
    const profile = createDefaultProfile("hero", "Hero", catalog);
    const lo = createEmptySkillLoadout();
    lo.equipment["MelvorBase:Weapon"] = "MelvorBase:CopperJavelin";
    lo.ammo = null;
    profile.skill_loadouts["MelvorBase:Combat"] = lo;
    const target: CombatTarget = { Enemy: "MelvorBase:Golbin" };
    const makeDist = (v: number) => ({
      mean: v, p50: v, p10: v, p90: v, min: v, max: v, sample_count: 10, histogram: [],
    });

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_combat_lab") {
        return {
          target,
          trials_completed: 1000,
          loadout_used: lo,
          encounter_summary: null,
          dungeon_waves: [],
          kills_per_hr: 100,
          dungeon_clears_per_hr: 0,
          death_probability: 0,
          survival_probability: 1,
          lethal_oneshot_warning: false,
          food_exhaustion_death_rate: 0,
          auto_eat_triggers_per_hr: 0,
          food_per_hr: 0,
          food_gp_cost_per_hr: 0,
          prayer_points_per_hr: 0,
          runes_per_hr: {},
          total_runes_per_hr: 0,
          ammo_per_hr: 50,
          consumable_gp_cost_per_hr: 5000,
          gross_loot_gp_per_hr: 6000,
          net_gp_per_hr: 1000,
          xp_per_hr: { "MelvorBase:Ranged": 500 },
          total_xp_per_hr: 500,
          slayer_coins_per_hr: 0,
          effects_applied_per_hr: {},
          kills_per_hr_dist: makeDist(100),
          food_per_hr_dist: makeDist(0),
          net_gp_per_hr_dist: makeDist(1000),
          final_stats: {
            global_stats: {},
            component_stats: {},
            auto_eat_threshold: { stat_key: "MelvorBase:CombatFood::AutoEatThreshold", final_value: 0.4, clamped_from: null, contributions: [] },
            auto_eat_limit: { stat_key: "MelvorBase:CombatFood::AutoEatLimit", final_value: 0.8, clamped_from: null, contributions: [] },
            auto_eat_efficiency: { stat_key: "MelvorBase:CombatFood::AutoEatEfficiency", final_value: 1, clamped_from: null, contributions: [] },
            unmodeled_modifiers: [],
          },
          slayer_per_enemy: {},
        } satisfies CombatLabReport;
      }
      return null;
    });

    render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={10000}
        selectedTarget={target}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn().mockResolvedValue(undefined)}
        onOpenCalculator={vi.fn()}
      />,
    );
    expect(await screen.findByText(/Copper Javelin/)).toBeInTheDocument();
    expect(screen.queryByText(/No ammo equipped/i)).toBeNull();
  });

  it("SkillMethodsWidget auto-populates Dungeon & Enemy XP/hr, clears/hr, Time, and Safe/Lethal from cached Combat rankings when viewing Attack without clicking", async () => {
    const catalog = buildCatalog();
    catalog.dungeons = [
      {
        id: "MelvorBase:GoblinCave",
        display_name: "Goblin Cave",
        icon_url: "",
        category: "Dungeon",
        difficulty: null,
        darkness: 0,
        wave_count: 5,
        enemy_ids: ["MelvorBase:Golbin"],
        reward_item_ids: ["MelvorBase:GoblinChest"],
        unlock_requirements: [],
      },
    ];
    const profile = createDefaultProfile("hero", "Hero", catalog);
    profile.skills["MelvorBase:Attack"] = { level: 30, xp: 13_363 };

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

    setCachedRankings(combatXpKey, profile.id, [
      ...buildRows().filter((r) => r.skill_id === "MelvorBase:Combat").map((row) => ({
        ...row,
        // A larger combined rate must not outrank a better Attack method.
        effective_target_xp_per_hr: row.effective_target_xp_per_hr + 50_000,
        combat_xp_per_hr: { "MelvorBase:Attack": row.effective_target_xp_per_hr, "MelvorBase:Hitpoints": 50_000 },
      })),
      {
        target: { Combat: { Dungeon: "MelvorBase:GoblinCave" } },
        skill_id: "MelvorBase:Combat",
        target_id: "MelvorBase:GoblinCave",
        display_name: "Goblin Cave",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 22_000,
        effective_target_xp_per_hr: 82_000,
        combat_xp_per_hr: { "MelvorBase:Attack": 68_000, "MelvorBase:Hitpoints": 14_000 },
        total_combined_xp_per_hr: 82_000,
        step_only_xp_per_hr: 68_000,
        step_only_gp_per_hr: 22_000,
        kills_per_hr: 14.5,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 24,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        is_endless: true,
        rank_score: 68_000,
      },
    ]);

    render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        activeSkillId="MelvorBase:Attack"
        selectedTarget={null}
        onSelectTarget={vi.fn()}
        mode="SteadyState"
        onChangeMode={vi.fn()}
        objective="EffectiveTargetXpPerHr"
        report={null}
      />,
    );

    // Dungeon row MUST show simulated XP/hr, clears/hr, Safe badge & GP/hr automatically — NEVER "Click to sim"!
    const dungeonRow = screen.getByTestId("skill-method-row-MelvorBase:GoblinCave");
    expect(dungeonRow).toHaveTextContent(/68\.0K XP\/h/i);
    expect(dungeonRow).toHaveTextContent(/15 clr\/h/i);
    expect(dungeonRow).toHaveTextContent(/Preliminary · no deaths sampled/i);
    expect(screen.queryByText(/Click to sim/i)).not.toBeInTheDocument();

    // Attack view defaults to Best XP/hr with safe Goblin Cave (68K) ranked ahead of safe Golbin (42K)
    // and both ranked ahead of lethal Red Dragon (95K but Lethal)!
    const allRenderedRows = screen.getAllByTestId(/^skill-method-row-/);
    expect(allRenderedRows[0]).toHaveAttribute("data-testid", "skill-method-row-MelvorBase:GoblinCave");
    expect(allRenderedRows[1]).toHaveAttribute("data-testid", "skill-method-row-MelvorBase:Golbin");
    expect(allRenderedRows[2]).toHaveAttribute("data-testid", "skill-method-row-MelvorBase:Dragon");
  });

  it("single-stream scheduler pauses background prewarm when RankingsView runs a different key, deduplicates when computing the same key, and prioritizes Money Guide on the rankings tab", async () => {
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);

    // 1. Priority ordering: when activeTab === "rankings", Money Guide (Use Bank) MUST run FIRST
    const prewarmOrder: Array<{ skill_id: string | null; use_bank_stock: boolean }> = [];
    mockInvoke.mockImplementation(async (cmd: string, args: unknown) => {
      if (cmd === "prewarm_skill_rankings") {
        const req = (args as { req?: { skill_id?: string | null; use_bank_stock?: boolean } })?.req;
        prewarmOrder.push({
          skill_id: req?.skill_id ?? null,
          use_bank_stock: Boolean(req?.use_bank_stock),
        });
        return buildRows();
      }
      if (cmd === "prewarm_upgrade_roi") {
        return {
          target_label: "Red Dragon",
          baseline_gp_per_hr: 48_000,
          baseline_xp_per_hr: 95_000,
          candidates_evaluated: 1,
          entries: [],
        } satisfies UpgradeRoiReport;
      }
      if (cmd === "prewarm_mastery_rush") {
        return {
          skill_id: "MelvorBase:Hunting",
          skill_name: "Hunting",
          total_points: 100,
          earned_points: 0,
          earned_percent: 0,
          completed_task_count: 0,
          total_task_count: 1,
          has_saved_task_progress: true,
          current_rank: null,
          target_rank: null,
          all_ranks: [],
          points_needed: 10,
          can_reach_target: true,
          total_rush_hours: 1,
          rush_points_gained: 10,
          recommended_steps: [],
          all_tasks: [],
        };
      }
      return null;
    });

    await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      priority: { activeTab: "rankings" },
      isCancelled: () => false,
      onStatus: () => {},
    });
    expect(prewarmOrder[0]).toEqual({ skill_id: null, use_bank_stock: true });
    expect(prewarmOrder[1]).toEqual({ skill_id: null, use_bank_stock: false });

    // On calculator tab the visible skill comes before combat, history and money scans.
    invalidateSimCacheForProfile(profile.id);
    const calcCallOrder: string[] = [];
    const origImpl = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args: unknown) => {
      if (cmd === "prewarm_skill_rankings") {
        const req = (args as { req?: { skill_id?: string | null; use_bank_stock?: boolean } })?.req;
        calcCallOrder.push(`rk:${req?.skill_id ?? "all"}:${req?.use_bank_stock ? "bank" : "nobank"}`);
      } else if (cmd === "prewarm_mastery_rush") {
        const req = (args as { req?: { skill_id?: string } })?.req;
        calcCallOrder.push(`mr:${req?.skill_id ?? ""}`);
      }
      return origImpl ? origImpl(cmd, args) : null;
    });
    await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      priority: { activeTab: "calculator", activeSkillId: "MelvorBase:Crafting" },
      isCancelled: () => false,
      onStatus: () => {},
    });
    // No mastery rush prewarm runs on startup/loadup; Combat XP/GP comes before Money Guide on non-rankings tabs.
    expect(calcCallOrder.filter((c) => c.startsWith("mr:"))).toEqual([]);
    expect(calcCallOrder[0]).toBe("rk:MelvorBase:Combat:bank");
    expect(calcCallOrder.some((c) => c.startsWith("rk:all:"))).toBe(true);

    // 2. Foreground preemption: pausing background prewarm on RankingsView launch and resuming after completion
    invalidateSimCacheForProfile(profile.id);
    let pauseCount = 0;
    let resumeCount = 0;
    const unregister = registerBackgroundPrewarmController({
      onPause: () => {
        pauseCount += 1;
      },
      onResume: () => {
        resumeCount += 1;
      },
    });

    let rankingStarts = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") {
        rankingStarts += 1;
        return { job_id: rankingStarts };
      }
      return null;
    });

    // Pretend background prewarm is running a DIFFERENT key (Combat XP)
    setActiveBackgroundSimKey("rk:other:combatxp");
    const view1 = render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(rankingStarts).toBe(1));
    expect(pauseCount).toBe(1);
    expect(resumeCount).toBe(0);

    act(() => {
      emitEvent("rankings:complete", {
        job_id: 1,
        total_rows: 4,
        rows: buildRows(),
      });
    });

    await waitFor(() => expect(resumeCount).toBe(1));
    view1.unmount();
    unregister();

    // 3. Exact-key deduplication: if background prewarm is ALREADY computing Money Guide (Use Bank),
    // RankingsView MUST NOT spawn a duplicate start_skill_rankings call and adopts the rows when cached!
    invalidateSimCacheForProfile(profile.id);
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
    setActiveBackgroundSimKey(moneyKey);

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    // Flush pending effects before checking for a duplicate request.
    await act(async () => {
      await new Promise((r) => setTimeout(r, 30));
    });
    expect(rankingStarts).toBe(1);

    // Background prewarm finishes and populates cache -> RankingsView adopts immediately!
    act(() => {
      setCachedRankings(moneyKey, profile.id, buildRows());
      setActiveBackgroundSimKey(null);
    });
    expect(await screen.findByTestId("ranking-row-MelvorBase:Stag")).toBeInTheDocument();
    expect(rankingStarts).toBe(1);
  });

  it("displays crafts needed for target level and bank-limited craft counts in both SkillMethodsWidget and RankingsView", async () => {
    const catalog = buildCatalog();
    catalog.recipes = [
      {
        id: "MelvorBase:StagLeatherBody",
        skill_id: "MelvorBase:Crafting",
        kind: "artisan",
        display_name: "Stag Leather Body",
        icon_url: "",
        category: "Leather",
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Crafting",
              recipe_id: "MelvorBase:StagLeatherBody",
              alternative_reward_mode_id: null,
            },
          },
        },
        product_item_ids: ["MelvorBase:StagLeatherBody"],
        ingredient_item_ids: ["MelvorBase:StagLeather"],
        ingredients: [{ item_id: "MelvorBase:StagLeather", quantity: 3 }],
        base_experience: 120,
        base_interval: 3,
        requirements: [],
      },
      {
        id: "MelvorBase:StagLeatherGloves",
        skill_id: "MelvorBase:Crafting",
        kind: "artisan",
        display_name: "Stag Leather Gloves",
        icon_url: "",
        category: "Leather",
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Crafting",
              recipe_id: "MelvorBase:StagLeatherGloves",
              alternative_reward_mode_id: null,
            },
          },
        },
        product_item_ids: ["MelvorBase:StagLeatherGloves"],
        ingredient_item_ids: ["MelvorBase:StagLeather"],
        ingredients: [{ item_id: "MelvorBase:StagLeather", quantity: 1 }],
        base_experience: 60,
        base_interval: 2,
        requirements: [],
      },
    ];

    const profile = createDefaultProfile("hero", "Hero", catalog);
    profile.skills["MelvorBase:Crafting"] = { level: 50, xp: 101_333 };
    profile.owned_pool.bank_quantities["MelvorBase:StagLeather"] = 1_200;

    profile.owned_pool.consumable_quantities["MelvorBase:StagLeather"] = 1_100;

    // Cached preservation-adjusted counts take precedence over the raw fallback.
    const craftRow: SkillRankingRow = {
      ...buildRows()[1],
      is_endless: false,
      uses_bank_stock: true,
      sustainable_hours: 1.5,
      actions_per_hr: 320,
      bank_limited_actions: 480,
      effective_target_xp_per_hr: 80_000,
    };
    craftRow.calculator_settings = {
      mode: { TargetQuantity: 480 }, use_bank_for_submaterials: true, objective: "TrueNetGpPerHr",
      denominator: "WallClockMax", progression_mode: "Dynamic", afk_schedule: "Continuous",
      steady_state_hours: 24, preview_locked: false, fund_gp: true,
    };
    craftRow.recommended_loadout = createEmptySkillLoadout();
    const selectQuote = vi.fn();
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
    const otherPolicy = buildRankingsCacheKey({
      profile, skill_id: "MelvorBase:Crafting", objective: "EffectiveTargetXpPerHr",
      preview_locked: false, schedule_aware: false, use_bank_stock: false,
      optimize_owned_gear: true, include_craft_ups: false,
    }, catalog);
    setCachedRankings(otherPolicy, profile.id, [
      { ...craftRow, effective_target_xp_per_hr: 999_999, uses_bank_stock: false },
    ]);
    setCachedRankings(moneyKey, profile.id, [craftRow]);

    // 1. SkillMethodsWidget on Crafting shows BOTH crafts needed for Lv 60 AND bank-limited crafts!
    const view1 = render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        activeSkillId="MelvorBase:Crafting"
        selectedTarget={null}
        onSelectTarget={selectQuote}
        mode="SteadyState"
        onChangeMode={vi.fn()}
        objective="EffectiveTargetXpPerHr"
        report={null}
      />,
    );
    expect(screen.getByText(/Crafts \/ Bank/i)).toBeInTheDocument();
    expect(screen.getByTestId("bank-crafts-MelvorBase:StagLeatherBody")).toHaveTextContent(
      /Bank: 480/i,
    );
    // Uncached gloves use the effective item balance and disclose omitted costs.
    expect(screen.getByTestId("bank-crafts-MelvorBase:StagLeatherGloves")).toHaveTextContent(
      /Bank: 1,100/i,
    );
    expect(screen.getByTestId("bank-crafts-MelvorBase:StagLeatherGloves").title)
      .toContain("Excludes currency costs");
    await userEvent.setup().click(screen.getByTestId("skill-method-row-MelvorBase:StagLeatherBody"));
    expect(selectQuote).toHaveBeenCalledWith(craftRow.target, false, craftRow);
    view1.unmount();

    // 2. RankingsView shows bank-limited crafts on BOTH the Bank-Limited badge and the XP/hr subline
    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );
    const rankRow = await screen.findByTestId("ranking-row-MelvorBase:StagLeatherBody");
    expect(rankRow).toHaveTextContent(/Bank-Limited · 480 crafts · 1h 30m/i);
    expect(screen.getByTestId("ranking-bank-crafts-MelvorBase:StagLeatherBody")).toHaveTextContent(
      /480 crafts · \+120\.0K XP/i,
    );
  });

  it("guideConditions produces identical hashes whether optional fields are explicit null or omitted/undefined", () => {
    const catalog = buildCatalog();
    const base = createDefaultProfile("hero", "Hero", catalog);

    const withExplicitNulls: PlayerProfile = {
      ...base,
      offline_cap_hours: null,
      afk_schedule: { SingleWindow: { hours: 8, offline_cap_hours: null } },
      time_weather: { Pinned: { day_segment: null, weather_type: null } },
      skill_loadouts: {
        "MelvorBase:Attack": {
          ...createEmptySkillLoadout(),
          food: {
            item_id: "MelvorBase:Shrimp",
            depletion_mode: "Deplete",
            quantity_override: null,
            enabled: true,
          },
          potion: null,
          bait: null,
          trap: null,
          ammo: null,
          attack_stance: null,
          magic_spell: null,
          magic_imbuement: null,
        },
      },
      hunting_animal_configs: {
        "MelvorBase:Stag": {
          selected_trap: null,
          use_bait: false,
          trapless_enabled: true,
        },
      },
      slayer_preferences: {
        ...base.slayer_preferences,
        enemy_loadouts: {
          "MelvorBase:Golbin": {
            ...createEmptySkillLoadout(),
            food: null,
            potion: null,
            bait: null,
            trap: null,
            ammo: null,
            attack_stance: null,
            magic_spell: null,
            magic_imbuement: null,
          },
        },
      },
    };

    const withOmittedAndUndefined: PlayerProfile = {
      ...base,
      offline_cap_hours: undefined,
      afk_schedule: { SingleWindow: { hours: 8 } },
      time_weather: { Pinned: { day_segment: undefined } },
      skill_loadouts: {
        "MelvorBase:Attack": {
          equipment: {},
          toolbelt: {},
          food: {
            item_id: "MelvorBase:Shrimp",
            depletion_mode: "Deplete",
            enabled: true,
          },
          extra_consumables: {},
          prayers: {},
          rune_depletion_mode: "Deplete",
          prayer_depletion_mode: "Deplete",
          trapless_enabled: false,
        },
      },
      hunting_animal_configs: {
        "MelvorBase:Stag": {
          use_bait: false,
          trapless_enabled: true,
        },
      },
      slayer_preferences: {
        ...base.slayer_preferences,
        enemy_loadouts: {
          "MelvorBase:Golbin": {
            equipment: {},
            toolbelt: {},
            extra_consumables: {},
            prayers: {},
            rune_depletion_mode: "Deplete",
            prayer_depletion_mode: "Deplete",
            trapless_enabled: false,
          },
        },
      },
    };
    delete withOmittedAndUndefined.offline_cap_hours;

    expect(guideConditions(withExplicitNulls, catalog.fingerprint)).toBe(
      guideConditions(withOmittedAndUndefined, catalog.fingerprint),
    );
    expect(guideConditions(withExplicitNulls, null)).toBe(
      guideConditions(withOmittedAndUndefined, undefined),
    );
    // Non-nullish value changes still invalidate the hash
    const changed = {
      ...withOmittedAndUndefined,
      offline_cap_hours: 12,
    };
    expect(guideConditions(changed, catalog.fingerprint)).not.toBe(
      guideConditions(withOmittedAndUndefined, catalog.fingerprint),
    );
  });
});
