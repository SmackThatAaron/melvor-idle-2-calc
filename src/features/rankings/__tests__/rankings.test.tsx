import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode } from "react";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { App } from "../../../App";
import {
  buildMasteryRushCacheKey,
  buildRankingsCacheKey,
  clearSimCache,
  setCachedMasteryRush,
  setCachedRankings,
} from "../../../lib/simCache";
import {
  acquireForegroundSim,
  beginBackgroundSim,
  hasActiveForegroundSim,
  resetSimScheduler,
} from "../../../lib/simScheduler";
import type {
  CatalogIndexDto,
  ChainSimulationReport,
  ChainTarget,
  DistributionSummary,
  MasteryRushReport,
  PlayerProfile,
  RankingRequest,
  RankingsBatchPayload,
  RankingsCompletePayload,
  SimCompletePayload,
  SimProgressPayload,
  SimProgressState,
  SkillRankingRow,
  SyncStatusDto,
} from "../../../lib/types";
import { readPlan, writePlan } from "../../calculator/savedPlan";
import { createDefaultProfile, createEmptySkillLoadout } from "../../../lib/types";
import { MasteryRushPanel } from "../MasteryRushPanel";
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

  it("explains missing ingredients and ranks a real loss ahead of an unavailable quote", async () => {
    clearSimCache();
    onTestFinished(() => clearSimCache());
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const [blocked, valid] = buildSampleRankingRows();
    blocked.true_net_gp_per_hr = 0;
    blocked.blocked_reason = "Insufficient Copper Ore. No selected source replaced the shortfall.";
    blocked.is_endless = false;
    blocked.sustainable_hours = 0;
    valid.true_net_gp_per_hr = -100;
    let job = 0;
    mockInvoke.mockImplementation(async cmd => cmd === "start_skill_rankings" ? { job_id: ++job } : null);
    render(<RankingsView catalog={catalog} profile={profile} previewLocked={false}
      onSelectTarget={vi.fn()} onOpenAfkSchedule={vi.fn()} />);
    await waitFor(() => expect(job).toBe(1));
    act(() => emitTauriEvent("rankings:complete", {
      job_id: job, total_rows: 2, rows: [blocked, valid],
    }));
    const row = (await screen.findByText(/Insufficient Copper Ore/)).closest("tr")!;
    expect(within(row).getByText("Unavailable")).toBeInTheDocument();
    expect(within(row).queryByText("0 GP/hr")).toBeNull();
    expect(within(row).queryByText("Finite")).toBeNull();
    expect(row.previousElementSibling).toHaveTextContent(valid.display_name);
    expect(screen.getByText("Best Unlocked Rate").parentElement).toHaveTextContent(/-100/);
  });

  it("keeps the short quote and explains a failed longer hunt without claiming stock exhaustion", async () => {
    clearSimCache();
    onTestFinished(() => clearSimCache());
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const [hunt] = buildSampleRankingRows();
    hunt.skill_id = "MelvorBase:Hunting";
    hunt.target = { SkillAction: { Hunting: { animal_id: "MelvorBase:Boar" } } };
    hunt.target_id = "MelvorBase:Boar";
    hunt.display_name = "Hunt Boar";
    hunt.uses_bank_stock = true;
    hunt.is_endless = false;
    hunt.bank_limited_actions = 11;
    hunt.sustainable_hours = 44 / 3600;
    hunt.death_probability = 1;
    hunt.stock_warning = "Showing only the quoted batch. Deaths interrupted bait resupply.";
    let job = 0;
    mockInvoke.mockImplementation(async cmd => cmd === "start_skill_rankings" ? { job_id: ++job } : null);
    render(<RankingsView catalog={catalog} profile={profile} previewLocked={false}
      onSelectTarget={vi.fn()} onOpenAfkSchedule={vi.fn()} />);
    await waitFor(() => expect(job).toBe(1));
    act(() => emitTauriEvent("rankings:complete", { job_id: job, total_rows: 1, rows: [hunt] }));
    const row = (await screen.findByText(hunt.display_name)).closest("tr")!;
    expect(row).toHaveTextContent(/Quoted batch · 11 hunts/);
    expect(row).toHaveTextContent(hunt.stock_warning);
    expect(row).toHaveTextContent("GP/hr");
    expect(row).not.toHaveTextContent(/Unavailable|Bank-Limited/);
  });

  it("keeps banked trap materials when opening a hunt with renewable supplies", async () => {
    clearSimCache();
    onTestFinished(() => clearSimCache());
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const [hunt] = buildSampleRankingRows();
    hunt.skill_id = "MelvorBase:Hunting";
    hunt.target = { SkillAction: { Hunting: { animal_id: "MelvorBase:Boar" } } };
    hunt.target_id = "MelvorBase:Boar";
    hunt.display_name = "Hunt Boar";
    hunt.uses_bank_stock = true;
    hunt.is_endless = false;
    hunt.sustainable_hours = 70 / 3600;
    hunt.bank_limited_actions = 10;
    hunt.stock_estimate = {
      before_restock: true, output_quantity: 10, output_is_actions: false,
      net_gp_per_hr: 2345, active_hours: 70 / 3600, elapsed_hours: 70 / 3600,
      suppliers: ["Make traps"],
    };
    hunt.calculator_settings = {
      mode: "SteadyState", objective: "TrueNetGpPerHr", denominator: "WallClockMax",
      progression_mode: "Dynamic", afk_schedule: "Continuous", steady_state_hours: 24,
      preview_locked: false, fund_gp: false, use_bank_for_submaterials: true,
    };
    let job = 0;
    const pick = vi.fn();
    mockInvoke.mockImplementation(async cmd => cmd === "start_skill_rankings" ? { job_id: ++job } : null);
    render(<RankingsView catalog={catalog} profile={profile} previewLocked={false}
      onSelectTarget={pick} onOpenAfkSchedule={vi.fn()} />);
    await waitFor(() => expect(job).toBe(1));
    act(() => emitTauriEvent("rankings:complete", { job_id: job, total_rows: 1, rows: [hunt] }));
    expect(await screen.findByText("Before restock · 2,345 GP/hr"))
      .toHaveAttribute("title", expect.stringContaining("10 items"));
    expect(screen.getByText(/With restock ·/)).toBeVisible();
    expect(screen.queryByText(/Longer run ·/)).toBeNull();
    await user.click(await screen.findByText(hunt.display_name));
    expect(pick).toHaveBeenCalledWith(hunt.target, expect.objectContaining({
      bankFirst: true, settings: hunt.calculator_settings,
    }));
  });

  it.each([true, false])("opens the matching craft-up quote (embedded %s) and keeps prior bank results read-only", async embedded => {
    clearSimCache();
    onTestFinished(() => clearSimCache());
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const [craft, raw] = buildSampleRankingRows();
    craft.loadout_node_key = "MelvorBase:CopperBar";
    craft.recommended_loadout = createEmptySkillLoadout();
    craft.calculator_settings = {
      mode: { TargetQuantity: 37 }, objective: "TrueNetGpPerHr", denominator: "ActiveTime",
      progression_mode: "Dynamic", afk_schedule: "Continuous", steady_state_hours: 8,
      preview_locked: false, fund_gp: true,
    };
    raw.calculator_settings = { ...craft.calculator_settings, mode: "MaxFromStock" };
    const { calculator_settings, ...option } = craft;
    raw.craft_up_options = [{ ...option, ...(embedded ? { calculator_settings } : {}),
      is_best_stop: true, is_endless: false, delta_gp_per_hr: 100 }];
    const other = { ...craft, target: raw.target, calculator_settings: raw.calculator_settings };
    let job = 0;
    mockInvoke.mockImplementation(async cmd => cmd === "start_skill_rankings" ? { job_id: ++job } : null);
    const onSelectTarget = vi.fn();
    const view = (current: PlayerProfile) => <RankingsView catalog={catalog} profile={current}
      previewLocked={false} onSelectTarget={onSelectTarget} onOpenAfkSchedule={vi.fn()} />;
    const { rerender } = render(view(profile));
    await waitFor(() => expect(job).toBe(1));
    const rows = embedded ? [other, raw] : [other, raw, craft];
    const complete = () => act(() => emitTauriEvent("rankings:complete", {
      job_id: job, total_rows: rows.length, rows,
    }));
    complete();
    const toggle = () => screen.getByRole("button", { name: /drop pool .*Mine Copper Ore/i });
    const ladder = () => within(screen.getByTestId(`craft-up-ladder-${raw.target_id}`)).getByRole("button");
    await user.click(toggle());
    await user.click(ladder());
    expect(onSelectTarget).toHaveBeenCalledWith(craft.target, expect.objectContaining({
      settings: craft.calculator_settings, legacy: false, bankFirst: true,
      loadout: craft.recommended_loadout, nodeKey: craft.loadout_node_key,
    }));
    await user.click(toggle());
    rerender(view({ ...profile, owned_pool: { ...profile.owned_pool, bank_quantities: { "MelvorBase:CopperOre": 12 } } }));
    await screen.findByText(/Previous profile or bank results/);
    await user.click(toggle());
    expect(ladder()).toBeDisabled();
    await user.click(screen.getByText(raw.display_name).closest("tr")!);
    expect(onSelectTarget).toHaveBeenCalledTimes(1);
    complete();
    expect(screen.queryByText(/Previous profile or bank results/)).toBeNull();
    await user.click(screen.getByText(raw.display_name));
    expect(onSelectTarget).toHaveBeenLastCalledWith(raw.target, expect.objectContaining({ settings: raw.calculator_settings }));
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
        // Subsequent runs: emit completion before invoke resolves to verify buffering.
        const rows = req.objective === "BestAfkSchedule"
          // A lucrative but stalled method still loses to safe blocks
          // that last until the player's next check-in.
          ? [{ ...sampleRows[0], afk_net_gp_per_day: 30_000_000 }, ...sampleRows.slice(1), {
              ...sampleRows[2],
              target_id: "MelvorBase:ScreenedEnemy",
              display_name: "Screened Enemy",
              true_net_gp_per_hr: 1_000_000,
              afk_xp_per_day: undefined,
              afk_net_gp_per_day: undefined,
              afk_idle_waste_fraction: undefined,
            }]
          : sampleRows;
        emitTauriEvent("rankings:complete", {
          job_id: jobId,
          total_rows: rows.length,
          rows,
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

    // 4. Sort by Step-Only XP/hr (client-side only -> must NOT wipe rows or re-invoke start_skill_rankings!)
    const callsBeforeClientSorts = seenRequests.length;
    await user.selectOptions(sortSelect, "StepOnlyXpPerHr");
    await waitFor(() => {
      expect(getRowTitles()).toEqual([
        "Smelt Bronze Bar",
        "Mine Copper Ore",
        "Shadow Dragon",
        "Goblin",
      ]);
    });
    expect(seenRequests.length).toBe(callsBeforeClientSorts);

    // 5. Sort by Safe Combat KPH (client-side only -> Safe Goblin ranks ahead of lethal Shadow Dragon, zero backend rescan!)
    await user.selectOptions(sortSelect, "SafeCombatKph");
    await waitFor(() => {
      const titles = getRowTitles();
      expect(titles[0]).toBe("Goblin");
      expect(titles[1]).toBe("Shadow Dragon");
    });
    expect(seenRequests.length).toBe(callsBeforeClientSorts);

    // Clicking Method / Skill header sorts client-side without backend rescan and keeps Sort <select> synced!
    const methodHeaderBtn = screen.getByRole("button", { name: /Method \/ Skill/i });
    await user.click(methodHeaderBtn);
    expect(methodHeaderBtn.closest("th")).toHaveAttribute("aria-sort", "ascending");
    expect(sortSelect).toHaveValue("Method");
    expect(getRowTitles()[0]).toBe("Goblin");
    expect(seenRequests.length).toBe(callsBeforeClientSorts);

    // 6. Sort by Best for My AFK Schedule -> sends schedule_aware: true & BestAfkSchedule; Goblin (1.656M/day, 0% waste) > Mine Copper Ore (1.032M/day, 0% waste) > Smelt Bronze Bar (stall) > Shadow Dragon (lethal + stall)
    await user.selectOptions(sortSelect, "BestAfkSchedule");
    await waitFor(() => {
      expect(seenRequests.length).toBe(callsBeforeClientSorts + 1);
      expect(seenRequests.some((r) => r.schedule_aware && r.objective === "BestAfkSchedule")).toBe(
        true,
      );
      const titles = getRowTitles();
      expect(titles[0]).toBe("Goblin");
      expect(titles[1]).toBe("Mine Copper Ore");
      expect(titles[3]).toBe("Shadow Dragon");
      expect(titles[4]).toBe("Screened Enemy");
    });
    const afkHeader = screen.getByRole("button", { name: /AFK Schedule \/ day/i });
    await user.click(afkHeader);
    expect(getRowTitles()[0]).toBe("Shadow Dragon");
    expect(getRowTitles().at(-1)).toBe("Screened Enemy");
    expect(screen.getByText("No AFK estimate")).toBeInTheDocument();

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
    expect(onSelectTarget).toHaveBeenCalledWith(sampleRows[1].target, expect.objectContaining({
      legacy: true, settings: expect.objectContaining({ mode: "SteadyState" }),
    }));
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

  it("isolates per-channel job IDs in App so high Rankings job IDs (6) never drop subsequent Calculator events (job_id = 2)", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const sampleRows = buildSampleRankingRows();
    const row = sampleRows[0];
    catalog.recipes.push({
      id: row.target_id, skill_id: row.skill_id, target: row.target, display_name: row.display_name,
      kind: "Artisan", icon_url: null, category: null, product_item_ids: [], ingredient_item_ids: [],
      base_experience: 1, base_interval: 1000, requirements: [],
    });
    sampleRows[0].uses_bank_stock = true;
    sampleRows[0].bank_limited_actions = 850;
    sampleRows[0].is_endless = false;
    sampleRows[0].sustainable_hours = 2;
    sampleRows[0].bank_target_xp = 12345;
    sampleRows[0].stock_estimate = {
      output_quantity: 850, output_is_actions: false,
      active_hours: 1.25, elapsed_hours: 2, net_gp_per_hr: 1_235,
      suppliers: ["Smelt extra bars"],
    };
    sampleRows[0].loadout_node_key = "smithing";
    const equipped = structuredClone(profile.skill_loadouts);
    sampleRows[0].recommended_loadout = { ...createEmptySkillLoadout(), equipment: { Head: "SmithsHat" } };
    sampleRows[0].calculator_settings = {
      mode: { TargetQuantity: 500 }, objective: "TotalXpPerHr", denominator: "WallClockMax",
      progression_mode: "FrozenSnapshot", afk_schedule: { Repeating: [4, 8] },
      steady_state_hours: 12, preview_locked: true, fund_gp: false,
    };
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

    const dist: DistributionSummary = {
      mean: 100,
      p50: 100,
      p10: 90,
      p90: 110,
      min: 80,
      max: 120,
      sample_count: 2000,
      histogram: [{ min: 80, max: 120, count: 2000, fraction: 1 }],
    };

    const chainReport: ChainSimulationReport = {
      stage: 2,
      trials_completed: 2000,
      target: sampleRows[0].target,
      mode: "SteadyState",
      denominator: "ActiveTime",
      objective: "TrueNetGpPerHr",
      target_skill_id: "MelvorBase:Smithing",
      any_cycle_detected: false,
      output_quantity: 100,
      active_hours: 1,
      passive_wall_hours: 0,
      denominator_hours: 1,
      output_gp: 85000,
      byproduct_gp: 0,
      direct_gp: 0,
      banked_gp: 0,
      gp_non_self_farmed_consumables: 0,
      raw_farmed_inputs_gp: 0,
      opportunity_cost_margin_total: 0,
      true_net_gp_per_hr: 85000,
      effective_target_xp_per_hr: 18000,
      total_combined_xp_per_hr: 42000,
      xp_by_skill: { "MelvorBase:Smithing": 18000 },
      xp_per_hr_by_skill: { "MelvorBase:Smithing": 18000 },
      step_only_xp_per_hr: 55000,
      step_only_gp_per_hr: 110000,
      opportunity_cost_margin_per_hr: 0,
      net_surplus_byproducts: {},
      side_drops_credited: {},
      auto_eat_triggers_per_hr: 0,
      food_per_hr: 0,
      death_probability: 0,
      lethal_oneshot_warning: false,
      time_hours_dist: dist,
      net_gp_per_hr_dist: dist,
      target_xp_per_hr_dist: dist,
      total_xp_per_hr_dist: dist,
      food_per_hr_dist: dist,
      root: {
        node_path: ["MelvorBase:SmeltBronzeBar"],
        node_path_key: "MelvorBase:SmeltBronzeBar",
        item_id: "MelvorBase:BronzeBar",
        display_name: "Smelt Bronze Bar",
        is_self_sustain_consumable: false,
        source_id: "recipe:MelvorBase:SmeltBronzeBar",
        source_kind: {
          Recipe: { skill_id: "MelvorBase:Smithing", recipe_id: "MelvorBase:SmeltBronzeBar" },
        },
        source_label: "Smelt Bronze Bar",
        skill_id: "MelvorBase:Smithing",
        selection_reason: "TargetActivity",
        cycle_detected: false,
        cycle_note: null,
        qty_demanded: 100,
        qty_from_side_drops: 0,
        qty_from_bank: 0,
        qty_farmed: 100,
        qty_produced: 100,
        active_hours: 1,
        passive_wall_hours: 0,
        passive_slots_allocated: 0,
        actions_completed: 100,
        xp_by_skill: { "MelvorBase:Smithing": 18000 },
        direct_gp_cost: 0,
        banked_gp_cost: 0,
        non_self_farmed_consumable_gp_cost: 0,
        byproducts_produced: {},
        consumables: [],
        shared_stock_items: [],
        auto_eat_triggers_per_hr: 0,
        food_per_hr: 0,
        death_probability: 0,
        lethal_oneshot_warning: false,
        requirement_status: "Unlocked",
        stat_breakdown: null,
        loadout_used: null,
        children: [],
      },
      displaced_farming_plots: [],
      displaced_ranching_lands: [],
      afk_schedule_report: null,
      warnings: [],
    };

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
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
      if (cmd === "start_skill_rankings") {
        // High rankings channel job_id = 6
        return { job_id: 6 };
      }
      if (cmd === "start_chain_sim") {
        // Independent lower chain channel job_id = 2
        return { job_id: 2 };
      }
      if (cmd === "cancel_sim") {
        return { channel: args.channel, new_generation: 7 };
      }
      return null;
    });

    render(<App />);

    // Open Rankings -> streams job_id = 6
    await user.click(await screen.findByRole("tab", { name: /Rankings/i }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_skill_rankings", expect.anything());
    });

    act(() => {
      emitTauriEvent("rankings:batch", {
        job_id: 6,
        batch_index: 0,
        rows: [sampleRows[0]],
      } satisfies RankingsBatchPayload);
      emitTauriEvent("rankings:complete", {
        job_id: 6,
        total_rows: 1,
        rows: [sampleRows[0]],
      } satisfies RankingsCompletePayload);
    });

    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: storage.get.bind(storage), setItem: storage.set.bind(storage), removeItem: storage.delete.bind(storage),
    });
    onTestFinished(() => { vi.unstubAllGlobals(); });
    writePlan(profile.id, {
      target: sampleRows[0].target, mode: "MaxFromStock", selfSupply: true,
      objective: "FastestTime", denominator: "ActiveTime", progressionMode: "Dynamic",
      nodeOverrides: { stale: { use_bank_first: false } }, keepByproducts: ["stale"],
      trialDepth: 2000, previewLocked: false, baseline: null,
      fingerprint: catalog.fingerprint?.melvor_base_md5 ?? "",
    });
    expect(readPlan(profile.id, catalog)?.selfSupply).toBe(true);
    const rowBtn = await screen.findByRole("button", { name: /Smelt Bronze Bar/i });
    expect(screen.getByTestId(`ranking-bank-crafts-${row.target_id}`))
      .toHaveAttribute("title", expect.stringContaining("12,345"));
    expect(screen.getByText("Longer run · 1,235 GP/hr"))
      .toHaveAttribute("title", expect.stringContaining("850 items"));
    await user.click(rowBtn);

    // Calculator starts chain sim with lower job_id = 2
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything());
    });

    expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", {
      req: expect.objectContaining({
        ...sampleRows[0].calculator_settings,
        target_skill_id: sampleRows[0].skill_id, use_bank_for_submaterials: true,
        self_supply_quantity: false, keep_byproducts: [],
        node_overrides: { smithing: { loadout: sampleRows[0].recommended_loadout } },
        profile: expect.objectContaining({
          skill_loadouts: { ...equipped, [row.skill_id]: row.recommended_loadout },
        }),
      }),
    });
    expect(profile.skill_loadouts).toEqual(equipped);
    expect(screen.getByText(/Representative sample of 500/)).toHaveTextContent("Wall-clock time");
    expect(screen.getByText(/Representative sample of 500/)).toHaveTextContent("Recommended Smithing setup for this plan only");
    expect(screen.getByText(/Representative sample of 500/)).toHaveTextContent(/Longer run · 1,235 GP\/hr.*850 items.*Smelt extra bars/);

    // Emit sim:progress for job_id = 2 -> App header MUST accept & display 50% (1,000/2,000), NOT drop it!
    act(() => {
      emitTauriEvent("sim:progress", {
        job_id: 2,
        trials_completed: 1000,
        trials_total: 2000,
        fraction: 0.5,
      } satisfies SimProgressPayload);
    });

    const header = screen.getByRole("banner");
    await waitFor(() => {
      expect(within(header).getByText(/50%/)).toBeInTheDocument();
    });

    // Emit sim:complete for job_id = 2 -> App header MUST accept & clear progress pill!
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 2,
        trials_completed: 2000,
        report: chainReport,
      } satisfies SimCompletePayload);
    });

    await waitFor(() => {
      expect(within(header).queryByText(/50%/)).not.toBeInTheDocument();
      expect(screen.getByText("Net GP / hr").parentElement).toHaveTextContent("85,000");
    });

    const expectQuote = (visible: boolean) => {
      expect(!!screen.queryByText(/Longer run · 1,235 GP\/hr/)).toBe(visible);
      expect(!!screen.queryByText(/Representative sample of 500/)).toBe(visible);
    };
    expectQuote(true);
    await user.click(screen.getByRole("button", { name: "Simulation Settings" }));
    await user.click(screen.getByRole("button", { name: "Active Time" }));
    expectQuote(false);
    await user.click(screen.getByRole("button", { name: "Wall-Clock" }));
    expectQuote(true);
    const preview = screen.getByLabelText("Preview Locked (What-If)");
    await user.click(preview);
    expectQuote(false);
    await user.click(preview);
    await user.click(screen.getByRole("button", { name: "Close settings" }));
    expectQuote(true);
    await user.click(screen.getByRole("button", { name: "Plan settings" }));
    await user.click(screen.getByRole("button", { name: "Dynamic Leveling" }));
    expectQuote(false);
    await user.click(screen.getByRole("button", { name: "Frozen Snapshot" }));
    expectQuote(true);

    await user.click(screen.getByRole("button", { name: "Use full stock only" }));
    expect(screen.queryByText(/Longer run · 1,235 GP\/hr/)).toBeNull();
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", {
      req: expect.objectContaining({ mode: "MaxFromStock", use_bank_for_submaterials: false }),
    }));
    expect(readPlan(profile.id, catalog)).toMatchObject({ selfSupply: true, keepByproducts: ["stale"] });
  });

  it("Wave E2: sorts NaN to bottom in both directions, keeps non-combat rows at bottom in SafeCombatKph ascending, renders 0 KPH on null-KPH combat rows, and disables Re-Rank until listeners bind", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    catalog.combat_areas.push({
      id: "MelvorBase:GoblinCave",
      display_name: "Goblin Cave",
      icon_url: null,
      category: "Standard",
      difficulty: "Normal",
      darkness: 0,
      enemies: ["MelvorBase:Goblin"],
      unlock_requirements: [],
    });
    const profile = buildMockProfile(catalog);

    const pendingListeners: Array<() => void> = [];
    mockListen.mockImplementation((eventName: string, handler: EventHandler) => {
      return new Promise<() => void>((resolve) => {
        pendingListeners.push(() => {
          let set = eventListeners.get(eventName);
          if (!set) {
            set = new Set();
            eventListeners.set(eventName, set);
          }
          set.add(handler);
          resolve(() => {
            set?.delete(handler);
          });
        });
      });
    });

    const baseRows = buildSampleRankingRows();
    const nanRow: SkillRankingRow = {
      ...baseRows[0],
      target: {
        SkillAction: { Mining: { recipe_id: "MelvorBase:GlitchVein" } },
      },
      target_id: "MelvorBase:GlitchVein",
      display_name: "Glitch Vein",
      true_net_gp_per_hr: Number.NaN,
      effective_target_xp_per_hr: Number.NaN,
    };
    const nullKphCombatRow: SkillRankingRow = {
      ...baseRows[2],
      target: {
        Combat: {
          EnemyInArea: {
            enemy_id: "MelvorBase:Goblin",
            area_id: "MelvorBase:GoblinCave",
          },
        },
      },
      target_id: "MelvorBase:Goblin",
      display_name: "Goblin Cave Scout",
      kills_per_hr: null,
      death_probability: 0.25,
      lethal_oneshot_warning: false,
    };
    const testRows = [nanRow, baseRows[0], baseRows[2], nullKphCombatRow, baseRows[3]];

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") {
        emitTauriEvent("rankings:complete", {
          job_id: 21,
          total_rows: testRows.length,
          rows: testRows,
        } satisfies RankingsCompletePayload);
        return { job_id: 21 };
      }
      if (cmd === "cancel_sim") return { channel: "rankings", new_generation: 2 };
      return null;
    });

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={true}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    // 1. Re-Rank MUST be disabled before listeners finish binding
    expect(screen.getByRole("button", { name: /Re-Rank/i })).toBeDisabled();

    await act(async () => {
      for (const finish of pendingListeners) finish();
    });

    await waitFor(() => {
      expect(screen.getByText("Goblin Cave Scout")).toBeInTheDocument();
    });
    expect(screen.getByRole("button", { name: /Re-Rank/i })).toBeEnabled();

    // 2. NaN row sorts to the BOTTOM in TrueNetGpPerHr descending AND ascending
    const gpDescTitles = getRowTitles();
    expect(gpDescTitles[gpDescTitles.length - 1]).toBe("Glitch Vein");

    const gpHeaderBtn = screen.getByRole("button", { name: /True Net GP\/hr/i });
    await user.click(gpHeaderBtn); // toggles to ascending
    const gpAscTitles = getRowTitles();
    expect(gpAscTitles[gpAscTitles.length - 1]).toBe("Glitch Vein");

    // 3. SafeCombatKph ascending STILL keeps non-combat rows at the bottom (below all 3 combat rows)
    const kphHeaderBtn = screen.getByRole("button", { name: /Safe Combat KPH/i });
    await user.click(kphHeaderBtn); // descending
    await user.click(kphHeaderBtn); // ascending
    const kphAscTitles = getRowTitles();
    // First 3 rows must be the 3 combat rows (Shadow Dragon, Goblin Cave Scout, Goblin), last 2 non-combat
    expect(kphAscTitles.slice(0, 3)).toEqual([
      "Shadow Dragon",
      "Goblin Cave Scout",
      "Goblin",
    ]);
    expect(kphAscTitles.slice(3)).toEqual(["Smelt Bronze Bar", "Glitch Vein"]);

    // 4. Null-KPH combat row renders "0 KPH" + death badge, and multi-area Goblin rows get unique testids & area labels
    const caveRow = screen.getByTestId("ranking-row-MelvorBase:Goblin::MelvorBase:GoblinCave");
    expect(within(caveRow).getByText(/0 KPH/i)).toBeInTheDocument();
    expect(within(caveRow).getByText(/25\.0% death/i)).toBeInTheDocument();
    expect(within(caveRow).getByText("Goblin Cave")).toBeInTheDocument();
    expect(
      screen.getByTestId("ranking-row-MelvorBase:Goblin::MelvorBase:GoblinVillage"),
    ).toBeInTheDocument();
  });

  it("Wave E2: cancels leaked startSkillRankings worker if unmounted/cancelled while IPC is in-flight and shows partial-results badge", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const sampleRows = buildSampleRankingRows();

    let resolveStart!: (val: { job_id: number }) => void;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "start_skill_rankings") {
        return new Promise<{ job_id: number }>((resolve) => {
          resolveStart = resolve;
        });
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: "rankings", new_generation: 3 });
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        cancelGeneration={0}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_skill_rankings", expect.anything());
    });

    // Cancel via cancelGeneration BEFORE start_skill_rankings resolves
    rerender(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        cancelGeneration={1}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    // Now start_skill_rankings resolves -> MUST call cancel_sim("rankings") so worker doesn't leak
    await act(async () => {
      resolveStart({ job_id: 99 });
    });

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "rankings" });
    });

    // Now trigger a fresh scan, emit a partial batch, then click Cancel Scan -> shows partial results badge
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") return { job_id: 100 };
      if (cmd === "cancel_sim") return { channel: "rankings", new_generation: 4 };
      return null;
    });

    await user.click(screen.getByRole("button", { name: /Re-Rank/i }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_skill_rankings", {
        req: expect.objectContaining({ force_refresh: true }),
      });
      expect(screen.getByRole("button", { name: /Cancel Scan/i })).toBeInTheDocument();
    });

    act(() => {
      emitTauriEvent("rankings:batch", {
        job_id: 100,
        batch_index: 0,
        rows: [sampleRows[0]],
      } satisfies RankingsBatchPayload);
    });

    await user.click(screen.getByRole("button", { name: /Cancel Scan/i }));
    expect(screen.getByText(/Scan cancelled \(partial results\)/i)).toBeInTheDocument();
  });

  it("renders inline drop-pool chips, auto-selected badges, expandable Drop Pool & Active Buffs drawer with EV badge, and Keep Globally toggle", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const onToggleGlobalKeepItem = vi.fn();

    const richRow: SkillRankingRow = {
      ...buildSampleRankingRows()[0],
      target_id: "MelvorBase:GustyCliffside",
      display_name: "Gusty Cliffside",
      skill_id: "MelvorBase:Fishing",
      auto_selected_badge: "Trapless",
      drops: [
        {
          item_id: "MelvorBase:CopperOre",
          display_name: "Raw Swordfish",
          is_currency: false,
          qty_per_hr: 120,
          total_qty: 120,
          unit_gp: 400,
          is_openable_ev: false,
          gp_per_hr: 48000,
          total_gp: 48000,
          kept: false,
          kept_globally: false,
          is_primary: true,
        },
        {
          item_id: "MelvorBase:CopperBar",
          display_name: "Small Survey Findings",
          is_currency: false,
          qty_per_hr: 5,
          total_qty: 5,
          unit_gp: 2400,
          is_openable_ev: true,
          gp_per_hr: 12000,
          total_gp: 12000,
          kept: false,
          kept_globally: false,
          is_primary: false,
        },
      ],
      active_buffs: [
        { category: "Mastery Guild", sources: ["Fishing Rank 3"] },
        { category: "Astrology", sources: ["Syllia A1", "Iridan B2"] },
      ],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") {
        emitTauriEvent("rankings:complete", {
          job_id: 201,
          total_rows: 1,
          rows: [richRow],
        } satisfies RankingsCompletePayload);
        return { job_id: 201 };
      }
      return null;
    });

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onToggleGlobalKeepItem={onToggleGlobalKeepItem}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    const rowEl = await screen.findByTestId("ranking-row-MelvorBase:GustyCliffside");
    expect(within(rowEl).getByText("Trapless")).toBeInTheDocument();
    expect(within(rowEl).getByText("Raw Swordfish")).toBeInTheDocument();
    expect(within(rowEl).getByText("EV")).toBeInTheDocument();

    const expandBtn = within(rowEl).getByRole("button", {
      name: /Show drop pool & active buffs for Gusty Cliffside/i,
    });
    await user.click(expandBtn);

    const drawer = screen.getByTestId("ranking-drops-drawer-MelvorBase:GustyCliffside");
    expect(within(drawer).getByText(/Full Activity Drop Pool \(2\)/i)).toBeInTheDocument();
    expect(within(drawer).getByText("Mastery Guild")).toBeInTheDocument();
    expect(within(drawer).getByText("Astrology")).toBeInTheDocument();

    const sellButtons = within(drawer).getAllByRole("button", { name: /^Sell$/i });
    await user.click(sellButtons[0]);
    expect(onToggleGlobalKeepItem).toHaveBeenCalledWith("MelvorBase:CopperOre");
  });

  it("defaults to Best Owned gear, toggles Equipped Only, and opens the Upgrades ROI drawer", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const seenRankReqs: RankingRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_skill_rankings") {
        seenRankReqs.push(args.req as RankingRequest);
        emitTauriEvent("rankings:complete", {
          job_id: 300 + seenRankReqs.length,
          total_rows: 1,
          rows: [buildSampleRankingRows()[0]],
        } satisfies RankingsCompletePayload);
        return { job_id: 300 + seenRankReqs.length };
      }
      if (cmd === "evaluate_upgrade_roi") {
        return {
          target_label: "Mine Copper Ore",
          baseline_gp_per_hr: 50000,
          baseline_xp_per_hr: 20000,
          candidates_evaluated: 5,
          entries: [
            {
              upgrade_id: "MelvorBase:PickaxeUpgrade",
              display_name: "Pickaxe Upgrade III",
              icon: "",
              kind: "ShopPurchase",
              cost_label: "120.0K GP",
              cost_gp: 120000,
              affordable_now: true,
              baseline_gp_per_hr: 50000,
              upgraded_gp_per_hr: 62000,
              delta_gp_per_hr: 12000,
              baseline_xp_per_hr: 20000,
              upgraded_xp_per_hr: 24500,
              delta_xp_per_hr: 4500,
              payback_hours: 10.0,
            },
          ],
        };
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

    await waitFor(() => {
      expect(seenRankReqs.length).toBeGreaterThanOrEqual(1);
    });
    expect(seenRankReqs[0].optimize_owned_gear).toBe(true);

    await user.click(screen.getByRole("button", { name: /^Equipped Only$/i }));
    await waitFor(() => {
      expect(seenRankReqs.some((r) => r.optimize_owned_gear === false)).toBe(true);
    });

    await user.click(screen.getByRole("button", { name: /Upgrades ROI/i }));
    const roiDrawer = await screen.findByTestId("rankings-roi-drawer");
    expect(await within(roiDrawer).findByText("Pickaxe Upgrade III")).toBeInTheDocument();
    expect(within(roiDrawer).getByText(/\+12\.0K GP\/hr/i)).toBeInTheDocument();
    expect(within(roiDrawer).getByText(/10h payback/i)).toBeInTheDocument();
  });

  it("forwards no_bank_consumables when opening legacy rows without calculator_settings in No Bank mode", async () => {
    clearSimCache();
    onTestFinished(() => clearSimCache());
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const legacyRow: SkillRankingRow = {
      ...buildSampleRankingRows()[0],
      calculator_settings: null,
      uses_bank_stock: false,
    };
    let job = 0;
    mockInvoke.mockImplementation(async (cmd: string) =>
      cmd === "start_skill_rankings" ? { job_id: ++job } : null,
    );
    const onSelectTarget = vi.fn();
    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={onSelectTarget}
        onOpenAfkSchedule={vi.fn()}
      />,
    );
    await waitFor(() => expect(job).toBe(1));
    act(() =>
      emitTauriEvent("rankings:complete", {
        job_id: job,
        total_rows: 1,
        rows: [legacyRow],
      }),
    );
    await user.click(screen.getByText(legacyRow.display_name));
    expect(onSelectTarget).toHaveBeenLastCalledWith(
      legacyRow.target,
      expect.objectContaining({
        legacy: true,
        settings: expect.not.objectContaining({ no_bank_consumables: true }),
      }),
    );

    await user.click(screen.getByRole("button", { name: "No Bank" }));
    await waitFor(() => expect(job).toBe(2));
    act(() =>
      emitTauriEvent("rankings:complete", {
        job_id: job,
        total_rows: 1,
        rows: [legacyRow],
      }),
    );
    await user.click(screen.getByText(legacyRow.display_name));
    expect(onSelectTarget).toHaveBeenLastCalledWith(
      legacyRow.target,
      expect.objectContaining({
        legacy: true,
        settings: expect.objectContaining({ no_bank_consumables: true }),
      }),
    );
  });
});

