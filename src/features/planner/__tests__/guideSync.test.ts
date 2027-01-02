import { describe, expect, it } from "vitest";
import { syncGuideWithProfile } from "../../../lib/guideSync";
import { remainingMasterySteps } from "../../../lib/masteryIngredients";
import { guideConditions, type GuideStrategy, type PinnedGuideRecord } from "../../../lib/planner";
import { createDefaultProfile, createEmptySkillLoadout } from "../../../lib/types";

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
  it("advances past completed guild tasks and ranks inside a partially finished mastery phase", () => {
    const strategy = makeStrategy();
    const sid = "MelvorBase:Mining";
    const profile = createDefaultProfile("guild-progress", "Test");
    const phase = strategy.macro_phases[0];
    phase.kind = "Mastery";
    phase.active_step_end = 2;
    phase.duration_hours = 12;
    phase.unlocks_gained = ["Apprentice", "Master"].map(name => ({
      ...phase.unlocks_gained[0], kind: "MasteryGuild", id: "guild:" + name, label: name,
    }));
    strategy.macro_phases = [phase];
    strategy.route.steps[0].label = "Mine · Get Copper + Get Tin";
    strategy.route.steps[0].mastery = {
      skill_id: sid, task_ids: ["Copper", "Tin"], bundle_titles: ["Get Copper", "Get Tin"],
    };
    strategy.route.steps[1].mastery = { skill_id: sid, task_ids: ["Coal"] };
    profile.mastery_guild_ranks[sid] = ["Apprentice"];
    const done = { progress: 1, completed: true, trigger_met: false };
    profile.mastery_guild_task_progress = { [sid]: { Copper: done } };
    const sync = () => syncGuideWithProfile(strategy, {}, profile, null, { [sid]: "Master" });
    expect(sync().liveNextAction?.step_index).toBe(0);
    expect(sync().liveNextAction?.active_label).toBe("Mine · Get Tin");
    expect(remainingMasterySteps(strategy, sync(), profile)).toEqual(strategy.route.steps);
    profile.mastery_guild_task_progress[sid].Tin = done;
    expect(remainingMasterySteps(strategy, sync(), profile)).toEqual(strategy.route.steps.slice(1));
    expect(sync().liveNextAction?.step_index).toBe(1);
    expect(sync().liveNextAction?.upcoming_unlock).toBe("Master");
    expect(sync().remainingHours).toBeCloseTo(11.9);
    profile.mastery_guild_task_progress[sid].Coal = done;
    expect(remainingMasterySteps(strategy, sync(), profile)).toEqual([]);
    expect(sync().liveNextAction).toBeNull();
    expect(sync().driftReasons[0]).toContain("rank is still pending");
    expect(sync().allTargetsReached).toBe(false);
    profile.mastery_guild_ranks[sid].push("Master");
    expect(sync().allTargetsReached).toBe(true);
  });

  it("uses XP for earlier legs without treating XP alone as task completion", () => {
    const strategy = makeStrategy();
    const sid = "MelvorBase:Mining";
    const profile = createDefaultProfile("guild-legs", "Test");
    const phase = strategy.macro_phases[0];
    phase.kind = "Mastery";
    phase.active_step_end = 2;
    phase.skills_advanced = { [sid]: [1, 10] };
    phase.unlocks_gained[0].id = "guild:Master";
    strategy.macro_phases = [phase];
    for (const step of strategy.route.steps) {
      step.mastery = { skill_id: sid, task_ids: ["Coal"] };
      step.xp_by_skill = { [sid]: 100 };
    }
    profile.skills[sid] = { level: 5, xp: 500 };
    const sync = syncGuideWithProfile(strategy, {}, profile, null, { [sid]: "Master" });
    expect(sync.liveNextAction?.step_index).toBe(1);
    expect(sync.liveNextAction?.active_actions).toBe(5000);
    expect(sync.allTargetsReached).toBe(false);
  });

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
      conditions: guideConditions(profile),
      baselineXp: { "MelvorBase:Mining": 0 },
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
    profile.owned_pool.bank_quantities["MelvorBase:DragonPickaxe"] = 1;
    profile.owned_pool.bank_quantities["MelvorBase:MinerGloves"] = 1;
    const inBank = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(inBank.phaseStatus["p-equip"]).not.toBe("done");
    expect(inBank.phaseStatus["p-set"]).not.toBe("done");
    profile.skill_loadouts["MelvorBase:Mining"] = {
      ...createEmptySkillLoadout(),
      toolbelt: { "MelvorBase:MiningTool": "MelvorBase:DragonPickaxe" },
      equipment: { Head: "MelvorBase:MinerHat", Hands: "MelvorBase:MinerGloves" },
    };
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
      trap: { item_id: "MelvorBase:BoxTrap", enabled: true, depletion_mode: "Deplete" },
    };
    profile.skill_loadouts["MelvorBase:Combat"] = {
      equipment: {},
      toolbelt: {},
      extra_consumables: {},
      prayers: {},
      attack_stance: "MelvorBase:Aggressive",
      food: { item_id: "MelvorBase:CookedShark", enabled: false, quantity_override: 0, depletion_mode: "Deplete" },
      rune_depletion_mode: "Deplete",
      prayer_depletion_mode: "Deplete",
      trapless_enabled: false,
    };

    const food = profile.skill_loadouts["MelvorBase:Combat"].food!;
    const foodStatus = () => syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null).phaseStatus["p-food"];
    expect(foodStatus()).not.toBe("done");
    food.enabled = true;
    expect(foodStatus()).not.toBe("done");
    food.quantity_override = null;
    const after = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(after.phaseStatus["p-trapless"]).toBe("done");
    expect(after.phaseStatus["p-trap"]).not.toBe("done");
    profile.skill_loadouts["MelvorBase:Hunting"].trapless_enabled = false;
    const trapped = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(trapped.phaseStatus["p-trap"]).toBe("done");
    expect(trapped.completedPhases).toBe(strategy.macro_phases.length - 1);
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

    const phase = strategy.macro_phases.at(-1)!;
    for (const id of ["source:mining:MelvorBase:AttunedEssence", "style:Magic", "weapon:bow", "ranch:add_animal:hen"]) {
      phase.unlocks_gained.unshift({ ...phase.unlocks_gained[0], id, kind: "Gear" });
    }
    const pending = { ...masteryTargets, "MelvorBase:Magic": "MelvorBase:ApprenticeMage" };
    const partial = syncGuideWithProfile(strategy, targets, profile, null, pending);
    expect(partial.allTargetsReached).toBe(false);
    expect(partial.phaseStatus["phase-mastery"]).toBe("done");
    profile.mastery_guild_ranks["MelvorBase:Mining"] = [];
    expect(syncGuideWithProfile(strategy, targets, profile, null, pending)
      .phaseStatus["phase-mastery"]).toBe("active");
  });

  it("requires evidence for timed preparation and marks all phases done when allTargetsReached", () => {
    const base = makeStrategy();
    const strategy: GuideStrategy = {
      ...base,
      macro_phases: [
        {
          id: "phase-prep",
          title: "Gather Starter Supplies",
          summary: "1.0h prep",
          kind: "Prepare",
          start_hours: 0,
          finish_hours: 1,
          duration_hours: 1,
          active_step_start: 0,
          active_step_end: 1,
          skills_advanced: {},
          target_checkpoints: {},
          synergies: [],
          unlocks_gained: [],
          passive_directives: [],
        },
        base.macro_phases[0], // Optional shop unlock
        base.macro_phases[1], // Mining 1 -> 50
      ],
    };

    const profile = createDefaultProfile("backprop-test", "Test");
    // A purchase alone is insufficient evidence for a timed gather.
    strategy.route.steps[0].outputs = { Ore: 3 };
    profile.shop_purchases["MelvorBase:IronPickaxeHead"] = 1;
    profile.skills["MelvorBase:Mining"] = { level: 10, xp: 1500 };
    const mid = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(mid.phaseStatus["phase-prep"]).toBe("active");
    expect(mid.phaseStatus["phase-0"]).toBe("done");
    expect(mid.phaseStatus["phase-1"]).toBe("upcoming");
    profile.owned_pool.bank_quantities.Ore = 3;
    const ready = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(ready.phaseStatus["phase-prep"]).toBe("done");
    expect(ready.phaseStatus["phase-1"]).toBe("active");

    // Reaching all targets marks EVERY phase done (even if an optional unlock was skipped!).
    const skippedUnlockProfile = createDefaultProfile("all-done", "Test");
    skippedUnlockProfile.skills["MelvorBase:Mining"] = { level: 50, xp: 110_000 };
    const done = syncGuideWithProfile(
      strategy,
      { "MelvorBase:Mining": 50 },
      skippedUnlockProfile,
      null,
    );
    expect(done.allTargetsReached).toBe(true);
    expect(done.completedPhases).toBe(strategy.macro_phases.length);
    expect(done.remainingHours).toBe(0);
    expect(done.activePhase).toBeNull();
    expect(done.liveNextAction).toBeNull();
    expect(Object.values(done.phaseStatus).every((s) => s === "done")).toBe(true);
  });

  it("advances compacted multi-step phases via live XP, prorates remaining hours, and computes relative next_interaction_hours", () => {
    const base = makeStrategy();
    const strategy: GuideStrategy = {
      ...base,
      route: {
        ...base.route,
        steps: [
          {
            ...base.route.steps[0],
            label: "Equip Bronze Pickaxe",
            start_hours: 0,
            finish_hours: 0,
            next_interaction_hours: 0,
            active_hours: 0,
            xp_by_skill: {},
          },
          {
            ...base.route.steps[1],
            label: "Copper Ore",
            start_hours: 0,
            finish_hours: 2,
            next_interaction_hours: 2,
            active_hours: 2,
            inputs: {},
            outputs: { "MelvorBase:CopperOre": 200, "MelvorBase:JunkRock": 50 },
            xp_by_skill: { "MelvorBase:Mining": 5_000 },
          },
          {
            ...base.route.steps[1],
            label: "Iron Ore",
            start_hours: 2,
            finish_hours: 6,
            next_interaction_hours: 6.5,
            active_hours: 4,
            inputs: { "MelvorBase:CopperOre": 50 },
            outputs: { "MelvorBase:IronOre": 400, "MelvorBase:ExtraGem": 10 },
            xp_by_skill: { "MelvorBase:Mining": 20_000 },
          },
          {
            ...base.route.steps[1],
            label: "Coal",
            start_hours: 6,
            finish_hours: 12,
            next_interaction_hours: 12,
            active_hours: 6,
            inputs: { "MelvorBase:IronOre": 100 },
            outputs: { "MelvorBase:Coal": 500 },
            xp_by_skill: { "MelvorBase:Mining": 75_000 },
          },
        ],
      },
      macro_phases: [
        {
          id: "phase-compacted",
          title: "Mining 1 → 50",
          summary: "12h active",
          kind: "Leveling",
          start_hours: 0,
          finish_hours: 12,
          duration_hours: 12,
          active_step_start: 0,
          active_step_end: 4,
          skills_advanced: { "MelvorBase:Mining": [1, 50] },
          target_checkpoints: { "MelvorBase:Mining": 50 },
          synergies: [],
          unlocks_gained: [],
          passive_directives: [],
        },
      ],
    };

    const profile = createDefaultProfile("compacted-test", "Test");
    // At Lv 1 (0 XP), skips the 0h equip step and picks the first timed step ("Copper Ore").
    profile.skills["MelvorBase:Mining"] = { level: 1, xp: 0 };
    const sStart = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(sStart.liveNextAction?.active_label).toBe("Copper Ore");
    expect(sStart.liveNextAction?.step_index).toBe(1);
    expect(sStart.remainingHours).toBeCloseTo(12, 3);
    // Synthesized collect_targets filters strictly to items consumed by later steps.
    expect(sStart.liveNextAction?.collect_targets).toEqual({ "MelvorBase:CopperOre": 200 });

    // At 15,000 XP (Copper 5k done + 50% of Iron 20k done), active sub-step advances to Iron Ore!
    profile.skills["MelvorBase:Mining"] = { level: 31, xp: 15_000 };
    const sMid = syncGuideWithProfile(strategy, { "MelvorBase:Mining": 50 }, profile, null);
    expect(sMid.liveNextAction?.active_label).toBe("Iron Ore");
    expect(sMid.liveNextAction?.step_index).toBe(2);
    // 6.5h interaction, less 2h before this step and 2h already completed.
    expect(sMid.liveNextAction?.next_interaction_hours).toBeCloseTo(2.5, 5);
    expect(sMid.liveNextAction?.active_hours).toBe(2);
    expect(sMid.liveNextAction?.active_actions).toBe(2500);
    // Remaining hours prorated: 2h done + 2h half of Iron = 4h done => 8h remaining.
    expect(sMid.remainingHours).toBeCloseTo(8, 3);
    expect(sMid.liveNextAction?.collect_targets).toEqual({ "MelvorBase:IronOre": 400 });
  });

  it("keeps future passive work off the opening card and shows it when its phase starts", () => {
    const base = makeStrategy();
    const strategy: GuideStrategy = {
      ...base,
      what_to_do_next: {
        phase_id: "phase-0",
        step_index: 0,
        active_label: "Rust Filtered Opening Step",
        active_skill_id: "MelvorBase:Mining",
        active_actions: 1,
        active_hours: 0.1,
        next_interaction_hours: 0.1,
        collect_targets: { "MelvorBase:Coal": 10 },
        passive_directives: [],
        upcoming_unlock: "Custom Rust Unlock",
        reason: "Rust curated reason.",
      },
      macro_phases: [
        base.macro_phases[0],
        {
          id: "phase-passive",
          title: "Farming Growth Window",
          summary: "4h passive",
          kind: "PassiveSupport",
          start_hours: 0.1,
          finish_hours: 4.1,
          duration_hours: 4,
          active_step_start: 1,
          active_step_end: 1,
          skills_advanced: { "MelvorBase:Farming": [1, 15] },
          target_checkpoints: { "MelvorBase:Farming": 15 },
          synergies: [],
          unlocks_gained: [],
          passive_directives: [
            {
              lane: "Farming",
              activity_id: "farm:potato",
              label: "Grow Potatoes",
              slots: 3,
              duration_hours: 4,
              supplies_needed: {},
              expected_outputs: { "MelvorBase:Potato": 30 },
              expected_xp: 2500,
              note: "Keep plots planted",
            },
          ],
        },
      ],
      passive_summary: [
        {
          lane: "Farming",
          activity_id: "farm:potato",
          label: "Grow Potatoes",
          slots: 3,
          duration_hours: 4,
          supplies_needed: {},
          expected_outputs: { "MelvorBase:Potato": 30 },
          expected_xp: 2500,
          note: "Keep plots planted",
        },
      ],
    };

    const profile = createDefaultProfile("passive-card", "Test");
    // The summary covers the entire guide. Crops cannot start during the opening phase.
    const s0 = syncGuideWithProfile(strategy, { "MelvorBase:Farming": 15 }, profile, null);
    expect(s0.liveNextAction?.active_label).toBe("Rust Filtered Opening Step");
    expect(s0.liveNextAction?.reason).toBe("Rust curated reason.");
    expect(s0.liveNextAction?.passive_directives).toEqual([]);

    // After phase-0 completes, active phase is 0-step PassiveSupport -> constructs passive card (never falls back to phase-0!).
    profile.shop_purchases["MelvorBase:IronPickaxeHead"] = 1;
    const s1 = syncGuideWithProfile(strategy, { "MelvorBase:Farming": 15 }, profile, null);
    expect(s1.activePhase?.id).toBe("phase-passive");
    expect(s1.liveNextAction?.phase_id).toBe("phase-passive");
    expect(s1.liveNextAction?.active_label).toBe("Farming Growth Window");
    expect(s1.liveNextAction?.passive_directives[0]?.label).toBe("Grow Potatoes");
    expect(s1.liveNextAction?.next_interaction_hours).toBe(4);
  });

  it("excludes guide-planned intermediate skills from drift and avoids false mid-phase supply depletion warnings", () => {
    const base = makeStrategy();
    const strategy: GuideStrategy = {
      ...base,
      route: {
        ...base.route,
        final_levels: { "MelvorBase:Mining": 50, "MelvorBase:Smithing": 30 },
        steps: [
          base.route.steps[0],
          {
            ...base.route.steps[1],
            inputs: { "MelvorBase:Coal": 1000, "MelvorBase:MiningPotion": 200 },
            xp_by_skill: { "MelvorBase:Mining": 100_000 },
          },
        ],
      },
    };
    const targets = { "MelvorBase:Mining": 50 };
    const profile = createDefaultProfile("no-false-drift", "Test");
    profile.shop_purchases["MelvorBase:IronPickaxeHead"] = 1;
    // 60% through Mining step (60k / 100k XP), consumed 600 of 1000 Coal normally (400 left covers remaining 400).
    profile.skills["MelvorBase:Mining"] = { level: 45, xp: 60_000 };
    // Smithing was planned up to 30 by the guide — reaching 34 (<= 30 + 4) must NOT trigger drift.
    profile.skills["MelvorBase:Smithing"] = { level: 34, xp: 20_000 };
    profile.owned_pool.bank_quantities["MelvorBase:Coal"] = 400;
    // Potion stored in consumable_quantities (not bank_quantities) must be counted!
    profile.owned_pool.consumable_quantities["MelvorBase:MiningPotion"] = 120;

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
        fastest: null,
        fewer_switches: null,
        alternatives: [],
        rejected: [],
        evaluated: 10,
        validated: 16,
        warnings: [],
        combat: [],
      },
      conditions: guideConditions(profile),
      baselineXp: { "MelvorBase:Mining": 0 },
      baselineLevels: {
        "MelvorBase:Hitpoints": 10,
        "MelvorBase:Mining": 1,
        "MelvorBase:Smithing": 1,
      },
      baselineBank: {
        "MelvorBase:Coal": 1000,
        "MelvorBase:MiningPotion": 200,
      },
    };

    const exact = makeStrategy();
    exact.macro_phases[1].skills_advanced["MelvorBase:Mining"] = [10, 11];
    exact.macro_phases[1].target_checkpoints["MelvorBase:Mining"] = 11;
    exact.macro_phases[1].duration_hours = 1;
    Object.assign(exact.route.steps[1], {
      xp_by_skill: { "MelvorBase:Mining": 10 }, actions: 10, active_hours: 1,
      start_hours: 0, finish_hours: 1, next_interaction_hours: 1,
    });
    const fromSave = { ...profile, skills: { "MelvorBase:Mining": { level: 10, xp: 1348 } } };
    const pin = { ...pinned, baselineXp: { "MelvorBase:Mining": 1348 } };
    const syncExact = () => syncGuideWithProfile(exact, { "MelvorBase:Mining": 11 }, fromSave, pin);
    expect(syncExact().remainingHours).toBe(1);
    fromSave.skills["MelvorBase:Mining"].xp += 5;
    expect(syncExact().liveNextAction?.active_actions).toBe(5);
    expect(syncExact().remainingHours).toBeCloseTo(0.5);
    fromSave.offline_cap_hours = 2;
    expect(syncExact().driftReasons.join(" ")).toContain("schedule");

    const normal = syncGuideWithProfile(strategy, targets, profile, pinned);
    expect(normal.driftReasons).toEqual([]);

    const hunt = { ...profile, hunting_animal_configs: {
      chicken: { selected_trap: "snare", use_bait: true, trapless_enabled: false },
    } };
    expect(syncGuideWithProfile(strategy, targets, hunt, pinned).driftReasons.join(" ")).toContain("loadout");
    const slayer = { ...profile, slayer_preferences: { ...profile.slayer_preferences,
      enemy_loadouts: { goblin: createEmptySkillLoadout() },
    } };
    expect(syncGuideWithProfile(strategy, targets, slayer, pinned).driftReasons.join(" ")).toContain("loadout");
    slayer.slayer_preferences.masters = {
      novice: {
        blocked_enemies: [], skipped_enemies: [], extended_enemies: [],
        auto_slayer: false, current_task_length: 25, current_task_progress: 0,
      },
    };
    const baseline = guideConditions(slayer);
    slayer.slayer_preferences.masters.novice.current_task_progress += 1;
    expect(guideConditions(slayer)).toBe(baseline);
    slayer.slayer_preferences.masters.novice.skipped_enemies.push("goblin");
    expect(guideConditions(slayer)).not.toBe(baseline);

    // Exceeding plannedFinal + 4 (Smithing 35 > 34) DOES flag off-route skill drift.
    profile.skills["MelvorBase:Smithing"] = { level: 35, xp: 23_000 };
    const drifted = syncGuideWithProfile(strategy, targets, profile, pinned);
    expect(drifted.driftReasons.join(" ")).toContain("non-target skill");
  });
});
