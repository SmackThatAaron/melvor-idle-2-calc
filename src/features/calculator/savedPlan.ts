import { MAX_LIVE_SKILL_LEVEL } from "../../lib/types";
import type {
  CalcMode,
  CatalogIndexDto,
  ChainNodeOverride,
  ChainRequest,
  ChainTarget,
  ObjectiveMetric,
  PlayerProfile,
  ProgressionMode,
  RateDenominator,
  SkillLoadout,
  TrialDepth,
} from "../../lib/types";
import { artisanModesForRecipe, chainTargetKey, isTier1DisabledEntity } from "./TargetPicker";
import type { PinnedBaseline } from "./PinBaselineBar";

// Rankings equip the whole skill, including intermediate crafts. Ordinary
// Auto Equip edits apply only to their own node. Keep that distinction on resume.
export interface PlanNodeOverride extends ChainNodeOverride {
  rankedSkillId?: string;
}

export function rankedGear(
  target: ChainTarget, skillId: string, key?: string | null, loadout?: SkillLoadout | null,
): PlanOptions["nodeOverrides"] {
  if (!key || !loadout) return {};
  return { [key]: { loadout, rankedSkillId: "Combat" in target ? "MelvorBase:Combat" : skillId } };
}

export function planGear(
  profile: PlayerProfile, overrides: PlanOptions["nodeOverrides"],
): Pick<ChainRequest, "profile" | "node_overrides"> {
  for (const [key, rawOverride] of Object.entries(overrides)) {
    if (!rawOverride || typeof rawOverride !== "object") continue;
    const { rankedSkillId, ...node } = rawOverride;
    if (!rankedSkillId || !node.loadout) continue;
    // Only the ranked root carries a skill default. Keep its pin for
    // enemy-specific gear and leave all manual child pins intact.
    return {
      profile: {
        ...profile,
        skill_loadouts: { ...profile.skill_loadouts, [rankedSkillId]: node.loadout },
      },
      node_overrides: { ...overrides, [key]: node },
    };
  }
  return { profile, node_overrides: overrides };
}

export interface PlanOptions {
  target: ChainTarget;
  mode: CalcMode;
  objective: ObjectiveMetric;
  progressionMode: ProgressionMode;
  selfSupply: boolean;
  nodeOverrides: Record<string, PlanNodeOverride>;
  keepByproducts: string[];
}

