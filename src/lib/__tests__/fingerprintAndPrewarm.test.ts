import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defaultHuntingLoadout } from "../hunting";
import { fastHash, sortedStrings, stableHash } from "../fingerprint";
import { rememberRoute, type PlannerGoal, type PlannerRequest, type PlannerSettings } from "../planner";
import { prewarmProfileCache } from "../prewarmCache";
import {
  buildMasteryRushCacheKey,
  buildPlannerCacheKey,
  buildProfileCatalogFingerprint,
  buildQuestProgressionCacheKey,
  buildRankingsCacheKey,
  buildRoiCacheKey,
  clearSimCache,
  createPrewarmKeyPlan,
  getCachedMasteryRush,
  initSimCachePersistence,
  setCachedMasteryRush,
} from "../simCache";
import { stableStringify } from "../stableStringify";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  type CatalogIndexDto,
  type PlayerProfile,
  type SkillRankingRow,
} from "../types";

const mockInvoke = vi.fn();
const mockListen = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

function buildRichCatalog(md5 = "fp_test_v1"): CatalogIndexDto {
  const skills = [
    "MelvorBase:Hunting",
    "MelvorBase:Crafting",
    "MelvorBase:Fishing",
    "MelvorBase:Thieving",
    "MelvorBase:Combat",
  ];
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 40_000_000,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: md5,
      pck_entry_count: 2200,
    },
    skills: skills.map((id) => ({
      id,
      display_name: id.split(":")[1],
      icon_url: "",
      category: id.endsWith("Combat") ? "Combat" : "Gathering",
      is_combat: id.endsWith("Combat"),
      requirements: [],
    })),
    items: [
      { id: "MelvorBase:JunkOut", display_name: "JunkOut", is_consumable: false } as CatalogIndexDto["items"][number],
      { id: "MelvorBase:GoalOut", display_name: "GoalOut", is_consumable: false } as CatalogIndexDto["items"][number],
      { id: "MelvorBase:ConsumableOut", display_name: "ConsumableOut", is_consumable: true } as CatalogIndexDto["items"][number],
      { id: "MelvorBase:RawInput", display_name: "RawInput", is_consumable: false } as CatalogIndexDto["items"][number],
    ],
    planner_output_only: ["MelvorBase:JunkOut", "MelvorBase:GoalOut", "MelvorBase:ConsumableOut"],
    statistic_inputs: {
      gates: {
        "MelvorBase:ItemsGained": ["MelvorBase:GateItem"],
        "MelvorBase:EnemiesKilled": ["MelvorBase:GateEnemy"],
      },
      mastery: {
        "MelvorBase:Hunting": {
          "MelvorBase:ItemsGained": ["MelvorBase:HuntTaskItem"],
          "MelvorBase:Hunted": ["MelvorBase:Stag"],
        },
        "MelvorBase:Crafting": {
          "MelvorBase:ItemsGained": ["MelvorBase:CraftTaskItem"],
        },
        "MelvorBase:Fishing": {},
        "MelvorBase:Thieving": {},
        "MelvorBase:Combat": {
          "MelvorBase:EnemiesKilled": ["MelvorBase:Dragon"],
        },
      },
    },
    mastery_guild_ranks: skills.map((skill_id, i) => ({
      id: `MelvorBase:Rank_${i}`,
      skill_id,
      display_name: `Rank ${i}`,
    })) as CatalogIndexDto["mastery_guild_ranks"],
    quests: [
      { id: "MelvorBase:Quest1", display_name: "Quest 1", category: null, step_count: 2, requirements: [] },
    ],
    unmodeled_schema_warnings: [],
  } as unknown as CatalogIndexDto;
}

