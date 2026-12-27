import {
  ArrowRight,
  Award,
  Lock,
  Search,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Sprout,
  Trophy,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  ThievingAdvisoryBadge,
  ThievingMinSuccessFilterBar,
} from "../../components/ThievingAdvisoryCard";
import { formatCompact, formatGp, formatHours, formatNumber } from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import { getThievingAdvisories } from "../../lib/ipc";
import {
  buildRankingsCacheKey,
  buildThievingAdvisoriesCacheKey,
  getCachedRankings,
  getCachedThievingAdvisories,
  setCachedThievingAdvisories,
  subscribeSimCache,
} from "../../lib/simCache";
import {
  MAX_LIVE_SKILL_LEVEL,
  evaluateRequirementsLocal,
  getEffectiveConsumableQty,
  standardXpForLevel,
  type CalcMode,
  type CatalogIndexDto,
  type ChainSimulationReport,
  type ChainTarget,
  type ItemQty,
  type ObjectiveMetric,
  type PlayerProfile,
  type RankingRequest,
  skillRequirementLevel,
  type SkillRankingRow,
  type ThievingSafetyAdvisory,
} from "../../lib/types";
import {
  MasteryRushPanel,
  NextRankTime,
  resolveMasterySkillId,
} from "../rankings/MasteryRushPanel";
import { chainTargetKey, fuzzyScore, isTier1DisabledEntity } from "./TargetPicker";
import { actionsForXp, estimateTrainingGoal, trainingXp } from "./trainingRates";

export interface SkillMethodsWidgetProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  previewLocked: boolean;
  activeSkillId: string | null;
  onSelectSkillId?: (skillId: string) => void;
  selectedTarget: ChainTarget | null;
  onSelectTarget: (target: ChainTarget, locked?: boolean) => void;
  mode: CalcMode;
  onChangeMode: (mode: CalcMode) => void;
  objective: ObjectiveMetric;
  report: ChainSimulationReport | null;
  onOpenRankingsForSkill?: (skillId: string, objective: ObjectiveMetric) => void;
  onOpenSeedFinder?: () => void;
}

interface SkillMethodRow {
  key: string;
  target: ChainTarget;
  targetKey: string;
  entityId: string;
  isDungeon?: boolean;
  name: string;
  iconUrl: string | null;
  category: string;
  reqLevel: number;
  unlocked: boolean;
  lockReason: string | null;
  baseXp: number;
  baseIntervalSec: number;
  baseSellGp: number;
  dropCount: number;
  ingredientCount: number;
  ingredients?: ItemQty[];
  priorityFishName?: string | null;
}

function estimateRawBankCrafts(
  ingredients: ItemQty[] | undefined,
  profile: PlayerProfile,
): number | null {
  if (!ingredients || ingredients.length === 0) return null;
  let minCrafts: number | null = null;
  for (const ing of ingredients) {
    if (!ing.quantity || ing.quantity <= 0) continue;
    const bankQty = getEffectiveConsumableQty(profile.owned_pool, ing.item_id);
    const crafts = Math.floor(bankQty / ing.quantity);
    minCrafts = minCrafts === null ? crafts : Math.min(minCrafts, crafts);
  }
  return minCrafts;
}

type MethodTableSort = "bestXp" | "bestGp" | "level";

function isRowSafe(sim: SkillRankingRow | undefined): boolean {
  if (!sim) return true;
  if (sim.lethal_oneshot_warning) return false;
  return Number.isFinite(sim.death_probability) && sim.death_probability < 0.01;
}

function isCombatTargetSameEntity(a: ChainTarget | null, b: ChainTarget): boolean {
  if (!a || !("Combat" in a) || !("Combat" in b)) return false;
  const ac = a.Combat;
  const bc = b.Combat;
  if ("Dungeon" in ac && "Dungeon" in bc) return ac.Dungeon === bc.Dungeon;
  if ("SlayerMaster" in ac && "SlayerMaster" in bc) return ac.SlayerMaster === bc.SlayerMaster;
  const aEnemy = "Enemy" in ac ? ac.Enemy : "EnemyInArea" in ac ? ac.EnemyInArea.enemy_id : null;
  const bEnemy = "Enemy" in bc ? bc.Enemy : "EnemyInArea" in bc ? bc.EnemyInArea.enemy_id : null;
  return aEnemy !== null && aEnemy === bEnemy;
}

function cleanCategoryLabel(raw: string | null | undefined, fallback: string): string {
  if (!raw) return fallback;
  const stripped = raw.replace(/^[^:]+:/, "").replace(/([a-z])([A-Z])/g, "$1 $2");
  return stripped.trim() || fallback;
}

function computePlayerCombatLevel(profile: PlayerProfile): number {
  const lv = (id: string, fallback = 1) => Math.max(1, profile.skills[id]?.level ?? fallback);
  const atk = lv("MelvorBase:Attack");
  const str = lv("MelvorBase:Strength");
  const def = lv("MelvorBase:Defence");
  const hp = lv("MelvorBase:Hitpoints", 10);
  const rng = lv("MelvorBase:Ranged");
  const mag = lv("MelvorBase:Magic");
  const pray = lv("MelvorBase:Prayer");
  const base = 0.25 * (def + hp + Math.floor(pray / 2));
  const offense = Math.max(0.325 * (atk + str), 0.4875 * rng, 0.4875 * mag);
  return Math.max(1, Math.floor(base + offense));
}

