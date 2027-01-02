import { stableHash } from "./fingerprint";
import { stableStringify } from "./stableStringify";
import { MAX_LIVE_SKILL_LEVEL } from "./types";
import type {
  CatalogIndexDto,
  ChainTarget,
  CombatTarget,
  PlayerProfile,
  SkillLoadout,
} from "./types";

export type GuideGoal = {
  targets: Record<string, number>;
  mastery_targets?: Record<string, string>;
  max_all_masteries?: boolean;
  allow_sell_surplus: boolean;
  use_bank_stock: boolean;
};

export type PlannerGoal =
  | { Next: Record<string, never> }
  | { Guide: GuideGoal }
  | { Level: { skill_id: string; level: number; pin?: ChainTarget | null } }
  | { Item: { item_id: string; quantity: number; final_bank: boolean } }
  | {
      Mastery: {
        skill_id: string;
        rank_id?: string | null;
        min_thieving_success_chance?: number | null;
      };
    }
  | {
      Combat: {
        target: CombatTarget;
        duration_hours?: number | null;
        loadout_override?: SkillLoadout | null;
        fighting_slayer_task?: boolean;
      };
    };

export interface PlannerSettings {
  goal: PlannerGoal;
  max_upgrades: number;
  setup_hours: number;
  excluded_skills: string[];
}
export interface PlannerRequest extends PlannerSettings {
  profile: PlayerProfile;
  deep: boolean;
}
type Stock = Record<string, number>;
export interface PlanStep {
  mastery?: { skill_id: string; task_ids: string[]; bundle_titles?: string[] };
  activity_id: string;
  skill_id: string;
  label: string;
  setup_key: string;
  start_hours: number;
  finish_hours: number;
  next_interaction_hours: number;
  active_hours: number;
  passive_hours: number;
  wait_hours: number;
  actions: number;
  sub_actions?: number;
  inputs: Stock;
  outputs: Stock;
  currencies_spent: Stock;
  currencies_gained: Stock;
  bank_withdrawals: Stock;
  leftovers: Stock;
  required_outputs?: Stock;
  xp_by_skill: Stock;
  complete: boolean;
}
export interface RouteSummary {
  label: string;
  hours: number;
  setup_hours: number;
  manual_switches: number;
}
export interface RoutePlan extends RouteSummary {
  next_interaction_hours: number;
  wait_hours: number;
  check_ins: number;
  phases: {
    kind: "Prepare" | "Upgrade" | "Execute" | "Milestone";
    label: string;
    start: number;
    end: number;
  }[];
  steps: PlanStep[];
  crafts: {
    recipe_id: string;
    mean_actions: number;
    min_actions: number;
    max_actions: number;
    mean_products: Stock;
  }[];
  upgrade_count?: number;
  upgrades: string[];
  buffers: {
    label: string;
    mean: Stock;
    recommended: Stock;
    covered: number;
    trials: number;
    extra_hours: number;
    mean_hours: number;
    prepared_hours: number;
  }[];
  bulk_prep?: {
    mean_hours: number;
    prepared_hours: number;
    extra_hours: number;
  } | null;
  completed: number;
  trials: number;
  p10: number;
  p90: number;
  warnings: string[];
  final_levels: Stock;
}
export interface CombatBlockSample {
  trials: number;
  covered: number;
  deaths: number;
  hit_deaths: number;
  food_deaths: number;
  stalled: number;
  depleted: number;
  unavailable: number;
  coverage: number;
  coverage_low: number;
  coverage_high: number;
  average_elapsed_hours: number;
  average_kills: number;
  average_clears: number;
  average_xp_by_skill: Stock;
  average_items_looted?: Stock;
  average_currency_looted?: Stock;
  average_currency_consumed?: Stock;
  average_items_consumed?: Stock;
  average_prayer_points?: number;
  lethal_hit_warning: boolean;
}
interface CombatStock {
  items: Stock;
  prayer_points: number;
}
export interface CombatSetup {
  duration_hours?: number;
  label: string;
  loadout: SkillLoadout;
  feasible: boolean;
  mean_stock: CombatStock;
  recommended_stock: CombatStock;
  additional_stock: CombatStock;
  calibration: CombatBlockSample;
  validation: CombatBlockSample;
  actionable_reasons: string[];
  used_final_holdout: boolean;
}
export interface GuideProgressEvent {
  stage: string;
  stage_index: number;
  stage_total: number;
  fraction: number;
  detail: string;
  elapsed_ms: number;
}

export interface PlannerProgressPayload {
  request_id: string;
  event: GuideProgressEvent;
}

