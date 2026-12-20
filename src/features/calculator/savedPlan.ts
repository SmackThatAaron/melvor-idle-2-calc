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
  for (const [key, { rankedSkillId, ...node }] of Object.entries(overrides)) {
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
  baseline: (PinnedBaseline & { options?: PlanOptions }) | null;
}

function validLevelGoal(mode: CalcMode) {
  if (typeof mode !== "object" || !("TargetLevel" in mode)) return true;
  const level = mode.TargetLevel?.target_level;
  return Number.isInteger(level) && level >= 2 && level <= MAX_LIVE_SKILL_LEVEL;
}

function validTarget(target: ChainTarget, catalog: CatalogIndexDto) {
  if ("Item" in target)
    return catalog.items.some(
      (item) => item.id === target.Item.item_id && !isTier1DisabledEntity(item.id, item.display_name),
    );
  if ("Currency" in target)
    return catalog.currencies.some((cur) => cur.id === target.Currency.currency_id);
  if ("Combat" in target) {
    const combat = target.Combat;
    if ("Dungeon" in combat) return catalog.dungeons.some((d) => d.id === combat.Dungeon);
    if ("SlayerMaster" in combat)
      return catalog.slayer_masters.some((m) => m.id === combat.SlayerMaster);
    if ("EnemyInArea" in combat)
      return catalog.enemies.some(
        (e) => e.id === combat.EnemyInArea.enemy_id && e.area_ids.includes(combat.EnemyInArea.area_id),
      );
    return catalog.enemies.some((e) => e.id === combat.Enemy);
  }
  if ("SkillAction" in target && "Fishing" in target.SkillAction) {
    const { recipe_id, priority_product_id } = target.SkillAction.Fishing;
    return catalog.recipes.some(
      (r) =>
        r.id === recipe_id &&
        r.skill_id === "MelvorBase:Fishing" &&
        (!priority_product_id || r.product_item_ids.includes(priority_product_id)),
    );
  }
  if ("SkillAction" in target && "Artisan" in target.SkillAction) {
    const { skill_id, recipe_id, alternative_reward_mode_id } = target.SkillAction.Artisan;
    if (alternative_reward_mode_id) {
      return artisanModesForRecipe(catalog, skill_id, recipe_id).some(
        (mode) => mode.id === alternative_reward_mode_id,
      );
    }
  }
  const key = chainTargetKey(target);
  return catalog.recipes.some(
    (r) => chainTargetKey(r.target) === key && !isTier1DisabledEntity(r.id, r.display_name, r.category),
  );
}

const planKey = (profileId: string) => "mi2.plan.v1." + profileId;

// Node loadouts come from recommendations. Preserve manual pins on the same path.
export function withoutLoadouts(overrides: PlanOptions["nodeOverrides"]) {
  const next = { ...overrides };
  for (const [path, override] of Object.entries(overrides)) {
    if (!override.loadout) continue;
    const { loadout: _removed, rankedSkillId: _skill, ...rest } = override;
    if (Object.keys(rest).length) next[path] = rest;
    else delete next[path];
  }
  return next;
}

// A comparison that used old gear cannot safely restore its captured options.
export function baselineWithoutLoadouts(baseline: SavedPlan["baseline"]) {
  const overrides = baseline?.options?.nodeOverrides;
  return overrides && Object.values(overrides).some(o => o.loadout) ? null : baseline;
}

export function readPlan(profileId: string, catalog: CatalogIndexDto, loadoutFingerprint?: string): SavedPlan | null {
  try {
    const plan: SavedPlan = JSON.parse(localStorage.getItem(planKey(profileId)) ?? "null");
    if (
      !plan ||
      !validTarget(plan.target, catalog) ||
      !plan.mode ||
      !validLevelGoal(plan.mode) ||
      !plan.nodeOverrides ||
      !Array.isArray(plan.keepByproducts) ||
      ![2000, 10000].includes(plan.trialDepth)
    )
      return null;
    if (plan.view && !["tree", "dag", "afk", "roi"].includes(plan.view)) plan.view = "tree";
    if (
      plan.baseline &&
      (!plan.baseline.report?.target ||
        typeof plan.baseline.label !== "string" ||
        (plan.baseline.options &&
          (!validTarget(plan.baseline.options.target, catalog) ||
            !validLevelGoal(plan.baseline.options.mode))))
    )
      plan.baseline = null;
    if (
      typeof plan.mode === "object" &&
      "TargetQuantity" in plan.mode &&
      (!Number.isSafeInteger(plan.mode.TargetQuantity) || plan.mode.TargetQuantity < 1)
    )
      return null;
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
