import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import companionCss from "../../companion.css?raw";

import { WidgetGrid } from "../../components/WidgetGrid";
import { AfkTimelineTab } from "../calculator/AfkTimelineTab";
import { CalculatorView } from "../calculator/CalculatorView";
import { CompanionGoal } from "../calculator/CompanionGoal";
import { PinBaselineBar } from "../calculator/PinBaselineBar";
import { PlanComparison } from "../calculator/PlanComparison";
import { SourceDropdown } from "../calculator/SourceDropdown";
import { StepGp } from "../calculator/StepGp";
import { SupplyTreeTable, sourceKindToAutoEquipTarget } from "../calculator/SupplyTreeTable";
import { TargetPicker } from "../calculator/TargetPicker";
import { writePlan } from "../calculator/savedPlan";
import { CombatLabView } from "../combat/CombatLabView";
import { slayerAlternatives, slayerComparison } from "../combat/slayerPolicies";
import { GuideResults } from "../planner/GuideResults";
import { MasteryIngredients } from "../planner/MasteryIngredients";
import { RouteResults } from "../planner/RouteResults";
import { LoadoutBuilder } from "../profile/LoadoutBuilder";
import { OwnedItemsPanel } from "../profile/OwnedItemsPanel";
import { SaveImportModal } from "../profile/SaveImportModal";
import { UnlocksPanel } from "../profile/UnlocksPanel";
import { MasteryRushPanel } from "../rankings/MasteryRushPanel";
import { QuestsView } from "../quests/QuestsView";
import { SeedFinderView } from "../seeds/SeedFinderView";
import type { GuideReport, PlannerReport } from "../../lib/planner";
import { buildProfileCatalogFingerprint, clearSimCache } from "../../lib/simCache";
import { loadWidgetLayout } from "../../lib/widgetLayout";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  type AfkScheduleReport,
  type CatalogIndexDto,
  type ChainRequest,
  type ChainSimulationReport,
  type CombatLabReport,
  type CombatLabRequest,
  type ItemSummaryDto,
  type MasteryRushReport,
  type NodeReport,
  type PlayerProfile,
  type QuestProgressionReport,
  type SaveImportDto,
  type AlternativePreview,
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

function makeItem(
  id: string,
  displayName: string,
  sellsForGp = 10,
  extra: Partial<ItemSummaryDto> = {},
): ItemSummaryDto {
  return {
    id,
    display_name: displayName,
    description: "",
    icon_url: null,
    sells_for: { currency_id: "MelvorBase:GoldPieces", quantity: sellsForGp },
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

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    skills: [
      { id: "MelvorBase:Farming", display_name: "Farming", icon_url: null, category: "NonCombat", is_combat: false, requirements: [] },
      { id: "MelvorBase:Fishing", display_name: "Fishing", icon_url: null, category: "NonCombat", is_combat: false, requirements: [] },
      { id: "MelvorBase:Smithing", display_name: "Smithing", icon_url: null, category: "NonCombat", is_combat: false, requirements: [] },
      { id: "MelvorBase:Cooking", display_name: "Cooking", icon_url: null, category: "NonCombat", is_combat: false, requirements: [] },
      { id: "MelvorBase:Hunting", display_name: "Hunting", icon_url: null, category: "NonCombat", is_combat: false, requirements: [] },
      { id: "MelvorBase:Slayer", display_name: "Slayer", icon_url: null, category: "Combat", is_combat: true, requirements: [] },
      { id: "MelvorBase:Attack", display_name: "Attack", icon_url: null, category: "Combat", is_combat: true, requirements: [] },
    ],
    items: [
      makeItem("MelvorBase:BronzeBar", "Bronze Bar", 50),
      makeItem("MelvorBase:CopperOre", "Copper Ore", 10),
      makeItem("MelvorBase:RawLobster", "Raw Lobster", 40),
      makeItem("MelvorBase:Onion", "Onion", 15),
      makeItem("MelvorBase:OnionSeed", "Onion Seed", 5),
      makeItem("MelvorBase:GoblinLoot", "Goblin Loot", 200),
      makeItem("MelvorBase:RareGem", "Rare Gem", 500),
      makeItem("MelvorBase:CombatPotionI", "Combat Potion I", 30, {
        is_consumable: true,
        is_toolbelt: true,
        toolbelt_slot: "MelvorBase:Potion",
      }),
    ],
    recipes: [
      {
        id: "MelvorBase:BronzeBar",
        display_name: "Bronze Bar",
        skill_id: "MelvorBase:Smithing",
        kind: "artisan",
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Smithing",
              recipe_id: "MelvorBase:BronzeBar",
              alternative_reward_mode_id: null,
            },
          },
        },
        icon_url: null,
        category: null,
        product_item_ids: ["MelvorBase:BronzeBar"],
        ingredient_item_ids: [],
        base_experience: 10,
        base_interval: 2,
        requirements: [],
      },
      {
        id: "MelvorBase:LobsterSpot",
        display_name: "Lobster Spot",
        skill_id: "MelvorBase:Fishing",
        kind: "fishing",
        target: {
          SkillAction: {
            Fishing: {
              recipe_id: "MelvorBase:LobsterSpot",
              priority_product_id: "MelvorBase:RawLobster",
            },
          },
        },
        icon_url: null,
        category: null,
        product_item_ids: ["MelvorBase:RawLobster"],
        ingredient_item_ids: [],
        base_experience: 20,
        base_interval: 3,
        requirements: [],
      },
    ],
    enemies: [
      {
        id: "MelvorBase:GoblinA",
        display_name: "Goblin",
        icon_url: null,
        levels: { Attack: 5 },
        damage_type: "Melee",
        element: null,
        area_ids: ["MelvorBase:GoblinCamp"],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:GoblinB",
        display_name: "Goblin",
        icon_url: null,
        levels: { Attack: 8 },
        damage_type: "Melee",
        element: null,
        area_ids: ["MelvorBase:GoblinCamp"],
        drop_item_ids: [],
        requirements: [],
      },
    ],
    combat_areas: [
      {
        id: "MelvorBase:GoblinCamp",
        display_name: "Goblin Camp",
        icon_url: null,
        category: "Combat",
        difficulty: "Easy",
        darkness: 0,
        enemies: ["MelvorBase:GoblinA", "MelvorBase:GoblinB"],
        unlock_requirements: [],
      },
    ],
    dungeons: [],
    slayer_masters: [
      {
        id: "MelvorBase:EasyMaster",
        display_name: "Easy Master",
        icon_url: null,
        areas: ["MelvorBase:GoblinCamp"],
        enemy_ids: ["MelvorBase:GoblinA", "MelvorBase:GoblinB"],
        base_task_length: 10,
        reward_currency: "MelvorBase:SlayerCoins",
        block_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 100 },
        reroll_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 20 },
        block_slot_count: 2,
        block_slot_requirements: [],
        unlock_requirements: [],
      },
    ],
    currencies: [
      { id: "MelvorBase:GoldPieces", display_name: "Gold Pieces", display_name_short: "GP", icon_url: null, display_priority: 1 },
      { id: "MelvorBase:SlayerCoins", display_name: "Slayer Coins", display_name_short: "SC", icon_url: null, display_priority: 2 },
    ],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [
      { id: "MelvorBase:Potion", display_name: "Potion", skill_id: null, fits_type: "Potion", unlock_requirements: [] },
    ],
    attack_stances: [],
    weapon_types: [],
    prayers: [],
    prayer_slots: [],
    magic_spells: [],
    imbuements: [],
    shop_categories: [],
    shop_purchases: [],
    mastery_guild_ranks: [],
    mastery_guild_bonuses: [],
    astrology_constellations: [],
    astrology_nodes: [],
    agility_techniques: [],
    agility_courses: [],
    agility_obstacles: [],
    thieving_distractions: [],
    thieving_heist_bonuses: [],
    hunting_animals: [
      {
        id: "MelvorBase:Rabbit",
        display_name: "Rabbit",
        icon_url: null,
        location: "Forest",
        log_to_journal: true,
        preferred_bait: null,
        trap_type: null,
        enable_trapless: true,
        requirements: [],
      },
    ],
    farming_categories: [],
    farming_plots: [],
    ranching_lands: [],
    ranching_enclosures: [],
    ranching_enclosure_upgrades: [],
    ranching_animals: [],
    ranching_animal_variants: [],
    day_segments: [],
    weather_types: [],
    quests: [],
    pets: [],
    artisan_reward_modes: [],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 8,
      live_items: 8,
      stripped_items: [],
      reachability_iterations: 1,
      raw_bonfires: 0,
      live_bonfires: 0,
      raw_shop_purchases: 0,
      live_shop_purchases: 0,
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
      raw_artisan_recipes: 1,
      live_artisan_recipes: 1,
      raw_equipment_slots: 0,
      live_equipment_slots: 0,
      raw_prayer_slots: 0,
      live_prayer_slots: 0,
      raw_farming_categories: 0,
      live_farming_categories: 0,
    },
    fingerprint: {
      melvor_base_md5: "wave4-md5",
      binary_size: 1000,
      binary_mtime_secs: 1700000000,
      pck_entry_count: 10,
    },
  };
}