export interface PlannerPreviewPayload {
  request_id: string;
  report: PlannerReport;
}

export interface PassiveDirective {
  lane: string;
  activity_id: string;
  label: string;
  slots: number;
  duration_hours: number;
  supplies_needed: Stock;
  expected_outputs: Stock;
  expected_xp: number;
  note: string;
}

export interface UnlockMilestone {
  id: string;
  budget_exempt?: boolean;
  kind: string;
  label: string;
  affected_skills: string[];
  setup_hours: number;
  saved_hours: number;
  net_hours: number;
  prereq_levels: Record<string, number>;
  check_items?: string[];
}

export interface GuidePhase {
  id: string;
  title: string;
  summary: string;
  kind: string;
  start_hours: number;
  finish_hours: number;
  duration_hours: number;
  active_step_start: number;
  active_step_end: number;
  skills_advanced: Record<string, [number, number]>;
  target_checkpoints: Record<string, number>;
  synergies: string[];
  unlocks_gained: UnlockMilestone[];
  passive_directives: PassiveDirective[];
}

export interface NextActionCard {
  phase_id: string;
  step_index: number;
  active_label: string;
  active_skill_id: string;
  active_actions: number;
  active_hours: number;
  next_interaction_hours: number;
  collect_targets: Stock;
  collect_required?: Stock;
  passive_directives: PassiveDirective[];
  upcoming_unlock?: string | null;
  reason: string;
}

export interface GuideStrategy {
  label: string;
  route: RoutePlan;
  macro_phases: GuidePhase[];
  what_to_do_next?: NextActionCard | null;
  unlock_summary: UnlockMilestone[];
  synergy_highlights: string[];
  passive_summary: PassiveDirective[];
  total_hours: number;
  active_hours: number;
  passive_hours: number;
  is_preview: boolean;
  final_mastery_ranks?: Record<string, string[]>;
}

export interface GuideReport {
  targets: Record<string, number>;
  already_complete: Record<string, number>;
  mastery_targets?: Record<string, string>;
  already_complete_masteries?: Record<string, string>;
  allow_sell_surplus: boolean;
  use_bank_stock: boolean;
  is_preview: boolean;
  elapsed_ms: number;
  fastest?: GuideStrategy | null;
  fewer_switches?: GuideStrategy | null;
  synergy_highlights: string[];
  unlock_summary: UnlockMilestone[];
  shadow_price_top_items: [string, number][];
}

export interface PlannerReport {
  next?: {
    at_99: number;
    total: number;
    useful_xp: Stock;
    upgrades_checked?: number;
    upgrade?: {
      labels: string[];
      affected_skills: string[];
      setup_hours: number;
      saved_hours: number;
      net_hours: number;
    } | null;
  } | null;
  guide?: GuideReport | null;
  deep: boolean;
  fastest: RoutePlan | null;
  fewer_switches: RoutePlan | null;
  alternatives: RouteSummary[];
  rejected: string[];
  evaluated: number;
  validated: number;
  warnings: string[];
  combat: CombatSetup[];
}
const defaultUpgrades = { max_upgrades: 2, setup_hours: 8 };
// A major Astrology node alone can require four minors. Leave room for
// another investment while keeping specific-goal defaults unchanged.
export const defaultNextUpgrades = { max_upgrades: 6, setup_hours: 24 };
export const defaultGuideUpgrades = { max_upgrades: 10, setup_hours: 120 };

export function defaultGuideSettings(
  targets: Record<string, number> = {},
  maxAllMasteries = false,
): PlannerSettings {
  return {
    goal: {
      Guide: {
        targets,
        mastery_targets: {},
        max_all_masteries: maxAllMasteries,
        allow_sell_surplus: true,
        use_bank_stock: true,
      },
    },
    ...defaultGuideUpgrades,
    excluded_skills: [],
  };
}

