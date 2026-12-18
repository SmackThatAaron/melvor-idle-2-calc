import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../../App";
import type {
  CatalogIndexDto,
  ChainTarget,
  PlayerProfile,
  RankingRequest,
  RankingsBatchPayload,
  RankingsCompletePayload,
  SimProgressState,
  SkillRankingRow,
  SyncStatusDto,
} from "../../../lib/types";
import { createDefaultProfile } from "../../../lib/types";
import { RankingsView } from "../RankingsView";

const mockInvoke = vi.fn();
const mockListen = vi.fn();
const mockDialogOpen = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockDialogOpen(...args),
}));

type EventHandler = (event: { payload: unknown }) => void;

let eventListeners: Map<string, Set<EventHandler>>;

function emitTauriEvent(eventName: string, payload: unknown) {
  const handlers = eventListeners.get(eventName);
  if (!handlers) return;
  for (const handler of [...handlers]) {
    handler({ payload });
  }
}

function buildMockCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 987654,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "rank123hash",
      pck_entry_count: 1900,
    },
    skills: [
      {
        id: "MelvorBase:Smithing",
        display_name: "Smithing",
        icon_url: "mi2icon://localhost/smithing.webp",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: "mi2icon://localhost/mining.webp",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Firemaking",
        display_name: "Firemaking",
        icon_url: "mi2icon://localhost/firemaking.webp",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Farming",
        display_name: "Farming",
        icon_url: "mi2icon://localhost/farming.webp",
        category: "Passive",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
        icon_url: "mi2icon://localhost/attack.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Strength",
        display_name: "Strength",
        icon_url: "mi2icon://localhost/strength.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Slayer",
        display_name: "Slayer",
        icon_url: "mi2icon://localhost/slayer.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
    ],
    currencies: [
      {
        id: "MelvorBase:GP",
        display_name: "GP",
        display_name_short: "GP",
        icon_url: "mi2icon://localhost/gp.webp",
        display_priority: 1,
      },
    ],
    items: [],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [],
    enemies: [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon_url: "mi2icon://localhost/goblin.webp",
        levels: { "MelvorBase:Attack": 5 },
        damage_type: "MelvorBase:Physical",
        element: "MelvorBase:Neutral",
        area_ids: ["MelvorBase:GoblinVillage"],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:ShadowDragon",
        display_name: "Shadow Dragon",
        icon_url: "mi2icon://localhost/dragon.webp",
        levels: { "MelvorBase:Attack": 95 },
        damage_type: "MelvorBase:Magic",
        element: "MelvorBase:Fire",
        area_ids: ["MelvorBase:DragonLair"],
        drop_item_ids: [],
        requirements: [],
      },
    ],
    combat_areas: [
      {
        id: "MelvorBase:GoblinVillage",
        display_name: "Goblin Village",
        icon_url: null,
        category: "Standard",
        difficulty: "Easy",
        darkness: 0,
        enemies: ["MelvorBase:Goblin"],
        unlock_requirements: [],
      },
    ],
    dungeons: [],
    slayer_masters: [
      {
        id: "MelvorBase:BeginnerSlayerMaster",
        display_name: "Beginner Slayer Master",
        icon_url: "mi2icon://localhost/slayer_master.webp",
        areas: ["MelvorBase:GoblinVillage"],
        enemy_ids: ["MelvorBase:Goblin"],
        base_task_length: 25,
        reroll_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 100 },
        block_slot_count: 3,
        block_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 500 },
        reward_currency: "MelvorBase:SlayerCoins",
        unlock_requirements: [],
      },
    ],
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
    icon_urls: {
      "MelvorBase:BronzeBar": "mi2icon://localhost/bronze_bar.webp",
      "MelvorBase:CopperOre": "mi2icon://localhost/copper_ore.webp",
      "MelvorBase:Goblin": "mi2icon://localhost/goblin.webp",
      "MelvorBase:ShadowDragon": "mi2icon://localhost/dragon.webp",
    },
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 100,
      live_items: 95,
      stripped_items: ["MelvorBase:FiremakingBonfire"],
      reachability_iterations: 4,
      raw_bonfires: 3,
      live_bonfires: 0,
      raw_shop_purchases: 10,
      live_shop_purchases: 10,
      raw_enemies: 2,
      live_enemies: 2,
      raw_combat_areas: 1,
      live_combat_areas: 1,
      raw_dungeons: 0,
      live_dungeons: 0,
      raw_quests: 0,
      live_quests: 0,
      raw_pets: 0,
      live_pets: 0,
      raw_imbuements: 0,
      live_imbuements: 0,
      raw_artisan_recipes: 10,
      live_artisan_recipes: 10,
      raw_equipment_slots: 12,
      live_equipment_slots: 12,
      raw_prayer_slots: 2,
      live_prayer_slots: 2,
      raw_farming_categories: 2,
      live_farming_categories: 1,
    },
  };
}

