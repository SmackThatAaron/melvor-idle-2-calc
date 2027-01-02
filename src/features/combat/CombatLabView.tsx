import { PlannerLink } from "../planner/PlannerLink";
import { foodStats } from "../../lib/itemStats";
import {
  AlertTriangle,
  Calculator,
  CheckCircle2,
  Flame,
  Lock,
  Play,
  RefreshCw,
  RotateCcw,
  Save,
  Shield,
  ShieldAlert,
  ShieldCheck,
  Skull,
  Sliders,
  Sparkles,
  Swords,
  Wand2,
  X,
  Zap,
} from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";

import { getGameUiIcon } from "../../lib/gameIcons";
import { GameIcon } from "../../components/GameIcon";
import {
  formatCompact,
  formatGp,
  formatHours,
  formatNumber,
  formatPercent,
  shortEntityId,
} from "../../lib/format";
import { cancelSim, runAutoEquip, runCombatLab } from "../../lib/ipc";
import {
  buildCombatLabCacheKey,
  buildProfileCatalogFingerprint,
  formatCacheAge,
  getCachedCombatLab,
  setCachedCombatLab,
} from "../../lib/simCache";
import { acquireForegroundSim, type ForegroundReleaseFn } from "../../lib/simScheduler";
import {
  evaluateRequirementsLocal,
  type AutoEquipResult,
  type CatalogIndexDto,
  type ChainTarget,
  type CombatEncounterSummary,
  type CombatLabReport,
  type CombatLabRequest,
  type CombatTarget,
  type DungeonWaveSummary,
  type PlayerProfile,
  type ProgressionMode,
  type SyncStatusDto,
  type TrialDepth,
} from "../../lib/types";
import { StatInspectorDrawer } from "../calculator/StatInspectorDrawer";
import { isTier1DisabledEntity, resolveIconForEntity } from "../calculator/TargetPicker";
import { syncLegacyEquippedMirrors } from "../profile/legacyEquipped";
import { AutoEatGauge } from "./AutoEatGauge";
import { slayerAlternatives, slayerComparison, type SlayerComparison } from "./slayerPolicies";

export interface CombatLabViewProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  syncStatus: SyncStatusDto | null;
  previewLocked: boolean;
  trialDepth: TrialDepth;
  selectedTarget: CombatTarget | null;
  cancelGeneration?: number;
  onSelectTarget: (target: CombatTarget | null) => void;
  onChangeProfile: (next: PlayerProfile) => void;
  onSaveProfile: (profile?: PlayerProfile) => Promise<void>;
  onOpenCalculator: (target: ChainTarget, prepQuantity?: number) => void;
}

type CombatPickerKind = "enemy" | "dungeon" | "slayer";

function combatTargetKey(target: CombatTarget | null): string {
  return target ? JSON.stringify(target) : "";
}

function getCombatTargetKind(target: CombatTarget | null): CombatPickerKind {
  if (!target) return "enemy";
  if ("Dungeon" in target) return "dungeon";
  if ("SlayerMaster" in target) return "slayer";
  return "enemy";
}

function getAfkWindowHours(profile: PlayerProfile): number | null {
  const schedule = profile.afk_schedule;
  if (!schedule || schedule === "Continuous") return null;
  const window = "SingleWindow" in schedule ? schedule.SingleWindow : null;
  const hours = window?.hours ?? ("Repeating" in schedule ? schedule.Repeating[0] : 0);
  if (!Number.isFinite(hours) || hours <= 0) return null;
  const cap = window?.offline_cap_hours ?? profile.offline_cap_hours;
  return cap != null && Number.isFinite(cap) && cap > 0 ? Math.min(hours, cap) : hours;
}

function describeCombatTarget(
  target: CombatTarget | null,
  catalog: CatalogIndexDto | null,
): { label: string; subtitle: string; iconUrl: string | null } {
  if (!target) {
    return { label: "Select a combat target…", subtitle: "", iconUrl: null };
  }
  if ("Enemy" in target) {
    const enemy = catalog?.enemies.find((e) => e.id === target.Enemy);
    return {
      label: enemy?.display_name ?? shortEntityId(target.Enemy),
      subtitle: "Combat Enemy",
      iconUrl: enemy?.icon_url ?? resolveIconForEntity(catalog, target.Enemy),
    };
  }
  if ("EnemyInArea" in target) {
    const enemy = catalog?.enemies.find((e) => e.id === target.EnemyInArea.enemy_id);
    const area = catalog?.combat_areas.find((a) => a.id === target.EnemyInArea.area_id);
    return {
      label: enemy?.display_name ?? shortEntityId(target.EnemyInArea.enemy_id),
      subtitle: area ? `Enemy · ${area.display_name}` : "Combat Enemy",
      iconUrl: enemy?.icon_url ?? resolveIconForEntity(catalog, target.EnemyInArea.enemy_id),
    };
  }
  if ("Dungeon" in target) {
    const dungeon = catalog?.dungeons.find((d) => d.id === target.Dungeon);
    return {
      label: dungeon?.display_name ?? shortEntityId(target.Dungeon),
      subtitle: dungeon ? `Dungeon · ${dungeon.wave_count} waves` : "Dungeon",
      iconUrl: dungeon?.icon_url ?? resolveIconForEntity(catalog, target.Dungeon),
    };
  }
  const master = catalog?.slayer_masters.find((m) => m.id === target.SlayerMaster);
  return {
    label: master?.display_name ?? shortEntityId(target.SlayerMaster),
    subtitle: master ? `Slayer Master · ${master.enemy_ids.length} enemies` : "Slayer Master",
    iconUrl:
      master?.icon_url ??
      resolveIconForEntity(catalog, target.SlayerMaster, "MelvorBase:Slayer"),
  };
}

function findWorstDungeonWave(waves: DungeonWaveSummary[]): DungeonWaveSummary | null {
  if (waves.length === 0) return null;
  const damageMargin = (summary: CombatEncounterSummary) => {
    const limit = summary.auto_eat_safe_max_hit > 0
      ? summary.auto_eat_safe_max_hit
      : summary.player_snapshot.max_hitpoints - 1;
    return limit - summary.enemy_worst_case_hit;
  };
  let worst = waves[0];
  let worstMargin = damageMargin(worst.encounter_summary);
  for (const w of waves.slice(1)) {
    if (
      worst.encounter_summary.lethal_oneshot_warning &&
      !w.encounter_summary.lethal_oneshot_warning
    ) {
      continue;
    }
    const m = damageMargin(w.encounter_summary);
    if (
      (w.encounter_summary.lethal_oneshot_warning &&
        !worst.encounter_summary.lethal_oneshot_warning) ||
      m < worstMargin ||
      (Math.abs(m - worstMargin) < 1e-6 &&
        w.encounter_summary.enemy_worst_case_hit >
          worst.encounter_summary.enemy_worst_case_hit)
    ) {
      worst = w;
      worstMargin = m;
    }
  }
  return worst;
}

function formatHourly(val: number): string {
  if (!Number.isFinite(val)) return "—";
  if (Math.abs(val) >= 10_000) return formatCompact(val);
  if (Math.abs(val) >= 100) return formatNumber(val, 0);
  if (val === Math.trunc(val)) return formatNumber(val, 0);
  return formatNumber(val, 1);
}

function formatSlayerCount(val: number): string {
  if (!Number.isFinite(val)) return "—";
  if (Math.abs(val) < 1e-9) return "0";
  if (Math.abs(val) < 0.05) return formatNumber(val, 2);
  if (Math.abs(val) < 10 && Math.abs(val - Math.round(val)) > 1e-6) {
    return formatNumber(val, 1);
  }
  return formatNumber(val, 0);
}

function formatAttackSpeed(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "—";
  return `${(ms / 1000).toFixed(2)}s`;
}