// Match the Rust serde defaults. The planner, ranking badge and prewarm
// history can all describe the same goal with different optional fields.
export function canonicalSettings(settings: PlannerSettings): PlannerSettings {
  const { goal, max_upgrades, setup_hours, excluded_skills } = settings;
  let normalized = goal;
  if ("Guide" in goal) {
    const g = goal.Guide;
    const sortedTargets: Record<string, number> = {};
    for (const k of Object.keys(g.targets ?? {}).sort()) {
      const v = g.targets[k];
      if (Number.isInteger(v) && v >= 1 && v <= MAX_LIVE_SKILL_LEVEL) {
        sortedTargets[k] = v;
      }
    }
    const sortedMasteries: Record<string, string> = {};
    for (const k of Object.keys(g.mastery_targets ?? {}).sort()) {
      const v = g.mastery_targets?.[k];
      if (typeof v === "string" && v.length > 0) {
        sortedMasteries[k] = v;
      }
    }
    normalized = {
      Guide: {
        targets: sortedTargets,
        mastery_targets: sortedMasteries,
        max_all_masteries: Boolean(g.max_all_masteries),
        allow_sell_surplus: g.allow_sell_surplus ?? true,
        use_bank_stock: g.use_bank_stock ?? true,
      },
    };
  } else if ("Mastery" in goal) {
    const m = goal.Mastery;
    normalized = { Mastery: {
      skill_id: m.skill_id,
      rank_id: m.rank_id ?? null,
      min_thieving_success_chance: m.min_thieving_success_chance ?? 0,
    } };
  } else if ("Level" in goal) {
    normalized = { Level: { ...goal.Level, pin: goal.Level.pin ?? null } };
  } else if ("Combat" in goal) {
    const c = goal.Combat;
    normalized = { Combat: {
      target: c.target,
      duration_hours: c.duration_hours ?? null,
      loadout_override: c.loadout_override ?? null,
      fighting_slayer_task: c.fighting_slayer_task ?? false,
    } };
  }
  return { goal: normalized, max_upgrades, setup_hours, excluded_skills: [...new Set(excluded_skills)].sort() };
}

const routeSignature = (s: PlannerSettings) => stableStringify(canonicalSettings(s));

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function isValidCombatTarget(target: unknown): target is CombatTarget {
  if (!isRecord(target)) return false;
  if ("Enemy" in target) return typeof target.Enemy === "string" && target.Enemy.length > 0;
  if ("Dungeon" in target) return typeof target.Dungeon === "string" && target.Dungeon.length > 0;
  if ("SlayerMaster" in target) {
    return typeof target.SlayerMaster === "string" && target.SlayerMaster.length > 0;
  }
  if ("EnemyInArea" in target) {
    const inner = target.EnemyInArea;
    return (
      isRecord(inner) &&
      typeof inner.enemy_id === "string" &&
      inner.enemy_id.length > 0 &&
      typeof inner.area_id === "string" &&
      inner.area_id.length > 0
    );
  }
  return false;
}

export function isValidPlannerGoal(goal: unknown): goal is PlannerGoal {
  if (!isRecord(goal)) return false;
  if ("Next" in goal) return isRecord(goal.Next);
  if ("Guide" in goal) {
    const g = goal.Guide;
    return (
      isRecord(g) &&
      isRecord(g.targets) &&
      typeof g.allow_sell_surplus === "boolean" &&
      typeof g.use_bank_stock === "boolean"
    );
  }
  if ("Level" in goal) {
    const lv = goal.Level;
    return (
      isRecord(lv) &&
      typeof lv.skill_id === "string" &&
      lv.skill_id.length > 0 &&
      Number.isInteger(lv.level) &&
      (lv.level as number) >= 1 &&
      (lv.level as number) <= MAX_LIVE_SKILL_LEVEL
    );
  }
  if ("Item" in goal) {
    const it = goal.Item;
    return (
      isRecord(it) &&
      typeof it.item_id === "string" &&
      it.item_id.length > 0 &&
      Number.isInteger(it.quantity) &&
      (it.quantity as number) >= 1 &&
      typeof it.final_bank === "boolean"
    );
  }
  if ("Mastery" in goal) {
    const m = goal.Mastery;
    return isRecord(m) && typeof m.skill_id === "string" && m.skill_id.length > 0;
  }
  if ("Combat" in goal) {
    const c = goal.Combat;
    return isRecord(c) && isValidCombatTarget(c.target);
  }
  return false;
}

function isValidPlannerSettings(s: unknown): s is PlannerSettings {
  return (
    isRecord(s) &&
    isValidPlannerGoal(s.goal) &&
    Array.isArray(s.excluded_skills) &&
    s.excluded_skills.every((sk) => typeof sk === "string") &&
    Number.isInteger(s.max_upgrades) &&
    (s.max_upgrades as number) >= 0 &&
    Number.isFinite(s.setup_hours) &&
    (s.setup_hours as number) >= 0
  );
}

