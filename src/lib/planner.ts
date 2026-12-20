import { stableStringify } from "./stableStringify";
import { MAX_LIVE_SKILL_LEVEL } from "./types";
import type {
  CatalogIndexDto,
  ChainTarget,
  CombatTarget,
  PlayerProfile,
  SkillLoadout,
} from "./types";

export type PlannerGoal =
  | { Next: Record<string, never> }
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
// Match the Rust serde defaults. The planner, ranking badge and prewarm
// history can all describe the same goal with different optional fields.
export function canonicalSettings(settings: PlannerSettings): PlannerSettings {
  const { goal, max_upgrades, setup_hours, excluded_skills } = settings;
  let normalized = goal;
  if ("Mastery" in goal) {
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

const historyKey = (id: string) => "mi2.route.v1." + id;
export function rememberedRoutes(id: string): PlannerSettings[] {
  try {
    const items = JSON.parse(localStorage.getItem(historyKey(id)) ?? "[]");
    const seen = new Set<string>();
    return Array.isArray(items)
      ? items
          .filter(
            (s) =>
              s?.goal &&
              (!("Level" in s.goal) ||
                (Number.isInteger(s.goal.Level?.level) &&
                  s.goal.Level.level >= 1 &&
                  s.goal.Level.level <= MAX_LIVE_SKILL_LEVEL)) &&
              Array.isArray(s.excluded_skills) &&
              Number.isInteger(s.max_upgrades) &&
              Number.isFinite(s.setup_hours),
          )
          .map(({ nextSettingsVersion, ...settings }) => {
            // Legacy Next entries always stored zero limits, regardless of the draft.
            if ("Next" in settings.goal && !nextSettingsVersion &&
                settings.max_upgrades === 0 && settings.setup_hours === 0)
              return { ...settings, ...defaultNextUpgrades };
            return settings;
          })
          .filter((settings) => {
            const key = routeSignature(settings as PlannerSettings);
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
  const previous = recent.find((s) => !("Next" in s.goal)) ?? defaultRoute(profile, catalog, skill);
  return goal && !("Next" in goal) ? { ...previous, goal } : previous;
}
