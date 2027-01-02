import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AppSidebar } from "../components/AppSidebar";
import { AfkTimelineTab } from "../features/calculator/AfkTimelineTab";
import { SourceDropdown } from "../features/calculator/SourceDropdown";
import { UpgradeRoiWidget } from "../features/calculator/UpgradeRoiWidget";
import { syncGuideWithProfile } from "../lib/guideSync";
import type { GuideStrategy, PlanStep } from "../lib/planner";
import {
  buildRoiCacheKey,
  clearSimCache,
  setCachedUpgradeRoi,
} from "../lib/simCache";
import { resetSimScheduler } from "../lib/simScheduler";
import {
  createDefaultProfile,
  type AfkScheduleReport,
  type AlternativePreview,
  type CatalogIndexDto,
  type ChainRequest,
  type ChainTarget,
  type NodeReport,
  type UpgradeRoiReport,
} from "../lib/types";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

function createDeferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 2048,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "wave5-fe-core-calc",
      pck_entry_count: 100,
    },
    skills: [
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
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
    items: [
      {
        id: "MelvorBase:CopperOre",
        display_name: "Copper Ore",
        description: null,
        icon_url: null,
        sells_for: { currency_id: "MelvorBase:GP", quantity: 1 },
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
      {
        id: "MelvorBase:TinOre",
        display_name: "Tin Ore",
        description: null,
        icon_url: null,
        sells_for: { currency_id: "MelvorBase:GP", quantity: 1 },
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
      raw_items: 2,
      live_items: 2,
      stripped_items: [],
      reachability_iterations: 1,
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

function makePlanStep(overrides: Partial<PlanStep> = {}): PlanStep {
  return {
    activity_id: "act:prep",
    skill_id: "MelvorBase:Mining",
    label: "Mine Copper Ore",
    setup_key: "setup",
    start_hours: 0,
    finish_hours: 1,
    next_interaction_hours: 1,
    active_hours: 1,
    passive_hours: 0,
    wait_hours: 0,
    actions: 50,
    inputs: {},
    outputs: { "MelvorBase:CopperOre": 50 },
    currencies_spent: {},
    currencies_gained: {},
    bank_withdrawals: {},
    leftovers: {},
    xp_by_skill: {},
    complete: true,
    ...overrides,
  };
}

function makeRoiReport(upgradeId: string, displayName: string): UpgradeRoiReport {
  return {
    target_label: "Copper Ore",
    baseline_gp_per_hr: 1000,
    baseline_xp_per_hr: 2000,
    candidates_evaluated: 1,
    entries: [
      {
        upgrade_id: upgradeId,
        display_name: displayName,
        kind: "ShopPurchase",
        icon: "",
        cost_gp: 500,
        cost_label: "500 GP",
        affordable_now: true,
        baseline_gp_per_hr: 1000,
        upgraded_gp_per_hr: 1250,
        delta_gp_per_hr: 250,
        baseline_xp_per_hr: 2000,
        upgraded_xp_per_hr: 2400,
        delta_xp_per_hr: 400,
        payback_hours: 2,
      },
    ],
  };
}

function makeNodeReport(overrides: Partial<NodeReport> = {}): NodeReport {
  return {
    node_path: ["MelvorBase:CopperOre"],
    node_path_key: "MelvorBase:CopperOre",
    item_id: "MelvorBase:CopperOre",
    display_name: "Copper Ore",
    is_self_sustain_consumable: false,
    source_id: "gathering:MelvorBase:Mining:MelvorBase:CopperVein",
    source_kind: {
      Gathering: {
        skill_id: "MelvorBase:Mining",
        recipe_id: "MelvorBase:CopperVein",
      },
    },
    source_label: "Copper Vein",
    skill_id: "MelvorBase:Mining",
    selection_reason: "AutoOptimized",
    cycle_detected: false,
    qty_demanded: 100,
    qty_from_side_drops: 0,
    qty_from_bank: 0,
    qty_farmed: 100,
    qty_produced: 100,
    active_hours: 1,
    passive_wall_hours: 0,
    passive_slots_allocated: 0,
    actions_completed: 100,
    xp_by_skill: { "MelvorBase:Mining": 1000 },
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
    children: [],
    ...overrides,
  };
}

function makeAlternative(sourceId: string, label: string): AlternativePreview {
  return {
    source_id: sourceId,
    source_kind: {
      Gathering: {
        skill_id: "MelvorBase:Mining",
        recipe_id: sourceId,
      },
    },
    label,
    skill_id: "MelvorBase:Mining",
    requirement_status: "Unlocked",
    is_current_selection: true,
    cycle_detected: false,
    active_hours: 1,
    passive_wall_hours: 0,
    denominator_hours: 1,
    effective_target_xp_per_hr: 1200,
    total_combined_xp_per_hr: 1200,
    true_net_gp_per_hr: 800,
    death_probability: 0,
    delta: {
      delta_time_hours: 0,
      delta_active_hours: 0,
      delta_passive_hours: 0,
      delta_target_xp_per_hr: 0,
      delta_total_xp_per_hr: 0,
      delta_net_gp_per_hr: 0,
      delta_death_probability: 0,
      delta_death_pct: 0,
    },
  };
}

function makeAfkScheduleReport(): AfkScheduleReport {
  return {
    schedule: { SingleWindow: { hours: 8 } },
    offline_cap_hours: 24,
    cycle_hours: 8,
    total_active_hours: 8,
    total_idle_waste_hours: 0,
    idle_waste_fraction: 0,
    true_xp_per_day: 24000,
    true_total_xp_per_day: 24000,
    true_net_gp_per_day: 5000,
    xp_by_skill_per_day: { "MelvorBase:Mining": 24000 },
    passive_wall_hours_aligned: 0,
    max_death_probability: 0,
    p90_shortfall_warnings: [],
    idle_waste_saved_hours: 0,
    xp_per_day_gain: 0,
    net_gp_per_day_gain: 0,
    blocks: [],
  };
}

describe("Wave 5 Frontend Core & Calculator P1 fixes", () => {
  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("Bug 1: AppSidebar uses sticky h-[calc(100dvh-var(--foot))] instead of conflicting relative h-screen", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("sidebar-hero", "Sidebar Hero", catalog);

    render(
      <AppSidebar
        collapsed={false}
        onToggleCollapse={vi.fn()}
        activeTab="calculator"
        onSelectTab={vi.fn()}
        activeSkillId="MelvorBase:Mining"
        onSelectSkill={vi.fn()}
        catalog={catalog}
        profiles={[
          {
            id: profile.id,
            name: profile.name,
            schema_version: profile.schema_version,
            total_level: 10,
            is_demo: false,
            updated_at_epoch_ms: 1700000000000,
          },
        ]}
        activeProfile={profile}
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

    const aside = screen.getByLabelText("Skill directory and character sidebar");
    expect(aside).toHaveClass("sticky", "top-0", "flex", "h-[calc(100dvh-var(--foot))]");
    expect(aside).not.toHaveClass("relative");
    expect(aside).not.toHaveClass("h-screen");
  });

  it("Bug 2: syncGuideWithProfile does not mark checkpoint-free Prepare phases done while strategy.is_preview is true", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("preview-hero", "Preview Hero", catalog);
    profile.skills["MelvorBase:Mining"] = { level: 10, xp: 1154 };
    profile.owned_pool.bank_quantities["MelvorBase:CopperOre"] = 100;

    const makeStrategy = (isPreview: boolean): GuideStrategy => ({
      label: "Fastest",
      route: {
        label: "Fastest",
        hours: 2,
        setup_hours: 1,
        manual_switches: 0,
        next_interaction_hours: 1,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [makePlanStep({ outputs: { "MelvorBase:CopperOre": 50 } })],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 1,
        trials: 1,
        p10: 2,
        p90: 2,
        warnings: [],
        final_levels: { "MelvorBase:Mining": 20 },
      },
      macro_phases: [
        {
          id: "phase-prep",
          title: "Prepare Copper Ore",
          kind: "Prepare",
          summary: "Gather copper ore before smithing",
          start_hours: 0,
          finish_hours: 1,
          duration_hours: 1,
          active_step_start: 0,
          active_step_end: 1,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [],
          passive_directives: [],
        },
        {
          id: "phase-goal",
          title: "Train Mining to 20",
          kind: "GoalPush",
          summary: "Push Mining to target level",
          start_hours: 1,
          finish_hours: 2,
          duration_hours: 1,
          active_step_start: 1,
          active_step_end: 1,
          skills_advanced: { "MelvorBase:Mining": [10, 20] },
          target_checkpoints: { "MelvorBase:Mining": 20 },
          synergies: [],
          unlocks_gained: [],
          passive_directives: [],
        },
      ],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 2,
      active_hours: 2,
      passive_hours: 0,
      is_preview: isPreview,
    });

    const previewSync = syncGuideWithProfile(
      makeStrategy(true),
      { "MelvorBase:Mining": 20 },
      profile,
      null,
      {},
      catalog,
    );
    expect(previewSync.phaseStatus["phase-prep"]).toBe("active");
    expect(previewSync.completedPhases).toBe(0);

    const finalizedSync = syncGuideWithProfile(
      makeStrategy(false),
      { "MelvorBase:Mining": 20 },
      profile,
      null,
      {},
      catalog,
    );
    expect(finalizedSync.phaseStatus["phase-prep"]).toBe("done");
    expect(finalizedSync.completedPhases).toBe(1);
  });

  it("Bug 3a: concurrent UpgradeRoiWidget instances dedupe evaluate_upgrade_roi and ref-count cancel ownership", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("roi-dedupe", "ROI Hero", catalog);
    const target: ChainTarget = { Item: { item_id: "MelvorBase:CopperOre" } };

    const firstDeferred = createDeferred<UpgradeRoiReport>();
    const secondDeferred = createDeferred<UpgradeRoiReport>();
    let evalCalls = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "evaluate_upgrade_roi") {
        evalCalls += 1;
        return evalCalls === 1 ? firstDeferred.promise : secondDeferred.promise;
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: "upgrade_roi", new_generation: 1 });
      }
      return Promise.resolve(null);
    });

    const first = render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );
    const second = render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );

    await waitFor(() => {
      expect(evalCalls).toBe(1);
    });

    // Unmounting one subscriber while another is still attached must NOT cancel SimChannel::UpgradeRoi.
    first.unmount();
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "upgrade_roi" });

    // Resolving the shared in-flight promise hydrates the surviving instance.
    await act(async () => {
      firstDeferred.resolve(makeRoiReport("upgrade:axe", "Bronze Pickaxe Upgrade"));
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(screen.getByText("Bronze Pickaxe Upgrade")).toBeInTheDocument();
    });
    second.unmount();

    // When the sole subscriber unmounts while pending, cancel_sim("upgrade_roi") IS called.
    clearSimCache();
    mockInvoke.mockClear();
    const sole = render(
      <UpgradeRoiWidget
        catalog={catalog}
        profile={profile}
        target={target}
        objective="TrueNetGpPerHr"
      />,
    );
    await waitFor(() => {
      expect(evalCalls).toBe(2);
    });
    sole.unmount();
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "upgrade_roi" });
  });

  it("Bug 3b: UpgradeRoiWidget guards explicit forceRefresh against simCache overwrites and cancels", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("roi-refresh", "ROI Refresh Hero", catalog);
    const target: ChainTarget = { Item: { item_id: "MelvorBase:CopperOre" } };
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

    setCachedUpgradeRoi(
      cacheKey,
      profile.id,
      makeRoiReport("upgrade:initial", "Initial Cached Upgrade"),
    );

    const refreshDeferred = createDeferred<UpgradeRoiReport>();
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "evaluate_upgrade_roi") return refreshDeferred.promise;
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: "upgrade_roi", new_generation: 1 });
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

    expect(await screen.findByText("Initial Cached Upgrade")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Recalculate upgrade ROI" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("evaluate_upgrade_roi", expect.anything());
    });

    // External cache write for the same key must not overwrite or cancel the explicit refresh.
    await act(async () => {
      setCachedUpgradeRoi(
        cacheKey,
        profile.id,
        makeRoiReport("upgrade:stale", "Stale Background Overwrite"),
      );
      await Promise.resolve();
    });

    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "upgrade_roi" });
    expect(screen.queryByText("Stale Background Overwrite")).not.toBeInTheDocument();
    expect(screen.getByText("Initial Cached Upgrade")).toBeInTheDocument();

    // Resolving the explicit refresh displays the fresh result.
    await act(async () => {
      refreshDeferred.resolve(makeRoiReport("upgrade:fresh", "Fresh Explicit Upgrade"));
      await Promise.resolve();
    });

    expect(await screen.findByText("Fresh Explicit Upgrade")).toBeInTheDocument();
  });

  it("Bug 4: AfkTimelineTab suppresses auto runOptimize whenever chainRequest.mode is AfkSchedule", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("afk-suppress", "AFK Hero", catalog);
    const target: ChainTarget = { Item: { item_id: "MelvorBase:CopperOre" } };
    const afkReq: ChainRequest = {
      profile,
      target,
      mode: "AfkSchedule",
      denominator: "WallClockMax",
      objective: "TrueNetGpPerHr",
    };

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "optimize_afk_schedule") return Promise.resolve(makeAfkScheduleReport());
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: "afk_schedule", new_generation: 1 });
      }
      return Promise.resolve(null);
    });

    // Mount in AfkSchedule mode before parent starts (settleTimer window: isChainRunning=false, report=null).
    const { rerender } = render(
      <AfkTimelineTab
        chainRequest={afkReq}
        report={null}
        profile={profile}
        catalog={catalog}
        isChainRunning={false}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    await act(async () => {
      await Promise.resolve();
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("optimize_afk_schedule", expect.anything());

    // Parent starts then cancels (isChainRunning: true -> false, report stays null).
    rerender(
      <AfkTimelineTab
        chainRequest={afkReq}
        report={null}
        profile={profile}
        catalog={catalog}
        isChainRunning={true}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );
    rerender(
      <AfkTimelineTab
        chainRequest={afkReq}
        report={null}
        profile={profile}
        catalog={catalog}
        isChainRunning={false}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    // Updating chainRequest while still in AfkSchedule mode also must not auto-launch.
    rerender(
      <AfkTimelineTab
        chainRequest={{ ...afkReq, seed: 42 }}
        report={null}
        profile={profile}
        catalog={catalog}
        isChainRunning={false}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    await act(async () => {
      await Promise.resolve();
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("optimize_afk_schedule", expect.anything());

    // Manual Re-Optimize button remains functional when user explicitly requests it.
    fireEvent.click(screen.getAllByRole("button", { name: "Re-Optimize" })[0]);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("optimize_afk_schedule", expect.anything());
    });
  });

  it("Bug 5a: SourceDropdown tracks activeAlternativesOwner so closing one dropdown never cancels another dropdown's fetch", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("dd-owner", "Dropdown Owner Hero", catalog);
    const target: ChainTarget = { Item: { item_id: "MelvorBase:CopperOre" } };
    const chainRequest: ChainRequest = {
      profile,
      target,
      mode: "SteadyState",
      denominator: "WallClockMax",
      objective: "TrueNetGpPerHr",
    };

    const nodeA = makeNodeReport({
      node_path: ["MelvorBase:CopperOre"],
      node_path_key: "MelvorBase:CopperOre",
      item_id: "MelvorBase:CopperOre",
      display_name: "Copper Ore",
      source_label: "Copper Vein",
    });
    const nodeB = makeNodeReport({
      node_path: ["MelvorBase:TinOre"],
      node_path_key: "MelvorBase:TinOre",
      item_id: "MelvorBase:TinOre",
      display_name: "Tin Ore",
      source_id: "gathering:MelvorBase:Mining:MelvorBase:TinVein",
      source_label: "Tin Vein",
    });

    const deferredA = createDeferred<AlternativePreview[]>();
    const deferredB = createDeferred<AlternativePreview[]>();
    const deferredCloseOwned = createDeferred<AlternativePreview[]>();
    let callIdx = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "preview_alternatives") {
        callIdx += 1;
        if (callIdx === 1) return deferredA.promise;
        if (callIdx === 2) return deferredB.promise;
        return deferredCloseOwned.promise;
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: "alternatives", new_generation: 1 });
      }
      return Promise.resolve(null);
    });

    const viewA = render(
      <SourceDropdown
        node={nodeA}
        chainRequest={chainRequest}
        catalog={catalog}
        previewLocked={false}
        onSelectSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
      />,
    );
    const viewB = render(
      <SourceDropdown
        node={nodeB}
        chainRequest={chainRequest}
        catalog={catalog}
        previewLocked={false}
        onSelectSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
      />,
    );

    const triggerA = screen.getByRole("button", { name: /Copper Vein/i });
    const triggerB = screen.getByRole("button", { name: /Tin Vein/i });

    // Open A (becomes owner), then click B (takes ownership; click without pointerdown simulates concurrent open).
    fireEvent.click(triggerA);
    await waitFor(() => {
      expect(callIdx).toBe(1);
    });

    fireEvent.click(triggerB);
    await waitFor(() => {
      expect(callIdx).toBe(2);
    });

    // Closing or unmounting A while B owns SimChannel::Alternatives must NOT call cancel_sim.
    fireEvent.click(triggerA);
    viewA.unmount();
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "alternatives" });

    // B's fetch completes cleanly.
    await act(async () => {
      deferredB.resolve([makeAlternative("gathering:tin", "Tin Vein Alt")]);
      await Promise.resolve();
    });
    expect(await screen.findByText("Tin Vein Alt")).toBeInTheDocument();

    // Closing B when B DOES own an in-flight fetch cancels SimChannel::Alternatives.
    fireEvent.click(screen.getByRole("button", { name: "Refresh alternative previews" }));
    await waitFor(() => {
      expect(callIdx).toBe(3);
    });
    fireEvent.click(triggerB);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "alternatives" });

    viewB.unmount();
  });

  it("Bug 5b: SourceDropdown distinguishes cancelled/unloaded alternatives (null) from genuinely empty ([])", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("dd-cancel-empty", "Dropdown State Hero", catalog);
    const target: ChainTarget = { Item: { item_id: "MelvorBase:CopperOre" } };
    const chainRequest: ChainRequest = {
      profile,
      target,
      mode: "SteadyState",
      denominator: "WallClockMax",
      objective: "TrueNetGpPerHr",
    };
    const node = makeNodeReport();

    let callIdx = 0;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "preview_alternatives") {
        callIdx += 1;
        if (callIdx === 1) {
          return Promise.reject(new Error("Simulation cancelled"));
        }
        return Promise.resolve([]);
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: "alternatives", new_generation: 1 });
      }
      return Promise.resolve(null);
    });

    render(
      <SourceDropdown
        node={node}
        chainRequest={chainRequest}
        catalog={catalog}
        previewLocked={false}
        onSelectSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Copper Vein/i }));

    // Cancelled fetch leaves alternatives === null -> must NOT claim "No matching alternative sources found."
    expect(await screen.findByTestId("source-dropdown-cancelled")).toBeInTheDocument();
    expect(screen.queryByText("No matching alternative sources found.")).not.toBeInTheDocument();

    // Reloading and resolving with [] (genuinely empty) shows the empty state instead.
    fireEvent.click(screen.getByRole("button", { name: "Reload alternatives" }));
    expect(await screen.findByText("No matching alternative sources found.")).toBeInTheDocument();
    expect(screen.queryByTestId("source-dropdown-cancelled")).not.toBeInTheDocument();
  });
});
