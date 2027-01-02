import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { AfkTimelineTab } from "../../features/calculator/AfkTimelineTab";
import { CalculatorView } from "../../features/calculator/CalculatorView";
import { SkillMethodsWidget } from "../../features/calculator/SkillMethodsWidget";
import { GuideResults } from "../../features/planner/GuideResults";
import { LoadoutBuilder } from "../../features/profile/LoadoutBuilder";
import { SaveImportModal } from "../../features/profile/SaveImportModal";
import { syncLegacyEquippedMirrors } from "../../features/profile/legacyEquipped";
import type { RankingSelection } from "../../features/rankings/RankingsView";
import type { GuideReport, PlannerReport } from "../../lib/planner";
import {
  buildAfkScheduleCacheKey,
  buildRankingsCacheKey,
  clearSimCache,
  setCachedAfkSchedule,
  setCachedRankings,
} from "../../lib/simCache";
import { WIDGET_PRESETS } from "../../lib/widgetLayout";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  standardXpForLevel,
  type AfkScheduleReport,
  type AutoEquipResult,
  type CatalogIndexDto,
  type ChainRequest,
  type ChainSimulationReport,
  type ItemSummaryDto,
  type PlayerProfile,
  type SaveImportDto,
  type SkillRankingRow,
} from "../../lib/types";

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

function makeItem(
  id: string,
  displayName: string,
  sellsForGp: number,
  extra: Partial<ItemSummaryDto> = {},
): ItemSummaryDto {
  return {
    id,
    display_name: displayName,
    description: "",
    icon_url: null,
    sells_for: { currency_id: "MelvorBase:GP", quantity: sellsForGp },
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
    ...extra,
  };
}

function makeWave3Catalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1000,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "wave3-fe-hash",
      pck_entry_count: 500,
    },
    skills: [
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        icon_url: null,
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Hunting",
        display_name: "Hunting",
        icon_url: null,
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
        icon_url: null,
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Strength",
        display_name: "Strength",
        icon_url: null,
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Defence",
        display_name: "Defence",
        icon_url: null,
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Hitpoints",
        display_name: "Hitpoints",
        icon_url: null,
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
      makeItem("MelvorBase:OakLogs", "Oak Logs", 10),
      makeItem("MelvorBase:DeerHide", "Deer Hide", 25),
      makeItem("MelvorBase:RareGem", "Rare Gem", 100),
      makeItem("MelvorBase:SnareTrap", "Snare Trap", 5, {
        is_consumable: true,
        can_equip_quantity: true,
        is_hunting_trap: true,
        hunting_trap_type: "MelvorBase:Snare",
      }),
      makeItem("MelvorBase:LitLantern", "Lit Lantern", 50, {
        is_equipment: true,
        equipment_slot_type: "MelvorBase:Offhand",
        occupies_slots: ["MelvorBase:Offhand"],
        is_consumable: true,
        can_equip_quantity: true,
      }),
      makeItem("MelvorBase:BronzeShield", "Bronze Shield", 30, {
        is_equipment: true,
        equipment_slot_type: "MelvorBase:Offhand",
        occupies_slots: ["MelvorBase:Offhand"],
      }),
      makeItem("MelvorBase:BronzeSword", "Bronze Sword", 40, {
        is_equipment: true,
        equipment_slot_type: "MelvorBase:Weapon",
        occupies_slots: ["MelvorBase:Weapon"],
        is_weapon: true,
      }),
      makeItem("MelvorBase:IronSword", "Iron Sword", 120, {
        is_equipment: true,
        equipment_slot_type: "MelvorBase:Weapon",
        occupies_slots: ["MelvorBase:Weapon"],
        is_weapon: true,
      }),
      makeItem("MelvorBase:UtilityCharm", "Utility Charm", 15, {
        is_toolbelt: true,
        toolbelt_slot: "MelvorBase:Utility",
        is_consumable: true,
        can_equip_quantity: true,
      }),
      makeItem("MelvorBase:CombatPotionI", "Combat Potion I", 15, {
        is_toolbelt: true,
        toolbelt_slot: "MelvorBase:Potion",
        is_consumable: true,
        can_equip_quantity: true,
      }),
    ],
    recipes: [
      {
        id: "MelvorBase:OakTree",
        skill_id: "MelvorBase:Woodcutting",
        kind: "woodcutting",
        display_name: "Oak Tree",
        icon_url: null,
        level: 1,
        base_xp: 25,
        base_interval_ms: 3000,
        category: null,
        primary_product_id: "MelvorBase:OakLogs",
        inputs: [],
        ingredients: [],
        ingredient_item_ids: [],
        outputs: [{ item_id: "MelvorBase:OakLogs", quantity: 1 }],
        product_item_ids: ["MelvorBase:OakLogs"],
        requirements: [],
        target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:OakTree" } } },
      },
    ],
    enemies: [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon_url: null,
        levels: { "MelvorBase:Attack": 1, "MelvorBase:Hitpoints": 10 },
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
    dungeons: [],
    slayer_masters: [],
    shop_categories: [],
    shop_purchases: [],
    pets: [],
    equipment_slots: [
      {
        id: "MelvorBase:Weapon",
        display_name: "Weapon",
        fits_type: "MelvorBase:Weapon",
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:Offhand",
        display_name: "Offhand",
        fits_type: "MelvorBase:Offhand",
        unlock_requirements: [],
      },
    ],
    toolbelt_slots: [
      {
        id: "MelvorBase:CombatUtility1",
        display_name: "Combat Utility 1",
        fits_type: "MelvorBase:Utility",
        skill_id: "MelvorBase:Combat",
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:CombatPotion",
        display_name: "Combat Potion",
        fits_type: "MelvorBase:Potion",
        skill_id: "MelvorBase:Combat",
        unlock_requirements: [],
      },
    ],
    equipment_set_bonuses: [],
    weapon_types: [],
    attack_stances: [],
    farming_categories: [],
    farming_plots: [],
    ranching_lands: [],
    ranching_enclosures: [],
    ranching_enclosure_upgrades: [],
    ranching_animals: [],
    ranching_animal_variants: [],
    astrology_constellations: [],
    astrology_nodes: [],
    hunting_animals: [
      {
        id: "MelvorBase:Deer",
        display_name: "Deer",
        icon_url: null,
        level: 1,
        trap_type: "MelvorBase:Snare",
        preferred_bait: null,
        enable_trapless: true,
        trapless_requirements: [],
        requirements: [],
      },
    ],
    agility_techniques: [],
    agility_courses: [],
    agility_obstacles: [],
    thieving_distractions: [],
    thieving_heist_bonuses: [],
    day_segments: [],
    weather_types: [],
    prayers: [],
    prayer_slots: [],
    magic_spells: [],
    imbuements: [],
    mastery_guild_ranks: [
      {
        id: "MelvorBase:WcRank1",
        display_name: "Novice",
        skill_id: "MelvorBase:Woodcutting",
        point_percent_required: 0.1,
      },
    ],
    mastery_guild_bonuses: [],
    quests: [],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 10,
      live_items: 10,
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
      raw_dungeons: 0,
      live_dungeons: 0,
      raw_quests: 0,
      live_quests: 0,
      raw_pets: 0,
      live_pets: 0,
      raw_imbuements: 0,
      live_imbuements: 0,
      raw_recipes: 1,
      live_recipes: 1,
    },
  } as unknown as CatalogIndexDto;
}

