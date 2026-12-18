import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../../App";
import { AfkScheduleModal } from "../../../components/AfkScheduleModal";
import { GameIcon } from "../../../components/GameIcon";
import { GlobalHeader } from "../../../components/GlobalHeader";
import { normalizeGameIconUrl } from "../../../lib/format";
import type {
  AfkSchedule,
  AutoEquipResult,
  CatalogIndexDto,
  DiscoveredSave,
  PlayerProfile,
  SaveImportDto,
  SyncStatusDto,
} from "../../../lib/types";
import { createDefaultProfile } from "../../../lib/types";
import { LoadoutBuilder } from "../LoadoutBuilder";
import { OwnedItemsPanel } from "../OwnedItemsPanel";
import { ProfileView } from "../ProfileView";
import { SaveImportModal } from "../SaveImportModal";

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

/**
 * Realistic live-like Melvor Idle 2 catalog:
 * - 8 individual combat skills (`is_combat: true`) and NO synthetic `"MelvorBase:Combat"` in `skills`
 * - Currency `"MelvorBase:GP"` (not `"MelvorBase:GoldPieces"`)
 * - Realistic `PrayerSlot` (`CombatSlot1`/`CombatSlot2` with `fits_type: "MelvorBase:CombatPrayer"`)
 *   paired with `Prayer` (`fits_in_slot: "MelvorBase:CombatPrayer"`)
 * - Realistic 2H weapon (`equipment_slot_type: "MelvorBase:Weapon"`, `occupies_slots: ["MelvorBase:Offhand"]`)
 * - Realistic Combat toolbelt slot (`skill_id: "MelvorBase:Combat"`)
 */
function buildMockCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 123456,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "abc123def456",
      pck_entry_count: 1842,
    },
    skills: [
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
        icon_url: "mi2icon://localhost/attack.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Strength",
        display_name: "Strength",
        icon_url: "mi2icon://localhost/strength.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Defence",
        display_name: "Defence",
        icon_url: "mi2icon://localhost/defence.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Hitpoints",
        display_name: "Hitpoints",
        icon_url: "mi2icon://localhost/hitpoints.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Ranged",
        display_name: "Ranged",
        icon_url: "mi2icon://localhost/ranged.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Magic",
        display_name: "Magic",
        icon_url: "mi2icon://localhost/magic.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Prayer",
        display_name: "Prayer",
        icon_url: "mi2icon://localhost/prayer.webp",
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
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        icon_url: "mi2icon://localhost/wc.webp",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Hunting",
        display_name: "Hunting",
        icon_url: "mi2icon://localhost/hunt.webp",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Agility",
        display_name: "Agility",
        icon_url: "mi2icon://localhost/agil.webp",
        category: "Support",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Astrology",
        display_name: "Astrology",
        icon_url: "mi2icon://localhost/astro.webp",
        category: "Support",
        is_combat: false,
        requirements: [],
      },
    ],
    currencies: [
      {
        id: "MelvorBase:GP",
        display_name: "Gold Pieces",
        display_name_short: "GP",
        icon_url: "mi2icon://localhost/gp.webp",
        display_priority: 1,
      },
      {
        id: "MelvorBase:SlayerCoins",
        display_name: "Slayer Coins",
        display_name_short: "SC",
        icon_url: "mi2icon://localhost/sc.webp",
        display_priority: 2,
      },
    ],
    items: [
      {
        id: "MelvorBase:BronzeAxe",
        display_name: "Bronze Axe",
        description: "Basic woodcutting axe",
        icon_url: "mi2icon://localhost/bronze_axe.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 25 },
        bank_tags: ["MelvorBase:Toolbelt"],
        is_consumable: false,
        is_equipment: false,
        is_toolbelt: true,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: null,
        occupies_slots: [],
        toolbelt_slot: "MelvorBase:WoodcuttingAxe",
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [],
        toolbelt_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Woodcutting", level: 1 } } },
        ],
      },
      {
        id: "MelvorBase:DragonAxe",
        display_name: "Dragon Axe",
        description: "High-tier woodcutting axe",
        icon_url: "mi2icon://localhost/dragon_axe.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 5000 },
        bank_tags: ["MelvorBase:Toolbelt"],
        is_consumable: false,
        is_equipment: false,
        is_toolbelt: true,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: null,
        occupies_slots: [],
        toolbelt_slot: "MelvorBase:WoodcuttingAxe",
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [],
        toolbelt_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Woodcutting", level: 60 } } },
        ],
      },
      {
        id: "MelvorBase:IronHelmet",
        display_name: "Iron Helmet",
        description: "Sturdy iron helm",
        icon_url: "mi2icon://localhost/iron_helm.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 120 },
        bank_tags: ["MelvorBase:Equipment"],
        is_consumable: false,
        is_equipment: true,
        is_toolbelt: false,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: "MelvorBase:Helmet",
        occupies_slots: [],
        toolbelt_slot: null,
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Defence", level: 1 } } },
        ],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:DragonHelmet",
        display_name: "Dragon Helmet",
        description: "Endgame dragon helm",
        icon_url: "mi2icon://localhost/dragon_helm.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 8000 },
        bank_tags: ["MelvorBase:Equipment"],
        is_consumable: false,
        is_equipment: true,
        is_toolbelt: false,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: "MelvorBase:Helmet",
        occupies_slots: [],
        toolbelt_slot: null,
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Defence", level: 70 } } },
        ],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:Bronze2HSword",
        display_name: "Bronze 2H Sword",
        description: "Two-handed bronze greatsword",
        icon_url: "mi2icon://localhost/bronze_2h.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 180 },
        bank_tags: ["MelvorBase:Equipment"],
        is_consumable: false,
        is_equipment: true,
        is_toolbelt: false,
        is_weapon: true,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: "MelvorBase:Weapon",
        occupies_slots: ["MelvorBase:Offhand"],
        toolbelt_slot: null,
        weapon_type: "MelvorBase:TwoHandedSword",
        damage_type: "MelvorBase:Melee",
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Attack", level: 1 } } },
        ],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:IronShield",
        display_name: "Iron Shield",
        description: "Solid offhand shield",
        icon_url: "mi2icon://localhost/iron_shield.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 150 },
        bank_tags: ["MelvorBase:Equipment"],
        is_consumable: false,
        is_equipment: true,
        is_toolbelt: false,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: "MelvorBase:Offhand",
        occupies_slots: [],
        toolbelt_slot: null,
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Defence", level: 1 } } },
        ],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:CombatPotionI",
        display_name: "Combat Potion I",
        description: "+5% melee accuracy",
        icon_url: "mi2icon://localhost/combat_pot_1.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 35 },
        bank_tags: ["MelvorBase:Potion"],
        is_consumable: true,
        is_equipment: false,
        is_toolbelt: true,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: null,
        occupies_slots: [],
        toolbelt_slot: "MelvorBase:CombatPotion",
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: true,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:WoodcuttingPotionII",
        display_name: "Woodcutting Potion II",
        description: "Faster tree chopping",
        icon_url: "mi2icon://localhost/wc_pot_2.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 40 },
        bank_tags: ["MelvorBase:Potion"],
        is_consumable: true,
        is_equipment: false,
        is_toolbelt: true,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: null,
        occupies_slots: [],
        toolbelt_slot: "MelvorBase:WoodcuttingPotion",
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: true,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:CookedShrimp",
        display_name: "Cooked Shrimp",
        description: "Heals 30 HP",
        icon_url: null,
        sells_for: { currency_id: "MelvorBase:GP", quantity: 10 },
        bank_tags: ["MelvorBase:Food"],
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
        id: "MelvorBase:OakLogs",
        display_name: "Oak Logs",
        description: "Sturdy logs",
        icon_url: "mi2icon://localhost/oak_logs.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 15 },
        bank_tags: ["MelvorBase:Woodcutting"],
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
    equipment_slots: [
      {
        id: "MelvorBase:Helmet",
        display_name: "Helmet",
        fits_type: "MelvorBase:Helmet",
        unlock_requirements: [],
      },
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
    equipment_set_bonuses: [
      {
        id: "MelvorBase:IronSet",
        display_name: "Iron Armour Set",
        items: ["MelvorBase:IronHelmet"],
        tier_counts: [1],
      },
    ],
    toolbelt_slots: [
      {
        id: "MelvorBase:CombatPotion",
        display_name: "Combat Potion",
        skill_id: "MelvorBase:Combat",
        fits_type: "MelvorBase:CombatPotion",
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:WoodcuttingAxe",
        display_name: "Woodcutting Axe",
        skill_id: "MelvorBase:Woodcutting",
        fits_type: "MelvorBase:WoodcuttingAxe",
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:WoodcuttingPotion",
        display_name: "Woodcutting Potion",
        skill_id: "MelvorBase:Woodcutting",
        fits_type: "MelvorBase:WoodcuttingPotion",
        unlock_requirements: [],
      },
    ],
    recipes: [
      {
        id: "MelvorBase:NormalTree",
        skill_id: "MelvorBase:Woodcutting",
        kind: "woodcutting",
        display_name: "Normal Tree",
        icon_url: "mi2icon://localhost/normal_tree.webp",
        category: null,
        target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:NormalTree" } } },
        product_item_ids: ["MelvorBase:OakLogs"],
        ingredient_item_ids: [],
        base_experience: 10,
        base_interval: 3.0,
        requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Woodcutting", level: 1 } } },
        ],
      },
      {
        id: "MelvorBase:MagicTree",
        skill_id: "MelvorBase:Woodcutting",
        kind: "woodcutting",
        display_name: "Magic Tree",
        icon_url: "mi2icon://localhost/magic_tree.webp",
        category: null,
        target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:MagicTree" } } },
        product_item_ids: ["MelvorBase:OakLogs"],
        ingredient_item_ids: [],
        base_experience: 100,
        base_interval: 8.0,
        requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Woodcutting", level: 75 } } },
        ],
      },
    ],
    enemies: [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon_url: "mi2icon://localhost/goblin.webp",
        levels: { "MelvorBase:Attack": 5, "MelvorBase:Defence": 5 },
        damage_type: "Melee",
        element: "Normal",
        area_ids: ["MelvorBase:GoblinVillage"],
        drop_item_ids: ["MelvorBase:BronzeAxe"],
        requirements: [],
      },
      {
        id: "MelvorBase:Cow",
        display_name: "Cow",
        icon_url: "mi2icon://localhost/cow.webp",
        levels: { "MelvorBase:Attack": 2, "MelvorBase:Defence": 2 },
        damage_type: "Melee",
        element: "Normal",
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
        enemies: ["MelvorBase:Goblin", "MelvorBase:Cow"],
        unlock_requirements: [],
      },
    ],
    dungeons: [],
    slayer_masters: [
      {
        id: "MelvorBase:BeginnerMaster",
        display_name: "Beginner Slayer Master",
        icon_url: null,
        areas: ["MelvorBase:GoblinVillage"],
        enemy_ids: ["MelvorBase:Goblin"],
        base_task_length: 25,
        reroll_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 100 },
        block_slot_count: 2,
        block_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 500 },
        reward_currency: "MelvorBase:SlayerCoins",
        unlock_requirements: [],
      },
    ],
    shop_categories: [
      {
        id: "MelvorBase:General",
        display_name: "General Upgrades",
        icon_url: null,
        skill_id: null,
      },
    ],
    shop_purchases: [
      {
        id: "MelvorBase:AutoEat2",
        display_name: "Auto Eat - Tier II",
        icon_url: null,
        description: "Improves Auto-Eat threshold",
        category_id: "MelvorBase:General",
        subcategory_id: "MelvorBase:GeneralSub",
        costs: { items: [], currencies: [{ currency_id: "MelvorBase:GP", quantity: 100000 }] },
        default_buy_limit: 1,
        requirements: [],
      },
    ],
    quests: [
      {
        id: "MelvorBase:MQ10",
        display_name: "First Steps",
        category: "Main",
        step_count: 3,
        requirements: [],
      },
    ],
    pets: [
      {
        id: "MelvorBase:Beavis",
        display_name: "Beavis",
        skill_id: "MelvorBase:Woodcutting",
        icon_url: "mi2icon://localhost/beavis.webp",
        description: "+5% Woodcutting XP",
      },
    ],
    mastery_guild_ranks: [
      {
        id: "MelvorBase:WoodcuttingRank1",
        skill_id: "MelvorBase:Woodcutting",
        display_name: "Novice Logger",
        point_percent_required: 10,
      },
    ],
    mastery_guild_bonuses: [
      {
        id: "MelvorBase:WoodcuttingBonus1",
        skill_id: "MelvorBase:Woodcutting",
        display_name: "Sharp Blades",
        custom_description: "+2% Woodcutting Speed",
        requirements: [],
      },
    ],
    hunting_animals: [
      {
        id: "MelvorBase:ForestRabbit",
        display_name: "Forest Rabbit",
        icon_url: "mi2icon://localhost/rabbit.webp",
        location: "MelvorBase:Forest",
        log_to_journal: true,
        preferred_bait: null,
        trap_type: "Snare",
        enable_trapless: true,
        requirements: [],
      },
    ],
    agility_techniques: [
      {
        id: "MelvorBase:Vaulting",
        display_name: "Vaulting",
        icon_url: "mi2icon://localhost/vaulting.webp",
        level_cap: 50,
        unlock_requirements: [],
      },
    ],
    agility_courses: [
      {
        id: "MelvorBase:ForestCourse",
        display_name: "Forest Course",
        icon_url: null,
        location: "Forest",
        paths: [
          {
            id: "MelvorBase:ForestPathA",
            display_name: "Upper Canopy",
            obstacles: ["MelvorBase:LogJump"],
            base_experience: 45,
            base_technique_experience: 20,
          },
        ],
        requirements: [],
      },
    ],
    agility_obstacles: [
      {
        id: "MelvorBase:LogJump",
        display_name: "Log Jump",
        icon_url: null,
        technique: "MelvorBase:Vaulting",
        difficulty: 5,
        damage: 10,
        is_trap: false,
        has_shortcut: true,
      },
    ],
    astrology_constellations: [
      {
        id: "MelvorBase:Deedree",
        display_name: "Deedree",
        icon_url: "mi2icon://localhost/deedree.webp",
        minor_nodes: ["MelvorBase:DeedreeMinor1"],
        major_nodes: ["MelvorBase:DeedreeMajor1"],
        minor_node_unlock_knowledge: [10],
        requirements: [],
      },
    ],
    astrology_nodes: [
      {
        id: "MelvorBase:DeedreeMinor1",
        display_name: "Woodcutting Speed Star",
        node_type: "Minor",
        description: "-2% Woodcutting Interval",
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:DeedreeMajor1",
        display_name: "Ancient Canopy",
        node_type: "Major",
        description: "+5% Woodcutting Doubling",
        unlock_requirements: [],
      },
    ],
    thieving_distractions: [],
    thieving_heist_bonuses: [],
    farming_categories: [
      {
        id: "MelvorBase:Allotment",
        display_name: "Allotment",
        icon_url: null,
        can_water: true,
        can_compost: true,
      },
    ],
    farming_plots: [
      {
        id: "MelvorBase:AllotmentPlot1",
        display_name: "Allotment Plot 1",
        category: "MelvorBase:Allotment",
        costs: { items: [], currencies: [] },
        requirements: [],
      },
    ],
    ranching_lands: [
      {
        id: "MelvorBase:MeadowLand1",
        display_name: "Green Meadow",
        icon_url: null,
        costs: { items: [], currencies: [] },
        requirements: [],
      },
    ],
    ranching_enclosures: [
      {
        id: "MelvorBase:WoodenPen",
        display_name: "Wooden Pen",
        icon_url: null,
        animals: ["MelvorBase:Chicken"],
        animal_limit: 4,
        costs: { items: [], currencies: [] },
        upgrades_to: null,
        requirements: [],
      },
    ],
    ranching_enclosure_upgrades: [],
    ranching_animals: [
      {
        id: "MelvorBase:Chicken",
        display_name: "Chicken",
        icon_url: null,
        base_variant: null,
        variants: [],
        products: [],
        requirements: [],
      },
    ],
    ranching_animal_variants: [],
    day_segments: [
      { id: "MelvorBase:Day", display_name: "Day", icon_url: null, start_time: 6 },
      { id: "MelvorBase:Night", display_name: "Night", icon_url: null, start_time: 20 },
    ],
    weather_types: [
      { id: "MelvorBase:Clear", display_name: "Clear", weight: 0.7 },
      { id: "MelvorBase:Rain", display_name: "Rain", weight: 0.3 },
    ],
    prayers: [
      {
        id: "MelvorBase:ThickSkin",
        display_name: "Thick Skin",
        icon_url: "mi2icon://localhost/thick_skin.webp",
        fits_in_slot: "MelvorBase:CombatPrayer",
        cost: { currency_id: "MelvorBase:PrayerPoints", quantity: 1 },
        unlock_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Prayer", level: 1 } } },
        ],
      },
      {
        id: "MelvorBase:Piety",
        display_name: "Piety",
        icon_url: "mi2icon://localhost/piety.webp",
        fits_in_slot: "MelvorBase:CombatPrayer",
        cost: { currency_id: "MelvorBase:PrayerPoints", quantity: 4 },
        unlock_requirements: [
          { is_or: false, kind: { Level: { skill_id: "MelvorBase:Prayer", level: 70 } } },
        ],
      },
    ],
    prayer_slots: [
      {
        id: "MelvorBase:CombatSlot1",
        fits_type: "MelvorBase:CombatPrayer",
        unlock_requirements: [],
      },
      {
        id: "MelvorBase:CombatSlot2",
        fits_type: "MelvorBase:CombatPrayer",
        unlock_requirements: [],
      },
    ],
    magic_spells: [],
    imbuements: [],
    attack_stances: [
      {
        id: "MelvorBase:Slash",
        display_name: "Slash",
        icon_url: null,
        combat_style: "Melee",
      },
      {
        id: "MelvorBase:Stab",
        display_name: "Stab",
        icon_url: null,
        combat_style: "Melee",
      },
    ],
    weapon_types: [
      {
        id: "MelvorBase:TwoHandedSword",
        display_name: "Two-Handed Sword",
        stances: ["MelvorBase:Slash"],
      },
    ],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 800,
      live_items: 750,
      stripped_items: [],
      reachability_iterations: 4,
      raw_bonfires: 10,
      live_bonfires: 0,
      raw_shop_purchases: 60,
      live_shop_purchases: 59,
      raw_enemies: 100,
      live_enemies: 95,
      raw_combat_areas: 20,
      live_combat_areas: 20,
      raw_dungeons: 10,
      live_dungeons: 10,
      raw_quests: 15,
      live_quests: 15,
      raw_pets: 25,
      live_pets: 25,
      raw_imbuements: 8,
      live_imbuements: 8,
      raw_artisan_recipes: 200,
      live_artisan_recipes: 195,
      raw_equipment_slots: 13,
      live_equipment_slots: 12,
      raw_prayer_slots: 4,
      live_prayer_slots: 3,
      raw_farming_categories: 6,
      live_farming_categories: 5,
    },
  };
}

