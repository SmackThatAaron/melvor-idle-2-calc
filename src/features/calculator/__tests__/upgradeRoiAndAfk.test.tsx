import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  buildRoiCacheKey,
  clearSimCache,
  setCachedUpgradeRoi,
} from "../../../lib/simCache";
import {
  acquireForegroundSim,
  beginBackgroundSim,
  getActiveBackgroundSimKey,
  hasActiveForegroundSim,
  registerBackgroundPrewarmController,
  resetSimScheduler,
} from "../../../lib/simScheduler";
import type {
  AfkScheduleReport,
  CatalogIndexDto,
  ChainRequest,
  ChainTarget,
  PlayerProfile,
  UpgradeRoiReport,
  UpgradeRoiRequest,
} from "../../../lib/types";
import { createDefaultProfile } from "../../../lib/types";
import { AfkTimelineTab } from "../AfkTimelineTab";
import { UpgradeRoiWidget } from "../UpgradeRoiWidget";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 123,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "roiafk1",
      pck_entry_count: 100,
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
        id: "MelvorBase:Smithing",
        display_name: "Smithing",
        icon_url: "",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
    ],
    currencies: [],
    items: [
      {
        id: "MelvorBase:BronzeBar",
        display_name: "Bronze Bar",
        description: null,
        icon_url: "",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 25 },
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
      raw_items: 1,
      live_items: 1,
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

function makeRoiReport(upgradeId: string, displayName: string): UpgradeRoiReport {
  return {
    target_label: "Stag",
    baseline_gp_per_hr: 18_000,
    baseline_xp_per_hr: 12_000,
    candidates_evaluated: 10,
    entries: [
      {
        upgrade_id: upgradeId,
        display_name: displayName,
        icon: "",
        kind: "ShopPurchase",
        constellation_name: null,
        cost_label: "Shop · 10.0K GP",
        cost_gp: 10_000,
        affordable_now: true,
        baseline_gp_per_hr: 18_000,
        upgraded_gp_per_hr: 22_000,
        delta_gp_per_hr: 4_000,
        baseline_xp_per_hr: 12_000,
        upgraded_xp_per_hr: 14_000,
        delta_xp_per_hr: 2_000,
        payback_hours: 2.5,
      },
    ],
  };
}

function makeAfkReport(xpPerDay = 124_000): AfkScheduleReport {
  return {
    schedule: { Repeating: [8, 16] },
    offline_cap_hours: 24,
    cycle_hours: 24,
    blocks: [
      {
        block_index: 0,
        block_hours: 8,
        effective_cap_hours: 8,
        node_path_key: "root",
        activity_label: "Mine Copper Ore",
        item_id: "MelvorBase:BronzeBar",
        skill_id: "MelvorBase:Smithing",
        active_hours_used: 8,
        idle_waste_hours: 0,
        offline_cap_waste_hours: 0,
        items_produced: { "MelvorBase:BronzeBar": 400 },
        xp_by_skill: { "MelvorBase:Smithing": 40_000 },
        net_gp: 5_000,
        death_probability: 0,
        lethal_hit: false,
        is_input_bounded: false,
        stock_requirements: [],
        stall_reason: null,
        warnings: [],
      },
    ],
    total_active_hours: 24,
    total_idle_waste_hours: 0,
    idle_waste_fraction: 0,
    true_xp_per_day: xpPerDay,
    true_total_xp_per_day: xpPerDay + 26_000,
    true_net_gp_per_day: 25_000,
    xp_by_skill_per_day: { "MelvorBase:Smithing": xpPerDay },
    passive_wall_hours_aligned: 0,
    p90_shortfall_warnings: [],
    shop_orders: [],
    max_death_probability: 0,
    baseline_evaluation: null,
    idle_waste_saved_hours: 0,
    xp_per_day_gain: 0,
    net_gp_per_day_gain: 0,
  };
}

describe("UpgradeRoiWidget & AfkTimelineTab regressions", () => {
  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
  });

  it("UpgradeRoiWidget uses max_results=12 in non-compact mode to hit prewarmed ROI cache cleanly", async () => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero-a", "Hero A", catalog);
    const target: ChainTarget = { SkillAction: { Hunting: { animal_id: "MelvorBase:Stag" } } };

    // Populate cache using prewarmCache's exact max_results: 12 key
    const prewarmKey = buildRoiCacheKey(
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
    setCachedUpgradeRoi(prewarmKey, profile.id, makeRoiReport("shop:prewarm", "Prewarmed Axe"));

    const seenReqs: UpgradeRoiRequest[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args: { req: UpgradeRoiRequest }) => {
      if (cmd === "evaluate_upgrade_roi") {
        seenReqs.push(args.req);
        return makeRoiReport("shop:fresh", "Fresh Axe");
      }
      return null;
    });

    render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
        compact={false}
      />,
    );

    // Must immediately hit the prewarmed max_results=12 cache with ZERO IPC calls
    expect(await screen.findByTestId("roi-entry-shop:prewarm")).toBeInTheDocument();
    expect(screen.getByTestId("roi-cache-badge")).toBeInTheDocument();
    expect(seenReqs).toHaveLength(0);

    // Manual refresh must also send max_results=12 so subsequent compact/full views stay unified
    await user.click(screen.getByRole("button", { name: /Recalculate upgrade ROI/i }));
    await waitFor(() => expect(seenReqs).toHaveLength(1));
    expect(seenReqs[0].max_results).toBe(12);
    expect(await screen.findByTestId("roi-entry-shop:fresh")).toBeInTheDocument();
  });

  it("UpgradeRoiWidget recovers cleanly instead of sticking in loading when a background ROI prewarm is preempted with no cache entry", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero-a", "Hero A", catalog);
    const target: ChainTarget = { SkillAction: { Hunting: { animal_id: "MelvorBase:Stag" } } };
    const roiKey = buildRoiCacheKey(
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

    let roiCalls = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "evaluate_upgrade_roi") {
        roiCalls += 1;
        return makeRoiReport("shop:fallback", "Foreground Fallback Upgrade");
      }
      return null;
    });

    const releaseBg = beginBackgroundSim(roiKey);
    render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );

    expect(screen.getByText(/Running differential ROI simulation/i)).toBeInTheDocument();
    expect(roiCalls).toBe(0);

    // Simulate another view (e.g. CalculatorView) preempting prewarm without populating ROI cache
    act(() => {
      const releaseOther = acquireForegroundSim();
      releaseOther();
      releaseBg();
    });

    await waitFor(() => expect(roiCalls).toBe(1));
    expect(await screen.findByTestId("roi-entry-shop:fallback")).toBeInTheDocument();
    expect(screen.queryByText(/Running differential ROI simulation/i)).not.toBeInTheDocument();
    expect(hasActiveForegroundSim()).toBe(false);
  });

  it("UpgradeRoiWidget clears previous profile data immediately on null cache lookup when switching profiles", async () => {
    const catalog = makeCatalog();
    const profileA = createDefaultProfile("hero-a", "Hero A", catalog);
    const profileB: PlayerProfile = {
      ...createDefaultProfile("hero-b", "Hero B", catalog),
      owned_pool: {
        ...createDefaultProfile("hero-b", "Hero B", catalog).owned_pool,
        currencies: { "MelvorBase:GP": 999_999 },
      },
    };
    const target: ChainTarget = { SkillAction: { Hunting: { animal_id: "MelvorBase:Stag" } } };

    let resolveB: ((rep: UpgradeRoiReport) => void) | null = null;
    mockInvoke.mockImplementation((cmd: string, args: { req: UpgradeRoiRequest }) => {
      if (cmd === "evaluate_upgrade_roi") {
        if (args.req.profile.id === "hero-a") {
          return Promise.resolve(makeRoiReport("shop:alpha", "Alpha Profile Upgrade"));
        }
        return new Promise<UpgradeRoiReport>((resolve) => {
          resolveB = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profileA}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );

    expect(await screen.findByTestId("roi-entry-shop:alpha")).toBeInTheDocument();

    rerender(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profileB}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );

    // Profile A's upgrades MUST NOT be displayed for Profile B on null cache lookup
    expect(screen.queryByTestId("roi-entry-shop:alpha")).not.toBeInTheDocument();
    expect(screen.getByText(/Running differential ROI simulation/i)).toBeInTheDocument();

    await waitFor(() => expect(resolveB).not.toBeNull());
    await act(async () => {
      resolveB?.(makeRoiReport("shop:beta", "Beta Profile Upgrade"));
    });

    expect(await screen.findByTestId("roi-entry-shop:beta")).toBeInTheDocument();
    expect(screen.queryByTestId("roi-entry-shop:alpha")).not.toBeInTheDocument();
  });

  it("AfkTimelineTab acquires foreground sim priority while optimizing and releases on completion and unmount", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero-a", "Hero A", catalog);
    const req: ChainRequest = {
      profile,
      target: { Item: { item_id: "MelvorBase:BronzeBar" } },
      mode: "SteadyState",
    };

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

    try {
      const releaseBg = beginBackgroundSim("rk:bg:money");
      let resolveOptimize: ((rep: AfkScheduleReport) => void) | null = null;
      mockInvoke.mockImplementation((cmd: string) => {
        if (cmd === "optimize_afk_schedule") {
          return new Promise<AfkScheduleReport>((resolve) => {
            resolveOptimize = resolve;
          });
        }
        return Promise.resolve(null);
      });

      const view1 = render(
        <AfkTimelineTab
          chainRequest={req}
          report={null}
          profile={profile}
          catalog={catalog}
          onOpenAfkScheduleModal={vi.fn()}
        />,
      );

      await waitFor(() => expect(resolveOptimize).not.toBeNull());
      expect(pauseCount).toBe(1);
      expect(hasActiveForegroundSim()).toBe(true);
      expect(getActiveBackgroundSimKey()).toBeNull();

      await act(async () => {
        resolveOptimize?.(makeAfkReport(124_000));
      });

      expect(await screen.findByText(/124\.0K XP\/day/i)).toBeInTheDocument();
      expect(hasActiveForegroundSim()).toBe(false);
      await waitFor(() => expect(resumeCount).toBe(1));
      releaseBg();
      view1.unmount();

      // Unmount while optimize_afk_schedule is STILL pending -> releases foreground slot immediately & cancels backend
      clearSimCache();
      let secondPending = false;
      mockInvoke.mockImplementation((cmd: string) => {
        if (cmd === "optimize_afk_schedule") {
          secondPending = true;
          return new Promise<AfkScheduleReport>(() => {});
        }
        return Promise.resolve(null);
      });

      const view2 = render(
        <AfkTimelineTab
          chainRequest={{ ...req, mode: "MaxFromStock" }}
          report={null}
          profile={profile}
          catalog={catalog}
          onOpenAfkScheduleModal={vi.fn()}
        />,
      );

      await waitFor(() => expect(secondPending).toBe(true));
      expect(hasActiveForegroundSim()).toBe(true);

      view2.unmount();
      expect(hasActiveForegroundSim()).toBe(false);
      expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "afk_schedule" });
    } finally {
      unregister();
    }
  });

  it("AUD-UI-06: preserves planGear profile loadouts, chainRequest afk_schedule, and no_bank_consumables in optimize_afk_schedule", async () => {
    const catalog = makeCatalog();
    const baseProfile = createDefaultProfile("afk-gear", "AFK Gear Hero", catalog);
    baseProfile.afk_schedule = { Repeating: [8, 16] };

    const planGearProfile: PlayerProfile = {
      ...baseProfile,
      skill_loadouts: {
        ...baseProfile.skill_loadouts,
        "MelvorBase:Smithing": {
          equipment: {},
          toolbelt: { "MelvorBase:SmithingHammer": "MelvorBase:DragonHammer" },
          extra_consumables: {},
          prayers: {},
          rune_depletion_mode: "Deplete",
          prayer_depletion_mode: "Deplete",
          trapless_enabled: false,
        },
      },
    };
    const req: ChainRequest = {
      profile: planGearProfile,
      target: { Item: { item_id: "MelvorBase:BronzeBar" } },
      mode: "SteadyState",
      denominator: "WallClockMax",
      objective: "TrueNetGpPerHr",
      afk_schedule: { Repeating: [6, 18] },
      no_bank_consumables: true,
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "optimize_afk_schedule") return makeAfkReport(88_000);
      return null;
    });

    render(
      <AfkTimelineTab
        chainRequest={req}
        report={null}
        profile={baseProfile}
        catalog={catalog}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "optimize_afk_schedule",
        expect.objectContaining({
          req: expect.objectContaining({
            schedule: { Repeating: [6, 18] },
            chain_request: expect.objectContaining({
              profile: planGearProfile,
              afk_schedule: { Repeating: [6, 18] },
              fund_gp: true,
              use_bank_for_submaterials: false,
            }),
          }),
        }),
      );
    });
  });

  it("AUD-UI-09 & AUD-UI-19: UpgradeRoiWidget clears loadingRef before setCachedUpgradeRoi and cancels on preemption", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("roi-cancel", "ROI Cancel Hero", catalog);
    const targetA: ChainTarget = { Item: { item_id: "MelvorBase:BronzeBar" } };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "evaluate_upgrade_roi") {
        return {
          target_label: "Bronze Bar",
          baseline_gp_per_hr: 1000,
          baseline_xp_per_hr: 500,
          candidates_evaluated: 1,
          entries: [],
        } satisfies UpgradeRoiReport;
      }
      return null;
    });

    const view1 = render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={targetA}
        objective="TrueNetGpPerHr"
      />,
    );

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("evaluate_upgrade_roi", expect.anything());
    });
    // Wait a tick for completion & state update
    await waitFor(() => expect(hasActiveForegroundSim()).toBe(false));

    // Unmounting AFTER normal completion MUST NOT spuriously call cancel_sim("upgrade_roi")
    view1.unmount();
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "upgrade_roi" });

    // Now test preemption while loading: clear target to null -> MUST cancel_sim("upgrade_roi")
    clearSimCache();
    mockInvoke.mockReset();
    let started = false;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "evaluate_upgrade_roi") {
        started = true;
        return new Promise<UpgradeRoiReport>(() => {});
      }
      return Promise.resolve(null);
    });

    const view2 = render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={targetA}
        objective="TrueNetGpPerHr"
      />,
    );
    await waitFor(() => expect(started).toBe(true));
    expect(hasActiveForegroundSim()).toBe(true);

    view2.rerender(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={null}
        objective="TrueNetGpPerHr"
      />,
    );

    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "upgrade_roi" });
    expect(hasActiveForegroundSim()).toBe(false);
    view2.unmount();
  });
});
