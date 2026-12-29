import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { RankingSelection } from "../../rankings/RankingsView";
import { rankedGear, writePlan } from "../savedPlan";
import { loadWidgetLayout } from "../../../lib/widgetLayout";
import { buildChainCacheKey, getCachedChainReport, buildProfileCatalogFingerprint, buildPlannerCacheKey, buildRankingsCacheKey, clearSimCache, setCachedRankings, storePlanner } from "../../../lib/simCache";
import { beginBackgroundSim, hasActiveForegroundSim } from "../../../lib/simScheduler";
import { initialSpecificRoute, rememberedRoutes, type PlannerReport } from "../../../lib/planner";
import { formatHours } from "../../../lib/format";
import { App } from "../../../App";
import { goalOutputSummary, goalShortfall, preparationXpSummary } from "../goalOutputSummary";
import type {
  AfkScheduleReport,
  AlternativePreview,
  AutoEquipResult,
  CatalogIndexDto,
  ChainRequest,
  ChainSimulationReport,
  ChainTarget,
  CombatTarget,
  DistributionSummary,
  NodeReport,
  PlayerProfile,
  SimProgressState,
  SkillRankingRow,
  SourceSelectionReason,
  SyncStatusDto,
} from "../../../lib/types";
import { createDefaultProfile, createEmptySkillLoadout, standardXpForLevel } from "../../../lib/types";
import { AfkTimelineTab } from "../AfkTimelineTab";
import { CalculatorView } from "../CalculatorView";
import { SourceDropdown } from "../SourceDropdown";
import { PlanTable } from "../PlanTable";
import { PlanComparison } from "../PlanComparison";
import { GearBuffsWidget } from "../GearBuffsWidget";
import { HistogramDrawer } from "../HistogramDrawer";
import { SkillMethodsWidget } from "../SkillMethodsWidget";
import { estimateTrainingGoal } from "../trainingRates";
import { TrainingMethods, type TrainingSort } from "../TrainingMethods";
import { CompanionGoal } from "../CompanionGoal";
import { KpiStrip } from "../KpiStrip";
import { describeChainTarget, TargetPicker } from "../TargetPicker";
import { SupplyTreeTable, visibleSupplyChildren, sourceKindToAutoEquipTarget } from "../SupplyTreeTable";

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

type EventHandler = (event: { payload: unknown }) => void;

let eventListeners: Map<string, Set<EventHandler>>;

function emitTauriEvent(eventName: string, payload: unknown) {
  const handlers = eventListeners.get(eventName);
  if (!handlers) return;
  for (const handler of [...handlers]) {
    handler({ payload });
  }
}

function buildDist(mean: number, p10: number, p50: number, p90: number): DistributionSummary {
  return {
    mean,
    p50,
    p10,
    p90,
    min: p10 * 0.9,
    max: p90 * 1.1,
    sample_count: 2000,
    histogram: [
      { min: p10 * 0.9, max: p10, count: 200, fraction: 0.1 },
      { min: p10, max: p50, count: 800, fraction: 0.4 },
      { min: p50, max: p90, count: 800, fraction: 0.4 },
      { min: p90, max: p90 * 1.1, count: 200, fraction: 0.1 },
    ],
  };
}

function buildMockCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 987654,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "calc123hash",
      pck_entry_count: 1900,
    },
    skills: [
      {
        id: "MelvorBase:Smithing",
        display_name: "Smithing",
        icon_url: "mi2icon://localhost/smithing.webp",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: "mi2icon://localhost/mining.webp",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Cooking",
        display_name: "Cooking",
        icon_url: "mi2icon://localhost/cooking.webp",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Herblore",
        display_name: "Herblore",
        icon_url: "mi2icon://localhost/herblore.webp",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Farming",
        display_name: "Farming",
        icon_url: "mi2icon://localhost/farming.webp",
        category: "Passive",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
        icon_url: "mi2icon://localhost/attack.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Slayer",
        display_name: "Slayer",
        icon_url: "mi2icon://localhost/slayer.webp",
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
        icon_url: "mi2icon://localhost/gp.webp",
        display_priority: 1,
      },
    ],
    items: [
      {
        id: "MelvorBase:BronzeBar",
        display_name: "Bronze Bar",
        description: "Smelted bronze metal bar.",
        icon_url: "mi2icon://localhost/bronze_bar.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 40 },
        bank_tags: ["Smithing"],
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
        description: "Raw copper ore.",
        icon_url: "mi2icon://localhost/copper_ore.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 10 },
        bank_tags: ["Mining"],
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
        description: "Raw tin ore.",
        icon_url: "mi2icon://localhost/tin_ore.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 10 },
        bank_tags: ["Mining"],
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
        id: "MelvorBase:MiningPotion1",
        display_name: "Mining Potion I",
        description: "Boosts Mining double chance.",
        icon_url: "mi2icon://localhost/mining_potion.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 65 },
        bank_tags: ["Herblore"],
        is_consumable: true,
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
        id: "MelvorBase:CookedShrimp",
        display_name: "Cooked Shrimp",
        description: "Basic healing food.",
        icon_url: "mi2icon://localhost/shrimp.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 12 },
        bank_tags: ["Cooking"],
        is_consumable: true,
        is_equipment: false,
        is_toolbelt: false,
        is_weapon: false,
        is_food: true,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: null,
        occupies_slots: [],
        toolbelt_slot: null,
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: 30,
        can_equip_quantity: false,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:Ruby",
        display_name: "Ruby",
        description: "Uncut gem byproduct.",
        icon_url: "mi2icon://localhost/ruby.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 180 },
        bank_tags: ["Mining"],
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
        display_name: "Smelt Bronze Bar",
        icon_url: "mi2icon://localhost/bronze_bar.webp",
        category: "Bars",
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Smithing",
              recipe_id: "MelvorBase:BronzeBarRecipe",
              alternative_reward_mode_id: null,
            },
          },
        },
        product_item_ids: ["MelvorBase:BronzeBar"],
        ingredient_item_ids: ["MelvorBase:CopperOre", "MelvorBase:TinOre"],
        base_experience: 25,
        base_interval: 2.0,
        requirements: [{ is_or: false, kind: { Level: { skill_id: "MelvorBase:Smithing", level: 1 } } }],
      },
      {
        id: "MelvorBase:DragonBarRecipe",
        skill_id: "MelvorBase:Smithing",
        kind: "artisan",
        display_name: "Smelt Dragon Bar",
        icon_url: "mi2icon://localhost/dragon_bar.webp",
        category: "Bars",
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Smithing",
              recipe_id: "MelvorBase:DragonBarRecipe",
              alternative_reward_mode_id: null,
            },
          },
        },
        product_item_ids: ["MelvorBase:DragonBar"],
        ingredient_item_ids: [],
        base_experience: 220,
        base_interval: 4.0,
        requirements: [{ is_or: false, kind: { Level: { skill_id: "MelvorBase:Smithing", level: 95 } } }],
      },
      {
        id: "MelvorBase:CopperVein",
        skill_id: "MelvorBase:Mining",
        kind: "mining",
        display_name: "Mine Copper Ore",
        icon_url: "mi2icon://localhost/copper_ore.webp",
        category: "Ores",
        target: {
          SkillAction: {
            Mining: { recipe_id: "MelvorBase:CopperVein" },
          },
        },
        product_item_ids: ["MelvorBase:CopperOre"],
        ingredient_item_ids: [],
        base_experience: 14,
        base_interval: 2.5,
        requirements: [],
      },
    ],
    enemies: [
      {
        id: "MelvorBase:CopperGolem",
        display_name: "Copper Golem",
        icon_url: "mi2icon://localhost/golem.webp",
        levels: { "MelvorBase:Attack": 25 },
        damage_type: "Melee",
        element: "Earth",
        area_ids: ["MelvorBase:Cavern"],
        drop_item_ids: ["MelvorBase:CopperOre"],
        requirements: [],
      },
    ],
    combat_areas: [
      {
        id: "MelvorBase:Cavern",
        display_name: "Copper Cavern",
        icon_url: null,
        category: "Standard",
        difficulty: "Normal",
        darkness: 0,
        enemies: ["MelvorBase:CopperGolem"],
        unlock_requirements: [],
      },
    ],
    dungeons: [
      {
        id: "MelvorBase:GolemVault",
        display_name: "Golem Vault",
        icon_url: "mi2icon://localhost/vault.webp",
        category: "Dungeon",
        difficulty: "Normal",
        darkness: 0,
        wave_count: 5,
        enemy_ids: ["MelvorBase:CopperGolem"],
        reward_item_ids: ["MelvorBase:CopperOre"],
        unlock_requirements: [{ is_or: false, kind: { Level: { skill_id: "MelvorBase:Attack", level: 10 } } }],
      },
    ],
    slayer_masters: [
      {
        id: "MelvorBase:Vannaka",
        display_name: "Vannaka",
        icon_url: "mi2icon://localhost/slayer.webp",
        areas: ["MelvorBase:Cavern"],
        enemy_ids: ["MelvorBase:CopperGolem"],
        base_task_length: 40,
        reroll_cost: { currency_id: "MelvorBase:GP", quantity: 100 },
        block_slot_count: 3,
        block_cost: { currency_id: "MelvorBase:GP", quantity: 500 },
        reward_currency: "MelvorBase:GP",
        unlock_requirements: [],
      },
    ],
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
      "MelvorBase:BronzeBar": "mi2icon://localhost/bronze_bar.webp",
      "MelvorBase:CopperOre": "mi2icon://localhost/copper_ore.webp",
      "MelvorBase:TinOre": "mi2icon://localhost/tin_ore.webp",
      "MelvorBase:MiningPotion1": "mi2icon://localhost/mining_potion.webp",
      "MelvorBase:CookedShrimp": "mi2icon://localhost/shrimp.webp",
      "MelvorBase:Ruby": "mi2icon://localhost/ruby.webp",
    },
    unmodeled_schema_warnings: [
      {
        kind: "UnknownModifier",
        path: "items/MelvorBase:BronzePickaxe",
        key: "futurePatchOreCritChance",
        detail: "Added in EA patch 0.2.1; ignored safely by simulator.",
      },
    ],
    tier1_stats: {
      raw_items: 100,
      live_items: 95,
      stripped_items: ["MelvorBase:DisabledDistillerySpirit"],
      reachability_iterations: 2,
      raw_bonfires: 3,
      live_bonfires: 0,
      raw_shop_purchases: 10,
      live_shop_purchases: 10,
      raw_enemies: 10,
      live_enemies: 10,
      raw_combat_areas: 4,
      live_combat_areas: 4,
      raw_dungeons: 2,
      live_dungeons: 2,
      raw_quests: 1,
      live_quests: 1,
      raw_pets: 1,
      live_pets: 1,
      raw_imbuements: 0,
      live_imbuements: 0,
      raw_artisan_recipes: 10,
      live_artisan_recipes: 10,
      raw_equipment_slots: 12,
      live_equipment_slots: 12,
      raw_prayer_slots: 2,
      live_prayer_slots: 2,
      raw_farming_categories: 4,
      live_farming_categories: 3,
    },
  };
}

function buildMockSyncStatus(catalog: CatalogIndexDto): SyncStatusDto {
  return {
    synced: true,
    patch_updated: false,
    install: null,
    fingerprint: catalog.fingerprint,
    cache_dir: "/tmp/mi2-cache",
    icons_cached: 6,
    item_count: catalog.items.length,
    skill_count: catalog.skills.length,
    enemy_count: catalog.enemies.length,
    dungeon_count: catalog.dungeons.length,
    unmodeled_schema_warnings: catalog.unmodeled_schema_warnings,
    tier1_stats: catalog.tier1_stats,
    synced_at_epoch_ms: 1734480000000,
    message: "Synced cleanly",
  };
}

function buildMockProfile(catalog: CatalogIndexDto): PlayerProfile {
  const p = createDefaultProfile("main", "Aaron", catalog);
  p.skills["MelvorBase:Smithing"] = { level: 40, xp: 37224 };
  p.skills["MelvorBase:Mining"] = { level: 35, xp: 22406 };
  p.skills["MelvorBase:Attack"] = { level: 30, xp: 13363 };
  p.owned_pool.bank_quantities["MelvorBase:CopperOre"] = 120;
  p.owned_pool.consumable_quantities["MelvorBase:MiningPotion1"] = 50;
  p.owned_pool.consumable_quantities["MelvorBase:CookedShrimp"] = 180;
  p.afk_schedule = { Repeating: [6, 6, 12] };
  return p;
}

function buildMockAfkScheduleReport(): AfkScheduleReport {
  return {
    schedule: { Repeating: [6, 6, 12] },
    offline_cap_hours: 18,
    cycle_hours: 24,
    blocks: [
      {
        block_index: 0,
        block_hours: 6,
        effective_cap_hours: 6,
        node_path_key: "MelvorBase:BronzeBar/MelvorBase:CopperOre",
        item_id: "MelvorBase:CopperOre",
        skill_id: "MelvorBase:Mining",
        activity_label: "Mine Copper Ore",
        is_input_bounded: false,
        active_hours_used: 6,
        idle_waste_hours: 0,
        offline_cap_waste_hours: 0,
        stall_reason: null,
        items_produced: { "MelvorBase:CopperOre": 1800 },
        xp_by_skill: { "MelvorBase:Mining": 28000 },
        net_gp: 18000,
        death_probability: 0,
        stock_requirements: [
          {
            item_id: "MelvorBase:MiningPotion1",
            display_name: "Mining Potion I",
            kind: "Potion",
            mean_needed: 18,
            p90_needed: 24,
            available_at_block_start: 50,
            p90_shortfall: 0,
            has_p90_shortfall: false,
          },
        ],
        warnings: [],
      },
      {
        block_index: 1,
        block_hours: 6,
        effective_cap_hours: 6,
        node_path_key: "MelvorBase:BronzeBar",
        item_id: "MelvorBase:BronzeBar",
        skill_id: "MelvorBase:Smithing",
        activity_label: "Smelt Bronze Bar",
        is_input_bounded: true,
        active_hours_used: 4.5,
        idle_waste_hours: 1.5,
        offline_cap_waste_hours: 0,
        stall_reason: "Copper Ore stock exhausted after 4.5h",
        items_produced: { "MelvorBase:BronzeBar": 950 },
        xp_by_skill: { "MelvorBase:Smithing": 42000 },
        net_gp: 38000,
        death_probability: 0,
        stock_requirements: [
          {
            item_id: "MelvorBase:TinOre",
            display_name: "Tin Ore",
            kind: "Input",
            mean_needed: 950,
            p90_needed: 1120,
            available_at_block_start: 700,
            p90_shortfall: 420,
            has_p90_shortfall: true,
          },
        ],
        warnings: ["Stock Tin Ore before starting Block 2"],
      },
      {
        block_index: 2,
        block_hours: 12,
        effective_cap_hours: 12,
        node_path_key: "MelvorBase:BronzeBar/MelvorBase:CopperOre",
        item_id: "MelvorBase:CopperOre",
        skill_id: "MelvorBase:Combat",
        activity_label: "Kill Copper Golem",
        is_input_bounded: true,
        active_hours_used: 11.2,
        idle_waste_hours: 0.8,
        offline_cap_waste_hours: 0,
        stall_reason: null,
        items_produced: { "MelvorBase:CopperOre": 3100 },
        xp_by_skill: { "MelvorBase:Attack": 54000 },
        net_gp: 44000,
        death_probability: 0.015,
        stock_requirements: [
          {
            item_id: "MelvorBase:CookedShrimp",
            display_name: "Cooked Shrimp",
            kind: "Food",
            mean_needed: 210,
            p90_needed: 265,
            available_at_block_start: 180,
            p90_shortfall: 85,
            has_p90_shortfall: true,
          },
        ],
        warnings: [],
      },
    ],
    total_active_hours: 21.7,
    total_idle_waste_hours: 2.3,
    idle_waste_fraction: 2.3 / 24,
    true_xp_per_day: 124000,
    true_total_xp_per_day: 152000,
    true_net_gp_per_day: 100000,
    xp_by_skill_per_day: {
      "MelvorBase:Smithing": 42000,
      "MelvorBase:Mining": 28000,
      "MelvorBase:Attack": 54000,
    },
    passive_wall_hours_aligned: 8.5,
    p90_shortfall_warnings: [
      "Block 2 needs 1,120 Tin Ore for P90 safety (shortfall: 420)",
      "Block 3 needs 265 Cooked Shrimp for P90 food safety (shortfall: 85)",
    ],
    max_death_probability: 0.015,
    baseline_evaluation: {
      blocks: [],
      cycle_hours: 24,
      total_active_hours: 18.0,
      total_idle_waste_hours: 6.0,
      idle_waste_fraction: 0.25,
      true_target_xp_per_day: 96000,
      true_total_xp_per_day: 118000,
      true_net_gp_per_day: 79000,
      xp_by_skill_per_day: {},
      passive_wall_hours_aligned: 6.0,
      p90_shortfall_warnings: [],
      max_death_probability: 0.02,
    },
    idle_waste_saved_hours: 3.7,
    xp_per_day_gain: 28000,
    net_gp_per_day_gain: 21000,
  };
}

