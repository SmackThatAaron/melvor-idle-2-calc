import { describe, expect, it } from "vitest";
import { syncGuideWithProfile } from "../../../lib/guideSync";
import type { GuideStrategy, PinnedGuideRecord } from "../../../lib/planner";
import { createDefaultProfile } from "../../../lib/types";

function makeStrategy(): GuideStrategy {
  return {
    label: "Fastest Leveling Guide",
    route: {
      label: "Fastest Leveling Guide",
      hours: 12,
      setup_hours: 1,
      manual_switches: 2,
      next_interaction_hours: 12,
      wait_hours: 0,
      check_ins: 3,
      phases: [],
      steps: [
        {
          activity_id: "shop:MelvorBase:IronPickaxeHead:1",
          skill_id: "MelvorBase:Shop",
          label: "Buy Iron Pickaxe Head",
          setup_key: "",
          start_hours: 0,
          finish_hours: 0.1,
          next_interaction_hours: 0.1,
          active_hours: 0.1,
          passive_hours: 0,
          wait_hours: 0,
          actions: 1,
          inputs: {},
          outputs: {},
          currencies_spent: { "MelvorBase:GoldPieces": 500 },
          currencies_gained: {},
          bank_withdrawals: {},
          leftovers: {},
          xp_by_skill: {},
          complete: true,
        },
        {
          activity_id: "MelvorBase:Coal",
          skill_id: "MelvorBase:Mining",
          label: "Coal · Essence Imbued Pickaxe",
          setup_key: "Essence",
          start_hours: 0.1,
          finish_hours: 12,
          next_interaction_hours: 12,
          active_hours: 11.9,
          passive_hours: 0,
          wait_hours: 0,
          actions: 5000,
          inputs: { "MelvorBase:Coal": 100 },
          outputs: { "MelvorBase:Coal": 5000, "MelvorBase:RuneEssence": 5000 },
          currencies_spent: {},
          currencies_gained: {},
          bank_withdrawals: {},
          leftovers: {},
          xp_by_skill: { "MelvorBase:Mining": 100000 },
          complete: true,
        },
      ],
      crafts: [],
      upgrades: ["Buy Iron Pickaxe Head"],
      buffers: [],
      completed: 16,
      trials: 16,
      p10: 11.5,
      p90: 12.5,
      warnings: [],
      final_levels: { "MelvorBase:Mining": 50 },
    },
    macro_phases: [
      {
        id: "phase-0",
        title: "Unlocks: Buy Iron Pickaxe Head",
        summary: "1 unlock",
        kind: "Unlock",
        start_hours: 0,
        finish_hours: 0.1,
        duration_hours: 0.1,
        active_step_start: 0,
        active_step_end: 1,
        skills_advanced: {},
        target_checkpoints: {},
        synergies: [],
        unlocks_gained: [
          {
            id: "shop:MelvorBase:IronPickaxeHead:1",
            kind: "Shop",
            label: "Buy Iron Pickaxe Head",
            affected_skills: ["MelvorBase:Mining"],
            setup_hours: 0.1,
            saved_hours: 5,
            net_hours: 4.9,
            prereq_levels: {},
          },
        ],
        passive_directives: [],
      },
      {
        id: "phase-1",
        title: "Mining 1 → 50",
        summary: "11.9h active",
        kind: "Synergy",
        start_hours: 0.1,
        finish_hours: 12,
        duration_hours: 11.9,
        active_step_start: 1,
        active_step_end: 2,
        skills_advanced: { "MelvorBase:Mining": [1, 50] },
        target_checkpoints: { "MelvorBase:Mining": 50 },
        synergies: ["Coal w/ Essence Pickaxe yields Coal + Rune Essence"],
        unlocks_gained: [],
        passive_directives: [],
      },
    ],
    what_to_do_next: null,
    unlock_summary: [],
    synergy_highlights: [],
    passive_summary: [],
    total_hours: 12,
    active_hours: 12,
    passive_hours: 0,
    is_preview: false,
  };
}