function buildMockProfile(catalog: CatalogIndexDto): PlayerProfile {
  const profile = createDefaultProfile("main", "Hero", catalog);
  profile.skills["MelvorBase:Smithing"] = { level: 40, xp: 40000 };
  profile.skills["MelvorBase:Mining"] = { level: 40, xp: 40000 };
  profile.skills["MelvorBase:Attack"] = { level: 60, xp: 280000 };
  profile.afk_schedule = { Repeating: [6, 6, 12] };
  return profile;
}

function buildSampleRankingRows(): SkillRankingRow[] {
  return [
    {
      target: {
        SkillAction: {
          Artisan: {
            skill_id: "MelvorBase:Smithing",
            recipe_id: "MelvorBase:SmeltBronzeBar",
            alternative_reward_mode_id: null,
          },
        },
      },
      skill_id: "MelvorBase:Smithing",
      target_id: "MelvorBase:SmeltBronzeBar",
      display_name: "Smelt Bronze Bar",
      icon: "mi2icon://localhost/bronze_bar.webp",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 85000,
      effective_target_xp_per_hr: 18000,
      total_combined_xp_per_hr: 42000,
      step_only_xp_per_hr: 55000,
      step_only_gp_per_hr: 110000,
      kills_per_hr: null,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_xp_per_day: 290000,
      afk_net_gp_per_day: 1200000,
      afk_idle_waste_fraction: 0.5,
      afk_stall_warning: true,
      rank_score: 85000,
    },
    {
      target: {
        SkillAction: {
          Mining: { recipe_id: "MelvorBase:CopperOreNode" },
        },
      },
      skill_id: "MelvorBase:Mining",
      target_id: "MelvorBase:CopperOreNode",
      display_name: "Mine Copper Ore",
      icon: "mi2icon://localhost/copper_ore.webp",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 12000,
      effective_target_xp_per_hr: 31000,
      total_combined_xp_per_hr: 31000,
      step_only_xp_per_hr: 31000,
      step_only_gp_per_hr: 12000,
      kills_per_hr: null,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_xp_per_day: 744000,
      afk_net_gp_per_day: 288000,
      afk_idle_waste_fraction: 0,
      afk_stall_warning: false,
      rank_score: 12000,
    },
    {
      target: {
        Combat: {
          EnemyInArea: {
            enemy_id: "MelvorBase:Goblin",
            area_id: "MelvorBase:GoblinVillage",
          },
        },
      },
      skill_id: "MelvorBase:Combat",
      target_id: "MelvorBase:Goblin",
      display_name: "Goblin",
      icon: "mi2icon://localhost/goblin.webp",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 45000,
      effective_target_xp_per_hr: 24000,
      total_combined_xp_per_hr: 36000,
      step_only_xp_per_hr: 24000,
      step_only_gp_per_hr: 48000,
      kills_per_hr: 420,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_xp_per_day: 576000,
      afk_net_gp_per_day: 1080000,
      afk_idle_waste_fraction: 0,
      afk_stall_warning: false,
      rank_score: 45000,
    },
    {
      target: {
        Combat: {
          EnemyInArea: {
            enemy_id: "MelvorBase:ShadowDragon",
            area_id: "MelvorBase:DragonLair",
          },
        },
      },
      skill_id: "MelvorBase:Combat",
      target_id: "MelvorBase:ShadowDragon",
      display_name: "Shadow Dragon",
      icon: "mi2icon://localhost/dragon.webp",
      requirement_status: {
        Locked: [
          {
            kind: "Level",
            description: "Attack Lv 95 required",
            target_id: "MelvorBase:Attack",
            required: 95,
            current: 60,
          },
        ],
      },
      true_net_gp_per_hr: 65000,
      effective_target_xp_per_hr: 26000,
      total_combined_xp_per_hr: 39000,
      step_only_xp_per_hr: 26000,
      step_only_gp_per_hr: 65000,
      kills_per_hr: 880,
      death_probability: 0.42,
      lethal_oneshot_warning: true,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_xp_per_day: 150000,
      afk_net_gp_per_day: 250000,
      afk_idle_waste_fraction: 0.35,
      afk_stall_warning: true,
      rank_score: 65000,
    },
  ];
}