function buildMockReport(overrides?: {
  activeHours?: number;
  trueNetGpPerHr?: number;
  effectiveTargetXpPerHr?: number;
  totalCombinedXpPerHr?: number;
  deathProbability?: number;
  copperSourceId?: string;
  copperSourceLabel?: string;
  copperIsCombat?: boolean;
  copperSelectionReason?: SourceSelectionReason;
  rootSelectionReason?: SourceSelectionReason;
  includeAfk?: boolean;
  cycleDetected?: boolean;
}): ChainSimulationReport {
  const activeHours = overrides?.activeHours ?? 4.0;
  const trueNetGpPerHr = overrides?.trueNetGpPerHr ?? 18500;
  const effectiveTargetXpPerHr = overrides?.effectiveTargetXpPerHr ?? 24000;
  const totalCombinedXpPerHr = overrides?.totalCombinedXpPerHr ?? 36500;
  const deathProbability = overrides?.deathProbability ?? 0.02;
  const copperSourceId = overrides?.copperSourceId ?? "gather:MelvorBase:Mining:MelvorBase:CopperVein";
  const copperSourceLabel = overrides?.copperSourceLabel ?? "Mine Copper Ore";
  const copperIsCombat = overrides?.copperIsCombat ?? false;

  const copperNode: NodeReport = {
    node_path: ["MelvorBase:BronzeBar", "MelvorBase:CopperOre"],
    node_path_key: "MelvorBase:BronzeBar/MelvorBase:CopperOre",
    item_id: "MelvorBase:CopperOre",
    display_name: "Copper Ore",
    is_self_sustain_consumable: false,
    source_id: copperSourceId,
    source_kind: copperIsCombat
      ? { CombatDrop: { enemy_id: "MelvorBase:CopperGolem", area_ids: ["MelvorBase:Cavern"] } }
      : { Gathering: { skill_id: "MelvorBase:Mining", recipe_id: "MelvorBase:CopperVein" } },
    source_label: copperSourceLabel,
    skill_id: copperIsCombat ? "MelvorBase:Combat" : "MelvorBase:Mining",
    selection_reason:
      overrides?.copperSelectionReason ??
      (copperIsCombat ? "ExplicitOverride" : "AutoOptimized"),
    cycle_detected: overrides?.cycleDetected ?? false,
    cycle_note: overrides?.cycleDetected ? "Circular dependency broken via bank fallback" : null,
    qty_demanded: 1000,
    qty_from_side_drops: 50,
    qty_from_bank: 120,
    qty_farmed: 830,
    qty_produced: 880,
    active_hours: activeHours * 0.55,
    passive_wall_hours: 0,
    passive_slots_allocated: 0,
    actions_completed: 650,
    xp_by_skill: { "MelvorBase:Mining": 12400 },
    direct_gp_cost: 0,
    banked_gp_cost: 1200,
    non_self_farmed_consumable_gp_cost: 975,
    byproducts_produced: { "MelvorBase:Ruby": 14 },
    consumables: [
      {
        item_id: "MelvorBase:MiningPotion1",
        display_name: "Mining Potion I",
        depletion_mode: "Deplete",
        starting_stock: 50,
        total_consumed: 15,
        burn_rate_per_hr: 6.8,
        stock_runtime_hours: 7.35,
        depleted_mid_run: false,
        gp_cost: 975,
      },
    ],
    shared_stock_items: ["MelvorBase:MiningPotion1"],
    auto_eat_triggers_per_hr: copperIsCombat ? 42 : 0,
    food_per_hr: copperIsCombat ? 55 : 0,
    death_probability: copperIsCombat ? deathProbability : 0,
    lethal_oneshot_warning: copperIsCombat && deathProbability >= 0.05,
    requirement_status: "Unlocked",
    stat_breakdown: {
      global_stats: {
        SkillInterval: {
          stat_key: "SkillInterval",
          final_value: -0.25,
          clamped_from: -0.35,
          contributions: [
            {
              source_kind: "Toolbelt",
              source_id: "MelvorBase:MithrilPickaxe",
              source_name: "Mithril Pickaxe",
              base_value: -0.2,
              source_multiplier: 1,
              scaling_factor: 1,
              condition_weight: 1,
              effective_value: -0.2,
              via_stat_group: null,
            },
            {
              source_kind: "Potion",
              source_id: "MelvorBase:MiningPotion1",
              source_name: "Mining Potion I",
              base_value: -0.15,
              source_multiplier: 1,
              scaling_factor: 1,
              condition_weight: 1,
              effective_value: -0.15,
              via_stat_group: "MiningEfficiency",
            },
          ],
        },
      },
      component_stats: {
        "MelvorBase:MiningAction::DoubleChance": {
          stat_key: "MelvorBase:MiningAction::DoubleChance",
          final_value: 0.18,
          clamped_from: null,
          contributions: [
            {
              source_kind: "Pet",
              source_id: "MelvorBase:Rocky",
              source_name: "Rocky the Golem",
              base_value: 0.18,
              source_multiplier: 1,
              scaling_factor: 1,
              condition_weight: 1,
              effective_value: 0.18,
              via_stat_group: null,
            },
          ],
        },
      },
      auto_eat_threshold: {
        stat_key: "AutoEatThreshold",
        final_value: 0.3,
        clamped_from: null,
        contributions: [
          {
            source_kind: "Shop",
            source_id: "MelvorBase:AutoEatTier2",
            source_name: "Auto-Eat Tier II",
            base_value: 0.3,
            source_multiplier: 1,
            scaling_factor: 1,
            condition_weight: 1,
            effective_value: 0.3,
            via_stat_group: null,
          },
        ],
      },
      auto_eat_limit: {
        stat_key: "AutoEatLimit",
        final_value: 0.6,
        clamped_from: null,
        contributions: [],
      },
      auto_eat_efficiency: {
        stat_key: "AutoEatEfficiency",
        final_value: 0.8,
        clamped_from: null,
        contributions: [],
      },
      ranching_pack_satisfaction: null,
      unmodeled_modifiers: [
        {
          kind: "UnknownModifier",
          path: "items/MelvorBase:MiningPotion1",
          key: "experimentalVeinEcho",
          detail: "Unmodeled EA modifier key on Mining Potion I",
        },
      ],
    },
    loadout_used: createEmptySkillLoadout(),
    children: [],
  };

  const rootNode: NodeReport = {
    node_path: ["MelvorBase:BronzeBar"],
    node_path_key: "MelvorBase:BronzeBar",
    item_id: "MelvorBase:BronzeBar",
    display_name: "Bronze Bar",
    is_self_sustain_consumable: false,
    source_id: "recipe:MelvorBase:Smithing:MelvorBase:BronzeBarRecipe",
    source_kind: {
      Recipe: {
        skill_id: "MelvorBase:Smithing",
        recipe_id: "MelvorBase:BronzeBarRecipe",
      },
    },
    source_label: "Smelt Bronze Bar",
    skill_id: "MelvorBase:Smithing",
    selection_reason: overrides?.rootSelectionReason ?? "TargetActivity",
    cycle_detected: false,
    cycle_note: null,
    qty_demanded: 1000,
    qty_from_side_drops: 0,
    qty_from_bank: 0,
    qty_farmed: 1000,
    qty_produced: 1000,
    active_hours: activeHours * 0.45,
    passive_wall_hours: 1.5,
    passive_slots_allocated: 2,
    actions_completed: 1000,
    xp_by_skill: { "MelvorBase:Smithing": 25000 },
    direct_gp_cost: 500,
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
    stat_breakdown: copperNode.stat_breakdown,
    loadout_used: createEmptySkillLoadout(),
    children: [copperNode],
  };

  return {
    stage: 2,
    trials_completed: 2000,
    target: { Item: { item_id: "MelvorBase:BronzeBar" } },
    mode: { TargetQuantity: 1000 },
    denominator: "ActiveTime",
    objective: "TrueNetGpPerHr",
    target_skill_id: "MelvorBase:Smithing",
    any_cycle_detected: overrides?.cycleDetected ?? false,
    output_quantity: 1000,
    active_hours: activeHours,
    passive_wall_hours: 1.5,
    denominator_hours: activeHours,
    output_gp: 40000,
    byproduct_gp: 2520,
    direct_gp: 500,
    banked_gp: 1200,
    gp_non_self_farmed_consumables: 975,
    raw_farmed_inputs_gp: 22000,
    opportunity_cost_margin_total: 17845,
    true_net_gp_per_hr: trueNetGpPerHr,
    effective_target_xp_per_hr: effectiveTargetXpPerHr,
    total_combined_xp_per_hr: totalCombinedXpPerHr,
    xp_by_skill: {
      "MelvorBase:Smithing": 25000,
      "MelvorBase:Mining": 12400,
    },
    xp_per_hr_by_skill: {
      "MelvorBase:Smithing": effectiveTargetXpPerHr,
      "MelvorBase:Mining": totalCombinedXpPerHr - effectiveTargetXpPerHr,
    },
    step_only_xp_per_hr: 48000,
    step_only_gp_per_hr: 31000,
    opportunity_cost_margin_per_hr: 4461,
    net_surplus_byproducts: { "MelvorBase:Ruby": 14 },
    side_drops_credited: { "MelvorBase:CopperOre": 50 },
    auto_eat_triggers_per_hr: copperIsCombat ? 42 : 0,
    food_per_hr: copperIsCombat ? 55 : 0,
    death_probability: deathProbability,
    lethal_oneshot_warning: copperIsCombat && deathProbability >= 0.05,
    time_hours_dist: buildDist(activeHours, activeHours * 0.9, activeHours, activeHours * 1.12),
    net_gp_per_hr_dist: buildDist(
      trueNetGpPerHr,
      trueNetGpPerHr * 0.88,
      trueNetGpPerHr,
      trueNetGpPerHr * 1.14,
    ),
    target_xp_per_hr_dist: buildDist(
      effectiveTargetXpPerHr,
      effectiveTargetXpPerHr * 0.92,
      effectiveTargetXpPerHr,
      effectiveTargetXpPerHr * 1.08,
    ),
    total_xp_per_hr_dist: buildDist(
      totalCombinedXpPerHr,
      totalCombinedXpPerHr * 0.92,
      totalCombinedXpPerHr,
      totalCombinedXpPerHr * 1.08,
    ),
    food_per_hr_dist: buildDist(55, 40, 54, 72),
    root: rootNode,
    displaced_farming_plots: [],
    displaced_ranching_lands: [],
    afk_schedule_report: overrides?.includeAfk ? buildMockAfkScheduleReport() : null,
    warnings: [],
  };
}

