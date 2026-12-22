import { useEffect, useMemo, useState } from "react";
import {
  CalendarClock,
  CheckCircle2,
  LoaderCircle,
  Route,
  ShieldAlert,
} from "lucide-react";
import {
  formatAfkScheduleSummary,
  formatHours,
  formatNumber,
  shortEntityId,
} from "../../lib/format";
import { cancelSim, planRoute } from "../../lib/ipc";
import {
  defaultNextUpgrades,
  defaultRoute,
  initialSpecificRoute,
  rememberedRoutes,
  rememberRoute,
} from "../../lib/planner";
import type {
  PlannerGoal,
  PlannerReport,
  PlannerSettings,
} from "../../lib/planner";
import {
  buildPlannerCacheKeyPair,
  lookupPlanner,
  storePlanner,
} from "../../lib/simCache";
import {
  acquireForegroundSim,
  isKeyComputingInBackground,
  subscribeBackgroundSimKey,
} from "../../lib/simScheduler";
import {
  MAX_LIVE_SKILL_LEVEL,
  skillRequirementLevel,
  type CatalogIndexDto,
  type CombatTarget,
  type PlayerProfile,
} from "../../lib/types";
import {
  chainTargetKey,
  describeChainTarget,
} from "../calculator/TargetPicker";
import { RouteResults } from "./RouteResults";

type Props = {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  activeSkill: string | null;
  onLeaveRunning?: () => void;
  initialGoal: PlannerGoal | null;
  onSchedule: () => void;
  cancelGeneration: number;
};
const goals = ["Level", "Mastery", "Item", "Combat"] as const;
type GoalKind = (typeof goals)[number];
const labels = {
  Level: "Skill level",
  Mastery: "Mastery rank",
  Item: "Item quantity",
  Combat: "AFK combat",
};
function goalTitle(goal: PlannerGoal, catalog: CatalogIndexDto) {
  if ("Next" in goal) return "Level 99 in every skill";
  const skill = (id: string) =>
    catalog.skills.find((s) => s.id === id)?.display_name ?? shortEntityId(id);
  if ("Level" in goal)
    return skill(goal.Level.skill_id) + " to level " + goal.Level.level;
  if ("Mastery" in goal)
    return (
      skill(goal.Mastery.skill_id) +
      " · " +
      (catalog.mastery_guild_ranks.find((r) => r.id === goal.Mastery.rank_id)
        ?.display_name ?? "Next rank")
    );
  if ("Item" in goal)
    return (
      (catalog.items.find((i) => i.id === goal.Item.item_id)?.display_name ??
        shortEntityId(goal.Item.item_id)) +
      " ×" +
      formatNumber(goal.Item.quantity) +
      (goal.Item.final_bank ? " in bank" : " more")
    );
  return (
    describeChainTarget({ Combat: goal.Combat.target }, catalog).label +
    " · " +
    (goal.Combat.duration_hours
      ? formatHours(goal.Combat.duration_hours)
      : "Next AFK block")
  );
}