function makeNode(overrides: Partial<NodeReport> = {}): NodeReport {
  return {
    node_path: ["MelvorBase:BronzeBar"],
    node_path_key: "MelvorBase:BronzeBar",
    item_id: "MelvorBase:BronzeBar",
    display_name: "Bronze Bar",
    is_self_sustain_consumable: false,
    source_id: "recipe:MelvorBase:Smithing:MelvorBase:BronzeBar",
    source_label: "Smelt Bronze Bar",
    source_kind: {
      Recipe: { skill_id: "MelvorBase:Smithing", recipe_id: "MelvorBase:BronzeBar" },
    },
    skill_id: "MelvorBase:Smithing",
    selection_reason: "AutoOptimized",
    requirement_status: "Unlocked",
    cycle_detected: false,
    qty_demanded: 100,
    qty_from_bank: 0,
    qty_from_side_drops: 0,
    qty_farmed: 100,
    qty_produced: 100,
    actions_completed: 100,
    active_hours: 1,
    passive_wall_hours: 0,
    passive_slots_allocated: 0,
    direct_gp_cost: 0,
    banked_gp_cost: 0,
    non_self_farmed_consumable_gp_cost: 0,
    xp_by_skill: { "MelvorBase:Smithing": 1000 },
    byproducts_produced: {},
    drops: [],
    consumables: [],
    shared_stock_items: [],
    death_probability: 0,
    lethal_oneshot_warning: false,
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    children: [],
    ...overrides,
  };
}

function makeChainReport(overrides: Partial<ChainSimulationReport> = {}): ChainSimulationReport {
  const root = overrides.root ?? makeNode();
  return {
    stage: 2,
    trials_completed: 500,
    target: { Item: { item_id: "MelvorBase:BronzeBar" } },
    mode: { TargetQuantity: 100 },
    denominator: "ActiveTime",
    objective: "TrueNetGpPerHr",
    target_skill_id: "MelvorBase:Smithing",
    any_cycle_detected: false,
    output_quantity: 100,
    active_hours: 1,
    passive_wall_hours: 0,
    denominator_hours: 1,
    output_gp: 5000,
    byproduct_gp: 0,
    direct_gp: 0,
    banked_gp: 0,
    gp_non_self_farmed_consumables: 0,
    raw_farmed_inputs_gp: 0,
    opportunity_cost_margin_total: 0,
    true_net_gp_per_hr: 5000,
    effective_target_xp_per_hr: 1000,
    total_combined_xp_per_hr: 1000,
    xp_by_skill: { "MelvorBase:Smithing": 1000 },
    xp_per_hr_by_skill: { "MelvorBase:Smithing": 1000 },
    step_only_xp_per_hr: 1000,
    step_only_gp_per_hr: 5000,
    opportunity_cost_margin_per_hr: 0,
    net_surplus_byproducts: {},
    side_drops_credited: {},
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    death_probability: 0,
    lethal_oneshot_warning: false,
    time_hours_dist: { mean: 1, min: 1, p10: 1, p50: 1, p90: 1, max: 1, sample_count: 500, histogram: [] },
    net_gp_per_hr_dist: { mean: 5000, min: 5000, p10: 5000, p50: 5000, p90: 5000, max: 5000, sample_count: 500, histogram: [] },
    target_xp_per_hr_dist: { mean: 1000, min: 1000, p10: 1000, p50: 1000, p90: 1000, max: 1000, sample_count: 500, histogram: [] },
    total_xp_per_hr_dist: { mean: 1000, min: 1000, p10: 1000, p50: 1000, p90: 1000, max: 1000, sample_count: 500, histogram: [] },
    food_per_hr_dist: { mean: 0, min: 0, p10: 0, p50: 0, p90: 0, max: 0, sample_count: 500, histogram: [] },
    root,
    displaced_farming_plots: [],
    displaced_ranching_lands: [],
    warnings: [],
    ...overrides,
  };
}

function makeChainRequest(
  profile: PlayerProfile,
  overrides: Partial<ChainRequest> = {},
): ChainRequest {
  return {
    profile,
    target: { Item: { item_id: "MelvorBase:BronzeBar" } },
    mode: { TargetQuantity: 100 },
    denominator: "ActiveTime",
    objective: "TrueNetGpPerHr",
    preview_locked: false,
    progression_mode: "Dynamic",
    keep_byproducts: [],
    afk_schedule: "Continuous",
    stage1_trials: 150,
    stage2_trials: 500,
    ...overrides,
  };
}