function buildMockAlternatives(): AlternativePreview[] {
  return [
    {
      source_id: "gather:MelvorBase:Mining:MelvorBase:CopperVein",
      source_kind: {
        Gathering: { skill_id: "MelvorBase:Mining", recipe_id: "MelvorBase:CopperVein" },
      },
      label: "Mine Copper Ore",
      skill_id: "MelvorBase:Mining",
      requirement_status: "Unlocked",
      is_current_selection: true,
      cycle_detected: false,
      active_hours: 4.0,
      passive_wall_hours: 1.5,
      denominator_hours: 4.0,
      effective_target_xp_per_hr: 24000,
      total_combined_xp_per_hr: 36500,
      true_net_gp_per_hr: 18500,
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
    {
      source_id: "combat:MelvorBase:CopperGolem",
      source_kind: {
        CombatDrop: { enemy_id: "MelvorBase:CopperGolem", area_ids: ["MelvorBase:Cavern"] },
      },
      label: "Kill Copper Golem",
      skill_id: "MelvorBase:Combat",
      requirement_status: "Unlocked",
      is_current_selection: false,
      cycle_detected: false,
      active_hours: 3.2,
      passive_wall_hours: 1.5,
      denominator_hours: 3.2,
      effective_target_xp_per_hr: 29500,
      total_combined_xp_per_hr: 44000,
      true_net_gp_per_hr: 24750,
      death_probability: 0.035,
      delta: {
        delta_time_hours: -0.8,
        delta_active_hours: -0.8,
        delta_passive_hours: 0,
        delta_target_xp_per_hr: 5500,
        delta_total_xp_per_hr: 7500,
        delta_net_gp_per_hr: 6250,
        delta_death_probability: 0.035,
        delta_death_pct: 3.5,
      },
    },
    {
      source_id: "bank:MelvorBase:CopperOre",
      source_kind: "UseBankStock",
      label: "Use Bank Stock",
      skill_id: null,
      requirement_status: "Unlocked",
      is_current_selection: false,
      cycle_detected: false,
      active_hours: 2.0,
      passive_wall_hours: 1.5,
      denominator_hours: 2.0,
      effective_target_xp_per_hr: 40000,
      total_combined_xp_per_hr: 40000,
      true_net_gp_per_hr: 14000,
      death_probability: 0,
      delta: {
        delta_time_hours: -2.0,
        delta_active_hours: -2.0,
        delta_passive_hours: 0,
        delta_target_xp_per_hr: 16000,
        delta_total_xp_per_hr: 3500,
        delta_net_gp_per_hr: -4500,
        delta_death_probability: 0,
        delta_death_pct: 0,
      },
    },
    // Tier-1 disabled/stripped defensive guard test option
    {
      source_id: "passive:MelvorBase:Farming:MelvorBase:DistilleryCopper",
      source_kind: {
        Passive: { skill_id: "MelvorBase:Farming", recipe_id: "MelvorBase:DistilleryCopper" },
      },
      label: "Distillery Secret Brew",
      skill_id: "MelvorBase:Farming",
      requirement_status: "Unlocked",
      is_current_selection: false,
      cycle_detected: false,
      active_hours: 1.0,
      passive_wall_hours: 1.0,
      denominator_hours: 1.0,
      effective_target_xp_per_hr: 99999,
      total_combined_xp_per_hr: 99999,
      true_net_gp_per_hr: 99999,
      death_probability: 0,
      delta: {
        delta_time_hours: -3.0,
        delta_active_hours: -3.0,
        delta_passive_hours: 0,
        delta_target_xp_per_hr: 75000,
        delta_total_xp_per_hr: 63000,
        delta_net_gp_per_hr: 81000,
        delta_death_probability: 0,
        delta_death_pct: 0,
      },
    },
    // Tier-2 locked option (hidden when previewLocked=false)
    {
      source_id: "gather:MelvorBase:Mining:MelvorBase:LockedMasterVein",
      source_kind: {
        Gathering: { skill_id: "MelvorBase:Mining", recipe_id: "MelvorBase:LockedMasterVein" },
      },
      label: "Master Copper Vein",
      skill_id: "MelvorBase:Mining",
      requirement_status: {
        Locked: [
          {
            kind: "Level",
            description: "Mining Lv 99",
            target_id: "MelvorBase:Mining",
            required: 99,
            current: 35,
          },
        ],
      },
      is_current_selection: false,
      cycle_detected: false,
      active_hours: 2.5,
      passive_wall_hours: 1.5,
      denominator_hours: 2.5,
      effective_target_xp_per_hr: 31000,
      total_combined_xp_per_hr: 42000,
      true_net_gp_per_hr: 22000,
      death_probability: 0,
      delta: {
        delta_time_hours: -1.5,
        delta_active_hours: -1.5,
        delta_passive_hours: 0,
        delta_target_xp_per_hr: 7000,
        delta_total_xp_per_hr: 5500,
        delta_net_gp_per_hr: 3500,
        delta_death_probability: 0,
        delta_death_pct: 0,
      },
    },
  ];
}

function renderCalculator(options?: {
  rankingSelection?: RankingSelection;
  previewLocked?: boolean;
  initialTarget?: ChainTarget | null;
  onOpenCombatLab?: (target: CombatTarget) => void;
  onOpenAfkSchedule?: () => void;
  strictMode?: boolean;
}) {
  const catalog = buildMockCatalog();
  const syncStatus = buildMockSyncStatus(catalog);
  const initialProfile = buildMockProfile(catalog);
  const onOpenCombatLab = options?.onOpenCombatLab ?? vi.fn();
  const onOpenAfkSchedule = options?.onOpenAfkSchedule ?? vi.fn();
  const onSaveProfile = vi.fn().mockResolvedValue(undefined);

  function Harness() {
    const [profile, setProfile] = useState<PlayerProfile>(initialProfile);
    const [target, setTarget] = useState<ChainTarget | null>(
      options?.initialTarget !== undefined
        ? options.initialTarget
        : { Item: { item_id: "MelvorBase:BronzeBar" } },
    );
    return (
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={syncStatus}
        denominator="ActiveTime"
        rankingSelection={options?.rankingSelection}
        previewLocked={options?.previewLocked ?? false}
        trialDepth={2000}
        selectedTarget={target}
        onSelectTarget={setTarget}
        onChangeProfile={setProfile}
        onSaveProfile={onSaveProfile}
        onOpenAfkSchedule={onOpenAfkSchedule}
        onOpenCombatLab={onOpenCombatLab}
      />
    );
  }

  const ui = options?.strictMode ? (
    <StrictMode>
      <Harness />
    </StrictMode>
  ) : (
    <Harness />
  );

  return {
    ...render(ui),
    catalog,
    onOpenCombatLab,
    onOpenAfkSchedule,
    onSaveProfile,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  eventListeners = new Map();

  mockListen.mockImplementation(async (eventName: string, handler: EventHandler) => {
    let set = eventListeners.get(eventName);
    if (!set) {
      set = new Set();
      eventListeners.set(eventName, set);
    }
    set.add(handler);
    return () => {
      set?.delete(handler);
    };
  });
});

describe("Task 11: Supply-Chain Calculator Workspace", () => {
  it.for(["legacy", "unchanged", "changed profile", "changed catalog"])(
    "resumes plan (%s) with manual pins and only matching gear",
    async (scenario, { onTestFinished }) => {
      const storage = new Map<string, string>();
      vi.stubGlobal("localStorage", { getItem: storage.get.bind(storage), setItem: storage.set.bind(storage) });
      onTestFinished(() => { vi.unstubAllGlobals(); });
      const catalog = buildMockCatalog();
      const profile = buildMockProfile(catalog);
      profile.owned_pool.owned_items = ["OldHat"];
      const gear = { ...createEmptySkillLoadout(), equipment: { Head: "OldHat" } };
      const pin = { source_id: "mine", use_bank_first: true };
      const mode = { TargetQuantity: 37 };
      writePlan(profile.id, {
        target: { Item: { item_id: "MelvorBase:BronzeBar" } }, mode, selfSupply: true,
        fingerprint: catalog.fingerprint!.melvor_base_md5,
        loadoutFingerprint: scenario === "legacy" ? undefined : buildProfileCatalogFingerprint(profile, catalog),
        objective: "FastestTime", progressionMode: "Dynamic", keepByproducts: ["ore"],
        nodeOverrides: {
          ore: { ...pin, loadout: gear },
          ...rankedGear({ Item: { item_id: "MelvorBase:BronzeBar" } }, "MelvorBase:Smithing", "root", gear),
        },
        denominator: "ActiveTime", previewLocked: false, trialDepth: 2000, baseline: null,
      });
      if (scenario === "changed catalog") catalog.fingerprint!.binary_size++;
      const requests: ChainRequest[] = [];
      mockInvoke.mockImplementation(async (cmd: string, args: { req: ChainRequest }) => {
        if (cmd === "start_skill_rankings") return { job_id: 1 };
        if (cmd === "start_chain_sim") return { job_id: requests.push(args.req) + 1 };
        return null;
      });
      function Harness({ current }: { current: PlayerProfile }) {
        const [target, setTarget] = useState<ChainTarget | null>(null);
        return <CalculatorView catalog={catalog} profile={current} syncStatus={buildMockSyncStatus(catalog)}
          denominator="ActiveTime" previewLocked={false} trialDepth={2000} rememberPlan
          widgetLayout={loadWidgetLayout("companion")} selectedTarget={target} onSelectTarget={setTarget}
          onChangeProfile={vi.fn()} onSaveProfile={vi.fn()} onOpenAfkSchedule={vi.fn()} onOpenCombatLab={vi.fn()}
        />;
      }
      const mounted = render(<Harness current={profile} />);
      const current = scenario === "changed profile" ? buildMockProfile(catalog) : structuredClone(profile);
      mounted.rerender(<Harness current={current} />);
      await userEvent.setup().click(await screen.findByRole("button", { name: /Resume plan/ }));
      await waitFor(() => expect(requests.length).toBeGreaterThan(0));
      expect(requests[0].mode).toEqual(mode);
      expect(requests[0]).toMatchObject({ no_bank_consumables: true, self_supply_quantity: true });
      expect(requests[0].node_overrides).toEqual(scenario === "unchanged"
        ? { ore: { ...pin, loadout: gear }, root: { loadout: gear } }
        : { ore: pin });
      expect(requests[0].profile.skill_loadouts).toEqual(scenario === "unchanged"
        ? { ...current.skill_loadouts, "MelvorBase:Smithing": gear }
        : current.skill_loadouts);
    },
  );

  it("retires applied and pending Auto-Equip on changed same-ID imports only", async ({ onTestFinished }) => {
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: storage.get.bind(storage), setItem: storage.set.bind(storage) });
    onTestFinished(() => { vi.unstubAllGlobals(); });
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    profile.owned_pool.owned_items = ["OldHat"];
    const target = { Item: { item_id: "MelvorBase:BronzeBar" } };
    const path = "MelvorBase:BronzeBar/MelvorBase:CopperOre";
    const gear = { ...createEmptySkillLoadout(), equipment: { Head: "OldHat" } };
    const result = { recommended_loadout: gear, slot_diffs: [], delta_xp_per_hr: 0, delta_net_gp_per_hr: 0 };
    const requests: ChainRequest[] = [];
    let finish: (() => void) | undefined;
    let calls = 0;
    mockInvoke.mockImplementation(async (cmd: string, args: { req: ChainRequest }) => {
      if (cmd === "start_chain_sim") return { job_id: requests.push(args.req) };
      if (cmd === "run_auto_equip") {
        if (++calls === 1) return result;
        return new Promise(resolve => { finish = () => resolve(result); });
      }
      return null;
    });
    const view = (current: PlayerProfile) => <CalculatorView
      catalog={catalog} profile={current} syncStatus={buildMockSyncStatus(catalog)}
      denominator="ActiveTime" previewLocked={false} trialDepth={2000} rememberPlan
      selectedTarget={target} onSelectTarget={vi.fn()} onChangeProfile={vi.fn()}
      onSaveProfile={vi.fn()} onOpenAfkSchedule={vi.fn()} onOpenCombatLab={vi.fn()}
    />;
    const mounted = render(view(profile));
    await waitFor(() => expect(requests.length).toBeGreaterThan(0));
    act(() => emitTauriEvent("sim:complete", { job_id: requests.length, trials_completed: 2000, report: buildMockReport() }));
    const equip = async () => userEvent.setup().click(within(await screen.findByTestId("tree-row-" + path))
      .getByRole("button", { name: /Auto-Equip/i }));
    await equip();
    await screen.findByText(/Auto-Equip applied/);
    await waitFor(() => expect(requests.at(-1)?.node_overrides?.[path]?.loadout).toEqual(gear));
    mounted.rerender(view({ ...profile }));
    expect(screen.getByText(/Auto-Equip applied/)).toBeInTheDocument();
    await equip();
    expect(finish).toBeDefined();
    const changed = buildMockProfile(catalog);
    mounted.rerender(view(changed));
    await act(async () => { finish!(); });
    await waitFor(() => expect(requests.at(-1)?.profile).toBe(changed));
    for (const req of requests.filter(r => r.profile === changed)) expect(req.node_overrides).toEqual({});
    expect(screen.queryByText(/Auto-Equip applied/)).toBeNull();
    expect(storage.get("mi2.plan.v1.main")).not.toContain("OldHat");
  });

  it("test_source_dropdown_displays_live_inline_deltas_and_swaps_source", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;
    const chainRequests: ChainRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_chain_sim") {
        const req = args.req as ChainRequest;
        chainRequests.push(req);
        const jobId = nextJobId++;
        return { job_id: jobId };
      }
      if (cmd === "preview_alternatives") {
        const choices = buildMockAlternatives();
        choices.find(c => c.source_kind === "UseBankStock")!.blocked_reason = "Insufficient Copper Ore.";
        return choices;
      }
      return null;
    });

    renderCalculator();

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything());
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport(),
      });
    });

    expect(await screen.findByText("Copper Ore")).toBeInTheDocument();

    const copperRow = screen.getByTestId("tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre");
    const dropdownTrigger = within(copperRow).getByRole("button", {
      name: /Mine Copper Ore/i,
    });
    await user.click(dropdownTrigger);

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "preview_alternatives",
        expect.objectContaining({
          node_path: ["MelvorBase:BronzeBar", "MelvorBase:CopperOre"],
        }),
      );
    });

    const dropdownPanel = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );

    // Renders unlocked alternatives with inline Δ Time, Δ XP/hr, Δ GP/hr, Δ Death % pills
    expect(within(dropdownPanel).getByText("Kill Copper Golem")).toBeInTheDocument();
    expect(within(dropdownPanel).getByText("Use Bank Stock")).toBeInTheDocument();
    const stock = within(dropdownPanel).getByRole("button", { name: /Use Bank Stock.*Insufficient Copper Ore/i });
    expect(stock).not.toHaveTextContent("Δ Time");
    expect(stock).not.toHaveTextContent("GP/hr");
    expect(within(dropdownPanel).getByText(/-48m/i)).toBeInTheDocument();
    expect(within(dropdownPanel).getByText(/\+5,500 XP\/hr/i)).toBeInTheDocument();
    expect(within(dropdownPanel).getByText(/\+6,250 GP\/hr/i)).toBeInTheDocument();
    expect(within(dropdownPanel).getByText(/\+3\.5% Death/i)).toBeInTheDocument();

    // Hides Tier-1 stripped Distillery option AND hides Tier-2 locked option when previewLocked=false
    expect(within(dropdownPanel).queryByText("Distillery Secret Brew")).not.toBeInTheDocument();
    expect(within(dropdownPanel).queryByText("Master Copper Vein")).not.toBeInTheDocument();

    // Selecting Kill Copper Golem updates node_overrides and triggers a fresh start_chain_sim
    await user.click(within(dropdownPanel).getByRole("button", { name: /Kill Copper Golem/i }));

    await waitFor(() => {
      expect(chainRequests.length).toBeGreaterThanOrEqual(2);
    });
    const lastReq = chainRequests[chainRequests.length - 1];
    expect(
      lastReq.node_overrides?.["MelvorBase:BronzeBar/MelvorBase:CopperOre"]?.source_id,
    ).toBe("combat:MelvorBase:CopperGolem");
  });

  it("test_pin_baseline_renders_side_by_side_diffs", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") {
        return { job_id: nextJobId++ };
      }
      if (cmd === "preview_alternatives") {
        return buildMockAlternatives();
      }
      return null;
    });

    renderCalculator();

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything());
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({
          activeHours: 4.0,
          trueNetGpPerHr: 18500,
          effectiveTargetXpPerHr: 24000,
          totalCombinedXpPerHr: 36500,
          deathProbability: 0.01,
        }),
      });
    });

    const pinButton = await screen.findByRole("button", { name: /Pin Baseline/i });
    await user.click(pinButton);

    // Swap Copper Ore source to Kill Copper Golem
    const copperRow = screen.getByTestId("tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre");
    await user.click(within(copperRow).getByRole("button", { name: /Mine Copper Ore/i }));
    const panel = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    await user.click(within(panel).getByRole("button", { name: /Kill Copper Golem/i }));

    await waitFor(() => {
      expect(nextJobId).toBeGreaterThanOrEqual(3);
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 2,
        trials_completed: 2000,
        report: buildMockReport({
          activeHours: 3.0,
          trueNetGpPerHr: 24500,
          effectiveTargetXpPerHr: 30000,
          totalCombinedXpPerHr: 44000,
          deathProbability: 0.04,
          copperSourceId: "combat:MelvorBase:CopperGolem",
          copperSourceLabel: "Kill Copper Golem",
          copperIsCombat: true,
        }),
      });
    });

    const diffBar = await screen.findByTestId("baseline-diff-strip");
    expect(within(diffBar).getByText(/-1h/i)).toBeInTheDocument();
    expect(within(diffBar).getByText(/\+6,000 GP\/hr/i)).toBeInTheDocument();
    expect(within(diffBar).getByText(/\+6,000 XP\/hr/i)).toBeInTheDocument();
    expect(within(diffBar).getByText(/\+7,500 Total XP\/hr/i)).toBeInTheDocument();
    expect(within(diffBar).getByText(/\+3\.0% Death/i)).toBeInTheDocument();
  });

  it("test_ui_ignores_out_of_order_sim_events", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") {
        return { job_id: nextJobId++ };
      }
      return null;
    });

    renderCalculator();

    // Job 1 started
    await waitFor(() => {
      expect(nextJobId).toBe(2);
    });

    // Trigger Job 2 BEFORE Job 1 finishes by switching calculation mode
    const maxStockBtn = screen.getByRole("button", { name: /Max From Stock/i });
    await user.click(maxStockBtn);

    await waitFor(() => {
      expect(nextJobId).toBe(3);
    });

    // Emit stale sim:complete for Job 1 AFTER Job 2 started
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({
          trueNetGpPerHr: 11111,
          effectiveTargetXpPerHr: 11111,
        }),
      });
    });

    // Stale Job 1 payload MUST be discarded silently
    expect(screen.queryByText(/11\.1K GP\/hr/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/11,111/)).not.toBeInTheDocument();

    // Emit Job 2's valid sim:complete
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 2,
        trials_completed: 2000,
        report: buildMockReport({
          trueNetGpPerHr: 77700,
          effectiveTargetXpPerHr: 52500,
        }),
      });
    });

    expect(await screen.findByText(/77\.7K GP\/hr/i)).toBeInTheDocument();
    expect(screen.getByText(/52\.5K XP\/hr/i)).toBeInTheDocument();

    // A late stale error from Job 1 must also be ignored
    act(() => {
      emitTauriEvent("sim:error", {
        job_id: 1,
        message: "Stale job 1 failure",
      });
    });
    expect(screen.queryByText(/Stale job 1 failure/i)).not.toBeInTheDocument();
    expect(screen.getByText(/77\.7K GP\/hr/i)).toBeInTheDocument();
  });

  it("test_consumable_depletion_switch_and_stat_inspector_provenance", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;
    const chainRequests: ChainRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_chain_sim") {
        chainRequests.push(args.req as ChainRequest);
        return { job_id: nextJobId++ };
      }
      return null;
    });

    renderCalculator();

    await waitFor(() => {
      expect(chainRequests.length).toBe(1);
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport(),
      });
    });

    const copperRow = await screen.findByTestId(
      "tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    expect(within(copperRow).getByText(/Mining Potion I/i)).toBeInTheDocument();
    expect(within(copperRow).getByText(/6\.80?\/hr/i)).toBeInTheDocument();

    // Toggle Mining Potion I from Deplete -> SelfSustain -> Infinite
    const selfSustainBtn = within(copperRow).getByRole("button", { name: /^Self-Sustain$/i });
    await user.click(selfSustainBtn);

    await waitFor(() => {
      expect(chainRequests.length).toBeGreaterThanOrEqual(2);
    });
    expect(
      chainRequests[chainRequests.length - 1].node_overrides?.[
        "MelvorBase:BronzeBar/MelvorBase:CopperOre"
      ]?.consumable_modes?.["MelvorBase:MiningPotion1"],
    ).toBe("SelfSustain");

    const infiniteBtn = within(copperRow).getByRole("button", { name: /^Infinite$/i });
    await user.click(infiniteBtn);

    await waitFor(() => {
      expect(
        chainRequests[chainRequests.length - 1].node_overrides?.[
          "MelvorBase:BronzeBar/MelvorBase:CopperOre"
        ]?.consumable_modes?.["MelvorBase:MiningPotion1"],
      ).toBe("Infinite");
    });

    // Open StatInspectorDrawer from the row's "Inspect Stats" button
    const inspectBtn = within(copperRow).getByRole("button", { name: /Inspect Stats/i });
    await user.click(inspectBtn);

    const drawer = await screen.findByTestId("stat-inspector-drawer");
    expect(within(drawer).getByText("Mithril Pickaxe")).toBeInTheDocument();
    expect(within(drawer).getByText("Mining Potion I")).toBeInTheDocument();
    expect(within(drawer).getByText("Rocky the Golem")).toBeInTheDocument();
    expect(within(drawer).getByText(/Clamped from/i)).toBeInTheDocument();

    // Both node unmodeled_modifiers and catalog unmodeled_schema_warnings must render clearly
    expect(within(drawer).getByText(/experimentalVeinEcho/i)).toBeInTheDocument();
    expect(within(drawer).getByText(/futurePatchOreCritChance/i)).toBeInTheDocument();
  });

  it("test_afk_timeline_tab_shows_blocks_idle_waste_and_p90_buffers", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") {
        return { job_id: nextJobId++ };
      }
      if (cmd === "optimize_afk_schedule") {
        return buildMockAfkScheduleReport();
      }
      return null;
    });

    const { onOpenAfkSchedule } = renderCalculator();

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything());
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({ includeAfk: true }),
      });
    });

    const afkTab = await screen.findByRole("tab", { name: /AFK Timeline/i });
    await user.click(afkTab);

    const panel = await screen.findByTestId("afk-timeline-panel");
    // Blocks [6h, 6h, 12h] and assignments
    expect(within(panel).getByText(/Block 1 · 6h/i)).toBeInTheDocument();
    expect(within(panel).getByText(/Block 2 · 6h/i)).toBeInTheDocument();
    expect(within(panel).getByText(/Block 3 · 12h/i)).toBeInTheDocument();
    expect(within(panel).getAllByText(/Mine Copper Ore/i).length).toBeGreaterThanOrEqual(1);
    expect(within(panel).getAllByText(/Smelt Bronze Bar/i).length).toBeGreaterThanOrEqual(1);
    expect(within(panel).getAllByText(/Kill Copper Golem/i).length).toBeGreaterThanOrEqual(1);

    // Idle waste hours & percentage badge + true XP/day & GP/day
    expect(within(panel).getByText(/2h 18m/i)).toBeInTheDocument();
    expect(within(panel).getByText(/9\.6%/i)).toBeInTheDocument();
    expect(within(panel).getByText(/124\.0K XP\/day/i)).toBeInTheDocument();
    expect(within(panel).getByText(/100\.0K GP\/day/i)).toBeInTheDocument();

    // P90 safety buffer checklist & shortfall warnings
    expect(within(panel).getByText("Tin Ore")).toBeInTheDocument();
    expect(within(panel).getByText("Cooked Shrimp")).toBeInTheDocument();
    expect(within(panel).getByText(/Shortfall 420/i)).toBeInTheDocument();
    expect(within(panel).getByText(/Shortfall 85/i)).toBeInTheDocument();

    // Balance vs Baseline toggle works cleanly
    await user.click(within(panel).getByRole("button", { name: /Unbalanced Baseline/i }));
    expect(within(panel).getByText(/96\.0K XP\/day/i)).toBeInTheDocument();
    await user.click(within(panel).getByRole("button", { name: /Auto-Balanced/i }));
    expect(within(panel).getByText(/124\.0K XP\/day/i)).toBeInTheDocument();

    // Edit AFK Schedule button triggers modal callback
    await user.click(within(panel).getByRole("button", { name: /Edit AFK Schedule/i }));
    expect(onOpenAfkSchedule).toHaveBeenCalledTimes(1);
  });

  it("shows Tier-2 locked targets and alternatives badged when previewLocked is enabled and supports saving preferred sources", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") return { job_id: nextJobId++ };
      if (cmd === "preview_alternatives") return buildMockAlternatives();
      return null;
    });

    renderCalculator({ previewLocked: true });

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything());
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport(),
      });
    });

    // TargetPicker shows locked Dragon Bar badged with unmet requirement when previewLocked=true
    const searchInput = screen.getByRole("combobox", { name: /Search target/i });
    await user.click(searchInput);
    await user.type(searchInput, "Dragon Bar");
    const targets = within(screen.getByRole("listbox", { name: "Available targets" }));
    const dragonBar = targets.getByRole("option", { name: /Smelt Dragon Bar/i });
    expect(within(dragonBar).getByText(/Smithing Lv 95/i)).toBeInTheDocument();
    await user.clear(searchInput);
    await user.keyboard("{Escape}");

    // SourceDropdown shows Tier-2 locked Master Copper Vein badged, still hides Tier-1 Distillery
    const copperRow = await screen.findByTestId(
      "tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    await user.click(within(copperRow).getByRole("button", { name: /Mine Copper Ore/i }));
    const panel = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    expect(within(panel).getByText("Master Copper Vein")).toBeInTheDocument();
    expect(within(panel).getByText(/Mining Lv 99/i)).toBeInTheDocument();
    expect(within(panel).queryByText("Distillery Secret Brew")).not.toBeInTheDocument();

    // Fuzzy filter inside SourceDropdown narrows to Copper Golem, and saving preferred source updates profile
    const filterInput = within(panel).getByRole("textbox", {
      name: /Filter alternative sources for Copper Ore/i,
    });
    await user.type(filterInput, "Golem");
    expect(within(panel).getByText("Kill Copper Golem")).toBeInTheDocument();
    expect(within(panel).queryByText("Use Bank Stock")).not.toBeInTheDocument();

    await user.click(within(panel).getByRole("button", { name: /Save as preferred source/i }));
    expect(await screen.findByText(/Saved preferred source for CopperOre/i)).toBeInTheDocument();
  });

  it("supports TargetPicker previewLocked gating, HistogramDrawer ledger, Auto-Equip, Combat Lab handoff, and StrictMode", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;
    const autoEquipResult: AutoEquipResult = {
      goal: "MaxNetGpPerHr",
      skill_id: "MelvorBase:Mining",
      recommended_loadout: {
        ...createEmptySkillLoadout(),
        toolbelt: { "MelvorBase:PickaxeSlot": "MelvorBase:MithrilPickaxe" },
      },
      active_set_bonuses: [],
      slot_diffs: [
        {
          category: "toolbelt",
          slot_id: "MelvorBase:PickaxeSlot",
          previous_item_id: null,
          recommended_item_id: "MelvorBase:MithrilPickaxe",
        },
      ],
      baseline_xp_per_hr: 12000,
      baseline_net_gp_per_hr: 18500,
      baseline_actions_per_hr: 1200,
      baseline_death_probability: 0,
      baseline_lethal_oneshot_warning: false,
      recommended_xp_per_hr: 15000,
      recommended_net_gp_per_hr: 21500,
      recommended_actions_per_hr: 1450,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_xp_per_hr: 3000,
      delta_net_gp_per_hr: 3000,
      delta_actions_per_hr: 250,
      delta_death_probability: 0,
      consumables_modified: false,
      candidates_evaluated: 12,
      warnings: [],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") return { job_id: nextJobId++ };
      if (cmd === "run_auto_equip") return autoEquipResult;
      return null;
    });

    const onOpenCombatLab = vi.fn();
    renderCalculator({ strictMode: true, onOpenCombatLab });

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything());
    });

    // TargetPicker hides Tier-2 locked "Smelt Dragon Bar" when previewLocked=false
    const searchInput = screen.getByRole("combobox", { name: /Search target/i });
    await user.click(searchInput);
    await user.type(searchInput, "Dragon Bar");
    expect(screen.queryByText(/Smelt Dragon Bar/i)).not.toBeInTheDocument();
    await user.clear(searchInput);
    await user.keyboard("{Escape}");

    // Emit a combat report with cycle + lethal warning so Combat Lab button & Survival strip appear
    const activeJob = nextJobId - 1;
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: activeJob,
        trials_completed: 2000,
        report: {
          ...buildMockReport({
            copperIsCombat: true,
            copperSourceId: "combat:MelvorBase:CopperGolem",
            copperSourceLabel: "Kill Copper Golem",
            deathProbability: 0.08,
            cycleDetected: true,
          }),
          warnings: ["Trial interrupted", "Missing 20 Copper Ore", "Missing 20 Copper Ore"],
        },
      });
    });

    // Cycle Detected & Shared Stock badges + Survival strip + Lethal warning
    const copperRow = await screen.findByTestId(
      "tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    expect(within(copperRow).getByText(/Cycle Detected/i)).toBeInTheDocument();
    expect(within(copperRow).getByText(/Shared Stock/i)).toBeInTheDocument();
    expect(screen.getByText(/Lethal One-Shot Risk/i)).toBeInTheDocument();
    const warnings = within(screen.getByRole("list", { name: "Supply warnings" }));
    expect(warnings.getByText("Trial interrupted")).toBeInTheDocument();
    expect(warnings.getByText("Missing 20 Copper Ore")).toBeInTheDocument();

    // Open HistogramDrawer & check Mean/P50/P10/P90 + Cost Ledger
    await user.click(screen.getByRole("button", { name: /Distributions & Ledger/i }));
    const histDrawer = await screen.findByTestId("histogram-drawer");
    expect(within(histDrawer).getByText(/P10 \(Lucky\)/i)).toBeInTheDocument();
    expect(within(histDrawer).getByText(/P90 \(Unlucky\)/i)).toBeInTheDocument();
    expect(within(histDrawer).getByText(/Opportunity Cost Margin/i)).toBeInTheDocument();
    await user.click(within(histDrawer).getByRole("button", { name: /Close distributions drawer/i }));

    // Switch to DAG Graph tab and verify React Flow canvas renders with node action bar
    await user.click(screen.getByRole("tab", { name: /DAG Graph/i }));
    expect(await screen.findByTestId("dag-graph-panel")).toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: /Supply Tree/i }));

    // Toggle Use Bank First & Byproducts Keep/Sell on Copper Ore row
    const copperRowAfter = await screen.findByTestId(
      "tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    await user.click(within(copperRowAfter).getByRole("button", { name: /Use Bank First/i }));
    await user.click(within(copperRowAfter).getByRole("button", { name: /Byproducts:/i }));

    // Click inline Auto-Equip on Copper Ore row
    await user.click(within(copperRowAfter).getByRole("button", { name: /Auto-Equip/i }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("run_auto_equip", expect.anything());
    });

    // Click "Combat Lab" on the combat Copper Golem node
    await user.click(within(copperRowAfter).getByRole("button", { name: /Combat Lab/i }));
    expect(onOpenCombatLab).toHaveBeenCalledWith({
      EnemyInArea: { enemy_id: "MelvorBase:CopperGolem", area_id: "MelvorBase:Cavern" },
    });
  });

  it("Finding #1: gates startChainSim on listener binding, replays fast sim:complete arriving before startChainSim resolves, and rejects stale older jobs", async () => {
    const user = userEvent.setup();
    const pendingListeners: Array<() => void> = [];

    mockListen.mockImplementation((eventName: string, handler: EventHandler) => {
      return new Promise<() => void>((resolve) => {
        pendingListeners.push(() => {
          let set = eventListeners.get(eventName);
          if (!set) {
            set = new Set();
            eventListeners.set(eventName, set);
          }
          set.add(handler);
          resolve(() => {
            set?.delete(handler);
          });
        });
      });
    });

    let resolveJob2Start: ((val: { job_id: number }) => void) | null = null;
    let callCount = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "start_chain_sim") {
        callCount += 1;
        if (callCount === 1) {
          return Promise.resolve({ job_id: 1 });
        }
        return new Promise<{ job_id: number }>((resolve) => {
          resolveJob2Start = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const progressUpdates: Array<SimProgressState | null> = [];
    const catalog = buildMockCatalog();
    const syncStatus = buildMockSyncStatus(catalog);
    const profile = buildMockProfile(catalog);

    render(
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={syncStatus}
        denominator="ActiveTime"
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Item: { item_id: "MelvorBase:BronzeBar" } }}
        onSelectTarget={() => {}}
        onChangeProfile={() => {}}
        onSaveProfile={async () => {}}
        onOpenAfkSchedule={() => {}}
        onOpenCombatLab={() => {}}
        onSimProgressChange={(p) => progressUpdates.push(p)}
      />,
    );

    // Before all 4 Tauri listeners resolve, start_chain_sim MUST NOT have been invoked yet
    expect(pendingListeners.length).toBe(4);
    expect(mockInvoke).not.toHaveBeenCalledWith("start_chain_sim", expect.anything());

    // Resolve all 4 listeners concurrently
    await act(async () => {
      for (const finish of pendingListeners) finish();
    });

    await waitFor(() => {
      expect(callCount).toBe(1);
    });

    // Launch Job 2 (whose start_chain_sim IPC promise stays pending)
    await user.click(screen.getByRole("button", { name: /Max From Stock/i }));
    await waitFor(() => {
      expect(callCount).toBe(2);
      expect(resolveJob2Start).not.toBeNull();
    });

    // Emit stale Job 1 completion AND fast Job 2 completion BEFORE start_chain_sim resolves!
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({ trueNetGpPerHr: 11100 }),
      });
      emitTauriEvent("sim:stage1", {
        job_id: 2,
        trials_completed: 150,
        report: buildMockReport({ trueNetGpPerHr: 66600 }),
      });
      emitTauriEvent("sim:complete", {
        job_id: 2,
        trials_completed: 2000,
        report: buildMockReport({ trueNetGpPerHr: 88800 }),
      });
    });

    // Resolve Job 2's start_chain_sim IPC response
    await act(async () => {
      resolveJob2Start?.({ job_id: 2 });
    });

    // Fast Job 2 completed cleanly, UI is NOT stuck in Simulating..., stale Job 1 discarded
    expect(await screen.findByText(/88\.8K GP\/hr/i)).toBeInTheDocument();
    expect(screen.queryByText(/11\.1K GP\/hr/i)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Simulate$/i })).toBeEnabled();
    // Must not have emitted a stale fraction: 0 progress AFTER replaying sim:complete
    expect(progressUpdates[progressUpdates.length - 1]).toBeNull();
  });

  it("Finding #2: GlobalHeader Cancel stops CalculatorView, ignores late cancelled-job events, and tab-switch unmount clears header progress", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const syncStatus = buildMockSyncStatus(catalog);
    const profile = buildMockProfile(catalog);
    let nextJobId = 1;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return syncStatus;
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: profile.id,
            name: profile.name,
            schema_version: 1,
            total_level: 105,
            is_demo: false,
            updated_at_epoch_ms: Date.now(),
          },
        ];
      }
      if (cmd === "load_profile") return profile;
      if (cmd === "start_chain_sim") return { job_id: nextJobId++ };
      if (cmd === "cancel_sim") return { channel: "all", new_generation: 1 };
      return null;
    });

    render(<App />);

    // Open the item planner from the XP Calculator to start Job 1.
    await user.click(await screen.findByRole("tab", { name: /^XP Calculator$/i }));
    await user.click(await screen.findByRole("button", { name: /Plan an item/ }));
    await user.type(await screen.findByRole("combobox", { name: "Search target" }), "Smelt Bronze");
    await user.click(await screen.findByRole("option", { name: /Smelt Bronze Bar/i }));

    await waitFor(() => {
      expect(nextJobId).toBe(2);
    });

    // Header cancel button appears because CalculatorView started Job 1
    const headerCancel = await screen.findByRole("button", {
      name: /Cancel active simulation/i,
    });
    expect(screen.getByRole("button", { name: /Simulating…/i })).toBeDisabled();

    // Click GlobalHeader Cancel
    await user.click(headerCancel);

    // CalculatorView immediately exits Simulating... and header progress clears
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /^Simulate$/i })).toBeEnabled();
    });
    expect(
      screen.queryByRole("button", { name: /Cancel active simulation/i }),
    ).not.toBeInTheDocument();

    // Late queued events from cancelled Job 1 MUST NOT resurrect header spinner or show error
    act(() => {
      emitTauriEvent("sim:progress", {
        job_id: 1,
        trials_completed: 500,
        trials_total: 2000,
        fraction: 0.25,
      });
      emitTauriEvent("sim:error", {
        job_id: 1,
        message: "Cancelled job 1 late error",
      });
    });
    expect(
      screen.queryByRole("button", { name: /Cancel active simulation/i }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/Cancelled job 1 late error/i)).not.toBeInTheDocument();

    // Start Job 2, verify header shows progress, then switch tabs away mid-simulation
    await user.click(screen.getByRole("button", { name: /^Simulate$/i }));
    await waitFor(() => {
      expect(nextJobId).toBe(3);
    });
    expect(
      await screen.findByRole("button", { name: /Cancel active simulation/i }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /Profile & Loadouts/i }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "chain" });
    });
    expect(
      screen.queryByRole("button", { name: /Cancel active simulation/i }),
    ).not.toBeInTheDocument();
  });

  it("Finding #3: SourceDropdown clears stale alternatives across DagGraphTab node switches and chainRequest updates", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;
    let previewCalls = 0;

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_chain_sim") return { job_id: nextJobId++ };
      if (cmd === "preview_alternatives") {
        previewCalls += 1;
        const path = args.node_path as string[];
        if (path.length === 1) {
          return [
            {
              ...buildMockAlternatives()[0],
              source_id: "root:altA",
              label: "Root Exclusive Smelter Alt",
              is_current_selection: false,
            },
          ];
        }
        return buildMockAlternatives();
      }
      return null;
    });

    renderCalculator();

    await waitFor(() => {
      expect(nextJobId).toBe(2);
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({ rootSelectionReason: "AutoOptimized" }),
      });
    });

    // Switch to DAG Graph tab (root node "Bronze Bar" is initially selected)
    await user.click(await screen.findByRole("tab", { name: /DAG Graph/i }));
    const dagPanel = await screen.findByTestId("dag-graph-panel");

    // Open SourceDropdown on Node A (Bronze Bar) — panel portals into document.body
    await user.click(within(dagPanel).getByRole("button", { name: /Smelt Bronze Bar/i }));
    const rootDropdownPanel = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar",
    );
    expect(rootDropdownPanel.parentElement).toBe(document.body);
    expect(within(rootDropdownPanel).getByText("Root Exclusive Smelter Alt")).toBeInTheDocument();

    // Click Node B (Copper Ore) inside the DAG canvas — dropdown remounts closed with no Node A leak
    const copperDagCard = within(dagPanel).getByText("Copper Ore");
    fireEvent.click(copperDagCard);

    expect(screen.queryByText("Root Exclusive Smelter Alt")).not.toBeInTheDocument();

    // Open SourceDropdown on Node B (Copper Ore) — fetches Node B's alternatives cleanly
    await user.click(within(dagPanel).getByRole("button", { name: /Mine Copper Ore/i }));
    const copperDropdownPanel = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    expect(within(copperDropdownPanel).getByText("Kill Copper Golem")).toBeInTheDocument();
    expect(screen.queryByText("Root Exclusive Smelter Alt")).not.toBeInTheDocument();

    // Updating chainRequest (switching calculation mode) clears and closes SourceDropdown
    await user.click(screen.getByRole("button", { name: /Max From Stock/i }));
    await waitFor(() => {
      expect(
        screen.queryByTestId("source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre"),
      ).not.toBeInTheDocument();
    });
    expect(previewCalls).toBeGreaterThanOrEqual(2);
  });

  it("Finding #4: shared byproduct Keep/Sell stays strictly synced with ChainRequest.keep_byproducts across two nodes", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;
    const chainRequests: ChainRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_chain_sim") {
        chainRequests.push(args.req as ChainRequest);
        return { job_id: nextJobId++ };
      }
      return null;
    });

    renderCalculator();

    await waitFor(() => {
      expect(chainRequests.length).toBe(1);
    });

    const baseReport = buildMockReport();
    const tinNode: NodeReport = {
      ...baseReport.root.children[0],
      node_path: ["MelvorBase:BronzeBar", "MelvorBase:TinOre"],
      node_path_key: "MelvorBase:BronzeBar/MelvorBase:TinOre",
      item_id: "MelvorBase:TinOre",
      display_name: "Tin Ore",
      source_id: "gather:MelvorBase:Mining:MelvorBase:TinVein",
      source_label: "Mine Tin Ore",
      byproducts_produced: { "MelvorBase:Ruby": 9 },
      consumables: [],
      shared_stock_items: [],
    };
    const twoNodeReport: ChainSimulationReport = {
      ...baseReport,
      root: {
        ...baseReport.root,
        children: [baseReport.root.children[0], tinNode],
      },
    };

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: twoNodeReport,
      });
    });

    const copperRow = await screen.findByTestId(
      "tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    const tinRow = screen.getByTestId("tree-row-MelvorBase:BronzeBar/MelvorBase:TinOre");

    // Initially both show Sell
    expect(within(copperRow).getByRole("button", { name: /Byproducts: Sell/i })).toBeInTheDocument();
    expect(within(tinRow).getByRole("button", { name: /Byproducts: Sell/i })).toBeInTheDocument();

    // Toggle Copper Ore to Keep -> Tin Ore ALSO shows Keep immediately & keep_byproducts has Ruby
    await user.click(within(copperRow).getByRole("button", { name: /Byproducts: Sell/i }));
    expect(within(copperRow).getByRole("button", { name: /Byproducts: Keep/i })).toBeInTheDocument();
    expect(within(tinRow).getByRole("button", { name: /Byproducts: Keep/i })).toBeInTheDocument();

    await waitFor(() => {
      expect(chainRequests.length).toBe(2);
    });
    expect(chainRequests[1].keep_byproducts).toEqual(["MelvorBase:Ruby"]);
    expect(
      chainRequests[1].node_overrides?.["MelvorBase:BronzeBar/MelvorBase:CopperOre"]
        ?.keep_byproduct,
    ).toBeUndefined();

    // Toggle Tin Ore back to Sell -> BOTH Copper Ore and Tin Ore immediately revert to Sell
    // and reverting to the previously simulated state hits the local simulation cache cleanly.
    await user.click(within(tinRow).getByRole("button", { name: /Byproducts: Keep/i }));
    expect(within(copperRow).getByRole("button", { name: /Byproducts: Sell/i })).toBeInTheDocument();
    expect(within(tinRow).getByRole("button", { name: /Byproducts: Sell/i })).toBeInTheDocument();

    const cacheBanner = await screen.findByTestId("calculator-cache-banner");
    await user.click(within(cacheBanner).getByRole("button", { name: /Recalculate/i }));
    await waitFor(() => {
      expect(chainRequests.length).toBe(3);
    });
    expect(chainRequests[2].keep_byproducts).toEqual([]);
  });

  it("checks joint stock separately from lethal hits and switches receipts with the baseline", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const afk = buildMockAfkScheduleReport();
    afk.blocks[1].completed_actions = 800.5;
    afk.blocks[1].lethal_hit = true;
    afk.blocks[1].supplies = {
      mean: { Flux: 7 }, recommended: { Flux: 10 }, available: { Flux: 4 },
      covered: 96, trials: 100, meets_target: false, lethal_hit: true, deaths: 1,
      stocked_starts: 3, replay_trials: 8,
      prep_spent: { "MelvorBase:GP": 50 }, extra_spent: { "MelvorBase:GP": 25 },
      mean_prep_hours: 1, prep_hours: 1.5, extra_prep_hours: 0.5, warnings: ["Check armour"],
    };
    const order = { purchase_id: "pack", name: "Flux pack", count: 2,
      paid: { "MelvorBase:GP": 50 }, received: { Flux: 6 }, assumed_gp: 0 };
    afk.shop_orders = [order];
    afk.baseline_evaluation!.shop_orders = [{ ...order, name: "Baseline pack", assumed_gp: 8 }];
    render(<AfkTimelineTab chainRequest={{ profile, target: buildMockReport().target }}
      report={{ ...buildMockReport(), afk_schedule_report: afk }} profile={profile}
      catalog={catalog} onOpenAfkScheduleModal={vi.fn()} />);
    expect(screen.getByText(/96\/100 independent trials.*Supply target met/)).toBeVisible();
    expect(screen.getByText(/3\/8 simulated starts.*Prepare the shortfall/)).toBeVisible();
    expect(screen.getByText(/single hit can be lethal.*Deaths in validation: 1/)).toBeVisible();
    expect(screen.getByText("Check armour")).toBeVisible();
    expect(screen.getByText("Lethal hit possible")).toBeVisible();
    expect(screen.getByText(/Average completed actions 800.50/)).toBeVisible();
    expect(screen.getByText(/Average output · 950 Bronze Bar/)).toBeVisible();
    expect(screen.getByText(/Buffer above mean.*3 Flux/)).toBeVisible();
    expect(screen.getByText(/Prep payments.*50 GP.*Extra over mean 25 GP/)).toBeVisible();
    expect(screen.getByText(/Extra 30m over mean/)).toBeVisible();
    expect(screen.getByRole("row", { name: "Flux 4 7 10 6" })).toBeVisible();
    expect(screen.getByText(/Paid 50 GP.*Received 6 Flux/)).toBeVisible();
    expect(screen.queryByText("Safe")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Unbalanced Baseline" }));
    expect(screen.getByText(/Baseline pack/)).toBeVisible();
    expect(screen.getByText(/Assumed GP 8/)).toBeVisible();
    expect(screen.queryByText(/Flux pack|Check armour/)).toBeNull();
  });

  it("hides prior AFK forecasts while a changed bank is being simulated", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const target = buildMockReport().target;
    const view = (p: PlayerProfile) => <AfkTimelineTab chainRequest={{ profile: p, target, mode: "SteadyState" }}
      report={null} profile={p} catalog={catalog} onOpenAfkScheduleModal={vi.fn()} />;
    mockInvoke.mockResolvedValueOnce(buildMockAfkScheduleReport()).mockImplementation(() => new Promise(() => {}));
    const { rerender } = render(view(profile));
    expect(await screen.findByText(/124\.0K XP\/day/)).toBeVisible();
    rerender(view({ ...profile, owned_pool: { ...profile.owned_pool, currencies: { "MelvorBase:GP": 456 } } }));
    expect(screen.queryByText(/124\.0K XP\/day/)).toBeNull();
    expect(screen.getByText(/Auto-balancing/)).toBeVisible();
  });

  it("Finding #5: AfkTimelineTab invalidates in-flight optimizeAfkSchedule when report.afk_schedule_report arrives", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;
    let resolveStaleOptimize: ((val: AfkScheduleReport) => void) | null = null;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "start_chain_sim") return Promise.resolve({ job_id: nextJobId++ });
      if (cmd === "optimize_afk_schedule") {
        return new Promise<AfkScheduleReport>((resolve) => {
          resolveStaleOptimize = resolve;
        });
      }
      return Promise.resolve(null);
    });

    renderCalculator();

    await waitFor(() => {
      expect(nextJobId).toBe(2);
    });

    // Complete Job 1 WITHOUT afk_schedule_report
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({ includeAfk: false }),
      });
    });

    // Switch to AFK Timeline tab -> launches in-flight optimize_afk_schedule
    await user.click(await screen.findByRole("tab", { name: /AFK Timeline/i }));
    await waitFor(() => {
      expect(resolveStaleOptimize).not.toBeNull();
    });

    expect(mockInvoke).toHaveBeenCalledWith("optimize_afk_schedule", {
      req: expect.objectContaining({ chain_request: expect.objectContaining({ fund_gp: true, use_bank_for_submaterials: true }) }),
    });

    // Switch mode to AFK Schedule -> Job 2 completes WITH fresh report.afk_schedule_report (124.0K XP/day)
    await user.click(screen.getByRole("button", { name: /^AFK Schedule$/i }));
    await waitFor(() => {
      expect(nextJobId).toBe(3);
    });

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 2,
        trials_completed: 2000,
        report: buildMockReport({ includeAfk: true }),
      });
    });

    const panel = await screen.findByTestId("afk-timeline-panel");
    expect(within(panel).getByText(/124\.0K XP\/day/i)).toBeInTheDocument();

    // Now resolve the stale earlier optimize_afk_schedule with 11.1K XP/day -> MUST be discarded!
    const staleAfk: AfkScheduleReport = {
      ...buildMockAfkScheduleReport(),
      true_xp_per_day: 11100,
    };
    await act(async () => {
      resolveStaleOptimize?.(staleAfk);
    });

    expect(within(panel).getByText(/124\.0K XP\/day/i)).toBeInTheDocument();
    expect(within(panel).queryByText(/11\.1K XP\/day/i)).not.toBeInTheDocument();
  });

  it("Finding #6: sourceKindToAutoEquipTarget returns null for non-loadout sources, handles Astrology events & RewardMode, and hides Auto-Equip on non-loadout rows", async () => {
    const catalog = buildMockCatalog();
    catalog.astrology_constellations.push({
      id: "MelvorBase:AriesConstellation",
      display_name: "Aries",
      icon_url: null,
      minor_nodes: [],
      major_nodes: [],
      minor_node_unlock_knowledge: [],
      requirements: [],
    });

    const sampleNode = buildMockReport().root.children[0];

    // Non-loadout sources MUST return null
    expect(
      sourceKindToAutoEquipTarget({ ...sampleNode, source_kind: "UseBankStock" }, catalog),
    ).toBeNull();
    expect(
      sourceKindToAutoEquipTarget(
        { ...sampleNode, source_kind: { ShopPurchase: { purchase_id: "MelvorBase:BuyCopper" } } },
        catalog,
      ),
    ).toBeNull();
    expect(
      sourceKindToAutoEquipTarget(
        { ...sampleNode, source_kind: { Openable: { container_item_id: "MelvorBase:Chest" } } },
        catalog,
      ),
    ).toBeNull();
    expect(
      sourceKindToAutoEquipTarget(
        { ...sampleNode, source_kind: { BuryItem: { item_id: "MelvorBase:Bones" } } },
        catalog,
      ),
    ).toBeNull();
    expect(
      sourceKindToAutoEquipTarget(
        {
          ...sampleNode,
          source_kind: {
            Recipe: { skill_id: "MelvorBase:ItemUpgrade", recipe_id: "MelvorBase:Upgrade1" },
          },
        },
        catalog,
      ),
    ).toBeNull();

    // Astrology valid constellation vs event ID
    expect(
      sourceKindToAutoEquipTarget(
        {
          ...sampleNode,
          source_kind: {
            Gathering: {
              skill_id: "MelvorBase:Astrology",
              recipe_id: "MelvorBase:AriesConstellation",
            },
          },
        },
        catalog,
      ),
    ).toEqual({
      SkillAction: { Astrology: { constellation_id: "MelvorBase:AriesConstellation" } },
    });
    expect(
      sourceKindToAutoEquipTarget(
        {
          ...sampleNode,
          source_kind: {
            Gathering: {
              skill_id: "MelvorBase:Astrology",
              recipe_id: "MelvorBase:UnmappedAstroEvent",
            },
          },
        },
        catalog,
      ),
    ).toBeNull();

    // RewardMode resolves to Artisan with alternative_reward_mode_id
    expect(
      sourceKindToAutoEquipTarget(
        {
          ...sampleNode,
          source_kind: {
            RewardMode: {
              skill_id: "MelvorBase:Smithing",
              reward_mode_id: "MelvorBase:MasterworkMode",
            },
          },
        },
        catalog,
      ),
    ).toEqual({
      SkillAction: {
        Artisan: {
          skill_id: "MelvorBase:Smithing",
          recipe_id: "MelvorBase:BronzeBarRecipe",
          alternative_reward_mode_id: "MelvorBase:MasterworkMode",
        },
      },
    });

    // UI verification: UseBankStock & ShopPurchase rows hide Auto-Equip while Mining shows it
    let nextJobId = 1;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") return { job_id: nextJobId++ };
      return null;
    });

    renderCalculator();
    await waitFor(() => {
      expect(nextJobId).toBe(2);
    });

    const baseReport = buildMockReport();
    const bankNode: NodeReport = {
      ...baseReport.root.children[0],
      node_path: ["MelvorBase:BronzeBar", "MelvorBase:TinOre"],
      node_path_key: "MelvorBase:BronzeBar/MelvorBase:TinOre",
      item_id: "MelvorBase:TinOre",
      display_name: "Tin Ore",
      source_id: "bank:MelvorBase:TinOre",
      source_kind: "UseBankStock",
      source_label: "Use Bank Stock",
      consumables: [],
    };
    const shopNode: NodeReport = {
      ...baseReport.root.children[0],
      node_path: ["MelvorBase:BronzeBar", "MelvorBase:Ruby"],
      node_path_key: "MelvorBase:BronzeBar/MelvorBase:Ruby",
      item_id: "MelvorBase:Ruby",
      display_name: "Ruby",
      source_id: "shop:MelvorBase:RubyShop",
      source_kind: { ShopPurchase: { purchase_id: "MelvorBase:RubyShop" } },
      source_label: "Buy Ruby",
      consumables: [],
    };

    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: {
          ...baseReport,
          root: {
            ...baseReport.root,
            children: [baseReport.root.children[0], bankNode, shopNode],
          },
        },
      });
    });

    const miningRow = await screen.findByTestId(
      "tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    const bankRow = screen.getByTestId("tree-row-MelvorBase:BronzeBar/MelvorBase:TinOre");
    const shopRow = screen.getByTestId("tree-row-MelvorBase:BronzeBar/MelvorBase:Ruby");

    expect(within(miningRow).getByRole("button", { name: /Auto-Equip/i })).toBeInTheDocument();
    expect(within(bankRow).queryByRole("button", { name: /Auto-Equip/i })).not.toBeInTheDocument();
    expect(within(shopRow).queryByRole("button", { name: /Auto-Equip/i })).not.toBeInTheDocument();
  });

  it("keeps a prior chain unpinnable after cancellation before stage one", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const target = { Item: { item_id: "MelvorBase:BronzeBar" } };
    let jobId = 0;
    mockInvoke.mockImplementation(async (cmd: string) =>
      cmd === "start_chain_sim" ? { job_id: ++jobId } : null);
    const view = (player: PlayerProfile, cancelGeneration = 0) => (
      <CalculatorView catalog={catalog} profile={player} selectedTarget={target}
        cancelGeneration={cancelGeneration} syncStatus={buildMockSyncStatus(catalog)}
        denominator="ActiveTime" previewLocked={false} trialDepth={2000}
        onSelectTarget={vi.fn()} onChangeProfile={vi.fn()} onSaveProfile={vi.fn()}
        onOpenAfkSchedule={vi.fn()} onOpenCombatLab={vi.fn()} />
    );
    const { rerender } = render(view(profile));
    await waitFor(() => expect(jobId).toBe(1));
    act(() => emitTauriEvent("sim:complete", {
      job_id: 1, trials_completed: 2000, report: buildMockReport(),
    }));
    const pin = () => screen.getByRole("button", { name: /pin baseline/i });
    expect(pin()).toBeEnabled();
    const changed = { ...profile, owned_pool: { ...profile.owned_pool, owned_items: ["Sword"] } };
    rerender(view(changed));
    await waitFor(() => expect(jobId).toBe(2));
    rerender(view(changed, 1));
    expect(screen.getByText(/Previous simulation/)).toBeInTheDocument();
    expect(pin()).toBeDisabled();
  });

  it.each([true, false])("ignores prior safe XP rankings with exact target match %s", exact => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const enemy = "MelvorBase:CopperGolem";
    for (const prior of [true, false]) {
      const key = buildRankingsCacheKey({
        profile: prior ? { ...profile, owned_pool: { ...profile.owned_pool, owned_items: ["Sword"] } } : profile,
        skill_id: "MelvorBase:Combat", schedule_aware: false, preview_locked: false,
        use_bank_stock: true, optimize_owned_gear: true, include_craft_ups: !prior,
        objective: prior ? "EffectiveTargetXpPerHr" : "TrueNetGpPerHr",
      }, catalog);
      setCachedRankings(key, profile.id, [{
        target_id: enemy, target: { Combat: exact ? { Enemy: enemy } :
          { EnemyInArea: { enemy_id: enemy, area_id: "MelvorBase:Cavern" } } },
        lethal_oneshot_warning: !prior, death_probability: 0, active_hours: 1,
        effective_target_xp_per_hr: prior ? 5000 : 500, kills_per_hr: 10, true_net_gp_per_hr: 5,
      } as SkillRankingRow]);
    }
    render(<SkillMethodsWidget catalog={catalog} profile={profile} activeSkillId="MelvorBase:Combat"
      previewLocked={false} selectedTarget={null} onSelectTarget={vi.fn()} mode="SteadyState"
      onChangeMode={vi.fn()} objective="TrueNetGpPerHr" report={null} />);
    expect(screen.getByText("Hit risk")).toBeInTheDocument();
    expect(screen.queryByText("Safe")).toBeNull();
  });

  it("keeps a finishing chain in its launch catalog while a replacement is settling", async () => {
    const first = buildMockCatalog();
    const next = structuredClone(first);
    next.fingerprint!.melvor_base_md5 = "patched-catalog";
    const profile = buildMockProfile(first);
    const target = { Item: { item_id: "MelvorBase:BronzeBar" } };
    const requests: ChainRequest[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args) =>
      cmd === "start_chain_sim" ? { job_id: requests.push(args.req) } : null);
    const view = (catalog: CatalogIndexDto) => (
      <CalculatorView catalog={catalog} profile={profile} selectedTarget={target}
        syncStatus={buildMockSyncStatus(catalog)} denominator="ActiveTime" previewLocked={false}
        trialDepth={2000} onSelectTarget={vi.fn()} onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn()} onOpenAfkSchedule={vi.fn()} onOpenCombatLab={vi.fn()} />
    );
    const { rerender } = render(view(first));
    await waitFor(() => expect(requests).toHaveLength(1));
    rerender(view(next));
    act(() => emitTauriEvent("sim:complete", {
      job_id: 1, trials_completed: 2000, report: buildMockReport(),
    }));
    expect(getCachedChainReport(buildChainCacheKey(requests[0], next))).toBeNull();
    await waitFor(() => expect(requests).toHaveLength(2));
    act(() => emitTauriEvent("sim:complete", {
      job_id: 2, trials_completed: 2000, report: buildMockReport(),
    }));
    act(() => emitTauriEvent("sim:error", { job_id: 2, message: "Late error after final" }));
    expect(screen.queryByText("Late error after final")).toBeNull();
  });

  it("local cancellation clears the pending edit and keeps a stage-one preview out of baselines", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const target = { Item: { item_id: "MelvorBase:BronzeBar" } };
    let launches = 0;
    mockInvoke.mockImplementation(async (cmd: string) =>
      cmd === "start_chain_sim" ? { job_id: ++launches } : null);
    const view = (depth: 2000 | 10000) => (
      <CalculatorView catalog={catalog} profile={profile} selectedTarget={target}
        syncStatus={buildMockSyncStatus(catalog)} denominator="ActiveTime" previewLocked={false}
        trialDepth={depth} onSelectTarget={vi.fn()} onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn()} onOpenAfkSchedule={vi.fn()} onOpenCombatLab={vi.fn()} />
    );
    const { rerender } = render(view(2000));
    await waitFor(() => expect(launches).toBe(1));
    act(() => emitTauriEvent("sim:stage1", { job_id: 1, trials_completed: 150, report: buildMockReport() }));
    expect(screen.getByRole("button", { name: /pin baseline/i })).toBeDisabled();
    rerender(view(10000));
    fireEvent.click(screen.getByRole("button", { name: /^Cancel$/i }));
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 180)); });
    expect(launches).toBe(1);
  });

  it("hides mounted reports after shop edits and ignores late events across profiles", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const target = { Item: { item_id: "MelvorBase:BronzeBar" } };
    let jobId = 0;
    mockInvoke.mockImplementation(async (cmd: string) =>
      cmd === "start_chain_sim" ? { job_id: ++jobId } : null);
    const view = (player: PlayerProfile) => (
      <CalculatorView catalog={catalog} profile={player} selectedTarget={target}
        syncStatus={buildMockSyncStatus(catalog)} denominator="ActiveTime" previewLocked={false}
        trialDepth={2000} onSelectTarget={vi.fn()} onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn()} onOpenAfkSchedule={vi.fn()} onOpenCombatLab={vi.fn()} />
    );
    const { rerender } = render(view(profile));
    await waitFor(() => expect(jobId).toBe(1));
    const emit = (event: string, id: number) => act(() => {
      emitTauriEvent(event, { job_id: id, trials_completed: 2000, report: buildMockReport() });
    });
    const row = () => screen.queryByTestId("tree-row-MelvorBase:BronzeBar");
    emit("sim:complete", 1);
    expect(row()).toBeInTheDocument();
    const edited = { ...profile, shop_purchases: { Upgrade: 1 } };
    rerender(view(edited));
    expect(row()).toBeNull();
    await waitFor(() => expect(jobId).toBe(2));
    emit("sim:stage1", 2);
    expect(row()).toBeInTheDocument();
    rerender(view({ ...edited, id: "other" }));
    emit("sim:complete", 2);
    expect(row()).toBeNull();
    await waitFor(() => expect(jobId).toBe(3));
    emit("sim:complete", 3);
    expect(row()).toBeInTheDocument();
  });

  it("Finding #7: target switch immediately clears stale Target A report and error before Target B finishes", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") return { job_id: nextJobId++ };
      return null;
    });

    renderCalculator();

    await waitFor(() => {
      expect(nextJobId).toBe(2);
    });

    // Complete Target A (Bronze Bar) with distinctive 42.0K GP/hr
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({ trueNetGpPerHr: 42000 }),
      });
    });

    expect(await screen.findByText(/42\.0K GP\/hr/i)).toBeInTheDocument();
    expect(screen.getByTestId("tree-row-MelvorBase:BronzeBar")).toBeInTheDocument();

    // Switch target to Target B (Mine Copper Ore) while Job 2 has NOT completed yet
    const searchInput = screen.getByRole("combobox", { name: /Search target/i });
    await user.click(searchInput);
    await user.type(searchInput, "Mine Copper Ore");
    await user.click(screen.getByRole("option", { name: /Mine Copper Ore/i }));

    await waitFor(() => {
      expect(nextJobId).toBe(3);
    });

    // Target A's KPIs & tree rows MUST NOT remain rendered alongside Target B's chainRequest
    expect(screen.queryByText(/42\.0K GP\/hr/i)).not.toBeInTheDocument();
    expect(screen.queryByTestId("tree-row-MelvorBase:BronzeBar")).not.toBeInTheDocument();

    // Once Target B completes, Target B's report renders cleanly
    const targetBReport: ChainSimulationReport = {
      ...buildMockReport({ trueNetGpPerHr: 91500 }),
      target: { SkillAction: { Mining: { recipe_id: "MelvorBase:CopperVein" } } },
      root: {
        ...buildMockReport().root.children[0],
        node_path: ["MelvorBase:CopperOre"],
        node_path_key: "MelvorBase:CopperOre",
      },
    };
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 2,
        trials_completed: 2000,
        report: targetBReport,
      });
    });

    expect(await screen.findByText(/91\.5K GP\/hr/i)).toBeInTheDocument();
    expect(screen.getByTestId("tree-row-MelvorBase:CopperOre")).toBeInTheDocument();
  });

  it.each(["WallClockMax", "ActiveTime"] as const)("labels %s XP and warns about stock-only gathering without changing pins", async denominator => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = buildMockReport();
    const node = { ...report.root.children[0], selection_reason: "ExplicitOverride" as const };
    const [mine, combat] = buildMockAlternatives();
    const conversion: AlternativePreview = { ...combat, source_id: "open", label: "Open chest",
      source_kind: { Openable: { container_item_id: "chest" } } };
    mockInvoke.mockResolvedValue([mine, combat, conversion]);
    const select = vi.fn();
    const save = vi.fn();
    render(<SourceDropdown node={node} catalog={catalog} previewLocked={false}
      chainRequest={{ profile, target: report.target, mode: "MaxFromStock", denominator }}
      onSelectSource={select} onSavePreferredSource={save} />);
    expect(screen.getByText(/Cannot replenish/)).toBeVisible();
    await user.click(screen.getByRole("button"));
    const panel = within(await screen.findByTestId(`source-dropdown-panel-${node.node_path_key}`));
    expect(await panel.findByText(denominator === "WallClockMax" ? /^Elapsed: .*XP\/hr/ : /^Active: .*XP\/hr/)).toBeVisible();
    expect(panel.getAllByText(/Cannot replenish/)).toHaveLength(2);
    expect(select).not.toHaveBeenCalled();
    await user.click(panel.getByRole("button", { name: /Open chest/ }));
    expect(select).toHaveBeenCalledWith("open");
    expect(save).not.toHaveBeenCalled();
  });

  it("shows only GP from the manual sale and uses the harvested item icon", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = buildMockReport();
    const ore = report.root.children[0];
    const node: NodeReport = {
      ...ore,
      item_id: "MelvorBase:GoldPieces",
      source_kind: { SellItem: { item_id: ore.item_id, harvest_source_id: ore.source_id } },
      source_label: "Sell Copper Ore for GP",
      skill_id: null,
      qty_produced: 125,
      qty_from_bank: 100,
      qty_from_side_drops: 5,
      actions_completed: 4,
      children: [ore],
    };
    render(<SourceDropdown node={node} catalog={catalog} previewLocked={false}
      chainRequest={{ profile, target: report.target, mode: report.mode, fund_gp: true }}
      onSelectSource={vi.fn()} onSavePreferredSource={vi.fn()} />);
    expect(screen.getByText(/4 sold for 20 GP/)).toHaveTextContent("Bank stock stays untouched");
    expect(screen.getByRole("button").querySelector("img")?.src).toContain("copper_ore.webp");
  });

  it.each(["MelvorBase:GoldPieces", "MelvorBase:GP"])("shows effective stock and bank usage for a %s wallet", (goldId) => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = buildMockReport();
    const ore = report.root.children[0];
    profile.owned_pool.bank_quantities[ore.item_id] = 900;
    profile.owned_pool.consumable_quantities[ore.item_id] = 150;
    profile.owned_pool.currencies[goldId] = 725;
    report.root.children = [ore, {
      ...ore,
      item_id: "MelvorBase:GoldPieces",
      node_path_key: "MelvorBase:BronzeBar/MelvorBase:GoldPieces",
      display_name: "Gold Pieces",
      source_kind: "UseBankStock",
      source_label: "Bank",
      qty_demanded: 500,
      qty_from_bank: 500,
      qty_from_side_drops: 0,
    }];
    render(
      <PlanTable
        report={report}
        chainRequest={{ profile, target: report.target, mode: report.mode, fund_gp: true }}
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        reportMatchesRequest
        nodeOverrides={{}}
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
    expect(screen.getByRole("button", { name: "Use banked Copper Ore first" }))
      .toHaveTextContent("150 120 used");
    expect(screen.getByText("500 used").closest("td")).toHaveTextContent("725 500 used");
  });

  it("defaults progressionMode to FrozenSnapshot in SteadyState and Dynamic in goal modes while preserving manual toggles", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const seenRequests: ChainRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_chain_sim") {
        seenRequests.push(args.req as ChainRequest);
        return { job_id: seenRequests.length };
      }
      if (cmd === "cancel_sim") return { channel: "chain", new_generation: 1 };
      return null;
    });

    render(
      <CalculatorView
        catalog={catalog}
        profile={profile}
        syncStatus={buildMockSyncStatus(catalog)}
        denominator="ActiveTime"
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Item: { item_id: "MelvorBase:BronzeBar" } }}
        onSelectTarget={() => {}}
        onChangeProfile={() => {}}
        onSaveProfile={async () => {}}
        onOpenAfkSchedule={() => {}}
        onOpenCombatLab={() => {}}
        onSimProgressChange={() => {}}
      />,
    );

    // 1. Initial SteadyState defaults to FrozenSnapshot
    await waitFor(() => {
      expect(seenRequests.length).toBeGreaterThanOrEqual(1);
    });
    expect(seenRequests[0].mode).toBe("SteadyState");
    expect(seenRequests[0].progression_mode).toBe("FrozenSnapshot");

    expect(seenRequests[0].fund_gp).toBe(false);
    await user.click(screen.getByRole("button", { name: "Target Qty" }));
    await waitFor(() => {
      expect(seenRequests.at(-1)).toMatchObject({
        mode: { TargetQuantity: expect.any(Number) }, fund_gp: true,
      });
    });

    // 2. Switching to TargetLevel switches progressionMode automatically to Dynamic
    await user.click(screen.getByRole("button", { name: /Target Level/i }));
    await waitFor(() => {
      expect(
        seenRequests.some(
          (r) =>
            typeof r.mode === "object" &&
            "TargetLevel" in r.mode &&
            r.fund_gp === true &&
            r.progression_mode === "Dynamic",
        ),
      ).toBe(true);
    });

    const levelInput = screen.getByLabelText("Level:");
    expect(levelInput).toHaveAttribute("max", "99");
    expect(levelInput).toHaveAccessibleDescription(/Max 99/);
    await user.clear(levelInput);
    await user.type(levelInput, "120");
    await user.tab();
    expect(levelInput).toHaveValue(99);
    await user.click(screen.getByRole("button", { name: "Target +XP" }));
    expect(screen.getByLabelText("+XP:")).not.toHaveAttribute("max");

    await waitFor(() => {
      expect(seenRequests.at(-1)).toMatchObject({
        mode: { TargetXp: expect.any(Object) }, fund_gp: true,
      });
    });

    // 3. Manually toggling progressionMode to FrozenSnapshot is preserved when switching modes
    await user.click(screen.getByRole("button", { name: /Frozen Snapshot/i }));
    await user.click(screen.getByRole("button", { name: /Target Time/i }));
    await waitFor(() => {
      const last = seenRequests[seenRequests.length - 1];
      expect(typeof last.mode === "object" && "TargetDuration" in last.mode).toBe(true);
      expect(last.progression_mode).toBe("FrozenSnapshot");
      expect(last.fund_gp).toBe(false);
    });
    await user.click(screen.getByRole("button", { name: "Max From Stock" }));
    await waitFor(() => {
      expect(seenRequests.at(-1)).toMatchObject({ mode: "MaxFromStock", fund_gp: false });
    });
  });

  it("hides the quoted stock warning when the objective or ingredient source changes", async () => {
    const user = userEvent.setup();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_chain_sim") return { job_id: 1 };
      if (cmd === "preview_alternatives") return buildMockAlternatives();
      return null;
    });
    renderCalculator({ rankingSelection: {
      activity: "Smelt Bronze Bar", skillId: "MelvorBase:Smithing", legacy: false, bankFirst: true,
      stockWarning: "Copper runs out.",
      settings: {
        mode: { TargetQuantity: 500 }, objective: "TotalXpPerHr", denominator: "WallClockMax",
        progression_mode: "FrozenSnapshot", afk_schedule: { Repeating: [4, 8] },
        steady_state_hours: 12, preview_locked: false, fund_gp: false,
      },
    } });
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", expect.anything()));
    act(() => emitTauriEvent("sim:complete", { job_id: 1, trials_completed: 2000, report: buildMockReport() }));
    const warning = /Original estimate · Copper runs out/;
    expect(screen.getByText(warning)).toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText("Optimize"), "FastestTime");
    expect(screen.queryByText(warning)).toBeNull();
    await user.selectOptions(screen.getByLabelText("Optimize"), "TotalXpPerHr");
    expect(screen.getByText(warning)).toBeInTheDocument();
    const copper = screen.getByTestId("tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre");
    await user.click(within(copper).getByRole("button", { name: /Mine Copper Ore/i }));
    await user.click(await screen.findByRole("button", { name: /Use Bank Stock/i }));
    expect(screen.queryByText(warning)).toBeNull();
  });

  it("Wave E2: SourceDropdown portals to document.body, supports Reset to Auto & Star toggle clearing overrides, and renders static badge on TargetActivity", async () => {
    const user = userEvent.setup();
    let nextJobId = 1;
    const chainRequests: ChainRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_chain_sim") {
        chainRequests.push(args.req as ChainRequest);
        return { job_id: nextJobId++ };
      }
      if (cmd === "preview_alternatives") {
        return buildMockAlternatives();
      }
      return null;
    });

    renderCalculator();

    await waitFor(() => {
      expect(chainRequests.length).toBe(1);
    });

    // Root has TargetActivity; Copper Ore starts with ExplicitOverride
    act(() => {
      emitTauriEvent("sim:complete", {
        job_id: 1,
        trials_completed: 2000,
        report: buildMockReport({
          rootSelectionReason: "TargetActivity",
          copperSelectionReason: "ExplicitOverride",
          copperSourceId: "combat:MelvorBase:CopperGolem",
          copperSourceLabel: "Kill Copper Golem",
          copperIsCombat: true,
        }),
      });
    });

    // 1. TargetActivity root renders static badge (NO interactive dropdown button)
    const rootRow = await screen.findByTestId("tree-row-MelvorBase:BronzeBar");
    expect(within(rootRow).getByTestId("static-source-badge-MelvorBase:BronzeBar")).toBeInTheDocument();
    expect(within(rootRow).queryByRole("button", { name: /Smelt Bronze Bar/i })).not.toBeInTheDocument();

    // 2. Open Copper Ore dropdown -> panel is portaled to document.body & has Reset to Auto
    const copperRow = screen.getByTestId("tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre");
    const trigger = within(copperRow).getByRole("button", { name: /Kill Copper Golem/i });
    await user.click(trigger);

    const panel = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    expect(panel.parentElement).toBe(document.body);

    // Click inside filter input in portaled panel -> must NOT dismiss panel
    const filterInput = within(panel).getByRole("textbox", {
      name: /Filter alternative sources for Copper Ore/i,
    });
    await user.click(filterInput);
    expect(
      screen.getByTestId("source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre"),
    ).toBeInTheDocument();

    // Escape closes panel and restores focus to trigger
    await user.keyboard("{Escape}");
    expect(
      screen.queryByTestId("source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre"),
    ).not.toBeInTheDocument();
    expect(document.activeElement).toBe(trigger);

    // Reopen, swap source to create an explicit node_override, then click Reset to Auto
    await user.click(trigger);
    const panel2 = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    await user.click(within(panel2).getByRole("button", { name: /Use Bank Stock/i }));

    await waitFor(() => {
      expect(
        chainRequests[chainRequests.length - 1].node_overrides?.[
          "MelvorBase:BronzeBar/MelvorBase:CopperOre"
        ]?.source_id,
      ).toBe("bank:MelvorBase:CopperOre");
    });

    // Reopen and click Reset to Auto -> clears source_id override (serves cached baseline, then Recalculate verifies cleared payload)
    await user.click(trigger);
    const panel3 = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    await user.click(within(panel3).getByRole("button", { name: /Reset to Auto/i }));

    const resetCacheBanner = await screen.findByTestId("calculator-cache-banner");
    await user.click(within(resetCacheBanner).getByRole("button", { name: /Recalculate/i }));
    await waitFor(() => {
      expect(
        chainRequests[chainRequests.length - 1].node_overrides?.[
          "MelvorBase:BronzeBar/MelvorBase:CopperOre"
        ]?.source_id,
      ).toBeUndefined();
    });

    // Re-set an explicit override, then star Kill Copper Golem -> clears shadowing override & saves preferred_sources
    await user.click(trigger);
    const panel4 = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    await user.click(within(panel4).getByRole("button", { name: /Use Bank Stock/i }));
    await waitFor(() => {
      expect(
        chainRequests[chainRequests.length - 1].node_overrides?.[
          "MelvorBase:BronzeBar/MelvorBase:CopperOre"
        ]?.source_id,
      ).toBe("bank:MelvorBase:CopperOre");
    });

    await user.click(trigger);
    const panel5 = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    const starButtons = within(panel5).getAllByRole("button", { name: /Save as preferred source/i });
    await user.click(starButtons[1]); // Kill Copper Golem

    await waitFor(() => {
      const latest = chainRequests[chainRequests.length - 1];
      expect(latest.profile.preferred_sources["MelvorBase:CopperOre"]).toBe(
        "combat:MelvorBase:CopperGolem",
      );
      expect(
        latest.node_overrides?.["MelvorBase:BronzeBar/MelvorBase:CopperOre"]?.source_id,
      ).toBeUndefined();
    });

    // Clicking the same Star again toggles preferred source OFF (hits cached baseline; Recalculate verifies cleared preferred_sources)
    await user.click(trigger);
    const panel6 = await screen.findByTestId(
      "source-dropdown-panel-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    const starButtonsAfter = within(panel6).getAllByRole("button", {
      name: /Save as preferred source/i,
    });
    expect(starButtonsAfter[1]).toHaveAttribute("aria-pressed", "true");
    await user.click(starButtonsAfter[1]);

    const clearedCacheBanner = await screen.findByTestId("calculator-cache-banner");
    await user.click(within(clearedCacheBanner).getByRole("button", { name: /Recalculate/i }));
    await waitFor(() => {
      const latest = chainRequests[chainRequests.length - 1];
      expect(latest.profile.preferred_sources["MelvorBase:CopperOre"]).toBeUndefined();
    });
    expect(screen.getByText(/Cleared preferred source for CopperOre/i)).toBeInTheDocument();
  });

  it("Wave E2: serializes overlapping startChainSim calls and cancels leaked worker on late resolve after cancel", async () => {
    const user = userEvent.setup();
    const resolvers: Array<(val: { job_id: number }) => void> = [];
    const startedModes: unknown[] = [];

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "start_chain_sim") {
        startedModes.push((args?.req as ChainRequest).mode);
        return new Promise<{ job_id: number }>((resolve) => {
          resolvers.push(resolve);
        });
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: args?.channel ?? "chain", new_generation: 2 });
      }
      return Promise.resolve(null);
    });

    renderCalculator();

    // First launch in-flight
    await waitFor(() => {
      expect(startedModes).toHaveLength(1);
    });

    // Rapidly click two modes BEFORE the first start_chain_sim resolves
    await user.click(screen.getByRole("button", { name: /Max From Stock/i }));
    await user.click(screen.getByRole("button", { name: /^AFK Schedule$/i }));

    // Must NOT have started overlapping IPCs while call 1 is still pending
    expect(startedModes).toHaveLength(1);

    // Resolve call 1 -> single-slot queue flushes ONLY the latest (AfkSchedule), skipping MaxFromStock
    await act(async () => {
      resolvers[0]({ job_id: 1 });
    });

    await waitFor(() => {
      expect(startedModes).toHaveLength(2);
    });
    expect(startedModes[1]).toBe("AfkSchedule");
    expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", {
      req: expect.objectContaining({ mode: "AfkSchedule", fund_gp: true }),
    });

    // Cancel while call 2 is STILL pending -> resolving call 2 must immediately invoke cancel_sim("chain")
    await user.click(screen.getByRole("button", { name: /^Cancel$/i }));
    const cancelCallsBefore = mockInvoke.mock.calls.filter(([c]) => c === "cancel_sim").length;

    await act(async () => {
      resolvers[1]({ job_id: 2 });
    });

    await waitFor(() => {
      const cancelCallsAfter = mockInvoke.mock.calls.filter(([c]) => c === "cancel_sim").length;
      expect(cancelCallsAfter).toBeGreaterThan(cancelCallsBefore);
    });
  });

  it("Wave E2: AfkTimelineTab shows target-skill XP gain (not total multi-skill) and negative trade-off badges, and ignores cancelled errors", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const baseAfk = buildMockAfkScheduleReport();
    // Simulate a trade-off where target-skill XP drops (-5,000) while total multi-skill XP rises (+34,000)
    // and Net GP drops (-4,200)
    const tradeoffAfk: AfkScheduleReport = {
      ...baseAfk,
      true_xp_per_day: 91000,
      true_total_xp_per_day: 152000,
      true_net_gp_per_day: 74800,
      xp_per_day_gain: 34000, // stale/total value if baseline were ignored
      total_xp_per_day_gain: 34000,
      net_gp_per_day_gain: -4200,
      baseline_evaluation: {
        ...baseAfk.baseline_evaluation!,
        true_target_xp_per_day: 96000,
        true_total_xp_per_day: 118000,
        true_net_gp_per_day: 79000,
      },
    };
    const reportWithTradeoff: ChainSimulationReport = {
      ...buildMockReport(),
      afk_schedule_report: tradeoffAfk,
    };

    const req: ChainRequest = {
      profile,
      target: { Item: { item_id: "MelvorBase:BronzeBar" } },
      mode: "SteadyState",
    };

    const { rerender } = render(
      <AfkTimelineTab
        chainRequest={req}
        report={reportWithTradeoff}
        profile={profile}
        catalog={catalog}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    const xpBadge = screen.getByTestId("afk-xp-gain-badge");
    expect(xpBadge).toHaveTextContent("-5,000 XP/d");
    expect(xpBadge.className).toMatch(/rose/);

    const gpBadge = screen.getByTestId("afk-gp-gain-badge");
    expect(gpBadge).toHaveTextContent("-4,200 GP/d");
    expect(gpBadge.className).toMatch(/rose/);

    // Cancellation errors from optimize_afk_schedule must NOT surface a red error alert
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "optimize_afk_schedule") {
        throw new Error("simulation cancelled");
      }
      return null;
    });

    rerender(
      <AfkTimelineTab
        chainRequest={{ ...req, mode: "MaxFromStock" }}
        report={null}
        profile={profile}
        catalog={catalog}
        onOpenAfkScheduleModal={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("optimize_afk_schedule", expect.anything());
    });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("Wave E2: HistogramDrawer renders zero-variance message, skips zero-count bins, and clamps stale startXp to level bounds", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    // Deliberately set stale high XP (500,000 = Lv 66) while level is 40 to verify clamping to [Lv40, Lv41)
    profile.skills["MelvorBase:Smithing"] = { level: 40, xp: 500_000 };

    const zeroVarianceDist: DistributionSummary = {
      mean: 4.0,
      p50: 4.0,
      p10: 4.0,
      p90: 4.0,
      min: 4.0,
      max: 4.0,
      sample_count: 2000,
      histogram: [{ min: 4.0, max: 4.0, count: 2000, fraction: 1.0 }],
    };
    const sparseBinsDist: DistributionSummary = {
      mean: 18500,
      p50: 18500,
      p10: 18000,
      p90: 19000,
      min: 17500,
      max: 19500,
      sample_count: 2000,
      histogram: [
        { min: 17500, max: 18000, count: 0, fraction: 0 },
        { min: 18000, max: 18500, count: 1000, fraction: 0.5 },
        { min: 18500, max: 19000, count: 1000, fraction: 0.5 },
        { min: 19000, max: 19500, count: 0, fraction: 0 },
      ],
    };

    const report: ChainSimulationReport = {
      ...buildMockReport(),
      time_hours_dist: zeroVarianceDist,
      net_gp_per_hr_dist: sparseBinsDist,
      xp_by_skill: { "MelvorBase:Smithing": 100 }, // tiny XP gain -> must stay Lv 40 or 41, never Lv 66!
    };

    render(
      <HistogramDrawer
        open={true}
        report={report}
        profile={profile}
        catalog={catalog}
        onClose={vi.fn()}
      />,
    );

    const drawer = screen.getByTestId("histogram-drawer");
    // Zero-variance distribution shows text instead of degenerate bar chart
    expect(within(drawer).getByText(/Zero variance across simulated trials/i)).toBeInTheDocument();
    // Stale 500k XP clamped below Lv 41 boundary -> +100 XP reaches at most Lv 41, NOT Lv 66!
    expect(within(drawer).queryByText(/→ 66/)).not.toBeInTheDocument();

    // Switch to Net GP/hr -> only the 2 non-empty bins render <rect> elements
    fireEvent.click(within(drawer).getByRole("button", { name: /True Net GP\/hr/i }));
    const svg = within(drawer).getByRole("img", {
      name: /True Net GP\/hr Monte Carlo distribution histogram/i,
    });
    expect(svg.querySelectorAll("rect")).toHaveLength(2);
  });

  it("shows Next Mastery Tier inside the per-skill view, locks to the active skill, and opens any step directly in Calculator", async ({ onTestFinished }) => {
    const history = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => history.get(key) ?? null,
      setItem: (key: string, value: string) => history.set(key, value),
      removeItem: (key: string) => history.delete(key),
    });
    onTestFinished(() => { vi.unstubAllGlobals(); });
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const onSelectTarget = vi.fn();

    const seenMasterySkillIds: string[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args: unknown) => {
      if (cmd === "plan_mastery_rush") {
        const req = (args as { req: { skill_id: string } }).req;
        seenMasterySkillIds.push(req.skill_id);
        return {
          skill_id: req.skill_id,
          skill_name: "Mining",
          total_points: 341,
          earned_points: 42,
          earned_percent: 12.3,
          completed_task_count: 24,
          total_task_count: 98,
          has_saved_task_progress: true,
          current_rank: {
            id: "MelvorBase:JourneymanMiner",
            display_name: "Journeyman Miner",
            point_percent_required: 0.1,
            required_points: 35,
            unlocked: true,
            reward_summaries: ["+5% Mining Interval"],
          },
          target_rank: {
            id: "MelvorBase:SkilledMiner",
            display_name: "Skilled Miner",
            point_percent_required: 0.2,
            required_points: 69,
            unlocked: false,
            reward_summaries: ["+10% Ore Doubling"],
          },
          all_ranks: [
            {
              id: "MelvorBase:JourneymanMiner",
              display_name: "Journeyman Miner",
              point_percent_required: 0.1,
              required_points: 35,
              unlocked: true,
              reward_summaries: ["+5% Mining Interval"],
            },
            {
              id: "MelvorBase:SkilledMiner",
              display_name: "Skilled Miner",
              point_percent_required: 0.2,
              required_points: 69,
              unlocked: false,
              reward_summaries: ["+10% Ore Doubling"],
            },
          ],
          points_needed: 27,
          can_reach_target: true,
          total_rush_hours: 1.5,
          rush_points_gained: 27,
          recommended_steps: [
            {
              task_id: "MelvorBase:MiningTask1",
              category_id: "MelvorBase:Novice",
              category_name: "Novice",
              points: 27,
              title: "Mine 250 Clay",
              detail: "Clay (1939/hr)",
              current_progress: 100,
              target_progress: 250,
              remaining_progress: 150,
              status: "Ready",
              lock_reason: null,
              linked_chain_root_id: null,
              best_activity_name: "Clay",
              best_activity_icon: null,
              best_activity_target: {
                SkillAction: { Mining: { recipe_id: "MelvorBase:Clay" } },
              },
              progress_per_hour: 1939,
              estimated_hours: 1.5,
              incremental_hours: 1.5,
              points_per_hour: 18,
              hours_per_point: 1.5 / 27,
              upstream_time_share: 0,
              in_recommended_plan: true,
              cumulative_hours: 1.5,
              cumulative_points: 15,
            },
            {
              task_id: "MelvorBase:MiningTask2",
              category_id: "MelvorBase:Easy",
              category_name: "Easy",
              points: 12,
              title: "Obtain 1 Clay Shard",
              detail: "Clay (0.5 Clay Shard/hr)",
              current_progress: 0,
              target_progress: 1,
              remaining_progress: 1,
              status: "Ready",
              lock_reason: null,
              linked_chain_root_id: null,
              best_activity_name: "Clay",
              best_activity_icon: null,
              best_activity_target: {
                SkillAction: { Mining: { recipe_id: "MelvorBase:Clay" } },
              },
              progress_per_hour: 0.5,
              estimated_hours: 2.0,
              incremental_hours: 0.5,
              points_per_hour: 6,
              hours_per_point: 2.0 / 12,
              upstream_time_share: 0,
              in_recommended_plan: true,
              cumulative_hours: 2.0,
              cumulative_points: 27,
            },
          ],
          all_tasks: [
            {
              task_id: "MelvorBase:MiningTask1",
              category_id: "MelvorBase:Novice",
              category_name: "Novice",
              points: 27,
              title: "Mine 250 Clay",
              detail: "Clay (1939/hr)",
              current_progress: 100,
              target_progress: 250,
              remaining_progress: 150,
              status: "Ready",
              lock_reason: null,
              linked_chain_root_id: null,
              best_activity_name: "Clay",
              best_activity_icon: null,
              best_activity_target: {
                SkillAction: { Mining: { recipe_id: "MelvorBase:Clay" } },
              },
              progress_per_hour: 1939,
              estimated_hours: 1.5,
              incremental_hours: 1.5,
              points_per_hour: 18,
              hours_per_point: 1.5 / 27,
              upstream_time_share: 0,
              in_recommended_plan: true,
              cumulative_hours: 1.5,
              cumulative_points: 27,
            },
          ],
        };
      }
      return null;
    });

    const methods = (player: PlayerProfile) => (
      <SkillMethodsWidget
        catalog={catalog}
        profile={player}
        previewLocked={false}
        activeSkillId="MelvorBase:Mining"
        selectedTarget={null}
        onSelectTarget={onSelectTarget}
        mode="SteadyState"
        onChangeMode={vi.fn()}
        objective="TrueNetGpPerHr"
        report={null}
      />
    );

    const { rerender } = render(methods(profile));
    await user.click(screen.getByRole("tab", { name: /Next Mastery Tier/i }));
    expect(await screen.findByText(/Suggested route to Skilled Miner/i)).toBeInTheDocument();
    expect(screen.getByTestId("mastery-rush-bundle-1")).toHaveTextContent(
      /Same spot · 2 simultaneous tasks/i,
    );
    expect(screen.getAllByText("Mine 250 Clay").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("Obtain 1 Clay Shard")).toBeInTheDocument();
    expect(screen.getByText(/\+10% Ore Doubling/i)).toBeInTheDocument();
    expect(seenMasterySkillIds).toContain("MelvorBase:Mining");
    expect(screen.getByText("Training and supply prep")).toBeInTheDocument();
    const limits = initialSpecificRoute(profile, catalog, {
      Mastery: { skill_id: "MelvorBase:Mining", rank_id: null, min_thieving_success_chance: null },
    });
    const schedule = (deep: boolean, hours: number): PlannerReport => {
      const route = {
        label: "Mine Clay", hours, manual_switches: 3, check_ins: 2,
        next_interaction_hours: 2, wait_hours: 1.5, setup_hours: 0,
        upgrades: [], warnings: [], completed: 24, trials: 24, p10: hours, p90: hours,
        final_levels: {}, buffers: [], phases: [], crafts: [], steps: [],
      };
      return {
        deep, fastest: route, fewer_switches: deep ? { ...route, hours: hours * 1.04, manual_switches: 1 } : null,
        alternatives: [], warnings: [], combat: [], evaluated: 2, validated: 2, rejected: [],
      };
    };
    const quick = { ...limits, profile, deep: false };
    const deepKey = buildPlannerCacheKey({ ...quick, deep: true }, catalog);
    expect(screen.queryByLabelText("Scheduled rank plan")).toBeNull();
    expect(screen.getByText("rate estimate")).toBeInTheDocument();
    const masteryTab = () => screen.getByRole("tab", { name: /Next Mastery Tier/i });
    expect(masteryTab()).toHaveTextContent("by rate");
    let finish!: () => void;
    act(() => { finish = beginBackgroundSim(deepKey); });
    expect(screen.getByText(/Checking supplies and schedule/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Estimate with my schedule" })).toBeNull();
    act(() => finish());
    expect(mockInvoke.mock.calls.some(([name]) => name === "plan_route")).toBe(false);
    const estimate = () => user.click(screen.getByRole("button", { name: "Estimate with my schedule" }));
    mockInvoke.mockRejectedValueOnce(new Error("schedule unavailable"));
    await estimate();
    expect(await screen.findByText(/schedule unavailable/)).toBeInTheDocument();
    expect(hasActiveForegroundSim()).toBe(false);
    mockInvoke.mockResolvedValueOnce(schedule(false, 6));
    await estimate();
    expect(mockInvoke).toHaveBeenCalledWith("plan_route", { req: quick, background: false });
    expect(rememberedRoutes(profile.id)[0]).toEqual(limits);
    expect(screen.getByLabelText("Scheduled rank plan")).toHaveTextContent(formatHours(6));
    act(() => { storePlanner(deepKey, profile, schedule(true, 5)); });
    const scheduled = screen.getByLabelText("Scheduled rank plan");
    expect(masteryTab()).toHaveTextContent(`${formatHours(5.2)} incl. waits`);
    expect(scheduled).toHaveTextContent(formatHours(5.2));
    expect(scheduled).toHaveTextContent(`Includes ${formatHours(1.5)} waiting`);
    expect(scheduled).toHaveTextContent(`Fastest option · ${formatHours(5)}`);
    expect(scheduled).toHaveTextContent("Refined");
    expect(scheduled).toHaveTextContent("Fewer switches · 1 within 5%");
    const partial = schedule(true, 5);
    partial.fastest!.completed = 23;
    partial.fewer_switches!.completed = 23;
    act(() => { storePlanner(deepKey, profile, partial); });
    expect(masteryTab()).toHaveTextContent("23/24");
    expect(scheduled).toHaveTextContent("23/24 replays reached the rank");
    expect(scheduled).toHaveTextContent("Time averages completed replays only");
    expect(mockInvoke.mock.calls.filter(([name]) => name === "plan_route")).toHaveLength(2);
    // Redundant skill dropdown must be hidden when locked inside the per-skill view
    expect(screen.queryByLabelText(/Mastery rush skill/i)).not.toBeInTheDocument();

    const openButtons = screen.getAllByRole("button", { name: /^Open$/i });
    await user.click(openButtons[0]);
    expect(onSelectTarget).toHaveBeenCalledWith({
      SkillAction: { Mining: { recipe_id: "MelvorBase:Clay" } },
    });

    rerender(methods({ ...profile, afk_schedule: { Repeating: [] } }));
    expect(await screen.findByText(/Set positive AFK windows/)).toBeInTheDocument();
    expect(masteryTab()).not.toHaveTextContent(/by rate|incl. waits/);
    expect(screen.queryByRole("button", { name: "Estimate with my schedule" })).toBeNull();
    const changed: PlayerProfile = { ...profile, afk_schedule: { Repeating: [4, 8] } };
    rerender(methods(changed));
    await screen.findByRole("button", { name: "Estimate with my schedule" });
    let resolveQuote!: (report: PlannerReport) => void;
    mockInvoke.mockImplementationOnce(() => new Promise<PlannerReport>((resolve) => { resolveQuote = resolve; }));
    await estimate();
    expect(hasActiveForegroundSim()).toBe(true);
    rerender(methods(profile));
    await act(async () => resolveQuote(schedule(false, 12)));
    expect(hasActiveForegroundSim()).toBe(false);
    expect(screen.getByLabelText("Scheduled rank plan")).toHaveTextContent(formatHours(5.2));
    rerender(methods(changed));
    await screen.findByRole("button", { name: "Estimate with my schedule" });
    expect(screen.queryByLabelText("Scheduled rank plan")).toBeNull();

    // A failed quick replay must not present its rate estimate as an ETA.
    // The deeper search uses the same bank, exclusions and AFK windows.
    const changedQuick = { ...quick, profile: changed };
    act(() => storePlanner(buildPlannerCacheKey(changedQuick, catalog), changed, {
      ...schedule(false, 12),
      fastest: null,
      rejected: ["Finished 4/5 replays. Insufficient food.", "A different route was unsafe."],
    }));
    expect(masteryTab()).not.toHaveTextContent(/by rate|incl. waits/);
    expect(screen.getByText(/Finished 4\/5 replays/)).toBeInTheDocument();
    await user.click(screen.getByText(/Other blocked routes/));
    expect(screen.getByText(/A different route was unsafe/)).toBeVisible();
    mockInvoke.mockResolvedValueOnce(schedule(true, 5));
    await user.click(screen.getByRole("button", { name: "Try a deeper search" }));
    expect(mockInvoke).toHaveBeenCalledWith("plan_route", {
      req: { ...changedQuick, deep: true }, background: false,
    });
    expect(screen.getByLabelText("Scheduled rank plan")).toHaveTextContent("Refined");
    expect(hasActiveForegroundSim()).toBe(false);

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") throw new Error("refresh failed");
      return null;
    });
    rerender(methods({ ...profile, owned_pool: { ...profile.owned_pool, owned_items: ["Pick"] } }));
    expect(screen.queryByLabelText("Scheduled rank plan")).toBeNull();
    expect(await screen.findByText(/refresh failed/)).toBeInTheDocument();
    expect(screen.queryByText(/Outdated plan/)).toBeNull();
    expect(screen.queryByTestId("mastery-rush-cache-badge")).toBeNull();
    rerender(methods({ ...profile, shop_purchases: { Upgrade: 1 } }));
    expect(await screen.findByText(/refresh failed/)).toBeInTheDocument();
    expect(screen.queryByText(/Suggested route to Skilled Miner/)).toBeNull();
    expect(screen.queryByText(/Outdated plan/)).toBeNull();
    expect(screen.queryByTestId("mastery-rush-cache-badge")).toBeNull();
  });
});