const historyKey = (id: string) => "mi2.route.v1." + id;
export function rememberedRoutes(id: string): PlannerSettings[] {
  try {
    const items = JSON.parse(localStorage.getItem(historyKey(id)) ?? "[]");
    const seen = new Set<string>();
    return Array.isArray(items)
      ? items
          .filter(isValidPlannerSettings)
          .map((item) => {
            const { nextSettingsVersion, ...settings } = item as PlannerSettings & {
              nextSettingsVersion?: number;
            };
            // Legacy Next entries always stored zero limits, regardless of the draft.
            if ("Next" in settings.goal && !nextSettingsVersion &&
                settings.max_upgrades === 0 && settings.setup_hours === 0)
              return { ...settings, ...defaultNextUpgrades };
            return settings;
          })
          .filter((settings) => {
            const key = routeSignature(settings);
            if (seen.has(key)) return false;
            seen.add(key);
            return true;
          })
          .slice(0, 3)
      : [];
  } catch {
    return [];
  }
}

export function rememberRoute(id: string, settings: PlannerSettings) {
  const key = routeSignature(settings);
  try {
    localStorage.setItem(
      historyKey(id),
      JSON.stringify(
        [
          settings,
          ...rememberedRoutes(id).filter((s) => routeSignature(s) !== key),
        ].slice(0, 3).map((s) =>
          "Next" in s.goal ? { ...s, nextSettingsVersion: 1 } : s,
        ),
      ),
    );
  } catch {
    /* Session-only use is fine when storage is disabled. */
  }
}

export function defaultRoute(
  profile: PlayerProfile,
  catalog: CatalogIndexDto,
  skill?: string | null,
): PlannerSettings {
  const sid =
    catalog.skills.find((s) => s.id === skill)?.id ??
    catalog.skills.find((s) => !s.is_combat)?.id ??
    catalog.skills[0]?.id ??
    "";
  return {
    goal: {
      Level: {
        skill_id: sid,
        level: Math.min(MAX_LIVE_SKILL_LEVEL, (profile.skills[sid]?.level ?? 1) + 1),
      },
    },
    ...defaultUpgrades,
    excluded_skills: [],
  };
}

/** A link to a specific goal inherits the last specific goal's setup limits. */
export function initialSpecificRoute(
  profile: PlayerProfile,
  catalog: CatalogIndexDto,
  goal: PlannerGoal | null,
  skill?: string | null,
  recent = rememberedRoutes(profile.id),
): PlannerSettings {
  const previous =
    recent.find((s) => !("Next" in s.goal) && !("Guide" in s.goal)) ??
    defaultRoute(profile, catalog, skill);
  return goal && !("Next" in goal) && !("Guide" in goal)
    ? { ...previous, goal }
    : previous;
}

export const GUIDE_MODEL = 18;

function stripNullishProps(v: unknown): unknown {
  if (Array.isArray(v)) {
    return v.map(stripNullishProps);
  }
  if (isRecord(v)) {
    const out: Record<string, unknown> = {};
    for (const [k, val] of Object.entries(v)) {
      if (val !== null && val !== undefined) {
        out[k] = stripNullishProps(val);
      }
    }
    return out;
  }
  return v;
}

export function guideConditions(profile: PlayerProfile, fingerprint?: CatalogIndexDto["fingerprint"]) {
  return stableHash(stripNullishProps({
    model: GUIDE_MODEL,
    fingerprint,
    mode: profile.gamemode,
    schema: profile.schema_version,
    autoSwap: profile.hunting_auto_swap ?? false,
    keep: [...(profile.keep_items ?? [])].sort(),
    afk: profile.afk_schedule,
    cap: profile.offline_cap_hours,
    weather: profile.time_weather,
    gear: profile.equipped_items,
    tools: profile.equipped_toolbelt_items,
    kits: profile.skill_loadouts,
    animalKits: profile.hunting_animal_configs ?? {},
    enemyKits: profile.slayer_preferences.enemy_loadouts,
    skippedEnemies: [...profile.slayer_preferences.global_skip_enemies].sort(),
    // Live task progress changes on every kill. Only compare the player's
    // assignment rules when deciding whether a pinned guide is out of date.
    masterPolicies: Object.fromEntries(Object.entries(profile.slayer_preferences.masters).map(([id, m]) => [
      id,
      {
        blocked: [...m.blocked_enemies].sort(),
        skipped: [...m.skipped_enemies].sort(),
        extended: [...m.extended_enemies].sort(),
        auto: m.auto_slayer,
        resume: m.resume_current_task ?? false,
      },
    ])),
    sources: profile.preferred_sources,
    locks: [...(profile.locked_bank_items ?? [])].sort(),
  }));
}

