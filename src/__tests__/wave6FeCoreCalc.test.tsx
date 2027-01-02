import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App";
import { GlobalHeader, type GlobalHeaderProps } from "../components/GlobalHeader";
import { ThievingMinSuccessFilterBar } from "../components/ThievingAdvisoryCard";
import { WhatsNewModal } from "../components/WhatsNewModal";
import { WidgetGrid } from "../components/WidgetGrid";
import { HistogramDrawer } from "../features/calculator/HistogramDrawer";
import { TargetPicker } from "../features/calculator/TargetPicker";
import { TrainingMethods } from "../features/calculator/TrainingMethods";
import { getSourceIconUrl } from "../lib/gameIcons";
import { clearSimCache } from "../lib/simCache";
import { resetSimScheduler } from "../lib/simScheduler";
import {
  createDefaultProfile,
  type CalcMode,
  type CatalogIndexDto,
  type ChainSimulationReport,
  type ChainTarget,
  type DistributionSummary,
  type NodeReport,
  type ObjectiveMetric,
  type PlayerProfile,
  type ProfileSummary,
  type ProgressionMode,
  type SkillRankingRow,
  type SyncStatusDto,
} from "../lib/types";

const mockInvoke = vi.fn();
const mockListen = vi.fn();

const capturedHeaderProps: {
  current: GlobalHeaderProps | null;
} = { current: null };

const capturedUpdateCenterProps: {
  busy: boolean | null;
} = { busy: null };

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("../components/GlobalHeader", async () => {
  const actual = await vi.importActual<typeof import("../components/GlobalHeader")>(
    "../components/GlobalHeader",
  );
  return {
    ...actual,
    GlobalHeader: (props: GlobalHeaderProps) => {
      capturedHeaderProps.current = props;
      return actual.GlobalHeader(props);
    },
  };
});

