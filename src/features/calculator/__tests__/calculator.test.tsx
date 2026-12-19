import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../../App";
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
  SourceSelectionReason,
  SyncStatusDto,
} from "../../../lib/types";
import { createDefaultProfile, createEmptySkillLoadout } from "../../../lib/types";
import { AfkTimelineTab } from "../AfkTimelineTab";
import { CalculatorView } from "../CalculatorView";
import { HistogramDrawer } from "../HistogramDrawer";
import { SkillMethodsWidget } from "../SkillMethodsWidget";
import { sourceKindToAutoEquipTarget } from "../SupplyTreeTable";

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
    expect(screen.getByText("Smelt Dragon Bar")).toBeInTheDocument();
    expect(screen.getByText(/Smithing Lv 95/i)).toBeInTheDocument();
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
        report: buildMockReport({
          copperIsCombat: true,
          copperSourceId: "combat:MelvorBase:CopperGolem",
          copperSourceLabel: "Kill Copper Golem",
          deathProbability: 0.08,
          cycleDetected: true,
        }),
      });
    });

    // Cycle Detected & Shared Stock badges + Survival strip + Lethal warning
    const copperRow = await screen.findByTestId(
      "tree-row-MelvorBase:BronzeBar/MelvorBase:CopperOre",
    );
    expect(within(copperRow).getByText(/Cycle Detected/i)).toBeInTheDocument();
    expect(within(copperRow).getByText(/Shared Stock/i)).toBeInTheDocument();
    expect(screen.getByText(/Lethal One-Shot Risk/i)).toBeInTheDocument();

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

    // Navigate to Calculator tab and pick a quick-start target to start Job 1
    await user.click(await screen.findByRole("tab", { name: /^Calculator$/i }));
    await user.click(await screen.findByRole("button", { name: /Smelt Bronze Bar/i }));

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

    // 2. Switching to TargetLevel switches progressionMode automatically to Dynamic
    await user.click(screen.getByRole("button", { name: /Target Level/i }));
    await waitFor(() => {
      expect(
        seenRequests.some(
          (r) =>
            typeof r.mode === "object" &&
            "TargetLevel" in r.mode &&
            r.progression_mode === "Dynamic",
        ),
      ).toBe(true);
    });

    // 3. Manually toggling progressionMode to FrozenSnapshot is preserved when switching modes
    await user.click(screen.getByRole("button", { name: /Frozen Snapshot/i }));
    await user.click(screen.getByRole("button", { name: /Target Time/i }));
    await waitFor(() => {
      const last = seenRequests[seenRequests.length - 1];
      expect(typeof last.mode === "object" && "TargetDuration" in last.mode).toBe(true);
      expect(last.progression_mode).toBe("FrozenSnapshot");
    });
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

  it("shows Next Mastery Tier inside the per-skill view, locks to the active skill, and opens any step directly in Calculator", async () => {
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

    render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        activeSkillId="MelvorBase:Mining"
        selectedTarget={null}
        onSelectTarget={onSelectTarget}
        mode="SteadyState"
        onChangeMode={vi.fn()}
        objective="TrueNetGpPerHr"
        report={null}
      />,
    );

    await user.click(screen.getByRole("tab", { name: /Next Mastery Tier/i }));
    expect(await screen.findByText(/Fastest Path to Skilled Miner/i)).toBeInTheDocument();
    expect(screen.getByTestId("mastery-rush-bundle-1")).toHaveTextContent(
      /Same spot · 2 simultaneous tasks/i,
    );
    expect(screen.getAllByText("Mine 250 Clay").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("Obtain 1 Clay Shard")).toBeInTheDocument();
    expect(screen.getByText(/\+10% Ore Doubling/i)).toBeInTheDocument();
    expect(seenMasterySkillIds).toContain("MelvorBase:Mining");
    // Redundant skill dropdown must be hidden when locked inside the per-skill view
    expect(screen.queryByLabelText(/Mastery rush skill/i)).not.toBeInTheDocument();

    const openButtons = screen.getAllByRole("button", { name: /^Open$/i });
    await user.click(openButtons[0]);
    expect(onSelectTarget).toHaveBeenCalledWith({
      SkillAction: { Mining: { recipe_id: "MelvorBase:Clay" } },
    });
  });
});
