import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App";
import { CalculatorView } from "../features/calculator/CalculatorView";
import { KpiStrip } from "../features/calculator/KpiStrip";
import { readPlan } from "../features/calculator/savedPlan";
import { SkillMethodsWidget } from "../features/calculator/SkillMethodsWidget";
import { SourceDropdown } from "../features/calculator/SourceDropdown";
import { CombatLabView } from "../features/combat/CombatLabView";
import { GuideResults } from "../features/planner/GuideResults";
import { PlannerView } from "../features/planner/PlannerView";
import { LoadoutBuilder } from "../features/profile/LoadoutBuilder";
import {
  MasteryRushPanel,
  ScheduledMasteryTime,
} from "../features/rankings/MasteryRushPanel";
import { RankingsView } from "../features/rankings/RankingsView";
import { isMasteryRankSatisfied, syncGuideWithProfile } from "../lib/guideSync";
import {
  loadPinnedGuide,
  rememberedRoutes,
  type GuideReport,
  type GuideStrategy,
  type PlannerReport,
} from "../lib/planner";
import {
  buildCombatLabCacheKey,
  buildPlannerCacheKey,
  buildRankingsCacheKey,
  clearSimCache,
  getCachedAfkSchedule,
  getCachedChainReport,
  getCachedCombatLab,
  getCachedRankings,
  lookupPlanner,
  setCachedCombatLab,
  setCachedRankings,
} from "../lib/simCache";
import {
  hasActiveForegroundSim,
  registerBackgroundPrewarmController,
  resetSimScheduler,
} from "../lib/simScheduler";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  evaluateRequirementsLocal,
  resolveCombatStyleLocal,
  type AlternativePreview,
  type AutoEquipResult,
  type CatalogIndexDto,
  type ChainRequest,
  type ChainSimulationReport,
  type ChainTarget,
  type DistributionSummary,
  type ItemSummaryDto,
  type MasteryRushReport,
  type MasteryRushTaskRow,
  type NodeReport,
  type PlayerProfile,
  type SkillRankingRow,
  type SyncStatusDto,
} from "../lib/types";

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
  const set = eventListeners.get(name);
  if (!set) return;
  for (const h of [...set]) h({ payload });
}

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function stubMemoryLocalStorage(initial?: Record<string, string>) {
  const map = new Map<string, string>(Object.entries(initial ?? {}));
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
    removeItem: (key: string) => {
      map.delete(key);
    },
  });
  return map;
}

function makeItem(
  overrides: Partial<ItemSummaryDto> & Pick<ItemSummaryDto, "id" | "display_name">,
): ItemSummaryDto {
  return {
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
    ...overrides,
  };
}

