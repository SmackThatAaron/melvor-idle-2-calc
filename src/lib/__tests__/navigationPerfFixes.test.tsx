import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import { GlobalHeader } from "../../components/GlobalHeader";
import { SkillMethodsWidget } from "../../features/calculator/SkillMethodsWidget";
import { TRAINING_PAGE_SIZE, TrainingMethods } from "../../features/calculator/TrainingMethods";
import { RankingsView } from "../../features/rankings/RankingsView";
import { getCatalogLookup } from "../catalogLookup";
import { formatNumber } from "../format";
import {
  buildPlannerCacheKey,
  buildPlannerCacheKeyPair,
  buildRankingsCacheKey,
  clearSimCache,
  getCachedRankings,
  initSimCachePersistence,
  setCachedRankings,
} from "../simCache";
import {
  resetSimProgressStore,
  setGlobalPrewarmStatus,
  setGlobalSimProgress,
  useGlobalPrewarmStatus,
} from "../simProgressStore";
import {
  createDefaultProfile,
  type CatalogIndexDto,
  type SkillRankingRow,
} from "../types";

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

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      melvor_base_md5: "perf-test-md5",
      exe_size_bytes: 1000,
      exe_mtime_epoch_ms: 1000,
    },
    skills: [
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        category: "Gathering",
        is_combat: false,
        icon_url: null,
      },
    ],
    items: [
      {
        id: "MelvorBase:OakLog",
        display_name: "Oak Log",
        icon_url: null,
        bank_tags: [],
        sells_for: { currency_id: "MelvorBase:GP", quantity: 10 },
        is_consumable: false,
        is_food: false,
        equipment_slots: [],
      } as unknown as CatalogIndexDto["items"][number],
    ],
    recipes: [
      {
        id: "MelvorBase:OakTree",
        skill_id: "MelvorBase:Woodcutting",
        kind: "woodcutting",
        display_name: "Oak Tree",
        category: null,
        target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:OakTree" } } },
        product_item_ids: ["MelvorBase:OakLog"],
        ingredient_item_ids: [],
        ingredients: [],
        requirements: [],
        base_experience: 15,
        base_interval_ms: 3000,
        icon_url: null,
      } as unknown as CatalogIndexDto["recipes"][number],
    ],
    enemies: [],
    dungeons: [],
    slayer_masters: [],
    combat_areas: [],
    currencies: [],
    ranching_animals: [],
    hunting_animals: [],
    agility_courses: [],
    astrology_constellations: [],
    mastery_guild_ranks: [],
    quests: [],
    icon_urls: {},
    artisan_reward_modes: [],
    unmodeled_schema_warnings: [],
    planner_output_only: [],
    statistic_inputs: null,
  } as unknown as CatalogIndexDto;
}

function makeRankingRow(i: number): SkillRankingRow {
  return {
    skill_id: "MelvorBase:Woodcutting",
    target_id: `MelvorBase:Tree${i}`,
    display_name: `Tree Method ${String(i).padStart(3, "0")}`,
    target: { SkillAction: { Woodcutting: { recipe_id: `MelvorBase:Tree${i}` } } },
    icon: "",
    requirement_status: "Unlocked",
    true_net_gp_per_hr: 1000 + i,
    step_only_gp_per_hr: 1000 + i,
    effective_target_xp_per_hr: 500 + i,
    step_only_xp_per_hr: 500 + i,
    total_combined_xp_per_hr: 500 + i,
    death_probability: 0,
    lethal_oneshot_warning: false,
    afk_stall_warning: false,
    is_endless: true,
    uses_bank_stock: false,
    active_hours: 1,
  } as unknown as SkillRankingRow;
}