function buildTestProfile(catalog: CatalogIndexDto): PlayerProfile {
  const profile = createDefaultProfile("main", "Hero", catalog);
  profile.skills["MelvorBase:Woodcutting"] = { level: 35, xp: 22406 };
  profile.skills["MelvorBase:Attack"] = { level: 25, xp: 7842 };
  profile.skills["MelvorBase:Defence"] = { level: 25, xp: 7842 };
  profile.skills["MelvorBase:Prayer"] = { level: 10, xp: 1154 };
  profile.owned_pool.owned_items = [
    "MelvorBase:BronzeAxe",
    "MelvorBase:IronHelmet",
    "MelvorBase:DragonHelmet",
    "MelvorBase:Bronze2HSword",
    "MelvorBase:IronShield",
    "MelvorBase:CombatPotionI",
  ];
  profile.owned_pool.consumable_quantities = {
    "MelvorBase:WoodcuttingPotionII": 50,
    "MelvorBase:CookedShrimp": 50,
  };
  profile.owned_pool.bank_quantities = {
    "MelvorBase:OakLogs": 120,
    "MelvorBase:CookedShrimp": 200,
  };
  profile.owned_pool.currencies = {
    "MelvorBase:GP": 125000,
    "MelvorBase:SlayerCoins": 4500,
  };
  return profile;
}

function buildSyncStatus(catalog: CatalogIndexDto): SyncStatusDto {
  return {
    synced: true,
    patch_updated: false,
    install: null,
    fingerprint: catalog.fingerprint,
    cache_dir: "/tmp/cache",
    icons_cached: 500,
    item_count: catalog.items.length,
    skill_count: catalog.skills.length,
    enemy_count: catalog.enemies.length,
    dungeon_count: catalog.dungeons.length,
    unmodeled_schema_warnings: [],
    tier1_stats: catalog.tier1_stats,
    synced_at_epoch_ms: Date.now(),
    message: "Synced Melvor Idle 2 data cleanly",
  };
}

