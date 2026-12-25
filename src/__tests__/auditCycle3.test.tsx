import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { OwnedItemsPanel } from "../features/profile/OwnedItemsPanel";
import { RankingsView } from "../features/rankings/RankingsView";
import { syncGuideWithProfile } from "../lib/guideSync";
import type { GuideStrategy } from "../lib/planner";
import { buildRankingsCacheKey, clearSimCache } from "../lib/simCache";
import { beginBackgroundSim, resetSimScheduler } from "../lib/simScheduler";
import {
  createDefaultProfile,
  evaluateRequirementsLocal,
  type CatalogIndexDto,
  type ItemSummaryDto,
  type PlayerProfile,
  type RankingRequest,
  type Requirement,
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

function makeItem(overrides: Partial<ItemSummaryDto> & Pick<ItemSummaryDto, "id" | "display_name">): ItemSummaryDto {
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

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1024,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "audit-c3-md5",
      pck_entry_count: 200,
    },
    skills: [
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: "",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        icon_url: "",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
    ],
    currencies: [],
    items: [
      makeItem({
        id: "MelvorBase:IronPickaxe",
        display_name: "Iron Pickaxe",
        is_toolbelt: true,
        toolbelt_slot: "MelvorBase:PickaxeSlot",
      }),
      makeItem({
        id: "MelvorBase:CopperOre",
        display_name: "Copper Ore",
      }),
      makeItem({
        id: "MelvorBase:MinorPotion",
        display_name: "Minor Mining Potion",
        is_consumable: true,
        bank_tags: ["Potion"],
      }),
    ],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [],
    enemies: [],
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
    attack_stances: [],
    weapon_types: [],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 3,
      live_items: 3,
      stripped_items: [],
      reachability_iterations: 1,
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

function makeMasteryGuideStrategy(): GuideStrategy {
  return {
    label: "Mining Mastery Guide",
    route: {
      label: "Mining Mastery Guide",
      hours: 6,
      setup_hours: 0,
      manual_switches: 1,
      next_interaction_hours: 6,
      wait_hours: 0,
      check_ins: 1,
      phases: [],
      steps: [],
      crafts: [],
      upgrades: [],
      buffers: [],
      completed: 16,
      trials: 16,
      p10: 5.5,
      p90: 6.5,
      warnings: [],
      final_levels: { "MelvorBase:Mining": 60 },
    },
    macro_phases: [
      {
        id: "phase-apprentice",
        title: "Mining Mastery · Apprentice Miner",
        summary: "2.0h",
        kind: "Mastery",
        start_hours: 0,
        finish_hours: 2,
        duration_hours: 2,
        active_step_start: 0,
        active_step_end: 0,
        skills_advanced: { "MelvorBase:Mining": [1, 30] },
        target_checkpoints: {},
        synergies: [],
        unlocks_gained: [
          {
            id: "guild:MelvorBase:ApprenticeMiner",
            kind: "MasteryGuild",
            label: "Mining · Apprentice Miner",
            affected_skills: ["MelvorBase:Mining"],
            setup_hours: 2,
            saved_hours: 0,
            net_hours: 0,
            prereq_levels: {},
          },
        ],
        passive_directives: [],
      },
      {
        id: "phase-adept",
        title: "Mining Mastery · Adept Miner",
        summary: "4.0h",
        kind: "Mastery",
        start_hours: 2,
        finish_hours: 6,
        duration_hours: 4,
        active_step_start: 0,
        active_step_end: 0,
        skills_advanced: { "MelvorBase:Mining": [30, 60] },
        target_checkpoints: {},
        synergies: [],
        unlocks_gained: [
          {
            id: "guild:MelvorBase:AdeptMiner",
            kind: "MasteryGuild",
            label: "Mining · Adept Miner",
            affected_skills: ["MelvorBase:Mining"],
            setup_hours: 4,
            saved_hours: 0,
            net_hours: 0,
            prereq_levels: {},
          },
        ],
        passive_directives: [],
      },
    ],
    what_to_do_next: null,
    unlock_summary: [],
    synergy_highlights: [],
    passive_summary: [],
    total_hours: 6,
    active_hours: 6,
    passive_hours: 0,
    is_preview: false,
  };
}

describe("Audit Cycle 3 frontend regressions", () => {
  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockListen.mockImplementation(async () => () => {});
  });

  it("C3-FE-1: BankItemFound requires discovered_items (not owned_pool alone) and OwnedItemsPanel records discovery permanently", () => {
    const catalog = makeCatalog();
    const bankFoundReq = (itemId: string): Requirement[] => [
      {
        is_or: false,
        kind: {
          ItemStatistic: {
            statistic_id: "MelvorBase:BankItemFound",
            item_id: itemId,
            value: 1,
          },
        },
      },
    ];

    // Item ONLY in owned_pool (not discovered_items) must NOT satisfy BankItemFound.
    const poolOnlyProfile = createDefaultProfile("c3-pool-only", "Pool Only", catalog);
    poolOnlyProfile.owned_pool.owned_items = ["MelvorBase:IronPickaxe"];
    poolOnlyProfile.owned_pool.bank_quantities["MelvorBase:CopperOre"] = 25;
    poolOnlyProfile.owned_pool.consumable_quantities["MelvorBase:MinorPotion"] = 10;
    poolOnlyProfile.discovered_items = [];

    expect(
      evaluateRequirementsLocal(
        bankFoundReq("MelvorBase:IronPickaxe"),
        poolOnlyProfile,
        catalog,
      ).unlocked,
    ).toBe(false);
    expect(
      evaluateRequirementsLocal(
        bankFoundReq("MelvorBase:CopperOre"),
        poolOnlyProfile,
        catalog,
      ).unlocked,
    ).toBe(false);
    expect(
      evaluateRequirementsLocal(
        bankFoundReq("MelvorBase:MinorPotion"),
        poolOnlyProfile,
        catalog,
      ).unlocked,
    ).toBe(false);

    // Once present in discovered_items, BankItemFound is satisfied.
    const discoveredProfile: PlayerProfile = {
      ...poolOnlyProfile,
      discovered_items: ["MelvorBase:IronPickaxe"],
    };
    expect(
      evaluateRequirementsLocal(
        bankFoundReq("MelvorBase:IronPickaxe"),
        discoveredProfile,
        catalog,
      ).unlocked,
    ).toBe(true);

    // Adding items through OwnedItemsPanel (owned checkbox, bank qty, consumable qty)
    // must populate discovered_items alongside owned_pool, and clearing must preserve discovery.
    let latestProfile = createDefaultProfile("c3-owned-ui", "Owned UI", catalog);
    function StatefulHarness() {
      const [prof, setProf] = useState<PlayerProfile>(latestProfile);
      return (
        <OwnedItemsPanel
          catalog={catalog}
          profile={prof}
          onChangeProfile={(next) => {
            latestProfile = next;
            setProf(next);
          }}
        />
      );
    }

    render(<StatefulHarness />);

    const pickaxeCheckbox = screen.getByLabelText("Own Iron Pickaxe");
    fireEvent.click(pickaxeCheckbox);
    expect(latestProfile.owned_pool.owned_items).toContain("MelvorBase:IronPickaxe");
    expect(latestProfile.discovered_items).toContain("MelvorBase:IronPickaxe");
    expect(
      evaluateRequirementsLocal(
        bankFoundReq("MelvorBase:IronPickaxe"),
        latestProfile,
        catalog,
      ).unlocked,
    ).toBe(true);

    // Unchecking removes from owned_pool but keeps permanent discovery.
    fireEvent.click(pickaxeCheckbox);
    expect(latestProfile.owned_pool.owned_items).not.toContain("MelvorBase:IronPickaxe");
    expect(latestProfile.discovered_items).toContain("MelvorBase:IronPickaxe");

    // Bank quantity > 0 adds to bank_quantities and discovered_items; clearing to 0 keeps discovery.
    const oreBankInput = screen.getByLabelText("Copper Ore bank quantity");
    fireEvent.change(oreBankInput, { target: { value: "12" } });
    expect(latestProfile.owned_pool.bank_quantities["MelvorBase:CopperOre"]).toBe(12);
    expect(latestProfile.discovered_items).toContain("MelvorBase:CopperOre");
    fireEvent.change(oreBankInput, { target: { value: "0" } });
    expect(latestProfile.owned_pool.bank_quantities["MelvorBase:CopperOre"]).toBeUndefined();
    expect(latestProfile.discovered_items).toContain("MelvorBase:CopperOre");

    // Consumable quantity > 0 adds to consumable_quantities and discovered_items; clearing to 0 keeps discovery.
    const potionInput = screen.getByLabelText("Minor Mining Potion consumable quantity");
    fireEvent.change(potionInput, { target: { value: "5" } });
    expect(latestProfile.owned_pool.consumable_quantities["MelvorBase:MinorPotion"]).toBe(5);
    expect(latestProfile.discovered_items).toContain("MelvorBase:MinorPotion");
    // Updating again does not duplicate in discovered_items.
    fireEvent.change(potionInput, { target: { value: "8" } });
    expect(
      latestProfile.discovered_items.filter((id) => id === "MelvorBase:MinorPotion"),
    ).toHaveLength(1);
    fireEvent.change(potionInput, { target: { value: "0" } });
    expect(latestProfile.discovered_items).toContain("MelvorBase:MinorPotion");
  });

  it("C3-FE-2: RankingsView prewarm-recovery microtask does not launch stale reqA after a newer filter scan starts", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("c3-rankings", "Rankings Hero", catalog);

    let nextJobId = 100;
    const startedRequests: RankingRequest[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "start_skill_rankings") {
        const req = args?.req as RankingRequest;
        startedRequests.push(req);
        return { job_id: nextJobId++ };
      }
      if (cmd === "cancel_sim") {
        return { channel: "rankings", new_generation: nextJobId++ };
      }
      return null;
    });

    // Simulate background prewarm actively computing the initial All-Skills view (reqA).
    const reqA: RankingRequest = {
      profile,
      skill_id: null,
      objective: "TrueNetGpPerHr",
      schedule_aware: false,
      preview_locked: false,
      use_bank_stock: true,
      optimize_owned_gear: true,
      include_craft_ups: true,
    };
    const keyA = buildRankingsCacheKey(reqA, catalog);
    const stopBgPrewarm = beginBackgroundSim(keyA);

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={vi.fn()}
        onOpenAfkSchedule={vi.fn()}
      />,
    );

    await waitFor(() => expect(mockListen).toHaveBeenCalledTimes(3));
    await act(async () => {
      await Promise.resolve();
    });

    // Confirm RankingsView attached to the in-flight background prewarm for reqA (no foreground invoke yet).
    expect(startedRequests).toHaveLength(0);

    // Background prewarm stops (queueing recovery microtask for reqA), and before that microtask
    // runs the user switches the skill filter to Mining (reqB).
    const skillSelect = screen.getByLabelText("Filter by skill");
    stopBgPrewarm();
    fireEvent.change(skillSelect, { target: { value: "MelvorBase:Mining" } });

    // Drain microtasks and await reqB launch.
    await waitFor(() => {
      expect(startedRequests.some((r) => r.skill_id === "MelvorBase:Mining")).toBe(true);
    });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    // Only reqB (Mining) may launch; the stale reqA (skill_id: null) recovery microtask must be dropped.
    expect(startedRequests.map((r) => r.skill_id)).toEqual(["MelvorBase:Mining"]);
  });

  it("C3-FE-3: syncGuideWithProfile marks lower Mastery Guild phases and masteriesMet complete when a higher same-skill rank is owned", () => {
    const catalog = makeCatalog();
    const strategy = makeMasteryGuideStrategy();
    const targets = { "MelvorBase:Mining": 50 };
    const masteryTargets = { "MelvorBase:Mining": "MelvorBase:AdeptMiner" };

    const profile = createDefaultProfile("c3-mastery-sync", "Mastery Sync", catalog);
    profile.skills["MelvorBase:Mining"] = { level: 60, xp: 300_000 };

    // A high rank in a different skill (Woodcutting) must NOT satisfy Mining Mastery Guild unlocks/targets.
    profile.mastery_guild_ranks["MelvorBase:Woodcutting"] = [
      "MelvorBase:GrandmasterWoodcutter",
    ];
    const wrongSkill = syncGuideWithProfile(
      strategy,
      targets,
      profile,
      null,
      masteryTargets,
      catalog,
    );
    expect(wrongSkill.phaseStatus["phase-apprentice"]).toBe("active");
    expect(wrongSkill.phaseStatus["phase-adept"]).toBe("upcoming");
    expect(wrongSkill.allTargetsReached).toBe(false);

    // Owning only the higher same-skill rank (GrandmasterMiner >= AdeptMiner >= ApprenticeMiner)
    // marks both lower guild: phases done and satisfies masteriesMet.
    profile.mastery_guild_ranks["MelvorBase:Mining"] = ["MelvorBase:GrandmasterMiner"];
    const higherRankSynced = syncGuideWithProfile(
      strategy,
      targets,
      profile,
      null,
      masteryTargets,
      catalog,
    );
    expect(higherRankSynced.phaseStatus["phase-apprentice"]).toBe("done");
    expect(higherRankSynced.phaseStatus["phase-adept"]).toBe("done");
    expect(higherRankSynced.completedPhases).toBe(2);
    expect(higherRankSynced.allTargetsReached).toBe(true);

    // Without catalog metadata, falls back cleanly to exact rank ID inclusion.
    const withoutCatalog = syncGuideWithProfile(
      strategy,
      targets,
      profile,
      null,
      masteryTargets,
      null,
    );
    expect(withoutCatalog.phaseStatus["phase-apprentice"]).toBe("active");
    expect(withoutCatalog.allTargetsReached).toBe(false);

    // R1-C-P2-1: unattributed rank (skill_id: null) with affected_skills.length !== 1 must NOT be
    // satisfied by a higher rank in an unrelated skill, while exact ID match still satisfies it.
    const unattributedCatalog = {
      ...catalog,
      mastery_guild_ranks: [
        ...catalog.mastery_guild_ranks,
        {
          id: "MelvorBase:UnattributedRank",
          display_name: "Unattributed Rank",
          icon: "",
          skill_id: null,
          point_percent_required: 0.25,
          requirements: [],
          bonus_ids: [],
        },
      ],
    };
    const unattributedStrategy = {
      ...strategy,
      macro_phases: [
        {
          ...strategy.macro_phases[0],
          id: "phase-unattr",
          unlocks_gained: [
            {
              ...strategy.macro_phases[0].unlocks_gained[0],
              id: "guild:MelvorBase:UnattributedRank",
              label: "Unattributed Rank",
              affected_skills: ["MelvorBase:Mining", "MelvorBase:Smithing"],
            },
          ],
        },
      ],
    };
    const unattrProfile = createDefaultProfile("c3-unattr", "Unattr", unattributedCatalog);
    unattrProfile.mastery_guild_ranks["MelvorBase:Woodcutting"] = [
      "MelvorBase:GrandmasterWoodcutter",
    ];
    const unattrBlocked = syncGuideWithProfile(
      unattributedStrategy,
      {},
      unattrProfile,
      null,
      {},
      unattributedCatalog,
    );
    expect(unattrBlocked.phaseStatus["phase-unattr"]).toBe("active");

    unattrProfile.mastery_guild_ranks["MelvorBase:Mining"] = ["MelvorBase:UnattributedRank"];
    const unattrExact = syncGuideWithProfile(
      unattributedStrategy,
      {},
      unattrProfile,
      null,
      {},
      unattributedCatalog,
    );
    expect(unattrExact.phaseStatus["phase-unattr"]).toBe("done");
  });
});
