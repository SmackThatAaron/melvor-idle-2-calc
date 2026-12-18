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
  onSimProgressChange,
  onSimCancelled,
}: CalculatorViewProps) {
  const [subTab, setSubTab] = useState<CalculatorSubTab>("tree");
  const [mode, setMode] = useState<CalcMode>("SteadyState");
  const [progressionMode, setProgressionMode] = useState<ProgressionMode>("FrozenSnapshot");
  const userTouchedProgressionRef = useRef(false);
  const [objective, setObjective] = useState<ObjectiveMetric>("TrueNetGpPerHr");

  const handleChangeMode = useCallback((nextMode: CalcMode) => {
    setMode(nextMode);
    if (!userTouchedProgressionRef.current) {
      setProgressionMode(nextMode === "SteadyState" ? "FrozenSnapshot" : "Dynamic");
    }
  }, []);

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
  const [autoEquipBanner, setAutoEquipBanner] = useState<{
    nodeLabel: string;
    result: AutoEquipResult;
  } | null>(null);
  const [preferredNotice, setPreferredNotice] = useState<string | null>(null);

  // StrictMode, fast-job buffering, and Review Focus #5 out-of-order job refs
  const isMountedRef = useRef(true);
  const activeJobIdRef = useRef<number | null>(null);
  const activeLaunchTargetKeyRef = useRef<string | null>(currentTargetKey);
  const maxRetiredJobIdRef = useRef(0);
  const pendingLaunchRef = useRef(false);
  const isRunningRef = useRef(false);
  const eventBufferRef = useRef<Map<number, BufferedSimEvent[]>>(new Map());
  const launchSeqRef = useRef(0);
  const autoEquipSeqRef = useRef(0);
  const prevCancelGenRef = useRef(cancelGeneration);
  const onSimProgressChangeRef = useRef(onSimProgressChange);
  const onSimCancelledRef = useRef(onSimCancelled);

  useEffect(() => {
    onSimProgressChangeRef.current = onSimProgressChange;
  }, [onSimProgressChange]);

  useEffect(() => {
    onSimCancelledRef.current = onSimCancelled;
  }, [onSimCancelled]);

  const applySimEvent = useCallback(
    (ev: BufferedSimEvent, targetKey: string | null): "terminal" | "progress" | "stage1" => {
      if (ev.kind === "stage1") {
        setReportBundle({
          targetKey,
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
        applySimEvent(ev, activeLaunchTargetKeyRef.current);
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
      const wasRunning = isRunningRef.current;
      isMountedRef.current = false;
      isRunningRef.current = false;
      pendingLaunchRef.current = false;
      if (activeJobIdRef.current !== null) {
        maxRetiredJobIdRef.current = Math.max(
          maxRetiredJobIdRef.current,
          activeJobIdRef.current,
        );
      }
      activeJobIdRef.current = null;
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

  const launchChainSim = useCallback(
    async (req: ChainRequest) => {
      const seq = ++launchSeqRef.current;
      const reqTargetKey = chainTargetKey(req.target);
      // Retire previous active job ID and buffer events for the incoming job while awaiting IPC
      if (activeJobIdRef.current !== null) {
        maxRetiredJobIdRef.current = Math.max(
          maxRetiredJobIdRef.current,
          activeJobIdRef.current,
        );
      }
      activeJobIdRef.current = null;
      activeLaunchTargetKeyRef.current = reqTargetKey;
      pendingLaunchRef.current = true;
      eventBufferRef.current.clear();
      isRunningRef.current = true;
      setIsRunning(true);
      setSimErrorBundle(null);
      setLocalProgress(null);
      onSimProgressChangeRef.current?.(null);
      try {
        const started = await startChainSim(req);
        if (!isMountedRef.current || seq !== launchSeqRef.current) return;
        pendingLaunchRef.current = false;
        activeJobIdRef.current = started.job_id;

        const buffered = eventBufferRef.current.get(started.job_id) ?? [];
        eventBufferRef.current.clear();

        let reachedTerminal = false;
        let sawProgress = false;
        for (const ev of buffered) {
          const outcome = applySimEvent(ev, reqTargetKey);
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
        if (!isMountedRef.current || seq !== launchSeqRef.current) return;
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

  // Automatically simulate once Tauri listeners are bound and whenever chainRequest changes
  useEffect(() => {
    if (!listenersReady || !chainRequest) return;
    void launchChainSim(chainRequest);
  }, [listenersReady, chainRequest, launchChainSim]);

  const stopLocalSimState = useCallback(() => {
    launchSeqRef.current += 1;
    pendingLaunchRef.current = false;
    eventBufferRef.current.clear();
    if (activeJobIdRef.current !== null) {
      maxRetiredJobIdRef.current = Math.max(
        maxRetiredJobIdRef.current,
        activeJobIdRef.current,
      );
    }
    activeJobIdRef.current = null;
    isRunningRef.current = false;
    setIsRunning(false);
    setLocalProgress(null);
    onSimProgressChangeRef.current?.(null);
  }, []);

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

  const handleSavePreferredSource = useCallback(
    (itemId: string, sourceId: string) => {
      const next: PlayerProfile = {
        ...profile,
        preferred_sources: {
          ...profile.preferred_sources,
          [itemId]: sourceId,
        },
      };
      onChangeProfile(next);
      setPreferredNotice(`Saved preferred source for ${itemId.split(":").pop() ?? itemId}.`);
    },
    [profile, onChangeProfile],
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
      setAutoEquippingPathKey(node.node_path_key);
      setSimErrorBundle(null);
      try {
        const isCombat = sourceKindToCombatTarget(node.source_kind, catalog) !== null;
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
        if (!isMountedRef.current || seq !== autoEquipSeqRef.current) return;
        setAutoEquippingPathKey(null);
        setAutoEquipBanner({ nodeLabel: node.display_name, result });
        updateNodeOverride(node.node_path_key, (prev) => ({
          ...prev,
          loadout: result.recommended_loadout,
        }));
      } catch (err) {
        if (!isMountedRef.current || seq !== autoEquipSeqRef.current) return;
        setAutoEquippingPathKey(null);
        setSimErrorBundle({
          targetKey: reqTargetKey,
          message: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [chainRequest, catalog, objective, profile, updateNodeOverride],
  );

  const handleSaveAutoEquipToProfile = useCallback(async () => {
    if (!autoEquipBanner) return;
    const { skill_id, recommended_loadout } = autoEquipBanner.result;
    const next: PlayerProfile = {
      ...profile,
      skill_loadouts: {
        ...profile.skill_loadouts,
        [skill_id]: recommended_loadout,
      },
    };
    onChangeProfile(next);
    try {
      await onSaveProfile(next);
    } catch {
      // Error surfaced via parent status notice
    }
    if (isMountedRef.current) {
      setAutoEquipBanner(null);
    }
  }, [autoEquipBanner, profile, onChangeProfile, onSaveProfile]);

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

  const quickPickTargets = useMemo(() => {
    if (!catalog) return [];
    const picks: Array<{
      key: string;
      label: string;
      subtitle: string;
      iconUrl: string | null;
      target: ChainTarget;
    }> = [];
    for (const r of catalog.recipes) {
      if (isTier1DisabledEntity(r.id, r.display_name, r.category)) continue;
      const evalReq = evaluateRequirementsLocal(r.requirements, profile, catalog);
      if (!previewLocked && !evalReq.unlocked) continue;
      const skillName =
        catalog.skills.find((s) => s.id === r.skill_id)?.display_name ?? r.kind;
      picks.push({
        key: `${r.skill_id}:${r.id}`,
        label: r.display_name,
        subtitle: skillName,
        iconUrl: r.icon_url,
        target: r.target,
      });
      if (picks.length >= 8) break;
    }
    return picks;
  }, [catalog, profile, previewLocked]);

  const handleSubTabKeyDown = (e: React.KeyboardEvent, idx: number) => {
    if (e.key === "ArrowRight") {
      e.preventDefault();
      setSubTab(SUB_TABS[(idx + 1) % SUB_TABS.length].id);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      setSubTab(SUB_TABS[(idx - 1 + SUB_TABS.length) % SUB_TABS.length].id);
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
        onChangeObjective={setObjective}
        onRunNow={() => {
          if (listenersReady && chainRequest) void launchChainSim(chainRequest);
        }}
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
              onClick={() => void handleSaveAutoEquipToProfile()}
              className="inline-flex items-center gap-1 rounded-md bg-emerald-500/25 px-2.5 py-1 text-[11px] font-semibold text-emerald-100 hover:bg-emerald-500/35"
            >
              <Save className="h-3 w-3" aria-hidden="true" />
              Save Loadout to Profile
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

          {quickPickTargets.length > 0 && (
            <div className="mx-auto mt-5 max-w-3xl">
              <div className="mb-2 text-[11px] font-semibold tracking-wide text-slate-400 uppercase">
                Quick-Start Unlocked Activities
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
                    type="button"
                    role="tab"
                    id={`calc-subtab-${tab.id}`}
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
                nodeOverrides={nodeOverrides}
                keepByproducts={keepByproducts}
                autoEquippingPathKey={autoEquippingPathKey}
                onSwapSource={handleSwapSource}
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