function buildRichProfile(catalog: CatalogIndexDto): PlayerProfile {
  const p = createDefaultProfile("rich-hero", "Rich Hero", catalog);
  p.skills["MelvorBase:Hunting"] = { level: 82, xp: 2_500_000 };
  p.skills["MelvorBase:Crafting"] = { level: 74, xp: 1_100_000 };
  p.shop_purchases = { "MelvorBase:ShopB": 2, "MelvorBase:ShopA": 1 };
  p.completed_quests = ["MelvorBase:QuestZ", "MelvorBase:QuestA"];
  p.claimable_quests = ["MelvorBase:QuestY", "MelvorBase:QuestB"];
  p.active_quest_steps = { "MelvorBase:Quest1": 1 };
  p.mastery_guild_ranks = {
    "MelvorBase:Hunting": ["Rank2", "Rank1"],
    "MelvorBase:Crafting": ["Rank1"],
  };
  p.mastery_guild_task_progress = {
    "MelvorBase:Hunting": {
      TaskB: { progress: 12, completed: false, trigger_met: true },
      TaskA: { progress: 50, completed: true, trigger_met: true },
    },
    "MelvorBase:Crafting": {
      CraftTask: { progress: 4, completed: false, trigger_met: false },
    },
  };
  p.mastery_guild_bonuses = ["BonusZ", "BonusA"];
  p.owned_pets = ["PetB", "PetA"];
  p.equipped_items = { Head: 1 };
  p.equipped_toolbelt_items = { ToolA: 1 };
  p.discovered_items = ["MelvorBase:ItemZ", "MelvorBase:ItemA", "MelvorBase:ItemM"];
  p.item_statistics = {
    "MelvorBase:ItemsGained": {
      "MelvorBase:GateItem": 5,
      "MelvorBase:HuntTaskItem": 9,
      "MelvorBase:CraftTaskItem": 3,
      "MelvorBase:NoiseItem": 999,
    },
  };
  p.enemy_statistics = {
    "MelvorBase:EnemiesKilled": {
      "MelvorBase:GateEnemy": 10,
      "MelvorBase:Dragon": 22,
      "MelvorBase:NoiseMob": 400,
    },
  };
  p.hunting_animal_statistics = {
    "MelvorBase:Hunted": { "MelvorBase:Stag": 17, "MelvorBase:NoiseAnimal": 88 },
  };
  p.hunting_species_statistics = { Seen: { Rabbit: 3 } };
  p.simple_statistics = { Steps: 123 };
  p.hunting_unique_rare_species_found = 4;
  p.hunting_unique_collectables_found = 7;
  p.agility_shortcuts = ["ShortB", "ShortA"];
  p.active_agility_course = "Course1";
  p.active_agility_path = "Path1";
  p.unlocked_farming_plots = ["Plot2", "Plot1"];
  p.unlocked_ranching_lands = ["Land2", "Land1"];
  p.unlocked_ranching_enclosures = { Enc1: "Tier2" };
  p.thieving_distractions = ["DistB", "DistA"];
  p.thieving_heist_bonuses = ["HeistB", "HeistA"];
  p.preferred_sources = { "MelvorBase:PrefItem": "Recipe1" };
  p.keep_items = ["KeepB", "KeepA"];
  p.locked_bank_items = ["LockB", "LockA"];
  p.current_hp = 17;
  p.hunting_auto_swap = true;
  p.hunting_survey_blocked = true;
  p.bank_placeholders = ["ReservedB", "ReservedA"];
  p.owned_pool = {
    owned_items: ["MelvorBase:ItemC", "MelvorBase:ItemA"],
    bank_quantities: {
      "MelvorBase:JunkOut": 45,
      "MelvorBase:GoalOut": 12,
      "MelvorBase:ConsumableOut": 30,
      "MelvorBase:RawInput": 150,
    },
    consumable_quantities: { "MelvorBase:Potion1": 25 },
    currencies: { "MelvorBase:GP": 123456 },
  };
  const lo = createEmptySkillLoadout();
  lo.equipment.Body = "MelvorBase:BodyArmor";
  lo.potion = { item_id: "MelvorBase:Potion1", depletion_mode: "SelfSustain", enabled: true };
  p.skill_loadouts["MelvorBase:Hunting"] = lo;
  p.offline_cap_hours = 18;
  return p;
}