describe("Production estimates for training goals", () => {
  it("counts XP from intermediate smelting and sorts on time including later supplies", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const recipe = catalog.recipes.find(r => r.id === "MelvorBase:BronzeBarRecipe")!;
    const skillId = recipe.skill_id;
    const level = 45;
    profile.skills[skillId].xp = standardXpForLevel(level) - 14_000;
    const quick: SkillRankingRow = {
      target: recipe.target, target_id: recipe.id, skill_id: skillId, display_name: "Plate", icon: "",
      requirement_status: "Unlocked", active_hours: 500 / 60, passive_wall_hours: 0,
      actions_per_hr: 60, effective_target_xp_per_hr: 600, total_combined_xp_per_hr: 600,
      step_only_xp_per_hr: 600, true_net_gp_per_hr: 100, step_only_gp_per_hr: 100,
      death_probability: 0, lethal_oneshot_warning: false, afk_stall_warning: false, rank_score: 600,
      is_endless: false, sustainable_hours: 1400 / 60, bank_target_xp: 14_000, uses_bank_stock: true,
      training_breaks: [{ actions: 600, elapsed_hours: 10, target_xp: 6000 }],
      stock_estimate: {
        quoted_elapsed_hours: 500 / 60, elapsed_hours: 1400 / 60, active_hours: 1400 / 60,
        actions: 1000, target_xp: 14_000, output_quantity: 1000, output_is_actions: false,
        net_gp_per_hr: 100, suppliers: ["Smelt bar"],
      },
    };
    expect(estimateTrainingGoal(quick, skillId, 5000)).toMatchObject({ actions: 500, limited: false });
    expect(estimateTrainingGoal(quick, skillId, 6000)).toMatchObject({ actions: 600, hours: 10, limited: false });
    expect(estimateTrainingGoal(quick, skillId, 6020)).toMatchObject({ actions: 601, limited: false });
    expect(estimateTrainingGoal(quick, skillId, 9500)).toMatchObject({ actions: 775, limited: false });
    expect(estimateTrainingGoal(quick, skillId, 14_000)).toMatchObject({ actions: 1000, limited: false });
    expect(estimateTrainingGoal(quick, skillId, 14_001).limited).toBe(true);

    const slow = { ...quick, display_name: "Slow harvest", target_id: "harvest", training_breaks: [],
      target: { Item: { item_id: "harvest" } }, effective_target_xp_per_hr: 1200,
      stock_estimate: { ...quick.stock_estimate!, elapsed_hours: 48 },
      sustainable_hours: 48 };
    const pending = { ...quick, display_name: "Short stack", target_id: "short",
      target: { Item: { item_id: "short" } }, bank_target_xp: 5000, stock_estimate: null };
    const onSort = vi.fn();
    const view = (sort: TrainingSort) => (
      <TrainingMethods catalog={catalog} profile={profile} rows={[slow, pending, quick]}
        sort={sort} onSort={onSort} skillId={skillId} bank onChangeBank={vi.fn()}
        showLocked={false} onShowLocked={vi.fn()} level={level} onLevel={vi.fn()}
        onPlan={vi.fn()} onMastery={vi.fn()} pending={false} cancelled={false} error={null}
        onRefresh={vi.fn()} onCancel={vi.fn()} search="" onSearch={vi.fn()} />
    );
    const { rerender } = render(view({ key: "xp", descending: true }));
    const rows = () => screen.getAllByRole("row").slice(1);
    expect(rows()[0]).toHaveTextContent("Slow harvest");
    fireEvent.click(screen.getByRole("button", { name: "To level 45" }));
    expect(onSort).toHaveBeenCalledWith({ key: "time", descending: false });
    rerender(view(onSort.mock.calls[0][0]));
    expect(rows()[0]).toHaveTextContent("Plate");
    expect(rows()[0]).toHaveTextContent("23h 20m");
    expect(rows()[0]).toHaveTextContent("≈ 1,000 crafts");
    expect(within(rows()[0]).getByText(/Longer run · 600(\.0)? XP\/hr/))
      .toHaveAttribute("title", expect.stringContaining("14,000 target XP"));
    expect(rows()[2]).toHaveTextContent("Restock");
    rerender(view({ key: "time", descending: true }));
    expect(rows()[0]).toHaveTextContent("Slow harvest");
    expect(rows()[2]).toHaveTextContent("Restock");
  });

  it("applies each nested supply cost only after using that ingredient's ready stock", () => {
    const skill = "MelvorBase:Smithing";
    const row = {
      target: { Item: { item_id: "plate" } }, skill_id: skill, is_endless: false,
      actions_per_hr: 100 * 60 / 230, effective_target_xp_per_hr: 600,
      active_hours: 230 / 60, sustainable_hours: 230 / 60, bank_target_xp: 2300,
      training_breaks: [
        { actions: 20, elapsed_hours: 20 / 60, target_xp: 200 },
        { actions: 50, elapsed_hours: 80 / 60, target_xp: 800 },
      ],
    } as SkillRankingRow;
    for (const n of [1, 19, 20, 21, 49, 50, 51, 75, 100]) {
      const minutes = n + Math.max(0, n - 20) + Math.max(0, n - 50);
      const goal = estimateTrainingGoal(row, skill, minutes * 10);
      expect(goal.actions).toBe(n);
      expect(goal.hours).toBeCloseTo(minutes / 60);
      expect(goal.limited).toBe(false);
      expect(goal.basis).toBe(n <= 20 ? "Before restock" : "Includes restock");
    }
    expect(estimateTrainingGoal(row, skill, 2301).limited).toBe(true);
  });

  it("charges for oil after the first 450 plates on both sides of the 500-plate quote", () => {
    const skill = "MelvorBase:Smithing";
    const row = {
      target: { Item: { item_id: "plate" } }, skill_id: skill, is_endless: false,
      actions_per_hr: 500 / 75, effective_target_xp_per_hr: 5000 / 75,
      active_hours: 75, sustainable_hours: 600, bank_target_xp: 10000,
      training_breaks: [{ actions: 450, elapsed_hours: 22.5, target_xp: 4500 }],
      stock_estimate: {
        quoted_elapsed_hours: 75, elapsed_hours: 600, active_hours: 600,
        actions: 1000, target_xp: 10000, output_quantity: 1000, output_is_actions: false,
        net_gp_per_hr: 10, suppliers: ["Mine Oil"],
      },
    } as SkillRankingRow;
    for (const n of [1, 449, 450, 451, 499, 500, 501, 999, 1000]) {
      const goal = estimateTrainingGoal(row, skill, n * 10);
      expect(goal.limited).toBe(false);
      expect(goal.actions).toBe(n);
      expect(goal.hours).toBeCloseTo(n / 20 + Math.max(0, n - 450));
    }
    expect(estimateTrainingGoal(row, skill, 10001).limited).toBe(true);
  });

  it("prices an initial stack separately and crosses into a funded restock only inside the simulated order", () => {
    const skill = "MelvorBase:Hunting";
    const row = {
      target: { Item: { item_id: "pelt" } }, skill_id: skill, is_endless: false,
      actions_per_hr: 50, effective_target_xp_per_hr: 500, sustainable_hours: 0.25,
      bank_target_xp: 250, stock_estimate: { before_restock: true, quoted_elapsed_hours: 2,
        actions: 25, target_xp: 250, elapsed_hours: 0.25 },
    } as SkillRankingRow;
    expect(estimateTrainingGoal(row, skill, 100)).toEqual({
      hours: 0.1, actions: 10, limited: false, basis: "Before restock",
    });
    expect(estimateTrainingGoal(row, skill, 625)).toEqual({
      hours: 1.125, actions: 63, limited: false, basis: "Includes restock",
    });
    expect(estimateTrainingGoal(row, skill, 1001).limited).toBe(true);
    expect(estimateTrainingGoal({ ...row, stock_warning: "Death" }, skill, 625).limited).toBe(true);
    expect(estimateTrainingGoal({ ...row, sustainable_hours: 0.2 }, skill, 625).limited).toBe(true);
  });

  it("renders the methods widget from the active profile alone without import comparisons", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    profile.id = "save_rates";
    profile.source_save_version = 1;
    const clock = "MelvorBase:SmithingTotalTimeSpent";
    profile.simple_statistics = { [clock]: 1_800_000 };
    profile.skills["MelvorBase:Smithing"].xp += 750;
    const view = (id: string) => (
      <SkillMethodsWidget catalog={catalog} profile={profile} activeSkillId={id}
        previewLocked={false} selectedTarget={null}
        onSelectTarget={vi.fn()} mode="SteadyState" onChangeMode={vi.fn()}
        objective="EffectiveTargetXpPerHr" report={null} />
    );
    const { rerender } = render(view("MelvorBase:Smithing"));
    expect(screen.queryByText(/Between imports/)).toBeNull();
    rerender(view("MelvorBase:Mining"));
    expect(screen.queryByText(/Between imports/)).toBeNull();
  });

  it("checks Attack XP and stock against the chosen skill even when the ranking covers all combat", ({ onTestFinished }) => {
    clearSimCache();
    onTestFinished(() => clearSimCache());
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const enemy = "MelvorBase:CopperGolem";
    const key = buildRankingsCacheKey({
      profile, skill_id: "MelvorBase:Combat", schedule_aware: false, preview_locked: false,
      use_bank_stock: true, optimize_owned_gear: true, include_craft_ups: false,
      objective: "EffectiveTargetXpPerHr",
    }, catalog);
    const target = { Combat: { Enemy: enemy } };
    setCachedRankings(key, profile.id, [{
      target_id: enemy, target, skill_id: "MelvorBase:Combat",
      display_name: "Copper Golem", icon: "", requirement_status: "Unlocked",
      total_combined_xp_per_hr: 5000, step_only_xp_per_hr: 5000, step_only_gp_per_hr: 5,
      passive_wall_hours: 0, afk_stall_warning: false, rank_score: 5000,
      lethal_oneshot_warning: false, death_probability: 0, active_hours: 1,
      effective_target_xp_per_hr: 5000, kills_per_hr: 10, true_net_gp_per_hr: 5,
      is_endless: false, sustainable_hours: 1, bank_target_xp: 5000,
      combat_xp_per_hr: { "MelvorBase:Attack": 500, "MelvorBase:Hitpoints": 4500 },
    }]);
    const view = (report: ChainSimulationReport | null) => (
      <SkillMethodsWidget catalog={catalog} profile={profile} activeSkillId="MelvorBase:Attack"
        previewLocked={false} selectedTarget={report ? target : null} onSelectTarget={vi.fn()}
        mode={{ TargetLevel: { target_level: 31 } }} onChangeMode={vi.fn()}
        objective="EffectiveTargetXpPerHr" report={report} />
    );
    const { rerender } = render(view(null));
    const row = () => screen.getByTestId("skill-method-row-" + enemy);
    expect(row()).toHaveTextContent("Restock after " + formatHours(1));
    expect(row()).toHaveTextContent(/500(\.0)? XP\/h/);
    rerender(view({ ...buildMockReport(), target, effective_target_xp_per_hr: 6000,
      xp_per_hr_by_skill: { "MelvorBase:Attack": 800, "MelvorBase:Hitpoints": 5200 } }));
    expect(row()).toHaveTextContent(/800(\.0)? XP\/h/);
    expect(row()).not.toHaveTextContent("Restock after");
  });

  it("shows elapsed time for the selected method and distinguishes partial work from finishing", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const recipe = catalog.recipes.find(r => r.id === "MelvorBase:BronzeBarRecipe")!;
    const report = buildMockReport({ activeHours: 1 });
    report.target = recipe.target;
    report.mode = { TargetLevel: { target_level: 60 } };
    report.wall_clock_hours = 4;
    report.passive_wall_hours = 0;
    report.root.actions_completed = 240;
    report.goal_completed_trials = report.trials_completed;
    const view = (quote: ChainSimulationReport) => (
      <SkillMethodsWidget catalog={catalog} profile={profile} activeSkillId="MelvorBase:Smithing"
        previewLocked={false} selectedTarget={recipe.target} onSelectTarget={vi.fn()}
        mode={quote.mode} onChangeMode={vi.fn()} objective="TrueNetGpPerHr" report={quote} />
    );
    const { rerender } = render(view(report));
    const row = () => screen.getByTestId("skill-method-row-MelvorBase:BronzeBarRecipe");
    expect(row()).toHaveTextContent(formatHours(4));
    expect(row()).toHaveTextContent("To Lv 60 · incl. waits");
    expect(row()).toHaveTextContent("240");
    rerender(view({ ...report, mode: { TargetQuantity: 240 } }));
    expect(row()).toHaveTextContent(/For 240.*incl. waits/i);
    rerender(view({ ...report, goal_completed_trials: 0 }));
    expect(row()).toHaveTextContent("Incomplete · incl. waits");
    expect(row()).not.toHaveTextContent("To Lv 60");
    rerender(view({ ...report, mode: "SteadyState", blocked_reason: "Missing copper." }));
    expect(row()).toHaveTextContent("Unavailable");
    expect(row()).toHaveTextContent("Missing copper.");
  });

  it("attributes nested preparation XP to the selected objective", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = buildMockReport();
    report.objective = "EffectiveTargetXpPerHr";
    expect(preparationXpSummary(report)).toBeNull();
    const ore = report.root.children[0];
    report.root.children = [{
      ...ore, display_name: "Iron Bar", xp_by_skill: { "MelvorBase:Smithing": 30_000 }, children: [ore],
    }];
    report.xp_by_skill["MelvorBase:Smithing"] = 55_000;
    render(<CompanionGoal {...{ catalog, profile, report }} target={report.target} mode={report.mode}
      onMode={vi.fn()} selfSupply={false} onSupply={vi.fn()} onOptions={vi.fn()} steps={3} stale={false} />);
    const detail = screen.getByText(/Preparing supplies earned/);
    expect(detail).toHaveTextContent("30,000 of 55,000 Smithing XP");
    expect(detail).toHaveTextContent("Iron Bar");
    expect(detail).toHaveTextContent("Fastest Time");
    report.objective = "TotalXpPerHr";
    expect(preparationXpSummary(report)).toContain("42,400 of 67,400 total XP");
    expect(preparationXpSummary({ ...report, blocked_reason: "Missing ore" })).toBeNull();
    expect(preparationXpSummary({ ...report, objective: "TrueNetGpPerHr" })).toBeNull();
  });

  it("explains dominant extra GP for a successful supply-chain order in both result views", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = { ...buildMockReport(), byproduct_gp: 65_250, goal_completed_trials: 2000 };
    const view = (quote: ChainSimulationReport, stale = false) => (
      <>
        <CompanionGoal catalog={catalog} profile={profile} report={quote} target={quote.target}
          mode={quote.mode} onMode={vi.fn()} selfSupply={false} onSupply={vi.fn()}
          onOptions={vi.fn()} steps={2} stale={stale} />
        <KpiStrip report={quote} denominator={quote.denominator} isStage1Preview={false}
          onOpenHistogram={vi.fn()} onOpenStatInspector={vi.fn()} stale={stale} />
      </>
    );
    const { rerender } = render(view(report));
    const breakdown = /Before costs, finished items are worth/;
    for (const label of ["Current plan", "Headline simulation KPIs"]) {
      const detail = within(screen.getByRole("region", { name: label })).getByText(breakdown);
      expect(detail).toHaveTextContent("finished items are worth 40,000 GP");
      expect(detail).toHaveTextContent("Extra drops and earned GP add 65,250 GP");
      expect(detail).toHaveTextContent("Choose Fastest Time if you only need the items.");
    }

    rerender(view({ ...report, mode: "SteadyState" }));
    expect(screen.getAllByText(/For this simulated batch/)).toHaveLength(2);
    rerender(view(report, true));
    expect(screen.queryByText(breakdown)).not.toBeInTheDocument();
    const excluded: Partial<ChainSimulationReport>[] = [
      { blocked_reason: "Missing ore" },
      { goal_completed_trials: 1999 },
      { output_quantity: 0 },
      { output_gp: 0 },
      { byproduct_gp: 0 },
      { byproduct_gp: report.output_gp },
      { root: { ...report.root, children: [] } },
      { objective: "FastestTime" },
      { mode: "MaxFromStock" },
      { target: { Currency: { currency_id: "MelvorBase:GoldPieces" } } },
      { output_is_actions: true },
    ];
    for (const overrides of excluded) {
      rerender(view({ ...report, ...overrides }));
      expect(screen.queryByText(breakdown)).not.toBeInTheDocument();
    }
  });

  it("explains blocked rates even when preparation earned XP and GP", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = buildMockReport({ activeHours: 1 });
    report.mode = "SteadyState";
    report.true_net_gp_per_hr = 33333;
    report.effective_target_xp_per_hr = 44444;
    report.total_combined_xp_per_hr = 55555;
    report.blocked_reason = "Deaths interrupted Thieving while obtaining String.";
    render(<CompanionGoal {...{ catalog, profile, report }} target={report.target} mode={report.mode}
      onMode={vi.fn()} selfSupply={false} onSupply={vi.fn()} onOptions={vi.fn()} steps={5} stale={false} />);
    expect(screen.getByText(/Deaths interrupted Thieving/)).toHaveTextContent("Hourly rates are unavailable");
    expect(screen.getByText(/GP per attempt/)).toBeInTheDocument();
    expect(screen.queryByText("33,333")).not.toBeInTheDocument();
    expect(screen.queryByText("44,444")).not.toBeInTheDocument();
    expect(screen.queryByText("55,555")).not.toBeInTheDocument();
  });

  it("distinguishes failed attempts from a time to completion", () => {
    const report = buildMockReport();
    report.mode = { TargetLevel: { target_level: 60 } };
    report.goal_completed_trials = 0;
    report.trials_completed = 64;
    expect(goalShortfall(report)).toContain("Goal reached in 0 of 64 trials");
    expect(goalOutputSummary(report)).toMatch(/^Per attempt/);
    report.goal_completed_trials = 64;
    expect(goalShortfall(report)).toBeNull();
  });

  it("distinguishes actions and actual yields, including overshoot", () => {
    const report = buildMockReport();
    report.mode = { TargetLevel: { target_level: 30 } };
    report.root.actions_completed = 1148;
    report.root.qty_demanded = 2337.83;
    report.output_quantity = 2338.83;
    expect(goalOutputSummary(report)).toBe("Expected 1,148 crafts · 2,339 items produced");
    report.mode = { TargetXp: { xp_gain: 4592 } };
    expect(goalOutputSummary(report)).toContain("1,148 crafts");
    report.root.source_kind = { Openable: { container_item_id: "chest" } };
    expect(goalOutputSummary(report)).toBeNull();
  });

  it("labels productless Artisan orders as crafts before a simulation report arrives", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const target = { SkillAction: { Artisan: {
      skill_id: "MelvorBase:Smithing", recipe_id: "MelvorBase:ShipKeelRepair",
    } } };
    catalog.recipes.push({
      ...catalog.recipes[0], id: target.SkillAction.Artisan.recipe_id,
      display_name: "Ship Keel Repair", target, product_item_ids: [],
    });
    const mode = { TargetQuantity: 100 };
    render(<>
      <CompanionGoal {...{ catalog, profile, target, mode }} report={null}
        onMode={vi.fn()} selfSupply={false} onSupply={vi.fn()} onOptions={vi.fn()} steps={0} stale={false} />
      <TargetPicker {...{ catalog, profile, mode }} selectedTarget={target}
        onSelectTarget={vi.fn()} onChangeMode={vi.fn()} previewLocked={false}
        progressionMode="Dynamic" onChangeProgressionMode={vi.fn()}
        objective="FastestTime" onChangeObjective={vi.fn()} onRunNow={vi.fn()} isRunning={false} />
    </>);
    expect(screen.getByRole("heading", { name: "Ship Keel Repair" })).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Target crafts" })).toHaveValue("100");
    expect(screen.getByRole("spinbutton", { name: "Target crafts" })).toHaveValue(100);
    expect(screen.queryByText(/\d GP/)).not.toBeInTheDocument();
  });

  it("labels alternative reward orders as crafts without claiming a normal item yield", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = buildMockReport();
    const target = { SkillAction: { Artisan: {
      skill_id: "MelvorBase:Smithing", recipe_id: "MelvorBase:BronzeBarRecipe",
      alternative_reward_mode_id: "MelvorBase:SacrificialAnvil",
    } } };
    report.target = target;
    report.mode = { TargetQuantity: 100 };
    report.root.actions_completed = 100;
    report.output_quantity = 100;
    report.output_is_actions = true;
    render(<CompanionGoal {...{ catalog, profile, target, report }} mode={report.mode}
      onMode={vi.fn()} selfSupply={false} onSupply={vi.fn()} onOptions={vi.fn()} steps={5} stale={false} />);
    expect(screen.getByLabelText("Target crafts")).toHaveValue("100");
    expect(screen.getByText("Expected 100 crafts")).toBeInTheDocument();
    expect(screen.queryByText(/items produced/)).not.toBeInTheDocument();
    expect(goalOutputSummary({ ...report, mode: { TargetXp: { xp_gain: 500 } } }))
      .toBe("Expected 100 crafts");
  });
});

