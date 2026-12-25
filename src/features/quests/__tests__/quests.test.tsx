import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  buildQuestProgressionCacheKey,
  clearSimCache,
  setCachedQuestProgression,
} from "../../../lib/simCache";
import {
  acquireForegroundSim,
  beginBackgroundSim,
  hasActiveForegroundSim,
  resetSimScheduler,
} from "../../../lib/simScheduler";
import type {
  CatalogIndexDto,
  PlayerProfile,
  QuestProgressionReport,
} from "../../../lib/types";
import { createDefaultProfile } from "../../../lib/types";
import { QuestsView } from "../QuestsView";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 123,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "questtest1",
      pck_entry_count: 100,
    },
    skills: [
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
    items: [],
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
    quests: [
      {
        id: "MelvorBase:Q1",
        display_name: "First Steps",
        category: "MelvorBase:Act1",
        step_count: 1,
        requirements: [],
      },
    ],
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
      raw_quests: 1,
      live_quests: 1,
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

function makeQuestReport(questName: string, questId = "MelvorBase:Q1"): QuestProgressionReport {
  return {
    total_quests: 1,
    completed_quests: 0,
    in_progress_quests: 0,
    available_quests: 1,
    next_recommended_quest_id: questId,
    quests: [
      {
        quest_id: questId,
        display_name: questName,
        category_id: "MelvorBase:Act1",
        category_name: "Act 1",
        description: `Description for ${questName}`,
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
            description: "Do the first step",
            completed: false,
            is_current: true,
            estimated_hours: 0.5,
            objectives: [],
          },
        ],
        reward_items: [],
        reward_currencies: [],
        custom_rewards: null,
        skill_prep_hours: 0,
        execution_hours: 0.5,
        total_estimated_hours: 0.5,
        ready_to_start: true,
        fast_path_tips: [],
      },
    ],
  };
}