describe("guideSync", () => {
  it("auto-checks off completed shop & level phases and advances live next action", () => {
    const strategy = makeStrategy();
    const targets = { "MelvorBase:Mining": 50 };
    const profile = createDefaultProfile("sync-test", "Test");
    profile.skills["MelvorBase:Mining"] = { level: 1, xp: 0 };

    // Initially phase-0 is active.
    const s0 = syncGuideWithProfile(strategy, targets, profile, null);
    expect(s0.completedPhases).toBe(0);
    expect(s0.phaseStatus["phase-0"]).toBe("active");
    expect(s0.liveNextAction?.active_label).toBe("Buy Iron Pickaxe Head");

    // Once Iron Pickaxe Head is bought in .sav, phase-0 auto-completes and phase-1 becomes active!
    profile.shop_purchases["MelvorBase:IronPickaxeHead"] = 1;
    const s1 = syncGuideWithProfile(strategy, targets, profile, null);
    expect(s1.completedPhases).toBe(1);
    expect(s1.phaseStatus["phase-0"]).toBe("done");
    expect(s1.phaseStatus["phase-1"]).toBe("active");
    expect(s1.liveNextAction?.active_label).toBe("Coal · Essence Imbued Pickaxe");

    // Once Mining reaches 50, all phases & targets are complete!
    profile.skills["MelvorBase:Mining"] = { level: 50, xp: 105_000 };
    const s2 = syncGuideWithProfile(strategy, targets, profile, null);
    expect(s2.completedPhases).toBe(2);
    expect(s2.allTargetsReached).toBe(true);
    expect(s2.liveNextAction).toBeNull();
  });

  it("detects off-route skill and bank supply drift against pinned baseline", () => {
    const strategy = makeStrategy();
    const targets = { "MelvorBase:Mining": 50 };
    const profile = createDefaultProfile("drift-test", "Test");
    profile.shop_purchases["MelvorBase:IronPickaxeHead"] = 1;
    profile.skills["MelvorBase:Mining"] = { level: 10, xp: 1500 };
    profile.skills["MelvorBase:Woodcutting"] = { level: 25, xp: 8000 };
    profile.owned_pool.bank_quantities["MelvorBase:Coal"] = 10;

    const pinned: PinnedGuideRecord = {
      version: 1,
      savedAtMs: Date.now(),
      settings: {
        goal: {
          Guide: { targets, allow_sell_surplus: true, use_bank_stock: true },
        },
        max_upgrades: 10,
        setup_hours: 120,
        excluded_skills: [],
      },
      report: {
        deep: true,
        fastest: strategy.route,
        fewer_switches: null,
        alternatives: [],
        rejected: [],
        evaluated: 10,
        validated: 16,
        warnings: [],
        combat: [],
      },
      baselineLevels: {
        "MelvorBase:Mining": 1,
        "MelvorBase:Woodcutting": 1,
      },
      baselineBank: {
        "MelvorBase:Coal": 200,
      },
    };

    const synced = syncGuideWithProfile(strategy, targets, profile, pinned);
    expect(synced.driftReasons.length).toBeGreaterThanOrEqual(2);
    expect(synced.driftReasons.join(" ")).toContain("non-target skill");
    expect(synced.driftReasons.join(" ")).toContain("Bank stock");
  });

  it("auto-checks off shortcut, ranch, equip, set, food, trap, trapless, and stance unlocks", () => {
    const mkPhase = (id: string, unlock: GuideStrategy["macro_phases"][number]["unlocks_gained"][number]) => ({
      id,
      title: unlock.label,
      summary: "1 unlock",
      kind: "Unlock",
      start_hours: 0,
      finish_hours: 0.1,
      duration_hours: 0.1,
      active_step_start: 0,
      active_step_end: 1,
      skills_advanced: {},
      target_checkpoints: {},
      synergies: [],
      unlocks_gained: [unlock],
      passive_directives: [],
    });

    const base = makeStrategy();
    const strategy: GuideStrategy = {
      ...base,
      macro_phases: [
        mkPhase("p-shortcut", {
          id: "shortcut:MelvorBase:RopeBridge",
          kind: "Shop",
          label: "Buy Rope Bridge Shortcut",
          affected_skills: ["MelvorBase:Agility"],
          setup_hours: 0.1,
          saved_hours: 2,
          net_hours: 1.9,
          prereq_levels: {},
        }),
        mkPhase("p-ranch-build", {
          id: "ranch:land_build:MelvorBase:Meadow:MelvorBase:Pasture",
          kind: "Ranching",
          label: "Build Pasture",
          affected_skills: ["MelvorBase:Ranching"],
          setup_hours: 0.1,
          saved_hours: 2,
          net_hours: 1.9,
          prereq_levels: {},
        }),
        mkPhase("p-ranch-upg", {
          id: "ranch:enclosure_upgrade:MelvorBase:Meadow:MelvorBase:AutoFeeder",
          kind: "Ranching",
          label: "Auto Feeder",
          affected_skills: ["MelvorBase:Ranching"],
          setup_hours: 0.1,
          saved_hours: 2,
          net_hours: 1.9,
          prereq_levels: {},
        }),
        mkPhase("p-equip", {
          id: "equip:MelvorBase:Mining:MelvorBase:MiningTool:MelvorBase:DragonPickaxe",
          kind: "Gear",
          label: "Equip Dragon Pickaxe",
          affected_skills: ["MelvorBase:Mining"],
          setup_hours: 0.2,
          saved_hours: 4,
          net_hours: 3.8,
          prereq_levels: {},
          check_items: ["MelvorBase:DragonPickaxe"],
        }),
        mkPhase("p-set", {
          id: "set:MelvorBase:MinerSet",
          kind: "Gear",
          label: "Equip Miner Set",
          affected_skills: ["MelvorBase:Mining"],
          setup_hours: 0.5,
          saved_hours: 6,
          net_hours: 5.5,
          prereq_levels: {},
          check_items: ["MelvorBase:MinerHat", "MelvorBase:MinerGloves"],
        }),
        mkPhase("p-food", {
          id: "food:MelvorBase:Combat:MelvorBase:CookedShark",
          kind: "Combat",
          label: "Equip Cooked Shark",
          affected_skills: ["MelvorBase:Attack"],
          setup_hours: 0.2,
          saved_hours: 1,
          net_hours: 0.8,
          prereq_levels: {},
          check_items: ["MelvorBase:CookedShark"],
        }),
        mkPhase("p-trap", {
          id: "trap:MelvorBase:Rabbit:MelvorBase:BoxTrap",
          kind: "Gear",
          label: "Equip Box Trap",
          affected_skills: ["MelvorBase:Hunting"],
          setup_hours: 0.1,
          saved_hours: 1,
          net_hours: 0.9,
          prereq_levels: {},
          check_items: ["MelvorBase:BoxTrap"],
        }),
        mkPhase("p-trapless", {
          id: "trapless:MelvorBase:Rabbit",
          kind: "Gear",
          label: "Enable Trapless Hunting",
          affected_skills: ["MelvorBase:Hunting"],
          setup_hours: 0,
          saved_hours: 1,
          net_hours: 1,
          prereq_levels: {},
        }),
        mkPhase("p-stance", {
          id: "stance:MelvorBase:Aggressive",
          kind: "Combat",
          label: "Switch to Aggressive",
          affected_skills: ["MelvorBase:Strength"],
          setup_hours: 0,
          saved_hours: 1,
          net_hours: 1,
          prereq_levels: {},
        }),
      ],
    };

    const profile = createDefaultProfile("unlock-types", "Test");
    // Before unlocks, none are done.
    const before = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(before.completedPhases).toBe(0);

    // Partial set ownership (only 1 of 2 pieces) must NOT mark the set done!
    profile.owned_pool.bank_quantities["MelvorBase:MinerHat"] = 1;
    const partial = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(partial.phaseStatus["p-set"]).not.toBe("done");

    // Satisfy every unlock kind.
    profile.agility_shortcuts.push("MelvorBase:RopeBridge");
    profile.ranching.unlocked_lands.push("MelvorBase:Meadow");
    profile.ranching.enclosures["MelvorBase:Meadow"] = {
      enclosure_id: "MelvorBase:Pasture",
      active_upgrades: ["MelvorBase:AutoFeeder"],
      animals: [],
      auto_buy_animals: [],
    };
    profile.equipped_toolbelt_items["MelvorBase:DragonPickaxe"] = 1;
    profile.owned_pool.bank_quantities["MelvorBase:MinerGloves"] = 1;
    profile.owned_pool.consumable_quantities["MelvorBase:CookedShark"] = 50;
    profile.owned_pool.consumable_quantities["MelvorBase:BoxTrap"] = 10;
    profile.skill_loadouts["MelvorBase:Hunting"] = {
      equipment: {},
      toolbelt: {},
      extra_consumables: {},
      prayers: {},
      rune_depletion_mode: "Deplete",
      prayer_depletion_mode: "Deplete",
      trapless_enabled: true,
    };
    profile.skill_loadouts["MelvorBase:Combat"] = {
      equipment: {},
      toolbelt: {},
      extra_consumables: {},
      prayers: {},
      attack_stance: "MelvorBase:Aggressive",
      rune_depletion_mode: "Deplete",
      prayer_depletion_mode: "Deplete",
      trapless_enabled: false,
    };

    const after = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(after.completedPhases).toBe(strategy.macro_phases.length);
  });

  it("tracks Mastery Guild phase completion and mastery_targets in allTargetsReached", () => {
    const strategy = makeStrategy();
    strategy.macro_phases.push({
      id: "phase-mastery",
      title: "Mining Mastery · Master Miner",
      summary: "2.0h · 1 step",
      kind: "Mastery",
      start_hours: 12,
      finish_hours: 14,
      duration_hours: 2,
      active_step_start: 1,
      active_step_end: 2,
      skills_advanced: { "MelvorBase:Mining": [50, 52] },
      target_checkpoints: {},
      synergies: [],
      unlocks_gained: [
        {
          id: "guild:MelvorBase:MasterMiner",
          kind: "MasteryGuild",
          label: "Mining · Master Miner",
          affected_skills: ["MelvorBase:Mining"],
          setup_hours: 2,
          saved_hours: 0,
          net_hours: 0,
          prereq_levels: {},
        },
      ],
      passive_directives: [],
    });

    const profile = createDefaultProfile("mastery-sync", "Mastery");
    profile.shop_purchases["MelvorBase:IronPickaxeHead"] = 1;
    profile.skills["MelvorBase:Mining"] = { level: 55, xp: 170_000 };

    const targets = { "MelvorBase:Mining": 50 };
    const masteryTargets = { "MelvorBase:Mining": "MelvorBase:MasterMiner" };

    // Level 55 alone must NOT mark the Mastery phase or overall guide complete!
    const before = syncGuideWithProfile(strategy, targets, profile, null, masteryTargets);
    expect(before.phaseStatus["phase-mastery"]).toBe("active");
    expect(before.allTargetsReached).toBe(false);

    // Unlocking the Mastery Guild rank completes both the Mastery phase and the guide!
    profile.mastery_guild_ranks["MelvorBase:Mining"] = ["MelvorBase:MasterMiner"];
    const after = syncGuideWithProfile(strategy, targets, profile, null, masteryTargets);
    expect(after.phaseStatus["phase-mastery"]).toBe("done");
    expect(after.allTargetsReached).toBe(true);
  });
});
