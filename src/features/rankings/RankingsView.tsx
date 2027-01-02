import { calculatorGoal, PlannerLink } from "../planner/PlannerLink";
import {
  AlertTriangle,
  ArrowDown,
  ArrowRight,
  ArrowUp,
  ArrowUpDown,
  Calculator,
  ChevronDown,
  ChevronRight,
  Clock,
  EyeOff,
  Lock,
  Pin,
  RefreshCw,
  Search,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Swords,
  Trophy,
  X,
  XCircle,
} from "lucide-react";
import { Fragment, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { TrainingMethods, type TrainingSetup } from "../calculator/TrainingMethods";

import { GameIcon } from "../../components/GameIcon";
import {
  ThievingAdvisoryBadge,
  ThievingMinSuccessFilterBar,
} from "../../components/ThievingAdvisoryCard";
import {
  formatAfkScheduleSummary,
  formatCompact,
  formatHours,
  formatNumber,
  formatPercent,
  shortEntityId,
} from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import {
  cancelSim,
  onRankingsBatch,
  onRankingsComplete,
  onRankingsError,
  startSkillRankings,
} from "../../lib/ipc";
import {
  buildRankingsCacheKey,
  rankingRoiProfile,
  formatCacheAge,
  getCachedOrPriorRankings,
  getCachedRankings,
  setCachedRankings,
  subscribeSimCache,
} from "../../lib/simCache";
import {
  acquireForegroundSim,
  isKeyComputingInBackground,
  subscribeBackgroundSimKey,
  type ForegroundReleaseFn,
} from "../../lib/simScheduler";
import type {
  CatalogIndexDto,
  ChainTarget,
  ObjectiveMetric,
  PlayerProfile,
  RankingRequest,
  RankingsBatchPayload,
  RankingsCompletePayload,
  SimErrorPayload,
  SimProgressState,
  RankingCalculatorSettings,
  SkillRankingRow,
} from "../../lib/types";
import {
  chainTargetKey,
  isTier1DisabledEntity,
  resolveIconForEntity,
} from "../calculator/TargetPicker";
import { UpgradeRoiWidget } from "../calculator/UpgradeRoiWidget";
import { StockEstimateLine } from "../calculator/StockEstimateLine";

export interface RankingSelection {
  settings: RankingCalculatorSettings;
  editedDenominator?: RankingCalculatorSettings["denominator"];
  editedPreviewLocked?: boolean;
  skillId: string;
  activity: string;
  bankFirst: boolean;
  legacy: boolean;
  loadout?: SkillRankingRow["recommended_loadout"];
  nodeKey?: string | null;
  stockWarning?: string | null;
  stockEstimate?: SkillRankingRow["stock_estimate"];
}

type QuotedMethod = Pick<SkillRankingRow,
  "target" | "skill_id" | "display_name" | "calculator_settings" | "uses_bank_stock" |
  "recommended_loadout" | "loadout_node_key" | "stock_warning" | "stock_estimate"
>;

export function rankingSelectionFor(row: QuotedMethod, fallback: RankingCalculatorSettings): RankingSelection {
  const settings = row.calculator_settings ?? fallback;
  return {
    settings, skillId: row.skill_id, activity: row.display_name,
    legacy: !row.calculator_settings,
    bankFirst: row.calculator_settings
      ? row.calculator_settings.use_bank_for_submaterials ??
        (typeof settings.mode === "object" && "TargetQuantity" in settings.mode)
      : !!row.uses_bank_stock,
    loadout: row.recommended_loadout, nodeKey: row.loadout_node_key,
    stockWarning: row.stock_warning,
    stockEstimate: row.stock_estimate,
  };
}

export interface RankingsViewProps {
  training?: TrainingSetup;
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  previewLocked: boolean;
  cancelGeneration?: number;
  initialSkillFilter?: string;
  initialObjective?: ObjectiveMetric;
  navigationNonce?: number;
  onSelectTarget: (target: ChainTarget, selection?: RankingSelection) => void;
  onToggleGlobalKeepItem?: (itemId: string) => void;
  onOpenAfkSchedule: () => void;
  onSimProgressChange?: (progress: SimProgressState | null) => void;
  onSimCancelled?: () => void;
}

export type RankingSortColumn =
  | "TrueNetGpPerHr"
  | "EffectiveTargetXpPerHr"
  | "TotalXpPerHr"
  | "StepOnlyXpPerHr"
  | "SafeCombatKph"
  | "BestAfkSchedule"
  | "Method";

type SortDirection = "ascending" | "descending";

type MoneyGuideCategory = "All" | "Combat" | "Skilling" | "Processing" | "Gathering" | "Passive";
type SustainabilityFilter = "All" | "Endless" | "Finite";
type CombatSubtypeFilter = "All" | "Enemies" | "Dungeons" | "Slayer";

const EXCLUDED_MOBS_STORAGE_KEY = "mi2.rankings.excludedMobs.v1";

function loadExcludedMobs(): string[] {
  try {
    if (typeof window === "undefined" || !window.localStorage) return [];
    const raw = window.localStorage.getItem(EXCLUDED_MOBS_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

function saveExcludedMobs(ids: string[]) {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    if (ids.length === 0) {
      window.localStorage.removeItem(EXCLUDED_MOBS_STORAGE_KEY);
    } else {
      window.localStorage.setItem(EXCLUDED_MOBS_STORAGE_KEY, JSON.stringify(ids));
    }
  } catch {
    // Ignore storage quota errors
  }
}

const SUSTAINABILITY_FILTERS: Array<{ id: SustainabilityFilter; label: string }> = [
  { id: "All", label: "All Runs" },
  { id: "Endless", label: "∞ Endless" },
  { id: "Finite", label: "Inputs / Bank-Limited" },
];

const MONEY_GUIDE_CATEGORIES: MoneyGuideCategory[] = [
  "All",
  "Combat",
  "Skilling",
  "Processing",
  "Gathering",
  "Passive",
];

const GATHERING_SKILL_IDS = new Set([
  "MelvorBase:Woodcutting",
  "MelvorBase:Mining",
  "MelvorBase:Fishing",
  "MelvorBase:Hunting",
  "MelvorBase:Thieving",
  "MelvorBase:Astrology",
  "MelvorBase:Agility",
]);

const PASSIVE_SKILL_IDS = new Set(["MelvorBase:Farming", "MelvorBase:Ranching"]);

function matchesMoneyGuideCategory(
  row: SkillRankingRow,
  category: MoneyGuideCategory,
  combatSkillIds: Set<string>,
): boolean {
  if (category === "All") return true;
  const isCombat =
    "Combat" in row.target ||
    row.skill_id === "MelvorBase:Combat" ||
    row.skill_id === "MelvorBase:Slayer" ||
    combatSkillIds.has(row.skill_id);
  if (category === "Combat") return isCombat;
  if (category === "Skilling") return !isCombat;
  if (category === "Passive") {
    return PASSIVE_SKILL_IDS.has(row.skill_id) || "Passive" in row.target;
  }
  if (category === "Gathering") return !isCombat && GATHERING_SKILL_IDS.has(row.skill_id);
  return !isCombat && !GATHERING_SKILL_IDS.has(row.skill_id) && !PASSIVE_SKILL_IDS.has(row.skill_id);
}

type BufferedRankingEvent =
  | { kind: "batch"; payload: RankingsBatchPayload }
  | { kind: "complete"; payload: RankingsCompletePayload }
  | { kind: "error"; payload: SimErrorPayload };

const SORT_SELECTOR_OPTIONS: Array<{ value: RankingSortColumn; label: string }> = [
  { value: "TrueNetGpPerHr", label: "True Net GP/hr" },
  { value: "EffectiveTargetXpPerHr", label: "Effective Target XP/hr" },
  { value: "TotalXpPerHr", label: "Total XP/hr" },
  { value: "StepOnlyXpPerHr", label: "Step-Only XP/hr" },
  { value: "SafeCombatKph", label: "Safe Combat KPH" },
  { value: "BestAfkSchedule", label: "Best for My AFK Schedule" },
  { value: "Method", label: "Method Name (A–Z)" },
];

const TEXT_COLLATOR = new Intl.Collator(undefined, {
  numeric: true,
  sensitivity: "base",
});

type RankingBackendObjective = Extract<RankingSortColumn, ObjectiveMetric>;

function isBackendObjectiveColumn(col: RankingSortColumn): col is RankingBackendObjective {
  return (
    col === "TrueNetGpPerHr" ||
    col === "EffectiveTargetXpPerHr" ||
    col === "TotalXpPerHr" ||
    col === "BestAfkSchedule"
  );
}

export function isTier1ForbiddenRow(row: SkillRankingRow): boolean {
  if (isTier1DisabledEntity(row.target_id, row.display_name, row.skill_id)) {
    return true;
  }
  const combined = `${row.target_id} ${row.display_name} ${row.skill_id}`.toLowerCase();
  return combined.includes("ringslot2") || combined.includes("uniquecombatslot");
}

export function normalizeRankingSkillId(
  skillId: string,
  catalog: CatalogIndexDto | null,
): string | null {
  const trimmed = skillId.trim();
  if (!trimmed) return null;
  if (trimmed === "MelvorBase:Slayer") return "MelvorBase:Slayer";
  if (trimmed === "MelvorBase:Combat") return "MelvorBase:Combat";
  const matched = catalog?.skills.find((s) => s.id === trimmed);
  if (matched?.is_combat) {
    return "MelvorBase:Combat";
  }
  return trimmed;
}

function rankingRowKey(row: Pick<SkillRankingRow, "skill_id" | "target_id" | "target">): string {
  return `${row.skill_id}::${row.target_id}::${chainTargetKey(row.target)}`;
}

function isCombatRow(row: SkillRankingRow): boolean {
  return row.kills_per_hr != null || "Combat" in row.target;
}

function compareFiniteMetric(aVal: number, bVal: number, factor: number): number {
  const aFinite = Number.isFinite(aVal);
  const bFinite = Number.isFinite(bVal);
  if (!aFinite && !bFinite) return 0;
  if (!aFinite) return 1;
  if (!bFinite) return -1;
  if (aVal < bVal) return -1 * factor;
  if (aVal > bVal) return 1 * factor;
  return 0;
}

function hasAfkEstimate(row: SkillRankingRow): boolean {
  return row.afk_xp_per_day != null || row.afk_net_gp_per_day != null;
}

function computeAfkScheduleScore(row: SkillRankingRow, scheduleAware: boolean): number {
  if (scheduleAware && !hasAfkEstimate(row)) return Number.NaN;
  const dayXp = row.afk_xp_per_day ?? (scheduleAware ? 0 : row.effective_target_xp_per_hr * 24);
  const dayGp = row.afk_net_gp_per_day ?? (scheduleAware ? 0 : row.true_net_gp_per_hr * 24);
  const wastePenalty = (row.afk_idle_waste_fraction ?? 0) * 1_000_000;
  const lethalPenalty = row.lethal_oneshot_warning ? 1_000_000_000 : 0;
  const deathPenalty = row.death_probability * 1_000_000_000;
  return dayXp + dayGp - wastePenalty - lethalPenalty - deathPenalty;
}

function compareSafeCombatRows(
  a: SkillRankingRow,
  b: SkillRankingRow,
  factor: number,
): number {
  const aIsCombat = isCombatRow(a);
  const bIsCombat = isCombatRow(b);
  // Keep non-combat "—" rows at the bottom regardless of sort direction
  if (aIsCombat !== bIsCombat) return aIsCombat ? -1 : 1;
  if (!aIsCombat && !bIsCombat) {
    return compareFiniteMetric(
      a.effective_target_xp_per_hr,
      b.effective_target_xp_per_hr,
      factor,
    );
  }
  const safetyTier = (r: SkillRankingRow): number => {
    if (r.lethal_oneshot_warning) return 0;
    if (!Number.isFinite(r.death_probability) || r.death_probability > 0.0001) return 1;
    return 2;
  };
  const tierDiff = safetyTier(a) - safetyTier(b);
  if (tierDiff !== 0) return tierDiff * factor;
  const aKph = (a.kills_per_hr ?? 0) * (1 - a.death_probability);
  const bKph = (b.kills_per_hr ?? 0) * (1 - b.death_probability);
  return compareFiniteMetric(aKph, bKph, factor);
}

function compareRankingRows(
  a: SkillRankingRow,
  b: SkillRankingRow,
  col: RankingSortColumn,
  direction: SortDirection,
  scheduleAware: boolean,
): number {
  // Missing rates are never better than a measured loss or a genuine zero.
  if (col !== "Method" && !!a.blocked_reason !== !!b.blocked_reason) {
    return a.blocked_reason ? 1 : -1;
  }
  const factor = direction === "ascending" ? 1 : -1;
  let cmp = 0;

  if (col === "Method") {
    cmp = TEXT_COLLATOR.compare(a.display_name, b.display_name) * factor;
  } else if (col === "TrueNetGpPerHr") {
    cmp = compareFiniteMetric(a.true_net_gp_per_hr, b.true_net_gp_per_hr, factor);
  } else if (col === "EffectiveTargetXpPerHr") {
    cmp = compareFiniteMetric(
      a.effective_target_xp_per_hr,
      b.effective_target_xp_per_hr,
      factor,
    );
  } else if (col === "TotalXpPerHr") {
    cmp = compareFiniteMetric(
      a.total_combined_xp_per_hr,
      b.total_combined_xp_per_hr,
      factor,
    );
  } else if (col === "StepOnlyXpPerHr") {
    cmp = compareFiniteMetric(a.step_only_xp_per_hr, b.step_only_xp_per_hr, factor);
  } else if (col === "SafeCombatKph") {
    cmp = compareSafeCombatRows(a, b, factor);
  } else {
    // Keep the AFK order consistent with the simulator while streamed
    // estimates replace the initial, unscheduled combat rows.
    if (scheduleAware && hasAfkEstimate(a) !== hasAfkEstimate(b)) {
      return hasAfkEstimate(a) ? -1 : 1;
    }
    const safe = (r: SkillRankingRow) => !r.lethal_oneshot_warning && r.death_probability === 0;
    cmp = factor * (
      Number(safe(a)) - Number(safe(b)) ||
      b.death_probability - a.death_probability ||
      Number(b.lethal_oneshot_warning) - Number(a.lethal_oneshot_warning) ||
      Number(b.afk_stall_warning) - Number(a.afk_stall_warning)
    ) || compareFiniteMetric(
      computeAfkScheduleScore(a, scheduleAware),
      computeAfkScheduleScore(b, scheduleAware),
      factor,
    );
  }

  if (cmp !== 0) {
    return cmp;
  }
  const nameTie = TEXT_COLLATOR.compare(a.display_name, b.display_name);
  if (nameTie !== 0) {
    return nameTie;
  }
  return rankingRowKey(a).localeCompare(rankingRowKey(b));
}

function extractLockTooltip(row: SkillRankingRow): string {
  if (row.requirement_status === "Unlocked") return "";
  const reasons = row.requirement_status.Locked.map((u) => u.description).filter(Boolean);
  return reasons.length > 0 ? reasons.join(" · ") : "Locked";
}

function extractPrimaryLockBadge(row: SkillRankingRow): string {
  if (row.requirement_status === "Unlocked") return "";
  return row.requirement_status.Locked[0]?.description ?? "Locked";
}

function SortDirectionIcon({ active, direction }: { active: boolean; direction: SortDirection }) {
  if (!active) {
    return <ArrowUpDown className="h-3 w-3 shrink-0 opacity-45" aria-hidden="true" />;
  }
  return direction === "ascending" ? (
    <ArrowUp className="h-3 w-3 shrink-0 text-amber-300" aria-hidden="true" />
  ) : (
    <ArrowDown className="h-3 w-3 shrink-0 text-amber-300" aria-hidden="true" />
  );
}

const RANKINGS_PAGE_SIZE = 60;

export function RankingsView({
  training,
  catalog,
  profile,
  previewLocked,
  cancelGeneration = 0,
  initialSkillFilter,
  initialObjective,
  navigationNonce = 0,
  onSelectTarget,
  onToggleGlobalKeepItem,
  onOpenAfkSchedule,
  onSimProgressChange,
  onSimCancelled,
}: RankingsViewProps) {
  const mapObjectiveToBackend = (obj?: ObjectiveMetric): RankingBackendObjective => {
    if (
      obj === "TrueNetGpPerHr" ||
      obj === "EffectiveTargetXpPerHr" ||
      obj === "TotalXpPerHr" ||
      obj === "BestAfkSchedule"
    ) {
      return obj;
    }
    return obj === "FastestTime" ? "EffectiveTargetXpPerHr" : "TrueNetGpPerHr";
  };

  const initialMapped: RankingBackendObjective = mapObjectiveToBackend(initialObjective);

  const [selectedSkillFilter, setSelectedSkillFilter] = useState<string>(
    initialSkillFilter ?? "",
  );
  const [minThievingSuccess, setMinThievingSuccess] = useState<number>(0);
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [categoryFilter, setCategoryFilter] = useState<MoneyGuideCategory>("All");
  const isTraining = Boolean(training);
  const [useBankStock, setUseBankStock] = useState<boolean>(training?.bank ?? true);
  const [optimizeOwnedGear, setOptimizeOwnedGear] = useState<boolean>(true);
  const [includeCraftUps, setIncludeCraftUps] = useState<boolean>(true);
  const [safeCombatOnly, setSafeCombatOnly] = useState<boolean>(false);
  const [combatSubtypeFilter, setCombatSubtypeFilter] = useState<CombatSubtypeFilter>("All");
  const [combatAreaFilter, setCombatAreaFilter] = useState<string>("");
  const [excludedMobIds, setExcludedMobIds] = useState<string[]>(() => loadExcludedMobs());
  const [showRoiDrawer, setShowRoiDrawer] = useState<boolean>(false);
  const [sustainabilityFilter, setSustainabilityFilter] = useState<SustainabilityFilter>("All");
  const [scheduleAware, setScheduleAware] = useState<boolean>(
    initialObjective === "BestAfkSchedule",
  );
  const [backendObjective, setBackendObjective] = useState<ObjectiveMetric>(initialMapped);
  const [sortColumn, setSortColumn] = useState<RankingSortColumn>(initialMapped);
  const [sortDirection, setSortDirection] = useState<SortDirection>("descending");
  const [extraMetrics, setExtraMetrics] = useState(false);
  const expandedMetrics = extraMetrics || ["StepOnlyXpPerHr","SafeCombatKph","BestAfkSchedule"].includes(sortColumn);
  const [sortAnnouncement, setSortAnnouncement] = useState<string>("");

  const lastNavNonceRef = useRef(navigationNonce);
  useEffect(() => {
    if (navigationNonce === lastNavNonceRef.current) return;
    lastNavNonceRef.current = navigationNonce;
    if (initialSkillFilter !== undefined) {
      setSelectedSkillFilter(initialSkillFilter);
      if (initialSkillFilter !== "") {
        setCategoryFilter("All");
        if (initialSkillFilter !== "MelvorBase:Combat") {
          setCombatAreaFilter("");
        }
      }
    }
    if (initialObjective) {
      const next = mapObjectiveToBackend(initialObjective);
      setSortColumn(next);
      setSortDirection("descending");
      setBackendObjective(next);
      if (initialObjective === "BestAfkSchedule") {
        setScheduleAware(true);
      }
    }
  }, [navigationNonce, initialSkillFilter, initialObjective]);

  const [listenersReady, setListenersReady] = useState(false);
  const [isScanning, setIsScanning] = useState(false);
  const [wasCancelled, setWasCancelled] = useState(false);
  const [batchesReceived, setBatchesReceived] = useState(0);
  const [rowsKey, setRowsKey] = useState<string | null>(null);
  const [rows, setRows] = useState<SkillRankingRow[]>([]);
  const [rankError, setRankError] = useState<string | null>(null);
  const [cachedFromAtMs, setCachedFromAtMs] = useState<number | null>(null);
  const [expandedRowKeys, setExpandedRowKeys] = useState<Set<string>>(() => new Set());

  const toggleExpandRow = useCallback((key: string) => {
    setExpandedRowKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  const toggleExcludeMob = useCallback((targetId: string) => {
    setExcludedMobIds((prev) => {
      const next = prev.includes(targetId)
        ? prev.filter((id) => id !== targetId)
        : [...prev, targetId];
      saveExcludedMobs(next);
      return next;
    });
  }, []);

  const clearExcludedMobs = useCallback(() => {
    setExcludedMobIds([]);
    saveExcludedMobs([]);
  }, []);

  const captionId = useId();
  const skillSelectId = useId();
  const sortSelectId = useId();
  const searchInputId = useId();

  // StrictMode, fast-job buffering, and stale-job suppression refs (Task 11 lesson applied)
  const isMountedRef = useRef(true);
  const activeJobIdRef = useRef<number | null>(null);
  const maxRetiredJobIdRef = useRef(0);
  const pendingLaunchRef = useRef(false);
  const inFlightLaunchRef = useRef(false);
  const queuedReqRef = useRef<{ req: RankingRequest; forceRefresh?: boolean } | null>(null);
  const isScanningRef = useRef(false);
  const launchSeqRef = useRef(0);
  const cancelOrUnmountSeqRef = useRef(0);
  const lastStreamRender = useRef(0);
  const rowMapRef = useRef<Map<string, SkillRankingRow>>(new Map());
  const eventBufferRef = useRef<Map<number, BufferedRankingEvent[]>>(new Map());
  const catalogRef = useRef(catalog);
  catalogRef.current = catalog;
  const activeCacheKeyRef = useRef<string | null>(null);
  const activeProfileIdRef = useRef<string>(profile.id);
  const showingPriorRowsRef = useRef(false);
  const attachedToBackgroundKeyRef = useRef<string | null>(null);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const prevCancelGenRef = useRef(cancelGeneration);

  const releaseForegroundSlot = useCallback(() => {
    foregroundReleaseRef.current?.();
    foregroundReleaseRef.current = null;
  }, []);
  const onSimProgressChangeRef = useRef(onSimProgressChange);
  const onSimCancelledRef = useRef(onSimCancelled);

  useEffect(() => {
    onSimProgressChangeRef.current = onSimProgressChange;
  }, [onSimProgressChange]);

  useEffect(() => {
    onSimCancelledRef.current = onSimCancelled;
  }, [onSimCancelled]);

  const applyRankingEvent = useCallback(
    (ev: BufferedRankingEvent): "batch" | "terminal" => {
      if (ev.kind === "batch") {
        let addedAny = false;
        for (const r of ev.payload.rows) {
          if (isTier1ForbiddenRow(r)) continue;
          rowMapRef.current.set(rankingRowKey(r), r);
          addedAny = true;
        }
        // Never copy an invisible prior-replacement batch. Render the first
        // partial batch promptly, then cap redraws until the complete event.
        const now = performance.now();
        if (lastStreamRender.current && now - lastStreamRender.current < 100) return "batch";
        lastStreamRender.current = now;
        if (addedAny && !showingPriorRowsRef.current) {
          setRows(Array.from(rowMapRef.current.values()));
        }
        setBatchesReceived(ev.payload.batch_index + 1);
        const total = ev.payload.total ?? 0;
        const done = ev.payload.completed ?? rowMapRef.current.size;
        onSimProgressChangeRef.current?.({
          channel: "rankings",
          jobId: ev.payload.job_id,
          trialsCompleted: done,
          trialsTotal: total,
          fraction: total ? Math.min(0.99, done / total) : 0,
          label: "Rankings",
        });
        return "batch";
      }
      maxRetiredJobIdRef.current = Math.max(maxRetiredJobIdRef.current, ev.payload.job_id);
      activeJobIdRef.current = null;
      if (ev.kind === "complete") {
        const finalMap = new Map<string, SkillRankingRow>();
        for (const r of ev.payload.rows) {
          if (isTier1ForbiddenRow(r)) continue;
          finalMap.set(rankingRowKey(r), r);
        }
        const finalRows = Array.from(finalMap.values());
        rowMapRef.current = finalMap;
        showingPriorRowsRef.current = false;
        attachedToBackgroundKeyRef.current = null;
        isScanningRef.current = false;
        if (activeCacheKeyRef.current) {
          setCachedRankings(activeCacheKeyRef.current, activeProfileIdRef.current, finalRows);
        }
        releaseForegroundSlot();
        setRowsKey(activeCacheKeyRef.current);
        setRows(finalRows);
        setIsScanning(false);
        setRankError(null);
        setCachedFromAtMs(null);
        onSimProgressChangeRef.current?.(null);
        return "terminal";
      }
      if (showingPriorRowsRef.current) {
        showingPriorRowsRef.current = false;
        rowMapRef.current.clear();
        setRows([]);
        setCachedFromAtMs(null);
      }
      attachedToBackgroundKeyRef.current = null;
      isScanningRef.current = false;
      releaseForegroundSlot();
      setIsScanning(false);
      setRankError(ev.payload.message);
      onSimProgressChangeRef.current?.(null);
      return "terminal";
    },
    [releaseForegroundSlot],
  );

  // Bind all 3 Tauri ranking listeners concurrently BEFORE calling startSkillRankings,
  // buffering incoming events by job_id while the invoke IPC is still awaiting its job_id.
  useEffect(() => {
    isMountedRef.current = true;
    let active = true;
    let unlisteners: Array<() => void> = [];

    const handleIncoming = (ev: BufferedRankingEvent) => {
      if (!isMountedRef.current) return;
      const jobId = ev.payload.job_id;
      const activeId = activeJobIdRef.current;
      if (activeId !== null) {
        if (jobId !== activeId) return;
        applyRankingEvent(ev);
        return;
      }
      if (pendingLaunchRef.current && jobId > maxRetiredJobIdRef.current) {
        let bucket = eventBufferRef.current.get(jobId);
        if (!bucket) {
          bucket = [];
          eventBufferRef.current.set(jobId, bucket);
        }
        bucket.push(ev);
      }
    };

    const bind = async () => {
      const bound = await Promise.all([
        onRankingsBatch((payload) => handleIncoming({ kind: "batch", payload })),
        onRankingsComplete((payload) => handleIncoming({ kind: "complete", payload })),
        onRankingsError((payload) => handleIncoming({ kind: "error", payload })),
      ]);
      if (!active) {
        for (const unlisten of bound) unlisten();
        return;
      }
      unlisteners = bound;
      setListenersReady(true);
    };

    void bind();

    return () => {
      active = false;
      const hadForegroundJob =
        activeJobIdRef.current !== null ||
        pendingLaunchRef.current ||
        inFlightLaunchRef.current;
      const wasScanning = isScanningRef.current || hadForegroundJob;
      isMountedRef.current = false;
      isScanningRef.current = false;
      pendingLaunchRef.current = false;
      queuedReqRef.current = null;
      cancelOrUnmountSeqRef.current += 1;
      if (activeJobIdRef.current !== null) {
        maxRetiredJobIdRef.current = Math.max(
          maxRetiredJobIdRef.current,
          activeJobIdRef.current,
        );
      }
      activeJobIdRef.current = null;
      attachedToBackgroundKeyRef.current = null;
      eventBufferRef.current.clear();
      launchSeqRef.current += 1;
      releaseForegroundSlot();
      for (const unlisten of unlisteners) {
        unlisten();
      }
      if (wasScanning) {
        onSimProgressChangeRef.current?.(null);
      }
      if (hadForegroundJob) {
        onSimCancelledRef.current?.();
        void cancelSim("rankings").catch(() => {});
      }
    };
  }, [applyRankingEvent, releaseForegroundSlot]);

  const effectiveScheduleAware = scheduleAware || backendObjective === "BestAfkSchedule";
  const normalizedSkillId = useMemo(
    () => normalizeRankingSkillId(selectedSkillFilter, catalog),
    [selectedSkillFilter, catalog],
  );
  // Cross-skill Craft-Up Chains (e.g. Hunting drops -> Crafting traps) must never pollute
  // single-skill XP/hr rankings where the user wants XP strictly for the selected skill.
  const isSingleSkillXpSort =
    normalizedSkillId !== null &&
    (sortColumn === "EffectiveTargetXpPerHr" || sortColumn === "StepOnlyXpPerHr");
  const effectiveIncludeCraftUps = includeCraftUps && !isSingleSkillXpSort;

  const rankingRequest = useMemo<RankingRequest>(
    () => ({
      profile,
      skill_id: normalizedSkillId,
      objective: backendObjective,
      schedule_aware: effectiveScheduleAware,
      preview_locked: previewLocked,
      use_bank_stock: useBankStock,
      optimize_owned_gear: optimizeOwnedGear,
      include_craft_ups: effectiveIncludeCraftUps,
    }),
    [
      profile,
      normalizedSkillId,
      backendObjective,
      effectiveScheduleAware,
      previewLocked,
      useBankStock,
      optimizeOwnedGear,
      effectiveIncludeCraftUps,
    ],
  );

  const requestKey = useMemo(
    () => buildRankingsCacheKey(rankingRequest, catalog),
    [rankingRequest, catalog],
  );
  const requestKeyRef = useRef(requestKey);
  requestKeyRef.current = requestKey;
  const rankingRequestRef = useRef(rankingRequest);
  rankingRequestRef.current = rankingRequest;

  const launchRankings = useCallback(
    async (req: RankingRequest, opts?: { forceRefresh?: boolean }) => {
      const cacheKey =
        req === rankingRequestRef.current && catalogRef.current === catalog
          ? requestKeyRef.current
          : buildRankingsCacheKey(req, catalogRef.current);
      const lookup = getCachedOrPriorRankings(cacheKey, req.profile.id);
      const hadForegroundJobBefore =
        activeJobIdRef.current !== null ||
        pendingLaunchRef.current ||
        inFlightLaunchRef.current;
      if (!opts?.forceRefresh && lookup && !lookup.isPrior) {
        const hit = lookup.entry;
        launchSeqRef.current += 1;
        cancelOrUnmountSeqRef.current += 1;
        queuedReqRef.current = null;
        pendingLaunchRef.current = false;
        eventBufferRef.current.clear();
        if (activeJobIdRef.current !== null) {
          maxRetiredJobIdRef.current = Math.max(
            maxRetiredJobIdRef.current,
            activeJobIdRef.current,
          );
        }
        activeJobIdRef.current = null;
        activeCacheKeyRef.current = cacheKey;
        activeProfileIdRef.current = req.profile.id;
        showingPriorRowsRef.current = false;
        attachedToBackgroundKeyRef.current = null;
        isScanningRef.current = false;
        if (hadForegroundJobBefore) {
          void cancelSim("rankings").catch(() => {});
        }
        releaseForegroundSlot();
        const nextMap = new Map<string, SkillRankingRow>();
        if (Array.isArray(hit.value)) {
          for (const r of hit.value) {
            if (!r || typeof r !== "object" || isTier1ForbiddenRow(r)) continue;
            nextMap.set(rankingRowKey(r), r);
          }
        }
        rowMapRef.current = nextMap;
        setRowsKey(cacheKey);
        setRows(Array.from(nextMap.values()));
        setIsScanning(false);
        setWasCancelled(false);
        lastStreamRender.current = 0;
        setBatchesReceived(0);
        setRankError(null);
        setCachedFromAtMs(hit.savedAtMs);
        onSimProgressChangeRef.current?.(null);
        return;
      }

      if (activeJobIdRef.current !== null) {
        maxRetiredJobIdRef.current = Math.max(
          maxRetiredJobIdRef.current,
          activeJobIdRef.current,
        );
      }
      activeJobIdRef.current = null;
      activeCacheKeyRef.current = cacheKey;
      activeProfileIdRef.current = req.profile.id;
      eventBufferRef.current.clear();
      rowMapRef.current = new Map();
      isScanningRef.current = true;
      setIsScanning(true);
      setWasCancelled(false);
      lastStreamRender.current = 0;
      setBatchesReceived(0);
      setRankError(null);
      if (
        lookup &&
        Array.isArray(lookup.entry.value) &&
        !(lookup.isPrior && (isTraining || req.schedule_aware || req.objective === "BestAfkSchedule"))
      ) {
        // Keep prior computed items displayed while fresh results compute and replace them!
        const priorRows: SkillRankingRow[] = [];
        for (const r of lookup.entry.value) {
          if (!r || typeof r !== "object" || isTier1ForbiddenRow(r)) continue;
          priorRows.push(r);
        }
        const hasPriorRows = priorRows.length > 0;
        showingPriorRowsRef.current = hasPriorRows;
        setRowsKey(hasPriorRows ? lookup.entry.key : cacheKey);
        setRows(priorRows);
        setCachedFromAtMs(hasPriorRows ? lookup.entry.savedAtMs : null);
      } else {
        showingPriorRowsRef.current = false;
        setRowsKey(cacheKey);
        setCachedFromAtMs(null);
        setRows([]);
      }
      onSimProgressChangeRef.current?.(null);

      // Single-stream deduplication: if background prewarm is ALREADY computing this exact key,
      // attach to it instead of launching a duplicate competing backend job!
      if (!opts?.forceRefresh && isKeyComputingInBackground(cacheKey)) {
        launchSeqRef.current += 1;
        cancelOrUnmountSeqRef.current += 1;
        queuedReqRef.current = null;
        pendingLaunchRef.current = false;
        attachedToBackgroundKeyRef.current = cacheKey;
        if (hadForegroundJobBefore) {
          void cancelSim("rankings").catch(() => {});
        }
        releaseForegroundSlot();
        return;
      }

      // Serialize overlapping startSkillRankings IPC invokes through a single-slot queue
      // so rapid edits never acquire backend begin_next_token() out-of-order.
      if (inFlightLaunchRef.current) {
        launchSeqRef.current += 1;
        queuedReqRef.current = { req, forceRefresh: opts?.forceRefresh };
        attachedToBackgroundKeyRef.current = null;
        if (!foregroundReleaseRef.current) {
          foregroundReleaseRef.current = acquireForegroundSim();
        }
        return;
      }

      const seq = ++launchSeqRef.current;
      const cancelSnapshot = cancelOrUnmountSeqRef.current;
      inFlightLaunchRef.current = true;

      // Acquire foreground priority so any lower-priority background prewarm yields immediately
      // and only ONE simulation runs on the CPU at a time.
      attachedToBackgroundKeyRef.current = null;
      if (!foregroundReleaseRef.current) {
        foregroundReleaseRef.current = acquireForegroundSim();
      }
      pendingLaunchRef.current = true;

      try {
        const started = await startSkillRankings(opts?.forceRefresh ? { ...req, force_refresh: true } : req);
        inFlightLaunchRef.current = false;

        if (isMountedRef.current && queuedReqRef.current !== null) {
          maxRetiredJobIdRef.current = Math.max(
            maxRetiredJobIdRef.current,
            started.job_id,
          );
          eventBufferRef.current.clear();
          const queued = queuedReqRef.current;
          queuedReqRef.current = null;
          void launchRankings(queued.req, { forceRefresh: queued.forceRefresh });
          return;
        }

        const cancelledOrUnmounted =
          !isMountedRef.current || cancelOrUnmountSeqRef.current !== cancelSnapshot;
        if (cancelledOrUnmounted) {
          maxRetiredJobIdRef.current = Math.max(
            maxRetiredJobIdRef.current,
            started.job_id,
          );
          eventBufferRef.current.clear();
          queuedReqRef.current = null;
          void cancelSim("rankings").catch(() => {});
          return;
        }

        if (seq !== launchSeqRef.current) {
          maxRetiredJobIdRef.current = Math.max(
            maxRetiredJobIdRef.current,
            started.job_id,
          );
          eventBufferRef.current.clear();
          return;
        }
        pendingLaunchRef.current = false;
        activeJobIdRef.current = started.job_id;

        const buffered = eventBufferRef.current.get(started.job_id) ?? [];
        eventBufferRef.current.clear();

        let reachedTerminal = false;
        let sawBatch = false;
        for (const ev of buffered) {
          const outcome = applyRankingEvent(ev);
          if (outcome === "terminal") {
            reachedTerminal = true;
            break;
          }
          if (outcome === "batch") sawBatch = true;
        }

        if (!reachedTerminal && !sawBatch) {
          onSimProgressChangeRef.current?.({
            channel: "rankings",
            jobId: started.job_id,
            trialsCompleted: 0,
            trialsTotal: 0,
            fraction: 0,
            label: "Rankings",
          });
        }
      } catch (err) {
        inFlightLaunchRef.current = false;
        if (isMountedRef.current && queuedReqRef.current !== null) {
          const queued = queuedReqRef.current;
          queuedReqRef.current = null;
          void launchRankings(queued.req, { forceRefresh: queued.forceRefresh });
          return;
        }
        const cancelledOrUnmounted =
          !isMountedRef.current || cancelOrUnmountSeqRef.current !== cancelSnapshot;
        if (cancelledOrUnmounted || seq !== launchSeqRef.current) {
          queuedReqRef.current = null;
          return;
        }
        pendingLaunchRef.current = false;
        eventBufferRef.current.clear();
        if (showingPriorRowsRef.current) {
          showingPriorRowsRef.current = false;
          rowMapRef.current.clear();
          setRows([]);
          setCachedFromAtMs(null);
        }
        isScanningRef.current = false;
        releaseForegroundSlot();
        setIsScanning(false);
        onSimProgressChangeRef.current?.(null);
        setRankError(err instanceof Error ? err.message : String(err));
      }
    },
    [applyRankingEvent, releaseForegroundSlot, isTraining, catalog],
  );

  useEffect(() => {
    if (!listenersReady || !catalog) return;
    // A fresh save timestamp or an AFK-only edit can replace the profile
    // object while this exact continuous scan is still running.
    if (isScanningRef.current && activeCacheKeyRef.current === requestKey) return;
    void launchRankings(rankingRequest);
  }, [listenersReady, catalog, rankingRequest, requestKey, launchRankings]);

  // If background prewarming finishes the exact view we are currently scanning/viewing, adopt it immediately!
  useEffect(() => {
    if (!catalog) return;
    const expectedKey = requestKey;
    return subscribeSimCache((bucket, key) => {
      if (bucket !== "rankings" || key !== expectedKey) return;
      // A force refresh can preempt this same key. A late background cache
      // publication must not retire the independent foreground verification.
      if (!isScanningRef.current || attachedToBackgroundKeyRef.current !== expectedKey) return;
      const hit = getCachedRankings(expectedKey);
      if (!hit) return;
      const hadForegroundJob =
        activeJobIdRef.current !== null ||
        pendingLaunchRef.current ||
        inFlightLaunchRef.current;
      launchSeqRef.current += 1;
      cancelOrUnmountSeqRef.current += 1;
      queuedReqRef.current = null;
      pendingLaunchRef.current = false;
      eventBufferRef.current.clear();
      if (activeJobIdRef.current !== null) {
        maxRetiredJobIdRef.current = Math.max(
          maxRetiredJobIdRef.current,
          activeJobIdRef.current,
        );
      }
      activeJobIdRef.current = null;
      showingPriorRowsRef.current = false;
      attachedToBackgroundKeyRef.current = null;
      isScanningRef.current = false;
      if (hadForegroundJob) {
        void cancelSim("rankings").catch(() => {});
      }
      releaseForegroundSlot();
      const nextMap = new Map<string, SkillRankingRow>();
      if (Array.isArray(hit.value)) {
        for (const r of hit.value) {
          if (!r || typeof r !== "object" || isTier1ForbiddenRow(r)) continue;
          nextMap.set(rankingRowKey(r), r);
        }
      }
      rowMapRef.current = nextMap;
      setRowsKey(expectedKey);
      setRows(Array.from(nextMap.values()));
      setIsScanning(false);
      setWasCancelled(false);
      lastStreamRender.current = 0;
      setBatchesReceived(0);
      setRankError(null);
      setCachedFromAtMs(hit.savedAtMs);
      onSimProgressChangeRef.current?.(null);
    });
  }, [catalog, requestKey, releaseForegroundSlot]);

  // If we were attached to a background prewarm job and it cancelled/stopped without populating
  // our key (e.g. user clicked Cancel on prewarm), launch it cleanly in the foreground or settle.
  useEffect(() => {
    if (!catalog) return;
    let active = true;
    const expectedKey = requestKey;
    const unsubscribe = subscribeBackgroundSimKey((activeBgKey) => {
      if (
        attachedToBackgroundKeyRef.current === expectedKey &&
        activeBgKey !== expectedKey &&
        isScanningRef.current
      ) {
        attachedToBackgroundKeyRef.current = null;
        const seq = launchSeqRef.current;
        queueMicrotask(() => {
          if (
            !active ||
            !isMountedRef.current ||
            !isScanningRef.current ||
            seq !== launchSeqRef.current ||
            requestKeyRef.current !== expectedKey ||
            getCachedRankings(expectedKey) !== null
          ) {
            return;
          }
          void launchRankings(rankingRequest);
        });
      }
    });
    return () => {
      active = false;
      unsubscribe();
    };
  }, [catalog, requestKey, rankingRequest, launchRankings]);

  const stopLocalScanState = useCallback(() => {
    launchSeqRef.current += 1;
    cancelOrUnmountSeqRef.current += 1;
    queuedReqRef.current = null;
    pendingLaunchRef.current = false;
    attachedToBackgroundKeyRef.current = null;
    eventBufferRef.current.clear();
    if (activeJobIdRef.current !== null) {
      maxRetiredJobIdRef.current = Math.max(
        maxRetiredJobIdRef.current,
        activeJobIdRef.current,
      );
    }
    activeJobIdRef.current = null;
    const hadActiveScan = isScanningRef.current;
    isScanningRef.current = false;
    if (showingPriorRowsRef.current) {
      showingPriorRowsRef.current = false;
      rowMapRef.current.clear();
      setRows([]);
      setCachedFromAtMs(null);
    }
    releaseForegroundSlot();
    setIsScanning(false);
    if (hadActiveScan) {
      if (rowMapRef.current.size) setRows(Array.from(rowMapRef.current.values()));
      setWasCancelled(true);
    }
    onSimProgressChangeRef.current?.(null);
  }, [releaseForegroundSlot]);

  // Respond immediately when GlobalHeader's Cancel button is clicked
  useEffect(() => {
    if (cancelGeneration === prevCancelGenRef.current) return;
    prevCancelGenRef.current = cancelGeneration;
    stopLocalScanState();
  }, [cancelGeneration, stopLocalScanState]);

  const handleCancelScan = useCallback(() => {
    stopLocalScanState();
    onSimCancelledRef.current?.();
    void cancelSim("rankings").catch(() => {});
  }, [stopLocalScanState]);

  // Skill filter dropdown options: All Skills + Combat + Slayer + every non-combat skill in catalog
  const skillFilterOptions = useMemo(() => {
    const out: Array<{ id: string; label: string }> = [{ id: "", label: "All Skills" }];
    if (!catalog) return out;

    const hasCombat =
      catalog.skills.some((s) => s.is_combat && s.id !== "MelvorBase:Slayer") ||
      catalog.enemies.length > 0 ||
      catalog.dungeons.length > 0;
    const hasSlayer =
      catalog.skills.some((s) => s.id === "MelvorBase:Slayer") ||
      catalog.slayer_masters.length > 0;

    if (hasCombat) {
      out.push({ id: "MelvorBase:Combat", label: "Combat (Enemies & Dungeons)" });
    }
    if (hasSlayer) {
      out.push({ id: "MelvorBase:Slayer", label: "Slayer" });
    }

    const seen = new Set(out.map((o) => o.id));
    for (const s of catalog.skills) {
      if (s.is_combat || s.id === "MelvorBase:Combat" || s.id === "MelvorBase:Slayer") {
        continue;
      }
      if (isTier1DisabledEntity(s.id, s.display_name, s.category)) continue;
      if (seen.has(s.id)) continue;
      seen.add(s.id);
      out.push({ id: s.id, label: s.display_name });
    }

    return out;
  }, [catalog]);

  const skillNameMap = useMemo(() => {
    const map = new Map<string, string>();
    map.set("MelvorBase:Combat", "Combat");
    map.set("MelvorBase:Slayer", "Slayer");
    for (const s of catalog?.skills ?? []) {
      map.set(s.id, s.display_name);
    }
    return map;
  }, [catalog?.skills]);

  const areaNameMap = useMemo(
    () => new Map((catalog?.combat_areas ?? []).map((a) => [a.id, a.display_name])),
    [catalog?.combat_areas],
  );

  const combatSkillIds = useMemo(
    () => new Set((catalog?.skills ?? []).filter((s) => s.is_combat).map((s) => s.id)),
    [catalog?.skills],
  );

  const excludedMobSet = useMemo(() => new Set(excludedMobIds), [excludedMobIds]);

  const combatAreaOptions = useMemo(() => {
    const seen = new Map<string, string>();
    for (const row of rows) {
      if ("Combat" in row.target && "EnemyInArea" in row.target.Combat) {
        const aid = row.target.Combat.EnemyInArea.area_id;
        if (!seen.has(aid)) {
          seen.set(aid, areaNameMap.get(aid) ?? shortEntityId(aid));
        }
      }
    }
    return Array.from(seen.entries())
      .map(([id, label]) => ({ id, label }))
      .sort((a, b) => TEXT_COLLATOR.compare(a.label, b.label));
  }, [rows, areaNameMap]);

  const effectiveCombatAreaFilter = useMemo(() => {
    if (!combatAreaFilter) return "";
    if (combatSubtypeFilter === "Dungeons" || combatSubtypeFilter === "Slayer") {
      return "";
    }
    return combatAreaOptions.some((a) => a.id === combatAreaFilter)
      ? combatAreaFilter
      : "";
  }, [combatAreaFilter, combatSubtypeFilter, combatAreaOptions]);

  const isCombatSkillFilter =
    normalizedSkillId === "MelvorBase:Combat" ||
    normalizedSkillId === "MelvorBase:Slayer" ||
    (normalizedSkillId !== null && combatSkillIds.has(normalizedSkillId));

  const effectiveCategoryFilter: MoneyGuideCategory =
    isTraining ||
    (normalizedSkillId !== null &&
      categoryFilter !== "All" &&
      !(categoryFilter === "Combat" && isCombatSkillFilter))
      ? "All"
      : categoryFilter;

  const showCombatFilterBar =
    effectiveCategoryFilter === "Combat" ||
    isCombatSkillFilter ||
    excludedMobIds.length > 0 ||
    safeCombatOnly ||
    combatSubtypeFilter !== "All" ||
    effectiveCombatAreaFilter !== "";

  const excludedMobLabels = useMemo(() => {
    const map = new Map<string, string>();
    for (const r of rows) {
      if (excludedMobSet.has(r.target_id)) {
        map.set(r.target_id, r.display_name);
      }
    }
    for (const e of catalog?.enemies ?? []) {
      if (excludedMobSet.has(e.id) && !map.has(e.id)) map.set(e.id, e.display_name);
    }
    for (const d of catalog?.dungeons ?? []) {
      if (excludedMobSet.has(d.id) && !map.has(d.id)) map.set(d.id, d.display_name);
    }
    return excludedMobIds.map((id) => ({ id, label: map.get(id) ?? shortEntityId(id) }));
  }, [excludedMobIds, excludedMobSet, rows, catalog?.enemies, catalog?.dungeons]);

  const visibleRows = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const filtered = rows.filter((row) => {
      if (isTier1ForbiddenRow(row)) return false;
      if (!previewLocked && row.requirement_status !== "Unlocked") return false;
      if (isSingleSkillXpSort && normalizedSkillId) {
        if (normalizedSkillId === "MelvorBase:Combat") {
          if (
            row.skill_id !== "MelvorBase:Combat" &&
            row.skill_id !== "MelvorBase:Slayer" &&
            !combatSkillIds.has(row.skill_id)
          ) {
            return false;
          }
        } else if (row.skill_id !== normalizedSkillId) {
          return false;
        }
      }
      if (!matchesMoneyGuideCategory(row, effectiveCategoryFilter, combatSkillIds)) return false;
      const isEndless = row.is_endless !== false;
      if (sustainabilityFilter === "Endless" && !isEndless) return false;
      if (sustainabilityFilter === "Finite" && isEndless) return false;

      const rowIsCombat = isCombatRow(row);
      if (rowIsCombat) {
        if (excludedMobSet.has(row.target_id)) return false;
        if (
          safeCombatOnly &&
          (row.lethal_oneshot_warning ||
            !Number.isFinite(row.death_probability) ||
            row.death_probability > 0.0001)
        ) {
          return false;
        }
        if (combatSubtypeFilter !== "All" && "Combat" in row.target) {
          const isDungeon = "Dungeon" in row.target.Combat;
          const isSlayer = "SlayerMaster" in row.target.Combat;
          if (combatSubtypeFilter === "Dungeons" && !isDungeon) return false;
          if (combatSubtypeFilter === "Slayer" && !isSlayer) return false;
          if (combatSubtypeFilter === "Enemies" && (isDungeon || isSlayer)) return false;
        }
        if (effectiveCombatAreaFilter) {
          const aid =
            "Combat" in row.target && "EnemyInArea" in row.target.Combat
              ? row.target.Combat.EnemyInArea.area_id
              : "";
          if (aid !== effectiveCombatAreaFilter) return false;
        }
      }

      if (
        minThievingSuccess > 0 &&
        row.skill_id === "MelvorBase:Thieving" &&
        row.thieving_advisory &&
        row.thieving_advisory.success_chance + 1e-6 < minThievingSuccess
      ) {
        return false;
      }

      if (!q) return true;
      const skillLabel = (skillNameMap.get(row.skill_id) ?? shortEntityId(row.skill_id)).toLowerCase();
      const areaId =
        "Combat" in row.target && "EnemyInArea" in row.target.Combat
          ? row.target.Combat.EnemyInArea.area_id
          : null;
      const areaLabel = areaId
        ? (areaNameMap.get(areaId) ?? shortEntityId(areaId)).toLowerCase()
        : "";
      const dropMatch = (row.drops ?? []).some(
        (d) =>
          d.display_name.toLowerCase().includes(q) || d.item_id.toLowerCase().includes(q),
      );
      const stepMatch = (row.chain_steps ?? []).some((s) =>
        s.display_name.toLowerCase().includes(q),
      );
      return (
        row.display_name.toLowerCase().includes(q) ||
        row.target_id.toLowerCase().includes(q) ||
        row.blocked_reason?.toLowerCase().includes(q) ||
        row.stock_warning?.toLowerCase().includes(q) ||
        skillLabel.includes(q) ||
        (areaLabel !== "" && areaLabel.includes(q)) ||
        dropMatch ||
        stepMatch
      );
    });

    // TrainingMethods applies its own XP/level/time ordering.
    if (isTraining) return filtered;
    return filtered.sort((a, b) =>
      compareRankingRows(a, b, sortColumn, sortDirection, effectiveScheduleAware),
    );
  }, [
    rows,
    isTraining,
    searchQuery,
    effectiveCategoryFilter,
    sustainabilityFilter,
    excludedMobSet,
    safeCombatOnly,
    combatSubtypeFilter,
    effectiveCombatAreaFilter,
    combatSkillIds,
    minThievingSuccess,
    previewLocked,
    isSingleSkillXpSort,
    normalizedSkillId,
    skillNameMap,
    areaNameMap,
    sortColumn,
    sortDirection,
    effectiveScheduleAware,
  ]);

  const topGpRow = useMemo(() => {
    let best: SkillRankingRow | null = null;
    for (const r of visibleRows) {
      if (r.blocked_reason || r.requirement_status !== "Unlocked") continue;
      if (!best || r.true_net_gp_per_hr > best.true_net_gp_per_hr) {
        best = r;
      }
    }
    return best;
  }, [visibleRows]);

  const gpIconUrl = getGameUiIcon(catalog, "gp");
  const bankIconUrl = getGameUiIcon(catalog, "bank");

  const targetIdCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const r of visibleRows) {
      counts.set(r.target_id, (counts.get(r.target_id) ?? 0) + 1);
    }
    return counts;
  }, [visibleRows]);

  const handleSelectSortMetric = (col: RankingSortColumn) => {
    const defaultDir: SortDirection = col === "Method" ? "ascending" : "descending";
    setSortColumn(col);
    setSortDirection(defaultDir);
    if (isBackendObjectiveColumn(col)) {
      setBackendObjective(col);
      if (col === "BestAfkSchedule") {
        setScheduleAware(true);
      }
    }
    const label =
      SORT_SELECTOR_OPTIONS.find((o) => o.value === col)?.label ?? "Method";
    setSortAnnouncement(`Sorted by ${label}, ${defaultDir}, ${visibleRows.length} rows`);
  };

  const handleToggleColumnSort = (col: RankingSortColumn, label: string) => {
    const nextDir: SortDirection =
      sortColumn === col
        ? sortDirection === "descending"
          ? "ascending"
          : "descending"
        : col === "Method"
          ? "ascending"
          : "descending";
    setSortColumn(col);
    setSortDirection(nextDir);
    if (isBackendObjectiveColumn(col)) {
      setBackendObjective(col);
      if (col === "BestAfkSchedule") {
        setScheduleAware(true);
      }
    }
    setSortAnnouncement(`Sorted by ${label}, ${nextDir}, ${visibleRows.length} rows`);
  };

  // Older rows report crafts, not output quantities. Avoid guessing a batch for multi-output recipes.
  const legacySettings: RankingCalculatorSettings = {
    mode: "SteadyState", objective: backendObjective, denominator: "WallClockMax",
    progression_mode: "Dynamic", steady_state_hours: 24, preview_locked: previewLocked,
    fund_gp: false,
    ...(!useBankStock ? { no_bank_consumables: true } : {}),
    afk_schedule: effectiveScheduleAware
      ? profile.afk_schedule === "Continuous"
        ? { SingleWindow: { hours: 24, offline_cap_hours: profile.offline_cap_hours } }
        : profile.afk_schedule
      : "Continuous",
  };

  // Keep the displayed snapshot's identity across cancellation and errors.
  const priorRowsVisible = rows.length > 0 && rowsKey !== requestKey;

  const [visibleLimit, setVisibleLimit] = useState(RANKINGS_PAGE_SIZE);
  const prevProfileIdRef = useRef(profile.id);
  useEffect(() => {
    if (prevProfileIdRef.current === profile.id) return;
    prevProfileIdRef.current = profile.id;
    setExpandedRowKeys(new Set());
    setVisibleLimit(RANKINGS_PAGE_SIZE);
    setShowRoiDrawer(false);
  }, [profile.id]);
  useEffect(() => {
    setVisibleLimit(RANKINGS_PAGE_SIZE);
  }, [
    rowsKey,
    searchQuery,
    effectiveCategoryFilter,
    sustainabilityFilter,
    safeCombatOnly,
    combatSubtypeFilter,
    combatAreaFilter,
    minThievingSuccess,
    sortColumn,
    sortDirection,
    normalizedSkillId,
    previewLocked,
  ]);
  const displayedRows = useMemo(
    () => (visibleRows.length > visibleLimit ? visibleRows.slice(0, visibleLimit) : visibleRows),
    [visibleRows, visibleLimit],
  );

  const roiRow = topGpRow ?? visibleRows[0];
  const roiProfile = useMemo(
    () => rankingRoiProfile(profile, roiRow, effectiveScheduleAware),
    [profile, effectiveScheduleAware, roiRow],
  );

  const handlePickRow = (row: QuotedMethod) => {
    if (priorRowsVisible) return;
    onSelectTarget(row.target, rankingSelectionFor(row, legacySettings));
  };

  if (!catalog) {
    return (
      <section className="mx-auto max-w-2xl rounded-xl border border-slate-800 bg-slate-900/70 p-8 text-center">
        <Trophy className="mx-auto mb-3 h-8 w-8 text-amber-400" aria-hidden="true" />
        <h1 className="text-base font-bold text-slate-100">Skill Ranking Browser</h1>
        <p className="mt-2 text-xs text-slate-400">
          Sync your Melvor Idle 2 Steam installation in the top bar to rank every live skilling,
          passive, combat, and Slayer method against your profile.
        </p>
      </section>
    );
  }

  if (training) {
    return <TrainingMethods {...training} profile={profile} catalog={catalog} rows={visibleRows}
      pending={!listenersReady || isScanning} cancelled={wasCancelled} error={rankError}
      onRefresh={() => void launchRankings(rankingRequest, { forceRefresh: true })}
      onCancel={handleCancelScan}
      onChangeBank={(bank) => {
        setRows([]);
        setUseBankStock(bank);
        training.onChangeBank(bank);
      }}
      search={searchQuery} onSearch={setSearchQuery} />;
  }

  return (
    <div className="space-y-3">
      {/* OSRS Wiki-Inspired Money Making Guide Hero */}
      <section className="mi2-card flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)]">
            <GameIcon
              iconUrl={gpIconUrl}
              label="Money Making Guide"
              size={22}
              decorative
              className="mi2-sprite"
            />
          </div>
          <div>
            <h2 className="text-[14.5px] font-semibold tracking-tight text-[var(--mi2-text)]">
              Money guide
            </h2>
            <p className="text-[11.5px] text-[var(--mi2-text-muted)]">
              Compare hourly gains after ingredients and consumables. Select a method to plan it.
            </p>
          </div>
        </div>

        {topGpRow && !priorRowsVisible && (
          <div className="flex items-center gap-2.5 rounded-xl border border-[var(--mi2-gold-border)] bg-[var(--mi2-bg)]/85 px-3 py-2 text-left">
            <GameIcon
              iconUrl={topGpRow.icon || resolveIconForEntity(catalog, topGpRow.target_id, topGpRow.skill_id)}
              label="Best unlocked rate"
              size={24}
              decorative
              className="mi2-sprite"
            />
            <div>
              <div className="text-[10px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
                Best Unlocked Rate
              </div>
              <div className="mi2-mono text-xs font-semibold text-[var(--mi2-gold)]">
                {formatCompact(topGpRow.true_net_gp_per_hr)} GP/hr
              </div>
            </div>
            <button
              type="button"
              disabled={priorRowsVisible}
              onClick={() => handlePickRow(topGpRow)}
              aria-label="Inspect top ranked method"
              className="ml-1 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2 py-1 text-[11px] font-semibold text-[#f5d388] hover:brightness-110"
            >
              Open method
            </button>
          </div>
        )}
      </section>

      {/* Filter & Objective Toolbar */}
      <section
        aria-label="Skill ranking filters and sort controls"
        className="mi2-card p-3.5"
      >
        {/* One-Click Unified Guide Presets (Money Guide vs Combat Leveling vs Combat GP vs Skill XP) */}
        <div
          role="group"
          aria-label="Quick ranking presets"
          className="mb-2.5 flex flex-wrap items-center gap-1.5 border-b border-[var(--mi2-border)] pb-2.5"
        >

          <button
            type="button"
            onClick={() => {
              setSelectedSkillFilter("");
              setCategoryFilter("All");
              setBackendObjective("TrueNetGpPerHr");
              setSortColumn("TrueNetGpPerHr");
              setSortDirection("descending");
            }}
            className={`rounded-lg border px-2.5 py-1 text-[11px] font-semibold transition ${
              selectedSkillFilter === "" && categoryFilter === "All" && sortColumn === "TrueNetGpPerHr"
                ? "border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                : "border-slate-800 bg-slate-950/70 text-slate-300 hover:border-slate-600"
            }`}
          >
            Money Guide (GP/hr)
          </button>
          <button
            type="button"
            onClick={() => {
              setSelectedSkillFilter("MelvorBase:Combat");
              setCategoryFilter("Combat");
              setBackendObjective("EffectiveTargetXpPerHr");
              setSortColumn("EffectiveTargetXpPerHr");
              setSortDirection("descending");
            }}
            className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-[11px] font-semibold transition ${
              normalizedSkillId === "MelvorBase:Combat" &&
              (sortColumn === "EffectiveTargetXpPerHr" || sortColumn === "TotalXpPerHr")
                ? "border-sky-500/50 bg-sky-500/20 text-sky-200"
                : "border-slate-800 bg-slate-950/70 text-slate-300 hover:border-sky-500/40"
            }`}
          >
            <Swords className="h-3 w-3" aria-hidden="true" />
            Combat Leveling (XP/hr)
          </button>
          <button
            type="button"
            onClick={() => {
              setSelectedSkillFilter("MelvorBase:Combat");
              setCategoryFilter("Combat");
              setBackendObjective("TrueNetGpPerHr");
              setSortColumn("TrueNetGpPerHr");
              setSortDirection("descending");
            }}
            className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-[11px] font-semibold transition ${
              normalizedSkillId === "MelvorBase:Combat" &&
              sortColumn === "TrueNetGpPerHr"
                ? "border-emerald-500/50 bg-emerald-500/20 text-emerald-200"
                : "border-slate-800 bg-slate-950/70 text-slate-300 hover:border-emerald-500/40"
            }`}
          >
            <Swords className="h-3 w-3" aria-hidden="true" />
            Combat Money (GP/hr)
          </button>
          <button
            type="button"
            onClick={() => {
              setSelectedSkillFilter("");
              setCategoryFilter("All");
              setBackendObjective("EffectiveTargetXpPerHr");
              setSortColumn("EffectiveTargetXpPerHr");
              setSortDirection("descending");
            }}
            className={`rounded-lg border px-2.5 py-1 text-[11px] font-semibold transition ${
              selectedSkillFilter === "" && sortColumn === "EffectiveTargetXpPerHr"
                ? "border-sky-500/50 bg-sky-500/20 text-sky-200"
                : "border-slate-800 bg-slate-950/70 text-slate-300 hover:border-slate-600"
            }`}
          >
            All Skills XP/hr
          </button>
        </div>

        {/* OSRS Wiki Category Pills + Use Bank / Sustainability Controls */}
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--mi2-border)] pb-2.5">
          <div
            role="group"
            aria-label="Money guide categories"
            className="flex flex-wrap items-center gap-1.5"
          >
            {MONEY_GUIDE_CATEGORIES.map((cat) => (
              <button
                key={cat}
                type="button"
                aria-pressed={effectiveCategoryFilter === cat}
                onClick={() => {
                  setCategoryFilter(cat);
                  if (cat !== "All" && selectedSkillFilter !== "" && !(cat === "Combat" && isCombatSkillFilter)) {
                    setSelectedSkillFilter("");
                  }
                  if (cat !== "All" && cat !== "Combat") {
                    setCombatAreaFilter("");
                  }
                }}
                className={`rounded-lg px-2.5 py-1 text-[11.5px] font-semibold transition ${
                  effectiveCategoryFilter === cat
                    ? "border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                    : "border border-transparent bg-[var(--mi2-bg)]/70 text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                {cat}
              </button>
            ))}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {/* Best Owned (Default) vs Equipped Only */}
            <div
              role="group"
              aria-label="Gear optimization mode"
              className="inline-flex overflow-hidden rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] p-0.5"
            >
              <button
                type="button"
                aria-pressed={optimizeOwnedGear}
                onClick={() => setOptimizeOwnedGear(true)}
                className={`rounded-md px-2.5 py-1 text-[11px] font-semibold transition ${
                  optimizeOwnedGear
                    ? "bg-sky-500/20 text-sky-200"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                Best Owned
              </button>
              <button
                type="button"
                aria-pressed={!optimizeOwnedGear}
                onClick={() => setOptimizeOwnedGear(false)}
                className={`rounded-md px-2.5 py-1 text-[11px] font-semibold transition ${
                  !optimizeOwnedGear
                    ? "bg-[var(--mi2-surface-hover)] text-[var(--mi2-text)]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                Equipped Only
              </button>
            </div>

            {/* Use Bank (Default) vs No Bank (Farm All) */}
            <div
              role="group"
              aria-label="Bank stock sourcing mode"
              className="inline-flex overflow-hidden rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] p-0.5"
            >
              <button
                type="button"
                aria-pressed={useBankStock}
                onClick={() => setUseBankStock(true)}
                className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-[11px] font-semibold transition ${
                  useBankStock
                    ? "bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                {bankIconUrl && (
                  <GameIcon iconUrl={bankIconUrl} label="Bank" size={12} decorative className="mi2-sprite" />
                )}
                <span>Use Bank</span>
              </button>
              <button
                type="button"
                aria-pressed={!useBankStock}
                onClick={() => setUseBankStock(false)}
                className={`rounded-md px-2.5 py-1 text-[11px] font-semibold transition ${
                  !useBankStock
                    ? "bg-[var(--mi2-emerald-soft)] text-[var(--mi2-emerald)]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                No Bank
              </button>
            </div>

            {/* Endless vs Bank-Limited Filter */}
            <div
              role="group"
              aria-label="Sustainability filter"
              className="inline-flex overflow-hidden rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] p-0.5"
            >
              {SUSTAINABILITY_FILTERS.map((sf) => (
                <button
                  key={sf.id}
                  type="button"
                  aria-pressed={sustainabilityFilter === sf.id}
                  onClick={() => setSustainabilityFilter(sf.id)}
                  className={`rounded-md px-2 py-1 text-[11px] font-medium transition ${
                    sustainabilityFilter === sf.id
                      ? sf.id === "Endless"
                        ? "bg-[var(--mi2-emerald-soft)] text-[var(--mi2-emerald)]"
                        : sf.id === "Finite"
                          ? "bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                          : "bg-[var(--mi2-surface-hover)] text-[var(--mi2-text)]"
                      : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                  }`}
                >
                  {sf.label}
                </button>
              ))}
            </div>

            {selectedSkillFilter !== "" && (
              <button
                type="button"
                disabled={isSingleSkillXpSort}
                aria-pressed={effectiveIncludeCraftUps}
                onClick={() => setIncludeCraftUps((v) => !v)}
                title={
                  isSingleSkillXpSort
                    ? "Craft-Up Chains include other processing skills (e.g. Crafting/Smithing) and are automatically excluded when ranking single-skill XP/hr"
                    : "Include downstream recipes you can craft from this skill's raw drops (accounting for all sub-material gathering and crafting times)"
                }
                className={`rounded-lg border px-2.5 py-1 text-[11px] font-semibold transition ${
                  isSingleSkillXpSort
                    ? "cursor-not-allowed border-slate-800 bg-slate-950/60 text-slate-500 opacity-75"
                    : effectiveIncludeCraftUps
                      ? "border-emerald-500/45 bg-emerald-500/15 text-emerald-200"
                      : "border-slate-700 bg-slate-950 text-slate-400 hover:text-slate-200"
                }`}
              >
                {isSingleSkillXpSort
                  ? "Same-Skill XP Only"
                  : effectiveIncludeCraftUps
                    ? "+ Craft-Up Chains"
                    : "Raw Only"}
              </button>
            )}

            <button
              type="button"
              aria-expanded={showRoiDrawer}
              onClick={() => setShowRoiDrawer((v) => !v)}
              className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-[11px] font-semibold transition ${
                showRoiDrawer
                  ? "border-amber-500/50 bg-amber-500/20 text-amber-200"
                  : "border-amber-500/35 bg-amber-500/10 text-amber-300 hover:bg-amber-500/15"
              }`}
            >
              <Sparkles className="h-3 w-3" aria-hidden="true" />
              {showRoiDrawer ? "Hide Upgrades ROI" : "Upgrades ROI"}
            </button>
          </div>
        </div>

        {showRoiDrawer && (
          <div
            data-testid="rankings-roi-drawer"
            className="rounded-xl border border-amber-500/30 bg-slate-950/75"
          >
            <UpgradeRoiWidget
              catalog={catalog}
              profile={roiProfile}
              target={priorRowsVisible ? null : (roiRow?.target ?? null)}
              objective={backendObjective}
              useBankStock={useBankStock}
              compact
            />
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2.5">
          {/* Skill Filter */}
          <div className="flex items-center gap-1.5">
            <label htmlFor={skillSelectId} className="text-[11px] font-medium text-slate-400">
              Skill
            </label>
            <select
              id={skillSelectId}
              aria-label="Filter by skill"
              value={normalizedSkillId ?? ""}
              onChange={(e) => {
                const nextSkill = e.target.value;
                setSelectedSkillFilter(nextSkill);
                if (nextSkill !== "") {
                  setCategoryFilter("All");
                }
                if (nextSkill !== "" && nextSkill !== "MelvorBase:Combat") {
                  setCombatAreaFilter("");
                }
              }}
              className="rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs font-medium text-slate-100"
            >
              {skillFilterOptions.map((opt) => (
                <option key={opt.id || "__all__"} value={opt.id}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>

          {(normalizedSkillId === "MelvorBase:Thieving" ||
            rows.some((r) => r.skill_id === "MelvorBase:Thieving")) && (
            <ThievingMinSuccessFilterBar
              value={minThievingSuccess}
              onChange={setMinThievingSuccess}
              compact
            />
          )}

          {/* Text Search */}
          <div className="flex min-w-[210px] flex-1 items-center gap-1.5 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 focus-within:border-amber-500/70">
            <Search className="h-3.5 w-3.5 shrink-0 text-slate-400" aria-hidden="true" />
            <label htmlFor={searchInputId} className="visually-hidden">
              Search ranked methods
            </label>
            <input
              id={searchInputId}
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Search recipes, enemies, dungeons, skills…"
              className="min-w-0 flex-1 bg-transparent text-xs text-slate-100 placeholder:text-slate-500 focus:outline-none"
            />
            {searchQuery && (
              <button
                type="button"
                aria-label="Clear ranking search"
                onClick={() => setSearchQuery("")}
                className="rounded p-0.5 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
          </div>

          {/* Objective / Sort Selector */}
          <div className="flex items-center gap-1.5">
            <label htmlFor={sortSelectId} className="text-[11px] font-medium text-slate-400">
              Sort
            </label>
            <select
              id={sortSelectId}
              aria-label="Sort objective"
              value={sortColumn}
              onChange={(e) => handleSelectSortMetric(e.target.value as RankingSortColumn)}
              className="rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs font-medium text-slate-100"
            >
              {SORT_SELECTOR_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>

          {/* Best for My AFK Schedule Toggle */}
          <button
            type="button"
            aria-pressed={effectiveScheduleAware}
            onClick={() => {
              if (effectiveScheduleAware) {
                setScheduleAware(false);
                if (backendObjective === "BestAfkSchedule") {
                  setBackendObjective("TrueNetGpPerHr");
                }
                if (sortColumn === "BestAfkSchedule") {
                  setSortColumn("TrueNetGpPerHr");
                  setSortDirection("descending");
                }
              } else {
                setScheduleAware(true);
              }
            }}
            className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 text-xs font-semibold transition ${
              effectiveScheduleAware
                ? "border-amber-500/70 bg-amber-500/15 text-amber-200"
                : "border-slate-700 bg-slate-950 text-slate-300 hover:bg-slate-800"
            }`}
          >
            <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
            <span>Best for My AFK Schedule</span>
          </button>

          {selectedSkillFilter && catalog?.skills.some(s=>s.id===selectedSkillFilter) &&
            <PlannerLink goal={calculatorGoal(profile, null, selectedSkillFilter, "SteadyState")} />}
          {/* Active Schedule Chip */}
          <button
            type="button"
            onClick={onOpenAfkSchedule}
            className="inline-flex items-center gap-1.5 rounded-md border border-slate-800 bg-slate-950/80 px-2.5 py-1.5 text-[11px] font-medium text-slate-300 tabular-nums transition hover:border-amber-500/50 hover:text-amber-200"
            title="Edit your active AFK check-in schedule"
          >
            <Clock className="h-3.5 w-3.5 text-amber-400" aria-hidden="true" />
            <span>
              {formatAfkScheduleSummary(profile.afk_schedule, profile.offline_cap_hours)}
            </span>
          </button>

          {/* Re-rank / Cancel Action */}
          {isScanning ? (
            <button
              type="button"
              onClick={handleCancelScan}
              className="inline-flex items-center gap-1.5 rounded-md border border-rose-500/45 bg-rose-500/15 px-3 py-1.5 text-xs font-semibold text-rose-200 transition hover:bg-rose-500/25"
            >
              <XCircle className="h-3.5 w-3.5" aria-hidden="true" />
              Cancel Scan
            </button>
          ) : (
            <button
              type="button"
              disabled={!listenersReady}
              onClick={() => {
                if (!listenersReady) return;
                void launchRankings(rankingRequest, { forceRefresh: true });
              }}
              title="Recalculate rankings fresh (bypasses cache)"
              className="mi2-btn-gold inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold disabled:cursor-not-allowed disabled:opacity-50"
            >
              <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
              Re-Rank
            </button>
          )}
        </div>

        {/* Combat Mob & Safety Filters */}
        {showCombatFilterBar && (
          <div
            data-testid="combat-mob-filter-bar"
            className="mt-2.5 flex flex-wrap items-center gap-2 rounded-lg border border-slate-800 bg-slate-950/70 px-3 py-2 text-[11px]"
          >
            <span className="font-semibold text-slate-300">Combat Filters:</span>
            <button
              type="button"
              aria-pressed={safeCombatOnly}
              onClick={() => setSafeCombatOnly((v) => !v)}
              className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 font-semibold transition ${
                safeCombatOnly
                  ? "border-emerald-500/50 bg-emerald-500/20 text-emerald-200"
                  : "border-slate-700 bg-slate-900 text-slate-300 hover:border-emerald-500/40"
              }`}
            >
              <ShieldCheck className="h-3 w-3" aria-hidden="true" />
              Safe Only (0% Death)
            </button>

            <div
              role="group"
              aria-label="Combat target type filter"
              className="inline-flex overflow-hidden rounded-md border border-slate-800 bg-slate-900 p-0.5"
            >
              {(["All", "Enemies", "Dungeons", "Slayer"] as CombatSubtypeFilter[]).map((st) => (
                <button
                  key={st}
                  type="button"
                  aria-pressed={combatSubtypeFilter === st}
                  onClick={() => {
                    setCombatSubtypeFilter(st);
                    if (st === "Dungeons" || st === "Slayer") {
                      setCombatAreaFilter("");
                    }
                  }}
                  className={`rounded px-2 py-0.5 font-medium transition ${
                    combatSubtypeFilter === st
                      ? "bg-amber-500/20 text-amber-200"
                      : "text-slate-400 hover:text-slate-200"
                  }`}
                >
                  {st}
                </button>
              ))}
            </div>

            {combatAreaOptions.length > 0 &&
              combatSubtypeFilter !== "Dungeons" &&
              combatSubtypeFilter !== "Slayer" && (
              <select
                aria-label="Filter by combat area"
                value={effectiveCombatAreaFilter}
                onChange={(e) => setCombatAreaFilter(e.target.value)}
                className="rounded-md border border-slate-700 bg-slate-900 px-2 py-0.5 text-[11px] text-slate-200"
              >
                <option value="">All Combat Areas</option>
                {combatAreaOptions.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.label}
                  </option>
                ))}
              </select>
            )}

            {excludedMobLabels.length > 0 && (
              <div className="flex flex-wrap items-center gap-1 border-l border-slate-800 pl-2">
                <span className="text-[10.5px] text-slate-400">
                  Hidden ({excludedMobLabels.length}):
                </span>
                {excludedMobLabels.slice(0, 6).map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() => toggleExcludeMob(m.id)}
                    title={`Restore ${m.label} to rankings`}
                    className="inline-flex items-center gap-1 rounded border border-rose-500/35 bg-rose-500/10 px-1.5 py-0.5 text-[10px] text-rose-200 hover:bg-rose-500/20"
                  >
                    <span>{m.label}</span>
                    <X className="h-2.5 w-2.5" aria-hidden="true" />
                  </button>
                ))}
                <button
                  type="button"
                  onClick={clearExcludedMobs}
                  className="rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-[10px] font-semibold text-slate-300 hover:text-white"
                >
                  Restore All
                </button>
              </div>
            )}
          </div>
        )}

        {/* Status Summary Strip */}
        <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 border-t border-slate-800/80 pt-2 text-[11px] text-slate-400 tabular-nums">
          <div className="flex flex-wrap items-center gap-2">
            <span>
              Showing <strong className="text-slate-100">{formatNumber(visibleRows.length)}</strong>{" "}
              of <strong className="text-slate-200">{formatNumber(rows.length)}</strong> ranked
              method(s)
            </span>
            {isScanning && (
              <span
                role="status"
                className="inline-flex items-center gap-1.5 rounded border border-sky-500/35 bg-sky-500/10 px-2 py-0.5 text-sky-200"
              >
                <RefreshCw className="h-3 w-3 animate-spin" aria-hidden="true" />
                {cachedFromAtMs !== null
                  ? "Updating cached methods…"
                  : `Scanning methods${batchesReceived > 0 ? ` (${batchesReceived} batch(es) streamed)` : "…"}`}
              </span>
            )}
            {priorRowsVisible && (
              <span role="status" className="text-amber-300">
                Previous profile or bank results · View details only until rankings refresh.
              </span>
            )}
            {wasCancelled && !isScanning && rows.length > 0 && !priorRowsVisible && (
              <span
                role="status"
                className="rounded border border-amber-500/40 bg-amber-500/10 px-2 py-0.5 text-amber-200"
              >
                Scan cancelled (partial results)
              </span>
            )}
            {cachedFromAtMs !== null && !priorRowsVisible && !isScanning && !wasCancelled && (
              <span
                data-testid="rankings-cache-badge"
                className="inline-flex items-center gap-1 rounded border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 text-emerald-200"
                title="Loaded from local cache — click Re-Rank to run a fresh simulation"
              >
                Cached · {formatCacheAge(cachedFromAtMs)}
              </span>
            )}
            {effectiveScheduleAware && (
              <span className="rounded border border-amber-500/35 bg-amber-500/10 px-2 py-0.5 text-amber-200">
                AFK Schedule-Aware Active
              </span>
            )}
          </div>
          <button className="forge-link" aria-pressed={expandedMetrics}
            onClick={() => {
              if (expandedMetrics && ["StepOnlyXpPerHr","SafeCombatKph","BestAfkSchedule"].includes(sortColumn)) {
                handleSelectSortMetric("TrueNetGpPerHr");
              }
              setExtraMetrics(!expandedMetrics);
            }}>
            {expandedMetrics ? "Show core rates" : "Show step, combat and AFK rates"}
          </button>
        </div>
      </section>

      {/* Error Banner */}
      {rankError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 rounded-xl border border-rose-500/45 bg-rose-500/10 px-3.5 py-2 text-xs text-rose-200"
        >
          <span className="inline-flex items-center gap-1.5">
            <AlertTriangle className="h-4 w-4 shrink-0 text-rose-400" aria-hidden="true" />
            {rankError}
          </span>
          <button
            type="button"
            aria-label="Dismiss ranking error"
            onClick={() => setRankError(null)}
            className="rounded p-0.5 hover:bg-rose-500/20"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Single visually-hidden live sort announcement (Modern Web Guidance) */}
      <div role="status" className="visually-hidden">
        {sortAnnouncement}
      </div>

      {/* Responsive Sortable Rankings Table (Modern Web Guidance) */}
      <div
        tabIndex={0}
        role="region"
        aria-labelledby={captionId}
        onScroll={(e) => {
          if (visibleLimit >= visibleRows.length) return;
          const el = e.currentTarget;
          if (el.scrollTop + el.clientHeight >= el.scrollHeight - 400) {
            setVisibleLimit((prev) => Math.min(visibleRows.length, prev + RANKINGS_PAGE_SIZE));
          }
        }}
        className="mi2-table-wrapper mi2-card guide-table" data-expanded={expandedMetrics}
      >
        <table className="w-full min-w-[1060px] border-separate border-spacing-0 text-left text-xs">
          <caption id={captionId} className="visually-hidden">
            Skill ranking browser comparing true net GP/hr, effective target XP/hr, total multi-skill
            XP/hr, step-only XP/hr, safe combat kills/hr, and AFK schedule daily yields
          </caption>
          <thead className="sticky top-0 z-10 bg-[var(--mi2-rail)] text-[10.5px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
            <tr>
              <th
                scope="col"
                aria-sort={sortColumn === "Method" ? sortDirection : undefined}
                className="border-b border-slate-800 p-0"
              >
                <button
                  type="button"
                  aria-description="Sortable"
                  onClick={() => handleToggleColumnSort("Method", "Method")}
                  className="flex min-h-9 w-full items-center gap-1.5 px-3 py-2 text-left text-[11px] font-semibold tracking-wide text-slate-300 uppercase hover:bg-slate-900 hover:text-slate-100"
                >
                  <span>Method / Skill</span>
                  <SortDirectionIcon active={sortColumn === "Method"} direction={sortDirection} />
                </button>
              </th>

              <th
                scope="col"
                aria-sort={sortColumn === "TrueNetGpPerHr" ? sortDirection : undefined}
                className="border-b border-slate-800 p-0"
              >
                <button
                  type="button"
                  aria-description="Sortable"
                  onClick={() => handleToggleColumnSort("TrueNetGpPerHr", "True Net GP/hr")}
                  className="flex min-h-9 w-full items-center justify-end gap-1.5 px-3 py-2 text-right text-[11px] font-semibold tracking-wide text-slate-300 uppercase hover:bg-slate-900 hover:text-slate-100"
                >
                  <span>True Net GP/hr</span>
                  <SortDirectionIcon
                    active={sortColumn === "TrueNetGpPerHr"}
                    direction={sortDirection}
                  />
                </button>
              </th>

              <th
                scope="col"
                aria-sort={sortColumn === "EffectiveTargetXpPerHr" ? sortDirection : undefined}
                className="border-b border-slate-800 p-0"
              >
                <button
                  type="button"
                  aria-description="Sortable"
                  onClick={() =>
                    handleToggleColumnSort("EffectiveTargetXpPerHr", "Effective Target XP/hr")
                  }
                  className="flex min-h-9 w-full items-center justify-end gap-1.5 px-3 py-2 text-right text-[11px] font-semibold tracking-wide text-slate-300 uppercase hover:bg-slate-900 hover:text-slate-100"
                >
                  <span>Effective Target XP/hr</span>
                  <SortDirectionIcon
                    active={sortColumn === "EffectiveTargetXpPerHr"}
                    direction={sortDirection}
                  />
                </button>
              </th>

              <th
                scope="col"
                aria-sort={sortColumn === "TotalXpPerHr" ? sortDirection : undefined}
                className="border-b border-slate-800 p-0"
              >
                <button
                  type="button"
                  aria-description="Sortable"
                  onClick={() => handleToggleColumnSort("TotalXpPerHr", "Total XP/hr")}
                  className="flex min-h-9 w-full items-center justify-end gap-1.5 px-3 py-2 text-right text-[11px] font-semibold tracking-wide text-slate-300 uppercase hover:bg-slate-900 hover:text-slate-100"
                >
                  <span>Total XP/hr</span>
                  <SortDirectionIcon
                    active={sortColumn === "TotalXpPerHr"}
                    direction={sortDirection}
                  />
                </button>
              </th>

              <th
                scope="col"
                aria-sort={sortColumn === "StepOnlyXpPerHr" ? sortDirection : undefined}
                className="border-b border-slate-800 p-0"
              >
                <button
                  type="button"
                  aria-description="Sortable"
                  onClick={() => handleToggleColumnSort("StepOnlyXpPerHr", "Step-Only XP/hr")}
                  className="flex min-h-9 w-full items-center justify-end gap-1.5 px-3 py-2 text-right text-[11px] font-semibold tracking-wide text-slate-300 uppercase hover:bg-slate-900 hover:text-slate-100"
                >
                  <span>Step-Only XP/hr</span>
                  <SortDirectionIcon
                    active={sortColumn === "StepOnlyXpPerHr"}
                    direction={sortDirection}
                  />
                </button>
              </th>

              <th
                scope="col"
                aria-sort={sortColumn === "SafeCombatKph" ? sortDirection : undefined}
                className="border-b border-slate-800 p-0"
              >
                <button
                  type="button"
                  aria-description="Sortable"
                  onClick={() => handleToggleColumnSort("SafeCombatKph", "Safe Combat KPH")}
                  className="flex min-h-9 w-full items-center justify-end gap-1.5 px-3 py-2 text-right text-[11px] font-semibold tracking-wide text-slate-300 uppercase hover:bg-slate-900 hover:text-slate-100"
                >
                  <span>Safe Combat KPH</span>
                  <SortDirectionIcon
                    active={sortColumn === "SafeCombatKph"}
                    direction={sortDirection}
                  />
                </button>
              </th>

              <th
                scope="col"
                aria-sort={sortColumn === "BestAfkSchedule" ? sortDirection : undefined}
                className="border-b border-slate-800 p-0"
              >
                <button
                  type="button"
                  aria-description="Sortable"
                  onClick={() =>
                    handleToggleColumnSort("BestAfkSchedule", "Best for My AFK Schedule")
                  }
                  className="flex min-h-9 w-full items-center justify-end gap-1.5 px-3 py-2 text-right text-[11px] font-semibold tracking-wide text-slate-300 uppercase hover:bg-slate-900 hover:text-slate-100"
                >
                  <span>AFK Schedule / day</span>
                  <SortDirectionIcon
                    active={sortColumn === "BestAfkSchedule"}
                    direction={sortDirection}
                  />
                </button>
              </th>
            </tr>
          </thead>

          <tbody className="tabular-nums">
            {visibleRows.length === 0 ? (
              <tr>
                <td
                  colSpan={expandedMetrics ? 7 : 4}
                  className="px-4 py-10 text-center text-xs text-slate-400"
                >
                  {isScanning
                    ? "Streaming skill rankings from simulation engine…"
                    : wasCancelled && rows.length === 0
                      ? "Ranking scan cancelled — click Re-Rank to run again."
                      : searchQuery.trim() !== ""
                        ? `No methods match "${searchQuery.trim()}".`
                        : "No unlocked methods matched this skill filter. Try switching skills or enabling Preview Locked."}
                </td>
              </tr>
            ) : (
              displayedRows.map((row) => {
                const rowKey = rankingRowKey(row);
                const skillLabel = skillNameMap.get(row.skill_id) ?? shortEntityId(row.skill_id);
                const areaId =
                  "Combat" in row.target && "EnemyInArea" in row.target.Combat
                    ? row.target.Combat.EnemyInArea.area_id
                    : null;
                const areaLabel = areaId
                  ? (areaNameMap.get(areaId) ?? shortEntityId(areaId))
                  : null;
                const rowTestId =
                  (targetIdCounts.get(row.target_id) ?? 0) > 1
                    ? `ranking-row-${row.target_id}::${areaId ?? rowKey}`
                    : `ranking-row-${row.target_id}`;
                const iconUrl =
                  row.icon || resolveIconForEntity(catalog, row.target_id, row.skill_id);
                const isLocked = row.requirement_status !== "Unlocked";
                const lockBadge = extractPrimaryLockBadge(row);
                const lockTooltip = extractLockTooltip(row);
                const isCombat = isCombatRow(row);
                const actionLabel = row.skill_id === "MelvorBase:Hunting" ? "hunts" : "crafts";
                const isSafeCombat =
                  isCombat &&
                  !row.lethal_oneshot_warning &&
                  Number.isFinite(row.death_probability) &&
                  row.death_probability <= 0.0001;

                const rowDrops = row.drops ?? [];
                const rowBuffs = row.active_buffs ?? [];
                const rowSteps = row.chain_steps ?? [];
                const rowCraftUps = row.craft_up_options ?? [];
                const hasDetails =
                  rowDrops.length > 0 ||
                  rowBuffs.length > 0 ||
                  rowCraftUps.length > 0 ||
                  rowSteps.length > 1;
                const isExpanded = hasDetails && expandedRowKeys.has(rowKey);
                const topInlineDrops = rowDrops.slice(0, 3);
                const extraDropCount = Math.max(0, rowDrops.length - topInlineDrops.length);

                return (
                  <Fragment key={rowKey}>
                  <tr
                    data-target-name={row.display_name}
                    data-testid={rowTestId}
                    onClick={(e) => {
                      if ((e.target as HTMLElement).closest("button")) return;
                      handlePickRow(row);
                    }}
                    className="cursor-pointer border-b border-slate-800/70 transition hover:bg-slate-800/45"
                  >
                    {/* Method / Skill */}
                    <th
                      scope="row"
                      className="border-b border-slate-800/70 px-3 py-2.5 text-left font-normal"
                    >
                      <div className="flex items-start gap-1.5">
                        {hasDetails ? (
                          <button
                            type="button"
                            aria-expanded={isExpanded}
                            aria-label={`${isExpanded ? "Hide" : "Show"} drop pool & active buffs for ${row.display_name}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              toggleExpandRow(rowKey);
                            }}
                            className="mt-1 flex h-5 w-5 shrink-0 items-center justify-center rounded text-slate-400 transition hover:bg-slate-800 hover:text-slate-100"
                          >
                            {isExpanded ? (
                              <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                            ) : (
                              <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                            )}
                          </button>
                        ) : (
                          <span className="mt-1 inline-block h-5 w-5 shrink-0" />
                        )}
                      <div className="min-w-0 flex-1">
                      <button
                        type="button"
                        disabled={priorRowsVisible}
                        onClick={() => handlePickRow(row)}
                        className="group flex w-full min-w-0 items-start gap-2.5 text-left"
                      >
                        <GameIcon
                          iconUrl={iconUrl}
                          label={row.display_name}
                          size={24}
                          decorative
                        />
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="truncate font-semibold text-[var(--mi2-text)] group-hover:text-[#f5d388]">
                              {row.display_name}
                            </span>
                            <span className="inline-flex items-center gap-1 rounded bg-[var(--mi2-surface-elevated)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--mi2-text-muted)]">
                              <GameIcon
                                iconUrl={getSkillIconUrl(catalog, row.skill_id)}
                                label={skillLabel}
                                size={12}
                                decorative
                                className="mi2-sprite"
                              />
                              {skillLabel}
                            </span>
                            {row.auto_selected_badge && (
                              <span
                                title="Auto-selected from your unlocked/owned setup"
                                className="inline-flex items-center rounded border border-sky-500/35 bg-sky-500/12 px-1.5 py-0.5 text-[10px] font-semibold text-sky-200"
                              >
                                {row.auto_selected_badge}
                              </span>
                            )}
                            {areaLabel && (
                              <span className="rounded bg-slate-800/70 px-1.5 py-0.5 text-[10px] text-slate-400">
                                {areaLabel}
                              </span>
                            )}
                            {isLocked && (
                              <span
                                title={lockTooltip}
                                className="inline-flex items-center gap-0.5 rounded border border-amber-500/40 bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-semibold text-amber-300"
                              >
                                <Lock className="h-2.5 w-2.5" aria-hidden="true" />
                                {lockBadge}
                              </span>
                            )}
                            {"Combat" in row.target && !row.calculator_settings && !isLocked && !row.lethal_oneshot_warning && (
                              <span className="text-xs text-amber-300" title="Short combat sample. Open Combat Lab to check supplies and survival.">
                                Preliminary estimate
                              </span>
                            )}
                            {row.lethal_oneshot_warning && (
                              <span className="inline-flex items-center gap-0.5 rounded border border-rose-500/50 bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-rose-200">
                                <ShieldAlert className="h-2.5 w-2.5" aria-hidden="true" />
                                Lethal
                              </span>
                            )}
                            {row.afk_stall_warning && (
                              <span className="inline-flex items-center gap-0.5 rounded border border-amber-500/45 bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-200">
                                <AlertTriangle className="h-2.5 w-2.5" aria-hidden="true" />
                                AFK Stall
                              </span>
                            )}
                            {row.is_best_stop && (rowCraftUps.length > 0 || rowSteps.length > 1) && (
                              <span
                                data-testid={`best-stop-badge-${row.target_id}`}
                                title="Optimal stopping point in this material chain — crafting further yields less GP/hr"
                                className="inline-flex items-center rounded border border-amber-400/55 bg-amber-400/15 px-1.5 py-0.5 text-[10px] font-bold text-amber-200"
                              >
                                ★ Best Stop{rowSteps.length <= 1 ? " · Sell Raw" : ""}
                              </span>
                            )}
                            {!row.is_best_stop &&
                              row.best_stop_label &&
                              (row.best_stop_delta_gp_per_hr ?? 0) > 0.5 && (
                                <span
                                  data-testid={`craft-up-hint-${row.target_id}`}
                                  title={`Crafting these raw drops up to ${row.best_stop_label} (including all sub-material & crafting time) earns +${formatCompact(row.best_stop_delta_gp_per_hr ?? 0)} GP/hr more`}
                                  className="inline-flex items-center gap-0.5 rounded border border-emerald-500/40 bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-200"
                                >
                                  <ArrowRight className="h-2.5 w-2.5" aria-hidden="true" />
                                  Craft up: {row.best_stop_label} (+
                                  {formatCompact(row.best_stop_delta_gp_per_hr ?? 0)} GP/hr)
                                </span>
                              )}
                            {row.blocked_reason ? (
                              <span className="text-xs font-medium text-amber-200">
                                {row.blocked_reason}
                              </span>
                            ) : row.is_endless === false ? (
                              (() => {
                                const isUnsafe =
                                  !row.uses_bank_stock &&
                                  !row.stock_warning &&
                                  row.sustainable_hours == null &&
                                  (row.lethal_oneshot_warning || row.death_probability > 0.001);
                                const isNeedsInputs =
                                  !row.uses_bank_stock &&
                                  !row.stock_warning &&
                                  row.sustainable_hours == null &&
                                  !isUnsafe;
                                const toneClass = isUnsafe
                                  ? "border-rose-500/45 bg-rose-500/15 text-rose-200"
                                  : isNeedsInputs
                                    ? "border-sky-500/35 bg-sky-500/10 text-sky-200"
                                    : "border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]";
                                const badgeTitle = isUnsafe
                                  ? "Stops on death — cannot run endlessly"
                                  : isNeedsInputs
                                    ? "Requires external inputs or supply steps — only self-contained core material producers are Endless"
                                    : (row.stock_warning ??
                                      (row.uses_bank_stock
                                        ? "Estimated stock duration includes preparation after ready ingredients run out. The hourly rate is for the quoted batch."
                                        : "Limited by finite consumable or input stock"));
                                const badgeLabel = isUnsafe
                                  ? "Unsafe"
                                  : isNeedsInputs
                                    ? "Needs Inputs"
                                    : row.stock_warning
                                      ? "Quoted batch"
                                      : row.uses_bank_stock
                                        ? "Bank-Limited"
                                        : "Finite";
                                return (
                                  <span
                                    title={badgeTitle}
                                    className={`mi2-mono inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] font-semibold ${toneClass}`}
                                  >
                                    {row.uses_bank_stock && !isNeedsInputs && !isUnsafe && bankIconUrl && (
                                      <GameIcon
                                        iconUrl={bankIconUrl}
                                        label="Bank"
                                        size={11}
                                        decorative
                                        className="mi2-sprite"
                                      />
                                    )}
                                    <span>
                                      {badgeLabel}
                                      {(() => {
                                        if (isNeedsInputs || isUnsafe) return "";
                                        const bankCrafts =
                                          row.bank_limited_actions ??
                                          (row.actions_per_hr != null &&
                                          row.sustainable_hours != null &&
                                          Number.isFinite(row.sustainable_hours)
                                            ? Math.floor(row.actions_per_hr * row.sustainable_hours)
                                            : null);
                                        const fmtCrafts = (n: number) =>
                                          n < 10_000 ? formatNumber(Math.round(n), 0) : formatCompact(n);
                                        const craftsPart =
                                          bankCrafts != null && bankCrafts > 0
                                            ? ` · ${fmtCrafts(bankCrafts)} ${actionLabel}`
                                            : "";
                                        const hoursPart =
                                          row.sustainable_hours != null &&
                                          Number.isFinite(row.sustainable_hours)
                                            ? ` · ${row.sustainable_hours <= 1e-4 ? "0 stock" : formatHours(row.sustainable_hours)}`
                                            : "";
                                        return `${craftsPart}${hoursPart}`;
                                      })()}
                                    </span>
                                  </span>
                                );
                              })()
                            ) : (
                              <span
                                title="Self-sustaining method — can run indefinitely without draining bank stock"
                                className="inline-flex items-center rounded border border-[var(--mi2-emerald)]/30 bg-[var(--mi2-emerald-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--mi2-emerald)]"
                              >
                                ∞ Endless
                              </span>
                            )}
                          </div>
                          {row.stock_warning && (
                            <div className="mt-1 whitespace-normal text-xs text-amber-200">{row.stock_warning}</div>
                          )}
                          {rowSteps.length > 1 && (
                            <div
                              data-testid={`chain-steps-${row.target_id}`}
                              className="mt-1 flex flex-wrap items-center gap-1 text-[10px] text-sky-200/85"
                              title="Full supply chain including gathering and crafting time share"
                            >
                              {rowSteps.map((step, sIdx) => (
                                <span
                                  key={`${step.skill_id}:${step.target_id}`}
                                  className="inline-flex items-center gap-1"
                                >
                                  {sIdx > 0 && (
                                    <ArrowRight className="h-2.5 w-2.5 text-slate-500" aria-hidden="true" />
                                  )}
                                  <span className="rounded bg-slate-900/90 px-1.5 py-0.5 text-slate-300">
                                    {step.display_name}{" "}
                                    <span className="mi2-mono text-slate-400">
                                      {Math.round(step.time_share * 100)}%
                                    </span>
                                  </span>
                                </span>
                              ))}
                            </div>
                          )}

                          {topInlineDrops.length > 0 ? (
                            <div className="mt-1 flex flex-wrap items-center gap-1">
                              {topInlineDrops.map((d) => (
                                <span
                                  key={d.item_id}
                                  title={`${d.display_name}: ${formatCompact(d.qty_per_hr)}/hr (${d.kept ? "Kept" : `${formatCompact(d.gp_per_hr)} GP/hr`}${d.is_openable_ev ? " · Opened EV" : ""})`}
                                  className={`inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] ${
                                    d.kept
                                      ? "border-slate-700/80 bg-slate-900/70 text-slate-500 line-through"
                                      : "border-slate-800 bg-slate-900/85 text-slate-300"
                                  }`}
                                >
                                  <GameIcon
                                    iconUrl={resolveIconForEntity(catalog, d.item_id, row.skill_id)}
                                    label={d.display_name}
                                    size={12}
                                    decorative
                                    className="mi2-sprite"
                                  />
                                  <span className="max-w-[90px] truncate">{d.display_name}</span>
                                  {d.is_openable_ev && (
                                    <span className="rounded bg-amber-500/20 px-1 text-[9px] font-semibold text-amber-300">
                                      EV
                                    </span>
                                  )}
                                  <span className="mi2-mono text-[9px] text-amber-300/90">
                                    {d.kept ? "Kept" : formatCompact(d.gp_per_hr)}
                                  </span>
                                </span>
                              ))}
                              {extraDropCount > 0 && (
                                <span className="rounded bg-slate-800/80 px-1.5 py-0.5 text-[10px] text-slate-400">
                                  +{extraDropCount} more
                                </span>
                              )}
                            </div>
                          ) : (
                            <div className="mt-0.5 flex items-center gap-1 text-[10px] text-slate-500">
                              <Calculator className="h-2.5 w-2.5 opacity-60" aria-hidden="true" />
                              <span>Inspect full chain</span>
                            </div>
                          )}
                        </div>
                      </button>
                      {row.thieving_advisory && (
                        <div
                          className="pl-[34px] pt-1"
                          onClick={(e) => e.stopPropagation()}
                          onKeyDown={(e) => e.stopPropagation()}
                        >
                          <ThievingAdvisoryBadge advisory={row.thieving_advisory} />
                        </div>
                      )}
                      </div>
                      {isCombat && (
                        <button
                          type="button"
                          aria-label={`Hide ${row.display_name} from combat rankings`}
                          title={`Hide ${row.display_name} from Combat Rankings`}
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleExcludeMob(row.target_id);
                          }}
                          className="mt-1 flex h-6 w-6 shrink-0 items-center justify-center rounded text-slate-500 transition hover:bg-rose-500/15 hover:text-rose-300"
                        >
                          <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
                        </button>
                      )}
                      </div>
                    </th>

                    {/* True Net GP/hr */}
                    <td className="border-b border-[var(--mi2-border)] px-3 py-2.5 text-right align-middle">
                      <div
                        className={`mi2-mono inline-flex items-center justify-end gap-1 font-semibold ${
                          row.true_net_gp_per_hr > 0
                            ? "text-[var(--mi2-gold)]"
                            : row.true_net_gp_per_hr < 0
                              ? "text-[var(--mi2-crimson)]"
                              : "text-[var(--mi2-text-muted)]"
                        }`}
                      >
                        {!row.blocked_reason && gpIconUrl && (
                          <GameIcon
                            iconUrl={gpIconUrl}
                            label="GP"
                            size={13}
                            decorative
                            className="mi2-sprite"
                          />
                        )}
                        <span>
                          {row.stock_estimate && (row.stock_estimate.before_restock ? "With restock · " : "First batch · ")}
                          {row.blocked_reason ? "Unavailable" : `${formatCompact(row.true_net_gp_per_hr)} GP/hr`}
                        </span>
                      </div>
                      {row.stock_estimate && <StockEstimateLine estimate={row.stock_estimate} />}
                      {Math.abs(row.step_only_gp_per_hr - row.true_net_gp_per_hr) > 1 && (
                        <div className="mi2-mono text-[10px] text-[var(--mi2-text-dim)]">
                          Step: {formatCompact(row.step_only_gp_per_hr)} GP/hr
                        </div>
                      )}
                    </td>

                    {/* Effective Target XP/hr */}
                    <td className="border-b border-slate-800/70 px-3 py-2.5 text-right align-middle">
                      <span className="font-semibold text-sky-200">
                        {row.blocked_reason ? "—" : `${formatCompact(row.effective_target_xp_per_hr)} XP/hr`}
                      </span>
                      {row.stock_estimate && <StockEstimateLine estimate={row.stock_estimate} metric="xp" />}
                      {row.is_endless === false &&
                        row.uses_bank_stock &&
                        row.sustainable_hours != null &&
                        row.sustainable_hours > 1e-4 &&
                        (() => {
                          const bankCrafts =
                            row.bank_limited_actions ??
                            (row.actions_per_hr != null
                              ? Math.floor(row.actions_per_hr * row.sustainable_hours)
                              : null);
                          if (!bankCrafts || bankCrafts <= 0) return null;
                          const bankTotalXp = row.bank_target_xp ??
                            row.effective_target_xp_per_hr * row.sustainable_hours;
                          const craftsLabel =
                            bankCrafts < 10_000
                              ? formatNumber(Math.round(bankCrafts), 0)
                              : formatCompact(bankCrafts);
                          return (
                            <div
                              data-testid={`ranking-bank-crafts-${row.target_id}`}
                              className="mi2-mono text-[10px] text-amber-200/85"
                              title={row.stock_warning ?? `Your current bank stock covers ~${formatNumber(bankCrafts)} ${actionLabel} for ~${formatNumber(Math.round(bankTotalXp))} total XP`}
                            >
                              {craftsLabel} {actionLabel} · +{formatCompact(bankTotalXp)} XP
                            </div>
                          );
                        })()}
                    </td>

                    {/* Total XP/hr */}
                    <td className="border-b border-slate-800/70 px-3 py-2.5 text-right align-middle text-slate-200">
                      {row.blocked_reason ? "—" : `${formatCompact(row.total_combined_xp_per_hr)} XP/hr`}
                    </td>

                    {/* Step-Only XP/hr */}
                    <td className="border-b border-slate-800/70 px-3 py-2.5 text-right align-middle text-slate-300">
                      {row.blocked_reason ? "—" : `${formatCompact(row.step_only_xp_per_hr)} XP/hr`}
                    </td>

                    {/* Safe Combat KPH / Death Risk */}
                    <td className="border-b border-slate-800/70 px-3 py-2.5 text-right align-middle">
                      {isCombat && row.active_hours === 0 && row.lethal_oneshot_warning ? (
                        <span className="text-[10px] text-rose-200" title="The maximum hit exceeds the Auto-Eat safety limit. No combat trials ran.">
                          Hit risk · unsimulated
                        </span>
                      ) : isCombat ? (
                        <div className="flex flex-col items-end gap-0.5">
                          <span className="font-semibold text-slate-100">
                            {formatCompact(row.kills_per_hr ?? 0)} KPH
                          </span>
                          {isSafeCombat ? (
                            <span className="inline-flex items-center gap-0.5 rounded border border-emerald-500/40 bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300">
                              <ShieldCheck className="h-2.5 w-2.5" aria-hidden="true" />
                              No deaths sampled
                            </span>
                          ) : (
                            <span className="inline-flex items-center gap-0.5 rounded border border-rose-500/50 bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-rose-200">
                              <ShieldAlert className="h-2.5 w-2.5" aria-hidden="true" />
                              {formatPercent(row.death_probability, 1)} death
                            </span>
                          )}
                        </div>
                      ) : (
                        <span className="text-slate-600">—</span>
                      )}
                    </td>

                    {/* AFK Schedule Daily Projections */}
                    <td className="border-b border-slate-800/70 px-3 py-2.5 text-right align-middle">
                      {hasAfkEstimate(row) ? (
                        <div className="flex flex-col items-end gap-0.5">
                          <span className="font-semibold text-amber-200">
                            {formatCompact(row.afk_xp_per_day ?? 0)} XP/day
                          </span>
                          <span
                            className={`text-[10px] ${
                              (row.afk_net_gp_per_day ?? 0) >= 0
                                ? "text-emerald-300"
                                : "text-rose-300"
                            }`}
                          >
                            {formatCompact(row.afk_net_gp_per_day ?? 0)} GP/day
                          </span>
                          {row.afk_idle_waste_fraction != null &&
                            row.afk_idle_waste_fraction > 0.005 && (
                              <span className="text-[10px] text-amber-300">
                                {formatPercent(row.afk_idle_waste_fraction, 0)} idle waste
                              </span>
                            )}
                        </div>
                      ) : (
                        <span className="text-[10px] text-slate-500">
                          {effectiveScheduleAware ? "No AFK estimate" : "Enable AFK mode"}
                        </span>
                      )}
                    </td>
                  </tr>
                  {isExpanded && (
                    <tr
                      data-testid={`ranking-drops-drawer-${row.target_id}`}
                      className="border-b border-slate-800/80 bg-slate-950/75"
                    >
                      <td colSpan={expandedMetrics ? 7 : 4} className="px-5 py-3">
                        <div className="space-y-3">
                          {rowCraftUps.length > 0 && (
                            <div data-testid={`craft-up-ladder-${row.target_id}`}>
                              <div className="mb-1.5 flex items-center justify-between">
                                <span className="text-[10px] font-semibold tracking-wider text-amber-300 uppercase">
                                  Craft-Up Chain · Best Point to Stop ({rowCraftUps.length + 1} stages,
                                  all gathering &amp; crafting time included)
                                </span>
                              </div>
                              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
                                {/* Stage 0: Stop Here / Sell Raw */}
                                <div
                                  className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-[11px] ${
                                    row.is_best_stop
                                      ? "border-amber-400/60 bg-amber-500/15 text-amber-100"
                                      : "border-slate-800 bg-slate-900/75 text-slate-200"
                                  }`}
                                >
                                  <div className="min-w-0">
                                    <div className="flex items-center gap-1 font-semibold">
                                      <span className="truncate">
                                        Stop Here: {row.display_name}
                                      </span>
                                      {row.is_best_stop && (
                                        <span className="shrink-0 rounded bg-amber-400/25 px-1 py-0 text-[9px] font-bold text-amber-200">
                                          ★ Best Stop
                                        </span>
                                      )}
                                    </div>
                                    <div className="text-[10px] text-slate-400">
                                      Sell raw / current stage
                                    </div>
                                  </div>
                                  <span className="mi2-mono shrink-0 font-semibold text-amber-300">
                                    {formatCompact(row.true_net_gp_per_hr)} GP/hr
                                  </span>
                                </div>

                                {rowCraftUps.map((opt) => (
                                  <button
                                    key={rankingRowKey(opt)}
                                    type="button"
                                    disabled={priorRowsVisible}
                                    onClick={() => {
                                      if (opt.calculator_settings) return handlePickRow(opt);
                                      // Older ladders lack settings. Only reuse the exact downstream quote.
                                      const match = rows.find((candidate) =>
                                        rankingRowKey(candidate) === rankingRowKey(opt) &&
                                        candidate.true_net_gp_per_hr === opt.true_net_gp_per_hr &&
                                        candidate.effective_target_xp_per_hr === opt.effective_target_xp_per_hr
                                      );
                                      handlePickRow(match ?? { ...opt, uses_bank_stock: useBankStock });
                                    }}
                                    className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-left text-[11px] transition hover:brightness-110 ${
                                      opt.is_best_stop
                                        ? "border-emerald-400/60 bg-emerald-500/15 text-emerald-100"
                                        : "border-slate-800 bg-slate-900/80 text-slate-200 hover:border-slate-600"
                                    }`}
                                  >
                                    <div className="flex min-w-0 items-center gap-2">
                                      <GameIcon
                                        iconUrl={
                                          opt.icon ||
                                          resolveIconForEntity(catalog, opt.target_id, opt.skill_id)
                                        }
                                        label={opt.display_name}
                                        size={18}
                                        decorative
                                        className="mi2-sprite shrink-0"
                                      />
                                      <div className="min-w-0">
                                        <div className="flex items-center gap-1 font-semibold">
                                          <span className="truncate">{opt.display_name}</span>
                                          {opt.is_best_stop && (
                                            <span className="shrink-0 rounded bg-emerald-400/25 px-1 py-0 text-[9px] font-bold text-emerald-200">
                                              ★ Best Stop
                                            </span>
                                          )}
                                        </div>
                                        <div className="truncate text-[10px] text-slate-400">
                                          {(opt.chain_steps ?? []).length > 1
                                            ? (opt.chain_steps ?? [])
                                                .map(
                                                  (s) =>
                                                    `${s.display_name} ${Math.round(s.time_share * 100)}%`,
                                                )
                                                .join(" → ")
                                            : skillNameMap.get(opt.skill_id) ??
                                              shortEntityId(opt.skill_id)}
                                        </div>
                                        {opt.stock_warning && (
                                          <div className="whitespace-normal text-amber-200">{opt.stock_warning}</div>
                                        )}
                                      </div>
                                    </div>
                                    <div className="mi2-mono flex shrink-0 flex-col items-end">
                                      <span className="font-semibold text-amber-300">
                                        {formatCompact(opt.true_net_gp_per_hr)} GP/hr
                                      </span>
                                      {opt.stock_estimate && <StockEstimateLine estimate={opt.stock_estimate} />}
                                      <span
                                        className={`text-[10px] font-semibold ${
                                          opt.delta_gp_per_hr >= 0
                                            ? "text-emerald-300"
                                            : "text-rose-300"
                                        }`}
                                      >
                                        {opt.delta_gp_per_hr >= 0 ? "+" : ""}
                                        {formatCompact(opt.delta_gp_per_hr)} GP/hr
                                      </span>
                                    </div>
                                  </button>
                                ))}
                              </div>
                            </div>
                          )}

                          {rowDrops.length > 0 && (
                            <div>
                              <div className="mb-1.5 flex items-center justify-between">
                                <span className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase">
                                  Full Activity Drop Pool ({rowDrops.length})
                                </span>
                                <button
                                  type="button"
                                  disabled={priorRowsVisible}
                                  onClick={() => handlePickRow(row)}
                                  className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2 py-0.5 text-[10px] font-semibold text-amber-300 hover:border-amber-500/50 hover:bg-amber-500/10"
                                >
                                  <Calculator className="h-3 w-3" aria-hidden="true" />
                                  Open in XP Calculator
                                </button>
                              </div>
                              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
                                {rowDrops.map((d) => {
                                  const isGloballyKept =
                                    d.kept_globally ||
                                    (profile.keep_items ?? []).includes(d.item_id);
                                  return (
                                    <div
                                      key={d.item_id}
                                      className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-[11px] ${
                                        d.kept
                                          ? "border-slate-800 bg-slate-900/40 text-slate-500"
                                          : "border-slate-800/90 bg-slate-900/85 text-slate-200"
                                      }`}
                                    >
                                      <div className="flex min-w-0 items-center gap-2">
                                        <GameIcon
                                          iconUrl={resolveIconForEntity(catalog, d.item_id, row.skill_id)}
                                          label={d.display_name}
                                          size={18}
                                          decorative
                                          className="mi2-sprite shrink-0"
                                        />
                                        <div className="min-w-0">
                                          <div className="flex items-center gap-1">
                                            <span className="truncate font-medium">
                                              {d.display_name}
                                            </span>
                                            {d.is_openable_ev && (
                                              <span
                                                title="Valued at expected opened loot value (EV) including drop table weights and nested containers"
                                                className="rounded border border-amber-500/40 bg-amber-500/15 px-1 py-0 text-[9px] font-semibold text-amber-300"
                                              >
                                                EV
                                              </span>
                                            )}
                                          </div>
                                          <div className="mi2-mono text-[10px] text-slate-400">
                                            {formatCompact(d.qty_per_hr)}/hr ·{" "}
                                            {formatCompact(d.unit_gp)} GP ea
                                          </div>
                                        </div>
                                      </div>
                                      <div className="flex shrink-0 items-center gap-2">
                                        <span
                                          className={`mi2-mono font-semibold ${
                                            d.kept
                                              ? "text-slate-500 line-through"
                                              : d.gp_per_hr > 0
                                                ? "text-amber-300"
                                                : "text-slate-500"
                                          }`}
                                        >
                                          {formatCompact(d.gp_per_hr)} GP/hr
                                        </span>
                                        {onToggleGlobalKeepItem && !d.is_currency && (
                                          <button
                                            type="button"
                                            title={
                                              isGloballyKept
                                                ? "Pinned to Profile Keep List (click to sell globally)"
                                                : "Pin to Profile Keep List (excludes from Money Guide GP/hr)"
                                            }
                                            onClick={() => onToggleGlobalKeepItem(d.item_id)}
                                            className={`inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] font-semibold transition ${
                                              isGloballyKept
                                                ? "border-amber-500/50 bg-amber-500/15 text-amber-200"
                                                : "border-slate-700 bg-slate-800/80 text-slate-300 hover:border-slate-500"
                                            }`}
                                          >
                                            <Pin className="h-2.5 w-2.5" aria-hidden="true" />
                                            {isGloballyKept ? "Kept" : "Sell"}
                                          </button>
                                        )}
                                      </div>
                                    </div>
                                  );
                                })}
                              </div>
                            </div>
                          )}

                          {rowBuffs.length > 0 && (
                            <div className="flex flex-wrap items-center gap-1.5 border-t border-slate-800/70 pt-2">
                              <span className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase">
                                Your Active Buffs:
                              </span>
                              {rowBuffs.map((b) => (
                                <span
                                  key={b.category}
                                  title={`${b.category}: ${b.sources.join(", ")}`}
                                  className="inline-flex items-center gap-1 rounded border border-emerald-500/25 bg-emerald-500/10 px-2 py-0.5 text-[10px] text-emerald-200"
                                >
                                  <span className="font-semibold">{b.category}</span>
                                  <span className="text-emerald-300/75">({b.sources.length})</span>
                                </span>
                              ))}
                            </div>
                          )}
                        </div>
                      </td>
                    </tr>
                  )}
                  </Fragment>
                );
              })
            )}
            {visibleRows.length > displayedRows.length && (
              <tr>
                <td
                  colSpan={expandedMetrics ? 7 : 4}
                  className="border-t border-slate-800/80 px-4 py-3 text-center text-xs text-slate-300"
                >
                  <div className="flex flex-wrap items-center justify-center gap-2">
                    <span>
                      Showing{" "}
                      <strong className="text-slate-100">{formatNumber(displayedRows.length)}</strong>{" "}
                      of{" "}
                      <strong className="text-slate-100">{formatNumber(visibleRows.length)}</strong>{" "}
                      methods
                    </span>
                    <button
                      type="button"
                      onClick={() =>
                        setVisibleLimit((prev) => Math.min(visibleRows.length, prev + 100))
                      }
                      className="rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 hover:bg-slate-700"
                    >
                      Load {formatNumber(Math.min(100, visibleRows.length - displayedRows.length))} more
                    </button>
                    <button
                      type="button"
                      onClick={() => setVisibleLimit(visibleRows.length)}
                      className="rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 hover:bg-slate-700"
                    >
                      Show all ({formatNumber(visibleRows.length)})
                    </button>
                  </div>
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