export function CombatLabView({
  catalog,
  profile,
  syncStatus,
  previewLocked,
  trialDepth,
  selectedTarget,
  cancelGeneration = 0,
  onSelectTarget,
  onChangeProfile,
  onSaveProfile,
  onOpenCalculator,
}: CombatLabViewProps) {
  const [pickerKind, setPickerKind] = useState<CombatPickerKind>(() =>
    getCombatTargetKind(selectedTarget),
  );
  const [chosenDuration, setChosenDuration] = useState<number | null>(null);
  const afkWindowHours = getAfkWindowHours(profile);
  const durationHours = chosenDuration ?? afkWindowHours ?? 1;
  const [progressionMode, setProgressionMode] = useState<ProgressionMode>("Dynamic");
  const [fightingSlayerTask, setFightingSlayerTask] = useState<boolean>(false);
  const [includeConsumablesAutoEquip, setIncludeConsumablesAutoEquip] = useState<boolean>(false);

  const currentTargetKey = combatTargetKey(selectedTarget);

  const fingerprint = useMemo(
    () => buildProfileCatalogFingerprint(profile, catalog, null),
    [profile, catalog],
  );
  const [loadoutOverrideBundle, setLoadoutOverrideBundle] = useState<{
    targetKey: string;
    fingerprint: string;
    result: AutoEquipResult;
  } | null>(null);

  const activeAutoEquipResult =
    loadoutOverrideBundle?.targetKey === currentTargetKey &&
    loadoutOverrideBundle.fingerprint === fingerprint
      ? loadoutOverrideBundle.result
      : null;
  const activeLoadoutOverride = activeAutoEquipResult?.recommended_loadout ?? null;

  const [reportBundle, setReportBundle] = useState<{
    targetKey: string;
    durationHours: number;
    request: CombatLabRequest;
    isPrior?: boolean;
    report: CombatLabReport;
  } | null>(null);
  const [errorBundle, setErrorBundle] = useState<{
    targetKey: string;
    message: string;
  } | null>(null);
  const [isRunning, setIsRunning] = useState(false);
  const [comparison, setComparison] = useState<{
    source: CombatLabReport;
    rows: SlayerComparison[];
  } | null>(null);
  const [cachedFromAtMs, setCachedFromAtMs] = useState<number | null>(null);
  const [isAutoEquipping, setIsAutoEquipping] = useState(false);
  const [savingAutoEquip, setSavingAutoEquip] = useState(false);
  const [selectedWaveIndex, setSelectedWaveIndex] = useState<number | null>(null);
  const [statInspectorOpen, setStatInspectorOpen] = useState(false);

  // Shop edits replace the purchase map. Keep the UI mounted for unrelated edits.
  const reportProfile = reportBundle?.request?.profile;
  const visibleBundle =
    reportBundle?.targetKey === currentTargetKey &&
    reportProfile?.id === profile.id &&
    reportProfile.shop_purchases === profile.shop_purchases
      ? reportBundle
      : null;
  const report = visibleBundle?.report ?? null;
  const reportDurationHours =
    report?.window?.duration_hours ?? visibleBundle?.durationHours ?? durationHours;
  const simError =
    errorBundle && errorBundle.targetKey === currentTargetKey ? errorBundle.message : null;

  // StrictMode & sequence-ref cancellation hygiene
  const isMountedRef = useRef(true);
  const runSeqRef = useRef(0);
  const autoEquipSeqRef = useRef(0);
  const saveSeqRef = useRef(0);
  const isRunningRef = useRef(false);
  const isAutoEquippingRef = useRef(false);
  const catalogRef = useRef(catalog);
  catalogRef.current = catalog;
  const prevCancelGenRef = useRef(cancelGeneration);

  const waveCaptionId = useId();
  const slayerCaptionId = useId();
  const targetSelectId = useId();
  const areaSelectId = useId();

  const combatReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const releaseCombatSlot = useCallback(() => {
    const rel = combatReleaseRef.current;
    if (rel) {
      combatReleaseRef.current = null;
      rel();
    }
  }, []);

  const autoEquipReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const releaseAutoEquipSlot = useCallback(() => {
    const rel = autoEquipReleaseRef.current;
    if (rel) {
      autoEquipReleaseRef.current = null;
      rel();
    }
  }, []);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      const wasRunning = isRunningRef.current;
      const wasAutoEquipping = isAutoEquippingRef.current;
      isMountedRef.current = false;
      isRunningRef.current = false;
      isAutoEquippingRef.current = false;
      runSeqRef.current += 1;
      autoEquipSeqRef.current += 1;
      saveSeqRef.current += 1;
      releaseCombatSlot();
      releaseAutoEquipSlot();
      if (wasRunning) {
        void cancelSim("combat_lab").catch(() => {});
      }
      if (wasAutoEquipping) {
        void cancelSim("auto_equip").catch(() => {});
      }
    };
  }, [releaseCombatSlot, releaseAutoEquipSlot]);

  // Keep picker category synced when selectedTarget changes externally (e.g. from CalculatorView)
  useEffect(() => {
    if (selectedTarget) {
      setPickerKind(getCombatTargetKind(selectedTarget));
      setSelectedWaveIndex(null);
    }
  }, [selectedTarget]);

  // Invalidate in-flight Auto-Equip requests whenever target or profile changes
  useEffect(() => {
    const wasAutoEquipping = isAutoEquippingRef.current;
    autoEquipSeqRef.current += 1;
    isAutoEquippingRef.current = false;
    setIsAutoEquipping(false);
    releaseAutoEquipSlot();
    if (wasAutoEquipping) {
      void cancelSim("auto_equip").catch(() => {});
    }
  }, [currentTargetKey, fingerprint, releaseAutoEquipSlot]);

  // Respond to GlobalHeader cancelGeneration
  useEffect(() => {
    if (cancelGeneration === prevCancelGenRef.current) return;
    prevCancelGenRef.current = cancelGeneration;
    runSeqRef.current += 1;
    autoEquipSeqRef.current += 1;
    isRunningRef.current = false;
    isAutoEquippingRef.current = false;
    releaseCombatSlot();
    releaseAutoEquipSlot();
    setIsRunning(false);
    setIsAutoEquipping(false);
  }, [cancelGeneration, releaseCombatSlot, releaseAutoEquipSlot]);

  const combatRequest = useMemo<CombatLabRequest | null>(() => {
    if (!selectedTarget) return null;
    const isSlayerMaster = "SlayerMaster" in selectedTarget;
    const isDungeon = "Dungeon" in selectedTarget;
    return {
      profile,
      target: selectedTarget,
      loadout_override: activeLoadoutOverride,
      duration_hours: durationHours,
      trials: trialDepth === 10000 ? 1000 : 250,
      progression_mode: progressionMode,
      fighting_slayer_task: isSlayerMaster ? true : isDungeon ? false : fightingSlayerTask,
      slayer_master_id: isSlayerMaster ? selectedTarget.SlayerMaster : null,
      time_weather: profile.time_weather,
    };
  }, [
    selectedTarget,
    profile,
    fingerprint,
    activeLoadoutOverride,
    durationHours,
    trialDepth,
    progressionMode,
    fightingSlayerTask,
  ]);
  const recommendedReport = activeLoadoutOverride && !visibleBundle?.isPrior && visibleBundle?.request === combatRequest
    ? report
    : null;
  const recommendedHitRisk = recommendedReport?.lethal_oneshot_warning
    ?? activeAutoEquipResult?.recommended_lethal_oneshot_warning
    ?? false;
  const recommendedRisk = recommendedHitRisk || (recommendedReport?.death_probability ?? 0) > 0
    || (recommendedReport?.window?.stalled_trials ?? 0) > 0;

  const executeCombatLab = useCallback(
    async (req: CombatLabRequest, opts?: { forceRefresh?: boolean }) => {
      setComparison(null);
      const reqKey = combatTargetKey(req.target);
      const reqDuration = req.duration_hours ?? 1;
      const cacheKey = buildCombatLabCacheKey(req, catalogRef.current);
      const exactHit = getCachedCombatLab(cacheKey);
      const exact = exactHit && exactHit.profileId === req.profile.id ? exactHit : null;

      if (!opts?.forceRefresh && exact) {
        const wasRunning = isRunningRef.current;
        runSeqRef.current += 1;
        isRunningRef.current = false;
        releaseCombatSlot();
        setIsRunning(false);
        setErrorBundle(null);
        setReportBundle({
          targetKey: reqKey,
          durationHours: reqDuration,
          request: req,
          report: exact.value,
        });
        setCachedFromAtMs(exact.savedAtMs);
        if (wasRunning) {
          void cancelSim("combat_lab").catch(() => {});
        }
        return;
      }

      // Only retain an exact same-profile cached report during explicit refresh;
      // never show a prior save's survival/stock result across imports or cancels.
      if (opts?.forceRefresh && exact) {
        setReportBundle({
          targetKey: reqKey,
          durationHours: reqDuration,
          request: req,
          isPrior: false,
          report: exact.value,
        });
        setCachedFromAtMs(exact.savedAtMs);
      } else {
        setReportBundle(null);
        setCachedFromAtMs(null);
      }

      const seq = ++runSeqRef.current;
      const release = acquireForegroundSim();
      const prevRelease = combatReleaseRef.current;
      combatReleaseRef.current = release;
      prevRelease?.();
      isRunningRef.current = true;
      setIsRunning(true);
      setErrorBundle(null);

      try {
        const res = await runCombatLab(req);
        if (!isMountedRef.current || seq !== runSeqRef.current) return;
        isRunningRef.current = false;
        setIsRunning(false);
        setCachedCombatLab(cacheKey, req.profile.id, res);
        setCachedFromAtMs(null);
        setReportBundle({ targetKey: reqKey, durationHours: reqDuration, request: req, report: res });
      } catch (err) {
        if (!isMountedRef.current || seq !== runSeqRef.current) return;
        isRunningRef.current = false;
        setIsRunning(false);
        const msg = err instanceof Error ? err.message : String(err);
        if (/cancelled/i.test(msg)) {
          setReportBundle((prev) => (prev?.isPrior ? null : prev));
          setCachedFromAtMs((prev) => (exact ? prev : null));
          return;
        }
        setReportBundle((prev) => (prev?.isPrior ? null : prev));
        setCachedFromAtMs((prev) => (exact ? prev : null));
        setErrorBundle({
          targetKey: reqKey,
          message: msg,
        });
      } finally {
        if (combatReleaseRef.current === release) {
          combatReleaseRef.current = null;
        }
        release();
      }
    },
    [releaseCombatSlot],
  );

  useEffect(() => {
    if (!combatRequest) {
      const wasRunning = isRunningRef.current;
      runSeqRef.current += 1;
      isRunningRef.current = false;
      releaseCombatSlot();
      setIsRunning(false);
      if (wasRunning) {
        void cancelSim("combat_lab").catch(() => {});
      }
      return;
    }
    void executeCombatLab(combatRequest);
  }, [combatRequest, executeCombatLab, releaseCombatSlot]);

  const handleAutoEquipSafeCombat = useCallback(async () => {
    if (!selectedTarget) return;
    const seq = ++autoEquipSeqRef.current;
    const reqKey = combatTargetKey(selectedTarget);
    const release = acquireForegroundSim();
    const prevRelease = autoEquipReleaseRef.current;
    autoEquipReleaseRef.current = release;
    prevRelease?.();
    isAutoEquippingRef.current = true;
    setIsAutoEquipping(true);
    setErrorBundle(null);

    try {
      const res = await runAutoEquip({
        profile,
        target: { Combat: selectedTarget },
        goal: "BestCombatSafeAutoEat",
        include_consumables: includeConsumablesAutoEquip,
      });
      if (!isMountedRef.current || seq !== autoEquipSeqRef.current) return;
      isAutoEquippingRef.current = false;
      setIsAutoEquipping(false);
      setLoadoutOverrideBundle({
        targetKey: reqKey,
        fingerprint,
        result: res,
      });
    } catch (err) {
      if (!isMountedRef.current || seq !== autoEquipSeqRef.current) return;
      isAutoEquippingRef.current = false;
      setIsAutoEquipping(false);
      const msg = err instanceof Error ? err.message : String(err);
      if (/cancelled/i.test(msg)) {
        return;
      }
      setErrorBundle({
        targetKey: reqKey,
        message: msg,
      });
    } finally {
      if (autoEquipReleaseRef.current === release) {
        autoEquipReleaseRef.current = null;
      }
      release();
    }
  }, [selectedTarget, profile, fingerprint, includeConsumablesAutoEquip]);

  const handleSaveAutoEquipToProfile = useCallback(async () => {
    if (!activeAutoEquipResult || !selectedTarget || savingAutoEquip) return;
    const enemyId =
      "Enemy" in selectedTarget
        ? selectedTarget.Enemy
        : "EnemyInArea" in selectedTarget
          ? selectedTarget.EnemyInArea.enemy_id
          : null;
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
                [enemyId]: activeAutoEquipResult.recommended_loadout,
              },
            },
          }
        : syncLegacyEquippedMirrors(
            {
              ...profile,
              skill_loadouts: {
                ...profile.skill_loadouts,
                "MelvorBase:Combat": activeAutoEquipResult.recommended_loadout,
              },
            },
            profile,
          );
    const seq = ++saveSeqRef.current;
    setSavingAutoEquip(true);
    try {
      await onSaveProfile(next);
      if (!isMountedRef.current || seq !== saveSeqRef.current) return;
      setLoadoutOverrideBundle(null);
      onChangeProfile(next);
    } catch {
      // Keep profile unchanged and preview banner visible on failure; error surfaced via App status notice
    } finally {
      if (isMountedRef.current && seq === saveSeqRef.current) {
        setSavingAutoEquip(false);
      }
    }
  }, [
    activeAutoEquipResult,
    selectedTarget,
    savingAutoEquip,
    profile,
    onChangeProfile,
    onSaveProfile,
  ]);

  // Catalog lookup maps
  const itemMap = useMemo(
    () => new Map((catalog?.items ?? []).map((i) => [i.id, i])),
    [catalog?.items],
  );
  const enemyMap = useMemo(
    () => new Map((catalog?.enemies ?? []).map((e) => [e.id, e])),
    [catalog?.enemies],
  );
  const areaMap = useMemo(
    () => new Map((catalog?.combat_areas ?? []).map((a) => [a.id, a])),
    [catalog?.combat_areas],
  );
  const prayerMap = useMemo(
    () => new Map((catalog?.prayers ?? []).map((p) => [p.id, p])),
    [catalog?.prayers],
  );
  const skillNameMap = useMemo(
    () => new Map((catalog?.skills ?? []).map((s) => [s.id, s.display_name])),
    [catalog?.skills],
  );

  // Target Picker option lists (honoring previewLocked, area unlock requirements, and Tier-1 stripping)
  const enemyOptions = useMemo(() => {
    if (!catalog) return [];
    const out: Array<{
      id: string;
      label: string;
      unlocked: boolean;
      lockReason: string;
      areaIds: string[];
      defaultAreaId: string | null;
      iconUrl: string | null;
    }> = [];
    for (const e of catalog.enemies) {
      if (isTier1DisabledEntity(e.id, e.display_name)) continue;
      const areas = e.area_ids
        .map((aid) => areaMap.get(aid))
        .filter((a): a is NonNullable<typeof a> => Boolean(a));

      let unlocked = false;
      let lockReason = "Locked";
      let defaultAreaId: string | null = e.area_ids[0] ?? null;

      if (areas.length > 0) {
        let firstEval = evaluateRequirementsLocal(
          [...areas[0].unlock_requirements, ...e.requirements],
          profile,
          catalog,
        );
        if (firstEval.unlocked) {
          unlocked = true;
          lockReason = "";
          defaultAreaId = areas[0].id;
        } else {
          lockReason = firstEval.reasons[0] ?? "Locked";
          defaultAreaId = areas[0].id;
          for (const candidate of areas.slice(1)) {
            const candEval = evaluateRequirementsLocal(
              [...candidate.unlock_requirements, ...e.requirements],
              profile,
              catalog,
            );
            if (candEval.unlocked) {
              unlocked = true;
              lockReason = "";
              defaultAreaId = candidate.id;
              break;
            }
          }
        }
      } else {
        const evalRes = evaluateRequirementsLocal(e.requirements, profile, catalog);
        unlocked = evalRes.unlocked;
        lockReason = evalRes.reasons[0] ?? "Locked";
      }

      if (!previewLocked && !unlocked) continue;
      out.push({
        id: e.id,
        label: e.display_name,
        unlocked,
        lockReason,
        areaIds: e.area_ids,
        defaultAreaId,
        iconUrl: e.icon_url,
      });
    }
    return out;
  }, [catalog, areaMap, profile, previewLocked]);

  const dungeonOptions = useMemo(() => {
    if (!catalog) return [];
    const out: Array<{
      id: string;
      label: string;
      waveCount: number;
      unlocked: boolean;
      lockReason: string;
      iconUrl: string | null;
    }> = [];
    for (const d of catalog.dungeons) {
      if (isTier1DisabledEntity(d.id, d.display_name, d.category)) continue;
      const evalRes = evaluateRequirementsLocal(d.unlock_requirements, profile, catalog);
      if (!previewLocked && !evalRes.unlocked) continue;
      out.push({
        id: d.id,
        label: d.display_name,
        waveCount: d.wave_count,
        unlocked: evalRes.unlocked,
        lockReason: evalRes.reasons[0] ?? "Locked",
        iconUrl: d.icon_url,
      });
    }
    return out;
  }, [catalog, profile, previewLocked]);

  const slayerOptions = useMemo(() => {
    if (!catalog) return [];
    const out: Array<{
      id: string;
      label: string;
      enemyCount: number;
      unlocked: boolean;
      lockReason: string;
      iconUrl: string | null;
    }> = [];
    for (const m of catalog.slayer_masters) {
      if (isTier1DisabledEntity(m.id, m.display_name)) continue;
      const evalRes = evaluateRequirementsLocal(m.unlock_requirements, profile, catalog);
      if (!previewLocked && !evalRes.unlocked) continue;
      out.push({
        id: m.id,
        label: m.display_name,
        enemyCount: m.enemy_ids.length,
        unlocked: evalRes.unlocked,
        lockReason: evalRes.reasons[0] ?? "Locked",
        iconUrl: m.icon_url,
      });
    }
    return out;
  }, [catalog, profile, previewLocked]);

  const selectedEnemyId =
    selectedTarget && "Enemy" in selectedTarget
      ? selectedTarget.Enemy
      : selectedTarget && "EnemyInArea" in selectedTarget
        ? selectedTarget.EnemyInArea.enemy_id
        : "";
  const selectedAreaId =
    selectedTarget && "EnemyInArea" in selectedTarget
      ? selectedTarget.EnemyInArea.area_id
      : "";
  const selectedDungeonId =
    selectedTarget && "Dungeon" in selectedTarget ? selectedTarget.Dungeon : "";
  const selectedSlayerMasterId =
    selectedTarget && "SlayerMaster" in selectedTarget ? selectedTarget.SlayerMaster : "";

  const currentEnemyAreas = useMemo(() => {
    if (!selectedEnemyId) return [];
    const enemy = enemyMap.get(selectedEnemyId);
    const out: Array<{
      area: NonNullable<ReturnType<typeof areaMap.get>>;
      unlocked: boolean;
      lockReason: string;
    }> = [];
    for (const aid of enemy?.area_ids ?? []) {
      const area = areaMap.get(aid);
      if (!area) continue;
      const evalRes = evaluateRequirementsLocal(area.unlock_requirements, profile, catalog);
      if (!previewLocked && !evalRes.unlocked && aid !== selectedAreaId) continue;
      out.push({
        area,
        unlocked: evalRes.unlocked,
        lockReason: evalRes.reasons[0] ?? "Locked",
      });
    }
    return out;
  }, [selectedEnemyId, selectedAreaId, enemyMap, areaMap, profile, catalog, previewLocked]);

  const targetMeta = useMemo(
    () => describeCombatTarget(selectedTarget, catalog),
    [selectedTarget, catalog],
  );

  // Determine worst wave & inspected encounter for Auto-Eat Gauge & Player vs Enemy card
  const worstDungeonWave = useMemo(
    () => (report ? findWorstDungeonWave(report.dungeon_waves) : null),
    [report],
  );

  const inspectedEncounter: CombatEncounterSummary | null = useMemo(() => {
    if (!report) return null;
    if (report.dungeon_waves.length > 0) {
      if (selectedWaveIndex != null) {
        const match = report.dungeon_waves.find((w) => w.wave_index === selectedWaveIndex);
        if (match) return match.encounter_summary;
      }
      return worstDungeonWave?.encounter_summary ?? report.encounter_summary ?? null;
    }
    return report.encounter_summary ?? null;
  }, [report, selectedWaveIndex, worstDungeonWave]);

  const gaugeEncounter: CombatEncounterSummary | null = useMemo(() => {
    if (!report) return null;
    if (report.dungeon_waves.length > 0 && worstDungeonWave) {
      return worstDungeonWave.encounter_summary;
    }
    return report.encounter_summary ?? null;
  }, [report, worstDungeonWave]);

  const equippedFoodItem =
    report?.loadout_used.food?.enabled && report.loadout_used.food.item_id
      ? itemMap.get(report.loadout_used.food.item_id)
      : null;
  const equippedPotionItem =
    report?.loadout_used.potion?.enabled && report.loadout_used.potion.item_id
      ? itemMap.get(report.loadout_used.potion.item_id)
      : null;
  const equippedAmmoItem = useMemo(() => {
    const lo = report?.loadout_used;
    if (!lo) return null;
    if (lo.ammo?.enabled && lo.ammo.item_id) {
      return itemMap.get(lo.ammo.item_id) ?? null;
    }
    const ammoSlotId = lo.equipment["MelvorBase:Ammo"];
    if (ammoSlotId) {
      return itemMap.get(ammoSlotId) ?? null;
    }
    const weaponId = lo.equipment["MelvorBase:Weapon"];
    const weaponItem = weaponId ? itemMap.get(weaponId) : null;
    if (weaponItem?.ammo_type) {
      return weaponItem;
    }
    return null;
  }, [report, itemMap]);

  const activePrayerNames = useMemo(() => {
    if (!report) return [];
    return Object.values(report.loadout_used.prayers)
      .filter(Boolean)
      .map((pid) => prayerMap.get(pid)?.display_name ?? shortEntityId(pid));
  }, [report, prayerMap]);

  const alternatives = useMemo(() =>
    catalog && combatRequest && report && !visibleBundle?.isPrior && visibleBundle?.request === combatRequest
      ? slayerAlternatives(catalog, combatRequest, report)
      : [], [catalog, combatRequest, report, visibleBundle]);

  async function compareSlayerRules() {
    if (!report || isRunningRef.current || !alternatives.length) return;
    const baseline = slayerComparison(report);
    if (!baseline) return;
    // Combat Lab has one native cancellation channel. Keep these requests
    // sequential and bind the comparison to the exact displayed report.
    const seq = ++runSeqRef.current;
    const release = acquireForegroundSim();
    const prevRelease = combatReleaseRef.current;
    combatReleaseRef.current = release;
    prevRelease?.();
    isRunningRef.current = true;
    setIsRunning(true);
    setErrorBundle(null);
    const rows = [baseline];
    setComparison({ source: report, rows: [...rows] });
    try {
      for (const option of alternatives) {
        const result = await runCombatLab(option.order);
        if (!isMountedRef.current || seq !== runSeqRef.current) return;
        const row = slayerComparison(result, option);
        if (row) rows.push(row);
        setComparison({ source: report, rows: [...rows] });
      }
    } catch (err) {
      if (!isMountedRef.current || seq !== runSeqRef.current) return;
      const message = err instanceof Error ? err.message : String(err);
      if (!/cancelled/i.test(message)) setErrorBundle({ targetKey: currentTargetKey, message });
    } finally {
      if (isMountedRef.current && seq === runSeqRef.current) {
        isRunningRef.current = false;
        setIsRunning(false);
      }
      if (combatReleaseRef.current === release) combatReleaseRef.current = null;
      release();
    }
  }

  // Build Slayer Master pool rows combining catalog pool + profile block/skip/extend + sim telemetry
  const slayerPoolRows = useMemo(() => {
    if (!selectedSlayerMasterId || !catalog) return [];
    const master = catalog.slayer_masters.find((m) => m.id === selectedSlayerMasterId);
    const prefs = profile.slayer_preferences.masters[selectedSlayerMasterId];
    const blocked = new Set(report?.slayer_blocked_enemies ?? []);
    const skipped = new Set([
      ...(prefs?.skipped_enemies ?? []),
      ...(profile.slayer_preferences.global_skip_enemies ?? []),
    ]);
    const extended = new Set(prefs?.extended_enemies ?? []);

    const enemyIdOrder = new Set<string>(master?.enemy_ids ?? []);
    for (const eid of Object.keys(report?.slayer_per_enemy ?? {})) {
      enemyIdOrder.add(eid);
    }

    const totalAssigned = Object.values(report?.slayer_per_enemy ?? {}).reduce(
      (sum, entry) => sum + entry.tasks_assigned,
      0,
    );

    return Array.from(enemyIdOrder).map((eid) => {
      const enemy = enemyMap.get(eid);
      const breakdown = report?.slayer_per_enemy[eid] ?? null;
      const areaId =
        breakdown?.area_id ||
        master?.areas.find((aid) => enemy?.area_ids.includes(aid)) ||
        enemy?.area_ids[0] ||
        "";
      const area = areaId ? areaMap.get(areaId) : null;
      const isBlocked = blocked.has(eid);
      const isSkipped = (breakdown?.tasks_skipped ?? 0) > 0;
      const isExtended = (breakdown?.tasks_extended ?? 0) > 0;
      const unavailable = report?.slayer_available_enemies != null &&
        !report.slayer_available_enemies.includes(eid);

      const elapsed = breakdown?.elapsed_hours ?? 0;
      const kph = elapsed > 1e-6 && breakdown ? breakdown.kills / elapsed : 0;
      const slayerXpHr = elapsed > 1e-6 && breakdown ? breakdown.slayer_xp / elapsed : 0;
      const slayerCoinsHr =
        elapsed > 1e-6 && breakdown ? breakdown.slayer_coins_gross / elapsed : 0;
      const share =
        totalAssigned > 0 && breakdown ? breakdown.tasks_assigned / totalAssigned : 0;

      return {
        enemyId: eid,
        enemyName: enemy?.display_name ?? shortEntityId(eid),
        iconUrl: enemy?.icon_url ?? resolveIconForEntity(catalog, eid),
        areaId,
        areaName: area?.display_name ?? (areaId ? shortEntityId(areaId) : "—"),
        status: isBlocked ? "Blocked" : unavailable ? "Unavailable"
          : isSkipped ? "Skipped" : isExtended ? "Extended" : "Active",
        ruleNote: isBlocked && breakdown?.kills ? "Current task still applies"
          : !isBlocked && prefs?.blocked_enemies.includes(eid) ? "Block inactive"
          : !unavailable && skipped.has(eid) && !isSkipped ? "Reroll requested, none used"
          : !unavailable && extended.has(eid) && !isExtended ? "Extension requested, none used"
          : null,
        tasksAssigned: breakdown?.tasks_assigned ?? 0,
        tasksCompleted: breakdown?.tasks_completed ?? 0,
        tasksSkipped: breakdown?.tasks_skipped ?? 0,
        tasksExtended: breakdown?.tasks_extended ?? 0,
        taskShare: share,
        killsPerHr: kph,
        slayerXpPerHr: slayerXpHr,
        slayerCoinsPerHr: slayerCoinsHr,
        deaths: breakdown?.deaths ?? 0,
      };
    });
  }, [selectedSlayerMasterId, catalog, profile.slayer_preferences, report?.slayer_per_enemy, report?.slayer_blocked_enemies, report?.slayer_available_enemies, enemyMap, areaMap]);

  const handlePickerKindSwitch = (kind: CombatPickerKind) => {
    setPickerKind(kind);
    if (kind === "enemy") {
      const e = enemyOptions[0];
      onSelectTarget(
        e
          ? e.defaultAreaId
            ? { EnemyInArea: { enemy_id: e.id, area_id: e.defaultAreaId } }
            : { Enemy: e.id }
          : null,
      );
    } else if (kind === "dungeon") {
      onSelectTarget(dungeonOptions[0] ? { Dungeon: dungeonOptions[0].id } : null);
    } else {
      onSelectTarget(slayerOptions[0] ? { SlayerMaster: slayerOptions[0].id } : null);
    }
  };

  if (!catalog) {
    return (
      <section className="mx-auto max-w-2xl rounded-xl border border-slate-800 bg-slate-900/70 p-8 text-center">
        <Shield className="mx-auto mb-3 h-8 w-8 text-amber-400" aria-hidden="true" />
        <h1 className="text-base font-bold text-slate-100">Combat &amp; Auto-Eat Lab</h1>
        <p className="mt-2 text-xs text-slate-400">
          Sync your Melvor Idle 2 Steam installation to run Auto-Eat safety checks,
          Dungeon wave diagnostics, and Slayer Master pool simulations.
        </p>
      </section>
    );
  }

  return (
    <div className="space-y-3">
      <section className="combat-title mi2-card">
        <GameIcon iconUrl={targetMeta.iconUrl ?? getGameUiIcon(catalog,"combat")} label={targetMeta.label} size={48} decorative className="mi2-sprite"/>
        <div>
          <h1>{selectedTarget ? targetMeta.label : "Combat lab"}</h1>
          <p>{selectedTarget ? "Combat lab · " + profile.name : "Check Auto-Eat, food use and survival before starting a fight."}</p>
        </div>
        {gaugeEncounter && report && <div className="combat-limit">
          <strong className={gaugeEncounter.lethal_oneshot_warning ? "loss" : ""}>
            Worst hit · {formatNumber(gaugeEncounter.enemy_worst_case_hit)} HP
          </strong>
          <p>{gaugeEncounter.auto_eat_safe_max_hit > 0
            ? `Auto-Eat limit · ${formatNumber(gaugeEncounter.auto_eat_safe_max_hit)} HP`
            : "Auto-Eat inactive"}</p>
        </div>}
      </section>
      {/* Top Target Picker & Combat Controls */}
      <section
        aria-label="Combat Lab target and simulation controls"
        className="mi2-card p-3.5"
      >
        <div className="flex flex-wrap items-center gap-2.5">
          {/* Category Switcher */}
          <div
            role="group"
            aria-label="Combat target category"
            className="inline-flex overflow-hidden rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)]"
          >
            {(
              [
                { id: "enemy", label: "Enemies" },
                { id: "dungeon", label: "Dungeons" },
                { id: "slayer", label: "Slayer Masters" },
              ] as const
            ).map((cat) => (
              <button
                key={cat.id}
                type="button"
                aria-pressed={pickerKind === cat.id}
                onClick={() => handlePickerKindSwitch(cat.id)}
                className={`px-2.5 py-1.5 text-xs font-semibold transition ${
                  pickerKind === cat.id
                    ? "bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                    : "text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
                }`}
              >
                {cat.label}
              </button>
            ))}
          </div>

          {/* Target Select */}
          <div className="flex min-w-[230px] flex-1 items-center gap-2">
            {selectedTarget && (
              <GameIcon
                iconUrl={targetMeta.iconUrl}
                label={targetMeta.label}
                size={22}
                decorative
              />
            )}
            <label htmlFor={targetSelectId} className="visually-hidden">
              Select combat target
            </label>
            <select
              id={targetSelectId}
              aria-label="Combat target"
              value={
                pickerKind === "enemy"
                  ? selectedEnemyId
                  : pickerKind === "dungeon"
                    ? selectedDungeonId
                    : selectedSlayerMasterId
              }
              onChange={(e) => {
                const id = e.target.value;
                if (!id) {
                  onSelectTarget(null);
                  return;
                }
                if (pickerKind === "enemy") {
                  const found = enemyOptions.find((x) => x.id === id);
                  const areaId = found?.defaultAreaId;
                  onSelectTarget(
                    areaId ? { EnemyInArea: { enemy_id: id, area_id: areaId } } : { Enemy: id },
                  );
                } else if (pickerKind === "dungeon") {
                  onSelectTarget({ Dungeon: id });
                } else {
                  onSelectTarget({ SlayerMaster: id });
                }
              }}
              className="min-w-0 flex-1 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs font-medium text-slate-100"
            >
              <option value="">
                {pickerKind === "enemy"
                  ? "Select an enemy…"
                  : pickerKind === "dungeon"
                    ? "Select a dungeon…"
                    : "Select a Slayer Master…"}
              </option>
              {pickerKind === "enemy" &&
                selectedEnemyId &&
                !enemyOptions.some((e) => e.id === selectedEnemyId) && (
                  <option value={selectedEnemyId}>
                    {targetMeta.label} [Current Target]
                  </option>
                )}
              {pickerKind === "enemy" &&
                enemyOptions.map((e) => (
                  <option key={e.id} value={e.id}>
                    {e.unlocked ? e.label : `${e.label} [Locked: ${e.lockReason}]`}
                  </option>
                ))}
              {pickerKind === "dungeon" &&
                selectedDungeonId &&
                !dungeonOptions.some((d) => d.id === selectedDungeonId) && (
                  <option value={selectedDungeonId}>
                    {targetMeta.label} [Current Target]
                  </option>
                )}
              {pickerKind === "dungeon" &&
                dungeonOptions.map((d) => (
                  <option key={d.id} value={d.id}>
                    {d.unlocked
                      ? `${d.label} (${d.waveCount} waves)`
                      : `${d.label} [Locked: ${d.lockReason}]`}
                  </option>
                ))}
              {pickerKind === "slayer" &&
                selectedSlayerMasterId &&
                !slayerOptions.some((m) => m.id === selectedSlayerMasterId) && (
                  <option value={selectedSlayerMasterId}>
                    {targetMeta.label} [Current Target]
                  </option>
                )}
              {pickerKind === "slayer" &&
                slayerOptions.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.unlocked
                      ? `${m.label} (${m.enemyCount} enemies)`
                      : `${m.label} [Locked: ${m.lockReason}]`}
                  </option>
                ))}
            </select>
          </div>

          {/* Optional Combat Area Selector for Enemies appearing in 1+ areas */}
          {pickerKind === "enemy" && selectedEnemyId && currentEnemyAreas.length > 0 && (
            <div className="flex items-center gap-1.5">
              <label htmlFor={areaSelectId} className="text-[11px] font-medium text-slate-400">
                Area
              </label>
              <select
                id={areaSelectId}
                aria-label="Combat area"
                value={selectedAreaId}
                onChange={(e) => {
                  const areaId = e.target.value;
                  onSelectTarget(
                    areaId
                      ? { EnemyInArea: { enemy_id: selectedEnemyId, area_id: areaId } }
                      : { Enemy: selectedEnemyId },
                  );
                }}
                className="rounded-md border border-slate-700 bg-slate-950 px-2 py-1.5 text-xs text-slate-100"
              >
                <option value="">Default Area (Auto)</option>
                {currentEnemyAreas.map(({ area, unlocked, lockReason }) => (
                  <option key={area.id} value={area.id}>
                    {area.display_name}
                    {area.darkness > 0
                      ? ` · Darkness ${area.darkness} (-${Math.min(area.darkness, 20) * 5}% w/o Light)`
                      : ""}
                    {!unlocked ? ` [Locked: ${lockReason}]` : ""}
                  </option>
                ))}
              </select>
            </div>
          )}

          {/* Duration Selector */}
          <div className="flex items-center gap-1.5">
            <label htmlFor="combat-duration-select" className="text-[11px] font-medium text-slate-400">
              Window
            </label>
            <select
              id="combat-duration-select"
              value={chosenDuration ?? "default"}
              onChange={(e) => setChosenDuration(e.target.value === "default" ? null : Number(e.target.value))}
              className="rounded-md border border-slate-700 bg-slate-950 px-2 py-1.5 text-xs text-slate-100"
            >
              <option value="default">{afkWindowHours == null ? "1h" : `Next AFK window (${formatHours(afkWindowHours)})`}</option>
              {afkWindowHours != null && <option value={1}>1h</option>}
              <option value={4}>4h</option>
              <option value={12}>12h</option>
              <option value={24}>24h</option>
            </select>
          </div>

          {/* Simulate Button */}
          <div className="flex items-center gap-2">
            <PlannerLink text={progressionMode === "Dynamic" ? "Plan AFK supplies" : "Plan AFK supplies (dynamic XP)"} goal={combatRequest && {Combat:{target:combatRequest.target,
              duration_hours:chosenDuration,loadout_override:combatRequest.loadout_override,fighting_slayer_task:combatRequest.fighting_slayer_task}}} />
            {report && !visibleBundle?.isPrior && cachedFromAtMs !== null && !isRunning && (
              <span
                data-testid="combat-cache-badge"
                className="rounded border border-emerald-500/35 bg-emerald-500/10 px-2 py-1 text-[10.5px] font-medium text-emerald-200"
              >
                Cached · {formatCacheAge(cachedFromAtMs)}
              </span>
            )}
            {report && !visibleBundle?.isPrior && cachedFromAtMs !== null && isRunning && (
              <span className="rounded border border-sky-500/35 bg-sky-500/10 px-2 py-1 text-[10.5px] font-medium text-sky-200">
                Updating cached…
              </span>
            )}
            <button
              type="button"
              disabled={!combatRequest || isRunning}
              onClick={() => {
                if (combatRequest) void executeCombatLab(combatRequest, { forceRefresh: true });
              }}
              className="inline-flex items-center gap-1.5 rounded-md bg-amber-500 px-3 py-1.5 text-xs font-semibold text-slate-950 transition hover:bg-amber-400 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {isRunning ? (
                <RefreshCw className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <Play className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              {isRunning ? "Simulating…" : "Simulate"}
            </button>
          </div>
        </div>

        {/* Action Row: Progression, Slayer Task Toggle, Auto-Equip Safe Combat, Calculator Link, Stat Inspector */}
        <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 border-t border-slate-800/80 pt-2.5 text-xs">
          <div className="flex flex-wrap items-center gap-2.5">
            <div
              role="group"
              aria-label="Combat progression mode"
              className="inline-flex overflow-hidden rounded-md border border-slate-700 bg-slate-950"
            >
              <button
                type="button"
                aria-pressed={progressionMode === "FrozenSnapshot"}
                onClick={() => setProgressionMode("FrozenSnapshot")}
                className={`px-2 py-1 text-[11px] font-medium ${
                  progressionMode === "FrozenSnapshot"
                    ? "bg-slate-700 text-slate-100"
                    : "text-slate-400 hover:text-slate-200"
                }`}
              >
                Frozen Snapshot
              </button>
              <button
                type="button"
                aria-pressed={progressionMode === "Dynamic"}
                onClick={() => setProgressionMode("Dynamic")}
                className={`px-2 py-1 text-[11px] font-medium ${
                  progressionMode === "Dynamic"
                    ? "bg-emerald-500/20 text-emerald-200"
                    : "text-slate-400 hover:text-slate-200"
                }`}
              >
                Dynamic Leveling
              </button>
            </div>

            {pickerKind === "enemy" && (
              <label className="inline-flex items-center gap-1.5 text-xs text-slate-300">
                <input
                  type="checkbox"
                  checked={fightingSlayerTask}
                  onChange={(e) => setFightingSlayerTask(e.target.checked)}
                />
                <span>On Slayer Task</span>
              </label>
            )}

            <label className="inline-flex items-center gap-1.5 text-xs text-slate-300">
              <input
                type="checkbox"
                checked={includeConsumablesAutoEquip}
                onChange={(e) => setIncludeConsumablesAutoEquip(e.target.checked)}
              />
              <span>Include Food / Potions in Auto-Equip</span>
            </label>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={!selectedTarget || isAutoEquipping}
              onClick={() => void handleAutoEquipSafeCombat()}
              className="inline-flex items-center gap-1.5 rounded-md border border-emerald-500/50 bg-emerald-500/15 px-3 py-1.5 text-xs font-semibold text-emerald-100 transition hover:bg-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-50"
            >
              {isAutoEquipping ? (
                <RefreshCw className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <Wand2 className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              {isAutoEquipping ? "Optimizing…" : "Auto-Equip Safe Combat"}
            </button>

            <button
              type="button"
              disabled={!selectedTarget}
              onClick={() => {
                if (selectedTarget) {
                  onOpenCalculator({ Combat: selectedTarget });
                }
              }}
              className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-semibold text-slate-100 transition hover:border-amber-500/50 hover:bg-slate-700 disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Calculator className="h-3.5 w-3.5 text-amber-400" aria-hidden="true" />
              Open in XP Calculator
            </button>

            <button
              type="button"
              disabled={!report}
              onClick={() => setStatInspectorOpen(true)}
              className="inline-flex items-center gap-1.5 rounded-md border border-sky-500/40 bg-sky-500/10 px-3 py-1.5 text-xs font-semibold text-sky-200 transition hover:bg-sky-500/20 disabled:cursor-not-allowed disabled:opacity-50"
            >
              <Sliders className="h-3.5 w-3.5" aria-hidden="true" />
              Inspect Stat Breakdown
            </button>
          </div>
        </div>
      </section>

      {/* Auto-Equip Preview Banner */}
      {activeAutoEquipResult && (
        <div className="space-y-2">
          <div
            role="status"
            className={`flex flex-wrap items-center justify-between gap-2 rounded-xl border px-3.5 py-2 text-xs tabular-nums ${
              recommendedRisk
                ? "border-amber-500/50 bg-amber-500/10 text-amber-100"
                : "border-slate-700 bg-slate-900/80 text-slate-100"
            }`}
          >
            <div className="flex flex-wrap items-center gap-2">
              {recommendedRisk ? (
                <AlertTriangle className="h-4 w-4 text-amber-400" aria-hidden="true" />
              ) : (
                <CheckCircle2 className="h-4 w-4 text-emerald-400" aria-hidden="true" />
              )}
              <span>
                <strong>Auto-Equip loadout preview</strong> ·{" "}
                {activeAutoEquipResult.slot_diffs.length} slot changes ·{" "}
                {recommendedReport ? (
                  <>{Math.round(recommendedReport.death_probability * recommendedReport.trials_completed)} of {recommendedReport.trials_completed} trials died in {formatHours(reportDurationHours)}</>
                ) : (
                  <>Checking the {formatHours(durationHours)} window</>
                )}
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
                disabled={savingAutoEquip}
                onClick={() => setLoadoutOverrideBundle(null)}
                className="inline-flex items-center gap-1 rounded-md border border-slate-700 bg-slate-900 px-2 py-1 text-[11px] font-medium text-slate-300 hover:bg-slate-800 disabled:cursor-not-allowed disabled:opacity-50"
              >
                <RotateCcw className="h-3 w-3" aria-hidden="true" />
                Revert
              </button>
            </div>
          </div>

          {(activeAutoEquipResult.warnings.length > 0 ||
            recommendedHitRisk) && (
            <div
              role="alert"
              data-testid="auto-equip-warnings-banner"
              className="rounded-xl border border-amber-500/50 bg-amber-500/10 px-3.5 py-2 text-xs text-amber-100"
            >
              <div className="flex items-center gap-1.5 font-semibold text-amber-200">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-400" aria-hidden="true" />
                <span>Auto-Equip Warnings</span>
              </div>
              <ul className="mt-1 space-y-0.5 text-[11px] text-amber-100/90">
                {recommendedHitRisk && (
                  <li>
                    A hit can bypass Auto-Eat with this loadout. Check the damage and food details below.
                  </li>
                )}
                {activeAutoEquipResult.warnings.map((w, idx) => (
                  <li key={`${idx}-${w}`}>• {w}</li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}

      {/* Error Banner */}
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
            aria-label="Dismiss combat error"
            onClick={() => setErrorBundle(null)}
            className="rounded p-0.5 hover:bg-rose-500/20"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Empty State */}
      {!selectedTarget && (
        <section className="rounded-xl border border-slate-800 bg-slate-900/70 p-8 text-center">
          <Swords className="mx-auto mb-3 h-8 w-8 text-amber-400" aria-hidden="true" />
          <h1 className="text-base font-bold text-slate-100">
            Select an Enemy, Dungeon, or Slayer Master
          </h1>
          <p className="mx-auto mt-1.5 max-w-xl text-xs text-slate-400">
            Choose a target above or start with an unlocked encounter below.
          </p>

          {(enemyOptions.length > 0 || dungeonOptions.length > 0 || slayerOptions.length > 0) && (
            <div className="mx-auto mt-5 flex max-w-3xl flex-wrap justify-center gap-2">
              {enemyOptions.slice(0, 4).map((e) => (
                <button
                  key={`quick-enemy-${e.id}`}
                  type="button"
                  onClick={() =>
                    onSelectTarget(
                      e.defaultAreaId
                        ? { EnemyInArea: { enemy_id: e.id, area_id: e.defaultAreaId } }
                        : { Enemy: e.id },
                    )
                  }
                  className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-950/90 px-3 py-1.5 text-xs font-medium text-slate-200 hover:border-amber-500/60"
                >
                  <GameIcon iconUrl={e.iconUrl} label={e.label} size={18} decorative />
                  <span>{e.label}</span>
                  {!e.unlocked && <Lock className="h-3 w-3 text-amber-400" aria-hidden="true" />}
                </button>
              ))}
              {dungeonOptions.slice(0, 2).map((d) => (
                <button
                  key={`quick-dungeon-${d.id}`}
                  type="button"
                  onClick={() => onSelectTarget({ Dungeon: d.id })}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-950/90 px-3 py-1.5 text-xs font-medium text-slate-200 hover:border-amber-500/60"
                >
                  <GameIcon iconUrl={d.iconUrl} label={d.label} size={18} decorative />
                  <span>{d.label}</span>
                  <span className="text-[10px] text-slate-400">({d.waveCount}w)</span>
                </button>
              ))}
              {slayerOptions.slice(0, 2).map((m) => (
                <button
                  key={`quick-slayer-${m.id}`}
                  type="button"
                  onClick={() => onSelectTarget({ SlayerMaster: m.id })}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-950/90 px-3 py-1.5 text-xs font-medium text-slate-200 hover:border-amber-500/60"
                >
                  <GameIcon iconUrl={m.iconUrl} label={m.label} size={18} decorative />
                  <span>{m.label}</span>
                </button>
              ))}
            </div>
          )}
        </section>
      )}

      {/* Active Report Workspace */}
      {selectedTarget && report && (
        <div className="space-y-3">
          {/* Top KPI Strip */}
          <section
            aria-label="Combat simulation key metrics"
            className="grid grid-cols-2 gap-2.5 lg:grid-cols-5"
          >
            <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3 tabular-nums">
              <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                {selectedDungeonId ? "Dungeon clears" : selectedSlayerMasterId ? "Slayer tasks" : "Kills"} {report.window ? "this window" : "/ active hr"}
              </div>
              <div className="mt-1 text-base font-bold text-slate-100">
                {report.window
                  ? `${formatNumber(selectedDungeonId || selectedSlayerMasterId ? report.window.average_clears : report.window.average_kills, 1)} average`
                  : formatHourly(selectedDungeonId || selectedSlayerMasterId ? report.dungeon_clears_per_hr : report.kills_per_hr)}
              </div>
              <div className="mt-0.5 text-[11px] text-slate-400">
                {report.window
                  ? `${formatHourly(selectedDungeonId || selectedSlayerMasterId ? report.dungeon_clears_per_hr : report.kills_per_hr)} ${selectedDungeonId ? "clears" : selectedSlayerMasterId ? "tasks" : "kills"}/active hr`
                  : selectedDungeonId
                    ? `${formatHourly(report.kills_per_hr)} kills/hr`
                  : selectedSlayerMasterId
                    ? `${formatHourly(report.dungeon_clears_per_hr)} tasks/hr`
                    : `P10 ${formatHourly(report.kills_per_hr_dist.p10)} · P90 ${formatHourly(report.kills_per_hr_dist.p90)}`}
              </div>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3 tabular-nums">
              <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                Net Combat GP / active hr
              </div>
              <div
                className={`mt-1 text-base font-bold ${
                  report.net_gp_per_hr >= 0 ? "text-emerald-300" : "text-rose-300"
                }`}
              >
                {formatGp(report.net_gp_per_hr)}/hr
              </div>
              <div className="mt-0.5 text-[11px] text-slate-400">
                Gross {formatCompact(report.gross_loot_gp_per_hr)} − Cost{" "}
                {formatCompact(report.consumable_gp_cost_per_hr)}
              </div>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3 tabular-nums">
              <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                Total Combat XP / active hr
              </div>
              <div className="mt-1 text-base font-bold text-sky-200">
                {formatCompact(report.total_xp_per_hr)} XP/hr
              </div>
              <div className="mt-0.5 truncate text-[11px] text-slate-400">
                {Object.entries(report.xp_per_hr)
                  .sort((a, b) => b[1] - a[1])
                  .slice(0, 2)
                  .map(
                    ([sid, xp]) =>
                      `${skillNameMap.get(sid) ?? shortEntityId(sid)} ${formatCompact(xp)}`,
                  )
                  .join(" · ") || "No combat XP"}
              </div>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3 tabular-nums">
              <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                Net Slayer Coins / active hr
              </div>
              <div className="mt-1 text-base font-bold text-amber-200">
                {formatNumber(report.slayer_coins_per_hr, 0)} SC/hr
              </div>
              <div className="mt-0.5 text-[11px] text-slate-400">
                {formatNumber(report.trials_completed)} Monte Carlo trials
              </div>
            </div>

            <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3 tabular-nums">
              <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                Deaths in {formatHours(reportDurationHours)} window
              </div>
              <div
                className={`mt-1 text-base font-bold ${
                  report.lethal_oneshot_warning
                    ? "text-rose-300"
                    : report.death_probability > 0.0001
                      ? "text-amber-300"
                      : "text-emerald-300"
                }`}
              >
                {(() => {
                  const rawDeaths = report.death_probability * report.trials_completed;
                  return Number.isFinite(rawDeaths)
                    ? `${Math.round(rawDeaths)} / ${report.trials_completed} trials`
                    : `— / ${report.trials_completed} trials`;
                })()}
              </div>
              <div className="mt-0.5 text-[11px] text-slate-400">
                {report.death_probability > 0 ? "Observed deaths" : "No deaths observed"}
              </div>
            </div>
          </section>

          {/* Auto-Eat Safety Gauge */}
          <AutoEatGauge
            enemyMaxHit={gaugeEncounter?.enemy_worst_case_hit ?? 0}
            autoEatThresholdHp={gaugeEncounter?.auto_eat_threshold_hp ?? 0}
            autoEatSafeMaxHit={gaugeEncounter?.auto_eat_safe_max_hit ?? 0}
            playerMaxHp={gaugeEncounter?.player_snapshot.max_hitpoints ?? 100}
            playerMaxWard={gaugeEncounter?.player_snapshot.max_ward ?? 0}
            lethalOneShotWarning={
              report.lethal_oneshot_warning ||
              Boolean(gaugeEncounter?.lethal_oneshot_warning)
            }
            foodExhaustionDeathRate={report.food_exhaustion_death_rate}
            deathProbability={report.death_probability}
            survivalProbability={report.survival_probability}
            autoEatTriggersPerHr={report.auto_eat_triggers_per_hr}
            foodPerHr={report.food_per_hr}
            foodGpCostPerHr={report.food_gp_cost_per_hr}
            trialsCompleted={report.trials_completed}
            window={report.window}
            foodName={equippedFoodItem?.display_name ?? null}
            foodStats={foodStats(equippedFoodItem)}
            onPlanFood={equippedFoodItem
              ? (quantity) => onOpenCalculator({ Item: { item_id: equippedFoodItem.id } }, quantity)
              : undefined}
            playerCombatStyle={gaugeEncounter?.player_snapshot.combat_style}
            enemyCombatStyle={gaugeEncounter?.enemy_snapshot.combat_style}
            worstWaveLabel={
              worstDungeonWave
                ? `Wave ${worstDungeonWave.wave_index + 1} · ${worstDungeonWave.enemy_name}`
                : null
            }
            slayerAggregateOnly={!gaugeEncounter && Boolean(selectedSlayerMasterId)}
            autoEatThresholdFraction={report.final_stats.auto_eat_threshold.final_value}
            autoEatLimitFraction={report.final_stats.auto_eat_limit.final_value}
            autoEatEfficiencyFraction={report.final_stats.auto_eat_efficiency.final_value}
          />

          {/* Main Diagnostics Grid: Player vs Enemy + Consumable Burn & Status Effects */}
          <div className="grid gap-3 lg:grid-cols-12">
            {/* Player vs Enemy Comparison Card */}
            {inspectedEncounter && (
              <section
                aria-label="Player versus enemy combat stats"
                className="rounded-xl border border-slate-800 bg-slate-900/75 p-4 lg:col-span-7"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 pb-2.5">
                  <div className="flex items-center gap-2">
                    <Swords className="h-4 w-4 text-amber-400" aria-hidden="true" />
                    <h2 className="text-sm font-bold text-slate-100">
                      Player vs {enemyMap.get(inspectedEncounter.target_id)?.display_name ?? shortEntityId(inspectedEncounter.target_id)}
                    </h2>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                    {inspectedEncounter.combat_triangle_bonus_active && (
                      <span className="rounded border border-emerald-500/40 bg-emerald-500/15 px-2 py-0.5 font-semibold text-emerald-200">
                        Combat Triangle Bonus
                      </span>
                    )}
                    {inspectedEncounter.elemental_bonus_active && (
                      <span className="rounded border border-sky-500/40 bg-sky-500/15 px-2 py-0.5 font-semibold text-sky-200">
                        Elemental Advantage
                      </span>
                    )}
                    {inspectedEncounter.active_area_effect_magnitude > 0 && (
                      <span className="rounded border border-amber-500/40 bg-amber-500/15 px-2 py-0.5 font-semibold text-amber-200">
                        Area Effect: {inspectedEncounter.active_area_effect_magnitude}
                      </span>
                    )}
                    {inspectedEncounter.player_snapshot.darkness_penalty > 0 && (
                      <span className="rounded border border-purple-500/40 bg-purple-500/15 px-2 py-0.5 font-semibold text-purple-200">
                        Darkness Penalty: -
                        {Math.min(inspectedEncounter.player_snapshot.darkness_penalty, 20) * 5}%
                        Acc/Eva
                      </span>
                    )}
                    {inspectedEncounter.no_death_penalty && (
                      <span className="rounded border border-indigo-500/40 bg-indigo-500/15 px-2 py-0.5 font-semibold text-indigo-200">
                        Protect Item (No Death Penalty)
                      </span>
                    )}
                  </div>
                </div>

                <div className="mt-3 overflow-x-auto">
                  <table className="w-full border-separate border-spacing-0 text-xs tabular-nums">
                    <thead className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                      <tr>
                        <th scope="col" className="border-b border-slate-800 px-2 py-1.5 text-left">
                          Stat
                        </th>
                        <th scope="col" className="border-b border-slate-800 px-2 py-1.5 text-right text-sky-300">
                          Player
                        </th>
                        <th scope="col" className="border-b border-slate-800 px-2 py-1.5 text-right text-rose-300">
                          Enemy
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      <tr>
                        <th scope="row" className="border-b border-slate-800/60 px-2 py-1.5 text-left font-normal text-slate-400">
                          Style / Stance / Element
                        </th>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-100">
                          {shortEntityId(inspectedEncounter.player_snapshot.combat_style)} ·{" "}
                          {shortEntityId(inspectedEncounter.player_snapshot.attack_stance)} ·{" "}
                          {shortEntityId(inspectedEncounter.player_snapshot.element)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-200">
                          {shortEntityId(inspectedEncounter.enemy_snapshot.combat_style)} ·{" "}
                          {shortEntityId(inspectedEncounter.enemy_snapshot.attack_stance)} ·{" "}
                          {shortEntityId(inspectedEncounter.enemy_snapshot.element)}
                        </td>
                      </tr>
                      <tr>
                        <th scope="row" className="border-b border-slate-800/60 px-2 py-1.5 text-left font-normal text-slate-400">
                          Hit Chance
                        </th>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right font-semibold text-emerald-300">
                          {formatPercent(inspectedEncounter.player_hit_chance, 1)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right font-semibold text-amber-200">
                          {formatPercent(inspectedEncounter.enemy_hit_chance, 1)}
                        </td>
                      </tr>
                      <tr>
                        <th scope="row" className="border-b border-slate-800/60 px-2 py-1.5 text-left font-normal text-slate-400">
                          Min / Effective Max Hit
                        </th>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right font-semibold text-slate-100">
                          {formatNumber(inspectedEncounter.player_snapshot.min_hit)} –{" "}
                          {formatNumber(inspectedEncounter.player_effective_max_hit)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right font-semibold text-rose-200">
                          {formatNumber(inspectedEncounter.enemy_snapshot.min_hit)} –{" "}
                          {formatNumber(inspectedEncounter.enemy_effective_max_hit)}
                          {inspectedEncounter.enemy_worst_case_hit >
                            inspectedEncounter.enemy_effective_max_hit && (
                            <span className="ml-1 text-[10px] text-rose-300">
                              (Worst {formatNumber(inspectedEncounter.enemy_worst_case_hit)})
                            </span>
                          )}
                        </td>
                      </tr>
                      <tr>
                        <th scope="row" className="border-b border-slate-800/60 px-2 py-1.5 text-left font-normal text-slate-400">
                          Attack Speed
                        </th>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-100">
                          {formatAttackSpeed(inspectedEncounter.player_snapshot.attack_interval_ms)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-200">
                          {formatAttackSpeed(inspectedEncounter.enemy_snapshot.attack_interval_ms)}
                        </td>
                      </tr>
                      <tr>
                        <th scope="row" className="border-b border-slate-800/60 px-2 py-1.5 text-left font-normal text-slate-400">
                          Accuracy / Max Evasion
                        </th>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-100">
                          {formatNumber(inspectedEncounter.player_snapshot.accuracy_rating)} /{" "}
                          {formatNumber(
                            Math.max(
                              0,
                              ...Object.values(inspectedEncounter.player_snapshot.evasion_ratings),
                            ),
                          )}
                        </td>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-200">
                          {formatNumber(inspectedEncounter.enemy_snapshot.accuracy_rating)} /{" "}
                          {formatNumber(
                            Math.max(
                              0,
                              ...Object.values(inspectedEncounter.enemy_snapshot.evasion_ratings),
                            ),
                          )}
                        </td>
                      </tr>
                      <tr>
                        <th scope="row" className="border-b border-slate-800/60 px-2 py-1.5 text-left font-normal text-slate-400">
                          Resistance (DR %)
                        </th>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right font-semibold text-sky-200">
                          {formatPercent(inspectedEncounter.player_resistance, 1)}
                        </td>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-200">
                          {formatPercent(inspectedEncounter.enemy_resistance, 1)}
                        </td>
                      </tr>
                      <tr>
                        <th scope="row" className="border-b border-slate-800/60 px-2 py-1.5 text-left font-normal text-slate-400">
                          Max HP / Ward / Armour
                        </th>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-100">
                          {formatNumber(inspectedEncounter.player_snapshot.max_hitpoints)} HP ·{" "}
                          {formatNumber(inspectedEncounter.player_snapshot.max_ward)} Ward ·{" "}
                          {formatNumber(inspectedEncounter.player_snapshot.armour)} Arm
                        </td>
                        <td className="border-b border-slate-800/60 px-2 py-1.5 text-right text-slate-200">
                          {formatNumber(inspectedEncounter.enemy_snapshot.max_hitpoints)} HP ·{" "}
                          {formatNumber(inspectedEncounter.enemy_snapshot.max_ward)} Ward ·{" "}
                          {formatNumber(inspectedEncounter.enemy_snapshot.armour)} Arm
                        </td>
                      </tr>
                      <tr>
                        <th scope="row" className="px-2 py-1.5 text-left font-normal text-slate-400">
                          Crit / Lifesteal
                        </th>
                        <td className="px-2 py-1.5 text-right text-slate-100">
                          {formatPercent(inspectedEncounter.player_snapshot.crit_chance, 1)} (×
                          {formatNumber(inspectedEncounter.player_snapshot.crit_multiplier, 2)}) ·{" "}
                          {formatPercent(inspectedEncounter.player_snapshot.lifesteal, 1)} LS
                        </td>
                        <td className="px-2 py-1.5 text-right text-slate-200">
                          {formatPercent(inspectedEncounter.enemy_snapshot.crit_chance, 1)} (×
                          {formatNumber(inspectedEncounter.enemy_snapshot.crit_multiplier, 2)}) ·{" "}
                          {formatPercent(inspectedEncounter.enemy_snapshot.lifesteal, 1)} LS
                        </td>
                      </tr>
                    </tbody>
                  </table>
                </div>

                {/* Active Passives */}
                {inspectedEncounter.active_passives.length > 0 && (
                  <div className="mt-3 border-t border-slate-800/80 pt-2.5">
                    <div className="mb-1.5 text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                      Active Combat Passives
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {inspectedEncounter.active_passives.map((p) => (
                        <span
                          key={p}
                          className="rounded border border-violet-500/35 bg-violet-500/10 px-2 py-0.5 text-[11px] font-medium text-violet-200"
                        >
                          {shortEntityId(p)}
                        </span>
                      ))}
                    </div>
                  </div>
                )}
              </section>
            )}

            {/* Resource Burn & Status Effects Card */}
            <section
              aria-label="Combat resource burn and status effects"
              className={`rounded-xl border border-slate-800 bg-slate-900/75 p-4 ${
                inspectedEncounter ? "lg:col-span-5" : "lg:col-span-12"
              }`}
            >
              <div className="flex items-center justify-between gap-2 border-b border-slate-800 pb-2.5">
                <div className="flex items-center gap-2">
                  <Flame className="h-4 w-4 text-amber-400" aria-hidden="true" />
                  <h2 className="text-sm font-bold text-slate-100">
                    Consumables, Burn &amp; Status Effects
                  </h2>
                </div>
                <span className="text-[11px] text-slate-400 tabular-nums">
                  {formatGp(report.consumable_gp_cost_per_hr)}/hr total
                </span>
              </div>

              <div className="mt-3 grid grid-cols-2 gap-2.5 text-xs tabular-nums">
                <div className="rounded-lg border border-slate-800 bg-slate-950/75 p-2.5">
                  <div className="text-[10px] font-semibold text-slate-400 uppercase">
                    Prayer Points / hr
                  </div>
                  <div className="mt-0.5 text-sm font-bold text-sky-200">
                    {formatNumber(report.prayer_points_per_hr, 0)} pts/hr
                  </div>
                  <div className="truncate text-[10px] text-slate-500">
                    {activePrayerNames.length > 0
                      ? activePrayerNames.join(", ")
                      : "No active prayers"}
                  </div>
                </div>

                <div className="rounded-lg border border-slate-800 bg-slate-950/75 p-2.5">
                  <div className="text-[10px] font-semibold text-slate-400 uppercase">
                    Ammo / hr
                  </div>
                  <div className="mt-0.5 text-sm font-bold text-slate-100">
                    {formatNumber(report.ammo_per_hr, 0)} /hr
                  </div>
                  <div className="truncate text-[10px] text-slate-500">
                    {equippedAmmoItem?.display_name ?? "No ammo equipped"}
                  </div>
                </div>

                <div className="rounded-lg border border-slate-800 bg-slate-950/75 p-2.5">
                  <div className="text-[10px] font-semibold text-slate-400 uppercase">
                    Runes / hr
                  </div>
                  <div className="mt-0.5 text-sm font-bold text-violet-200">
                    {formatNumber(report.total_runes_per_hr, 0)} /hr
                  </div>
                  <div className="text-[10px] text-slate-500">
                    Mode: {report.loadout_used.rune_depletion_mode}
                  </div>
                </div>

                <div className="rounded-lg border border-slate-800 bg-slate-950/75 p-2.5">
                  <div className="text-[10px] font-semibold text-slate-400 uppercase">
                    Active Potion
                  </div>
                  <div className="mt-0.5 truncate text-sm font-bold text-emerald-200">
                    {equippedPotionItem?.display_name ?? "None"}
                  </div>
                  <div className="text-[10px] text-slate-500">
                    {report.loadout_used.potion?.enabled
                      ? `Mode: ${report.loadout_used.potion.depletion_mode}`
                      : report.loadout_used.potion
                        ? "Potion disabled"
                        : "No potion configured"}
                  </div>
                </div>
              </div>

              {/* Per-Rune Breakdown */}
              {Object.keys(report.runes_per_hr).length > 0 && (
                <div className="mt-3 border-t border-slate-800/80 pt-2.5">
                  <div className="mb-1.5 text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                    Rune Breakdown
                  </div>
                  <div className="flex flex-wrap gap-1.5 tabular-nums">
                    {Object.entries(report.runes_per_hr)
                      .sort((a, b) => b[1] - a[1])
                      .map(([runeId, rate]) => {
                        const runeItem = itemMap.get(runeId);
                        return (
                          <span
                            key={runeId}
                            className="inline-flex items-center gap-1.5 rounded-md border border-slate-800 bg-slate-950 px-2 py-1 text-[11px] text-slate-200"
                          >
                            <GameIcon
                              iconUrl={runeItem?.icon_url ?? resolveIconForEntity(catalog, runeId)}
                              label={runeItem?.display_name ?? shortEntityId(runeId)}
                              size={14}
                              decorative
                            />
                            <span>{runeItem?.display_name ?? shortEntityId(runeId)}</span>
                            <strong className="text-violet-200">{formatNumber(rate, 0)}/hr</strong>
                          </span>
                        );
                      })}
                  </div>
                </div>
              )}

              {/* Status Effects Applied / hr */}
              <div className="mt-3 border-t border-slate-800/80 pt-2.5">
                <div className="mb-1.5 flex items-center gap-1 text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                  <Zap className="h-3 w-3 text-amber-400" aria-hidden="true" />
                  <span>Status Effects &amp; Procs / hr</span>
                </div>
                {Object.keys(report.effects_applied_per_hr).length === 0 ? (
                  <p className="text-[11px] text-slate-500">No status effects applied in window.</p>
                ) : (
                  <div className="flex flex-wrap gap-1.5 tabular-nums">
                    {Object.entries(report.effects_applied_per_hr)
                      .sort((a, b) => b[1] - a[1])
                      .map(([effectId, rate]) => (
                        <span
                          key={effectId}
                          className="inline-flex items-center gap-1 rounded-md border border-amber-500/35 bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-100"
                        >
                          <span>{shortEntityId(effectId)}</span>
                          <strong>{formatHourly(rate)}/hr</strong>
                        </span>
                      ))}
                  </div>
                )}
              </div>

              {/* XP Breakdown by Skill */}
              {Object.keys(report.xp_per_hr).length > 0 && (
                <div className="mt-3 border-t border-slate-800/80 pt-2.5">
                  <div className="mb-1.5 flex items-center gap-1 text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                    <Sparkles className="h-3 w-3 text-sky-400" aria-hidden="true" />
                    <span>XP Breakdown / hr</span>
                  </div>
                  <div className="flex flex-wrap gap-1.5 tabular-nums">
                    {Object.entries(report.xp_per_hr)
                      .sort((a, b) => b[1] - a[1])
                      .map(([sid, xp]) => (
                        <span
                          key={sid}
                          className="rounded-md border border-slate-800 bg-slate-950 px-2 py-0.5 text-[11px] text-slate-200"
                        >
                          {skillNameMap.get(sid) ?? shortEntityId(sid)}:{" "}
                          <strong className="text-sky-200">{formatCompact(xp)} XP/hr</strong>
                        </span>
                      ))}
                  </div>
                </div>
              )}
            </section>
          </div>

          {/* Dungeon Wave-by-Wave Table */}
          {report.dungeon_waves.length > 0 && (
            <section className="space-y-2">
              <div className="flex items-center justify-between text-xs">
                <h2 className="flex items-center gap-1.5 font-bold text-slate-100">
                  <Skull className="h-4 w-4 text-amber-400" aria-hidden="true" />
                  Dungeon Wave-by-Wave Breakdown ({report.dungeon_waves.length} waves)
                </h2>
                <span className="text-[11px] text-slate-400">
                  Click any wave to inspect its stats above
                </span>
              </div>

              <div
                tabIndex={0}
                role="region"
                aria-labelledby={waveCaptionId}
                className="mi2-table-wrapper rounded-xl border border-slate-800 bg-slate-900/75"
              >
                <table
                  data-testid="dungeon-waves-table"
                  className="w-full min-w-[780px] border-separate border-spacing-0 text-left text-xs tabular-nums"
                >
                  <caption id={waveCaptionId} className="visually-hidden">
                    Dungeon wave-by-wave enemy hit, hit chance, resistance, and Auto-Eat safety
                    margin
                  </caption>
                  <thead className="sticky top-0 z-10 bg-slate-950/95 text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                    <tr>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2">
                        Wave
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2">
                        Enemy
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Count
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Worst Hit
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Safe Max Hit
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Player / Enemy Hit %
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Player DR
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Auto-Eat Status
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {report.dungeon_waves.map((wave) => {
                      const sum = wave.encounter_summary;
                      const safeLim = Math.max(0, sum.auto_eat_safe_max_hit);
                      const isWaveLethal = sum.lethal_oneshot_warning;
                      const isActive =
                        selectedWaveIndex === wave.wave_index ||
                        (selectedWaveIndex === null &&
                          worstDungeonWave?.wave_index === wave.wave_index);
                      const enemyIcon = resolveIconForEntity(catalog, wave.enemy_id);

                      return (
                        <tr
                          key={`${wave.wave_index}-${wave.enemy_id}`}
                          onClick={(e) => {
                            if ((e.target as HTMLElement).closest("button")) return;
                            setSelectedWaveIndex(wave.wave_index);
                          }}
                          className={`cursor-pointer border-b border-slate-800/70 transition ${
                            isActive ? "bg-amber-500/10" : "hover:bg-slate-800/45"
                          }`}
                        >
                          <td className="border-b border-slate-800/70 px-3 py-2 font-semibold text-slate-300">
                            Wave {wave.wave_index + 1}
                          </td>
                          <th
                            scope="row"
                            className="border-b border-slate-800/70 px-3 py-2 font-normal"
                          >
                            <button
                              type="button"
                              onClick={() => setSelectedWaveIndex(wave.wave_index)}
                              className="flex items-center gap-2 text-left font-semibold text-slate-100 hover:text-amber-200"
                            >
                              <GameIcon
                                iconUrl={enemyIcon}
                                label={wave.enemy_name}
                                size={20}
                                decorative
                              />
                              <span>{wave.enemy_name}</span>
                            </button>
                          </th>
                          <td className="border-b border-slate-800/70 px-3 py-2 text-right text-slate-300">
                            ×{wave.count}
                          </td>
                          <td
                            className={`border-b border-slate-800/70 px-3 py-2 text-right font-semibold ${
                              isWaveLethal ? "text-rose-300" : "text-slate-100"
                            }`}
                          >
                            {formatNumber(sum.enemy_worst_case_hit)} HP
                          </td>
                          <td
                            className={`border-b border-slate-800/70 px-3 py-2 text-right ${
                              safeLim > 0 ? "text-emerald-300" : "text-slate-400"
                            }`}
                          >
                            {safeLim > 0 ? `${formatNumber(safeLim)} HP` : "Inactive"}
                          </td>
                          <td className="border-b border-slate-800/70 px-3 py-2 text-right text-slate-300">
                            {formatPercent(sum.player_hit_chance, 1)} /{" "}
                            {formatPercent(sum.enemy_hit_chance, 1)}
                          </td>
                          <td className="border-b border-slate-800/70 px-3 py-2 text-right text-sky-200">
                            {formatPercent(sum.player_resistance, 1)}
                          </td>
                          <td className="border-b border-slate-800/70 px-3 py-2 text-right">
                            {isWaveLethal ? (
                              <span className="inline-flex items-center gap-1 rounded border border-rose-500/50 bg-rose-500/15 px-2 py-0.5 text-[10px] font-bold text-rose-200">
                                <ShieldAlert className="h-3 w-3" aria-hidden="true" />
                                {sum.enemy_worst_case_hit >= sum.player_snapshot.max_hitpoints ? "LETHAL AT FULL HP" : "OVER AUTO-EAT LIMIT"}
                              </span>
                            ) : safeLim <= 0 ? (
                              <span className="text-slate-400">Auto-Eat inactive</span>
                            ) : (
                              <span className="inline-flex items-center gap-1 rounded border border-emerald-500/40 bg-emerald-500/15 px-2 py-0.5 text-[10px] font-bold text-emerald-300">
                                <ShieldCheck className="h-3 w-3" aria-hidden="true" />
                                +{formatNumber(safeLim - sum.enemy_worst_case_hit)} HP margin
                              </span>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </section>
          )}

          {/* Slayer Master Weighted Task Pool Table */}
          {selectedSlayerMasterId && slayerPoolRows.length > 0 && (
            <section className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <h2 className="flex items-center gap-1.5 font-bold text-slate-100">
                  <Swords className="h-4 w-4 text-amber-400" aria-hidden="true" />
                  Slayer Master Weighted Task Pool ({slayerPoolRows.length} enemies)
                </h2>
                <div className="flex flex-wrap items-center gap-2 text-[11px] text-slate-400 tabular-nums">
                  {report.slayer_effective_block_cost != null && (
                    <span className="rounded border border-slate-700 bg-slate-900/90 px-2 py-0.5 text-slate-200">
                      Block: {formatNumber(report.slayer_effective_block_cost)} SC · Reroll:{" "}
                      {formatNumber(report.slayer_effective_reroll_cost ?? 0)} SC · Extend:{" "}
                      {formatNumber(report.slayer_effective_extension_cost ?? 0)} SC
                      {report.slayer_min_task_length != null &&
                      report.slayer_max_task_length != null
                        ? ` · Len ${report.slayer_min_task_length}–${report.slayer_max_task_length}`
                        : ""}
                    </span>
                  )}
                  <span>Click any enemy to inspect its individual Auto-Eat safety margin</span>
                </div>
              </div>

              {alternatives.length > 0 && report.window && (
                <div className="space-y-2 rounded-lg border border-slate-800 bg-slate-950/60 p-3 text-xs">
                  <button type="button" disabled={isRunning} onClick={() => void compareSlayerRules()}
                    className="rounded border border-slate-600 px-3 py-1.5 font-medium text-slate-100 hover:bg-slate-800 disabled:opacity-50">
                    Compare blocks and rerolls ({alternatives.length})
                  </button>
                  <p className="text-slate-400">
                    Tests selected alternatives over this window. New blocks are paid up front.
                    Global skips and saved assignments stay in effect. Your profile stays unchanged.
                  </p>
                  {comparison?.source === report && (
                    <ul aria-label="Slayer rule comparison" className="divide-y divide-slate-800 tabular-nums">
                      {comparison.rows.map((row) => (
                        <li key={row.id} className="flex flex-wrap justify-between gap-2 py-1.5">
                          <span>{row.label}{row.fee > 0 && ` (−${formatNumber(row.fee)} SC)`}</span>
                          {row.risk
                            ? <span className="text-amber-300">Death, lethal hit risk or stall</span>
                            : <span>{formatHourly(row.net)} net SC/hr · {formatHourly(row.xp)} Slayer XP/hr</span>}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              )}

              <div
                tabIndex={0}
                role="region"
                aria-labelledby={slayerCaptionId}
                className="mi2-table-wrapper rounded-xl border border-slate-800 bg-slate-900/75"
              >
                <table
                  data-testid="slayer-pool-table"
                  className="w-full min-w-[840px] border-separate border-spacing-0 text-left text-xs tabular-nums"
                >
                  <caption id={slayerCaptionId} className="visually-hidden">
                    Slayer Master weighted task pool showing enemy rules, assigned tasks, kills per
                    hour, Slayer XP per hour, and Slayer Coins per hour
                  </caption>
                  <thead className="sticky top-0 z-10 bg-slate-950/95 text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
                    <tr>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2">
                        Enemy / Area
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2">
                        Rule / average uses per trial
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Tasks (Share)
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Kills / hr
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Slayer XP / hr
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Gross Slayer Coins / hr
                      </th>
                      <th scope="col" className="border-b border-slate-800 px-3 py-2 text-right">
                        Deaths
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {slayerPoolRows.map((row) => (
                      <tr
                        key={row.enemyId}
                        className="border-b border-slate-800/70 transition hover:bg-slate-800/40"
                      >
                        <th
                          scope="row"
                          className="border-b border-slate-800/70 px-3 py-2 font-normal"
                        >
                          <button
                            type="button"
                            onClick={() =>
                              onSelectTarget(
                                row.areaId
                                  ? {
                                      EnemyInArea: {
                                        enemy_id: row.enemyId,
                                        area_id: row.areaId,
                                      },
                                    }
                                  : { Enemy: row.enemyId },
                              )
                            }
                            className="flex items-center gap-2 text-left"
                          >
                            <GameIcon
                              iconUrl={row.iconUrl}
                              label={row.enemyName}
                              size={20}
                              decorative
                            />
                            <div>
                              <div className="font-semibold text-slate-100 hover:text-amber-200">
                                {row.enemyName}
                              </div>
                              <div className="text-[10px] text-slate-400">{row.areaName}</div>
                            </div>
                          </button>
                        </th>

                        <td className="border-b border-slate-800/70 px-3 py-2">
                          <span
                            className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${
                              row.status === "Blocked" || row.status === "Unavailable"
                                ? "border-rose-500/45 bg-rose-500/15 text-rose-200"
                                : row.status === "Skipped"
                                  ? "border-amber-500/45 bg-amber-500/15 text-amber-200"
                                  : row.status === "Extended"
                                    ? "border-sky-500/45 bg-sky-500/15 text-sky-200"
                                    : "border-emerald-500/40 bg-emerald-500/15 text-emerald-200"
                            }`}
                          >
                            {row.status === "Skipped"
                              ? `Skipped × ${formatSlayerCount(row.tasksSkipped)}`
                              : row.status === "Extended"
                                ? `Extended × ${formatSlayerCount(row.tasksExtended)}`
                                : row.status}
                          </span>
                          {row.ruleNote && <div className="mt-1 text-[10px] text-slate-400">{row.ruleNote}</div>}
                          {row.status !== "Extended" && row.tasksExtended > 0 &&
                            <div>Extended × {formatSlayerCount(row.tasksExtended)}</div>}
                        </td>

                        <td className="border-b border-slate-800/70 px-3 py-2 text-right text-slate-200">
                          {formatSlayerCount(row.tasksAssigned)}{" "}
                          <span className="text-[10px] text-slate-400">
                            ({formatPercent(row.taskShare, row.taskShare > 0 && row.taskShare < 0.01 ? 1 : 0)})
                          </span>
                        </td>

                        <td className="border-b border-slate-800/70 px-3 py-2 text-right text-slate-100">
                          {row.killsPerHr > 0 ? `${formatHourly(row.killsPerHr)} KPH` : "—"}
                        </td>

                        <td className="border-b border-slate-800/70 px-3 py-2 text-right font-semibold text-sky-200">
                          {row.slayerXpPerHr > 0
                            ? `${formatCompact(row.slayerXpPerHr)} XP/hr`
                            : "—"}
                        </td>

                        <td className="border-b border-slate-800/70 px-3 py-2 text-right font-semibold text-amber-200">
                          {row.slayerCoinsPerHr > 0
                            ? `${formatNumber(row.slayerCoinsPerHr, 0)} SC/hr`
                            : "—"}
                        </td>

                        <td
                          className={`border-b border-slate-800/70 px-3 py-2 text-right font-semibold ${
                            row.deaths > 0 ? "text-rose-300" : "text-emerald-300"
                          }`}
                        >
                          {formatSlayerCount(row.deaths)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          )}
        </div>
      )}

      {/* Stat Provenance Inspector Drawer */}
      <StatInspectorDrawer
        open={statInspectorOpen}
        directStats={report?.final_stats ?? null}
        directContextLabel={targetMeta.label}
        directIconUrl={targetMeta.iconUrl}
        catalog={catalog}
        syncStatus={syncStatus}
        onClose={() => setStatInspectorOpen(false)}
      />
    </div>
  );
}