export function SkillMethodsWidget({
  catalog,
  profile,
  previewLocked,
  activeSkillId,
  onSelectSkillId,
  selectedTarget,
  onSelectTarget,
  mode,
  onChangeMode,
  objective,
  report,
  onOpenRankingsForSkill,
  onOpenSeedFinder,
}: SkillMethodsWidgetProps) {
  const [categoryFilter, setCategoryFilter] = useState<string>("All");
  const [searchQuery, setSearchQuery] = useState("");
  const [includeLockedRows, setIncludeLockedRows] = useState(previewLocked);
  useEffect(() => setIncludeLockedRows(previewLocked), [previewLocked]);
  const [customTargetLevel, setCustomTargetLevel] = useState<number | null>(null);
  const [levelDraft, setLevelDraft] = useState<string | null>(null);
  const [activeSubTab, setActiveSubTab] = useState<"methods" | "mastery">("methods");
  const [minThievingSuccess, setMinThievingSuccess] = useState<number>(0);
  const [masteryBank, setMasteryBank] = useState(true);
  const [showBelowThresholdThieving, setShowBelowThresholdThieving] = useState(false);
  const [advisoryBundle, setAdvisoryBundle] = useState<{
    key: string;
    value: Record<string, ThievingSafetyAdvisory>;
  } | null>(null);
  const [rankingsCacheTick, setRankingsCacheTick] = useState(0);
  const [userSortOverride, setUserSortOverride] = useState<MethodTableSort | null>(null);

  const effectiveSkillId = useMemo(() => {
    if (activeSkillId) return activeSkillId;
    if (typeof mode === "object" && "TargetLevel" in mode && mode.TargetLevel.skill_id) return mode.TargetLevel.skill_id;
    if (typeof mode === "object" && "TargetXp" in mode && mode.TargetXp.skill_id) return mode.TargetXp.skill_id;
    if (report?.target_skill_id) return report.target_skill_id;
    if (report?.root.skill_id) return report.root.skill_id;
    const firstNonCombat = catalog?.skills.find((s) => !s.is_combat);
    return firstNonCombat?.id ?? catalog?.skills[0]?.id ?? null;
  }, [activeSkillId, mode, report?.target_skill_id, report?.root.skill_id, catalog?.skills]);

  const skillSummary = useMemo(
    () => catalog?.skills.find((s) => s.id === effectiveSkillId) ?? null,
    [catalog?.skills, effectiveSkillId],
  );

  const isAggregateCombat = effectiveSkillId === "MelvorBase:Combat";
  const isSlayerView = effectiveSkillId === "MelvorBase:Slayer";
  const isCombatView = isAggregateCombat || Boolean(skillSummary?.is_combat);
  const isCombatOrSlayer = isCombatView || isSlayerView;
  const combatSkills = useMemo(
    () => (catalog?.skills ?? []).filter((s) => s.is_combat),
    [catalog?.skills],
  );

  // Live-subscribe to background prewarm / ranking cache updates so every Enemy, Dungeon, and
  // Skill method automatically populates with exact 1:1 simulated XP/hr & GP/hr without clicking!
  useEffect(() => {
    return subscribeSimCache((bucket) => {
      if (bucket === "rankings") {
        setRankingsCacheTick((t) => t + 1);
      }
    });
  }, []);

  // Reset manual sort override when switching skills so Combat defaults to Best XP/hr
  useEffect(() => {
    setUserSortOverride(null);
  }, [effectiveSkillId]);

  const cachedSimLookup = useMemo(() => {
    const byTargetKey = new Map<string, SkillRankingRow>();
    const byCombatEntityId = new Map<string, SkillRankingRow>();
    const byRecipeKey = new Map<string, SkillRankingRow>();
    if (!catalog || !effectiveSkillId) {
      return { byTargetKey, byCombatEntityId, byRecipeKey, hasAny: false };
    }

    // Check prewarmed & cached ranking buckets in priority order (current stats only)
    const candidateSpecs: Array<{
      skill_id: string | null;
      objective: ObjectiveMetric;
      use_bank_stock: boolean;
      include_craft_ups: boolean;
    }> = isCombatView
      ? [
          {
            skill_id: "MelvorBase:Combat",
            objective: "EffectiveTargetXpPerHr",
            use_bank_stock: true,
            include_craft_ups: false,
          },
          {
            skill_id: "MelvorBase:Combat",
            objective: "TrueNetGpPerHr",
            use_bank_stock: true,
            include_craft_ups: true,
          },
          {
            skill_id: null,
            objective: "TrueNetGpPerHr",
            use_bank_stock: true,
            include_craft_ups: true,
          },
          {
            skill_id: null,
            objective: "TrueNetGpPerHr",
            use_bank_stock: false,
            include_craft_ups: true,
          },
        ]
      : isSlayerView
        ? [
            {
              skill_id: "MelvorBase:Slayer",
              objective: "EffectiveTargetXpPerHr",
              use_bank_stock: true,
              include_craft_ups: false,
            },
            {
              skill_id: null,
              objective: "TrueNetGpPerHr",
              use_bank_stock: true,
              include_craft_ups: true,
            },
            {
              skill_id: null,
              objective: "TrueNetGpPerHr",
              use_bank_stock: false,
              include_craft_ups: true,
            },
          ]
        : [
            {
              skill_id: effectiveSkillId,
              objective: "EffectiveTargetXpPerHr",
              use_bank_stock: true,
              include_craft_ups: false,
            },
            {
              skill_id: effectiveSkillId,
              objective: "TrueNetGpPerHr",
              use_bank_stock: true,
              include_craft_ups: true,
            },
            {
              skill_id: null,
              objective: "TrueNetGpPerHr",
              use_bank_stock: true,
              include_craft_ups: true,
            },
            {
              skill_id: null,
              objective: "TrueNetGpPerHr",
              use_bank_stock: false,
              include_craft_ups: true,
            },
          ];

    const preferBetterRow = (existing: SkillRankingRow | undefined, incoming: SkillRankingRow) => {
      if (!existing) return true;
      if (!!existing.blocked_reason !== !!incoming.blocked_reason) return !incoming.blocked_reason;
      const exSafe = isRowSafe(existing);
      const inSafe = isRowSafe(incoming);
      if (exSafe !== inSafe) return inSafe;
      return trainingXp(incoming, effectiveSkillId) > trainingXp(existing, effectiveSkillId);
    };

    for (const spec of candidateSpecs) {
      const req: RankingRequest = {
        profile,
        skill_id: spec.skill_id,
        objective: spec.objective,
        schedule_aware: false,
        preview_locked: previewLocked,
        use_bank_stock: spec.use_bank_stock,
        optimize_owned_gear: true,
        include_craft_ups: spec.include_craft_ups,
      };
      const key = buildRankingsCacheKey(req, catalog);
      const hit = getCachedRankings(key);
      if (!hit) continue;

      for (const r of hit.value) {
        const tKey = chainTargetKey(r.target);
        if (!byTargetKey.has(tKey)) {
          byTargetKey.set(tKey, r);
        }
        if ("Combat" in r.target) {
          const cid = r.target_id;
          if (preferBetterRow(byCombatEntityId.get(cid), r)) {
            byCombatEntityId.set(cid, r);
          }
        } else {
          const rKey = `${r.skill_id}:${r.target_id}`;
          if (!byRecipeKey.has(rKey)) {
            byRecipeKey.set(rKey, r);
          }
        }
      }
    }

    return {
      byTargetKey,
      byCombatEntityId,
      byRecipeKey,
      hasAny: byTargetKey.size > 0 || byCombatEntityId.size > 0 || byRecipeKey.size > 0,
    };
  }, [catalog, profile, effectiveSkillId, isCombatView, isSlayerView, previewLocked, rankingsCacheTick]);

  const activeSort: MethodTableSort =
    userSortOverride ?? (isCombatOrSlayer && cachedSimLookup.hasAny ? "bestXp" : "level");

  const skillProg = effectiveSkillId ? profile.skills[effectiveSkillId] : undefined;
  const combatLevel = useMemo(() => computePlayerCombatLevel(profile), [profile]);
  const currentLevel = isAggregateCombat ? combatLevel : Math.max(1, skillProg?.level ?? 1);
  const currentXp = isAggregateCombat
    ? combatSkills.reduce((sum, s) => sum + (profile.skills[s.id]?.xp ?? 0), 0)
    : Math.max(standardXpForLevel(currentLevel), skillProg?.xp ?? 0);

  const modeTargetLevel =
    typeof mode === "object" && "TargetLevel" in mode &&
      (mode.TargetLevel.skill_id ?? report?.target_skill_id ?? effectiveSkillId) === effectiveSkillId
      ? mode.TargetLevel.target_level
      : null;

  const minTargetLevel = Math.min(MAX_LIVE_SKILL_LEVEL, currentLevel + 1);
  const defaultTargetLevel = currentLevel < 60 ? 60 : MAX_LIVE_SKILL_LEVEL;
  const targetLevel = Math.max(
    minTargetLevel,
    Math.min(MAX_LIVE_SKILL_LEVEL, modeTargetLevel ?? customTargetLevel ?? defaultTargetLevel),
  );

  // Clear local draft & custom target whenever the user switches to a different skill
  useEffect(() => {
    setLevelDraft(null);
    setCustomTargetLevel(null);
  }, [effectiveSkillId]);

  const masterySkillId = useMemo(
    () => resolveMasterySkillId(catalog, effectiveSkillId),
    [catalog, effectiveSkillId],
  );

  const targetXp = standardXpForLevel(targetLevel);
  const currentLevelStartXp = standardXpForLevel(currentLevel);
  const xpRemaining = Math.max(0, targetXp - currentXp);
  const progressPct =
    targetXp > currentLevelStartXp
      ? Math.min(100, Math.max(0, ((currentXp - currentLevelStartXp) / (targetXp - currentLevelStartXp)) * 100))
      : 100;

  const itemById = useMemo(() => {
    const map = new Map<string, CatalogIndexDto["items"][number]>();
    for (const item of catalog?.items ?? []) {
      map.set(item.id, item);
    }
    return map;
  }, [catalog?.items]);

  const allRows = useMemo<SkillMethodRow[]>(() => {
    if (!catalog || !effectiveSkillId) return [];
    const out: SkillMethodRow[] = [];

    if (effectiveSkillId === "MelvorBase:Slayer") {
      for (const m of catalog.slayer_masters) {
        if (isTier1DisabledEntity(m.id, m.display_name)) continue;
        const evalReq = evaluateRequirementsLocal(m.unlock_requirements, profile, catalog);
        if (!includeLockedRows && !evalReq.unlocked) continue;
        const target: ChainTarget = { Combat: { SlayerMaster: m.id } };
        out.push({
          key: `slayer:${m.id}`,
          target,
          targetKey: chainTargetKey(target),
          entityId: m.id,
          name: m.display_name,
          iconUrl: m.icon_url,
          category: "Slayer Masters",
          reqLevel: skillRequirementLevel(m.unlock_requirements, effectiveSkillId),
          unlocked: evalReq.unlocked,
          lockReason: evalReq.reasons[0] ?? null,
          baseXp: 0,
          baseIntervalSec: 0,
          baseSellGp: 0,
          dropCount: 0,
          ingredientCount: 0,
        });
      }
      return out.sort((a, b) => a.reqLevel - b.reqLevel || a.name.localeCompare(b.name));
    }

    if (isCombatView) {
      const combatAreaMap = new Map((catalog.combat_areas ?? []).map((a) => [a.id, a]));
      for (const e of catalog.enemies) {
        if (isTier1DisabledEntity(e.id, e.display_name)) continue;
        const areas = (e.area_ids ?? [])
          .map((aid) => combatAreaMap.get(aid))
          .filter((a): a is NonNullable<typeof a> => Boolean(a));
        let chosenArea = areas[0] ?? null;
        let evalReq = chosenArea
          ? evaluateRequirementsLocal(
              [...chosenArea.unlock_requirements, ...e.requirements],
              profile,
              catalog,
            )
          : evaluateRequirementsLocal(e.requirements, profile, catalog);
        if (chosenArea && !evalReq.unlocked) {
          for (const candidate of areas.slice(1)) {
            const candEval = evaluateRequirementsLocal(
              [...candidate.unlock_requirements, ...e.requirements],
              profile,
              catalog,
            );
            if (candEval.unlocked) {
              chosenArea = candidate;
              evalReq = candEval;
              break;
            }
          }
        }
        if (!includeLockedRows && !evalReq.unlocked) continue;
        const maxLv = Math.max(1, ...Object.values(e.levels));
        const target: ChainTarget = chosenArea
          ? { Combat: { EnemyInArea: { enemy_id: e.id, area_id: chosenArea.id } } }
          : { Combat: { Enemy: e.id } };
        out.push({
          key: `enemy:${e.id}`,
          target,
          targetKey: chainTargetKey(target),
          entityId: e.id,
          name: e.display_name,
          iconUrl: e.icon_url,
          category: "Enemies",
          reqLevel: maxLv,
          unlocked: evalReq.unlocked,
          lockReason: evalReq.reasons[0] ?? null,
          baseXp: 0,
          baseIntervalSec: 0,
          baseSellGp: 0,
          dropCount: e.drop_item_ids.length,
          ingredientCount: 0,
        });
      }
      for (const d of catalog.dungeons) {
        if (isTier1DisabledEntity(d.id, d.display_name, d.category)) continue;
        const evalReq = evaluateRequirementsLocal(d.unlock_requirements, profile, catalog);
        if (!includeLockedRows && !evalReq.unlocked) continue;
        const target: ChainTarget = { Combat: { Dungeon: d.id } };
        out.push({
          key: `dungeon:${d.id}`,
          target,
          targetKey: chainTargetKey(target),
          entityId: d.id,
          isDungeon: true,
          name: d.display_name,
          iconUrl: d.icon_url,
          category: "Dungeons",
          reqLevel: skillRequirementLevel(d.unlock_requirements, effectiveSkillId),
          unlocked: evalReq.unlocked,
          lockReason: evalReq.reasons[0] ?? null,
          baseXp: 0,
          baseIntervalSec: 0,
          baseSellGp: 0,
          dropCount: d.reward_item_ids.length,
          ingredientCount: 0,
        });
      }
      return out.sort((a, b) => a.reqLevel - b.reqLevel || a.name.localeCompare(b.name));
    }

    const fishingLocById = new Map(
      (catalog.fishing_locations ?? []).map((loc) => [loc.id, loc]),
    );

    for (const r of catalog.recipes) {
      if (r.skill_id !== effectiveSkillId) continue;
      if (isTier1DisabledEntity(r.id, r.display_name, r.category)) continue;
      const evalReq = evaluateRequirementsLocal(r.requirements, profile, catalog);
      if (!includeLockedRows && !evalReq.unlocked) continue;

      let rowTarget = r.target;
      let priorityFishName: string | null = null;
      if (
        r.kind === "fishing" &&
        "SkillAction" in r.target &&
        "Fishing" in r.target.SkillAction
      ) {
        const loc = r.category ? fishingLocById.get(r.category) : undefined;
        const prioUnlocked =
          !loc ||
          loc.priority_requirements.length === 0 ||
          evaluateRequirementsLocal(loc.priority_requirements, profile, catalog).unlocked;
        const prioCandidates = catalog.fishing_priority_items?.[r.id] ?? [];
        if (prioUnlocked && prioCandidates.length > 0) {
          let bestFishId: string | null = null;
          let bestFishGp = -1;
          for (const fid of prioCandidates) {
            const it = itemById.get(fid);
            const gp = it?.sells_for.quantity ?? 0;
            if (bestFishId === null || gp > bestFishGp) {
              bestFishId = fid;
              bestFishGp = gp;
            }
          }
          if (bestFishId) {
            const bestItem = itemById.get(bestFishId);
            priorityFishName = bestItem?.display_name ?? bestFishId.replace(/^[^:]+:/, "");
            rowTarget = {
              SkillAction: {
                Fishing: {
                  recipe_id: r.target.SkillAction.Fishing.recipe_id,
                  priority_product_id: bestFishId,
                },
              },
            };
          }
        }
      }

      const primaryProduct = r.product_item_ids[0] ? itemById.get(r.product_item_ids[0]) : undefined;
      const isMultiDropActivity =
        r.product_item_ids.length > 1 ||
        r.kind === "fishing" ||
        r.kind === "hunting" ||
        r.kind === "thieving";
      const baseSellGp =
        !isMultiDropActivity &&
        primaryProduct &&
        (primaryProduct.sells_for.currency_id === "MelvorBase:GP" ||
          primaryProduct.sells_for.currency_id === "MelvorBase:GoldPieces")
          ? primaryProduct.sells_for.quantity
          : 0;

      out.push({
        key: `${r.skill_id}:${r.id}`,
        target: rowTarget,
        targetKey: chainTargetKey(rowTarget),
        entityId: r.id,
        name: r.display_name,
        iconUrl: r.icon_url ?? primaryProduct?.icon_url ?? null,
        category: cleanCategoryLabel(r.category, skillSummary?.display_name ?? r.kind),
        reqLevel: skillRequirementLevel(r.requirements, effectiveSkillId),
        unlocked: evalReq.unlocked,
        lockReason: evalReq.reasons[0] ?? null,
        baseXp: r.base_experience,
        baseIntervalSec: r.base_interval > 100 ? r.base_interval / 1000 : r.base_interval,
        baseSellGp,
        dropCount: r.product_item_ids.length,
        ingredientCount: r.ingredient_item_ids.length,
        ingredients: r.ingredients,
        priorityFishName,
      });
    }

    return out.sort((a, b) => a.reqLevel - b.reqLevel || a.name.localeCompare(b.name));
  }, [catalog, effectiveSkillId, isCombatView, skillSummary, profile, includeLockedRows, itemById]);

  const categories = useMemo(() => {
    const set = new Set<string>();
    for (const row of allRows) {
      set.add(row.category);
    }
    return ["All", ...Array.from(set)];
  }, [allRows]);

  const activeCategory = categories.includes(categoryFilter) ? categoryFilter : "All";
  const isThievingView = effectiveSkillId === "MelvorBase:Thieving";

  const advisoryKey = useMemo(
    () => isThievingView && catalog
      ? buildThievingAdvisoriesCacheKey(profile, catalog, minThievingSuccess)
      : null,
    [isThievingView, catalog, profile, minThievingSuccess],
  );
  const thievingAdvisories = advisoryBundle?.key === advisoryKey ? advisoryBundle.value : {};

  useEffect(() => {
    if (!advisoryKey) return;
    const hit = getCachedThievingAdvisories(advisoryKey);
    if (hit) {
      setAdvisoryBundle(hit);
      return;
    }
    let active = true;
    void getThievingAdvisories(profile, minThievingSuccess)
      .then((res) => {
        if (!active || !res) return;
        setAdvisoryBundle(setCachedThievingAdvisories(advisoryKey, profile.id, res));
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [advisoryKey, profile, minThievingSuccess]);

  const thievingHiddenCount = useMemo(() => {
    if (!isThievingView || minThievingSuccess <= 0) return 0;
    let hidden = 0;
    for (const row of allRows) {
      if (activeCategory !== "All" && row.category !== activeCategory) continue;
      const adv = thievingAdvisories[row.key];
      if (adv && !adv.meets_threshold) hidden += 1;
    }
    return hidden;
  }, [isThievingView, minThievingSuccess, allRows, activeCategory, thievingAdvisories]);

  const getCachedSimForRow = useMemo(() => {
    return (row: SkillMethodRow): SkillRankingRow | undefined => {
      const exact = cachedSimLookup.byTargetKey.get(row.targetKey);
      if (exact) return exact;
      if ("Combat" in row.target) {
        return cachedSimLookup.byCombatEntityId.get(row.entityId);
      }
      return cachedSimLookup.byRecipeKey.get(row.key);
    };
  }, [cachedSimLookup]);

  const filteredRows = useMemo(() => {
    const q = searchQuery.trim();
    const list = allRows.filter((row) => {
      if (activeCategory !== "All" && row.category !== activeCategory) return false;
      if (q && fuzzyScore(q, `${row.name} ${row.category}`) <= 0) return false;
      if (isThievingView && minThievingSuccess > 0 && !showBelowThresholdThieving) {
        const adv = thievingAdvisories[row.key];
        if (adv && !adv.meets_threshold) return false;
      }
      return true;
    });

    if (activeSort === "level") {
      return list;
    }

    return [...list].sort((a, b) => {
      const simA = getCachedSimForRow(a);
      const simB = getCachedSimForRow(b);
      if (!!simA?.blocked_reason !== !!simB?.blocked_reason) return simA?.blocked_reason ? 1 : -1;
      const safeA = isRowSafe(simA);
      const safeB = isRowSafe(simB);
      if (safeA !== safeB) return safeA ? -1 : 1;

      if (activeSort === "bestXp") {
        const xpA =
          simA && effectiveSkillId ? trainingXp(simA, effectiveSkillId) :
          (a.baseXp > 0 && a.baseIntervalSec > 0 ? (a.baseXp / a.baseIntervalSec) * 3600 : -1);
        const xpB =
          simB && effectiveSkillId ? trainingXp(simB, effectiveSkillId) :
          (b.baseXp > 0 && b.baseIntervalSec > 0 ? (b.baseXp / b.baseIntervalSec) * 3600 : -1);
        if (xpA !== xpB) return xpB - xpA;
      } else if (activeSort === "bestGp") {
        const gpA = simA?.true_net_gp_per_hr ?? (a.baseSellGp > 0 ? a.baseSellGp : -Infinity);
        const gpB = simB?.true_net_gp_per_hr ?? (b.baseSellGp > 0 ? b.baseSellGp : -Infinity);
        if (gpA !== gpB) return gpB - gpA;
      }
      return a.reqLevel - b.reqLevel || a.name.localeCompare(b.name);
    });
  }, [
    allRows,
    activeCategory,
    searchQuery,
    isThievingView,
    minThievingSuccess,
    showBelowThresholdThieving,
    thievingAdvisories,
    activeSort,
    getCachedSimForRow,
    effectiveSkillId,
  ]);

  const selectedKey = selectedTarget ? chainTargetKey(selectedTarget) : null;
  const hasCraftingRecipes = useMemo(
    () => !isCombatOrSlayer && allRows.some((r) => r.ingredientCount > 0),
    [isCombatOrSlayer, allRows],
  );
  const gpIconUrl = getGameUiIcon(catalog, "gp");

  const applyTargetLevel = (nextLvl: number) => {
    const clamped = Math.max(minTargetLevel, Math.min(MAX_LIVE_SKILL_LEVEL, Math.floor(nextLvl)));
    setCustomTargetLevel(clamped);
    setLevelDraft(null);
    if (effectiveSkillId) {
      onChangeMode({ TargetLevel: { skill_id: effectiveSkillId, target_level: clamped } });
    }
  };

  const commitLevelDraft = () => {
    if (levelDraft === null) return;
    const trimmed = levelDraft.trim();
    if (trimmed === "") {
      setLevelDraft(null);
      return;
    }
    const parsed = Math.floor(Number(trimmed));
    if (!Number.isFinite(parsed)) {
      setLevelDraft(null);
      return;
    }
    applyTargetLevel(parsed);
  };

  if (!catalog || !effectiveSkillId) {
    return (
      <div className="p-5 text-center text-xs text-[var(--mi2-text-muted)]">
        Sync Melvor Idle 2 Steam data to browse live skill methods and XP tables.
      </div>
    );
  }

  return (
    <div className="flex flex-col">
      {/* RuneHQ / oldschool.tools Goal Strip */}
      <div className="border-b border-[var(--mi2-border)] bg-[var(--mi2-rail)]/70 p-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <GameIcon
              iconUrl={skillSummary?.icon_url ?? getSkillIconUrl(catalog, effectiveSkillId)}
              label={skillSummary?.display_name ?? "Skill"}
              size={26}
              decorative
              className="mi2-sprite"
            />
            <div>
              <div className="flex items-center gap-2">
                <h2 className="text-[14px] font-semibold text-[var(--mi2-text)]">
                  {skillSummary?.display_name ?? effectiveSkillId.replace(/^[^:]+:/, "")} Methods
                </h2>
                <span className="mi2-mono rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-1.5 py-0.5 text-[10.5px] text-[var(--mi2-text-muted)]">
                  {filteredRows.length} {includeLockedRows ? "shown" : "unlocked"}
                </span>
              </div>
              <p className="text-[11px] text-[var(--mi2-text-dim)]">
                {cachedSimLookup.hasAny
                  ? "Rates auto-loaded from cached 1:1 simulations · click any row to inspect full supply chain & gear"
                  : "Auto-simulating unlocked methods & dungeons · click any row to inspect full supply chain"}
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <div
              role="tablist"
              aria-label="Per-skill workspace mode"
              className="inline-flex overflow-hidden rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] p-0.5 text-[11.5px]"
            >
              <button
                type="button"
                role="tab"
                aria-selected={activeSubTab === "methods"}
                onClick={() => setActiveSubTab("methods")}
                className={`rounded-md px-2.5 py-1 font-semibold transition ${
                  activeSubTab === "methods"
                    ? "bg-[var(--mi2-surface-elevated)] text-[var(--mi2-text)] shadow-sm"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                Methods
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={activeSubTab === "mastery"}
                onClick={() => setActiveSubTab("mastery")}
                className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 font-semibold transition ${
                  activeSubTab === "mastery"
                    ? "bg-[var(--mi2-gold-soft)] text-[#f5d388] shadow-sm"
                    : "text-amber-300/85 hover:text-[#f5d388]"
                }`}
              >
                <Award className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Next Mastery Tier</span>
                {catalog && masterySkillId && (
                  <NextRankTime catalog={catalog} profile={profile} skillId={masterySkillId}
                    useBankStock={masteryBank} minThievingSuccess={minThievingSuccess} />
                )}
              </button>
            </div>

            {onSelectSkillId && catalog.skills.length > 1 && (
              <select
                aria-label="Select skill calculator"
                value={effectiveSkillId}
                onChange={(e) => {
                  setCategoryFilter("All");
                  onSelectSkillId(e.target.value);
                }}
                className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2.5 py-1 text-xs font-medium text-[var(--mi2-text)] xl:hidden"
              >
                {catalog.skills.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.display_name} (Lv {profile.skills[s.id]?.level ?? 1})
                  </option>
                ))}
              </select>
            )}

            {onOpenRankingsForSkill && isCombatView ? (
              <div className="flex flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  onClick={() =>
                    onOpenRankingsForSkill("MelvorBase:Combat", "EffectiveTargetXpPerHr")
                  }
                  className="inline-flex items-center gap-1.5 rounded-lg border border-sky-500/40 bg-sky-500/15 px-2.5 py-1.5 text-[11.5px] font-semibold text-sky-200 hover:brightness-110"
                >
                  <Trophy className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Best Combat XP/hr</span>
                </button>
                <button
                  type="button"
                  onClick={() => onOpenRankingsForSkill("MelvorBase:Combat", "TrueNetGpPerHr")}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2.5 py-1.5 text-[11.5px] font-semibold text-[#f5d388] hover:brightness-110"
                >
                  <Trophy className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Best Combat GP/hr</span>
                </button>
              </div>
            ) : (
              <div className="flex flex-wrap items-center gap-1.5">
                {onOpenSeedFinder && effectiveSkillId === "MelvorBase:Farming" && (
                  <button
                    type="button"
                    onClick={onOpenSeedFinder}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-emerald-500/45 bg-emerald-500/15 px-2.5 py-1.5 text-[11.5px] font-semibold text-emerald-200 hover:brightness-110"
                  >
                    <Sprout className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Seed Finder</span>
                  </button>
                )}
                {onOpenRankingsForSkill && (
                  <button
                    type="button"
                    onClick={() => onOpenRankingsForSkill(effectiveSkillId, objective)}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2.5 py-1.5 text-[11.5px] font-semibold text-[#f5d388] hover:brightness-110"
                  >
                    <Trophy className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Rank All True Rates</span>
                  </button>
                )}
              </div>
            )}
          </div>
        </div>

        {/* Live Current -> Target XP Bar (oldschool.tools / RuneHQ style) */}
        {activeSubTab === "methods" && (
          <>
            {isAggregateCombat ? (
          <div className="mt-3 rounded-xl border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/75 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <div className="flex items-center gap-2">
                <span className="inline-flex items-center gap-1.5 rounded-md border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2.5 py-1">
                  <span className="text-[10.5px] text-[#f5d388]">Combat Level</span>
                  <strong className="mi2-mono text-sm text-[var(--mi2-text)]">
                    Lv {combatLevel}
                  </strong>
                </span>
                <span className="text-[11px] text-[var(--mi2-text-dim)]">
                  Pick a combat skill to set a level goal:
                </span>
              </div>
              <span className="mi2-mono text-[11px] text-[var(--mi2-text-muted)]">
                Total Combat XP: <strong className="text-[var(--mi2-gold)]">{formatCompact(currentXp)}</strong>
              </span>
            </div>
            {combatSkills.length > 0 && (
              <div className="mt-2 flex flex-wrap gap-1.5">
                {combatSkills.map((cs) => (
                  <button
                    key={cs.id}
                    type="button"
                    onClick={() => onSelectSkillId?.(cs.id)}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-[11px] font-medium text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)] hover:text-[#f5d388]"
                  >
                    <GameIcon
                      iconUrl={cs.icon_url}
                      label={cs.display_name}
                      size={14}
                      decorative
                      className="mi2-sprite"
                    />
                    <span>{cs.display_name}</span>
                    <span className="mi2-mono text-[var(--mi2-gold)]">
                      {profile.skills[cs.id]?.level ?? (cs.id === "MelvorBase:Hitpoints" ? 10 : 1)}
                    </span>
                  </button>
                ))}
              </div>
            )}
          </div>
        ) : currentLevel >= MAX_LIVE_SKILL_LEVEL ? (
          <p role="status" className="mt-3 text-xs">
            Level {MAX_LIVE_SKILL_LEVEL} reached · {formatNumber(currentXp)} XP. Use Target +XP to keep training.
          </p>
        ) : (
          <div className="mt-3 rounded-xl border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/75 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <div className="flex flex-wrap items-center gap-2">
                <span className="inline-flex items-center gap-1.5 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1">
                  <span className="text-[10.5px] text-[var(--mi2-text-dim)]">Current</span>
                  <strong className="mi2-mono text-[var(--mi2-text)]">Lv {currentLevel}</strong>
                  <span className="mi2-mono text-[10.5px] text-[var(--mi2-text-muted)]">
                    ({formatCompact(currentXp)} XP)
                  </span>
                </span>

                <ArrowRight className="h-3.5 w-3.5 text-[var(--mi2-text-dim)]" aria-hidden="true" />

                <label className="inline-flex items-center gap-1.5 rounded-md border border-[var(--mi2-gold-border)] bg-[var(--mi2-surface)] px-2 py-0.5">
                  <span className="text-[10.5px] text-[#f5d388]">Target Lv</span>
                  <input
                    type="text"
                    inputMode="numeric"
                    pattern="[0-9]*"
                    value={levelDraft ?? String(targetLevel)}
                    onFocus={(e) => {
                      setLevelDraft(String(targetLevel));
                      e.currentTarget.select();
                    }}
                    onChange={(e) => {
                      const raw = e.target.value.replace(/[^0-9]/g, "");
                      setLevelDraft(raw);
                      if (raw !== "") {
                        const v = Math.floor(Number(raw));
                        if (Number.isFinite(v) && v >= minTargetLevel && v <= MAX_LIVE_SKILL_LEVEL) {
                          setCustomTargetLevel(v);
                          if (effectiveSkillId) {
                            onChangeMode({
                              TargetLevel: { skill_id: effectiveSkillId, target_level: v },
                            });
                          }
                        }
                      }
                    }}
                    onBlur={commitLevelDraft}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        commitLevelDraft();
                        e.currentTarget.blur();
                      } else if (e.key === "Escape") {
                        e.preventDefault();
                        setLevelDraft(null);
                        e.currentTarget.blur();
                      } else if (e.key === "ArrowUp") {
                        e.preventDefault();
                        applyTargetLevel(targetLevel + 1);
                      } else if (e.key === "ArrowDown") {
                        e.preventDefault();
                        applyTargetLevel(targetLevel - 1);
                      }
                    }}
                    aria-label="Goal target level"
                    className="mi2-mono w-12 bg-transparent text-right text-xs font-semibold text-[var(--mi2-text)] focus:outline-none"
                  />
                </label>

                <div className="hidden items-center gap-1 sm:inline-flex">
                  {[currentLevel + 1, 60, 80, MAX_LIVE_SKILL_LEVEL]
                    .filter((lvl, i, arr) => lvl > currentLevel && lvl <= MAX_LIVE_SKILL_LEVEL && arr.indexOf(lvl) === i)
                    .slice(0, 3)
                    .map((lvl) => (
                      <button
                        key={lvl}
                        type="button"
                        onClick={() => applyTargetLevel(lvl)}
                        className={`mi2-mono rounded-md px-1.5 py-0.5 text-[10.5px] font-medium ${
                          targetLevel === lvl
                            ? "bg-[var(--mi2-gold)] text-[#16120b]"
                            : "border border-[var(--mi2-border)] bg-[var(--mi2-surface)] text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                        }`}
                      >
                        {lvl}
                      </button>
                    ))}
                </div>
              </div>

              <div className="mi2-mono text-[11.5px] text-[var(--mi2-text-muted)]">
                Remaining:{" "}
                <strong className="text-[var(--mi2-gold)]">{formatNumber(xpRemaining)} XP</strong>
              </div>
            </div>

            <div
              role="progressbar"
              aria-label="Level goal progress"
              aria-valuenow={Math.round(progressPct)}
              aria-valuemin={0}
              aria-valuemax={100}
              className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--mi2-surface-elevated)]"
            >
              <div
                className="h-full rounded-full bg-gradient-to-r from-[#cf9938] to-[#f0c766] transition-all duration-300"
                style={{ width: `${Math.max(2, progressPct)}%` }}
              />
            </div>
          </div>
        )}

        {/* Category Pills + Search Filter */}
        <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1">
            {categories.slice(0, 8).map((cat) => (
              <button
                key={cat}
                type="button"
                aria-pressed={activeCategory === cat}
                onClick={() => setCategoryFilter(cat)}
                className={`rounded-lg px-2.5 py-1 text-[11px] font-medium transition ${
                  activeCategory === cat
                    ? "border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                    : "border border-transparent bg-[var(--mi2-surface)] text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                {cat}
              </button>
            ))}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <div
              role="group"
              aria-label="Sort skill methods"
              className="inline-flex overflow-hidden rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] p-0.5 text-[10.5px]"
            >
              {(
                [
                  { id: "bestXp", label: "Best XP/hr" },
                  { id: "bestGp", label: "Best GP/hr" },
                  { id: "level", label: "Req Lv" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  aria-pressed={activeSort === opt.id}
                  onClick={() => setUserSortOverride(opt.id)}
                  className={`rounded-md px-2 py-0.5 font-semibold transition ${
                    activeSort === opt.id
                      ? "bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                      : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                  }`}
                >
                  {opt.label}
                </button>
              ))}
            </div>
            <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2 py-1 text-[11px] font-medium text-[#f5d388]">
              <input
                type="checkbox"
                checked={includeLockedRows}
                onChange={(e) => setIncludeLockedRows(e.target.checked)}
              />
              <span>Show locked items</span>
            </label>
            <div className="relative min-w-[160px] flex-1 sm:max-w-[210px]">
              <Search
                className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--mi2-text-dim)]"
                aria-hidden="true"
              />
              <input
                type="text"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="Filter methods…"
                aria-label="Filter skill methods"
                className="w-full rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] py-1 pl-8 pr-2.5 text-xs text-[var(--mi2-text)] placeholder:text-[var(--mi2-text-dim)]"
              />
            </div>
          </div>
        </div>
          {isThievingView && (
            <div className="mt-2 flex flex-wrap items-center justify-between gap-2 border-t border-[var(--mi2-border)] pt-2">
              <ThievingMinSuccessFilterBar
                value={minThievingSuccess}
                onChange={setMinThievingSuccess}
                compact
              />
              {thievingHiddenCount > 0 && (
                <label className="inline-flex cursor-pointer items-center gap-1.5 text-[11px] text-amber-200">
                  <input
                    type="checkbox"
                    checked={showBelowThresholdThieving}
                    onChange={(e) => setShowBelowThresholdThieving(e.target.checked)}
                    className="accent-amber-400"
                  />
                  <span>
                    Show {thievingHiddenCount} below {Math.round(minThievingSuccess * 100)}% (with
                    stealth tips)
                  </span>
                </label>
              )}
            </div>
          )}
          </>
        )}
      </div>

      {activeSubTab === "mastery" ? (
        <MasteryRushPanel
          catalog={catalog}
          profile={profile}
          lockedSkillId={effectiveSkillId}
          useBankStock={masteryBank}
          onChangeUseBankStock={setMasteryBank}
          minThievingSuccess={minThievingSuccess}
          onChangeMinThievingSuccess={setMinThievingSuccess}
          compact
          onOpenTargetInCalculator={(target) => onSelectTarget(target)}
        />
      ) : (
      /* Methods Table */
      <div className="mi2-table-wrapper max-h-[540px] overflow-y-auto">
        {filteredRows.length === 0 ? (
          <div className="p-6 text-center text-xs text-[var(--mi2-text-muted)]">
            No methods matched this filter. Try clearing the search{!includeLockedRows && " or selecting Show locked items"}.
          </div>
        ) : (
          <table className="w-full border-separate border-spacing-0 text-left text-xs">
            <thead className="sticky top-0 z-10 bg-[var(--mi2-rail)] text-[10.5px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
              <tr>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  Lv
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2">
                  Method
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  {isCombatOrSlayer ? "Rate" : "XP / ea"}
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  {isCombatOrSlayer ? "Kills / Clears" : hasCraftingRecipes ? "Crafts / Bank" : "Actions"}
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  Time
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  {isCombatOrSlayer ? "XP/hr & GP/hr" : "GP / Rate"}
                </th>
              </tr>
            </thead>
            <tbody>
              {filteredRows.map((row) => {
                const simRow = getCachedSimForRow(row);
                const isSelected =
                  selectedKey === row.targetKey ||
                  isCombatTargetSameEntity(selectedTarget, row.target) ||
                  (selectedTarget !== null &&
                    "SkillAction" in selectedTarget &&
                    "Fishing" in selectedTarget.SkillAction &&
                    "SkillAction" in row.target &&
                    "Fishing" in row.target.SkillAction &&
                    selectedTarget.SkillAction.Fishing.recipe_id ===
                      row.target.SkillAction.Fishing.recipe_id);
                const liveReport = isSelected ? report : null;
                const blocked = liveReport ? liveReport.blocked_reason : simRow?.blocked_reason;
                const stockWarning = !liveReport && simRow?.stock_warning;
                const simXpPerHr = liveReport
                  ? isCombatOrSlayer && !isAggregateCombat
                    ? liveReport.xp_per_hr_by_skill[effectiveSkillId] ?? 0
                    : liveReport.effective_target_xp_per_hr
                  : simRow ? trainingXp(simRow, effectiveSkillId) : null;
                const simGpPerHr =
                  liveReport?.true_net_gp_per_hr ?? simRow?.true_net_gp_per_hr ?? null;
                const estimate = !liveReport && simRow && xpRemaining > 0
                  ? estimateTrainingGoal(simRow, effectiveSkillId, xpRemaining) : null;
                const simTimeHours =
                  liveReport != null
                    ? liveReport.wall_clock_hours ??
                      (liveReport.denominator === "WallClockMax"
                        ? liveReport.denominator_hours
                        : liveReport.active_hours)
                    : estimate?.hours ?? null;
                const incomplete = liveReport?.goal_completed_trials != null &&
                  liveReport.goal_completed_trials < liveReport.trials_completed;
                const timeLabel = liveReport
                  ? incomplete ? "Incomplete"
                    : typeof liveReport.mode === "object" && "TargetLevel" in liveReport.mode
                      ? `To Lv ${liveReport.mode.TargetLevel.target_level}`
                      : typeof liveReport.mode === "object" && "TargetQuantity" in liveReport.mode
                        ? `For ${formatNumber(liveReport.mode.TargetQuantity)}${liveReport.output_is_actions ? liveReport.mode.TargetQuantity === 1 ? " craft" : " crafts" : ""}`
                        : liveReport.mode === "MaxFromStock" ? "From stock" : "Simulated"
                  : `To Lv ${targetLevel}`;
                const stockEndsEarly = simRow && estimate?.limited;
                const simKillsOrClearsNeeded =
                  isCombatOrSlayer &&
                  simTimeHours != null &&
                  simRow?.kills_per_hr != null &&
                  simRow.kills_per_hr > 0
                    ? Math.ceil(simTimeHours * simRow.kills_per_hr)
                    : null;
                const estActions =
                  row.baseXp > 0 && xpRemaining > 0 ? Math.ceil(xpRemaining / row.baseXp) : null;
                const simCraftsToTarget =
                  !isCombatOrSlayer &&
                  xpRemaining > 0 &&
                  simXpPerHr != null &&
                  simXpPerHr > 0 &&
                  simRow?.actions_per_hr != null &&
                  simRow.actions_per_hr > 0
                    ? estimate?.actions ?? actionsForXp(xpRemaining, simXpPerHr, simRow.actions_per_hr)
                    : estActions;
                const simulatedBankCrafts = simRow?.uses_bank_stock
                  ? simRow.bank_limited_actions ??
                    (simRow.actions_per_hr != null &&
                    simRow.sustainable_hours != null &&
                    Number.isFinite(simRow.sustainable_hours)
                      ? Math.floor(simRow.actions_per_hr * simRow.sustainable_hours)
                      : null)
                  : null;
                const bankLimitedCrafts =
                  !isCombatOrSlayer && row.ingredientCount > 0
                    ? simulatedBankCrafts ?? estimateRawBankCrafts(row.ingredients, profile)
                    : null;
                const estBaseHours =
                  estActions !== null && row.baseIntervalSec > 0
                    ? (estActions * row.baseIntervalSec) / 3600
                    : null;
                const baseXpPerHr =
                  row.baseXp > 0 && row.baseIntervalSec > 0
                    ? (row.baseXp / row.baseIntervalSec) * 3600
                    : null;
                const clickTarget =
                  simRow && "Combat" in simRow.target ? simRow.target : row.target;

                return (
                  <tr
                    key={row.key}
                    data-testid={`skill-method-row-${row.entityId}`}
                    onClick={() => row.unlocked ? onSelectTarget(clickTarget) : onSelectTarget(clickTarget, true)}
                    className={`cursor-pointer border-b border-[var(--mi2-border)] transition ${
                      isSelected
                        ? "bg-[var(--mi2-gold-soft)]/80"
                        : "hover:bg-[var(--mi2-surface-hover)]/65"
                    }`}
                  >
                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px] text-[var(--mi2-text-muted)]">
                      {row.reqLevel}
                    </td>

                    <td className="border-b border-[var(--mi2-border)] px-3 py-2">
                      <div className="flex items-center gap-2.5">
                        <GameIcon
                          iconUrl={row.iconUrl}
                          label={row.name}
                          size={22}
                          decorative
                          className="mi2-sprite"
                        />
                        <div className="min-w-0">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={`truncate font-semibold ${
                                isSelected ? "text-[#f5d388]" : "text-[var(--mi2-text)]"
                              }`}
                            >
                              {row.name}
                            </span>
                            {isSelected && (
                              <span className="inline-flex items-center gap-0.5 rounded bg-[var(--mi2-gold)]/20 px-1.5 py-0.2 text-[9.5px] font-semibold text-[#f5d388]">
                                <Sparkles className="h-2.5 w-2.5" aria-hidden="true" />
                                Active
                              </span>
                            )}
                            {isCombatOrSlayer && simRow && (
                              simRow.lethal_oneshot_warning ? (
                                <span
                                  className="inline-flex items-center gap-0.5 rounded border border-rose-500/40 bg-rose-500/15 px-1.5 py-0.2 text-[9.5px] font-semibold text-rose-200"
                                  title="Enemy max hit exceeds safe Auto-Eat threshold"
                                >
                                  <ShieldAlert className="h-2.5 w-2.5" aria-hidden="true" />
                                  {simRow.active_hours === 0 ? "Hit risk · unsimulated" : "Hit risk"}
                                </span>
                              ) : !Number.isFinite(simRow.death_probability) ? (
                                <span
                                  className="inline-flex items-center gap-0.5 rounded border border-slate-500/40 bg-slate-500/15 px-1.5 py-0.2 text-[9.5px] font-semibold text-slate-300"
                                  title="Simulated death probability unavailable"
                                >
                                  —
                                </span>
                              ) : simRow.death_probability > 0.0001 ? (
                                <span className="inline-flex items-center gap-0.5 rounded border border-amber-500/40 bg-amber-500/15 px-1.5 py-0.2 text-[9.5px] font-semibold text-amber-200">
                                  {Math.round(simRow.death_probability * 100)}% death
                                </span>
                              ) : (
                                <span
                                  className="inline-flex items-center gap-0.5 rounded border border-emerald-500/35 bg-emerald-500/10 px-1.5 py-0.2 text-[9.5px] font-semibold text-emerald-200"
                                  title="0% simulated death probability with Auto-Eat"
                                >
                                  <ShieldCheck className="h-2.5 w-2.5" aria-hidden="true" />
                                  Safe
                                </span>
                              )
                            )}
                            {row.priorityFishName && (
                              <span className="inline-flex items-center rounded border border-sky-400/40 bg-sky-500/15 px-1.5 py-0.2 text-[9.5px] font-semibold text-sky-200">
                                Priority: {row.priorityFishName}
                              </span>
                            )}
                            {!row.unlocked && (
                              <span
                                title={row.lockReason ?? "Locked"}
                                className="inline-flex items-center gap-0.5 rounded bg-[var(--mi2-crimson-soft)] px-1.5 py-0.2 text-[9.5px] text-[var(--mi2-crimson)]"
                              >
                                <Lock className="h-2.5 w-2.5" aria-hidden="true" />
                                Locked{row.lockReason && " · " + row.lockReason}
                              </span>
                            )}
                          </div>
                          {isThievingView && thievingAdvisories[row.key] && (
                            <div
                              className="mt-1"
                              onClick={(e) => e.stopPropagation()}
                              onKeyDown={(e) => e.stopPropagation()}
                            >
                              <ThievingAdvisoryBadge advisory={thievingAdvisories[row.key]} />
                            </div>
                          )}
                          <div className="text-[10.5px] text-[var(--mi2-text-dim)]">
                            {row.category}
                            {simRow?.auto_selected_badge
                              ? ` · ${simRow.auto_selected_badge}`
                              : ""}
                            {row.ingredientCount > 0
                              ? ` · ${row.ingredientCount} input${row.ingredientCount === 1 ? "" : "s"}`
                              : ""}
                          </div>
                          {blocked && <div className="text-xs text-amber-200">{blocked}</div>}
                          {stockWarning && <div className="whitespace-normal text-xs text-amber-200">{stockWarning}</div>}
                        </div>
                      </div>
                    </td>

                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px] text-[var(--mi2-text)]">
                      {isCombatOrSlayer ? (
                        simRow?.kills_per_hr != null && Number.isFinite(simRow.kills_per_hr) ? (
                          <span>
                            {simRow.kills_per_hr >= 10
                              ? formatNumber(Math.round(simRow.kills_per_hr))
                              : simRow.kills_per_hr.toFixed(1)}
                            <span className="text-[10px] text-[var(--mi2-text-dim)]">
                              {row.isDungeon ? " clr/h" : " k/h"}
                            </span>
                          </span>
                        ) : (
                          <span className="text-[var(--mi2-text-dim)]">—</span>
                        )
                      ) : row.baseXp > 0 ? (
                        formatNumber(Math.round(row.baseXp))
                      ) : (
                        "—"
                      )}
                    </td>

                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px] text-[var(--mi2-text-muted)]">
                      {blocked ? "—" : liveReport && liveReport.root.actions_completed > 0 ? (
                        <div className="flex flex-col items-end">
                          <span className="font-semibold text-[var(--mi2-text)]">
                            {formatCompact(liveReport.root.actions_completed)}
                          </span>
                          {bankLimitedCrafts !== null && (
                            <span
                              data-testid={`bank-crafts-${row.entityId}`}
                              className={`text-[10px] ${
                                bankLimitedCrafts > 0
                                  ? simCraftsToTarget !== null &&
                                    bankLimitedCrafts >= simCraftsToTarget
                                    ? "text-emerald-300"
                                    : "text-amber-300"
                                  : "text-[var(--mi2-text-dim)]"
                              }`}
                            >
                              {bankLimitedCrafts > 0
                                ? `Bank: ${bankLimitedCrafts < 10_000 ? formatNumber(Math.round(bankLimitedCrafts), 0) : formatCompact(bankLimitedCrafts)}`
                                : "0 in bank"}
                            </span>
                          )}
                        </div>
                      ) : simKillsOrClearsNeeded !== null ? (
                        formatCompact(simKillsOrClearsNeeded)
                      ) : simCraftsToTarget !== null || bankLimitedCrafts !== null ? (
                        <div className="flex flex-col items-end">
                          {simCraftsToTarget !== null && (
                            <span
                              title={`${formatNumber(simCraftsToTarget)} crafts needed to reach Lv ${targetLevel}`}
                              className="text-[var(--mi2-text)]"
                            >
                              {simCraftsToTarget < 10_000
                                ? formatNumber(Math.round(simCraftsToTarget), 0)
                                : formatCompact(simCraftsToTarget)}
                            </span>
                          )}
                          {bankLimitedCrafts !== null && (
                            <span
                              data-testid={`bank-crafts-${row.entityId}`}
                              title={
                                stockWarning || (simulatedBankCrafts === null
                                  ? "Based on direct item quantities only. Excludes currency costs and preservation."
                                  : bankLimitedCrafts > 0
                                  ? `Bank stock allows ~${formatNumber(bankLimitedCrafts)} crafts${
                                      simCraftsToTarget
                                        ? ` (${Math.min(100, Math.round((bankLimitedCrafts / simCraftsToTarget) * 100))}% of Lv ${targetLevel} goal)`
                                        : ""
                                    }`
                                  : "No bank stock available for direct ingredients")
                              }
                              className={`text-[10px] font-medium ${
                                bankLimitedCrafts > 0
                                  ? simCraftsToTarget !== null &&
                                    bankLimitedCrafts >= simCraftsToTarget
                                    ? "text-emerald-300"
                                    : "text-amber-300"
                                  : "text-[var(--mi2-text-dim)]"
                              }`}
                            >
                              {bankLimitedCrafts > 0
                                ? `${
                                    simCraftsToTarget !== null &&
                                    bankLimitedCrafts >= simCraftsToTarget
                                      ? "✓ "
                                      : ""
                                  }${stockWarning ? "Batch" : "Bank"}: ${
                                    bankLimitedCrafts < 10_000
                                      ? formatNumber(Math.round(bankLimitedCrafts), 0)
                                      : formatCompact(bankLimitedCrafts)
                                  }`
                                : "0 in bank"}
                            </span>
                          )}
                        </div>
                      ) : (
                        "—"
                      )}
                    </td>

                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px]">
                      {blocked ? "—" : stockEndsEarly ? (
                        <span className="text-amber-200">
                          {stockWarning ? "Quoted batch" : "Restock after"} {formatHours(simRow.sustainable_hours!)}
                        </span>
                      ) : simTimeHours !== null ? (
                        <span className={incomplete ? "text-amber-200" : "font-semibold text-[var(--mi2-emerald)]"}>
                          {estimate?.basis && "≈ "}{formatHours(simTimeHours)}
                          <small className="block font-normal text-[var(--mi2-text-muted)]">
                            {timeLabel}
                            {estimate?.basis && ` · ${estimate.basis}`}
                            {liveReport && simTimeHours > liveReport.active_hours + 1e-9 && " · incl. waits"}
                          </small>
                        </span>
                      ) : estBaseHours !== null ? (
                        <span className="text-[var(--mi2-text-muted)]">
                          ~{formatHours(estBaseHours)}
                        </span>
                      ) : (
                        <span className="text-[var(--mi2-text-dim)]">—</span>
                      )}
                    </td>

                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px]">
                      {blocked ? "Unavailable" : simXpPerHr !== null || simGpPerHr !== null ? (
                        <div className="flex flex-col items-end">
                          {isCombatOrSlayer && simXpPerHr !== null ? (
                            <>
                              <span className="font-semibold text-[var(--mi2-emerald)]">
                                {formatCompact(simXpPerHr)} XP/h
                              </span>
                              {simGpPerHr !== null && (
                                <span
                                  className={`inline-flex items-center gap-1 text-[10px] ${
                                    simGpPerHr >= 0
                                      ? "text-[var(--mi2-gold)]"
                                      : "text-[var(--mi2-crimson)]"
                                  }`}
                                >
                                  {gpIconUrl && (
                                    <GameIcon
                                      iconUrl={gpIconUrl}
                                      label="GP"
                                      size={11}
                                      decorative
                                      className="mi2-sprite"
                                    />
                                  )}
                                  <span>{formatCompact(simGpPerHr)}/hr</span>
                                </span>
                              )}
                            </>
                          ) : (
                            <>
                              {simGpPerHr !== null && (
                                <span
                                  className={`inline-flex items-center gap-1 font-semibold ${
                                    simGpPerHr >= 0
                                      ? "text-[var(--mi2-gold)]"
                                      : "text-[var(--mi2-crimson)]"
                                  }`}
                                >
                                  {gpIconUrl && (
                                    <GameIcon
                                      iconUrl={gpIconUrl}
                                      label="GP"
                                      size={13}
                                      decorative
                                      className="mi2-sprite"
                                    />
                                  )}
                                  <span>{formatCompact(simGpPerHr)}</span>
                                  <span className="text-[10px] font-normal text-[var(--mi2-text-dim)]">
                                    /hr
                                  </span>
                                </span>
                              )}
                              {simXpPerHr !== null && (
                                <span className="text-[10px] text-[var(--mi2-emerald)]">
                                  {formatCompact(simXpPerHr)} XP/h
                                </span>
                              )}
                            </>
                          )}
                        </div>
                      ) : (
                        <div className="flex flex-col items-end">
                          {row.baseSellGp > 0 ? (
                            <span className="inline-flex items-center gap-1 text-[var(--mi2-text)]">
                              {gpIconUrl && (
                                <GameIcon
                                  iconUrl={gpIconUrl}
                                  label="GP"
                                  size={12}
                                  decorative
                                  className="mi2-sprite"
                                />
                              )}
                              {formatGp(row.baseSellGp)}
                            </span>
                          ) : row.dropCount > 1 ? (
                            <span className="text-[11px] font-medium text-amber-300/90">
                              Drop Pool ({row.dropCount})
                            </span>
                          ) : (
                            <span className="text-[10.5px] text-[var(--mi2-text-dim)]">
                              {isCombatOrSlayer ? "Auto-simming…" : "Pending sim…"}
                            </span>
                          )}
                          {baseXpPerHr !== null && (
                            <span className="text-[10px] text-[var(--mi2-text-dim)]">
                              ~{formatCompact(baseXpPerHr)} base XP/hr
                            </span>
                          )}
                        </div>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
      )}
    </div>
  );
}
