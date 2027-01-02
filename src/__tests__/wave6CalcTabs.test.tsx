import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { CalculatorView } from "../features/calculator/CalculatorView";
import { PlanTable } from "../features/calculator/PlanTable";
import { SkillMethodsWidget } from "../features/calculator/SkillMethodsWidget";
import { SupplyTreeTable } from "../features/calculator/SupplyTreeTable";
import type { RankingSelection } from "../features/rankings/RankingsView";
import {
  buildRankingsCacheKey,
  clearSimCache,
  setCachedRankings,
} from "../lib/simCache";
import { resetSimScheduler } from "../lib/simScheduler";
import {
  MAX_LIVE_SKILL_LEVEL,
  createDefaultProfile,
  createEmptySkillLoadout,
  standardXpForLevel,
  type CatalogIndexDto,
  type ChainRequest,
  type ChainSimulationReport,
  type ChainTarget,
  type DistributionSummary,
  type NodeReport,
  type PlayerProfile,
  type SkillRankingRow,
} from "../lib/types";
import { WIDGET_PRESETS, type PersistedWidgetLayout } from "../lib/widgetLayout";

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

function buildDist(val: number): DistributionSummary {
  return {
    mean: val,
    p50: val,
    p10: val * 0.9,
    p90: val * 1.1,
    min: val * 0.85,
    max: val * 1.15,
    sample_count: 150,
    histogram: [],
  };
}

const BRONZE_BAR_TARGET: ChainTarget = {
  SkillAction: {
    Artisan: {
      skill_id: "MelvorBase:Smithing",
      recipe_id: "MelvorBase:BronzeBarRecipe",
      alternative_reward_mode_id: null,
    },
  },
};

const COPPER_VEIN_TARGET: ChainTarget = {
  SkillAction: {
    Mining: { recipe_id: "MelvorBase:CopperVein" },
  },
};

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 4096,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "wave6-calc-tabs",
      pck_entry_count: 120,
    },
    skills: [
      {
        id: "MelvorBase:Smithing",
        display_name: "Smithing",
        icon_url: null,
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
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
        id: "MelvorBase:BronzeBar",
        display_name: "Bronze Bar",
        description: null,
        icon_url: null,
        sells_for: { currency_id: "MelvorBase:GP", quantity: 30 },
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
        id: "MelvorBase:BronzeBarRecipe",
        skill_id: "MelvorBase:Smithing",
        kind: "artisan",
        display_name: "Bronze Bar",
        icon_url: null,
        category: "Bars",
        target: BRONZE_BAR_TARGET,
        product_item_ids: ["MelvorBase:BronzeBar"],
        ingredient_item_ids: ["MelvorBase:CopperOre"],
        base_experience: 12,
        base_interval: 2.0,
        requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Smithing", level: 1 } } },
        ],
      },
      {
        id: "MelvorBase:CopperVein",
        skill_id: "MelvorBase:Mining",
        kind: "mining",
        display_name: "Copper Vein",
        icon_url: null,
        category: "Ores",
        target: COPPER_VEIN_TARGET,
        product_item_ids: ["MelvorBase:CopperOre"],
        ingredient_item_ids: [],
        base_experience: 7,
        base_interval: 2.0,
        requirements: [],
      },
    ],
    enemies: [
      {
        id: "MelvorBase:BlockedBoss",
        display_name: "Blocked Boss",
        icon_url: null,
        levels: { "MelvorBase:Attack": 90 },
        damage_type: "Melee",
        element: "Earth",
        area_ids: ["MelvorBase:BossArea"],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:SafeGoblin",
        display_name: "Safe Goblin",
        icon_url: null,
        levels: { "MelvorBase:Attack": 5 },
        damage_type: "Melee",
        element: "Earth",
        area_ids: ["MelvorBase:GoblinCamp"],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:LethalBlockedDragon",
        display_name: "Lethal Blocked Dragon",
        icon_url: null,
        levels: { "MelvorBase:Attack": 99 },
        damage_type: "Magic",
        element: "Fire",
        area_ids: ["MelvorBase:DragonDen"],
        drop_item_ids: [],
        requirements: [],
      },
    ],
    combat_areas: [
      {
        id: "MelvorBase:BossArea",
        display_name: "Boss Area",
        icon_url: null,
        category: "Standard",
        difficulty: "Normal",
        darkness: 0,
        enemies: ["MelvorBase:BlockedBoss"],
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:GoblinCamp",
        display_name: "Goblin Camp",
        icon_url: null,
        category: "Standard",
        difficulty: "Normal",
        darkness: 0,
        enemies: ["MelvorBase:SafeGoblin"],
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:DragonDen",
        display_name: "Dragon Den",
        icon_url: null,
        category: "Standard",
        difficulty: "Normal",
        darkness: 0,
        enemies: ["MelvorBase:LethalBlockedDragon"],
        unlock_requirements: [],
      },
    ],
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
      raw_enemies: 3,
      live_enemies: 3,
      raw_combat_areas: 3,
      live_combat_areas: 3,
      raw_dungeons: 0,
      live_dungeons: 0,
      raw_quests: 0,
      live_quests: 0,
      raw_pets: 0,
      live_pets: 0,
      raw_imbuements: 0,
      live_imbuements: 0,
      raw_artisan_recipes: 1,
      live_artisan_recipes: 1,
      raw_equipment_slots: 0,
      live_equipment_slots: 0,
      raw_prayer_slots: 0,
      live_prayer_slots: 0,
      raw_farming_categories: 0,
      live_farming_categories: 0,
    },
  };
}