export interface PinnedGuideRecord {
  version: 1;
  savedAtMs: number;
  settings: PlannerSettings;
  report: PlannerReport;
  baselineLevels: Record<string, number>;
  baselineXp?: Record<string, number>;
  conditions?: string;
  sessionOnly?: boolean;
  baselineBank: Record<string, number>;
}

const pinnedGuideKey = (profileId: string) => "mi2.activeGuide.v1." + profileId;

function isValidNumberRecord(v: unknown): v is Record<string, number> {
  return (
    isRecord(v) &&
    Object.values(v).every((n) => typeof n === "number" && Number.isFinite(n))
  );
}

function isValidGuideStrategy(s: unknown): s is GuideStrategy {
  if (!isRecord(s)) return false;
  if (!isRecord(s.route)) return false;
  return (
    Array.isArray(s.macro_phases) &&
    Array.isArray(s.unlock_summary) &&
    Array.isArray(s.synergy_highlights) &&
    Array.isArray(s.passive_summary) &&
    Array.isArray(s.route.steps) &&
    isValidNumberRecord(s.route.final_levels) &&
    Array.isArray(s.route.buffers)
  );
}

export function loadPinnedGuide(profileId: string): PinnedGuideRecord | null {
  try {
    const raw = localStorage.getItem(pinnedGuideKey(profileId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as unknown;
    if (
      !isRecord(parsed) ||
      parsed.version !== 1 ||
      typeof parsed.savedAtMs !== "number" ||
      !Number.isFinite(parsed.savedAtMs) ||
      !isValidNumberRecord(parsed.baselineLevels) ||
      (parsed.baselineXp != null && !isValidNumberRecord(parsed.baselineXp)) ||
      !isValidNumberRecord(parsed.baselineBank) ||
      !isRecord(parsed.report) ||
      !Array.isArray(parsed.report.warnings) ||
      !Array.isArray(parsed.report.rejected) ||
      !isRecord(parsed.report.guide) ||
      !isValidNumberRecord(parsed.report.guide.targets) ||
      !isValidNumberRecord(parsed.report.guide.already_complete) ||
      (parsed.report.guide.fastest != null && !isValidGuideStrategy(parsed.report.guide.fastest)) ||
      (parsed.report.guide.fewer_switches != null &&
        !isValidGuideStrategy(parsed.report.guide.fewer_switches)) ||
      !isValidPlannerSettings(parsed.settings) ||
      !("Guide" in parsed.settings.goal)
    ) {
      return null;
    }
    return parsed as unknown as PinnedGuideRecord;
  } catch {
    return null;
  }
}

export function savePinnedGuide(
  profileId: string,
  settings: PlannerSettings,
  report: PlannerReport,
  profile: PlayerProfile,
  catalog?: CatalogIndexDto,
): PinnedGuideRecord | null {
  if (!report.guide || report.guide.is_preview) return null;
  const baselineLevels: Record<string, number> = {};
  for (const [sid, prog] of Object.entries(profile.skills)) {
    baselineLevels[sid] = prog.level;
  }
  // Strip redundant top-level route copies from the persisted record while preserving
  // report.guide.fastest / report.guide.fewer_switches (and leaving in-memory `report` untouched).
  const persistedReport: PlannerReport = {
    ...report,
    fastest: null,
    fewer_switches: null,
  };
  const record: PinnedGuideRecord = {
    version: 1,
    savedAtMs: Date.now(),
    settings: canonicalSettings(settings),
    report: persistedReport,
    baselineLevels,
    baselineXp: Object.fromEntries(Object.entries(profile.skills).map(([id, skill]) => [id, skill.xp])),
    conditions: guideConditions(profile, catalog?.fingerprint),
    baselineBank: {
      ...profile.owned_pool.bank_quantities,
      ...profile.owned_pool.consumable_quantities,
    },
  };
  try {
    localStorage.setItem(pinnedGuideKey(profileId), JSON.stringify(record));
  } catch {
    record.sessionOnly = true;
    // Remove any stale persisted guide so an older record is never reloaded after QuotaExceededError.
    try {
      localStorage.removeItem(pinnedGuideKey(profileId));
    } catch {
      /* Ignore storage cleanup errors. */
    }
  }
  return record;
}

export function clearPinnedGuide(profileId: string): void {
  try {
    localStorage.removeItem(pinnedGuideKey(profileId));
  } catch {
    /* Ignore storage errors. */
  }
}

export function clearProfilePlannerStorage(profileId: string): void {
  clearPinnedGuide(profileId);
  try {
    localStorage.removeItem(historyKey(profileId));
  } catch {
    /* Ignore storage errors. */
  }
}