describe("Ranching product and stock presentation", () => {
  function beePlan() {
    const catalog = buildMockCatalog();
    const target = { Passive: { Ranching: { animal_id: "bee" } } };
    catalog.items.push(
      { ...catalog.items[0], id: "honey", display_name: "Honey", icon_url: "honey.png" },
      { ...catalog.items[0], id: "wax", display_name: "Beeswax", icon_url: "wax.png" },
    );
    catalog.ranching_animals.push({
      id: "bee", display_name: "Bee", icon_url: null, base_variant: null, variants: [],
      products: [{ item_id: "honey", quantity: 1 }, { item_id: "wax", quantity: 1 }],
      eats: [{ item_id: "feed", quantity: 1 }], treats: [{ item_id: "flower", quantity: 1 }],
      requirements: [],
    });
    catalog.recipes.push({ ...catalog.recipes[0], target, display_name: "Bee",
      product_item_ids: ["wax", "honey"], skill_id: "MelvorBase:Ranching" });
    const report = buildMockReport();
    report.target = target;
    report.wall_clock_hours = 31.5;
    report.target_skill_id = "MelvorBase:Ranching";
    report.root.source_kind = { Passive: { skill_id: "MelvorBase:Ranching", recipe_id: "bee" } };
    const idle: NodeReport = {
      ...report.root.children[0], qty_demanded: 0, qty_from_bank: 0, qty_from_side_drops: 0,
      qty_farmed: 0, qty_produced: 0, actions_completed: 0, active_hours: 0, xp_by_skill: {},
      banked_gp_cost: 0, non_self_farmed_consumable_gp_cost: 0, byproducts_produced: {},
      consumables: [], shared_stock_items: [], item_id: "seed", display_name: "Seed", node_path_key: "seed",
    };
    report.root.children = [
      { ...idle, item_id: "flower", display_name: "Flower", node_path_key: "flower",
        qty_demanded: 10, qty_from_bank: 10, qty_produced: 10,
        children: [{ ...idle, children: [{ ...idle, node_path_key: "nest", display_name: "Nest" }] }] },
      { ...report.root.children[0], item_id: "feed", display_name: "Grain" },
    ];
    return { catalog, report, target, profile: buildMockProfile(catalog) };
  }

  it("uses catalog product order and honors an explicit byproduct", () => {
    const { catalog, target, profile, report } = beePlan();
    expect(describeChainTarget(target, catalog)).toMatchObject({ label: "Honey", iconUrl: "honey.png" });
    expect(describeChainTarget({ Passive: { Ranching: { animal_id: "bee", target_item_id: "wax" } } }, catalog))
      .toMatchObject({ label: "Beeswax", iconUrl: "wax.png" });
    render(<CompanionGoal {...{ catalog, profile, target, report }} mode={{ TargetQuantity: 100 }}
      onMode={vi.fn()} selfSupply={false} onSupply={vi.fn()} onOptions={vi.fn()} steps={5} stale={false} />);
    expect(screen.getByRole("heading", { name: "Honey" })).toBeInTheDocument();
    expect(screen.getByText("3 steps")).toBeInTheDocument();
    expect(screen.getByText("Honey quantity")).toBeInTheDocument();
    expect(screen.getByLabelText("Target quantity")).toHaveValue("100");
    expect(screen.getByText("Active time")).toBeInTheDocument();
    expect(screen.getByText(/Elapsed including waits/)).toHaveTextContent(formatHours(31.5));
  });

  it.each([{ Table: PlanTable }, { Table: SupplyTreeTable }])("keeps stocked inputs editable in $Table.name", ({ Table }) => {
    const { catalog, profile, report, target } = beePlan();
    render(<Table {...{ catalog, profile, report }} chainRequest={{ profile, target, mode: report.mode }}
      previewLocked={false} reportMatchesRequest nodeOverrides={{}} keepByproducts={[]} autoEquippingPathKey={null}
      onSwapSource={vi.fn()} onSavePreferredSource={vi.fn()} onToggleBankFirst={vi.fn()}
      onChangeConsumableMode={vi.fn()} onToggleKeepByproduct={vi.fn()} onAutoEquipNode={vi.fn()}
      onInspectNodeStats={vi.fn()} onOpenCombatLab={vi.fn()} />);
    const row = within(screen.getByText("Optional treat").closest("tr")!);
    expect(row.getByText(/Stock covers all/)).toBeInTheDocument();
    expect(row.getByText(/10 used|Bank used: 10/)).toBeInTheDocument();
    expect(row.getByRole("button", { name: /Mining|Mine Copper/ })).toBeEnabled();
    const feed = within(screen.getByText("Required feed").closest("tr")!);
    expect(feed.getByText(/830 to source|To source: 830/)).toBeInTheDocument();
    expect(feed.queryByText(/Stock covers all/)).toBeNull();
    expect(screen.queryByText(/^(Seed|Nest)$/)).toBeNull();
    expect(screen.queryByRole("button", { name: /Collapse Flower/ })).toBeNull();
  });

  it.each([{ Table: PlanTable }, { Table: SupplyTreeTable }])("shows additional stock batches separately in $Table.name", ({ Table }) => {
    const { catalog, profile, report, target } = beePlan();
    report.mode = "MaxFromStock";
    const primary = report.root.children[1];
    const extra: NodeReport = {
      ...primary, source_label: "Alternate recipe", selection_reason: "StockSupplement",
      source_kind: { Recipe: { skill_id: "MelvorBase:Smithing", recipe_id: "alt" } },
      node_path_key: "stock:alt", node_path: ["honey", "stock:alt"], children: [],
    };
    const unused: NodeReport = { ...report.root.children[0].children[0],
      selection_reason: "StockSupplement", source_label: "Unused recipe", children: [] };
    report.root.children = [primary, extra, unused];
    render(<Table {...{ catalog, profile, report }} chainRequest={{ profile, target, mode: report.mode }}
      previewLocked={false} reportMatchesRequest nodeOverrides={{}} keepByproducts={[]} autoEquippingPathKey={null}
      onSwapSource={vi.fn()} onSavePreferredSource={vi.fn()} onToggleBankFirst={vi.fn()}
      onChangeConsumableMode={vi.fn()} onToggleKeepByproduct={vi.fn()} onAutoEquipNode={vi.fn()}
      onInspectNodeStats={vi.fn()} onOpenCombatLab={vi.fn()} />);
    const row = within(screen.getByText("Additional batch").closest("tr")!);
    expect(row.getByText("Alternate recipe")).toBeVisible();
    expect(row.queryByRole("button", { name: /Alternate recipe/ })).toBeNull();
    expect(screen.queryByText(/Unused recipe/)).toBeNull();
    expect(screen.getByRole("button", { name: /Mining|Mine Copper/ })).toBeEnabled();
  });

  describe.each([{ Table: PlanTable }, { Table: SupplyTreeTable }])("$Table.name net GP", ({ Table }) => {
    it.each([
      { legacy: false, goalNet: "+39,500", treatNet: "+1,697,625" },
      { legacy: true, goalNet: "+1,739,500", treatNet: "-2,375" },
    ])("reconciles goal and ingredient amounts with the headline (legacy: $legacy)",
      ({ legacy, goalNet, treatNet }) => {
        const { catalog, profile, report, target } = beePlan();
        const [flower] = report.root.children;
        flower.qty_from_bank = 4;
        flower.qty_farmed = 6;
        flower.active_hours = 1;
        flower.direct_gp_cost = 200;
        flower.banked_gp_cost = 1_200;
        flower.non_self_farmed_consumable_gp_cost = 975;
        if (!legacy) {
          flower.earned_gp = 10_000;
          flower.surplus_gp = 1_690_000;
        }
        report.root.children = [flower];
        report.direct_gp = 700;
        report.byproduct_gp = 1_700_000;

        render(
          <>
            <CompanionGoal {...{ catalog, profile, report, target }} mode={report.mode}
              onMode={vi.fn()} selfSupply={false} onSupply={vi.fn()} onOptions={vi.fn()} steps={2} stale={false} />
            <Table {...{ catalog, profile, report }} chainRequest={{ profile, target, mode: report.mode }}
              previewLocked={false} reportMatchesRequest nodeOverrides={{}} keepByproducts={[]} autoEquippingPathKey={null}
              onSwapSource={vi.fn()} onSavePreferredSource={vi.fn()} onToggleBankFirst={vi.fn()}
              onChangeConsumableMode={vi.fn()} onToggleKeepByproduct={vi.fn()} onAutoEquipNode={vi.fn()}
              onInspectNodeStats={vi.fn()} onOpenCombatLab={vi.fn()} />
          </>,
        );
        const goal = within(screen.getByText("Output value +40,000").closest("tr")!);
        const treat = within(screen.getByText("Optional treat").closest("tr")!);
        expect(screen.getByText("1,737,125 GP total")).toBeInTheDocument();
        expect(goal.getByText(goalNet)).toBeVisible();
        expect(treat.getByText(treatNet)).toBeVisible();
        expect(treat.getByText("Direct cost -200")).toBeVisible();
        expect(treat.getByText("Bank cost -1,200")).toBeVisible();
        expect(treat.getByText("Consumable cost -975")).toBeVisible();
        expect(treat.queryByText(/Output value/)).toBeNull();
        if (legacy) {
          expect(goal.getByText("Plan drops and earned GP +1,700,000")).toBeVisible();
          expect(screen.getAllByText(/Plan drops and earned GP/)).toHaveLength(1);
        } else {
          expect(goal.queryByText(/Earned GP|Surplus sales/)).toBeNull();
          expect(treat.getByText("Earned GP +10,000")).toBeVisible();
          expect(treat.getByText("Surplus sales +1,690,000")).toBeVisible();
        }
      });
  });

  it("keeps uncertain and failed routes, including work deeper in an idle branch", () => {
    const flower = beePlan().report.root.children[0];
    const seed = flower.children[0];
    expect(visibleSupplyChildren({ ...flower, qty_from_bank: 0 })).toEqual([seed]);
    for (const change of [{ qty_demanded: 1 }, { active_hours: 1 }, { cycle_detected: true }, { earned_gp: 1 }, { surplus_gp: 1 }]) {
      Object.assign(seed.children[0], change);
      expect(visibleSupplyChildren(flower)).toEqual([seed]);
      Object.assign(seed.children[0], { qty_demanded: 0, active_hours: 0, cycle_detected: false, earned_gp: 0, surplus_gp: 0 });
    }
  });

  it("AUD-UI-10 & NEW-UI-03: PlanComparison & CompanionGoal compute exact zero-hour GP/XP and SourceDropdown avoids 0 GP total & cancels on close", async () => {
    const user = userEvent.setup();
    const { catalog, profile, report, target } = beePlan();
    const baseReport: ChainSimulationReport = {
      ...report,
      mode: { TargetQuantity: 10 },
      denominator_hours: 0,
      true_net_gp_per_hr: 0,
      output_gp: 1000,
      byproduct_gp: 0,
      direct_gp: 200,
      banked_gp: 0,
      gp_non_self_farmed_consumables: 0,
      target_skill_id: "MelvorBase:Combat",
      effective_target_xp_per_hr: 0,
      xp_by_skill: {
        "MelvorBase:Attack": 300,
        "MelvorBase:Strength": 200,
        "MelvorBase:Smithing": 999,
      },
    };
    const nextReport: ChainSimulationReport = {
      ...baseReport,
      direct_gp: 50,
    };
    const combatCatalog: CatalogIndexDto = {
      ...catalog,
      skills: [
        ...catalog.skills,
        {
          id: "MelvorBase:Attack",
          display_name: "Attack",
          icon_url: "",
          category: "Combat",
          is_combat: true,
          requirements: [],
        },
        {
          id: "MelvorBase:Strength",
          display_name: "Strength",
          icon_url: "",
          category: "Combat",
          is_combat: true,
          requirements: [],
        },
      ],
    };

    render(
      <>
        <PlanComparison
          baseline={{ label: "Base", report: baseReport }}
          report={nextReport}
          onRestore={vi.fn()}
          onClear={vi.fn()}
        />
        <CompanionGoal
          catalog={combatCatalog}
          profile={profile}
          target={target}
          report={baseReport}
          mode={baseReport.mode}
          onMode={vi.fn()}
          selfSupply={false}
          onSupply={vi.fn()}
          onOptions={vi.fn()}
          steps={1}
          stale={false}
        />
      </>,
    );

    // Exact GP delta: (1000 - 50) - (1000 - 200) = +150 GP total even when denominator_hours === 0
    expect(screen.getByText(/\+150 GP total/i)).toBeInTheDocument();
    // Aggregate Combat XP earned: Attack (300) + Strength (200) = 500 XP earned (excludes Smithing 999)
    expect(screen.getByText(/500 XP earned/i)).toBeInTheDocument();

    // SourceDropdown: instant alternative (denominator_hours = 0) shows "Instant" rather than "0 GP total",
    // and closing while loading invokes cancel_sim("alternatives")
    let resolveAlts!: (alts: AlternativePreview[]) => void;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "preview_alternatives") {
        return new Promise<AlternativePreview[]>((resolve) => {
          resolveAlts = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const node = report.root.children[0];
    const req: ChainRequest = { profile, target, mode: "SteadyState" };
    render(
      <SourceDropdown
        compactLabel="Shop"
        node={node}
        chainRequest={req}
        catalog={catalog}
        previewLocked={false}
        onSelectSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
      />,
    );

    const trigger = screen.getByRole("button", { name: /Shop/i });
    await user.click(trigger);
    await waitFor(() => expect(resolveAlts).toBeDefined());
    // Close while in-flight -> cancels alternatives
    await user.click(trigger);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "alternatives" });

    // Reopen and resolve with zero-hour instant alternatives (with and without net_gp_total)
    await user.click(trigger);
    await act(async () => {
      resolveAlts([
        {
          source_id: "shop:buy",
          source_kind: { ShopPurchase: { purchase_id: "p1" } },
          label: "Buy From Shop",
          requirement_status: "Unlocked",
          is_current_selection: true,
          cycle_detected: false,
          active_hours: 0,
          passive_wall_hours: 0,
          denominator_hours: 0,
          effective_target_xp_per_hr: 0,
          total_combined_xp_per_hr: 0,
          true_net_gp_per_hr: 0,
          net_gp_total: -500,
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
        {
          source_id: "shop:free",
          source_kind: { ShopPurchase: { purchase_id: "p2" } },
          label: "Claim Instant",
          requirement_status: "Unlocked",
          is_current_selection: false,
          cycle_detected: false,
          active_hours: 0,
          passive_wall_hours: 0,
          denominator_hours: 0,
          effective_target_xp_per_hr: 0,
          total_combined_xp_per_hr: 0,
          true_net_gp_per_hr: 0,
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
    });
    expect(await screen.findByText("-500.0 GP total · Instant")).toBeInTheDocument();
    expect(screen.getByText("Instant")).toBeInTheDocument();
    expect(screen.queryByText(/(?<![\d.])0 GP total/i)).not.toBeInTheDocument();
  });

  it("AUD-UI-08: SupplyTreeTable byproduct kept state matches profile.keep_items and nodeOverrides precedence", async () => {
    const user = userEvent.setup();
    const { catalog, profile, report, target } = beePlan();
    report.root.byproducts_produced = { "MelvorBase:SideGem": 5 };
    const profileWithKeep: PlayerProfile = {
      ...profile,
      keep_items: ["MelvorBase:SideGem"],
    };
    const onToggleKeepByproduct = vi.fn();
    const { rerender } = render(
      <SupplyTreeTable
        report={report}
        chainRequest={{ profile: profileWithKeep, target, mode: "SteadyState" }}
        catalog={catalog}
        profile={profileWithKeep}
        previewLocked={false}
        nodeOverrides={{}}
        keepByproducts={[]}
        autoEquippingPathKey={null}
        onSwapSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
        onToggleBankFirst={vi.fn()}
        onChangeConsumableMode={vi.fn()}
        onToggleKeepByproduct={onToggleKeepByproduct}
        onAutoEquipNode={vi.fn()}
        onInspectNodeStats={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );

    const btn = screen.getByRole("button", { name: /Byproducts: Keep \(1\)/i });
    expect(btn).toHaveAttribute("aria-pressed", "true");
    await user.click(btn);
    expect(onToggleKeepByproduct).toHaveBeenCalledWith(report.root, ["MelvorBase:SideGem"], false);

    // Explicit nodeOverrides[bid].keep_byproduct = false overrides profile.keep_items
    rerender(
      <SupplyTreeTable
        report={report}
        chainRequest={{ profile: profileWithKeep, target, mode: "SteadyState" }}
        catalog={catalog}
        profile={profileWithKeep}
        previewLocked={false}
        nodeOverrides={{ "MelvorBase:SideGem": { keep_byproduct: false } }}
        keepByproducts={[]}
        autoEquippingPathKey={null}
        onSwapSource={vi.fn()}
        onSavePreferredSource={vi.fn()}
        onToggleBankFirst={vi.fn()}
        onChangeConsumableMode={vi.fn()}
        onToggleKeepByproduct={onToggleKeepByproduct}
        onAutoEquipNode={vi.fn()}
        onInspectNodeStats={vi.fn()}
        onOpenCombatLab={vi.fn()}
      />,
    );
    const rootRow = screen.getByRole("row", { name: /Bronze Bar/i });
    expect(within(rootRow).getByRole("button", { name: /Byproducts: Sell \(1\)/i })).toHaveAttribute("aria-pressed", "false");
  });

  it("AUD-UI-11 & GearBuffsWidget: SkillMethodsWidget merges combat area requirements and GearBuffsWidget hides disabled consumables", () => {
    const { catalog, profile } = beePlan();
    const combatCatalog: CatalogIndexDto = {
      ...catalog,
      items: [
        ...catalog.items,
        {
          ...catalog.items[0],
          id: "MelvorBase:Shark",
          display_name: "Shark",
          is_food: true,
        },
        {
          ...catalog.items[0],
          id: "MelvorBase:MiningPotion",
          display_name: "Mining Potion",
          is_consumable: true,
        },
      ],
      combat_areas: [
        {
          id: "MelvorBase:LockedArea",
          display_name: "Locked Area",
          category: "CombatAreas",
          icon_url: null,
          difficulty: null,
          darkness: 0,
          enemies: ["MelvorBase:AreaBoss"],
          unlock_requirements: [
            { is_or: false, kind: { Level: { skill_id: "MelvorBase:Slayer", level: 90 } } },
          ],
        },
        {
          id: "MelvorBase:OpenArea",
          display_name: "Open Area",
          category: "CombatAreas",
          icon_url: null,
          difficulty: null,
          darkness: 0,
          enemies: ["MelvorBase:DualEnemy"],
          unlock_requirements: [],
        },
      ],
      enemies: [
        {
          id: "MelvorBase:AreaBoss",
          display_name: "Area Locked Boss",
          icon_url: null,
          levels: { "MelvorBase:Attack": 10 },
          damage_type: null,
          element: null,
          area_ids: ["MelvorBase:LockedArea"],
          requirements: [],
          drop_item_ids: [],
        },
        {
          id: "MelvorBase:DualEnemy",
          display_name: "Dual Area Goblin",
          icon_url: null,
          levels: { "MelvorBase:Attack": 5 },
          damage_type: null,
          element: null,
          area_ids: ["MelvorBase:LockedArea", "MelvorBase:OpenArea"],
          requirements: [],
          drop_item_ids: [],
        },
      ],
    };

    const onSelectTarget = vi.fn();
    render(
      <SkillMethodsWidget
        catalog={combatCatalog}
        profile={profile}
        activeSkillId="MelvorBase:Combat"
        previewLocked={false}
        selectedTarget={null}
        mode="SteadyState"
        onChangeMode={vi.fn()}
        objective="TrueNetGpPerHr"
        report={null}
        onSelectTarget={onSelectTarget}
        onOpenRankingsForSkill={vi.fn()}
      />,
    );

    expect(screen.queryByText("Area Locked Boss")).not.toBeInTheDocument();
    expect(screen.getByText("Dual Area Goblin")).toBeInTheDocument();

    // GearBuffsWidget must only render food/potion when enabled === true
    const gearProfile: PlayerProfile = {
      ...profile,
      skill_loadouts: {
        ...profile.skill_loadouts,
        "MelvorBase:Combat": {
          ...createEmptySkillLoadout(),
          food: { item_id: "MelvorBase:Shark", depletion_mode: "Deplete", enabled: false },
          potion: { item_id: "MelvorBase:MiningPotion", depletion_mode: "Deplete", enabled: true },
        },
      },
    };
    render(
      <GearBuffsWidget
        catalog={combatCatalog}
        profile={gearProfile}
        activeSkillId="MelvorBase:Combat"
        report={null}
        autoEquippingPathKey={null}
        onAutoEquipNode={vi.fn()}
        onInspectNodeStats={vi.fn()}
      />,
    );
    expect(screen.queryByText("Shark")).not.toBeInTheDocument();
    expect(screen.getByText("Mining Potion")).toBeInTheDocument();
  });
});