/** Direct reference implementation using legacy `fastHash(stableStringify(...))`. */
function referenceFingerprint(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  taskScope?: string | null,
  scheduleSensitive = true,
): string {
  const normalizedMasteryRanks: Record<string, string[]> = {};
  for (const [k, v] of Object.entries(profile.mastery_guild_ranks ?? {})) {
    normalizedMasteryRanks[k] = sortedStrings(v);
  }
  const payload = {
    v: 53,
    catalog: catalog?.fingerprint
      ? { namespace: catalog.namespace, ...catalog.fingerprint }
      : catalog
        ? fastHash(stableStringify(catalog))
        : null,
    profile: {
      id: profile.id,
      gamemode: profile.gamemode,
      health: profile.current_hp ?? null,
      bankPlaceholders: sortedStrings(profile.bank_placeholders),
      huntAutoSwap: profile.hunting_auto_swap ?? false,
      huntSurveyBlocked: profile.hunting_survey_blocked ?? false,
      schema: profile.schema_version,
      skills: profile.skills,
      shop: profile.shop_purchases,
      quests: sortedStrings(profile.completed_quests),
      ...(profile.claimable_quests?.length
        ? { claimableQuests: sortedStrings(profile.claimable_quests) }
        : {}),
      ...(profile.active_quest_step_progress &&
      Object.keys(profile.active_quest_step_progress).length > 0
        ? { questStepProgress: profile.active_quest_step_progress }
        : {}),
      questSteps: profile.active_quest_steps,
      mgRanks: normalizedMasteryRanks,
      mgTasks:
        taskScope === undefined
          ? profile.mastery_guild_task_progress ?? null
          : taskScope === null
            ? null
            : profile.mastery_guild_task_progress?.[taskScope] ?? null,
      mgBonuses: sortedStrings(profile.mastery_guild_bonuses),
      pets: sortedStrings(profile.owned_pets),
      eq: profile.equipped_items,
      tb: profile.equipped_toolbelt_items,
      discovered: sortedStrings(profile.discovered_items),
      itemStats: profile.item_statistics ?? null,
      enemyStats: profile.enemy_statistics ?? null,
      dungeonStats: profile.dungeon_statistics ?? null,
      slayerStats: profile.slayer_master_statistics ?? null,
      agilityCourseStats: profile.agility_course_statistics ?? null,
      astroEventStats: profile.astrology_event_statistics ?? null,
      huntAnimalStats: profile.hunting_animal_statistics ?? null,
      huntSpeciesStats: profile.hunting_species_statistics ?? null,
      farmRecipeStats: profile.farming_recipe_statistics ?? null,
      currencyStats: profile.currency_statistics ?? null,
      ranchAnimalStats: profile.ranching_animal_statistics ?? null,
      simpleStats: profile.simple_statistics ?? null,
      huntRareFound: profile.hunting_unique_rare_species_found ?? 0,
      huntCollectablesFound: profile.hunting_unique_collectables_found ?? 0,
      overgrowth: profile.woodcutting_overgrowth ?? {},
      huntJournal: profile.hunting_journal,
      huntConfigs: profile.hunting_animal_configs ?? {},
      huntSelected: profile.hunting_selected_animal ?? null,
      agilityTech: profile.agility_techniques,
      agilityShortcuts: sortedStrings(profile.agility_shortcuts),
      agilityCourse: profile.active_agility_course ?? null,
      agilityPath: profile.active_agility_path ?? null,
      astro: profile.astrology_constellations,
      astroEv: profile.active_astrology_bonus_event ?? null,
      rareEv: profile.active_rare_bonus_events ?? null,
      rareTimer: profile.rare_bonus_timer_ticks ?? null,
      farmPlots: sortedStrings(profile.unlocked_farming_plots),
      ranchLands: sortedStrings(profile.unlocked_ranching_lands),
      ranchEnc: profile.unlocked_ranching_enclosures,
      thievDist: sortedStrings(profile.thieving_distractions),
      thievHeist: sortedStrings(profile.thieving_heist_bonuses),
      prefSources: profile.preferred_sources,
      keepItems: sortedStrings(profile.keep_items),
      demo: profile.is_demo,
      ownedPool: {
        owned_items: sortedStrings(profile.owned_pool?.owned_items),
        bank_quantities: profile.owned_pool?.bank_quantities ?? {},
        consumable_quantities: profile.owned_pool?.consumable_quantities ?? {},
        currencies: profile.owned_pool?.currencies ?? {},
      },
      loadouts: profile.skill_loadouts,
      locks: sortedStrings(profile.locked_bank_items),
      slayer: profile.slayer_preferences,
      slayerExtended: sortedStrings(profile.slayer_current_task_extended ?? []),
      farming: profile.farming,
      ranching: profile.ranching,
      afk: profile.afk_schedule,
      offlineCap: profile.offline_cap_hours ?? null,
      weather: profile.time_weather,
    },
  };
  const {
    schema,
    gamemode,
    shop,
    loadouts,
    eq,
    tb,
    afk,
    offlineCap,
    weather,
    mgRanks,
    mgTasks,
    mgBonuses,
    locks,
  } = payload.profile;
  const compatible = fastHash(
    stableStringify({
      catalog: payload.catalog,
      schema,
      gamemode,
      health: profile.current_hp ?? null,
      shop,
      loadouts,
      eq,
      tb,
      weather,
      mgRanks,
      mgTasks,
      mgBonuses,
      overgrowth: payload.profile.overgrowth,
      schedule: scheduleSensitive ? { afk, offlineCap } : undefined,
      locks,
    }),
  );
  return `${fastHash(stableStringify(payload))}.${compatible}`;
}

