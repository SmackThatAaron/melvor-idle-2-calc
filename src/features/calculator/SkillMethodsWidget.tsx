import { ArrowRight, Award, Lock, Search, Sparkles, Trophy } from "lucide-react";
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
  buildMasteryRushCacheKey,
  getCachedMasteryRush,
  subscribeSimCache,
} from "../../lib/simCache";
import {
  evaluateRequirementsLocal,
  standardXpForLevel,
  type CalcMode,
  type CatalogIndexDto,
  type ChainSimulationReport,
  type ChainTarget,
  type MasteryRushReport,
  type ObjectiveMetric,
  type PlayerProfile,
  type Requirement,
  type ThievingSafetyAdvisory,
} from "../../lib/types";
import {
  MasteryRushPanel,
  resolveMasterySkillId,
} from "../rankings/MasteryRushPanel";
import { chainTargetKey, fuzzyScore, isTier1DisabledEntity } from "./TargetPicker";

export interface SkillMethodsWidgetProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  previewLocked: boolean;
  activeSkillId: string | null;
  onSelectSkillId?: (skillId: string) => void;
  selectedTarget: ChainTarget | null;
  onSelectTarget: (target: ChainTarget) => void;
  mode: CalcMode;
  onChangeMode: (mode: CalcMode) => void;
  objective: ObjectiveMetric;
  report: ChainSimulationReport | null;
  onOpenRankingsForSkill?: (skillId: string, objective: ObjectiveMetric) => void;
}

interface SkillMethodRow {
  key: string;
  target: ChainTarget;
  targetKey: string;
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
  priorityFishName?: string | null;
}

