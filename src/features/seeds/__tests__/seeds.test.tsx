import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { clearSimCache } from "../../../lib/simCache";
import { hasActiveForegroundSim, resetSimScheduler } from "../../../lib/simScheduler";
import type {
  CatalogIndexDto,
  PlayerProfile,
  SeedCatalogEntry,
  SeedFinderReport,
} from "../../../lib/types";
import { createDefaultProfile } from "../../../lib/types";
import { SeedFinderView } from "../SeedFinderView";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

const MOCK_SEEDS: SeedCatalogEntry[] = [
  {
    item_id: "MelvorBase:PotatoSeed",
    display_name: "Potato Seed",
    icon: "",
    category_id: "MelvorBase:Allotments",
    category_name: "Allotments",
    farming_level: 1,
    crop_name: "Potato",
    seeds_per_plant: 3,
    bank_quantity: 10,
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
    seeds_per_plant: 3,
    bank_quantity: 0,
    shop_gp_per_seed: null,
  },
  {
    item_id: "MelvorBase:OakTreeSeed",
    display_name: "Oak Tree Seed",
    icon: "",
    category_id: "MelvorBase:Trees",
    category_name: "Trees",
    farming_level: 10,
    crop_name: "Oak Logs",
    seeds_per_plant: 1,
    bank_quantity: 0,
    shop_gp_per_seed: null,
  },
];