export function PlannerView({
  catalog,
  profile,
  activeSkill,
  initialGoal,
  onSchedule,
  cancelGeneration,
  onLeaveRunning,
}: Props) {
  const [recent, setRecent] = useState(() => rememberedRoutes(profile.id));
  const [draft, setDraft] = useState<PlannerSettings>(() =>
    initialSpecificRoute(profile, catalog, initialGoal, activeSkill, recent),
  );
  const [nextSettings, setNextSettings] = useState<PlannerSettings>(() =>
    recent.find((s) => "Next" in s.goal) ?? {
      goal: { Next: {} }, ...defaultNextUpgrades, excluded_skills: [],
    },
  );
  const [lastUpgradeLimit, setLastUpgradeLimit] = useState(
    defaultNextUpgrades.max_upgrades,
  );
  const [showNext, setShowNext] = useState(
    () => "Next" in (initialGoal ?? recent[0]?.goal ?? {}),
  );
  // History and navigation can select Next. Only an explicit run binds it
  // to the current inputs, so importing another save cannot start a search.
  const [submission, setSubmission] = useState<{
    settings: PlannerSettings;
    inputs?: Pick<Props, "profile" | "catalog">;
  } | null>(() =>
    !showNext && (initialGoal || recent[0]) ? { settings: draft } : null,
  );
  const submitted = submission?.settings;
  const isNext = !!submitted && "Next" in submitted.goal;
  const expired =
    !!submission?.inputs &&
    (submission.inputs.profile !== profile || submission.inputs.catalog !== catalog);
  const resumeOnLeave = isNext ? undefined : onLeaveRunning;
  const [result, setResult] = useState<{
    report: PlannerReport;
    stale: boolean;
    profile: PlayerProfile;
    catalog: CatalogIndexDto;
  } | null>(null);
  const [state, setState] = useState("");
  const [error, setError] = useState("");
  const [stopped, setStopped] = useState(false);
  const resultMismatched =
    !!result && (result.profile !== profile || result.catalog !== catalog);
  const view =
    expired || (stopped && resultMismatched)
      ? null
      : result
        ? { ...result, stale: result.stale || resultMismatched }
        : null;
  const [retry, setRetry] = useState(0);
  const [initialCancel] = useState(cancelGeneration);
  const [filter, setFilter] = useState("");
  const { goal } = draft;
  const kind = Object.keys(goal)[0] as GoalKind;
  const sid =
    "Level" in goal
      ? goal.Level.skill_id
      : "Mastery" in goal
        ? goal.Mastery.skill_id
        : activeSkill;
  const limits = showNext ? nextSettings : draft;
  const update = (v: Partial<Omit<PlannerSettings, "goal">>) => {
    setNextSettings((prev) => ({ ...prev, ...v }));
    if (!showNext) setDraft((prev) => ({ ...prev, ...v }));
  };
  const select = (goal: PlannerGoal) => setDraft((prev) => ({ ...prev, goal }));
  const ranks = catalog.mastery_guild_ranks;
  const rankSkills = useMemo(
    () =>
      Array.from(
        new Set(ranks.flatMap((r) => (r.skill_id ? [r.skill_id] : []))),
      ),
    [ranks],
  );
  const fights = useMemo(() => {
    const entries: { target: CombatTarget; label: string }[] = [];
    for (const enemy of catalog.enemies)
      entries.push({ target: { Enemy: enemy.id }, label: enemy.display_name });
    for (const dungeon of catalog.dungeons)
      entries.push({
        target: { Dungeon: dungeon.id },
        label: "Dungeon · " + dungeon.display_name,
      });
    for (const master of catalog.slayer_masters)
      entries.push({
        target: { SlayerMaster: master.id },
        label: "Slayer · " + master.display_name,
      });
    return entries;
  }, [catalog]);
  const skillName = (id: string) =>
    catalog.skills.find((s) => s.id === id)?.display_name ?? shortEntityId(id);
  const changeKind = (next: GoalKind) => {
    setShowNext(false);
    if (kind === next) return;
    setFilter("");
    if (next === "Level") select(defaultRoute(profile, catalog, sid).goal);
    if (next === "Item")
      select({
        Item: {
          item_id: catalog.items[0]?.id ?? "",
          quantity: 1,
          final_bank: false,
        },
      });
    if (next === "Mastery")
      select({
        Mastery: {
          skill_id:
            sid && rankSkills.includes(sid) ? sid : (rankSkills[0] ?? ""),
        },
      });
    if (next === "Combat")
      select({ Combat: { target: fights[0]?.target ?? { Enemy: "" } } });
  };
  const recipes = useMemo(
    () => catalog.recipes.filter((r) => r.skill_id === sid),
    [catalog, sid],
  );
  const levelAtCap = "Level" in goal &&
    (profile.skills[goal.Level.skill_id]?.level ?? 1) >= MAX_LIVE_SKILL_LEVEL;
  const invalidLevel = "Level" in goal &&
    (!Number.isInteger(goal.Level.level) || goal.Level.level < 1 || goal.Level.level > MAX_LIVE_SKILL_LEVEL);
  const canSubmit =
    kind === "Level"
      ? Boolean(sid) && !levelAtCap && !invalidLevel
      : kind === "Combat"
        ? fights.length > 0
        : kind === "Mastery"
          ? rankSkills.length > 0
          : catalog.items.length > 0;
  const start = (settings: PlannerSettings) => {
    setShowNext("Next" in settings.goal);
    if ("Next" in settings.goal) {
      setNextSettings(settings);
    } else {
      setDraft(settings);
      setFilter("");
    }
    rememberRoute(profile.id, settings);
    setRecent(rememberedRoutes(profile.id));
    setSubmission(
      "Next" in settings.goal ? { settings, inputs: { profile, catalog } } : { settings },
    );
    setResult(null);
    setError("");
    setStopped(false);
    setRetry((i) => i + 1);
  };
  useEffect(() => {
    if (cancelGeneration !== initialCancel) {
      setStopped(true);
      setResult((prev) => (prev?.stale ? null : prev));
    }
  }, [cancelGeneration, initialCancel]);

  useEffect(() => {
    if (expired) {
      setSubmission(null);
      setResult(null);
      setError("");
    } else if (stopped && resultMismatched) {
      setResult(null);
    }
    if (!submitted || stopped || expired) {
      setState("");
      return;
    }
    if (!isNext) rememberRoute(profile.id, submitted);
    const quick = { ...submitted, profile, deep: false };
    const deep = { ...submitted, profile, deep: true };
    // Each manual Next request gets fresh foreground passes. Specific goals
    // can still reuse completed results or join background work.
    const keys = isNext ? null : buildPlannerCacheKeyPair(submitted, profile, catalog);
    const firstKey = keys?.quickKey ?? null;
    const deepKey = keys?.deepKey ?? null;
    const previous = deepKey ? lookupPlanner(deepKey, profile) : null;
    const first = firstKey ? lookupPlanner(firstKey, profile) : null;
    const available =
      previous && !previous.stale
        ? previous
        : first && !first.stale
          ? first
          : (previous ?? first);
    setResult(available ? { ...available, profile, catalog } : null);
    setError("");
    if (previous && !previous.stale) {
      setState("");
      return;
    }
    let live = true;
    let busy = false;
    let release: (() => void) | undefined;
    let unsubscribe: (() => void) | undefined;
    const run = async () => {
      try {
        for (const [req, key] of [
          [quick, firstKey],
          [deep, deepKey],
        ] as const) {
          if (!live) return;
          if (!req.deep && deepKey && isKeyComputingInBackground(deepKey)) continue;
          setState(
            "Next" in req.goal
              ? req.deep
                ? req.max_upgrades > 0
                  ? "Comparing upgrade setup time with training time saved"
                  : "Checking more training options"
                : "Finding your next step"
              : req.deep
                ? "Comparing upgrades and replaying routes"
                : "Finding a first route",
          );
          if (key && isKeyComputingInBackground(key)) {
            await new Promise<void>((resolve) => {
              const detach = subscribeBackgroundSimKey((active) => {
                if (active !== key) unsubscribe?.();
              });
              unsubscribe = () => {
                detach();
                resolve();
              };
            });
          }
          if (!live) return;
          const cached = key ? lookupPlanner(key, profile) : null;
          if (cached && !cached.stale) {
            setResult({ ...cached, profile, catalog });
            continue;
          }
          release ??= acquireForegroundSim();
          busy = true;
          const report = await planRoute(req);
          busy = false;
          if (!live) return;
          if (key) storePlanner(key, profile, report);
          setResult({ report, stale: false, profile, catalog });
        }
      } catch (err) {
        if (live) setError(String(err));
      } finally {
        if (live) setState("");
        busy = false;
        release?.();
      }
    };
    // Delay dispatch until React has committed this profile and goal.
    const timer = window.setTimeout(() => void run(), 0);
    return () => {
      live = false;
      window.clearTimeout(timer);
      unsubscribe?.();
      if (busy) {
        resumeOnLeave?.();
        void cancelSim("planner").catch(() => {});
      }
      release?.();
    };
  }, [catalog, profile, submitted, stopped, retry, isNext, expired, resultMismatched, resumeOnLeave]);

  const hasEdits =
    submitted && JSON.stringify(submitted) !== JSON.stringify(showNext ? nextSettings : draft);
  const validUpgrades =
    Number.isInteger(nextSettings.max_upgrades) && nextSettings.max_upgrades >= 0 &&
    Number.isFinite(nextSettings.setup_hours) && nextSettings.setup_hours >= 0;
  const pin = "Level" in goal ? goal.Level.pin : null;
  const pinnedRecipe = pin
    ? recipes.find((r) => chainTargetKey(r.target) === chainTargetKey(pin))
    : null;
  const match = (text: string) =>
    text.toLowerCase().includes(filter.toLowerCase().trim());
  return (
    <section className="routes" aria-label="Route Planner">
      <header className="route-heading">
        <div>
          <h1>
            <Route size={24} /> Route Planner
          </h1>
          <p>
            From your current bank and unlocks, including supplies and check-in
            waits.
          </p>
        </div>
        <button className="route-link" onClick={onSchedule}>
          <CalendarClock size={16} />
          {formatAfkScheduleSummary(
            profile.afk_schedule,
            profile.offline_cap_hours,
          )}
        </button>
      </header>
      <div className="route-columns">
        <form
          className="route-card route-form"
          onSubmit={(event) => {
            event.preventDefault();
            if (!showNext && canSubmit) start(draft);
          }}
        >
          <button
            type="button"
            className="route-submit"
            aria-pressed={showNext}
            disabled={!validUpgrades || (!!state && isNext && showNext && !hasEdits)}
            onClick={() => start(nextSettings)}
          >
            What to do next
          </button>
          <label className="route-check">
            <input
              type="checkbox"
              checked={nextSettings.max_upgrades > 0}
              onChange={(event) => {
                const enabled = event.target.checked;
                if (!enabled) setLastUpgradeLimit(nextSettings.max_upgrades);
                setShowNext(true);
                setNextSettings({
                  ...nextSettings,
                  max_upgrades: enabled ? lastUpgradeLimit : 0,
                });
              }}
            />
            Include new upgrades and unlocks
          </label>
          <p>
            Simulate the next step toward 99 in every skill on demand.{" "}
            {nextSettings.max_upgrades === 0
              ? "Compare owned setups only."
              : `Allow up to ${nextSettings.max_upgrades} upgrades and ${formatHours(nextSettings.setup_hours)} of prep.`}{" "}
            Adjust these limits under Optional upgrades.
          </p>
          <h2>Choose a specific goal</h2>
          <div className="route-kinds">
            {goals.map((k) => (
              <button
                type="button"
                key={k}
                aria-pressed={!showNext && kind === k}
                onClick={() => changeKind(k)}
              >
                {labels[k]}
              </button>
            ))}
          </div>
          {!showNext && (
            <>
              {"Level" in goal && (
                <>
                  <div className="route-fields">
                    <label>
                      Skill
                      <select
                        value={goal.Level.skill_id}
                        onChange={(e) =>
                          select(
                            defaultRoute(profile, catalog, e.target.value).goal,
                          )
                        }
                      >
                        {catalog.skills.map((s) => (
                          <option key={s.id} value={s.id}>
                            {s.display_name} · {profile.skills[s.id]?.level ?? 1}
                          </option>
                        ))}
                      </select>
                    </label>
                    <label>
                      Level
                      <input
                        required
                        type="number"
                        min={1}
                        disabled={levelAtCap}
                        aria-invalid={invalidLevel}
                        aria-describedby={invalidLevel ? "route-level-error" : undefined}
                        max={MAX_LIVE_SKILL_LEVEL}
                        value={goal.Level.level || ""}
                        onChange={(e) =>
                          select({
                            Level: { ...goal.Level, level: Number(e.target.value) },
                          })
                        }
                      />
                    </label>
                  </div>
                  {invalidLevel && (
                    <p id="route-level-error" role="status">Enter a whole level from 1 to {MAX_LIVE_SKILL_LEVEL}.</p>
                  )}
                  {levelAtCap && (
                    <p role="status">Maximum level {MAX_LIVE_SKILL_LEVEL} reached. Choose another skill or goal.</p>
                  )}
                  {recipes.length > 0 && (
                    <label>
                      Training method
                      <select
                        value={pinnedRecipe?.id ?? ""}
                        onChange={(e) =>
                          select({
                            Level: {
                              ...goal.Level,
                              pin:
                                recipes.find((r) => r.id === e.target.value)
                                  ?.target ?? null,
                            },
                          })
                        }
                      >
                        <option value="">Compare available methods</option>
                        {recipes.map((r, i) => (
                          <option key={r.id + i} value={r.id}>
                            {r.display_name} · Lv{" "}
                            {skillRequirementLevel(r.requirements, r.skill_id)}
                          </option>
                        ))}
                      </select>
                    </label>
                  )}
                  {pin && (
                    <p>
                      Use the chosen method once eligible. Train toward it with
                      available methods first.
                    </p>
                  )}
                </>
              )}
              {"Mastery" in goal && (
                <>
                  <label>
                    Guild
                    <select
                      value={goal.Mastery.skill_id}
                      onChange={(e) =>
                        select({ Mastery: { skill_id: e.target.value } })
                      }
                    >
                      {rankSkills.map((id) => (
                        <option key={id} value={id}>
                          {skillName(id)}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label>
                    Target rank
                    <select
                      value={goal.Mastery.rank_id ?? ""}
                      onChange={(e) =>
                        select({
                          Mastery: {
                            ...goal.Mastery,
                            rank_id: e.target.value || null,
                          },
                        })
                      }
                    >
                      <option value="">Next rank</option>
                      {ranks
                        .filter((r) => r.skill_id === sid)
                        .sort(
                          (a, b) =>
                            a.point_percent_required - b.point_percent_required,
                        )
                        .map((r) => (
                          <option key={r.id} value={r.id}>
                            {r.display_name} ·{" "}
                            {Math.round(100 * r.point_percent_required)}%
                          </option>
                        ))}
                    </select>
                  </label>
                  {sid === "MelvorBase:Thieving" && (
                    <label>
                      Minimum success (%)
                      <input
                        type="number"
                        min={0}
                        max={100}
                        value={Math.round(
                          (goal.Mastery.min_thieving_success_chance ?? 0) * 100,
                        )}
                        onChange={(e) =>
                          select({
                            Mastery: {
                              ...goal.Mastery,
                              min_thieving_success_chance:
                                Number(e.target.value) / 100,
                            },
                          })
                        }
                      />
                    </label>
                  )}
                </>
              )}
              {"Item" in goal && (
                <>
                  <label>
                    Find item
                    <input
                      type="search"
                      value={filter}
                      placeholder="Search your catalog"
                      onChange={(e) => setFilter(e.target.value)}
                    />
                  </label>
                  <label>
                    Item
                    <select
                      value={goal.Item.item_id}
                      onChange={(e) =>
                        select({ Item: { ...goal.Item, item_id: e.target.value } })
                      }
                    >
                      {catalog.items
                        .filter(
                          (i) =>
                            match(i.display_name) || i.id === goal.Item.item_id,
                        )
                        .map((i) => (
                          <option key={i.id} value={i.id}>
                            {i.display_name}
                          </option>
                        ))}
                    </select>
                  </label>
                  <label>
                    Quantity
                    <input
                      type="number"
                      required
                      min={1}
                      max={10000000}
                      value={goal.Item.quantity || ""}
                      onChange={(e) =>
                        select({
                          Item: { ...goal.Item, quantity: Number(e.target.value) },
                        })
                      }
                    />
                  </label>
                  <label className="route-check">
                    <input
                      type="checkbox"
                      checked={goal.Item.final_bank}
                      onChange={(e) =>
                        select({
                          Item: { ...goal.Item, final_bank: e.target.checked },
                        })
                      }
                    />
                    Finish with this many in the bank
                  </label>
                  <p>
                    {formatNumber(
                      profile.owned_pool.bank_quantities[goal.Item.item_id] ?? 0,
                    )}{" "}
                    in bank ·{" "}
                    {goal.Item.final_bank
                      ? "Existing units count toward the target."
                      : "Make this many additional units."}
                  </p>
                </>
              )}
              {"Combat" in goal && (
                <>
                  <label>
                    Encounter
                    <select
                      value={JSON.stringify(goal.Combat.target)}
                      onChange={(e) =>
                        select({
                          Combat: {
                            ...goal.Combat,
                            target: JSON.parse(e.target.value),
                            loadout_override: null,
                            fighting_slayer_task: false,
                          },
                        })
                      }
                    >
                      {"EnemyInArea" in goal.Combat.target && (
                        <option value={JSON.stringify(goal.Combat.target)}>
                          {
                            describeChainTarget(
                              { Combat: goal.Combat.target },
                              catalog,
                            ).label
                          }
                        </option>
                      )}
                      {fights.map((f) => (
                        <option
                          key={JSON.stringify(f.target)}
                          value={JSON.stringify(f.target)}
                        >
                          {f.label}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label>
                    Hours away
                    <input
                      type="number"
                      min="0.01"
                      step="any"
                      max="720"
                      placeholder="Use next AFK block"
                      value={goal.Combat.duration_hours ?? ""}
                      onChange={(e) =>
                        select({
                          Combat: {
                            ...goal.Combat,
                            duration_hours: e.target.value
                              ? Number(e.target.value)
                              : null,
                          },
                        })
                      }
                    />
                  </label>
                  <p>
                    Leave blank for your next check-in, or one hour on Continuous.
                    Deaths and shortages are checked separately.
                  </p>
                  {"Enemy" in goal.Combat.target ||
                  "EnemyInArea" in goal.Combat.target ? (
                    <label className="route-check">
                      <input
                        type="checkbox"
                        checked={goal.Combat.fighting_slayer_task ?? false}
                        onChange={(e) =>
                          select({
                            Combat: {
                              ...goal.Combat,
                              fighting_slayer_task: e.target.checked,
                            },
                          })
                        }
                      />
                      On a Slayer task
                    </label>
                  ) : null}
                  {goal.Combat.loadout_override && (
                    <button
                      type="button"
                      className="route-link"
                      onClick={() =>
                        select({
                          Combat: { ...goal.Combat, loadout_override: null },
                        })
                      }
                    >
                      Reset Lab setup to profile
                    </button>
                  )}
                </>
              )}
            </>
          )}
          <h2>Optional upgrades</h2>
          <div className="route-fields">
            <label>
              Maximum upgrades
              <input
                type="number"
                min={0}
                required
                value={limits.max_upgrades}
                onChange={(e) =>
                  update({ max_upgrades: Number(e.target.value) })
                }
              />
            </label>
            <label>
              Prep hours
              <input
                type="number"
                min={0}
                step="any"
                required
                value={limits.setup_hours}
                onChange={(e) =>
                  update({ setup_hours: Number(e.target.value) })
                }
              />
            </label>
          </div>
          <p>
            Set upgrades to zero for owned setups only. Required supplies always
            count toward the ETA.
          </p>
          <details>
            <summary>
              Exclude optional skills ({limits.excluded_skills.length})
            </summary>
            <div className="route-exclusions">
              {[
                ...(catalog.skills.some((s) => s.is_combat) &&
                !catalog.skills.some((s) => s.id === "MelvorBase:Combat")
                  ? [{ id: "MelvorBase:Combat", display_name: "All combat" }]
                  : []),
                ...catalog.skills,
              ].map((s) => (
                <label key={s.id} className="route-check">
                  <input
                    type="checkbox"
                    checked={limits.excluded_skills.includes(s.id)}
                    onChange={(e) =>
                      update({
                        excluded_skills: e.target.checked
                          ? [...limits.excluded_skills, s.id]
                          : limits.excluded_skills.filter((id) => id !== s.id),
                      })
                    }
                  />
                  {s.display_name}
                </label>
              ))}
            </div>
          </details>
          {!showNext && (
            <button
              type="submit"
              className="route-submit"
              disabled={!canSubmit || (!!state && !hasEdits)}
            >
              Compare routes
            </button>
          )}
          {recent.length > 0 && (
            <details>
              <summary>Recent goals</summary>
              {recent.map((s, i) => (
                <button
                  className="route-link"
                  key={i}
                  type="button"
                  onClick={() => start(s)}
                >
                  {"Next" in s.goal && "Run · "}
                  {goalTitle(s.goal, catalog)}
                </button>
              ))}
            </details>
          )}
        </form>
        <div className="route-results">
          {submitted && (
            <section className="route-card">
              <h2>{goalTitle(submitted.goal, catalog)}</h2>
              {hasEdits && (
                <p>
                  {showNext
                    ? "Choose What to do next to apply these settings."
                    : "Showing the submitted goal. Compare again to apply your edits."}
                </p>
              )}
              {view?.stale && (
                <p className="route-warn">
                  {state
                    ? "Previous profile data · awaiting a fresh estimate"
                    : "Previous profile data · results may be out of date"}
                </p>
              )}
              {state && (
                <div className="route-status" role="status">
                  <LoaderCircle size={16} className="animate-spin" />
                  {state}…{" "}
                  <button
                    className="route-link"
                    onClick={() => {
                      setStopped(true);
                      setResult((prev) => (prev?.stale ? null : prev));
                    }}
                  >
                    Stop
                  </button>
                </div>
              )}
              {stopped && (
                <p>
                  Search stopped. Run the goal again to resume.
                </p>
              )}
              {error && (
                <p role="alert" className="route-warn">
                  {error}
                </p>
              )}
              {view && (
                <p>
                  <CheckCircle2 size={14} />{" "}
                  {view.report.deep ? "Deeper search" : "First estimate"} ·{" "}
                  {view.report.evaluated} options checked ·{" "}
                  {view.report.validated} passed replay
                </p>
              )}
            </section>
          )}
          {!submitted && showNext && (
            <section className="route-card route-intro">
              <Route size={32} />
              <h2>Level 99 in every skill</h2>
              <p>
                Choose What to do next to simulate a batch using your current
                skills, bank and check-in schedule. After importing a save, run
                it again when you’re ready.
              </p>
            </section>
          )}
          {!submitted && !showNext && (
            <section className="route-card route-intro">
              <Route size={32} />
              <h2>Compare two ways to reach the same goal</h2>
              <p>
                See the fastest route found and the one with the fewest switches
                within 5% of its time. Each plan lists what to prepare, how much
                to make, and when to return.
              </p>
              <p>
                <ShieldAlert size={17} /> For unattended batches, the supply
                target is 95% of simulated blocks.
              </p>
            </section>
          )}
          {view && (
            <RouteResults
              key={retry + String(view.report.deep)}
              report={view.report}
              profile={profile}
              catalog={catalog}
            />
          )}
        </div>
      </div>
    </section>
  );
}
