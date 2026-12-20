import { render, screen, waitFor, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, afterEach, describe, expect, it, vi } from "vitest";
import {
  createEmptySkillLoadout,
  createDefaultProfile,
  type CatalogIndexDto,
} from "../../../lib/types";
import {
  buildPlannerCacheKey,
  lookupPlanner,
  storePlanner,
} from "../../../lib/simCache";
import {
  defaultRoute,
  rememberedRoutes,
  rememberRoute,
  type RoutePlan,
  type PlannerReport,
  type PlannerRequest,
} from "../../../lib/planner";
import { prewarmProfileCache } from "../../../lib/prewarmCache";
import { RouteResults } from "../RouteResults";
import { PlannerView } from "../PlannerView";
import { calculatorGoal } from "../PlannerLink";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));
const sid = "game:Crafting";
const catalog = {
  namespace: "game",
  skills: [
    { id: sid, display_name: "Crafting", is_combat: false },
    { id: "game:Mining", display_name: "Mining", is_combat: false },
  ],
  items: [
    { id: "game:Staff", display_name: "Staff" },
    { id: "game:Ore", display_name: "Ore" },
  ],
  recipes: [],
  enemies: [],
  slayer_masters: [],
  dungeons: [],
  currencies: [],
  mastery_guild_ranks: [
    {
      id: "game:Rank",
      display_name: "Apprentice",
      skill_id: sid,
      point_percent_required: 0.1,
    },
  ],
  planner_output_only: ["game:Staff", "game:Junk"],
  unmodeled_schema_warnings: [],
} as unknown as CatalogIndexDto;
function fixture() {
  const profile = createDefaultProfile("plan-tests", "Test");
  profile.skills[sid] = { level: 5, xp: 1000 };
  profile.owned_pool.bank_quantities = {
    "game:Staff": 3,
    "game:Ore": 12,
    "game:Junk": 10,
  };
  const settings = defaultRoute(profile, catalog, sid);
  const req: PlannerRequest = { profile, ...settings, deep: true };
  return { profile, settings, req };
}
const path: RoutePlan = {
  label: "Staff",
  hours: 4,
  manual_switches: 6,
  check_ins: 3,
  next_interaction_hours: 5,
  wait_hours: 0,
  setup_hours: 0,
  upgrades: [],
  warnings: [],
  completed: 24,
  trials: 24,
  p10: 3.9,
  p90: 4.1,
  final_levels: { [sid]: 6 },
  buffers: [],
  phases: [{ kind: "Execute", label: "Make staffs", start: 0, end: 1 }],
  crafts: [
    {
      recipe_id: "game:MakeStaff",
      mean_actions: 4.5,
      min_actions: 3,
      max_actions: 6,
      mean_products: { "game:Staff": 9.5 },
    },
  ],
  steps: [
    {
      activity_id: "game:MakeStaff",
      skill_id: sid,
      label: "Staff",
      setup_key: "",
      active_hours: 4,
      passive_hours: 0,
      actions: 4,
      inputs: { "game:Ore": 4 },
      outputs: { "game:Staff": 8 },
      currencies_spent: {},
      currencies_gained: {},
      complete: true,
      start_hours: 0,
      finish_hours: 4,
      wait_hours: 0,
      next_interaction_hours: 5,
      bank_withdrawals: { "game:Ore": 4 },
      leftovers: { "game:Staff": 11 },
      xp_by_skill: { [sid]: 100 },
    },
  ],
};
const report: PlannerReport = {
  deep: true,
  fastest: path,
  fewer_switches: { ...path, hours: 4.1, manual_switches: 2, check_ins: 2 },
  alternatives: [],
  evaluated: 3,
  validated: 2,
  rejected: [],
  warnings: [],
  combat: [],
};
beforeEach(() => {
  const data = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => data.set(k, v),
    removeItem: (k: string) => data.delete(k),
  });
  invoke.mockReset();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe("planner cache", () => {
  it("marks a previous route stale when imported crop progress changes", () => {
    const { profile, req } = fixture();
    profile.farming.plot_assignments.plot = {
      recipe_id: "game:Potato",
      providing_bonuses: false,
      auto_plant: false,
      auto_harvest: false,
      auto_compost: false,
      auto_water: false,
    };
    const plot = profile.farming.plot_assignments.plot;
    const original = buildPlannerCacheKey(req, catalog);
    storePlanner(original, profile, report);
    const keys = new Set([original]);
    for (const crop of [
      { state: "growing", ticks_left: 60 },
      { state: "growing", ticks_left: 59 },
      { state: "regrowing", ticks_left: 59, regrows_remaining: 2 },
      { state: "regrowing", ticks_left: 59, regrows_remaining: 1 },
      { state: "ready", item_id: "game:Potato", quantity: 7, regrows_remaining: 1 },
      { state: "ready", item_id: "game:Potato", quantity: 8, regrows_remaining: 1 },
    ] as const) {
      plot.crop = crop;
      const key = buildPlannerCacheKey(req, catalog);
      expect(keys.has(key)).toBe(false);
      expect(lookupPlanner(key, profile)?.stale).toBe(true);
      keys.add(key);
    }
    delete plot.crop;
    expect(buildPlannerCacheKey(req, catalog)).toBe(original);
  });

  it("respects changed and absent facts including decisions which were previously locked", () => {
    const { profile, req } = fixture();
    const key = buildPlannerCacheKey(req, catalog);
    storePlanner(key, profile, report);
    profile.name = "renamed";
    profile.owned_pool.bank_quantities["game:Junk"]++;
    expect(buildPlannerCacheKey(req, catalog)).toBe(key);
    expect(lookupPlanner(key, profile)?.stale).toBe(false);
    profile.owned_pool.bank_quantities["game:Staff"]++;
    expect(lookupPlanner(key, profile)?.stale).toBe(true);
    profile.owned_pool.bank_quantities["game:Staff"]--;
    profile.owned_pool.bank_quantities["game:Ore"]--;
    const changed = buildPlannerCacheKey(req, catalog);
    expect(changed).not.toBe(key);
    expect(lookupPlanner(changed, profile)?.stale).toBe(true);
    profile.owned_pool.bank_quantities["game:Ore"]++;
    profile.owned_pool.bank_quantities["game:FoodWithProtection"] = 1;
    expect(buildPlannerCacheKey(req, catalog)).not.toBe(key);
    delete profile.owned_pool.bank_quantities["game:FoodWithProtection"];
    profile.skills[sid].xp++;
    expect(buildPlannerCacheKey(req, catalog)).not.toBe(key);
    profile.skills[sid].xp--;
    expect(buildPlannerCacheKey({ ...req, setup_hours: 0 }, catalog)).not.toBe(
      key,
    );
    expect(
      buildPlannerCacheKey({ ...req, excluded_skills: [sid] }, catalog),
    ).not.toBe(key);
    expect(buildPlannerCacheKey({ ...req, deep: false }, catalog)).not.toBe(
      key,
    );
    expect(
      buildPlannerCacheKey(req, { ...catalog, namespace: "changed" }),
    ).not.toBe(key);
    expect(lookupPlanner(key, { ...profile, id: "other" })).toBeNull();
  });
  it("rechecks unknown catalog rules, schedules, and stock ownership after imports", () => {
    const { req, profile } = fixture();
    const future: CatalogIndexDto = {
      ...catalog,
      unmodeled_schema_warnings: [
        {
          kind: "UnknownCapability",
          path: "new",
          key: "bonus",
          detail: "future",
        },
      ],
    };
    const original = buildPlannerCacheKey(req, catalog);
    const unknown = buildPlannerCacheKey(req, future);
    expect(unknown).not.toBe(original);
    profile.owned_pool.bank_quantities["game:Junk"]++;
    expect(buildPlannerCacheKey(req, future)).not.toBe(unknown);
    expect(buildPlannerCacheKey(req, catalog)).toBe(original);
    profile.owned_pool.bank_quantities["game:Junk"] = 0;
    expect(buildPlannerCacheKey(req, catalog)).not.toBe(original);
    profile.owned_pool.bank_quantities["game:Junk"] = 10;
    profile.afk_schedule = { Repeating: [4, 8] };
    expect(buildPlannerCacheKey(req, catalog)).not.toBe(original);
  });
  it("precomputes remembered goals once and scopes progress to the relevant guild", async () => {
    const { profile, settings, req } = fixture();
    settings.goal = { Mastery: { skill_id: sid } };
    rememberRoute(profile.id, settings);
    expect(rememberedRoutes("other")).toEqual([]);
    const opts = {
      profile,
      catalog,
      previewLocked: false,
      isCancelled: () => false,
      onStatus: () => {},
    };
    invoke.mockImplementation(async (name, args) =>
      name === "plan_route" ? { ...report, deep: args.req.deep } : [],
    );
    await prewarmProfileCache(opts);
    profile.mastery_guild_task_progress = {
      "game:Mining": {
        x: { progress: 2, completed: false, trigger_met: false },
      },
    };
    await prewarmProfileCache(opts);
    const calls = () => invoke.mock.calls.filter(([n]) => n === "plan_route");
    expect(calls().map(([, v]) => [v.req.deep, v.background])).toEqual([
      [false, true],
      [true, true],
    ]);
    profile.mastery_guild_task_progress[sid] = {
      x: { progress: 1, completed: false, trigger_met: false },
    };
    await prewarmProfileCache(opts);
    expect(calls()).toHaveLength(4);
    expect(
      lookupPlanner(
        buildPlannerCacheKey({ ...req, ...settings }, catalog),
        profile,
      )?.stale,
    ).toBe(false);
  });
  it("skips all-skills searches during startup, import and forced background refresh", async () => {
    const { profile, settings } = fixture();
    profile.id = "next-prewarm";
    rememberRoute(profile.id, settings);
    rememberRoute(profile.id, { ...settings, goal: { Next: {} } });
    const opts = {
      profile, catalog, previewLocked: false, isCancelled: () => false, onStatus: () => {},
    };
    invoke.mockImplementation(async (name, args) =>
      name === "plan_route" ? { ...report, deep: args.req.deep } : [],
    );
    await prewarmProfileCache(opts);
    profile.owned_pool.bank_quantities["game:Ore"]++;
    await prewarmProfileCache(opts);
    await prewarmProfileCache({ ...opts, forceRefresh: true });
    const calls = invoke.mock.calls.filter(([name]) => name === "plan_route");
    expect(calls).toHaveLength(6);
    for (const [, args] of calls) {
      expect(args.background).toBe(true);
      expect(args.req.goal).toEqual(settings.goal);
    }
  });
});