function makeProfile(catalog: CatalogIndexDto): PlayerProfile {
  const base = createDefaultProfile("wave6-prof", "Wave 6 Tester", catalog);
  base.skills["MelvorBase:Smithing"] = { level: 50, xp: standardXpForLevel(50) };
  base.skills["MelvorBase:Mining"] = { level: 50, xp: standardXpForLevel(50) };
  base.skills["MelvorBase:Attack"] = { level: 50, xp: standardXpForLevel(50) };
  base.owned_pool.bank_quantities["MelvorBase:CopperOre"] = 500;
  return base;
}

const emptyStatBreakdown: NodeReport["stat_breakdown"] = {
  global_stats: {},
  component_stats: {},
  auto_eat_threshold: {
    stat_key: "AutoEatThreshold",
    final_value: 0,
    clamped_from: null,
    contributions: [],
  },
  auto_eat_limit: {
    stat_key: "AutoEatLimit",
    final_value: 0,
    clamped_from: null,
    contributions: [],
  },
  auto_eat_efficiency: {
    stat_key: "AutoEatEfficiency",
    final_value: 0,
    clamped_from: null,
    contributions: [],
  },
  ranching_pack_satisfaction: null,
  unmodeled_modifiers: [],
};

function makeSampleNodes(): { root: NodeReport; child: NodeReport } {
  const child: NodeReport = {
    node_path: ["MelvorBase:BronzeBar", "MelvorBase:CopperOre"],
    node_path_key: "MelvorBase:BronzeBar/MelvorBase:CopperOre",
    item_id: "MelvorBase:CopperOre",
    display_name: "Copper Ore",
    is_self_sustain_consumable: false,
    source_id: "gather:MelvorBase:Mining:MelvorBase:CopperVein",
    source_kind: {
      Gathering: { skill_id: "MelvorBase:Mining", recipe_id: "MelvorBase:CopperVein" },
    },
    source_label: "Mining — Copper Vein",
    skill_id: "MelvorBase:Mining",
    selection_reason: "AutoOptimized",
    cycle_detected: false,
    cycle_note: null,
    requirement_status: "Unlocked",
    qty_demanded: 100,
    qty_from_bank: 0,
    qty_from_side_drops: 0,
    qty_farmed: 100,
    qty_produced: 100,
    actions_completed: 100,
    active_hours: 0.2,
    passive_wall_hours: 0,
    passive_slots_allocated: 0,
    direct_gp_cost: 0,
    banked_gp_cost: 0,
    non_self_farmed_consumable_gp_cost: 0,
    xp_by_skill: { "MelvorBase:Mining": 700 },
    consumables: [],
    shared_stock_items: [],
    byproducts_produced: {},
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    lethal_oneshot_warning: false,
    death_probability: 0,
    stat_breakdown: emptyStatBreakdown,
    loadout_used: createEmptySkillLoadout(),
    children: [],
  };

  const root: NodeReport = {
    node_path: ["MelvorBase:BronzeBar"],
    node_path_key: "MelvorBase:BronzeBar",
    item_id: "MelvorBase:BronzeBar",
    display_name: "Bronze Bar",
    is_self_sustain_consumable: false,
    source_id: "recipe:MelvorBase:Smithing:MelvorBase:BronzeBarRecipe",
    source_kind: {
      Recipe: { skill_id: "MelvorBase:Smithing", recipe_id: "MelvorBase:BronzeBarRecipe" },
    },
    source_label: "Smithing — Bronze Bar",
    skill_id: "MelvorBase:Smithing",
    selection_reason: "TargetActivity",
    cycle_detected: false,
    cycle_note: null,
    requirement_status: "Unlocked",
    qty_demanded: 100,
    qty_from_bank: 0,
    qty_from_side_drops: 0,
    qty_farmed: 100,
    qty_produced: 100,
    actions_completed: 100,
    active_hours: 0.3,
    passive_wall_hours: 0,
    passive_slots_allocated: 0,
    direct_gp_cost: 0,
    banked_gp_cost: 0,
    non_self_farmed_consumable_gp_cost: 0,
    xp_by_skill: { "MelvorBase:Smithing": 1200 },
    consumables: [],
    shared_stock_items: [],
    byproducts_produced: {},
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    lethal_oneshot_warning: false,
    death_probability: 0,
    stat_breakdown: emptyStatBreakdown,
    loadout_used: createEmptySkillLoadout(),
    children: [child],
  };
  return { root, child };
}