describe("Task 10: Profile, Loadout, AFK Schedule, GameIcon & SaveImport UI", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockDialogOpen.mockReset();
    mockListen.mockResolvedValue(() => {});
  });

  it("renders skill levels, MelvorBase:GP header currency, Hunting Journal & Agility Technique inputs, Owned-Item checkboxes + consumable quantities, and persists via save_profile IPC", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const initialProfile = buildTestProfile(catalog);

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "save_profile") {
        const saved = args.profile as PlayerProfile;
        return {
          id: saved.id,
          name: saved.name,
          schema_version: saved.schema_version,
          total_level: 100,
          is_demo: saved.is_demo,
          updated_at_epoch_ms: Date.now(),
        };
      }
      throw new Error(`Unexpected IPC call: ${cmd}`);
    });

    function Harness() {
      const [profile, setProfile] = useState<PlayerProfile>(initialProfile);
      const [dirty, setDirty] = useState(false);
      return (
        <StrictMode>
          <ProfileView
            catalog={catalog}
            profile={profile}
            isDirty={dirty}
            saving={false}
            previewLocked={false}
            syncStatus={buildSyncStatus(catalog)}
            onChangeProfile={(next) => {
              setProfile(next);
              setDirty(true);
            }}
            onSaveProfile={async (toSave) => {
              await mockInvoke("save_profile", { profile: toSave });
              setDirty(false);
            }}
            onOpenSaveImport={() => {}}
            onSyncSteam={async () => {}}
          />
        </StrictMode>
      );
    }

    render(<Harness />);

    // Finding #4: Header displays real "MelvorBase:GP" balance (125.0K), not 0!
    expect(screen.getByText("125.0K")).toBeInTheDocument();

    // 1. Edit Woodcutting skill level
    const wcLevelInput = screen.getByLabelText(/Woodcutting level/i);
    expect(wcLevelInput).toHaveValue(35);
    await user.clear(wcLevelInput);
    await user.type(wcLevelInput, "65");

    // 2. Navigate to Hunting Journal section & edit Forest Rabbit journal level
    await user.click(screen.getByRole("button", { name: /Hunting Journal/i }));
    const rabbitLevel = screen.getByLabelText(/Forest Rabbit journal level/i);
    await user.clear(rabbitLevel);
    await user.type(rabbitLevel, "14");

    // 3. Navigate to Agility Techniques & edit Vaulting level
    await user.click(screen.getByRole("button", { name: /Agility/i }));
    const vaultingLevel = screen.getByLabelText(/Vaulting technique level/i);
    await user.clear(vaultingLevel);
    await user.type(vaultingLevel, "22");

    // 4. Switch to Owned Items & Consumables tab
    await user.click(screen.getByRole("tab", { name: /Owned Items & Consumables/i }));
    const dragonAxeCheckbox = screen.getByRole("checkbox", { name: /Own Dragon Axe/i });
    expect(dragonAxeCheckbox).not.toBeChecked();
    await user.click(dragonAxeCheckbox);
    expect(dragonAxeCheckbox).toBeChecked();

    const potionQtyInput = screen.getByLabelText(/Woodcutting Potion II consumable quantity/i);
    expect(potionQtyInput).toHaveValue(50);
    await user.clear(potionQtyInput);
    await user.type(potionQtyInput, "425");

    // 5. Save profile and verify mocked save_profile IPC payload
    await user.click(screen.getByRole("button", { name: /Save Profile/i }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "save_profile",
        expect.objectContaining({
          profile: expect.objectContaining({
            id: "main",
            skills: expect.objectContaining({
              "MelvorBase:Woodcutting": expect.objectContaining({ level: 65 }),
            }),
            hunting_journal: expect.objectContaining({
              "MelvorBase:ForestRabbit": expect.objectContaining({ journal_level: 14 }),
            }),
            agility_techniques: expect.objectContaining({
              "MelvorBase:Vaulting": expect.objectContaining({ level: 22 }),
            }),
            owned_pool: expect.objectContaining({
              owned_items: expect.arrayContaining(["MelvorBase:DragonAxe"]),
              consumable_quantities: expect.objectContaining({
                "MelvorBase:WoodcuttingPotionII": 425,
              }),
            }),
          }),
        }),
      );
    });
  });

  it("Finding #5: clearing Consumable Qty to 0 keeps explicit 0 instead of snapping back to Bank Stock Qty", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const initialProfile = buildTestProfile(catalog);
    let latestProfile = initialProfile;

    function OwnedHarness() {
      const [profile, setProfile] = useState<PlayerProfile>(initialProfile);
      return (
        <StrictMode>
          <OwnedItemsPanel
            catalog={catalog}
            profile={profile}
            onChangeProfile={(next) => {
              latestProfile = next;
              setProfile(next);
            }}
          />
        </StrictMode>
      );
    }

    render(<OwnedHarness />);

    const shrimpConsumable = screen.getByLabelText(/Cooked Shrimp consumable quantity/i);
    const shrimpBank = screen.getByLabelText(/Cooked Shrimp bank quantity/i);
    expect(shrimpConsumable).toHaveValue(50);
    expect(shrimpBank).toHaveValue(200);

    await user.clear(shrimpConsumable);
    await user.type(shrimpConsumable, "0");
    await user.tab();

    expect(shrimpConsumable).toHaveValue(0);
    expect(shrimpBank).toHaveValue(200);
    expect(latestProfile.owned_pool.consumable_quantities["MelvorBase:CookedShrimp"]).toBe(0);
    expect(latestProfile.owned_pool.bank_quantities["MelvorBase:CookedShrimp"]).toBe(200);
  });

  it("AfkScheduleModal validates single (24h) and multi-block ([6h, 6h, 12h]) patterns and resets submitting/busy state cleanly when closed", async () => {
    const user = userEvent.setup();
    const pendingRef: { resolve: (() => void) | null } = { resolve: null };
    const appliedCalls: Array<{ schedule: AfkSchedule; cap: number | null }> = [];

    const onApply = vi.fn(async (schedule: AfkSchedule, cap: number | null) => {
      appliedCalls.push({ schedule, cap });
      await new Promise<void>((resolve) => {
        pendingRef.resolve = resolve;
      });
    });

    function ModalHarness() {
      const [open, setOpen] = useState(true);
      return (
        <StrictMode>
          <button type="button" onClick={() => setOpen(true)}>
            Reopen Schedule
          </button>
          <button type="button" onClick={() => setOpen(false)}>
            Force Close Schedule
          </button>
          <AfkScheduleModal
            open={open}
            schedule="Continuous"
            offlineCapHours={null}
            onClose={() => setOpen(false)}
            onApply={onApply}
          />
        </StrictMode>
      );
    }

    render(<ModalHarness />);

    // Validate SingleWindow rejects invalid hours (0)
    await user.click(screen.getByRole("radio", { name: /Single Window/i }));
    const singleHours = screen.getByLabelText(/Session length \(hours\)/i);
    await user.clear(singleHours);
    await user.type(singleHours, "0");
    await user.click(screen.getByRole("button", { name: /Apply Schedule/i }));
    expect(screen.getByRole("alert")).toHaveTextContent(/positive/i);
    expect(onApply).not.toHaveBeenCalled();

    // Enter valid 24h single window and submit (stays pending)
    await user.clear(singleHours);
    await user.type(singleHours, "24");
    await user.click(screen.getByRole("button", { name: /Apply Schedule/i }));
    expect(onApply).toHaveBeenCalledTimes(1);
    expect(appliedCalls[0].schedule).toEqual({
      SingleWindow: { hours: 24, offline_cap_hours: null },
    });

    // Submit button is busy while pending
    const savingBtn = screen.getByRole("button", { name: /Applying/i });
    expect(savingBtn).toBeDisabled();

    // Close modal while async apply is still in flight (<dialog> hygiene check)
    await user.click(screen.getByRole("button", { name: /Force Close Schedule/i }));

    // Reopen modal — busy/submitting state MUST be cleared immediately
    await user.click(screen.getByRole("button", { name: /Reopen Schedule/i }));
    const applyBtnAfterReopen = screen.getByRole("button", { name: /Apply Schedule/i });
    expect(applyBtnAfterReopen).toBeEnabled();

    // Now resolve the stale first promise — reopened dialog must stay open and clean
    pendingRef.resolve?.();
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Apply Schedule/i })).toBeEnabled();
    });

    // Switch to Repeating multi-block [6, 6, 12] and submit
    await user.click(screen.getByRole("radio", { name: /Multi-Block Repeating/i }));
    await user.click(screen.getByRole("button", { name: /6h · 6h · 12h/i }));
    await user.click(screen.getByRole("button", { name: /Apply Schedule/i }));

    expect(onApply).toHaveBeenCalledTimes(2);
    expect(appliedCalls[1].schedule).toEqual({ Repeating: [6, 6, 12] });
  });

  it("Findings #1, #2, #3: LoadoutBuilder normalizes Combat key on live catalog, populates realistic CombatPrayer slots, keeps 2H weapons out of Offhand, and scans equippedWeapon", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    // Pre-populate realistic .sav-imported Combat loadout under canonical "MelvorBase:Combat"
    const initialProfile = buildTestProfile(catalog);
    initialProfile.skill_loadouts["MelvorBase:Combat"] = {
      equipment: {
        "MelvorBase:Helmet": "MelvorBase:IronHelmet",
        "MelvorBase:Offhand": "MelvorBase:IronShield",
      },
      toolbelt: { "MelvorBase:CombatPotion": "MelvorBase:CombatPotionI" },
      food: null,
      potion: null,
      bait: null,
      trap: null,
      ammo: null,
      extra_consumables: {},
      attack_stance: null,
      magic_spell: null,
      magic_imbuement: null,
      prayers: { "MelvorBase:CombatSlot2": "MelvorBase:Piety" },
      rune_depletion_mode: "Deplete",
      prayer_depletion_mode: "Deplete",
      trapless_enabled: false,
    };

    const combatAutoEquipResult: AutoEquipResult = {
      goal: "BestCombatSafeAutoEat",
      skill_id: "MelvorBase:Combat",
      recommended_loadout: {
        ...initialProfile.skill_loadouts["MelvorBase:Combat"],
        equipment: {
          "MelvorBase:Helmet": "MelvorBase:IronHelmet",
          "MelvorBase:Weapon": "MelvorBase:Bronze2HSword",
        },
      },
      active_set_bonuses: ["MelvorBase:IronSet"],
      slot_diffs: [
        {
          category: "Equipment",
          slot_id: "MelvorBase:Weapon",
          previous_item_id: null,
          recommended_item_id: "MelvorBase:Bronze2HSword",
        },
      ],
      baseline_xp_per_hr: 500,
      baseline_net_gp_per_hr: 100,
      baseline_actions_per_hr: 60,
      baseline_death_probability: 0.05,
      baseline_lethal_oneshot_warning: false,
      recommended_xp_per_hr: 900,
      recommended_net_gp_per_hr: 200,
      recommended_actions_per_hr: 90,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_xp_per_hr: 400,
      delta_net_gp_per_hr: 100,
      delta_actions_per_hr: 30,
      delta_death_probability: -0.05,
      consumables_modified: false,
      candidates_evaluated: 4,
      warnings: [],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_auto_equip") return combatAutoEquipResult;
      throw new Error(`Unexpected IPC call: ${cmd}`);
    });

    let latestProfile = initialProfile;
    function CombatLoadoutHarness() {
      const [profile, setProfile] = useState<PlayerProfile>(initialProfile);
      return (
        <StrictMode>
          <LoadoutBuilder
            catalog={catalog}
            profile={profile}
            previewLocked={false}
            onChangeProfile={(next) => {
              latestProfile = next;
              setProfile(next);
            }}
          />
        </StrictMode>
      );
    }

    render(<CombatLoadoutHarness />);

    // Finding #1: Single canonical "Combat" option replaces 8 individual combat skills
    const skillSelect = screen.getByLabelText(/Loadout skill/i);
    expect(skillSelect).toHaveValue("MelvorBase:Combat");
    expect(within(skillSelect).getByRole("option", { name: "Combat" })).toBeInTheDocument();
    expect(within(skillSelect).queryByRole("option", { name: "Attack" })).not.toBeInTheDocument();
    expect(within(skillSelect).queryByRole("option", { name: "Slayer" })).not.toBeInTheDocument();

    // Displays .sav-imported Combat loadout & Combat toolbelt slot
    expect(screen.getByLabelText(/Helmet slot/i)).toHaveValue("MelvorBase:IronHelmet");
    expect(screen.getByLabelText(/Combat Potion toolbelt slot/i)).toHaveValue(
      "MelvorBase:CombatPotionI",
    );

    // Finding #2: CombatSlot1 lists unlocked Thick Skin (and NOT locked Piety),
    // while CombatSlot2 retains already-equipped Piety even with previewLocked = false
    const prayerSlot1 = screen.getByLabelText(/Combat Slot1/i);
    expect(within(prayerSlot1).getByRole("option", { name: "Thick Skin" })).toBeInTheDocument();
    expect(within(prayerSlot1).queryByRole("option", { name: "Piety" })).not.toBeInTheDocument();
    await user.selectOptions(prayerSlot1, "MelvorBase:ThickSkin");
    expect(latestProfile.skill_loadouts["MelvorBase:Combat"]?.prayers["MelvorBase:CombatSlot1"]).toBe(
      "MelvorBase:ThickSkin",
    );

    const prayerSlot2 = screen.getByLabelText(/Combat Slot2/i);
    expect(prayerSlot2).toHaveValue("MelvorBase:Piety");
    expect(within(prayerSlot2).getByRole("option", { name: "Piety" })).toBeInTheDocument();

    // Finding #3: 2H weapon appears in Weapon slot and NEVER in Offhand slot
    const weaponSlot = screen.getByLabelText(/Weapon slot/i);
    const offhandSlot = screen.getByLabelText(/Offhand slot/i);
    expect(within(weaponSlot).getByRole("option", { name: /Bronze 2H Sword/i })).toBeInTheDocument();
    expect(
      within(offhandSlot).queryByRole("option", { name: /Bronze 2H Sword/i }),
    ).not.toBeInTheDocument();
    expect(within(offhandSlot).getByRole("option", { name: /Iron Shield/i })).toBeInTheDocument();

    // Equipping 2H Sword clears Offhand Shield and filters Attack Stances to Slash only
    await user.selectOptions(weaponSlot, "MelvorBase:Bronze2HSword");
    expect(latestProfile.skill_loadouts["MelvorBase:Combat"]?.equipment["MelvorBase:Offhand"]).toBeUndefined();
    const stanceSelect = screen.getByLabelText(/Attack Stance/i);
    expect(within(stanceSelect).getByRole("option", { name: /Slash/i })).toBeInTheDocument();
    expect(within(stanceSelect).queryByRole("option", { name: /Stab/i })).not.toBeInTheDocument();

    // Auto-Equip writes back to canonical "MelvorBase:Combat" (never "MelvorBase:Attack")
    await user.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "run_auto_equip",
        expect.objectContaining({
          req: expect.objectContaining({
            target: { Combat: { Enemy: "MelvorBase:Goblin" } },
          }),
        }),
      );
    });
    expect(latestProfile.skill_loadouts["MelvorBase:Combat"]?.equipment["MelvorBase:Weapon"]).toBe(
      "MelvorBase:Bronze2HSword",
    );
    expect(latestProfile.skill_loadouts["MelvorBase:Attack"]).toBeUndefined();
  });

  it("LoadoutBuilder calls run_auto_equip with target context and optional consumable checkbox, respects Preview Locked (What-If) filtering, and ignores stale in-flight Auto-Equip on skill/enemy switch (Finding #8)", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const initialProfile = buildTestProfile(catalog);

    const wcResult: AutoEquipResult = {
      goal: "MaxXpPerHr",
      skill_id: "MelvorBase:Woodcutting",
      recommended_loadout: {
        equipment: { "MelvorBase:Helmet": "MelvorBase:IronHelmet" },
        toolbelt: { "MelvorBase:WoodcuttingAxe": "MelvorBase:BronzeAxe" },
        food: null,
        potion: {
          item_id: "MelvorBase:WoodcuttingPotionII",
          depletion_mode: "Deplete",
          quantity_override: null,
          enabled: true,
        },
        bait: null,
        trap: null,
        ammo: null,
        extra_consumables: {},
        attack_stance: null,
        magic_spell: null,
        magic_imbuement: null,
        prayers: {},
        rune_depletion_mode: "Deplete",
        prayer_depletion_mode: "Deplete",
        trapless_enabled: false,
      },
      active_set_bonuses: ["MelvorBase:IronSet"],
      slot_diffs: [
        {
          category: "Toolbelt",
          slot_id: "MelvorBase:WoodcuttingAxe",
          previous_item_id: null,
          recommended_item_id: "MelvorBase:BronzeAxe",
        },
      ],
      baseline_xp_per_hr: 1000,
      baseline_net_gp_per_hr: 200,
      baseline_actions_per_hr: 100,
      baseline_death_probability: 0,
      baseline_lethal_oneshot_warning: false,
      recommended_xp_per_hr: 1450,
      recommended_net_gp_per_hr: 310,
      recommended_actions_per_hr: 145,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_xp_per_hr: 450,
      delta_net_gp_per_hr: 110,
      delta_actions_per_hr: 45,
      delta_death_probability: 0,
      consumables_modified: true,
      candidates_evaluated: 8,
      warnings: [],
    };

    const pendingAutoEquip: { resolve: ((val: AutoEquipResult) => void) | null } = { resolve: null };
    let deferNextCall = false;

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_auto_equip") {
        if (deferNextCall) {
          return new Promise<AutoEquipResult>((resolve) => {
            pendingAutoEquip.resolve = resolve;
          });
        }
        return wcResult;
      }
      throw new Error(`Unexpected IPC call: ${cmd}`);
    });

    let latestProfile = initialProfile;
    function LoadoutHarness({ previewLocked }: { previewLocked: boolean }) {
      const [profile, setProfile] = useState<PlayerProfile>(initialProfile);
      return (
        <StrictMode>
          <LoadoutBuilder
            catalog={catalog}
            profile={profile}
            previewLocked={previewLocked}
            onChangeProfile={(next) => {
              latestProfile = next;
              setProfile(next);
            }}
          />
        </StrictMode>
      );
    }

    const { rerender } = render(<LoadoutHarness previewLocked={false} />);

    // Select Woodcutting skill loadout
    const skillSelect = screen.getByLabelText(/Loadout skill/i);
    await user.selectOptions(skillSelect, "MelvorBase:Woodcutting");

    // With previewLocked = false (Woodcutting L35, Defence L25):
    // Magic Tree (req L75 Woodcutting) and Dragon Helmet (req L70 Defence) are hidden!
    const targetSelect = screen.getByLabelText(/Auto-equip target/i);
    expect(within(targetSelect).queryByRole("option", { name: /Magic Tree/i })).not.toBeInTheDocument();
    expect(within(targetSelect).getByRole("option", { name: /Normal Tree/i })).toBeInTheDocument();

    const helmetSelect = screen.getByLabelText(/Helmet slot/i);
    expect(within(helmetSelect).queryByRole("option", { name: /Dragon Helmet/i })).not.toBeInTheDocument();
    expect(within(helmetSelect).getByRole("option", { name: /Iron Helmet/i })).toBeInTheDocument();

    // Check opt-in consumables box and invoke Auto-Equip Best Owned
    const includeConsumables = screen.getByRole("checkbox", {
      name: /Also suggest best owned food\/potion/i,
    });
    expect(includeConsumables).not.toBeChecked();
    await user.click(includeConsumables);
    expect(includeConsumables).toBeChecked();

    await user.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "run_auto_equip",
        expect.objectContaining({
          req: expect.objectContaining({
            target: { SkillAction: { Woodcutting: { recipe_id: "MelvorBase:NormalTree" } } },
            goal: "MaxXpPerHr",
            include_consumables: true,
          }),
        }),
      );
    });

    expect(await screen.findByText(/\+450/)).toBeInTheDocument();

    // Finding #8: Start an in-flight Auto-Equip on Woodcutting, then switch to Combat before it resolves
    deferNextCall = true;
    await user.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));
    expect(screen.getByRole("button", { name: /Optimizing/i })).toBeDisabled();

    await user.selectOptions(skillSelect, "MelvorBase:Combat");
    // Busy state clears immediately on skill switch
    expect(screen.getByRole("button", { name: /Auto-Equip Best Owned/i })).toBeEnabled();

    // Resolving the stale Woodcutting response must NOT overwrite Combat loadout!
    pendingAutoEquip.resolve?.({
      ...wcResult,
      recommended_loadout: {
        ...wcResult.recommended_loadout,
        equipment: { "MelvorBase:Helmet": "MelvorBase:DragonHelmet" },
      },
    });
    await Promise.resolve();
    expect(latestProfile.skill_loadouts["MelvorBase:Combat"]?.equipment["MelvorBase:Helmet"]).toBeUndefined();

    // Also verify enemy-override switch cancels in-flight Auto-Equip cleanly
    await user.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));
    expect(screen.getByRole("button", { name: /Optimizing/i })).toBeDisabled();
    const enemyOverrideSelect = screen.getByLabelText(/Per-Enemy Combat Override/i);
    await user.selectOptions(enemyOverrideSelect, "MelvorBase:Cow");
    expect(screen.getByRole("button", { name: /Auto-Equip Best Owned/i })).toBeEnabled();
    pendingAutoEquip.resolve?.({
      ...wcResult,
      recommended_loadout: {
        ...wcResult.recommended_loadout,
        equipment: { "MelvorBase:Helmet": "MelvorBase:DragonHelmet" },
      },
    });
    await Promise.resolve();
    expect(latestProfile.slayer_preferences.enemy_loadouts["MelvorBase:Cow"]).toBeUndefined();

    // Re-render with previewLocked = true: locked targets and equipment appear tagged as Locked!
    rerender(<LoadoutHarness previewLocked={true} />);
    await user.selectOptions(screen.getByLabelText(/Loadout skill/i), "MelvorBase:Woodcutting");
    const unlockedTargetSelect = screen.getByLabelText(/Auto-equip target/i);
    expect(
      within(unlockedTargetSelect).getByRole("option", { name: /Magic Tree.*Locked/i }),
    ).toBeInTheDocument();
    const unlockedHelmetSelect = screen.getByLabelText(/Helmet slot/i);
    expect(
      within(unlockedHelmetSelect).getByRole("option", { name: /Dragon Helmet.*Locked/i }),
    ).toBeInTheDocument();
  });

  it("normalizes mi2icon:// URLs on Windows WebView2 and renders fallback badge for missing icons", () => {
    expect(
      normalizeGameIconUrl("mi2icon://localhost/deadbeef.webp", "Mozilla/5.0 (X11; Linux x86_64)"),
    ).toBe("mi2icon://localhost/deadbeef.webp");
    expect(
      normalizeGameIconUrl(
        "mi2icon://localhost/deadbeef.webp",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
      ),
    ).toBe("http://mi2icon.localhost/deadbeef.webp");
    expect(normalizeGameIconUrl("res://missing_artwork.png")).toBeNull();
    expect(normalizeGameIconUrl(null)).toBeNull();

    render(<GameIcon iconUrl={null} label="Cooked Shrimp" size={24} />);
    expect(screen.getByText("CS")).toBeInTheDocument();
  });

  it("Finding #6: SaveImportModal isolates discoverSeqRef from importSeqRef so manual import never leaves loadingSaves stuck true", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const importedProfile = buildTestProfile(catalog);
    importedProfile.id = "save_char1";
    importedProfile.name = "Imported Hero";

    const discovered: DiscoveredSave[] = [
      {
        path: "/home/user/.local/share/Games By Malcs/Melvor Idle 2/steam/12345/saves/slot1.sav",
        steam_id: "12345",
        file_name: "slot1.sav",
        is_backup: false,
        modified_epoch_ms: 1734480000000,
        header: {
          version: 34,
          uuid: "char1",
          character_name: "Imported Hero",
          gamemode: "Standard",
          timestamp_binary: 0,
          active_entity_name: "Woodcutting",
          active_action_name: "Oak Tree",
          total_level: 612,
          gp: 50000,
          slayer_coins: 1200,
          is_demo: false,
        },
      },
    ];

    const importDto: SaveImportDto = {
      profile: importedProfile,
      warnings: ["Skipped 1 unrecognized legacy stat key"],
    };

    const discoverDeferred: { resolve: ((val: DiscoveredSave[]) => void) | null } = {
      resolve: null,
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "discover_local_saves") {
        return new Promise<DiscoveredSave[]>((resolve) => {
          discoverDeferred.resolve = resolve;
        });
      }
      if (cmd === "import_local_save") return importDto;
      throw new Error(`Unexpected IPC call: ${cmd}`);
    });

    const onImported = vi.fn();
    render(
      <StrictMode>
        <SaveImportModal
          open={true}
          catalogReady={true}
          onClose={() => {}}
          onImported={onImported}
        />
      </StrictMode>,
    );

    // Discovery is still loading while user runs a manual path import
    expect(screen.getByText(/Scanning local Melvor Idle 2 Steam save directories/i)).toBeInTheDocument();
    await user.type(screen.getByLabelText(/Manual \.sav File Path/i), "/tmp/manual.sav");
    await user.click(screen.getByRole("button", { name: /Import Path/i }));

    await waitFor(() => {
      expect(onImported).toHaveBeenCalledWith(importDto, true);
    });
    expect(screen.getByText(/Skipped 1 unrecognized legacy stat key/i)).toBeInTheDocument();

    // Now discover_local_saves resolves — loadingSaves MUST finish cleanly and render slot1.sav!
    discoverDeferred.resolve?.(discovered);
    expect(await screen.findByText("Imported Hero")).toBeInTheDocument();
    expect(
      screen.queryByText(/Scanning local Melvor Idle 2 Steam save directories/i),
    ).not.toBeInTheDocument();

    // GlobalHeader smoke check
    const onSyncSteam = vi.fn(async () => {});
    render(
      <GlobalHeader
        activeTab="profile"
        onSelectTab={() => {}}
        profiles={[
          {
            id: "main",
            name: "Hero",
            schema_version: 1,
            total_level: 60,
            is_demo: false,
            updated_at_epoch_ms: Date.now(),
          },
        ]}
        activeProfile={importedProfile}
        isProfileDirty={false}
        savingProfile={false}
        onSelectProfile={() => {}}
        onSaveProfile={async () => {}}
        onOpenCreateClone={() => {}}
        onDeleteProfile={async () => {}}
        onOpenSaveImport={() => {}}
        syncStatus={buildSyncStatus(catalog)}
        syncing={false}
        onSyncSteam={onSyncSteam}
        catalog={catalog}
        denominator="ActiveTime"
        onChangeDenominator={() => {}}
        previewLocked={false}
        onTogglePreviewLocked={() => {}}
        trialDepth={2000}
        onChangeTrialDepth={() => {}}
        simProgress={null}
        onCancelSim={() => {}}
        onOpenAfkSchedule={() => {}}
        onChangeTimeWeather={() => {}}
      />,
    );

    await user.click(screen.getByRole("button", { name: /Sync from Steam/i }));
    expect(onSyncSteam).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("tab", { name: /Calculator/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /Rankings/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /Profile & Loadouts/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /Combat Lab/i })).toBeInTheDocument();
  });

  it("Finding #7: App marks unsaved .sav imports dirty and rejects duplicate profile IDs in Create/Clone modal", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const existingProfile = buildTestProfile(catalog);
    existingProfile.id = "existing_hero";
    existingProfile.name = "Existing Hero";

    const importedProfile = buildTestProfile(catalog);
    importedProfile.id = "save_unsaved";
    importedProfile.name = "Unsaved Import";

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: "existing_hero",
            name: "Existing Hero",
            schema_version: 1,
            total_level: 100,
            is_demo: false,
            updated_at_epoch_ms: Date.now(),
          },
        ];
      }
      if (cmd === "load_profile") return existingProfile;
      if (cmd === "discover_local_saves") return [];
      if (cmd === "import_local_save") {
        return { profile: importedProfile, warnings: [] } satisfies SaveImportDto;
      }
      if (cmd === "save_profile" || cmd === "clone_profile") {
        throw new Error(`Should not overwrite existing profile via ${cmd}`);
      }
      throw new Error(`Unexpected IPC call: ${cmd}`);
    });

    render(
      <StrictMode>
        <App />
      </StrictMode>,
    );

    // Wait for initial catalog & profile bootstrap
    expect(await screen.findByDisplayValue("Existing Hero")).toBeInTheDocument();

    // 1. Open Save Import modal, uncheck immediate persistence, and import
    const importButtons = screen.getAllByRole("button", { name: /Import \.sav/i });
    await user.click(importButtons[0]);

    const persistCheckbox = screen.getByRole("checkbox", {
      name: /Save imported profile to local profiles folder immediately/i,
    });
    expect(persistCheckbox).toBeChecked();
    await user.click(persistCheckbox);
    expect(persistCheckbox).not.toBeChecked();

    await user.type(screen.getByLabelText(/Manual \.sav File Path/i), "/tmp/unsaved.sav");
    await user.click(screen.getByRole("button", { name: /Import Path/i }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("import_local_save", {
        path: "/tmp/unsaved.sav",
        save_to_profiles: false,
      });
    });

    await user.click(screen.getByRole("button", { name: /^Done$/i }));

    // Imported profile is active AND marked dirty ("Save*" / "Save Profile*")!
    expect(screen.getByDisplayValue("Unsaved Import")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save*" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save Profile*" })).toBeInTheDocument();

    // 2. Open New / Clone modal and attempt to collide with "existing_hero" in both Clone (dirty) and Fresh modes
    await user.click(screen.getByRole("button", { name: /New or clone profile/i }));
    const idInput = screen.getByLabelText(/Profile File ID/i);
    await user.clear(idInput);
    await user.type(idInput, "existing_hero");
    await user.click(screen.getByRole("button", { name: /^Clone Profile$/i }));
    expect(screen.getByRole("alert")).toHaveTextContent(/already exists/i);

    await user.click(screen.getByRole("radio", { name: /Fresh Level-1 Profile/i }));
    await user.clear(idInput);
    await user.type(idInput, "existing_hero");
    await user.click(screen.getByRole("button", { name: /^Create Profile$/i }));
    expect(screen.getByRole("alert")).toHaveTextContent(/already exists/i);

    expect(mockInvoke).not.toHaveBeenCalledWith("save_profile", expect.anything());
    expect(mockInvoke).not.toHaveBeenCalledWith("clone_profile", expect.anything());
  });

  it("supports Astrology nodes, Farming/Ranching mirrors, Slayer block/skip, Loadout depletion modes, and SaveImportModal dialog close hygiene", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const initialProfile = buildTestProfile(catalog);
    const savedProfiles: PlayerProfile[] = [];

    function ExtendedProfileHarness() {
      const [profile, setProfile] = useState<PlayerProfile>(initialProfile);
      return (
        <StrictMode>
          <ProfileView
            catalog={catalog}
            profile={profile}
            isDirty={true}
            saving={false}
            previewLocked={false}
            syncStatus={buildSyncStatus(catalog)}
            onChangeProfile={setProfile}
            onSaveProfile={async (p) => {
              savedProfiles.push(p);
            }}
            onOpenSaveImport={() => {}}
            onSyncSteam={async () => {}}
          />
        </StrictMode>
      );
    }

    render(<ExtendedProfileHarness />);

    // Astrology knowledge + minor/major node unlocks
    await user.click(screen.getByRole("button", { name: /^Astrology$/i }));
    const knowledgeInput = screen.getByLabelText(/Deedree knowledge/i);
    await user.clear(knowledgeInput);
    await user.type(knowledgeInput, "45");
    await user.click(screen.getByRole("checkbox", { name: /Woodcutting Speed Star/i }));
    await user.click(screen.getByRole("checkbox", { name: /Ancient Canopy/i }));

    // Farming plot unlock mirrors both `farming.unlocked_plots` and `unlocked_farming_plots`
    await user.click(screen.getByRole("button", { name: /^Farming$/i }));
    await user.click(screen.getByRole("checkbox", { name: /Allotment Plot 1/i }));

    // Slayer Master block + skip rules
    await user.click(screen.getByRole("button", { name: /Slayer & Thieving/i }));
    await user.click(screen.getByRole("checkbox", { name: /Block Goblin/i }));

    // Loadout Builder: set active potion + switch DepletionMode to SelfSustain
    await user.click(screen.getByRole("tab", { name: /Loadout Builder/i }));
    const potionSelect = screen.getByLabelText(/Active Potion/i);
    await user.selectOptions(potionSelect, "MelvorBase:WoodcuttingPotionII");
    const depletionSelect = screen.getByLabelText(/Active Potion depletion mode/i);
    await user.selectOptions(depletionSelect, "SelfSustain");

    await user.click(screen.getByRole("button", { name: /Save Profile/i }));
    expect(savedProfiles).toHaveLength(1);
    const saved = savedProfiles[0];
    expect(saved.astrology_constellations["MelvorBase:Deedree"]).toEqual({
      knowledge: 45,
      unlocked_minor_nodes: ["MelvorBase:DeedreeMinor1"],
      unlocked_major_nodes: ["MelvorBase:DeedreeMajor1"],
    });
    expect(saved.farming.unlocked_plots).toContain("MelvorBase:AllotmentPlot1");
    expect(saved.unlocked_farming_plots).toContain("MelvorBase:AllotmentPlot1");
    expect(saved.slayer_preferences.masters["MelvorBase:BeginnerMaster"]?.blocked_enemies).toContain(
      "MelvorBase:Goblin",
    );
    expect(saved.skill_loadouts["MelvorBase:Combat"]?.potion?.depletion_mode).toBe("SelfSustain");

    // SaveImportModal close-cleanup hygiene: closing mid-import resets busy state cleanly
    const pendingImport: { resolve: ((val: SaveImportDto) => void) | null } = { resolve: null };
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "discover_local_saves") return [];
      if (cmd === "import_local_save") {
        return new Promise<SaveImportDto>((resolve) => {
          pendingImport.resolve = resolve;
        });
      }
      throw new Error(`Unexpected IPC call: ${cmd}`);
    });

    const onImportedSpy = vi.fn();
    function SaveModalHarness() {
      const [open, setOpen] = useState(true);
      return (
        <StrictMode>
          <button type="button" onClick={() => setOpen(false)}>
            Close Import Dialog
          </button>
          <button type="button" onClick={() => setOpen(true)}>
            Open Import Dialog
          </button>
          <SaveImportModal
            open={open}
            catalogReady={true}
            onClose={() => setOpen(false)}
            onImported={onImportedSpy}
          />
        </StrictMode>
      );
    }

    render(<SaveModalHarness />);
    const manualInput = screen.getByLabelText(/Manual \.sav File Path/i);
    await user.type(manualInput, "/tmp/test.sav");
    await user.click(screen.getByRole("button", { name: /Import Path/i }));
    expect(screen.getByRole("button", { name: /Importing/i })).toBeDisabled();

    // Close and reopen while import is still pending
    await user.click(screen.getByRole("button", { name: /Close Import Dialog/i }));
    await user.click(screen.getByRole("button", { name: /Open Import Dialog/i }));
    expect(screen.getByRole("button", { name: /Import Path/i })).toBeEnabled();

    // Resolving stale import after close must NOT trigger onImported
    pendingImport.resolve?.({ profile: initialProfile, warnings: [] });
    await Promise.resolve();
    expect(onImportedSpy).not.toHaveBeenCalled();
  });

  it("Final Review #3, #7, #8: syncs Ranged Ammo bidirectionally, filters Compost strictly by is_compost, and hydrates starter profile Total Lv on first launch", async () => {
    const user = userEvent.setup();
    const baseCatalog = buildMockCatalog();
    const extendedCatalog: CatalogIndexDto = {
      ...baseCatalog,
      equipment_slots: [
        ...baseCatalog.equipment_slots,
        {
          id: "MelvorBase:Ammo",
          display_name: "Ammo",
          fits_type: "MelvorBase:Ammo",
          unlock_requirements: [],
        },
      ],
      items: [
        ...baseCatalog.items,
        {
          id: "MelvorBase:IronArrow",
          display_name: "Iron Arrow",
          description: "Standard iron arrows",
          icon_url: null,
          sells_for: { currency_id: "MelvorBase:GP", quantity: 5 },
          bank_tags: ["MelvorBase:Ammo"],
          is_consumable: true,
          is_equipment: true,
          is_toolbelt: false,
          is_weapon: false,
          is_food: false,
          is_compost: false,
          is_openable: false,
          equipment_slot_type: "MelvorBase:Ammo",
          occupies_slots: [],
          toolbelt_slot: null,
          weapon_type: null,
          damage_type: null,
          elements: [],
          ammo_type: "MelvorBase:Arrows",
          base_healing: null,
          can_equip_quantity: true,
          equipment_requirements: [],
          toolbelt_requirements: [],
        },
        {
          id: "MelvorBase:BasicCompost",
          display_name: "Basic Compost",
          description: "Improves farming harvest yield",
          icon_url: null,
          sells_for: { currency_id: "MelvorBase:GP", quantity: 50 },
          bank_tags: ["MelvorBase:Farming"],
          is_consumable: true,
          is_equipment: false,
          is_toolbelt: false,
          is_weapon: false,
          is_food: false,
          is_compost: true,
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
          id: "MelvorBase:PotatoSeed",
          display_name: "Potato Seed",
          description: "Non-compost farming item",
          icon_url: null,
          sells_for: { currency_id: "MelvorBase:GP", quantity: 4 },
          bank_tags: ["MelvorBase:Farming"],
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
    };

    // Part 1 (Finding #8): createDefaultProfile seeds Hitpoints at Lv 10 / 1154 XP, others at Lv 1 / 0 XP
    const fresh = createDefaultProfile("fresh", "Fresh Hero", extendedCatalog);
    expect(fresh.skills["MelvorBase:Hitpoints"]).toEqual({ level: 10, xp: 1154 });
    expect(fresh.skills["MelvorBase:Woodcutting"]).toEqual({ level: 1, xp: 0 });
    const expectedStarterTotal = extendedCatalog.skills.length - 1 + 10;

    // First-launch App hydration when list_profiles returns [] and catalog loads asynchronously
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return buildSyncStatus(extendedCatalog);
      if (cmd === "get_catalog_index") return extendedCatalog;
      if (cmd === "list_profiles") return [];
      return null;
    });

    const { unmount } = render(<App />);
    await waitFor(() => {
      expect(screen.getByText(/Total Lv/i)).toHaveTextContent(
        `Total Lv ${expectedStarterTotal}`,
      );
    });
    expect(screen.getByLabelText(/Hitpoints level/i)).toHaveValue(10);

    // Part 2 (Finding #7): Farming Compost dropdown strictly uses `it.is_compost`
    await user.click(screen.getByRole("button", { name: /^Farming$/i }));
    await user.click(screen.getByRole("checkbox", { name: /Allotment Plot 1/i }));
    const compostSelect = document.getElementById("plot-compost-MelvorBase:AllotmentPlot1") as HTMLSelectElement;
    expect(compostSelect).not.toBeNull();
    const compostOptions = Array.from(compostSelect.options).map((o) => o.text);
    expect(compostOptions).toContain("Basic Compost");
    expect(compostOptions).not.toContain("Potato Seed");

    // Part 3 (Finding #3): LoadoutBuilder syncs `equipment["MelvorBase:Ammo"]` <-> `loadout.ammo` bidirectionally
    await user.click(screen.getByRole("tab", { name: /Loadout Builder/i }));
    const ammoEquipSelect = screen.getByLabelText(/Ammo slot/i) as HTMLSelectElement;
    const ammoConsumableSelect = document.getElementById("consumable-item-ammo") as HTMLSelectElement;
    expect(ammoEquipSelect.value).toBe("");
    expect(ammoConsumableSelect.value).toBe("");

    // Equipping ammo via Equipment slot syncs Ranged Ammo consumable selector
    await user.selectOptions(ammoEquipSelect, "MelvorBase:IronArrow");
    expect(ammoEquipSelect.value).toBe("MelvorBase:IronArrow");
    expect(ammoConsumableSelect.value).toBe("MelvorBase:IronArrow");

    // Clearing via Ranged Ammo consumable selector clears Equipment Ammo slot too
    await user.selectOptions(ammoConsumableSelect, "");
    expect(ammoEquipSelect.value).toBe("");
    expect(ammoConsumableSelect.value).toBe("");

    // Selecting via Ranged Ammo consumable selector equips Equipment Ammo slot too
    await user.selectOptions(ammoConsumableSelect, "MelvorBase:IronArrow");
    expect(ammoEquipSelect.value).toBe("MelvorBase:IronArrow");
    expect(ammoConsumableSelect.value).toBe("MelvorBase:IronArrow");

    // Clearing Equipment Ammo slot clears Ranged Ammo consumable selector too
    await user.selectOptions(ammoEquipSelect, "");
    expect(ammoEquipSelect.value).toBe("");
    expect(ammoConsumableSelect.value).toBe("");
    unmount();
  });

  it("UnlocksPanel Astrology tab hides pruned AstrologyBonusesEvents, manages Rare Skill Auroras, and supports live AstrologyBonusesEvents when present", async () => {
    const user = userEvent.setup();
    const baseCatalog = buildMockCatalog();

    // Case 1: Live v0.11.9 shape — astrology_bonuses_events is [] (Tier-1 pruned) while rare_bonuses_events has live Skill Auroras
    const liveCatalog: CatalogIndexDto = {
      ...baseCatalog,
      astrology_bonuses_events: [],
      rare_bonuses_events: [
        {
          id: "MelvorBase:CombatAurora",
          display_name: "Combat Aurora",
          icon_url: "mi2icon://localhost/aurora.webp",
          charges: 180,
          skill_id: "MelvorBase:Combat",
          requirements: [],
        },
        {
          id: "MelvorBase:WoodcuttingAurora",
          display_name: "Woodcutting Aurora",
          icon_url: "mi2icon://localhost/aurora.webp",
          charges: 180,
          skill_id: "MelvorBase:Woodcutting",
          requirements: [],
        },
      ],
    };

    const capturedProfiles: PlayerProfile[] = [];
    function Harness({ cat }: { cat: CatalogIndexDto }) {
      const [profile, setProfile] = useState<PlayerProfile>(() =>
        createDefaultProfile("p-astro", "Stargazer", cat),
      );
      return (
        <ProfileView
          catalog={cat}
          profile={profile}
          isDirty={false}
          saving={false}
          syncStatus={null}
          previewLocked={false}
          onChangeProfile={(next) => {
            capturedProfiles.push(next);
            setProfile(next);
          }}
          onSaveProfile={vi.fn(async () => {})}
          onOpenSaveImport={vi.fn()}
          onSyncSteam={vi.fn(async () => {})}
        />
      );
    }

    const { rerender } = render(
      <StrictMode>
        <Harness cat={liveCatalog} />
      </StrictMode>,
    );

    await user.click(screen.getByRole("button", { name: /^Astrology$/i }));
    // Pruned AstrologyBonusesEvent card MUST stay hidden when catalog.astrology_bonuses_events is empty
    expect(screen.queryByLabelText(/Active Astrology bonus event/i)).not.toBeInTheDocument();
    expect(screen.getByText(/Active Skill Auroras/i)).toBeInTheDocument();

    // Toggle Combat Aurora on -> sets active_rare_bonus_events["MelvorBase:Combat"] with 180 charges
    const combatAuroraCb = screen.getByRole("checkbox", { name: /Combat Aurora/i });
    await user.click(combatAuroraCb);
    expect(combatAuroraCb).toBeChecked();
    expect(capturedProfiles.at(-1)?.active_rare_bonus_events?.["MelvorBase:Combat"]).toEqual({
      event_id: "MelvorBase:CombatAurora",
      charges_left: 180,
      is_activated: true,
    });

    // Edit Combat Aurora charges to 45
    const chargesInput = screen.getByLabelText(/Combat Aurora charges left/i);
    await user.clear(chargesInput);
    await user.type(chargesInput, "45");
    await user.tab();
    expect(capturedProfiles.at(-1)?.active_rare_bonus_events?.["MelvorBase:Combat"]?.charges_left).toBe(45);

    // Uncheck Combat Aurora -> removes entry
    await user.click(combatAuroraCb);
    expect(capturedProfiles.at(-1)?.active_rare_bonus_events?.["MelvorBase:Combat"]).toBeUndefined();

    // Case 2: When a future patch attaches AstrologyBonusesEvents, the selector renders and updates profile cleanly
    const futureCatalog: CatalogIndexDto = {
      ...liveCatalog,
      astrology_bonuses_events: [
        {
          id: "MelvorBase:BlueMoon",
          display_name: "Blue Moon",
          icon_url: null,
          charges: 250,
          requirements: [],
        },
      ],
    };
    rerender(
      <StrictMode>
        <Harness cat={futureCatalog} />
      </StrictMode>,
    );

    const astroEventSelect = screen.getByLabelText(/Active Astrology bonus event/i);
    await user.selectOptions(astroEventSelect, "MelvorBase:BlueMoon");
    expect(capturedProfiles.at(-1)?.active_astrology_bonus_event).toEqual({
      event_id: "MelvorBase:BlueMoon",
      charges_left: 250,
      is_activated: true,
    });
  });
});