describe("planner controls", () => {
  it("stops next-level links at 99 and ignores old over-cap route history", () => {
    const { profile, settings } = fixture();
    profile.skills[sid] = { level: 98, xp: 0 };
    expect(calculatorGoal(profile, null, sid, "SteadyState")).toMatchObject({
      Level: { level: 99 },
    });
    profile.skills[sid] = { level: 99, xp: 14_391_160 };
    expect(calculatorGoal(profile, null, sid, "SteadyState")).toBeNull();
    rememberRoute(profile.id, { ...settings, goal: { Level: { skill_id: sid, level: 100 } } });
    expect(rememberedRoutes(profile.id)).toEqual([]);
    render(<PlannerView catalog={catalog} profile={profile} initialGoal={null}
      activeSkill={sid} onSchedule={() => {}} cancelGeneration={0} />);
    expect(screen.getByLabelText("Level")).toHaveAttribute("max", "99");
    expect(screen.getByLabelText("Level")).toBeDisabled();
    expect(screen.getByText(/Maximum level 99 reached/)).toHaveAttribute("role", "status");
    expect(screen.getByRole("button", { name: "Compare routes" })).toBeDisabled();
  });

  it("keeps a pinned recipe and translates quantity actions to additional output", () => {
    const { profile } = fixture();
    const target = {
      SkillAction: { Artisan: { skill_id: sid, recipe_id: "staff" } },
    };
    expect(
      calculatorGoal(profile, target, sid, {
        TargetLevel: { target_level: 60 },
      }),
    ).toEqual({ Level: { skill_id: sid, level: 60, pin: target } });
    expect(
      calculatorGoal(profile, target, sid, { TargetQuantity: 15 }, ["staff"]),
    ).toEqual({ Item: { item_id: "staff", quantity: 15, final_bank: false } });
    expect(
      calculatorGoal(profile, { Item: { item_id: "staff" } }, sid, {
        TargetQuantity: 12,
      }),
    ).toEqual({ Item: { item_id: "staff", quantity: 12, final_bank: false } });
  });
  it("shows the quick checkpoint, allows comparison, and changes item semantics", async () => {
    const { profile } = fixture();
    const user = userEvent.setup();
    let finish: (r: PlannerReport) => void = () => {};
    invoke.mockImplementation(async (name, args) => {
      if (name !== "plan_route") return;
      if (args.req.deep)
        return new Promise<PlannerReport>((resolve) => {
          finish = resolve;
        });
      return { ...report, deep: false, fewer_switches: null };
    });
    render(
      <PlannerView
        catalog={catalog}
        profile={profile}
        initialGoal={null}
        activeSkill={sid}
        onSchedule={() => {}}
        cancelGeneration={0}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Item quantity" }));
    await user.click(
      screen.getByLabelText("Finish with this many in the bank"),
    );
    await user.click(screen.getByRole("button", { name: "Compare routes" }));
    await screen.findByText(/First estimate/);
    expect(invoke.mock.calls[0][1].req.goal.Item.final_bank).toBe(true);
    await act(async () => finish(report));
    expect(
      await screen.findByRole("button", { name: /Fewer switches/ }),
    ).toHaveAttribute("aria-pressed", "true");
    const fast = screen.getByRole("button", { name: /Fastest found/ });
    await user.click(fast);
    expect(fast).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("9.5 Staff")).toBeInTheDocument();
    expect(screen.getByText("3–6")).toBeInTheDocument();
    expect(screen.getByText("4 crafts")).toBeInTheDocument();
    expect(screen.getByText(/Staff ×8/)).toBeInTheDocument();
    expect(screen.getByText(/Left after this step/)).toHaveTextContent(
      "Staff ×11",
    );
  });
  it("ignores a late completion from a cancelled job", async () => {
    const { profile, settings, req } = fixture();
    let finish: (r: PlannerReport) => void = () => {};
    invoke.mockImplementation(async (name) =>
      name === "plan_route"
        ? new Promise<PlannerReport>((resolve) => {
            finish = resolve;
          })
        : undefined,
    );
    const user = userEvent.setup();
    render(
      <PlannerView
        catalog={catalog}
        profile={profile}
        initialGoal={settings.goal}
        activeSkill={sid}
        onSchedule={() => {}}
        cancelGeneration={0}
      />,
    );
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("plan_route", expect.anything()),
    );
    await user.click(screen.getByRole("button", { name: "Stop" }));
    await act(async () => finish(report));
    expect(screen.getByText(/Search stopped/)).toBeInTheDocument();
    expect(
      lookupPlanner(
        buildPlannerCacheKey({ ...req, deep: false }, catalog),
        profile,
      ),
    ).toBeNull();
  });

  it("clears a stopped specific-goal route after reimporting the same profile with changed stock", async () => {
    const { profile } = fixture();
    const user = userEvent.setup();
    invoke.mockImplementation(async (name, args) => {
      if (name !== "plan_route") return;
      if (args.req.deep) {
        return new Promise<PlannerReport>(() => {});
      }
      return { ...report, deep: false, fewer_switches: null };
    });
    const { rerender } = render(
      <PlannerView
        catalog={catalog}
        profile={profile}
        initialGoal={null}
        activeSkill={sid}
        onSchedule={() => {}}
        cancelGeneration={0}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Item quantity" }));
    await user.click(screen.getByRole("button", { name: "Compare routes" }));
    await screen.findByText(/First estimate/);
    expect(screen.getByText("9.5 Staff")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Stop" }));
    expect(screen.getByText(/Search stopped/)).toBeInTheDocument();

    rerender(
      <PlannerView
        catalog={catalog}
        profile={{
          ...profile,
          owned_pool: { ...profile.owned_pool, bank_quantities: {} },
        }}
        initialGoal={null}
        activeSkill={sid}
        onSchedule={() => {}}
        cancelGeneration={0}
      />,
    );
    expect(screen.queryByText(/First estimate/)).toBeNull();
    expect(screen.queryByText("9.5 Staff")).toBeNull();
  });
});

it("explains the selected equipment changes separately from hit risk and supply coverage", () => {
  const base = createEmptySkillLoadout();
  const sample = {
    trials: 96,
    covered: 95,
    deaths: 0,
    hit_deaths: 0,
    food_deaths: 0,
    stalled: 0,
    depleted: 1,
    unavailable: 0,
    coverage: 95 / 96,
    coverage_low: 0.94,
    coverage_high: 0.999,
    average_elapsed_hours: 2,
    average_kills: 100,
    average_clears: 0,
    average_xp_by_skill: {},
    lethal_hit_warning: false,
  };
  const stock = { items: {}, prayer_points: 0 };
  const first = {
    label: "Current setup",
    loadout: base,
    feasible: false,
    mean_stock: stock,
    recommended_stock: stock,
    additional_stock: stock,
    calibration: { ...sample, deaths: 2, lethal_hit_warning: true },
    validation: sample,
    actionable_reasons: [
      "Increase protection.",
      "Remaining darkness costs 100% of accuracy and evasion before the minimum rating.",
      "The selected attack style cannot hit the target.",
    ],
    used_final_holdout: false,
  };
  const other = {
    ...first,
    label: "Owned Magic",
    duration_hours: 2,
    loadout: { ...base, equipment: { "game:Weapon": "game:Staff" } },
    feasible: true,
    calibration: sample,
    actionable_reasons: [],
  };
  const route = {
    ...path,
    steps: [
      { ...path.steps[0], skill_id: "MelvorBase:Combat", label: other.label },
    ],
  };
  render(
    <RouteResults
      catalog={catalog}
      report={{
        ...report,
        fastest: route,
        fewer_switches: null,
        combat: [first, other],
      }}
    />,
  );
  expect(
    screen.getByText(/Selected route · Owned Magic/).closest("details"),
  ).toHaveAttribute("open");
  expect(screen.getByText(/None → Staff/)).toBeInTheDocument();
  expect(screen.getByText(/Supplies tested for .* of unattended combat/)).toBeInTheDocument();
  expect(
    screen.getByText(/2 deaths in 96 trials even with ample stock/),
  ).toBeInTheDocument();
  expect(screen.getAllByText(/95\/96 finite blocks/)).toHaveLength(2);
  expect(screen.getByText(/Increase protection/)).toBeInTheDocument();
  expect(screen.getByRole("heading", { name: "What to adjust" })).toBeInTheDocument();
  expect(screen.getByText(/Remaining darkness costs 100%/)).toBeInTheDocument();
  expect(screen.getByText(/selected attack style cannot hit/)).toBeInTheDocument();
});

describe("What to do next", () => {
  const next = { at_99: 1, total: 2, useful_xp: { [sid]: 80 } };
  // Let the planner's deferred dispatch run before asserting that it stayed idle.
  const settle = () => act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });

  it("restores defaults for legacy Next history but respects deliberate zero limits", () => {
    const { profile, settings } = fixture();
    const zero = { goal: { Next: {} }, max_upgrades: 0, setup_hours: 0, excluded_skills: [] };
    localStorage.setItem("mi2.route.v1." + profile.id, JSON.stringify([zero, settings]));
    expect(rememberedRoutes(profile.id)).toEqual([
      { ...zero, max_upgrades: 6, setup_hours: 24 }, settings,
    ]);
    rememberRoute(profile.id, zero);
    expect(rememberedRoutes(profile.id)[0]).toEqual(zero);
  });

  it("uses every bank quantity and guild task counter", () => {
    const { req, profile } = fixture();
    req.goal = { Next: {} };
    const original = buildPlannerCacheKey(req, catalog);
    profile.owned_pool.bank_quantities["game:Junk"]++;
    const changed = buildPlannerCacheKey(req, catalog);
    expect(changed).not.toBe(original);
    profile.mastery_guild_task_progress = {
      "game:Mining": {
        x: { progress: 2, completed: false, trigger_met: false },
      },
    };
    expect(buildPlannerCacheKey(req, catalog)).not.toBe(changed);
  });

  it("runs both passes, hides outdated advice and keeps the specific goal draft", async () => {
    const { profile } = fixture();
    profile.id = "next-ui";
    profile.farming.plot_assignments.field = {
      recipe_id: "game:Carrot", is_growing: true, providing_bonuses: false,
      auto_plant: false, auto_harvest: false, auto_compost: false, auto_water: false,
    };
    profile.ranching.enclosures.meadow = {
      enclosure_id: "game:Pen", active_upgrades: [], auto_buy_animals: ["game:Cow"],
      animals: [{ animal_id: "game:Cow", count: 4 }, { animal_id: "game:Sheep", count: 2 }],
    };
    const props = {
      catalog, profile, initialGoal: null, activeSkill: sid,
      onSchedule: () => {}, cancelGeneration: 0,
    };
    const batch = {
      ...path,
      label: "Make staffs",
      steps: [
        {
          ...path.steps[0], label: "Mine ore", skill_id: "game:Mining",
          actions: 8, finish_hours: 1, next_interaction_hours: 2,
          inputs: {}, outputs: { "game:Ore": 4, "game:Junk": 2 },
        },
        path.steps[0],
      ],
    };
    invoke.mockImplementation(async (name, args) =>
      name === "plan_route"
        ? { ...report, fastest: batch, next, deep: args.req.deep }
        : undefined,
    );
    const user = userEvent.setup();
    const { rerender } = render(<PlannerView {...props} />);
    await user.clear(screen.getByLabelText("Level"));
    await user.type(screen.getByLabelText("Level"), "78");
    await user.click(screen.getByRole("button", { name: "What to do next" }));
    await screen.findByText(/Deeper search/);
    expect(invoke.mock.calls.map(([, args]) => args.req.deep)).toEqual([false, true]);
    expect(rememberedRoutes(profile.id)[0]).toMatchObject({
      goal: { Next: {} }, max_upgrades: 6, setup_hours: 24, excluded_skills: [],
    });
    expect(screen.getByText("Optional upgrades")).toBeInTheDocument();
    expect(screen.getByLabelText("Maximum upgrades")).toHaveValue(6);
    expect(screen.getByLabelText("Prep hours")).toHaveValue(24);
    expect(screen.getByText(
      "Alongside training · 1 plot growing · 6 animals housed. Check feed and harvests. Background XP is excluded from this estimate.",
    )).toBeInTheDocument();
    expect(screen.getByText("Start with Mine ore")).toBeInTheDocument();
    expect(screen.getByText(/8 actions · Finish in 1h · Check back in 2h/)).toBeInTheDocument();
    expect(screen.getByText("Aim to collect Ore ×4 for the next steps.")).toBeInTheDocument();
    expect(screen.getByText("Full batch · Make staffs · 4h")).toBeInTheDocument();
    expect(screen.getByText("Crafting +80 XP")).toBeInTheDocument();
    expect(screen.queryByText(/Fastest found|within 5%/)).toBeNull();
    rerender(<PlannerView {...props} profile={{ ...profile, skills: {} }} />);
    await settle();
    expect(screen.queryByText("Start with Mine ore")).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    expect(invoke).toHaveBeenCalledTimes(2);
    await user.click(screen.getByRole("button", { name: "What to do next" }));
    await screen.findByText(/Deeper search/);
    expect(invoke).toHaveBeenCalledTimes(4);
    expect(invoke.mock.calls[3][1].req.profile.skills).toEqual({});
    await user.click(screen.getByRole("button", { name: "Skill level" }));
    expect(screen.getByLabelText("Level")).toHaveValue(78);
    expect(screen.getByLabelText("Maximum upgrades")).toHaveValue(2);
  });

  it("restores all-skills settings without running until asked, even with a saved goal", async () => {
    const { profile, settings } = fixture();
    profile.id = "next-manual";
    const goal = { Next: {} };
    rememberRoute(profile.id, { ...settings, goal, max_upgrades: 4 });
    const props = {
      catalog, profile, initialGoal: null, activeSkill: sid,
      onSchedule: () => {}, cancelGeneration: 0,
    };
    const user = userEvent.setup();
    invoke.mockImplementation(async (_, args) => ({ ...report, next, deep: args.req.deep }));
    const first = render(<PlannerView {...props} />);
    await settle();
    expect(screen.getByLabelText("Maximum upgrades")).toHaveValue(4);
    expect(invoke).not.toHaveBeenCalled();
    const upgrades = screen.getByLabelText("Include new upgrades and unlocks");
    await user.click(upgrades);
    expect(screen.getByLabelText("Maximum upgrades")).toHaveValue(0);
    await user.click(upgrades);
    expect(screen.getByLabelText("Maximum upgrades")).toHaveValue(4);
    await user.click(upgrades);
    await settle();
    expect(invoke).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "What to do next" }));
    await screen.findByText(/Deeper search/);
    expect(invoke.mock.calls.map(([, args]) => args)).toMatchObject([
      { background: false, req: { goal, max_upgrades: 0, deep: false } },
      { background: false, req: { goal, max_upgrades: 0, deep: true } },
    ]);
    first.unmount();
    render(<PlannerView {...props} initialGoal={goal} />);
    await settle();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(screen.queryByText(/Deeper search/)).toBeNull();
    expect(screen.getByLabelText("Include new upgrades and unlocks")).not.toBeChecked();
    await user.click(screen.getByRole("button", { name: "What to do next" }));
    await screen.findByText(/Deeper search/);
    expect(invoke).toHaveBeenCalledTimes(4);
  });

  it("cancels a pending recommendation without resuming it on profile, catalog or tab changes", async () => {
    const { profile } = fixture();
    profile.id = "next-leave";
    const onLeaveRunning = vi.fn();
    const props = {
      catalog, profile, initialGoal: null, activeSkill: sid, onLeaveRunning,
      onSchedule: () => {}, cancelGeneration: 0,
    };
    let finish: () => void = () => {};
    invoke.mockImplementation(async (name) => {
      if (name === "plan_route") return new Promise((resolve) => {
        finish = () => resolve({ ...report, next, deep: false });
      });
    });
    const user = userEvent.setup();
    const { rerender, unmount } = render(<PlannerView {...props} />);
    const run = () => user.click(screen.getByRole("button", { name: "What to do next" }));
    await run();
    await screen.findByRole("button", { name: "Stop" });
    rerender(<PlannerView {...props} catalog={{ ...catalog, namespace: "new" }} />);
    await act(async () => finish());
    await settle();
    expect(invoke.mock.calls.map(([name]) => name)).toEqual(["plan_route", "cancel_sim"]);
    expect(screen.queryByText(/First estimate/)).toBeNull();
    await run();
    await screen.findByRole("button", { name: "Stop" });
    unmount();
    await act(async () => finish());
    expect(onLeaveRunning).not.toHaveBeenCalled();
    expect(invoke.mock.calls.map(([name]) => name)).toEqual([
      "plan_route", "cancel_sim", "plan_route", "cancel_sim",
    ]);
  });

  it("uses the draft upgrade limits and exclusions for both Next passes", async () => {
    const { profile } = fixture();
    profile.id = "next-custom";
    invoke.mockImplementation(async (_, args) => ({ ...report, next, deep: args.req.deep }));
    const user = userEvent.setup();
    const withCombat = { ...catalog, skills: [
      ...catalog.skills, { ...catalog.skills[0], id: "MelvorBase:Magic", display_name: "Magic", is_combat: true },
    ] };
    render(<PlannerView catalog={withCombat} profile={profile} initialGoal={null}
      activeSkill={sid} onSchedule={() => {}} cancelGeneration={0} />);
    await user.clear(screen.getByLabelText("Maximum upgrades"));
    await user.type(screen.getByLabelText("Maximum upgrades"), "4");
    await user.clear(screen.getByLabelText("Prep hours"));
    await user.type(screen.getByLabelText("Prep hours"), "24");
    await user.click(screen.getByText(/Exclude optional skills/));
    await user.click(screen.getByRole("checkbox", { name: "Mining" }));
    await user.click(screen.getByRole("checkbox", { name: "All combat" }));
    await user.click(screen.getByRole("button", { name: "What to do next" }));
    await screen.findByText(/Deeper search/);
    const settings = { goal: { Next: {} }, max_upgrades: 4, setup_hours: 24,
      excluded_skills: ["game:Mining", "MelvorBase:Combat"] };
    expect(invoke.mock.calls.map(([, args]) => args.req)).toMatchObject([
      { ...settings, deep: false }, { ...settings, deep: true },
    ]);
  });

  it("distinguishes provisional advice from ordered upgrades and timed work", () => {
    const upgrade = {
      labels: ["Acquire staff", "Equip staff", "Study ore"],
      affected_skills: [sid, "game:Mining"], setup_hours: 2, saved_hours: 7, net_hours: 5,
    };
    const advice = { ...next, upgrades_checked: 3, upgrade };
    const { rerender } = render(<RouteResults catalog={catalog}
      report={{ ...report, deep: false, next }} />);
    expect(screen.getByText(/Provisional recommendation/)).toBeInTheDocument();
    const fastest = { ...path, steps: [
      { ...path.steps[0], label: "Equip staff", finish_hours: 0, active_hours: 0 },
      ...path.steps,
    ] };
    rerender(<RouteResults catalog={catalog} report={{ ...report, fastest, next: advice }} />);
    expect(screen.queryByText(/Provisional recommendation/)).toBeNull();
    expect(screen.getByText("Screened 3 upgrade options.")).toBeInTheDocument();
    expect(screen.getByText("Upgrade for Crafting, Mining")).toBeInTheDocument();
    expect(screen.getAllByRole("listitem").map((item) => item.textContent)).toEqual(upgrade.labels);
    expect(screen.getByText("First timed step · Staff")).toBeInTheDocument();
    expect(screen.getByText(/7h of training saved before setup/)).toHaveTextContent(
      "7h of training saved before setup · 2h setup · 5h net saved",
    );
    expect(screen.getByText(/estimated training rates through level 99/)).toBeInTheDocument();
    rerender(<RouteResults catalog={catalog}
      report={{ ...report, next: { ...advice, upgrade: null } }} />);
    expect(screen.queryByText(/net saved/)).toBeNull();
    expect(screen.getByText(/No upgrade recommended within these limits/)).toBeInTheDocument();
    expect(screen.getByText("Start with Staff")).toBeInTheDocument();
  });

  it("only reminds about existing assignments alongside active Next batches", () => {
    const { profile } = fixture();
    profile.farming.plot_assignments.field = {
      selected_recipe_id: "game:Carrot", providing_bonuses: false,
      auto_plant: true, auto_harvest: false, auto_compost: false, auto_water: false,
    };
    profile.ranching.enclosures.meadow = {
      enclosure_id: "game:Pen", active_upgrades: [], auto_buy_animals: ["game:Cow"],
      animals: [],
    };
    const active = { ...report, next };
    const results = (data: PlannerReport) => (
      <RouteResults catalog={catalog} profile={profile} report={data} />
    );
    const { rerender } = render(results(active));
    expect(screen.queryByText(/Alongside training/)).toBeNull();
    profile.ranching.enclosures.meadow.animals.push({ animal_id: "game:Cow", count: 1 });
    rerender(results(report));
    expect(screen.queryByText(/Alongside training/)).toBeNull();
    rerender(results({
      ...active,
      fastest: { ...path, steps: [{ ...path.steps[0], active_hours: 0, passive_hours: 4 }] },
    }));
    expect(screen.queryByText(/Alongside training/)).toBeNull();
    rerender(results(active));
    expect(screen.getByText(/Alongside training · 1 animal housed. Check feed\./)).toBeInTheDocument();
  });

  it("distinguishes a blocked search from all skills at 99", () => {
    const blocked = { ...report, fastest: null, next, rejected: ["Missing ore"] };
    const { rerender } = render(<RouteResults catalog={catalog} report={blocked} />);
    expect(screen.getByText(/No available training batch/)).toBeInTheDocument();
    expect(screen.getByText("Missing ore")).toBeInTheDocument();
    rerender(<RouteResults catalog={catalog} report={{
      ...report, fastest: null, next: { ...next, at_99: 2 },
    }} />);
    expect(screen.getByText("All skills have reached level 99")).toBeInTheDocument();
    expect(screen.queryByText(/No available|No complete route/)).toBeNull();
  });
});

