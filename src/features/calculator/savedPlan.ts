import type {
  CalcMode,
  CatalogIndexDto,
  ChainNodeOverride,
  ChainTarget,
  ObjectiveMetric,
  ProgressionMode,
  RateDenominator,
  TrialDepth,
} from "../../lib/types";
import { artisanModesForRecipe, chainTargetKey, isTier1DisabledEntity } from "./TargetPicker";
import type { PinnedBaseline } from "./PinBaselineBar";

export interface PlanOptions {
  target: ChainTarget;
  mode: CalcMode;
  objective: ObjectiveMetric;
  progressionMode: ProgressionMode;
  selfSupply: boolean;
  nodeOverrides: Record<string, ChainNodeOverride>;
  keepByproducts: string[];
}

export interface SavedPlan extends PlanOptions {
  fingerprint: string;
  view?: "tree" | "dag" | "afk" | "roi";
  denominator: RateDenominator;
  previewLocked: boolean;
  trialDepth: TrialDepth;
  baseline: (PinnedBaseline & { options?: PlanOptions }) | null;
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

export function readPlan(profileId: string, catalog: CatalogIndexDto): SavedPlan | null {
  try {
    const plan: SavedPlan = JSON.parse(localStorage.getItem(planKey(profileId)) ?? "null");
    if (
      !plan ||
      !validTarget(plan.target, catalog) ||
      !plan.mode ||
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
        (plan.baseline.options && !validTarget(plan.baseline.options.target, catalog)))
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