function makeReport(root: NodeReport, mode: ChainSimulationReport["mode"]): ChainSimulationReport {
  return {
    stage: 2,
    trials_completed: 2000,
    target: BRONZE_BAR_TARGET,
    target_skill_id: "MelvorBase:Smithing",
    mode,
    denominator: "WallClockMax",
    objective: "TrueNetGpPerHr",
    any_cycle_detected: false,
    output_quantity: 100,
    active_hours: 0.5,
    passive_wall_hours: 0,
    wall_clock_hours: 0.5,
    denominator_hours: 0.5,
    output_gp: 3000,
    byproduct_gp: 0,
    direct_gp: 0,
    banked_gp: 0,
    gp_non_self_farmed_consumables: 0,
    raw_farmed_inputs_gp: 1000,
    opportunity_cost_margin_total: 2000,
    true_net_gp_per_hr: 6000,
    effective_target_xp_per_hr: 2400,
    total_combined_xp_per_hr: 3800,
    xp_by_skill: { "MelvorBase:Smithing": 1200, "MelvorBase:Mining": 700 },
    xp_per_hr_by_skill: { "MelvorBase:Smithing": 2400, "MelvorBase:Mining": 1400 },
    step_only_xp_per_hr: 4000,
    step_only_gp_per_hr: 6000,
    opportunity_cost_margin_per_hr: 4000,
    net_surplus_byproducts: {},
    side_drops_credited: {},
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    death_probability: 0,
    lethal_oneshot_warning: false,
    time_hours_dist: buildDist(0.5),
    net_gp_per_hr_dist: buildDist(6000),
    target_xp_per_hr_dist: buildDist(2400),
    total_xp_per_hr_dist: buildDist(3800),
    food_per_hr_dist: buildDist(0),
    warnings: [],
    root,
    displaced_farming_plots: [],
    displaced_ranching_lands: [],
  };
}

function makeChainRequest(
  profile: PlayerProfile,
  overrides?: Partial<ChainRequest>,
): ChainRequest {
  return {
    profile,
    target: BRONZE_BAR_TARGET,
    mode: { TargetQuantity: 100 },
    denominator: "WallClockMax",
    objective: "TrueNetGpPerHr",
    preview_locked: false,
    progression_mode: "Dynamic",
    self_supply_quantity: false,
    keep_byproducts: [],
    afk_schedule: "Continuous",
    time_weather: profile.time_weather,
    stage1_trials: 150,
    stage2_trials: 150,
    ...overrides,
  };
}

const companionLayout: PersistedWidgetLayout = {
  preset: "companion",
  widgets: WIDGET_PRESETS.companion.map((w) => ({ ...w })),
};

const osrsLayout: PersistedWidgetLayout = {
  preset: "osrsSplit",
  widgets: WIDGET_PRESETS.osrsSplit.map((w) => ({ ...w })),
};

