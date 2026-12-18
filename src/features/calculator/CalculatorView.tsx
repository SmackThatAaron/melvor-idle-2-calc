import {
  AlertTriangle,
  CalendarClock,
  CheckCircle2,
  GitFork,
  ListTree,
  RefreshCw,
  Save,
  Sparkles,
  Target,
  Trophy,
  X,
  XCircle,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatNumber, formatSignedDelta } from "../../lib/format";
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
  evaluateRequirementsLocal,
  type AutoEquipGoal,
  type AutoEquipResult,
  type CalcMode,
  type CatalogIndexDto,
  type ChainNodeOverride,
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
import { HistogramDrawer } from "./HistogramDrawer";
import { KpiStrip } from "./KpiStrip";
import { PinBaselineBar, type PinnedBaseline } from "./PinBaselineBar";
import { StatInspectorDrawer } from "./StatInspectorDrawer";
import {
  SupplyTreeTable,
  flattenNodeTree,
  sourceKindToAutoEquipTarget,
  sourceKindToCombatTarget,
} from "./SupplyTreeTable";
import {
  TargetPicker,
  chainTargetKey,
  describeChainTarget,
  isTier1DisabledEntity,
} from "./TargetPicker";

export interface CalculatorViewProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  syncStatus: SyncStatusDto | null;
  denominator: RateDenominator;
  previewLocked: boolean;
  trialDepth: TrialDepth;
  selectedTarget: ChainTarget | null;
  cancelGeneration?: number;
  onSelectTarget: (target: ChainTarget | null) => void;
  onChangeProfile: (next: PlayerProfile) => void;
  onSaveProfile: (profile?: PlayerProfile) => Promise<void>;
  onOpenAfkSchedule: () => void;
  onOpenCombatLab: (target: CombatTarget) => void;
  onOpenRankingsForSkill?: (skillId: string, objective: ObjectiveMetric) => void;
  initialMode?: CalcMode;
  onModeChange?: (mode: CalcMode) => void;
  initialObjective?: ObjectiveMetric;
  onObjectiveChange?: (objective: ObjectiveMetric) => void;
  onSimProgressChange?: (progress: SimProgressState | null) => void;
  onSimCancelled?: () => void;
}

type CalculatorSubTab = "tree" | "dag" | "afk";

type BufferedSimEvent =
  | { kind: "stage1"; payload: SimStage1Payload }
  | { kind: "progress"; payload: SimProgressPayload }
  | { kind: "complete"; payload: SimCompletePayload }
  | { kind: "error"; payload: SimErrorPayload };

const SUB_TABS: Array<{ id: CalculatorSubTab; label: string; icon: typeof ListTree }> = [
  { id: "tree", label: "Supply Tree", icon: ListTree },
  { id: "dag", label: "DAG Graph", icon: GitFork },
  { id: "afk", label: "AFK Timeline", icon: CalendarClock },
];

