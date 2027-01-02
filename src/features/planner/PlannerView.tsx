import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CalendarClock,
  ArrowRight,
  Layers,
  SlidersHorizontal,
  Target,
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
import {
  cancelSim,
  onPlannerPreview,
  onPlannerProgress,
  planRoute,
} from "../../lib/ipc";
import {
  defaultGuideSettings,
  defaultGuideUpgrades,
  defaultRoute,
  initialSpecificRoute,
  loadPinnedGuide,
  rememberedRoutes,
  rememberRoute,
  savePinnedGuide,
} from "../../lib/planner";
import type {
  GuideGoal,
  GuideProgressEvent,
  PinnedGuideRecord,
  PlannerGoal,
  PlannerReport,
  PlannerSettings,
} from "../../lib/planner";
import {
  buildPlannerCacheKey,
  buildPlannerCacheKeyPair,
  buildProfileCatalogFingerprint,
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
import { GuideTargets, type GuidePreset } from "./GuideTargets";
import { GuideResults } from "./GuideResults";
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
// The guide API uses an empty level map for all skills to 99. A selected
// skill at the level floor never requests XP, even after a profile switch.
function rankOnly(g: GuideGoal) {
  const levels = Object.values(g.targets);
  return levels.length > 0 && levels.every((v) => v === 1) &&
    (g.max_all_masteries || Object.keys(g.mastery_targets ?? {}).length > 0);
}

function goalTitle(goal: PlannerGoal, catalog: CatalogIndexDto) {
  if ("Next" in goal) return "Level 99 in every skill";
  if ("Guide" in goal) {
    const entries = Object.entries(goal.Guide.targets);
    const masteryCount = Object.keys(goal.Guide.mastery_targets ?? {}).length;
    if (rankOnly(goal.Guide)) {
      const count = goal.Guide.max_all_masteries ? entries.length : masteryCount;
      return `Masteries only · ${count} ${count === 1 ? "skill" : "skills"}`;
    }
    const masterySuffix = goal.Guide.max_all_masteries
      ? " + Max Masteries"
      : masteryCount > 0
        ? ` + ${masteryCount} ${masteryCount === 1 ? "Mastery" : "Masteries"}`
        : "";
    if (entries.length === 0) {
      return `Leveling Guide · All skills to 99${masterySuffix}`;
    }
    if (entries.length <= 3) {
      return (
        "Leveling Guide · " +
        entries
          .map(([id, lvl]) => {
            const name =
              catalog.skills.find((s) => s.id === id)?.display_name ??
              shortEntityId(id);
            return `${name} ${lvl}`;
          })
          .join(", ") +
        masterySuffix
      );
    }
    return `Leveling Guide · ${entries.length} selected skills${masterySuffix}`;
  }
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
  catalog: syncedCatalog,
  profile: syncedProfile,
  activeSkill,
  initialGoal,
  onSchedule,
  cancelGeneration,
  onLeaveRunning,
}: Props) {
  // Steam sync replaces both objects even for a metadata-only update.
  // Keep the same request snapshot while every gameplay input matches.
  // Include all bank balances and task progress, even for specific goals.
  const incoming = useMemo(() => ({
    profile: syncedProfile,
    catalog: syncedCatalog,
    fingerprint: buildProfileCatalogFingerprint(syncedProfile, syncedCatalog),
    warnings: JSON.stringify(syncedCatalog.unmodeled_schema_warnings),
  }), [syncedProfile, syncedCatalog]);
  const [snapshot, setSnapshot] = useState(incoming);
  if (snapshot.fingerprint !== incoming.fingerprint || snapshot.warnings !== incoming.warnings) {
    setSnapshot(incoming);
  }
  const { profile, catalog } = snapshot;
  const [recent, setRecent] = useState(() => rememberedRoutes(profile.id));
  const [pinnedGuide, setPinnedGuide] = useState<PinnedGuideRecord | null>(() =>
    loadPinnedGuide(profile.id),
  );
  const [draft, setDraft] = useState<PlannerSettings>(() =>
    initialSpecificRoute(profile, catalog, initialGoal, activeSkill, recent),
  );
  const [guideSettings, setGuideSettings] = useState<PlannerSettings>(() => {
    const fromInit =
      initialGoal && "Guide" in initialGoal
        ? { ...defaultGuideSettings(), goal: initialGoal }
        : null;
    const fromRecent = recent.find((s) => "Guide" in s.goal);
    return fromInit ?? pinnedGuide?.settings ?? fromRecent ?? defaultGuideSettings();
  });
  const [lastUpgradeLimit, setLastUpgradeLimit] = useState(
    defaultGuideUpgrades.max_upgrades,
  );
  const [guidePreset, setGuidePreset] = useState<GuidePreset>(() => {
    const g = "Guide" in guideSettings.goal ? guideSettings.goal.Guide : null;
    if (g && rankOnly(g)) return "masteries";
    const targets = g?.targets ?? {};
    if (Object.keys(targets).length === 0) {
      return "all";
    }
    return "custom";
  });
  const [showGuide, setShowGuide] = useState(
    () => !initialGoal || "Guide" in initialGoal || "Next" in initialGoal,
  );
  const [progressEvent, setProgressEvent] =
    useState<GuideProgressEvent | null>(null);
  // Only an explicit run binds a Guide request to the current inputs, so
  // importing a new save live-syncs the pinned guide instead of auto-crunching.
  const [submission, setSubmission] = useState<{
    settings: PlannerSettings;
    inputs?: Pick<Props, "profile" | "catalog">;
  } | null>(() => {
    if (initialGoal && !("Next" in initialGoal) && !("Guide" in initialGoal)) {
      return { settings: draft };
    }
    return null;
  });
  const submitted = submission?.settings;
  const isGuide = !!submitted && ("Guide" in submitted.goal || "Next" in submitted.goal);
  const expired =
    !!submission?.inputs &&
    (submission.inputs.profile !== profile || submission.inputs.catalog !== catalog);
  const resumeOnLeave = isGuide ? undefined : onLeaveRunning;
  const [result, setResult] = useState<{
    report: PlannerReport;
    stale: boolean;
    profile: PlayerProfile;
    catalog: CatalogIndexDto;
    pinnedRecord?: PinnedGuideRecord | null;
  } | null>(null);
  const [state, setState] = useState("");
  const [error, setError] = useState("");
  const [stopped, setStopped] = useState(false);

  useEffect(() => {
    setPinnedGuide(loadPinnedGuide(profile.id));
    setRecent(rememberedRoutes(profile.id));
  }, [profile.id]);

  const resultMismatched =
    !!result && (result.profile !== profile || result.catalog !== catalog);
  const view = useMemo(
    () =>
      expired || (stopped && resultMismatched)
        ? null
        : result
          ? { ...result, stale: result.stale || resultMismatched }
          : null,
    [expired, stopped, resultMismatched, result],
  );
  const validation = view?.report.guide?.fastest?.route;
  const incomplete = !!validation && validation.completed < validation.trials;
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
  const guideGoal: GuideGoal =
    "Guide" in guideSettings.goal
      ? guideSettings.goal.Guide
      : { targets: {}, allow_sell_surplus: true, use_bank_stock: true };
  const limits = showGuide ? guideSettings : draft;
  const update = (v: Partial<Omit<PlannerSettings, "goal">>) => {
    if (showGuide) setGuideSettings((prev) => ({ ...prev, ...v }));
    else setDraft((prev) => ({ ...prev, ...v }));
  };
  const updateGuideGoal = (patch: Partial<GuideGoal>) => {
    setShowGuide(true);
    setGuideSettings((prev) => ({
      ...prev,
      goal: {
        Guide: {
          ...("Guide" in prev.goal
            ? prev.goal.Guide
            : { targets: {}, allow_sell_surplus: true, use_bank_stock: true }),
          ...patch,
        },
      },
    }));
  };
  const select = (goal: PlannerGoal) => setDraft((prev) => ({ ...prev, goal }));
  const ranks = catalog.mastery_guild_ranks;
  const ranksBySkill = useMemo(() => {
    const map = new Map<string, typeof ranks>();
    for (const r of ranks) {
      if (!r.skill_id) continue;
      const list = map.get(r.skill_id) ?? [];
      list.push(r);
      map.set(r.skill_id, list);
    }
    for (const list of map.values()) {
      list.sort(
        (a, b) =>
          a.point_percent_required - b.point_percent_required ||
          a.id.localeCompare(b.id),
      );
    }
    return map;
  }, [ranks]);
  const rankSkills = useMemo(() => Array.from(ranksBySkill.keys()), [ranksBySkill]);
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
    setShowGuide(false);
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
  const invalidItemQty = "Item" in goal &&
    (!Number.isInteger(goal.Item.quantity) || goal.Item.quantity < 1 || goal.Item.quantity > 10_000_000);
  const invalidCombatDuration =
    "Combat" in goal &&
    goal.Combat.duration_hours != null &&
    (!Number.isFinite(goal.Combat.duration_hours) ||
      goal.Combat.duration_hours < 0.01 ||
      goal.Combat.duration_hours > 720);
  const canSubmit =
    kind === "Level"
      ? Boolean(sid) && !levelAtCap && !invalidLevel
      : kind === "Combat"
        ? fights.length > 0 && !invalidCombatDuration
        : kind === "Mastery"
          ? rankSkills.length > 0
          : catalog.items.length > 0 && !invalidItemQty;
  const start = (settings: PlannerSettings) => {
    const normalizedSettings: PlannerSettings =
      "Combat" in settings.goal && settings.goal.Combat.duration_hours != null
        ? {
            ...settings,
            goal: {
              Combat: {
                ...settings.goal.Combat,
                duration_hours: Math.max(
                  0.01,
                  Math.min(720, settings.goal.Combat.duration_hours),
                ),
              },
            },
          }
        : settings;
    const guideMode = "Guide" in normalizedSettings.goal || "Next" in normalizedSettings.goal;
    setShowGuide(guideMode);
    if (guideMode) {
      if ("Guide" in normalizedSettings.goal) {
        const next = normalizedSettings.goal.Guide;
        if (rankOnly(next)) setGuidePreset("masteries");
        else if (Object.keys(next.targets).length === 0)
          setGuidePreset("all");
        else if (normalizedSettings !== guideSettings) setGuidePreset("custom");
        setGuideSettings(normalizedSettings);
      }
    } else {
      setDraft(normalizedSettings);
      setFilter("");
    }
    rememberRoute(profile.id, normalizedSettings);
    setRecent(rememberedRoutes(profile.id));
    setSubmission(
      guideMode
        ? { settings: normalizedSettings, inputs: { profile, catalog } }
        : { settings: normalizedSettings },
    );
    setResult(null);
    setProgressEvent(null);
    setError("");
    setStopped(false);
    setRetry((i) => i + 1);
  };
  const startRef = useRef(start);
  startRef.current = start;
  const guideSettingsRef = useRef(guideSettings);
  guideSettingsRef.current = guideSettings;
  const onReanchorSubmitted = useCallback(() => {
    startRef.current(submitted ?? guideSettingsRef.current);
  }, [submitted]);
  const onReanchorPinned = useCallback(() => {
    if (pinnedGuide) startRef.current(pinnedGuide.settings);
  }, [pinnedGuide]);
  useEffect(() => {
    if (cancelGeneration !== initialCancel) {
      setStopped(true);
      setError("");
      setResult((prev) => (prev?.stale ? null : prev));
    }
  }, [cancelGeneration, initialCancel]);

  useEffect(() => {
    if (expired) {
      setSubmission(null);
      setResult(null);
      setError("");
    } else if (stopped) {
      setResult((prev) =>
        prev && (prev.profile !== profile || prev.catalog !== catalog) ? null : prev,
      );
    }
    if (!submitted || stopped || expired) {
      setState("");
      setProgressEvent(null);
      return;
    }
    if (!isGuide) rememberRoute(profile.id, submitted);

    // Full Leveling Guide runs a single streaming deep crunch (with Pass-0 preview
    // emitted via `planner:preview`, progress via `planner:progress`, and disk caching!).
    if ("Guide" in submitted.goal) {
      const deepReq = { ...submitted, profile, deep: true };
      const deepKey = buildPlannerCacheKey(deepReq, catalog);
      const cached = lookupPlanner(deepKey, profile);
      if (cached && !cached.stale && cached.report.guide && !cached.report.guide.is_preview) {
        const pinned = savePinnedGuide(profile.id, submitted, cached.report, profile, catalog);
        if (pinned) setPinnedGuide(pinned);
        setResult({
          report: cached.report,
          stale: false,
          profile,
          catalog,
          pinnedRecord: pinned ?? null,
        });
        setState("");
        setProgressEvent(null);
        return;
      }

      let live = true;
      let busy = false;
      let release: (() => void) | undefined;
      let unlistenProgress: (() => void) | undefined;
      let unlistenPreview: (() => void) | undefined;
      const requestId = `guide-${Date.now()}-${retry}`;

      const runGuide = async () => {
        try {
          setState("Building your tailored leveling guide");
          unlistenProgress = await onPlannerProgress((payload) => {
            if (live && busy && payload.request_id === requestId) {
              setProgressEvent(payload.event);
              setState(`${payload.event.stage} — ${payload.event.detail}`);
            }
          });
          unlistenPreview = await onPlannerPreview((payload) => {
            if (live && busy && payload.request_id === requestId) {
              setResult({
                report: payload.report,
                stale: false,
                profile,
                catalog,
                pinnedRecord: null,
              });
            }
          });
          if (!live) return;
          release = acquireForegroundSim();
          busy = true;
          const report = await planRoute(deepReq, false, requestId);
          busy = false;
          if (!live) return;
          storePlanner(deepKey, profile, report);
          const pinned = savePinnedGuide(profile.id, submitted, report, profile, catalog);
          if (pinned) setPinnedGuide(pinned);
          setResult({
            report,
            stale: false,
            profile,
            catalog,
            pinnedRecord: pinned ?? null,
          });
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          if (live && !/cancel/i.test(msg)) setError(msg);
        } finally {
          if (live) {
            setState("");
            setProgressEvent(null);
          }
          busy = false;
          unlistenProgress?.();
          unlistenPreview?.();
          release?.();
        }
      };

      const timer = window.setTimeout(() => void runGuide(), 0);
      return () => {
        live = false;
        window.clearTimeout(timer);
        unlistenProgress?.();
        unlistenPreview?.();
        if (busy) {
          void cancelSim("planner").catch(() => {});
        }
        release?.();
      };
    }

    const quick = { ...submitted, profile, deep: false };
    const deep = { ...submitted, profile, deep: true };
    // Each manual Next/Guide request handles its own caching; specific goals
    // compute quick+deep keys in a single pass and reuse completed/background work.
    const keys = isGuide ? null : buildPlannerCacheKeyPair(submitted, profile, catalog);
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
        const msg = err instanceof Error ? err.message : String(err);
        if (live && !/cancel/i.test(msg)) setError(msg);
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
  }, [catalog, profile, submitted, stopped, retry, isGuide, expired, resumeOnLeave]);

  const hasEdits =
    submitted && JSON.stringify(submitted) !== JSON.stringify(showGuide ? guideSettings : draft);
  const validUpgrades =
    Number.isInteger(guideSettings.max_upgrades) && guideSettings.max_upgrades >= 0 &&
    Number.isFinite(guideSettings.setup_hours) && guideSettings.setup_hours >= 0;
  const customEmpty =
    (guidePreset !== "all" &&
      Object.keys(guideGoal.targets).length === 0) ||
    (guidePreset === "masteries" && !guideGoal.max_all_masteries &&
      Object.keys(guideGoal.mastery_targets ?? {}).length === 0);
  const hasResults = Boolean(submitted || (showGuide && pinnedGuide?.report.guide));
  const disabled = (showGuide ? !validUpgrades || customEmpty ||
    Object.values(guideGoal.targets).some(n => !Number.isInteger(n) || n < 1 || n > MAX_LIVE_SKILL_LEVEL)
    : !canSubmit) || (!!state && !hasEdits);
  const pin = "Level" in goal ? goal.Level.pin : null;
  const pinnedRecipe = pin
    ? recipes.find((r) => chainTargetKey(r.target) === chainTargetKey(pin))
    : null;
  const match = (text: string) =>
    text.toLowerCase().includes(filter.toLowerCase().trim());
  return (
    <section className={hasResults ? "routes" : "routes route-builder"} aria-label="Route Planner">
      <header className="route-heading">
        <div>
          <h1>
            <Route size={24} /> Route Planner
          </h1>
          <p>
            Plan from your current levels, supplies and check-in schedule.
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
            if (!disabled) start(showGuide ? guideSettings : draft);
          }}
        >
          <div className="route-mode" role="group" aria-label="Plan type">
            <button type="button" aria-pressed={showGuide} onClick={() => setShowGuide(true)}>
              <Layers size={17} /> Leveling guide
            </button>
            <button type="button" aria-pressed={!showGuide} onClick={() => setShowGuide(false)}>
              <Target size={17} /> Single goal
            </button>
          </div>
          {showGuide ? (
            <>
              <h2>What would you like to train?</h2>
              <GuideTargets key={retry} compact={hasResults} catalog={catalog} profile={profile} goal={guideGoal}
                preset={guidePreset} ranks={ranksBySkill}
                update={(preset, patch) => {
                  setGuidePreset(preset);
                  updateGuideGoal(patch);
                }} />
            </>
          ) : (
            <>
              <h2>What is your goal?</h2>
              <div className="route-kinds">
                {goals.map(k => (
                  <button type="button" key={k} aria-pressed={kind === k}
                    onClick={() => changeKind(k)}>{labels[k]}</button>
                ))}
              </div>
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
                        onChange={(e) => {
                          const raw = e.target.value.trim();
                          if (raw === "") {
                            select({ Level: { ...goal.Level, level: 0 } });
                            return;
                          }
                          const parsed = Number(raw);
                          if (Number.isFinite(parsed)) {
                            const clamped = Math.max(0, Math.min(1_000_000, parsed));
                            select({ Level: { ...goal.Level, level: clamped } });
                          }
                        }}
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
                        onChange={(e) => {
                          const raw = e.target.value.trim();
                          const num = raw === "" ? 0 : Number(raw);
                          if (Number.isFinite(num)) {
                            const parsed = Math.trunc(num);
                            select({
                              Mastery: {
                                ...goal.Mastery,
                                min_thieving_success_chance:
                                  Math.max(0, Math.min(100, parsed)) / 100,
                              },
                            });
                          }
                        }}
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
                      onChange={(e) => {
                        const raw = e.target.value.trim();
                        if (raw === "") {
                          select({ Item: { ...goal.Item, quantity: 0 } });
                          return;
                        }
                        const num = Number(raw);
                        if (Number.isFinite(num)) {
                          const parsed = Math.trunc(num);
                          select({
                            Item: {
                              ...goal.Item,
                              quantity: Math.max(1, Math.min(10_000_000, parsed)),
                            },
                          });
                        }
                      }}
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
                      onChange={(e) => {
                        const candidates = [
                          ...("EnemyInArea" in goal.Combat.target
                            ? [goal.Combat.target]
                            : []),
                          ...fights.map((f) => f.target),
                        ];
                        const matched = candidates.find(
                          (t) => JSON.stringify(t) === e.target.value,
                        );
                        if (!matched) return;
                        select({
                          Combat: {
                            ...goal.Combat,
                            target: matched,
                            loadout_override: null,
                            fighting_slayer_task: false,
                          },
                        });
                      }}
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
                      onChange={(e) => {
                        const raw = e.target.value.trim();
                        if (!raw) {
                          select({ Combat: { ...goal.Combat, duration_hours: null } });
                          return;
                        }
                        const parsed = Number(raw);
                        if (Number.isFinite(parsed) && parsed >= 0) {
                          select({
                            Combat: {
                              ...goal.Combat,
                              duration_hours: Math.min(720, parsed),
                            },
                          });
                        }
                      }}
                      onBlur={() => {
                        if (
                          goal.Combat.duration_hours != null &&
                          goal.Combat.duration_hours < 0.01
                        ) {
                          select({ Combat: { ...goal.Combat, duration_hours: 0.01 } });
                        }
                      }}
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
          <details className="route-options" key={showGuide ? "guide" : "single"}>
            <summary><SlidersHorizontal size={15} /> Route settings
              <small>{limits.max_upgrades ? "Up to " + limits.max_upgrades + " upgrades" : "Owned setups"}
                {limits.excluded_skills.length > 0 && " · " + limits.excluded_skills.length + " excluded"}
              </small>
            </summary>
            <div className="route-options-body">
              {showGuide && <>
                <label className="route-check">
                  <input type="checkbox" checked={guideGoal.allow_sell_surplus}
                    onChange={e => updateGuideGoal({ allow_sell_surplus: e.target.checked })} />
                  Sell newly produced surplus for GP
                </label>
                <label className="route-check">
                  <input type="checkbox" checked={guideSettings.max_upgrades > 0}
                    onChange={e => {
                      if (!e.target.checked) setLastUpgradeLimit(guideSettings.max_upgrades);
                      update({ max_upgrades: e.target.checked ? lastUpgradeLimit : 0 });
                    }} />
                  Allow upgrades that save time
                </label>
              </>}
              <div className="route-fields">
                <label>
                  Maximum upgrades
                  <input
                    type="number"
                    min={0}
                    max={100}
                    required
                    value={limits.max_upgrades}
                    onChange={(e) => {
                      const raw = e.target.value.trim();
                      const num = raw === "" ? 0 : Number(raw);
                      if (Number.isFinite(num)) {
                        const parsed = Math.trunc(num);
                        update({ max_upgrades: Math.max(0, Math.min(100, parsed)) });
                      }
                    }}
                  />
                </label>
                <label>
                  Prep hours
                  <input
                    type="number"
                    min={0}
                    max={10000}
                    step="any"
                    required
                    value={limits.setup_hours}
                    onChange={(e) => {
                      const raw = e.target.value.trim();
                      const parsed = raw === "" ? 0 : Number(raw);
                      if (Number.isFinite(parsed)) {
                        update({ setup_hours: Math.max(0, Math.min(10_000, parsed)) });
                      }
                    }}
                  />
                </label>
              </div>
              <p>
                Set upgrades to zero to use owned setups. Required supplies still count toward the time estimate.
              </p>
              <details>
                <summary>
                  Exclude optional skills ({limits.excluded_skills.length})
                </summary>
                {limits.excluded_skills.length > 0 && <button type="button" className="route-link"
                  onClick={() => update({ excluded_skills: [] })}>Clear exclusions</button>}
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
            </div>
          </details>
          <button type="submit" className="route-submit" disabled={disabled}>
            {showGuide ? "Build Leveling Guide" : "Compare routes"} <ArrowRight size={17} />
          </button>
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
                  {("Next" in s.goal || "Guide" in s.goal) && "Run · "}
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
                  {showGuide
                    ? "Click Build Leveling Guide to apply your updated skills or settings."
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
                  <span>{state}…</span>
                  <button
                    className="route-link"
                    onClick={() => {
                      setStopped(true);
                      setError("");
                      setResult((prev) => (prev?.stale ? null : prev));
                    }}
                  >
                    Stop
                  </button>
                </div>
              )}
              {progressEvent && state && (
                <div className="guide-progress-bar" aria-label="Guide progress">
                  <div
                    className="guide-progress-fill"
                    style={{
                      width: `${Math.max(4, Math.min(100, Math.round(progressEvent.fraction * 100)))}%`,
                    }}
                  />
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
                  {incomplete && !view.report.guide?.is_preview
                    ? <ShieldAlert size={14} /> : <CheckCircle2 size={14} />}{" "}
                  {view.report.guide?.is_preview
                    ? state
                      ? "Fast macro preview (deep optimization running)"
                      : "Fast macro preview (stopped before deep refinement)"
                    : view.report.deep
                      ? incomplete ? "Deep guide with incomplete runs" : "Deep validated guide"
                      : "First estimate"}{" "}
                  · {view.report.evaluated} options checked ·{" "}
                  {view.report.validated} replay attempts
                </p>
              )}
            </section>
          )}
          {view?.report.guide ? (
            <GuideResults
              key={`submitted-${retry}-${view.report.guide.is_preview ? "preview" : "final"}-${view.pinnedRecord?.savedAtMs ?? ""}`}
              catalog={catalog}
              profile={profile}
              report={view.report}
              guide={view.report.guide}
              pinnedRecord={
                view.report.guide.is_preview ? null : (view.pinnedRecord ?? null)
              }
              isRefining={Boolean(state)}
              onReanchor={onReanchorSubmitted}
            />
          ) : !submitted && showGuide && pinnedGuide?.report.guide ? (
            <GuideResults
              key={`pinned-${profile.id}-${pinnedGuide.savedAtMs}`}
              catalog={catalog}
              profile={profile}
              report={pinnedGuide.report}
              guide={pinnedGuide.report.guide}
              pinnedRecord={pinnedGuide}
              isRefining={false}
              onReanchor={onReanchorPinned}
            />
          ) : view ? (
            <RouteResults
              key={`${retry}-${String(view.report.deep)}-${String(view.stale)}-${snapshot.fingerprint}`}
              showIngredients={!!submitted && "Mastery" in submitted.goal && !view.stale}
              report={view.report}
              profile={profile}
              catalog={catalog}
            />
          ) : null}
        </div>
      </div>
    </section>
  );
}