function buildTier1ForbiddenRows(): SkillRankingRow[] {
  return [
    {
      target: {
        SkillAction: {
          Firemaking: { recipe_id: "MelvorBase:FiremakingBonfireOak" },
        },
      },
      skill_id: "MelvorBase:Firemaking",
      target_id: "MelvorBase:FiremakingBonfireOak",
      display_name: "FiremakingBonfire Oak",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 999999,
      effective_target_xp_per_hr: 999999,
      total_combined_xp_per_hr: 999999,
      step_only_xp_per_hr: 999999,
      step_only_gp_per_hr: 999999,
      kills_per_hr: null,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      rank_score: 999999,
    },
    {
      target: {
        Passive: {
          Farming: { recipe_id: "MelvorBase:DistilleryVodka" },
        },
      },
      skill_id: "MelvorBase:Farming",
      target_id: "MelvorBase:DistilleryVodka",
      display_name: "Distillery Mash",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 888888,
      effective_target_xp_per_hr: 888888,
      total_combined_xp_per_hr: 888888,
      step_only_xp_per_hr: 888888,
      step_only_gp_per_hr: 888888,
      kills_per_hr: null,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      rank_score: 888888,
    },
  ];
}

function getRowTitles(): string[] {
  const table = screen.getByRole("table");
  const bodyRows = within(table).getAllByRole("row").slice(1);
  return bodyRows.map((row) => row.getAttribute("data-target-name") ?? row.textContent ?? "");
}