describe("Wave 6 Calculator tabs fixes", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    clearSimCache();
    resetSimScheduler();
    window.localStorage?.clear?.();
    mockListen.mockImplementation(async () => () => {});
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") return 1;
      if (cmd === "start_skill_rankings") return 2;
      if (cmd === "cancel_sim") return null;
      return null;
    });
  });

  describe("Fix 1: CalculatorView no_bank_consumables & selfSupply parity", () => {
    it("initializes selfSupply from no_bank_consumables, matches quote initially, and lets Companion dropdown switch to Bank first", async () => {
      const catalog = makeCatalog();
      const profile = makeProfile(catalog);
      const rankingSelection: RankingSelection = {
        settings: {
          mode: { TargetQuantity: 100 },
          objective: "TrueNetGpPerHr",
          denominator: "WallClockMax",
          progression_mode: "Dynamic",
          afk_schedule: "Continuous",
          steady_state_hours: 24,
          preview_locked: false,
          fund_gp: true,
          no_bank_consumables: true,
        },
        skillId: "MelvorBase:Smithing",
        activity: "Bronze Bar",
        bankFirst: false,
        legacy: false,
      };

      render(
        <CalculatorView
          catalog={catalog}
          profile={profile}
          syncStatus={null}
          denominator="WallClockMax"
          previewLocked={false}
          rankingSelection={rankingSelection}
          trialDepth={2000}
          automaticDepth={false}
          selectedTarget={BRONZE_BAR_TARGET}
          widgetLayout={companionLayout}
          onSelectTarget={vi.fn()}
          onChangeProfile={vi.fn()}
          onSaveProfile={vi.fn()}
          onToggleGlobalKeepItem={vi.fn()}
          onOpenAfkSchedule={vi.fn()}
          onOpenCombatLab={vi.fn()}
        />,
      );

      const supplySelect = screen.getByLabelText<HTMLSelectElement>("Ingredient supply");
      expect(supplySelect.value).toBe("self");

      const banner = screen.getByRole("status");
      expect(banner.textContent).toContain("Representative sample of 100");
      expect(banner.textContent).toContain("Self-supply");

      await waitFor(() => {
        expect(mockInvoke).toHaveBeenCalledWith(
          "start_chain_sim",
          expect.objectContaining({
            req: expect.objectContaining({
              no_bank_consumables: true,
              self_supply_quantity: true,
            }),
          }),
        );
      });

      mockInvoke.mockClear();
      fireEvent.change(supplySelect, { target: { value: "bank" } });

      expect(supplySelect.value).toBe("bank");
      expect(banner.textContent).toContain("Batch of 100");
      expect(banner.textContent).toContain("Bank first, gather missing inputs");

      await waitFor(() => {
        const simCalls = mockInvoke.mock.calls.filter(([cmd]) => cmd === "start_chain_sim");
        expect(simCalls.length).toBeGreaterThan(0);
        const latestReq = (simCalls[simCalls.length - 1][1] as { req: ChainRequest }).req;
        expect(latestReq.no_bank_consumables).toBeFalsy();
        expect(latestReq.self_supply_quantity).toBe(false);
      });
    });

    it("keeps rankingSelection no_bank_consumables when selfSupplySupported is false (SteadyState) and preserves matchesQuote", async () => {
      const catalog = makeCatalog();
      const profile = makeProfile(catalog);
      const rankingSelection: RankingSelection = {
        settings: {
          mode: "SteadyState",
          objective: "TrueNetGpPerHr",
          denominator: "WallClockMax",
          progression_mode: "FrozenSnapshot",
          afk_schedule: "Continuous",
          steady_state_hours: 24,
          preview_locked: false,
          fund_gp: false,
          no_bank_consumables: true,
        },
        skillId: "MelvorBase:Smithing",
        activity: "Bronze Bar",
        bankFirst: false,
        legacy: false,
        stockWarning: "Original no-bank warning",
      };

      render(
        <CalculatorView
          catalog={catalog}
          profile={profile}
          syncStatus={null}
          denominator="WallClockMax"
          previewLocked={false}
          rankingSelection={rankingSelection}
          trialDepth={2000}
          automaticDepth={false}
          selectedTarget={BRONZE_BAR_TARGET}
          widgetLayout={companionLayout}
          onSelectTarget={vi.fn()}
          onChangeProfile={vi.fn()}
          onSaveProfile={vi.fn()}
          onToggleGlobalKeepItem={vi.fn()}
          onOpenAfkSchedule={vi.fn()}
          onOpenCombatLab={vi.fn()}
        />,
      );

      const banner = screen.getByRole("status");
      expect(banner.textContent).toContain("No bank");
      expect(banner.textContent).toContain("Original no-bank warning");

      await waitFor(() => {
        expect(mockInvoke).toHaveBeenCalledWith(
          "start_chain_sim",
          expect.objectContaining({
            req: expect.objectContaining({
              no_bank_consumables: true,
              self_supply_quantity: false,
            }),
          }),
        );
      });
    });

    it("preserves no_bank_consumables in selfSupply when picking a max-level training plan or SkillMethodsWidget row", async () => {
      const catalog = makeCatalog();
      const profile = makeProfile(catalog);
      profile.skills["MelvorBase:Smithing"] = {
        level: MAX_LIVE_SKILL_LEVEL,
        xp: standardXpForLevel(MAX_LIVE_SKILL_LEVEL),
      };

      const row: SkillRankingRow = {
        target: BRONZE_BAR_TARGET,
        target_id: "MelvorBase:BronzeBarRecipe",
        skill_id: "MelvorBase:Smithing",
        display_name: "Bronze Bar",
        icon: "",
        requirement_status: "Unlocked",
        effective_target_xp_per_hr: 2400,
        total_combined_xp_per_hr: 3800,
        step_only_xp_per_hr: 4000,
        step_only_gp_per_hr: 6000,
        true_net_gp_per_hr: 6000,
        active_hours: 1,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        death_probability: 0,
        lethal_oneshot_warning: false,
        uses_bank_stock: false,
        rank_score: 2400,
        calculator_settings: {
          mode: { TargetQuantity: 100 },
          objective: "EffectiveTargetXpPerHr",
          denominator: "WallClockMax",
          progression_mode: "Dynamic",
          afk_schedule: "Continuous",
          steady_state_hours: 24,
          preview_locked: false,
          fund_gp: true,
          no_bank_consumables: true,
        },
      };

      const cacheKey = buildRankingsCacheKey(
        {
          profile,
          skill_id: "MelvorBase:Smithing",
          objective: "EffectiveTargetXpPerHr",
          schedule_aware: false,
          preview_locked: false,
          use_bank_stock: true,
          optimize_owned_gear: true,
          include_craft_ups: false,
        },
        catalog,
      );
      setCachedRankings(cacheKey, profile.id, [row]);

      function TrainingHarness() {
        const [selected, setSelected] = useState<ChainTarget | null>(null);
        const [selection, setSelection] = useState<RankingSelection | undefined>(undefined);
        return (
          <CalculatorView
            catalog={catalog}
            profile={profile}
            syncStatus={null}
            denominator="WallClockMax"
            previewLocked={false}
            rankingSelection={selection}
            trialDepth={2000}
            automaticDepth={false}
            selectedTarget={selected}
            activeSkillId="MelvorBase:Smithing"
            widgetLayout={companionLayout}
            onSelectTarget={(next, quote) => {
              setSelected(next);
              setSelection(quote);
            }}
            onChangeProfile={vi.fn()}
            onSaveProfile={vi.fn()}
            onToggleGlobalKeepItem={vi.fn()}
            onOpenAfkSchedule={vi.fn()}
            onOpenCombatLab={vi.fn()}
          />
        );
      }

      const firstRender = render(<TrainingHarness />);

      const planBtn = await screen.findByRole("button", { name: /Open Bronze Bar/i });
      fireEvent.click(planBtn);

      const supplySelect = await screen.findByLabelText<HTMLSelectElement>("Ingredient supply");
      expect(supplySelect.value).toBe("self");
      firstRender.unmount();

      // Verify the SkillMethodsWidget selection path (:1768) preserves no_bank_consumables in selfSupply.
      const noBankCacheKey = buildRankingsCacheKey(
        {
          profile,
          skill_id: "MelvorBase:Smithing",
          objective: "EffectiveTargetXpPerHr",
          schedule_aware: false,
          preview_locked: false,
          use_bank_stock: false,
          optimize_owned_gear: true,
          include_craft_ups: false,
        },
        catalog,
      );
      setCachedRankings(noBankCacheKey, profile.id, [row]);

      function MethodsHarness() {
        const [selected, setSelected] = useState<ChainTarget | null>(BRONZE_BAR_TARGET);
        const [selection, setSelection] = useState<RankingSelection | undefined>({
          settings: row.calculator_settings!,
          skillId: "MelvorBase:Smithing",
          activity: "Bronze Bar",
          bankFirst: false,
          legacy: false,
        });
        const [layout, setLayout] = useState<PersistedWidgetLayout>(osrsLayout);
        return (
          <>
            <button type="button" onClick={() => setLayout(companionLayout)}>
              Switch to companion
            </button>
            <CalculatorView
              catalog={catalog}
              profile={profile}
              syncStatus={null}
              denominator="WallClockMax"
              previewLocked={false}
              rankingSelection={selection}
              trialDepth={2000}
              automaticDepth={false}
              selectedTarget={selected}
              activeSkillId="MelvorBase:Smithing"
              widgetLayout={layout}
              onSelectTarget={(next, quote) => {
                setSelected(next);
                setSelection(quote);
              }}
              onChangeProfile={vi.fn()}
              onSaveProfile={vi.fn()}
              onToggleGlobalKeepItem={vi.fn()}
              onOpenAfkSchedule={vi.fn()}
              onOpenCombatLab={vi.fn()}
            />
          </>
        );
      }

      render(<MethodsHarness />);
      const methodRow = screen.getByTestId("skill-method-row-MelvorBase:BronzeBarRecipe");
      fireEvent.click(methodRow);
      fireEvent.click(screen.getByRole("button", { name: "Switch to companion" }));

      const methodsSupplySelect = await screen.findByLabelText<HTMLSelectElement>(
        "Ingredient supply",
      );
      expect(methodsSupplySelect.value).toBe("self");
    });
  });

  describe("Fix 2: PlanTable & SupplyTreeTable guard per-node Use Bank First in no_bank_consumables mode", () => {
    it("PlanTable hides the bank toggle when chainRequest.no_bank_consumables is true, and enables it when false", () => {
      const catalog = makeCatalog();
      const profile = makeProfile(catalog);
      const { root, child } = makeSampleNodes();
      const report = makeReport(root, { TargetQuantity: 100 });
      const onToggleBankFirst = vi.fn();

      const { rerender } = render(
        <PlanTable
          report={report}
          profile={profile}
          catalog={catalog}
          chainRequest={makeChainRequest(profile, {
            no_bank_consumables: true,
            self_supply_quantity: false,
          })}
          previewLocked={false}
          nodeOverrides={{ [child.node_path_key]: { use_bank_first: true } }}
          keepByproducts={[]}
          autoEquippingPathKey={null}
          onAutoEquipNode={vi.fn()}
          onSwapSource={vi.fn()}
          onToggleBankFirst={onToggleBankFirst}
          onToggleKeepByproduct={vi.fn()}
          onChangeConsumableMode={vi.fn()}
          onSavePreferredSource={vi.fn()}
          onOpenCombatLab={vi.fn()}
          onInspectNodeStats={vi.fn()}
          reportMatchesRequest
        />,
      );

      expect(screen.queryByRole("button", { name: /Use banked Copper Ore first/i })).toBeNull();

      rerender(
        <PlanTable
          report={report}
          profile={profile}
          catalog={catalog}
          chainRequest={makeChainRequest(profile, {
            no_bank_consumables: false,
            self_supply_quantity: false,
          })}
          previewLocked={false}
          nodeOverrides={{ [child.node_path_key]: { use_bank_first: true } }}
          keepByproducts={[]}
          autoEquippingPathKey={null}
          onAutoEquipNode={vi.fn()}
          onSwapSource={vi.fn()}
          onToggleBankFirst={onToggleBankFirst}
          onToggleKeepByproduct={vi.fn()}
          onChangeConsumableMode={vi.fn()}
          onSavePreferredSource={vi.fn()}
          onOpenCombatLab={vi.fn()}
          onInspectNodeStats={vi.fn()}
          reportMatchesRequest
        />,
      );

      const bankBtn = screen.getByRole("button", { name: /Use banked Copper Ore first/i });
      expect(bankBtn).toHaveAttribute("aria-pressed", "true");
      fireEvent.click(bankBtn);
      expect(onToggleBankFirst).toHaveBeenCalledWith(child, false);
    });

    it("SupplyTreeTable disables Use Bank First with aria-pressed=false and tooltip when no_bank_consumables is true", () => {
      const catalog = makeCatalog();
      const profile = makeProfile(catalog);
      const { root, child } = makeSampleNodes();
      const report = makeReport(root, { TargetQuantity: 100 });
      const onToggleBankFirst = vi.fn();

      const { rerender } = render(
        <SupplyTreeTable
          report={report}
          profile={profile}
          catalog={catalog}
          chainRequest={makeChainRequest(profile, {
            no_bank_consumables: true,
            self_supply_quantity: false,
          })}
          previewLocked={false}
          nodeOverrides={{ [child.node_path_key]: { use_bank_first: true } }}
          keepByproducts={[]}
          autoEquippingPathKey={null}
          onAutoEquipNode={vi.fn()}
          onSwapSource={vi.fn()}
          onToggleBankFirst={onToggleBankFirst}
          onToggleKeepByproduct={vi.fn()}
          onChangeConsumableMode={vi.fn()}
          onSavePreferredSource={vi.fn()}
          onOpenCombatLab={vi.fn()}
          onInspectNodeStats={vi.fn()}
          reportMatchesRequest
        />,
      );

      const childRow = screen.getByTestId(`tree-row-${child.node_path_key}`);
      const btn = within(childRow).getByRole("button", { name: /Use Bank First/i });
      expect(btn).toBeDisabled();
      expect(btn).toHaveAttribute("aria-pressed", "false");
      expect(btn.getAttribute("title")).toMatch(/self-supply|no-bank/i);
      fireEvent.click(btn);
      expect(onToggleBankFirst).not.toHaveBeenCalled();

      // Re-render with no_bank_consumables=false to verify normal behavior.
      rerender(
        <SupplyTreeTable
          report={report}
          profile={profile}
          catalog={catalog}
          chainRequest={makeChainRequest(profile, {
            no_bank_consumables: false,
            self_supply_quantity: false,
          })}
          previewLocked={false}
          nodeOverrides={{ [child.node_path_key]: { use_bank_first: true } }}
          keepByproducts={[]}
          autoEquippingPathKey={null}
          onAutoEquipNode={vi.fn()}
          onSwapSource={vi.fn()}
          onToggleBankFirst={onToggleBankFirst}
          onToggleKeepByproduct={vi.fn()}
          onChangeConsumableMode={vi.fn()}
          onSavePreferredSource={vi.fn()}
          onOpenCombatLab={vi.fn()}
          onInspectNodeStats={vi.fn()}
          reportMatchesRequest
        />,
      );

      const enabledBtn = within(screen.getByTestId(`tree-row-${child.node_path_key}`)).getByRole(
        "button",
        { name: /Use Bank First/i },
      );
      expect(enabledBtn).not.toBeDisabled();
      expect(enabledBtn).toHaveAttribute("aria-pressed", "true");
      fireEvent.click(enabledBtn);
      expect(onToggleBankFirst).toHaveBeenCalledWith(child, false);

      // A node whose active source is explicitly UseBankStock keeps aria-pressed=true even if noBank is true.
      const bankSourceChild: NodeReport = { ...child, source_kind: "UseBankStock" };
      const bankSourceRoot: NodeReport = { ...root, children: [bankSourceChild] };
      rerender(
        <SupplyTreeTable
          report={makeReport(bankSourceRoot, { TargetQuantity: 100 })}
          profile={profile}
          catalog={catalog}
          chainRequest={makeChainRequest(profile, { no_bank_consumables: true })}
          previewLocked={false}
          nodeOverrides={{}}
          keepByproducts={[]}
          autoEquippingPathKey={null}
          onAutoEquipNode={vi.fn()}
          onSwapSource={vi.fn()}
          onToggleBankFirst={onToggleBankFirst}
          onToggleKeepByproduct={vi.fn()}
          onChangeConsumableMode={vi.fn()}
          onSavePreferredSource={vi.fn()}
          onOpenCombatLab={vi.fn()}
          onInspectNodeStats={vi.fn()}
          reportMatchesRequest
        />,
      );
      const bankStockBtn = within(
        screen.getByTestId(`tree-row-${bankSourceChild.node_path_key}`),
      ).getByRole("button", { name: /Use Bank First/i });
      expect(bankStockBtn).toBeDisabled();
      expect(bankStockBtn).toHaveAttribute("aria-pressed", "true");
    });
  });

  describe("Fix 3: SkillMethodsWidget blocked combat row rate & safety badge", () => {
    it("hides 0.0 k/h rate and 'No deaths sampled' badge on blocked fast-screen combat rows while keeping them on unblocked rows", () => {
      const catalog = makeCatalog();
      const profile = makeProfile(catalog);

      const blockedRow: SkillRankingRow = {
        target: {
          Combat: {
            EnemyInArea: {
              enemy_id: "MelvorBase:BlockedBoss",
              area_id: "MelvorBase:BossArea",
            },
          },
        },
        target_id: "MelvorBase:BlockedBoss",
        skill_id: "MelvorBase:Combat",
        display_name: "Blocked Boss",
        icon: "",
        requirement_status: "Unlocked",
        effective_target_xp_per_hr: 0,
        total_combined_xp_per_hr: 0,
        step_only_xp_per_hr: 0,
        step_only_gp_per_hr: 0,
        true_net_gp_per_hr: 0,
        active_hours: 0,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        kills_per_hr: 0,
        death_probability: 0,
        lethal_oneshot_warning: false,
        blocked_reason: "Cannot damage enemy with current gear",
        rank_score: 0,
      };

      const safeRow: SkillRankingRow = {
        target: {
          Combat: {
            EnemyInArea: {
              enemy_id: "MelvorBase:SafeGoblin",
              area_id: "MelvorBase:GoblinCamp",
            },
          },
        },
        target_id: "MelvorBase:SafeGoblin",
        skill_id: "MelvorBase:Combat",
        display_name: "Safe Goblin",
        icon: "",
        requirement_status: "Unlocked",
        effective_target_xp_per_hr: 18000,
        total_combined_xp_per_hr: 24000,
        step_only_xp_per_hr: 18000,
        step_only_gp_per_hr: 5000,
        true_net_gp_per_hr: 5000,
        active_hours: 1,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        kills_per_hr: 42.5,
        death_probability: 0,
        lethal_oneshot_warning: false,
        blocked_reason: null,
        rank_score: 18000,
      };

      const lethalBlockedRow: SkillRankingRow = {
        target: {
          Combat: {
            EnemyInArea: {
              enemy_id: "MelvorBase:LethalBlockedDragon",
              area_id: "MelvorBase:DragonDen",
            },
          },
        },
        target_id: "MelvorBase:LethalBlockedDragon",
        skill_id: "MelvorBase:Combat",
        display_name: "Lethal Blocked Dragon",
        icon: "",
        requirement_status: "Unlocked",
        effective_target_xp_per_hr: 0,
        total_combined_xp_per_hr: 0,
        step_only_xp_per_hr: 0,
        step_only_gp_per_hr: 0,
        true_net_gp_per_hr: 0,
        active_hours: 0,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        kills_per_hr: 0,
        death_probability: 0,
        lethal_oneshot_warning: true,
        blocked_reason: "Enemy max hit exceeds safe threshold",
        rank_score: 0,
      };

      const cacheKey = buildRankingsCacheKey(
        {
          profile,
          skill_id: "MelvorBase:Combat",
          objective: "EffectiveTargetXpPerHr",
          schedule_aware: false,
          preview_locked: false,
          use_bank_stock: true,
          optimize_owned_gear: true,
          include_craft_ups: false,
        },
        catalog,
      );
      setCachedRankings(cacheKey, profile.id, [blockedRow, safeRow, lethalBlockedRow]);

      render(
        <SkillMethodsWidget
          catalog={catalog}
          profile={profile}
          previewLocked={false}
          activeSkillId="MelvorBase:Attack"
          selectedTarget={null}
          onSelectTarget={vi.fn()}
          mode="SteadyState"
          onChangeMode={vi.fn()}
          objective="EffectiveTargetXpPerHr"
          report={null}
        />,
      );

      // Blocked fast-screen row: shows blocked reason, "—" in Rate column, and NO "no deaths sampled" badge.
      const blockedTr = screen.getByTestId("skill-method-row-MelvorBase:BlockedBoss");
      expect(blockedTr.textContent).toContain("Cannot damage enemy with current gear");
      expect(blockedTr.textContent).not.toMatch(/no deaths sampled/i);
      expect(blockedTr.textContent).not.toMatch(/0\.0\s*k\/h/i);
      const blockedCells = within(blockedTr).getAllByRole("cell");
      expect(blockedCells[2].textContent?.trim()).toBe("—");

      // Safe unblocked row: shows rate and "Preliminary · no deaths sampled" badge.
      const safeTr = screen.getByTestId("skill-method-row-MelvorBase:SafeGoblin");
      expect(safeTr.textContent).toContain("Preliminary · no deaths sampled");
      const safeCells = within(safeTr).getAllByRole("cell");
      expect(safeCells[2].textContent).toContain("43");
      expect(safeCells[2].textContent).toContain("k/h");

      // Blocked row with lethal_oneshot_warning: still shows Hit risk badge, but Rate column is "—".
      const lethalTr = screen.getByTestId("skill-method-row-MelvorBase:LethalBlockedDragon");
      expect(lethalTr.textContent).toContain("Hit risk");
      expect(lethalTr.textContent).not.toMatch(/no deaths sampled/i);
      expect(lethalTr.textContent).not.toMatch(/0\.0\s*k\/h/i);
      const lethalCells = within(lethalTr).getAllByRole("cell");
      expect(lethalCells[2].textContent?.trim()).toBe("—");
    });
  });
});
