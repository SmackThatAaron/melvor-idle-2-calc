import { PlannerLink, calculatorGoal } from "../planner/PlannerLink";
import {
  AlertTriangle,
  CalendarClock,
  CheckCircle2,
  GitFork,
  ListTree,
  Pin,
  SlidersHorizontal,
  RefreshCw,
  Save,
  Sparkles,
  Target,
  Trophy,
  X,
  XCircle,
} from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { WidgetGrid } from "../../components/WidgetGrid";
import { formatCompact, formatGp, formatNumber, formatSignedDelta } from "../../lib/format";
import { defaultHuntingLoadout } from "../../lib/hunting";
import { getGameUiIcon } from "../../lib/gameIcons";
import {
  cancelSim,
  onSimComplete,
  onSimError,
  onSimProgress,
  onSimStage1,
  runAutoEquip,
  startChainSim,
} from "../../lib/ipc";
import {
  buildChainCacheKey,
  buildProfileCatalogFingerprint,
  formatCacheAge,
  getCachedOrPriorChainReport,
  setCachedChainReport,
  withRoiLoadout,
} from "../../lib/simCache";
import { acquireForegroundSim, type ForegroundReleaseFn } from "../../lib/simScheduler";
import {
  loadWidgetLayout,
  saveWidgetLayout,
  type CalcWidgetId,
  type PersistedWidgetLayout,
} from "../../lib/widgetLayout";
import {
  MAX_LIVE_SKILL_LEVEL,
  evaluateRequirementsLocal,
  skillRequirementLevel,
  type AutoEquipGoal,
  type AutoEquipResult,
  type CalcMode,
  type CatalogIndexDto,
  type ChainRequest,
  type ChainSimulationReport,
  type ChainTarget,
  type CombatTarget,
  type DepletionMode,
  type NodeReport,
  type ObjectiveMetric,
  type PlayerProfile,
  type ProgressionMode,
  type RateDenominator,
  type SimCompletePayload,
  type SimErrorPayload,
  type SimProgressPayload,
  type SimProgressState,
  type SimStage1Payload,
  type SyncStatusDto,
  type TrialDepth,
} from "../../lib/types";
import { AfkTimelineTab } from "./AfkTimelineTab";
import { DagGraphTab } from "./DagGraphTab";
import { CompanionGoal, SkillRail, defaultSkill, sceneUrl } from "./CompanionGoal";
import { RankingsView, rankingSelectionFor, type RankingSelection } from "../rankings/RankingsView";
import { stableStringify } from "../../lib/stableStringify";
import { StockEstimateLine } from "./StockEstimateLine";
import type { TrainingSort } from "./TrainingMethods";
import {
  baselineWithoutLoadouts,
  planGear,
  rankedGear,
  readPlan,
  withoutLoadouts,
  writePlan,
  type PlanNodeOverride,
  type PlanOptions,
  type SavedPlan,
} from "./savedPlan";
import { PlanComparison } from "./PlanComparison";
import { PlanTable } from "./PlanTable";
import { GearBuffsWidget } from "./GearBuffsWidget";
import { HistogramDrawer } from "./HistogramDrawer";
import { KpiStrip } from "./KpiStrip";
import { PinBaselineBar } from "./PinBaselineBar";
import { SkillMethodsWidget } from "./SkillMethodsWidget";
import { MasteryRushPanel } from "../rankings/MasteryRushPanel";
import { StatInspectorDrawer } from "./StatInspectorDrawer";
import {
  SupplyTreeTable,
  flattenNodeTree,
  sourceKindToAutoEquipTarget,
  sourceKindToCombatTarget,
} from "./SupplyTreeTable";
import {
  TargetPicker,
  artisanModesForRecipe,
  recipeForTarget,
  chainTargetKey,
  describeChainTarget,
  isTier1DisabledEntity,
} from "./TargetPicker";
import { UpgradeRoiWidget } from "./UpgradeRoiWidget";
import { syncLegacyEquippedMirrors } from "../profile/legacyEquipped";

export interface CalculatorViewProps {
  searchRequest?: number;
  onSearchHandled?: () => void;
  rememberPlan?: boolean;
  rankingSelection?: RankingSelection;
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  syncStatus: SyncStatusDto | null;
  denominator: RateDenominator;
  previewLocked: boolean;
  trialDepth: TrialDepth;
  automaticDepth?: boolean;
  selectedTarget: ChainTarget | null;
  activeSkillId?: string | null;
  onSelectSkillId?: (skillId: string | null) => void;
  widgetLayout?: PersistedWidgetLayout;
  editWidgetsMode?: boolean;
  onChangeWidgetLayout?: (next: PersistedWidgetLayout) => void;
  onDoneEditWidgets?: () => void;
  cancelGeneration?: number;
  onSelectTarget: (target: ChainTarget | null, selection?: RankingSelection) => void;
  onChangeProfile: (next: PlayerProfile) => void;
  onSaveProfile: (profile?: PlayerProfile) => Promise<void>;
  onToggleGlobalKeepItem?: (itemId: string) => void;
  onOpenAfkSchedule: () => void;
  onOpenCombatLab: (target: CombatTarget) => void;
  onOpenSeedFinder?: () => void;
  onOpenRankingsForSkill?: (skillId: string, objective: ObjectiveMetric) => void;
  initialMode?: CalcMode;
  onModeChange?: (mode: CalcMode) => void;
  initialObjective?: ObjectiveMetric;
  onObjectiveChange?: (objective: ObjectiveMetric) => void;
  onSimProgressChange?: (progress: SimProgressState | null) => void;
  onSimCancelled?: () => void;
}

type CalculatorSubTab = NonNullable<SavedPlan["view"]>;

type BufferedSimEvent =
  | { kind: "stage1"; payload: SimStage1Payload }
  | { kind: "progress"; payload: SimProgressPayload }
  | { kind: "complete"; payload: SimCompletePayload }
  | { kind: "error"; payload: SimErrorPayload };

const SUB_TABS: Array<{ id: CalculatorSubTab; label: string; icon: typeof ListTree }> = [
  { id: "tree", label: "Supply Tree", icon: ListTree },
  { id: "dag", label: "DAG Graph", icon: GitFork },
  { id: "afk", label: "AFK Timeline", icon: CalendarClock },
  { id: "roi", label: "Upgrades ROI", icon: Sparkles },
];