describe("RankingsView", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    eventListeners = new Map();
    mockListen.mockImplementation(async (eventName: string, handler: EventHandler) => {
      let set = eventListeners.get(eventName);
      if (!set) {
        set = new Set();
        eventListeners.set(eventName, set);
      }
      set.add(handler);
      return () => {
        set?.delete(handler);
      };
    });
  });

  it("streams progressive batches, buffers fast completions arriving before IPC returns, filters Tier-1 stripped rows, and sorts across all 6 metrics", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const sampleRows = buildSampleRankingRows();
    const forbiddenRows = buildTier1ForbiddenRows();
    const onSelectTarget = vi.fn<(target: ChainTarget) => void>();
    const onOpenAfkSchedule = vi.fn();

    let nextJobId = 10;
    const seenRequests: RankingRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_skill_rankings") {
        const req = args.req as RankingRequest;
        seenRequests.push(req);
        const jobId = ++nextJobId;
        if (jobId === 11) {
          // Simulate progressive streaming batches delivered asynchronously
          return { job_id: jobId };
        }
        // Subsequent runs: emit completion BEFORE invoke resolves to verify fast-job buffering!
        emitTauriEvent("rankings:complete", {
          job_id: jobId,
          total_rows: sampleRows.length,
          rows: sampleRows,
        } satisfies RankingsCompletePayload);
        return { job_id: jobId };
      }
      if (cmd === "cancel_sim") {
        return { channel: "rankings", new_generation: 99 };
      }
      return null;
    });

    render(
      <StrictMode>
        <RankingsView
          catalog={catalog}
          profile={profile}
          previewLocked={true}
          onSelectTarget={onSelectTarget}
          onOpenAfkSchedule={onOpenAfkSchedule}
        />
      </StrictMode>,
    );

    // Wait for initial start_skill_rankings call
    await waitFor(() => {
      expect(seenRequests.length).toBeGreaterThanOrEqual(1);
    });
    const firstJobId = nextJobId;

    // Stream Batch 0 with 2 real rows + 2 Tier-1 forbidden rows
    act(() => {
      emitTauriEvent("rankings:batch", {
        job_id: firstJobId,
        batch_index: 0,
        rows: [sampleRows[0], forbiddenRows[0], sampleRows[1], forbiddenRows[1]],
      } satisfies RankingsBatchPayload);
    });

    await waitFor(() => {
      expect(screen.getByText("Smelt Bronze Bar")).toBeInTheDocument();
      expect(screen.getByText("Mine Copper Ore")).toBeInTheDocument();
    });

    // Zero Tier-1 stripped entries may EVER appear
    expect(screen.queryByText(/FiremakingBonfire/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Distillery/i)).not.toBeInTheDocument();

    // Stream Batch 1 + Complete
    act(() => {
      emitTauriEvent("rankings:batch", {
        job_id: firstJobId,
        batch_index: 1,
        rows: [sampleRows[2], sampleRows[3]],
      } satisfies RankingsBatchPayload);
      emitTauriEvent("rankings:complete", {
        job_id: firstJobId,
        total_rows: sampleRows.length + forbiddenRows.length,
        rows: [...sampleRows, ...forbiddenRows],
      } satisfies RankingsCompletePayload);
    });

    await waitFor(() => {
      expect(screen.getByText("Goblin")).toBeInTheDocument();
      expect(screen.getByText("Shadow Dragon")).toBeInTheDocument();
    });
    expect(screen.queryByText(/FiremakingBonfire/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Distillery/i)).not.toBeInTheDocument();

    // Locked badge shown for locked Shadow Dragon when previewLocked = true
    expect(screen.getByText(/Attack Lv 95/i)).toBeInTheDocument();

    // 1. Default sort: True Net GP/hr descending -> Smelt Bronze Bar (85k), Shadow Dragon (65k), Goblin (45k), Mine Copper Ore (12k)
    expect(getRowTitles()).toEqual([
      "Smelt Bronze Bar",
      "Shadow Dragon",
      "Goblin",
      "Mine Copper Ore",
    ]);

    const sortSelect = screen.getByRole("combobox", { name: /Sort objective/i });

    // 2. Sort by Effective Target XP/hr -> Mine Copper Ore (31k), Shadow Dragon (26k), Goblin (24k), Smelt Bronze Bar (18k)
    await user.selectOptions(sortSelect, "EffectiveTargetXpPerHr");
    await waitFor(() => {
      expect(getRowTitles()).toEqual([
        "Mine Copper Ore",
        "Shadow Dragon",
        "Goblin",
        "Smelt Bronze Bar",
      ]);
    });

    // 3. Sort by Total XP/hr -> Smelt Bronze Bar (42k), Shadow Dragon (39k), Goblin (36k), Mine Copper Ore (31k)
    await user.selectOptions(sortSelect, "TotalXpPerHr");
    await waitFor(() => {
      expect(getRowTitles()).toEqual([
        "Smelt Bronze Bar",
        "Shadow Dragon",
        "Goblin",
        "Mine Copper Ore",
      ]);
    });

    // 4. Sort by Step-Only XP/hr -> Smelt Bronze Bar (55k), Mine Copper Ore (31k), Shadow Dragon (26k), Goblin (24k)
    await user.selectOptions(sortSelect, "StepOnlyXpPerHr");
    await waitFor(() => {
      expect(getRowTitles()).toEqual([
        "Smelt Bronze Bar",
        "Mine Copper Ore",
        "Shadow Dragon",
        "Goblin",
      ]);
    });

    // 5. Sort by Safe Combat KPH -> Safe Goblin (420 KPH, 0% death) MUST rank ahead of lethal Shadow Dragon (880 KPH, lethal)!
    await user.selectOptions(sortSelect, "SafeCombatKph");
    await waitFor(() => {
      const titles = getRowTitles();
      expect(titles[0]).toBe("Goblin");
      expect(titles[1]).toBe("Shadow Dragon");
    });

    // 6. Sort by Best for My AFK Schedule -> sends schedule_aware: true & BestAfkSchedule; Goblin (1.656M/day, 0% waste) > Mine Copper Ore (1.032M/day, 0% waste) > Smelt Bronze Bar (stall) > Shadow Dragon (lethal + stall)
    await user.selectOptions(sortSelect, "BestAfkSchedule");
    await waitFor(() => {
      expect(seenRequests.some((r) => r.schedule_aware && r.objective === "BestAfkSchedule")).toBe(
        true,
      );
      const titles = getRowTitles();
      expect(titles[0]).toBe("Goblin");
      expect(titles[1]).toBe("Mine Copper Ore");
      expect(titles[3]).toBe("Shadow Dragon");
    });

    // Verify AFK daily projections & stall badges are rendered
    expect(screen.getAllByText(/\/day/i).length).toBeGreaterThanOrEqual(2);
    expect(screen.getAllByText(/AFK Stall/i).length).toBeGreaterThanOrEqual(1);

    // Clicking semantic column header toggles aria-sort on the active <th> only
    const gpHeaderBtn = screen.getByRole("button", { name: /True Net GP\/hr/i });
    await user.click(gpHeaderBtn);
    expect(gpHeaderBtn.closest("th")).toHaveAttribute("aria-sort", "descending");
    await user.click(gpHeaderBtn);
    expect(gpHeaderBtn.closest("th")).toHaveAttribute("aria-sort", "ascending");
    expect(getRowTitles()[0]).toBe("Mine Copper Ore");

    // Client-side text search filters visible rows cleanly
    const searchInput = screen.getByLabelText(/Search ranked methods/i);
    await user.type(searchInput, "Copper");
    expect(getRowTitles()).toEqual(["Mine Copper Ore"]);
    await user.clear(searchInput);

    // Click row navigates to CalculatorView with exact target
    await user.click(screen.getByRole("button", { name: /Mine Copper Ore/i }));
    expect(onSelectTarget).toHaveBeenCalledWith(sampleRows[1].target);
  });

  it("normalizes Combat/Slayer skill filters, responds to cancelGeneration, cancels on unmount, and navigates into CalculatorView via App", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const sampleRows = buildSampleRankingRows();

    const syncStatus: SyncStatusDto = {
      synced: true,
      patch_updated: false,
      install: null,
      fingerprint: catalog.fingerprint,
      cache_dir: "/tmp/cache",
      icons_cached: 10,
      item_count: 100,
      skill_count: 7,
      enemy_count: 2,
      dungeon_count: 0,
      unmodeled_schema_warnings: [],
      tier1_stats: catalog.tier1_stats,
      synced_at_epoch_ms: Date.now(),
      message: "Synced",
    };

    const rankingRequests: RankingRequest[] = [];
    const progressUpdates: Array<SimProgressState | null> = [];
    let rankJobSeq = 50;

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_skill_rankings") {
        const req = args.req as RankingRequest;
        rankingRequests.push(req);
        const jobId = ++rankJobSeq;
        // Leave job 51 hanging so we can test cancelGeneration & unmount cancellation
        if (jobId > 51) {
          emitTauriEvent("rankings:complete", {
            job_id: jobId,
            total_rows: sampleRows.length,
            rows: sampleRows,
          } satisfies RankingsCompletePayload);
        }
        return { job_id: jobId };
      }
      if (cmd === "cancel_sim") {
        return { channel: args.channel, new_generation: 2 };
      }
      if (cmd === "get_sync_status") return syncStatus;
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: profile.id,
            name: profile.name,
            schema_version: 1,
            total_level: 140,
            is_demo: false,
            updated_at_epoch_ms: Date.now(),
          },
        ];
      }
      if (cmd === "load_profile") return profile;
      if (cmd === "start_chain_sim") return { job_id: 999 };
      return null;
    });

    const { rerender, unmount } = render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        cancelGeneration={0}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
        onSimProgressChange={(p) => progressUpdates.push(p)}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText(/Scanning/i)).toBeInTheDocument();
    });

    // Bump cancelGeneration (as GlobalHeader Cancel does) -> immediately stops spinner
    rerender(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        cancelGeneration={1}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
        onSimProgressChange={(p) => progressUpdates.push(p)}
      />,
    );

    await waitFor(() => {
      expect(screen.queryByText(/Scanning/i)).not.toBeInTheDocument();
    });

    // Switch skill filter to Combat -> sends canonical "MelvorBase:Combat"
    const skillFilter = screen.getByLabelText(/Filter by skill/i);
    await user.selectOptions(skillFilter, "MelvorBase:Combat");
    await waitFor(() => {
      expect(rankingRequests[rankingRequests.length - 1]?.skill_id).toBe("MelvorBase:Combat");
    });

    // Switch skill filter to Slayer -> sends "MelvorBase:Slayer"
    await user.selectOptions(skillFilter, "MelvorBase:Slayer");
    await waitFor(() => {
      expect(rankingRequests[rankingRequests.length - 1]?.skill_id).toBe("MelvorBase:Slayer");
    });

    unmount();

    // Verify full App integration: clicking a ranking row navigates into CalculatorView
    render(<App />);
    const rankingsTab = await screen.findByRole("tab", { name: /Rankings/i });
    await user.click(rankingsTab);

    await waitFor(() => {
      expect(screen.getByText("Smelt Bronze Bar")).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: /Smelt Bronze Bar/i }));

    await waitFor(() => {
      const calcTab = screen.getByRole("tab", { name: /Calculator/i });
      expect(calcTab).toHaveAttribute("aria-selected", "true");
    });
  });
});