function makeCatalog(md5 = "w4-hardening-md5"): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 2048,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: md5,
      pck_entry_count: 250,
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
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: null,
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Combat",
        display_name: "Combat",
        icon_url: null,
        category: "Combat",
        is_combat: true,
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
        display_priority: 0,
      },
    ],
    items: [
      makeItem({
        id: "MelvorBase:OakShortbow",
        display_name: "Oak Shortbow",
        is_equipment: true,
        is_weapon: true,
        equipment_slot_type: "MelvorBase:Weapon",
        occupies_slots: ["MelvorBase:Weapon"],
        weapon_type: "MelvorBase:Bow",
      }),
      makeItem({
        id: "MelvorBase:BronzeHelmet",
        display_name: "Bronze Helmet",
        is_equipment: true,
        equipment_slot_type: "MelvorBase:Helmet",
        occupies_slots: ["MelvorBase:Helmet"],
      }),
      makeItem({
        id: "MelvorBase:NormalLog",
        display_name: "Normal Logs",
      }),
      makeItem({
        id: "MelvorBase:CopperOre",
        display_name: "Copper Ore",
      }),
      makeItem({
        id: "MelvorBase:SummoningTablet",
        display_name: "Summoning Tablet",
        is_consumable: true,
      }),
    ],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [
      {
        id: "MelvorBase:NormalTree",
        skill_id: "MelvorBase:Woodcutting",
        kind: "woodcutting",
        display_name: "Normal Tree",
        icon_url: null,
        category: "Trees",
        target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:NormalTree" } } },
        product_item_ids: ["MelvorBase:NormalLog"],
        ingredient_item_ids: [],
        base_experience: 10,
        base_interval: 3000,
        requirements: [],
      },
      {
        id: "MelvorBase:CopperVein",
        skill_id: "MelvorBase:Mining",
        kind: "mining",
        display_name: "Copper Vein",
        icon_url: null,
        category: "Ores",
        target: { SkillAction: { Mining: { recipe_id: "MelvorBase:CopperVein" } } },
        product_item_ids: ["MelvorBase:CopperOre"],
        ingredient_item_ids: [],
        base_experience: 12,
        base_interval: 3000,
        requirements: [],
      },
    ],
    enemies: [
      {
        id: "MelvorBase:GoblinNaN",
        display_name: "Goblin Broken",
        icon_url: null,
        levels: { "MelvorBase:Attack": 5 },
        damage_type: null,
        element: null,
        area_ids: [],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:GoblinInf",
        display_name: "Goblin Unbounded",
        icon_url: null,
        levels: { "MelvorBase:Attack": 6 },
        damage_type: null,
        element: null,
        area_ids: [],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:GoblinNull",
        display_name: "Goblin Missing",
        icon_url: null,
        levels: { "MelvorBase:Attack": 7 },
        damage_type: null,
        element: null,
        area_ids: [],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:GoblinValid",
        display_name: "Goblin Valid",
        icon_url: null,
        levels: { "MelvorBase:Attack": 8 },
        damage_type: null,
        element: null,
        area_ids: [],
        drop_item_ids: [],
        requirements: [],
      },
    ],
    combat_areas: [],
    dungeons: [],
    slayer_masters: [],
    shop_categories: [],
    shop_purchases: [],
    quests: [],
    pets: [],
    mastery_guild_ranks: [
      {
        id: "MelvorBase:ApprenticeMiner",
        skill_id: "MelvorBase:Mining",
        display_name: "Apprentice Miner",
        point_percent_required: 0.25,
      },
      {
        id: "MelvorBase:AdeptMiner",
        skill_id: "MelvorBase:Mining",
        display_name: "Adept Miner",
        point_percent_required: 0.5,
      },
      {
        id: "MelvorBase:GrandmasterMiner",
        skill_id: "MelvorBase:Mining",
        display_name: "Grandmaster Miner",
        point_percent_required: 1.0,
      },
      {
        id: "MelvorBase:ApprenticeWoodcutter",
        skill_id: "MelvorBase:Woodcutting",
        display_name: "Apprentice Woodcutter",
        point_percent_required: 0.25,
      },
      {
        id: "MelvorBase:GrandmasterWoodcutter",
        skill_id: "MelvorBase:Woodcutting",
        display_name: "Grandmaster Woodcutter",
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
    attack_stances: [
      {
        id: "MelvorBase:Accurate",
        display_name: "Accurate",
        icon_url: null,
        combat_style: "MelvorBase:Ranged",
      },
      {
        id: "MelvorBase:MagicCast",
        display_name: "Magic Cast",
        icon_url: null,
        combat_style: "MelvorBase:Magic",
      },
    ],
    weapon_types: [
      {
        id: "MelvorBase:Bow",
        display_name: "Bow",
        stances: ["MelvorBase:Accurate"],
      },
    ],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 5,
      live_items: 5,
      stripped_items: [],
      reachability_iterations: 1,
      raw_bonfires: 0,
      live_bonfires: 0,
      raw_shop_purchases: 0,
      live_shop_purchases: 0,
      raw_enemies: 4,
      live_enemies: 4,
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

function makeSyncStatus(catalog: CatalogIndexDto, synced = true): SyncStatusDto {
  return {
    synced,
    patch_updated: false,
    install: null,
    fingerprint: synced ? catalog.fingerprint : null,
    cache_dir: "/tmp/cache",
    icons_cached: 0,
    item_count: synced ? catalog.items.length : 0,
    skill_count: synced ? catalog.skills.length : 0,
    enemy_count: synced ? catalog.enemies.length : 0,
    dungeon_count: 0,
    unmodeled_schema_warnings: [],
    tier1_stats: synced ? catalog.tier1_stats : null,
    synced_at_epoch_ms: synced ? 1734480000000 : null,
    message: synced ? "Synced cleanly." : "Waiting for sync.",
  };
}

function makeDistribution(mean = 100): DistributionSummary {
  return {
    mean,
    p50: mean,
    p10: mean * 0.9,
    p90: mean * 1.1,
    min: mean * 0.8,
    max: mean * 1.2,
    sample_count: 64,
    histogram: [],
  };
}

function makeNodeReport(overrides?: Partial<NodeReport>): NodeReport {
  return {
    node_path: ["MelvorBase:NormalLog"],
    node_path_key: "MelvorBase:NormalLog",
    item_id: "MelvorBase:NormalLog",
    display_name: "Normal Logs",
    is_self_sustain_consumable: false,
    source_id: "gathering:MelvorBase:Woodcutting:MelvorBase:NormalTree",
    source_kind: {
      Gathering: {
        skill_id: "MelvorBase:Woodcutting",
        recipe_id: "MelvorBase:NormalTree",
      },
    },
    source_label: "Normal Tree",
    skill_id: "MelvorBase:Woodcutting",
    selection_reason: "TargetActivity",
    cycle_detected: false,
    cycle_note: null,
    qty_demanded: 100,
    qty_from_side_drops: 0,
    qty_from_bank: 0,
    qty_farmed: 100,
    qty_produced: 100,
    active_hours: 1,
    passive_wall_hours: 0,
    passive_slots_allocated: 0,
    actions_completed: 100,
    xp_by_skill: { "MelvorBase:Woodcutting": 1000 },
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

function makeChainReport(root: NodeReport, target: ChainTarget): ChainSimulationReport {
  return {
    stage: 2,
    trials_completed: 64,
    target,
    mode: "SteadyState",
    denominator: "WallClockMax",
    objective: "TrueNetGpPerHr",
    target_skill_id: "MelvorBase:Woodcutting",
    any_cycle_detected: false,
    output_quantity: 100,
    active_hours: 1,
    passive_wall_hours: 0,
    denominator_hours: 1,
    output_gp: 500,
    byproduct_gp: 0,
    direct_gp: 0,
    banked_gp: 0,
    gp_non_self_farmed_consumables: 0,
    raw_farmed_inputs_gp: 0,
    opportunity_cost_margin_total: 0,
    true_net_gp_per_hr: 500,
    effective_target_xp_per_hr: 1000,
    total_combined_xp_per_hr: 1000,
    xp_by_skill: { "MelvorBase:Woodcutting": 1000 },
    xp_per_hr_by_skill: { "MelvorBase:Woodcutting": 1000 },
    step_only_xp_per_hr: 1000,
    step_only_gp_per_hr: 500,
    opportunity_cost_margin_per_hr: 0,
    net_surplus_byproducts: {},
    side_drops_credited: {},
    auto_eat_triggers_per_hr: 0,
    food_per_hr: 0,
    death_probability: 0,
    lethal_oneshot_warning: false,
    time_hours_dist: makeDistribution(1),
    net_gp_per_hr_dist: makeDistribution(500),
    target_xp_per_hr_dist: makeDistribution(1000),
    total_xp_per_hr_dist: makeDistribution(1000),
    food_per_hr_dist: makeDistribution(0),
    root,
    displaced_farming_plots: [],
    displaced_ranching_lands: [],
    warnings: [],
  };
}

function makeMasteryTaskRow(
  overrides: Partial<MasteryRushTaskRow> & Pick<MasteryRushTaskRow, "task_id" | "title">,
): MasteryRushTaskRow {
  return {
    category_id: "MelvorBase:Novice",
    category_name: "Novice",
    points: 2,
    detail: "Mine Copper Vein",
    current_progress: 0,
    target_progress: 100,
    remaining_progress: 100,
    status: "Ready",
    progress_per_hour: 100,
    estimated_hours: 1,
    incremental_hours: 1,
    points_per_hour: 2,
    hours_per_point: 0.5,
    includes_upstream_crafting: false,
    upstream_time_share: 0,
    in_recommended_plan: false,
    cumulative_hours: 1,
    cumulative_points: 2,
    ...overrides,
  };
}

describe("W4 frontend audit hardening regressions", () => {
  beforeEach(() => {
    eventListeners = new Map();
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockListen.mockImplementation(async (eventName: string, cb: EventHandler) => {
      let set = eventListeners.get(eventName);
      if (!set) {
        set = new Set();
        eventListeners.set(eventName, set);
      }
      set.add(cb);
      return () => {
        set?.delete(cb);
      };
    });
  });

  it("W4-FE-1: resolveCombatStyleLocal preserves unarmed parity when Combat loadout exists and only falls back to equipped_items when absent", () => {
    const catalog = makeCatalog();

    // 1. Stale bow in profile.equipped_items must be ignored when MelvorBase:Combat loadout exists with empty equipment.
    const unarmedWithStaleEquip = createDefaultProfile("w4-unarmed", "Unarmed", catalog);
    unarmedWithStaleEquip.equipped_items = { "MelvorBase:OakShortbow": 1 };
    unarmedWithStaleEquip.skill_loadouts["MelvorBase:Combat"] = createEmptySkillLoadout();
    expect(resolveCombatStyleLocal(unarmedWithStaleEquip, catalog)).toBe("MelvorBase:Melee");

    // End-to-end requirement evaluation must agree with unarmed parity (NOT Ranged).
    expect(
      evaluateRequirementsLocal(
        [
          {
            is_or: false,
            kind: { CharacterUsingCombatStyle: { style_id: "MelvorBase:Ranged" } },
          },
        ],
        unarmedWithStaleEquip,
        catalog,
      ).unlocked,
    ).toBe(false);

    // 2. Empty Combat equipment with explicit attack_stance honors attack_stance rather than stale equipped_items.
    const stanceProfile: PlayerProfile = {
      ...unarmedWithStaleEquip,
      skill_loadouts: {
        "MelvorBase:Combat": {
          ...createEmptySkillLoadout(),
          attack_stance: "MelvorBase:MagicCast",
        },
      },
    };
    expect(resolveCombatStyleLocal(stanceProfile, catalog)).toBe("MelvorBase:Magic");

    // 3. Non-weapon equipment (e.g. Helmet only) in Combat loadout stays Melee and ignores stale equipped_items.
    const armorOnlyProfile: PlayerProfile = {
      ...unarmedWithStaleEquip,
      skill_loadouts: {
        "MelvorBase:Combat": {
          ...createEmptySkillLoadout(),
          equipment: { "MelvorBase:Helmet": "MelvorBase:BronzeHelmet" },
          attack_stance: "MelvorBase:MagicCast",
        },
      },
    };
    expect(resolveCombatStyleLocal(armorOnlyProfile, catalog)).toBe("MelvorBase:Melee");

    // 4. Only when MelvorBase:Combat loadout is absent does it fall back to profile.equipped_items.
    const noCombatLoadout = createDefaultProfile("w4-legacy-eq", "Legacy Equipped", catalog);
    noCombatLoadout.equipped_items = { "MelvorBase:OakShortbow": 1 };
    noCombatLoadout.skill_loadouts = {};
    expect(resolveCombatStyleLocal(noCombatLoadout, catalog)).toBe("MelvorBase:Ranged");
  });

  it("W4-FE-2: guideSync hasItem recognizes items equipped inside skill_loadouts extra_consumables", () => {
    const catalog = makeCatalog();
    const strategy: GuideStrategy = {
      label: "Extra Consumable Guide",
      route: {
        label: "Extra Consumable Guide",
        hours: 2,
        setup_hours: 0,
        manual_switches: 0,
        next_interaction_hours: 2,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 16,
        trials: 16,
        p10: 1.8,
        p90: 2.2,
        warnings: [],
        final_levels: {},
      },
      macro_phases: [
        {
          id: "phase-tablet",
          title: "Equip Summoning Tablet",
          summary: "0.5h",
          kind: "Upgrade",
          start_hours: 0,
          finish_hours: 0.5,
          duration_hours: 0.5,
          active_step_start: 0,
          active_step_end: 0,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [
            {
              id: "equip:MelvorBase:SummoningTablet",
              kind: "Gear",
              label: "Equip Summoning Tablet",
              affected_skills: ["MelvorBase:Mining"],
              setup_hours: 0.5,
              saved_hours: 1,
              net_hours: 0.5,
              prereq_levels: {},
              check_items: ["MelvorBase:SummoningTablet"],
            },
          ],
          passive_directives: [],
        },
      ],
      what_to_do_next: null,
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 0.5,
      active_hours: 0.5,
      passive_hours: 0,
      is_preview: false,
    };

    const baseProfile = createDefaultProfile("w4-extra-cons", "Extra Cons", catalog);
    // Unrelated extra consumable must NOT satisfy SummoningTablet unlock.
    baseProfile.skill_loadouts["MelvorBase:Mining"] = {
      ...createEmptySkillLoadout(),
      extra_consumables: {
        "MelvorBase:Utility1": {
          item_id: "MelvorBase:CopperOre",
          depletion_mode: "Deplete",
          quantity_override: null,
          enabled: true,
        },
      },
    };
    const withoutTablet = syncGuideWithProfile(strategy, {}, baseProfile, null, {}, catalog);
    expect(withoutTablet.phaseStatus["phase-tablet"]).toBe("active");
    expect(withoutTablet.completedPhases).toBe(0);

    // Equipping the item exclusively in extra_consumables satisfies hasItem and completes the phase.
    const withExtraTablet: PlayerProfile = {
      ...baseProfile,
      skill_loadouts: {
        "MelvorBase:Mining": {
          ...createEmptySkillLoadout(),
          extra_consumables: {
            "MelvorBase:Utility1": {
              item_id: "MelvorBase:SummoningTablet",
              depletion_mode: "Deplete",
              quantity_override: null,
              enabled: true,
            },
          },
        },
      },
    };
    expect(syncGuideWithProfile(strategy, {}, withExtraTablet, null, {}, catalog).completedPhases).toBe(0);
    withExtraTablet.owned_pool.consumable_quantities["MelvorBase:SummoningTablet"] = 1;
    const synced = syncGuideWithProfile(strategy, {}, withExtraTablet, null, {}, catalog);
    expect(synced.phaseStatus["phase-tablet"]).toBe("done");
    expect(synced.completedPhases).toBe(1);
  });

  it("W4-FE-3: GuideResults counts higher same-skill Mastery Guild ranks via isMasteryRankSatisfied", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("w4-guide-results", "Guide Hero", catalog);

    const finalMasteryRanks: Record<string, string[]> = {
      // Owns GrandmasterMiner (100%) which exceeds target AdeptMiner (50%) without listing AdeptMiner verbatim.
      "MelvorBase:Mining": ["MelvorBase:GrandmasterMiner"],
      // Owns ApprenticeWoodcutter (25%) which does NOT reach target GrandmasterWoodcutter (100%).
      "MelvorBase:Woodcutting": ["MelvorBase:ApprenticeWoodcutter"],
    };

    expect(
      isMasteryRankSatisfied(
        finalMasteryRanks,
        "MelvorBase:Mining",
        "MelvorBase:AdeptMiner",
        catalog.mastery_guild_ranks,
      ),
    ).toBe(true);
    expect(
      isMasteryRankSatisfied(
        finalMasteryRanks,
        "MelvorBase:Woodcutting",
        "MelvorBase:GrandmasterWoodcutter",
        catalog.mastery_guild_ranks,
      ),
    ).toBe(false);

    const strategy: GuideStrategy = {
      label: "Dual Mastery Guide",
      route: {
        label: "Dual Mastery Guide",
        hours: 10,
        setup_hours: 0,
        manual_switches: 1,
        next_interaction_hours: 10,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 16,
        trials: 16,
        p10: 9.5,
        p90: 10.5,
        warnings: [],
        final_levels: { "MelvorBase:Mining": 60, "MelvorBase:Woodcutting": 40 },
      },
      macro_phases: [
        {
          id: "phase-mining",
          title: "Mining Mastery Push",
          summary: "10h",
          kind: "Mastery",
          start_hours: 0,
          finish_hours: 10,
          duration_hours: 10,
          active_step_start: 0,
          active_step_end: 0,
          skills_advanced: { "MelvorBase:Mining": [1, 60] },
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [],
          passive_directives: [],
        },
      ],
      what_to_do_next: null,
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 10,
      active_hours: 10,
      passive_hours: 0,
      is_preview: false,
      final_mastery_ranks: finalMasteryRanks,
    };

    const guide: GuideReport = {
      targets: {},
      already_complete: {},
      mastery_targets: {
        "MelvorBase:Mining": "MelvorBase:AdeptMiner",
        "MelvorBase:Woodcutting": "MelvorBase:GrandmasterWoodcutter",
      },
      already_complete_masteries: {},
      allow_sell_surplus: true,
      use_bank_stock: true,
      is_preview: false,
      elapsed_ms: 42,
      fastest: strategy,
      fewer_switches: null,
      synergy_highlights: [],
      unlock_summary: [],
      shadow_price_top_items: [],
    };

    const report: PlannerReport = {
      guide,
      deep: false,
      fastest: strategy.route,
      fewer_switches: null,
      alternatives: [],
      rejected: [],
      evaluated: 1,
      validated: 1,
      warnings: [],
      combat: [],
    };

    render(
      <GuideResults
        catalog={catalog}
        profile={profile}
        report={report}
        guide={guide}
        pinnedRecord={null}
        onReanchor={vi.fn()}
      />,
    );

    expect(screen.getByText("1/2 reached")).toBeInTheDocument();
  });

  it("W4-FE-4: MasteryRushPanel and SkillMethodsWidget render null/NaN/Infinity floats as '—' without throwing", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("w4-nonfinite", "NonFinite Hero", catalog);

    const nanStep = makeMasteryTaskRow({
      task_id: "task-nan",
      title: "Mine Broken Ore",
      current_progress: Number.NaN,
      target_progress: 100,
      remaining_progress: Number.NaN,
      estimated_hours: Number.NaN,
      incremental_hours: Number.NaN,
      points_per_hour: Number.NaN,
      in_recommended_plan: true,
      cumulative_hours: Number.NaN,
    });
    const infTask = makeMasteryTaskRow({
      task_id: "task-inf",
      title: "Mine Unbounded Ore",
      estimated_hours: Number.POSITIVE_INFINITY,
      points_per_hour: Number.POSITIVE_INFINITY,
    });
    const nullTask = makeMasteryTaskRow({
      task_id: "task-null",
      title: "Mine Missing Ore",
      estimated_hours: -1,
      points_per_hour: null as unknown as number,
    });
    const validTask = makeMasteryTaskRow({
      task_id: "task-valid",
      title: "Mine Valid Copper",
      estimated_hours: 1.5,
      points_per_hour: 3.25,
    });

    const masteryReport: MasteryRushReport = {
      skill_id: "MelvorBase:Mining",
      skill_name: "Mining",
      total_points: 100,
      earned_points: 10,
      earned_percent: null as unknown as number,
      completed_task_count: 1,
      total_task_count: 4,
      has_saved_task_progress: true,
      current_rank: null,
      target_rank: {
        id: "MelvorBase:ApprenticeMiner",
        display_name: "Apprentice Miner",
        point_percent_required: 0.25,
        required_points: 25,
        unlocked: false,
        reward_summaries: ["+5% Mining XP"],
      },
      all_ranks: [
        {
          id: "MelvorBase:ApprenticeMiner",
          display_name: "Apprentice Miner",
          point_percent_required: 0.25,
          required_points: 25,
          unlocked: false,
          reward_summaries: ["+5% Mining XP"],
        },
      ],
      points_needed: 15,
      can_reach_target: true,
      total_rush_hours: Number.NaN,
      rush_points_gained: 2,
      recommended_steps: [nanStep],
      all_tasks: [nanStep, infTask, nullTask, validTask],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") return masteryReport;
      if (cmd === "cancel_sim") return { channel: "mastery_rush", new_generation: 1 };
      return null;
    });

    const masteryView = render(
      <MasteryRushPanel
        catalog={catalog}
        profile={profile}
        lockedSkillId="MelvorBase:Mining"
      />,
    );

    expect(await screen.findByText("Mine Valid Copper")).toBeInTheDocument();
    expect(screen.getByText("3.25")).toBeInTheDocument();

    for (const title of ["Mine Broken Ore", "Mine Unbounded Ore", "Mine Missing Ore"]) {
      const row = screen.getByRole("row", { name: new RegExp(title) });
      const cells = within(row).getAllByRole("cell");
      // Est. Time (index 4) and Pts / hr (index 5) must both display "—".
      expect(cells[4]).toHaveTextContent("—");
      expect(cells[5]).toHaveTextContent("—");
    }

    // Hero earned_percent null must display "—" instead of throwing or showing NaN%.
    const progressHeading = screen.getByText("Mastery Progress");
    expect(progressHeading.parentElement).toHaveTextContent("—");
    expect(masteryView.container.textContent).not.toMatch(/NaN|Infinity/);
    masteryView.unmount();

    // Seed combat rankings with NaN, Infinity, null, and valid finite control kills_per_hr.
    const combatRankingsKey = buildRankingsCacheKey(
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

    const makeCombatRow = (
      enemyId: string,
      displayName: string,
      overrides: Partial<SkillRankingRow>,
    ): SkillRankingRow => ({
      target: { Combat: { Enemy: enemyId } },
      skill_id: "MelvorBase:Combat",
      target_id: enemyId,
      display_name: displayName,
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 500,
      effective_target_xp_per_hr: 1500,
      total_combined_xp_per_hr: 1500,
      step_only_xp_per_hr: 1500,
      step_only_gp_per_hr: 500,
      kills_per_hr: 5,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      rank_score: 1500,
      ...overrides,
    });

    setCachedRankings(combatRankingsKey, profile.id, [
      makeCombatRow("MelvorBase:GoblinNaN", "Goblin Broken", {
        kills_per_hr: Number.NaN,
        effective_target_xp_per_hr: Number.NaN,
        true_net_gp_per_hr: Number.NaN,
        death_probability: Number.NaN,
      }),
      makeCombatRow("MelvorBase:GoblinInf", "Goblin Unbounded", {
        kills_per_hr: Number.POSITIVE_INFINITY,
        effective_target_xp_per_hr: Number.POSITIVE_INFINITY,
        true_net_gp_per_hr: Number.NEGATIVE_INFINITY,
        death_probability: Number.POSITIVE_INFINITY,
      }),
      makeCombatRow("MelvorBase:GoblinNull", "Goblin Missing", {
        kills_per_hr: null,
      }),
      makeCombatRow("MelvorBase:GoblinValid", "Goblin Valid", {
        kills_per_hr: 4.5,
        effective_target_xp_per_hr: 2400,
        true_net_gp_per_hr: 800,
      }),
    ]);

    const methodsView = render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        activeSkillId="MelvorBase:Combat"
        selectedTarget={null}
        onSelectTarget={vi.fn()}
        mode="SteadyState"
        onChangeMode={vi.fn()}
        objective="EffectiveTargetXpPerHr"
        report={null}
      />,
    );

    // Control enemy confirms cached combat sim lookup matched.
    const validRow = screen.getByTestId("skill-method-row-MelvorBase:GoblinValid");
    expect(within(validRow).getAllByRole("cell")[2]).toHaveTextContent("4.5 k/h");

    // Non-finite / null kills_per_hr rows render "—" cleanly with zero NaN/Infinity strings.
    for (const enemyId of [
      "MelvorBase:GoblinNaN",
      "MelvorBase:GoblinInf",
      "MelvorBase:GoblinNull",
    ]) {
      const row = screen.getByTestId(`skill-method-row-${enemyId}`);
      expect(within(row).getAllByRole("cell")[2]).toHaveTextContent("—");
    }
    for (const enemyId of ["MelvorBase:GoblinNaN", "MelvorBase:GoblinInf"]) {
      const row = screen.getByTestId(`skill-method-row-${enemyId}`);
      expect(row).not.toHaveTextContent("Safe");
      expect(row).not.toHaveTextContent("Infinity% death");
      expect(within(row).getByTitle("Simulated death probability unavailable")).toHaveTextContent(
        "—",
      );
    }
    expect(methodsView.container.textContent).not.toMatch(/NaN|Infinity/);
  });

  it("W4-FE-5a: App reimportLatestLocalSave does not clobber a dirty profile edited while importLocalSave is in-flight", async ({
    onTestFinished,
  }) => {
    stubMemoryLocalStorage({});
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog("w4-reimport-dirty-md5");
    const heroA = createDefaultProfile("hero_a", "Hero A", catalog);
    heroA.source_save_path = "/saves/hero_a.sav";
    const importDeferred = createDeferred<{ profile: PlayerProfile; warnings: string[] }>();

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog, false));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") {
        return Promise.resolve([
          {
            id: heroA.id,
            name: heroA.name,
            schema_version: 1,
            total_level: 20,
            is_demo: false,
            updated_at_epoch_ms: 1734480000000,
          },
        ]);
      }
      if (cmd === "load_profile") return Promise.resolve(heroA);
      if (cmd === "discover_local_saves") {
        return Promise.resolve([
          {
            path: "/saves/hero_a.sav",
            steam_id: "76561198000000000",
            file_name: "hero_a.sav",
            is_backup: false,
            modified_epoch_ms: 1734480005000,
            header: null,
          },
        ]);
      }
      if (cmd === "import_local_save") return importDeferred.promise;
      if (cmd === "start_skill_rankings") return Promise.resolve({ job_id: 1 });
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "prewarm", new_generation: 1 });
      if (cmd.startsWith("prewarm_")) return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(<App />);

    // Open Profile tab once initial hero_a profile has loaded.
    const profileTab = await screen.findByRole("tab", { name: "Profile & Loadouts" });
    await waitFor(() => {
      expect(profileTab).toHaveTextContent("Hero A");
    });
    fireEvent.click(profileTab);

    // Emit startup sync completion so App loads catalog and kicks off reimportLatestLocalSave.
    act(() => {
      emitEvent("sync:status", makeSyncStatus(catalog, true));
    });

    const nameInput = await screen.findByLabelText("Profile Name");
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("import_local_save", {
        path: "/saves/hero_a.sav",
        save_to_profiles: false,
      });
    });

    // User dirties the active profile while importLocalSave is still in-flight.
    fireEvent.change(nameInput, { target: { value: "Hero A Manual Edit" } });
    expect(nameInput).toHaveValue("Hero A Manual Edit");

    // Resolve the stale in-flight auto-reimport.
    await act(async () => {
      importDeferred.resolve({
        profile: { ...heroA, name: "Stale Auto Reimport" },
        warnings: [],
      });
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(mockInvoke).not.toHaveBeenCalledWith("save_profile", expect.anything());
    expect(screen.getByLabelText("Profile Name")).toHaveValue("Hero A Manual Edit");
    expect(screen.queryByText(/Auto-loaded latest save/)).toBeNull();
  });

  it("W4-FE-5b: App reimportLatestLocalSave does not clobber a switched profile while discoverLocalSaves is in-flight", async ({
    onTestFinished,
  }) => {
    stubMemoryLocalStorage({});
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog("w4-reimport-switch-md5");
    const heroA = createDefaultProfile("hero_a", "Hero A", catalog);
    heroA.source_save_path = "/saves/hero_a.sav";
    const heroB = createDefaultProfile("hero_b", "Hero B", catalog);
    const discoverDeferred = createDeferred<
      Array<{
        path: string;
        steam_id: string;
        file_name: string;
        is_backup: boolean;
        modified_epoch_ms: number | null;
        header: null;
      }>
    >();

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog, false));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") {
        return Promise.resolve([
          {
            id: heroA.id,
            name: heroA.name,
            schema_version: 1,
            total_level: 20,
            is_demo: false,
            updated_at_epoch_ms: 1734480000000,
          },
          {
            id: heroB.id,
            name: heroB.name,
            schema_version: 1,
            total_level: 45,
            is_demo: false,
            updated_at_epoch_ms: 1734480001000,
          },
        ]);
      }
      if (cmd === "load_profile") {
        return Promise.resolve(args?.profile_id === "hero_b" ? heroB : heroA);
      }
      if (cmd === "discover_local_saves") return discoverDeferred.promise;
      if (cmd === "import_local_save") {
        return Promise.resolve({
          profile: { ...heroA, name: "Stale Auto Reimport" },
          warnings: [],
        });
      }
      if (cmd === "start_skill_rankings") return Promise.resolve({ job_id: 1 });
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "prewarm", new_generation: 1 });
      if (cmd.startsWith("prewarm_")) return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(<App />);

    const profileTab = await screen.findByRole("tab", { name: "Profile & Loadouts" });
    await waitFor(() => {
      expect(profileTab).toHaveTextContent("Hero A");
    });
    fireEvent.click(profileTab);

    act(() => {
      emitEvent("sync:status", makeSyncStatus(catalog, true));
    });

    await screen.findByLabelText("Profile Name");
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("discover_local_saves", {});
    });

    // Switch to Hero B (clean, non-dirty profile) while discoverLocalSaves is still in-flight.
    const profileSelect = screen.getByRole("combobox", { name: "Profile" });
    fireEvent.change(profileSelect, { target: { value: "hero_b" } });
    await waitFor(() => {
      expect(screen.getByLabelText("Profile Name")).toHaveValue("Hero B");
    });

    // Now allow discoverLocalSaves to finish for hero_a; import_local_save must NOT run.
    await act(async () => {
      discoverDeferred.resolve([
        {
          path: "/saves/hero_a.sav",
          steam_id: "76561198000000000",
          file_name: "hero_a.sav",
          is_backup: false,
          modified_epoch_ms: 1734480005000,
          header: null,
        },
      ]);
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(mockInvoke).not.toHaveBeenCalledWith("import_local_save", expect.anything());
    expect(screen.getByRole("combobox", { name: "Profile" })).toHaveValue("hero_b");
    expect(screen.getByLabelText("Profile Name")).toHaveValue("Hero B");
    expect(screen.queryByText(/Auto-loaded latest save/)).toBeNull();
  });

  it("W4-FE-5c: App reimportLatestLocalSave does not clobber a switched profile while importLocalSave is in-flight", async ({
    onTestFinished,
  }) => {
    stubMemoryLocalStorage({});
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog("w4-reimport-import-switch-md5");
    const heroA = createDefaultProfile("hero_a", "Hero A", catalog);
    heroA.source_save_path = "/saves/hero_a.sav";
    const heroB = createDefaultProfile("hero_b", "Hero B", catalog);
    const importDeferred = createDeferred<{ profile: PlayerProfile; warnings: string[] }>();

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog, false));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") {
        return Promise.resolve([
          {
            id: heroA.id,
            name: heroA.name,
            schema_version: 1,
            total_level: 20,
            is_demo: false,
            updated_at_epoch_ms: 1734480000000,
          },
          {
            id: heroB.id,
            name: heroB.name,
            schema_version: 1,
            total_level: 45,
            is_demo: false,
            updated_at_epoch_ms: 1734480001000,
          },
        ]);
      }
      if (cmd === "load_profile") {
        return Promise.resolve(args?.profile_id === "hero_b" ? heroB : heroA);
      }
      if (cmd === "discover_local_saves") {
        return Promise.resolve([
          {
            path: "/saves/hero_a.sav",
            steam_id: "76561198000000000",
            file_name: "hero_a.sav",
            is_backup: false,
            modified_epoch_ms: 1734480005000,
            header: null,
          },
        ]);
      }
      if (cmd === "import_local_save") return importDeferred.promise;
      if (cmd === "start_skill_rankings") return Promise.resolve({ job_id: 1 });
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "prewarm", new_generation: 1 });
      if (cmd.startsWith("prewarm_")) return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(<App />);

    const profileTab = await screen.findByRole("tab", { name: "Profile & Loadouts" });
    await waitFor(() => {
      expect(profileTab).toHaveTextContent("Hero A");
    });
    fireEvent.click(profileTab);

    act(() => {
      emitEvent("sync:status", makeSyncStatus(catalog, true));
    });

    await screen.findByLabelText("Profile Name");
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("import_local_save", {
        path: "/saves/hero_a.sav",
        save_to_profiles: false,
      });
    });

    const profileSelect = screen.getByRole("combobox", { name: "Profile" });
    fireEvent.change(profileSelect, { target: { value: "hero_b" } });
    await waitFor(() => {
      expect(screen.getByLabelText("Profile Name")).toHaveValue("Hero B");
    });

    await act(async () => {
      importDeferred.resolve({
        profile: { ...heroA, name: "Stale Auto Reimport" },
        warnings: [],
      });
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(screen.getByRole("combobox", { name: "Profile" })).toHaveValue("hero_b");
    expect(screen.getByLabelText("Profile Name")).toHaveValue("Hero B");
    expect(screen.queryByText(/Auto-loaded latest save/)).toBeNull();
  });

  it("W4-FE-5d: App bootstrap does not reimport stale Hero A after switching to Hero B during loadProfile", async ({
    onTestFinished,
  }) => {
    stubMemoryLocalStorage({});
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });

    const catalog = makeCatalog("w4-bootstrap-switch-md5");
    const heroA = createDefaultProfile("hero_a", "Hero A", catalog);
    heroA.source_save_path = "/saves/hero_a.sav";
    const heroB = createDefaultProfile("hero_b", "Hero B", catalog);
    const loadHeroADeferred = createDeferred<PlayerProfile>();

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return Promise.resolve(makeSyncStatus(catalog, true));
      if (cmd === "get_catalog_index") return Promise.resolve(catalog);
      if (cmd === "list_profiles") {
        return Promise.resolve([
          {
            id: heroA.id,
            name: heroA.name,
            schema_version: 1,
            total_level: 20,
            is_demo: false,
            updated_at_epoch_ms: 1734480000000,
          },
          {
            id: heroB.id,
            name: heroB.name,
            schema_version: 1,
            total_level: 45,
            is_demo: false,
            updated_at_epoch_ms: 1734480001000,
          },
        ]);
      }
      if (cmd === "load_profile") {
        return args?.profile_id === "hero_b"
          ? Promise.resolve(heroB)
          : loadHeroADeferred.promise;
      }
      if (cmd === "discover_local_saves") {
        return Promise.resolve([
          {
            path: "/saves/hero_a.sav",
            steam_id: "76561198000000000",
            file_name: "hero_a.sav",
            is_backup: false,
            modified_epoch_ms: 1734480005000,
            header: null,
          },
        ]);
      }
      if (cmd === "import_local_save") {
        return Promise.resolve({
          profile: { ...heroA, name: "Stale Auto Reimport" },
          warnings: [],
        });
      }
      if (cmd === "start_skill_rankings") return Promise.resolve({ job_id: 1 });
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "prewarm", new_generation: 1 });
      if (cmd.startsWith("prewarm_")) return Promise.resolve([]);
      return Promise.resolve(null);
    });

    render(<App />);

    const profileTab = await screen.findByRole("tab", { name: "Profile & Loadouts" });
    fireEvent.click(profileTab);

    const profileSelect = await screen.findByRole("combobox", { name: "Profile" });
    await waitFor(() => {
      expect(within(profileSelect).getByRole("option", { name: /Hero B/ })).toBeInTheDocument();
    });

    // Switch to Hero B while bootstrap's initial loadProfile("hero_a") is still in-flight.
    fireEvent.change(profileSelect, { target: { value: "hero_b" } });
    await waitFor(() => {
      expect(profileSelect).toHaveValue("hero_b");
      expect(profileTab).toHaveTextContent("Hero B");
    });

    // Now resolve the stale loadProfile("hero_a").
    await act(async () => {
      loadHeroADeferred.resolve(heroA);
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(screen.getByLabelText("Profile Name")).toHaveValue("Hero B");
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("discover_local_saves", expect.anything());
    expect(mockInvoke).not.toHaveBeenCalledWith("import_local_save", expect.anything());
    expect(screen.getByRole("combobox", { name: "Profile" })).toHaveValue("hero_b");
    expect(screen.getByLabelText("Profile Name")).toHaveValue("Hero B");
    expect(screen.queryByText(/Auto-loaded latest save/)).toBeNull();
  });

  it("W4-FE-6: CalculatorView handleAutoEquipNode acquires foreground sim and cancels 'auto_equip' on cancel and unmount", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("w4-calc-autoequip", "Calc Hero", catalog);
    const target: ChainTarget = {
      SkillAction: { Woodcutting: { recipe_id: "MelvorBase:NormalTree" } },
    };
    const rootNode = makeNodeReport();
    const simReport = makeChainReport(rootNode, target);

    const onPause = vi.fn();
    const onResume = vi.fn();
    registerBackgroundPrewarmController({ onPause, onResume });

    const autoEquipDeferred1 = createDeferred<AutoEquipResult>();
    const autoEquipDeferred2 = createDeferred<AutoEquipResult>();
    let autoEquipCallCount = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "start_chain_sim") return Promise.resolve({ job_id: 1 });
      if (cmd === "run_auto_equip") {
        autoEquipCallCount += 1;
        return autoEquipCallCount === 1
          ? autoEquipDeferred1.promise
          : autoEquipDeferred2.promise;
      }
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "auto_equip", new_generation: 1 });
      return Promise.resolve(null);
    });

    const baseProps = {
      catalog,
      profile,
      syncStatus: makeSyncStatus(catalog, true),
      denominator: "WallClockMax" as const,
      previewLocked: false,
      trialDepth: 2000 as const,
      selectedTarget: target,
      widgetLayout: {
        preset: "custom" as const,
        widgets: [{ id: "chain" as const, span: 12 as const }],
      },
      onSelectTarget: vi.fn(),
      onChangeProfile: vi.fn(),
      onSaveProfile: vi.fn().mockResolvedValue(undefined),
      onOpenAfkSchedule: vi.fn(),
      onOpenCombatLab: vi.fn(),
    };

    const { rerender, unmount } = render(
      <CalculatorView {...baseProps} cancelGeneration={0} />,
    );

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything());
    });

    // Complete initial chain sim so foreground slot is released before testing Auto-Equip.
    act(() => {
      emitEvent("sim:complete", {
        job_id: 1,
        trials_completed: 64,
        report: simReport,
      });
    });

    const autoEquipBtn = await screen.findByRole("button", { name: /Auto-Equip/i });
    expect(hasActiveForegroundSim()).toBe(false);
    onPause.mockClear();

    // 1. Trigger Auto-Equip -> acquires foreground sim and pauses background prewarm.
    fireEvent.click(autoEquipBtn);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_auto_equip", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);
    expect(onPause).toHaveBeenCalledTimes(1);

    // 2. Global cancelGeneration bump cancels "auto_equip" and releases foreground sim immediately.
    rerender(<CalculatorView {...baseProps} cancelGeneration={1} />);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "auto_equip" });
    });
    expect(hasActiveForegroundSim()).toBe(false);

    // Resolving the stale first auto-equip promise after cancel must not crash or re-acquire foreground.
    await act(async () => {
      autoEquipDeferred1.resolve({
        goal: "MaxNetGpPerHr",
        skill_id: "MelvorBase:Woodcutting",
        recommended_loadout: createEmptySkillLoadout(),
        active_set_bonuses: [],
        slot_diffs: [],
        baseline_xp_per_hr: 1000,
        baseline_net_gp_per_hr: 500,
        baseline_actions_per_hr: 100,
        baseline_death_probability: 0,
        baseline_lethal_oneshot_warning: false,
        recommended_xp_per_hr: 1200,
        recommended_net_gp_per_hr: 600,
        recommended_actions_per_hr: 120,
        recommended_death_probability: 0,
        recommended_lethal_oneshot_warning: false,
        delta_xp_per_hr: 200,
        delta_net_gp_per_hr: 100,
        delta_actions_per_hr: 20,
        delta_death_probability: 0,
        consumables_modified: false,
        candidates_evaluated: 4,
        warnings: [],
      });
      await Promise.resolve();
    });
    expect(hasActiveForegroundSim()).toBe(false);

    // 3. Trigger Auto-Equip again, then unmount while in-flight -> cancels "auto_equip" & releases slot.
    onPause.mockClear();
    mockInvoke.mockClear();
    fireEvent.click(screen.getByRole("button", { name: /Auto-Equip/i }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_auto_equip", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);
    expect(onPause).toHaveBeenCalledTimes(1);

    unmount();
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "auto_equip" });
    expect(hasActiveForegroundSim()).toBe(false);
  });

  it("W4-FE-7: SourceDropdown acquires foreground sim on loadAlternatives and releases on completion, close, and unmount", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("w4-source-dd", "Dropdown Hero", catalog);
    const target: ChainTarget = { Item: { item_id: "MelvorBase:CopperOre" } };
    const node = makeNodeReport({
      node_path: ["MelvorBase:CopperOre"],
      node_path_key: "MelvorBase:CopperOre",
      item_id: "MelvorBase:CopperOre",
      display_name: "Copper Ore",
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
    });
    const chainRequest: ChainRequest = {
      profile,
      target,
      mode: "SteadyState",
      denominator: "WallClockMax",
      objective: "TrueNetGpPerHr",
    };

    const onPause = vi.fn();
    const onResume = vi.fn();
    registerBackgroundPrewarmController({ onPause, onResume });

    const deferredCompletion = createDeferred<AlternativePreview[]>();
    const deferredClose = createDeferred<AlternativePreview[]>();
    const deferredUnmount = createDeferred<AlternativePreview[]>();
    let previewCall = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "preview_alternatives") {
        previewCall += 1;
        if (previewCall === 1) return deferredCompletion.promise;
        if (previewCall === 2) return deferredClose.promise;
        return deferredUnmount.promise;
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: "alternatives", new_generation: 1 });
      }
      return Promise.resolve(null);
    });

    const { unmount, rerender } = render(
      <SourceDropdown
        node={node}
        chainRequest={chainRequest}
        catalog={catalog}
        previewLocked={false}
        onSelectSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
      />,
    );

    const trigger = screen.getByRole("button", { name: /Copper Vein/i });
    expect(hasActiveForegroundSim()).toBe(false);

    // 1. Completion path: open -> acquires foreground sim -> resolve -> releases foreground sim.
    fireEvent.click(trigger);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("preview_alternatives", {
        req: chainRequest,
        node_path: node.node_path,
      });
    });
    expect(hasActiveForegroundSim()).toBe(true);
    expect(onPause).toHaveBeenCalledTimes(1);

    await act(async () => {
      deferredCompletion.resolve([
        {
          source_id: node.source_id,
          source_kind: node.source_kind,
          label: "Copper Vein",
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
        },
      ]);
      await Promise.resolve();
    });
    expect(hasActiveForegroundSim()).toBe(false);

    // Close completed dropdown before testing close-while-in-flight path.
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    // Closing leaves a completed comparison hot. Changing the request retires it.
    fireEvent.click(trigger);
    expect(previewCall).toBe(1);
    expect(hasActiveForegroundSim()).toBe(false);
    fireEvent.click(trigger);
    rerender(<SourceDropdown node={node} chainRequest={{ ...chainRequest, seed: 7 }}
      catalog={catalog} previewLocked={false} onSelectSource={vi.fn()} onSavePreferredSource={vi.fn()} />);

    // 2. Close-while-in-flight path: open -> in-flight -> close -> cancels "alternatives" & releases slot.
    onPause.mockClear();
    mockInvoke.mockClear();
    fireEvent.click(trigger);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("preview_alternatives", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);
    expect(onPause).toHaveBeenCalledTimes(1);

    fireEvent.click(trigger);
    expect(hasActiveForegroundSim()).toBe(false);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "alternatives" });

    // 3. Unmount-while-in-flight path: open -> in-flight -> unmount -> cancels "alternatives" & releases slot.
    onPause.mockClear();
    mockInvoke.mockClear();
    fireEvent.click(trigger);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("preview_alternatives", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);
    expect(onPause).toHaveBeenCalledTimes(1);

    unmount();
    expect(hasActiveForegroundSim()).toBe(false);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "alternatives" });
  });

  it("C2-FE-1: CombatLabView releases foreground sim slot on cancelGeneration, exact cache hit, and unmount", async () => {
    resetSimScheduler();
    clearSimCache();
    const catalog = makeCatalog();
    catalog.enemies = [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon: "",
        attack_level: 1,
        strength_level: 1,
        defence_level: 1,
        ranged_level: 1,
        magic_level: 1,
        hitpoints: 50,
        combat_level: 2,
        attack_interval_ms: 2000,
        max_hit: 5,
        attack_style: "MelvorBase:Melee",
        is_boss: false,
        area_ids: ["MelvorBase:Forest"],
        requirements: [],
        unlock_requirements: [],
      } as unknown as CatalogIndexDto["enemies"][number],
      {
        id: "MelvorBase:Rat",
        display_name: "Rat",
        icon: "",
        attack_level: 1,
        strength_level: 1,
        defence_level: 1,
        ranged_level: 1,
        magic_level: 1,
        hitpoints: 40,
        combat_level: 1,
        attack_interval_ms: 2000,
        max_hit: 4,
        attack_style: "MelvorBase:Melee",
        is_boss: false,
        area_ids: ["MelvorBase:Forest"],
        requirements: [],
        unlock_requirements: [],
      } as unknown as CatalogIndexDto["enemies"][number],
    ];
    const profile = createDefaultProfile("c2-combat", "Combat Hero", catalog);
    const pendingCombat = new Promise<never>(() => {});
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "run_combat_lab") return pendingCombat;
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "combat_lab", new_generation: 1 });
      return Promise.resolve(null);
    });

    const emptyDist: DistributionSummary = {
      mean: 0,
      p50: 0,
      p10: 0,
      p90: 0,
      min: 0,
      max: 0,
      sample_count: 0,
      histogram: [],
    };
    const cachedReport = {
      target: { Enemy: "MelvorBase:Rat" },
      trials_completed: 250,
      loadout_used: createEmptySkillLoadout(),
      encounter_summary: null,
      dungeon_waves: [],
      kills_per_hr: 100,
      dungeon_clears_per_hr: 0,
      death_probability: 0,
      survival_probability: 1,
      lethal_oneshot_warning: false,
      food_exhaustion_death_rate: 0,
      auto_eat_triggers_per_hr: 0,
      food_per_hr: 0,
      food_gp_cost_per_hr: 0,
      prayer_points_per_hr: 0,
      runes_per_hr: {},
      total_runes_per_hr: 0,
      ammo_per_hr: 0,
      consumable_gp_cost_per_hr: 0,
      gross_loot_gp_per_hr: 0,
      net_gp_per_hr: 0,
      xp_per_hr: {},
      total_xp_per_hr: 0,
      slayer_coins_per_hr: 0,
      effects_applied_per_hr: {},
      kills_per_hr_dist: emptyDist,
      food_per_hr_dist: emptyDist,
      net_gp_per_hr_dist: emptyDist,
      final_stats: {
        global_stats: {},
        component_stats: {},
        auto_eat_threshold: { stat_key: "auto_eat_threshold", final_value: 0.4, clamped_from: null, contributions: [] },
        auto_eat_limit: { stat_key: "auto_eat_limit", final_value: 0.8, clamped_from: null, contributions: [] },
        auto_eat_efficiency: { stat_key: "auto_eat_efficiency", final_value: 1, clamped_from: null, contributions: [] },
        unmodeled_modifiers: [],
      },
      slayer_per_enemy: {},
    };
    const cachedKey = buildCombatLabCacheKey(
      {
        profile,
        target: { Enemy: "MelvorBase:Rat" },
        loadout_override: null,
        duration_hours: 1,
        trials: 250,
        progression_mode: "Dynamic",
        fighting_slayer_task: false,
        slayer_master_id: null,
        time_weather: profile.time_weather,
      },
      catalog,
    );
    setCachedCombatLab(cachedKey, profile.id, cachedReport as never);

    const commonProps = {
      catalog,
      profile,
      syncStatus: { synced: true, message: "Synced" } as SyncStatusDto,
      previewLocked: false,
      trialDepth: 2000 as const,
      onSelectTarget: () => {},
      onChangeProfile: () => {},
      onSaveProfile: async () => {},
      onOpenCalculator: () => {},
    };

    const goblinTarget = { Enemy: "MelvorBase:Goblin" as const };
    const ratTarget = { Enemy: "MelvorBase:Rat" as const };

    // 1. cancelGeneration releases foreground slot while run_combat_lab stays pending.
    const { rerender, unmount } = render(
      <CombatLabView {...commonProps} selectedTarget={goblinTarget} cancelGeneration={0} />,
    );
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_combat_lab", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);

    rerender(
      <CombatLabView {...commonProps} selectedTarget={goblinTarget} cancelGeneration={1} />,
    );
    await waitFor(() => {
      expect(hasActiveForegroundSim()).toBe(false);
    });

    // 2. Switching to an exact cached target releases slot even while prior request stalls.
    unmount();
    mockInvoke.mockClear();
    const { rerender: rerender2, unmount: unmountCache } = render(
      <CombatLabView {...commonProps} selectedTarget={goblinTarget} cancelGeneration={0} />,
    );
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_combat_lab", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);
    mockInvoke.mockClear();
    rerender2(
      <CombatLabView {...commonProps} selectedTarget={ratTarget} cancelGeneration={0} />,
    );
    await waitFor(() => {
      expect(hasActiveForegroundSim()).toBe(false);
    });
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "combat_lab" });
    expect(mockInvoke).not.toHaveBeenCalledWith("run_combat_lab", expect.anything());
    unmountCache();

    // 3. Unmount releases slot immediately while request stays pending.
    mockInvoke.mockClear();
    const { unmount: unmount2 } = render(
      <CombatLabView {...commonProps} selectedTarget={goblinTarget} cancelGeneration={0} />,
    );
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_combat_lab", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);
    unmount2();
    expect(hasActiveForegroundSim()).toBe(false);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "combat_lab" });
  });

  it("C2-FE-2: LoadoutBuilder Reset Override cancels in-flight auto_equip, releases slot, and clears Undo banner", async () => {
    resetSimScheduler();
    const catalog = makeCatalog();
    catalog.enemies = [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon: "",
        attack_level: 1,
        strength_level: 1,
        defence_level: 1,
        ranged_level: 1,
        magic_level: 1,
        hitpoints: 50,
        combat_level: 2,
        attack_interval_ms: 2000,
        max_hit: 5,
        attack_style: "MelvorBase:Melee",
        is_boss: false,
        area_ids: [],
        requirements: [],
        unlock_requirements: [],
      } as unknown as CatalogIndexDto["enemies"][number],
    ];
    const baseProfile = createDefaultProfile("c2-loadout", "Loadout Hero", catalog);
    const profile: PlayerProfile = {
      ...baseProfile,
      slayer_preferences: {
        ...baseProfile.slayer_preferences,
        enemy_loadouts: {
          "MelvorBase:Goblin": createEmptySkillLoadout(),
        },
      },
    };
    const autoEquipDeferred = createDeferred<AutoEquipResult>();
    const onChangeProfile = vi.fn();
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "run_auto_equip") return autoEquipDeferred.promise;
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "auto_equip", new_generation: 1 });
      return Promise.resolve(null);
    });

    render(
      <LoadoutBuilder
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onChangeProfile={onChangeProfile}
      />,
    );

    // Switch to Combat skill context and select Goblin override.
    const skillSelect = screen.getByRole("combobox", { name: /Skill/i });
    fireEvent.change(skillSelect, { target: { value: "MelvorBase:Combat" } });
    const enemySelect = await screen.findByLabelText("Per-Enemy Combat Override");
    fireEvent.change(enemySelect, { target: { value: "MelvorBase:Goblin" } });

    const autoBtn = screen.getByRole("button", { name: /Auto-Equip/i });
    fireEvent.click(autoBtn);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_auto_equip", expect.anything());
    });
    expect(hasActiveForegroundSim()).toBe(true);

    // Reset Override must cancel auto_equip and release the foreground slot immediately.
    const resetBtn = screen.getByRole("button", { name: "Reset Override" });
    fireEvent.click(resetBtn);
    expect(hasActiveForegroundSim()).toBe(false);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "auto_equip" });
    expect(onChangeProfile).toHaveBeenCalled();

    // Even if the stale promise resolves later, no Undo banner appears.
    await act(async () => {
      autoEquipDeferred.resolve({
        loadout: createEmptySkillLoadout(),
        rationale: "Stale override",
        goal: "MaxXpPerHr",
        score: 1,
        warnings: [],
        recommended_lethal_oneshot_warning: false,
      } as unknown as AutoEquipResult);
      await Promise.resolve();
    });
    expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();

    // Also verify completed Auto-Equip Undo banner is cleared when Reset Override is clicked.
    const completedDeferred = createDeferred<AutoEquipResult>();
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "run_auto_equip") return completedDeferred.promise;
      if (cmd === "cancel_sim") return Promise.resolve({ channel: "auto_equip", new_generation: 2 });
      return Promise.resolve(null);
    });
    fireEvent.click(autoBtn);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_auto_equip", expect.anything());
    });
    await act(async () => {
      completedDeferred.resolve({
        recommended_loadout: createEmptySkillLoadout(),
        baseline_score: 100,
        recommended_score: 200,
        delta_score: 100,
        score_unit: "XP/hr",
        slot_diffs: [],
        warnings: [],
        recommended_lethal_oneshot_warning: false,
      } as unknown as AutoEquipResult);
      await Promise.resolve();
    });
    expect(await screen.findByRole("button", { name: /Undo/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Reset Override" }));
    expect(screen.queryByRole("button", { name: /Undo/i })).not.toBeInTheDocument();
  });

  it("C2-FE-3 & C2-FE-4: PlannerView Encounter select avoids JSON.parse crash and planner/simCache reject corrupt persisted shapes", () => {
    clearSimCache();
    stubMemoryLocalStorage();
    const catalog = makeCatalog();
    catalog.enemies = [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon: "",
        attack_level: 1,
        strength_level: 1,
        defence_level: 1,
        ranged_level: 1,
        magic_level: 1,
        hitpoints: 50,
        combat_level: 2,
        attack_interval_ms: 2000,
        max_hit: 5,
        attack_style: "MelvorBase:Melee",
        is_boss: false,
        area_ids: [],
        requirements: [],
        unlock_requirements: [],
      } as unknown as CatalogIndexDto["enemies"][number],
    ];
    const profile = createDefaultProfile("c2-corrupt", "Corrupt Hero", catalog);

    // Corrupt route history entries must be filtered out instead of crashing PlannerView.
    localStorage.setItem(
      `mi2.route.v1.${profile.id}`,
      JSON.stringify([
        { goal: { Item: null }, max_upgrades: 2, setup_hours: 4, excluded_skills: [] },
        { goal: { Combat: { target: null } }, max_upgrades: 2, setup_hours: 4, excluded_skills: [] },
        { goal: { Item: { item_id: "MelvorBase:Log", quantity: 0, final_bank: false } }, max_upgrades: 1, setup_hours: 2, excluded_skills: [] },
        { goal: { Item: { item_id: "MelvorBase:Log", quantity: 5, final_bank: false } }, max_upgrades: 1, setup_hours: 2, excluded_skills: [] },
      ]),
    );
    const routes = rememberedRoutes(profile.id);
    expect(routes).toHaveLength(1);
    expect(routes[0].goal).toEqual({
      Item: { item_id: "MelvorBase:Log", quantity: 5, final_bank: false },
    });

    // Corrupt pinned guide entries missing settings fields or guide maps must return null.
    localStorage.setItem(
      `mi2.activeGuide.v1.${profile.id}`,
      JSON.stringify({ version: 1, report: { guide: {} } }),
    );
    expect(loadPinnedGuide(profile.id)).toBeNull();
    localStorage.setItem(
      `mi2.activeGuide.v1.${profile.id}`,
      JSON.stringify({
        version: 1,
        settings: {
          goal: { Guide: { targets: {}, allow_sell_surplus: true, use_bank_stock: true } },
        },
        report: { guide: {} },
      }),
    );
    expect(loadPinnedGuide(profile.id)).toBeNull();
    localStorage.setItem(
      `mi2.activeGuide.v1.${profile.id}`,
      JSON.stringify({
        version: 1,
        settings: {
          goal: { Guide: { targets: {}, allow_sell_surplus: true, use_bank_stock: true } },
          excluded_skills: [],
          max_upgrades: 10,
          setup_hours: 120,
        },
        report: { guide: {} },
      }),
    );
    expect(loadPinnedGuide(profile.id)).toBeNull();
    const validPinned = {
      version: 1,
      savedAtMs: Date.now(),
      settings: {
        goal: { Guide: { targets: {}, allow_sell_surplus: true, use_bank_stock: true } },
        excluded_skills: [],
        max_upgrades: 10,
        setup_hours: 120,
      },
      report: {
        guide: { targets: {}, already_complete: {} },
        warnings: [],
        rejected: [],
      },
      baselineLevels: {},
      baselineBank: {},
    };
    localStorage.setItem(`mi2.activeGuide.v1.${profile.id}`, JSON.stringify(validPinned));
    expect(loadPinnedGuide(profile.id)).toEqual(validPinned);

    // Corrupt planner cache entry with null value must return null instead of throwing TypeError.
    const cacheKey = buildPlannerCacheKey(
      {
        goal: { Level: { skill_id: "MelvorBase:Woodcutting", level: 10 } },
        max_upgrades: 0,
        setup_hours: 0,
        excluded_skills: [],
        profile,
        deep: false,
      },
      catalog,
    );
    localStorage.setItem(
      "mi2.simCache.v53.planner",
      JSON.stringify([{ key: cacheKey, profileId: profile.id, savedAtMs: Date.now(), value: null }]),
    );
    expect(lookupPlanner(cacheKey, profile)).toBeNull();

    // PlannerView Encounter <select> must ignore malformed value without throwing SyntaxError.
    render(
      <PlannerView
        catalog={catalog}
        profile={profile}
        activeSkill="MelvorBase:Combat"
        initialGoal={{
          Combat: {
            target: { Enemy: "MelvorBase:Goblin" },
            duration_hours: 1,
            loadout_override: null,
            fighting_slayer_task: false,
          },
        }}
        onSchedule={() => {}}
        cancelGeneration={0}
      />,
    );
    const encounterSelect = screen.getByLabelText("Encounter");
    expect(() => {
      fireEvent.change(encounterSelect, { target: { value: "{bad-json" } });
    }).not.toThrow();
    expect(encounterSelect).toHaveValue(JSON.stringify({ Enemy: "MelvorBase:Goblin" }));
  });

  it("C3-FE-1: readPlan rejects corrupt nodeOverrides, mode, and baseline payloads", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("c3-plan", "Hero", catalog);
    stubMemoryLocalStorage();
    const fp = catalog.fingerprint!.melvor_base_md5;
    const basePlan = {
      fingerprint: fp,
      target: { Item: { item_id: "MelvorBase:CopperOre" } },
      mode: { TargetQuantity: 5 },
      objective: "FastestTime",
      progressionMode: "Dynamic",
      selfSupply: true,
      nodeOverrides: {},
      keepByproducts: [],
      denominator: "ActiveTime",
      previewLocked: false,
      trialDepth: 2000,
      baseline: null,
    };

    // Corrupt nodeOverrides value
    localStorage.setItem(
      `mi2.plan.v1.${profile.id}`,
      JSON.stringify({ ...basePlan, nodeOverrides: { root: null } }),
    );
    expect(readPlan(profile.id, catalog)).toBeNull();

    // Corrupt mode.TargetXp
    localStorage.setItem(
      `mi2.plan.v1.${profile.id}`,
      JSON.stringify({ ...basePlan, mode: { TargetXp: null } }),
    );
    expect(readPlan(profile.id, catalog)).toBeNull();

    // Corrupt baseline.report.target is stripped cleanly while preserving valid plan
    localStorage.setItem(
      `mi2.plan.v1.${profile.id}`,
      JSON.stringify({
        ...basePlan,
        baseline: { label: "Old", report: { target: "corrupt" } },
      }),
    );
    const withBadBaseline = readPlan(profile.id, catalog);
    expect(withBadBaseline).not.toBeNull();
    expect(withBadBaseline?.baseline).toBeNull();

    // Corrupt baseline.options.nodeOverrides nulls baseline
    localStorage.setItem(
      `mi2.plan.v1.${profile.id}`,
      JSON.stringify({
        ...basePlan,
        baseline: {
          label: "Old",
          report: {
            target: { Item: { item_id: "MelvorBase:CopperOre" } },
            mode: "SteadyState",
            denominator: "ActiveTime",
            denominator_hours: 1,
            true_net_gp_per_hr: 0,
            effective_target_xp_per_hr: 0,
            output_gp: 0,
            byproduct_gp: 0,
            direct_gp: 0,
            banked_gp: 0,
            gp_non_self_farmed_consumables: 0,
          },
          options: { ...basePlan, nodeOverrides: null },
        },
      }),
    );
    const withBadBaselineOpts = readPlan(profile.id, catalog);
    expect(withBadBaselineOpts).not.toBeNull();
    expect(withBadBaselineOpts?.baseline).toBeNull();

    // Non-boolean previewLocked is rejected
    localStorage.setItem(
      `mi2.plan.v1.${profile.id}`,
      JSON.stringify({ ...basePlan, previewLocked: "yes" }),
    );
    expect(readPlan(profile.id, catalog)).toBeNull();

    // Valid saved plan is preserved
    localStorage.setItem(`mi2.plan.v1.${profile.id}`, JSON.stringify(basePlan));
    expect(readPlan(profile.id, catalog)).toEqual(basePlan);
  });

  it("C3-FE-2: loadPinnedGuide rejects partial corrupt guide strategy and missing baseline fields", () => {
    const profileId = "c3-guide-validate";
    stubMemoryLocalStorage();
    const validSettings = {
      goal: { Guide: { targets: {}, allow_sell_surplus: true, use_bank_stock: true } },
      max_upgrades: 10,
      setup_hours: 120,
      excluded_skills: [],
    };
    const validStrategy = {
      label: "Fastest",
      route: { steps: [], final_levels: {}, buffers: [] },
      macro_phases: [],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 1,
      active_hours: 1,
      passive_hours: 0,
      is_preview: false,
    };

    // Missing macro_phases / route fields on fastest
    localStorage.setItem(
      `mi2.activeGuide.v1.${profileId}`,
      JSON.stringify({
        version: 1,
        savedAtMs: Date.now(),
        settings: validSettings,
        baselineLevels: {},
        baselineBank: {},
        report: {
          warnings: [],
          rejected: [],
          guide: { targets: {}, already_complete: {}, fastest: {} },
        },
      }),
    );
    expect(loadPinnedGuide(profileId)).toBeNull();

    // Missing baselineLevels / baselineBank / report.rejected
    localStorage.setItem(
      `mi2.activeGuide.v1.${profileId}`,
      JSON.stringify({
        version: 1,
        savedAtMs: Date.now(),
        settings: validSettings,
        report: {
          warnings: [],
          guide: { targets: {}, already_complete: {}, fastest: validStrategy },
        },
      }),
    );
    expect(loadPinnedGuide(profileId)).toBeNull();

    // Complete valid record succeeds
    const complete = {
      version: 1,
      savedAtMs: 123456,
      settings: validSettings,
      baselineLevels: { "MelvorBase:Mining": 10 },
      baselineBank: { "MelvorBase:GoldBar": 2 },
      report: {
        warnings: [],
        rejected: [],
        guide: {
          targets: { "MelvorBase:Mining": 20 },
          already_complete: {},
          fastest: validStrategy,
        },
      },
    };
    localStorage.setItem(`mi2.activeGuide.v1.${profileId}`, JSON.stringify(complete));
    expect(loadPinnedGuide(profileId)).toEqual(complete);
  });

  it("C3-FE-3: simCache drops corrupt non-planner buckets and RankingsView does not wedge", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("c3-cache", "Hero", catalog);
    const rankKey = buildRankingsCacheKey({ profile, use_bank_stock: true }, catalog);
    const chainKey = `chain:fp:${profile.id}:sig`;
    const combatKey = buildCombatLabCacheKey(
      {
        profile,
        target: { Enemy: "MelvorBase:Goblin" },
        duration_hours: 1,
        trials: 100,
        seed: 1,
      },
      catalog,
    );
    clearSimCache();
    stubMemoryLocalStorage({
      "mi2.simCache.v53.rankings": JSON.stringify([
        { key: `${rankKey}:obj`, profileId: profile.id, savedAtMs: Date.now(), value: {} },
        {
          key: `${rankKey}:nulltarget`,
          profileId: profile.id,
          savedAtMs: Date.now(),
          value: [
            {
              skill_id: "MelvorBase:Mining",
              target_id: "x",
              display_name: "X",
              target: null,
            },
          ],
        },
        {
          key: `${rankKey}:emptytarget`,
          profileId: profile.id,
          savedAtMs: Date.now(),
          value: [
            {
              skill_id: "MelvorBase:Mining",
              target_id: "x",
              display_name: "X",
              target: {},
            },
          ],
        },
        {
          key: `${rankKey}:missingfields`,
          profileId: profile.id,
          savedAtMs: Date.now(),
          value: [
            {
              skill_id: "MelvorBase:Mining",
              target: { SkillAction: { Mining: { recipe_id: "MelvorBase:CopperOre" } } },
            },
          ],
        },
      ]),
      "mi2.simCache.v53.chain": JSON.stringify([
        { key: chainKey, profileId: profile.id, savedAtMs: Date.now(), value: { bad: true } },
      ]),
      "mi2.simCache.v53.combat": JSON.stringify([
        { key: combatKey, profileId: profile.id, savedAtMs: Date.now(), value: null },
      ]),
    });

    expect(getCachedRankings(`${rankKey}:obj`)).toBeNull();
    expect(getCachedRankings(`${rankKey}:nulltarget`)).toBeNull();
    expect(getCachedRankings(`${rankKey}:emptytarget`)).toBeNull();
    expect(getCachedRankings(`${rankKey}:missingfields`)).toBeNull();
    expect(getCachedChainReport(chainKey)).toBeNull();
    expect(getCachedCombatLab(combatKey)).toBeNull();

    // Positive hydration round-trip: valid CombatLabReport and SkillRankingRow survive localStorage reload
    const emptyDist = { mean: 0, p50: 0, p90: 0, p99: 0, min: 0, max: 0 };
    const validCombatReport = {
      xp_per_hr: { "MelvorBase:Attack": 1200 },
      total_xp_per_hr: 1200,
      kills_per_hr: 45,
      kills_per_hr_dist: emptyDist,
      final_stats: {
        auto_eat_threshold: { stat_key: "t", final_value: 0.4, clamped_from: null, contributions: [] },
        auto_eat_limit: { stat_key: "l", final_value: 0.8, clamped_from: null, contributions: [] },
        auto_eat_efficiency: { stat_key: "e", final_value: 1, clamped_from: null, contributions: [] },
      },
    };
    const validRankingRow = {
      target: { SkillAction: { Mining: { recipe_id: "MelvorBase:CopperOre" } } },
      skill_id: "MelvorBase:Mining",
      target_id: "MelvorBase:CopperOre",
      display_name: "Copper Ore",
      requirement_status: "Unlocked",
    };
    const validRankKey = `${rankKey}:valid`;
    clearSimCache();
    stubMemoryLocalStorage({
      "mi2.simCache.v53.combat": JSON.stringify([
        { key: combatKey, profileId: profile.id, savedAtMs: 123, value: validCombatReport },
      ]),
      "mi2.simCache.v53.rankings": JSON.stringify([
        { key: validRankKey, profileId: profile.id, savedAtMs: 123, value: [validRankingRow] },
      ]),
    });
    expect(getCachedCombatLab(combatKey)?.value).toEqual(validCombatReport);
    expect(getCachedRankings(validRankKey)?.value).toEqual([validRankingRow]);

    // Clear and re-seed corrupt rankings so RankingsView must launch a clean scan instead of wedging
    clearSimCache();
    stubMemoryLocalStorage({
      "mi2.simCache.v53.rankings": JSON.stringify([
        { key: rankKey, profileId: profile.id, savedAtMs: Date.now(), value: {} },
      ]),
    });
    expect(getCachedRankings(rankKey)).toBeNull();

    // RankingsView must launch a clean scan instead of throwing and wedging on corrupt rankings
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") return { job_id: 77 };
      return undefined;
    });
    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={() => {}}
        onToggleGlobalKeepItem={() => {}}
        onOpenAfkSchedule={() => {}}
      />,
    );
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "start_skill_rankings",
        expect.anything(),
      );
    });
  });

  it("C3-FE-4: PlannerView does not attach stale pinnedGuide baseline to Pass-0 preview", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("c3-preview-drift", "Hero", catalog);
    profile.skills["MelvorBase:Mining"] = { level: 10, xp: 1154 };
    profile.skills["MelvorBase:Woodcutting"] = { level: 30, xp: 13_363 };
    const mkStrategy = (isPreview: boolean): GuideStrategy => ({
      label: "Fastest",
      route: {
        label: "Fastest",
        hours: 1,
        setup_hours: 0,
        manual_switches: 0,
        next_interaction_hours: 1,
        wait_hours: 0,
        check_ins: 1,
        phases: [],
        steps: [],
        crafts: [],
        upgrades: [],
        buffers: [],
        completed: 1,
        trials: 1,
        p10: 1,
        p90: 1,
        warnings: [],
        final_levels: { "MelvorBase:Mining": 40 },
      },
      macro_phases: [],
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 1,
      active_hours: 1,
      passive_hours: 0,
      is_preview: isPreview,
    });
    const makeReport = (isPreview: boolean, elapsedMs: number): PlannerReport => ({
      guide: {
        targets: { "MelvorBase:Mining": 40 },
        already_complete: {},
        allow_sell_surplus: true,
        use_bank_stock: true,
        is_preview: isPreview,
        elapsed_ms: elapsedMs,
        fastest: mkStrategy(isPreview),
        fewer_switches: null,
        synergy_highlights: [],
        unlock_summary: [],
        shadow_price_top_items: [],
      },
      deep: true,
      fastest: null,
      fewer_switches: null,
      alternatives: [],
      rejected: [],
      evaluated: 1,
      validated: 1,
      warnings: [],
      combat: [],
    });
    const settings = {
      goal: {
        Guide: {
          targets: { "MelvorBase:Mining": 40 },
          allow_sell_surplus: true,
          use_bank_stock: true,
        },
      },
      max_upgrades: 10,
      setup_hours: 120,
      excluded_skills: [],
    };
    stubMemoryLocalStorage({
      [`mi2.activeGuide.v1.${profile.id}`]: JSON.stringify({
        version: 1,
        savedAtMs: Date.now() - 10_000,
        settings,
        baselineLevels: {
          "MelvorBase:Mining": 10,
          "MelvorBase:Woodcutting": 10,
        },
        baselineBank: {},
        report: makeReport(false, 500),
      }),
    });

    const planDeferred = createDeferred<PlannerReport>();
    let capturedReqId = "";
    mockInvoke.mockImplementation(
      async (cmd: string, args?: { request_id?: string }) => {
        if (cmd === "plan_route") {
          capturedReqId = args?.request_id ?? "";
          return planDeferred.promise;
        }
        return undefined;
      },
    );

    render(
      <PlannerView
        catalog={catalog}
        profile={profile}
        activeSkill="MelvorBase:Mining"
        initialGoal={settings.goal}
        onSchedule={() => {}}
        cancelGeneration={0}
      />,
    );
    expect(screen.getByText(/Save progressed off-route/i)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Re-anchor guide from current save/i }));
    await waitFor(() => expect(capturedReqId).not.toBe(""));
    act(() => {
      emitEvent("planner:preview", {
        request_id: capturedReqId,
        report: makeReport(true, 10),
      });
    });
    await waitFor(() => {
      expect(screen.queryByText(/Save progressed off-route/i)).not.toBeInTheDocument();
    });
    planDeferred.resolve(makeReport(false, 900));
  });

  it("C3-FE-5: KpiStrip uses rose/amber warning styling for non-oneshot death risk", () => {
    const mkReport = (deathProb: number, lethal: boolean): ChainSimulationReport =>
      ({
        target: { Combat: { Enemy: "MelvorBase:Goblin" } },
        mode: "SteadyState",
        denominator: "ActiveTime",
        denominator_hours: 1,
        true_net_gp_per_hr: 0,
        effective_target_xp_per_hr: 0,
        total_xp_per_hr: 0,
        total_active_hours: 1,
        total_wall_clock_hours: 1,
        output_gp: 0,
        byproduct_gp: 0,
        direct_gp: 0,
        banked_gp: 0,
        gp_non_self_farmed_consumables: 0,
        root_actions_per_hr: 100,
        auto_eat_triggers_per_hr: 5,
        food_per_hr: 5,
        death_probability: deathProb,
        lethal_oneshot_warning: lethal,
        time_hours_dist: {
          mean: 1,
          std_dev: 0,
          min: 1,
          p10: 1,
          p50: 1,
          p90: 1,
          max: 1,
          samples: [],
          histogram: [],
        },
        net_gp_per_hr_dist: {
          mean: 0,
          std_dev: 0,
          min: 0,
          p10: 0,
          p50: 0,
          p90: 0,
          max: 0,
          samples: [],
          histogram: [],
        },
        xp_by_skill: {},
        steps: [],
        warnings: [],
        root: {
          node_id: "root",
          label: "Goblin",
          skill_id: "MelvorBase:Combat",
          target: { Combat: { Enemy: "MelvorBase:Goblin" } },
          total_hours: 1,
          children: [],
        },
      }) as unknown as ChainSimulationReport;

    const { rerender } = render(
      <KpiStrip
        report={mkReport(0.5, false)}
        denominator="ActiveTime"
        isStage1Preview={false}
        onOpenHistogram={() => {}}
        onOpenStatInspector={() => {}}
      />,
    );
    const highStrip = screen.getByTestId("combat-survival-strip");
    expect(highStrip.className).toContain("border-rose-500/50");
    expect(highStrip.querySelector(".text-emerald-400")).toBeNull();

    rerender(
      <KpiStrip
        report={mkReport(0.005, false)}
        denominator="ActiveTime"
        isStage1Preview={false}
        onOpenHistogram={() => {}}
        onOpenStatInspector={() => {}}
      />,
    );
    const warnStrip = screen.getByTestId("combat-survival-strip");
    expect(warnStrip.className).toContain("border-amber-500/45");
    expect(warnStrip.querySelector(".text-emerald-400")).toBeNull();

    rerender(
      <KpiStrip
        report={mkReport(0, false)}
        denominator="ActiveTime"
        isStage1Preview={false}
        onOpenHistogram={() => {}}
        onOpenStatInspector={() => {}}
      />,
    );
    const safeStrip = screen.getByTestId("combat-survival-strip");
    expect(safeStrip.className).toContain("border-emerald-500/35");
    expect(safeStrip.querySelector(".text-emerald-400")).not.toBeNull();
  });

  it("C3-FE-6: ScheduledMasteryTime releases foreground slot on unmount and hides cancel errors", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("c3-sched-mastery", "Hero", catalog);
    profile.afk_schedule = { SingleWindow: { hours: 4, offline_cap_hours: 4 } };
    const req = {
      profile,
      skill_id: "MelvorBase:Mining",
      target_rank_id: null,
      max_hours: null,
      use_bank_stock: true,
      objective: "FastestTime" as const,
      trials: 10,
      seed: 1,
    };

    // Subtest 1: unmount while plan_route is in flight releases foreground sim slot immediately
    const pending = createDeferred<PlannerReport>();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_route") return pending.promise;
      return undefined;
    });
    const { unmount } = render(<ScheduledMasteryTime request={req} catalog={catalog} />);
    fireEvent.click(screen.getByRole("button", { name: "Estimate with my schedule" }));
    await waitFor(() => expect(hasActiveForegroundSim()).toBe(true));
    unmount();
    expect(hasActiveForegroundSim()).toBe(false);

    // Subtest 2: cancellation rejection is suppressed instead of rendered as an alert
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_route") throw new Error("simulation cancelled");
      return undefined;
    });
    render(<ScheduledMasteryTime request={req} catalog={catalog} />);
    fireEvent.click(screen.getByRole("button", { name: "Estimate with my schedule" }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Estimate with my schedule" })).toBeInTheDocument();
    });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("C4-FE-1: simCache rejects malformed rankings, chain, combat, afk, and planner entries while keeping valid ones", () => {
    const profileId = "c4-cache";
    const profile = createDefaultProfile(profileId, "Hero", makeCatalog());
    const emptyDist = { mean: 0, p50: 0, p90: 0, p99: 0, min: 0, max: 0 };
    const validRank = [
      {
        target: { SkillAction: { Mining: { recipe_id: "MelvorBase:CopperOre" } } },
        skill_id: "MelvorBase:Mining",
        target_id: "MelvorBase:CopperOre",
        display_name: "Copper Ore",
        requirement_status: { Locked: [] },
      },
    ];
    const validChain = {
      root: { children: [] },
      xp_by_skill: {},
      xp_per_hr_by_skill: {},
      time_hours_dist: emptyDist,
      net_gp_per_hr_dist: emptyDist,
      warnings: [],
    };
    const validCombat = {
      xp_per_hr: { "MelvorBase:Attack": 500 },
      total_xp_per_hr: 500,
      kills_per_hr: 30,
      kills_per_hr_dist: emptyDist,
      final_stats: {
        auto_eat_threshold: { stat_key: "t", final_value: 0.4, clamped_from: null, contributions: [] },
        auto_eat_limit: { stat_key: "l", final_value: 0.8, clamped_from: null, contributions: [] },
        auto_eat_efficiency: { stat_key: "e", final_value: 1, clamped_from: null, contributions: [] },
      },
    };
    const validAfk = {
      blocks: [{ stock_requirements: [] }],
      p90_shortfall_warnings: [],
    };
    const validPlanner = {
      report: {
        rejected: [],
        warnings: [],
        combat: [],
        alternatives: [],
        guide: { targets: {}, already_complete: {} },
      },
      balances: {},
    };
    const now = Date.now();
    clearSimCache();
    stubMemoryLocalStorage({
      "mi2.simCache.v53.rankings": JSON.stringify([
        {
          key: "r-bad",
          profileId,
          savedAtMs: now,
          value: [
            {
              target: { SkillAction: { Mining: { recipe_id: "MelvorBase:CopperOre" } } },
              skill_id: "MelvorBase:Mining",
              target_id: "x",
              display_name: "X",
              requirement_status: {},
            },
          ],
        },
        { key: "r-ok", profileId, savedAtMs: now, value: validRank },
      ]),
      "mi2.simCache.v53.chain": JSON.stringify([
        {
          key: "c-bad",
          profileId,
          savedAtMs: now,
          value: { ...validChain, root: {} },
        },
        { key: "c-ok", profileId, savedAtMs: now, value: validChain },
      ]),
      "mi2.simCache.v53.combat": JSON.stringify([
        {
          key: "cb-bad",
          profileId,
          savedAtMs: now,
          value: { ...validCombat, kills_per_hr_dist: undefined },
        },
        { key: "cb-ok", profileId, savedAtMs: now, value: validCombat },
      ]),
      "mi2.simCache.v53.afk": JSON.stringify([
        {
          key: "a-bad",
          profileId,
          savedAtMs: now,
          value: { ...validAfk, blocks: [{}] },
        },
        { key: "a-ok", profileId, savedAtMs: now, value: validAfk },
      ]),
      "mi2.simCache.v53.planner": JSON.stringify([
        {
          key: "p-bad",
          profileId,
          savedAtMs: now,
          value: {
            ...validPlanner,
            report: { ...validPlanner.report, guide: { already_complete: {} } },
          },
        },
        { key: "p-ok", profileId, savedAtMs: now, value: validPlanner },
      ]),
    });

    expect(getCachedRankings("r-bad")).toBeNull();
    expect(getCachedRankings("r-ok")?.value).toEqual(validRank);
    expect(getCachedChainReport("c-bad")).toBeNull();
    expect(getCachedChainReport("c-ok")?.value).toEqual(validChain);
    expect(getCachedCombatLab("cb-bad")).toBeNull();
    expect(getCachedCombatLab("cb-ok")?.value).toEqual(validCombat);
    expect(getCachedAfkSchedule("a-bad")).toBeNull();
    expect(getCachedAfkSchedule("a-ok")?.value).toEqual(validAfk);
    expect(lookupPlanner("p-bad", profile)).toBeNull();
    expect(lookupPlanner("p-ok", profile)?.report).toEqual(validPlanner.report);
  });

  it("C4-FE-2: PlannerView suppresses cancellation alerts and clears errors on cancelGeneration", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("c4-planner-cancel", "Hero", catalog);
    const listeners = new Map<string, (e: { payload: unknown }) => void>();
    mockListen.mockImplementation(async (event: string, cb: (e: { payload: unknown }) => void) => {
      listeners.set(event, cb);
      return () => {
        listeners.delete(event);
      };
    });
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_route") {
        throw new Error("simulation cancelled");
      }
      return undefined;
    });

    const { rerender } = render(
      <PlannerView
        catalog={catalog}
        profile={profile}
        activeSkill="MelvorBase:Mining"
        initialGoal={null}
        onSchedule={() => {}}
        cancelGeneration={0}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Build Leveling Guide/i }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("plan_route", expect.anything());
    });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    // Non-cancel error displays alert, then cancelGeneration clears it.
    mockInvoke.mockImplementationOnce(async () => {
      throw new Error("boom planner error");
    });
    fireEvent.click(screen.getByRole("button", { name: /Build Leveling Guide/i }));
    await waitFor(() => {
      expect(screen.getByRole("alert")).toHaveTextContent("boom planner error");
    });
    rerender(
      <PlannerView
        catalog={catalog}
        profile={profile}
        activeSkill="MelvorBase:Mining"
        initialGoal={null}
        onSchedule={() => {}}
        cancelGeneration={1}
      />,
    );
    await waitFor(() => {
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    });
  });
});
