import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { CombatLabView } from "../features/combat/CombatLabView";
import { GuideResults } from "../features/planner/GuideResults";
import { RouteResults } from "../features/planner/RouteResults";
import { QuestsView } from "../features/quests/QuestsView";
import { MasteryRushPanel } from "../features/rankings/MasteryRushPanel";
import { RankingsView } from "../features/rankings/RankingsView";
import type { CombatSetup, GuideReport, GuideStrategy, PlannerReport, RoutePlan } from "../lib/planner";
import { clearSimCache } from "../lib/simCache";
import { resetSimScheduler } from "../lib/simScheduler";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  type AutoEquipResult,
  type CatalogIndexDto,
  type CombatLabReport,
  type ItemSummaryDto,
  type MasteryRushReport,
  type PlayerProfile,
  type QuestProgressionReport,
  type SkillRankingRow,
  type ThievingSafetyAdvisory,
} from "../lib/types";

const mockInvoke = vi.fn();
const mockListen = vi.fn();
const listeners = new Map<string, Set<(event: { payload: unknown }) => void>>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (event: string, cb: (ev: { payload: unknown }) => void) => {
    mockListen(event, cb);
    if (!listeners.has(event)) listeners.set(event, new Set());
    listeners.get(event)!.add(cb);
    return Promise.resolve(() => {
      listeners.get(event)?.delete(cb);
    });
  },
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

function emitEvent(event: string, payload: unknown) {
  for (const cb of listeners.get(event) ?? []) {
    cb({ payload });
  }
}