function extractSkillReqLevel(reqs: Requirement[], skillId: string): number {
  let best = 1;
  for (const r of reqs) {
    if (r && typeof r === "object" && "SkillLevel" in r) {
      const sl = r.SkillLevel as { skill_id?: string; level?: number } | null | undefined;
      const lvl = typeof sl?.level === "number" ? sl.level : 1;
      if (sl?.skill_id === skillId) {
        best = Math.max(best, lvl);
      } else if (best === 1) {
        best = Math.max(best, lvl);
      }
    }
  }
  return best;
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
}: SkillMethodsWidgetProps) {
  const [categoryFilter, setCategoryFilter] = useState<string>("All");
  const [searchQuery, setSearchQuery] = useState("");
  const [showLockedInTable, setShowLockedInTable] = useState(false);
  const [customTargetLevel, setCustomTargetLevel] = useState<number | null>(null);
  const [levelDraft, setLevelDraft] = useState<string | null>(null);
  const [activeSubTab, setActiveSubTab] = useState<"methods" | "mastery">("methods");
  const [cachedMasteryPreview, setCachedMasteryPreview] = useState<MasteryRushReport | null>(null);
  const [minThievingSuccess, setMinThievingSuccess] = useState<number>(0);
  const [showBelowThresholdThieving, setShowBelowThresholdThieving] = useState(false);
  const [thievingAdvisories, setThievingAdvisories] = useState<
    Record<string, ThievingSafetyAdvisory>
  >({});
  const includeLockedRows = previewLocked && showLockedInTable;

  const effectiveSkillId = useMemo(() => {
    if (activeSkillId) return activeSkillId;
    if (typeof mode === "object" && "TargetLevel" in mode) return mode.TargetLevel.skill_id;
    if (typeof mode === "object" && "TargetXp" in mode) return mode.TargetXp.skill_id;
    if (report?.root.skill_id) return report.root.skill_id;
    const firstNonCombat = catalog?.skills.find((s) => !s.is_combat);
    return firstNonCombat?.id ?? catalog?.skills[0]?.id ?? null;
  }, [activeSkillId, mode, report?.root.skill_id, catalog?.skills]);

  const skillSummary = useMemo(
    () => catalog?.skills.find((s) => s.id === effectiveSkillId) ?? null,
    [catalog?.skills, effectiveSkillId],
  );

  const isAggregateCombat = effectiveSkillId === "MelvorBase:Combat";
  const isCombatView = isAggregateCombat || Boolean(skillSummary?.is_combat);
  const combatSkills = useMemo(
    () => (catalog?.skills ?? []).filter((s) => s.is_combat),
    [catalog?.skills],
  );

  const skillProg = effectiveSkillId ? profile.skills[effectiveSkillId] : undefined;
  const combatLevel = useMemo(() => computePlayerCombatLevel(profile), [profile]);
  const currentLevel = isAggregateCombat ? combatLevel : Math.max(1, skillProg?.level ?? 1);
  const currentXp = isAggregateCombat
    ? combatSkills.reduce((sum, s) => sum + (profile.skills[s.id]?.xp ?? 0), 0)
    : Math.max(standardXpForLevel(currentLevel), skillProg?.xp ?? 0);

  const modeTargetLevel =
    typeof mode === "object" && "TargetLevel" in mode && mode.TargetLevel.skill_id === effectiveSkillId
      ? mode.TargetLevel.target_level
      : null;

  const minTargetLevel = Math.min(120, currentLevel + 1);
  const defaultTargetLevel = Math.min(120, Math.max(minTargetLevel, currentLevel < 60 ? 60 : currentLevel < 99 ? 99 : 120));
  const targetLevel = Math.max(
    minTargetLevel,
    Math.min(120, modeTargetLevel ?? customTargetLevel ?? defaultTargetLevel),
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

  // Pull precomputed Mastery Rush summary from cache (0ms) for the live tab pill badge
  useEffect(() => {
    if (!catalog || !masterySkillId) {
      setCachedMasteryPreview(null);
      return;
    }
    const cacheKey = buildMasteryRushCacheKey(
      {
        profile,
        skill_id: masterySkillId,
        target_rank_id: null,
        use_bank_stock: true,
        include_locked: true,
      },
      catalog,
    );
    setCachedMasteryPreview(getCachedMasteryRush(cacheKey)?.value ?? null);
    return subscribeSimCache((bucket, key) => {
      if (bucket === "mastery" && key === cacheKey) {
        setCachedMasteryPreview(getCachedMasteryRush(cacheKey)?.value ?? null);
      }
    });
  }, [catalog, profile, masterySkillId]);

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
          name: m.display_name,
          iconUrl: m.icon_url,
          category: "Slayer Masters",
          reqLevel: extractSkillReqLevel(m.unlock_requirements, effectiveSkillId),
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
      for (const e of catalog.enemies) {
        if (isTier1DisabledEntity(e.id, e.display_name)) continue;
        const evalReq = evaluateRequirementsLocal(e.requirements, profile, catalog);
        if (!includeLockedRows && !evalReq.unlocked) continue;
        const maxLv = Math.max(1, ...Object.values(e.levels));
        const target: ChainTarget = { Combat: { Enemy: e.id } };
        out.push({
          key: `enemy:${e.id}`,
          target,
          targetKey: chainTargetKey(target),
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
          name: d.display_name,
          iconUrl: d.icon_url,
          category: "Dungeons",
          reqLevel: extractSkillReqLevel(d.unlock_requirements, effectiveSkillId),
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
        name: r.display_name,
        iconUrl: r.icon_url ?? primaryProduct?.icon_url ?? null,
        category: cleanCategoryLabel(r.category, skillSummary?.display_name ?? r.kind),
        reqLevel: extractSkillReqLevel(r.requirements, effectiveSkillId),
        unlocked: evalReq.unlocked,
        lockReason: evalReq.reasons[0] ?? null,
        baseXp: r.base_experience,
        baseIntervalSec: r.base_interval > 100 ? r.base_interval / 1000 : r.base_interval,
        baseSellGp,
        dropCount: r.product_item_ids.length,
        ingredientCount: r.ingredient_item_ids.length,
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

  useEffect(() => {
    if (!isThievingView || !catalog) {
      setThievingAdvisories({});
      return;
    }
    let active = true;
    void getThievingAdvisories(profile, minThievingSuccess)
      .then((res) => {
        if (active && res) setThievingAdvisories(res);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [isThievingView, catalog, profile, minThievingSuccess]);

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

  const filteredRows = useMemo(() => {
    const q = searchQuery.trim();
    return allRows.filter((row) => {
      if (activeCategory !== "All" && row.category !== activeCategory) return false;
      if (q && fuzzyScore(q, `${row.name} ${row.category}`) <= 0) return false;
      if (isThievingView && minThievingSuccess > 0 && !showBelowThresholdThieving) {
        const adv = thievingAdvisories[row.key];
        if (adv && !adv.meets_threshold) return false;
      }
      return true;
    });
  }, [
    allRows,
    activeCategory,
    searchQuery,
    isThievingView,
    minThievingSuccess,
    showBelowThresholdThieving,
    thievingAdvisories,
  ]);

  const selectedKey = selectedTarget ? chainTargetKey(selectedTarget) : null;
  const gpIconUrl = getGameUiIcon(catalog, "gp");

  const applyTargetLevel = (nextLvl: number) => {
    const clamped = Math.max(minTargetLevel, Math.min(120, Math.floor(nextLvl)));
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
                  {filteredRows.length} unlocked
                </span>
              </div>
              <p className="text-[11px] text-[var(--mi2-text-dim)]">
                Click any method to simulate its 1:1 recursive supply chain &amp; AFK cycle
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
                {cachedMasteryPreview &&
                  cachedMasteryPreview.points_needed > 0 &&
                  cachedMasteryPreview.can_reach_target && (
                    <span className="mi2-mono rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] leading-none text-amber-200">
                      {formatHours(cachedMasteryPreview.total_rush_hours)}
                    </span>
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
              onOpenRankingsForSkill && (
                <button
                  type="button"
                  onClick={() => onOpenRankingsForSkill(effectiveSkillId, objective)}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2.5 py-1.5 text-[11.5px] font-semibold text-[#f5d388] hover:brightness-110"
                >
                  <Trophy className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Rank All True Rates</span>
                </button>
              )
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
                        if (Number.isFinite(v) && v >= minTargetLevel && v <= 120) {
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
                  {[currentLevel + 1, 60, 80, 99]
                    .filter((lvl, i, arr) => lvl > currentLevel && lvl <= 120 && arr.indexOf(lvl) === i)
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

          <div className="flex items-center gap-2">
            {previewLocked && (
              <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2 py-1 text-[11px] font-medium text-[#f5d388]">
                <input
                  type="checkbox"
                  checked={showLockedInTable}
                  onChange={(e) => setShowLockedInTable(e.target.checked)}
                />
                <span>Show Locked</span>
              </label>
            )}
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
          compact
          onOpenTargetInCalculator={(target) => onSelectTarget(target)}
        />
      ) : (
      /* Methods Table */
      <div className="mi2-table-wrapper max-h-[540px] overflow-y-auto">
        {filteredRows.length === 0 ? (
          <div className="p-6 text-center text-xs text-[var(--mi2-text-muted)]">
            No methods matched this filter. Try clearing the search or enabling{" "}
            <strong className="text-[var(--mi2-text)]">Preview Locked (What-If)</strong> in
            Settings.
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
                  XP / ea
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  Actions
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  Time
                </th>
                <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2 text-right">
                  GP / Rate
                </th>
              </tr>
            </thead>
            <tbody>
              {filteredRows.map((row) => {
                const isSelected =
                  selectedKey === row.targetKey ||
                  (selectedTarget !== null &&
                    "SkillAction" in selectedTarget &&
                    "Fishing" in selectedTarget.SkillAction &&
                    "SkillAction" in row.target &&
                    "Fishing" in row.target.SkillAction &&
                    selectedTarget.SkillAction.Fishing.recipe_id ===
                      row.target.SkillAction.Fishing.recipe_id);
                const liveReport = isSelected ? report : null;
                const estActions =
                  row.baseXp > 0 && xpRemaining > 0 ? Math.ceil(xpRemaining / row.baseXp) : null;
                const estBaseHours =
                  estActions !== null && row.baseIntervalSec > 0
                    ? (estActions * row.baseIntervalSec) / 3600
                    : null;
                const baseXpPerHr =
                  row.baseXp > 0 && row.baseIntervalSec > 0
                    ? (row.baseXp / row.baseIntervalSec) * 3600
                    : null;

                return (
                  <tr
                    key={row.key}
                    onClick={() => onSelectTarget(row.target)}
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
                          <div className="flex items-center gap-1.5">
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
                                Locked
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
                            {row.ingredientCount > 0
                              ? ` · ${row.ingredientCount} input${row.ingredientCount === 1 ? "" : "s"}`
                              : ""}
                          </div>
                        </div>
                      </div>
                    </td>

                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px] text-[var(--mi2-text)]">
                      {row.baseXp > 0 ? formatNumber(Math.round(row.baseXp)) : "—"}
                    </td>

                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px] text-[var(--mi2-text-muted)]">
                      {liveReport && liveReport.root.actions_completed > 0
                        ? formatCompact(liveReport.root.actions_completed)
                        : estActions !== null
                          ? formatCompact(estActions)
                          : "—"}
                    </td>

                    <td className="mi2-mono border-b border-[var(--mi2-border)] px-3 py-2 text-right text-[11.5px]">
                      {liveReport ? (
                        <span className="font-semibold text-[var(--mi2-emerald)]">
                          {formatHours(liveReport.active_hours)}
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
                      {liveReport ? (
                        <div className="flex flex-col items-end">
                          <span
                            className={`inline-flex items-center gap-1 font-semibold ${
                              liveReport.true_net_gp_per_hr >= 0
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
                            <span>{formatCompact(liveReport.true_net_gp_per_hr)}</span>
                            <span className="text-[10px] font-normal text-[var(--mi2-text-dim)]">/hr</span>
                          </span>
                          <span className="text-[10px] text-[var(--mi2-emerald)]">
                            {formatCompact(liveReport.effective_target_xp_per_hr)} XP/h
                          </span>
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
                            <span className="text-[var(--mi2-text-dim)]">Click to sim</span>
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