export function CalculatorView({
  searchRequest,
  onSearchHandled,
  rememberPlan,
  catalog,
  profile,
  syncStatus,
  denominator: defaultDenominator,
  previewLocked: defaultPreviewLocked,
  rankingSelection,
  trialDepth,
  automaticDepth,
  selectedTarget,
  activeSkillId = null,
  onSelectSkillId,
  widgetLayout: controlledWidgetLayout,
  editWidgetsMode = false,
  onChangeWidgetLayout,
  onDoneEditWidgets,
  cancelGeneration = 0,
  onSelectTarget: selectTarget,
  onChangeProfile,
  onSaveProfile,
  onToggleGlobalKeepItem,
  onOpenAfkSchedule,
  onOpenCombatLab,
  onOpenSeedFinder,
  onOpenRankingsForSkill,
  initialMode,
  onModeChange,
  initialObjective,
  onObjectiveChange,
  onSimProgressChange,
  onSimCancelled,
}: CalculatorViewProps) {
  const settings = rankingSelection?.settings;
  const denominator = rankingSelection?.editedDenominator ?? settings?.denominator ?? defaultDenominator;
  const previewLocked = rankingSelection?.editedPreviewLocked ?? settings?.preview_locked ?? defaultPreviewLocked;
  const [internalWidgetLayout, setInternalWidgetLayout] = useState<PersistedWidgetLayout>(() =>
    loadWidgetLayout(),
  );
  const effectiveWidgetLayout = controlledWidgetLayout ?? internalWidgetLayout;
  const companion = effectiveWidgetLayout.preset === "companion" && !!catalog;
  const [showOptions, setShowOptions] = useState(false);
  const [showDetails, setShowDetails] = useState(false);
  const [showMastery, setShowMastery] = useState(false);
  const [trainingBank, setTrainingBank] = useState(true);
  // Showing locked methods is local to XP Calculator. Only opening a locked
  // row opts that one target into a hypothetical supply chain.
  const [showLocked, setShowLocked] = useState(defaultPreviewLocked);
  const [lockedPreview, setLockedPreview] = useState<ChainTarget | null>(null);
  const isLocalPreview = lockedPreview != null && lockedPreview === selectedTarget;
  useEffect(() => {
    setShowLocked(defaultPreviewLocked);
    setLockedPreview(null);
  }, [defaultPreviewLocked]);
  useEffect(() => {
    if (lockedPreview !== selectedTarget) setLockedPreview(null);
  }, [lockedPreview, selectedTarget]);
  const [methodSorts, setMethodSorts] = useState<Record<string, TrainingSort>>({});
  const [goals, setGoals] = useState<Record<string, number>>({});
  const loadoutFingerprint = useMemo(
    () => buildProfileCatalogFingerprint(profile, catalog),
    [profile, catalog],
  );
  const [saved] = useState(() => {
    const found = !rankingSelection && rememberPlan && catalog ? readPlan(profile.id, catalog, loadoutFingerprint) : null;
    return found && selectedTarget && chainTargetKey(found.target)===chainTargetKey(selectedTarget) ? found : null;
  });
  const [subTab, setSubTab] = useState<CalculatorSubTab>(saved?.view ?? "tree");
  const [selfSupply, setSelfSupply] = useState(
    saved?.selfSupply ?? Boolean(settings?.no_bank_consumables),
  );
  const optionsRef = useRef<HTMLDivElement>(null);
  const [focusSearch, setFocusSearch] = useState(false);
  const search = useCallback(() => {
    setShowOptions(true);
    setFocusSearch(true);
  }, []);
  useEffect(() => {
    if (searchRequest) {
      search();
      onSearchHandled?.();
    }
  }, [searchRequest, onSearchHandled, search]);
  useEffect(() => {
    if (!focusSearch) return;
    const input = optionsRef.current?.querySelector<HTMLInputElement>('input[role="combobox"]');
    input?.focus();
    input?.select();
    setFocusSearch(false);
  }, [focusSearch]);
  const handleWidgetLayoutChange = useCallback(
    (next: PersistedWidgetLayout) => {
      if (onChangeWidgetLayout) {
        onChangeWidgetLayout(next);
      } else {
        setInternalWidgetLayout(next);
        saveWidgetLayout(next);
      }
    },
    [onChangeWidgetLayout],
  );
  const [mode, setMode] = useState<CalcMode>(settings?.mode ?? initialMode ?? "SteadyState");
  const [progressionMode, setProgressionMode] = useState<ProgressionMode>(
    settings?.progression_mode ?? saved?.progressionMode ?? ((initialMode ?? "SteadyState") === "SteadyState" ? "FrozenSnapshot" : "Dynamic"),
  );
  const userTouchedProgressionRef = useRef(false);
  const [objective, setObjective] = useState<ObjectiveMetric>(
    settings?.objective ?? initialObjective ?? "TrueNetGpPerHr",
  );

  const handleChangeMode = useCallback(
    (nextMode: CalcMode) => {
      setMode(nextMode);
      onModeChange?.(nextMode);
      if (!userTouchedProgressionRef.current) {
        setProgressionMode(nextMode === "SteadyState" ? "FrozenSnapshot" : "Dynamic");
      }
    },
    [onModeChange],
  );

  const handleChangeObjective = useCallback(
    (nextObj: ObjectiveMetric) => {
      setObjective(nextObj);
      onObjectiveChange?.(nextObj);
    },
    [onObjectiveChange],
  );

  const handleChangeProgressionMode = useCallback((nextProg: ProgressionMode) => {
    userTouchedProgressionRef.current = true;
    setProgressionMode(nextProg);
  }, []);

  const currentTargetKey = selectedTarget ? chainTargetKey(selectedTarget) : null;

  const [overrideBundle, setOverrideBundle] = useState<{
    targetKey: string | null;
    nodeOverrides: PlanOptions["nodeOverrides"];
    keepByproducts: string[];
  }>({
    targetKey: saved ? chainTargetKey(saved.target) : currentTargetKey,
    nodeOverrides: rankingSelection && selectedTarget
      ? rankedGear(selectedTarget, rankingSelection.skillId, rankingSelection.nodeKey, rankingSelection.loadout)
      : saved?.nodeOverrides ?? {},
    keepByproducts: saved?.keepByproducts ?? [],
  });

  const onSelectTarget = useCallback((target: ChainTarget | null) => {
    if (rankingSelection) {
      // Leave the guide without carrying its batch or recommended gear into another recipe.
      setMode(initialMode ?? "SteadyState");
      setObjective(initialObjective ?? "TrueNetGpPerHr");
      setProgressionMode(!initialMode || initialMode === "SteadyState" ? "FrozenSnapshot" : "Dynamic");
      userTouchedProgressionRef.current = false;
      setSelfSupply(false);
      setOverrideBundle({ targetKey: null, nodeOverrides: {}, keepByproducts: [] });
    }
    selectTarget(target);
  }, [rankingSelection, initialMode, initialObjective, selectTarget]);

  const nodeOverrides = useMemo(
    () =>
      overrideBundle.targetKey === currentTargetKey ? overrideBundle.nodeOverrides : {},
    [overrideBundle, currentTargetKey],
  );
  const keepByproducts = useMemo(
    () =>
      overrideBundle.targetKey === currentTargetKey ? overrideBundle.keepByproducts : [],
    [overrideBundle, currentTargetKey],
  );

  const selfSupplySupported =
    companion &&
    selectedTarget !== null &&
    typeof mode === "object" &&
    ("TargetQuantity" in mode || ("TargetLevel" in mode && !("Combat" in selectedTarget)));
  const effectiveSelfSupply = selfSupply && selfSupplySupported;

  const matchesQuote = rankingSelection && selectedTarget && settings &&
    stableStringify(mode) === stableStringify(settings.mode) &&
    effectiveSelfSupply === (Boolean(settings.no_bank_consumables) && selfSupplySupported) &&
    objective === settings.objective &&
    progressionMode === settings.progression_mode && denominator === settings.denominator &&
    previewLocked === settings.preview_locked && keepByproducts.length === 0 &&
    stableStringify(nodeOverrides) === stableStringify(rankedGear(
      selectedTarget, rankingSelection.skillId, rankingSelection.nodeKey, rankingSelection.loadout,
    ));

  const [reportBundle, setReportBundle] = useState<{
    targetKey: string | null;
    request: ChainRequest | null;
    report: ChainSimulationReport;
    isStage1Preview: boolean;
    isPrior?: boolean;
  } | null>(null);
  const [simErrorBundle, setSimErrorBundle] = useState<{
    targetKey: string | null;
    message: string;
  } | null>(null);
  const [listenersReady, setListenersReady] = useState(false);
  const [isRunning, setIsRunning] = useState(false);
  const [localProgress, setLocalProgress] = useState<SimProgressState | null>(null);
  const [cachedFromAtMs, setCachedFromAtMs] = useState<number | null>(null);

  // Shop edits replace the purchase map. Keep the UI mounted for unrelated edits.
  const reportProfile = reportBundle?.request?.profile;
  const visibleBundle =
    reportBundle?.targetKey === currentTargetKey &&
    reportProfile?.id === profile.id &&
    reportProfile.shop_purchases === profile.shop_purchases
      ? reportBundle
      : null;
  const report = visibleBundle?.report ?? null;
  const isStage1Preview = visibleBundle?.isStage1Preview ?? false;
  const simError =
    simErrorBundle && simErrorBundle.targetKey === currentTargetKey
      ? simErrorBundle.message
      : null;

  const [pinnedBaseline, setPinnedBaseline] = useState<SavedPlan["baseline"]>(saved?.baseline ?? null);
  const [histogramOpen, setHistogramOpen] = useState(false);
  const [statInspectorOpen, setStatInspectorOpen] = useState(false);
  const [inspectedNodePathKey, setInspectedNodePathKey] = useState<string | null>(null);

  const [autoEquippingPathKey, setAutoEquippingPathKey] = useState<string | null>(null);
  const [savingAutoEquip, setSavingAutoEquip] = useState(false);
  const [autoEquipBanner, setAutoEquipBanner] = useState<{
    nodeLabel: string;
    nodePathKey: string;
    enemyId: string | null;
    result: AutoEquipResult;
  } | null>(null);
  const [preferredNotice, setPreferredNotice] = useState<string | null>(null);

  // StrictMode, fast-job buffering, serialized IPC launch queue, and out-of-order job refs
  const isMountedRef = useRef(true);
  const activeTargetKeyRef = useRef<string | null>(currentTargetKey);
  activeTargetKeyRef.current = currentTargetKey;
  const activeJobIdRef = useRef<number | null>(null);
  const activeLaunchTargetKeyRef = useRef<string | null>(currentTargetKey);
  const activeLaunchReqRef = useRef<ChainRequest | null>(null);
  const activeLaunchCacheKeyRef = useRef<string | null>(null);
  const settleTimer = useRef<number | null>(null);
  const maxRetiredJobIdRef = useRef(0);
  const pendingLaunchRef = useRef(false);
  const inFlightLaunchRef = useRef(false);
  const queuedReqRef = useRef<{ req: ChainRequest; forceRefresh: boolean; cacheKey: string } | null>(null);
  const catalogRef = useRef(catalog);
  catalogRef.current = catalog;
  const cancelOrUnmountSeqRef = useRef(0);
  const isRunningRef = useRef(false);
  const eventBufferRef = useRef<Map<number, BufferedSimEvent[]>>(new Map());
  const launchSeqRef = useRef(0);
  const autoEquipSeqRef = useRef(0);
  const autoEquipRunningRef = useRef(false);
  const autoEquipForegroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const prevCancelGenRef = useRef(cancelGeneration);

  const releaseForegroundSlot = useCallback(() => {
    foregroundReleaseRef.current?.();
    foregroundReleaseRef.current = null;
  }, []);

  const releaseAutoEquipForeground = useCallback(() => {
    autoEquipForegroundReleaseRef.current?.();
    autoEquipForegroundReleaseRef.current = null;
  }, []);

  const cancelActiveAutoEquip = useCallback(() => {
    const wasRunning = autoEquipRunningRef.current;
    autoEquipSeqRef.current += 1;
    autoEquipRunningRef.current = false;
    releaseAutoEquipForeground();
    setAutoEquippingPathKey(null);
    if (wasRunning) {
      void cancelSim("auto_equip").catch(() => {});
    }
  }, [releaseAutoEquipForeground]);
  const onSimProgressChangeRef = useRef(onSimProgressChange);
  const onSimCancelledRef = useRef(onSimCancelled);
  const subTabRefs = useRef<Partial<Record<CalculatorSubTab, HTMLButtonElement | null>>>({});

  useEffect(() => {
    onSimProgressChangeRef.current = onSimProgressChange;
  }, [onSimProgressChange]);

  useEffect(() => {
    onSimCancelledRef.current = onSimCancelled;
  }, [onSimCancelled]);

  // Re-render before committing any request or persisting old gear under a new fingerprint.
  const [gearOrigin, setGearOrigin] = useState(loadoutFingerprint);
  if (gearOrigin !== loadoutFingerprint) {
    setGearOrigin(loadoutFingerprint);
    setOverrideBundle({ ...overrideBundle, nodeOverrides: withoutLoadouts(overrideBundle.nodeOverrides) });
    setPinnedBaseline(baselineWithoutLoadouts(pinnedBaseline));
    setAutoEquipBanner(null);
  }

  useLayoutEffect(() => {
    cancelActiveAutoEquip();
    setAutoEquipBanner(null);
    setSavingAutoEquip(false);
  }, [currentTargetKey, loadoutFingerprint, cancelActiveAutoEquip]);

  const applySimEvent = useCallback(
    (
      ev: BufferedSimEvent,
      targetKey: string | null,
      request: ChainRequest | null,
    ): "terminal" | "progress" | "stage1" => {
      if (ev.kind === "stage1") {
        setCachedFromAtMs(null);
        setReportBundle({
          targetKey,
          request,
          report: ev.payload.report,
          isStage1Preview: true,
        });
        setSimErrorBundle(null);
        return "stage1";
      }
      if (ev.kind === "progress") {
        const nextProg: SimProgressState = {
          channel: "chain",
          jobId: ev.payload.job_id,
          trialsCompleted: ev.payload.trials_completed,
          trialsTotal: ev.payload.trials_total,
          fraction: ev.payload.fraction,
          label: "Chain Sim",
        };
        setLocalProgress(nextProg);
        onSimProgressChangeRef.current?.(nextProg);
        return "progress";
      }
      // A new patch or profile may have rendered since this launch. Never
      // fingerprint an old result against the currently displayed catalog.
      const cacheKey = activeLaunchCacheKeyRef.current;
      maxRetiredJobIdRef.current = Math.max(maxRetiredJobIdRef.current, ev.payload.job_id);
      activeJobIdRef.current = null;
      activeLaunchReqRef.current = null;
      activeLaunchCacheKeyRef.current = null;
      if (ev.kind === "complete") {
        isRunningRef.current = false;
        releaseForegroundSlot();
        if (request && cacheKey) setCachedChainReport(cacheKey, request.profile.id, ev.payload.report);
        setReportBundle({
          targetKey,
          request,
          report: ev.payload.report,
          isStage1Preview: false,
        });
        setCachedFromAtMs(null);
        setIsRunning(false);
        setSimErrorBundle(null);
        setLocalProgress(null);
        onSimProgressChangeRef.current?.(null);
        return "terminal";
      }
      isRunningRef.current = false;
      releaseForegroundSlot();
      setIsRunning(false);
      setSimErrorBundle({ targetKey, message: ev.payload.message });
      setLocalProgress(null);
      onSimProgressChangeRef.current?.(null);
      return "terminal";
    },
    [releaseForegroundSlot],
  );

  // Subscribe to all 4 streaming simulation events concurrently before launching any job,
  // buffering fast events that arrive while startChainSim(req) is still awaiting its job_id.
  useEffect(() => {
    isMountedRef.current = true;
    let active = true;
    let unlisteners: Array<() => void> = [];

    const handleIncoming = (ev: BufferedSimEvent) => {
      if (!isMountedRef.current) return;
      const jobId = ev.payload.job_id;
      const activeId = activeJobIdRef.current;
      if (activeId !== null) {
        if (jobId !== activeId) return;
        applySimEvent(ev, activeLaunchTargetKeyRef.current, activeLaunchReqRef.current);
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
        onSimStage1((payload) => handleIncoming({ kind: "stage1", payload })),
        onSimProgress((payload) => handleIncoming({ kind: "progress", payload })),
        onSimComplete((payload) => handleIncoming({ kind: "complete", payload })),
        onSimError((payload) => handleIncoming({ kind: "error", payload })),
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
      const wasRunning = isRunningRef.current || inFlightLaunchRef.current;
      isMountedRef.current = false;
      isRunningRef.current = false;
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
      activeLaunchReqRef.current = null;
      eventBufferRef.current.clear();
      launchSeqRef.current += 1;
      const wasAutoEquipRunning = autoEquipRunningRef.current;
      autoEquipRunningRef.current = false;
      autoEquipSeqRef.current += 1;
      releaseForegroundSlot();
      releaseAutoEquipForeground();
      for (const unlisten of unlisteners) {
        unlisten();
      }
      if (wasRunning) {
        onSimProgressChangeRef.current?.(null);
        onSimCancelledRef.current?.();
        void cancelSim("chain").catch(() => {});
      }
      if (wasAutoEquipRunning) {
        void cancelSim("auto_equip").catch(() => {});
      }
    };
  }, [applySimEvent, releaseForegroundSlot, releaseAutoEquipForeground]);

  const chainRequest = useMemo<ChainRequest | null>(() => {
    if (!selectedTarget) return null;
    return {
      ...planGear(profile, nodeOverrides),
      target: selectedTarget,
      ...(rankingSelection && {
        target_skill_id: rankingSelection.skillId,
        steady_state_hours: rankingSelection.settings.steady_state_hours,
        use_bank_for_submaterials: rankingSelection.bankFirst && !effectiveSelfSupply && mode !== "MaxFromStock",
        ...(rankingSelection.settings.no_bank_consumables && !selfSupplySupported && mode !== "MaxFromStock" && {
          no_bank_consumables: true,
        }),
      }),
      fund_gp: settings && stableStringify(mode) === stableStringify(settings.mode)
        ? settings.fund_gp
        : mode === "AfkSchedule" || (typeof mode === "object" &&
          ("TargetQuantity" in mode || "TargetLevel" in mode || "TargetXp" in mode)),
      ...(effectiveSelfSupply && { no_bank_consumables: true }),
      self_supply_quantity: effectiveSelfSupply,
      mode,
      denominator,
      objective,
      preview_locked: previewLocked || isLocalPreview,
      progression_mode: progressionMode,
      keep_byproducts: keepByproducts,
      afk_schedule: settings?.afk_schedule ?? profile.afk_schedule,
      time_weather: profile.time_weather,
      stage1_trials: 150,
      stage2_trials: trialDepth,
    };
  }, [
    selectedTarget,
    profile,
    rankingSelection,
    settings,
    // An embedded AFK report belongs to the catalog used by its chain request.
    catalog,
    selfSupplySupported,
    effectiveSelfSupply,
    mode,
    denominator,
    objective,
    previewLocked,
    isLocalPreview,
    progressionMode,
    nodeOverrides,
    keepByproducts,
    trialDepth,
  ]);

  const roiProfile = useMemo(() => {
    const source = chainRequest?.profile ?? profile;
    const schedule = chainRequest?.afk_schedule ?? source.afk_schedule;
    const base = source.afk_schedule === schedule ? source : { ...source, afk_schedule: schedule };
    if (!chainRequest) return base;
    const root = visibleBundle?.request === chainRequest && !visibleBundle.isPrior ? visibleBundle.report.root : null;
    const rootKey = root?.node_path_key ?? rankingSelection?.nodeKey;
    const loadout = rootKey ? chainRequest.node_overrides?.[rootKey]?.loadout : null;
    const skill = root?.skill_id ?? rankingSelection?.skillId;
    return skill && loadout ? withRoiLoadout(base, chainRequest.target, skill, loadout) : base;
  }, [chainRequest, profile, visibleBundle, rankingSelection]);

  const options = useMemo<PlanOptions | null>(() => selectedTarget && ({
    target: selectedTarget, mode, progressionMode, objective, selfSupply: effectiveSelfSupply, nodeOverrides, keepByproducts
  }), [selectedTarget, mode, progressionMode, objective, effectiveSelfSupply, nodeOverrides, keepByproducts]);
  useEffect(() => {
    if (!rankingSelection && rememberPlan && options && catalog && !isLocalPreview) writePlan(profile.id, {
      ...options, loadoutFingerprint, view: subTab, baseline:pinnedBaseline, fingerprint:catalog.fingerprint?.melvor_base_md5 ?? "",
      denominator, previewLocked, trialDepth, automaticDepth,
    });
  }, [rankingSelection, rememberPlan, options, catalog, loadoutFingerprint, profile.id, pinnedBaseline, denominator, previewLocked, isLocalPreview, trialDepth, automaticDepth, subTab]);

  const reportMatchesRequest = Boolean(
    chainRequest !== null && visibleBundle?.request === chainRequest && !visibleBundle.isPrior,
  );

  const canPinReport = reportMatchesRequest && !isStage1Preview;

  const stopLocalSimState = useCallback(() => {
    if (settleTimer.current !== null) window.clearTimeout(settleTimer.current);
    settleTimer.current = null;
    activeLaunchCacheKeyRef.current = null;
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
    activeLaunchReqRef.current = null;
    isRunningRef.current = false;
    releaseForegroundSlot();
    setIsRunning(false);
    setLocalProgress(null);
    onSimProgressChangeRef.current?.(null);
  }, [releaseForegroundSlot]);

  const launchChainSim = useCallback(
    async (req: ChainRequest, opts?: { forceRefresh?: boolean; cacheKey?: string }) => {
      const reqTargetKey = chainTargetKey(req.target);
      const forceRefresh = Boolean(opts?.forceRefresh);
      if (forceRefresh && settleTimer.current !== null) {
        window.clearTimeout(settleTimer.current);
        settleTimer.current = null;
      }
      const cacheKey = opts?.cacheKey ?? buildChainCacheKey(req, catalogRef.current);
      const lookup = getCachedOrPriorChainReport(cacheKey, req.profile.id);
      if (!forceRefresh && lookup && !lookup.isPrior) {
        const hit = lookup.entry;
        const wasRunning = isRunningRef.current || inFlightLaunchRef.current;
        stopLocalSimState();
        setReportBundle({
          targetKey: reqTargetKey,
          request: req,
          report: hit.value,
          isStage1Preview: false,
        });
        setCachedFromAtMs(hit.savedAtMs);
        setSimErrorBundle(null);
        if (wasRunning) {
          void cancelSim("chain").catch(() => {});
        }
        return;
      }

      if (lookup) {
        setReportBundle({
          targetKey: reqTargetKey,
          request: req,
          report: lookup.entry.value,
          isPrior: lookup.isPrior,
          isStage1Preview: false,
        });
      }

      // Serialize overlapping startChainSim IPC invokes through a single-slot queue
      // so rapid edits never acquire backend begin_next_token() out-of-order.
      if (inFlightLaunchRef.current) {
        launchSeqRef.current += 1;
        queuedReqRef.current = { req, forceRefresh, cacheKey };
        activeLaunchTargetKeyRef.current = reqTargetKey;
        activeLaunchReqRef.current = req;
        isRunningRef.current = true;
        setIsRunning(true);
        setCachedFromAtMs(lookup ? lookup.entry.savedAtMs : null);
        setSimErrorBundle(null);
        setLocalProgress(null);
        onSimProgressChangeRef.current?.(null);
        return;
      }

      const seq = ++launchSeqRef.current;
      const cancelSnapshot = cancelOrUnmountSeqRef.current;
      inFlightLaunchRef.current = true;

      // Retire previous active job ID and buffer events for the incoming job while awaiting IPC
      if (activeJobIdRef.current !== null) {
        maxRetiredJobIdRef.current = Math.max(
          maxRetiredJobIdRef.current,
          activeJobIdRef.current,
        );
      }
      activeJobIdRef.current = null;
      activeLaunchTargetKeyRef.current = reqTargetKey;
      activeLaunchReqRef.current = req;
      activeLaunchCacheKeyRef.current = cacheKey;
      pendingLaunchRef.current = true;
      eventBufferRef.current.clear();
      isRunningRef.current = true;
      if (!foregroundReleaseRef.current) {
        foregroundReleaseRef.current = acquireForegroundSim();
      }
      setIsRunning(true);
      setCachedFromAtMs(lookup ? lookup.entry.savedAtMs : null);
      setSimErrorBundle(null);
      setLocalProgress(null);
      onSimProgressChangeRef.current?.(null);

      try {
        const started = await startChainSim(req);
        inFlightLaunchRef.current = false;

        if (isMountedRef.current && queuedReqRef.current !== null) {
          maxRetiredJobIdRef.current = Math.max(maxRetiredJobIdRef.current, started.job_id);
          eventBufferRef.current.clear();
          const queued = queuedReqRef.current;
          queuedReqRef.current = null;
          void launchChainSim(queued.req, { forceRefresh: queued.forceRefresh, cacheKey: queued.cacheKey });
          return;
        }

        const cancelledOrUnmounted =
          !isMountedRef.current || cancelOrUnmountSeqRef.current !== cancelSnapshot;
        if (cancelledOrUnmounted) {
          maxRetiredJobIdRef.current = Math.max(maxRetiredJobIdRef.current, started.job_id);
          eventBufferRef.current.clear();
          queuedReqRef.current = null;
          onSimCancelledRef.current?.();
          void cancelSim("chain").catch(() => {});
          return;
        }

        if (seq !== launchSeqRef.current) {
          maxRetiredJobIdRef.current = Math.max(maxRetiredJobIdRef.current, started.job_id);
          eventBufferRef.current.clear();
          return;
        }

        pendingLaunchRef.current = false;
        activeJobIdRef.current = started.job_id;

        const buffered = eventBufferRef.current.get(started.job_id) ?? [];
        eventBufferRef.current.clear();

        let reachedTerminal = false;
        let sawProgress = false;
        for (const ev of buffered) {
          const outcome = applySimEvent(ev, reqTargetKey, req);
          if (outcome === "terminal") {
            reachedTerminal = true;
            break;
          }
          if (outcome === "progress") sawProgress = true;
        }

        if (!reachedTerminal && !sawProgress) {
          onSimProgressChangeRef.current?.({
            channel: "chain",
            jobId: started.job_id,
            trialsCompleted: 0,
            trialsTotal: req.stage2_trials ?? 10000,
            fraction: 0,
            label: "Chain Sim",
          });
        }
      } catch (err) {
        inFlightLaunchRef.current = false;
        if (isMountedRef.current && queuedReqRef.current !== null) {
          const queued = queuedReqRef.current;
          queuedReqRef.current = null;
          void launchChainSim(queued.req, { forceRefresh: queued.forceRefresh, cacheKey: queued.cacheKey });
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
        isRunningRef.current = false;
        releaseForegroundSlot();
        setIsRunning(false);
        setLocalProgress(null);
        onSimProgressChangeRef.current?.(null);
        setSimErrorBundle({
          targetKey: reqTargetKey,
          message: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [applySimEvent, stopLocalSimState],
  );

  const catalogMd5 = catalog?.fingerprint?.melvor_base_md5 ?? null;

  const lastLaunchKey = useRef<string | null>(null);
  // Automatically simulate once Tauri listeners are bound and whenever chainRequest or catalog content changes
  useEffect(() => {
    if (!chainRequest) {
      const wasRunning = isRunningRef.current || inFlightLaunchRef.current;
      stopLocalSimState();
      setCachedFromAtMs(null);
      if (wasRunning) {
        onSimCancelledRef.current?.();
        void cancelSim("chain").catch(() => {});
      }
      return;
    }
    if (!listenersReady) return;
    const key = chainTargetKey(chainRequest.target);
    // First opens and cache hits stay instant. Collapse bursts of edits to
    // the same method before starting another paid chain search.
    const cacheKey = buildChainCacheKey(chainRequest, catalogRef.current);
    if (lastLaunchKey.current !== key ||
        getCachedOrPriorChainReport(cacheKey, chainRequest.profile.id)?.isPrior === false) {
      lastLaunchKey.current = key;
      void launchChainSim(chainRequest, { cacheKey });
      return;
    }
    settleTimer.current = window.setTimeout(() => {
      settleTimer.current = null;
      void launchChainSim(chainRequest, { cacheKey });
    }, 140);
    return () => {
      if (settleTimer.current !== null) window.clearTimeout(settleTimer.current);
      settleTimer.current = null;
    };
  }, [
    listenersReady,
    chainRequest,
    catalogMd5,
    launchChainSim,
    stopLocalSimState,
  ]);

  // Respond immediately when GlobalHeader's Cancel button is clicked
  useEffect(() => {
    if (cancelGeneration === prevCancelGenRef.current) return;
    prevCancelGenRef.current = cancelGeneration;
    stopLocalSimState();
    cancelActiveAutoEquip();
  }, [cancelGeneration, stopLocalSimState, cancelActiveAutoEquip]);

  const handleCancelActiveSim = useCallback(() => {
    stopLocalSimState();
    cancelActiveAutoEquip();
    onSimCancelledRef.current?.();
    void cancelSim("chain").catch(() => {});
  }, [stopLocalSimState, cancelActiveAutoEquip]);

  const updateNodeOverride = useCallback(
    (pathKey: string, updater: (prev: PlanNodeOverride) => PlanNodeOverride) => {
      setOverrideBundle((prev) => {
        const baseOverrides =
          prev.targetKey === currentTargetKey ? prev.nodeOverrides : {};
        const baseKeep =
          prev.targetKey === currentTargetKey ? prev.keepByproducts : [];
        const existing = baseOverrides[pathKey] ?? {};
        return {
          targetKey: currentTargetKey,
          nodeOverrides: {
            ...baseOverrides,
            [pathKey]: updater(existing),
          },
          keepByproducts: baseKeep,
        };
      });
    },
    [currentTargetKey],
  );

  const handleSwapSource = useCallback(
    (node: NodeReport, sourceId: string) => {
      updateNodeOverride(node.node_path_key, (prev) => ({
        ...prev,
        source_id: sourceId,
      }));
    },
    [updateNodeOverride],
  );

  const handleResetSourceOverride = useCallback(
    (nodePathKey: string) => {
      setOverrideBundle((prev) => {
        const baseOverrides =
          prev.targetKey === currentTargetKey ? prev.nodeOverrides : {};
        const baseKeep =
          prev.targetKey === currentTargetKey ? prev.keepByproducts : [];
        const existing = baseOverrides[nodePathKey];
        if (!existing || existing.source_id == null) return prev;
        const { source_id: _removed, ...rest } = existing;
        const nextOverrides = { ...baseOverrides };
        if (Object.keys(rest).length === 0) {
          delete nextOverrides[nodePathKey];
        } else {
          nextOverrides[nodePathKey] = rest;
        }
        return {
          targetKey: currentTargetKey,
          nodeOverrides: nextOverrides,
          keepByproducts: baseKeep,
        };
      });
    },
    [currentTargetKey],
  );

  const handleSavePreferredSource = useCallback(
    (itemId: string, sourceId: string, nodePathKey?: string) => {
      const isRemoving = profile.preferred_sources[itemId] === sourceId;
      const nextPreferred = { ...profile.preferred_sources };
      if (isRemoving) {
        delete nextPreferred[itemId];
      } else {
        nextPreferred[itemId] = sourceId;
      }
      const next: PlayerProfile = {
        ...profile,
        preferred_sources: nextPreferred,
      };
      onChangeProfile(next);

      if (!isRemoving) {
        setOverrideBundle((prev) => {
          if (prev.targetKey !== currentTargetKey) return prev;
          let changed = false;
          const nextOverrides: PlanOptions["nodeOverrides"] = {};
          for (const [k, entry] of Object.entries(prev.nodeOverrides)) {
            const matchesNode =
              (nodePathKey != null && k === nodePathKey) ||
              k === itemId ||
              k.endsWith(`/${itemId}`);
            if (matchesNode && entry.source_id != null) {
              changed = true;
              const { source_id: _removed, ...rest } = entry;
              if (Object.keys(rest).length > 0) {
                nextOverrides[k] = rest;
              }
            } else {
              nextOverrides[k] = entry;
            }
          }
          if (!changed) return prev;
          return {
            ...prev,
            nodeOverrides: nextOverrides,
          };
        });
      }

      const shortName = itemId.split(":").pop() ?? itemId;
      setPreferredNotice(
        isRemoving
          ? `Cleared preferred source for ${shortName}.`
          : `Saved preferred source for ${shortName}.`,
      );
    },
    [profile, onChangeProfile, currentTargetKey],
  );

  const handleToggleBankFirst = useCallback(
    (node: NodeReport, useBankFirst: boolean) => {
      updateNodeOverride(node.node_path_key, (prev) => ({
        ...prev,
        use_bank_first: useBankFirst,
      }));
    },
    [updateNodeOverride],
  );

  const handleChangeConsumableMode = useCallback(
    (node: NodeReport, itemId: string, depletionMode: DepletionMode) => {
      updateNodeOverride(node.node_path_key, (prev) => ({
        ...prev,
        consumable_modes: {
          ...(prev.consumable_modes ?? {}),
          [itemId]: depletionMode,
        },
      }));
    },
    [updateNodeOverride],
  );

  const handleToggleKeepByproduct = useCallback(
    (_node: NodeReport, byproductItemIds: string[], keep: boolean) => {
      setOverrideBundle((prev) => {
        const baseOverrides =
          prev.targetKey === currentTargetKey ? { ...prev.nodeOverrides } : {};
        const baseKeep = new Set(
          prev.targetKey === currentTargetKey ? prev.keepByproducts : [],
        );
        const globalKeep = profile.keep_items ?? [];
        for (const bid of byproductItemIds) {
          if (keep) {
            baseKeep.add(bid);
            baseOverrides[bid] = {
              ...(baseOverrides[bid] ?? {}),
              keep_byproduct: true,
            };
          } else {
            baseKeep.delete(bid);
            if (globalKeep.includes(bid)) {
              baseOverrides[bid] = {
                ...(baseOverrides[bid] ?? {}),
                keep_byproduct: false,
              };
            } else if (baseOverrides[bid]) {
              const { keep_byproduct: _removed, ...rest } = baseOverrides[bid];
              if (Object.keys(rest).length === 0) {
                delete baseOverrides[bid];
              } else {
                baseOverrides[bid] = rest;
              }
            }
          }
        }
        return {
          targetKey: currentTargetKey,
          nodeOverrides: baseOverrides,
          keepByproducts: Array.from(baseKeep),
        };
      });
    },
    [currentTargetKey, profile.keep_items],
  );

  const handleToggleDropKeep = useCallback(
    (itemId: string, keep: boolean) => {
      const globalKeep = profile.keep_items ?? [];
      setOverrideBundle((prev) => {
        const baseOverrides =
          prev.targetKey === currentTargetKey ? { ...prev.nodeOverrides } : {};
        const baseKeep = new Set(
          prev.targetKey === currentTargetKey ? prev.keepByproducts : [],
        );
        if (keep) {
          baseKeep.add(itemId);
          baseOverrides[itemId] = {
            ...(baseOverrides[itemId] ?? {}),
            keep_byproduct: true,
          };
        } else {
          baseKeep.delete(itemId);
          if (globalKeep.includes(itemId)) {
            baseOverrides[itemId] = {
              ...(baseOverrides[itemId] ?? {}),
              keep_byproduct: false,
            };
          } else if (baseOverrides[itemId]) {
            const { keep_byproduct: _removed, ...rest } = baseOverrides[itemId];
            if (Object.keys(rest).length === 0) {
              delete baseOverrides[itemId];
            } else {
              baseOverrides[itemId] = rest;
            }
          }
        }
        return {
          targetKey: currentTargetKey,
          nodeOverrides: baseOverrides,
          keepByproducts: Array.from(baseKeep),
        };
      });
    },
    [currentTargetKey, profile.keep_items],
  );

  const fishingActivityControls = useMemo(() => {
    if (
      !catalog ||
      !selectedTarget ||
      !("SkillAction" in selectedTarget) ||
      !("Fishing" in selectedTarget.SkillAction)
    ) {
      return null;
    }
    const { recipe_id, priority_product_id } = selectedTarget.SkillAction.Fishing;
    const recipe = catalog.recipes.find((r) => r.kind === "fishing" && r.id === recipe_id);
    const loc = recipe?.category
      ? catalog.fishing_locations?.find((l) => l.id === recipe.category)
      : null;
    const reqEval = evaluateRequirementsLocal(
      loc?.priority_requirements ?? [],
      profile,
      catalog,
    );
    const fishIds = catalog.fishing_priority_items?.[recipe_id] ?? [];
    const itemsById = new Map(catalog.items.map((it) => [it.id, it]));
    return {
      recipeId: recipe_id,
      priorityProductId: priority_product_id ?? "",
      priorityUnlocked: reqEval.unlocked,
      lockReason: reqEval.reasons.join(" · "),
      fishOptions: fishIds.map((id) => ({
        id,
        name: itemsById.get(id)?.display_name ?? id,
      })),
    };
  }, [catalog, selectedTarget, profile]);

  const huntingActivityControls = useMemo(() => {
    if (
      !catalog ||
      !selectedTarget ||
      !("SkillAction" in selectedTarget) ||
      !("Hunting" in selectedTarget.SkillAction)
    ) {
      return null;
    }
    const { animal_id } = selectedTarget.SkillAction.Hunting;
    const animal = catalog.hunting_animals.find((a) => a.id === animal_id);
    if (!animal) return null;
    const traplessEval = animal.enable_trapless
      ? evaluateRequirementsLocal(animal.trapless_requirements ?? [], profile, catalog)
      : { unlocked: false, reasons: [] };
    const rootKey =
      report?.root.node_path_key ??
      rankingSelection?.nodeKey ??
      Object.keys(nodeOverrides).find(
        (k) => !k.includes("/") && Boolean(nodeOverrides[k]?.loadout),
      ) ??
      animal_id;
    const huntingLoadout =
      chainRequest?.node_overrides?.[rootKey]?.loadout ??
      defaultHuntingLoadout(catalog, chainRequest?.profile ?? profile, animal_id);
    const bankQtys = profile.owned_pool.bank_quantities;
    const consQtys = profile.owned_pool.consumable_quantities;
    const compatibleTraps = animal.trap_type
      ? catalog.items
          .filter((it) => it.is_hunting_trap && it.hunting_trap_type === animal.trap_type)
          .map((it) => ({
            id: it.id,
            name: it.display_name,
            qty: consQtys[it.id] ?? bankQtys[it.id] ?? 0,
          }))
          .sort((a, b) => b.qty - a.qty || a.name.localeCompare(b.name))
      : [];
    const preferredBaitName = animal.preferred_bait
      ? (catalog.items.find((it) => it.id === animal.preferred_bait)?.display_name ??
        animal.preferred_bait)
      : null;
    return {
      animal,
      rootKey,
      huntingLoadout,
      traplessEnabled: Boolean(huntingLoadout.trapless_enabled),
      traplessUnlocked: animal.enable_trapless && traplessEval.unlocked,
      traplessLockReason: animal.enable_trapless
        ? traplessEval.reasons.join(" · ")
        : "Not supported for this animal",
      activeTrapId: huntingLoadout?.trap?.enabled ? huntingLoadout.trap.item_id : "",
      compatibleTraps,
      preferredBaitName,
      preferredBaitQty: animal.preferred_bait
        ? (consQtys[animal.preferred_bait] ?? bankQtys[animal.preferred_bait] ?? 0)
        : 0,
    };
  }, [
    catalog,
    selectedTarget,
    profile,
    chainRequest,
    report?.root.node_path_key,
    rankingSelection?.nodeKey,
    nodeOverrides,
  ]);

  const handleUpdateHuntingSetup = useCallback(
    (patch: { trapless?: boolean; trapItemId?: string }) => {
      if (!huntingActivityControls) return;
      const { animal, rootKey, huntingLoadout: prevLoadout } = huntingActivityControls;
      const nextLoadout = { ...prevLoadout };
      if (patch.trapless !== undefined) {
        nextLoadout.trapless_enabled = patch.trapless;
        if (patch.trapless) {
          nextLoadout.trap = null;
        }
      }
      if (patch.trapItemId !== undefined) {
        if (!patch.trapItemId) {
          nextLoadout.trap = null;
        } else {
          nextLoadout.trapless_enabled = false;
          nextLoadout.trap = {
            item_id: patch.trapItemId,
            depletion_mode: prevLoadout.trap?.depletion_mode ?? "Deplete",
            quantity_override: null,
            enabled: true,
          };
        }
      }
      // An explicit Auto Equip or ranked root owns its kit, including its
      // other equipment. Adjust that pin without copying it onto the profile.
      if (nodeOverrides[rootKey]?.loadout) {
        updateNodeOverride(rootKey, (prev) => ({ ...prev, loadout: nextLoadout }));
        return;
      }
      onChangeProfile({
        ...profile,
        hunting_selected_animal: animal.id,
        hunting_animal_configs: {
          ...profile.hunting_animal_configs,
          [animal.id]: {
            selected_trap: nextLoadout.trap?.enabled ? nextLoadout.trap.item_id : null,
            use_bait: !!nextLoadout.bait?.enabled && nextLoadout.bait.item_id === animal.preferred_bait,
            trapless_enabled: !!nextLoadout.trapless_enabled,
          },
        },
        skill_loadouts: {
          ...profile.skill_loadouts,
          "MelvorBase:Hunting": nextLoadout,
        },
      });
    },
    [profile, onChangeProfile, huntingActivityControls, nodeOverrides, updateNodeOverride],
  );

  const artisanRewardModeControls = useMemo(() => {
    if (
      !catalog ||
      !selectedTarget ||
      !("SkillAction" in selectedTarget) ||
      !("Artisan" in selectedTarget.SkillAction)
    ) {
      return null;
    }
    const { skill_id, recipe_id, alternative_reward_mode_id } =
      selectedTarget.SkillAction.Artisan;
    const matchingModes = artisanModesForRecipe(catalog, skill_id, recipe_id);
    if (matchingModes.length === 0) return null;
    return {
      skillId: skill_id,
      recipeId: recipe_id,
      activeModeId: alternative_reward_mode_id ?? "",
      modes: matchingModes.map((m) => {
        const evalReq = evaluateRequirementsLocal(m.unlock_requirements, profile, catalog);
        return {
          id: m.id,
          displayName: m.display_name,
          unlocked: evalReq.unlocked,
          lockReason: evalReq.reasons.join(" · "),
        };
      }),
    };
  }, [catalog, selectedTarget, profile]);

  const handleAutoEquipNode = useCallback(
    async (node: NodeReport) => {
      if (!chainRequest) return;
      const target = sourceKindToAutoEquipTarget(node, catalog, chainRequest.target);
      if (!target) return;
      const seq = ++autoEquipSeqRef.current;
      autoEquipRunningRef.current = true;
      const prevRelease = autoEquipForegroundReleaseRef.current;
      const releaseFg = acquireForegroundSim();
      autoEquipForegroundReleaseRef.current = releaseFg;
      prevRelease?.();
      setSavingAutoEquip(false);
      const reqTargetKey = chainTargetKey(chainRequest.target);
      const combatTarget = sourceKindToCombatTarget(node.source_kind, catalog);
      const enemyId =
        combatTarget && "Enemy" in combatTarget
          ? combatTarget.Enemy
          : combatTarget && "EnemyInArea" in combatTarget
            ? combatTarget.EnemyInArea.enemy_id
            : null;
      setAutoEquippingPathKey(node.node_path_key);
      setSimErrorBundle(null);
      try {
        const isCombat = combatTarget !== null;
        let goal: AutoEquipGoal = "MaxXpPerHr";
        if (isCombat && objective !== "TrueNetGpPerHr") {
          goal = "BestCombatSafeAutoEat";
        } else if (objective === "TrueNetGpPerHr") {
          goal = "MaxNetGpPerHr";
        } else if (objective === "FastestTime") {
          goal = "FastestActionSpeed";
        }
        const result = await runAutoEquip({
          profile,
          target,
          goal,
          include_consumables: false,
        });
        if (
          !isMountedRef.current ||
          seq !== autoEquipSeqRef.current ||
          reqTargetKey !== activeTargetKeyRef.current
        ) {
          return;
        }
        setAutoEquippingPathKey(null);
        setAutoEquipBanner({
          nodeLabel: node.display_name,
          nodePathKey: node.node_path_key,
          enemyId,
          result,
        });
        updateNodeOverride(node.node_path_key, ({ rankedSkillId: _skill, ...prev }) => ({
          ...prev,
          loadout: result.recommended_loadout,
        }));
      } catch (err) {
        if (
          !isMountedRef.current ||
          seq !== autoEquipSeqRef.current ||
          reqTargetKey !== activeTargetKeyRef.current
        ) {
          return;
        }
        setAutoEquippingPathKey(null);
        const msg = err instanceof Error ? err.message : String(err);
        if (/cancelled/i.test(msg)) return;
        setSimErrorBundle({
          targetKey: reqTargetKey,
          message: msg,
        });
      } finally {
        releaseFg();
        if (autoEquipForegroundReleaseRef.current === releaseFg) {
          autoEquipForegroundReleaseRef.current = null;
        }
        if (seq === autoEquipSeqRef.current) {
          autoEquipRunningRef.current = false;
        }
      }
    },
    [chainRequest, catalog, objective, profile, updateNodeOverride],
  );

  const handleSaveAutoEquipToProfile = useCallback(async () => {
    if (!autoEquipBanner || savingAutoEquip) return;
    const { nodePathKey, enemyId, result } = autoEquipBanner;
    const { skill_id, recommended_loadout } = result;
    const hasEnemyOverride = Boolean(
      enemyId && profile.slayer_preferences.enemy_loadouts[enemyId],
    );
    const next: PlayerProfile =
      hasEnemyOverride && enemyId
        ? {
            ...profile,
            slayer_preferences: {
              ...profile.slayer_preferences,
              enemy_loadouts: {
                ...profile.slayer_preferences.enemy_loadouts,
                [enemyId]: recommended_loadout,
              },
            },
          }
        : syncLegacyEquippedMirrors(
            {
              ...profile,
              skill_loadouts: {
                ...profile.skill_loadouts,
                [skill_id]: recommended_loadout,
              },
            },
            profile,
          );
    const seq = autoEquipSeqRef.current;
    setSavingAutoEquip(true);
    try {
      await onSaveProfile(next);
      if (!isMountedRef.current || seq !== autoEquipSeqRef.current) return;
      onChangeProfile(next);
      setOverrideBundle((prev) => {
        if (prev.targetKey !== currentTargetKey) return prev;
        const existing = prev.nodeOverrides[nodePathKey];
        if (!existing || existing.loadout == null) return prev;
        const { loadout: _removed, rankedSkillId: _skill, ...rest } = existing;
        const nextOverrides = { ...prev.nodeOverrides };
        if (Object.keys(rest).length === 0) {
          delete nextOverrides[nodePathKey];
        } else {
          nextOverrides[nodePathKey] = rest;
        }
        return {
          ...prev,
          nodeOverrides: nextOverrides,
        };
      });
      setAutoEquipBanner(null);
    } catch {
      // Keep profile unchanged and banner visible on failure; error surfaced via parent status notice
    } finally {
      if (isMountedRef.current && seq === autoEquipSeqRef.current) {
        setSavingAutoEquip(false);
      }
    }
  }, [
    autoEquipBanner,
    savingAutoEquip,
    profile,
    onChangeProfile,
    onSaveProfile,
    currentTargetKey,
  ]);

  const handleInspectNodeStats = useCallback((node: NodeReport) => {
    setInspectedNodePathKey(node.node_path_key);
    setStatInspectorOpen(true);
  }, []);

  const allNodes = useMemo(
    () => (report ? flattenNodeTree(report.root) : []),
    [report],
  );
  const inspectedNode = useMemo(() => {
    if (!report) return null;
    if (!inspectedNodePathKey) return report.root;
    return allNodes.find((n) => n.node_path_key === inspectedNodePathKey) ?? report.root;
  }, [report, allNodes, inspectedNodePathKey]);

  // Count deduplicated unmodeled schema + node modifier warnings
  const warningCount = useMemo(() => {
    const seen = new Set<string>();
    const addList = (list?: Array<{ kind: string; path: string; key: string }>) => {
      for (const w of list ?? []) {
        seen.add(`${w.kind}|${w.path}|${w.key}`);
      }
    };
    addList(catalog?.unmodeled_schema_warnings);
    addList(syncStatus?.unmodeled_schema_warnings);
    for (const n of allNodes) {
      addList(n.stat_breakdown?.unmodeled_modifiers);
    }
    return seen.size;
  }, [catalog?.unmodeled_schema_warnings, syncStatus?.unmodeled_schema_warnings, allNodes]);

  const activeModeSkillId = useMemo(() => {
    if (typeof mode === "object" && "TargetLevel" in mode) return mode.TargetLevel.skill_id;
    if (typeof mode === "object" && "TargetXp" in mode) return mode.TargetXp.skill_id;
    return null;
  }, [mode]);

  const activeModeSkillName = useMemo(() => {
    if (!activeModeSkillId) return null;
    return (
      catalog?.skills.find((s) => s.id === activeModeSkillId)?.display_name ??
      activeModeSkillId.replace(/^[^:]+:/, "")
    );
  }, [catalog, activeModeSkillId]);

  const quickPickTargets = useMemo(() => {
    if (!catalog) return [];
    type QuickPick = {
      key: string;
      label: string;
      subtitle: string;
      iconUrl: string | null;
      target: ChainTarget;
      reqLevel: number;
      skillId: string;
    };

    if (activeModeSkillId) {
      const skillDto = catalog.skills.find((s) => s.id === activeModeSkillId);
      if (activeModeSkillId === "MelvorBase:Slayer") {
        const picks: QuickPick[] = [];
        for (const m of catalog.slayer_masters) {
          if (isTier1DisabledEntity(m.id, m.display_name)) continue;
          const evalReq = evaluateRequirementsLocal(m.unlock_requirements, profile, catalog);
          if (!previewLocked && !evalReq.unlocked) continue;
          picks.push({
            key: `slayer:${m.id}`,
            label: m.display_name,
            subtitle: "Slayer Master",
            iconUrl: m.icon_url,
            target: { Combat: { SlayerMaster: m.id } },
            reqLevel: skillRequirementLevel(m.unlock_requirements, activeModeSkillId),
            skillId: activeModeSkillId,
          });
        }
        return picks.sort((a, b) => b.reqLevel - a.reqLevel).slice(0, 12);
      }

      if (skillDto?.is_combat || activeModeSkillId === "MelvorBase:Combat") {
        const combatAreaMap = new Map((catalog.combat_areas ?? []).map((a) => [a.id, a]));
        const picks: QuickPick[] = [];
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
          if (!previewLocked && !evalReq.unlocked) continue;
          const maxLv = Math.max(1, ...Object.values(e.levels));
          picks.push({
            key: `enemy:${e.id}`,
            label: e.display_name,
            subtitle: `Lv ${maxLv} Enemy`,
            iconUrl: e.icon_url,
            target: chosenArea
              ? { Combat: { EnemyInArea: { enemy_id: e.id, area_id: chosenArea.id } } }
              : { Combat: { Enemy: e.id } },
            reqLevel: maxLv,
            skillId: activeModeSkillId,
          });
        }
        return picks.sort((a, b) => a.reqLevel - b.reqLevel).slice(0, 12);
      }

      const matching: QuickPick[] = [];
      for (const r of catalog.recipes) {
        if (r.skill_id !== activeModeSkillId) continue;
        if (isTier1DisabledEntity(r.id, r.display_name, r.category)) continue;
        const evalReq = evaluateRequirementsLocal(r.requirements, profile, catalog);
        if (!previewLocked && !evalReq.unlocked) continue;
        const reqLevel = skillRequirementLevel(r.requirements, activeModeSkillId);
        matching.push({
          key: `${r.skill_id}:${r.id}`,
          label: r.display_name,
          subtitle: reqLevel > 1 ? `Lv ${reqLevel}` : (skillDto?.display_name ?? r.kind),
          iconUrl: r.icon_url,
          target: r.target,
          reqLevel,
          skillId: r.skill_id,
        });
      }
      return matching
        .sort((a, b) => b.reqLevel - a.reqLevel || a.label.localeCompare(b.label))
        .slice(0, 12);
    }

    // Diverse cross-skill quick picks (highest unlocked activity per skill, up to 10 skills)
    const bestBySkill = new Map<string, QuickPick>();
    for (const r of catalog.recipes) {
      if (isTier1DisabledEntity(r.id, r.display_name, r.category)) continue;
      const evalReq = evaluateRequirementsLocal(r.requirements, profile, catalog);
      if (!previewLocked && !evalReq.unlocked) continue;
      const reqLevel = skillRequirementLevel(r.requirements, r.skill_id);
      const existing = bestBySkill.get(r.skill_id);
      if (!existing || reqLevel > existing.reqLevel) {
        const skillName =
          catalog.skills.find((s) => s.id === r.skill_id)?.display_name ?? r.kind;
        bestBySkill.set(r.skill_id, {
          key: `${r.skill_id}:${r.id}`,
          label: r.display_name,
          subtitle: skillName,
          iconUrl: r.icon_url,
          target: r.target,
          reqLevel,
          skillId: r.skill_id,
        });
      }
    }
    return Array.from(bestBySkill.values()).slice(0, 10);
  }, [catalog, profile, previewLocked, activeModeSkillId]);

  const handleSubTabKeyDown = (e: React.KeyboardEvent, idx: number) => {
    let nextIdx: number | null = null;
    if (e.key === "ArrowRight") {
      nextIdx = (idx + 1) % SUB_TABS.length;
    } else if (e.key === "ArrowLeft") {
      nextIdx = (idx - 1 + SUB_TABS.length) % SUB_TABS.length;
    } else if (e.key === "Home") {
      nextIdx = 0;
    } else if (e.key === "End") {
      nextIdx = SUB_TABS.length - 1;
    }
    if (nextIdx !== null) {
      e.preventDefault();
      const nextId = SUB_TABS[nextIdx].id;
      setSubTab(nextId);
      subTabRefs.current[nextId]?.focus();
    }
  };

  const targetMeta = useMemo(
    () => describeChainTarget(selectedTarget, catalog),
    [selectedTarget, catalog],
  );

  const pin = () => {
    if (report && options && canPinReport) setPinnedBaseline({label:targetMeta.label, report, options});
  };
  const restore = (prev: PlanOptions) => {
    onSelectSkillId?.(null);
    onSelectTarget(prev.target);
    handleChangeMode(prev.mode);
    handleChangeObjective(prev.objective);
    setSelfSupply(prev.selfSupply);
    setProgressionMode(prev.progressionMode);
    setOverrideBundle({targetKey:chainTargetKey(prev.target), nodeOverrides:prev.nodeOverrides, keepByproducts:prev.keepByproducts});
    setPinnedBaseline(null);
  };
  const selectRecipe = useCallback((next: ChainTarget) => {
    setAutoEquipBanner(null);
    setShowOptions(false);
    setShowMastery(false);
    setShowDetails(false);
    setSubTab("tree");
    if (chainTargetKey(next)!==currentTargetKey) onSelectTarget(next);
  }, [currentTargetKey, onSelectTarget]);
  const Table = companion && !showDetails ? PlanTable : SupplyTreeTable;
  const recipeSkill = recipeForTarget(selectedTarget, catalog)?.skill_id;
  const currentSkill = report?.root.skill_id ?? recipeSkill ?? null;
  const skillId = activeSkillId ?? currentSkill ?? (catalog && defaultSkill(catalog, profile.id));
  const activeSkill = catalog?.skills.find(s => s.id === skillId);
  const recommendedId = Object.values(nodeOverrides).find(node => node.loadout && node.rankedSkillId)?.rankedSkillId;
  const recommendedSkill = recommendedId && (
    catalog?.skills.find(s => s.id === recommendedId)?.display_name ?? recommendedId.split(":").pop()
  );
  const skillLevel = (skillId && profile.skills[skillId]?.level) || 1;
  const levelGoal = Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(skillLevel + 1, (skillId && goals[skillId]) || 0));
  const training = companion && !selectedTarget;
  const lastPlan = useMemo(() => training && rememberPlan && catalog ? readPlan(profile.id, catalog, loadoutFingerprint) : null,
    [training, rememberPlan, profile.id, catalog, loadoutFingerprint]);
  const browseSkill = (id: string) => {
    if (selectedTarget) onSelectTarget(null);
    onSelectSkillId?.(id);
    try { localStorage.setItem("mi2.training.skill." + profile.id, id); } catch { /* optional */ }
    setShowMastery(false);
    setShowOptions(false);
    setShowDetails(false);
    setSubTab("tree");
    setPinnedBaseline(null);
    setOverrideBundle({targetKey:null, nodeOverrides:{}, keepByproducts:[]});
    document.scrollingElement?.scrollTo?.(0, 0);
  };
  const titles = {tree:"Supply chain",dag:"Flow map",afk:"AFK schedule",roi:"Upgrades"};
  const openMasteryTarget = useCallback((target: ChainTarget) => {
    setAutoEquipBanner(null);
    onSelectTarget(target);
  }, [onSelectTarget]);

  const renderWidget = (widgetId: CalcWidgetId) => {

    if (widgetId === "methods") {
      return (
        <SkillMethodsWidget
          catalog={catalog}
          profile={profile}
          previewLocked={previewLocked}
          activeSkillId={activeSkillId ?? (companion ? currentSkill : null)}
          onSelectSkillId={onSelectSkillId}
          selectedTarget={selectedTarget}
          useBankStock={!chainRequest?.no_bank_consumables}
          onSelectTarget={(nextTarget, locked, row) => {
            setLockedPreview(locked && !defaultPreviewLocked ? nextTarget : null);
            setAutoEquipBanner(null);
            if (row) {
              const quote = rankingSelectionFor(row, {
                mode: "SteadyState", objective: "EffectiveTargetXpPerHr", denominator: "WallClockMax",
                progression_mode: "Dynamic", afk_schedule: "Continuous", steady_state_hours: 24,
                preview_locked: previewLocked || !!locked, fund_gp: false,
                no_bank_consumables: chainRequest?.no_bank_consumables,
              });
              setMode(quote.settings.mode);
              setObjective(quote.settings.objective);
              setProgressionMode(quote.settings.progression_mode);
              setSelfSupply(Boolean(quote.settings.no_bank_consumables));
              setOverrideBundle({
                targetKey: chainTargetKey(nextTarget),
                nodeOverrides: rankedGear(nextTarget, row.skill_id, row.loadout_node_key, row.recommended_loadout),
                keepByproducts: [],
              });
              selectTarget(nextTarget, quote);
            } else {
              onSelectTarget(nextTarget);
            }
          }}
          mode={mode}
          onChangeMode={handleChangeMode}
          objective={objective}
          report={reportMatchesRequest ? report : null}
          onOpenRankingsForSkill={onOpenRankingsForSkill}
          onOpenSeedFinder={onOpenSeedFinder}
        />
      );
    }

    if (widgetId === "mastery") {
      return (
        <MasteryRushPanel
          catalog={catalog}
          profile={profile}
          lockedSkillId={activeSkillId ?? activeModeSkillId}
          compact
          onOpenTargetInCalculator={openMasteryTarget}
        />
      );
    }

    if (widgetId === "chain") {
      if (!selectedTarget) {
        return (
          <div className="p-6 text-center">
            <Target
              className="mx-auto mb-3 h-8 w-8 text-[var(--mi2-gold)]"
              aria-hidden="true"
            />
            <h2 className="text-base font-bold text-[var(--mi2-text)]">
              Choose a Supply-Chain Target to Simulate
            </h2>
            <p className="mx-auto mt-1.5 max-w-md text-xs text-[var(--mi2-text-muted)]">
              Click any method in the Skill Methods table or search above to solve its full
              recursive supply chain, compare alternative sources with live deltas, and
              optimize AFK check-in blocks.
            </p>

            {activeModeSkillId && activeModeSkillName && onOpenRankingsForSkill && (
              <div className="mt-4 flex flex-col items-center gap-2">
                <button
                  type="button"
                  onClick={() => onOpenRankingsForSkill(activeModeSkillId, objective)}
                  className="mi2-btn-gold inline-flex items-center gap-2 rounded-lg px-4 py-2 text-xs font-semibold shadow-sm"
                >
                  <Trophy className="h-3.5 w-3.5" aria-hidden="true" />
                  Find Best {activeModeSkillName} Method in Rankings
                </button>
                <p className="text-[11px] text-[var(--mi2-text-muted)]">
                  Or pick an unlocked {activeModeSkillName} activity below:
                </p>
              </div>
            )}

            {quickPickTargets.length > 0 && (
              <div className="mx-auto mt-4 max-w-2xl">
                <div className="mb-2 text-[10.5px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
                  {activeModeSkillName
                    ? `Quick-Start Unlocked ${activeModeSkillName} Activities`
                    : "Quick-Start Unlocked Activities"}
                </div>
                <div className="flex flex-wrap justify-center gap-2">
                  {quickPickTargets.map((pick) => (
                    <button
                      key={pick.key}
                      type="button"
                      onClick={() => onSelectTarget(pick.target)}
                      className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1.5 text-xs font-medium text-[var(--mi2-text)] transition hover:border-[var(--mi2-gold-border)] hover:bg-[var(--mi2-surface-hover)]"
                    >
                      <GameIcon
                        iconUrl={pick.iconUrl}
                        label={pick.label}
                        size={18}
                        decorative
                        className="mi2-sprite"
                      />
                      <span>{pick.label}</span>
                      <span className="text-[10px] text-[var(--mi2-text-dim)]">
                        ({pick.subtitle})
                      </span>
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        );
      }

      return (
        <div className="flex flex-col">
          {/* Sub-View Tabs (Supply Tree | DAG Graph | AFK Timeline) */}
          <div className="chain-nav flex flex-wrap items-center justify-between gap-2 border-b border-[var(--mi2-border)] bg-[var(--mi2-rail)]/70 px-3 pt-2">
            <div
              role="tablist"
              aria-label="Supply-chain workspace views"
              className="flex items-center gap-1 overflow-x-auto"
            >
              {SUB_TABS.map((tab, idx) => {
                const Icon = tab.icon;
                const selected = subTab === tab.id;
                return (
                  <button
                    key={tab.id}
                    ref={(el) => {
                      subTabRefs.current[tab.id] = el;
                    }}
                    type="button"
                    role="tab"
                    id={`calc-subtab-${tab.id}`}
                    tabIndex={selected ? 0 : -1}
                    aria-selected={selected}
                    onKeyDown={(e) => handleSubTabKeyDown(e, idx)}
                    onClick={() => setSubTab(tab.id)}
                    className={`mi2-subtab relative inline-flex shrink-0 items-center gap-1.5 px-3 py-2 text-xs font-semibold transition ${
                      selected
                        ? "text-[#f5d388]"
                        : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                    }`}
                  >
                    {!companion && <Icon className="h-3.5 w-3.5" aria-hidden="true" />}
                    <span>{companion ? titles[tab.id] : tab.label}</span>
                  </button>
                );
              })}
            </div>

            {companion ? <div className="chain-actions">
              <button disabled={!report} onClick={()=>setHistogramOpen(true)}>Outcomes</button>
              <button className="forge-btn" disabled={!canPinReport} onClick={pin}><Pin size={14}/>{pinnedBaseline ? "Replace baseline" : "Pin baseline"}</button>
            </div> : <div className="flex items-center gap-1.5 pb-1.5 text-[11px] text-[var(--mi2-text-muted)]">
              <GameIcon
                iconUrl={targetMeta.iconUrl}
                label={targetMeta.label}
                size={16}
                decorative
                className="mi2-sprite"
              />
              <span className="max-w-[180px] truncate font-medium text-[var(--mi2-text)]">
                {targetMeta.label}
              </span>
            </div>}
          </div>

          <div className={companion && subTab==="tree" && !showDetails ? "" : "p-3.5"}>
            {companion && isRunning && !report && <p className="plan-warning">Calculating supply chain…</p>}
            {!report && !isRunning && !simError && (
              <div className="rounded-xl border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/60 p-8 text-center text-xs text-[var(--mi2-text-muted)]">
                <Sparkles
                  className="mx-auto mb-2 h-6 w-6 text-[var(--mi2-gold)]"
                  aria-hidden="true"
                />
                Click Simulate to evaluate this supply chain.
              </div>
            )}

            {subTab === "tree" && report && chainRequest && (
              <div role="tabpanel" aria-labelledby="calc-subtab-tree">
                <Table
                  report={report}
                  chainRequest={chainRequest}
                  catalog={catalog}
                  profile={profile}
                  previewLocked={previewLocked || isLocalPreview}
                  reportMatchesRequest={reportMatchesRequest}
                  nodeOverrides={nodeOverrides}
                  keepByproducts={keepByproducts}
                  autoEquippingPathKey={autoEquippingPathKey}
                  onSwapSource={(node,id)=>{ if (companion && !pinnedBaseline) pin(); handleSwapSource(node,id); }}
                  onResetSourceOverride={handleResetSourceOverride}
                  onSavePreferredSource={handleSavePreferredSource}
                  onToggleBankFirst={(node,use)=>{ if (companion && !pinnedBaseline) pin(); handleToggleBankFirst(node,use); }}
                  onChangeConsumableMode={handleChangeConsumableMode}
                  onToggleKeepByproduct={handleToggleKeepByproduct}
                  onToggleDropKeep={handleToggleDropKeep}
                  onToggleGlobalKeepItem={onToggleGlobalKeepItem}
                  onAutoEquipNode={(node) => void handleAutoEquipNode(node)}
                  onInspectNodeStats={handleInspectNodeStats}
                  onOpenCombatLab={onOpenCombatLab}
                />
              </div>
            )}

            {subTab === "dag" && report && chainRequest && (
              <div role="tabpanel" aria-labelledby="calc-subtab-dag">
                <DagGraphTab
                  report={report}
                  chainRequest={chainRequest}
                  catalog={catalog}
                  profile={profile}
                  previewLocked={previewLocked || isLocalPreview}
                  onSwapSource={(node,id)=>{ if (companion && !pinnedBaseline) pin(); handleSwapSource(node,id); }}
                  onResetSourceOverride={handleResetSourceOverride}
                  onSavePreferredSource={handleSavePreferredSource}
                  onInspectNodeStats={handleInspectNodeStats}
                  onOpenCombatLab={onOpenCombatLab}
                />
              </div>
            )}

            {subTab === "afk" && (
              <div role="tabpanel" aria-labelledby="calc-subtab-afk">
                <AfkTimelineTab
                  chainRequest={chainRequest}
                  report={reportMatchesRequest ? report : null}
                  profile={profile}
                  catalog={catalog}
                  isChainRunning={isRunning}
                  onOpenAfkScheduleModal={onOpenAfkSchedule}
                />
              </div>
            )}

            {subTab === "roi" && (
              <div role="tabpanel" aria-labelledby="calc-subtab-roi">
                <UpgradeRoiWidget
                  catalog={catalog}
                  profile={roiProfile}
                  useBankStock={!chainRequest?.no_bank_consumables}
                  target={selectedTarget}
                  objective={objective}
                />
              </div>
            )}
          </div>
        </div>
      );
    }

    if (widgetId === "roi") {
      return (
        <UpgradeRoiWidget
          catalog={catalog}
          profile={roiProfile}
          useBankStock={!chainRequest?.no_bank_consumables}
          target={selectedTarget}
          objective={objective}
        />
      );
    }

    if (widgetId === "afk") {
      return (
        <div className="p-3.5">
          <div className="mb-3 flex items-center justify-between border-b border-[var(--mi2-border)] pb-2">
            <div className="flex items-center gap-2">
              <CalendarClock className="h-4 w-4 text-[var(--mi2-gold)]" aria-hidden="true" />
              <h2 className="text-[13.5px] font-semibold text-[var(--mi2-text)]">
                24h AFK Cycle
              </h2>
            </div>
          </div>
          {selectedTarget ? (
            <AfkTimelineTab
              chainRequest={chainRequest}
              report={reportMatchesRequest ? report : null}
              profile={profile}
              catalog={catalog}
              isChainRunning={isRunning}
              onOpenAfkScheduleModal={onOpenAfkSchedule}
            />
          ) : (
            <div className="py-6 text-center text-xs text-[var(--mi2-text-muted)]">
              Select any method to auto-balance its 24h AFK check-in schedule.
            </div>
          )}
        </div>
      );
    }

    if (widgetId === "gear") {
      return (
        <GearBuffsWidget
          catalog={catalog}
          profile={profile}
          activeSkillId={activeSkillId ?? (companion ? currentSkill : null)}
          report={report}
          autoEquippingPathKey={autoEquippingPathKey}
          onAutoEquipNode={(node) => void handleAutoEquipNode(node)}
          onInspectNodeStats={handleInspectNodeStats}
        />
      );
    }

    if (widgetId === "dag") {
      return (
        <div className="p-3.5">
          <div className="mb-3 flex items-center gap-2 border-b border-[var(--mi2-border)] pb-2">
            <GitFork className="h-4 w-4 text-[var(--mi2-gold)]" aria-hidden="true" />
            <h2 className="text-[13.5px] font-semibold text-[var(--mi2-text)]">
              Supply-Chain DAG Graph
            </h2>
          </div>
          {report && chainRequest ? (
            <DagGraphTab
              report={report}
              chainRequest={chainRequest}
              catalog={catalog}
              profile={profile}
              previewLocked={previewLocked || isLocalPreview}
              onSwapSource={(node,id)=>{ if (companion && !pinnedBaseline) pin(); handleSwapSource(node,id); }}
              onResetSourceOverride={handleResetSourceOverride}
              onSavePreferredSource={handleSavePreferredSource}
              onInspectNodeStats={handleInspectNodeStats}
              onOpenCombatLab={onOpenCombatLab}
            />
          ) : (
            <div className="py-6 text-center text-xs text-[var(--mi2-text-muted)]">
              Select any method to inspect its interactive dependency graph.
            </div>
          )}
        </div>
      );
    }

    if (widgetId === "histogram") {
      return (
        <div className="p-4 space-y-3">
          <div className="flex items-center justify-between border-b border-[var(--mi2-border)] pb-2.5">
            <div className="flex items-center gap-2">
              <GameIcon
                iconUrl={getGameUiIcon(catalog, "completion")}
                label="Monte Carlo Spread"
                size={20}
                decorative
                className="mi2-sprite"
              />
              <h2 className="text-[13.5px] font-semibold text-[var(--mi2-text)]">
                Monte Carlo Spread (P10 / P50 / P90)
              </h2>
            </div>
            {report && (
              <button
                type="button"
                onClick={() => setHistogramOpen(true)}
                className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface-elevated)] px-2.5 py-1 text-[11px] font-medium text-[var(--mi2-text)] hover:bg-[var(--mi2-surface-hover)]"
              >
                Full Ledger
              </button>
            )}
          </div>
          {report ? (
            <div className="grid grid-cols-3 gap-2 text-xs">
              <div className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/70 p-2.5">
                <div className="text-[10px] text-[var(--mi2-text-dim)]">P10 (Unlucky)</div>
                <div className="mi2-mono mt-0.5 font-semibold text-[var(--mi2-text-muted)]">
                  {formatCompact(report.target_xp_per_hr_dist.p10)} XP/hr
                </div>
                <div className="mi2-mono text-[10.5px] text-[var(--mi2-gold)]">
                  {formatGp(report.net_gp_per_hr_dist.p10)}/hr
                </div>
              </div>
              <div className="rounded-lg border border-[var(--mi2-gold-border)]/50 bg-[var(--mi2-bg)]/70 p-2.5">
                <div className="text-[10px] text-[#f5d388]">P50 (Median)</div>
                <div className="mi2-mono mt-0.5 font-semibold text-[var(--mi2-text)]">
                  {formatCompact(report.target_xp_per_hr_dist.p50)} XP/hr
                </div>
                <div className="mi2-mono text-[10.5px] text-[var(--mi2-gold)]">
                  {formatGp(report.net_gp_per_hr_dist.p50)}/hr
                </div>
              </div>
              <div className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/70 p-2.5">
                <div className="text-[10px] text-[var(--mi2-text-dim)]">P90 (Lucky)</div>
                <div className="mi2-mono mt-0.5 font-semibold text-[var(--mi2-emerald)]">
                  {formatCompact(report.target_xp_per_hr_dist.p90)} XP/hr
                </div>
                <div className="mi2-mono text-[10.5px] text-[var(--mi2-gold)]">
                  {formatGp(report.net_gp_per_hr_dist.p90)}/hr
                </div>
              </div>
            </div>
          ) : (
            <div className="py-5 text-center text-xs text-[var(--mi2-text-muted)]">
              Simulate a target to view P10 / P50 / P90 variance bounds.
            </div>
          )}
        </div>
      );
    }

    return (
      <div className="p-3">
        <PinBaselineBar
          currentReport={canPinReport ? report : null}
          pinnedBaseline={pinnedBaseline}
          onPinBaseline={() => {
            if (!canPinReport || !report) return;
            setPinnedBaseline({
              label: targetMeta.label,
              report,
            });
          }}
          onClearBaseline={() => setPinnedBaseline(null)}
          onOpenHistogram={() => setHistogramOpen(true)}
          onOpenStatInspector={() => {
            if (report) setInspectedNodePathKey(report.root.node_path_key);
            setStatInspectorOpen(true);
          }}
          warningCount={warningCount}
        />
      </div>
    );
  };

  return (
    <div className={companion ? "workbench" : ""}>
      {companion && <>
        <div className="game-scene" style={{backgroundImage:sceneUrl(catalog,training ? skillId : currentSkill)}} />
        <SkillRail catalog={catalog} profile={profile} skillId={skillId} onSkill={browseSkill} onSearch={search}/>
      </>}
      <div className={companion ? "plan-area" : "space-y-3"}>
      {companion && selectedTarget && skillId && <button className="forge-link back-to-training" onClick={()=>browseSkill(skillId)}>
        ← {activeSkill?.display_name ?? "Skill"} training methods
      </button>}
      {rankingSelection && (
        <div className="plan-warning text-sm text-amber-100" role="status">
          {rankingSelection.activity} · {denominator === "ActiveTime" ? "Active time" : "Wall-clock time"}
          {previewLocked && " · What-if"}
          {recommendedSkill && ` · Recommended ${recommendedSkill} setup for this plan only`}
          {mode === "MaxFromStock" ? " · Full stock only, no gathering" :
            typeof mode === "object" && "TargetQuantity" in mode ? <>
              {matchesQuote ? " · Representative sample" : " · Batch"} of {formatNumber(mode.TargetQuantity)}
              {chainRequest?.no_bank_consumables ? " · Self-supply" : " · Bank first, gather missing inputs"}
              {" · "}<button className="underline" onClick={() => handleChangeMode("MaxFromStock")}>Use full stock only</button>
            </> : mode === "SteadyState" && <>
              {" · "}{settings?.steady_state_hours}h rate setting{chainRequest?.use_bank_for_submaterials && " · Bank first"}{chainRequest?.no_bank_consumables && " · No bank"}
              {rankingSelection.legacy && " · Estimated settings"}
            </>}
          {rankingSelection.stockWarning && matchesQuote && (
            <div className="mt-1">Original estimate · {rankingSelection.stockWarning}</div>
          )}
          {rankingSelection.stockEstimate && matchesQuote && (
            <StockEstimateLine estimate={rankingSelection.stockEstimate} detail />
          )}
        </div>
      )}
      {isLocalPreview && (
        <p className="plan-warning" role="status">
          Locked item preview. The estimate assumes requirements are met and excludes time to unlock them.
        </p>
      )}
      {companion && selectedTarget && <CompanionGoal catalog={catalog} profile={profile} target={selectedTarget} report={report}
        mode={mode} onMode={handleChangeMode} selfSupply={effectiveSelfSupply}
        onSupply={value=>{ if (!pinnedBaseline) pin(); setSelfSupply(value); }}
        onOptions={()=>setShowOptions(v=>!v)} steps={allNodes.length} stale={!reportMatchesRequest}/>}
      <div ref={optionsRef} hidden={companion && !showOptions}>
      {companion && <button className="close-options forge-link" onClick={()=>setShowOptions(false)}>{training ? "Close item planner" : "Close settings"} <X size={14}/></button>}
      {!rankingSelection && recommendedSkill && (
        <p className="text-sm text-amber-100">
          This plan uses the recommended {recommendedSkill} setup for all {recommendedSkill} steps unless you change a step individually. Your saved gear stays equipped.
        </p>
      )}
      {/* Target Search & Calculation Mode Controls */}
      {(!companion || showOptions) && (
      <TargetPicker
        catalog={catalog}
        profile={profile}
        previewLocked={previewLocked}
        selectedTarget={selectedTarget}
        onSelectTarget={(nextTarget) => {
          if (companion && nextTarget) {
            if (!selectedTarget && (mode === "SteadyState" || (typeof mode === "object" && "TargetLevel" in mode))) {
              handleChangeMode({TargetQuantity:100});
            }
            onSelectSkillId?.(recipeForTarget(nextTarget, catalog)?.skill_id ?? null);
            selectRecipe(nextTarget);
          } else {
            setAutoEquipBanner(null);
            onSelectTarget(nextTarget);
          }
        }}
        mode={mode}
        onChangeMode={handleChangeMode}
        progressionMode={progressionMode}
        onChangeProgressionMode={handleChangeProgressionMode}
        objective={objective}
        onChangeObjective={handleChangeObjective}
        onRunNow={() => {
          if (listenersReady && chainRequest) {
            void launchChainSim(chainRequest, { forceRefresh: true });
          }
        }}
        onFindBestForSkill={
          onOpenRankingsForSkill
            ? (skillId) => onOpenRankingsForSkill(skillId, objective)
            : undefined
        }
        isRunning={isRunning}
      />
      )}

      </div>
      <PlannerLink
        goal={calculatorGoal(
          profile, selectedTarget, recipeSkill ?? activeModeSkillId ?? skillId, mode,
          recipeForTarget(selectedTarget, catalog)?.product_item_ids,
        )}
      />
      {/* Fishing Priority Fish / Hunting Trap & Trapless Quick Controls */}
      {fishingActivityControls && fishingActivityControls.fishOptions.length > 0 && (
        <div
          data-testid="fishing-priority-bar"
          className="mi2-card flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 text-xs"
        >
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[11px] font-semibold text-slate-300">Priority Fish:</span>
            <select
              aria-label="Priority Fish"
              disabled={!fishingActivityControls.priorityUnlocked}
              value={
                fishingActivityControls.priorityUnlocked
                  ? fishingActivityControls.priorityProductId
                  : ""
              }
              onChange={(e) => {
                const nextPrio = e.target.value || null;
                onSelectTarget({
                  SkillAction: {
                    Fishing: {
                      recipe_id: fishingActivityControls.recipeId,
                      priority_product_id: nextPrio,
                    },
                  },
                });
              }}
              className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1 text-xs text-slate-100 disabled:cursor-not-allowed disabled:opacity-60"
            >
              <option value="">None (Whole Spot Drop Pool)</option>
              {fishingActivityControls.fishOptions.map((f) => (
                <option key={f.id} value={f.id}>
                  {f.name}
                </option>
              ))}
            </select>
            {!fishingActivityControls.priorityUnlocked && (
              <span className="inline-flex items-center gap-1 rounded border border-amber-500/35 bg-amber-500/10 px-2 py-0.5 text-[10px] font-medium text-amber-300">
                Locked · {fishingActivityControls.lockReason || "Requires Priority Fishing unlock"}
              </span>
            )}
          </div>
          <span className="text-[10px] text-slate-400">
            All fish, junk, and special drops are valued together in the Drop Pool below.
          </span>
        </div>
      )}

      {huntingActivityControls && (
        <div
          data-testid="hunting-setup-bar"
          className="mi2-card flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 text-xs"
        >
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[11px] font-semibold text-slate-300">Hunting Setup:</span>
            <button
              type="button"
              disabled={!huntingActivityControls.traplessUnlocked}
              aria-pressed={
                huntingActivityControls.traplessUnlocked &&
                huntingActivityControls.traplessEnabled
              }
              title={
                huntingActivityControls.traplessUnlocked
                  ? "Hunt without consuming traps (unlocked)"
                  : huntingActivityControls.traplessLockReason
              }
              onClick={() =>
                handleUpdateHuntingSetup({
                  trapless: !huntingActivityControls.traplessEnabled,
                })
              }
              className={`rounded-lg border px-2.5 py-1 text-xs font-semibold transition disabled:cursor-not-allowed disabled:opacity-50 ${
                huntingActivityControls.traplessUnlocked &&
                huntingActivityControls.traplessEnabled
                  ? "border-emerald-500/50 bg-emerald-500/15 text-emerald-200"
                  : "border-slate-700 bg-slate-950 text-slate-300 hover:border-slate-500"
              }`}
            >
              Trapless
              {!huntingActivityControls.traplessUnlocked && " (Locked)"}
            </button>

            {huntingActivityControls.compatibleTraps.length > 0 && (
              <label className="inline-flex items-center gap-1.5 text-[11px] text-slate-300">
                <span>Trap:</span>
                <select
                  aria-label="Hunting Trap"
                  value={
                    huntingActivityControls.traplessEnabled
                      ? ""
                      : huntingActivityControls.activeTrapId
                  }
                  onChange={(e) => handleUpdateHuntingSetup({ trapItemId: e.target.value })}
                  className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1 text-xs text-slate-100"
                >
                  <option value="">No trap selected</option>
                  {huntingActivityControls.compatibleTraps.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name} ({t.qty.toLocaleString()} in bank)
                    </option>
                  ))}
                </select>
              </label>
            )}

            {huntingActivityControls.preferredBaitName && (
              <span className="rounded border border-slate-700/80 bg-slate-900 px-2 py-0.5 text-[10px] text-slate-300">
                Preferred Bait: <strong>{huntingActivityControls.preferredBaitName}</strong> (
                {huntingActivityControls.preferredBaitQty.toLocaleString()} owned)
              </span>
            )}
          </div>
          {!huntingActivityControls.traplessUnlocked &&
            huntingActivityControls.traplessLockReason && (
              <span className="text-[10px] text-amber-300/90">
                Trapless: {huntingActivityControls.traplessLockReason}
              </span>
            )}
        </div>
      )}

      {artisanRewardModeControls && (!companion || showOptions || artisanRewardModeControls.activeModeId) && (
        <div
          data-testid="artisan-reward-mode-bar"
          className="mi2-card flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 text-xs"
        >
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[11px] font-semibold text-slate-300">Artisan Reward Mode:</span>
            <button
              type="button"
              aria-pressed={artisanRewardModeControls.activeModeId === ""}
              onClick={() =>
                onSelectTarget({
                  SkillAction: {
                    Artisan: {
                      skill_id: artisanRewardModeControls.skillId,
                      recipe_id: artisanRewardModeControls.recipeId,
                      alternative_reward_mode_id: null,
                    },
                  },
                })
              }
              className={`rounded-lg border px-2.5 py-1 text-xs font-semibold transition ${
                artisanRewardModeControls.activeModeId === ""
                  ? "border-sky-500/50 bg-sky-500/15 text-sky-200"
                  : "border-slate-700 bg-slate-950 text-slate-300 hover:border-slate-500"
              }`}
            >
              Normal Craft
            </button>
            {artisanRewardModeControls.modes.map((m) => {
              const active = artisanRewardModeControls.activeModeId === m.id;
              return (
                <button
                  key={m.id}
                  type="button"
                  disabled={!m.unlocked}
                  aria-pressed={active}
                  title={
                    m.unlocked
                      ? `${m.displayName} (unlocked)`
                      : m.lockReason || "Locked reward mode"
                  }
                  onClick={() =>
                    onSelectTarget({
                      SkillAction: {
                        Artisan: {
                          skill_id: artisanRewardModeControls.skillId,
                          recipe_id: artisanRewardModeControls.recipeId,
                          alternative_reward_mode_id: m.id,
                        },
                      },
                    })
                  }
                  className={`rounded-lg border px-2.5 py-1 text-xs font-semibold transition disabled:cursor-not-allowed disabled:opacity-50 ${
                    active
                      ? "border-amber-500/50 bg-amber-500/15 text-amber-200"
                      : "border-slate-700 bg-slate-950 text-slate-300 hover:border-amber-500/40"
                  }`}
                >
                  {m.displayName}
                  {!m.unlocked && " (Locked)"}
                </button>
              );
            })}
          </div>
          {artisanRewardModeControls.modes.some((m) => !m.unlocked && m.lockReason) && (
            <span className="text-[10px] text-amber-300/90">
              {artisanRewardModeControls.modes
                .filter((m) => !m.unlocked && m.lockReason)
                .map((m) => `${m.displayName}: ${m.lockReason}`)
                .join(" · ")}
            </span>
          )}
        </div>
      )}

      {reportMatchesRequest && isStage1Preview && !isRunning && (
        <div role="status" className="text-xs text-amber-300">
          Preview only. Run the simulation again to finish and pin a baseline.
        </div>
      )}
      {!companion && visibleBundle && !reportMatchesRequest && (
        <div role="status" className="text-xs text-amber-300">
          Previous simulation · Results may be out of date
        </div>
      )}

      {/* Cached Result Indicator Banner */}
      {!companion && !isRunning && cachedFromAtMs !== null && reportMatchesRequest && chainRequest && (
        <div
          data-testid="calculator-cache-banner"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-1.5 text-xs text-emerald-200 tabular-nums"
        >
          <span>
            Loaded from cache ·{" "}
            <strong className="font-semibold">{formatCacheAge(cachedFromAtMs)}</strong> (auto-refreshes
            when stats, gear, bank, or game data change)
          </span>
          <button
            type="button"
            onClick={() => {
              if (listenersReady) {
                void launchChainSim(chainRequest, { forceRefresh: true });
              }
            }}
            className="inline-flex items-center gap-1 rounded-md border border-emerald-500/40 bg-emerald-950/60 px-2.5 py-0.5 text-[11px] font-semibold text-emerald-100 transition hover:bg-emerald-500/20"
          >
            <RefreshCw className="h-3 w-3" aria-hidden="true" />
            Recalculate
          </button>
        </div>
      )}

      {/* Running Progress Banner */}
      {!companion && isRunning && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--mi2-sky)]/35 bg-[var(--mi2-sky)]/10 px-3.5 py-2 text-xs text-[#b5d4ff] tabular-nums"
        >
          <div className="flex items-center gap-2">
            <RefreshCw className="h-3.5 w-3.5 animate-spin text-[var(--mi2-sky)]" aria-hidden="true" />
            <span>
              {localProgress
                ? `Refining Monte Carlo Stage 2: ${Math.round(localProgress.fraction * 100)}% (${formatNumber(localProgress.trialsCompleted)}/${formatNumber(localProgress.trialsTotal)} trials)`
                : "Running Stage-1 supply-chain preview…"}
            </span>
          </div>
          <button
            type="button"
            onClick={handleCancelActiveSim}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-sky)]/40 bg-[var(--mi2-surface)] px-2 py-0.5 text-[11px] font-semibold text-[#b5d4ff] hover:border-[var(--mi2-crimson)]/50 hover:text-[var(--mi2-crimson)]"
          >
            <XCircle className="h-3.5 w-3.5" aria-hidden="true" />
            Cancel
          </button>
        </div>
      )}

      {/* Simulation Error Banner */}
      {simError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-2 rounded-xl border border-[var(--mi2-crimson)]/45 bg-[var(--mi2-crimson-soft)] px-3.5 py-2 text-xs text-[#f7a8a8]"
        >
          <span className="inline-flex items-center gap-1.5">
            <AlertTriangle className="h-4 w-4 shrink-0 text-[var(--mi2-crimson)]" aria-hidden="true" />
            {simError}
          </span>
          <button
            type="button"
            aria-label="Dismiss simulation error"
            onClick={() => setSimErrorBundle(null)}
            className="rounded p-0.5 hover:bg-[var(--mi2-crimson)]/20"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Auto-Equip Success Banner */}
      {autoEquipBanner && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--mi2-emerald)]/40 bg-[var(--mi2-emerald-soft)] px-3.5 py-2 text-xs text-[#a5edd0] tabular-nums"
        >
          <div className="flex flex-wrap items-center gap-2">
            <CheckCircle2 className="h-4 w-4 text-[var(--mi2-emerald)]" aria-hidden="true" />
            <span>
              Auto-Equip applied to <strong>{autoEquipBanner.nodeLabel}</strong> (
              {autoEquipBanner.result.slot_diffs.length} slot change(s) ·{" "}
              {formatSignedDelta(autoEquipBanner.result.delta_xp_per_hr, "XP/hr")} ·{" "}
              {formatSignedDelta(autoEquipBanner.result.delta_net_gp_per_hr, "GP/hr")})
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={savingAutoEquip}
              onClick={() => void handleSaveAutoEquipToProfile()}
              className="inline-flex items-center gap-1 rounded-md bg-[var(--mi2-emerald)]/25 px-2.5 py-1 text-[11px] font-semibold text-[#d2f9e8] hover:bg-[var(--mi2-emerald)]/35 disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Save className="h-3 w-3" aria-hidden="true" />
              {savingAutoEquip ? "Saving…" : "Save Loadout to Profile"}
            </button>
            <button
              type="button"
              aria-label="Dismiss auto-equip banner"
              onClick={() => setAutoEquipBanner(null)}
              className="rounded p-0.5 text-[var(--mi2-emerald)] hover:bg-[var(--mi2-emerald)]/20"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
        </div>
      )}

      {/* Preferred Source Saved Notice */}
      {preferredNotice && (
        <div
          role="status"
          className="flex items-center justify-between rounded-xl border border-[var(--mi2-sky)]/35 bg-[var(--mi2-sky)]/10 px-3.5 py-1.5 text-xs text-[#b5d4ff]"
        >
          <span>{preferredNotice} Save the profile to keep this preference.</span>
          <button
            type="button"
            aria-label="Dismiss preferred source notice"
            onClick={() => setPreferredNotice(null)}
            className="rounded p-0.5 hover:bg-[var(--mi2-sky)]/20"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Active KPI + Baseline Bar */}
      {selectedTarget && (!companion || showDetails) && (
        <>
          {!companion && !effectiveWidgetLayout.widgets.some((w) => w.id === "baseline") && (
            <PinBaselineBar
              currentReport={canPinReport ? report : null}
              pinnedBaseline={pinnedBaseline}
              onPinBaseline={() => {
                if (!canPinReport || !report) return;
                setPinnedBaseline({
                  label: targetMeta.label,
                  report,
                });
              }}
              onClearBaseline={() => setPinnedBaseline(null)}
              onOpenHistogram={() => setHistogramOpen(true)}
              onOpenStatInspector={() => {
                if (report) setInspectedNodePathKey(report.root.node_path_key);
                setStatInspectorOpen(true);
              }}
              warningCount={warningCount}
            />
          )}

          <KpiStrip
            report={report}
            stale={!reportMatchesRequest}
            denominator={denominator}
            isStage1Preview={isStage1Preview}
            onOpenHistogram={() => setHistogramOpen(true)}
            onOpenStatInspector={() => {
              if (report) setInspectedNodePathKey(report.root.node_path_key);
              setStatInspectorOpen(true);
            }}
          />
        </>
      )}
      {training && skillId && catalog ? <>
        {showMastery ? <>
          <button className="forge-link back-to-training" onClick={() => setShowMastery(false)}>← {activeSkill?.display_name} training methods</button>
          <div className="stone mastery-panel">{renderWidget("mastery")}</div>
        </> : <RankingsView key={skillId} catalog={catalog} profile={profile} previewLocked={showLocked}
          initialSkillFilter={skillId} initialObjective="EffectiveTargetXpPerHr" cancelGeneration={cancelGeneration}
          onOpenAfkSchedule={onOpenAfkSchedule} onSelectTarget={onSelectTarget}
          training={{
            skillId, level: levelGoal, bank:trainingBank, onChangeBank:setTrainingBank,
            showLocked, onShowLocked:setShowLocked,
            sort: methodSorts[skillId] ?? { key: "xp", descending: true },
            onSort: sort => setMethodSorts(old => ({ ...old, [skillId]: sort })),
            onLevel: level => setGoals(old => ({...old,[skillId]:level})),
            onMastery: () => setShowMastery(true), onSeeds:onOpenSeedFinder,
            onPlan: row => {
              setLockedPreview(row.requirement_status !== "Unlocked" && !previewLocked ? row.target : null);
              // Carry over this method's gear without changing the player's saved profile.
              setOverrideBundle({
                targetKey: chainTargetKey(row.target),
                nodeOverrides: rankedGear(row.target, row.skill_id, row.loadout_node_key, row.recommended_loadout),
                keepByproducts: [],
              });
              setPinnedBaseline(null);
              // At the cap there is no next level. Keep the XP quote's
              // actual batch, rate basis, bank settings and schedule.
              if (skillLevel >= MAX_LIVE_SKILL_LEVEL && row.calculator_settings) {
                const quote = rankingSelectionFor(row, row.calculator_settings);
                quote.settings = { ...quote.settings, preview_locked: previewLocked };
                setMode(quote.settings.mode);
                setObjective(quote.settings.objective);
                setProgressionMode(quote.settings.progression_mode);
                userTouchedProgressionRef.current = false;
                setSelfSupply(!trainingBank || Boolean(quote.settings.no_bank_consumables));
                setShowOptions(false);
                setSubTab("tree");
                selectTarget(row.target, quote);
                return;
              }
              handleChangeMode(skillLevel >= MAX_LIVE_SKILL_LEVEL ? "SteadyState" : {TargetLevel:{skill_id:skillId,target_level:levelGoal}});
              handleChangeObjective("EffectiveTargetXpPerHr");
              setSelfSupply(!trainingBank);
              selectRecipe(row.target);
            },
          }}/>}
        {lastPlan && !showMastery && <button className="forge-link resume-plan" onClick={()=>{
          restore(lastPlan);
          setSubTab(lastPlan.view ?? "tree");
          setPinnedBaseline(lastPlan.baseline);
          setShowOptions(false);
        }}>Resume plan · {describeChainTarget(lastPlan.target,catalog).label} →</button>}
      </> : companion ? <>
        {selectedTarget && <section className="stone chain-section" data-testid="calc-widget-chain">
          {pinnedBaseline && <PlanComparison baseline={pinnedBaseline} report={canPinReport ? report : null}
            onRestore={restore} onClear={()=>setPinnedBaseline(null)}/>}
          {renderWidget("chain")}
        </section>}
        <div className="plan-tools">
          <span>{formatNumber(reportMatchesRequest && report ? report.trials_completed : trialDepth)} trials · {denominator==="ActiveTime"?"Active time":"Wall-clock"} · {progressionMode==="Dynamic"?"Dynamic levels":"Frozen snapshot"}{previewLocked || isLocalPreview ? " · What-if" : ""}{cachedFromAtMs && reportMatchesRequest ? " · Cached " + formatCacheAge(cachedFromAtMs) : ""}</span>

          {selectedTarget && <button aria-expanded={showDetails} onClick={()=>{ setShowDetails(v=>!v); setSubTab("tree"); }}>Step details{warningCount ? " ("+warningCount+")":""}</button>}
          {selectedTarget && !showOptions && <button disabled={isRunning} onClick={()=>{if (chainRequest && listenersReady) void launchChainSim(chainRequest,{forceRefresh:true})}}>
            <RefreshCw size={13} className={isRunning ? "animate-spin":""}/>{isRunning?"Simulating…":"Simulate"}</button>}
          {selectedTarget && <button aria-expanded={showOptions} onClick={()=>{setShowOptions(v=>!v);if(!showOptions) requestAnimationFrame(()=> optionsRef.current?.scrollIntoView?.({block:"nearest"}))}}><SlidersHorizontal size={14}/>Plan settings</button>}
        </div>
      </> :
      <WidgetGrid
        layout={effectiveWidgetLayout}
        editMode={editWidgetsMode}
        onChangeLayout={handleWidgetLayoutChange}
        onDoneEdit={() => onDoneEditWidgets?.()}
        renderWidget={renderWidget}
      />}
      </div>


      {/* Slide-Over Drawers (native <dialog>) */}
      <HistogramDrawer
        open={histogramOpen}
        report={report}
        profile={profile}
        catalog={catalog}
        onClose={() => setHistogramOpen(false)}
      />

      <StatInspectorDrawer
        open={statInspectorOpen}
        node={inspectedNode}
        report={report}
        catalog={catalog}
        syncStatus={syncStatus}
        onClose={() => setStatInspectorOpen(false)}
        onSelectNode={(n) => setInspectedNodePathKey(n.node_path_key)}
      />
    </div>
  );
}