const MOCK_REPORT: SeedFinderReport = {
  total_hours: 1.5,
  naive_separate_hours: 3.5,
  hours_saved_by_bundling: 2.0,
  total_shop_gp_cost: 0,
  steps: [
    {
      activity_id: "thiev:MelvorBase:MarketSeedStall",
      activity_name: "Market Seed Stall",
      skill_id: "MelvorBase:Thieving",
      skill_name: "Thieving",
      icon: "",
      target: { SkillAction: { Thieving: { recipe_id: "MelvorBase:MarketSeedStall" } } },
      combat_target: null,
      hours: 1.0,
      is_shop_purchase: false,
      shop_gp_cost: 0,
      shop_purchases_count: 0,
      is_unlocked: true,
      lock_reason: null,
      safety_warning: null,
      thieving_advisory: null,
      yields: [
        {
          item_id: "MelvorBase:PotatoSeed",
          display_name: "Potato Seed",
          icon: "",
          rate_per_hr: 100,
          expected_quantity: 100,
          via_container: null,
        },
        {
          item_id: "MelvorBase:OnionSeed",
          display_name: "Onion Seed",
          icon: "",
          rate_per_hr: 100,
          expected_quantity: 100,
          via_container: null,
        },
      ],
    },
    {
      activity_id: "wc:MelvorBase:OakTree",
      activity_name: "Oak Tree",
      skill_id: "MelvorBase:Woodcutting",
      skill_name: "Woodcutting",
      icon: "",
      target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:OakTree" } } },
      combat_target: null,
      hours: 0.5,
      is_shop_purchase: false,
      shop_gp_cost: 0,
      shop_purchases_count: 0,
      is_unlocked: true,
      lock_reason: null,
      safety_warning: null,
      thieving_advisory: null,
      yields: [
        {
          item_id: "MelvorBase:OakTreeSeed",
          display_name: "Oak Tree Seed",
          icon: "",
          rate_per_hr: 200,
          expected_quantity: 100,
          via_container: "Bird Nest",
        },
      ],
    },
  ],
  seed_summaries: [
    {
      item_id: "MelvorBase:PotatoSeed",
      display_name: "Potato Seed",
      icon: "",
      requested_quantity: 100,
      bank_quantity: 10,
      needed_quantity: 90,
      expected_obtained: 100,
      best_single_source_name: "Market Seed Stall",
      best_single_source_rate_per_hr: 100,
      best_single_source_hours: 0.9,
      unobtainable_reason: null,
    },
    {
      item_id: "MelvorBase:OnionSeed",
      display_name: "Onion Seed",
      icon: "",
      requested_quantity: 100,
      bank_quantity: 0,
      needed_quantity: 100,
      expected_obtained: 100,
      best_single_source_name: "Market Seed Stall",
      best_single_source_rate_per_hr: 100,
      best_single_source_hours: 1.0,
      unobtainable_reason: null,
    },
    {
      item_id: "MelvorBase:OakTreeSeed",
      display_name: "Oak Tree Seed",
      icon: "",
      requested_quantity: 100,
      bank_quantity: 0,
      needed_quantity: 100,
      expected_obtained: 100,
      best_single_source_name: "Oak Tree",
      best_single_source_rate_per_hr: 200,
      best_single_source_hours: 0.5,
      unobtainable_reason: null,
    },
  ],
  alternative_sources: [],
};

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 123,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "seedtest1",
      pck_entry_count: 100,
    },
    skills: [
      {
        id: "MelvorBase:Farming",
        display_name: "Farming",
        icon_url: "",
        category: "Passive",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Thieving",
        display_name: "Thieving",
        icon_url: "",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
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

function makeProfile(): PlayerProfile {
  const p = createDefaultProfile("seed-profile", "Seed Tester");
  p.skills["MelvorBase:Farming"] = { level: 50, xp: 101333 };
  return p;
}

describe("SeedFinderView", () => {
  beforeEach(() => {
    clearSimCache();
    mockInvoke.mockReset();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_farming_seeds") return MOCK_SEEDS;
      if (cmd === "plan_seed_finder") return MOCK_REPORT;
      return null;
    });
  });

  it("supports multi-choice seed selection, shared X quantity, bundled LP schedule display, and cache reuse", async () => {
    const user = userEvent.setup();
    const onOpenTarget = vi.fn();
    const onOpenCombat = vi.fn();
    const catalog = makeCatalog();
    const profile = makeProfile();

    const { unmount } = render(
      <SeedFinderView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={onOpenTarget}
        onOpenCombatTarget={onOpenCombat}
      />,
    );

    // Wait for plantable seeds to load
    await waitFor(() => {
      expect(screen.getByText("Potato Seed")).toBeInTheDocument();
      expect(screen.getByText("Onion Seed")).toBeInTheDocument();
      expect(screen.getByText("Oak Tree Seed")).toBeInTheDocument();
    });

    // Multi-choice select all 3 seeds + apply X = 100
    await user.click(screen.getByRole("checkbox", { name: /Potato Seed/i }));
    await user.click(screen.getByRole("checkbox", { name: /Onion Seed/i }));
    await user.click(screen.getByRole("checkbox", { name: /Oak Tree Seed/i }));
    await user.click(screen.getByRole("button", { name: "100" }));

    // Verify plan_seed_finder was called with all 3 selected seeds at quantity 100
    await waitFor(() => {
      const planCalls = mockInvoke.mock.calls.filter(([cmd]) => cmd === "plan_seed_finder");
      expect(planCalls.length).toBeGreaterThanOrEqual(1);
      const lastReq = planCalls[planCalls.length - 1][1].req;
      expect(lastReq.targets).toEqual([
        { item_id: "MelvorBase:OakTreeSeed", quantity: 100 },
        { item_id: "MelvorBase:OnionSeed", quantity: 100 },
        { item_id: "MelvorBase:PotatoSeed", quantity: 100 },
      ]);
      expect(lastReq.use_bank_stock).toBe(true);
    });

    // Verify combined schedule KPIs, container badge ("via Bird Nest"), and bundling time saved render
    await waitFor(() => {
      expect(screen.getByText("1h 30m")).toBeInTheDocument();
      expect(screen.getByText("-2h")).toBeInTheDocument();
      expect(screen.getByText("via Bird Nest")).toBeInTheDocument();
      expect(screen.getAllByText("Market Seed Stall").length).toBeGreaterThan(0);
    });

    // Click "Calculator" jump button on the first optimal step
    const calcBtns = screen.getAllByRole("button", { name: /Calculator/i });
    await user.click(calcBtns[0]);
    expect(onOpenTarget).toHaveBeenCalledWith({
      SkillAction: { Thieving: { recipe_id: "MelvorBase:MarketSeedStall" } },
    });

    // Remount and select the exact same 3 seeds at 100 -> must hit cache without calling plan_seed_finder again!
    const planCountBeforeRemount = mockInvoke.mock.calls.filter(
      ([cmd]) => cmd === "plan_seed_finder",
    ).length;

    unmount();
    render(
      <SeedFinderView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={onOpenTarget}
        onOpenCombatTarget={onOpenCombat}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Potato Seed")).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "100" }));
    await user.click(screen.getByRole("checkbox", { name: /Potato Seed/i }));
    await user.click(screen.getByRole("checkbox", { name: /Onion Seed/i }));
    await user.click(screen.getByRole("checkbox", { name: /Oak Tree Seed/i }));

    await waitFor(() => {
      expect(screen.getByText("1h 30m")).toBeInTheDocument();
      expect(screen.getByText("via Bird Nest")).toBeInTheDocument();
    });

    const planCountAfterRemount = mockInvoke.mock.calls.filter(
      ([cmd]) => cmd === "plan_seed_finder",
    ).length;
    expect(planCountAfterRemount).toBe(planCountBeforeRemount);
  });

  it("clears previous profile seed plan immediately on null cache lookup and ignores late previous-profile solves", async () => {
    resetSimScheduler();
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profileA = makeProfile();
    const profileB: PlayerProfile = {
      ...createDefaultProfile("seed-profile-b", "Seed Tester B"),
      skills: {
        ...createDefaultProfile("seed-profile-b", "Seed Tester B").skills,
        "MelvorBase:Farming": { level: 12, xp: 1584 },
      },
    };

    let resolveB: ((rep: SeedFinderReport) => void) | null = null;
    mockInvoke.mockImplementation((cmd: string, args: { req?: { profile?: PlayerProfile } }) => {
      if (cmd === "list_farming_seeds") return Promise.resolve(MOCK_SEEDS);
      if (cmd === "plan_seed_finder") {
        if (args?.req?.profile?.id === profileA.id) {
          return Promise.resolve(MOCK_REPORT);
        }
        return new Promise<SeedFinderReport>((resolve) => {
          resolveB = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <SeedFinderView
        catalog={catalog}
        profile={profileA}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    await waitFor(() => expect(screen.getByText("Potato Seed")).toBeInTheDocument());
    await user.click(screen.getByRole("checkbox", { name: /Potato Seed/i }));

    await waitFor(() => {
      expect(screen.getByText("1h 30m")).toBeInTheDocument();
      expect(screen.getAllByText("Market Seed Stall").length).toBeGreaterThan(0);
    });

    // Switch to Profile B with no cached SeedFinder result -> Profile A's data MUST vanish immediately!
    rerender(
      <SeedFinderView
        catalog={catalog}
        profile={profileB}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    expect(screen.queryByText("1h 30m")).not.toBeInTheDocument();
    expect(screen.queryByText("Market Seed Stall")).not.toBeInTheDocument();

    await waitFor(() => expect(resolveB).not.toBeNull());
    expect(hasActiveForegroundSim()).toBe(true);

    const reportB: SeedFinderReport = {
      ...MOCK_REPORT,
      total_hours: 4.0,
      steps: [
        {
          ...MOCK_REPORT.steps[0],
          activity_id: "thiev:MelvorBase:FarmerBob",
          activity_name: "Farmer Bob",
        },
      ],
      seed_summaries: [
        {
          ...MOCK_REPORT.seed_summaries[0],
          best_single_source_name: "Farmer Bob",
        },
      ],
    };
    await act(async () => {
      resolveB?.(reportB);
    });

    await waitFor(() => {
      expect(screen.getByText("4h")).toBeInTheDocument();
      expect(screen.getAllByText("Farmer Bob").length).toBeGreaterThan(0);
    });
    expect(screen.queryByText("Market Seed Stall")).not.toBeInTheDocument();
    expect(hasActiveForegroundSim()).toBe(false);
  });

  it("discards a late in-flight solve from profile A after switching to profile B during debounce", async () => {
    resetSimScheduler();
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profileA = makeProfile();
    const profileB = createDefaultProfile("seed-profile-b2", "Seed Tester B2");

    let resolveA: ((rep: SeedFinderReport) => void) | null = null;
    mockInvoke.mockImplementation((cmd: string, args: { req?: { profile?: PlayerProfile } }) => {
      if (cmd === "list_farming_seeds") return Promise.resolve(MOCK_SEEDS);
      if (cmd === "plan_seed_finder") {
        if (args?.req?.profile?.id === profileA.id) {
          return new Promise<SeedFinderReport>((resolve) => {
            resolveA = resolve;
          });
        }
        return new Promise<SeedFinderReport>(() => {});
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <SeedFinderView
        catalog={catalog}
        profile={profileA}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    await waitFor(() => expect(screen.getByText("Potato Seed")).toBeInTheDocument());
    await user.click(screen.getByRole("checkbox", { name: /Potato Seed/i }));
    await waitFor(() => expect(resolveA).not.toBeNull());
    expect(hasActiveForegroundSim()).toBe(true);

    // Switch to Profile B before Profile A finishes
    rerender(
      <SeedFinderView
        catalog={catalog}
        profile={profileB}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );
    expect(hasActiveForegroundSim()).toBe(false);

    // Resolve Profile A's stale request -> MUST NOT render for Profile B!
    await act(async () => {
      resolveA?.(MOCK_REPORT);
    });
    expect(screen.queryByText("Market Seed Stall")).not.toBeInTheDocument();
    expect(screen.queryByText("1h 30m")).not.toBeInTheDocument();
  });

  it("AUD-UI-19 & AUD-UI-20: cancels in-flight solve on clear and ignores Space/Enter inside quantity input", async () => {
    resetSimScheduler();
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profile = makeProfile();

    let solvingStarted = false;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_farming_seeds") return Promise.resolve(MOCK_SEEDS);
      if (cmd === "plan_seed_finder") {
        solvingStarted = true;
        return new Promise<SeedFinderReport>(() => {});
      }
      return Promise.resolve(null);
    });

    render(
      <SeedFinderView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    await waitFor(() => expect(screen.getByText("Potato Seed")).toBeInTheDocument());
    const potatoCheckbox = screen.getByRole("checkbox", { name: /Potato Seed/i });
    await user.click(potatoCheckbox);

    // Pressing Enter or Space inside the quantity input MUST NOT uncheck Potato Seed!
    const qtyInput = await screen.findByLabelText("Quantity for Potato Seed");
    qtyInput.focus();
    await user.keyboard("{Enter} ");
    expect(potatoCheckbox).toHaveAttribute("aria-checked", "true");

    // Wait for debounced solve to begin, then deselect -> MUST call cancel_sim("seed_finder")
    await waitFor(() => expect(solvingStarted).toBe(true));
    await user.click(potatoCheckbox);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "seed_finder" });
    expect(hasActiveForegroundSim()).toBe(false);
  });
});