function makeAfkReport(xpPerDay: number): AfkScheduleReport {
  return {
    schedule: { SingleWindow: { hours: 4 } },
    offline_cap_hours: 12,
    cycle_hours: 24,
    total_active_hours: 24,
    total_idle_waste_hours: 0,
    idle_waste_fraction: 0,
    true_xp_per_day: xpPerDay,
    true_total_xp_per_day: xpPerDay,
    xp_by_skill_per_day: { "MelvorBase:Woodcutting": xpPerDay },
    idle_waste_saved_hours: 0,
    true_net_gp_per_day: 12_000,
    xp_per_day_gain: 0,
    total_xp_per_day_gain: 0,
    net_gp_per_day_gain: 0,
    passive_wall_hours_aligned: 0,
    max_death_probability: 0,
    p90_shortfall_warnings: [],
    blocks: [],
    shop_orders: [],
    baseline_evaluation: null,
  };
}

function makeChainReportWithDropPool(): ChainSimulationReport {
  const zeroDist = {
    mean: 1,
    p50: 1,
    p10: 1,
    p90: 1,
    min: 1,
    max: 1,
    sample_count: 10,
    histogram: [],
  };
  return {
    target: { Item: { item_id: "MelvorBase:OakLogs" } },
    mode: "SteadyState",
    denominator: "ActiveTime",
    objective: "TrueNetGpPerHr",
    denominator_hours: 1,
    active_hours: 1,
    passive_wall_hours: 0,
    output_quantity: 100,
    true_net_gp_per_hr: 1000,
    step_only_gp_per_hr: 1000,
    effective_target_xp_per_hr: 2500,
    total_combined_xp_per_hr: 2500,
    step_only_xp_per_hr: 2500,
    opportunity_cost_margin_per_hr: 0,
    opportunity_cost_margin_total: 0,
    output_gp: 1000,
    byproduct_gp: 500,
    direct_gp: 0,
    banked_gp: 0,
    gp_non_self_farmed_consumables: 0,
    raw_farmed_inputs_gp: 0,
    death_probability: 0,
    lethal_oneshot_warning: false,
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    trials_completed: 100,
    xp_by_skill: { "MelvorBase:Woodcutting": 2500 },
    xp_per_hr_by_skill: { "MelvorBase:Woodcutting": 2500 },
    net_surplus_byproducts: {},
    side_drops_credited: {},
    displaced_farming_plots: [],
    displaced_ranching_lands: [],
    warnings: [],
    time_hours_dist: zeroDist,
    net_gp_per_hr_dist: zeroDist,
    target_xp_per_hr_dist: zeroDist,
    total_xp_per_hr_dist: zeroDist,
    food_per_hr_dist: zeroDist,
    root: {
      node_path: [],
      node_path_key: "MelvorBase:OakLogs",
      item_id: "MelvorBase:OakLogs",
      display_name: "Oak Tree",
      skill_id: "MelvorBase:Woodcutting",
      source_id: "wc:MelvorBase:OakTree",
      source_label: "Oak Tree",
      source_kind: {
        Gathering: { skill_id: "MelvorBase:Woodcutting", recipe_id: "MelvorBase:OakTree" },
      },
      selection_reason: "TargetActivity",
      requirement_status: "Unlocked",
      qty_demanded: 100,
      qty_produced: 100,
      qty_from_bank: 0,
      qty_farmed: 100,
      qty_from_side_drops: 0,
      actions_completed: 100,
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
      xp_by_skill: { "MelvorBase:Woodcutting": 2500 },
      byproducts_produced: {},
      drops: [
        {
          item_id: "MelvorBase:RareGem",
          display_name: "Rare Gem",
          qty_per_hr: 5,
          unit_gp: 100,
          gp_per_hr: 500,
          kept: false,
          is_currency: false,
          is_openable_ev: false,
        },
      ],
      consumables: [],
      children: [],
    },
  } as unknown as ChainSimulationReport;
}

