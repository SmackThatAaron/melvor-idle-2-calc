import { PlannerNavigation } from "./features/planner/PlannerLink";
import { PlannerView } from "./features/planner/PlannerView";
import { clearProfilePlannerStorage, type PlannerGoal } from "./lib/planner";
import "./features/planner/planner.css";
import { version as bundledVersion } from "../package.json";
import { UpdateCenter } from "./components/UpdateCenter";
import { sceneUrl, defaultSkill } from "./features/calculator/CompanionGoal";
import { readPlan } from "./features/calculator/savedPlan";
import { CopyPlus, FolderSearch, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";

import { AfkScheduleModal } from "./components/AfkScheduleModal";
import { AppSidebar } from "./components/AppSidebar";
import { GlobalHeader } from "./components/GlobalHeader";
import { WhatsNewModal } from "./components/WhatsNewModal";
import { CalculatorView } from "./features/calculator/CalculatorView";
import { CombatLabView } from "./features/combat/CombatLabView";
import { ProfileView } from "./features/profile/ProfileView";
import { SaveImportModal } from "./features/profile/SaveImportModal";
import { QuestsView } from "./features/quests/QuestsView";
import { SeedFinderView } from "./features/seeds/SeedFinderView";
import { RankingsView, type RankingSelection } from "./features/rankings/RankingsView";
import {
  compareSemver,
  fetchRemoteChangelog,
  getLastSeenAppVersion,
  getReleaseNotesSince,
  markAppVersionSeen,
  type ReleaseNoteEntry,
} from "./lib/changelog";
import {
  slugifyProfileId,
  validateProfileIdClient,
} from "./lib/format";
import {
  DEFAULT_UI_DISPLAY_PREFS,
  UI_ZOOM_STEP,
  applyUiZoom,
  clampSidebarWidth,
  clampUiZoom,
  loadUiDisplayPreferences,
  saveUiDisplayPreferences,
  type UiDisplayPreferences,
} from "./lib/uiLayout";
import {
  checkForOtaUpdate,
  downloadAndInstallOtaUpdate,
  getInstalledAppVersion,
  type AppUpdateState,
} from "./lib/updater";
import {
  WIDGET_PRESETS,
  loadCustomWidgetLayout,
  loadWidgetLayout,
  saveWidgetLayout,
  type PersistedWidgetLayout,
  type WidgetPresetId,
} from "./lib/widgetLayout";
import {
  cancelSim,
  cloneProfile,
  deleteProfile,
  discoverLocalSaves,
  getCatalogIndex,
  getSyncStatus,
  importLocalSave,
  listProfiles,
  loadProfile,
  onSyncStatus,
  saveProfile,
  syncSteamData,
} from "./lib/ipc";
import { prewarmProfileCache } from "./lib/prewarmCache";
import {
  getGlobalSimProgress,
  resetSimProgressStore,
  setGlobalPrewarmStatus,
  setGlobalSimProgress,
  useGlobalPrewarmStatus,
} from "./lib/simProgressStore";
import {
  buildProfileCatalogFingerprint,
  flushSimCacheDiskWrites,
  initSimCachePersistence,
  invalidateSimCacheForProfile,
} from "./lib/simCache";
import {
  hasActiveForegroundSim,
  registerBackgroundPrewarmController,
} from "./lib/simScheduler";
import {
  buildDefaultSkills,
  createDefaultProfile,
  type AfkSchedule,
  type CalcMode,
  type CatalogIndexDto,
  type ChainTarget,
  type CombatTarget,
  type ObjectiveMetric,
  type PlayerProfile,
  type ProfileSummary,
  type RateDenominator,
  type SaveImportDto,
  type SyncStatusDto,
  type TimeWeatherConfig,
  type TrialDepth,
  type WorkspaceTab,
} from "./lib/types";

const TAB_TITLES: Record<WorkspaceTab, string> = {
  planner: "Route Planner | Melvor Idle 2 Calculator",
  calculator: "XP Calculator | Melvor Idle 2 Calculator",
  rankings: "Money Making Guide & Rankings | Melvor Idle 2 Calculator",
  quests: "Questing & Fast Progression Guide | Melvor Idle 2 Calculator",
  seeds: "Fastest Seed Finder | Melvor Idle 2 Calculator",
  profile: "Profile & Loadouts | Melvor Idle 2 Calculator",
  combat: "Combat & Auto-Eat Lab | Melvor Idle 2 Calculator",
};

function mergeMissingCatalogSkills(
  prev: PlayerProfile,
  catalog: CatalogIndexDto,
): PlayerProfile {
  const defaults = buildDefaultSkills(catalog);
  let changed = false;
  const nextSkills = { ...prev.skills };
  for (const [skillId, prog] of Object.entries(defaults)) {
    if (!nextSkills[skillId]) {
      nextSkills[skillId] = prog;
      changed = true;
    }
  }
  return changed ? { ...prev, skills: nextSkills } : prev;
}

const RESUME_KEY = "mi2.resumeAfterUpdate.v1";
function updateReturn() {
  try {
    const value = JSON.parse(localStorage.getItem(RESUME_KEY) || "null");
    if (value?.version === bundledVersion && Object.hasOwn(TAB_TITLES, value.tab)) {
      return value as {tab: WorkspaceTab; profileId: string};
    }
  } catch { /* Optional workspace preferences. */ }
  return null;
}

const depthPreferenceKey = (id: string) => `mi2.trialDepth.v1.${id}`;

function savedDepth(profileId: string, plan: ReturnType<typeof readPlan>): TrialDepth | null {
  try {
    const raw = localStorage.getItem(depthPreferenceKey(profileId));
    if (raw === "2000" || raw === "10000") return Number(raw) as TrialDepth;
  } catch { /* The saved plan may still supply a previous preference. */ }
  return plan && !plan.automaticDepth ? plan.trialDepth : null;
}

export function App() {
  const [resume] = useState(updateReturn);
  const [activeTab, setActiveTab] = useState<WorkspaceTab>(resume?.tab ?? "calculator");
  const [searchRequest, setSearchRequest] = useState(0);
  const searchTargets = useCallback(() => {
    setActiveTab("calculator");
    setSearchRequest(n => n + 1);
  }, []);
  useEffect(() => {
    const handleSearch = (event: KeyboardEvent) => {
      if (
        (event.ctrlKey || event.metaKey) &&
        event.key.toLowerCase() === "k" &&
        !document.querySelector('dialog[open], [role="dialog"][aria-modal="true"]')
      ) {
        event.preventDefault();
        searchTargets();
      }
    };
    window.addEventListener("keydown", handleSearch);
    return () => window.removeEventListener("keydown", handleSearch);
  }, [searchTargets]);
  const [syncStatus, setSyncStatus] = useState<SyncStatusDto | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [catalog, setCatalog] = useState<CatalogIndexDto | null>(null);

  const [profiles, setProfiles] = useState<ProfileSummary[]>([]);
  const [activeProfile, setActiveProfile] = useState<PlayerProfile>(() =>
    createDefaultProfile("default", "Main Profile"),
  );
  const [isProfileDirty, setIsProfileDirty] = useState(false);
  const [savingProfileCount, setSavingProfileCount] = useState(0);
  const savingProfile = savingProfileCount > 0;

  const [denominator, setDenominator] = useState<RateDenominator>("WallClockMax");
  const [previewLocked, setPreviewLocked] = useState(false);
  // Automatic chain previews use the fast preset, while Combat Lab keeps
  // its deeper safety sample until the user explicitly selects a preset.
  const [selectedDepth, setSelectedDepth] = useState<TrialDepth | null>(null);
  const trialDepth = selectedDepth ?? (activeTab === "combat" ? 10000 : 2000);
  const [simCancelGeneration, setSimCancelGeneration] = useState(0);
  const [whatsNewModal, setWhatsNewModal] = useState<{
    open: boolean;
    fromVersion: string | null;
    toVersion: string;
    entries: ReleaseNoteEntry[];
  }>({ open: false, fromVersion: null, toVersion: bundledVersion, entries: [] });
  const [prewarmTriggerTick, setPrewarmTriggerTick] = useState(0);
  const [initialProfileReady, setInitialProfileReady] = useState(false);
  const [cacheHydrated, setCacheHydrated] = useState(false);
  const [startupSaveCheckDone, setStartupSaveCheckDone] = useState(false);

  // Shared cross-tab navigation state reserved for Task 11 (Calculator) & Task 12 (Rankings/Combat Lab).
  const [selectedCalculatorTarget, setSelectedCalculatorTarget] = useState<ChainTarget | null>(
    null,
  );
  const profileFingerprint = useMemo(
    () => buildProfileCatalogFingerprint(activeProfile, catalog),
    [activeProfile, catalog],
  );
  const [rankingSelection, setRankingSelection] = useState<RankingSelection & {
    fingerprint: string;
    editedMode?: CalcMode;
  }>();
  const [calculatorRevision, setCalculatorRevision] = useState(0);
  const [profileResetGen, setProfileResetGen] = useState(0);
  const [calculatorMode, setCalculatorMode] = useState<CalcMode>("SteadyState");
  const [calculatorObjective, setCalculatorObjective] =
    useState<ObjectiveMetric>("TrueNetGpPerHr");
  // Retire both the quote and the calculator's local copy of its loadout before
  // any request or saved plan can combine them with a replacement profile.
  if (rankingSelection && rankingSelection.fingerprint !== profileFingerprint) {
    const mode = rankingSelection.editedMode ?? rankingSelection.settings.mode;
    if (rankingSelection.editedMode || (typeof mode === "object" && "TargetQuantity" in mode)) {
      setCalculatorMode(mode);
    }
    setRankingSelection(undefined);
    setCalculatorRevision(calculatorRevision + 1);
  }
  const [rankingsPreset, setRankingsPreset] = useState<{
    skillId: string;
    objective: ObjectiveMetric;
    nonce: number;
  } | null>(null);
  const [routeGoal, setRouteGoal] = useState<{profile:string;goal:PlannerGoal}|null>(null);
  const [selectedCombatTarget, setSelectedCombatTarget] = useState<CombatTarget | null>(null);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [uiDisplayPrefs, setUiDisplayPrefs] = useState<UiDisplayPreferences>(() =>
    loadUiDisplayPreferences(),
  );
  const [updateState, setUpdateState] = useState<AppUpdateState>({
    status: "idle",
    currentVersion: bundledVersion,
  });
  const [activeSkillId, setActiveSkillId] = useState<string | null>(null);
  const [widgetLayout, setWidgetLayout] = useState<PersistedWidgetLayout>(() =>
    loadWidgetLayout("companion"),
  );
  const companion = widgetLayout.preset === "companion";
  const [customLayout, setCustomLayout] = useState(loadCustomWidgetLayout);
  const [editWidgetsMode, setEditWidgetsMode] = useState(false);
  const [steamModalOpen, setSteamModalOpen] = useState(false);
  const [deleteDialogOpen, setDeleteDialogOpen] = useState(false);

  const [afkModalOpen, setAfkModalOpen] = useState(false);
  const [saveImportOpen, setSaveImportOpen] = useState(false);
  const [createModalOpen, setCreateModalOpen] = useState(false);
  const [createMode, setCreateMode] = useState<"new" | "clone">("clone");
  const [newProfileName, setNewProfileName] = useState("");
  const [newProfileId, setNewProfileId] = useState("");
  const [createBusy, setCreateBusy] = useState(false);
  const [createError, setCreateError] = useState<string | null>(null);

  const [statusNotice, setStatusNotice] = useState<{
    kind: "info" | "error";
    text: string;
  } | null>(null);

  const isMountedRef = useRef(true);
  const isProfileDirtyRef = useRef(false);
  const activeProfileRef = useRef(activeProfile);
  activeProfileRef.current = activeProfile;
  const catalogRef = useRef(catalog);
  catalogRef.current = catalog;
  const activeTabRef = useRef(activeTab);
  activeTabRef.current = activeTab;
  const activeSkillIdRef = useRef(activeSkillId);
  activeSkillIdRef.current = activeSkillId;
  const profilesRef = useRef(profiles);
  profilesRef.current = profiles;
  const profileRevisionRef = useRef(0);
  const catalogReqSeqRef = useRef(0);
  const profileLoadSeqRef = useRef(0);
  const createSeqRef = useRef(0);
  const prevCreateOpenRef = useRef(false);
  const createCustomInputRef = useRef(false);
  const createModeRef = useRef(createMode);
  createModeRef.current = createMode;
  const manualSyncInFlightRef = useRef(false);
  const bootstrapSeqRef = useRef(0);
  const bootstrapInFlightRef = useRef(false);
  const pendingSyncCatalogRef = useRef(false);
  const latestChainJobIdRef = useRef(0);
  const latestRankingsJobIdRef = useRef(0);
  const prewarmSeqRef = useRef(0);
  const prewarmRunningRef = useRef(false);
  const prewarmActiveSeqRef = useRef<number | null>(null);
  const prewarmPausedByForegroundRef = useRef(false);
  const prewarmPausedSeqRef = useRef<number | null>(null);
  const prewarmCancelPromiseRef = useRef<Promise<void> | null>(null);
  const prewarmForceNextRef = useRef(false);
  const prewarmRefreshRef = useRef<{
    profileId: string;
    fingerprint: string;
    previewLocked: boolean;
    keys: Set<string>;
  } | null>(null);
  const startupAutoReimportedRef = useRef(false);
  const startupAutoReimportInFlightRef = useRef(false);
  const createDialogRef = useRef<HTMLDialogElement | null>(null);
  const createPressedOutsideRef = useRef(false);
  const createTitleId = useId();

  const setDirtyState = useCallback((dirty: boolean) => {
    isProfileDirtyRef.current = dirty;
    setIsProfileDirty(dirty);
  }, []);

  useEffect(() => {
    document.title = TAB_TITLES[activeTab];
  }, [activeTab]);

  // Merge any missing catalog skill IDs once the live catalog loads while preserving
  // all existing skill levels/XP (including starter Hitpoints Lv 10 and dirty edits).
  useEffect(() => {
    if (!catalog) return;
    setActiveProfile((prev) => mergeMissingCatalogSkills(prev, catalog));
  }, [catalog]);

  const fetchCatalog = useCallback(async (): Promise<CatalogIndexDto | null> => {
    const seq = ++catalogReqSeqRef.current;
    try {
      const [idx] = await Promise.all([
        getCatalogIndex(),
        initSimCachePersistence().catch(() => {}),
      ]);
      if (!isMountedRef.current || seq !== catalogReqSeqRef.current) return null;
      setCacheHydrated(true);
      catalogRef.current = idx;
      setCatalog(idx);
      setActiveProfile((prev) => mergeMissingCatalogSkills(prev, idx));
      return idx;
    } catch {
      // Catalog unavailable until synced.
      return null;
    }
  }, []);

  const refreshProfileList = useCallback(async () => {
    try {
      const list = await listProfiles();
      if (!isMountedRef.current) return list;
      setProfiles(list);
      return list;
    } catch {
      return [];
    }
  }, []);

  /**
   * Discovers local Melvor Idle 2 `.sav` files read-only and re-imports the matching
   * (or newest) save into the active profile while preserving calculator-only preferences.
   */
  const reimportLatestLocalSave = useCallback(
    async (
      baseProfile: PlayerProfile,
      targetCatalog: CatalogIndexDto | null,
      opts?: { deferProfileCommit?: boolean; onError?: (message: string) => void },
    ): Promise<SaveImportDto | null> => {
      const startSeq = profileLoadSeqRef.current;
      const startRevision = profileRevisionRef.current;
      const current = () => isMountedRef.current &&
        startSeq === profileLoadSeqRef.current &&
        startRevision === profileRevisionRef.current &&
        !isProfileDirtyRef.current;
      try {
        const saves = await discoverLocalSaves();
        if (!current() || !Array.isArray(saves) || !saves.length) return null;
        // Discovery puts primary saves in most-recent-first order. A path can be
        // reused by another hero, so prefer the UUID even after a rename.
        const preferred = baseProfile.id === "default" ? saves[0] :
          saves.find((s) => s.header?.uuid && `save_${s.header.uuid}` === baseProfile.id) ??
          saves.find((s) => !s.header?.uuid && s.path === baseProfile.source_save_path);
        if (!preferred) {
          if (saves.some((s) => s.path === baseProfile.source_save_path)) {
            throw new Error("The character in this save slot has changed. Your profile was preserved.");
          }
          return null;
        }

        // Decode without persisting. The user can edit, save or switch profiles
        // while Tauri reads the file. Also check identity after decoding since
        // the file can change between discovery and import.
        const imported = await importLocalSave(preferred.path, false);
        if (!current()) return null;
        if (!imported?.profile ||
          (baseProfile.id !== "default" && imported.profile.id !== baseProfile.id) ||
          (preferred.header?.uuid && imported.profile.id !== `save_${preferred.header.uuid}`)) {
          throw new Error("The imported save does not match the selected character.");
        }
        const mergedProfile = targetCatalog
          ? mergeMissingCatalogSkills(imported.profile, targetCatalog)
          : imported.profile;
        await saveProfile(mergedProfile, current);
        if (!current()) return null;
        await refreshProfileList();
        if (!current()) return null;
        if (!opts?.deferProfileCommit) {
          profileLoadSeqRef.current += 1;
          profileRevisionRef.current += 1;
          activeProfileRef.current = mergedProfile;
          setActiveProfile(mergedProfile);
          setDirtyState(false);
        }
        return { ...imported, profile: mergedProfile };
      } catch (err) {
        if (current()) {
          const message = `Could not refresh the local save. ${err instanceof Error ? err.message : String(err)}`;
          if (opts?.onError) opts.onError(message);
          else setStatusNotice({ kind: "error", text: message });
        }
        return null;
      }
    },
    [refreshProfileList, setDirtyState],
  );

  // StrictMode-safe startup bootstrap & Tauri event subscriptions.
  useEffect(() => {
    isMountedRef.current = true;
    let active = true;
    const unlisteners: Array<() => void> = [];

    const bind = async () => {
      const unSync = await onSyncStatus((status) => {
        if (!active || !isMountedRef.current) return;
        setSyncStatus((prev) => (prev?.synced && !status.synced ? prev : status));
        if (!manualSyncInFlightRef.current) {
          setSyncing(false);
        }
        if (status.synced && !manualSyncInFlightRef.current) {
          if (bootstrapInFlightRef.current) {
            pendingSyncCatalogRef.current = true;
          } else {
            void fetchCatalog();
          }
        }
      });
      if (!active) {
        unSync();
        return;
      }
      unlisteners.push(unSync);
    };

    void bind();

    // Load persistent disk cache, initial sync status, catalog, and profiles — and auto-reimport the latest `.sav`.
    const bootstrap = async () => {
      const bootSeq = ++bootstrapSeqRef.current;
      bootstrapInFlightRef.current = true;
      try {
        const cacheInitTask = initSimCachePersistence().catch(() => {});
        let syncedCatalog: CatalogIndexDto | null = null;
        let syncedCatalogSeq = 0;
        try {
          const status = await getSyncStatus();
          if (!active || !isMountedRef.current) return;
          setSyncStatus((prev) => (prev?.synced && !status.synced ? prev : status));
          if (status.synced) {
            syncedCatalogSeq = ++catalogReqSeqRef.current;
            try {
              const idx = await getCatalogIndex();
              if (!active || !isMountedRef.current) return;
              if (syncedCatalogSeq === catalogReqSeqRef.current) {
                syncedCatalog = idx;
              }
            } catch {
              // Catalog unavailable until synced.
            }
          }
        } catch {
          // Non-Tauri browser preview without backend.
        }

        if (!active || !isMountedRef.current) return;
        const loadSeq = ++profileLoadSeqRef.current;
        let loadedProfile: PlayerProfile = activeProfileRef.current;
        let shouldCommitLoadedProfile = false;
        try {
          const list = await listProfiles();
          if (!active || !isMountedRef.current) return;
          if (loadSeq === profileLoadSeqRef.current) {
            setProfiles(list);
            if (list.length > 0 && !isProfileDirtyRef.current) {
              const returning = list.find(p => p.id === resume?.profileId);
              const loaded = await loadProfile(returning?.id ?? list[0].id);
              // Keep a profile saved immediately before restart intact on the first launch.
              if (returning) startupAutoReimportedRef.current = true;
              if (!active || !isMountedRef.current) return;
              if (loadSeq === profileLoadSeqRef.current && !isProfileDirtyRef.current) {
                loadedProfile = syncedCatalog
                  ? mergeMissingCatalogSkills(loaded, syncedCatalog)
                  : loaded;
                shouldCommitLoadedProfile = true;
              }
            }
          }
        } catch {
          // Keep starter profile.
        }

        await cacheInitTask;
        if (!active || !isMountedRef.current) return;

        // If onSyncStatus fired synced=true while bootstrap was awaiting cache/profile, load catalog now.
        if (!syncedCatalog && pendingSyncCatalogRef.current) {
          pendingSyncCatalogRef.current = false;
          syncedCatalogSeq = ++catalogReqSeqRef.current;
          try {
            const idx = await getCatalogIndex();
            if (!active || !isMountedRef.current) return;
            if (syncedCatalogSeq === catalogReqSeqRef.current) {
              syncedCatalog = idx;
              if (shouldCommitLoadedProfile) {
                loadedProfile = mergeMissingCatalogSkills(loadedProfile, idx);
              }
            }
          } catch {
            // Catalog unavailable until synced.
          }
        }

        if (
          shouldCommitLoadedProfile &&
          loadSeq === profileLoadSeqRef.current &&
          !isProfileDirtyRef.current
        ) {
          profileRevisionRef.current += 1;
          activeProfileRef.current = loadedProfile;
          setActiveProfile(loadedProfile);
          setDirtyState(false);
        }

        setCacheHydrated(true);

        // If catalog is already synced, auto-reimport the latest local `.sav` BEFORE exposing catalog/prewarm
        // so unchanged saves hit disk cache in 0ms and changed saves keep prior cached items while updating.
        let startupReimported = false;
        if (
          active &&
          isMountedRef.current &&
          syncedCatalog &&
          loadSeq === profileLoadSeqRef.current &&
          !isProfileDirtyRef.current &&
          !startupAutoReimportedRef.current
        ) {
          startupAutoReimportInFlightRef.current = true;
          try {
            const refreshed = await reimportLatestLocalSave(loadedProfile, syncedCatalog);
            if (active && isMountedRef.current) {
              startupAutoReimportedRef.current = true;
              startupReimported = true;
              if (refreshed) {
                setStatusNotice({
                  kind: "info",
                  text: `Auto-loaded latest save "${refreshed.profile.name}".`,
                });
              }
            }
          } finally {
            startupAutoReimportInFlightRef.current = false;
          }
        } else if (active && isMountedRef.current && loadSeq !== profileLoadSeqRef.current) {
          startupAutoReimportedRef.current = true;
        }

        if (active && isMountedRef.current) {
          if (syncedCatalog && syncedCatalogSeq === catalogReqSeqRef.current) {
            catalogRef.current = syncedCatalog;
            setCatalog(syncedCatalog);
            setActiveProfile((prev) => mergeMissingCatalogSkills(prev, syncedCatalog));
          }
          if (startupReimported || isProfileDirtyRef.current || startupAutoReimportedRef.current) {
            setStartupSaveCheckDone(true);
          }
          try { localStorage.removeItem(RESUME_KEY); } catch { /* Storage unavailable. */ }
          setInitialProfileReady(true);
        }
      } finally {
        if (bootSeq === bootstrapSeqRef.current) {
          bootstrapInFlightRef.current = false;
        }
        if (active && isMountedRef.current && pendingSyncCatalogRef.current) {
          pendingSyncCatalogRef.current = false;
          void fetchCatalog();
        }
      }
    };

    void bootstrap();

    return () => {
      active = false;
      isMountedRef.current = false;
      bootstrapSeqRef.current += 1;
      bootstrapInFlightRef.current = false;
      pendingSyncCatalogRef.current = false;
      catalogReqSeqRef.current += 1;
      profileLoadSeqRef.current += 1;
      createSeqRef.current += 1;
      prewarmSeqRef.current += 1;
      prewarmActiveSeqRef.current = null;
      prewarmPausedByForegroundRef.current = false;
      prewarmPausedSeqRef.current = null;
      if (prewarmRunningRef.current) {
        prewarmRunningRef.current = false;
        void cancelSim("prewarm").catch(() => {});
      }
      resetSimProgressStore();
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [fetchCatalog, reimportLatestLocalSave, setDirtyState]);

  // If startup Steam sync finished AFTER initial bootstrap, run the one-time auto-reimport now
  // BEFORE unlocking background prewarm so we never double-compute on stale startup data.
  useEffect(() => {
    if (!catalog || !initialProfileReady) return;
    if (startupAutoReimportedRef.current || isProfileDirtyRef.current) {
      setStartupSaveCheckDone(true);
      return;
    }
    if (startupAutoReimportInFlightRef.current) {
      return;
    }
    startupAutoReimportInFlightRef.current = true;
    void reimportLatestLocalSave(activeProfileRef.current, catalog)
      .then((refreshed) => {
        if (!isMountedRef.current) return;
        startupAutoReimportedRef.current = true;
        if (refreshed) {
          setStatusNotice({
            kind: "info",
            text: `Auto-loaded latest save "${refreshed.profile.name}".`,
          });
        }
      })
      .finally(() => {
        startupAutoReimportInFlightRef.current = false;
        if (isMountedRef.current) {
          setStartupSaveCheckDone(true);
        }
      });
  }, [catalog, initialProfileReady, reimportLatestLocalSave]);

  const [restoredProfile, setRestoredProfile] = useState<string | null>(null);
  useEffect(() => {
    if (!initialProfileReady || !catalog || restoredProfile === activeProfile.id) return;
    const switching = restoredProfile !== null;
    setRestoredProfile(activeProfile.id);
    if (!switching && selectedCalculatorTarget) return;
    const plan = readPlan(activeProfile.id, catalog, profileFingerprint);
    // Enter the skill comparison first. Keep the last item plan available on demand.
    setActiveSkillId(companion ? defaultSkill(catalog, activeProfile.id) : null);
    setRankingSelection(undefined);
    setSelectedCalculatorTarget(companion ? null : plan?.target ?? null);
    setCalculatorMode(plan?.mode ?? (companion ? { TargetQuantity: 100 } : "SteadyState"));
    setCalculatorObjective(plan?.objective ?? "TrueNetGpPerHr");
    setDenominator(plan?.denominator ?? "WallClockMax");
    if (plan) setPreviewLocked(plan.previewLocked);
    setSelectedDepth(savedDepth(activeProfile.id, plan));
  }, [initialProfileReady, catalog, activeProfile.id, profileFingerprint, selectedCalculatorTarget, companion, restoredProfile]);

  // Synchronize Create/Clone native <dialog> & reset state cleanly on close.
  useEffect(() => {
    const dialog = createDialogRef.current;
    const wasOpen = prevCreateOpenRef.current;
    prevCreateOpenRef.current = createModalOpen;
    if (createModalOpen) {
      if (!wasOpen) {
        createCustomInputRef.current = false;
        const defaultName =
          createModeRef.current === "clone"
            ? `${activeProfileRef.current.name} Copy`
            : "New Profile";
        setNewProfileName(defaultName);
        setNewProfileId(slugifyProfileId(defaultName));
        setCreateBusy(false);
        setCreateError(null);
      }
      if (dialog && !dialog.open) {
        dialog.showModal();
      }
    } else {
      createSeqRef.current += 1;
      createCustomInputRef.current = false;
      setCreateBusy(false);
      setCreateError(null);
      if (dialog && dialog.open) {
        dialog.close();
      }
    }
  }, [createModalOpen]);

  // Light-dismiss fallback for Create/Clone <dialog> on WebKitGTK.
  useEffect(() => {
    const dialog = createDialogRef.current;
    if (!dialog || "closedBy" in HTMLDialogElement.prototype) return;

    const isOutside = (e: PointerEvent) => {
      const r = dialog.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    const onDown = (e: PointerEvent) => {
      createPressedOutsideRef.current = isOutside(e);
    };
    const onUp = (e: PointerEvent) => {
      if (createPressedOutsideRef.current && isOutside(e)) {
        dialog.close();
      }
      createPressedOutsideRef.current = false;
    };
    dialog.addEventListener("pointerdown", onDown);
    dialog.addEventListener("pointerup", onUp);
    return () => {
      dialog.removeEventListener("pointerdown", onDown);
      dialog.removeEventListener("pointerup", onUp);
    };
  }, []);

  const handleSyncSteam = useCallback(
    async (customPath?: string | null) => {
      manualSyncInFlightRef.current = true;
      setSyncing(true);
      setStatusNotice(null);
      const prevFp = buildProfileCatalogFingerprint(
        activeProfileRef.current,
        catalogRef.current,
      );
      try {
        const status = await syncSteamData(customPath ?? null);
        if (!isMountedRef.current) return;
        setSyncStatus(status);
        if (status.synced) {
          // Keep prior cached results intact — only recompute and replace slots if Steam data or save changed.
          const catalogSeq = ++catalogReqSeqRef.current;
          let freshCatalog: CatalogIndexDto | null = null;
          try {
            const [idx] = await Promise.all([
              getCatalogIndex(),
              initSimCachePersistence().catch(() => {}),
            ]);
            if (!isMountedRef.current) return;
            if (catalogSeq === catalogReqSeqRef.current) {
              freshCatalog = idx;
            }
          } catch {
            // Catalog unavailable until synced.
          }
          if (!isMountedRef.current) return;
          setCacheHydrated(true);

          const syncProfileSeq = profileLoadSeqRef.current;
          const skippedDirtyReimport = isProfileDirtyRef.current;
          let importError = "";
          const refreshedSave = skippedDirtyReimport
            ? null
            : await reimportLatestLocalSave(
                activeProfileRef.current,
                freshCatalog ?? catalogRef.current,
                { deferProfileCommit: true, onError: (message) => { importError = message; } },
              );
          if (!isMountedRef.current) return;

          const profileUnchangedDuringSync =
            syncProfileSeq === profileLoadSeqRef.current && !isProfileDirtyRef.current;
          const committedSave =
            refreshedSave && profileUnchangedDuringSync ? refreshedSave : null;
          if (freshCatalog && catalogSeq === catalogReqSeqRef.current) {
            catalogRef.current = freshCatalog;
            setCatalog(freshCatalog);
          }
          if (committedSave) {
            profileLoadSeqRef.current += 1;
            profileRevisionRef.current += 1;
            activeProfileRef.current = committedSave.profile;
            setActiveProfile(committedSave.profile);
            setDirtyState(false);
          } else if (freshCatalog && catalogSeq === catalogReqSeqRef.current) {
            const merged = mergeMissingCatalogSkills(activeProfileRef.current, freshCatalog);
            activeProfileRef.current = merged;
            setActiveProfile(merged);
          }
          startupAutoReimportedRef.current = true;
          setStartupSaveCheckDone(true);

          const nextCatalog = freshCatalog ?? catalogRef.current;
          const nextProfile = committedSave?.profile ?? activeProfileRef.current;
          const nextFp = buildProfileCatalogFingerprint(nextProfile, nextCatalog);
          const dataChanged = status.patch_updated || nextFp !== prevFp;

          if (dataChanged) {
            // Obsolete any pre-sync paused prewarm so post-sync foreground views render first
            // and the updated prewarmKey effect schedules fresh prewarm cleanly.
            prewarmPausedByForegroundRef.current = false;
            prewarmPausedSeqRef.current = null;
            if (nextFp === prevFp) {
              // Patch flag changed without altering fingerprint hash -> force refresh while keeping prior cache visible
              prewarmRefreshRef.current = null;
              prewarmForceNextRef.current = true;
              setPrewarmTriggerTick((t) => t + 1);
            }
          }

          setStatusNotice(importError ? { kind: "error", text: importError } : {
            kind: "info",
            text: committedSave
              ? dataChanged
                ? `Synced Steam data & refreshed "${committedSave.profile.name}" from latest .sav.`
                : `Synced Steam data & refreshed "${committedSave.profile.name}" from latest .sav (no data changes — using cached calculations).`
              : skippedDirtyReimport
                ? `${status.message} Preserved unsaved profile edits (skipped .sav auto-reimport).`
                : dataChanged
                  ? status.message
                  : `${status.message} (no changes — using cached calculations).`,
          });
        }
      } catch (err) {
        if (!isMountedRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setStatusNotice({ kind: "error", text: `Steam sync failed: ${msg}` });
        throw err;
      } finally {
        manualSyncInFlightRef.current = false;
        if (isMountedRef.current) {
          setSyncing(false);
          if (prewarmPausedByForegroundRef.current && !hasActiveForegroundSim()) {
            prewarmPausedByForegroundRef.current = false;
            setPrewarmTriggerTick((t) => t + 1);
          }
        }
      }
    },
    [reimportLatestLocalSave, setDirtyState],
  );

  const handleChangeProfile = useCallback(
    (next: PlayerProfile) => {
      if (next === activeProfileRef.current) return;
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
      activeProfileRef.current = next;
      setActiveProfile(next);
      setDirtyState(true);
    },
    [setDirtyState],
  );

  const handleSaveProfile = useCallback(
    async (overrideProfile?: PlayerProfile) => {
      const target = overrideProfile ?? activeProfileRef.current;
      const saveRev = profileRevisionRef.current;
      setSavingProfileCount((c) => c + 1);
      setStatusNotice(null);
      try {
        try {
          await saveProfile(target);
        } finally {
          if (isMountedRef.current) {
            setSavingProfileCount((c) => Math.max(0, c - 1));
          }
        }
        if (!isMountedRef.current) return;
        if (profileRevisionRef.current === saveRev) {
          if (overrideProfile && activeProfileRef.current !== overrideProfile) {
            profileLoadSeqRef.current += 1;
            profileRevisionRef.current += 1;
            activeProfileRef.current = overrideProfile;
            setActiveProfile(overrideProfile);
          }
          setDirtyState(false);
          setUpdateState((prev) =>
            prev.status === "error" &&
            prev.phase === "save" &&
            lastAvailableUpdateRef.current &&
            (!prev.version || lastAvailableUpdateRef.current.version === prev.version)
              ? lastAvailableUpdateRef.current
              : prev,
          );
        }
        await refreshProfileList();
        if (!isMountedRef.current) return;
        setStatusNotice({ kind: "info", text: `Saved profile "${target.name}".` });
      } catch (err) {
        if (!isMountedRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setStatusNotice({ kind: "error", text: `Failed to save profile: ${msg}` });
        throw err;
      }
    },
    [refreshProfileList, setDirtyState],
  );

  const handleSelectProfile = useCallback(
    async (profileId: string) => {
      const seq = ++profileLoadSeqRef.current;
      setStatusNotice(null);
      try {
        const loaded = await loadProfile(profileId);
        if (!isMountedRef.current || seq !== profileLoadSeqRef.current) return;
        const targetCatalog = catalogRef.current;
        const merged = targetCatalog
          ? mergeMissingCatalogSkills(loaded, targetCatalog)
          : loaded;
        profileRevisionRef.current += 1;
        activeProfileRef.current = merged;
        setActiveProfile(merged);
        setDirtyState(false);
      } catch (err) {
        if (!isMountedRef.current || seq !== profileLoadSeqRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setStatusNotice({ kind: "error", text: `Failed to load profile: ${msg}` });
      }
    },
    [setDirtyState],
  );

  const handleDeleteProfile = useCallback(
    async (profileId: string) => {
      const deletingActive = activeProfileRef.current.id === profileId;
      const preDeleteSeq = deletingActive ? ++profileLoadSeqRef.current : profileLoadSeqRef.current;
      await deleteProfile(profileId);
      invalidateSimCacheForProfile(profileId);
      clearProfilePlannerStorage(profileId);
      try {
        localStorage.removeItem(`mi2.plan.v1.${profileId}`);
        localStorage.removeItem(`mi2.training.skill.${profileId}`);
        localStorage.removeItem(depthPreferenceKey(profileId));
      } catch {
        /* Storage is optional. */
      }
      if (!isMountedRef.current) return;

      let remaining: ProfileSummary[] | null = null;
      let listError: string | null = null;
      try {
        remaining = await listProfiles();
      } catch (err) {
        listError = err instanceof Error ? err.message : String(err);
      }
      if (!isMountedRef.current) return;

      if (remaining !== null) {
        setProfiles(remaining);
      } else {
        setProfiles((prev) => prev.filter((p) => p.id !== profileId));
      }

      if (!deletingActive) {
        if (listError) {
          setStatusNotice({
            kind: "error",
            text: `Deleted profile "${profileId}", but failed to refresh profile list: ${listError}`,
          });
        } else {
          setStatusNotice({ kind: "info", text: `Deleted profile "${profileId}".` });
        }
        return;
      }

      if (preDeleteSeq !== profileLoadSeqRef.current) return;

      const candidates =
        remaining ?? profilesRef.current.filter((p) => p.id !== profileId);

      let nextProfile: PlayerProfile | null = null;
      let loadError: string | null = null;
      for (const candidate of candidates) {
        try {
          const loaded = await loadProfile(candidate.id);
          if (!isMountedRef.current || preDeleteSeq !== profileLoadSeqRef.current) return;
          nextProfile = loaded;
          break;
        } catch (err) {
          if (!isMountedRef.current || preDeleteSeq !== profileLoadSeqRef.current) return;
          loadError = err instanceof Error ? err.message : String(err);
        }
      }

      profileRevisionRef.current += 1;
      const targetCatalog = catalogRef.current;
      if (nextProfile) {
        const mergedNext = targetCatalog
          ? mergeMissingCatalogSkills(nextProfile, targetCatalog)
          : nextProfile;
        activeProfileRef.current = mergedNext;
        setActiveProfile(mergedNext);
        setDirtyState(false);
        setRouteGoal((prev) => (prev?.profile === profileId ? null : prev));
        if (listError) {
          setStatusNotice({
            kind: "error",
            text: `Deleted profile "${profileId}", but failed to refresh profile list: ${listError}`,
          });
        } else if (loadError) {
          setStatusNotice({
            kind: "info",
            text: `Deleted profile "${profileId}" and switched to "${mergedNext.name}" (skipped an unreadable profile).`,
          });
        } else {
          setStatusNotice({ kind: "info", text: `Deleted profile "${profileId}".` });
        }
      } else {
        const starter = createDefaultProfile("default", "Main Profile", targetCatalog);
        activeProfileRef.current = starter;
        setActiveProfile(starter);
        setDirtyState(false);
        // Reset workspace state cleanly when deleting the last profile (including `"default"`),
        // because the starter fallback reuses `"default"` as its profile ID.
        setRestoredProfile(null);
        setSelectedCalculatorTarget(null);
        setRankingSelection(undefined);
        setRankingsPreset(null);
        setRouteGoal(null);
        setSelectedCombatTarget(null);
        setActiveSkillId(
          companion && targetCatalog ? defaultSkill(targetCatalog, starter.id) : null,
        );
        setCalculatorMode(companion ? { TargetQuantity: 100 } : "SteadyState");
        setCalculatorObjective("TrueNetGpPerHr");
        setDenominator("WallClockMax");
        setPreviewLocked(false);
        setSelectedDepth(null);
        setCalculatorRevision((r) => r + 1);
        setProfileResetGen((g) => g + 1);
        if (listError || loadError) {
          setStatusNotice({
            kind: "error",
            text: `Deleted profile "${profileId}", but failed to load a replacement profile (${loadError ?? listError}). Loaded starter profile.`,
          });
        } else {
          setStatusNotice({ kind: "info", text: `Deleted profile "${profileId}".` });
        }
      }
    },
    [companion, setDirtyState],
  );

  const handleCreateOrCloneSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (createBusy) return;
    const trimmedName = newProfileName.trim();
    const trimmedId = newProfileId.trim();
    if (!trimmedName) {
      setCreateError("Profile name is required.");
      return;
    }
    const idErr = validateProfileIdClient(trimmedId);
    if (idErr) {
      setCreateError(idErr);
      return;
    }
    if (profiles.some((p) => p.id.toLowerCase() === trimmedId.toLowerCase())) {
      setCreateError(
        `A profile with ID "${trimmedId}" already exists. Choose a different profile ID.`,
      );
      return;
    }

    const seq = ++createSeqRef.current;
    setCreateBusy(true);
    setCreateError(null);
    try {
      let created: PlayerProfile;
      const current = activeProfileRef.current;
      const targetCatalog = catalogRef.current;
      const isSourceSaved = profiles.some((p) => p.id === current.id);
      if (createMode === "clone" && isSourceSaved && !isProfileDirtyRef.current) {
        const cloned = await cloneProfile(current.id, trimmedId, trimmedName);
        created = targetCatalog ? mergeMissingCatalogSkills(cloned, targetCatalog) : cloned;
      } else if (createMode === "clone") {
        const base = targetCatalog ? mergeMissingCatalogSkills(current, targetCatalog) : current;
        created = {
          ...base,
          id: trimmedId,
          name: trimmedName,
          source_save_path: null,
          source_save_version: null,
          updated_at_epoch_ms: Date.now(),
        };
        await saveProfile(created);
      } else {
        created = createDefaultProfile(trimmedId, trimmedName, targetCatalog);
        await saveProfile(created);
      }
      if (!isMountedRef.current || seq !== createSeqRef.current) return;
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
      activeProfileRef.current = created;
      setActiveProfile(created);
      setDirtyState(false);
      setCreateBusy(false);
      setCreateModalOpen(false);
      await refreshProfileList();
      if (!isMountedRef.current) return;
      setStatusNotice({
        kind: "info",
        text: `${createMode === "clone" ? "Cloned" : "Created"} profile "${created.name}".`,
      });
    } catch (err) {
      if (!isMountedRef.current || seq !== createSeqRef.current) return;
      setCreateBusy(false);
      setCreateError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleApplyAfkSchedule = useCallback(
    async (schedule: AfkSchedule, offlineCapHours: number | null) => {
      const current = activeProfileRef.current;
      const next: PlayerProfile = {
        ...current,
        afk_schedule: schedule,
        offline_cap_hours: offlineCapHours,
      };
      const isSaved = profiles.some((p) => p.id === next.id);
      if (isSaved && !isProfileDirtyRef.current) {
        const saveRev = profileRevisionRef.current;
        await saveProfile(next);
        if (!isMountedRef.current) return;
        if (profileRevisionRef.current === saveRev) {
          if (activeProfileRef.current.id === next.id) {
            profileLoadSeqRef.current += 1;
            profileRevisionRef.current += 1;
            activeProfileRef.current = next;
            setActiveProfile(next);
            setDirtyState(false);
          }
        } else {
          if (activeProfileRef.current.id !== next.id) {
            await refreshProfileList();
            return;
          }
          profileLoadSeqRef.current += 1;
          profileRevisionRef.current += 1;
          const updated: PlayerProfile = {
            ...activeProfileRef.current,
            afk_schedule: schedule,
            offline_cap_hours: offlineCapHours,
          };
          activeProfileRef.current = updated;
          setActiveProfile(updated);
          setDirtyState(true);
        }
        await refreshProfileList();
      } else {
        if (activeProfileRef.current.id !== next.id) return;
        profileLoadSeqRef.current += 1;
        profileRevisionRef.current += 1;
        const updated: PlayerProfile = {
          ...activeProfileRef.current,
          afk_schedule: schedule,
          offline_cap_hours: offlineCapHours,
        };
        activeProfileRef.current = updated;
        setActiveProfile(updated);
        setDirtyState(true);
      }
    },
    [profiles, refreshProfileList, setDirtyState],
  );

  const handleChangeTimeWeather = useCallback(
    (timeWeather: TimeWeatherConfig) => {
      const next: PlayerProfile = {
        ...activeProfileRef.current,
        time_weather: timeWeather,
      };
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
      activeProfileRef.current = next;
      setActiveProfile(next);
      setDirtyState(true);
    },
    [setDirtyState],
  );

  const resumeRecentPlanner = useCallback(() => {
    // Background prewarm runs Gold & XP rankings only; routes & masteries run on demand.
  }, []);

  const requestCancelPrewarm = useCallback((channel: "prewarm" | "all" = "prewarm") => {
    const prev = prewarmCancelPromiseRef.current;
    const cancelOp = cancelSim(channel)
      .catch(() => {})
      .then(() => {});
    const pending = prev ? Promise.all([prev, cancelOp]).then(() => {}) : cancelOp;
    prewarmCancelPromiseRef.current = pending;
    void pending.finally(() => {
      if (prewarmCancelPromiseRef.current === pending) {
        prewarmCancelPromiseRef.current = null;
      }
    });
    return pending;
  }, []);

  const runBackgroundPrewarm = useCallback(
    (targetProfile: PlayerProfile, targetCatalog: CatalogIndexDto, forceRefresh = false) => {
      const targetFingerprint = buildProfileCatalogFingerprint(targetProfile, targetCatalog);
      const interrupted = prewarmRefreshRef.current;
      if (
        interrupted &&
        (interrupted.profileId !== targetProfile.id ||
          interrupted.fingerprint !== targetFingerprint ||
          interrupted.previewLocked !== previewLocked)
      ) {
        prewarmRefreshRef.current = null;
        prewarmForceNextRef.current = false;
        forceRefresh = false;
      }
      if (forceRefresh && !prewarmRefreshRef.current) {
        prewarmRefreshRef.current = {
          profileId: targetProfile.id,
          fingerprint: targetFingerprint,
          previewLocked,
          keys: new Set(),
        };
      }
      const refresh = prewarmRefreshRef.current;
      forceRefresh = !!refresh;
      // Never compete with an active foreground user simulation — defer and resume once it finishes!
      if (hasActiveForegroundSim()) {
        prewarmPausedByForegroundRef.current = true;
        if (forceRefresh) {
          prewarmForceNextRef.current = true;
          prewarmPausedSeqRef.current = null;
        }
        return;
      }

      const seq = ++prewarmSeqRef.current;
      const hadRunning = prewarmRunningRef.current;
      prewarmPausedByForegroundRef.current = false;
      prewarmPausedSeqRef.current = null;
      prewarmActiveSeqRef.current = seq;
      prewarmRunningRef.current = true;

      const startPrewarm = () => {
        if (!isMountedRef.current || seq !== prewarmSeqRef.current) {
          if (forceRefresh && prewarmPausedSeqRef.current === seq) {
            prewarmForceNextRef.current = true;
          }
          return;
        }
        if (hasActiveForegroundSim()) {
          prewarmRunningRef.current = false;
          if (prewarmActiveSeqRef.current === seq) {
            prewarmActiveSeqRef.current = null;
          }
          prewarmPausedByForegroundRef.current = true;
          if (forceRefresh) {
            prewarmForceNextRef.current = true;
          }
          return;
        }
        void prewarmProfileCache({
          profile: targetProfile,
          catalog: targetCatalog,
          previewLocked,
          forceRefresh,
          refreshedKeys: refresh?.keys,
          priority: {
            activeTab: activeTabRef.current,
            activeSkillId: activeSkillIdRef.current,
          },
          isCancelled: () => !isMountedRef.current || seq !== prewarmSeqRef.current,
          canKeepResult: () =>
            isMountedRef.current &&
            activeProfileRef.current === targetProfile &&
            catalogRef.current === targetCatalog &&
            prewarmPausedSeqRef.current === seq,
          onStatus: (status) => {
            if (!isMountedRef.current || seq !== prewarmSeqRef.current) return;
            prewarmRunningRef.current = Boolean(status?.running);
            setGlobalPrewarmStatus(status);
          },
        })
          .then((res) => {
            if (!isMountedRef.current || seq !== prewarmSeqRef.current) return;
            if (refresh) {
              const failed = res.failed.length;
              const summary = `Refreshed ${refresh.keys.size} Gold & XP background estimates for "${targetProfile.name}".`;
              setStatusNotice({
                kind: failed ? "error" : "info",
                text: failed
                  ? `${summary} ${failed} failed, including ${res.failed[0]}. Older results may remain.`
                  : summary,
              });
            }
          })
          .catch((err) => {
            if (!isMountedRef.current || seq !== prewarmSeqRef.current || !refresh) return;
            setStatusNotice({ kind: "error", text: `Could not refresh estimates. ${String(err)}` });
          })
          .finally(() => {
            if (!isMountedRef.current || seq !== prewarmSeqRef.current) return;
            prewarmRunningRef.current = false;
            prewarmRefreshRef.current = null;
            if (prewarmActiveSeqRef.current === seq) {
              prewarmActiveSeqRef.current = null;
            }
            setGlobalPrewarmStatus(null);
          });
      };

      const pendingCancel = hadRunning
        ? requestCancelPrewarm("prewarm")
        : prewarmCancelPromiseRef.current;
      if (pendingCancel) {
        void pendingCancel.then(startPrewarm).catch(() => {});
      } else {
        startPrewarm();
      }
    },
    [previewLocked, requestCancelPrewarm],
  );

  // Coordinate single-active-simulation execution: pause background prewarm immediately whenever
  // the user opens/triggers a foreground simulation, then resume remaining uncached steps after.
  useEffect(() => {
    return registerBackgroundPrewarmController({
      onPause: () => {
        if (!prewarmRunningRef.current) return;
        const pausedSeq = prewarmActiveSeqRef.current;
        if (prewarmRefreshRef.current) prewarmForceNextRef.current = true;
        prewarmSeqRef.current += 1;
        prewarmRunningRef.current = false;
        prewarmActiveSeqRef.current = null;
        prewarmPausedByForegroundRef.current = true;
        prewarmPausedSeqRef.current = pausedSeq;
        setGlobalPrewarmStatus(null);
        void requestCancelPrewarm("prewarm");
      },
      onResume: () => {
        if (
          !isMountedRef.current ||
          !prewarmPausedByForegroundRef.current ||
          manualSyncInFlightRef.current ||
          bootstrapInFlightRef.current
        ) {
          return;
        }
        const cat = catalogRef.current;
        if (!cat) return;
        prewarmPausedByForegroundRef.current = false;
        prewarmPausedSeqRef.current = null;
        const force = prewarmForceNextRef.current;
        prewarmForceNextRef.current = false;
        runBackgroundPrewarm(activeProfileRef.current, cat, force);
      },
    });
  }, [requestCancelPrewarm, runBackgroundPrewarm]);

  // Auto-populate missing/stale cached sims ONLY after disk cache + startup save check settle,
  // and ONLY when profile/catalog fingerprint actually changes (0ms no-op when already cached).
  const prewarmKey =
    initialProfileReady && cacheHydrated && startupSaveCheckDone && catalog
      ? `${profileFingerprint}:${previewLocked ? 1 : 0}:${prewarmTriggerTick}`
      : null;

  useEffect(() => {
    if (!prewarmKey || !catalog) return;
    const force = prewarmForceNextRef.current;
    prewarmForceNextRef.current = false;
    // Debounce rapid manual profile edits slightly so toggling several checkboxes/levels doesn't
    // thrash CPU; startup, save imports, and explicit refreshes run immediately.
    if (!force && isProfileDirtyRef.current) {
      const interrupted = prewarmRefreshRef.current;
      if (
        interrupted &&
        (interrupted.profileId !== activeProfileRef.current.id ||
          interrupted.fingerprint !== profileFingerprint ||
          interrupted.previewLocked !== previewLocked)
      ) {
        prewarmRefreshRef.current = null;
      }
      const timer = window.setTimeout(() => {
        if (!isMountedRef.current) return;
        runBackgroundPrewarm(activeProfileRef.current, catalog, false);
      }, 350);
      return () => {
        window.clearTimeout(timer);
      };
    }
    runBackgroundPrewarm(activeProfileRef.current, catalog, force);
    return undefined;
  }, [prewarmKey, catalog, profileFingerprint, previewLocked, runBackgroundPrewarm]);

  const handleRefreshAllSims = useCallback(() => {
    if (!catalog) return;
    const prof = activeProfileRef.current;
    // Keep prior cached items visible while recomputing fresh results to replace them.
    prewarmRefreshRef.current = null;
    runBackgroundPrewarm(prof, catalog, true);
  }, [catalog, runBackgroundPrewarm]);

  const handleCancelPrewarm = useCallback(() => {
    prewarmSeqRef.current += 1;
    prewarmRunningRef.current = false;
    prewarmActiveSeqRef.current = null;
    prewarmPausedByForegroundRef.current = false;
    prewarmPausedSeqRef.current = null;
    prewarmForceNextRef.current = false;
    prewarmRefreshRef.current = null;
    setGlobalPrewarmStatus(null);
    void requestCancelPrewarm("prewarm");
  }, [requestCancelPrewarm]);

  const handleImportedSave = useCallback(
    (result: SaveImportDto, savedToProfiles: boolean) => {
      const targetCatalog = catalogRef.current;
      const mergedProfile = targetCatalog
        ? mergeMissingCatalogSkills(result.profile, targetCatalog)
        : result.profile;
      const prevFp = buildProfileCatalogFingerprint(activeProfileRef.current, targetCatalog);
      const nextFp = buildProfileCatalogFingerprint(mergedProfile, targetCatalog);
      const dataChanged = prevFp !== nextFp;

      // Never wipe prior cached items up front — unchanged imports reuse 100% of cache, and
      // changed imports keep prior results visible until fresh computations replace them!
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
      activeProfileRef.current = mergedProfile;
      setActiveProfile(mergedProfile);
      setDirtyState(!savedToProfiles);
      if (savedToProfiles) {
        void refreshProfileList();
      }
      setStatusNotice({
        kind: "info",
        text:
          result.warnings.length > 0
            ? `Imported "${mergedProfile.name}" with ${result.warnings.length} warning(s).`
            : dataChanged
              ? `Imported "${mergedProfile.name}" cleanly.`
              : `Imported "${mergedProfile.name}" cleanly (no data changes — using cached calculations).`,
      });
    },
    [refreshProfileList, setDirtyState],
  );

  const handleCancelSim = useCallback(() => {
    const activeProg = getGlobalSimProgress();
    latestChainJobIdRef.current =
      Math.max(
        latestChainJobIdRef.current,
        activeProg?.channel === "chain" ? activeProg.jobId : 0,
      ) + 1;
    latestRankingsJobIdRef.current =
      Math.max(
        latestRankingsJobIdRef.current,
        activeProg?.channel === "rankings" ? activeProg.jobId : 0,
      ) + 1;
    prewarmSeqRef.current += 1;
    prewarmRunningRef.current = false;
    prewarmActiveSeqRef.current = null;
    prewarmPausedByForegroundRef.current = false;
    prewarmPausedSeqRef.current = null;
    prewarmForceNextRef.current = false;
    prewarmRefreshRef.current = null;
    setGlobalPrewarmStatus(null);
    setGlobalSimProgress(null);
    setSimCancelGeneration((g) => g + 1);
    return requestCancelPrewarm("all");
  }, [requestCancelPrewarm]);

  const handleToggleGlobalKeepItem = useCallback(
    (itemId: string) => {
      const prev = activeProfileRef.current;
      const cur = new Set(prev.keep_items ?? []);
      if (cur.has(itemId)) {
        cur.delete(itemId);
      } else {
        cur.add(itemId);
      }
      const next: PlayerProfile = {
        ...prev,
        keep_items: Array.from(cur).sort(),
      };
      handleChangeProfile(next);
      void handleSaveProfile(next).catch(() => {
        // Error banner is already reported by handleSaveProfile.
      });
    },
    [handleChangeProfile, handleSaveProfile],
  );

  const handleNavigateCalculator = useCallback(
    (target: ChainTarget, selection?: RankingSelection) => {
      setRankingSelection(selection && { ...selection, fingerprint: profileFingerprint });
      setSelectedCalculatorTarget(target);
      setActiveSkillId(null);
      setActiveTab("calculator");
    },
    [profileFingerprint],
  );

  const selectCalculatorTarget = useCallback((target: ChainTarget | null, selection?: RankingSelection) => {
    setRankingSelection(selection && { ...selection, fingerprint: profileFingerprint });
    setSelectedCalculatorTarget(target);
  }, [profileFingerprint]);

  const handleNavigateCombatLab = useCallback((target: CombatTarget) => {
    setSelectedCombatTarget(target);
    setActiveTab("combat");
  }, []);

  const handleSelectSidebarSkill = useCallback((skillId: string) => {
    setActiveSkillId(skillId);
    setActiveTab("calculator");
  }, []);

  const handleChangeWidgetLayout = useCallback((next: PersistedWidgetLayout) => {
    if (widgetLayout.preset === "custom" && next.preset !== "custom") setCustomLayout(widgetLayout);
    if (next.preset === "companion") {
      setEditWidgetsMode(false);
      if (catalog && !activeSkillId) setActiveSkillId(defaultSkill(catalog, activeProfileRef.current.id));
      selectCalculatorTarget(null);
    }
    setWidgetLayout(next);
    saveWidgetLayout(next);
  }, [widgetLayout, catalog, activeSkillId, selectCalculatorTarget]);

  const handleSelectWidgetPreset = useCallback(
    (preset: Exclude<WidgetPresetId, "custom">) => {
      handleChangeWidgetLayout({
        preset,
        widgets: WIDGET_PRESETS[preset].map((w) => ({ ...w })),
      });
    },
    [handleChangeWidgetLayout],
  );

  const handleSelectTab = useCallback((tab: WorkspaceTab) => {
    setActiveTab(tab);
    if (tab !== "planner") setRouteGoal(null);
    if (tab !== "calculator") {
      setEditWidgetsMode(false);
    }
  }, []);

  const updateUiDisplayPrefs = useCallback(
    (updater: (prev: UiDisplayPreferences) => UiDisplayPreferences) => {
      setUiDisplayPrefs((prev) => {
        const next = updater(prev);
        saveUiDisplayPreferences(next);
        return next;
      });
    },
    [],
  );

  const handleChangeUiZoom = useCallback(
    (zoom: number) => {
      const clamped = clampUiZoom(zoom);
      updateUiDisplayPrefs((prev) => ({ ...prev, zoom: clamped }));
    },
    [updateUiDisplayPrefs],
  );

  const handleChangeSidebarWidth = useCallback(
    (sidebarWidth: number) => {
      const clamped = clampSidebarWidth(sidebarWidth);
      updateUiDisplayPrefs((prev) => ({ ...prev, sidebarWidth: clamped }));
    },
    [updateUiDisplayPrefs],
  );

  const handleToggleFullWidth = useCallback(() => {
    updateUiDisplayPrefs((prev) => ({ ...prev, fullWidth: !prev.fullWidth }));
  }, [updateUiDisplayPrefs]);

  const handleResetLayoutAndZoom = useCallback(() => {
    const resetPrefs: UiDisplayPreferences = { ...DEFAULT_UI_DISPLAY_PREFS };
    setUiDisplayPrefs(resetPrefs);
    saveUiDisplayPreferences(resetPrefs);
    const resetWidgets: PersistedWidgetLayout = {
      preset: companion ? "companion" : "osrsSplit",
      widgets: WIDGET_PRESETS[companion ? "companion" : "osrsSplit"].map((w) => ({ ...w })),
    };
    setEditWidgetsMode(false);
    handleChangeWidgetLayout(resetWidgets);
  }, [companion, handleChangeWidgetLayout]);

  const [updateOpen, setUpdateOpen] = useState(false);
  const [preparingUpdate, setPreparingUpdate] = useState(false);
  const updateBusy = useRef(false);
  const checked = useRef(false);
  const lastAvailableUpdateRef = useRef<Extract<AppUpdateState, { status: "available" }> | null>(
    null,
  );
  const updating = preparingUpdate || ["downloading","installing","restarting"].includes(updateState.status);

  const commitUpdateState = useCallback((next: AppUpdateState) => {
    if (next.status === "available") {
      lastAvailableUpdateRef.current = next;
    } else if (
      next.status === "up-to-date" ||
      next.status === "idle" ||
      next.status === "restarting"
    ) {
      lastAvailableUpdateRef.current = null;
    }
    setUpdateState(next);
  }, []);

  const handleCheckForUpdates = useCallback(async (silent = false) => {
    if (updateBusy.current || (silent && checked.current)) return;
    checked.current = true;
    updateBusy.current = true;
    setUpdateState(prev => ({status:"checking", currentVersion: prev.currentVersion}));
    try {
      const result = await checkForOtaUpdate();
      if (!isMountedRef.current) return;
      if (silent && result.status === "error") {
        commitUpdateState({ status: "idle", currentVersion: result.currentVersion });
      } else {
        commitUpdateState(result);
      }
    } finally {
      updateBusy.current = false;
    }
  }, [commitUpdateState]);

  const handleInstallUpdate = async () => {
    if (updateBusy.current || savingProfile || syncing ||
        (updateState.status !== "available" && updateState.status !== "error") || !updateState.version) return;
    const {version, currentVersion} = updateState;
    updateBusy.current = true;
    setPreparingUpdate(true);
    let stage: "save" | "download" = "save";
    try {
      if (isProfileDirtyRef.current) await handleSaveProfile();
      if (!isMountedRef.current) return;
      if (isProfileDirtyRef.current) throw new Error("The profile changed while saving. Review your edits and try again.");
      stage = "download";
      await handleCancelSim();
      await flushSimCacheDiskWrites();
      if (!isMountedRef.current) return;
      try {
        localStorage.setItem(RESUME_KEY, JSON.stringify({version, tab: activeTab, profileId: activeProfileRef.current.id}));
      } catch { /* Updating is possible even without workspace persistence. */ }
      const result = await downloadAndInstallOtaUpdate(version, state => {
        if (isMountedRef.current) commitUpdateState(state);
      });
      if (result.status === "error" && result.phase !== "restart") {
        try {localStorage.removeItem(RESUME_KEY);} catch { /* Optional preference. */ }
      }
      if (isMountedRef.current) commitUpdateState(result);
    } catch (error) {
      if (isMountedRef.current) {
        const message = error instanceof Error ? error.message : String(error);
        commitUpdateState({status: "error", phase: stage, version, currentVersion, message});
      }
    } finally {
      updateBusy.current = false;
      if (isMountedRef.current) setPreparingUpdate(false);
    }
  };

  // Offer cumulative notes once and keep startup checks out of the working area.
  useEffect(() => {
    let active = true;
    void getInstalledAppVersion()
      .then(async (v) => {
        if (!active) return;
        setUpdateState((prev) => prev.status === "idle" ? { ...prev, currentVersion: v } : prev);
        const lastSeen = getLastSeenAppVersion();
        if (!lastSeen) {
          markAppVersionSeen(v);
        } else if (compareSemver(v, lastSeen) > 0) {
          const remote = await fetchRemoteChangelog();
          if (!active) return;
          const entries = getReleaseNotesSince(lastSeen, v, remote);
          if (entries.length > 0) {
            setWhatsNewModal({
              open: false,
              fromVersion: lastSeen,
              toVersion: v,
              entries,
            });
          }
          markAppVersionSeen(v);
        }
      })
      .catch(() => {});
    if (
      typeof window === "undefined" ||
      !("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
    ) {
      return () => {
        active = false;
      };
    }
    const timer = window.setTimeout(() => {
      if (active) void handleCheckForUpdates(true);
    }, 3000);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [handleCheckForUpdates]);

  // Apply persisted UI zoom to Tauri WebView (or CSS zoom fallback) on load & change
  useEffect(() => {
    void applyUiZoom(uiDisplayPrefs.zoom);
  }, [uiDisplayPrefs.zoom]);

  // Global Ctrl/Cmd + / - / 0 and Ctrl + Mouse Wheel zoom shortcuts.
  // Attach the non-passive wheel listener only while Ctrl/Meta is held so normal
  // scrolling stays 100% passive and compositor-friendly in WebKitGTK/WebView.
  useEffect(() => {
    let wheelBound = false;
    const onWheel = (e: WheelEvent) => {
      if (!(e.ctrlKey || e.metaKey)) {
        unbindWheel();
        return;
      }
      // Don't hijack React Flow DAG canvas Ctrl+wheel zoom (handle WebKit Text-node targets too)
      const target = e.target;
      const targetEl =
        target instanceof Element
          ? target
          : target instanceof Node
            ? target.parentElement
            : null;
      if (targetEl?.closest(".react-flow")) return;
      e.preventDefault();
      const delta = e.deltaY < 0 ? 0.05 : -0.05;
      updateUiDisplayPrefs((prev) => ({
        ...prev,
        zoom: clampUiZoom(prev.zoom + delta),
      }));
    };
    const bindWheel = () => {
      if (wheelBound) return;
      wheelBound = true;
      window.addEventListener("wheel", onWheel, { passive: false });
    };
    const unbindWheel = () => {
      if (!wheelBound) return;
      wheelBound = false;
      window.removeEventListener("wheel", onWheel);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Control" || e.key === "Meta" || e.ctrlKey || e.metaKey) {
        bindWheel();
      }
      if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
      if (e.key === "=" || e.key === "+" || e.code === "NumpadAdd") {
        e.preventDefault();
        updateUiDisplayPrefs((prev) => ({
          ...prev,
          zoom: clampUiZoom(prev.zoom + UI_ZOOM_STEP),
        }));
      } else if (e.key === "-" || e.key === "_" || e.code === "NumpadSubtract") {
        e.preventDefault();
        updateUiDisplayPrefs((prev) => ({
          ...prev,
          zoom: clampUiZoom(prev.zoom - UI_ZOOM_STEP),
        }));
      } else if (e.key === "0" || e.code === "Numpad0") {
        e.preventDefault();
        updateUiDisplayPrefs((prev) => ({ ...prev, zoom: 1.0 }));
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (!e.ctrlKey && !e.metaKey) {
        unbindWheel();
      }
    };
    const onVisibilityChange = () => {
      if (document.hidden) unbindWheel();
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", unbindWheel);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", unbindWheel);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      unbindWheel();
    };
  }, [updateUiDisplayPrefs]);

  useEffect(() => {
    if (statusNotice?.kind !== "info" || !companion) return;
    const timer = window.setTimeout(() => setStatusNotice(null), 6000);
    return () => window.clearTimeout(timer);
  }, [companion, statusNotice]);

  const closedByAny = { closedby: "any" } as Record<string, string>;

  return (
    <div className={companion ? "companion-shell" : "studio-shell"}>
      <div inert={updating} className="workspace-frame flex">
      <a href="#main-content" className="visually-hidden">
        Skip to main content
      </a>

      {!companion && <AppSidebar
        collapsed={sidebarCollapsed}
        onToggleCollapse={() => setSidebarCollapsed((c) => !c)}
        sidebarWidth={uiDisplayPrefs.sidebarWidth}
        onChangeSidebarWidth={handleChangeSidebarWidth}
        activeTab={activeTab}
        onSelectTab={handleSelectTab}
        activeSkillId={activeSkillId}
        onSelectSkill={handleSelectSidebarSkill}
        catalog={catalog}
        profiles={profiles}
        activeProfile={activeProfile}
        isProfileDirty={isProfileDirty}
        savingProfile={savingProfile}
        onSelectProfile={(id) => void handleSelectProfile(id)}
        onSaveProfile={() => handleSaveProfile()}
        onOpenCreateClone={() => {
          setCreateMode("clone");
          setCreateModalOpen(true);
        }}
        onOpenDeleteProfile={() => setDeleteDialogOpen(true)}
        onOpenSaveImport={() => setSaveImportOpen(true)}
        onOpenAfkSchedule={() => setAfkModalOpen(true)}
        syncStatus={syncStatus}
        syncing={syncing}
        onSyncSteam={() => handleSyncSteam()}
        onOpenSteamFolder={() => setSteamModalOpen(true)}
      />}

      <div className="flex min-w-0 flex-1 flex-col">
        <GlobalHeader
          layout={companion ? "companion" : "topbar"}
          onSearch={searchTargets}
          sidebarCollapsed={sidebarCollapsed}
          onExpandSidebar={() => setSidebarCollapsed(false)}
          activeSkillId={activeSkillId}
          editWidgetsMode={editWidgetsMode}
          onToggleEditWidgets={() => setEditWidgetsMode((v) => !v)}
          activeWidgetPreset={widgetLayout.preset}
          onSelectWidgetPreset={handleSelectWidgetPreset}
          onRestoreCustomLayout={customLayout ? () => handleChangeWidgetLayout(customLayout) : undefined}
          steamModalOpen={steamModalOpen}
          onSteamModalOpenChange={setSteamModalOpen}
          deleteDialogOpen={deleteDialogOpen}
          onDeleteDialogOpenChange={setDeleteDialogOpen}
          uiZoom={uiDisplayPrefs.zoom}
          onChangeUiZoom={handleChangeUiZoom}
          fullWidthLayout={uiDisplayPrefs.fullWidth}
          onToggleFullWidthLayout={handleToggleFullWidth}
          onResetLayoutAndZoom={handleResetLayoutAndZoom}
          updateState={updateState}
          onReviewUpdate={() => setUpdateOpen(true)}
          onOpenWhatsNew={() => {
            const v = updateState.currentVersion || bundledVersion;
            setWhatsNewModal({
              open: true,
              fromVersion: null,
              toVersion: v,
              entries: getReleaseNotesSince(null, v),
            });
          }}
          activeTab={activeTab}
          onSelectTab={handleSelectTab}
          profiles={profiles}
          activeProfile={activeProfile}
          isProfileDirty={isProfileDirty}
          savingProfile={savingProfile}
          onSelectProfile={(id) => void handleSelectProfile(id)}
          onSaveProfile={() => handleSaveProfile()}
          onOpenCreateClone={() => {
            setCreateMode("clone");
            setCreateModalOpen(true);
          }}
          onDeleteProfile={handleDeleteProfile}
          onOpenSaveImport={() => setSaveImportOpen(true)}
          syncStatus={syncStatus}
          syncing={syncing}
          onSyncSteam={handleSyncSteam}
          catalog={catalog}
          denominator={activeTab === "calculator" && rankingSelection
            ? rankingSelection.editedDenominator ?? rankingSelection.settings.denominator : denominator}
          onChangeDenominator={(next) => {
            if (activeTab === "calculator" && rankingSelection) {
              setRankingSelection({ ...rankingSelection, editedDenominator: next });
            } else setDenominator(next);
          }}
          previewLocked={activeTab === "calculator" && rankingSelection
            ? rankingSelection.editedPreviewLocked ?? rankingSelection.settings.preview_locked : previewLocked}
          onTogglePreviewLocked={() => {
            if (activeTab === "calculator" && rankingSelection) {
              const current = rankingSelection.editedPreviewLocked ?? rankingSelection.settings.preview_locked;
              setRankingSelection({ ...rankingSelection, editedPreviewLocked: !current });
            } else setPreviewLocked((v) => !v);
          }}
          trialDepth={trialDepth}
          onChangeTrialDepth={(depth) => {
            setSelectedDepth(depth);
            try { localStorage.setItem(depthPreferenceKey(activeProfile.id), String(depth)); }
            catch { /* Keep the selected depth for this session. */ }
          }}
          onCancelSim={() => {
            void handleCancelSim();
          }}
          onRefreshAllSims={handleRefreshAllSims}
          onCancelPrewarm={handleCancelPrewarm}
          onOpenAfkSchedule={() => setAfkModalOpen(true)}
          onChangeTimeWeather={handleChangeTimeWeather}
        />

        {statusNotice && (
          <div
            role={statusNotice.kind === "error" ? "alert" : "status"}
            className={`flex items-center justify-between border-b px-4 py-2 text-xs ${
              statusNotice.kind === "error"
                ? "border-[var(--mi2-crimson)]/35 bg-[var(--mi2-crimson-soft)] text-[#f7a8a8]"
                : "border-[var(--mi2-emerald)]/30 bg-[var(--mi2-emerald-soft)] text-[#9be8c4]"
            }`}
          >
            <span>{statusNotice.text}</span>
            <button
              type="button"
              aria-label="Dismiss notification"
              onClick={() => setStatusNotice(null)}
              className="rounded p-0.5 opacity-80 hover:opacity-100"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
        )}

        <PlannerNavigation.Provider value={(goal) => {
          setRouteGoal({profile:activeProfile.id,goal});
          handleSelectTab("planner");
        }}>
        <main
          id="main-content"
          tabIndex={-1}
          className={`w-full flex-1 p-4 ${uiDisplayPrefs.fullWidth ? "" : "mx-auto max-w-[1640px]"}`}
        >
        {companion && activeTab !== "calculator" && <div className="game-scene" style={{
          backgroundImage:sceneUrl(catalog,activeTab==="seeds" ? "Farming" : activeTab==="quests" ? "Fishing" : "Smithing")
        }} />}
        {activeTab === "planner" && (
          <div role="tabpanel" id="workspace-panel-planner" aria-labelledby="workspace-tab-planner">
            {catalog && initialProfileReady && startupSaveCheckDone && cacheHydrated ?
              <PlannerView onLeaveRunning={resumeRecentPlanner} key={`${activeProfile.id}:${profileResetGen}`} profile={activeProfile} catalog={catalog}
                initialGoal={routeGoal?.profile===activeProfile.id ? routeGoal.goal : null}
                activeSkill={activeSkillId} onSchedule={()=>setAfkModalOpen(true)} cancelGeneration={simCancelGeneration} />
              : <p className="mi2-card p-4">{catalog ? "Loading profile…" : "Sync the installed game to plan a route."}</p>}
          </div>
        )}
        {activeTab === "profile" && (
          <div role="tabpanel" id="workspace-panel-profile" aria-labelledby="workspace-tab-profile">
            <ProfileView
              key={`${activeProfile.id}:${profileResetGen}`}
              catalog={catalog}
              profile={activeProfile}
              isDirty={isProfileDirty}
              saving={savingProfile}
              previewLocked={previewLocked}
              syncStatus={syncStatus}
              onChangeProfile={handleChangeProfile}
              onSaveProfile={handleSaveProfile}
              onOpenSaveImport={() => setSaveImportOpen(true)}
              onSyncSteam={() => handleSyncSteam()}
            />
          </div>
        )}

        {activeTab === "calculator" && companion && !catalog && (
          <section className="setup-game">
            <h1>{syncing || !initialProfileReady ? "Loading game data…" : "Connect Melvor Idle 2"}</h1>
            <p>Read recipes and artwork from your Steam installation. The calculator keeps your game files and saves untouched.</p>
            <div><button className="forge-primary" disabled={syncing} onClick={() => void handleSyncSteam().catch(() => {})}>Detect game</button>
            <button className="forge-btn" disabled={syncing} onClick={() => setSteamModalOpen(true)}>Choose folder</button>
            <button className="forge-link" onClick={() => handleSelectTab("profile")}>Manage profiles</button></div>
          </section>
        )}
        {activeTab === "calculator" && (catalog ? restoredProfile === activeProfile.id : !companion) && (
          <div
            role="tabpanel"
            id="workspace-panel-calculator"
            aria-labelledby="workspace-tab-calculator"
          >
            <CalculatorView
              key={JSON.stringify([activeProfile.id, calculatorRevision, profileResetGen])}
              rankingSelection={rankingSelection}
              searchRequest={searchRequest}
              onSearchHandled={() => setSearchRequest(0)}
              rememberPlan={initialProfileReady}
              catalog={catalog}
              profile={activeProfile}
              syncStatus={syncStatus}
              denominator={denominator}
              previewLocked={previewLocked}
              trialDepth={trialDepth}
              automaticDepth={selectedDepth === null}
              selectedTarget={selectedCalculatorTarget}
              activeSkillId={activeSkillId}
              onSelectSkillId={setActiveSkillId}
              widgetLayout={widgetLayout}
              editWidgetsMode={editWidgetsMode}
              onChangeWidgetLayout={handleChangeWidgetLayout}
              onDoneEditWidgets={() => setEditWidgetsMode(false)}
              cancelGeneration={simCancelGeneration}
              initialMode={calculatorMode}
              onModeChange={rankingSelection
                ? editedMode => setRankingSelection(prev => prev && { ...prev, editedMode })
                : setCalculatorMode}
              initialObjective={calculatorObjective}
              onObjectiveChange={rankingSelection ? undefined : setCalculatorObjective}
              onSelectTarget={selectCalculatorTarget}
              onChangeProfile={handleChangeProfile}
              onSaveProfile={handleSaveProfile}
              onToggleGlobalKeepItem={handleToggleGlobalKeepItem}
              onOpenAfkSchedule={() => setAfkModalOpen(true)}
              onOpenCombatLab={handleNavigateCombatLab}
              onOpenSeedFinder={() => setActiveTab("seeds")}
              onOpenRankingsForSkill={(skillId, objective) => {
                setRankingsPreset((prev) => ({
                  skillId,
                  objective,
                  nonce: (prev?.nonce ?? 0) + 1,
                }));
                setActiveTab("rankings");
              }}
              onSimProgressChange={(prog) => {
                if (prog) {
                  if (prog.jobId < latestChainJobIdRef.current) return;
                  latestChainJobIdRef.current = Math.max(
                    latestChainJobIdRef.current,
                    prog.jobId,
                  );
                  setGlobalSimProgress(prog);
                } else {
                  setGlobalSimProgress((prev) => (prev?.channel === "chain" ? null : prev));
                }
              }}
              onSimCancelled={() => {
                const activeProg = getGlobalSimProgress();
                latestChainJobIdRef.current =
                  Math.max(
                    latestChainJobIdRef.current,
                    activeProg?.channel === "chain" ? activeProg.jobId : 0,
                  ) + 1;
                setGlobalSimProgress((prev) => (prev?.channel === "chain" ? null : prev));
              }}
            />
          </div>
        )}

        {activeTab === "rankings" && (
          <div
            role="tabpanel"
            id="workspace-panel-rankings"
            aria-labelledby="workspace-tab-rankings"
          >
            <RankingsView
              key={profileResetGen}
              catalog={catalog}
              profile={activeProfile}
              previewLocked={previewLocked}
              cancelGeneration={simCancelGeneration}
              initialSkillFilter={rankingsPreset?.skillId}
              initialObjective={rankingsPreset?.objective}
              navigationNonce={rankingsPreset?.nonce ?? 0}
              onSelectTarget={handleNavigateCalculator}
              onToggleGlobalKeepItem={handleToggleGlobalKeepItem}
              onOpenAfkSchedule={() => setAfkModalOpen(true)}
              onSimProgressChange={(prog) => {
                if (prog) {
                  if (prog.jobId < latestRankingsJobIdRef.current) return;
                  latestRankingsJobIdRef.current = Math.max(
                    latestRankingsJobIdRef.current,
                    prog.jobId,
                  );
                  setGlobalSimProgress(prog);
                } else {
                  setGlobalSimProgress((prev) => (prev?.channel === "rankings" ? null : prev));
                }
              }}
              onSimCancelled={() => {
                const activeProg = getGlobalSimProgress();
                latestRankingsJobIdRef.current =
                  Math.max(
                    latestRankingsJobIdRef.current,
                    activeProg?.channel === "rankings" ? activeProg.jobId : 0,
                  ) + 1;
                setGlobalSimProgress((prev) => (prev?.channel === "rankings" ? null : prev));
              }}
            />
          </div>
        )}

        {activeTab === "quests" && (
          <div
            role="tabpanel"
            id="workspace-panel-quests"
            aria-labelledby="workspace-tab-quests"
          >
            <QuestsView
              key={`${activeProfile.id}:${profileResetGen}`}
              catalog={catalog}
              profile={activeProfile}
              onOpenTargetInCalculator={(target, quantity) => {
                handleNavigateCalculator(target);
                if (quantity && quantity > 0) setCalculatorMode({TargetQuantity: quantity});
              }}
              onOpenCombatTarget={(ct) => {
                setSelectedCombatTarget(ct);
                setActiveTab("combat");
              }}
            />
          </div>
        )}

        {activeTab === "seeds" && (
          <div
            role="tabpanel"
            id="workspace-panel-seeds"
            aria-labelledby="workspace-tab-seeds"
          >
            <SeedFinderView
              key={`${activeProfile.id}:${profileResetGen}`}
              catalog={catalog}
              profile={activeProfile}
              onOpenTargetInCalculator={(target) => handleNavigateCalculator(target)}
              onOpenCombatTarget={(ct) => {
                setSelectedCombatTarget(ct);
                setActiveTab("combat");
              }}
            />
          </div>
        )}

        {activeTab === "combat" && (
          <div
            role="tabpanel"
            id="workspace-panel-combat"
            aria-labelledby="workspace-tab-combat"
          >
            <CombatLabView
              key={`${activeProfile.id}:${profileResetGen}`}
              catalog={catalog}
              profile={activeProfile}
              syncStatus={syncStatus}
              previewLocked={previewLocked}
              trialDepth={trialDepth}
              selectedTarget={selectedCombatTarget}
              cancelGeneration={simCancelGeneration}
              onSelectTarget={setSelectedCombatTarget}
              onChangeProfile={handleChangeProfile}
              onSaveProfile={handleSaveProfile}
              onOpenCalculator={(target, prepQuantity) => {
                handleNavigateCalculator(target);
                if (prepQuantity && prepQuantity > 0) {
                  setCalculatorMode({ TargetQuantity: prepQuantity });
                  setCalculatorObjective("FastestTime");
                  setDenominator("WallClockMax");
                  setPreviewLocked(false);
                }
              }}
            />
          </div>
        )}
        </main>
        </PlannerNavigation.Provider>
      </div>
      </div>
      <footer className="game-status">
        {companion && <div className="status-left">
          <button disabled={updating} onClick={() => handleSelectTab("profile")}>
            <i data-ready={Boolean(catalog)}/>{isProfileDirty ? "Unsaved changes" : activeProfile.is_demo ? "Demo profile" : activeProfile.name}
          </button>
          <button disabled={syncing || updating} onClick={() => void handleSyncSteam().catch(() => {})} aria-label="Sync from Steam">
            <RefreshCw size={13} className={syncing ? "animate-spin" : ""}/>{syncing ? "Syncing…" : "Sync from Steam"}
          </button>
          <button disabled={syncing || updating} aria-label="Choose Steam folder" title="Choose Steam folder" onClick={() => setSteamModalOpen(true)}><FolderSearch size={15}/></button>
          <FooterPrewarmPill disabled={updating} onCancel={handleCancelPrewarm} />
        </div>}
        {whatsNewModal.fromVersion && !whatsNewModal.open && (
          <button className="gold" disabled={updating} onClick={()=>setWhatsNewModal(prev=>({...prev,open:true}))}>
            What’s new in v{whatsNewModal.toVersion}
          </button>
        )}
        <UpdateCenter state={updateState} catalog={catalog} open={updateOpen} dirty={isProfileDirty}
          busy={savingProfile || syncing || updating || !initialProfileReady} onOpen={() => setUpdateOpen(true)}
          onClose={() => setUpdateOpen(false)} onCheck={() => void handleCheckForUpdates()} onInstall={() => void handleInstallUpdate()} />
      </footer>

      <AfkScheduleModal
        open={afkModalOpen}
        schedule={activeProfile.afk_schedule}
        offlineCapHours={activeProfile.offline_cap_hours}
        onClose={() => setAfkModalOpen(false)}
        onApply={handleApplyAfkSchedule}
      />

      <SaveImportModal
        open={saveImportOpen}
        catalogReady={catalog !== null}
        onClose={() => setSaveImportOpen(false)}
        onImported={handleImportedSave}
      />

      {/* Create / Clone Profile Modal */}
      <dialog
        ref={createDialogRef}
        aria-labelledby={createTitleId}
        onClose={() => {
          if (createDialogRef.current) createDialogRef.current.returnValue = "";
          createSeqRef.current += 1;
          setCreateBusy(false);
          setCreateError(null);
          setCreateModalOpen(false);
        }}
        className="w-full max-w-md text-[var(--mi2-text)]"
        {...closedByAny}
      >
        <div className="flex items-center justify-between border-b border-[var(--mi2-border)] px-5 py-3.5">
          <div className="flex items-center gap-2">
            <CopyPlus className="h-4 w-4 text-[var(--mi2-gold)]" aria-hidden="true" />
            <h1 id={createTitleId} className="text-sm font-semibold text-[var(--mi2-text)]">
              Create or Clone Profile
            </h1>
          </div>
          <button
            type="button"
            onClick={() => setCreateModalOpen(false)}
            aria-label="Close create profile dialog"
            className="rounded p-1 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        <form onSubmit={handleCreateOrCloneSubmit} className="space-y-4 p-5" noValidate>
          <fieldset className="flex gap-3">
            <legend className="visually-hidden">Profile creation mode</legend>
            <label className="inline-flex items-center gap-1.5 text-xs text-slate-200">
              <input
                type="radio"
                name="profile_create_mode"
                value="clone"
                disabled={createBusy}
                checked={createMode === "clone"}
                onChange={() => {
                  setCreateMode("clone");
                  setCreateError(null);
                  if (!createCustomInputRef.current) {
                    const defaultName = `${activeProfile.name} Copy`;
                    setNewProfileName(defaultName);
                    setNewProfileId(slugifyProfileId(defaultName));
                  }
                }}
              />
              <span>Clone &ldquo;{activeProfile.name}&rdquo;</span>
            </label>
            <label className="inline-flex items-center gap-1.5 text-xs text-slate-200">
              <input
                type="radio"
                name="profile_create_mode"
                value="new"
                disabled={createBusy}
                checked={createMode === "new"}
                onChange={() => {
                  setCreateMode("new");
                  setCreateError(null);
                  if (!createCustomInputRef.current) {
                    setNewProfileName("New Profile");
                    setNewProfileId(slugifyProfileId("New Profile"));
                  }
                }}
              />
              <span>Fresh Level-1 Profile</span>
            </label>
          </fieldset>

          <div className="space-y-1">
            <label htmlFor="new-profile-name" className="block text-xs text-slate-300">
              Display Name
            </label>
            <input
              id="new-profile-name"
              type="text"
              value={newProfileName}
              onChange={(e) => {
                createCustomInputRef.current = true;
                setNewProfileName(e.target.value);
                setNewProfileId(slugifyProfileId(e.target.value));
                setCreateError(null);
              }}
              className="w-full rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-xs text-slate-100"
              required
            />
          </div>

          <div className="space-y-1">
            <label htmlFor="new-profile-id" className="block text-xs text-slate-300">
              Profile File ID
            </label>
            <input
              id="new-profile-id"
              type="text"
              value={newProfileId}
              onChange={(e) => {
                createCustomInputRef.current = true;
                setNewProfileId(e.target.value);
                setCreateError(null);
              }}
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              className="w-full rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 font-mono text-xs text-slate-200"
              required
            />
          </div>

          {createError && (
            <div
              role="alert"
              className="rounded border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300"
            >
              {createError}
            </div>
          )}

          <div className="flex justify-end gap-2 pt-2">
            <button
              type="button"
              onClick={() => setCreateModalOpen(false)}
              className="rounded-md border border-slate-700 bg-slate-800 px-3.5 py-1.5 text-xs font-medium text-slate-200 hover:bg-slate-700"
            >
              Cancel
            </button>
              <button
                type="submit"
                disabled={createBusy}
                className="mi2-btn-gold rounded-lg px-3.5 py-1.5 text-xs font-semibold disabled:opacity-50"
              >
              {createBusy
                ? "Saving…"
                : createMode === "clone"
                  ? "Clone Profile"
                  : "Create Profile"}
            </button>
          </div>
        </form>
      </dialog>

      <WhatsNewModal
        open={whatsNewModal.open}
        fromVersion={whatsNewModal.fromVersion}
        toVersion={whatsNewModal.toVersion}
        entries={whatsNewModal.entries}
        onClose={() => setWhatsNewModal((prev) => ({ ...prev, open: false, fromVersion: null }))}
      />
    </div>
  );
}

export default App;

function FooterPrewarmPill({
  disabled,
  onCancel,
}: {
  disabled: boolean;
  onCancel: () => void;
}) {
  const prewarmStatus = useGlobalPrewarmStatus();
  if (!prewarmStatus?.running) return null;
  return (
    <button
      data-testid="prewarm-status-pill"
      disabled={disabled}
      onClick={onCancel}
      title={prewarmStatus.currentLabel + " · Stop background calculations"}
    >
      {prewarmStatus.currentLabel} · {prewarmStatus.overallPercent}%
      {prewarmStatus.stepTotal > 0
        ? ` (${prewarmStatus.stepDone}/${prewarmStatus.stepTotal})`
        : ` · ${prewarmStatus.currentItemName}`} <X size={13} />
    </button>
  );
}