export interface SavedPlan extends PlanOptions {
  fingerprint: string;
  loadoutFingerprint?: string;
  view?: "tree" | "dag" | "afk" | "roi";
  denominator: RateDenominator;
  previewLocked: boolean;
  trialDepth: TrialDepth;
  automaticDepth?: boolean;
  baseline: (PinnedBaseline & { options?: PlanOptions }) | null;
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function validMode(mode: unknown): mode is CalcMode {
  if (mode === "SteadyState" || mode === "MaxFromStock" || mode === "AfkSchedule") {
    return true;
  }
  if (!isPlainObject(mode)) return false;
  if ("TargetQuantity" in mode) {
    return (
      typeof mode.TargetQuantity === "number" &&
      Number.isSafeInteger(mode.TargetQuantity) &&
      mode.TargetQuantity >= 1
    );
  }
  if ("TargetLevel" in mode) {
    const tl = mode.TargetLevel;
    return (
      isPlainObject(tl) &&
      (tl.skill_id == null || typeof tl.skill_id === "string") &&
      typeof tl.target_level === "number" &&
      Number.isInteger(tl.target_level) &&
      tl.target_level >= 2 &&
      tl.target_level <= MAX_LIVE_SKILL_LEVEL
    );
  }
  if ("TargetXp" in mode) {
    const tx = mode.TargetXp;
    return (
      isPlainObject(tx) &&
      (tx.skill_id == null || typeof tx.skill_id === "string") &&
      typeof tx.xp_gain === "number" &&
      Number.isFinite(tx.xp_gain) &&
      tx.xp_gain > 0
    );
  }
  if ("TargetDuration" in mode) {
    return (
      typeof mode.TargetDuration === "number" &&
      Number.isFinite(mode.TargetDuration) &&
      mode.TargetDuration > 0
    );
  }
  return false;
}

function validObjective(v: unknown): v is ObjectiveMetric {
  return (
    v === "TrueNetGpPerHr" ||
    v === "EffectiveTargetXpPerHr" ||
    v === "TotalXpPerHr" ||
    v === "FastestTime" ||
    v === "BestAfkSchedule"
  );
}

function validProgressionMode(v: unknown): v is ProgressionMode {
  return v === "Dynamic" || v === "FrozenSnapshot";
}

function validDenominator(v: unknown): v is RateDenominator {
  return v === "ActiveTime" || v === "WallClockMax";
}

function validNodeOverrides(v: unknown): v is Record<string, PlanNodeOverride> {
  return isPlainObject(v) && Object.values(v).every((node) => isPlainObject(node));
}

function validTarget(target: unknown, catalog: CatalogIndexDto): target is ChainTarget {
  if (!isPlainObject(target)) return false;
  if ("Item" in target) {
    const itemTarget = target.Item;
    return (
      isPlainObject(itemTarget) &&
      typeof itemTarget.item_id === "string" &&
      catalog.items.some(
        (item) =>
          item.id === itemTarget.item_id &&
          !isTier1DisabledEntity(item.id, item.display_name),
      )
    );
  }
  if ("Currency" in target) {
    const curTarget = target.Currency;
    return (
      isPlainObject(curTarget) &&
      typeof curTarget.currency_id === "string" &&
      catalog.currencies.some((cur) => cur.id === curTarget.currency_id)
    );
  }
  if ("Combat" in target) {
    const combat = target.Combat;
    if (!isPlainObject(combat)) return false;
    if ("Dungeon" in combat) {
      return typeof combat.Dungeon === "string" && catalog.dungeons.some((d) => d.id === combat.Dungeon);
    }
    if ("SlayerMaster" in combat) {
      return (
        typeof combat.SlayerMaster === "string" &&
        catalog.slayer_masters.some((m) => m.id === combat.SlayerMaster)
      );
    }
    if ("EnemyInArea" in combat) {
      const ea = combat.EnemyInArea;
      return (
        isPlainObject(ea) &&
        typeof ea.enemy_id === "string" &&
        typeof ea.area_id === "string" &&
        catalog.enemies.some(
          (e) => e.id === ea.enemy_id && e.area_ids.includes(ea.area_id as string),
        )
      );
    }
    return typeof combat.Enemy === "string" && catalog.enemies.some((e) => e.id === combat.Enemy);
  }
  if ("SkillAction" in target && isPlainObject(target.SkillAction) && "Fishing" in target.SkillAction) {
    const fishing = target.SkillAction.Fishing;
    if (!isPlainObject(fishing) || typeof fishing.recipe_id !== "string") return false;
    const priority = fishing.priority_product_id;
    if (priority != null && typeof priority !== "string") return false;
    return catalog.recipes.some(
      (r) =>
        r.id === fishing.recipe_id &&
        r.skill_id === "MelvorBase:Fishing" &&
        (!priority || r.product_item_ids.includes(priority)),
    );
  }
  if ("SkillAction" in target && isPlainObject(target.SkillAction) && "Artisan" in target.SkillAction) {
    const artisan = target.SkillAction.Artisan;
    if (
      !isPlainObject(artisan) ||
      typeof artisan.skill_id !== "string" ||
      typeof artisan.recipe_id !== "string"
    ) {
      return false;
    }
    const modeId = artisan.alternative_reward_mode_id;
    if (modeId != null && typeof modeId !== "string") return false;
    if (modeId) {
      return artisanModesForRecipe(catalog, artisan.skill_id, artisan.recipe_id).some(
        (mode) => mode.id === modeId,
      );
    }
  }
  try {
    const key = chainTargetKey(target as ChainTarget);
    return catalog.recipes.some(
      (r) => chainTargetKey(r.target) === key && !isTier1DisabledEntity(r.id, r.display_name, r.category),
    );
  } catch {
    return false;
  }
}

function validPlanOptions(v: unknown, catalog: CatalogIndexDto): v is PlanOptions {
  return (
    isPlainObject(v) &&
    validTarget(v.target, catalog) &&
    validMode(v.mode) &&
    validObjective(v.objective) &&
    validProgressionMode(v.progressionMode) &&
    typeof v.selfSupply === "boolean" &&
    validNodeOverrides(v.nodeOverrides) &&
    Array.isArray(v.keepByproducts) &&
    v.keepByproducts.every((k) => typeof k === "string")
  );
}

function validBaselineReport(v: unknown, catalog: CatalogIndexDto): boolean {
  if (!isPlainObject(v)) return false;
  if (!validTarget(v.target, catalog) || !validMode(v.mode) || !validDenominator(v.denominator)) {
    return false;
  }
  return (
    typeof v.denominator_hours === "number" &&
    Number.isFinite(v.denominator_hours) &&
    typeof v.true_net_gp_per_hr === "number" &&
    Number.isFinite(v.true_net_gp_per_hr) &&
    typeof v.effective_target_xp_per_hr === "number" &&
    Number.isFinite(v.effective_target_xp_per_hr) &&
    typeof v.total_combined_xp_per_hr === "number" &&
    Number.isFinite(v.total_combined_xp_per_hr) &&
    typeof v.death_probability === "number" &&
    Number.isFinite(v.death_probability) &&
    typeof v.output_gp === "number" &&
    Number.isFinite(v.output_gp) &&
    typeof v.byproduct_gp === "number" &&
    Number.isFinite(v.byproduct_gp) &&
    typeof v.direct_gp === "number" &&
    Number.isFinite(v.direct_gp) &&
    typeof v.banked_gp === "number" &&
    Number.isFinite(v.banked_gp) &&
    typeof v.gp_non_self_farmed_consumables === "number" &&
    Number.isFinite(v.gp_non_self_farmed_consumables)
  );
}

const planKey = (profileId: string) => "mi2.plan.v1." + profileId;

// Node loadouts come from recommendations. Preserve manual pins on the same path.
export function withoutLoadouts(overrides: PlanOptions["nodeOverrides"]) {
  const next: PlanOptions["nodeOverrides"] = {};
  if (!isPlainObject(overrides)) return next;
  for (const [path, override] of Object.entries(overrides)) {
    if (!isPlainObject(override)) continue;
    if (!override.loadout) {
      next[path] = override;
      continue;
    }
    const { loadout: _removed, rankedSkillId: _skill, ...rest } = override;
    if (Object.keys(rest).length) next[path] = rest;
  }
  return next;
}

// A comparison that used old gear cannot safely restore its captured options.
export function baselineWithoutLoadouts(baseline: SavedPlan["baseline"]) {
  const overrides = baseline?.options?.nodeOverrides;
  return isPlainObject(overrides) &&
    Object.values(overrides).some((o) => isPlainObject(o) && o.loadout)
    ? null
    : baseline;
}

export function readPlan(profileId: string, catalog: CatalogIndexDto, loadoutFingerprint?: string): SavedPlan | null {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(planKey(profileId)) ?? "null");
    if (
      !isPlainObject(raw) ||
      !validTarget(raw.target, catalog) ||
      !validMode(raw.mode) ||
      !validObjective(raw.objective) ||
      !validProgressionMode(raw.progressionMode) ||
      !validDenominator(raw.denominator) ||
      typeof raw.selfSupply !== "boolean" ||
      typeof raw.previewLocked !== "boolean" ||
      !validNodeOverrides(raw.nodeOverrides) ||
      !Array.isArray(raw.keepByproducts) ||
      !raw.keepByproducts.every((k) => typeof k === "string") ||
      (raw.automaticDepth !== undefined && typeof raw.automaticDepth !== "boolean") ||
      (raw.trialDepth !== 2000 && raw.trialDepth !== 10000)
    )
      return null;
    const plan = raw as unknown as SavedPlan;
    if (plan.view && !["tree", "dag", "afk", "roi"].includes(plan.view)) plan.view = "tree";
    if (plan.baseline != null) {
      if (
        !isPlainObject(plan.baseline) ||
        typeof plan.baseline.label !== "string" ||
        !validBaselineReport(plan.baseline.report, catalog) ||
        (plan.baseline.options !== undefined && !validPlanOptions(plan.baseline.options, catalog))
      ) {
        plan.baseline = null;
      }
    } else {
      plan.baseline = null;
    }
    // Never reuse node paths, source overrides or comparisons from a different game patch.
    if (plan.fingerprint !== (catalog.fingerprint?.melvor_base_md5 ?? "")) {
      return { ...plan, nodeOverrides: {}, keepByproducts: [], baseline: null };
    }
    // Legacy plans lack provenance.
    if (!loadoutFingerprint || plan.loadoutFingerprint !== loadoutFingerprint) {
      plan.nodeOverrides = withoutLoadouts(plan.nodeOverrides);
      plan.baseline = baselineWithoutLoadouts(plan.baseline);
    }
    return plan;
  } catch {
    return null;
  }
}

export function writePlan(profileId: string, plan: SavedPlan) {
  try {
    localStorage.setItem(planKey(profileId), JSON.stringify(plan));
  } catch {
    // The current run remains usable if storage is unavailable.
  }
}