it("compares shop costs and distinguishes required and optional purchases in the timeline", async () => {
  const user = userEvent.setup();
  const currencies = ["Gold", "Guild tokens"].map((display_name, index) => ({
    id: "game:currency" + index,
    display_name,
    display_name_short: display_name,
    icon_url: null,
    display_priority: index,
  }));
  function route(kind: "Prepare" | "Upgrade", label: string, gold: number): RoutePlan {
    return {
      ...path,
      phases: [
        { kind, label: kind === "Prepare" ? label : "Improve tools", start: 0, end: 1 },
        { ...path.phases[0], start: 1, end: 2 },
      ],
      steps: [
        {
          ...path.steps[0],
          activity_id: "shop:game:Tool:1",
          skill_id: "MelvorBase:Shop",
          label,
          actions: 1,
          active_hours: 0,
          finish_hours: 0,
          inputs: { "game:Ore": 2 },
          currencies_spent: { "game:currency0": gold, "game:currency1": 3 },
          outputs: {},
          bank_withdrawals: {},
          leftovers: {},
          xp_by_skill: {},
        },
        ...path.steps,
      ],
    };
  }
  render(
    <RouteResults
      catalog={{ ...catalog, currencies }}
      report={{
        ...report,
        fastest: route("Upgrade", "Buy fine tools", 50),
        fewer_switches: route("Prepare", "Buy basic tools", 20),
      }}
    />,
  );
  const fastest = screen.getByRole("button", { name: /Fastest found/ });
  expect(fastest).toHaveTextContent(
    "Optional purchase · Buy fine tools · Ore ×2 · Gold ×50 · Guild tokens ×3",
  );
  expect(screen.getByRole("button", { name: /Fewer switches · within/ })).toHaveTextContent(
    "Required purchase · Buy basic tools · Ore ×2 · Gold ×20 · Guild tokens ×3",
  );
  expect(screen.getByRole("heading", { name: /Buy basic tools/ })).toBeInTheDocument();
  expect(screen.getByText("Required purchase")).toBeInTheDocument();
  expect(screen.getByText("Ore ×2")).toHaveTextContent("Use Ore ×2");
  expect(screen.getByText(/Gold ×20 · Guild tokens ×3$/i, { selector: "p" })).toHaveTextContent("Spend");
  await user.click(fastest);
  expect(screen.getByText("Optional purchase")).toBeInTheDocument();
  expect(screen.getByText("Buy fine tools")).toBeInTheDocument();
  expect(screen.getByText("Spend").parentElement).toHaveTextContent("Gold ×50 · Guild tokens ×3");
  expect(screen.queryByText("Required purchase")).toBeNull();
});

