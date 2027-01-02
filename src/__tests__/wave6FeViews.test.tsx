import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { QuestsView } from "../features/quests/QuestsView";
import { MasteryRushPanel } from "../features/rankings/MasteryRushPanel";
import { RankingsView } from "../features/rankings/RankingsView";
import { SeedFinderView } from "../features/seeds/SeedFinderView";
import {
  buildRankingsCacheKey,
  clearSimCache,
  setCachedRankings,
} from "../lib/simCache";
import { beginBackgroundSim, resetSimScheduler } from "../lib/simScheduler";
import {
  createDefaultProfile,
  type CatalogIndexDto,
  type MasteryRushReport,
  type QuestProgressionReport,
  type RankingRequest,
  type SeedCatalogEntry,
  type SeedFinderReport,
  type SeedFinderRequest,
  type SkillRankingRow,
} from "../lib/types";

const mockInvoke = vi.fn();
const mockListen = vi.fn();
const listeners = new Map<string, Set<(event: { payload: unknown }) => void>>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (event: string, cb: (ev: { payload: unknown }) => void) => {
    mockListen(event, cb);
    if (!listeners.has(event)) listeners.set(event, new Set());
    listeners.get(event)!.add(cb);
    return Promise.resolve(() => {
      listeners.get(event)?.delete(cb);
    });
  },
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1024,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "wave6-md5",
      pck_entry_count: 200,
    },
    skills: [
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: null,
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Farming",
        display_name: "Farming",
        icon_url: null,
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
    ],
    currencies: [
      {
        id: "MelvorBase:GP",
        display_name: "Gold",
        display_name_short: "GP",
        icon_url: null,
        display_priority: 0,
      },
    ],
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
    mastery_guild_ranks: [
      {
        id: "MelvorBase:MiningNovice",
        skill_id: "MelvorBase:Mining",
        display_name: "Novice",
        point_percent_required: 0.25,
      },
      {
        id: "MelvorBase:MiningMaster",
        skill_id: "MelvorBase:Mining",
        display_name: "Master",
        point_percent_required: 1.0,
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

function makeSeedCatalog(): SeedCatalogEntry[] {
  return [
    {
      item_id: "MelvorBase:PotatoSeed",
      display_name: "Potato Seed",
      icon: "",
      category_id: "MelvorBase:Allotments",
      category_name: "Allotments",
      farming_level: 1,
      crop_name: "Potato",
      seeds_per_plant: 1,
      bank_quantity: 0,
      shop_gp_per_seed: null,
    },
    {
      item_id: "MelvorBase:OnionSeed",
      display_name: "Onion Seed",
      icon: "",
      category_id: "MelvorBase:Allotments",
      category_name: "Allotments",
      farming_level: 5,
      crop_name: "Onion",
      seeds_per_plant: 1,
      bank_quantity: 100,
      shop_gp_per_seed: null,
    },
  ];
}

function makeRankingRow(id: string, name: string): SkillRankingRow {
  return {
    target: { SkillAction: { Mining: { recipe_id: id } } },
    target_id: id,
    display_name: name,
    skill_id: "MelvorBase:Mining",
    icon: "",
    requirement_status: "Unlocked",
    blocked_reason: null,
    true_net_gp_per_hr: 500,
    effective_target_xp_per_hr: 1000,
    total_combined_xp_per_hr: 1000,
    step_only_xp_per_hr: 1000,
    step_only_gp_per_hr: 500,
    kills_per_hr: 0,
    death_probability: 0,
    lethal_oneshot_warning: false,
    active_hours: 1,
    passive_wall_hours: 0,
    afk_stall_warning: false,
    is_endless: true,
    uses_bank_stock: false,
    drops: [],
    chain_steps: [],
    rank_score: 500,
  };
}

describe("Wave 6 Frontend View P2 Polish", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockListen.mockReset();
    listeners.clear();
    clearSimCache();
    resetSimScheduler();
  });

  it("Item 1: SeedFinderView Hero KPI displays 'Unavailable' when steps are empty due to unobtainable seeds, and 'Instant' when banked", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-seed-kpi", "Farmer", catalog);
    const seedList = makeSeedCatalog();

    const unavailableReport: SeedFinderReport = {
      total_hours: 0,
      naive_separate_hours: 0,
      hours_saved_by_bundling: 0,
      total_shop_gp_cost: 0,
      steps: [],
      seed_summaries: [
        {
          item_id: "MelvorBase:PotatoSeed",
          display_name: "Potato Seed",
          icon: "",
          requested_quantity: 50,
          bank_quantity: 0,
          needed_quantity: 50,
          expected_obtained: 0,
          best_single_source_name: null,
          best_single_source_rate_per_hr: 0,
          best_single_source_hours: null,
          unobtainable_reason: "No unlocked drop source",
        },
      ],
      alternative_sources: [],
    };

    const bankedInstantReport: SeedFinderReport = {
      total_hours: 0,
      naive_separate_hours: 0,
      hours_saved_by_bundling: 0,
      total_shop_gp_cost: 0,
      steps: [],
      seed_summaries: [
        {
          item_id: "MelvorBase:OnionSeed",
          display_name: "Onion Seed",
          icon: "",
          requested_quantity: 50,
          bank_quantity: 100,
          needed_quantity: 0,
          expected_obtained: 0,
          best_single_source_name: null,
          best_single_source_rate_per_hr: 0,
          best_single_source_hours: null,
          unobtainable_reason: null,
        },
      ],
      alternative_sources: [],
    };

    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "list_farming_seeds") return seedList;
      if (cmd === "plan_seed_finder") {
        const req = args?.req as SeedFinderRequest;
        if (req.targets.some((t) => t.item_id === "MelvorBase:PotatoSeed")) {
          return unavailableReport;
        }
        return bankedInstantReport;
      }
      return null;
    });

    render(
      <SeedFinderView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    const potatoCheckbox = await screen.findByRole("checkbox", { name: /Potato Seed/i });
    fireEvent.click(potatoCheckbox);

    const fastestLabel = await screen.findByText("Fastest Combined Time");
    const heroCard = fastestLabel.parentElement!;
    expect(within(heroCard).getByText("Unavailable")).toBeInTheDocument();
    expect(within(heroCard).queryByText("Instant")).not.toBeInTheDocument();

    // Switch to Onion Seed which is fully covered by bank stock -> "Instant"
    fireEvent.click(potatoCheckbox);
    const onionCheckbox = screen.getByRole("checkbox", { name: /Onion Seed/i });
    fireEvent.click(onionCheckbox);

    await waitFor(() => {
      const card = screen.getByText("Fastest Combined Time").parentElement!;
      expect(within(card).getByText("Instant")).toBeInTheDocument();
    });
  });

  it("Item 2: SeedFinderView quantity inputs support clearing/typing drafts freely, committing clamped values, and reverting invalid drafts on blur", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-seed-draft", "Farmer", catalog);
    const seedList = makeSeedCatalog();
    const solveRequests: SeedFinderRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "list_farming_seeds") return seedList;
      if (cmd === "plan_seed_finder") {
        const req = args?.req as SeedFinderRequest;
        solveRequests.push(req);
        return {
          total_hours: 1,
          naive_separate_hours: 1,
          hours_saved_by_bundling: 0,
          total_shop_gp_cost: 0,
          steps: [],
          seed_summaries: req.targets.map((t) => ({
            item_id: t.item_id,
            display_name: "Potato Seed",
            icon: "",
            requested_quantity: t.quantity,
            bank_quantity: 0,
            needed_quantity: t.quantity,
            expected_obtained: t.quantity,
            best_single_source_name: null,
            best_single_source_rate_per_hr: 0,
            best_single_source_hours: null,
            unobtainable_reason: null,
          })),
          alternative_sources: [],
        } satisfies SeedFinderReport;
      }
      return null;
    });

    render(
      <SeedFinderView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    const potatoCheckbox = await screen.findByRole("checkbox", { name: /Potato Seed/i });

    // 1. Target Qty (X) input: allow clearing to "" and typing "0", revert on blur
    const targetQtyInput = screen.getByLabelText(
      "Target quantity X for selected seeds",
    ) as HTMLInputElement;
    expect(targetQtyInput.value).toBe("50");

    fireEvent.change(targetQtyInput, { target: { value: "" } });
    expect(targetQtyInput.value).toBe("");

    fireEvent.blur(targetQtyInput);
    expect(targetQtyInput.value).toBe("50");

    fireEvent.change(targetQtyInput, { target: { value: "0" } });
    expect(targetQtyInput.value).toBe("0");

    fireEvent.blur(targetQtyInput);
    expect(targetQtyInput.value).toBe("50");

    // Clear and type new quantity "25", then verify over-max clamps on blur
    fireEvent.change(targetQtyInput, { target: { value: "" } });
    expect(targetQtyInput.value).toBe("");
    fireEvent.change(targetQtyInput, { target: { value: "25" } });
    expect(targetQtyInput.value).toBe("25");
    fireEvent.blur(targetQtyInput);
    expect(targetQtyInput.value).toBe("25");

    // Select Potato Seed -> inherits defaultQty = 25
    fireEvent.click(potatoCheckbox);
    const perSeedInput = screen.getByLabelText("Quantity for Potato Seed") as HTMLInputElement;
    expect(perSeedInput.value).toBe("25");

    // 2. Per-seed quantity input: allow clearing to "", revert invalid draft on blur
    fireEvent.change(perSeedInput, { target: { value: "" } });
    expect(perSeedInput.value).toBe("");
    fireEvent.blur(perSeedInput);
    expect(perSeedInput.value).toBe("25");

    fireEvent.change(perSeedInput, { target: { value: "0" } });
    expect(perSeedInput.value).toBe("0");
    fireEvent.blur(perSeedInput);
    expect(perSeedInput.value).toBe("25");

    // Clear, type "12", and verify solver receives 12
    fireEvent.change(perSeedInput, { target: { value: "" } });
    fireEvent.change(perSeedInput, { target: { value: "12" } });
    expect(perSeedInput.value).toBe("12");
    fireEvent.blur(perSeedInput);
    expect(perSeedInput.value).toBe("12");

    await waitFor(() => {
      expect(
        solveRequests.some((r) =>
          r.targets.some((t) => t.item_id === "MelvorBase:PotatoSeed" && t.quantity === 12),
        ),
      ).toBe(true);
    });

    // Over-max value commits clamped 1_000_000 and normalizes display on blur
    fireEvent.change(perSeedInput, { target: { value: "2500000" } });
    fireEvent.blur(perSeedInput);
    expect(perSeedInput.value).toBe("1000000");

    await waitFor(() => {
      expect(
        solveRequests.some((r) =>
          r.targets.some(
            (t) => t.item_id === "MelvorBase:PotatoSeed" && t.quantity === 1_000_000,
          ),
        ),
      ).toBe(true);
    });
  });

  it("Item 3: RankingsView adopting an attached background prewarm hit does not fire a spurious cancelSim('rankings')", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-rank-bg", "Ranker", catalog);

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") return { job_id: 1 };
      if (cmd === "cancel_sim") return { channel: "rankings", new_generation: 1 };
      return null;
    });

    const req: RankingRequest = {
      profile,
      skill_id: null,
      objective: "TrueNetGpPerHr",
      schedule_aware: false,
      preview_locked: false,
      use_bank_stock: true,
      optimize_owned_gear: true,
      include_craft_ups: true,
    };
    const cacheKey = buildRankingsCacheKey(req, catalog);
    const stopBg = beginBackgroundSim(cacheKey);

    const { unmount } = render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(mockListen).toHaveBeenCalledTimes(3));
    await act(async () => {
      await Promise.resolve();
    });

    // Attached to background prewarm — no foreground rankings job started
    expect(mockInvoke).not.toHaveBeenCalledWith("start_skill_rankings", expect.anything());

    // Background prewarm finishes and writes the result into simCache
    const row = makeRankingRow("MelvorBase:MineCopper", "Copper Ore");
    act(() => {
      setCachedRankings(cacheKey, profile.id, [row]);
      stopBg();
    });

    expect(await screen.findByTestId("ranking-row-MelvorBase:MineCopper")).toBeInTheDocument();
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "rankings" });

    unmount();
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "rankings" });
  });

  it("Item 3b: RankingsView still calls cancelSim('rankings') when unmounting with an active foreground rankings job", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-rank-fg", "RankerFG", catalog);

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") return { job_id: 42 };
      if (cmd === "cancel_sim") return { channel: "rankings", new_generation: 2 };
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

    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("start_skill_rankings", expect.anything()),
    );

    unmount();
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "rankings" });
  });

  it("Item 4: MasteryRushPanel renders a disabled 'All ranks unlocked' option when all ranks are unlocked and target_rank is null", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-mastery-max", "Maxed", catalog);

    const allUnlockedReport: MasteryRushReport = {
      skill_id: "MelvorBase:Mining",
      skill_name: "Mining",
      starting_skill_level: 99,
      total_points: 100,
      earned_points: 100,
      earned_percent: 1,
      completed_task_count: 10,
      total_task_count: 10,
      has_saved_task_progress: true,
      target_rank: null,
      all_ranks: [
        {
          id: "MelvorBase:MiningNovice",
          display_name: "Novice",
          point_percent_required: 0.25,
          required_points: 25,
          unlocked: true,
          reward_summaries: [],
        },
        {
          id: "MelvorBase:MiningMaster",
          display_name: "Master",
          point_percent_required: 1.0,
          required_points: 100,
          unlocked: true,
          reward_summaries: [],
        },
      ],
      points_needed: 0,
      can_reach_target: true,
      total_rush_hours: 0,
      rush_points_gained: 0,
      recommended_steps: [],
      all_tasks: [],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") return allUnlockedReport;
      return null;
    });

    render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId="MelvorBase:Mining"
        onOpenTargetInCalculator={vi.fn()}
      />,
    );

    const select = (await screen.findByLabelText("Target Mastery rank")) as HTMLSelectElement;
    expect(select).toBeDisabled();
    expect(select.value).toBe("");
    const options = Array.from(select.querySelectorAll("option"));
    expect(options).toHaveLength(1);
    expect(options[0].value).toBe("");
    expect(options[0].disabled).toBe(true);
    expect(options[0].textContent).toBe("All ranks unlocked");
  });

  it("Item 5: QuestsView does not render a nested <main> landmark inside App's <main id='main-content'>", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-quest-landmark", "Quester", catalog);

    const questReport: QuestProgressionReport = {
      total_quests: 1,
      completed_quests: 0,
      in_progress_quests: 0,
      available_quests: 1,
      next_recommended_quest_id: "MelvorBase:FirstQuest",
      quests: [
        {
          quest_id: "MelvorBase:FirstQuest",
          display_name: "First Quest",
          category_id: "MelvorBase:Act1",
          category_name: "Act 1",
          description: "A starter quest",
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
              description: "Mine copper",
              completed: false,
              is_current: true,
              estimated_hours: 0.5,
              objectives: [],
            },
          ],
          reward_items: [],
          reward_currencies: [],
          skill_prep_hours: 0,
          execution_hours: 0.5,
          total_estimated_hours: 0.5,
          timing_incomplete: false,
          ready_to_start: true,
          fast_path_tips: [],
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_quest_progression") return questReport;
      return null;
    });

    const { container } = render(
      <main id="main-content">
        <QuestsView
          catalog={catalog}
          profile={profile}
          onOpenTargetInCalculator={vi.fn()}
          onOpenCombatTarget={vi.fn()}
        />
      </main>,
    );

    await screen.findByRole("heading", { name: "First Quest" });
    const outerMain = container.querySelector("main#main-content");
    expect(outerMain).not.toBeNull();
    expect(outerMain!.querySelectorAll("main")).toHaveLength(0);
    expect(container.querySelectorAll("main")).toHaveLength(1);
  });
});
