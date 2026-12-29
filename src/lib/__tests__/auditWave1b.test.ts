import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  clearProfilePlannerStorage,
  loadPinnedGuide,
  rememberRoute,
  rememberedRoutes,
  savePinnedGuide,
  type PlannerReport,
  type PlannerSettings,
} from "../planner";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  equippedItemQuantityLocal,
  evaluateRequirementsLocal,
  toolbeltEquippedQuantityLocal,
  type Requirement,
} from "../types";

describe("AUD-IPC-06: equippedItemQuantityLocal & toolbeltEquippedQuantityLocal parity", () => {
  it("returns 0 for disabled consumable configs instead of falling back to slotsEquipped or legacy", () => {
    const profile = createDefaultProfile("eq-disabled", "Disabled");
    profile.owned_pool.bank_quantities["MelvorBase:BronzeArrow"] = 500;
    profile.owned_pool.bank_quantities["MelvorBase:MiningPotion"] = 200;
    profile.equipped_items["MelvorBase:BronzeArrow"] = 999;
    profile.equipped_toolbelt_items["MelvorBase:MiningPotion"] = 999;

    const combatLo = createEmptySkillLoadout();
    combatLo.equipment["MelvorBase:Ammo"] = "MelvorBase:BronzeArrow";
    combatLo.ammo = {
      item_id: "MelvorBase:BronzeArrow",
      depletion_mode: "Infinite",
      enabled: false,
    };
    profile.skill_loadouts["MelvorBase:Combat"] = combatLo;

    const miningLo = createEmptySkillLoadout();
    miningLo.toolbelt["MelvorBase:MiningPotion"] = "MelvorBase:MiningPotion";
    miningLo.potion = {
      item_id: "MelvorBase:MiningPotion",
      depletion_mode: "Infinite",
      enabled: false,
    };
    profile.skill_loadouts["MelvorBase:Mining"] = miningLo;

    expect(equippedItemQuantityLocal(profile, "MelvorBase:BronzeArrow")).toBe(0);
    expect(
      toolbeltEquippedQuantityLocal(
        profile,
        "MelvorBase:Mining",
        "MelvorBase:MiningPotion",
      ),
    ).toBe(0);

    const eqReq: Requirement[] = [
      {
        kind: {
          EquipmentItemEquipped: { item_id: "MelvorBase:BronzeArrow", quantity: 1 },
        },
        is_or: false,
      },
    ];
    const tbReq: Requirement[] = [
      {
        kind: {
          ToolbeltItemEquipped: {
            skill_id: "MelvorBase:Mining",
            item_id: "MelvorBase:MiningPotion",
            quantity: 1,
          },
        },
        is_or: false,
      },
    ];
    expect(evaluateRequirementsLocal(eqReq, profile).unlocked).toBe(false);
    expect(evaluateRequirementsLocal(tbReq, profile).unlocked).toBe(false);
  });

  it("gates legacy equipped_items and equipped_toolbelt_items fallbacks strictly", () => {
    const profile = createDefaultProfile("eq-legacy", "Legacy");
    profile.equipped_items["MelvorBase:BronzeSword"] = 1;
    profile.equipped_toolbelt_items["MelvorBase:BronzeAxe"] = 1;

    // Without Combat loadout or activeLoadoutOverride, falls back to legacy equipped_items.
    expect(equippedItemQuantityLocal(profile, "MelvorBase:BronzeSword")).toBe(1);
    // With an explicit empty activeLoadoutOverride, never falls back to legacy.
    expect(
      equippedItemQuantityLocal(
        profile,
        "MelvorBase:BronzeSword",
        createEmptySkillLoadout(),
      ),
    ).toBe(0);

    // With Combat loadout present (even empty), never falls back to legacy equipped_items.
    const combatLo = createEmptySkillLoadout();
    combatLo.equipment["MelvorBase:Offhand"] = "MelvorBase:LitLantern";
    combatLo.extra_consumables["MelvorBase:Offhand"] = {
      item_id: "MelvorBase:LitLantern",
      depletion_mode: "Deplete",
      quantity_override: 10,
      enabled: true,
    };
    profile.skill_loadouts["MelvorBase:Combat"] = combatLo;
    expect(equippedItemQuantityLocal(profile, "MelvorBase:BronzeSword")).toBe(0);
    expect(equippedItemQuantityLocal(profile, "MelvorBase:LitLantern")).toBe(10);

    // Equipment key ("MelvorBase:Offhand") in Combat extra_consumables must NOT count as a
    // skill toolbelt, so Woodcutting still falls back to legacy equipped_toolbelt_items.
    expect(
      toolbeltEquippedQuantityLocal(
        profile,
        "MelvorBase:Woodcutting",
        "MelvorBase:BronzeAxe",
      ),
    ).toBe(1);
    // Explicit override never falls back to legacy equipped_toolbelt_items.
    expect(
      toolbeltEquippedQuantityLocal(
        profile,
        "MelvorBase:Woodcutting",
        "MelvorBase:BronzeAxe",
        createEmptySkillLoadout(),
      ),
    ).toBe(0);
  });

  it("enforces AUD-DATA-01 slot separation and toolbelt/potion slot-override guards", () => {
    const profile = createDefaultProfile("slot-sep", "Sep");
    const combatLo = createEmptySkillLoadout();
    combatLo.toolbelt["MelvorBase:CombatUtility1"] = "MelvorBase:UtilityStone";
    combatLo.extra_consumables["MelvorBase:CombatUtility1"] = {
      item_id: "MelvorBase:UtilityStone",
      depletion_mode: "Deplete",
      quantity_override: 25,
      enabled: true,
    };
    combatLo.extra_consumables["MelvorBase:CombatPotion"] = {
      item_id: "MelvorBase:DamagePotion",
      depletion_mode: "Deplete",
      quantity_override: 15,
      enabled: true,
    };
    combatLo.equipment["MelvorBase:Offhand"] = "MelvorBase:LitLantern";
    combatLo.extra_consumables["MelvorBase:Offhand"] = {
      item_id: "MelvorBase:LitLantern",
      depletion_mode: "Deplete",
      quantity_override: 40,
      enabled: true,
    };
    profile.skill_loadouts["MelvorBase:Combat"] = combatLo;

    // Combat equipment query ignores toolbelt / CombatUtility* / *Potion extra_consumables.
    expect(equippedItemQuantityLocal(profile, "MelvorBase:UtilityStone")).toBe(0);
    expect(equippedItemQuantityLocal(profile, "MelvorBase:DamagePotion")).toBe(0);
    expect(equippedItemQuantityLocal(profile, "MelvorBase:LitLantern")).toBe(40);

    // Toolbelt query ignores equipment / MelvorBase:Offhand extra_consumables.
    expect(
      toolbeltEquippedQuantityLocal(
        profile,
        "MelvorBase:Combat",
        "MelvorBase:LitLantern",
      ),
    ).toBe(0);
    expect(
      toolbeltEquippedQuantityLocal(
        profile,
        "MelvorBase:Combat",
        "MelvorBase:UtilityStone",
      ),
    ).toBe(25);

    // Slot-override guard: if toolbelt potion slot holds PotionB, stale lo.potion (PotionA) returns 0.
    const miningLo = createEmptySkillLoadout();
    miningLo.toolbelt["MelvorBase:MiningPotion"] = "MelvorBase:PotionB";
    miningLo.potion = {
      item_id: "MelvorBase:PotionA",
      depletion_mode: "Infinite",
      quantity_override: 50,
      enabled: true,
    };
    profile.skill_loadouts["MelvorBase:Mining"] = miningLo;
    expect(
      toolbeltEquippedQuantityLocal(
        profile,
        "MelvorBase:Mining",
        "MelvorBase:PotionA",
      ),
    ).toBe(0);
    expect(
      toolbeltEquippedQuantityLocal(
        profile,
        "MelvorBase:Mining",
        "MelvorBase:PotionB",
      ),
    ).toBe(1);
  });
});