it("shows a manual sale with the gathered item and GP credit even when the phase repeats its label", () => {
  const label = "Sell Ore for GP";
  const fastest: RoutePlan = {
    ...path,
    phases: [{ kind: "Prepare", label, start: 0, end: 1 }],
    steps: [{
      ...path.steps[0],
      activity_id: "sell:gather:game:Mine:game:Ore",
      skill_id: "",
      label,
      active_hours: 0,
      finish_hours: 0,
      outputs: {},
      currencies_gained: { "game:GP": 20 },
      bank_withdrawals: {},
      leftovers: {},
      xp_by_skill: {},
    }],
  };
  render(<RouteResults catalog={{
    ...catalog,
    items: catalog.items.map((item) => ({ ...item, icon_url: item.id === "game:Ore" ? "mi2icon://localhost/ore.webp" : null })),
  }} report={{ ...report, fastest, fewer_switches: null }} />);
  const step = screen.getByText(label, { selector: "strong" }).closest(".route-step");
  expect(step).toHaveTextContent("Sell Ore ×4");
  expect(step).toHaveTextContent("Bank stock stays untouched");
  expect(step).toHaveTextContent("Earn GP ×20");
  expect(step).not.toHaveTextContent("4 actions");
  expect(step?.querySelector("img")?.src).toContain("/ore.webp");
});