describe("Wave 4 frontend views & styles P2/hardening regressions", () => {
  beforeEach(() => {
    clearSimCache();
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockListen.mockResolvedValue(() => {});
  });

  it("R16-F5: GuideResults renders passive hours with 'passive' label and preserves <details> toggle across re-renders", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Tester", catalog);
    const guide: GuideReport = {
      is_preview: false,
      elapsed_ms: 10,
      synergy_highlights: [],
      unlock_summary: [],
      shadow_price_top_items: [],
      targets: { "MelvorBase:Farming": 10 },
      already_complete: {},
      allow_sell_surplus: false,
      use_bank_stock: true,
      fastest: {
        label: "Fastest",
        is_preview: false,
        total_hours: 4,
        active_hours: 0,
        passive_hours: 4,
        route: {
          label: "Farming route",
          upgrades: [],
          hours: 4,
          p10: 4,
          p90: 4,
          completed: 5,
          trials: 5,
          manual_switches: 1,
          check_ins: 1,
          wait_hours: 0,
          setup_hours: 0,
          next_interaction_hours: 4,
          final_levels: { "MelvorBase:Farming": 10 },
          steps: [
            {
              skill_id: "MelvorBase:Farming",
              activity_id: "farm:onion",
              label: "Grow Onions",
              start_hours: 0,
              finish_hours: 4,
              active_hours: 0,
              passive_hours: 4,
              wait_hours: 0,
              actions: 1,
              next_interaction_hours: 4,
              inputs: {},
              outputs: { "MelvorBase:Onion": 20 },
              leftovers: {},
              currencies_spent: {},
              currencies_gained: {},
              xp_by_skill: { "MelvorBase:Farming": 500 },
              setup_key: "",
              bank_withdrawals: {},
              complete: true,
            },
          ],
          phases: [{ kind: "Execute", label: "Farming", start: 0, end: 1 }],
          buffers: [],
          crafts: [],
          warnings: [],
        },
        macro_phases: [
          {
            id: "phase-farm",
            title: "Farming Phase",
            kind: "Execute",
            summary: "Grow onions",
            start_hours: 0,
            finish_hours: 4,
            duration_hours: 4,
            active_step_start: 0,
            active_step_end: 1,
            skills_advanced: { "MelvorBase:Farming": [1, 10] },
            target_checkpoints: {},
            unlocks_gained: [],
            passive_directives: [],
            synergies: [],
          },
        ],
        unlock_summary: [],
        passive_summary: [],
        synergy_highlights: [],
      },
    };
    const report: PlannerReport = {
      deep: true,
      evaluated: 1,
      validated: 5,
      fastest: null,
      fewer_switches: null,
      rejected: [],
      warnings: [],
      alternatives: [],
      combat: [],
      guide,
    };

    const onReanchor = vi.fn();
    const { container, rerender } = render(
      <GuideResults
        catalog={catalog}
        profile={profile}
        report={report}
        guide={guide}
        pinnedRecord={null}
        isRefining={false}
        onReanchor={onReanchor}
      />,
    );

    expect(screen.getByText(/4h\s+passive/i)).toBeInTheDocument();

    const details = container.querySelector("details.guide-phase") as HTMLDetailsElement;
    expect(details).toBeTruthy();
    expect(details.open).toBe(true);

    // Collapse the details element as a user would
    details.open = false;
    fireEvent(details, new Event("toggle"));

    // Parent re-render with updated prop must NOT reset the user's collapse state
    rerender(
      <GuideResults
        catalog={catalog}
        profile={{ ...profile }}
        report={report}
        guide={guide}
        pinnedRecord={null}
        isRefining={true}
        onReanchor={onReanchor}
      />,
    );

    const detailsAfter = container.querySelector("details.guide-phase") as HTMLDetailsElement;
    expect(detailsAfter.open).toBe(false);
  });

  it("R16-F5: RouteResults CombatComparison preserves <details> toggle across parent re-renders", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p1", "Tester", catalog);
    const setup = {
      label: "Current Setup",
      feasible: true,
      loadout: createEmptySkillLoadout(),
      validation: {
        trials: 5,
        deaths: 0,
        hit_deaths: 0,
        food_deaths: 0,
        stalled: 0,
        depleted: 0,
        covered: 5,
        coverage: 1,
        coverage_low: 0.9,
        coverage_high: 1,
        average_kills: 100,
        average_clears: 0,
        average_elapsed_hours: 1,
        lethal_hit_warning: false,
        unavailable: 0,
        average_xp_by_skill: {},
      },
      calibration: {
        trials: 5,
        deaths: 0,
        hit_deaths: 0,
        food_deaths: 0,
        stalled: 0,
        depleted: 0,
        covered: 5,
        coverage: 1,
        coverage_low: 0.9,
        coverage_high: 1,
        average_kills: 100,
        average_clears: 0,
        average_elapsed_hours: 1,
        lethal_hit_warning: false,
        unavailable: 0,
        average_xp_by_skill: {},
      },
      recommended_stock: { items: {}, prayer_points: 0 },
      mean_stock: { items: {}, prayer_points: 0 },
      additional_stock: { items: {}, prayer_points: 0 },
      used_final_holdout: false,
      actionable_reasons: [],
    };
    const report: PlannerReport = {
      deep: true,
      evaluated: 1,
      validated: 5,
      fastest: null,
      fewer_switches: null,
      rejected: ["Missing level"],
      warnings: [],
      alternatives: [],
      combat: [setup],
    };

    const { container, rerender } = render(
      <RouteResults catalog={catalog} profile={profile} report={report} />,
    );
    const fightDetails = container.querySelector("details.route-fight") as HTMLDetailsElement;
    expect(fightDetails).toBeTruthy();
    const initialOpen = fightDetails.open;

    // Flip open state as a user would
    fightDetails.open = !initialOpen;
    fireEvent(fightDetails, new Event("toggle"));

    rerender(<RouteResults catalog={catalog} profile={{ ...profile }} report={report} />);
    expect((container.querySelector("details.route-fight") as HTMLDetailsElement).open).toBe(!initialOpen);
  });

  it("R16-F6 & R16-F7: GuideResults & MasteryIngredients are React.memo-wrapped and MasteryIngredients re-focuses/selects fallback textarea on repeat failed copies", async () => {
    expect((GuideResults as unknown as { $$typeof?: symbol }).$$typeof).toBe(Symbol.for("react.memo"));
    expect((MasteryIngredients as unknown as { $$typeof?: symbol }).$$typeof).toBe(Symbol.for("react.memo"));

    const catalog = makeCatalog();
    const writeText = vi.fn().mockRejectedValue(new Error("Clipboard denied"));
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    const rush: MasteryRushReport = {
      skill_id: "MelvorBase:Cooking",
      skill_name: "Cooking",
      total_points: 100,
      earned_points: 0,
      earned_percent: 0,
      completed_task_count: 0,
      total_task_count: 1,
      has_saved_task_progress: false,
      all_ranks: [],
      points_needed: 10,
      can_reach_target: true,
      total_rush_hours: 1,
      rush_points_gained: 10,
      recommended_steps: [
        {
          task_id: "t1",
          category_id: "cat1",
          category_name: "Cooking",
          points: 10,
          title: "Cook Onion",
          detail: "Cook 10 Onions",
          current_progress: 0,
          target_progress: 10,
          remaining_progress: 10,
          status: "Ready",
          progress_per_hour: 10,
          estimated_hours: 1,
          incremental_hours: 1,
          points_per_hour: 10,
          hours_per_point: 0.1,
          includes_upstream_crafting: true,
          upstream_time_share: 0.5,
          in_recommended_plan: true,
          cumulative_hours: 1,
          cumulative_points: 10,
          prep_steps: [
            {
              kind: "gather",
              depth: 0,
              item_id: "MelvorBase:MysteryHerb",
              item_name: "",
              source_label: "Gather Mystery Herb",
              skill_id: "MelvorBase:Farming",
              skill_name: "Farming",
              icon: "",
              qty_needed: 5,
              qty_to_produce: 5,
              qty_from_bank: 0,
              hours: 0.5,
              gp_cost: 0,
              is_passive: false,
              target: null,
            },
          ],
          bank_inputs: [],
        },
      ],
      all_tasks: [],
    };

    render(<MasteryIngredients catalog={catalog} rush={rush} useBank partial={false} />);
    const copyBtn = screen.getByRole("button", { name: /Copy missing/i });

    fireEvent.click(copyBtn);
    const textarea = (await screen.findByLabelText(/Copy missing ingredients manually/i)) as HTMLTextAreaElement;
    expect(textarea.value).toContain("Mystery Herb");

    const focusSpy = vi.spyOn(textarea, "focus");
    const selectSpy = vi.spyOn(textarea, "select");
    copyBtn.focus();
    fireEvent.click(copyBtn);

    await waitFor(() => {
      expect(focusSpy).toHaveBeenCalled();
      expect(selectSpy).toHaveBeenCalled();
    });
  });

  it("R17-F7: CalculatorView does not leak persisted selfSupply=true outside Companion quantity/non-combat-level modes", async ({
    onTestFinished,
  }) => {
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => storage.set(k, v),
      removeItem: (k: string) => storage.delete(k),
    });
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-self", "SelfTest", catalog);
    const target = { Item: { item_id: "MelvorBase:BronzeBar" } } as const;
    writePlan(profile.id, {
      target,
      mode: { TargetQuantity: 50 },
      selfSupply: true,
      fingerprint: catalog.fingerprint!.melvor_base_md5,
      loadoutFingerprint: buildProfileCatalogFingerprint(profile, catalog),
      objective: "TrueNetGpPerHr",
      progressionMode: "Dynamic",
      keepByproducts: [],
      nodeOverrides: {},
      denominator: "ActiveTime",
      previewLocked: false,
      trialDepth: 2000,
      baseline: null,
    });

    const requests: ChainRequest[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args: { req?: ChainRequest }) => {
      if (cmd === "start_chain_sim" && args?.req) {
        requests.push(args.req);
        return { job_id: requests.length };
      }
      return null;
    });

    // Standard (non-Companion) layout: CompanionGoal's Ingredient supply select is not mounted,
    // so persisted selfSupply=true must NOT trap the user with hidden no_bank_consumables: true.
    render(
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        denominator="ActiveTime"
        previewLocked={false}
        trialDepth={2000}
        rememberPlan
        widgetLayout={loadWidgetLayout("osrsSplit")}
        selectedTarget={target}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );

    await waitFor(() => expect(requests.length).toBeGreaterThan(0));
    expect(requests[0].no_bank_consumables).toBeUndefined();
    expect(requests[0].self_supply_quantity).toBe(false);
  });

  it("R17-F8: sourceKindToAutoEquipTarget preserves Fishing priority_product_id & Artisan alternative_reward_mode_id at root, and SupplyTreeTable Drop Pool Gross Loot Value uses optimistic effectiveKept", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-st", "TreeTest", catalog);

    const fishingRoot = makeNode({
      node_path: ["MelvorBase:LobsterSpot"],
      item_id: "MelvorBase:SomeOtherItem",
      source_kind: { Gathering: { skill_id: "MelvorBase:Fishing", recipe_id: "MelvorBase:LobsterSpot" } },
    });
    const fishingTarget = {
      SkillAction: {
        Fishing: { recipe_id: "MelvorBase:LobsterSpot", priority_product_id: "MelvorBase:RawLobster" },
      },
    } as const;
    expect(sourceKindToAutoEquipTarget(fishingRoot, catalog, fishingTarget)).toEqual({
      SkillAction: {
        Fishing: { recipe_id: "MelvorBase:LobsterSpot", priority_product_id: "MelvorBase:RawLobster" },
      },
    });
    // Sub-node (node_path.length > 1) must NOT inherit root's priority_product_id
    const fishingChild = makeNode({
      node_path: ["Root", "MelvorBase:LobsterSpot"],
      item_id: "MelvorBase:CopperOre",
      source_kind: { Gathering: { skill_id: "MelvorBase:Fishing", recipe_id: "MelvorBase:LobsterSpot" } },
    });
    expect(sourceKindToAutoEquipTarget(fishingChild, catalog, fishingTarget)).toEqual({
      SkillAction: {
        Fishing: { recipe_id: "MelvorBase:LobsterSpot", priority_product_id: "MelvorBase:CopperOre" },
      },
    });

    const artisanRoot = makeNode({
      node_path: ["MelvorBase:BronzeBar"],
      source_kind: { Recipe: { skill_id: "MelvorBase:Smithing", recipe_id: "MelvorBase:BronzeBar" } },
    });
    const artisanTarget = {
      SkillAction: {
        Artisan: {
          skill_id: "MelvorBase:Smithing",
          recipe_id: "MelvorBase:BronzeBar",
          alternative_reward_mode_id: "MelvorBase:ScrapMode",
        },
      },
    } as const;
    expect(sourceKindToAutoEquipTarget(artisanRoot, catalog, artisanTarget)).toEqual({
      SkillAction: {
        Artisan: {
          skill_id: "MelvorBase:Smithing",
          recipe_id: "MelvorBase:BronzeBar",
          alternative_reward_mode_id: "MelvorBase:ScrapMode",
        },
      },
    });

    // Drop pool Gross Loot Value sums using optimistic effectiveKept
    const rootWithDrops = makeNode({
      drops: [
        {
          item_id: "MelvorBase:GoblinLoot",
          display_name: "Goblin Loot",
          total_qty: 10,
          qty_per_hr: 10,
          unit_gp: 100,
          total_gp: 1000,
          gp_per_hr: 1000,
          is_currency: false,
          is_openable_ev: false,
          kept: false,
          kept_globally: false,
          is_primary: false,
        },
        {
          item_id: "MelvorBase:RareGem",
          display_name: "Rare Gem",
          total_qty: 1,
          qty_per_hr: 1,
          unit_gp: 500,
          total_gp: 500,
          gp_per_hr: 500,
          is_currency: false,
          is_openable_ev: false,
          kept: false,
          kept_globally: false,
          is_primary: false,
        },
      ],
    });
    const report = makeChainReport({ root: rootWithDrops });
    const req = makeChainRequest(profile);

    render(
      <SupplyTreeTable
        report={report}
        chainRequest={req}
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        nodeOverrides={{ "MelvorBase:RareGem": { keep_byproduct: true } }}
        keepByproducts={[]}
        autoEquippingPathKey={null}
        onSwapSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
        onToggleBankFirst={vi.fn()}
        onChangeConsumableMode={vi.fn()}
        onToggleKeepByproduct={vi.fn()}
        onAutoEquipNode={vi.fn()}
        onInspectNodeStats={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );

    const dropRow = screen.getByTestId("drop-pool-row-MelvorBase:BronzeBar");
    // Rare Gem (500 GP/hr) is optimistically kept via nodeOverrides -> Gross Loot Value should be 1,000 GP/hr, not 1,500
    expect(within(dropRow).getByText(/Gross Loot Value:\s*1,000 GP\/hr/i)).toBeInTheDocument();
  });

  it("R17-F9: closed TargetPicker does not render options until opened", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-tp", "Picker", catalog);
    render(
      <TargetPicker
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        selectedTarget={null}
        onSelectTarget={vi.fn()}
        mode="SteadyState"
        onChangeMode={vi.fn()}
        progressionMode="FrozenSnapshot"
        onChangeProgressionMode={vi.fn()}
        objective="TrueNetGpPerHr"
        onChangeObjective={vi.fn()}
        onRunNow={vi.fn()}
        isRunning={false}
      />,
    );

    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    const combobox = screen.getByRole("combobox", { name: /Search target/i });
    fireEvent.focus(combobox);
    const listbox = screen.getByRole("listbox");
    expect(within(listbox).getAllByRole("option").length).toBeGreaterThan(0);
  });

  it("R17-F10: PlanComparison, PinBaselineBar, and StepGp enforce neutral rounding thresholds, stableStringify mode matching, and denom-mismatch gating", () => {
    const baseReport = makeChainReport({
      mode: { TargetLevel: { skill_id: "MelvorBase:Smithing", target_level: 50 } },
      denominator: "ActiveTime",
      denominator_hours: 2.0,
      output_gp: 1000,
      true_net_gp_per_hr: 500,
      effective_target_xp_per_hr: 1000,
    });
    // Same mode with reversed key order, tiny sub-threshold deltas (0.0001h < 1/7200, 0.2 GP/XP < 0.5)
    const curReport = makeChainReport({
      mode: { TargetLevel: { target_level: 50, skill_id: "MelvorBase:Smithing" } },
      denominator: "ActiveTime",
      denominator_hours: 2.0001,
      output_gp: 1000.2,
      true_net_gp_per_hr: 500.2,
      effective_target_xp_per_hr: 999.8,
    });

    const { container } = render(
      <PlanComparison
        baseline={{ label: "Base", report: baseReport }}
        report={curReport}
        onRestore={vi.fn()}
        onClear={vi.fn()}
      />,
    );
    expect(screen.queryByText(/Different goals/i)).not.toBeInTheDocument();
    expect(container.querySelector(".gain")).toBeNull();
    expect(container.querySelector(".loss")).toBeNull();

    // PinBaselineBar with different denominator gates rate deltas and labels clearly
    const wallReport = makeChainReport({
      mode: { TargetLevel: { target_level: 50, skill_id: "MelvorBase:Smithing" } },
      denominator: "WallClockMax",
      true_net_gp_per_hr: 9999,
      effective_target_xp_per_hr: 9999,
    });
    const pinView = render(
      <PinBaselineBar
        currentReport={wallReport}
        pinnedBaseline={{ label: "Base", report: baseReport }}
        onPinBaseline={vi.fn()}
        onClearBaseline={vi.fn()}
        onOpenHistogram={vi.fn()}
        onOpenStatInspector={vi.fn()}
        warningCount={0}
      />,
    );
    expect(within(pinView.container).getByTestId("baseline-mismatch-badge")).toHaveTextContent(
      /Denom differs/i,
    );
    expect(within(pinView.container).getByText(/Rate deltas hidden/i)).toBeInTheDocument();
    expect(within(pinView.container).queryByText(/GP\/hr/i)).not.toBeInTheDocument();

    // StepGp with sub-0.5 net GP renders neutral "—" without gain/loss color or +0 breakdown
    const tinyNode = makeNode({ earned_gp: 0.2, direct_gp_cost: 0 });
    const tinyReport = makeChainReport({ root: tinyNode, output_gp: 0, byproduct_gp: 0 });
    const stepView = render(<StepGp node={tinyNode} report={tinyReport} />);
    expect(stepView.container.textContent).toBe("—");
    expect(stepView.container.querySelector(".text-emerald-300")).toBeNull();
    expect(stepView.container.querySelector(".text-amber-300")).toBeNull();
  });

  it("Item 7: AfkTimelineTab netGpPerDayGain uses baseline_evaluation fallback, CompanionGoal ArrowUp falls back to value on empty draft, and SourceDropdown clips on scrollable ancestors & guards non-finite GP", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-7", "Seven", catalog);

    // 1. AfkTimelineTab netGpPerDayGain mirrors targetXpPerDayGain baseline_evaluation diff
    const afkReport: AfkScheduleReport = {
      schedule: "Continuous",
      cycle_hours: 24,
      blocks: [],
      total_active_hours: 24,
      total_idle_waste_hours: 0,
      idle_waste_fraction: 0,
      true_xp_per_day: 2000,
      true_total_xp_per_day: 2000,
      true_net_gp_per_day: 5000,
      xp_by_skill_per_day: {},
      passive_wall_hours_aligned: 0,
      p90_shortfall_warnings: [],
      max_death_probability: 0,
      idle_waste_saved_hours: 0,
      xp_per_day_gain: 0,
      net_gp_per_day_gain: 0, // stale/zero field overridden by baseline_evaluation diff (5000 - 3000 = +2000)
      baseline_evaluation: {
        blocks: [],
        cycle_hours: 24,
        total_active_hours: 24,
        total_idle_waste_hours: 0,
        idle_waste_fraction: 0,
        true_target_xp_per_day: 1500,
        true_total_xp_per_day: 1500,
        true_net_gp_per_day: 3000,
        xp_by_skill_per_day: {},
        passive_wall_hours_aligned: 0,
        p90_shortfall_warnings: [],
        max_death_probability: 0,
      },
    };
    const reportWithAfk = makeChainReport({ afk_schedule_report: afkReport });
    render(
      <AfkTimelineTab
        report={reportWithAfk}
        chainRequest={makeChainRequest(profile)}
        catalog={catalog}
        profile={profile}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );
    expect(screen.getByText(/\+2,000 GP\/d/)).toBeInTheDocument();

    // 2. CompanionGoal ArrowUp/ArrowDown when draft is cleared ("") falls back to `value` (42 -> 43)
    const onMode = vi.fn();
    render(
      <CompanionGoal
        catalog={catalog}
        profile={profile}
        target={{ Item: { item_id: "MelvorBase:BronzeBar" } }}
        report={makeChainReport()}
        mode={{ TargetQuantity: 42 }}
        onMode={onMode}
        selfSupply={false}
        onSupply={vi.fn()}
        onOptions={vi.fn()}
        steps={1}
        stale={false}
      />,
    );
    const qtyInput = screen.getByRole("textbox", { name: /Target quantity/i });
    fireEvent.change(qtyInput, { target: { value: "" } });
    fireEvent.keyDown(qtyInput, { key: "ArrowUp" });
    expect(onMode).toHaveBeenCalledWith({ TargetQuantity: 43 });

    // 3. SourceDropdown guards non-finite GP & closes when scrolled outside any scrollable ancestor
    const alt: AlternativePreview = {
      source_id: "recipe:MelvorBase:Smithing:MelvorBase:BronzeBar",
      label: "Smelt Bronze Bar",
      source_kind: { Recipe: { skill_id: "MelvorBase:Smithing", recipe_id: "MelvorBase:BronzeBar" } },
      requirement_status: "Unlocked",
      cycle_detected: false,
      is_current_selection: false,
      true_net_gp_per_hr: Number.POSITIVE_INFINITY,
      effective_target_xp_per_hr: 1000,
      total_combined_xp_per_hr: 1000,
      denominator_hours: 1,
      active_hours: 1,
      passive_wall_hours: 0,
      death_probability: 0,
      delta: {
        delta_time_hours: 0,
        delta_active_hours: 0,
        delta_passive_hours: 0,
        delta_net_gp_per_hr: 0,
        delta_target_xp_per_hr: 0,
        delta_total_xp_per_hr: 0,
        delta_death_probability: 0,
        delta_death_pct: 0,
      },
    };
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "preview_alternatives") return [alt];
      return null;
    });

    const scrollWrapper = document.createElement("div");
    scrollWrapper.style.overflowY = "auto";
    document.body.appendChild(scrollWrapper);
    try {
      const { unmount } = render(
        <SourceDropdown
          compactLabel="Smelt Bronze Bar"
          node={makeNode()}
          chainRequest={makeChainRequest(profile)}
          catalog={catalog}
          previewLocked={false}
          onSelectSource={vi.fn()}
          onSavePreferredSource={vi.fn()}
        />,
        { container: scrollWrapper },
      );

      const trigger = screen.getByRole("button", { name: /Smelt Bronze Bar/i });
      vi.spyOn(scrollWrapper, "getBoundingClientRect").mockReturnValue({
        top: 100,
        bottom: 300,
        left: 0,
        right: 500,
        width: 500,
        height: 200,
        x: 0,
        y: 100,
        toJSON: () => ({}),
      });
      const triggerRectSpy = vi.spyOn(trigger, "getBoundingClientRect").mockReturnValue({
        top: 150,
        bottom: 180,
        left: 20,
        right: 180,
        width: 160,
        height: 30,
        x: 20,
        y: 150,
        toJSON: () => ({}),
      });

      fireEvent.click(trigger);
      const panel = await screen.findByTestId("source-dropdown-panel-MelvorBase:BronzeBar");
      await waitFor(() => expect(panel.textContent).toContain("Smelt Bronze Bar"));
      expect(panel.textContent).not.toContain("Infinity");
      expect(panel.textContent).not.toContain("NaN");

      // Scroll trigger above the scrollable ancestor's top edge -> dropdown closes
      triggerRectSpy.mockReturnValue({
        top: 40,
        bottom: 80,
        left: 20,
        right: 180,
        width: 160,
        height: 40,
        x: 20,
        y: 40,
        toJSON: () => ({}),
      });
      fireEvent.scroll(scrollWrapper);
      await waitFor(() =>
        expect(screen.queryByTestId("source-dropdown-panel-MelvorBase:BronzeBar")).not.toBeInTheDocument(),
      );
      unmount();
    } finally {
      scrollWrapper.remove();
    }
  });

  it("R18-F5: QuestsView renders amber unsafe badge when !safe_in_current_gear and 'ETA incomplete' in Next Recommended hero banner", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-q", "Quester", catalog);
    const questReport: QuestProgressionReport = {
      total_quests: 1,
      completed_quests: 0,
      in_progress_quests: 0,
      available_quests: 1,
      next_recommended_quest_id: "MelvorBase:Quest1",
      quests: [
        {
          quest_id: "MelvorBase:Quest1",
          display_name: "First Trial",
          category_id: "MelvorBase:Act1",
          category_name: "Act 1",
          description: "Defeat goblins",
          status: "Available",
          current_step_index: 0,
          total_steps: 2,
          prerequisite_quests: [],
          unmet_prerequisites: [],
          skill_requirements: [],
          custom_requirements: [],
          combat_advisories: [
            {
              enemy_id: "MelvorBase:GoblinA",
              enemy_name: "Goblin",
              enemy_icon: "",
              enemy_combat_level: 5,
              enemy_style: "Melee",
              recommended_player_style: "Magic",
              safe_in_current_gear: false,
              lethal_oneshot_warning: false,
              enemy_max_hit: 5,
              auto_eat_threshold_hp: 40,
              estimated_kill_time_s: 0,
              kills_required: 10,
              estimated_total_hours: 0,
              gear_tips: ["Equip a weapon"],
            },
          ],
          thieving_advisories: [],
          steps: [],
          reward_items: [],
          reward_currencies: [],
          skill_prep_hours: 0,
          execution_hours: 1,
          total_estimated_hours: 1,
          timing_incomplete: true,
          ready_to_start: true,
          fast_path_tips: [],
        },
      ],
    };
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_quest_progression") return questReport;
      return null;
    });

    render(
      <QuestsView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    const heroBtn = await screen.findByRole("button", { name: /Next Recommended/i });
    expect(within(heroBtn).getByText(/ETA incomplete/i)).toBeInTheDocument();
    expect(within(heroBtn).queryByText(/Est\./i)).not.toBeInTheDocument();

    expect(screen.getByText(/Unsafe \(0 DPS\)/i)).toBeInTheDocument();
    expect(screen.queryByText(/Safe \(~0s\/kill\)/i)).not.toBeInTheDocument();
  });

  it("R18-F6: CombatLabView guards non-finite deaths and slayerPolicies uses unique IDs, empty block_slot_requirements fallback, and currencyBalance alias", async () => {
    const catalog = makeCatalog();
    // Use GoldPieces as reward/block currency on the master while storing MelvorBase:GP alias in profile
    catalog.slayer_masters[0].reward_currency = "MelvorBase:GoldPieces";
    catalog.slayer_masters[0].block_cost = { currency_id: "MelvorBase:GoldPieces", quantity: 100 };
    const profile = createDefaultProfile("p-sl", "Slayer", catalog);
    profile.owned_pool.currencies = { "MelvorBase:GP": 500 };

    const combatReq: CombatLabRequest = {
      profile,
      target: { SlayerMaster: "MelvorBase:EasyMaster" },
      trials: 100,
    };
    const zeroDist = { mean: 0, p50: 0, p10: 0, p90: 0, min: 0, max: 0, sample_count: 100, histogram: [] };
    const combatReport: CombatLabReport = {
      trials_completed: 100,
      target: { SlayerMaster: "MelvorBase:EasyMaster" },
      loadout_used: createEmptySkillLoadout(),
      dungeon_waves: [],
      kills_per_hr: 100,
      dungeon_clears_per_hr: 0,
      slayer_coins_per_hr: 100,
      gross_loot_gp_per_hr: 0,
      net_gp_per_hr: 0,
      xp_per_hr: { "MelvorBase:Slayer": 500 },
      total_xp_per_hr: 500,
      death_probability: Number.NaN,
      survival_probability: 1,
      lethal_oneshot_warning: false,
      auto_eat_triggers_per_hr: 0,
      food_per_hr: 0,
      food_gp_cost_per_hr: 0,
      food_exhaustion_death_rate: 0,
      prayer_points_per_hr: 0,
      runes_per_hr: {},
      total_runes_per_hr: 0,
      ammo_per_hr: 0,
      consumable_gp_cost_per_hr: 0,
      effects_applied_per_hr: {},
      kills_per_hr_dist: zeroDist,
      food_per_hr_dist: zeroDist,
      net_gp_per_hr_dist: zeroDist,
      final_stats: {
        component_stats: {},
        global_stats: {},
        active_modifiers: [],
        auto_eat_threshold: { final_value: 0.4, contributions: [] },
        auto_eat_limit: { final_value: 0.8, contributions: [] },
        auto_eat_efficiency: { final_value: 1, contributions: [] },
      } as unknown as CombatLabReport["final_stats"],
      slayer_blocked_enemies: [],
      slayer_available_enemies: ["MelvorBase:GoblinA", "MelvorBase:GoblinB"],
      slayer_effective_block_cost: 100,
      slayer_per_enemy: {
        "MelvorBase:GoblinA": {
          enemy_id: "MelvorBase:GoblinA",
          area_id: "MelvorBase:GoblinCamp",
          tasks_assigned: 5,
          tasks_completed: 3,
          tasks_skipped: 2,
          tasks_extended: 0,
          kills: 50,
          deaths: 0,
          elapsed_hours: 1,
          slayer_xp: 200,
          slayer_coins_gross: 50,
        },
        "MelvorBase:GoblinB": {
          enemy_id: "MelvorBase:GoblinB",
          area_id: "MelvorBase:GoblinCamp",
          tasks_assigned: 5,
          tasks_completed: 5,
          tasks_skipped: 0,
          tasks_extended: 0,
          kills: 50,
          deaths: 0,
          elapsed_hours: 1,
          slayer_xp: 200,
          slayer_coins_gross: 10,
        },
      },
      window: {
        duration_hours: 1,
        average_kills: 100,
        average_clears: 0,
        average_food_consumed: 0,
        average_death_hours: null,
        hit_death_trials: 0,
        stalled_trials: 0,
        food_starting_quantity: null,
        food_depleted_trials: 0,
      },
    };

    const alts = slayerAlternatives(catalog, combatReq, combatReport);
    // block_slot_requirements is [] so block_slot_count=2 applies, and SlayerCoins alias balance=500 >= 100 allows block options!
    const blockAlts = alts.filter((a) => a.block);
    expect(blockAlts.length).toBeGreaterThanOrEqual(2);
    // Both enemies share display_name "Goblin", yet every alternative has a unique ID
    const uniqueIds = new Set(alts.map((a) => a.id));
    expect(uniqueIds.size).toBe(alts.length);
    const cmp = slayerComparison({ ...combatReport, slayer_blocked_enemies: [blockAlts[0].block!] }, blockAlts[0]);
    expect(cmp?.id).toBe(blockAlts[0].id);

    // CombatLabView renders "— / 100 trials" instead of "NaN / 100 trials" when death_probability is NaN
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_combat_lab") return combatReport;
      return null;
    });
    render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ SlayerMaster: "MelvorBase:EasyMaster" }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn().mockResolvedValue(undefined)}
        onOpenCalculator={vi.fn()}
      />,
    );
    expect(await screen.findByText(/— \/ 100 trials/i)).toBeInTheDocument();
  });

  it("R18-F7: UnlocksPanel marks Hunting Journal discovered on XP > 0 and numeric inputs parse scientific notation safely", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-u", "UnlockTest", catalog);
    profile.skill_loadouts["MelvorBase:Combat"] = {
      ...createEmptySkillLoadout(),
      potion: {
        item_id: "MelvorBase:CombatPotionI",
        depletion_mode: "Deplete",
        quantity_override: null,
        enabled: true,
      },
    };

    // 1. UnlocksPanel: Hunting Journal XP > 0 sets discovered: true
    const onUnlocksChange = vi.fn();
    render(
      <UnlocksPanel
        catalog={catalog}
        profile={profile}
        previewLocked={true}
        onChangeProfile={onUnlocksChange}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Hunting/i }));
    const xpInput = screen.getByLabelText(/Rabbit journal XP/i);
    fireEvent.change(xpInput, { target: { value: "250" } });
    expect(onUnlocksChange).toHaveBeenCalled();
    const updatedHunting = onUnlocksChange.mock.calls.at(-1)![0].hunting_journal["MelvorBase:Rabbit"];
    expect(updatedHunting.discovered).toBe(true);
    expect(updatedHunting.journal_xp).toBe(250);

    // 2. OwnedItemsPanel: "1e5" parses to 100000 instead of 1
    const onOwnedChange = vi.fn();
    render(
      <OwnedItemsPanel
        catalog={catalog}
        profile={profile}
        onChangeProfile={onOwnedChange}
      />,
    );
    const bankInput = screen.getByLabelText(/Bronze Bar bank quantity/i);
    fireEvent.change(bankInput, { target: { value: "1e5" } });
    expect(onOwnedChange.mock.calls.at(-1)![0].owned_pool.bank_quantities["MelvorBase:BronzeBar"]).toBe(100000);

    // 3. LoadoutBuilder: "1e4" consumable quantity override parses to 10000 instead of 1
    const onLoadoutChange = vi.fn();
    render(
      <LoadoutBuilder
        catalog={catalog}
        profile={profile}
        previewLocked={true}
        onChangeProfile={onLoadoutChange}
      />,
    );
    const potionOverride = document.getElementById("consumable-override-potion") as HTMLInputElement;
    fireEvent.change(potionOverride, { target: { value: "1e4" } });
    expect(onLoadoutChange.mock.calls.at(-1)![0].skill_loadouts["MelvorBase:Combat"].potion.quantity_override).toBe(10000);

    // 4. SeedFinderView: "1e3" target quantity parses to 1000 instead of 1
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "list_farming_seeds") return [];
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
    const seedQtyInput = await screen.findByLabelText(/Target quantity X for selected seeds/i);
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("list_farming_seeds", { profile }));
    fireEvent.change(seedQtyInput, { target: { value: "1e3" } });
    expect(screen.getByRole("button", { name: /Apply 1000 to All Selected/i })).toBeInTheDocument();
  });

  it("Item 11: SaveImportModal notifies parent if an in-flight save_profile write finishes after the dialog closes", async () => {
    const profile = createDefaultProfile("p-save-close", "ClosedSave");
    const dto: SaveImportDto = { profile, warnings: [] };
    let resolveSave!: () => void;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "import_local_save") return Promise.resolve(dto);
      if (cmd === "save_profile") {
        return new Promise((resolve) => {
          resolveSave = () =>
            resolve({
              id: profile.id,
              name: profile.name,
              schema_version: 1,
              total_level: 10,
              is_demo: false,
              updated_at_epoch_ms: Date.now(),
            });
        });
      }
      return Promise.resolve(null);
    });

    const onImported = vi.fn();
    const { rerender } = render(
      <SaveImportModal open={true} catalogReady={true} onClose={vi.fn()} onImported={onImported} />,
    );
    fireEvent.change(screen.getByLabelText(/Manual \.sav File Path/i), {
      target: { value: "/tmp/late.sav" },
    });
    fireEvent.click(screen.getByRole("button", { name: /Import Path/i }));

    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("save_profile", { profile }),
    );

    // Parent closes the modal while backend save_profile is already writing
    rerender(
      <SaveImportModal open={false} catalogReady={true} onClose={vi.fn()} onImported={onImported} />,
    );
    await act(async () => {
      resolveSave();
    });

    await waitFor(() => expect(onImported).toHaveBeenCalledWith(dto, true));
  });

  it("Item 12: WidgetGrid avoids tall overflow-hidden mask and companion.css rounds card children directly", () => {
    const layout = loadWidgetLayout("osrsSplit");
    const { container } = render(
      <WidgetGrid
        layout={layout}
        editMode={true}
        onChangeLayout={vi.fn()}
        onDoneEdit={vi.fn()}
        renderWidget={(id) => <div>{id}</div>}
      />,
    );
    const frame = container.querySelector(".mi2-widget-frame");
    expect(frame).toBeTruthy();
    expect(frame?.className).not.toContain("overflow-hidden");

    expect(companionCss).not.toMatch(/\.goal-panel,\s*\.chain-section\s*\{\s*overflow:\s*hidden/m);
    expect(companionCss).not.toMatch(/\.training-panel\s*\{\s*overflow:\s*hidden/m);
  });

  it("Coordinator #131: MasteryRushPanel strips duplicate '(from bank)' suffix on bank-only prep leaves", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-mr", "Mastery", catalog);
    const rush: MasteryRushReport = {
      skill_id: "MelvorBase:Cooking",
      skill_name: "Cooking",
      total_points: 100,
      earned_points: 0,
      earned_percent: 0,
      completed_task_count: 0,
      total_task_count: 1,
      has_saved_task_progress: false,
      all_ranks: [],
      points_needed: 10,
      can_reach_target: true,
      total_rush_hours: 1,
      rush_points_gained: 10,
      recommended_steps: [
        {
          task_id: "cook-onion",
          category_id: "cat1",
          category_name: "Cooking",
          points: 10,
          title: "Cook Onion",
          detail: "Cook 15 Onions",
          current_progress: 0,
          target_progress: 15,
          remaining_progress: 15,
          status: "Ready",
          progress_per_hour: 30,
          estimated_hours: 0.5,
          incremental_hours: 0.5,
          points_per_hour: 20,
          hours_per_point: 0.05,
          includes_upstream_crafting: false,
          upstream_time_share: 0,
          in_recommended_plan: true,
          cumulative_hours: 0.5,
          cumulative_points: 10,
          prep_steps: [
            {
              kind: "bank",
              depth: 1,
              item_id: "MelvorBase:Onion",
              item_name: "Onion",
              source_label: "Onion (from bank)",
              skill_id: "MelvorBase:Farming",
              skill_name: "Farming",
              icon: "",
              qty_needed: 15,
              qty_to_produce: 0,
              qty_from_bank: 15,
              hours: 0,
              gp_cost: 0,
              is_passive: false,
              target: null,
            },
          ],
          bank_inputs: [],
        },
      ],
      all_tasks: [],
    };
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") return rush;
      return null;
    });

    render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        initialSkillId="MelvorBase:Cooking"
      />,
    );

    const prepBox = await screen.findByTestId("mastery-prep-breakdown");
    expect(prepBox.textContent).toContain("Onion (from bank)");
    expect(prepBox.textContent).toContain("×15");
    expect(prepBox.textContent).not.toMatch(/\(from bank\).*from bank/i);
  });
});