describe("Wave 3 fe-views P1 regression tests", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    clearSimCache();
    eventListeners = new Map();
    mockListen.mockImplementation(async (name: string, cb: EventHandler) => {
      const set = eventListeners.get(name) ?? new Set<EventHandler>();
      set.add(cb);
      eventListeners.set(name, set);
      return () => {
        set.delete(cb);
      };
    });
    mockInvoke.mockResolvedValue(null);
  });

  it("R16-F3: GuideResults hides Mastery Guilds 0/N stat on Fast Preview guides and shows it on validated guides", () => {
    const catalog = makeWave3Catalog();
    const profile = createDefaultProfile("p1", "Hero");

    const baseStrategy = {
      label: "Balanced",
      active_hours: 2,
      passive_hours: 0,
      total_hours: 2,
      is_preview: true,
      macro_phases: [],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      route: {
        label: "Balanced",
        hours: 2,
        manual_switches: 1,
        check_ins: 1,
        next_interaction_hours: 2,
        wait_hours: 0,
        setup_hours: 0,
        phases: [],
        steps: [],
        crafts: [],
        upgrades: [],
        buffers: [],
        warnings: [],
        final_levels: {},
        p10: 2,
        p90: 2,
        trials: 10,
        completed: 10,
      },
      final_mastery_ranks: {},
    };

    const previewGuide: GuideReport = {
      targets: {},
      already_complete: {},
      mastery_targets: { "MelvorBase:Woodcutting": "MelvorBase:WcRank1" },
      allow_sell_surplus: true,
      use_bank_stock: true,
      is_preview: true,
      elapsed_ms: 150,
      fastest: baseStrategy,
      fewer_switches: null,
      synergy_highlights: [],
      unlock_summary: [],
      shadow_price_top_items: [],
    };

    const report = {
      routes: [],
      warnings: [],
      guide: previewGuide,
    } as unknown as PlannerReport;

    const { rerender } = render(
      <GuideResults
        catalog={catalog}
        profile={profile}
        report={report}
        guide={previewGuide}
        pinnedRecord={null}
        onReanchor={vi.fn()}
      />,
    );

    expect(screen.queryByText(/Mastery Guilds/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/0\/1 reached/i)).not.toBeInTheDocument();

    const validatedGuide: GuideReport = {
      ...previewGuide,
      is_preview: false,
      fastest: {
        ...baseStrategy,
        is_preview: false,
        final_mastery_ranks: { "MelvorBase:Woodcutting": ["MelvorBase:WcRank1"] },
      },
    };

    rerender(
      <GuideResults
        catalog={catalog}
        profile={profile}
        report={{ ...report, guide: validatedGuide }}
        guide={validatedGuide}
        pinnedRecord={null}
        onReanchor={vi.fn()}
      />,
    );

    expect(screen.getByText(/Mastery Guilds/i)).toBeInTheDocument();
    expect(screen.getByText(/1\/1 reached/i)).toBeInTheDocument();
  });

  it("R17-F1: Hunting setup bar updates root node_path_key override without mutating profile with ranked gear", async () => {
    const catalog = makeWave3Catalog();
    const profile = createDefaultProfile("p-hunt", "Hunter");
    profile.skills["MelvorBase:Hunting"] = { level: 50, xp: standardXpForLevel(50) };

    const rankedHuntingLoadout = {
      ...createEmptySkillLoadout(),
      equipment: { "MelvorBase:Weapon": "MelvorBase:IronSword" },
      trapless_enabled: false,
    };

    const rankingSelection: RankingSelection = {
      skillId: "MelvorBase:Hunting",
      activity: "Deer",
      nodeKey: "MelvorBase:DeerHide",
      loadout: rankedHuntingLoadout,
      bankFirst: true,
      legacy: false,
      settings: {
        mode: "SteadyState",
        objective: "TrueNetGpPerHr",
        progression_mode: "FrozenSnapshot",
        denominator: "ActiveTime",
        preview_locked: false,
        fund_gp: true,
        afk_schedule: profile.afk_schedule,
        steady_state_hours: 1,
      },
    };

    const startReqs: ChainRequest[] = [];
    let nextJobId = 1;
    mockInvoke.mockImplementation(async (cmd: string, args?: { req?: ChainRequest }) => {
      if (cmd === "start_chain_sim" && args?.req) {
        startReqs.push(args.req);
        return { job_id: nextJobId++ };
      }
      return null;
    });

    const onChangeProfile = vi.fn();
    render(
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        denominator="ActiveTime"
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ SkillAction: { Hunting: { animal_id: "MelvorBase:Deer" } } }}
        rankingSelection={rankingSelection}
        widgetLayout={{ preset: "osrsSplit", widgets: WIDGET_PRESETS.osrsSplit }}
        onSelectTarget={vi.fn()}
        onChangeProfile={onChangeProfile}
        onSaveProfile={vi.fn(async () => {})}
        onOpenAfkSchedule={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );

    await waitFor(() => expect(startReqs.length).toBeGreaterThanOrEqual(1));

    const huntingBar = await screen.findByTestId("hunting-setup-bar");
    const traplessBtn = within(huntingBar).getByRole("button", { name: /Trapless/i });
    expect(traplessBtn).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(traplessBtn);

    await waitFor(() => {
      const lastReq = startReqs[startReqs.length - 1];
      expect(lastReq.node_overrides?.["MelvorBase:DeerHide"]?.loadout?.trapless_enabled).toBe(true);
    });

    expect(onChangeProfile).not.toHaveBeenCalled();
  });

  it("R17-F3: Concurrent AfkTimelineTab instances share one in-flight request, survive peer unmount, show cancelled empty state, and hydrate via simCache", async () => {
    const catalog = makeWave3Catalog();
    const profile = createDefaultProfile("p-afk", "AfkHero");
    const req: ChainRequest = {
      profile,
      target: { Item: { item_id: "MelvorBase:OakLogs" } },
      mode: "SteadyState",
    };

    let resolveOpt!: (val: AfkScheduleReport) => void;
    let optCalls = 0;
    const cancelCalls: unknown[] = [];

    mockInvoke.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === "optimize_afk_schedule") {
        optCalls += 1;
        return new Promise<AfkScheduleReport>((resolve) => {
          resolveOpt = resolve;
        });
      }
      if (cmd === "cancel_sim") {
        cancelCalls.push(args);
        return Promise.resolve({ channel: "afk_schedule", new_generation: 1 });
      }
      return Promise.resolve(null);
    });

    const first = render(
      <AfkTimelineTab
        chainRequest={req}
        report={null}
        profile={profile}
        catalog={catalog}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );
    const second = render(
      <AfkTimelineTab
        chainRequest={req}
        report={null}
        profile={profile}
        catalog={catalog}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    await waitFor(() => expect(optCalls).toBe(1));

    // Unmounting the second instance must NOT cancel the shared backend channel while first is active.
    second.unmount();
    expect(cancelCalls).toHaveLength(0);

    await act(async () => {
      resolveOpt(makeAfkReport(95_000));
    });

    expect((await within(first.container).findAllByText(/95\.0K XP\/day/i)).length).toBeGreaterThanOrEqual(1);
    first.unmount();

    // Cancelled single instance renders empty state (no red error alert) and hydrates when cache fills.
    clearSimCache();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "optimize_afk_schedule") {
        throw new Error("simulation cancelled");
      }
      return null;
    });

    const cancelledView = render(
      <AfkTimelineTab
        chainRequest={req}
        report={null}
        profile={profile}
        catalog={catalog}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    expect(
      await within(cancelledView.container).findByTestId("afk-cancelled-empty-state"),
    ).toBeInTheDocument();
    expect(within(cancelledView.container).getByText(/Cancelled — click Re-Optimize/i)).toBeInTheDocument();
    expect(within(cancelledView.container).queryByRole("alert")).not.toBeInTheDocument();

    // Publishing to the afk cache bucket immediately hydrates the cancelled panel.
    const effectiveSchedule = req.afk_schedule ?? profile.afk_schedule;
    const funded = {
      ...req,
      afk_schedule: effectiveSchedule,
      fund_gp: true,
      use_bank_for_submaterials: true,
    };
    const cacheKey = buildAfkScheduleCacheKey(funded, effectiveSchedule, catalog);
    act(() => {
      setCachedAfkSchedule(cacheKey, profile.id, makeAfkReport(77_000));
    });

    expect((await within(cancelledView.container).findAllByText(/77\.0K XP\/day/i)).length).toBeGreaterThanOrEqual(1);
  });

  it("R17-F4: SkillMethodsWidget in aggregate Combat mode never fabricates single-skill 'To Lv 60/99' times or kill counts", () => {
    const catalog = makeWave3Catalog();
    const profile = createDefaultProfile("p-combat", "Fighter");
    for (const s of ["MelvorBase:Attack", "MelvorBase:Strength", "MelvorBase:Defence", "MelvorBase:Hitpoints"]) {
      profile.skills[s] = { level: 60, xp: standardXpForLevel(60) };
    }

    const row: SkillRankingRow = {
      target: { Combat: { Enemy: "MelvorBase:Goblin" } },
      display_name: "Goblin",
      skill_id: "MelvorBase:Combat",
      effective_target_xp_per_hr: 50_000,
      total_combined_xp_per_hr: 50_000,
      true_net_gp_per_hr: 5_000,
      actions_per_hr: 200,
      kills_per_hr: 200,
      death_probability: 0,
      xp_per_hr_by_skill: { "MelvorBase:Attack": 25_000, "MelvorBase:Hitpoints": 25_000 },
    } as unknown as SkillRankingRow;

    const rankingsKey = buildRankingsCacheKey(
      {
        profile,
        skill_id: "MelvorBase:Combat",
        objective: "EffectiveTargetXpPerHr",
        preview_locked: false,
        use_bank_stock: true,
      },
      catalog,
    );
    setCachedRankings(rankingsKey, profile.id, [row]);

    render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        activeSkillId="MelvorBase:Combat"
        selectedTarget={null}
        mode="SteadyState"
        objective="EffectiveTargetXpPerHr"
        previewLocked={false}
        report={null}
        onSelectTarget={vi.fn()}
        onChangeMode={vi.fn()}
      />,
    );

    expect(screen.getByText(/Pick a combat skill to set a level goal/i)).toBeInTheDocument();
    expect(screen.queryByText(/To Lv 99/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/To Lv 60/i)).not.toBeInTheDocument();
  });

  it("R17-F5: handleToggleDropKeep deletes keep_byproduct override when returning a non-global drop back to Sell", async () => {
    const catalog = makeWave3Catalog();
    const profile = createDefaultProfile("p-drop", "Looter");
    profile.keep_items = [];

    const startReqs: ChainRequest[] = [];
    let nextJobId = 1;
    mockInvoke.mockImplementation(async (cmd: string, args?: { req?: ChainRequest }) => {
      if (cmd === "start_chain_sim" && args?.req) {
        startReqs.push(args.req);
        return { job_id: nextJobId++ };
      }
      return null;
    });

    render(
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        denominator="ActiveTime"
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Item: { item_id: "MelvorBase:OakLogs" } }}
        widgetLayout={{ preset: "osrsSplit", widgets: WIDGET_PRESETS.osrsSplit }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenAfkSchedule={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );

    await waitFor(() => expect(startReqs.length).toBeGreaterThanOrEqual(1));

    act(() => {
      emitEvent("sim:complete", {
        job_id: 1,
        trials_completed: 100,
        report: makeChainReportWithDropPool(),
      });
    });

    // Open the Drop Pool drawer for the root node
    const dropPoolToggle = await screen.findByRole("button", { name: /Drop Pool \(1\)/i });
    fireEvent.click(dropPoolToggle);

    const dropPoolRow = await screen.findByTestId("drop-pool-row-MelvorBase:OakLogs");
    // Toggle Sell -> Keep -> Sell
    const sellBtn = within(dropPoolRow).getByTitle(/Sold in this simulation run/i);
    fireEvent.click(sellBtn);
    await waitFor(() => {
      const last = startReqs[startReqs.length - 1];
      expect(last.node_overrides?.["MelvorBase:RareGem"]?.keep_byproduct).toBe(true);
    });

    // Clear simCache so returning to Sell dispatches a fresh start_chain_sim rather than hitting the initial cached entry
    clearSimCache();
    const keepBtn = within(dropPoolRow).getByTitle(/Kept for this simulation run/i);
    fireEvent.click(keepBtn);
    await waitFor(() => {
      const last = startReqs[startReqs.length - 1];
      expect(last.node_overrides?.["MelvorBase:RareGem"]).toBeUndefined();
    });
  });

  it("R17-F6: CalculatorView compares object CalcMode structurally so fund_gp stays matched after editing TargetQuantity back", async () => {
    const catalog = makeWave3Catalog();
    const profile = createDefaultProfile("p-mode", "Crafter");

    const rankingSelection: RankingSelection = {
      skillId: "MelvorBase:Woodcutting",
      activity: "Oak Tree",
      nodeKey: "MelvorBase:OakLogs",
      loadout: null,
      bankFirst: true,
      legacy: false,
      settings: {
        mode: { TargetQuantity: 500 },
        objective: "TrueNetGpPerHr",
        progression_mode: "Dynamic",
        denominator: "ActiveTime",
        preview_locked: false,
        fund_gp: false,
        afk_schedule: profile.afk_schedule,
        steady_state_hours: 1,
      },
    };

    const startReqs: ChainRequest[] = [];
    let nextJobId = 1;
    mockInvoke.mockImplementation(async (cmd: string, args?: { req?: ChainRequest }) => {
      if (cmd === "start_chain_sim" && args?.req) {
        startReqs.push(args.req);
        return { job_id: nextJobId++ };
      }
      return null;
    });

    // Pass a freshly allocated `{ TargetQuantity: 500 }` distinct by reference from `settings.mode`
    render(
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        denominator="ActiveTime"
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Item: { item_id: "MelvorBase:OakLogs" } }}
        initialMode={{ TargetQuantity: 500 }}
        rankingSelection={rankingSelection}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenAfkSchedule={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );

    await waitFor(() => expect(startReqs.length).toBeGreaterThanOrEqual(1));
    expect(startReqs[startReqs.length - 1].fund_gp).toBe(false);
  });

  it("R18-F1: LoadoutBuilder syncs extra_consumables bidirectionally on equipment/toolbelt edits and excludes potion slots", () => {
    const catalog = makeWave3Catalog();
    const initialProfile = createDefaultProfile("p-lo", "GearHero");
    initialProfile.owned_pool.owned_items = [
      "MelvorBase:LitLantern",
      "MelvorBase:BronzeShield",
      "MelvorBase:UtilityCharm",
      "MelvorBase:CombatPotionI",
    ];
    initialProfile.skill_loadouts["MelvorBase:Combat"] = {
      ...createEmptySkillLoadout(),
      equipment: { "MelvorBase:Offhand": "MelvorBase:LitLantern" },
      toolbelt: { "MelvorBase:CombatUtility1": "MelvorBase:UtilityCharm" },
      extra_consumables: {
        "MelvorBase:Offhand": {
          item_id: "MelvorBase:LitLantern",
          depletion_mode: "Deplete",
          quantity_override: null,
          enabled: false,
        },
        "MelvorBase:CombatUtility1": {
          item_id: "MelvorBase:UtilityCharm",
          depletion_mode: "Deplete",
          quantity_override: null,
          enabled: true,
        },
      },
    };

    let currentProfile = initialProfile;
    const onChangeProfile = vi.fn((next: PlayerProfile) => {
      currentProfile = next;
    });

    const { rerender } = render(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    // 1. Potion slots must NOT appear in "+ Add extra consumable…" candidates
    const addExtraSelect = screen.getByLabelText(/Add extra consumable item/i);
    expect(within(addExtraSelect).queryByRole("option", { name: /Combat Potion I/i })).toBeNull();

    // 2. Swapping Offhand from Lit Lantern to Bronze Shield clears stale extra_consumables["MelvorBase:Offhand"]
    const offhandSelect = screen.getByLabelText(/^Offhand$/i);
    fireEvent.change(offhandSelect, { target: { value: "MelvorBase:BronzeShield" } });
    expect(currentProfile.skill_loadouts["MelvorBase:Combat"].equipment["MelvorBase:Offhand"]).toBe(
      "MelvorBase:BronzeShield",
    );
    expect(
      currentProfile.skill_loadouts["MelvorBase:Combat"].extra_consumables["MelvorBase:Offhand"],
    ).toBeUndefined();

    rerender(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    // 3. Unequipping toolbelt item clears BOTH toolbelt[slot] and extra_consumables[slot]
    const utilitySelect = screen.getByLabelText(/^Combat Utility 1$/i);
    fireEvent.change(utilitySelect, { target: { value: "" } });
    expect(
      currentProfile.skill_loadouts["MelvorBase:Combat"].toolbelt["MelvorBase:CombatUtility1"],
    ).toBeUndefined();
    expect(
      currentProfile.skill_loadouts["MelvorBase:Combat"].extra_consumables["MelvorBase:CombatUtility1"],
    ).toBeUndefined();

    rerender(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    // 4. Adding Utility Charm via Extra Consumables writes BOTH toolbelt and extra_consumables
    fireEvent.change(screen.getByLabelText(/Add extra consumable item/i), {
      target: { value: "MelvorBase:UtilityCharm" },
    });
    expect(
      currentProfile.skill_loadouts["MelvorBase:Combat"].toolbelt["MelvorBase:CombatUtility1"],
    ).toBe("MelvorBase:UtilityCharm");
    expect(
      currentProfile.skill_loadouts["MelvorBase:Combat"].extra_consumables["MelvorBase:CombatUtility1"]?.item_id,
    ).toBe("MelvorBase:UtilityCharm");

    rerender(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    // 5. Removing Utility Charm deletes BOTH extra_consumables[slot] and toolbelt[slot]
    fireEvent.click(screen.getByRole("button", { name: /Remove Utility Charm/i }));
    expect(
      currentProfile.skill_loadouts["MelvorBase:Combat"].extra_consumables["MelvorBase:CombatUtility1"],
    ).toBeUndefined();
    expect(
      currentProfile.skill_loadouts["MelvorBase:Combat"].toolbelt["MelvorBase:CombatUtility1"],
    ).toBeUndefined();
  });

  it("R18-F2: syncLegacyEquippedMirrors preserves legacy equipped_toolbelt_items on non-toolbelt edits but clears when last per-skill toolbelt item is removed", () => {
    const legacy = createDefaultProfile("p-legacy", "Legacy");
    legacy.equipped_toolbelt_items = { "MelvorBase:BronzePickaxe": 1 };
    legacy.skill_loadouts = {};

    const afterCombatEquip = syncLegacyEquippedMirrors(
      {
        ...legacy,
        skill_loadouts: {
          "MelvorBase:Combat": {
            ...createEmptySkillLoadout(),
            equipment: { "MelvorBase:Weapon": "MelvorBase:BronzeSword" },
          },
        },
      },
      legacy,
    );
    expect(afterCombatEquip.equipped_items).toEqual({ "MelvorBase:BronzeSword": 1 });
    expect(afterCombatEquip.equipped_toolbelt_items).toEqual({ "MelvorBase:BronzePickaxe": 1 });

    // When a profile DID own a per-skill toolbelt entry and the edit clears it, equipped_toolbelt_items becomes {}
    const withSkillToolbelt = createDefaultProfile("p-modern", "Modern");
    withSkillToolbelt.equipped_toolbelt_items = { "MelvorBase:BronzePickaxe": 1 };
    withSkillToolbelt.skill_loadouts = {
      "MelvorBase:Mining": {
        ...createEmptySkillLoadout(),
        toolbelt: { "MelvorBase:Tool1": "MelvorBase:BronzePickaxe" },
      },
    };
    const afterClearingLastToolbelt = syncLegacyEquippedMirrors(
      {
        ...withSkillToolbelt,
        skill_loadouts: {
          "MelvorBase:Mining": createEmptySkillLoadout(),
        },
      },
      withSkillToolbelt,
    );
    expect(afterClearingLastToolbelt.equipped_toolbelt_items).toEqual({});
  });

  it("R18-F3: SaveImportModal decodes read-only first, skips save_profile if closed mid-decode, and blocks dismiss while saving", async () => {
    const profile = createDefaultProfile("save_hero", "Saved Hero");
    const dto: SaveImportDto = { profile, warnings: [] };

    let resolveImport!: (val: SaveImportDto) => void;
    let resolveSave!: () => void;
    const importCalls: unknown[] = [];
    const saveCalls: unknown[] = [];

    mockInvoke.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "import_local_save") {
        importCalls.push(args);
        return new Promise<SaveImportDto>((resolve) => {
          resolveImport = resolve;
        });
      }
      if (cmd === "save_profile") {
        saveCalls.push(args);
        return new Promise((resolve) => {
          resolveSave = () =>
            resolve({
              id: profile.id,
              name: profile.name,
              schema_version: 1,
              total_level: 100,
              is_demo: false,
              updated_at_epoch_ms: Date.now(),
            });
        });
      }
      return Promise.resolve(null);
    });

    const onImported = vi.fn();
    const onClose = vi.fn();
    const { rerender } = render(
      <SaveImportModal open={true} catalogReady={true} onClose={onClose} onImported={onImported} />,
    );

    fireEvent.change(screen.getByLabelText(/Manual \.sav File Path/i), {
      target: { value: "/tmp/hero.sav" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Import Path/i }));

    await waitFor(() => expect(importCalls).toHaveLength(1));
    expect(importCalls[0]).toEqual({ path: "/tmp/hero.sav", save_to_profiles: false });

    // Close mid-decode -> resolving read-only import must NOT call save_profile or onImported
    rerender(
      <SaveImportModal open={false} catalogReady={true} onClose={onClose} onImported={onImported} />,
    );
    await act(async () => {
      resolveImport(dto);
    });
    expect(saveCalls).toHaveLength(0);
    expect(onImported).not.toHaveBeenCalled();

    // Reopen and let decode finish while open -> enters save_profile commit phase with close disabled
    rerender(
      <SaveImportModal open={true} catalogReady={true} onClose={onClose} onImported={onImported} />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Import Path/i }));
    await waitFor(() => expect(importCalls).toHaveLength(2));

    await act(async () => {
      resolveImport(dto);
    });

    await waitFor(() => expect(saveCalls).toHaveLength(1));
    expect(screen.getByRole("button", { name: /Close save import dialog/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /^Done$/i })).toBeDisabled();

    await act(async () => {
      resolveSave();
    });

    await waitFor(() => expect(onImported).toHaveBeenCalledWith(dto, true));
    expect(screen.getByRole("button", { name: /^Done$/i })).toBeEnabled();
  });

  it("R18-F4: LoadoutBuilder clears Auto-Equip Undo on same-ID re-import and deletes newly created enemy override on Undo", async () => {
    const catalog = makeWave3Catalog();
    const initialProfile = createDefaultProfile("save_123", "Hero");
    initialProfile.owned_pool.owned_items = ["MelvorBase:BronzeSword", "MelvorBase:IronSword"];
    initialProfile.skill_loadouts["MelvorBase:Combat"] = {
      ...createEmptySkillLoadout(),
      equipment: { "MelvorBase:Weapon": "MelvorBase:BronzeSword" },
    };

    const autoEquipRes: AutoEquipResult = {
      skill_id: "MelvorBase:Combat",
      goal: "MaxXpPerHr",
      recommended_loadout: {
        ...createEmptySkillLoadout(),
        equipment: { "MelvorBase:Weapon": "MelvorBase:IronSword" },
      },
      active_set_bonuses: [],
      slot_diffs: [
        {
          slot_id: "MelvorBase:Weapon",
          category: "Equipment",
          previous_item_id: "MelvorBase:BronzeSword",
          recommended_item_id: "MelvorBase:IronSword",
        },
      ],
      baseline_xp_per_hr: 100,
      baseline_net_gp_per_hr: 50,
      baseline_actions_per_hr: 10,
      baseline_death_probability: 0,
      baseline_lethal_oneshot_warning: false,
      recommended_xp_per_hr: 200,
      recommended_net_gp_per_hr: 80,
      recommended_actions_per_hr: 15,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_xp_per_hr: 100,
      delta_net_gp_per_hr: 30,
      delta_actions_per_hr: 5,
      delta_death_probability: 0,
      consumables_modified: false,
      candidates_evaluated: 4,
      warnings: [],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_auto_equip") return autoEquipRes;
      return null;
    });

    let currentProfile = initialProfile;
    const onChangeProfile = vi.fn((next: PlayerProfile) => {
      currentProfile = next;
    });

    const { rerender } = render(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    // 1. Run Auto-Equip on Combat -> banner + Undo appear
    fireEvent.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));
    expect(await screen.findByText(/Auto-Equip Applied/i)).toBeInTheDocument();
    rerender(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );
    expect(screen.getByRole("button", { name: /Undo/i })).toBeInTheDocument();

    // 2. Simulate same-ID `.sav` re-import (new profile object, same id "save_123")
    const reimportedProfile: PlayerProfile = {
      ...createDefaultProfile("save_123", "Hero Reimported"),
      owned_pool: { ...initialProfile.owned_pool },
      skill_loadouts: {
        "MelvorBase:Combat": {
          ...createEmptySkillLoadout(),
          equipment: { "MelvorBase:Weapon": "MelvorBase:IronSword" },
        },
      },
    };
    currentProfile = reimportedProfile;
    rerender(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    expect(screen.queryByText(/Auto-Equip Applied/i)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Undo/i })).not.toBeInTheDocument();

    // 3. Select enemy override for Goblin (which had NO prior custom override), run Auto-Equip, then click Undo -> key must be DELETED!
    const enemyOverrideSelect = document.getElementById("loadout-enemy-override") as HTMLSelectElement;
    expect(enemyOverrideSelect).not.toBeNull();
    fireEvent.change(enemyOverrideSelect, { target: { value: "MelvorBase:Goblin" } });
    fireEvent.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));
    expect(await screen.findByText(/Auto-Equip Applied/i)).toBeInTheDocument();
    expect(
      currentProfile.slayer_preferences.enemy_loadouts["MelvorBase:Goblin"]?.equipment["MelvorBase:Weapon"],
    ).toBe("MelvorBase:IronSword");

    rerender(
      <LoadoutBuilder
        catalog={catalog}
        profile={currentProfile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /Undo/i }));
    expect(
      Object.prototype.hasOwnProperty.call(
        currentProfile.slayer_preferences.enemy_loadouts,
        "MelvorBase:Goblin",
      ),
    ).toBe(false);
  });
});