it("shows an on-hit reward before any tree is felled", () => {
  const fastest: RoutePlan = {
    ...path,
    phases: [{ kind: "Execute", label: "Collect sticks", start: 0, end: 1 }],
    steps: [{
      ...path.steps[0],
      activity_id: "game:Tree",
      skill_id: "MelvorBase:Woodcutting",
      label: "Strike the tree",
      actions: 0,
      sub_actions: 1,
      inputs: {},
      outputs: { "game:Stick": 2 },
      bank_withdrawals: {},
      leftovers: {},
      xp_by_skill: {},
    }],
  };
  render(<RouteResults catalog={catalog} report={{ ...report, fastest, fewer_switches: null }} />);
  const step = screen.getByText("Strike the tree", { selector: "strong" }).closest(".route-step");
  expect(step).toHaveTextContent("1 hit");
  expect(step).not.toHaveTextContent("0 actions");
});

it("counts a land purchase and construction separately within a single optional phase", () => {
  const label = "Buy Hillside and build a Sheep Pen";
  const fastest: RoutePlan = {
    ...path,
    upgrade_count: 2,
    upgrades: [label],
    phases: [{ kind: "Upgrade", label, start: 0, end: 1 }],
    steps: [{
      ...path.steps[0], skill_id: "MelvorBase:Ranching", activity_id: "ranch:land_build:Hillside:Pen",
      label, actions: 2, active_hours: 0, finish_hours: 0, inputs: { "game:Ore": 2 },
      outputs: {}, currencies_spent: {}, bank_withdrawals: {}, leftovers: {}, xp_by_skill: {},
    }],
  };
  render(<RouteResults catalog={catalog} report={{ ...report, fastest, fewer_switches: null }} />);
  expect(screen.getByText(/Optional setup/)).toHaveTextContent("2 upgrades");
  expect(screen.getByText("Optional construction")).toBeInTheDocument();
  expect(screen.getByText("Ore ×2")).toHaveTextContent("Use Ore ×2");
});