describe("AUD-IPC-08: savePinnedGuide compaction, quota safety, and clearProfilePlannerStorage", () => {
  let storageData: Map<string, string>;

  beforeEach(() => {
    storageData = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => storageData.get(k) ?? null,
      setItem: (k: string, v: string) => storageData.set(k, v),
      removeItem: (k: string) => storageData.delete(k),
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  function makeGuideReport(): PlannerReport {
    const route = {
      label: "Fastest",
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
      completed: 8,
      trials: 8,
      p10: 9.5,
      p90: 10.5,
      warnings: [],
      final_levels: { "MelvorBase:Mining": 50 },
    };
    const strategy = {
      label: "Fastest Leveling Guide",
      route,
      macro_phases: [],
      what_to_do_next: null,
      unlock_summary: [],
      synergy_highlights: [],
      passive_summary: [],
      total_hours: 10,
      active_hours: 10,
      passive_hours: 0,
      is_preview: false,
    };
    return {
      deep: true,
      fastest: route,
      fewer_switches: route,
      alternatives: [],
      rejected: [],
      evaluated: 5,
      validated: 8,
      warnings: [],
      combat: [],
      guide: {
        targets: { "MelvorBase:Mining": 50 },
        already_complete: {},
        allow_sell_surplus: true,
        use_bank_stock: true,
        is_preview: false,
        elapsed_ms: 50,
        fastest: strategy,
        fewer_switches: strategy,
        synergy_highlights: [],
        unlock_summary: [],
        shadow_price_top_items: [],
      },
    };
  }

  it("strips top-level fastest/fewer_switches in persisted record while preserving in-memory report", () => {
    const profile = createDefaultProfile("pin-compact", "Compact");
    const settings: PlannerSettings = {
      goal: {
        Guide: {
          targets: { "MelvorBase:Mining": 50 },
          allow_sell_surplus: true,
          use_bank_stock: true,
        },
      },
      max_upgrades: 10,
      setup_hours: 120,
      excluded_skills: [],
    };
    const report = makeGuideReport();
    const record = savePinnedGuide(profile.id, settings, report, profile);

    expect(record).not.toBeNull();
    // In-memory report retains top-level fastest/fewer_switches for storePlanner.
    expect(report.fastest).not.toBeNull();
    expect(report.fewer_switches).not.toBeNull();

    // Persisted record strips top-level duplicates but keeps guide.fastest/fewer_switches.
    const loaded = loadPinnedGuide(profile.id);
    expect(loaded).not.toBeNull();
    expect(loaded?.report.fastest).toBeNull();
    expect(loaded?.report.fewer_switches).toBeNull();
    expect(loaded?.report.guide?.fastest?.total_hours).toBe(10);
    expect(loaded?.report.guide?.fewer_switches?.total_hours).toBe(10);
  });

  it("removes stale localStorage entry on QuotaExceededError and still returns the new record", () => {
    const profile = createDefaultProfile("pin-quota", "Quota");
    const settings: PlannerSettings = {
      goal: {
        Guide: {
          targets: { "MelvorBase:Mining": 50 },
          allow_sell_surplus: true,
          use_bank_stock: true,
        },
      },
      max_upgrades: 10,
      setup_hours: 120,
      excluded_skills: [],
    };
    storageData.set("mi2.activeGuide.v1." + profile.id, '{"stale":true}');
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => storageData.get(k) ?? null,
      setItem: () => {
        throw new DOMException("Quota exceeded", "QuotaExceededError");
      },
      removeItem: (k: string) => storageData.delete(k),
    });

    const record = savePinnedGuide(profile.id, settings, makeGuideReport(), profile);
    expect(record).not.toBeNull();
    expect(record?.report.guide?.fastest?.total_hours).toBe(10);
    expect(record?.sessionOnly).toBe(true);
    expect(storageData.has("mi2.activeGuide.v1." + profile.id)).toBe(false);
    expect(loadPinnedGuide(profile.id)).toBeNull();
  });

  it("clearProfilePlannerStorage removes both activeGuide and route history keys", () => {
    const profile = createDefaultProfile("pin-clear", "Clear");
    const settings: PlannerSettings = {
      goal: {
        Guide: {
          targets: { "MelvorBase:Mining": 50 },
          allow_sell_surplus: true,
          use_bank_stock: true,
        },
      },
      max_upgrades: 10,
      setup_hours: 120,
      excluded_skills: [],
    };
    savePinnedGuide(profile.id, settings, makeGuideReport(), profile);
    rememberRoute(profile.id, settings);
    expect(loadPinnedGuide(profile.id)).not.toBeNull();
    expect(rememberedRoutes(profile.id)).toHaveLength(1);

    clearProfilePlannerStorage(profile.id);
    expect(loadPinnedGuide(profile.id)).toBeNull();
    expect(rememberedRoutes(profile.id)).toEqual([]);
  });
});
