import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { UpgradeRoiWidget } from "../../features/calculator/UpgradeRoiWidget";
import { RankingsView } from "../../features/rankings/RankingsView";
import { prewarmProfileCache, type PrewarmStatus } from "../prewarmCache";
import {
  buildProfileCatalogFingerprint,
  buildRankingsCacheKey,
  getCachedRankings,
  invalidateSimCacheForProfile,
  setCachedRankings,
} from "../simCache";
import type {
  CatalogIndexDto,
  PlayerProfile,
  SkillRankingRow,
  UpgradeRoiReport,
} from "../types";
import { createDefaultProfile } from "../types";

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
});
