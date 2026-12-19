import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { SkillMethodsWidget } from "../../features/calculator/SkillMethodsWidget";
import { UpgradeRoiWidget } from "../../features/calculator/UpgradeRoiWidget";
import { CombatLabView } from "../../features/combat/CombatLabView";
import { RankingsView } from "../../features/rankings/RankingsView";
import { prewarmProfileCache, type PrewarmStatus } from "../prewarmCache";
import {
  buildAfkScheduleCacheKey,
  buildChainCacheKey,
  buildCombatLabCacheKey,
  buildProfileCatalogFingerprint,
  buildRankingsCacheKey,
  getCachedCombatLab,
  getCachedOrPriorRankings,
  getCachedRankings,
  invalidateSimCacheForProfile,
  setCachedRankings,
} from "../simCache";
import {
  registerBackgroundPrewarmController,
  setActiveBackgroundSimKey,
} from "../simScheduler";
import type {
  CatalogIndexDto,
  CombatLabReport,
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

  it("keeps bank-first and self-supplied calculations separate in both plan and AFK caches", () => {
    const catalog = buildCatalog();
    const bank = {
      profile: createDefaultProfile("hero", "Hero", catalog),
      target: { Item: { item_id: "MelvorBase:StagHide" } },
      mode: { TargetQuantity: 100 },
    };
    const self = { ...bank, self_supply_quantity: true };
    const explicitBank = { ...bank, self_supply_quantity: false };
    expect(buildChainCacheKey(bank, catalog)).not.toBe(buildChainCacheKey(self, catalog));
    expect(buildChainCacheKey(bank, catalog)).toBe(buildChainCacheKey(explicitBank, catalog));
    expect(buildAfkScheduleCacheKey(bank, "Continuous", catalog))
      .not.toBe(buildAfkScheduleCacheKey(self, "Continuous", catalog));
    expect(buildAfkScheduleCacheKey(bank, "Continuous", catalog))
      .toBe(buildAfkScheduleCacheKey(explicitBank, "Continuous", catalog));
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

  it("prewarmProfileCache populates all ranking, ROI, and Mastery Rush buckets on load, skips 0ms when already cached, and force-refreshes on save import", async () => {
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Hero", catalog);
    let prewarmRankCalls = 0;
    let prewarmRoiCalls = 0;
    let prewarmMasteryCalls = 0;

    mockInvoke.mockImplementation(async (cmd: string, args: unknown) => {
      if (cmd === "prewarm_skill_rankings") {
        prewarmRankCalls += 1;
        return buildRows();
      }
      if (cmd === "prewarm_upgrade_roi") {
        prewarmRoiCalls += 1;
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
    expect(prewarmRoiCalls).toBe(1);
    expect(prewarmMasteryCalls).toBe(3); // Hunting, Crafting, Attack in mock catalog
    expect(first.populated).toBe(8);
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
    expect(prewarmRoiCalls).toBe(1);
    expect(prewarmMasteryCalls).toBe(3);
    expect(second.populated).toBe(0);

    // Force refresh (on save import or Refresh All Sims button) -> recalculates all buckets fresh
    const third = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      forceRefresh: true,
      isCancelled: () => false,
      onStatus: () => {},
    });
    expect(prewarmRankCalls).toBe(8);
    expect(prewarmRoiCalls).toBe(2);
    expect(prewarmMasteryCalls).toBe(6);
    expect(third.populated).toBe(8);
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
        progression_mode: "FrozenSnapshot",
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
      ...buildRows().filter((r) => r.skill_id === "MelvorBase:Combat"),
      {
        target: { Combat: { Dungeon: "MelvorBase:GoblinCave" } },
        skill_id: "MelvorBase:Combat",
        target_id: "MelvorBase:GoblinCave",
        display_name: "Goblin Cave",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 22_000,
        effective_target_xp_per_hr: 68_000,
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
    expect(dungeonRow).toHaveTextContent(/Safe/i);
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

    // Give effects a tick to run -> zero new start_skill_rankings calls!
    await new Promise((r) => setTimeout(r, 30));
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

    // Seed cached ranking with preservation-adjusted bank_limited_actions (480 crafts vs 400 raw!)
    const craftRow: SkillRankingRow = {
      ...buildRows()[1],
      is_endless: false,
      uses_bank_stock: true,
      sustainable_hours: 1.5,
      actions_per_hr: 320,
      bank_limited_actions: 480,
      effective_target_xp_per_hr: 80_000,
    };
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
    setCachedRankings(moneyKey, profile.id, [craftRow]);

    // 1. SkillMethodsWidget on Crafting shows BOTH crafts needed for Lv 60 AND bank-limited crafts!
    const view1 = render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        activeSkillId="MelvorBase:Crafting"
        selectedTarget={null}
        onSelectTarget={vi.fn()}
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
    // Gloves wasn't in cached ranking -> falls back cleanly to raw bank count (1,200 / 1 = 1,200)
    expect(screen.getByTestId("bank-crafts-MelvorBase:StagLeatherGloves")).toHaveTextContent(
      /Bank: 1,200/i,
    );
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
});