describe("Streaming Fingerprint, Prewarm Key Plan & Cache Accuracy", () => {
  beforeEach(() => {
    clearSimCache();
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockListen.mockResolvedValue(() => {});
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    clearSimCache();
  });

  it("stableHash matches fastHash(stableStringify(v)) bit-for-bit across all JS edge cases", () => {
    const cases: unknown[] = [
      null,
      undefined,
      true,
      false,
      0,
      -0,
      42,
      -3.14159,
      1e25,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      Number.NEGATIVE_INFINITY,
      "",
      "MelvorBase:StagHide",
      'quote " and backslash \\ and tab\tand newline\n and null\0 and ctrl\x1f',
      "unicode café 日本語 \u2028 \u2029 🔥🛡️",
      [],
      [1, undefined, null, "a", { z: 1, a: undefined, b: [true, false] }],
      { "10": "ten", "2": "two", "1": "one", a: undefined, b: { y: -0, x: "hi" } },
    ];
    for (const c of cases) {
      expect(stableHash(c)).toBe(fastHash(stableStringify(c)));
    }
  });

  it("matches reference fingerprint and prewarm key plan 100% bit-for-bit across rich, partial, and edge catalogs", () => {
    const catalog = buildRichCatalog();
    const profile = buildRichProfile(catalog);

    // Unprojected fingerprint parity across scopes and schedule sensitivity
    for (const taskScope of [undefined, null, "MelvorBase:Hunting", "MelvorBase:Fishing", "Unknown"]) {
      for (const scheduleSensitive of [true, false]) {
        expect(buildProfileCatalogFingerprint(profile, catalog, taskScope, scheduleSensitive)).toBe(
          referenceFingerprint(profile, catalog, taskScope, scheduleSensitive),
        );
      }
    }

    // Minimal partial profile with undefined fields
    const sparse = {
      id: "sparse",
      schema_version: profile.schema_version,
    } as unknown as PlayerProfile;
    expect(buildProfileCatalogFingerprint(sparse, null)).toBe(referenceFingerprint(sparse, null));
    expect(buildProfileCatalogFingerprint(sparse, catalog, null, false)).toBe(
      referenceFingerprint(sparse, catalog, null, false),
    );

    // Fingerprintless catalog parity
    const fpLess = { ...catalog, fingerprint: null };
    expect(buildProfileCatalogFingerprint(profile, fpLess)).toBe(
      referenceFingerprint(profile, fpLess),
    );

    // Prewarm key plan vs standalone key builders parity across all request types
    catalog.statistic_inputs!.unreferenced_activity_timers = ["MelvorBase:HuntingTotalTimeSpent"];
    profile.simple_statistics!["MelvorBase:HuntingTotalTimeSpent"] = 600_000;
    const plan = createPrewarmKeyPlan(profile, catalog);
    const rankReqs = [
      { profile, skill_id: "MelvorBase:Combat", objective: "EffectiveTargetXpPerHr" as const, use_bank_stock: true, schedule_aware: false, include_craft_ups: false },
      { profile, skill_id: null, objective: "TrueNetGpPerHr" as const, use_bank_stock: true, schedule_aware: false },
      { profile, skill_id: null, objective: "TrueNetGpPerHr" as const, use_bank_stock: false, schedule_aware: true },
    ];
    for (const req of rankReqs) {
      expect(plan.buildRankingsCacheKey(req)).toBe(buildRankingsCacheKey(req, catalog));
    }

    for (const skill_id of ["MelvorBase:Hunting", "MelvorBase:Crafting", "MelvorBase:Fishing", "MelvorBase:Thieving", "MelvorBase:Combat", "Unknown"]) {
      const req = { profile, skill_id, use_bank_stock: true, include_locked: true, min_thieving_success_chance: 0.85 };
      expect(plan.buildMasteryRushCacheKey(req)).toBe(buildMasteryRushCacheKey(req, catalog));
    }

    expect(plan.buildQuestProgressionCacheKey(true, 0.85)).toBe(
      buildQuestProgressionCacheKey(profile, catalog, true, 0.85),
    );

    const override = createEmptySkillLoadout();
    override.equipment.Weapon = "MelvorBase:JunkOut";
    const goals: PlannerGoal[] = [
      { Item: { item_id: "MelvorBase:GoalOut", quantity: 10, final_bank: true } },
      { Item: { item_id: "MelvorBase:RawInput", quantity: 10, final_bank: true } },
      { Level: { skill_id: "MelvorBase:Crafting", level: 99 } },
      { Mastery: { skill_id: "MelvorBase:Hunting" } },
      { Mastery: { skill_id: "MelvorBase:Fishing" } },
      { Combat: { target: { Enemy: "MelvorBase:Dragon" }, loadout_override: override } },
      { Next: {} },
    ];
    for (const goal of goals) {
      for (const deep of [false, true]) {
        const req: PlannerRequest = {
          profile,
          goal,
          max_upgrades: 2,
          excluded_skills: [],
          setup_hours: 8,
          deep,
        };
        expect(plan.buildPlannerCacheKey(req)).toBe(buildPlannerCacheKey(req, catalog));
      }
    }

    const roiTargets = [
      { Item: { item_id: "MelvorBase:JunkOut" } },
      { Item: { item_id: "MelvorBase:RawInput" } },
      { Passive: { Ranching: { animal_id: "Cow", target_item_id: "MelvorBase:GoalOut" } } },
      { SkillAction: { Fishing: { recipe_id: "Pond", priority_product_id: "MelvorBase:JunkOut" } } },
      { Combat: { Enemy: "MelvorBase:Dragon" } },
    ] as const;
    for (const target of roiTargets) {
      const req = { profile, target, objective: "TrueNetGpPerHr" as const, use_bank_stock: true };
      expect(plan.buildRoiCacheKey(req)).toBe(buildRoiCacheKey(req, catalog));
    }
  });

  it("invalidates funded routes when a supplier's task progress or statistics change", () => {
    const catalog = buildRichCatalog();
    const profile = buildRichProfile(catalog);
    const keys = () => {
      const goals: PlannerGoal[] = [
        { Level: { skill_id: "MelvorBase:Crafting", level: 30 } },
        { Mastery: { skill_id: "MelvorBase:Crafting" } },
        { Item: { item_id: "MelvorBase:RawInput", quantity: 5, final_bank: true } },
      ];
      const prewarm = createPrewarmKeyPlan(profile, catalog);
      return goals.map(goal => {
        const request = { profile, goal, max_upgrades: 2, setup_hours: 2, excluded_skills: [], deep: true };
        const key = buildPlannerCacheKey(request, catalog);
        expect(prewarm.buildPlannerCacheKey(request)).toBe(key);
        return key;
      });
    };
    const before = keys();
    profile.mastery_guild_task_progress!["MelvorBase:Hunting"].TaskB.progress++;
    const progressed = keys();
    profile.item_statistics!["MelvorBase:ItemsGained"]["MelvorBase:HuntTaskItem"] = 888;
    const credited = keys();
    before.forEach((key, i) => {
      expect(progressed[i]).not.toBe(key);
      expect(credited[i]).not.toBe(progressed[i]);
    });
  });

  it("uses only the requested animal's imported setup unless the user edited the kit", () => {
    const catalog = buildRichCatalog();
    const profile = buildRichProfile(catalog);
    catalog.hunting_animals = ["Rabbit", "Bird"].map(id => ({
      id, display_name: id, location: "Forest", preferred_bait: id + "Bait",
      icon_url: null, log_to_journal: true, enable_trapless: false, trap_type: id, requirements: [],
    }));
    profile.hunting_selected_animal = "Rabbit";
    profile.hunting_animal_configs = {
      Rabbit: { selected_trap: "Snare", use_bait: false, trapless_enabled: false },
      Bird: { selected_trap: "Net", use_bait: true, trapless_enabled: false },
    };
    const kit = profile.skill_loadouts["MelvorBase:Hunting"] = createEmptySkillLoadout();
    kit.trap = { item_id: "Snare", enabled: true, depletion_mode: "Deplete" };
    kit.equipment.Head = "HunterHat";
    const bird = defaultHuntingLoadout(catalog, profile, "Bird");
    expect(bird.trap?.item_id).toBe("Net");
    expect(bird.bait?.item_id).toBe("BirdBait");
    expect(bird.equipment.Head).toBe("HunterHat");
    expect(kit.trap.item_id).toBe("Snare");
    kit.trap.quantity_override = 10;
    expect(defaultHuntingLoadout(catalog, profile, "Bird")).toBe(kit);
  });

  it("never misses in-place mutations to bank, skills, buffs, gear, conditions, animal stock, time, schedule, shop or catalog", () => {
    const catalog = buildRichCatalog();
    const profile = buildRichProfile(catalog);

    const captureRankKey = () =>
      buildRankingsCacheKey({ profile, use_bank_stock: true, schedule_aware: true }, catalog);
    const captureMasteryKey = (skill_id: string) =>
      buildMasteryRushCacheKey({ profile, skill_id, use_bank_stock: true }, catalog);

    const assertInvalidates = (label: string, mutate: () => void, keyFn = captureRankKey) => {
      const before = keyFn();
      const beforePlan = createPrewarmKeyPlan(profile, catalog).buildRankingsCacheKey({
        profile,
        use_bank_stock: true,
        schedule_aware: true,
      });
      mutate();
      const after = keyFn();
      const afterPlan = createPrewarmKeyPlan(profile, catalog).buildRankingsCacheKey({
        profile,
        use_bank_stock: true,
        schedule_aware: true,
      });
      expect(after, `mutation should invalidate key: ${label}`).not.toBe(before);
      if (keyFn === captureRankKey) {
        expect(afterPlan, `prewarm plan should match standalone after: ${label}`).toBe(after);
        expect(afterPlan, `prewarm plan should invalidate after: ${label}`).not.toBe(beforePlan);
      }
    };

    const prior = buildProfileCatalogFingerprint(profile, catalog).split(".")[1];
    assertInvalidates("hunter defaults", () => { profile.hunting_selected_animal = "Stag"; });
    assertInvalidates("animal config", () => {
      profile.hunting_animal_configs = { Stag: { selected_trap: "Net", use_bait: true, trapless_enabled: false } };
    });
    assertInvalidates("rare tick", () => { profile.rare_bonus_timer_ticks = { Mining: 12 }; });
    assertInvalidates("extended Slayer assignment", () => { profile.slayer_current_task_extended = ["Easy"]; });
    assertInvalidates("remaining bush charges", () => {
      profile.woodcutting_overgrowth = { "MelvorBase:FlaxBush": { "MelvorBase:BushOvergrowth": 3 } };
    });
    expect(buildProfileCatalogFingerprint(profile, catalog).split(".")[1]).not.toBe(prior);

    // Bank (non-output-only stock, consumables, currencies, locks, owned items)
    assertInvalidates("bank raw input", () => {
      profile.owned_pool.bank_quantities["MelvorBase:RawInput"] += 1;
    });
    assertInvalidates("bank consumable", () => {
      profile.owned_pool.consumable_quantities["MelvorBase:Potion1"] += 5;
    });
    assertInvalidates("currency", () => {
      profile.owned_pool.currencies["MelvorBase:GP"] += 100;
    });
    assertInvalidates("locked bank items", () => {
      profile.locked_bank_items = [...(profile.locked_bank_items ?? []), "MelvorBase:RawInput"];
    });
    assertInvalidates("owned_items", () => {
      profile.owned_pool.owned_items.push("MelvorBase:NewOwned");
    });

    // Skills
    assertInvalidates("skill level", () => {
      profile.skills["MelvorBase:Hunting"].level += 1;
    });
    assertInvalidates("skill xp", () => {
      profile.skills["MelvorBase:Hunting"].xp += 500;
    });

    // Buffs (mastery bonuses, pets, astrology, rare events, agility, thieving)
    assertInvalidates("mastery bonus", () => {
      profile.mastery_guild_bonuses.push("MelvorBase:SpeedBonus");
    });
    assertInvalidates("owned pet", () => {
      profile.owned_pets.push("MelvorBase:NewPet");
    });
    assertInvalidates("astrology constellation", () => {
      profile.astrology_constellations["MelvorBase:Const1"] = { discovered: true, nodes: { N1: 3 } } as never;
    });
    assertInvalidates("active astrology bonus event", () => {
      profile.active_astrology_bonus_event = { event_id: "Evt1", remaining_secs: 300 } as never;
    });
    assertInvalidates("active rare bonus event", () => {
      profile.active_rare_bonus_events = { Rare1: { remaining_secs: 120 } } as never;
    });
    assertInvalidates("agility course", () => {
      profile.active_agility_course = "Course2";
    });
    assertInvalidates("thieving heist bonus", () => {
      profile.thieving_heist_bonuses.push("HeistC");
    });

    // Gear & loadouts
    assertInvalidates("equipped item", () => {
      profile.equipped_items["Weapon"] = 2;
    });
    assertInvalidates("toolbelt item", () => {
      profile.equipped_toolbelt_items["ToolB"] = 1;
    });
    assertInvalidates("skill loadout", () => {
      profile.skill_loadouts["MelvorBase:Hunting"].equipment.Cape = "MelvorBase:Cape1";
    });

    // Conditions (quests, discoveries, gated stats, skill task stats)
    assertInvalidates("claimable quest", () => {
      profile.claimable_quests!.push("MelvorBase:QuestReady");
    });
    assertInvalidates("completed quest", () => {
      profile.completed_quests.push("MelvorBase:QuestNew");
    });
    assertInvalidates("discovered item", () => {
      profile.discovered_items.push("MelvorBase:DiscoveredNew");
    });
    assertInvalidates("gated item statistic", () => {
      profile.item_statistics["MelvorBase:ItemsGained"]["MelvorBase:GateItem"] += 1;
    });
    assertInvalidates(
      "hunting mastery task statistic",
      () => {
        profile.hunting_animal_statistics["MelvorBase:Hunted"]["MelvorBase:Stag"] += 1;
      },
      () => captureMasteryKey("MelvorBase:Hunting"),
    );

    // Animal stock & farming state
    assertInvalidates("ranching animal stock", () => {
      profile.ranching = {
        ...profile.ranching,
        enclosures: { Enc1: { animal_id: "Cow", count: 5 } },
      } as never;
    });
    profile.ranching.snapshot = {
      maintenance_ticks: null,
      food_ticks: null,
      product_ticks: 86,
      treat_ticks: null,
      lands: {},
    };
    assertInvalidates("ranching production timer", () => {
      profile.ranching.snapshot!.product_ticks = 87;
    });
    assertInvalidates("farming plot assignment", () => {
      profile.farming = {
        ...profile.farming,
        default_compost_item: "MelvorBase:Compost",
      } as never;
    });

    // Time & weather
    assertInvalidates("time_weather", () => {
      profile.time_weather = { Pinned: { day_segment: "Night", weather_type: "Storm" } };
    });

    // Schedule
    assertInvalidates("afk_schedule", () => {
      profile.afk_schedule = { Repeating: [3, 9] };
    });
    assertInvalidates("offline_cap_hours", () => {
      profile.offline_cap_hours = 24;
    });

    // Shop purchases
    assertInvalidates("shop_purchases", () => {
      profile.shop_purchases["MelvorBase:ShopA"] += 1;
    });

    // Game catalog in-place mutations (fingerprint, planner_output_only push/replace, items push)
    assertInvalidates("catalog fingerprint", () => {
      catalog.fingerprint = { ...catalog.fingerprint!, melvor_base_md5: "fp_test_v2" };
    });
    assertInvalidates("same-size output list substitution", () => {
      catalog.planner_output_only![1] = "MelvorBase:NewOut";
    });
    assertInvalidates("existing output becomes a consumable", () => {
      catalog.items[0].is_consumable = true;
    });
    assertInvalidates("catalog planner_output_only in-place push", () => {
      catalog.planner_output_only!.push("MelvorBase:RawInput");
    });
    assertInvalidates("catalog items in-place push making RawInput consumable", () => {
      catalog.items.push({
        id: "MelvorBase:RawInput",
        display_name: "RawInput",
        is_consumable: true,
      } as CatalogIndexDto["items"][number]);
    });
  });

  it("coalesces rapid Tauri disk persistence writes without losing entries or breaking clear ordering", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    let releaseFirstWrite!: () => void;
    const savedPayloads: string[] = [];
    const deletedBuckets: string[] = [];

    mockInvoke.mockImplementation((cmd: string, args: { bucket?: string; payload?: string }) => {
      if (cmd === "load_sim_cache_bucket") return Promise.resolve(null);
      if (cmd === "save_sim_cache_bucket") {
        savedPayloads.push(args.payload ?? "");
        if (savedPayloads.length === 1) {
          return new Promise<void>((resolve) => {
            releaseFirstWrite = resolve;
          });
        }
        return Promise.resolve();
      }
      if (cmd === "delete_sim_cache_bucket") {
        deletedBuckets.push(args.bucket ?? "");
        return Promise.resolve();
      }
      return Promise.resolve(null);
    });

    await initSimCachePersistence();
    const catalog = buildRichCatalog();
    const profile = buildRichProfile(catalog);
    const makeReport = (skill_id: string) => ({ skill_id } as never);

    const k1 = buildMasteryRushCacheKey({ profile, skill_id: "MelvorBase:Hunting" }, catalog);
    const k2 = buildMasteryRushCacheKey({ profile, skill_id: "MelvorBase:Crafting" }, catalog);
    const k3 = buildMasteryRushCacheKey({ profile, skill_id: "MelvorBase:Fishing" }, catalog);
    const k4 = buildMasteryRushCacheKey({ profile, skill_id: "MelvorBase:Thieving" }, catalog);

    const stringifySpy = vi.spyOn(JSON, "stringify");
    setCachedMasteryRush(k1, profile.id, makeReport("MelvorBase:Hunting"));
    await vi.waitFor(() => expect(savedPayloads).toHaveLength(1));

    // Burst 3 more writes while write #1 is still in flight -> lazy incremental serialization on ONE follow-up write (never re-stringifies k1)!
    const stringifyBeforeBurst = stringifySpy.mock.calls.length;
    setCachedMasteryRush(k2, profile.id, makeReport("MelvorBase:Crafting"));
    setCachedMasteryRush(k3, profile.id, makeReport("MelvorBase:Fishing"));
    setCachedMasteryRush(k4, profile.id, makeReport("MelvorBase:Thieving"));
    expect(stringifySpy.mock.calls.length).toBe(stringifyBeforeBurst);

    releaseFirstWrite();
    await vi.waitFor(() => expect(savedPayloads).toHaveLength(2));
    expect(stringifySpy.mock.calls.length).toBe(stringifyBeforeBurst + 3);
    stringifySpy.mockRestore();

    const finalEntries = JSON.parse(savedPayloads[1]) as Array<{ key: string }>;
    expect(finalEntries.map((e) => e.key)).toEqual([k1, k2, k3, k4]);
    expect(getCachedMasteryRush(k4)?.value).toEqual({ skill_id: "MelvorBase:Thieving" });

    clearSimCache();
    await vi.waitFor(() =>
      expect(deletedBuckets.some((b) => b.endsWith("_mastery"))).toBe(true),
    );
  });

  it("prewarmProfileCache reuses key plan cleanly on warm hits and refreshes after in-place save import updates", async () => {
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => storage.set(k, v),
      removeItem: (k: string) => storage.delete(k),
    });

    const catalog = buildRichCatalog();
    const profile = buildRichProfile(catalog);
    const routeSettings: PlannerSettings = {
      goal: { Item: { item_id: "MelvorBase:GoalOut", quantity: 20, final_bank: true } },
      max_upgrades: 1,
      excluded_skills: [],
      setup_hours: 4,
    };
    rememberRoute(profile.id, routeSettings);

    const sampleRow = {
      target: { Item: { item_id: "MelvorBase:JunkOut" } },
      skill_id: "MelvorBase:Hunting",
      target_id: "MelvorBase:JunkOut",
      display_name: "JunkOut",
      icon: "",
      requirement_status: "Unlocked",
      true_net_gp_per_hr: 10000,
    } as unknown as SkillRankingRow;

    mockInvoke.mockImplementation(async (cmd: string, args: { req?: { skill_id?: string } }) => {
      if (cmd === "prewarm_skill_rankings") return [sampleRow];
      if (cmd === "prewarm_upgrade_roi") return { entries: [] };
      if (cmd === "prewarm_mastery_rush") return { skill_id: args.req?.skill_id ?? "MelvorBase:Hunting" };
      if (cmd === "prewarm_quest_progression") return { quests: [] };
      if (cmd === "plan_route") return { rejected: [], fastest: { steps: [] } };
      return null;
    });

    const first = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    });
    // Startup prewarm runs Gold & XP rankings ONLY (4 specs: Combat XP, Combat GP, Money Use Bank, Money No Bank).
    // Masteries, quests, upgrades ROI, and routes are computed on demand when requested.
    expect(first.populated).toBe(4);
    expect(mockInvoke.mock.calls.every(([cmd]) => cmd === "prewarm_skill_rankings")).toBe(true);

    // Warm hit: zero IPC calls
    mockInvoke.mockClear();
    const warm = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    });
    expect(warm.populated).toBe(0);
    expect(mockInvoke).not.toHaveBeenCalled();

    // A clock-only tick or mastery-only counter edit must NOT trigger any background mastery/quest/route prewarm.
    const clock = "MelvorBase:HuntingTotalTimeSpent";
    catalog.statistic_inputs!.unreferenced_activity_timers = [clock];
    profile.simple_statistics![clock] = 600_000;
    const tick = await prewarmProfileCache({
      profile, catalog, previewLocked: false, isCancelled: () => false, onStatus: () => {},
    });
    expect(tick.populated).toBe(0);
    expect(mockInvoke).not.toHaveBeenCalled();
    expect(profile.simple_statistics![clock]).toBe(600_000);

    // Editing a crafting mastery counter alone does not trigger background mastery or route prewarm.
    profile.item_statistics["MelvorBase:ItemsGained"]["MelvorBase:CraftTaskItem"] += 1;
    mockInvoke.mockClear();
    const partial = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    });
    expect(partial.populated).toBe(0);
    expect(mockInvoke).not.toHaveBeenCalled();

    // Changing bank stock refreshes bank-sensitive Gold & XP rankings only (still zero mastery calls).
    profile.owned_pool.bank_quantities["MelvorBase:RawInput"] += 25;
    mockInvoke.mockClear();
    const bankChanged = await prewarmProfileCache({
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    });
    expect(bankChanged.populated).toBeGreaterThan(0);
    expect(mockInvoke.mock.calls.every(([cmd]) => cmd === "prewarm_skill_rankings")).toBe(true);
  });

  it("hashes active_quest_step_progress with streaming-vs-reference parity and invalidates on intra-step task change", () => {
    const catalog = buildRichCatalog();
    const profile = buildRichProfile(catalog);
    profile.active_quest_steps = { "MelvorBase:MQ5": 0 };
    profile.active_quest_step_progress = {
      "MelvorBase:MQ5": {
        step: 0,
        tasks: {
          "0": {
            task_index: 0,
            task_id: "0",
            is_active: true,
            is_complete: false,
            goals: { "0": { progress: 1, is_complete: false, is_active: true } },
          },
          "1": {
            task_index: 1,
            task_id: "1",
            is_active: false,
            is_complete: false,
          },
        },
      },
    };

    const fp1 = buildProfileCatalogFingerprint(profile, catalog);
    expect(fp1).toBe(referenceFingerprint(profile, catalog));

    const plan1 = createPrewarmKeyPlan(profile, catalog);
    expect(plan1.buildQuestProgressionCacheKey(true, 0.85)).toBe(
      buildQuestProgressionCacheKey(profile, catalog, true, 0.85),
    );

    // Advance from Task 0 -> Task 1 within the exact same quest step 0.
    profile.active_quest_step_progress["MelvorBase:MQ5"].tasks!["0"].is_active = false;
    profile.active_quest_step_progress["MelvorBase:MQ5"].tasks!["0"].is_complete = true;
    profile.active_quest_step_progress["MelvorBase:MQ5"].tasks!["1"].is_active = true;

    const fp2 = buildProfileCatalogFingerprint(profile, catalog);
    expect(fp2).toBe(referenceFingerprint(profile, catalog));
    expect(fp2).not.toBe(fp1);

    const plan2 = createPrewarmKeyPlan(profile, catalog);
    expect(plan2.buildQuestProgressionCacheKey(true, 0.85)).toBe(
      buildQuestProgressionCacheKey(profile, catalog, true, 0.85),
    );
    expect(plan2.buildQuestProgressionCacheKey(true, 0.85)).not.toBe(
      plan1.buildQuestProgressionCacheKey(true, 0.85),
    );
  });
});
