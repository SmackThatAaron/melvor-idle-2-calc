import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import indexCss from "../../index.css?raw";

import { AppSidebar } from "../AppSidebar";
import { GameIcon } from "../GameIcon";
import { ThievingAdvisoryBadge } from "../ThievingAdvisoryCard";
import { UpdateCenter } from "../UpdateCenter";
import { WhatsNewModal } from "../WhatsNewModal";
import { WidgetGrid } from "../WidgetGrid";
import { CalculatorView } from "../../features/calculator/CalculatorView";
import { readPlan } from "../../features/calculator/savedPlan";
import { UpgradeRoiWidget } from "../../features/calculator/UpgradeRoiWidget";
import { AutoEatGauge } from "../../features/combat/AutoEatGauge";
import { CombatLabView } from "../../features/combat/CombatLabView";
import { GuideTargets } from "../../features/planner/GuideTargets";
import { MasteryIngredients } from "../../features/planner/MasteryIngredients";
import { PlannerView } from "../../features/planner/PlannerView";
import { unequipRemovedOwnedItem } from "../../features/profile/legacyEquipped";
import { QuestsView } from "../../features/quests/QuestsView";
import { MasteryRushPanel } from "../../features/rankings/MasteryRushPanel";
import { RankingsView } from "../../features/rankings/RankingsView";
import {
  buildMasteryRushCacheKey,
  buildProfileCatalogFingerprint,
  buildQuestProgressionCacheKey,
  buildRoiCacheKey,
  setCachedMasteryRush,
  setCachedQuestProgression,
  setCachedUpgradeRoi,
} from "../../lib/simCache";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  type AutoEquipResult,
  type CatalogIndexDto,
  type ChainSimulationReport,
  type CombatLabReport,
  type MasteryRushReport,
  type PlayerProfile,
  type QuestProgressionReport,
  type SkillRankingRow,
  type ThievingSafetyAdvisory,
  type UpgradeRoiReport,
} from "../../lib/types";
import type { PersistedWidgetLayout } from "../../lib/widgetLayout";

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
  const handlers = eventListeners.get(name);
  if (!handlers) return;
  for (const h of [...handlers]) h({ payload });
}

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1000,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "fe-views-hash",
      pck_entry_count: 500,
    },
    skills: [
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        icon_url: "mi2icon://localhost/wc.webp",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Fishing",
        display_name: "Fishing",
        icon_url: "mi2icon://localhost/fish.webp",
        category: "Gathering",
        is_combat: false,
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
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
        icon_url: "mi2icon://localhost/attack.webp",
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
        icon_url: null,
        display_priority: 1,
      },
    ],
    items: [
      {
        id: "MelvorBase:OakLogs",
        display_name: "Oak Logs",
        description: "",
        icon_url: null,
        sells_for: { currency_id: "MelvorBase:GP", quantity: 10 },
        bank_tags: [],
        is_consumable: false,
        is_equipment: false,
        is_toolbelt: false,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: null,
        occupies_slots: [],
        toolbelt_slot: null,
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
    ],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [],
    enemies: [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon_url: null,
        levels: { "MelvorBase:Attack": 5 },
        damage_type: "MelvorBase:Physical",
        element: "MelvorBase:Neutral",
        area_ids: ["MelvorBase:GoblinVillage"],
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
    dungeons: [
      {
        id: "MelvorBase:GoblinCave",
        display_name: "Goblin Cave",
        icon_url: null,
        category: "Dungeon",
        difficulty: "Easy",
        darkness: 0,
        wave_count: 5,
        enemy_ids: ["MelvorBase:Goblin"],
        reward_item_ids: [],
        unlock_requirements: [],
      },
    ],
    slayer_masters: [
      {
        id: "MelvorBase:EasyMaster",
        display_name: "Easy Master",
        icon_url: null,
        areas: ["MelvorBase:GoblinVillage"],
        enemy_ids: ["MelvorBase:Goblin"],
        base_task_length: 15,
        reroll_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 50 },
        block_slot_count: 1,
        block_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 100 },
        reward_currency: "MelvorBase:SlayerCoins",
        unlock_requirements: [],
      },
    ],
    shop_categories: [],
    shop_purchases: [],
    quests: [],
    pets: [],
    mastery_guild_ranks: [
      {
        id: "MelvorBase:WcRank1",
        display_name: "WC Rank 1",
        skill_id: "MelvorBase:Woodcutting",
        point_percent_required: 0.2,
      },
      {
        id: "MelvorBase:WcRank2",
        display_name: "WC Rank 2",
        skill_id: "MelvorBase:Woodcutting",
        point_percent_required: 0.5,
      },
      {
        id: "MelvorBase:FishRank1",
        display_name: "Fish Rank 1",
        skill_id: "MelvorBase:Fishing",
        point_percent_required: 0.2,
      },
    ],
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
      raw_items: 1,
      live_items: 1,
      stripped_items: [],
      reachability_iterations: 1,
      raw_bonfires: 0,
      live_bonfires: 0,
      raw_shop_purchases: 0,
      live_shop_purchases: 0,
      raw_enemies: 1,
      live_enemies: 1,
      raw_combat_areas: 1,
      live_combat_areas: 1,
      raw_dungeons: 1,
      live_dungeons: 1,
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

function makeMasteryReport(skillId: string, skillName: string, hours: number, rankId: string): MasteryRushReport {
  return {
    skill_id: skillId,
    skill_name: skillName,
    earned_points: 10,
    total_points: 100,
    earned_percent: 10,
    current_rank: null,
    target_rank: {
      id: rankId,
      display_name: rankId.split(":").pop() ?? rankId,
      point_percent_required: 0.2,
      required_points: 20,
      unlocked: false,
      reward_summaries: [],
    },
    all_ranks: [
      {
        id: rankId,
        display_name: rankId.split(":").pop() ?? rankId,
        point_percent_required: 0.2,
        required_points: 20,
        unlocked: false,
        reward_summaries: [],
      },
      {
        id: `${rankId}_Alt`,
        display_name: `${rankId.split(":").pop() ?? rankId} II`,
        point_percent_required: 0.5,
        required_points: 50,
        unlocked: false,
        reward_summaries: [],
      },
    ],
    points_needed: 10,
    total_rush_hours: hours,
    rush_points_gained: 10,
    can_reach_target: true,
    has_saved_task_progress: true,
    completed_task_count: 1,
    total_task_count: 10,
    recommended_steps: [
      {
        task_id: `${skillId}:t1`,
        title: `Task for ${skillName}`,
        category_id: "novice",
        category_name: "Novice",
        points: 10,
        current_progress: 0,
        target_progress: 10,
        remaining_progress: 10,
        status: "Ready",
        lock_reason: null,
        best_activity_name: `${skillName} Spot`,
        best_activity_icon: null,
        best_activity_target: null,
        estimated_hours: hours,
        progress_per_hour: 10 / Math.max(hours, 0.1),
        hours_per_point: hours / 10,
        incremental_hours: hours,
        cumulative_hours: hours,
        cumulative_points: 10,
        points_per_hour: 10 / Math.max(hours, 0.1),
        includes_upstream_crafting: false,
        upstream_time_share: 0,
        detail: `${skillName} Spot`,
        in_recommended_plan: true,
      },
    ],
    all_tasks: [],
  };
}