export function CalculatorView({
  catalog,
  profile,
  syncStatus,
  denominator,
  previewLocked,
  trialDepth,
  selectedTarget,
  cancelGeneration = 0,
  onSelectTarget,
  onChangeProfile,
  onSaveProfile,
  onOpenAfkSchedule,
  onOpenCombatLab,
  onOpenRankingsForSkill,
  initialMode,
  onModeChange,
  initialObjective,
  onObjectiveChange,
  onSimProgressChange,
  onSimCancelled,
}: CalculatorViewProps) {
  const [subTab, setSubTab] = useState<CalculatorSubTab>("tree");
  const [mode, setMode] = useState<CalcMode>(initialMode ?? "SteadyState");
  const [progressionMode, setProgressionMode] = useState<ProgressionMode>(
    (initialMode ?? "SteadyState") === "SteadyState" ? "FrozenSnapshot" : "Dynamic",
  );
  const userTouchedProgressionRef = useRef(false);
  const [objective, setObjective] = useState<ObjectiveMetric>(
    initialObjective ?? "TrueNetGpPerHr",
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
    nodeOverrides: Record<string, ChainNodeOverride>;
    keepByproducts: string[];
  }>({
    targetKey: currentTargetKey,
    nodeOverrides: {},
    keepByproducts: [],
  });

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

  const [reportBundle, setReportBundle] = useState<{
    targetKey: string | null;
    request: ChainRequest | null;
    report: ChainSimulationReport;
    isStage1Preview: boolean;
  } | null>(null);
  const [simErrorBundle, setSimErrorBundle] = useState<{
    targetKey: string | null;
    message: string;
  } | null>(null);
  const [listenersReady, setListenersReady] = useState(false);
  const [isRunning, setIsRunning] = useState(false);
  const [localProgress, setLocalProgress] = useState<SimProgressState | null>(null);

  const report =
    reportBundle && reportBundle.targetKey === currentTargetKey ? reportBundle.report : null;
  const isStage1Preview =
    reportBundle && reportBundle.targetKey === currentTargetKey
      ? reportBundle.isStage1Preview
      : false;
  const simError =
    simErrorBundle && simErrorBundle.targetKey === currentTargetKey
      ? simErrorBundle.message
      : null;

  const [pinnedBaseline, setPinnedBaseline] = useState<PinnedBaseline | null>(null);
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
  const maxRetiredJobIdRef = useRef(0);
  const pendingLaunchRef = useRef(false);
  const inFlightLaunchRef = useRef(false);
  const queuedReqRef = useRef<ChainRequest | null>(null);
  const cancelOrUnmountSeqRef = useRef(0);
  const isRunningRef = useRef(false);
  const eventBufferRef = useRef<Map<number, BufferedSimEvent[]>>(new Map());
  const launchSeqRef = useRef(0);
  const autoEquipSeqRef = useRef(0);
  const prevCancelGenRef = useRef(cancelGeneration);
  const onSimProgressChangeRef = useRef(onSimProgressChange);
  const onSimCancelledRef = useRef(onSimCancelled);
  const subTabRefs = useRef<Partial<Record<CalculatorSubTab, HTMLButtonElement | null>>>({});

  useEffect(() => {
    onSimProgressChangeRef.current = onSimProgressChange;
  }, [onSimProgressChange]);

  useEffect(() => {
    onSimCancelledRef.current = onSimCancelled;
  }, [onSimCancelled]);

  // Invalidate in-flight Auto-Equip and clear banners whenever the active target changes
  useEffect(() => {
    autoEquipSeqRef.current += 1;
    setAutoEquippingPathKey(null);
    setAutoEquipBanner(null);
    setSavingAutoEquip(false);
  }, [currentTargetKey]);

  const applySimEvent = useCallback(
    (
      ev: BufferedSimEvent,
      targetKey: string | null,
      request: ChainRequest | null,
    ): "terminal" | "progress" | "stage1" => {
      if (ev.kind === "stage1") {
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
      if (ev.kind === "complete") {
        isRunningRef.current = false;
        setReportBundle({
          targetKey,
          request,
          report: ev.payload.report,
          isStage1Preview: false,
        });
        setIsRunning(false);
        setSimErrorBundle(null);
        setLocalProgress(null);
        onSimProgressChangeRef.current?.(null);
        return "terminal";
      }
      isRunningRef.current = false;
      setIsRunning(false);
      setSimErrorBundle({ targetKey, message: ev.payload.message });
      setLocalProgress(null);
      onSimProgressChangeRef.current?.(null);
      return "terminal";
    },
    [],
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
      autoEquipSeqRef.current += 1;
      for (const unlisten of unlisteners) {
        unlisten();
      }
      if (wasRunning) {
        onSimProgressChangeRef.current?.(null);
        onSimCancelledRef.current?.();
        void cancelSim("chain").catch(() => {});
      }
    };
  }, [applySimEvent]);

  const chainRequest = useMemo<ChainRequest | null>(() => {
    if (!selectedTarget) return null;
    return {
      profile,
      target: selectedTarget,
      mode,
      denominator,
      objective,
      preview_locked: previewLocked,
      progression_mode: progressionMode,
      node_overrides: nodeOverrides,
      keep_byproducts: keepByproducts,
      afk_schedule: profile.afk_schedule,
      time_weather: profile.time_weather,
      stage1_trials: 150,
      stage2_trials: trialDepth,
    };
  }, [
    selectedTarget,
    profile,
    mode,
    denominator,
    objective,
    previewLocked,
    progressionMode,
    nodeOverrides,
    keepByproducts,
    trialDepth,
  ]);

  const reportMatchesRequest = Boolean(
    reportBundle &&
      reportBundle.targetKey === currentTargetKey &&
      chainRequest !== null &&
      reportBundle.request === chainRequest,
  );

  const stopLocalSimState = useCallback(() => {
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
    setIsRunning(false);
    setLocalProgress(null);
    onSimProgressChangeRef.current?.(null);
  }, []);

  const launchChainSim = useCallback(
    async (req: ChainRequest) => {
      const reqTargetKey = chainTargetKey(req.target);
      // Serialize overlapping startChainSim IPC invokes through a single-slot queue
      // so rapid edits never acquire backend begin_next_token() out-of-order.
      if (inFlightLaunchRef.current) {
        launchSeqRef.current += 1;
        queuedReqRef.current = req;
        activeLaunchTargetKeyRef.current = reqTargetKey;
        activeLaunchReqRef.current = req;
        isRunningRef.current = true;
        setIsRunning(true);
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
      pendingLaunchRef.current = true;
      eventBufferRef.current.clear();
      isRunningRef.current = true;
      setIsRunning(true);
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
          void launchChainSim(queued);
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
          if (outcome === "terminal") reachedTerminal = true;
          if (outcome === "progress") sawProgress = true;
        }

        if (!reachedTerminal && !sawProgress) {
          onSimProgressChangeRef.current?.({
            channel: "chain",
            jobId: started.job_id,
            trialsCompleted: 0,
            trialsTotal: req.stage2_trials ?? 2000,
            fraction: 0,
            label: "Chain Sim",
          });
        }
      } catch (err) {
        inFlightLaunchRef.current = false;
        if (isMountedRef.current && queuedReqRef.current !== null) {
          const queued = queuedReqRef.current;
          queuedReqRef.current = null;
          void launchChainSim(queued);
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
        setIsRunning(false);
        setLocalProgress(null);
        onSimProgressChangeRef.current?.(null);
        setSimErrorBundle({
          targetKey: reqTargetKey,
          message: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [applySimEvent],
  );

  const catalogMd5 = catalog?.fingerprint?.melvor_base_md5 ?? null;
  const syncedAtEpochMs = syncStatus?.synced_at_epoch_ms ?? null;

  // Automatically simulate once Tauri listeners are bound and whenever chainRequest or catalog sync changes
  useEffect(() => {
    if (!chainRequest) {
      const wasRunning = isRunningRef.current || inFlightLaunchRef.current;
      stopLocalSimState();
      if (wasRunning) {
        onSimCancelledRef.current?.();
        void cancelSim("chain").catch(() => {});
      }
      return;
    }
    if (!listenersReady) return;
    void launchChainSim(chainRequest);
  }, [
    listenersReady,
    chainRequest,
    catalogMd5,
    syncedAtEpochMs,
    launchChainSim,
    stopLocalSimState,
  ]);

  // Respond immediately when GlobalHeader's Cancel button is clicked
  useEffect(() => {
    if (cancelGeneration === prevCancelGenRef.current) return;
    prevCancelGenRef.current = cancelGeneration;
    stopLocalSimState();
  }, [cancelGeneration, stopLocalSimState]);

  const handleCancelActiveSim = useCallback(() => {
    stopLocalSimState();
    onSimCancelledRef.current?.();
    void cancelSim("chain").catch(() => {});
  }, [stopLocalSimState]);

  const updateNodeOverride = useCallback(
    (pathKey: string, updater: (prev: ChainNodeOverride) => ChainNodeOverride) => {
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
          const nextOverrides: Record<string, ChainNodeOverride> = {};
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
          prev.targetKey === currentTargetKey ? prev.nodeOverrides : {};
        const baseKeep = new Set(
          prev.targetKey === currentTargetKey ? prev.keepByproducts : [],
        );
        for (const bid of byproductItemIds) {
          if (keep) baseKeep.add(bid);
          else baseKeep.delete(bid);
        }
        return {
          targetKey: currentTargetKey,
          nodeOverrides: baseOverrides,
          keepByproducts: Array.from(baseKeep),
        };
      });
    },
    [currentTargetKey],
  );

  const handleAutoEquipNode = useCallback(
    async (node: NodeReport) => {
      if (!chainRequest) return;
      const target = sourceKindToAutoEquipTarget(node, catalog);
      if (!target) return;
      const seq = ++autoEquipSeqRef.current;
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
        updateNodeOverride(node.node_path_key, (prev) => ({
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
        : {
            ...profile,
            skill_loadouts: {
              ...profile.skill_loadouts,
              [skill_id]: recommended_loadout,
            },
          };
    setSavingAutoEquip(true);
    onChangeProfile(next);
    try {
      await onSaveProfile(next);
      if (!isMountedRef.current) return;
      setOverrideBundle((prev) => {
        if (prev.targetKey !== currentTargetKey) return prev;
        const existing = prev.nodeOverrides[nodePathKey];
        if (!existing || existing.loadout == null) return prev;
        const { loadout: _removed, ...rest } = existing;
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
      // Keep banner visible on failure; error surfaced via parent status notice
    } finally {
      if (isMountedRef.current) {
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

    const extractReqLevel = (
      reqs: CatalogIndexDto["recipes"][number]["requirements"],
      preferredSkillId: string,
    ): number => {
      let best = 0;
      for (const req of reqs) {
        if (req && typeof req === "object" && "SkillLevel" in req) {
          const sl = req.SkillLevel as { skill_id?: string; level?: number } | null | undefined;
          const lvl = typeof sl?.level === "number" ? sl.level : 0;
          if (sl?.skill_id === preferredSkillId) {
            best = Math.max(best, lvl);
          } else if (best === 0) {
            best = Math.max(best, lvl);
          }
        }
      }
      return best;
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
            reqLevel: extractReqLevel(m.unlock_requirements, activeModeSkillId),
            skillId: activeModeSkillId,
          });
        }
        return picks.sort((a, b) => b.reqLevel - a.reqLevel).slice(0, 12);
      }

      if (skillDto?.is_combat || activeModeSkillId === "MelvorBase:Combat") {
        const picks: QuickPick[] = [];
        for (const e of catalog.enemies) {
          if (isTier1DisabledEntity(e.id, e.display_name)) continue;
          const evalReq = evaluateRequirementsLocal(e.requirements, profile, catalog);
          if (!previewLocked && !evalReq.unlocked) continue;
          const maxLv = Math.max(1, ...Object.values(e.levels));
          picks.push({
            key: `enemy:${e.id}`,
            label: e.display_name,
            subtitle: `Lv ${maxLv} Enemy`,
            iconUrl: e.icon_url,
            target: { Combat: { Enemy: e.id } },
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
        const reqLevel = extractReqLevel(r.requirements, activeModeSkillId);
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
      const reqLevel = extractReqLevel(r.requirements, r.skill_id);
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

  return (
    <div className="space-y-3">
      {/* Target Search & Calculation Mode Controls */}
      <TargetPicker
        catalog={catalog}
        profile={profile}
        previewLocked={previewLocked}
        selectedTarget={selectedTarget}
        onSelectTarget={(nextTarget) => {
          setAutoEquipBanner(null);
          onSelectTarget(nextTarget);
        }}
        mode={mode}
        onChangeMode={handleChangeMode}
        progressionMode={progressionMode}
        onChangeProgressionMode={handleChangeProgressionMode}
        objective={objective}
        onChangeObjective={handleChangeObjective}
        onRunNow={() => {
          if (listenersReady && chainRequest) void launchChainSim(chainRequest);
        }}
        onFindBestForSkill={
          onOpenRankingsForSkill
            ? (skillId) => onOpenRankingsForSkill(skillId, objective)
            : undefined
        }
        isRunning={isRunning}
      />

      {/* Running Progress Banner */}
      {isRunning && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-sky-500/35 bg-sky-500/10 px-3.5 py-2 text-xs text-sky-200 tabular-nums"
        >
          <div className="flex items-center gap-2">
            <RefreshCw className="h-3.5 w-3.5 animate-spin text-sky-300" aria-hidden="true" />
            <span>
              {localProgress
                ? `Refining Monte Carlo Stage 2: ${Math.round(localProgress.fraction * 100)}% (${formatNumber(localProgress.trialsCompleted)}/${formatNumber(localProgress.trialsTotal)} trials)`
                : "Running Stage-1 supply-chain preview…"}
            </span>
          </div>
          <button
            type="button"
            onClick={handleCancelActiveSim}
            className="inline-flex items-center gap-1 rounded border border-sky-500/40 bg-slate-900/80 px-2 py-0.5 text-[11px] font-semibold text-sky-200 hover:border-rose-500/50 hover:text-rose-200"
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
          className="flex items-center justify-between gap-2 rounded-xl border border-rose-500/45 bg-rose-500/10 px-3.5 py-2 text-xs text-rose-200"
        >
          <span className="inline-flex items-center gap-1.5">
            <AlertTriangle className="h-4 w-4 shrink-0 text-rose-400" aria-hidden="true" />
            {simError}
          </span>
          <button
            type="button"
            aria-label="Dismiss simulation error"
            onClick={() => setSimErrorBundle(null)}
            className="rounded p-0.5 hover:bg-rose-500/20"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Auto-Equip Success Banner */}
      {autoEquipBanner && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-emerald-500/40 bg-emerald-500/10 px-3.5 py-2 text-xs text-emerald-100 tabular-nums"
        >
          <div className="flex flex-wrap items-center gap-2">
            <CheckCircle2 className="h-4 w-4 text-emerald-400" aria-hidden="true" />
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
              className="inline-flex items-center gap-1 rounded-md bg-emerald-500/25 px-2.5 py-1 text-[11px] font-semibold text-emerald-100 hover:bg-emerald-500/35 disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Save className="h-3 w-3" aria-hidden="true" />
              {savingAutoEquip ? "Saving…" : "Save Loadout to Profile"}
            </button>
            <button
              type="button"
              aria-label="Dismiss auto-equip banner"
              onClick={() => setAutoEquipBanner(null)}
              className="rounded p-0.5 text-emerald-300 hover:bg-emerald-500/20"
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
          className="flex items-center justify-between rounded-xl border border-sky-500/35 bg-sky-500/10 px-3.5 py-1.5 text-xs text-sky-200"
        >
          <span>{preferredNotice} (Click Save in the header to persist to disk.)</span>
          <button
            type="button"
            aria-label="Dismiss preferred source notice"
            onClick={() => setPreferredNotice(null)}
            className="rounded p-0.5 hover:bg-sky-500/20"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Empty State when no target selected yet */}
      {!selectedTarget && (
        <section className="rounded-xl border border-slate-800 bg-slate-900/70 p-8 text-center">
          <Target className="mx-auto mb-3 h-8 w-8 text-amber-400" aria-hidden="true" />
          <h1 className="text-base font-bold text-slate-100">
            Choose a Supply-Chain Target to Simulate
          </h1>
          <p className="mx-auto mt-1.5 max-w-xl text-xs text-slate-400">
            Search any live item, recipe, gathering node, enemy, dungeon, or Slayer Master above to
            solve its full recursive supply chain, compare alternative sources with live inline
            deltas, and optimize AFK check-in blocks.
          </p>

          {activeModeSkillId && activeModeSkillName && onOpenRankingsForSkill && (
            <div className="mt-4 flex flex-col items-center gap-2">
              <button
                type="button"
                onClick={() => onOpenRankingsForSkill(activeModeSkillId, objective)}
                className="inline-flex items-center gap-2 rounded-lg bg-amber-500 px-4 py-2 text-xs font-semibold text-slate-950 shadow-sm transition hover:bg-amber-400"
              >
                <Trophy className="h-3.5 w-3.5" aria-hidden="true" />
                Find Best {activeModeSkillName} Method in Rankings
              </button>
              <p className="text-[11px] text-slate-400">
                Or pick a specific unlocked {activeModeSkillName} activity below to simulate its
                full supply chain toward your goal:
              </p>
            </div>
          )}

          {quickPickTargets.length > 0 && (
            <div className="mx-auto mt-5 max-w-3xl">
              <div className="mb-2 text-[11px] font-semibold tracking-wide text-slate-400 uppercase">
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
                    className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-950/90 px-3 py-1.5 text-xs font-medium text-slate-200 transition hover:border-amber-500/60 hover:bg-slate-900"
                  >
                    <GameIcon iconUrl={pick.iconUrl} label={pick.label} size={18} decorative />
                    <span>{pick.label}</span>
                    <span className="text-[10px] text-slate-400">({pick.subtitle})</span>
                  </button>
                ))}
              </div>
            </div>
          )}
        </section>
      )}

      {/* Active Report Workspace */}
      {selectedTarget && (
        <>
          <PinBaselineBar
            currentReport={report}
            pinnedBaseline={pinnedBaseline}
            onPinBaseline={() => {
              if (!report) return;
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

          <KpiStrip
            report={report}
            denominator={denominator}
            isStage1Preview={isStage1Preview}
            onOpenHistogram={() => setHistogramOpen(true)}
            onOpenStatInspector={() => {
              if (report) setInspectedNodePathKey(report.root.node_path_key);
              setStatInspectorOpen(true);
            }}
          />

          {/* Sub-View Tabs (Supply Tree | DAG Graph | AFK Timeline) */}
          <div className="border-b border-slate-800">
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
                    className={`mi2-subtab relative inline-flex shrink-0 items-center gap-1.5 px-3.5 py-2 text-xs font-semibold transition ${
                      selected
                        ? "text-amber-200"
                        : "text-slate-400 hover:text-slate-100"
                    }`}
                  >
                    <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>{tab.label}</span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* Sub-View Panels */}
          {!report && !isRunning && !simError && (
            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-8 text-center text-xs text-slate-400">
              <Sparkles className="mx-auto mb-2 h-6 w-6 text-amber-400" aria-hidden="true" />
              Click Simulate to evaluate this supply chain.
            </div>
          )}

          {subTab === "tree" && report && chainRequest && (
            <div role="tabpanel" aria-labelledby="calc-subtab-tree">
              <SupplyTreeTable
                report={report}
                chainRequest={chainRequest}
                catalog={catalog}
                profile={profile}
                previewLocked={previewLocked}
                reportMatchesRequest={reportMatchesRequest}
                nodeOverrides={nodeOverrides}
                keepByproducts={keepByproducts}
                autoEquippingPathKey={autoEquippingPathKey}
                onSwapSource={handleSwapSource}
                onResetSourceOverride={handleResetSourceOverride}
                onSavePreferredSource={handleSavePreferredSource}
                onToggleBankFirst={handleToggleBankFirst}
                onChangeConsumableMode={handleChangeConsumableMode}
                onToggleKeepByproduct={handleToggleKeepByproduct}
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
                previewLocked={previewLocked}
                onSwapSource={handleSwapSource}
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
                report={report}
                profile={profile}
                catalog={catalog}
                isChainRunning={isRunning}
                onOpenAfkScheduleModal={onOpenAfkSchedule}
              />
            </div>
          )}
        </>
      )}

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