describe("navigation performance fixes", () => {
  let storage: Map<string, string>;

  beforeEach(() => {
    vi.clearAllMocks();
    resetSimProgressStore();
    storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => storage.set(k, v),
      removeItem: (k: string) => storage.delete(k),
    });
    mockListen.mockResolvedValue(() => {});
    mockInvoke.mockResolvedValue({ job_id: 1 });
  });

  afterEach(() => {
    clearSimCache();
    resetSimProgressStore();
    vi.unstubAllGlobals();
  });

  it("caches Intl.NumberFormat instances while preserving exact output", () => {
    const spy = vi.spyOn(Intl, "NumberFormat");
    expect(formatNumber(1234567, 0)).toBe("1,234,567");
    expect(formatNumber(9876.54, 0)).toBe("9,877");
    expect(formatNumber(-0, 2)).toBe("0.00");
    expect(formatNumber(12.3, 2)).toBe("12.30");
    expect(formatNumber(Number.NaN, 0)).toBe("—");
    expect(formatNumber(Number.POSITIVE_INFINITY, 1)).toBe("—");
    expect(spy).toHaveBeenCalledTimes(2);
    spy.mockRestore();
  });

  it("builds cached catalog lookup maps and invalidates when array counts mutate", () => {
    const catalog = makeCatalog();
    const first = getCatalogLookup(catalog);
    const second = getCatalogLookup(catalog);
    expect(second).toBe(first);
    expect(first.itemsById.get("MelvorBase:OakLog")?.display_name).toBe("Oak Log");
    expect(first.recipesById.get("MelvorBase:OakTree")?.display_name).toBe("Oak Tree");

    catalog.items.push({
      id: "MelvorBase:WillowLog",
      display_name: "Willow Log",
      icon_url: null,
      bank_tags: [],
      sells_for: null,
      is_consumable: false,
      is_food: false,
      equipment_slots: [],
    } as unknown as CatalogIndexDto["items"][number]);
    const refreshed = getCatalogLookup(catalog);
    expect(refreshed).not.toBe(first);
    expect(refreshed.itemsById.get("MelvorBase:WillowLog")?.display_name).toBe("Willow Log");

    catalog.combat_areas.push({
      id: "MelvorBase:Forest",
      display_name: "Forest",
    } as unknown as CatalogIndexDto["combat_areas"][number]);
    const afterAreaPush = getCatalogLookup(catalog);
    expect(afterAreaPush).not.toBe(refreshed);
    expect(afterAreaPush.combatAreasById.get("MelvorBase:Forest")?.display_name).toBe("Forest");

    catalog.dungeons = [
      {
        id: "MelvorBase:Crypt",
        display_name: "Crypt",
      } as unknown as CatalogIndexDto["dungeons"][number],
    ];
    const afterDungeonReplace = getCatalogLookup(catalog);
    expect(afterDungeonReplace).not.toBe(afterAreaPush);
    expect(afterDungeonReplace.dungeonsById.get("MelvorBase:Crypt")?.display_name).toBe("Crypt");
  });

  it("computes identical planner cache key pairs and serializes buckets incrementally", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("perf-p", "Perf Profile", catalog);
    const settings = {
      goal: { Level: { skill_id: "MelvorBase:Woodcutting", level: 20 } },
      max_upgrades: 2,
      setup_hours: 4,
      excluded_skills: [],
    };
    const pair = buildPlannerCacheKeyPair(settings, profile, catalog);
    expect(pair.quickKey).toBe(buildPlannerCacheKey({ ...settings, profile, deep: false }, catalog));
    expect(pair.deepKey).toBe(buildPlannerCacheKey({ ...settings, profile, deep: true }, catalog));

    const k1 = buildRankingsCacheKey({ profile, use_bank_stock: true }, catalog);
    const p2 = createDefaultProfile("perf-p2", "Perf Profile 2", catalog);
    const k2 = buildRankingsCacheKey({ profile: p2, use_bank_stock: true }, catalog);

    setCachedRankings(k1, profile.id, [makeRankingRow(1)]);
    setCachedRankings(k2, p2.id, [makeRankingRow(2)]);
    const raw = storage.get("mi2.simCache.v53.rankings");
    expect(raw).toBeTruthy();
    const parsed = JSON.parse(raw!) as Array<{ key: string }>;
    expect(parsed.map((e) => e.key)).toEqual([k1, k2]);

    // Replace existing slot and ensure serialized JSON reflects new payload.
    setCachedRankings(k1, profile.id, [makeRankingRow(99)]);
    const replaced = JSON.parse(storage.get("mi2.simCache.v53.rankings")!) as Array<{
      key: string;
      value: SkillRankingRow[];
    }>;
    expect(replaced.find((e) => e.key === k1)?.value[0].target_id).toBe("MelvorBase:Tree99");
    expect(getCachedRankings(k2)?.value[0].target_id).toBe("MelvorBase:Tree2");
  });

  it("isolates live progress updates in simProgressStore without re-rendering sibling views", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("iso-p", "Iso Profile", catalog);
    let siblingRenders = 0;

    function SiblingView() {
      siblingRenders += 1;
      return <div data-testid="sibling-view">Stable</div>;
    }
    function ProgressProbe() {
      const status = useGlobalPrewarmStatus();
      return <div data-testid="probe">{status?.overallPercent ?? "idle"}</div>;
    }

    render(
      <div>
        <GlobalHeader
          activeTab="rankings"
          onSelectTab={() => {}}
          profiles={[]}
          activeProfile={profile}
          isProfileDirty={false}
          savingProfile={false}
          onSelectProfile={() => {}}
          onSaveProfile={async () => {}}
          onOpenCreateClone={() => {}}
          onDeleteProfile={async () => {}}
          onOpenSaveImport={() => {}}
          syncStatus={null}
          syncing={false}
          onSyncSteam={async () => {}}
          catalog={catalog}
          denominator="WallClockMax"
          onChangeDenominator={() => {}}
          previewLocked={false}
          onTogglePreviewLocked={() => {}}
          trialDepth={10000}
          onChangeTrialDepth={() => {}}
          onCancelSim={() => {}}
          onOpenAfkSchedule={() => {}}
          onChangeTimeWeather={() => {}}
          layout="topbar"
        />
        <ProgressProbe />
        <SiblingView />
      </div>,
    );

    const rendersAfterMount = siblingRenders;
    act(() => {
      setGlobalPrewarmStatus({
        running: true,
        completedSteps: 1,
        totalSteps: 4,
        currentLabel: "Money Guide",
        overallPercent: 42,
        stepDone: 10,
        stepTotal: 25,
        currentItemName: "Oak",
        etaSeconds: 5,
      });
      setGlobalSimProgress({
        channel: "rankings",
        jobId: 1,
        trialsCompleted: 5,
        trialsTotal: 10,
        fraction: 0.5,
        label: "Rankings",
      });
    });

    expect(screen.getByTestId("probe")).toHaveTextContent("42");
    expect(screen.getByTestId("prewarm-status-pill")).toHaveTextContent("42%");
    expect(screen.getByText(/Rankings 50%/i)).toBeInTheDocument();
    expect(siblingRenders).toBe(rendersAfterMount);
  });

  it("progressively windows RankingsView rows at 60 initially and resets on filter change", async () => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profile = createDefaultProfile("win-p", "Window Profile", catalog);
    const rows = Array.from({ length: 200 }, (_, i) => makeRankingRow(i + 1));

    await initSimCachePersistence();
    const key = buildRankingsCacheKey(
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
    setCachedRankings(key, profile.id, rows);

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={() => {}}
        onOpenAfkSchedule={() => {}}
      />,
    );

    const table = await screen.findByRole("table");
    const countDataRows = () =>
      within(table)
        .getAllByRole("row")
        .filter((r) => r.hasAttribute("data-target-name")).length;

    await waitFor(() => expect(countDataRows()).toBe(60));
    const loadMoreCell = () =>
      within(table)
        .getByRole("button", { name: /Load 100 more/i })
        .closest("td");
    expect(loadMoreCell()?.colSpan).toBe(4);
    await user.click(screen.getByRole("button", { name: /Show step, combat and AFK rates/i }));
    expect(loadMoreCell()?.colSpan).toBe(7);

    await user.click(screen.getByRole("button", { name: /Load 100 more/i }));
    expect(countDataRows()).toBe(160);
    await user.click(screen.getByRole("button", { name: /Show all \(200\)/i }));
    expect(countDataRows()).toBe(200);

    // Changing filter resets windowing back to 60.
    const search = screen.getByPlaceholderText(/Search/i);
    await user.type(search, "Tree");
    expect(countDataRows()).toBe(60);
  }, 15_000);

  it("progressively windows TrainingMethods rows, isolates footer row, and resets on search change", async () => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profile = createDefaultProfile("train-p", "Training Profile", catalog);
    const rows = Array.from({ length: 150 }, (_, i) => makeRankingRow(i + 1));

    const props = {
      skillId: "MelvorBase:Woodcutting",
      sort: { key: "xp" as const, descending: true },
      onSort: () => {},
      catalog,
      profile,
      rows,
      bank: true,
      onChangeBank: () => {},
      showLocked: false,
      onShowLocked: () => {},
      level: 20,
      onLevel: () => {},
      onPlan: () => {},
      onMastery: () => {},
      pending: false,
      cancelled: false,
      error: null,
      onRefresh: () => {},
      onCancel: () => {},
      search: "",
      onSearch: () => {},
    };

    const { rerender } = render(<TrainingMethods {...props} />);
    const table = screen.getByRole("table");
    const countDataRows = () =>
      within(table)
        .getAllByRole("row")
        .filter((r) => r.querySelector('th[scope="row"]')).length;

    expect(countDataRows()).toBe(TRAINING_PAGE_SIZE);
    const showAllBtn = within(table).getByRole("button", { name: /Show all \(150\)/i });
    const footerRow = showAllBtn.closest("tr");
    const footerCell = showAllBtn.closest("td");
    expect(footerRow).toHaveClass("training-load-more");
    expect(footerCell?.colSpan).toBe(6);

    await user.click(showAllBtn);
    expect(countDataRows()).toBe(150);

    rerender(<TrainingMethods {...props} search="Tree" />);
    expect(countDataRows()).toBe(TRAINING_PAGE_SIZE);
  });

  it("keeps wheel scrolling passive at rest and only binds non-passive wheel while Ctrl/Meta is held", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_profiles") return [];
      if (cmd === "discover_local_saves") return [];
      if (cmd === "get_sync_status") {
        return {
          synced: false,
          install: null,
          catalog_summary: null,
          last_error: null,
          unmodeled_schema_warnings: [],
        };
      }
      return null;
    });
    mockListen.mockResolvedValue(() => {});

    const addSpy = vi.spyOn(window, "addEventListener");
    const removeSpy = vi.spyOn(window, "removeEventListener");

    const { unmount } = render(<App />);

    // No wheel listener should be registered while idle (keeps WebKitGTK scrolling passive).
    expect(addSpy.mock.calls.filter(([type]) => type === "wheel")).toHaveLength(0);

    // Pressing Control attaches a non-passive wheel listener for Ctrl+wheel zoom.
    fireEvent.keyDown(window, { key: "Control", ctrlKey: true });
    const wheelAdds = addSpy.mock.calls.filter(([type]) => type === "wheel");
    expect(wheelAdds).toHaveLength(1);
    expect(wheelAdds[0][2]).toEqual({ passive: false });

    const beforeZoom = document.documentElement.dataset.uiZoom ?? "100";
    // Dispatching wheel directly on window (non-Element target) must zoom cleanly without throwing.
    fireEvent.wheel(window, { ctrlKey: true, deltaY: -100 });
    await waitFor(() => {
      expect(document.documentElement.dataset.uiZoom).not.toBe(beforeZoom);
    });

    // Releasing Control detaches the non-passive wheel listener.
    fireEvent.keyUp(window, { key: "Control", ctrlKey: false });
    expect(removeSpy.mock.calls.filter(([type]) => type === "wheel")).toHaveLength(1);

    // Window blur also detaches the listener if Meta/Control was held while losing focus.
    fireEvent.keyDown(window, { key: "Meta", metaKey: true });
    expect(addSpy.mock.calls.filter(([type]) => type === "wheel")).toHaveLength(2);
    fireEvent.blur(window);
    expect(removeSpy.mock.calls.filter(([type]) => type === "wheel")).toHaveLength(2);

    unmount();
    addSpy.mockRestore();
    removeSpy.mockRestore();
  });

  it("bounds MasteryRushPanel scrolling inside SkillMethodsWidget", async () => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const profile = createDefaultProfile("mastery-scroll-p", "Scroll Profile", catalog);
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") {
        return {
          skill_id: "MelvorBase:Woodcutting",
          skill_name: "Woodcutting",
          earned_points: 0,
          total_points: 10,
          earned_percent: 0,
          current_rank: null,
          target_rank: {
            id: "wc_rank_1",
            display_name: "Novice Logger",
            point_percent_required: 0.1,
            required_points: 1,
            unlocked: false,
            reward_summaries: [],
          },
          all_ranks: [],
          points_needed: 1,
          total_rush_hours: 0.5,
          rush_points_gained: 1,
          can_reach_target: true,
          recommended_steps: [],
          all_tasks: [],
          has_saved_task_progress: true,
        };
      }
      return null;
    });

    render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        activeSkillId="MelvorBase:Woodcutting"
        selectedTarget={null}
        onSelectTarget={() => {}}
        mode="SteadyState"
        onChangeMode={() => {}}
        objective="EffectiveTargetXpPerHr"
        report={null}
      />,
    );

    await user.click(screen.getByRole("tab", { name: /Next Mastery Tier/i }));
    const panel = await screen.findByTestId("mastery-rush-panel");
    expect(panel).toHaveClass("mastery-rush-compact");
    expect(panel.parentElement).toHaveClass("overflow-y-auto", "overscroll-contain");
  });
});