vi.mock("../components/UpdateCenter", () => ({
  UpdateCenter: (props: { busy?: boolean }) => {
    capturedUpdateCenterProps.busy = Boolean(props.busy);
    return <div data-testid="update-center-probe" data-busy={String(Boolean(props.busy))} />;
  },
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
  const miningTarget: ChainTarget = {
    SkillAction: {
      Mining: { recipe_id: "MelvorBase:CopperVein" },
    },
  };
  const woodcuttingTarget: ChainTarget = {
    SkillAction: {
      Woodcutting: { recipe_id: "MelvorBase:OakTree" },
    },
  };
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 2048,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "wave6-fe-core-calc",
      pck_entry_count: 100,
    },
    skills: [
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: "https://cdn.example/mining.png",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        icon_url: "https://cdn.example/woodcutting.png",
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
    recipes: [
      {
        id: "MelvorBase:CopperVein",
        display_name: "Copper Vein",
        skill_id: "MelvorBase:Mining",
        kind: "gathering",
        category: null,
        icon_url: null,
        target: miningTarget,
        product_item_ids: ["MelvorBase:CopperOre"],
        ingredient_item_ids: [],
        base_experience: 10,
        base_interval: 3,
        requirements: [],
      },
      {
        id: "MelvorBase:OakTree",
        display_name: "Oak Tree",
        skill_id: "MelvorBase:Woodcutting",
        kind: "gathering",
        category: null,
        icon_url: null,
        target: woodcuttingTarget,
        product_item_ids: [],
        ingredient_item_ids: [],
        base_experience: 15,
        base_interval: 3,
        requirements: [],
      },
    ],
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
    icon_urls: {
      "res://Assets/Icons/Quests.png": "https://cdn.example/quests.png",
    },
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

function makeSyncStatus(catalog: CatalogIndexDto): SyncStatusDto {
  return {
    synced: true,
    patch_updated: false,
    install: null,
    fingerprint: catalog.fingerprint,
    cache_dir: "/tmp/cache",
    icons_cached: 1,
    item_count: 1,
    skill_count: 2,
    enemy_count: 0,
    dungeon_count: 0,
    unmodeled_schema_warnings: [],
    tier1_stats: catalog.tier1_stats,
    synced_at_epoch_ms: 1700000000000,
    message: "Synced.",
  };
}

function makeProfileSummary(profile: PlayerProfile): ProfileSummary {
  return {
    id: profile.id,
    name: profile.name,
    schema_version: profile.schema_version,
    total_level: 20,
    is_demo: false,
    updated_at_epoch_ms: 1700000000000,
  };
}

function makeDist(overrides: Partial<DistributionSummary> = {}): DistributionSummary {
  return {
    sample_count: 100,
    mean: 2.0,
    min: 1.0,
    p10: 1.2,
    p50: 2.0,
    p90: 2.8,
    max: 3.0,
    histogram: [
      { min: 1.0, max: 2.0, count: 60, fraction: 0.6 },
      { min: 2.0, max: 3.0, count: 40, fraction: 0.4 },
    ],
    ...overrides,
  };
}

function makeReport(timeDist: DistributionSummary): ChainSimulationReport {
  const root: NodeReport = {
    node_path: ["MelvorBase:CopperOre"],
    node_path_key: "MelvorBase:CopperOre",
    item_id: "MelvorBase:CopperOre",
    display_name: "Copper Ore",
    is_self_sustain_consumable: false,
    source_id: "gathering:MelvorBase:Mining:MelvorBase:CopperVein",
    source_kind: {
      Gathering: { skill_id: "MelvorBase:Mining", recipe_id: "MelvorBase:CopperVein" },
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
  };

  return {
    stage: 1,
    trials_completed: 100,
    target: { Item: { item_id: "MelvorBase:CopperOre" } },
    mode: "SteadyState",
    denominator: "WallClockMax",
    objective: "TrueNetGpPerHr",
    target_skill_id: "MelvorBase:Mining",
    any_cycle_detected: false,
    output_quantity: 100,
    active_hours: 2,
    passive_wall_hours: 0,
    denominator_hours: 2,
    output_gp: 1000,
    byproduct_gp: 0,
    direct_gp: 0,
    banked_gp: 0,
    gp_non_self_farmed_consumables: 0,
    raw_farmed_inputs_gp: 0,
    opportunity_cost_margin_total: 0,
    true_net_gp_per_hr: 500,
    effective_target_xp_per_hr: 500,
    total_combined_xp_per_hr: 500,
    xp_by_skill: { "MelvorBase:Mining": 1000 },
    xp_per_hr_by_skill: { "MelvorBase:Mining": 500 },
    step_only_xp_per_hr: 500,
    step_only_gp_per_hr: 500,
    opportunity_cost_margin_per_hr: 0,
    net_surplus_byproducts: {},
    side_drops_credited: {},
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    death_probability: 0,
    lethal_oneshot_warning: false,
    time_hours_dist: timeDist,
    net_gp_per_hr_dist: makeDist(),
    target_xp_per_hr_dist: makeDist(),
    total_xp_per_hr_dist: makeDist(),
    food_per_hr_dist: makeDist({ min: 0, max: 0, histogram: [] }),
    root,
    displaced_farming_plots: [],
    displaced_ranching_lands: [],
    afk_schedule_report: null,
    warnings: [],
  };
}

function makeRankingRow(
  id: string,
  displayName: string,
  xpPerHr: number,
  gpPerHr: number,
  overrides: Partial<SkillRankingRow> = {},
): SkillRankingRow {
  return {
    target: {
      SkillAction: { Mining: { recipe_id: id } },
    },
    target_id: id,
    display_name: displayName,
    skill_id: "MelvorBase:Mining",
    icon: "",
    requirement_status: "Unlocked",
    effective_target_xp_per_hr: xpPerHr,
    total_combined_xp_per_hr: xpPerHr,
    true_net_gp_per_hr: gpPerHr,
    step_only_xp_per_hr: xpPerHr,
    step_only_gp_per_hr: gpPerHr,
    active_hours: 1,
    passive_wall_hours: 0,
    death_probability: 0,
    lethal_oneshot_warning: false,
    afk_stall_warning: false,
    rank_score: xpPerHr,
    ...overrides,
  };
}

describe("Wave 6 Frontend Core & Calculator P2 fixes", () => {
  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockListen.mockResolvedValue(() => {});
    capturedHeaderProps.current = null;
    capturedUpdateCenterProps.busy = null;
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("P2 #1: App keeps savingProfile=true and UpdateCenter busy=true across overlapping handleSaveProfile calls until the last IPC write settles", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("save-counter", "Counter Hero", catalog);
    const save1 = createDeferred<ProfileSummary>();
    const save2 = createDeferred<ProfileSummary>();
    let saveCalls = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") return Promise.resolve([makeProfileSummary(profile)]);
      if (cmd === "load_profile") return Promise.resolve(profile);
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "save_profile") {
        saveCalls += 1;
        return saveCalls === 1 ? save1.promise : save2.promise;
      }
      if (cmd === "prewarm_skill_rankings") return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(<App />);
    await waitFor(() => {
      expect(capturedHeaderProps.current?.activeProfile.id).toBe("save-counter");
      expect(screen.getByTestId("update-center-probe")).toHaveAttribute("data-busy", "false");
    });

    let p1!: Promise<void>;
    let p2!: Promise<void>;
    act(() => {
      p1 = capturedHeaderProps.current!.onSaveProfile();
      p2 = capturedHeaderProps.current!.onSaveProfile();
    });

    await waitFor(() => {
      expect(saveCalls).toBe(1);
      expect(capturedHeaderProps.current?.savingProfile).toBe(true);
      expect(screen.getByTestId("update-center-probe")).toHaveAttribute("data-busy", "true");
    });

    // Completing the first save dispatches the queued second save and must NOT clear savingProfile yet.
    await act(async () => {
      save1.resolve(makeProfileSummary(profile));
      await p1;
    });

    await waitFor(() => {
      expect(saveCalls).toBe(2);
    });
    expect(capturedHeaderProps.current?.savingProfile).toBe(true);
    expect(screen.getByTestId("update-center-probe")).toHaveAttribute("data-busy", "true");

    // Completing the second save clears savingProfile and unblocks UpdateCenter.
    await act(async () => {
      save2.resolve(makeProfileSummary(profile));
      await p2;
    });

    await waitFor(() => {
      expect(capturedHeaderProps.current?.savingProfile).toBe(false);
      expect(screen.getByTestId("update-center-probe")).toHaveAttribute("data-busy", "false");
    });
  });

  it("P2 #2a: handleDeleteProfile on a non-active profile refreshes profiles without bumping profileLoadSeqRef or replacing activeProfile", async () => {
    const catalog = makeCatalog();
    const profileA = createDefaultProfile("prof-a", "Profile A", catalog);
    const profileB = createDefaultProfile("prof-b", "Profile B", catalog);
    const profileC = createDefaultProfile("prof-c", "Profile C", catalog);
    let currentList = [
      makeProfileSummary(profileA),
      makeProfileSummary(profileB),
      makeProfileSummary(profileC),
    ];
    const loadC = createDeferred<PlayerProfile>();

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") return Promise.resolve([...currentList]);
      if (cmd === "load_profile") {
        if (args?.profile_id === "prof-a") return Promise.resolve(profileA);
        if (args?.profile_id === "prof-c") return loadC.promise;
        return Promise.resolve(profileB);
      }
      if (cmd === "delete_profile") {
        currentList = currentList.filter((p) => p.id !== args?.profile_id);
        return Promise.resolve(null);
      }
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "prewarm_skill_rankings") return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(<App />);
    await waitFor(() => {
      expect(capturedHeaderProps.current?.activeProfile.id).toBe("prof-a");
      expect(capturedHeaderProps.current?.profiles.map((p) => p.id)).toEqual([
        "prof-a",
        "prof-b",
        "prof-c",
      ]);
    });

    // Start loading prof-c, then delete non-active prof-b while prof-c load is pending.
    act(() => {
      capturedHeaderProps.current!.onSelectProfile("prof-c");
    });

    await act(async () => {
      await capturedHeaderProps.current!.onDeleteProfile("prof-b");
    });

    // prof-b is removed from profiles, activeProfile was NOT replaced by handleDeleteProfile.
    expect(capturedHeaderProps.current?.profiles.map((p) => p.id)).toEqual(["prof-a", "prof-c"]);
    expect(capturedHeaderProps.current?.activeProfile.id).toBe("prof-a");

    // Because deleting non-active prof-b did NOT bump profileLoadSeqRef, in-flight load of prof-c still commits!
    await act(async () => {
      loadC.resolve(profileC);
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(capturedHeaderProps.current?.activeProfile.id).toBe("prof-c");
    });
  });

  it("P2 #2b: handleDeleteProfile on active profile still refreshes profiles list when superseded mid-delete", async () => {
    const catalog = makeCatalog();
    const profileA = createDefaultProfile("prof-a", "Profile A", catalog);
    const profileB = createDefaultProfile("prof-b", "Profile B", catalog);
    let currentList = [makeProfileSummary(profileA), makeProfileSummary(profileB)];
    const deleteA = createDeferred<null>();
    const loadCalls: string[] = [];

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") return Promise.resolve([...currentList]);
      if (cmd === "load_profile") {
        const id = String(args?.profile_id ?? "");
        loadCalls.push(id);
        return Promise.resolve(id === "prof-b" ? profileB : profileA);
      }
      if (cmd === "delete_profile") {
        return deleteA.promise.then(() => {
          currentList = currentList.filter((p) => p.id !== args?.profile_id);
          return null;
        });
      }
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "prewarm_skill_rankings") return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(<App />);
    await waitFor(() => {
      expect(capturedHeaderProps.current?.activeProfile.id).toBe("prof-a");
    });

    let deletePromise!: Promise<void>;
    act(() => {
      deletePromise = capturedHeaderProps.current!.onDeleteProfile("prof-a");
    });

    // Switch to prof-b while delete_profile("prof-a") is in flight -> bumps profileLoadSeqRef.
    act(() => {
      capturedHeaderProps.current!.onSelectProfile("prof-b");
    });
    await waitFor(() => {
      expect(capturedHeaderProps.current?.activeProfile.id).toBe("prof-b");
    });

    const loadCallsBeforeDeleteFinish = loadCalls.length;
    await act(async () => {
      deleteA.resolve(null);
      await deletePromise;
    });

    // Deleted prof-a MUST disappear from the switcher, without triggering an extra load_profile or overwriting prof-b.
    await waitFor(() => {
      expect(capturedHeaderProps.current?.profiles.map((p) => p.id)).toEqual(["prof-b"]);
    });
    expect(capturedHeaderProps.current?.activeProfile.id).toBe("prof-b");
    expect(loadCalls.length).toBe(loadCallsBeforeDeleteFinish);
  });

  it("P2 #3: GlobalHeader restores focus to Settings trigger button when Settings popover is dismissed via Escape", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hdr-focus", "Focus Hero", catalog);

    render(
      <GlobalHeader
        layout="topbar"
        activeTab="calculator"
        onSelectTab={vi.fn()}
        profiles={[makeProfileSummary(profile)]}
        activeProfile={profile}
        isProfileDirty={false}
        savingProfile={false}
        onSelectProfile={vi.fn()}
        onSaveProfile={vi.fn().mockResolvedValue(undefined)}
        onOpenCreateClone={vi.fn()}
        onDeleteProfile={vi.fn().mockResolvedValue(undefined)}
        onOpenSaveImport={vi.fn()}
        syncStatus={makeSyncStatus(catalog)}
        syncing={false}
        onSyncSteam={vi.fn().mockResolvedValue(undefined)}
        catalog={catalog}
        denominator="WallClockMax"
        onChangeDenominator={vi.fn()}
        previewLocked={false}
        onTogglePreviewLocked={vi.fn()}
        trialDepth={2000}
        onChangeTrialDepth={vi.fn()}
        onCancelSim={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
        onChangeTimeWeather={vi.fn()}
      />,
    );

    const trigger = screen.getByRole("button", { name: "Simulation Settings" });
    fireEvent.click(trigger);

    const closeBtn = screen.getByRole("button", { name: "Close settings" });
    closeBtn.focus();
    expect(document.activeElement).toBe(closeBtn);

    fireEvent.keyDown(document, { key: "Escape" });

    expect(screen.queryByRole("dialog", { name: "Simulation Settings" })).not.toBeInTheDocument();
    expect(document.activeElement).toBe(trigger);
  });

  it("P2 #4: getSourceIconUrl handles QuestReward by returning the quests UI icon", () => {
    const catalog = makeCatalog();
    expect(
      getSourceIconUrl(
        catalog,
        { QuestReward: { quest_id: "MelvorBase:IntroQuest" } },
        "MelvorBase:Mining",
      ),
    ).toBe("https://cdn.example/quests.png");
  });

  it("P2 #5: TargetPicker resets/derives modeSkillId across SteadyState and target switches instead of re-applying stale SkillA", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("tp-mode", "Picker Hero", catalog);
    const miningTarget = catalog.recipes[0].target;
    const woodcuttingTarget = catalog.recipes[1].target;
    const seenModes: CalcMode[] = [];

    function Harness() {
      const [target, setTarget] = useState<ChainTarget | null>(miningTarget);
      const [mode, setMode] = useState<CalcMode>({
        TargetLevel: { skill_id: "MelvorBase:Mining", target_level: 60 },
      });
      const [progressionMode, setProgressionMode] = useState<ProgressionMode>("Dynamic");
      const [objective, setObjective] = useState<ObjectiveMetric>("TrueNetGpPerHr");

      return (
        <>
          <button type="button" onClick={() => setTarget(woodcuttingTarget)}>
            Switch to Woodcutting Target
          </button>
          <TargetPicker
            catalog={catalog}
            profile={profile}
            previewLocked={false}
            selectedTarget={target}
            onSelectTarget={setTarget}
            mode={mode}
            onChangeMode={(next) => {
              seenModes.push(next);
              setMode(next);
            }}
            progressionMode={progressionMode}
            onChangeProgressionMode={setProgressionMode}
            objective={objective}
            onChangeObjective={setObjective}
            onRunNow={vi.fn()}
            isRunning={false}
          />
        </>
      );
    }

    render(<Harness />);

    // Initially TargetLevel(Mining)
    expect(screen.getByLabelText("Target skill")).toHaveValue("MelvorBase:Mining");

    // Switch to Steady-State -> switch target to Woodcutting -> switch back to Target Level
    fireEvent.click(screen.getByRole("button", { name: "Steady-State" }));
    fireEvent.click(screen.getByRole("button", { name: "Switch to Woodcutting Target" }));
    fireEvent.click(screen.getByRole("button", { name: "Target Level" }));

    expect(seenModes.at(-1)).toEqual({
      TargetLevel: { skill_id: null, target_level: 60 },
    });
    expect(screen.getByLabelText("Target skill")).toHaveValue("");

    // Also verify Steady-State -> Target +XP does not resurrect stale Mining skill_id
    fireEvent.click(screen.getByRole("button", { name: "Steady-State" }));
    fireEvent.click(screen.getByRole("button", { name: "Target +XP" }));

    expect(seenModes.at(-1)).toEqual({
      TargetXp: { skill_id: null, xp_gain: 50000 },
    });
    expect(screen.getByLabelText("Target skill")).toHaveValue("");
  });

  it("P2 #6: HistogramDrawer skips non-finite bin.fraction values so SVG rects never get NaN/Infinity y or height", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hist-nan", "Hist Hero", catalog);
    const report = makeReport(
      makeDist({
        histogram: [
          { min: 1.0, max: 1.5, count: 50, fraction: 0.5 },
          { min: 1.5, max: 2.0, count: 10, fraction: Number.NaN },
          { min: 2.0, max: 2.5, count: 10, fraction: Number.POSITIVE_INFINITY },
          { min: 2.5, max: 3.0, count: 10, fraction: Number.NEGATIVE_INFINITY },
          { min: 3.0, max: 3.5, count: 50, fraction: 0.5 },
        ],
      }),
    );

    const { container } = render(
      <HistogramDrawer
        open={true}
        report={report}
        profile={profile}
        catalog={catalog}
        onClose={vi.fn()}
      />,
    );

    const rects = Array.from(container.querySelectorAll("svg rect"));
    expect(rects).toHaveLength(2);
    for (const rect of rects) {
      const y = Number(rect.getAttribute("y"));
      const height = Number(rect.getAttribute("height"));
      expect(Number.isFinite(y)).toBe(true);
      expect(Number.isFinite(height)).toBe(true);
      expect(height).toBeGreaterThan(0);
    }
  });

  it("P2 #7: TrainingMethods ignores blocked and non-finite rows when computing maxXp and maxGold bar denominators", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("train-max", "Train Hero", catalog);
    const rows: SkillRankingRow[] = [
      makeRankingRow("MelvorBase:BestRow", "Best Valid Vein", 1000, 500),
      makeRankingRow("MelvorBase:HalfRow", "Half Valid Vein", 500, -250),
      makeRankingRow("MelvorBase:BlockedRow", "Blocked Huge Vein", 999999, 999999, {
        blocked_reason: "Missing pickaxe",
      }),
      makeRankingRow("MelvorBase:InfRow", "Non-Finite Vein", Number.POSITIVE_INFINITY, Number.NaN),
    ];

    const { container } = render(
      <TrainingMethods
        skillId="MelvorBase:Mining"
        sort={{ key: "xp", descending: true }}
        onSort={vi.fn()}
        catalog={catalog}
        profile={profile}
        rows={rows}
        bank={false}
        onChangeBank={vi.fn()}
        showLocked={true}
        onShowLocked={vi.fn()}
        level={60}
        onLevel={vi.fn()}
        onPlan={vi.fn()}
        onMastery={vi.fn()}
        pending={false}
        error={null}
        cancelled={false}
        onRefresh={vi.fn()}
        onCancel={vi.fn()}
        search=""
        onSearch={vi.fn()}
      />,
    );

    const bestRow = screen.getByRole("button", { name: "Open Best Valid Vein" }).closest("tr")!;
    const halfRow = screen.getByRole("button", { name: "Open Half Valid Vein" }).closest("tr")!;

    const bestBars = Array.from(bestRow.querySelectorAll<HTMLElement>(".training-rate i"));
    const halfBars = Array.from(halfRow.querySelectorAll<HTMLElement>(".training-rate i"));

    expect(bestBars).toHaveLength(2);
    expect(bestBars[0].style.width).toBe("100%");
    expect(bestBars[1].style.width).toBe("100%");

    expect(halfBars).toHaveLength(2);
    expect(halfBars[0].style.width).toBe("50%");
    expect(halfBars[1].style.width).toBe("50%");

    // Ensure no bar anywhere rendered NaN% width.
    for (const bar of Array.from(container.querySelectorAll<HTMLElement>(".training-rate i"))) {
      expect(bar.style.width).not.toContain("NaN");
    }
  });

  it("UI/a11y P2 #1: WhatsNewModal backdrop pointerdown -> pointerup -> click fires onClose exactly once", () => {
    const onClose = vi.fn();
    render(
      <WhatsNewModal
        open={true}
        fromVersion="0.1.8"
        toVersion="0.1.9"
        entries={[
          {
            version: "0.1.9",
            title: "Wave 6 Release",
            date: "2027-01-02",
            highlights: ["Single-close backdrop dismiss"],
          },
        ]}
        onClose={onClose}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: "Release Patch Notes" }) as HTMLDialogElement;
    vi.spyOn(dialog, "getBoundingClientRect").mockReturnValue({
      left: 100,
      top: 100,
      right: 500,
      bottom: 500,
      width: 400,
      height: 400,
      x: 100,
      y: 100,
      toJSON: () => ({}),
    });

    // Simulate full browser backdrop click sequence (WebKitGTK fallback closes on pointerup, then click fires).
    // Use MouseEvent for pointerdown/pointerup so clientX/clientY are populated in jsdom.
    fireEvent(dialog, new MouseEvent("pointerdown", { bubbles: true, clientX: 10, clientY: 10 }));
    fireEvent(dialog, new MouseEvent("pointerup", { bubbles: true, clientX: 10, clientY: 10 }));
    fireEvent.click(dialog, { clientX: 10, clientY: 10 });

    expect(dialog.open).toBe(false);
    expect(onClose).toHaveBeenCalledTimes(1);

    // A subsequent synthetic click on the already-closed dialog must not re-fire onClose.
    fireEvent.click(dialog);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("UI/a11y P2 #2: WidgetGrid resize separators preserve keyboard focus visibility and emit valid aria-valuenow/aria-valuetext", () => {
    render(
      <WidgetGrid
        layout={{
          preset: "custom",
          widgets: [
            { id: "methods", span: 7 },
            { id: "chain", span: 5, heightPx: 420 },
          ],
        }}
        editMode={false}
        onChangeLayout={vi.fn()}
        onDoneEdit={vi.fn()}
        renderWidget={(id) => <div data-testid={`widget-${id}`}>{id}</div>}
      />,
    );

    const widthHandle = screen.getByRole("separator", { name: "Resize Skill Methods Table width" });
    const autoHeightHandle = screen.getByRole("separator", {
      name: "Resize Skill Methods Table height",
    });
    const fixedHeightHandle = screen.getByRole("separator", {
      name: "Resize Supply Chain height",
    });

    for (const handle of [widthHandle, autoHeightHandle, fixedHeightHandle]) {
      expect(handle.className).not.toContain("focus-visible:outline-none");
      expect(handle.className).toContain("group/handle");
      const innerBar = handle.querySelector("span");
      expect(innerBar).not.toBeNull();
      expect(innerBar!.className).toContain("group-focus-visible/handle:opacity-100");
      expect(innerBar!.className).toContain("group-focus-visible/handle:bg-[var(--mi2-gold)]");
    }

    // Auto height must omit out-of-range aria-valuenow (0 < 220) and announce "Auto".
    expect(autoHeightHandle).not.toHaveAttribute("aria-valuenow");
    expect(autoHeightHandle).toHaveAttribute("aria-valuetext", "Auto");

    // Explicit height must expose matching numeric aria-valuenow and px aria-valuetext.
    expect(fixedHeightHandle).toHaveAttribute("aria-valuenow", "420");
    expect(fixedHeightHandle).toHaveAttribute("aria-valuetext", "420px");
  });

  it("UI/a11y P2 #3: ThievingMinSuccessFilterBar exposes role=group, aria-pressed on presets, and focus-within ring on custom input wrapper", () => {
    render(<ThievingMinSuccessFilterBar value={0.85} onChange={vi.fn()} />);

    const group = screen.getByRole("group", { name: "Minimum Thieving Success Chance Filter" });
    expect(group).toBeInTheDocument();

    expect(screen.getByRole("button", { name: "85%" })).toHaveAttribute("aria-pressed", "true");
    for (const label of ["Any", "50%", "75%", "95%", "100%"]) {
      expect(screen.getByRole("button", { name: label })).toHaveAttribute("aria-pressed", "false");
    }

    const input = screen.getByLabelText("Custom minimum Thieving success percent");
    const wrapper = input.parentElement;
    expect(wrapper).not.toBeNull();
    expect(wrapper!.className).toContain("focus-within:outline");
    expect(wrapper!.className).toContain("focus-within:outline-2");
    expect(wrapper!.className).toContain("focus-within:outline-offset-2");
    expect(wrapper!.className).toContain("focus-within:outline-[var(--mi2-gold)]");
  });
});