describe("QuestsView", () => {
  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
  });

  it("directs players to claim finished quests in game without showing remaining work", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero-a", "Hero A", catalog);
    const report = makeQuestReport("Finished Quest");
    const quest = report.quests[0];
    profile.claimable_quests = [quest.quest_id];
    report.available_quests = 0;
    quest.status = "Claimable";
    quest.current_step_index = quest.total_steps;
    quest.execution_hours = quest.total_estimated_hours = 0;
    quest.ready_to_start = false;
    quest.steps[0].completed = true;
    quest.steps[0].is_current = false;
    mockInvoke.mockResolvedValue(report);
    render(
      <QuestsView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    expect(await screen.findAllByText("Reward claimable")).toHaveLength(2);
    expect(screen.getByText(/All steps are done. Claim the reward in game/)).toBeInTheDocument();
    expect(screen.queryByText("Skill Prep")).not.toBeInTheDocument();
    expect(screen.queryByText(/Step 1\/1/)).not.toBeInTheDocument();
    expect(profile.completed_quests).toEqual([]);
  });

  it("recovers cleanly in foreground instead of sticking in loading when a background quest prewarm ends without caching", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero-a", "Hero A", catalog);
    const cacheKey = buildQuestProgressionCacheKey(profile, catalog, true, 0.85);
    const report = makeQuestReport("Recovered Quest");

    let questCalls = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_quest_progression") {
        questCalls += 1;
        return report;
      }
      return null;
    });

    const releaseBg = beginBackgroundSim(cacheKey);
    render(
      <QuestsView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    expect(screen.getByText(/Analyzing quests/i)).toBeInTheDocument();
    expect(questCalls).toBe(0);

    // Preempt / cancel the background job with NO cache entry
    act(() => {
      const releaseFg = acquireForegroundSim();
      releaseFg();
      releaseBg();
    });

    await waitFor(() => {
      expect(questCalls).toBe(1);
    });
    expect(await screen.findAllByText("Recovered Quest")).not.toHaveLength(0);
    expect(screen.queryByText(/Analyzing quests/i)).not.toBeInTheDocument();
    expect(hasActiveForegroundSim()).toBe(false);
  });

  it("adopts cached result from background prewarm without spawning a duplicate foreground IPC call", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero-a", "Hero A", catalog);
    const cacheKey = buildQuestProgressionCacheKey(profile, catalog, true, 0.85);
    const report = makeQuestReport("Prewarmed Quest");

    let questCalls = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_quest_progression") {
        questCalls += 1;
        return report;
      }
      return null;
    });

    const releaseBg = beginBackgroundSim(cacheKey);
    render(
      <QuestsView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    expect(questCalls).toBe(0);

    act(() => {
      setCachedQuestProgression(cacheKey, profile.id, report);
      releaseBg();
    });

    expect(await screen.findAllByText("Prewarmed Quest")).not.toHaveLength(0);
    await new Promise((r) => setTimeout(r, 20));
    expect(questCalls).toBe(0);
  });

  it("clears previous profile quest data immediately on null cache lookup when switching profiles", async () => {
    const catalog = makeCatalog();
    const profileA = createDefaultProfile("hero-a", "Hero A", catalog);
    const profileB: PlayerProfile = {
      ...createDefaultProfile("hero-b", "Hero B", catalog),
      completed_quests: ["MelvorBase:Q1"],
    };

    let resolveB: ((rep: QuestProgressionReport) => void) | null = null;
    mockInvoke.mockImplementation((cmd: string, args: { req: { profile: PlayerProfile } }) => {
      if (cmd === "plan_quest_progression") {
        if (args.req.profile.id === "hero-a") {
          return Promise.resolve(makeQuestReport("Alpha Only Quest", "MelvorBase:QAlpha"));
        }
        return new Promise<QuestProgressionReport>((resolve) => {
          resolveB = resolve;
        });
      }
      return Promise.resolve(null);
    });

    const { rerender } = render(
      <QuestsView
        catalog={catalog}
        profile={profileA}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    expect(await screen.findAllByText("Alpha Only Quest")).not.toHaveLength(0);

    rerender(
      <QuestsView
        catalog={catalog}
        profile={profileB}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    // Previous profile's quest data MUST NOT linger while Profile B has no cache entry
    expect(screen.queryByText("Alpha Only Quest")).not.toBeInTheDocument();
    expect(screen.getByText(/Analyzing quests/i)).toBeInTheDocument();
    expect(screen.queryByText(/Updating cached/i)).not.toBeInTheDocument();

    await waitFor(() => expect(resolveB).not.toBeNull());
    await act(async () => {
      resolveB?.(makeQuestReport("Beta Quest", "MelvorBase:QBeta"));
    });

    expect(await screen.findAllByText("Beta Quest")).not.toHaveLength(0);
    expect(screen.queryByText("Alpha Only Quest")).not.toBeInTheDocument();
  });

  it("does not invoke plan_quest_progression before catalog is loaded", async () => {
    const profile = createDefaultProfile("hero-a", "Hero A");
    render(
      <QuestsView
        catalog={null}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    await new Promise((r) => setTimeout(r, 20));
    expect(mockInvoke).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /Recalculate/i })).toBeDisabled();
  });

  it("AUD-UI-09 & AUD-UI-19: avoids spurious cancel on unmount after completion and cancels when preempted while loading", async () => {
    const catalog = makeCatalog();
    const profile = createDefaultProfile("hero-q-audit", "Quest Audit", catalog);

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "plan_quest_progression") {
        return makeQuestReport("Done Quest", "MelvorBase:QDone");
      }
      return null;
    });

    const view1 = render(
      <QuestsView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );

    expect(await screen.findAllByText("Done Quest")).not.toHaveLength(0);
    view1.unmount();
    expect(mockInvoke).not.toHaveBeenCalledWith("cancel_sim", { channel: "quest_progression" });

    // Preempt while in-flight by passing catalog={null} -> MUST call cancel_sim("quest_progression")
    clearSimCache();
    mockInvoke.mockReset();
    let started = false;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "plan_quest_progression") {
        started = true;
        return new Promise<QuestProgressionReport>(() => {});
      }
      return Promise.resolve(null);
    });

    const view2 = render(
      <QuestsView
        catalog={catalog}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );
    await waitFor(() => expect(started).toBe(true));

    view2.rerender(
      <QuestsView
        catalog={null}
        profile={profile}
        onOpenTargetInCalculator={vi.fn()}
        onOpenCombatTarget={vi.fn()}
      />,
    );
    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "quest_progression" });
    view2.unmount();
  });
});