function makeItem(
  id: string,
  displayName: string,
  extra: Partial<ItemSummaryDto> = {},
): ItemSummaryDto {
  return {
    id,
    display_name: displayName,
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
    ...extra,
  };
}

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1024,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "wave5-md5",
      pck_entry_count: 200,
    },
    skills: [
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: null,
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Thieving",
        display_name: "Thieving",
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
        id: "MelvorBase:Slayer",
        display_name: "Slayer",
        icon_url: null,
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
    ],
    currencies: [
      {
        id: "MelvorBase:GP",
        display_name: "Gold",
        display_name_short: "GP",
        icon_url: null,
        display_priority: 0,
      },
    ],
    items: [
      makeItem("MelvorBase:BronzeSword", "Bronze Sword", {
        is_equipment: true,
        is_weapon: true,
        equipment_slot_type: "MelvorBase:Weapon",
      }),
      makeItem("MelvorBase:IronSword", "Iron Sword", {
        is_equipment: true,
        is_weapon: true,
        equipment_slot_type: "MelvorBase:Weapon",
      }),
      makeItem("MelvorBase:CopperOre", "Copper Ore"),
    ],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [],
    enemies: [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon_url: null,
        levels: { Attack: 5, Strength: 5, Defence: 5 },
        damage_type: "MelvorBase:Physical",
        element: null,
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
        category: "Combat",
        difficulty: null,
        darkness: 0,
        enemies: ["MelvorBase:Goblin"],
        unlock_requirements: [],
      },
    ],
    dungeons: [],
    slayer_masters: [],
    shop_categories: [],
    shop_purchases: [],
    quests: [],
    pets: [],
    mastery_guild_ranks: [
      {
        id: "MelvorBase:ThievingNovice",
        skill_id: "MelvorBase:Thieving",
        display_name: "Novice",
        point_percent_required: 0.25,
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
    attack_stances: [],
    weapon_types: [],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 0,
      live_items: 0,
      stripped_items: [],
      reachability_iterations: 0,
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

function makeZeroDist() {
  return { mean: 0, p50: 0, p10: 0, p90: 0, min: 0, max: 0, sample_count: 100, histogram: [] };
}

function makeCombatSnapshot(maxHit: number, maxHp: number) {
  return {
    combat_style: "Melee",
    attack_stance: "MelvorBase:Stab",
    element: "None",
    damage_type: "Physical",
    combat_level: 5,
    max_hitpoints: maxHp,
    max_ward: 0,
    base_max_ward: 0,
    armour: 5,
    base_armour: 5,
    attack_interval_ms: 2400,
    attack_interval_ticks: 48,
    base_max_hit: maxHit,
    max_hit: maxHit,
    min_hit: 1,
    accuracy_rating: 100,
    evasion_ratings: { Melee: 100 },
    power_ratings: { Melee: 100 },
    protection_ratings: {},
    lifesteal: 0,
    crit_chance: 0,
    crit_multiplier: 1.5,
    percent_damage_dealt: 0,
    percent_damage_taken: 0,
    attack_damage_negation_chance: 0,
    double_ward_damage_chance: 0,
    percent_attack_reflect: 0,
    darkness_penalty: 0,
  };
}

function makeCombatLabReport(): CombatLabReport {
  return {
    trials_completed: 100,
    target: { Enemy: "MelvorBase:Goblin" },
    loadout_used: createEmptySkillLoadout(),
    dungeon_waves: [],
    kills_per_hr: 120,
    dungeon_clears_per_hr: 0,
    slayer_coins_per_hr: 0,
    gross_loot_gp_per_hr: 1000,
    net_gp_per_hr: 1000,
    xp_per_hr: { "MelvorBase:Attack": 1500 },
    total_xp_per_hr: 1500,
    death_probability: 0,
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
    kills_per_hr_dist: makeZeroDist(),
    food_per_hr_dist: makeZeroDist(),
    net_gp_per_hr_dist: makeZeroDist(),
    final_stats: {
      global_stats: {},
      component_stats: {},
      auto_eat_threshold: { stat_key: "auto_eat_threshold", final_value: 40, contributions: [] },
      auto_eat_limit: { stat_key: "auto_eat_limit", final_value: 80, contributions: [] },
      auto_eat_efficiency: { stat_key: "auto_eat_efficiency", final_value: 100, contributions: [] },
      unmodeled_modifiers: [],
    },
    slayer_per_enemy: {},
    encounter_summary: {
      target_id: "MelvorBase:Goblin",
      area_id: "MelvorBase:GoblinVillage",
      player_snapshot: makeCombatSnapshot(15, 100),
      enemy_snapshot: makeCombatSnapshot(5, 50),
      player_hit_chance: 0.85,
      enemy_hit_chance: 0.5,
      player_resistance: 0.05,
      enemy_resistance: 0,
      player_effective_max_hit: 15,
      enemy_effective_max_hit: 5,
      enemy_worst_case_hit: 5,
      auto_eat_threshold_hp: 40,
      auto_eat_safe_max_hit: 40,
      lethal_oneshot_warning: false,
      spawn_interval_ms: 3000,
      spawn_interval_ticks: 60,
      combat_triangle_bonus_active: false,
      elemental_bonus_active: false,
      active_passives: [],
      active_area_effect_magnitude: 0,
    },
    window: {
      duration_hours: 1,
      average_kills: 120,
      average_clears: 0,
      average_food_consumed: 0,
      average_death_hours: null,
      hit_death_trials: 0,
      stalled_trials: 0,
      food_starting_quantity: null,
      food_depleted_trials: 0,
    },
  };
}

function makeGuideStrategy(
  label: string,
  phaseId: string,
  phaseTitle: string,
  totalHours: number,
  switches: number,
): GuideStrategy {
  return {
    label,
    is_preview: false,
    total_hours: totalHours,
    active_hours: totalHours,
    passive_hours: 0,
    route: {
      label,
      upgrades: [],
      hours: totalHours,
      p10: totalHours,
      p90: totalHours,
      completed: 5,
      trials: 5,
      manual_switches: switches,
      check_ins: 1,
      wait_hours: 0,
      setup_hours: 0,
      next_interaction_hours: totalHours,
      final_levels: { "MelvorBase:Mining": 10 },
      steps: [
        {
          skill_id: "MelvorBase:Mining",
          activity_id: "mine:copper",
          label: `Mine Copper (${label})`,
          start_hours: 0,
          finish_hours: totalHours,
          active_hours: totalHours,
          passive_hours: 0,
          wait_hours: 0,
          actions: 100,
          next_interaction_hours: totalHours,
          inputs: {},
          outputs: { "MelvorBase:CopperOre": 100 },
          leftovers: {},
          currencies_spent: {},
          currencies_gained: {},
          xp_by_skill: { "MelvorBase:Mining": 1000 },
          setup_key: "",
          bank_withdrawals: {},
          complete: true,
        },
      ],
      phases: [{ kind: "Execute", label: phaseTitle, start: 0, end: 1 }],
      buffers: [],
      crafts: [],
      warnings: [],
    },
    macro_phases: [
      {
        id: phaseId,
        title: phaseTitle,
        kind: "Execute",
        summary: phaseTitle,
        start_hours: 0,
        finish_hours: totalHours,
        duration_hours: totalHours,
        active_step_start: 0,
        active_step_end: 1,
        skills_advanced: { "MelvorBase:Mining": [1, 10] },
        target_checkpoints: {},
        unlocks_gained: [],
        passive_directives: [],
        synergies: [],
      },
    ],
    unlock_summary: [],
    passive_summary: [],
    synergy_highlights: [],
  };
}

function makeCombatSetup(label: string, feasible = true): CombatSetup {
  return {
    label,
    feasible,
    loadout: createEmptySkillLoadout(),
    validation: {
      trials: 5,
      deaths: feasible ? 0 : 3,
      hit_deaths: 0,
      food_deaths: 0,
      stalled: 0,
      depleted: 0,
      covered: feasible ? 5 : 2,
      coverage: feasible ? 1 : 0.4,
      coverage_low: feasible ? 0.9 : 0.1,
      coverage_high: feasible ? 1 : 0.7,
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
}

function makeCombatRoutePlan(setupLabel: string, hours = 2, switches = 1): RoutePlan {
  return {
    label: `Plan with ${setupLabel}`,
    upgrades: [],
    hours,
    p10: hours,
    p90: hours,
    completed: 5,
    trials: 5,
    manual_switches: switches,
    check_ins: 1,
    wait_hours: 0,
    setup_hours: 0,
    next_interaction_hours: hours,
    final_levels: { "MelvorBase:Attack": 10 },
    steps: [
      {
        skill_id: "MelvorBase:Combat",
        activity_id: "combat:goblin",
        label: setupLabel,
        start_hours: 0,
        finish_hours: hours,
        active_hours: hours,
        passive_hours: 0,
        wait_hours: 0,
        actions: 100,
        next_interaction_hours: hours,
        inputs: {},
        outputs: {},
        leftovers: {},
        currencies_spent: {},
        currencies_gained: {},
        xp_by_skill: { "MelvorBase:Attack": 1000 },
        setup_key: "",
        bank_withdrawals: {},
        complete: true,
      },
    ],
    phases: [{ kind: "Execute", label: setupLabel, start: 0, end: 1 }],
    buffers: [],
    crafts: [],
    warnings: [],
  };
}

describe("Wave 5 FE Views P1 Fixes", () => {
  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    listeners.clear();
    mockInvoke.mockReset();
    mockListen.mockReset();
  });

  it("Bug 1: CombatLabView Save Loadout to Profile clears savingAutoEquip even when onSaveProfile mutates profile/fingerprint before resolving", async () => {
    const catalog = makeCatalog();
    const initialProfile = createDefaultProfile("p-combat", "Fighter", catalog);
    const recommendedLoadout = {
      ...createEmptySkillLoadout(),
      equipment: { "MelvorBase:Weapon": "MelvorBase:IronSword" },
    };
    const autoEquipResult: AutoEquipResult = {
      goal: "BestCombatSafeAutoEat",
      skill_id: "MelvorBase:Combat",
      recommended_loadout: recommendedLoadout,
      active_set_bonuses: [],
      slot_diffs: [
        {
          category: "equipment",
          slot_id: "MelvorBase:Weapon",
          previous_item_id: null,
          recommended_item_id: "MelvorBase:IronSword",
        },
      ],
      baseline_xp_per_hr: 1000,
      baseline_net_gp_per_hr: 500,
      baseline_actions_per_hr: 100,
      baseline_death_probability: 0,
      baseline_lethal_oneshot_warning: false,
      recommended_xp_per_hr: 2000,
      recommended_net_gp_per_hr: 1000,
      recommended_actions_per_hr: 150,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_xp_per_hr: 1000,
      delta_net_gp_per_hr: 500,
      delta_actions_per_hr: 50,
      delta_death_probability: 0,
      consumables_modified: false,
      candidates_evaluated: 5,
      warnings: [],
    };
    const combatReport = makeCombatLabReport();

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_combat_lab") return combatReport;
      if (cmd === "run_auto_equip") return autoEquipResult;
      return null;
    });

    let resolveSave!: () => void;
    let saveCalls = 0;

    function StatefulHost() {
      const [profile, setProfile] = useState<PlayerProfile>(initialProfile);
      return (
        <CombatLabView
          catalog={catalog}
          profile={profile}
          syncStatus={null}
          previewLocked={false}
          trialDepth={2000}
          selectedTarget={{ Enemy: "MelvorBase:Goblin" }}
          onSelectTarget={vi.fn()}
          onChangeProfile={setProfile}
          onSaveProfile={async (next) => {
            saveCalls += 1;
            // Mimic App updating profile state BEFORE the async save promise settles,
            // which changes `fingerprint` and bumps `autoEquipSeqRef`.
            if (next) setProfile(next);
            await new Promise<void>((res) => {
              resolveSave = res;
            });
          }}
          onOpenCalculator={vi.fn()}
        />
      );
    }

    render(<StatefulHost />);

    const autoEquipBtn = await screen.findByRole("button", { name: /Auto-Equip Safe Combat/i });
    fireEvent.click(autoEquipBtn);

    const saveBtn = await screen.findByRole("button", { name: /Save Loadout to Profile/i });
    expect(saveBtn).not.toBeDisabled();

    fireEvent.click(saveBtn);
    await waitFor(() => expect(saveCalls).toBe(1));

    // Settle the save promise after fingerprint has already changed
    await act(async () => {
      resolveSave();
    });

    // Run Auto-Equip a second time: if savingAutoEquip were wedged true,
    // the button would be permanently disabled and say "Saving…"
    const recommendedLoadout2 = {
      ...createEmptySkillLoadout(),
      equipment: { "MelvorBase:Weapon": "MelvorBase:BronzeSword" },
    };
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "run_combat_lab") return combatReport;
      if (cmd === "run_auto_equip") {
        return { ...autoEquipResult, recommended_loadout: recommendedLoadout2 };
      }
      return null;
    });

    fireEvent.click(screen.getByRole("button", { name: /Auto-Equip Safe Combat/i }));
    const saveBtnAgain = await screen.findByRole("button", { name: /Save Loadout to Profile/i });
    expect(saveBtnAgain).not.toBeDisabled();
    expect(saveBtnAgain).toHaveTextContent("Save Loadout to Profile");
  });

  it("Bug 2: RankingsView clears stale Combat categoryFilter when switching Skill select to a skilling skill", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-rank", "Ranker", catalog);

    let jobId = 0;
    const combatRow: SkillRankingRow = {
      target: { Combat: { Enemy: "MelvorBase:Goblin" } },
      target_id: "MelvorBase:Goblin",
      display_name: "Goblin",
      skill_id: "MelvorBase:Combat",
      icon: "",
      requirement_status: "Unlocked",
      blocked_reason: null,
      true_net_gp_per_hr: 500,
      effective_target_xp_per_hr: 1200,
      total_combined_xp_per_hr: 1200,
      step_only_xp_per_hr: 1200,
      step_only_gp_per_hr: 500,
      kills_per_hr: 100,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      uses_bank_stock: false,
      drops: [],
      chain_steps: [],
      rank_score: 1200,
    };
    const miningRow: SkillRankingRow = {
      target: {
        SkillAction: {
          Mining: {
            recipe_id: "MelvorBase:MineCopper",
          },
        },
      },
      target_id: "MelvorBase:MineCopper",
      display_name: "Mine Copper Ore",
      skill_id: "MelvorBase:Mining",
      icon: "",
      requirement_status: "Unlocked",
      blocked_reason: null,
      true_net_gp_per_hr: 300,
      effective_target_xp_per_hr: 900,
      total_combined_xp_per_hr: 900,
      step_only_xp_per_hr: 900,
      step_only_gp_per_hr: 300,
      kills_per_hr: 0,
      death_probability: 0,
      lethal_oneshot_warning: false,
      active_hours: 1,
      passive_wall_hours: 0,
      afk_stall_warning: false,
      is_endless: true,
      uses_bank_stock: false,
      drops: [],
      chain_steps: [],
      rank_score: 900,
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") {
        jobId += 1;
        return { job_id: jobId };
      }
      return null;
    });

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(jobId).toBe(1));
    act(() => {
      emitEvent("rankings:complete", { job_id: 1, total_rows: 2, rows: [combatRow, miningRow] });
    });

    // Click "Combat Leveling (XP/hr)" preset which sets selectedSkillFilter="MelvorBase:Combat" & categoryFilter="Combat"
    fireEvent.click(screen.getByRole("button", { name: /Combat Leveling \(XP\/hr\)/i }));
    await waitFor(() => expect(jobId).toBe(2));
    act(() => {
      emitEvent("rankings:complete", { job_id: 2, total_rows: 1, rows: [combatRow] });
    });
    expect(screen.getByTestId("ranking-row-MelvorBase:Goblin")).toBeInTheDocument();

    // Switch Skill <select> to Mining -> categoryFilter must reset to "All" so Mining rows are NOT hidden
    const skillSelect = screen.getByLabelText("Filter by skill");
    fireEvent.change(skillSelect, { target: { value: "MelvorBase:Mining" } });

    await waitFor(() => expect(jobId).toBe(3));
    act(() => {
      emitEvent("rankings:complete", { job_id: 3, total_rows: 1, rows: [miningRow] });
    });

    const catGroup = screen.getByRole("group", { name: /Money guide categories/i });
    expect(within(catGroup).getByRole("button", { name: "All" })).toHaveAttribute("aria-pressed", "true");
    expect(within(catGroup).getByRole("button", { name: "Combat" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByTestId("ranking-row-MelvorBase:MineCopper")).toBeInTheDocument();
  });

  it("Bug 3: MasteryRushPanel renders ThievingAdvisoryBadge on bundled multi-task spots and stops click propagation", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-thiev", "Thief", catalog);

    const lethalAdvisory: ThievingSafetyAdvisory = {
      recipe_id: "MelvorBase:PickpocketMan",
      stealth: 10,
      perception: 40,
      success_chance: 0.45,
      min_success_threshold: 0.8,
      meets_threshold: false,
      stealth_needed_for_threshold: 35,
      stealth_needed_for_100: 60,
      levels_needed_for_threshold: 10,
      levels_needed_for_100: 25,
      max_damage: 50,
      damage_avoidance_chance: 0,
      stun_avoidance_chance: 0,
      max_hitpoints: 100,
      auto_eat_threshold_hp: 40,
      needs_food: true,
      lethal_oneshot_warning: true,
      food_equipped_name: null,
      estimated_food_per_hr: 20,
      damage_per_hr: 1000,
      summary_badge: "Lethal stun risk",
      suggestions: [
        {
          kind: "Gear",
          id: "MelvorBase:ThievingGloves",
          display_name: "Thieving Gloves",
          icon: null,
          flat_stealth: 25,
          percent_stealth: 0,
          damage_avoidance: 0,
          stun_avoidance: 0,
          estimated_stealth_gain: 25,
          owned: true,
          bank_quantity: 1,
          currently_equipped: false,
          status_label: "In bank",
        },
      ],
    };

    const secondAdvisory: ThievingSafetyAdvisory = {
      ...lethalAdvisory,
      stealth: 30,
      success_chance: 0.72,
      lethal_oneshot_warning: false,
      summary_badge: "Needs food (72%)",
    };

    const report: MasteryRushReport = {
      skill_id: "MelvorBase:Thieving",
      skill_name: "Thieving",
      starting_skill_level: 10,
      total_points: 100,
      earned_points: 0,
      earned_percent: 0,
      completed_task_count: 0,
      total_task_count: 4,
      has_saved_task_progress: false,
      target_rank: {
        id: "MelvorBase:ThievingNovice",
        display_name: "Novice",
        point_percent_required: 0.25,
        required_points: 25,
        unlocked: false,
        reward_summaries: [],
      },
      all_ranks: [],
      points_needed: 25,
      can_reach_target: true,
      total_rush_hours: 3,
      rush_points_gained: 25,
      recommended_steps: [
        // Bundle 1: 2 tasks sharing the SAME spot & SAME lethal advisory
        {
          task_id: "task-1",
          category_id: "cat-actions",
          title: "Pickpocket Man x50",
          category_name: "Actions",
          points: 5,
          current_progress: 0,
          target_progress: 50,
          remaining_progress: 50,
          status: "Ready",
          best_activity_name: "Man",
          best_activity_target: { SkillAction: { Thieving: { recipe_id: "MelvorBase:PickpocketMan" } } },
          detail: "Pickpocket Man",
          incremental_hours: 1,
          cumulative_hours: 1,
          cumulative_points: 5,
          hours_per_point: 0.2,
          progress_per_hour: 50,
          estimated_hours: 1,
          points_per_hour: 5,
          in_recommended_plan: true,
          includes_upstream_crafting: false,
          upstream_time_share: 0,
          thieving_advisory: lethalAdvisory,
        },
        {
          task_id: "task-2",
          category_id: "cat-loot",
          title: "Steal 100 Coins from Man",
          category_name: "Loot",
          points: 5,
          current_progress: 0,
          target_progress: 100,
          remaining_progress: 100,
          status: "Ready",
          best_activity_name: "Man",
          best_activity_target: { SkillAction: { Thieving: { recipe_id: "MelvorBase:PickpocketMan" } } },
          detail: "Pickpocket Man",
          incremental_hours: 0.5,
          cumulative_hours: 1.5,
          cumulative_points: 10,
          hours_per_point: 0.1,
          progress_per_hour: 200,
          estimated_hours: 0.5,
          points_per_hour: 10,
          in_recommended_plan: true,
          includes_upstream_crafting: false,
          upstream_time_share: 0,
          thieving_advisory: lethalAdvisory,
        },
        // Bundle 2: 2 tasks sharing the SAME spot with MIXED advisories
        {
          task_id: "task-3",
          category_id: "cat-actions",
          title: "Pickpocket Woman x50",
          category_name: "Actions",
          points: 5,
          current_progress: 0,
          target_progress: 50,
          remaining_progress: 50,
          status: "Ready",
          best_activity_name: "Woman",
          best_activity_target: { SkillAction: { Thieving: { recipe_id: "MelvorBase:PickpocketWoman" } } },
          detail: "Pickpocket Woman",
          incremental_hours: 0.8,
          cumulative_hours: 2.3,
          cumulative_points: 15,
          hours_per_point: 0.16,
          progress_per_hour: 62.5,
          estimated_hours: 0.8,
          points_per_hour: 6.25,
          in_recommended_plan: true,
          includes_upstream_crafting: false,
          upstream_time_share: 0,
          thieving_advisory: lethalAdvisory,
        },
        {
          task_id: "task-4",
          category_id: "cat-actions",
          title: "Pickpocket Woman x100",
          category_name: "Actions",
          points: 10,
          current_progress: 0,
          target_progress: 100,
          remaining_progress: 100,
          status: "Ready",
          best_activity_name: "Woman",
          best_activity_target: { SkillAction: { Thieving: { recipe_id: "MelvorBase:PickpocketWoman" } } },
          detail: "Pickpocket Woman",
          incremental_hours: 0.7,
          cumulative_hours: 3,
          cumulative_points: 25,
          hours_per_point: 0.07,
          progress_per_hour: 142.8,
          estimated_hours: 0.7,
          points_per_hour: 14.3,
          in_recommended_plan: true,
          includes_upstream_crafting: false,
          upstream_time_share: 0,
          thieving_advisory: secondAdvisory,
        },
      ],
      all_tasks: [],
    };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_mastery_rush") return report;
      return null;
    });

    const parentClickSpy = vi.fn();
    const openCalcSpy = vi.fn();

    render(
      <div onClick={parentClickSpy}>
        <MasteryRushPanel
          catalog={catalog}
          profile={profile}
          lockedSkillId="MelvorBase:Thieving"
          onOpenTargetInCalculator={openCalcSpy}
        />
      </div>,
    );

    const bundle1 = await screen.findByTestId("mastery-rush-bundle-1");
    const badgeBtn1 = within(bundle1).getByRole("button", { name: /Lethal stun risk/i });
    expect(badgeBtn1).toBeInTheDocument();

    // Expanding the advisory inside the bundle must NOT propagate clicks or navigate away
    fireEvent.click(badgeBtn1);
    expect(badgeBtn1).toHaveAttribute("aria-expanded", "true");
    expect(parentClickSpy).not.toHaveBeenCalled();
    expect(openCalcSpy).not.toHaveBeenCalled();

    // Bundle 2 has mixed advisories: both distinct warnings render on their sub-steps
    const bundle2 = screen.getByTestId("mastery-rush-bundle-2");
    expect(within(bundle2).getByRole("button", { name: /Lethal stun risk/i })).toBeInTheDocument();
    expect(within(bundle2).getByRole("button", { name: /Needs food \(72%\)/i })).toBeInTheDocument();
  });

  it("Bug 4: GuideResults resets phaseOpenOverrides across strategies and resets both phaseOpenOverrides and preferFewerSwitches on new guide", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-guide", "Planner", catalog);

    const makeGuide = (suffix: string): GuideReport => ({
      is_preview: false,
      elapsed_ms: 10,
      synergy_highlights: [],
      unlock_summary: [],
      shadow_price_top_items: [],
      targets: { "MelvorBase:Mining": 10 },
      already_complete: {},
      allow_sell_surplus: false,
      use_bank_stock: true,
      fastest: makeGuideStrategy(`Fastest ${suffix}`, "phase-shared", `Fast Phase ${suffix}`, 4, 3),
      fewer_switches: makeGuideStrategy(`AFK ${suffix}`, "phase-shared", `AFK Phase ${suffix}`, 5, 1),
    });

    const guideA = makeGuide("A");
    const guideB = makeGuide("B");
    const reportA: PlannerReport = {
      deep: true,
      evaluated: 2,
      validated: 5,
      fastest: null,
      fewer_switches: null,
      rejected: [],
      warnings: [],
      alternatives: [],
      combat: [],
      guide: guideA,
    };
    const reportB: PlannerReport = { ...reportA, guide: guideB };

    const { container, rerender } = render(
      <GuideResults
        catalog={catalog}
        profile={profile}
        report={reportA}
        guide={guideA}
        pinnedRecord={null}
        onReanchor={vi.fn()}
      />,
    );

    // Phase starts open by default; user collapses it
    const phaseDetails = container.querySelector("details.guide-phase") as HTMLDetailsElement;
    expect(phaseDetails.open).toBe(true);
    phaseDetails.open = false;
    fireEvent(phaseDetails, new Event("toggle"));
    expect((container.querySelector("details.guide-phase") as HTMLDetailsElement).open).toBe(false);

    // Re-render with SAME guide preserves user toggle
    rerender(
      <GuideResults
        catalog={catalog}
        profile={{ ...profile }}
        report={reportA}
        guide={guideA}
        pinnedRecord={null}
        onReanchor={vi.fn()}
      />,
    );
    expect((container.querySelector("details.guide-phase") as HTMLDetailsElement).open).toBe(false);

    // Switch to Fewer Switches strategy -> phaseOpenOverrides resets even though phase.id matches!
    const fewerBtn = screen.getByRole("button", { name: /Fewer Switches/i });
    fireEvent.click(fewerBtn);
    expect(fewerBtn).toHaveAttribute("aria-pressed", "true");
    expect((container.querySelector("details.guide-phase") as HTMLDetailsElement).open).toBe(true);

    // Collapse phase under Fewer Switches, then swap in a brand new guide (re-anchor / different guide)
    const afkDetails = container.querySelector("details.guide-phase") as HTMLDetailsElement;
    afkDetails.open = false;
    fireEvent(afkDetails, new Event("toggle"));
    expect((container.querySelector("details.guide-phase") as HTMLDetailsElement).open).toBe(false);

    rerender(
      <GuideResults
        catalog={catalog}
        profile={profile}
        report={reportB}
        guide={guideB}
        pinnedRecord={null}
        onReanchor={vi.fn()}
      />,
    );

    // Both preferFewerSwitches and phaseOpenOverrides reset cleanly for guideB
    expect(screen.getByRole("button", { name: /Fastest Leveling Guide/i })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: /Fewer Switches/i })).toHaveAttribute("aria-pressed", "false");
    expect((container.querySelector("details.guide-phase") as HTMLDetailsElement).open).toBe(true);
  });

  it("Bug 5: RouteResults resets/syncs rejectedOpen and CombatComparison open on in-place report and selection changes", () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-route", "Router", catalog);
    const setupA = makeCombatSetup("Setup A", true);
    const setupB = makeCombatSetup("Setup B", true);

    const report1: PlannerReport = {
      deep: false,
      evaluated: 1,
      validated: 5,
      fastest: null,
      fewer_switches: null,
      rejected: ["Missing level"],
      warnings: [],
      alternatives: [],
      combat: [setupA],
    };

    const { container, rerender } = render(
      <RouteResults catalog={catalog} profile={profile} report={report1} />,
    );

    const getRejectedDetails = () => {
      const summary = screen.getByText(/Requirements and rejected options/i);
      return summary.closest("details") as HTMLDetailsElement;
    };
    const getFightDetails = () =>
      Array.from(container.querySelectorAll("details.route-fight")) as HTMLDetailsElement[];

    // report1 has fastest=null -> rejectedOpen starts true, CombatComparison starts false
    expect(getRejectedDetails().open).toBe(true);
    expect(getFightDetails()[0].open).toBe(false);

    // User flips both manually
    getRejectedDetails().open = false;
    fireEvent(getRejectedDetails(), new Event("toggle"));
    getFightDetails()[0].open = true;
    fireEvent(getFightDetails()[0], new Event("toggle"));
    expect(getRejectedDetails().open).toBe(false);
    expect(getFightDetails()[0].open).toBe(true);

    // In-place update to report2: fastest selects Setup A, fewer_switches selects Setup B
    const report2: PlannerReport = {
      deep: true,
      evaluated: 4,
      validated: 5,
      fastest: makeCombatRoutePlan("Setup A", 2, 2),
      fewer_switches: makeCombatRoutePlan("Setup B", 2.05, 1),
      rejected: ["Skipped alt"],
      warnings: [],
      alternatives: [],
      combat: [setupA, setupB],
    };

    rerender(<RouteResults catalog={catalog} profile={profile} report={report2} />);

    // Default plan in report2 is fewer_switches (Setup B selected), fastest is non-null -> rejectedOpen false
    expect(getRejectedDetails().open).toBe(false);
    expect(getFightDetails()[0].open).toBe(false);
    expect(getFightDetails()[1].open).toBe(true);

    // Switch plan choice from Fewer switches to Fastest found -> selection flips to Setup A!
    fireEvent.click(screen.getByRole("button", { name: /Fastest found/i }));
    expect(getFightDetails()[0].open).toBe(true);
    expect(getFightDetails()[1].open).toBe(false);

    // In-place update to report3 where fastest becomes null again -> rejectedOpen resets to true, fight closes
    const report3: PlannerReport = {
      deep: true,
      evaluated: 2,
      validated: 5,
      fastest: null,
      fewer_switches: null,
      rejected: ["Blocked after profile change"],
      warnings: [],
      alternatives: [],
      combat: [setupA],
    };

    rerender(<RouteResults catalog={catalog} profile={profile} report={report3} />);
    expect(getRejectedDetails().open).toBe(true);
    expect(getFightDetails()[0].open).toBe(false);
  });

  it("Bug 6: QuestsView Quest Hero Quest Steps card renders 'ETA incomplete' instead of '0s' when step objectives are untimed", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("p-quest", "Quester", catalog);

    const questReport: QuestProgressionReport = {
      total_quests: 2,
      completed_quests: 0,
      in_progress_quests: 0,
      available_quests: 2,
      next_recommended_quest_id: "MelvorBase:UntimedStepQuest",
      quests: [
        {
          quest_id: "MelvorBase:UntimedStepQuest",
          display_name: "Untimed Step Quest",
          category_id: "MelvorBase:Act1",
          category_name: "Act 1",
          description: "Defeat an enemy you cannot hit yet",
          status: "Available",
          current_step_index: 0,
          total_steps: 1,
          prerequisite_quests: [],
          unmet_prerequisites: [],
          skill_requirements: [],
          custom_requirements: [],
          combat_advisories: [],
          thieving_advisories: [],
          steps: [
            {
              step_index: 0,
              step_id: "step-1",
              description: "Defeat the boss",
              completed: false,
              is_current: true,
              estimated_hours: 0,
              objectives: [
                {
                  kind: "Combat",
                  title: "Defeat Goblin",
                  detail: "0 DPS · ETA unavailable for current profile",
                  target_quantity: 10,
                  owned_in_bank: 0,
                  remaining_quantity: 10,
                  is_satisfied: false,
                  estimated_hours: 0,
                },
              ],
            },
          ],
          reward_items: [],
          reward_currencies: [],
          skill_prep_hours: 0,
          execution_hours: 0,
          total_estimated_hours: 0,
          timing_incomplete: true,
          ready_to_start: false,
          fast_path_tips: [],
        },
        {
          quest_id: "MelvorBase:SkillOnlyUntimedQuest",
          display_name: "Timed Steps Untimed Skill Quest",
          category_id: "MelvorBase:Act1",
          category_name: "Act 1",
          description: "Skill requirement untimed, steps fully timed",
          status: "Available",
          current_step_index: 0,
          total_steps: 1,
          prerequisite_quests: [],
          unmet_prerequisites: [],
          skill_requirements: [
            {
              skill_id: "MelvorBase:Mining",
              skill_name: "Mining",
              current_level: 1,
              required_level: 50,
              is_met: false,
              is_required: true,
              xp_needed: 100_000,
              best_method_xp_per_hr: 0,
              estimated_hours: 0,
            },
          ],
          custom_requirements: [],
          combat_advisories: [],
          thieving_advisories: [],
          steps: [
            {
              step_index: 0,
              step_id: "step-1",
              description: "Mine ore",
              completed: false,
              is_current: true,
              estimated_hours: 1.5,
              objectives: [
                {
                  kind: "Provide",
                  title: "Copper Ore",
                  detail: "Mine Copper Ore",
                  target_quantity: 50,
                  owned_in_bank: 0,
                  remaining_quantity: 50,
                  is_satisfied: false,
                  estimated_hours: 1.5,
                },
              ],
            },
          ],
          reward_items: [],
          reward_currencies: [],
          skill_prep_hours: 0,
          execution_hours: 1.5,
          total_estimated_hours: 1.5,
          timing_incomplete: true,
          ready_to_start: false,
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

    const questStepsLabel = await screen.findByText("Quest Steps");
    const questStepsCard = questStepsLabel.parentElement!;
    expect(within(questStepsCard).getByText("ETA incomplete")).toBeInTheDocument();
    expect(within(questStepsCard).queryByText("0s")).not.toBeInTheDocument();

    // Switching to the quest whose steps ARE timed (only skill prep is untimed) still shows "1h 30m"
    fireEvent.click(screen.getByRole("button", { name: /Timed Steps Untimed Skill Quest/i }));
    await waitFor(() => {
      const skillPrepCard = screen.getByText("Skill Prep").parentElement!;
      const stepsCard = screen.getByText("Quest Steps").parentElement!;
      expect(within(skillPrepCard).getByText("ETA incomplete")).toBeInTheDocument();
      expect(within(stepsCard).getByText("1h 30m")).toBeInTheDocument();
    });
  });
});