function makeRankingRow(overrides: Partial<SkillRankingRow>): SkillRankingRow {
  return {
    skill_id: "MelvorBase:Combat",
    target_id: "MelvorBase:Goblin",
    display_name: "Goblin",
    icon: "",
    target: { Combat: { EnemyInArea: { enemy_id: "MelvorBase:Goblin", area_id: "MelvorBase:GoblinVillage" } } },
    requirement_status: "Unlocked",
    true_net_gp_per_hr: 5000,
    step_only_gp_per_hr: 5000,
    effective_target_xp_per_hr: 10000,
    total_combined_xp_per_hr: 10000,
    step_only_xp_per_hr: 10000,
    death_probability: 0,
    lethal_oneshot_warning: false,
    active_hours: 1,
    passive_wall_hours: 0,
    afk_stall_warning: false,
    rank_score: 5000,
    ...overrides,
  };
}

beforeEach(() => {
  mockInvoke.mockReset();
  mockListen.mockReset();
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

describe("Frontend views, components & styles regression suite", () => {
  it("R19-F1: MasteryRushPanel ignores late background cache publish during explicit Recalculate", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Tester");
    const staleReport = makeMasteryReport("MelvorBase:Woodcutting", "Woodcutting", 9.5, "MelvorBase:WcRank1");
    const freshReport = makeMasteryReport("MelvorBase:Woodcutting", "Woodcutting", 2.25, "MelvorBase:WcRank1");

    const cacheKey = buildMasteryRushCacheKey(
      {
        profile,
        skill_id: "MelvorBase:Woodcutting",
        target_rank_id: null,
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: null,
      },
      catalog,
    );
    setCachedMasteryRush(cacheKey, profile.id, staleReport);

    let resolveFresh!: (val: MasteryRushReport) => void;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "plan_mastery_rush") {
        return new Promise<MasteryRushReport>((resolve) => {
          resolveFresh = resolve;
        });
      }
      return Promise.resolve(null);
    });

    render(<MasteryRushPanel catalog={catalog} profile={profile} lockedSkillId="MelvorBase:Woodcutting" />);
    expect((await screen.findAllByText(/9h 30m/i)).length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: /Recalculate/i }));
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("plan_mastery_rush", expect.anything()));

    // Simulate a late background prewarm publishing a stale result for the same key
    act(() => {
      setCachedMasteryRush(
        cacheKey,
        profile.id,
        makeMasteryReport("MelvorBase:Woodcutting", "Woodcutting", 8.0, "MelvorBase:WcRank1"),
      );
    });

    // Must NOT cancel the foreground mastery_rush sim or overwrite with 8h
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "mastery_rush" });
    expect(screen.queryByText(/8h 0m/i)).not.toBeInTheDocument();

    await act(async () => {
      resolveFresh(freshReport);
    });
    expect((await screen.findAllByText(/2h 15m/i)).length).toBeGreaterThan(0);
  });

  it("R19-F1 sibling: QuestsView ignores late background cache publish during explicit Recalculate", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Tester");
    const makeQuestReport = (completed: number): QuestProgressionReport => ({
      completed_quests: completed,
      in_progress_quests: 0,
      available_quests: 10 - completed,
      total_quests: 10,
      next_recommended_quest_id: null,
      quests: [],
    });

    const cacheKey = buildQuestProgressionCacheKey(profile, catalog, true, 0.85);
    setCachedQuestProgression(cacheKey, profile.id, makeQuestReport(2));

    let resolveFresh!: (val: QuestProgressionReport) => void;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "plan_quest_progression") {
        return new Promise<QuestProgressionReport>((resolve) => {
          resolveFresh = resolve;
        });
      }
      return Promise.resolve(null);
    });

    render(
      <QuestsView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );
    expect(await screen.findByText(/2 \/ 10 Quests/i)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Recalculate/i }));
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("plan_quest_progression", expect.anything()));

    act(() => {
      setCachedQuestProgression(cacheKey, profile.id, makeQuestReport(4));
    });

    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "quest_progression" });
    expect(screen.queryByText(/4 \/ 10 Quests/i)).not.toBeInTheDocument();

    await act(async () => {
      resolveFresh(makeQuestReport(7));
    });
    expect(await screen.findByText(/7 \/ 10 Quests/i)).toBeInTheDocument();
  });

  it("R19-F1 sibling: UpgradeRoiWidget ignores late background cache publish during explicit Recalculate", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Tester");
    const target = { Item: { item_id: "MelvorBase:OakLogs" } } as const;
    const makeRoiReport = (label: string): UpgradeRoiReport => ({
      target_label: label,
      baseline_gp_per_hr: 100,
      baseline_xp_per_hr: 100,
      candidates_evaluated: 0,
      entries: [],
    });

    const cacheKey = buildRoiCacheKey(
      {
        profile,
        target,
        objective: "TrueNetGpPerHr",
        use_bank_stock: true,
        include_unaffordable: true,
        max_results: 12,
      },
      catalog,
    );
    setCachedUpgradeRoi(cacheKey, profile.id, makeRoiReport("Initial Label"));

    let resolveFresh!: (val: UpgradeRoiReport) => void;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "evaluate_upgrade_roi") {
        return new Promise<UpgradeRoiReport>((resolve) => {
          resolveFresh = resolve;
        });
      }
      return Promise.resolve(null);
    });

    render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );
    expect(await screen.findByText(/Initial Label/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Recalculate upgrade ROI/i }));
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("evaluate_upgrade_roi", expect.anything()));

    act(() => {
      setCachedUpgradeRoi(cacheKey, profile.id, makeRoiReport("Stale Prewarm Label"));
    });

    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "upgrade_roi" });
    expect(screen.queryByText(/Stale Prewarm Label/)).not.toBeInTheDocument();

    await act(async () => {
      resolveFresh(makeRoiReport("Fresh Verified Label"));
    });
    expect(await screen.findByText(/Fresh Verified Label/)).toBeInTheDocument();
  });

  it("R19-F2: MasteryRushPanel synchronously scopes target_rank_id to skill and profile without lag", async () => {
    const catalog = makeCatalog();
    const profileA = createDefaultProfile("pA", "Hero A");
    const profileB = createDefaultProfile("pB", "Hero B");

    const masteryCalls: Array<{ skill_id: string; target_rank_id: string | null; profile_id: string }> = [];
    mockInvoke.mockImplementation((cmd: string, args: { req?: { skill_id: string; target_rank_id: string | null; profile: PlayerProfile } }) => {
      if (cmd === "plan_mastery_rush" && args?.req) {
        masteryCalls.push({
          skill_id: args.req.skill_id,
          target_rank_id: args.req.target_rank_id,
          profile_id: args.req.profile.id,
        });
        return Promise.resolve(
          makeMasteryReport(
            args.req.skill_id,
            args.req.skill_id.split(":").pop() ?? "Skill",
            1.5,
            args.req.skill_id === "MelvorBase:Woodcutting"
              ? "MelvorBase:WcRank1"
              : "MelvorBase:FishRank1",
          ),
        );
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <MasteryRushPanel catalog={catalog} profile={profileA} lockedSkillId="MelvorBase:Woodcutting" />,
    );
    const rankSelect = await screen.findByLabelText("Target Mastery rank");
    fireEvent.change(rankSelect, { target: { value: "MelvorBase:WcRank1_Alt" } });
    await waitFor(() =>
      expect(masteryCalls.some((c) => c.target_rank_id === "MelvorBase:WcRank1_Alt")).toBe(true),
    );

    // Switch lockedSkillId to Fishing: must NEVER send MelvorBase:WcRank1_Alt with Fishing
    rerender(
      <MasteryRushPanel catalog={catalog} profile={profileA} lockedSkillId="MelvorBase:Fishing" />,
    );
    await waitFor(() =>
      expect(masteryCalls.some((c) => c.skill_id === "MelvorBase:Fishing")).toBe(true),
    );
    const fishingCalls = masteryCalls.filter((c) => c.skill_id === "MelvorBase:Fishing");
    expect(fishingCalls.every((c) => c.target_rank_id === null)).toBe(true);

    // Select a Fishing rank on profileA, then switch to profileB -> must reset synchronously
    const fishSelect = await screen.findByLabelText("Target Mastery rank");
    fireEvent.change(fishSelect, { target: { value: "MelvorBase:FishRank1_Alt" } });
    await waitFor(() =>
      expect(masteryCalls.some((c) => c.target_rank_id === "MelvorBase:FishRank1_Alt")).toBe(true),
    );

    rerender(
      <MasteryRushPanel catalog={catalog} profile={profileB} lockedSkillId="MelvorBase:Fishing" />,
    );
    await waitFor(() =>
      expect(masteryCalls.some((c) => c.profile_id === "pB")).toBe(true),
    );
    const profileBCalls = masteryCalls.filter((c) => c.profile_id === "pB");
    expect(profileBCalls.every((c) => c.target_rank_id === null)).toBe(true);
  });

  it("R19-F3 & R19-F7: RankingsView clears/ignores stale combatAreaFilter for Dungeons/Slayer and matches colSpan to collapsed/expanded columns", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Tester");
    let nextJobId = 1;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "start_skill_rankings") {
        const jobId = nextJobId++;
        return Promise.resolve({ job_id: jobId });
      }
      return Promise.resolve(null);
    });

    const { container } = render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("start_skill_rankings", expect.anything()));

    // Check R19-F7: empty state in collapsed 4-col mode uses colSpan=4
    const emptyCell = container.querySelector("tbody td[colspan]");
    expect(emptyCell?.getAttribute("colspan")).toBe("4");

    const goblinRow = makeRankingRow({
      display_name: "Goblin",
      target_id: "MelvorBase:Goblin",
      drops: [
        {
          item_id: "MelvorBase:OakLogs",
          display_name: "Oak Logs",
          qty_per_hr: 10,
          total_qty: 10,
          unit_gp: 10,
          gp_per_hr: 100,
          total_gp: 100,
          is_primary: true,
          kept: false,
          kept_globally: false,
          is_openable_ev: false,
          is_currency: false,
        },
      ],
    });
    const dungeonRow = makeRankingRow({
      display_name: "Goblin Cave",
      target_id: "MelvorBase:GoblinCave",
      target: { Combat: { Dungeon: "MelvorBase:GoblinCave" } },
    });
    const slayerRow = makeRankingRow({
      skill_id: "MelvorBase:Slayer",
      display_name: "Easy Master",
      target_id: "MelvorBase:EasyMaster",
      target: { Combat: { SlayerMaster: "MelvorBase:EasyMaster" } },
    });

    act(() => {
      emitEvent("rankings:batch", {
        job_id: 1,
        rows: [goblinRow, dungeonRow, slayerRow],
        completed: 3,
        total: 3,
      });
      emitEvent("rankings:complete", {
        job_id: 1,
        rows: [goblinRow, dungeonRow, slayerRow],
      });
    });

    expect(await screen.findByText("Goblin")).toBeInTheDocument();

    // Expand drops drawer in collapsed 4-col mode -> colSpan must be 4
    fireEvent.click(screen.getByRole("button", { name: /Show drop pool & active buffs for Goblin/i }));
    const drawerTdCollapsed = screen.getByTestId("ranking-drops-drawer-MelvorBase:Goblin").querySelector("td");
    expect(drawerTdCollapsed?.getAttribute("colspan")).toBe("4");

    // Toggle to expanded 7-col mode -> colSpan must be 7
    fireEvent.click(screen.getByRole("button", { name: /Show step, combat and AFK rates/i }));
    const drawerTdExpanded = screen.getByTestId("ranking-drops-drawer-MelvorBase:Goblin").querySelector("td");
    expect(drawerTdExpanded?.getAttribute("colspan")).toBe("7");

    // Switch to Combat category and pick Goblin Village area filter
    fireEvent.click(screen.getByRole("button", { name: "Combat" }));
    const areaSelect = await screen.findByLabelText("Filter by combat area");
    fireEvent.change(areaSelect, { target: { value: "MelvorBase:GoblinVillage" } });
    expect(screen.getByText("Goblin")).toBeInTheDocument();
    expect(screen.queryByText("Goblin Cave")).not.toBeInTheDocument();

    // Switch subtype to Dungeons -> stale combatAreaFilter must be cleared so Goblin Cave is visible!
    fireEvent.click(screen.getByRole("button", { name: "Dungeons" }));
    expect(screen.getByText("Goblin Cave")).toBeInTheDocument();

    // Switch back to All, re-apply area filter, then switch to Slayer -> Easy Master must be visible!
    const subtypeGroup = screen.getByRole("group", { name: "Combat target type filter" });
    fireEvent.click(within(subtypeGroup).getByRole("button", { name: "All" }));
    const areaSelectAgain = await screen.findByLabelText("Filter by combat area");
    fireEvent.change(areaSelectAgain, { target: { value: "MelvorBase:GoblinVillage" } });
    fireEvent.click(within(subtypeGroup).getByRole("button", { name: "Slayer" }));
    expect(screen.getByText("Easy Master")).toBeInTheDocument();
  });

  it("R19-F4: UpdateCenter exposes Check for updates during download/install error, gates Retry on version, and sets closedby=any", () => {
    const onCheck = vi.fn();
    const onInstall = vi.fn();
    const onClose = vi.fn();

    const { rerender } = render(
      <UpdateCenter
        state={{
          status: "error",
          currentVersion: "0.1.31",
          version: "0.1.32",
          phase: "download",
          message: "Network dropped",
        }}
        catalog={null}
        open={true}
        dirty={false}
        busy={false}
        onOpen={vi.fn()}
        onClose={onClose}
        onCheck={onCheck}
        onInstall={onInstall}
      />,
    );

    const dialog = screen.getByRole("dialog");
    expect(dialog.getAttribute("closedby")).toBe("any");
    expect(screen.getByRole("button", { name: /Retry & restart/i })).toBeInTheDocument();
    const checkBtn = screen.getByRole("button", { name: /Check for updates/i });
    fireEvent.click(checkBtn);
    expect(onCheck).toHaveBeenCalledTimes(1);

    // Without version, Retry & restart must NOT render
    rerender(
      <UpdateCenter
        state={{
          status: "error",
          currentVersion: "0.1.31",
          phase: "install",
          message: "Missing handle",
        }}
        catalog={null}
        open={true}
        dirty={false}
        busy={false}
        onOpen={vi.fn()}
        onClose={onClose}
        onCheck={onCheck}
        onInstall={onInstall}
      />,
    );
    expect(screen.queryByRole("button", { name: /Retry & restart/i })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Retry check/i })).toBeInTheDocument();

    // Closing via prop transition should NOT double-fire onClose
    rerender(
      <UpdateCenter
        state={{
          status: "idle",
          currentVersion: "0.1.31",
        }}
        catalog={null}
        open={false}
        dirty={false}
        busy={false}
        onOpen={vi.fn()}
        onClose={onClose}
        onCheck={onCheck}
        onInstall={onInstall}
      />,
    );
    expect(onClose).not.toHaveBeenCalled();
  });

  it("R19-F5 & R19-F6: WhatsNewModal uses native <dialog> without backdrop-blur, ignores drag-release close, and index.css omits dialog backdrop-filter", () => {
    const onClose = vi.fn();
    render(
      <WhatsNewModal
        open={true}
        fromVersion="0.1.30"
        toVersion="0.1.31"
        entries={[{ version: "0.1.31", date: "2026-01-01", title: "Patch", highlights: ["Fix A"] }]}
        onClose={onClose}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: "Release Patch Notes" });
    expect(dialog.tagName).toBe("DIALOG");
    expect(dialog.getAttribute("closedby")).toBe("any");
    expect(dialog.className).not.toContain("backdrop-blur");

    // Drag starting inside modal content and releasing on dialog backdrop must NOT dismiss
    const inner = screen.getByText("Fix A");
    fireEvent.pointerDown(inner);
    fireEvent.click(dialog);
    expect(onClose).not.toHaveBeenCalled();

    // Check global CSS removed WebKitGTK backdrop-filter blur trap
    expect(indexCss).not.toContain("backdrop-filter");
  });

  it("R19-F8: WidgetGrid and AppSidebar defer persistence until pointerup and restore cursor/userSelect on blur", () => {
    const onChangeLayout = vi.fn();
    const layout: PersistedWidgetLayout = {
      preset: "osrsSplit",
      widgets: [{ id: "methods", span: 6 }],
    };

    const { rerender } = render(
      <WidgetGrid
        layout={layout}
        editMode={true}
        onChangeLayout={onChangeLayout}
        onDoneEdit={vi.fn()}
        renderWidget={(id) => <div>{id}</div>}
      />,
    );

    const dispatchPointer = (
      target: Element | Window,
      type: "pointerdown" | "pointermove" | "pointerup",
      coords: { clientX: number; clientY?: number },
    ) => {
      const ev = new MouseEvent(type, {
        bubbles: true,
        cancelable: true,
        button: 0,
        clientX: coords.clientX,
        clientY: coords.clientY ?? 100,
      });
      fireEvent(target, ev);
    };

    const widthHandle = screen.getByRole("separator", { name: /Resize Skill Methods Table width/i });
    dispatchPointer(widthHandle, "pointerdown", { clientX: 500, clientY: 100 });
    expect(document.body.style.cursor).toBe("ew-resize");
    dispatchPointer(window, "pointermove", { clientX: 800, clientY: 100 });
    // No per-pixel persistence on pointermove!
    expect(onChangeLayout).not.toHaveBeenCalled();

    dispatchPointer(window, "pointerup", { clientX: 800, clientY: 100 });
    expect(onChangeLayout).toHaveBeenCalledTimes(1);
    expect(document.body.style.cursor).toBe("");
    expect(document.body.style.userSelect).toBe("");

    // Window blur during drag must clean up body cursor/userSelect
    dispatchPointer(widthHandle, "pointerdown", { clientX: 500, clientY: 100 });
    expect(document.body.style.userSelect).toBe("none");
    fireEvent(window, new Event("blur"));
    expect(document.body.style.cursor).toBe("");
    expect(document.body.style.userSelect).toBe("");

    // Exiting editMode clears active dragging styling
    const card = screen.getByTestId("calc-widget-methods");
    fireEvent.dragStart(card, { dataTransfer: { effectAllowed: "", setData: vi.fn() } });
    expect(card.className).toContain("opacity-60");
    rerender(
      <WidgetGrid
        layout={layout}
        editMode={false}
        onChangeLayout={onChangeLayout}
        onDoneEdit={vi.fn()}
        renderWidget={(id) => <div>{id}</div>}
      />,
    );
    expect(screen.getByTestId("calc-widget-methods").className).not.toContain("opacity-60");

    // AppSidebar resize defers persistence until pointerup & cleans up on blur
    const onChangeSidebarWidth = vi.fn();
    render(
      <AppSidebar
        collapsed={false}
        onToggleCollapse={vi.fn()}
        sidebarWidth={240}
        onChangeSidebarWidth={onChangeSidebarWidth}
        activeTab="calculator"
        onSelectTab={vi.fn()}
        activeSkillId={null}
        onSelectSkill={vi.fn()}
        catalog={null}
        profiles={[]}
        activeProfile={createDefaultProfile("p1", "Tester")}
        isProfileDirty={false}
        savingProfile={false}
        onSelectProfile={vi.fn()}
        onSaveProfile={vi.fn().mockResolvedValue(undefined)}
        onOpenCreateClone={vi.fn()}
        onOpenDeleteProfile={vi.fn()}
        onOpenSaveImport={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
        syncStatus={null}
        syncing={false}
        onSyncSteam={vi.fn().mockResolvedValue(undefined)}
        onOpenSteamFolder={vi.fn()}
      />,
    );

    const sidebarHandle = screen.getByRole("separator", { name: /Resize sidebar width/i });
    dispatchPointer(sidebarHandle, "pointerdown", { clientX: 240 });
    expect(document.body.style.cursor).toBe("col-resize");
    dispatchPointer(window, "pointermove", { clientX: 300 });
    expect(onChangeSidebarWidth).not.toHaveBeenCalled();
    dispatchPointer(window, "pointerup", { clientX: 300 });
    expect(onChangeSidebarWidth).toHaveBeenCalledTimes(1);
    expect(onChangeSidebarWidth).toHaveBeenCalledWith(300);
    expect(document.body.style.cursor).toBe("");

    dispatchPointer(sidebarHandle, "pointerdown", { clientX: 240 });
    fireEvent(window, new Event("blur"));
    expect(document.body.style.cursor).toBe("");
    expect(document.body.style.userSelect).toBe("");
  });

  it("R19-F10 & R19-F11: GameIcon recovers after null reset and ThievingAdvisoryBadge isolates row clicks + sets aria-expanded", () => {
    const { rerender } = render(
      <GameIcon iconUrl="mi2icon://localhost/a.webp" label="Axe" size={24} />,
    );
    const img = screen.getByRole("img", { name: "Axe" });
    fireEvent.error(img);
    expect(screen.queryByRole("img", { name: "Axe" })?.tagName).toBe("SPAN");

    // Transitioning to null and back to URL clears failedSrc and retries <img>
    rerender(<GameIcon iconUrl={null} label="Axe" size={24} />);
    rerender(<GameIcon iconUrl="mi2icon://localhost/a.webp" label="Axe" size={24} />);
    expect(screen.getByRole("img", { name: "Axe" }).tagName).toBe("IMG");

    const rowClick = vi.fn();
    const advisory: ThievingSafetyAdvisory = {
      recipe_id: "MelvorBase:Farmer",
      stealth: 100,
      perception: 150,
      success_chance: 0.7,
      min_success_threshold: 0.9,
      meets_threshold: false,
      stealth_needed_for_threshold: 20,
      stealth_needed_for_100: 50,
      levels_needed_for_threshold: 20,
      levels_needed_for_100: 50,
      max_damage: 10,
      damage_avoidance_chance: 0,
      stun_avoidance_chance: 0,
      max_hitpoints: 100,
      auto_eat_threshold_hp: 40,
      needs_food: true,
      lethal_oneshot_warning: false,
      food_equipped_name: "Shrimp",
      estimated_food_per_hr: 5,
      damage_per_hr: 100,
      summary_badge: "70% · Need +20 Stealth",
      suggestions: [],
    };
    render(
      <div onClick={rowClick}>
        <ThievingAdvisoryBadge advisory={advisory} />
      </div>,
    );
    const toggle = screen.getByRole("button", { name: /70% · Need \+20 Stealth/i });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(screen.getByText(/Max Hit 10/i));
    expect(rowClick).not.toHaveBeenCalled();
  });

  it("audit-ui-perf #1 & #2: GuideTargets rejects NaN level inputs, PlannerView disables submit on NaN targets, and profile update does not double-run plan_route", async () => {
    const catalog = makeCatalog();
    const profile1 = createDefaultProfile("p1", "Hero 1");
    const update = vi.fn();

    render(
      <GuideTargets
        compact={false}
        catalog={catalog}
        profile={profile1}
        goal={{ targets: { "MelvorBase:Woodcutting": 50 }, allow_sell_surplus: true, use_bank_stock: true }}
        preset="custom"
        ranks={new Map()}
        update={update}
      />,
    );

    const wcInput = screen.getByLabelText("Woodcutting target level");
    fireEvent.change(wcInput, { target: { value: "not-a-number" } });
    // Either ignored or normalized to 0 — never NaN!
    for (const call of update.mock.calls) {
      const targets = call[1]?.targets ?? {};
      for (const val of Object.values(targets)) {
        expect(Number.isFinite(val)).toBe(true);
      }
    }

    // PlannerView disables submit when initialGoal contains NaN target level
    const { unmount } = render(
      <PlannerView
        catalog={catalog}
        profile={profile1}
        activeSkill="MelvorBase:Woodcutting"
        initialGoal={{
          Guide: {
            targets: { "MelvorBase:Woodcutting": Number.NaN },
            allow_sell_surplus: true,
            use_bank_stock: true,
          },
        }}
        onSchedule={vi.fn()}
        cancelGeneration={0}
      />,
    );
    expect(screen.getByRole("button", { name: /Build Leveling Guide/i })).toBeDisabled();
    unmount();

    // PlannerView specific-goal profile update must not re-fire duplicate quick+deep pass due to resultMismatched
    let planCalls = 0;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "plan_route") {
        planCalls += 1;
        return Promise.resolve({
          deep: planCalls % 2 === 0,
          evaluated: 1,
          validated: 1,
          fastest: {
            label: "Cut",
            hours: 1,
            active_hours: 1,
            wait_hours: 0,
            setup_hours: 0,
            manual_switches: 0,
            check_ins: 1,
            next_interaction_hours: 1,
            trials: 1,
            completed: 1,
            p10: 1,
            p90: 1,
            final_levels: {},
            crafts: [],
            phases: [],
            steps: [],
            buffers: [],
            warnings: [],
          },
          fewer_switches: null,
          alternatives: [],
          combat: [],
          warnings: [],
          rejected: [],
        });
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <PlannerView
        catalog={catalog}
        profile={profile1}
        activeSkill="MelvorBase:Woodcutting"
        initialGoal={{ Level: { skill_id: "MelvorBase:Woodcutting", level: 10, pin: null } }}
        onSchedule={vi.fn()}
        cancelGeneration={0}
      />,
    );
    await waitFor(() => expect(planCalls).toBe(2));

    // Update profile bank to trigger a fresh plan (should run exactly 2 more calls: quick + deep, not 4)
    const profile2: PlayerProfile = {
      ...profile1,
      owned_pool: { ...profile1.owned_pool, bank_quantities: { "MelvorBase:OakLogs": 25 } },
    };
    rerender(
      <PlannerView
        catalog={catalog}
        profile={profile2}
        activeSkill="MelvorBase:Woodcutting"
        initialGoal={{ Level: { skill_id: "MelvorBase:Woodcutting", level: 10, pin: null } }}
        onSchedule={vi.fn()}
        cancelGeneration={0}
      />,
    );
    await waitFor(() => expect(planCalls).toBe(4));
    await new Promise((r) => setTimeout(r, 30));
    expect(planCalls).toBe(4);
  });

  it("audit-ui-perf #5: MasteryIngredients formats sub-1 missing as 1 and uses shortEntityId fallback when name is empty", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    const rushReport: MasteryRushReport = {
      ...makeMasteryReport("MelvorBase:Woodcutting", "Woodcutting", 1, "MelvorBase:WcRank1"),
      recommended_steps: [
        {
          ...makeMasteryReport("MelvorBase:Woodcutting", "Woodcutting", 1, "MelvorBase:WcRank1").recommended_steps[0],
          prep_steps: [
            {
              item_id: "MelvorBase:SilverOre",
              item_name: "",
              icon: "",
              kind: "gather",
              source_label: "Mining",
              skill_id: "MelvorBase:Mining",
              skill_name: "Mining",
              qty_needed: 0.3,
              qty_from_bank: 0,
              qty_to_produce: 0.3,
              hours: 0.1,
              gp_cost: 0,
              depth: 0,
              parent_item_id: null,
              is_passive: false,
              target: null,
            },
          ],
        },
      ],
    };

    render(
      <MasteryIngredients catalog={null} rush={rushReport} useBank={true} partial={false} />,
    );

    const section = screen.getByRole("region", { name: "Mastery ingredients" });
    expect(within(section).getByText("Silver Ore")).toBeInTheDocument();
    // Must display 1 (Math.ceil(0.3)) in Total & Still needed, never "0" under Still needed
    const row = within(section).getByRole("row", { name: /Silver Ore/i });
    const cells = within(row).getAllByRole("cell");
    expect(cells[0]).toHaveTextContent("1"); // Total
    expect(cells[1]).toHaveTextContent("0"); // Covered
    expect(cells[2]).toHaveTextContent("1"); // Still needed

    fireEvent.click(within(section).getByRole("button", { name: /Copy missing/i }));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    expect(writeText).toHaveBeenCalledWith("1 × Silver Ore — Mining");
  });

  it("audit-ui-perf #6: AutoEatGauge renders fractional lethal overage accurately instead of 0 HP over Auto-Eat limit", () => {
    const { rerender } = render(
      <AutoEatGauge
        enemyMaxHit={40}
        autoEatThresholdHp={40}
        autoEatSafeMaxHit={39.6}
        playerMaxHp={100}
        lethalOneShotWarning={true}
        foodExhaustionDeathRate={0}
        deathProbability={0}
        survivalProbability={1}
        autoEatTriggersPerHr={0}
        foodPerHr={0}
        foodGpCostPerHr={0}
      />,
    );
    expect(screen.getByTestId("autoeat-margin-badge")).toHaveTextContent(
      "0.4 HP over Auto-Eat limit",
    );

    rerender(
      <AutoEatGauge
        enemyMaxHit={40}
        autoEatThresholdHp={40}
        autoEatSafeMaxHit={39.96}
        playerMaxHp={100}
        lethalOneShotWarning={true}
        foodExhaustionDeathRate={0}
        deathProbability={0}
        survivalProbability={1}
        autoEatTriggersPerHr={0}
        foodPerHr={0}
        foodGpCostPerHr={0}
      />,
    );
    expect(screen.getByTestId("autoeat-margin-badge")).toHaveTextContent(
      "<0.1 HP over Auto-Eat limit",
    );
  });

  it("Wave 2 #1: CombatLabView keeps profile unchanged and Auto-Equip banner/Revert intact when Save Loadout fails", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Hero");
    const recLoadout = {
      ...createEmptySkillLoadout(),
      equipment: { "MelvorBase:Weapon": "MelvorBase:OakLogs" },
    };
    const autoEquipRes: AutoEquipResult = {
      skill_id: "MelvorBase:Combat",
      goal: "BestCombatSafeAutoEat",
      recommended_loadout: recLoadout,
      active_set_bonuses: [],
      slot_diffs: [
        {
          slot_id: "MelvorBase:Weapon",
          category: "Equipment",
          previous_item_id: null,
          recommended_item_id: "MelvorBase:OakLogs",
        },
      ],
      baseline_xp_per_hr: 100,
      baseline_net_gp_per_hr: 10,
      baseline_actions_per_hr: 50,
      baseline_death_probability: 0,
      baseline_lethal_oneshot_warning: false,
      recommended_xp_per_hr: 200,
      recommended_net_gp_per_hr: 20,
      recommended_actions_per_hr: 60,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_xp_per_hr: 100,
      delta_net_gp_per_hr: 10,
      delta_actions_per_hr: 10,
      delta_death_probability: 0,
      consumables_modified: false,
      candidates_evaluated: 1,
      warnings: [],
    };
    const combatReport = {
      target_label: "Goblin",
      loadout_used: createEmptySkillLoadout(),
      kills_per_hr: 100,
      kills_per_hr_dist: { mean: 100, p10: 95, p50: 100, p90: 105, min: 90, max: 110, sample_count: 10, histogram: [] },
      dungeon_clears_per_hr: 0,
      net_gp_per_hr: 500,
      gross_loot_gp_per_hr: 500,
      consumable_gp_cost_per_hr: 0,
      total_xp_per_hr: 1000,
      xp_per_hr: { "MelvorBase:Attack": 1000 },
      slayer_coins_per_hr: 0,
      auto_eat_triggers_per_hr: 0,
      food_per_hr: 0,
      food_gp_cost_per_hr: 0,
      prayer_points_per_hr: 0,
      ammo_per_hr: 0,
      total_runes_per_hr: 0,
      runes_per_hr: {},
      effects_applied_per_hr: {},
      death_probability: 0,
      survival_probability: 1,
      food_exhaustion_death_rate: 0,
      lethal_oneshot_warning: false,
      trials_completed: 250,
      encounter_summary: null,
      dungeon_waves: [],
      slayer_per_enemy: {},
      final_stats: {
        global_stats: {},
        component_stats: {},
        auto_eat_threshold: { stat_key: "ae_threshold", final_value: 0.4, contributions: [], clamped_from: null },
        auto_eat_limit: { stat_key: "ae_limit", final_value: 0.8, contributions: [], clamped_from: null },
        auto_eat_efficiency: { stat_key: "ae_eff", final_value: 1, contributions: [], clamped_from: null },
        ranching_pack_satisfaction: null,
        unmodeled_modifiers: [],
      },
    } as unknown as CombatLabReport;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "run_combat_lab") return Promise.resolve(combatReport);
      if (cmd === "run_auto_equip") return Promise.resolve(autoEquipRes);
      return Promise.resolve(null);
    });

    const onChangeProfile = vi.fn();
    let shouldFail = true;
    const onSaveProfile = vi.fn(async () => {
      if (shouldFail) throw new Error("disk full");
    });

    render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Enemy: "MelvorBase:Goblin" }}
        onSelectTarget={vi.fn()}
        onChangeProfile={onChangeProfile}
        onSaveProfile={onSaveProfile}
        onOpenCalculator={vi.fn()}
      />,
    );

    const autoEquipBtn = await screen.findByRole("button", { name: /Auto-Equip Safe Combat/i });
    fireEvent.click(autoEquipBtn);
    const saveBtn = await screen.findByRole("button", { name: /Save Loadout to Profile/i });

    // Click Save while disk save rejects -> profile must NOT mutate, Revert & Save must stay visible
    fireEvent.click(saveBtn);
    await waitFor(() => expect(onSaveProfile).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("button", { name: /Save Loadout to Profile/i })).toBeEnabled());
    expect(onChangeProfile).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /Revert/i })).toBeInTheDocument();

    // Retry when disk save succeeds -> profile updates and preview clears
    shouldFail = false;
    fireEvent.click(screen.getByRole("button", { name: /Save Loadout to Profile/i }));
    await waitFor(() => expect(onChangeProfile).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("button", { name: /Revert/i })).not.toBeInTheDocument();
  });

  it("Wave 2 #1: CalculatorView keeps profile unchanged and Auto-Equip banner intact when Save Loadout fails", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Hero");
    const recLoadout = {
      ...createEmptySkillLoadout(),
      equipment: { "MelvorBase:Weapon": "MelvorBase:OakLogs" },
    };
    const autoEquipRes: AutoEquipResult = {
      skill_id: "MelvorBase:Combat",
      goal: "BestCombatSafeAutoEat",
      recommended_loadout: recLoadout,
      active_set_bonuses: [],
      slot_diffs: [
        {
          slot_id: "MelvorBase:Weapon",
          category: "Equipment",
          previous_item_id: null,
          recommended_item_id: "MelvorBase:OakLogs",
        },
      ],
      baseline_xp_per_hr: 100,
      baseline_net_gp_per_hr: 10,
      baseline_actions_per_hr: 50,
      baseline_death_probability: 0,
      baseline_lethal_oneshot_warning: false,
      recommended_xp_per_hr: 250,
      recommended_net_gp_per_hr: 25,
      recommended_actions_per_hr: 65,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_xp_per_hr: 150,
      delta_net_gp_per_hr: 15,
      delta_actions_per_hr: 15,
      delta_death_probability: 0,
      consumables_modified: false,
      candidates_evaluated: 1,
      warnings: [],
    };
    const fakeChainReport = {
      target: { Combat: { Enemy: "MelvorBase:Goblin" } },
      mode: "SteadyState",
      denominator: "WallClockMax",
      objective: "TrueNetGpPerHr",
      denominator_hours: 1,
      active_hours: 1,
      passive_wall_hours: 0,
      output_quantity: 10,
      true_net_gp_per_hr: 500,
      step_only_gp_per_hr: 500,
      effective_target_xp_per_hr: 1000,
      total_combined_xp_per_hr: 1000,
      step_only_xp_per_hr: 1000,
      opportunity_cost_margin_per_hr: 0,
      opportunity_cost_margin_total: 0,
      output_gp: 500,
      byproduct_gp: 0,
      direct_gp: 0,
      banked_gp: 0,
      gp_non_self_farmed_consumables: 0,
      raw_farmed_inputs_gp: 0,
      death_probability: 0,
      lethal_oneshot_warning: false,
      auto_eat_triggers_per_hr: 0,
      food_per_hr: 0,
      trials_completed: 2000,
      xp_by_skill: { "MelvorBase:Attack": 1000 },
      xp_per_hr_by_skill: { "MelvorBase:Attack": 1000 },
      net_surplus_byproducts: {},
      side_drops_credited: {},
      displaced_farming_plots: [],
      displaced_ranching_lands: [],
      warnings: [],
      time_hours_dist: { mean: 1, p10: 1, p50: 1, p90: 1, min: 1, max: 1, sample_count: 10, histogram: [] },
      net_gp_per_hr_dist: { mean: 500, p10: 500, p50: 500, p90: 500, min: 500, max: 500, sample_count: 10, histogram: [] },
      target_xp_per_hr_dist: { mean: 1000, p10: 1000, p50: 1000, p90: 1000, min: 1000, max: 1000, sample_count: 10, histogram: [] },
      total_xp_per_hr_dist: { mean: 1000, p10: 1000, p50: 1000, p90: 1000, min: 1000, max: 1000, sample_count: 10, histogram: [] },
      food_per_hr_dist: { mean: 0, p10: 0, p50: 0, p90: 0, min: 0, max: 0, sample_count: 10, histogram: [] },
      root: {
        node_path: [],
        node_path_key: "root",
        item_id: "MelvorBase:Goblin",
        display_name: "Goblin",
        skill_id: "MelvorBase:Combat",
        source_id: "combat:MelvorBase:Goblin",
        source_label: "Goblin",
        source_kind: { CombatDrop: { enemy_id: "MelvorBase:Goblin", area_ids: ["MelvorBase:GoblinVillage"] } },
        selection_reason: "TargetActivity",
        requirement_status: "Unlocked",
        qty_demanded: 10,
        qty_produced: 10,
        qty_from_bank: 0,
        qty_farmed: 10,
        qty_from_side_drops: 0,
        actions_completed: 10,
        active_hours: 1,
        passive_wall_hours: 0,
        passive_slots_allocated: 0,
        direct_gp_cost: 0,
        banked_gp_cost: 0,
        non_self_farmed_consumable_gp_cost: 0,
        death_probability: 0,
        lethal_oneshot_warning: false,
        auto_eat_triggers_per_hr: 0,
        food_per_hr: 0,
        cycle_detected: false,
        is_self_sustain_consumable: false,
        shared_stock_items: [],
        xp_by_skill: { "MelvorBase:Attack": 1000 },
        byproducts_produced: {},
        consumables: [],
        children: [],
        loadout_used: createEmptySkillLoadout(),
        stat_breakdown: null,
      },
    } as unknown as ChainSimulationReport;

    let simJobId = 1;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "start_chain_sim") {
        const id = simJobId++;
        queueMicrotask(() => {
          emitEvent("sim:complete", { job_id: id, report: fakeChainReport });
        });
        return Promise.resolve({ job_id: id });
      }
      if (cmd === "run_auto_equip") return Promise.resolve(autoEquipRes);
      return Promise.resolve(null);
    });

    const onChangeProfile = vi.fn();
    const onSaveProfile = vi.fn(async () => {
      throw new Error("save failed");
    });

    render(
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        denominator="WallClockMax"
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Combat: { Enemy: "MelvorBase:Goblin" } }}
        widgetLayout={{ preset: "osrsSplit", widgets: [{ id: "gear", span: 6 }, { id: "chain", span: 6 }] }}
        onSelectTarget={vi.fn()}
        onChangeProfile={onChangeProfile}
        onSaveProfile={onSaveProfile}
        onOpenAfkSchedule={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );

    const autoEquipBtn = await screen.findByRole("button", { name: /Auto-Equip Best/i });
    fireEvent.click(autoEquipBtn);

    const saveBtn = await screen.findByRole("button", { name: /Save Loadout to Profile/i });
    fireEvent.click(saveBtn);

    await waitFor(() => expect(onSaveProfile).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("button", { name: /Save Loadout to Profile/i })).toBeEnabled());
    expect(onChangeProfile).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /Save Loadout to Profile/i })).toBeInTheDocument();
  });

  it("Wave 2 #2: unequipRemovedOwnedItem clears matching hunting_animal_configs selected_trap without touching other animals", () => {
    const profile: PlayerProfile = {
      ...createDefaultProfile("p1", "Hunter"),
      skill_loadouts: {
        "MelvorBase:Hunting": {
          ...createEmptySkillLoadout(),
          trap: { item_id: "MelvorBase:SnareTrap", enabled: true, depletion_mode: "Deplete" },
        },
      },
      hunting_animal_configs: {
        "MelvorBase:Deer": { selected_trap: "MelvorBase:SnareTrap", use_bait: true, trapless_enabled: false },
        "MelvorBase:Fox": { selected_trap: "MelvorBase:BoxTrap", use_bait: false, trapless_enabled: false },
      },
    };

    const stripped = unequipRemovedOwnedItem(profile, "MelvorBase:SnareTrap");
    expect(stripped.skill_loadouts["MelvorBase:Hunting"]?.trap).toBeNull();
    expect(stripped.hunting_animal_configs?.["MelvorBase:Deer"]?.selected_trap).toBeNull();
    expect(stripped.hunting_animal_configs?.["MelvorBase:Fox"]?.selected_trap).toBe("MelvorBase:BoxTrap");

    // Unrelated item leaves hunting_animal_configs reference unchanged
    const untouched = unequipRemovedOwnedItem(profile, "MelvorBase:OakLogs");
    expect(untouched.hunting_animal_configs).toBe(profile.hunting_animal_configs);
  });

  it("Wave 2 #3: readPlan rejects saved baselines missing or having non-finite total_combined_xp_per_hr or death_probability", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-plan", "Planner");
    const loadoutFp = buildProfileCatalogFingerprint(profile, catalog);
    const key = `mi2.plan.v1.${profile.id}`;
    const target = { Item: { item_id: "MelvorBase:OakLogs" } };
    const baseReport = {
      target,
      mode: "SteadyState",
      denominator: "WallClockMax",
      denominator_hours: 1,
      true_net_gp_per_hr: 100,
      effective_target_xp_per_hr: 200,
      total_combined_xp_per_hr: 250,
      death_probability: 0,
      output_gp: 100,
      byproduct_gp: 0,
      direct_gp: 0,
      banked_gp: 0,
      gp_non_self_farmed_consumables: 0,
    };
    const makeSaved = (reportPatch: Record<string, unknown>) =>
      JSON.stringify({
        v: 1,
        target,
        mode: "SteadyState",
        progressionMode: "FrozenSnapshot",
        objective: "TrueNetGpPerHr",
        selfSupply: false,
        denominator: "WallClockMax",
        previewLocked: false,
        trialDepth: 2000,
        nodeOverrides: {},
        keepByproducts: [],
        view: "tree",
        fingerprint: catalog.fingerprint?.melvor_base_md5 ?? "",
        loadoutFingerprint: loadoutFp,
        baseline: { label: "Pinned", report: { ...baseReport, ...reportPatch } },
      });

    const store = new Map<string, string>();
    const prevStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, val: string) => {
          store.set(k, val);
        },
        removeItem: (k: string) => {
          store.delete(k);
        },
      },
    });
    try {
      // Valid baseline loads cleanly
      globalThis.localStorage.setItem(key, makeSaved({}));
      expect(readPlan(profile.id, catalog, loadoutFp)?.baseline?.label).toBe("Pinned");

      // Missing total_combined_xp_per_hr -> baseline rejected (null)
      globalThis.localStorage.setItem(key, makeSaved({ total_combined_xp_per_hr: undefined }));
      expect(readPlan(profile.id, catalog, loadoutFp)?.baseline).toBeNull();

      // Missing death_probability -> baseline rejected (null)
      globalThis.localStorage.setItem(key, makeSaved({ death_probability: undefined }));
      expect(readPlan(profile.id, catalog, loadoutFp)?.baseline).toBeNull();

      // Non-numeric death_probability -> baseline rejected (null)
      globalThis.localStorage.setItem(key, makeSaved({ death_probability: "NaN" }));
      expect(readPlan(profile.id, catalog, loadoutFp)?.baseline).toBeNull();
    } finally {
      if (prevStorage) {
        Object.defineProperty(globalThis, "localStorage", prevStorage);
      } else {
        delete (globalThis as { localStorage?: unknown }).localStorage;
      }
    }
  });
});