describe("MasteryRushPanel background prewarm handoff", () => {
  const makeMasteryReport = (skillId: string, rankName: string): MasteryRushReport => ({
    skill_id: skillId,
    skill_name: "Mining",
    total_points: 100,
    earned_points: 10,
    earned_percent: 10,
    completed_task_count: 1,
    total_task_count: 10,
    has_saved_task_progress: true,
    current_rank: null,
    target_rank: {
      id: "MelvorBase:SkilledMiner",
      display_name: rankName,
      point_percent_required: 0.2,
      required_points: 20,
      unlocked: false,
      reward_summaries: ["+10% Ore Doubling"],
    },
    all_ranks: [
      {
        id: "MelvorBase:SkilledMiner",
        display_name: rankName,
        point_percent_required: 0.2,
        required_points: 20,
        unlocked: false,
        reward_summaries: ["+10% Ore Doubling"],
      },
    ],
    points_needed: 10,
    can_reach_target: true,
    total_rush_hours: 1.5,
    rush_points_gained: 10,
    recommended_steps: [],
    all_tasks: [],
  });

  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
  });

  it("keeps long mastery routes responsive and searches beyond the visible tasks", async () => {
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("long-route", "Miner", catalog);
    const skillId = "MelvorBase:Mining";
    const report = makeMasteryReport(skillId, "Expert Miner");
    report.all_tasks = Array.from({ length: 200 }, (_, i) => ({
      task_id: String(i), title: `Mine ore ${i}`, detail: "Mine", category_id: "ore",
      category_name: "Ore", points: 1, current_progress: 0, target_progress: 10,
      remaining_progress: 10, status: "Ready" as const, best_activity_name: `Spot ${i}`,
      progress_per_hour: 10, estimated_hours: 1, incremental_hours: 1,
      points_per_hour: 1, hours_per_point: 1, includes_upstream_crafting: true,
      upstream_time_share: 0.5, in_recommended_plan: i < 40, cumulative_hours: i + 1,
      cumulative_points: i + 1,
    }));
    report.recommended_steps = report.all_tasks.slice(0, 40).map((row) => ({
      ...row,
      prep_steps: Array.from({ length: 12 }, (_, i) => ({
        item_id: String(i), item_name: `Material ${i}`, icon: "", source_label: "Collect",
        kind: "bank" as const, qty_needed: 1, qty_from_bank: 1, qty_to_produce: 0,
        hours: 0, is_passive: false, gp_cost: 0, depth: 0,
      })),
    }));
    mockInvoke.mockImplementation(async (cmd: string) => cmd === "plan_mastery_rush" ? report : null);
    const { container } = render(<MasteryRushPanel compact catalog={catalog} profile={profile} lockedSkillId={skillId} />);
    const first = await screen.findByTestId("mastery-rush-step-1");
    expect(screen.getByTestId("mastery-rush-panel")).toHaveClass("mastery-rush-compact");
    const recSection = screen.getByRole("region", { name: "Recommended mastery path" });
    const tasksSection = screen.getByRole("region", { name: "All incomplete mastery tasks" });
    expect(recSection).not.toHaveClass("overflow-hidden");
    expect(tasksSection).not.toHaveClass("overflow-hidden");
    expect(first.parentElement?.className).toContain("contain:layout_style");
    expect(first.parentElement?.className).not.toContain("content-visibility:auto");
    expect(screen.getByTestId("mastery-rush-step-40")).toBeInTheDocument();
    expect(container.querySelectorAll("tbody tr")).toHaveLength(25);
    expect(first.querySelector("li")).toBeNull();
    fireEvent.click(within(first).getByText("Show prep details"));
    expect(first.querySelectorAll("li")).toHaveLength(12);
    fireEvent.click(screen.getByText("Show 25 more tasks"));
    expect(container.querySelectorAll("tbody tr")).toHaveLength(50);
    const input = screen.getByLabelText("Filter mastery tasks");
    fireEvent.change(input, { target: { value: "ore 199" } });
    expect(screen.getByText("Mine ore 199")).toBeInTheDocument();
    expect(within(first).getByText("Hide prep details")).toBeInTheDocument();
    fireEvent.change(input, { target: { value: "" } });
    expect(container.querySelectorAll("tbody tr")).toHaveLength(25);
    expect(mockInvoke.mock.calls.filter(([cmd]) => cmd === "plan_mastery_rush")).toHaveLength(1);
  });

  it("shows an unearned pet as a rank blocker and never rounds an estimate up to a guarantee", async () => {
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("pet-check", "Miner", catalog);
    const skillId = "MelvorBase:Mining";
    const report = makeMasteryReport(skillId, "Expert Miner");
    report.target_rank!.required_points = 100;
    report.points_needed = 90;
    report.can_reach_target = false;
    report.pending_pets = [{
      pet_id: "test:Gem", pet_name: "Gem", points: 12,
      projected_xp: 80_000_000, estimated_chance: 0.997, required_for_target: true,
    }];
    mockInvoke.mockImplementation(async (cmd: string) => cmd === "plan_mastery_rush" ? report : null);
    render(<MasteryRushPanel catalog={catalog} profile={profile} lockedSkillId={skillId} />);
    expect(await screen.findByText(/Expert Miner requires Gem.*at most 88 of the 100 required points/)).toBeInTheDocument();
    expect(screen.getByText(/Estimated chance to unlock Gem.*over 99%/)).toBeInTheDocument();
    expect(screen.queryByText(/100% chance/)).not.toBeInTheDocument();
  });

  it("retries cleanly in foreground without stranding on error when acquireForegroundSim synchronously clears attached background key", async () => {
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("hero-mastery", "Mastery Hero", catalog);
    const skillId = "MelvorBase:Mining";
    const cacheKey = buildMasteryRushCacheKey(
      {
        profile,
        skill_id: skillId,
        target_rank_id: null,
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: null,
      },
      catalog,
    );

    let masteryCalls = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") {
        masteryCalls += 1;
        return makeMasteryReport(skillId, "Recovered Skilled Miner");
      }
      return null;
    });

    const releaseBg = beginBackgroundSim(cacheKey);
    render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId={skillId}
      />,
    );

    expect(masteryCalls).toBe(0);
    expect(screen.getByRole("button", { name: /Solving/i })).toBeDisabled();

    // Another foreground view calls acquireForegroundSim(), which synchronously clears activeBackgroundKey to null
    act(() => {
      const releaseOther = acquireForegroundSim();
      releaseOther();
      releaseBg();
    });

    await waitFor(() => expect(masteryCalls).toBe(1));
    expect((await screen.findAllByText(/Recovered Skilled Miner/i)).length).toBeGreaterThan(0);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(hasActiveForegroundSim()).toBe(false);
  });

  it("cancels queued foreground retry on unmount without invoking plan_mastery_rush", async () => {
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("hero-mastery-unmount", "Mastery Unmount", catalog);
    const skillId = "MelvorBase:Mining";
    const cacheKey = buildMasteryRushCacheKey(
      {
        profile,
        skill_id: skillId,
        target_rank_id: null,
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: null,
      },
      catalog,
    );

    let masteryCalls = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") {
        masteryCalls += 1;
        return makeMasteryReport(skillId, "Should Not Run");
      }
      return null;
    });

    const releaseBg = beginBackgroundSim(cacheKey);
    const { unmount } = render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId={skillId}
      />,
    );

    act(() => {
      const releaseOther = acquireForegroundSim();
      unmount();
      releaseOther();
      releaseBg();
    });

    await new Promise((r) => setTimeout(r, 20));
    expect(masteryCalls).toBe(0);
    expect(hasActiveForegroundSim()).toBe(false);
  });

  it("does not offer an already earned rank while refreshing the next mastery", async () => {
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("earned-rank", "Miner", catalog);
    const skill = "MelvorBase:Mining";
    const req = {
      profile, skill_id: skill, target_rank_id: null, use_bank_stock: true,
      include_locked: true, min_thieving_success_chance: null,
    };
    const prior = makeMasteryReport(skill, "Already Earned Miner");
    setCachedMasteryRush(buildMasteryRushCacheKey(req, catalog), profile.id, prior);
    profile.mastery_guild_ranks[skill] = [prior.target_rank!.id];
    const key = buildMasteryRushCacheKey(req, catalog);
    const release = beginBackgroundSim(key);
    const view = render(<MasteryRushPanel catalog={catalog} profile={profile} lockedSkillId={skill} />);
    try {
      expect(await screen.findByTestId("mastery-rush-progress")).toBeInTheDocument();
      expect(screen.queryAllByText(/Already Earned Miner/)).toHaveLength(0);
    } finally {
      view.unmount();
      release();
    }
  });

  it("adopts cached mastery report from background prewarm without spawning a duplicate foreground call", async () => {
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("hero-mastery-cached", "Mastery Cached", catalog);
    const skillId = "MelvorBase:Mining";
    const cacheKey = buildMasteryRushCacheKey(
      {
        profile,
        skill_id: skillId,
        target_rank_id: null,
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: null,
      },
      catalog,
    );

    let masteryCalls = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") {
        masteryCalls += 1;
        return makeMasteryReport(skillId, "Duplicate Call");
      }
      return null;
    });

    const releaseBg = beginBackgroundSim(cacheKey);
    render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId={skillId}
      />,
    );

    expect(masteryCalls).toBe(0);

    act(() => {
      setCachedMasteryRush(cacheKey, profile.id, makeMasteryReport(skillId, "Prewarmed Miner"));
      releaseBg();
    });

    expect((await screen.findAllByText(/Prewarmed Miner/i)).length).toBeGreaterThan(0);
    await new Promise((r) => setTimeout(r, 20));
    expect(masteryCalls).toBe(0);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("renders live solving progress card and visible prep breakdown with deduplicated bundle totals", async () => {
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("hero-mastery-prep", "Mastery Prep", catalog);
    const skillId = "MelvorBase:Cooking";
    const prepReport: MasteryRushReport = {
      ...makeMasteryReport(skillId, "Skilled Chef"),
      skill_name: "Cooking",
      total_rush_hours: 0.25,
      recommended_steps: [
        {
          task_id: "cook_200_bp",
          category_id: "Novice",
          category_name: "Novice",
          points: 1,
          title: "Cook 200 Banana Pancake",
          detail: "Banana Pancake (3000/hr)",
          current_progress: 0,
          target_progress: 200,
          remaining_progress: 200,
          status: "Ready",
          best_activity_name: "Banana Pancake",
          best_activity_target: { SkillAction: { Cooking: { recipe_id: "bp" } } },
          progress_per_hour: 3000,
          estimated_hours: 0.1,
          incremental_hours: 0.1,
          active_hours: 0.05,
          prep_hours: 0.05,
          points_per_hour: 10,
          hours_per_point: 0.1,
          includes_upstream_crafting: true,
          upstream_time_share: 0.5,
          in_recommended_plan: true,
          cumulative_hours: 0.1,
          cumulative_points: 1,
          bank_inputs: [
            {
              item_id: "banana",
              item_name: "Banana",
              icon: "",
              qty_needed: 130,
              qty_from_bank: 130,
            },
          ],
          prep_steps: [
            {
              item_id: "sweet_dough",
              item_name: "Sweet Dough",
              icon: "",
              source_label: "Cook Sweet Dough",
              skill_id: "MelvorBase:Cooking",
              skill_name: "Cooking",
              kind: "cook",
              qty_needed: 60,
              qty_from_bank: 0,
              qty_to_produce: 60,
              hours: 0.05,
              is_passive: false,
              gp_cost: 0,
              depth: 0,
              target: { Item: { item_id: "sweet_dough" } },
            },
            {
              item_id: "flour",
              item_name: "Flour",
              icon: "",
              source_label: "Flour (from bank)",
              kind: "bank",
              qty_needed: 60,
              qty_from_bank: 60,
              qty_to_produce: 0,
              hours: 0,
              is_passive: false,
              gp_cost: 0,
              depth: 1,
              parent_item_id: "sweet_dough",
              parent_item_name: "Sweet Dough",
            },
          ],
        },
        {
          task_id: "cook_350_pancakes",
          category_id: "Novice",
          category_name: "Novice",
          points: 1,
          title: "Cook 350 Pancakes",
          detail: "Banana Pancake (3000/hr)",
          current_progress: 0,
          target_progress: 350,
          remaining_progress: 350,
          status: "Ready",
          best_activity_name: "Banana Pancake",
          best_activity_target: { SkillAction: { Cooking: { recipe_id: "bp" } } },
          progress_per_hour: 3000,
          estimated_hours: 0.15,
          incremental_hours: 0.15,
          active_hours: 0.1,
          prep_hours: 0.05,
          points_per_hour: 6.67,
          hours_per_point: 0.15,
          includes_upstream_crafting: true,
          upstream_time_share: 0.33,
          in_recommended_plan: true,
          cumulative_hours: 0.25,
          cumulative_points: 2,
          bank_inputs: [
            {
              item_id: "banana",
              item_name: "Banana",
              icon: "",
              qty_needed: 96,
              qty_from_bank: 96,
            },
          ],
          prep_steps: [
            {
              item_id: "sweet_dough",
              item_name: "Sweet Dough",
              icon: "",
              source_label: "Cook Sweet Dough",
              skill_id: "MelvorBase:Cooking",
              skill_name: "Cooking",
              kind: "cook",
              qty_needed: 48,
              qty_from_bank: 0,
              qty_to_produce: 48,
              hours: 0.05,
              is_passive: false,
              gp_cost: 0,
              depth: 0,
              target: { Item: { item_id: "sweet_dough" } },
            },
          ],
        },
      ],
    };

    let resolveMastery!: (r: MasteryRushReport) => void;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "plan_mastery_rush") {
        return new Promise<MasteryRushReport>((resolve) => {
          resolveMastery = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const onOpenTarget = vi.fn();
    const { rerender } = render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId={skillId}
        onOpenTargetInCalculator={onOpenTarget}
      />,
    );

    const progressCard = await screen.findByTestId("mastery-rush-progress");
    expect(progressCard).toHaveTextContent(/Calculating mastery tasks/i);
    rerender(
      <MasteryRushPanel
        catalog={structuredClone(catalog)}
        profile={{ ...structuredClone(profile), updated_at_epoch_ms: 1234 }}
        lockedSkillId={skillId}
        onOpenTargetInCalculator={onOpenTarget}
      />,
    );
    expect(mockInvoke.mock.calls.filter(([cmd]) => cmd === "plan_mastery_rush")).toHaveLength(1);

    await act(async () => {
      resolveMastery(prepReport);
    });

    const bundle = await screen.findByTestId("mastery-rush-bundle-1");
    expect(bundle).toHaveTextContent(/15m total/i);
    expect(bundle).toHaveTextContent(/9m active · 6m prep/i);
    expect(bundle).toHaveTextContent(/at 15m total here/i);
    const prepBox = within(bundle).getByTestId("mastery-prep-breakdown");
    expect(prepBox).toHaveTextContent(/Cook Sweet Dough/i);
    expect(prepBox).toHaveTextContent(/×108/);
    expect(prepBox).toHaveTextContent(/Flour \(from bank\)/i);
    expect(prepBox).toHaveTextContent(/Banana/);
    expect(prepBox).toHaveTextContent(/×226/);
    expect(within(prepBox).getByRole("button", { name: "Open" })).toBeInTheDocument();
    const list = within(screen.getByRole("region", { name: "Mastery ingredients" }));
    expect(list.getByRole("row", { name: /Sweet Dough/ })).toHaveTextContent("108");
    expect(list.queryByText("Banana")).toBeNull();
    fireEvent.click(list.getByRole("button", { name: /All inputs/ }));
    expect(list.getByRole("row", { name: /Banana/ })).toHaveTextContent("226");
    expect(list.getByRole("row", { name: /Flour/ })).toHaveTextContent("60");
    fireEvent.click(list.getByRole("button", { name: "Open Sweet Dough in calculator" }));
    expect(onOpenTarget).toHaveBeenCalledWith({ Item: { item_id: "sweet_dough" } });
  });

  it("AUD-UI-09, AUD-UI-18, AUD-UI-19: MasteryRushPanel clears prior plan on error, stops row navigation on ThievingAdvisoryBadge click, and avoids spurious cancel after completion", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("hero-mastery-audit", "Mastery Audit", catalog);
    const skillId = "MelvorBase:Mining";
    const onOpenTarget = vi.fn();

    const reportWithAdvisory: MasteryRushReport = {
      ...makeMasteryReport(skillId, "Skilled Miner"),
      all_tasks: [
        {
          task_id: "thieve_guard",
          category_id: "Novice",
          category_name: "Novice",
          points: 2,
          title: "Pickpocket Guard",
          detail: "Guard (500/hr)",
          current_progress: 0,
          target_progress: 100,
          remaining_progress: 100,
          status: "Ready",
          best_activity_name: "Guard",
          best_activity_target: { SkillAction: { Thieving: { recipe_id: "MelvorBase:Guard" } } },
          progress_per_hour: 500,
          estimated_hours: 0.2,
          incremental_hours: 0.2,
          points_per_hour: 10,
          hours_per_point: 0.1,
          includes_upstream_crafting: false,
          upstream_time_share: 0,
          in_recommended_plan: false,
          cumulative_hours: 0.2,
          cumulative_points: 2,
          thieving_advisory: {
            recipe_id: "MelvorBase:Guard",
            stealth: 100,
            perception: 200,
            success_chance: 0.65,
            min_success_threshold: 0.85,
            meets_threshold: false,
            stealth_needed_for_threshold: 60,
            stealth_needed_for_100: 100,
            levels_needed_for_threshold: 10,
            levels_needed_for_100: 20,
            max_damage: 15,
            damage_avoidance_chance: 0,
            stun_avoidance_chance: 0,
            max_hitpoints: 100,
            auto_eat_threshold_hp: 40,
            needs_food: true,
            lethal_oneshot_warning: false,
            estimated_food_per_hr: 10,
            damage_per_hr: 150,
            summary_badge: "65% Success · Needs Food",
            suggestions: [
              {
                kind: "Gear",
                id: "MelvorBase:Gloves",
                display_name: "Thieving Gloves",
                flat_stealth: 50,
                percent_stealth: 0,
                damage_avoidance: 0,
                stun_avoidance: 0,
                estimated_stealth_gain: 50,
                owned: false,
                bank_quantity: 0,
                currently_equipped: false,
                status_label: "+50 Stealth",
              },
            ],
          },
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") return reportWithAdvisory;
      return null;
    });

    const view = render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId={skillId}
        onOpenTargetInCalculator={onOpenTarget}
      />,
    );

    const badgeBtn = await screen.findByRole("button", { name: /65% Success · Needs Food/i });
    await user.click(badgeBtn);
    expect(onOpenTarget).not.toHaveBeenCalled();

    // Unmount after normal completion MUST NOT spuriously cancel_sim("mastery_rush")
    view.unmount();
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "mastery_rush" });

    // Non-cancel error clears stale prior plan
    clearSimCache();
    mockInvoke.mockReset();
    const priorKey = buildMasteryRushCacheKey(
      {
        profile: { ...profile, skills: { ...profile.skills, "MelvorBase:Mining": { level: 5, xp: 400 } } },
        skill_id: skillId,
        target_rank_id: null,
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: null,
      },
      catalog,
    );
    setCachedMasteryRush(priorKey, profile.id, makeMasteryReport(skillId, "Stale Prior Rank"));
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") throw new Error("solver boom");
      return null;
    });

    render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId={skillId}
      />,
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(/solver boom/i);
    expect(screen.queryByText(/Stale Prior Rank/i)).not.toBeInTheDocument();
  });

  it("AUD-UI-01 & AUD-UI-02 & AUD-UI-03: RankingsView serializes launches, clears prior rows on error, and normalizes Skill select value", async () => {
    clearSimCache();
    resetSimScheduler();
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = createDefaultProfile("rank-serial", "Rank Serial", catalog);

    let resolveFirst!: (val: { job_id: number }) => void;
    let startCalls = 0;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "start_skill_rankings") {
        startCalls += 1;
        if (startCalls === 1) {
          return new Promise<{ job_id: number }>((resolve) => {
            resolveFirst = resolve;
          });
        }
        return Promise.reject(new Error("rankings backend failed"));
      }
      return Promise.resolve(null);
    });

    const priorKey = buildRankingsCacheKey(
      {
        profile: { ...profile, skills: { ...profile.skills, "MelvorBase:Mining": { level: 2, xp: 83 } } },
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
    setCachedRankings(priorKey, profile.id, [
      {
        target: { SkillAction: { Mining: { recipe_id: "MelvorBase:CopperOre" } } },
        skill_id: "MelvorBase:Mining",
        target_id: "MelvorBase:CopperOre",
        display_name: "Stale Copper Row",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 1000,
        effective_target_xp_per_hr: 500,
        total_combined_xp_per_hr: 500,
        step_only_xp_per_hr: 500,
        step_only_gp_per_hr: 1000,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 1,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        is_endless: true,
        rank_score: 1000,
      },
    ]);

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        initialSkillFilter="MelvorBase:NonExistentSkill"
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    // Normalized unknown skill filter binds select to "" (All Skills)
    expect(screen.getByLabelText("Filter by skill")).toHaveValue("");
    await waitFor(() => expect(startCalls).toBe(1));

    // Trigger a second launch while the first IPC is still in-flight -> must queue (not overlap!)
    await user.click(screen.getByRole("button", { name: /^No Bank$/i }));
    expect(startCalls).toBe(1);

    // Resolving the first IPC drains the queued second launch, which rejects and MUST clear prior rows
    await act(async () => {
      resolveFirst({ job_id: 1 });
    });
    await waitFor(() => expect(startCalls).toBe(2));
    expect(await screen.findByText(/rankings backend failed/i)).toBeInTheDocument();
    expect(screen.queryByText("Stale Copper Row")).not.toBeInTheDocument();
  });
});
