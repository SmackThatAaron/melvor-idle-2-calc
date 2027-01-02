import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../../App";
import type {
  AggregatedStats,
  AutoEquipRequest,
  AutoEquipResult,
  CatalogIndexDto,
  ChainSimulationReport,
  CombatCharacterSnapshot,
  CombatEncounterSummary,
  CombatLabReport,
  CombatLabRequest,
  CombatTarget,
  DistributionSummary,
  PlayerProfile,
  SimCompletePayload,
  SyncStatusDto,
} from "../../../lib/types";
import { createDefaultProfile, createEmptySkillLoadout } from "../../../lib/types";
import { AutoEatGauge } from "../AutoEatGauge";
import { CombatLabView } from "../CombatLabView";
import { slayerAlternatives, slayerComparison } from "../slayerPolicies";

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

function buildDist(mean: number): DistributionSummary {
  return {
    mean,
    p50: mean,
    p10: mean * 0.88,
    p90: mean * 1.12,
    min: mean * 0.8,
    max: mean * 1.2,
    sample_count: 250,
    histogram: [
      { min: mean * 0.8, max: mean, count: 125, fraction: 0.5 },
      { min: mean, max: mean * 1.2, count: 125, fraction: 0.5 },
    ],
  };
}

function buildStats(): AggregatedStats {
  return {
    global_stats: {
      "MelvorBase:DamageReduction": {
        stat_key: "MelvorBase:DamageReduction",
        final_value: 28,
        clamped_from: null,
        contributions: [
          {
            source_kind: "Equipment",
            source_id: "MelvorBase:IronPlatebody",
            source_name: "Iron Platebody",
            base_value: 28,
            source_multiplier: 1,
            scaling_factor: 1,
            condition_weight: 1,
            effective_value: 28,
            via_stat_group: null,
          },
        ],
      },
    },
    component_stats: {},
    auto_eat_threshold: {
      stat_key: "MelvorBase:CombatFood::AutoEatThreshold",
      final_value: 0.4,
      clamped_from: null,
      contributions: [
        {
          source_kind: "Shop",
          source_id: "MelvorBase:AutoEatTier3",
          source_name: "Auto-Eat Tier III",
          base_value: 0.4,
          source_multiplier: 1,
          scaling_factor: 1,
          condition_weight: 1,
          effective_value: 0.4,
          via_stat_group: null,
        },
      ],
    },
    auto_eat_limit: {
      stat_key: "MelvorBase:CombatFood::AutoEatLimit",
      final_value: 0.8,
      clamped_from: null,
      contributions: [],
    },
    auto_eat_efficiency: {
      stat_key: "MelvorBase:CombatFood::AutoEatEfficiency",
      final_value: 1.0,
      clamped_from: null,
      contributions: [],
    },
    ranching_pack_satisfaction: null,
    unmodeled_modifiers: [],
  };
}

function buildSnapshot(overrides: Partial<CombatCharacterSnapshot> = {}): CombatCharacterSnapshot {
  return {
    combat_style: "MelvorBase:Melee",
    attack_stance: "MelvorBase:Slash",
    element: "MelvorBase:Fire",
    damage_type: "MelvorBase:Physical",
    combat_level: 75,
    max_hitpoints: 600,
    max_ward: 50,
    base_max_ward: 50,
    armour: 180,
    base_armour: 150,
    attack_interval_ms: 2400,
    attack_interval_ticks: 48,
    base_max_hit: 110,
    max_hit: 145,
    min_hit: 22,
    accuracy_rating: 9400,
    evasion_ratings: { "MelvorBase:Melee": 7200 },
    power_ratings: { "MelvorBase:Melee": 140 },
    protection_ratings: { "MelvorBase:Physical": 28 },
    lifesteal: 0.04,
    crit_chance: 0.12,
    crit_multiplier: 1.5,
    percent_damage_dealt: 10,
    percent_damage_taken: -5,
    attack_damage_negation_chance: 0,
    double_ward_damage_chance: 0,
    percent_attack_reflect: 0,
    darkness_penalty: 0,
    ...overrides,
  };
}

function buildEncounter(
  targetId: string,
  enemyWorstHit: number,
  autoEatThresholdHp: number,
  autoEatSafeMaxHit: number,
  lethal: boolean,
): CombatEncounterSummary {
  return {
    target_id: targetId,
    area_id: "MelvorBase:GoblinVillage",
    player_snapshot: buildSnapshot(),
    enemy_snapshot: buildSnapshot({
      combat_style: "MelvorBase:Ranged",
      attack_stance: "MelvorBase:Pierce",
      element: "MelvorBase:Water",
      combat_level: 45,
      max_hitpoints: 350,
      max_ward: 0,
      armour: 60,
      attack_interval_ms: 2800,
      attack_interval_ticks: 56,
      max_hit: enemyWorstHit,
      min_hit: 12,
      accuracy_rating: 5400,
    }),
    player_hit_chance: 0.845,
    enemy_hit_chance: 0.362,
    player_resistance: 0.28,
    enemy_resistance: 0.12,
    player_effective_max_hit: 132,
    enemy_effective_max_hit: enemyWorstHit,
    enemy_worst_case_hit: enemyWorstHit,
    auto_eat_threshold_hp: autoEatThresholdHp,
    auto_eat_safe_max_hit: autoEatSafeMaxHit,
    lethal_oneshot_warning: lethal,
    spawn_interval_ms: 3000,
    spawn_interval_ticks: 60,
    combat_triangle_bonus_active: true,
    elemental_bonus_active: true,
    active_passives: ["MelvorBase:FlameAura", "MelvorBase:VampiricStrike"],
    active_area_effect_magnitude: 0,
  };
}

function buildMockCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1000,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "combat123",
      pck_entry_count: 1500,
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
        id: "MelvorBase:Hitpoints",
        display_name: "Hitpoints",
        icon_url: "mi2icon://localhost/hp.webp",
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
        id: "MelvorBase:CookedLobster",
        display_name: "Cooked Lobster",
        description: "Heals 120 HP",
        icon_url: "mi2icon://localhost/lobster.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 80 },
        bank_tags: ["Food"],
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
        base_healing: 120,
        can_equip_quantity: false,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:FireRune",
        display_name: "Fire Rune",
        description: "Elemental fire rune",
        icon_url: "mi2icon://localhost/fire_rune.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 10 },
        bank_tags: ["Runes"],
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
        id: "MelvorBase:IronArrow",
        display_name: "Iron Arrow",
        description: "Ranged ammo",
        icon_url: "mi2icon://localhost/iron_arrow.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 5 },
        bank_tags: ["Ammo"],
        is_consumable: true,
        is_equipment: true,
        is_toolbelt: false,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: "MelvorBase:Ammo",
        occupies_slots: ["MelvorBase:Ammo"],
        toolbelt_slot: null,
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: "MelvorBase:Arrow",
        base_healing: null,
        can_equip_quantity: true,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
      {
        id: "MelvorBase:CombatPotionI",
        display_name: "Combat Potion I",
        description: "Boosts combat stats",
        icon_url: "mi2icon://localhost/combat_pot.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 120 },
        bank_tags: ["Potion"],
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
        can_equip_quantity: false,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
    ],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [],
    enemies: [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon_url: "mi2icon://localhost/goblin.webp",
        levels: { "MelvorBase:Attack": 15 },
        damage_type: "MelvorBase:Physical",
        element: "MelvorBase:Neutral",
        area_ids: ["MelvorBase:GoblinVillage"],
        drop_item_ids: [],
        requirements: [],
      },
      {
        id: "MelvorBase:SkeletonKing",
        display_name: "Skeleton King",
        icon_url: "mi2icon://localhost/skel_king.webp",
        levels: { "MelvorBase:Attack": 65 },
        damage_type: "MelvorBase:Physical",
        element: "MelvorBase:Water",
        area_ids: ["MelvorBase:Crypt"],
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
      {
        id: "MelvorBase:Crypt",
        display_name: "Dark Crypt",
        icon_url: null,
        category: "Slayer",
        difficulty: "Hard",
        darkness: 15,
        enemies: ["MelvorBase:SkeletonKing"],
        unlock_requirements: [],
      },
    ],
    dungeons: [
      {
        id: "MelvorBase:CryptDungeon",
        display_name: "Crypt of Shadows",
        icon_url: "mi2icon://localhost/crypt.webp",
        category: "Dungeon",
        difficulty: "Hard",
        darkness: 0,
        wave_count: 2,
        enemy_ids: ["MelvorBase:Goblin", "MelvorBase:SkeletonKing"],
        reward_item_ids: [],
        unlock_requirements: [],
      },
    ],
    slayer_masters: [
      {
        id: "MelvorBase:BeginnerSlayerMaster",
        display_name: "Beginner Slayer Master",
        icon_url: "mi2icon://localhost/slayer_master.webp",
        areas: ["MelvorBase:GoblinVillage", "MelvorBase:Crypt"],
        enemy_ids: ["MelvorBase:Goblin", "MelvorBase:SkeletonKing"],
        base_task_length: 30,
        reroll_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 100 },
        block_slot_count: 3,
        block_cost: { currency_id: "MelvorBase:SlayerCoins", quantity: 500 },
        reward_currency: "MelvorBase:SlayerCoins",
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
    prayers: [
      {
        id: "MelvorBase:Piety",
        display_name: "Piety",
        icon_url: null,
        fits_in_slot: "MelvorBase:CombatPrayer",
        cost: { currency_id: "MelvorBase:PrayerPoints", quantity: 2 },
        unlock_requirements: [],
      },
    ],
    prayer_slots: [],
    magic_spells: [],
    imbuements: [],
    attack_stances: [],
    weapon_types: [],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 10,
      live_items: 10,
      stripped_items: [],
      reachability_iterations: 2,
      raw_bonfires: 0,
      live_bonfires: 0,
      raw_shop_purchases: 0,
      live_shop_purchases: 0,
      raw_enemies: 2,
      live_enemies: 2,
      raw_combat_areas: 2,
      live_combat_areas: 2,
      raw_dungeons: 1,
      live_dungeons: 1,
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

function buildMockProfile(catalog: CatalogIndexDto): PlayerProfile {
  const profile = createDefaultProfile("main", "Hero", catalog);
  profile.skills["MelvorBase:Attack"] = { level: 70, xp: 750000 };
  profile.skills["MelvorBase:Hitpoints"] = { level: 60, xp: 280000 };
  profile.skills["MelvorBase:Slayer"] = { level: 55, xp: 170000 };
  const combatLoadout = createEmptySkillLoadout();
  combatLoadout.food = {
    item_id: "MelvorBase:CookedLobster",
    depletion_mode: "Deplete",
    enabled: true,
  };
  combatLoadout.ammo = {
    item_id: "MelvorBase:IronArrow",
    depletion_mode: "Deplete",
    enabled: true,
  };
  combatLoadout.potion = {
    item_id: "MelvorBase:CombatPotionI",
    depletion_mode: "Deplete",
    enabled: true,
  };
  combatLoadout.prayers = { "MelvorBase:CombatSlot1": "MelvorBase:Piety" };
  profile.skill_loadouts["MelvorBase:Combat"] = combatLoadout;
  profile.slayer_preferences.masters["MelvorBase:BeginnerSlayerMaster"] = {
    blocked_enemies: [],
    skipped_enemies: ["MelvorBase:SkeletonKing"],
    extended_enemies: ["MelvorBase:Goblin"],
    auto_slayer: true,
    current_task_enemy: null,
    current_task_length: 0,
    current_task_progress: 0,
  };
  return profile;
}

function buildEnemyReport(target: CombatTarget, loadout = createEmptySkillLoadout()): CombatLabReport {
  return {
    target,
    trials_completed: 250,
    loadout_used: loadout,
    encounter_summary: buildEncounter("MelvorBase:Goblin", 110, 240, 290, false),
    dungeon_waves: [],
    kills_per_hr: 315.4,
    dungeon_clears_per_hr: 0,
    death_probability: 0,
    survival_probability: 1,
    lethal_oneshot_warning: false,
    food_exhaustion_death_rate: 0,
    auto_eat_triggers_per_hr: 42.5,
    food_per_hr: 85.0,
    food_gp_cost_per_hr: 6800,
    prayer_points_per_hr: 1450,
    runes_per_hr: { "MelvorBase:FireRune": 920 },
    total_runes_per_hr: 920,
    ammo_per_hr: 640,
    consumable_gp_cost_per_hr: 19200,
    gross_loot_gp_per_hr: 64000,
    net_gp_per_hr: 44800,
    xp_per_hr: {
      "MelvorBase:Attack": 38500,
      "MelvorBase:Hitpoints": 12800,
    },
    total_xp_per_hr: 51300,
    slayer_coins_per_hr: 0,
    effects_applied_per_hr: { "MelvorBase:Burn": 124 },
    kills_per_hr_dist: buildDist(315.4),
    food_per_hr_dist: buildDist(85.0),
    net_gp_per_hr_dist: buildDist(44800),
    final_stats: buildStats(),
    slayer_per_enemy: {},
  };
}

function buildDungeonReport(loadout = createEmptySkillLoadout()): CombatLabReport {
  const wave1 = buildEncounter("MelvorBase:Goblin", 105, 240, 290, false);
  const wave2 = buildEncounter("MelvorBase:SkeletonKing", 340, 240, 290, true);
  return {
    ...buildEnemyReport({ Dungeon: "MelvorBase:CryptDungeon" }, loadout),
    encounter_summary: wave1,
    dungeon_waves: [
      {
        wave_index: 0,
        enemy_id: "MelvorBase:Goblin",
        enemy_name: "Goblin",
        count: 5,
        encounter_summary: wave1,
      },
      {
        wave_index: 1,
        enemy_id: "MelvorBase:SkeletonKing",
        enemy_name: "Skeleton King",
        count: 1,
        encounter_summary: wave2,
      },
    ],
    dungeon_clears_per_hr: 18.5,
    death_probability: 0.32,
    survival_probability: 0.68,
    lethal_oneshot_warning: true,
  };
}

function buildSlayerReport(loadout = createEmptySkillLoadout()): CombatLabReport {
  return {
    ...buildEnemyReport({ SlayerMaster: "MelvorBase:BeginnerSlayerMaster" }, loadout),
    encounter_summary: null,
    dungeon_waves: [],
    kills_per_hr: 260,
    dungeon_clears_per_hr: 8.2,
    slayer_coins_per_hr: 3450,
    xp_per_hr: {
      "MelvorBase:Slayer": 28400,
      "MelvorBase:Attack": 31000,
    },
    total_xp_per_hr: 59400,
    slayer_per_enemy: {
      "MelvorBase:Goblin": {
        enemy_id: "MelvorBase:Goblin",
        area_id: "MelvorBase:GoblinVillage",
        tasks_assigned: 6,
        tasks_completed: 6,
        tasks_skipped: 0,
        tasks_extended: 6,
        kills: 240,
        elapsed_hours: 0.85,
        slayer_xp: 24140,
        slayer_coins_gross: 2950,
        deaths: 0,
      },
      "MelvorBase:SkeletonKing": {
        enemy_id: "MelvorBase:SkeletonKing",
        area_id: "MelvorBase:Crypt",
        tasks_assigned: 2,
        tasks_completed: 0,
        tasks_skipped: 2,
        tasks_extended: 0,
        kills: 0,
        elapsed_hours: 0,
        slayer_xp: 0,
        slayer_coins_gross: 0,
        deaths: 0,
      },
    },
  };
}

describe("AutoEatGauge", () => {
  it("reports observed survival and formats Auto-Eat fractions as percentages", () => {
    render(
      <AutoEatGauge
        enemyMaxHit={110}
        autoEatThresholdHp={240}
        autoEatSafeMaxHit={290}
        playerMaxHp={600}
        playerMaxWard={50}
        lethalOneShotWarning={false}
        foodExhaustionDeathRate={0}
        deathProbability={0}
        survivalProbability={1}
        autoEatTriggersPerHr={42.5}
        foodPerHr={85}
        foodGpCostPerHr={6800}
        foodName="Cooked Lobster"
        autoEatThresholdFraction={0.4}
        autoEatLimitFraction={0.8}
        autoEatEfficiencyFraction={1.0}
      />,
    );

    const badge = screen.getByTestId("autoeat-status-badge");
    expect(badge).toHaveTextContent(/NO DEATHS OBSERVED/i);
    expect(badge).toHaveAttribute("data-safety", "safe");
    expect(screen.getByRole("meter")).toHaveAttribute("aria-valuenow", "110");
    expect(screen.getByText(/42\.5/)).toBeInTheDocument();
    expect(screen.getByText(/85/)).toBeInTheDocument();
    expect(screen.getByText(/100\.0%/)).toBeInTheDocument();
    const configSummary = screen.getByTestId("autoeat-config-summary");
    expect(configSummary).toHaveTextContent("AE Threshold 40%");
    expect(configSummary).toHaveTextContent("Limit 80%");
    expect(configSummary).toHaveTextContent("Efficiency 100%");
  });

  it("distinguishes no Auto-Eat from a lethal hit at full health", () => {
    const gauge = (
      <AutoEatGauge
        enemyMaxHit={110}
        autoEatThresholdHp={240}
        autoEatSafeMaxHit={0}
        playerMaxHp={600}
        playerMaxWard={0}
        lethalOneShotWarning={false}
        foodExhaustionDeathRate={0}
        deathProbability={0.5}
        survivalProbability={0.5}
        autoEatTriggersPerHr={0}
        foodPerHr={0}
        foodGpCostPerHr={0}
        autoEatThresholdFraction={0.4}
        autoEatLimitFraction={0.8}
        autoEatEfficiencyFraction={1.0}
      />
    );
    const { rerender } = render(gauge);

    const badge = screen.getByTestId("autoeat-status-badge");
    expect(badge).toHaveAttribute("data-safety", "warning");
    expect(badge).toHaveTextContent(/DEATHS OBSERVED/i);
    expect(screen.getByTestId("autoeat-safe-max-hit")).toHaveTextContent("Inactive");
    expect(screen.queryByTestId("autoeat-margin-badge")).toBeNull();

    rerender(<AutoEatGauge {...gauge.props} enemyMaxHit={600} />);
    expect(badge).toHaveAttribute("data-safety", "lethal");
    expect(badge).toHaveTextContent(/LETHAL HIT AT FULL HP/i);
  });

  it("warns when the enemy can hit through the Auto-Eat margin", () => {
    render(
      <AutoEatGauge
        enemyMaxHit={291}
        autoEatThresholdHp={240}
        autoEatSafeMaxHit={290}
        playerMaxHp={600}
        playerMaxWard={50}
        lethalOneShotWarning={false}
        foodExhaustionDeathRate={0}
        deathProbability={0.18}
        survivalProbability={0.82}
        autoEatTriggersPerHr={95}
        foodPerHr={190}
        foodGpCostPerHr={15200}
        worstWaveLabel="Wave 2 · Skeleton King"
      />,
    );

    const badge = screen.getByTestId("autoeat-status-badge");
    expect(badge).toHaveTextContent(/HIT CAN BYPASS AUTO-EAT/i);
    expect(badge).toHaveAttribute("data-safety", "lethal");
    expect(screen.getByText(/Wave 2 · Skeleton King/i)).toBeInTheDocument();
  });

  it("separates the reserve from depleted-window pace and prices only the shortfall", async () => {
    const onPlanFood = vi.fn();
    render(
      <AutoEatGauge
        enemyMaxHit={117}
        autoEatThresholdHp={138}
        autoEatSafeMaxHit={138}
        playerMaxHp={550}
        playerMaxWard={0}
        lethalOneShotWarning={false}
        foodExhaustionDeathRate={1}
        deathProbability={1}
        survivalProbability={0}
        autoEatTriggersPerHr={60}
        foodPerHr={440}
        foodGpCostPerHr={9600}
        foodName="Strawberry Cakes"
        onPlanFood={onPlanFood}
        trialsCompleted={250}
        window={{
          duration_hours: 1,
          average_kills: 17,
          average_clears: 0,
          average_food_consumed: 155,
          average_death_hours: 0.35,
          hit_death_trials: 0,
          stalled_trials: 0,
          food_starting_quantity: 155,
          food_depleted_trials: 250,
          food_stock_p95: 460,
          food_full_window_mean: 445.6,
          food_budget_trials: 250,
        }}
      />,
    );

    const badge = screen.getByTestId("autoeat-status-badge");
    expect(badge).toHaveTextContent(/FOOD EXHAUSTION RISK/i);
    expect(badge).toHaveAttribute("data-safety", "warning");
    expect(screen.getByText(/250 of 250 trials died · avg\. 21m to death/i)).toBeInTheDocument();
    expect(screen.getByText(/completed blocks used 445.6 on average/i)).toBeInTheDocument();
    expect(screen.getByText(/food left in 95% of blocks \(250 simulations\)/i)).toHaveTextContent(
      /460 Strawberry Cakes \(\+305 needed\).*14 above the rounded average/i,
    );
    await userEvent.click(screen.getByRole("button", { name: "Calculate prep for 305 more" }));
    expect(onPlanFood).toHaveBeenCalledWith(305);
    expect(screen.getByTestId("autoeat-margin-badge")).toHaveTextContent("+21 HP margin");
  });

  it("shows replenished food advice alongside a full-HP lethal hit at zero stock", () => {
    render(
      <AutoEatGauge
        enemyMaxHit={550}
        autoEatThresholdHp={138}
        autoEatSafeMaxHit={138}
        playerMaxHp={550}
        lethalOneShotWarning={true}
        foodExhaustionDeathRate={1}
        deathProbability={1}
        survivalProbability={0}
        autoEatTriggersPerHr={0}
        foodPerHr={0}
        foodGpCostPerHr={0}
        foodName="Strawberry Cakes"
        window={{
          duration_hours: 1,
          average_kills: 0,
          average_clears: 0,
          average_food_consumed: 0,
          average_death_hours: 0.01,
          hit_death_trials: 250,
          stalled_trials: 0,
          food_starting_quantity: 0,
          food_depleted_trials: 250,
          food_stock_p95: 460,
          food_budget_trials: 250,
        }}
      />,
    );

    expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent("LETHAL HIT AT FULL HP");
    expect(screen.getByText(/estimated hit can deplete your full 550 HP/i)).toBeInTheDocument();
    expect(screen.getByText(/restock as needed and recheck safety/i)).toHaveTextContent(
      /460 Strawberry Cakes \(\+460 needed\)/i,
    );
  });

  it("treats enemyMaxHit === autoEatSafeMaxHit as SAFE with +0 HP margin (matching Rust > semantics)", () => {
    render(
      <AutoEatGauge
        enemyMaxHit={240}
        autoEatThresholdHp={240}
        autoEatSafeMaxHit={240}
        playerMaxHp={600}
        playerMaxWard={0}
        lethalOneShotWarning={false}
        foodExhaustionDeathRate={0}
        deathProbability={0}
        survivalProbability={1}
        autoEatTriggersPerHr={10}
        foodPerHr={10}
        foodGpCostPerHr={800}
      />,
    );

    const badge = screen.getByTestId("autoeat-status-badge");
    expect(badge).toHaveTextContent(/NO DEATHS OBSERVED/i);
    expect(badge).toHaveAttribute("data-safety", "safe");
    expect(screen.getByTestId("autoeat-margin-badge")).toHaveTextContent("+0 HP margin");
  });

  it("Wave E2: renders emerald +0 HP margin on zero-hit safe target, rose static-margin label when lethal despite positive margin, No food equipped, NaN sanitization, and partial AE config", () => {
    const { rerender } = render(
      <AutoEatGauge
        enemyMaxHit={0}
        autoEatThresholdHp={0}
        autoEatSafeMaxHit={0}
        playerMaxHp={Number.NaN}
        playerMaxWard={Number.POSITIVE_INFINITY}
        lethalOneShotWarning={false}
        foodExhaustionDeathRate={0}
        deathProbability={0}
        survivalProbability={1}
        autoEatTriggersPerHr={0}
        foodPerHr={0}
        foodGpCostPerHr={0}
        autoEatLimitFraction={0.8}
      />,
    );

    expect(screen.queryByTestId("autoeat-margin-badge")).toBeNull();
    expect(screen.getByText(/No food equipped/i)).toBeInTheDocument();
    expect(screen.queryByText(/Food stock sufficient/i)).not.toBeInTheDocument();
    expect(screen.getByTestId("autoeat-config-summary")).toHaveTextContent("Limit 80%");
    expect(screen.getByRole("meter")).toHaveAttribute("aria-valuenow", "0");

    // An observed damage warning can coexist with a positive initial margin.
    rerender(
      <AutoEatGauge
        enemyMaxHit={150}
        autoEatThresholdHp={200}
        autoEatSafeMaxHit={240}
        playerMaxHp={600}
        playerMaxWard={0}
        lethalOneShotWarning={true}
        foodExhaustionDeathRate={0}
        deathProbability={0.12}
        survivalProbability={0.88}
        autoEatTriggersPerHr={20}
        foodPerHr={20}
        foodGpCostPerHr={1600}
        foodName="Cooked Lobster"
      />,
    );

    const marginLethal = screen.getByTestId("autoeat-margin-badge");
    expect(marginLethal).toHaveTextContent("+90 HP margin");
    expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent(/HIT CAN BYPASS AUTO-EAT/i);
  });
});

describe("CombatLabView", () => {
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

  it("defaults to the next AFK block and sends the user's manual window override", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    profile.id = "combat-window-test";
    profile.afk_schedule = { Repeating: [2, 8, 14] };
    profile.offline_cap_hours = 1.5;
    const windows: number[] = [];
    mockInvoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
      if (command !== "run_combat_lab") return undefined;
      const request = args?.req as CombatLabRequest;
      windows.push(request.duration_hours!);
      return buildEnemyReport(request.target);
    });

    render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Enemy: "MelvorBase:Goblin" }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => expect(windows).toEqual([1.5]));
    await user.selectOptions(screen.getByRole("combobox", { name: "Window" }), "4");
    await waitFor(() => expect(windows).toEqual([1.5, 4]));
  });

  it("shortlists joint Slayer policies only for affordable, eligible opponents", () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const report = buildSlayerReport();
    const master = catalog.slayer_masters[0]!;
    const req = { target: report.target, profile };
    const current = profile.slayer_preferences.masters[master.id]!;
    const first = "MelvorBase:Goblin";
    const second = "MelvorBase:SkeletonKing";
    const third = "test:Other";
    current.skipped_enemies = [];
    current.resume_current_task = true;
    current.current_task_enemy = first;
    current.current_task_length = 15;
    current.current_task_progress = 13;
    report.slayer_effective_block_cost = 400;
    report.slayer_available_enemies = [first, second, third];
    report.slayer_per_enemy[second] = {
      ...report.slayer_per_enemy[first]!, enemy_id: second, slayer_coins_gross: 500,
    };
    report.slayer_per_enemy[third] = {
      ...report.slayer_per_enemy[first]!, enemy_id: third, slayer_coins_gross: 5000,
    };
    const currency = master.reward_currency;
    profile.owned_pool.currencies[currency] = 399;
    expect(slayerAlternatives(catalog, req, report).every((x) => !x.block)).toBe(true);
    profile.owned_pool.currencies[currency] = 480;
    const joint = slayerAlternatives(catalog, req, report).find((x) =>
      x.block === second && x.order.profile.slayer_preferences.masters[master.id]!.skipped_enemies.includes(first),
    )!;
    expect(joint.order.profile.owned_pool.currencies[currency]).toBe(80);
    expect(joint.order.profile.slayer_preferences.masters[master.id]!.current_task_progress).toBe(13);
    expect(current.skipped_enemies).toEqual([]);
    expect(profile.owned_pool.currencies[currency]).toBe(480);
    report.slayer_available_enemies = [first, third];
    expect(slayerAlternatives(catalog, req, report).some((x) => x.block === second)).toBe(false);
    master.block_slot_requirements = [
      [{ kind: { Level: { skill_id: "MelvorBase:Slayer", level: 99 } }, is_or: false }],
    ];
    expect(slayerAlternatives(catalog, req, report).every((x) => !x.block)).toBe(true);
    expect(slayerComparison(report, joint)).toBeNull();
  });

  it("replays Slayer comparisons without saving and charges up-front blocks once", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    profile.id = "slayer-policy-comparison";
    const master = catalog.slayer_masters[0]!;
    const coin = master.reward_currency;
    profile.owned_pool.currencies[coin] = 650;
    const report = buildSlayerReport();
    report.slayer_effective_block_cost = 500;
    report.lethal_oneshot_warning = false;
    report.death_probability = 0;
    report.slayer_available_enemies = master.enemy_ids;
    report.window = {
      duration_hours: 4, average_kills: 80, average_clears: 1, average_food_consumed: 0,
      average_death_hours: null, hit_death_trials: 0, stalled_trials: 0, food_depleted_trials: 0,
      food_starting_quantity: null,
    };
    const calls: CombatLabRequest[] = [];
    mockInvoke.mockImplementation(async (cmd: string, { req }: { req: CombatLabRequest }) => {
      if (cmd !== "run_combat_lab") return null;
      calls.push(req);
      return { ...report, slayer_blocked_enemies: req.profile.slayer_preferences.masters[master.id]!.blocked_enemies };
    });
    const save = vi.fn();
    render(<CombatLabView catalog={catalog} profile={profile} selectedTarget={report.target}
      syncStatus={null} previewLocked={false} trialDepth={2000} onSelectTarget={vi.fn()}
      onChangeProfile={vi.fn()} onSaveProfile={save} onOpenCalculator={vi.fn()} />);
    const compare = await screen.findByRole("button", { name: /Compare blocks and rerolls/ });
    expect(calls).toHaveLength(1);
    await userEvent.setup().click(compare);
    const list = await screen.findByRole("list", { name: "Slayer rule comparison" });
    expect(await within(list).findByText(/3,325 net SC/)).toBeInTheDocument();
    expect(calls.some((req) => req.profile.owned_pool.currencies[coin] === 150)).toBe(true);
    expect(profile.owned_pool.currencies[coin]).toBe(650);
    expect(save).not.toHaveBeenCalled();
  });

  it("displays full enemy combat diagnostics, Dungeon wave table, Slayer Master task pool table, Auto-Equip Safe Combat, and Stat Inspector", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    profile.owned_pool.owned_items = ["MelvorBase:DragonPlatebody"];
    const combatLoadout = profile.skill_loadouts["MelvorBase:Combat"]!;
    const onSelectTarget = vi.fn();
    const onChangeProfile = vi.fn();
    const onSaveProfile = vi.fn(async () => {});
    const onOpenCalculator = vi.fn();

    const combatRequests: CombatLabRequest[] = [];
    const autoEquipRequests: AutoEquipRequest[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "run_combat_lab") {
        const req = args.req as CombatLabRequest;
        combatRequests.push(req);
        if ("Dungeon" in req.target) {
          return buildDungeonReport(req.loadout_override ?? combatLoadout);
        }
        if ("SlayerMaster" in req.target) {
          return buildSlayerReport(req.loadout_override ?? combatLoadout);
        }
        return buildEnemyReport(req.target, req.loadout_override ?? combatLoadout);
      }
      if (cmd === "run_auto_equip") {
        const req = args.req as AutoEquipRequest;
        autoEquipRequests.push(req);
        const rec: AutoEquipResult = {
          goal: req.goal ?? "BestCombatSafeAutoEat",
          skill_id: "MelvorBase:Combat",
          recommended_loadout: {
            ...combatLoadout,
            equipment: { "MelvorBase:Body": "MelvorBase:DragonPlatebody" },
          },
          active_set_bonuses: [],
          slot_diffs: [
            {
              category: "Equipment",
              slot_id: "MelvorBase:Body",
              previous_item_id: null,
              recommended_item_id: "MelvorBase:DragonPlatebody",
            },
          ],
          baseline_xp_per_hr: 51300,
          baseline_net_gp_per_hr: 44800,
          baseline_actions_per_hr: 315,
          baseline_death_probability: 0.32,
          baseline_lethal_oneshot_warning: true,
          recommended_xp_per_hr: 56000,
          recommended_net_gp_per_hr: 49500,
          recommended_actions_per_hr: 340,
          recommended_death_probability: 0,
          recommended_lethal_oneshot_warning: false,
          delta_xp_per_hr: 4700,
          delta_net_gp_per_hr: 4700,
          delta_actions_per_hr: 25,
          delta_death_probability: -0.32,
          consumables_modified: Boolean(req.include_consumables),
          candidates_evaluated: 18,
          warnings: [],
        };
        return rec;
      }
      if (cmd === "cancel_sim") {
        return { channel: "combat_lab", new_generation: 2 };
      }
      return null;
    });

    const initialTarget: CombatTarget = {
      EnemyInArea: { enemy_id: "MelvorBase:Goblin", area_id: "MelvorBase:GoblinVillage" },
    };

    const { rerender } = render(
      <StrictMode>
        <CombatLabView
          catalog={catalog}
          profile={profile}
          syncStatus={null}
          previewLocked={false}
          trialDepth={2000}
          selectedTarget={initialTarget}
          onSelectTarget={onSelectTarget}
          onChangeProfile={onChangeProfile}
          onSaveProfile={onSaveProfile}
          onOpenCalculator={onOpenCalculator}
        />
      </StrictMode>,
    );

    // Wait for Enemy Combat Lab report
    await waitFor(() => {
      expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent(/NO DEATHS OBSERVED/i);
    });

    // Exact Rust [0,1] fraction formatting: Auto-Eat 40%/80%/100% + Crit 12.0% + Lifesteal 4.0%
    const configSummary = screen.getByTestId("autoeat-config-summary");
    expect(configSummary).toHaveTextContent("AE Threshold 40%");
    expect(configSummary).toHaveTextContent("Limit 80%");
    expect(configSummary).toHaveTextContent("Efficiency 100%");
    expect(screen.getAllByText(/12\.0%.*4\.0% LS/).length).toBeGreaterThanOrEqual(2);

    // Resource burn metrics: Auto-Eat triggers/hr, food/hr, prayer/hr, Fire Rune/hr, ammo/hr, Burn status effect
    expect(screen.getByText(/42\.5/)).toBeInTheDocument();
    expect(screen.getByText(/1,450/)).toBeInTheDocument();
    expect(screen.getByText(/Fire Rune/i)).toBeInTheDocument();
    expect(screen.getAllByText(/920/).length).toBeGreaterThanOrEqual(2);
    expect(screen.getByText(/640/)).toBeInTheDocument();
    expect(screen.getByText(/Combat Potion I/i)).toBeInTheDocument();
    expect(screen.getByText(/Flame Aura/i)).toBeInTheDocument();

    // Open Stat Breakdown Inspector
    await user.click(screen.getByRole("button", { name: /Inspect Stat Breakdown/i }));
    const drawer = screen.getByTestId("stat-inspector-drawer");
    expect(within(drawer).getByText(/Iron Platebody/i)).toBeInTheDocument();
    expect(within(drawer).getByText(/Auto-Eat Tier III/i)).toBeInTheDocument();
    await user.click(within(drawer).getByRole("button", { name: /Close stat inspector drawer/i }));

    await user.click(screen.getByRole("button", { name: /Open in XP Calculator/i }));
    expect(onOpenCalculator).toHaveBeenCalledWith({ Combat: initialTarget });

    // Switch to Dungeon target -> Dungeon wave-by-wave table & red lethal AutoEatGauge from Wave 2!
    rerender(
      <StrictMode>
        <CombatLabView
          catalog={catalog}
          profile={profile}
          syncStatus={null}
          previewLocked={false}
          trialDepth={2000}
          selectedTarget={{ Dungeon: "MelvorBase:CryptDungeon" }}
          onSelectTarget={onSelectTarget}
          onChangeProfile={onChangeProfile}
          onSaveProfile={onSaveProfile}
          onOpenCalculator={onOpenCalculator}
        />
      </StrictMode>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent(/HIT CAN BYPASS AUTO-EAT/i);
    });
    const waveTable = screen.getByTestId("dungeon-waves-table");
    expect(within(waveTable).getByText("Goblin")).toBeInTheDocument();
    expect(within(waveTable).getByText("Skeleton King")).toBeInTheDocument();

    // 1-click Auto-Equip Safe Combat with opt-in consumables toggle
    await user.click(screen.getByLabelText(/Include Food \/ Potions/i));
    await user.click(screen.getByRole("button", { name: /Auto-Equip Safe Combat/i }));

    await waitFor(() => {
      expect(autoEquipRequests).toHaveLength(1);
      expect(autoEquipRequests[0].goal).toBe("BestCombatSafeAutoEat");
      expect(autoEquipRequests[0].include_consumables).toBe(true);
      expect(screen.getByText(/Auto-Equip loadout preview/i)).toBeInTheDocument();
    });

    const sameDungeon = (player: PlayerProfile, data = catalog) => (
      <StrictMode>
        <CombatLabView catalog={data} profile={player} syncStatus={null} previewLocked={false}
          trialDepth={2000} selectedTarget={{ Dungeon: "MelvorBase:CryptDungeon" }}
          onSelectTarget={onSelectTarget} onChangeProfile={onChangeProfile}
          onSaveProfile={onSaveProfile} onOpenCalculator={onOpenCalculator} />
      </StrictMode>
    );
    for (const next of [
      sameDungeon({ ...profile, owned_pool: { ...profile.owned_pool, owned_items: [] } }),
      sameDungeon({ ...profile, id: "other" }),
      sameDungeon(profile, { ...catalog, namespace: "changed" }),
    ]) {
      rerender(sameDungeon(profile));
      expect(screen.getByText("Save Loadout to Profile")).toBeInTheDocument();
      const before = combatRequests.length;
      rerender(next);
      expect(screen.queryByText("Save Loadout to Profile")).toBeNull();
      await waitFor(() => expect(combatRequests.length).toBeGreaterThan(before));
      expect(combatRequests.slice(before).every(req => req.loadout_override === null)).toBe(true);
    }

    // Switch to Slayer Master target -> Slayer weighted task pool table with Extended / Skipped badges!
    rerender(
      <StrictMode>
        <CombatLabView
          catalog={catalog}
          profile={profile}
          syncStatus={null}
          previewLocked={false}
          trialDepth={2000}
          selectedTarget={{ SlayerMaster: "MelvorBase:BeginnerSlayerMaster" }}
          onSelectTarget={onSelectTarget}
          onChangeProfile={onChangeProfile}
          onSaveProfile={onSaveProfile}
          onOpenCalculator={onOpenCalculator}
        />
      </StrictMode>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("slayer-pool-table")).toBeInTheDocument();
    });
    const slayerTable = screen.getByTestId("slayer-pool-table");
    expect(within(slayerTable).getByText("Goblin")).toBeInTheDocument();
    expect(within(slayerTable).getByText("Skeleton King")).toBeInTheDocument();
    expect(within(slayerTable).getByText(/Extended/i)).toBeInTheDocument();
    expect(within(slayerTable).getByText(/Skipped/i)).toBeInTheDocument();
    expect(screen.getByText(/3,450/)).toBeInTheDocument();
  });

  it("hides mounted reports after shop edits and ignores late responses across profiles", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const target = { Enemy: "MelvorBase:Goblin" };
    const report = buildEnemyReport(target, profile.skill_loadouts["MelvorBase:Combat"]!);
    const pending: Array<(value: CombatLabReport) => void> = [];
    mockInvoke.mockImplementation((cmd: string) => cmd === "run_combat_lab"
      ? new Promise<CombatLabReport>((resolve) => pending.push(resolve))
      : Promise.resolve(null));
    const view = (player: PlayerProfile) => (
      <CombatLabView catalog={catalog} profile={player} selectedTarget={target}
        syncStatus={null} previewLocked={false} trialDepth={2000} onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()} onSaveProfile={vi.fn()} onOpenCalculator={vi.fn()} />
    );
    const { rerender } = render(view(profile));
    await act(async () => pending[0](report));
    expect(screen.getByTestId("autoeat-status-badge")).toBeInTheDocument();
    const edited = { ...profile, shop_purchases: { Upgrade: 1 } };
    rerender(view(edited));
    expect(screen.queryByTestId("autoeat-status-badge")).toBeNull();
    rerender(view({ ...edited, id: "other" }));
    await act(async () => pending[1](report));
    expect(screen.queryByTestId("autoeat-status-badge")).toBeNull();
    await act(async () => pending[2](report));
    expect(screen.getByTestId("autoeat-status-badge")).toBeInTheDocument();
    rerender(view(edited));
    expect(screen.queryByTestId("autoeat-status-badge")).toBeNull();
    await act(async () => pending[3](report));
    expect(screen.getByTestId("autoeat-status-badge")).toBeInTheDocument();
  });

  it("discards stale out-of-order run_combat_lab responses when target changes rapidly", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const combatLoadout = profile.skill_loadouts["MelvorBase:Combat"]!;

    let resolveFirst!: (val: CombatLabReport) => void;
    let resolveSecond!: (val: CombatLabReport) => void;
    let callCount = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "run_combat_lab") {
        callCount += 1;
        if (callCount === 1) {
          return new Promise<CombatLabReport>((resolve) => {
            resolveFirst = resolve;
          });
        }
        return new Promise<CombatLabReport>((resolve) => {
          resolveSecond = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const firstTarget: CombatTarget = { Enemy: "MelvorBase:Goblin" };
    const secondTarget: CombatTarget = { Dungeon: "MelvorBase:CryptDungeon" };

    const { rerender } = render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={firstTarget}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => expect(callCount).toBe(1));

    // Switch target to Dungeon BEFORE Goblin request finishes
    rerender(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={secondTarget}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => expect(callCount).toBe(2));

    // Second (current) request resolves first -> lethal dungeon rendered
    resolveSecond(buildDungeonReport(combatLoadout));
    await waitFor(() => {
      expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent(/HIT CAN BYPASS AUTO-EAT/i);
    });

    // Stale first (Goblin SAFE) request resolves late -> MUST be discarded!
    resolveFirst(buildEnemyReport(firstTarget, combatLoadout));
    await new Promise((r) => setTimeout(r, 30));
    expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent(/HIT CAN BYPASS AUTO-EAT/i);
    expect(screen.getByTestId("dungeon-waves-table")).toBeInTheDocument();
  });

  it("navigates from a CalculatorView combat supply-chain node straight into CombatLabView pre-loaded with that enemy", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const syncStatus: SyncStatusDto = {
      synced: true,
      patch_updated: false,
      install: null,
      fingerprint: catalog.fingerprint,
      cache_dir: "/tmp/cache",
      icons_cached: 10,
      item_count: 10,
      skill_count: 3,
      enemy_count: 2,
      dungeon_count: 1,
      unmodeled_schema_warnings: [],
      tier1_stats: catalog.tier1_stats,
      synced_at_epoch_ms: Date.now(),
      message: "Synced",
    };

    const chainReport: ChainSimulationReport = {
      stage: 2,
      trials_completed: 2000,
      target: {
        Combat: {
          EnemyInArea: { enemy_id: "MelvorBase:Goblin", area_id: "MelvorBase:GoblinVillage" },
        },
      },
      mode: "SteadyState",
      denominator: "ActiveTime",
      objective: "TrueNetGpPerHr",
      target_skill_id: "MelvorBase:Combat",
      any_cycle_detected: false,
      output_quantity: 100,
      active_hours: 1,
      passive_wall_hours: 0,
      denominator_hours: 1,
      output_gp: 64000,
      byproduct_gp: 0,
      direct_gp: 0,
      banked_gp: 0,
      gp_non_self_farmed_consumables: 6800,
      raw_farmed_inputs_gp: 0,
      opportunity_cost_margin_total: 0,
      true_net_gp_per_hr: 57200,
      effective_target_xp_per_hr: 38500,
      total_combined_xp_per_hr: 51300,
      xp_by_skill: { "MelvorBase:Attack": 38500 },
      xp_per_hr_by_skill: { "MelvorBase:Attack": 38500 },
      step_only_xp_per_hr: 38500,
      step_only_gp_per_hr: 57200,
      opportunity_cost_margin_per_hr: 0,
      net_surplus_byproducts: {},
      side_drops_credited: {},
      auto_eat_triggers_per_hr: 42.5,
      food_per_hr: 85,
      death_probability: 0,
      lethal_oneshot_warning: false,
      time_hours_dist: buildDist(1),
      net_gp_per_hr_dist: buildDist(57200),
      target_xp_per_hr_dist: buildDist(38500),
      total_xp_per_hr_dist: buildDist(51300),
      food_per_hr_dist: buildDist(85),
      root: {
        node_path: ["MelvorBase:Goblin"],
        node_path_key: "MelvorBase:Goblin",
        item_id: "MelvorBase:Goblin",
        display_name: "Goblin",
        is_self_sustain_consumable: false,
        source_id: "combat:MelvorBase:Goblin",
        source_kind: {
          CombatDrop: {
            enemy_id: "MelvorBase:Goblin",
            area_ids: ["MelvorBase:GoblinVillage"],
          },
        },
        source_label: "Kill Goblin",
        skill_id: "MelvorBase:Combat",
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
        actions_completed: 315,
        xp_by_skill: { "MelvorBase:Attack": 38500 },
        direct_gp_cost: 0,
        banked_gp_cost: 0,
        non_self_farmed_consumable_gp_cost: 6800,
        byproducts_produced: {},
        consumables: [],
        shared_stock_items: [],
        auto_eat_triggers_per_hr: 42.5,
        food_per_hr: 85,
        death_probability: 0,
        lethal_oneshot_warning: false,
        requirement_status: "Unlocked",
        stat_breakdown: buildStats(),
        loadout_used: profile.skill_loadouts["MelvorBase:Combat"]!,
        children: [],
      },
      displaced_farming_plots: [],
      displaced_ranching_lands: [],
      afk_schedule_report: null,
      warnings: [],
    };

    const combatLabTargets: CombatTarget[] = [];

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return syncStatus;
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: profile.id,
            name: profile.name,
            schema_version: 1,
            total_level: 185,
            is_demo: false,
            updated_at_epoch_ms: Date.now(),
          },
        ];
      }
      if (cmd === "load_profile") return profile;
      if (cmd === "start_chain_sim") {
        emitTauriEvent("sim:complete", {
          job_id: 77,
          trials_completed: 2000,
          report: chainReport,
        } satisfies SimCompletePayload);
        return { job_id: 77 };
      }
      if (cmd === "run_combat_lab") {
        const req = args.req as CombatLabRequest;
        combatLabTargets.push(req.target);
        return buildEnemyReport(req.target, profile.skill_loadouts["MelvorBase:Combat"]!);
      }
      if (cmd === "cancel_sim") return { channel: args.channel, new_generation: 2 };
      return null;
    });

    render(<App />);

    // Open Calculator, pick Goblin, then click Combat Lab button on the Goblin row
    await user.click(await screen.findByRole("tab", { name: /XP Calculator/i }));
    await user.click(await screen.findByRole("button", { name: /Plan an item/ }));
    const searchInput = await screen.findByRole("combobox", { name: /Search target/i });
    await user.click(searchInput);
    await user.type(searchInput, "Goblin");
    await user.click(await screen.findByRole("option", { name: /Goblin/i }));

    const combatLabBtn = await screen.findByRole("button", { name: /Open .* in Combat Lab|Combat Lab/i });
    await user.click(combatLabBtn);

    await waitFor(() => {
      expect(screen.getByRole("tab", { name: /Combat Lab/i })).toHaveAttribute(
        "aria-selected",
        "true",
      );
      expect(combatLabTargets.length).toBeGreaterThanOrEqual(1);
      expect(combatLabTargets[0]).toEqual({
        EnemyInArea: { enemy_id: "MelvorBase:Goblin", area_id: "MelvorBase:GoblinVillage" },
      });
      expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent(/NO DEATHS OBSERVED/i);
    });
  });

  it("renders Darkness as level with -5% per level penalty and keeps lethal Dungeon wave from being overwritten by non-lethal waves", async () => {
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const combatLoadout = profile.skill_loadouts["MelvorBase:Combat"]!;

    // Build a Dungeon report where Wave 1 is lethal (margin -10) and Wave 2 is non-lethal
    // (even with a smaller numeric margin -25), plus Wave 3 at exact equality enemyMaxHit === safeMaxHit (Safe).
    const dungeonWithLethalGuard: CombatLabReport = {
      ...buildDungeonReport(combatLoadout),
      dungeon_waves: [
        {
          wave_index: 0,
          enemy_id: "MelvorBase:Goblin",
          enemy_name: "Goblin",
          count: 1,
          encounter_summary: {
            ...buildEncounter("MelvorBase:Goblin", 250, 240, 240, true),
          },
        },
        {
          wave_index: 1,
          enemy_id: "MelvorBase:SkeletonKing",
          enemy_name: "Skeleton King",
          count: 1,
          encounter_summary: {
            ...buildEncounter("MelvorBase:SkeletonKing", 265, 240, 240, false),
          },
        },
        {
          wave_index: 2,
          enemy_id: "MelvorBase:Goblin",
          enemy_name: "Boundary Guard",
          count: 1,
          encounter_summary: {
            ...buildEncounter("MelvorBase:Goblin", 240, 240, 240, false),
          },
        },
      ],
    };

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "run_combat_lab") {
        const req = args.req as CombatLabRequest;
        if ("Dungeon" in req.target) {
          return dungeonWithLethalGuard;
        }
        return buildEnemyReport(req.target, combatLoadout);
      }
      return null;
    });

    // 1. Skeleton King appears in Dark Crypt (darkness: 15) -> must display "Darkness 15 (-75%)", NOT "Darkness 15%"
    const { rerender } = render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{
          EnemyInArea: { enemy_id: "MelvorBase:SkeletonKing", area_id: "MelvorBase:Crypt" },
        }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    const areaSelect = await screen.findByLabelText(/Combat area/i);
    expect(within(areaSelect).getByText(/Darkness 15 \(-75% w\/o Light\)/)).toBeInTheDocument();
    expect(within(areaSelect).queryByText(/Darkness 15%/)).not.toBeInTheDocument();

    // 2. Dungeon worst-wave comparator preserves Wave 1 (lethal) over Wave 2 (non-lethal),
    //    and Wave 3 (240 vs 240 exact equality) displays Safe rather than Lethal!
    rerender(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Dungeon: "MelvorBase:CryptDungeon" }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText(/Worst Wave: Wave 1 · Goblin/i)).toBeInTheDocument();
    });
    expect(screen.getByTestId("autoeat-status-badge")).toHaveTextContent(/HIT CAN BYPASS AUTO-EAT/i);
    const waveTable = screen.getByTestId("dungeon-waves-table");
    const boundaryRow = within(waveTable).getByText("Boundary Guard").closest("tr")!;
    expect(within(boundaryRow).getByText(/\+0 HP margin/i)).toBeInTheDocument();
  });

  it("caps high Darkness display at -100% w/o Light and renders post-Light Darkness Penalty, Protect Item, and Slayer effective costs", async () => {
    const baseCatalog = buildMockCatalog();
    const catalog: CatalogIndexDto = {
      ...baseCatalog,
      combat_areas: [
        ...baseCatalog.combat_areas,
        {
          id: "MelvorBase:DracolithCaverns",
          display_name: "Dracolith Caverns",
          icon_url: null,
          category: "DarkAreas",
          difficulty: "Hard",
          darkness: 83,
          enemies: ["MelvorBase:SkeletonKing"],
          unlock_requirements: [],
        },
      ],
      enemies: baseCatalog.enemies.map((e) =>
        e.id === "MelvorBase:SkeletonKing"
          ? { ...e, area_ids: ["MelvorBase:Crypt", "MelvorBase:DracolithCaverns"] }
          : e,
      ),
    };
    const profile = buildMockProfile(catalog);
    const combatLoadout = profile.skill_loadouts["MelvorBase:Combat"]!;

    const darkReport: CombatLabReport = {
      ...buildEnemyReport(
        {
          EnemyInArea: {
            enemy_id: "MelvorBase:SkeletonKing",
            area_id: "MelvorBase:DracolithCaverns",
          },
        },
        combatLoadout,
      ),
      encounter_summary: {
        ...buildEncounter("MelvorBase:SkeletonKing", 110, 240, 290, false),
        area_id: "MelvorBase:DracolithCaverns",
        player_snapshot: buildSnapshot({ darkness_penalty: 12 }),
        no_death_penalty: true,
      },
    };
    const slayerReport: CombatLabReport = {
      ...buildSlayerReport(combatLoadout),
      slayer_effective_block_cost: 450,
      slayer_effective_reroll_cost: 90,
      slayer_effective_extension_cost: 45,
      slayer_min_task_length: 12,
      slayer_max_task_length: 24,
    };

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "run_combat_lab") {
        const req = args.req as CombatLabRequest;
        if ("SlayerMaster" in req.target) {
          return slayerReport;
        }
        return darkReport;
      }
      return null;
    });

    const { rerender } = render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{
          EnemyInArea: {
            enemy_id: "MelvorBase:SkeletonKing",
            area_id: "MelvorBase:DracolithCaverns",
          },
        }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    const areaSelect = await screen.findByLabelText(/Combat area/i);
    expect(within(areaSelect).getByText(/Darkness 83 \(-100% w\/o Light\)/)).toBeInTheDocument();
    expect(within(areaSelect).queryByText(/-415%/)).not.toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByText(/Darkness Penalty:\s*-60%\s*Acc\/Eva/i)).toBeInTheDocument();
    });
    expect(screen.getByText(/Protect Item \(No Death Penalty\)/i)).toBeInTheDocument();

    rerender(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ SlayerMaster: "MelvorBase:BeginnerSlayerMaster" }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByText(/Block:\s*450\s*SC\s*·\s*Reroll:\s*90\s*SC\s*·\s*Extend:\s*45\s*SC\s*·\s*Len\s*12–24/i),
      ).toBeInTheDocument();
    });
  });

  it("Wave E2: clears fighting_slayer_task for Dungeons, ignores simulation cancelled errors, cancels when target clears to null, and renders Auto-Equip warnings banner", async () => {
    const user = userEvent.setup();
    const catalog = buildMockCatalog();
    const profile = buildMockProfile(catalog);
    const combatLoadout = profile.skill_loadouts["MelvorBase:Combat"]!;
    const combatRequests: CombatLabRequest[] = [];
    const pendingLab: { reject: ((err: Error) => void) | null } = { reject: null };
    let mode: "normal" | "hang" | "cancel_err" = "normal";

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "run_combat_lab") {
        const req = args?.req as CombatLabRequest;
        combatRequests.push(req);
        if (mode === "cancel_err") {
          return Promise.reject(new Error("simulation cancelled"));
        }
        if (mode === "hang") {
          return new Promise<CombatLabReport>((_resolve, reject) => {
            pendingLab.reject = reject;
          });
        }
        if ("Dungeon" in req.target) {
          return Promise.resolve(buildDungeonReport(combatLoadout));
        }
        return Promise.resolve(buildEnemyReport(req.target, combatLoadout));
      }
      if (cmd === "run_auto_equip") {
        const rec: AutoEquipResult = {
          goal: "BestCombatSafeAutoEat",
          skill_id: "MelvorBase:Combat",
          recommended_loadout: combatLoadout,
          active_set_bonuses: [],
          slot_diffs: [],
          baseline_xp_per_hr: 50000,
          baseline_net_gp_per_hr: 40000,
          baseline_actions_per_hr: 300,
          baseline_death_probability: 0.4,
          baseline_lethal_oneshot_warning: true,
          recommended_xp_per_hr: 50000,
          recommended_net_gp_per_hr: 40000,
          recommended_actions_per_hr: 300,
          recommended_death_probability: 0.25,
          recommended_lethal_oneshot_warning: true,
          delta_xp_per_hr: 0,
          delta_net_gp_per_hr: 0,
          delta_actions_per_hr: 0,
          delta_death_probability: -0.15,
          consumables_modified: false,
          candidates_evaluated: 10,
          warnings: ["No owned shield meets Auto-Eat DR threshold."],
        };
        return Promise.resolve(rec);
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve({ channel: args?.channel ?? "combat_lab", new_generation: 3 });
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{
          EnemyInArea: { enemy_id: "MelvorBase:Goblin", area_id: "MelvorBase:GoblinVillage" },
        }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(combatRequests).toHaveLength(1);
    });

    // Area fallback option uses "Default Area (Auto)", NOT "No Area Modifier"
    const areaSelect = screen.getByLabelText(/Combat area/i);
    expect(within(areaSelect).getByText("Default Area (Auto)")).toBeInTheDocument();
    expect(within(areaSelect).queryByText("No Area Modifier")).not.toBeInTheDocument();

    // Check "On Slayer Task" while on Enemy -> sends fighting_slayer_task: true
    await user.click(screen.getByLabelText(/On Slayer Task/i));
    await waitFor(() => {
      expect(combatRequests[combatRequests.length - 1].fighting_slayer_task).toBe(true);
    });

    // Switch to Dungeon -> MUST force fighting_slayer_task: false!
    rerender(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Dungeon: "MelvorBase:CryptDungeon" }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => {
      const last = combatRequests[combatRequests.length - 1];
      expect("Dungeon" in last.target).toBe(true);
      expect(last.fighting_slayer_task).toBe(false);
    });

    // Auto-Equip returning warnings + recommended_lethal_oneshot_warning renders amber warnings banner
    await user.click(screen.getByRole("button", { name: /Auto-Equip Safe Combat/i }));
    const warnBanner = await screen.findByTestId("auto-equip-warnings-banner");
    expect(within(warnBanner).getByText(/No owned shield meets Auto-Eat DR threshold/i)).toBeInTheDocument();
    expect(within(warnBanner).getByText(/A hit can bypass Auto-Eat with this loadout/i)).toBeInTheDocument();

    // "simulation cancelled" error is silently ignored (no red error alert)
    mode = "cancel_err";
    await user.click(screen.getByRole("button", { name: /^Simulate$/i }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: /^Simulate$/i })).toBeEnabled();
    });
    expect(screen.queryByText(/simulation cancelled/i)).not.toBeInTheDocument();

    // Start a hanging run, then clear selectedTarget to null -> cancels combat_lab & resets isRunning
    mode = "hang";
    rerender(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={{ Enemy: "MelvorBase:Goblin" }}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByRole("button", { name: /Simulating…/i })).toBeDisabled();
    });

    rerender(
      <CombatLabView
        catalog={catalog}
        profile={profile}
        syncStatus={null}
        previewLocked={false}
        trialDepth={2000}
        selectedTarget={null}
        onSelectTarget={vi.fn()}
        onChangeProfile={vi.fn()}
        onSaveProfile={vi.fn(async () => {})}
        onOpenCalculator={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "combat_lab" });
      expect(screen.getByRole("button", { name: /^Simulate$/i })).toBeDisabled();
    });
    expect(screen.queryByRole("button", { name: /Simulating…/i })).not.toBeInTheDocument();
    // Cleanly reject dangling promise (ignored via seq mismatch)
    pendingLab.reject?.(new Error("late failure"));
  });
});
