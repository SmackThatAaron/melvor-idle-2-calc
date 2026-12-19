import { CopyPlus, X } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";

import { AfkScheduleModal } from "./components/AfkScheduleModal";
import { AppSidebar } from "./components/AppSidebar";
import { GlobalHeader } from "./components/GlobalHeader";
import { WhatsNewModal } from "./components/WhatsNewModal";
import { CalculatorView } from "./features/calculator/CalculatorView";
import { CombatLabView } from "./features/combat/CombatLabView";
import { ProfileView } from "./features/profile/ProfileView";
import { SaveImportModal } from "./features/profile/SaveImportModal";
import { QuestsView } from "./features/quests/QuestsView";
import { RankingsView } from "./features/rankings/RankingsView";
import {
  compareSemver,
  fetchRemoteChangelog,
  getLastSeenAppVersion,
  getReleaseNotesSince,
  markAppVersionSeen,
  mergeReleaseNotes,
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
import { prewarmProfileCache, type PrewarmStatus } from "./lib/prewarmCache";
import {
  buildProfileCatalogFingerprint,
  clearSimCache,
  invalidateSimCacheForProfile,
} from "./lib/simCache";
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
  type SimProgressState,
  type SyncStatusDto,
  type TimeWeatherConfig,
  type TrialDepth,
  type WorkspaceTab,
} from "./lib/types";

const TAB_TITLES: Record<WorkspaceTab, string> = {
  calculator: "Skill & Supply-Chain Calculator | Melvor Idle 2 Calculator",
  rankings: "Money Making Guide & Rankings | Melvor Idle 2 Calculator",
  quests: "Questing & Fast Progression Guide | Melvor Idle 2 Calculator",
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

export function App() {
  const [activeTab, setActiveTab] = useState<WorkspaceTab>("profile");
  const [syncStatus, setSyncStatus] = useState<SyncStatusDto | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [catalog, setCatalog] = useState<CatalogIndexDto | null>(null);

  const [profiles, setProfiles] = useState<ProfileSummary[]>([]);
  const [activeProfile, setActiveProfile] = useState<PlayerProfile>(() =>
    createDefaultProfile("default", "Main Profile"),
  );
  const [isProfileDirty, setIsProfileDirty] = useState(false);
  const [savingProfile, setSavingProfile] = useState(false);

  const [denominator, setDenominator] = useState<RateDenominator>("ActiveTime");
  const [previewLocked, setPreviewLocked] = useState(false);
  const [trialDepth, setTrialDepth] = useState<TrialDepth>(10000);
  const [simProgress, setSimProgress] = useState<SimProgressState | null>(null);
  const [simCancelGeneration, setSimCancelGeneration] = useState(0);
  const [prewarmStatus, setPrewarmStatus] = useState<PrewarmStatus | null>(null);
  const [whatsNewModal, setWhatsNewModal] = useState<{
    open: boolean;
    fromVersion: string | null;
    toVersion: string;
    entries: ReleaseNoteEntry[];
  }>({ open: false, fromVersion: null, toVersion: "0.1.9", entries: [] });
  const [prewarmTriggerTick, setPrewarmTriggerTick] = useState(0);
  const [initialProfileReady, setInitialProfileReady] = useState(false);

  // Shared cross-tab navigation state reserved for Task 11 (Calculator) & Task 12 (Rankings/Combat Lab).
  const [selectedCalculatorTarget, setSelectedCalculatorTarget] = useState<ChainTarget | null>(
    null,
  );
  const [calculatorMode, setCalculatorMode] = useState<CalcMode>("SteadyState");
  const [calculatorObjective, setCalculatorObjective] =
    useState<ObjectiveMetric>("TrueNetGpPerHr");
  const [rankingsPreset, setRankingsPreset] = useState<{
    skillId: string;
    objective: ObjectiveMetric;
    nonce: number;
  } | null>(null);
  const [selectedCombatTarget, setSelectedCombatTarget] = useState<CombatTarget | null>(null);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [uiDisplayPrefs, setUiDisplayPrefs] = useState<UiDisplayPreferences>(() =>
    loadUiDisplayPreferences(),
  );
  const [updateState, setUpdateState] = useState<AppUpdateState>({
    status: "idle",
    currentVersion: "0.1.0",
  });
  const [activeSkillId, setActiveSkillId] = useState<string | null>(null);
  const [widgetLayout, setWidgetLayout] = useState<PersistedWidgetLayout>(() =>
    loadWidgetLayout(),
  );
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
  const latestChainJobIdRef = useRef(0);
  const latestRankingsJobIdRef = useRef(0);
  const prewarmSeqRef = useRef(0);
  const prewarmRunningRef = useRef(false);
  const prewarmForceNextRef = useRef(false);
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
      const idx = await getCatalogIndex();
      if (!isMountedRef.current || seq !== catalogReqSeqRef.current) return null;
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
    ): Promise<SaveImportDto | null> => {
      try {
        const saves = await discoverLocalSaves();
        if (!isMountedRef.current || !Array.isArray(saves) || saves.length === 0) {
          return null;
        }
        const preferred =
          (baseProfile.source_save_path
            ? saves.find((s) => s.path === baseProfile.source_save_path)
            : undefined) ??
          saves.find((s) => s.header?.uuid && `save_${s.header.uuid}` === baseProfile.id) ??
          saves[0];
        if (!preferred) return null;

        const imported = await importLocalSave(preferred.path, true);
        if (!isMountedRef.current || !imported?.profile) return null;

        const mergedProfile = targetCatalog
          ? mergeMissingCatalogSkills(imported.profile, targetCatalog)
          : imported.profile;
        profileLoadSeqRef.current += 1;
        profileRevisionRef.current += 1;
        activeProfileRef.current = mergedProfile;
        setActiveProfile(mergedProfile);
        setDirtyState(false);
        await refreshProfileList();
        return { ...imported, profile: mergedProfile };
      } catch {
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
        setSyncStatus(status);
        if (!manualSyncInFlightRef.current) {
          setSyncing(false);
        }
        if (status.synced) {
          void fetchCatalog();
        }
      });
      if (!active) {
        unSync();
        return;
      }
      unlisteners.push(unSync);
    };

    void bind();

    // Load initial sync status, catalog, and profiles — and auto-reimport the latest `.sav`.
    const bootstrap = async () => {
      let syncedCatalog: CatalogIndexDto | null = null;
      try {
        const status = await getSyncStatus();
        if (!active || !isMountedRef.current) return;
        setSyncStatus((prev) => (prev?.synced && !status.synced ? prev : status));
        if (status.synced) {
          syncedCatalog = await fetchCatalog();
          if (!active || !isMountedRef.current) return;
        }
      } catch {
        // Non-Tauri browser preview without backend.
      }

      if (!active || !isMountedRef.current) return;
      const loadSeq = ++profileLoadSeqRef.current;
      let loadedProfile: PlayerProfile = activeProfileRef.current;
      try {
        const list = await listProfiles();
        if (!active || !isMountedRef.current || loadSeq !== profileLoadSeqRef.current) return;
        setProfiles(list);
        if (list.length > 0 && !isProfileDirtyRef.current) {
          const loaded = await loadProfile(list[0].id);
          if (
            !active ||
            !isMountedRef.current ||
            loadSeq !== profileLoadSeqRef.current ||
            isProfileDirtyRef.current
          ) {
            return;
          }
          loadedProfile = loaded;
          profileRevisionRef.current += 1;
          setActiveProfile(loaded);
          setDirtyState(false);
        }
      } catch {
        // Keep starter profile.
      }

      // If catalog is already synced, auto-reimport the latest local `.sav` BEFORE prewarm starts
      // so all precomputed Rankings, Upgrades ROI, and Mastery Rush plans use the newest save data!
      if (
        active &&
        isMountedRef.current &&
        syncedCatalog &&
        !isProfileDirtyRef.current &&
        !startupAutoReimportedRef.current
      ) {
        startupAutoReimportInFlightRef.current = true;
        try {
          const refreshed = await reimportLatestLocalSave(loadedProfile, syncedCatalog);
          if (active && isMountedRef.current) {
            startupAutoReimportedRef.current = true;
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
      }

      if (active && isMountedRef.current) {
        setInitialProfileReady(true);
      }
    };

    void bootstrap();

    return () => {
      active = false;
      isMountedRef.current = false;
      catalogReqSeqRef.current += 1;
      profileLoadSeqRef.current += 1;
      createSeqRef.current += 1;
      prewarmSeqRef.current += 1;
      if (prewarmRunningRef.current) {
        prewarmRunningRef.current = false;
        void cancelSim("prewarm").catch(() => {});
      }
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [fetchCatalog, reimportLatestLocalSave, setDirtyState]);

  // If startup Steam sync finished AFTER initial bootstrap, run the one-time auto-reimport now.
  useEffect(() => {
    if (
      !catalog ||
      !initialProfileReady ||
      startupAutoReimportedRef.current ||
      startupAutoReimportInFlightRef.current ||
      isProfileDirtyRef.current
    ) {
      return;
    }
    let active = true;
    startupAutoReimportInFlightRef.current = true;
    void reimportLatestLocalSave(activeProfileRef.current, catalog)
      .then((refreshed) => {
        if (!active || !isMountedRef.current) return;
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
      });
    return () => {
      active = false;
    };
  }, [catalog, initialProfileReady, reimportLatestLocalSave]);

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
      try {
        const status = await syncSteamData(customPath ?? null);
        if (!isMountedRef.current) return;
        setSyncStatus(status);
        if (status.synced) {
          clearSimCache();
          const freshCatalog = await fetchCatalog();
          if (!isMountedRef.current) return;
          const refreshedSave = await reimportLatestLocalSave(
            activeProfileRef.current,
            freshCatalog,
          );
          if (!isMountedRef.current) return;
          startupAutoReimportedRef.current = true;
          prewarmForceNextRef.current = true;
          setPrewarmTriggerTick((t) => t + 1);
          setSimProgress(null);
          setSimCancelGeneration((g) => g + 1);
          setStatusNotice({
            kind: "info",
            text: refreshedSave
              ? `Synced Steam data & refreshed "${refreshedSave.profile.name}" from latest .sav.`
              : status.message,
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
        }
      }
    },
    [fetchCatalog, reimportLatestLocalSave],
  );

  const handleChangeProfile = useCallback(
    (next: PlayerProfile) => {
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
      setActiveProfile(next);
      setDirtyState(true);
    },
    [setDirtyState],
  );

  const handleSaveProfile = useCallback(
    async (overrideProfile?: PlayerProfile) => {
      const target = overrideProfile ?? activeProfileRef.current;
      const saveRev = profileRevisionRef.current;
      setSavingProfile(true);
      setStatusNotice(null);
      try {
        await saveProfile(target);
        if (!isMountedRef.current) return;
        if (profileRevisionRef.current === saveRev) {
          setDirtyState(false);
        }
        setSavingProfile(false);
        await refreshProfileList();
        if (!isMountedRef.current) return;
        setStatusNotice({ kind: "info", text: `Saved profile "${target.name}".` });
      } catch (err) {
        if (!isMountedRef.current) return;
        setSavingProfile(false);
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
        profileRevisionRef.current += 1;
        setActiveProfile(loaded);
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
      await deleteProfile(profileId);
      invalidateSimCacheForProfile(profileId);
      if (!isMountedRef.current) return;
      const loadSeq = ++profileLoadSeqRef.current;

      let remaining: ProfileSummary[] | null = null;
      let listError: string | null = null;
      try {
        remaining = await listProfiles();
      } catch (err) {
        listError = err instanceof Error ? err.message : String(err);
      }
      if (!isMountedRef.current || loadSeq !== profileLoadSeqRef.current) return;

      if (remaining !== null) {
        setProfiles(remaining);
      } else {
        setProfiles((prev) => prev.filter((p) => p.id !== profileId));
      }

      const candidates =
        remaining ?? profilesRef.current.filter((p) => p.id !== profileId);

      let nextProfile: PlayerProfile | null = null;
      let loadError: string | null = null;
      for (const candidate of candidates) {
        try {
          const loaded = await loadProfile(candidate.id);
          if (!isMountedRef.current || loadSeq !== profileLoadSeqRef.current) return;
          nextProfile = loaded;
          break;
        } catch (err) {
          if (!isMountedRef.current || loadSeq !== profileLoadSeqRef.current) return;
          loadError = err instanceof Error ? err.message : String(err);
        }
      }

      profileRevisionRef.current += 1;
      if (nextProfile) {
        setActiveProfile(nextProfile);
        setDirtyState(false);
        if (listError) {
          setStatusNotice({
            kind: "error",
            text: `Deleted profile "${profileId}", but failed to refresh profile list: ${listError}`,
          });
        } else if (loadError) {
          setStatusNotice({
            kind: "info",
            text: `Deleted profile "${profileId}" and switched to "${nextProfile.name}" (skipped an unreadable profile).`,
          });
        } else {
          setStatusNotice({ kind: "info", text: `Deleted profile "${profileId}".` });
        }
      } else {
        setActiveProfile(createDefaultProfile("default", "Main Profile", catalog));
        setDirtyState(false);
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
    [catalog, setDirtyState],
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
      const isSourceSaved = profiles.some((p) => p.id === current.id);
      if (createMode === "clone" && isSourceSaved && !isProfileDirtyRef.current) {
        created = await cloneProfile(current.id, trimmedId, trimmedName);
      } else if (createMode === "clone") {
        created = {
          ...current,
          id: trimmedId,
          name: trimmedName,
          updated_at_epoch_ms: Date.now(),
        };
        await saveProfile(created);
      } else {
        created = createDefaultProfile(trimmedId, trimmedName, catalog);
        await saveProfile(created);
      }
      if (!isMountedRef.current || seq !== createSeqRef.current) return;
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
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
        profileLoadSeqRef.current += 1;
        if (profileRevisionRef.current === saveRev) {
          profileRevisionRef.current += 1;
          setActiveProfile(next);
          setDirtyState(false);
        } else {
          profileRevisionRef.current += 1;
          setActiveProfile((prev) => ({
            ...prev,
            afk_schedule: schedule,
            offline_cap_hours: offlineCapHours,
          }));
          setDirtyState(true);
        }
        await refreshProfileList();
      } else {
        profileLoadSeqRef.current += 1;
        profileRevisionRef.current += 1;
        setActiveProfile((prev) => ({
          ...prev,
          afk_schedule: schedule,
          offline_cap_hours: offlineCapHours,
        }));
        setDirtyState(true);
      }
    },
    [profiles, refreshProfileList, setDirtyState],
  );

  const handleChangeTimeWeather = useCallback(
    (timeWeather: TimeWeatherConfig) => {
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
      setActiveProfile((prev) => ({
        ...prev,
        time_weather: timeWeather,
      }));
      setDirtyState(true);
    },
    [setDirtyState],
  );

  const runBackgroundPrewarm = useCallback(
    (targetProfile: PlayerProfile, targetCatalog: CatalogIndexDto, forceRefresh = false) => {
      const seq = ++prewarmSeqRef.current;
      if (prewarmRunningRef.current) {
        void cancelSim("prewarm").catch(() => {});
      }
      prewarmRunningRef.current = true;
      void prewarmProfileCache({
        profile: targetProfile,
        catalog: targetCatalog,
        previewLocked,
        forceRefresh,
        isCancelled: () => !isMountedRef.current || seq !== prewarmSeqRef.current,
        onStatus: (status) => {
          if (!isMountedRef.current || seq !== prewarmSeqRef.current) return;
          prewarmRunningRef.current = Boolean(status?.running);
          setPrewarmStatus(status);
        },
      }).then((res) => {
        if (!isMountedRef.current || seq !== prewarmSeqRef.current) return;
        prewarmRunningRef.current = false;
        setPrewarmStatus(null);
        if (forceRefresh && res.populated > 0) {
          setStatusNotice({
            kind: "info",
            text: `All simulations refreshed and cached for "${targetProfile.name}".`,
          });
        }
      });
    },
    [previewLocked],
  );

  // Auto-populate all cached sims on startup, profile switch, save import, or stat/catalog update.
  const prewarmKey =
    initialProfileReady && catalog
      ? `${buildProfileCatalogFingerprint(activeProfile, catalog)}:${previewLocked ? 1 : 0}:${prewarmTriggerTick}`
      : null;

  useEffect(() => {
    if (!prewarmKey || !catalog) return;
    const force = prewarmForceNextRef.current;
    prewarmForceNextRef.current = false;
    runBackgroundPrewarm(activeProfileRef.current, catalog, force);
  }, [prewarmKey, catalog, runBackgroundPrewarm]);

  const handleRefreshAllSims = useCallback(() => {
    if (!catalog) return;
    const prof = activeProfileRef.current;
    invalidateSimCacheForProfile(prof.id);
    runBackgroundPrewarm(prof, catalog, true);
  }, [catalog, runBackgroundPrewarm]);

  const handleCancelPrewarm = useCallback(() => {
    prewarmSeqRef.current += 1;
    prewarmRunningRef.current = false;
    setPrewarmStatus(null);
    void cancelSim("prewarm").catch(() => {});
  }, []);

  const handleImportedSave = useCallback(
    (result: SaveImportDto, savedToProfiles: boolean) => {
      invalidateSimCacheForProfile(result.profile.id);
      prewarmForceNextRef.current = true;
      profileLoadSeqRef.current += 1;
      profileRevisionRef.current += 1;
      setActiveProfile(result.profile);
      setDirtyState(!savedToProfiles);
      if (savedToProfiles) {
        void refreshProfileList();
      }
      setStatusNotice({
        kind: "info",
        text:
          result.warnings.length > 0
            ? `Imported "${result.profile.name}" with ${result.warnings.length} warning(s).`
            : `Imported "${result.profile.name}" cleanly.`,
      });
    },
    [refreshProfileList, setDirtyState],
  );

  const handleCancelSim = useCallback(() => {
    latestChainJobIdRef.current =
      Math.max(
        latestChainJobIdRef.current,
        simProgress?.channel === "chain" ? simProgress.jobId : 0,
      ) + 1;
    latestRankingsJobIdRef.current =
      Math.max(
        latestRankingsJobIdRef.current,
        simProgress?.channel === "rankings" ? simProgress.jobId : 0,
      ) + 1;
    setSimProgress(null);
    setSimCancelGeneration((g) => g + 1);
    void cancelSim("all").catch(() => {});
  }, [simProgress]);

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
      void handleSaveProfile(next);
    },
    [handleChangeProfile, handleSaveProfile],
  );

  const handleNavigateCalculator = useCallback(
    (
      target: ChainTarget,
      opts?: {
        usesBankStock?: boolean;
        recommendedLoadout?: PlayerProfile["skill_loadouts"][string] | null;
        skillId?: string;
      },
    ) => {
      if (opts?.recommendedLoadout && opts?.skillId) {
        const prev = activeProfileRef.current;
        handleChangeProfile({
          ...prev,
          skill_loadouts: {
            ...prev.skill_loadouts,
            [opts.skillId]: opts.recommendedLoadout,
          },
        });
      }
      setSelectedCalculatorTarget(target);
      if (opts?.usesBankStock !== undefined) {
        const isCraftLike =
          "Item" in target ||
          ("SkillAction" in target &&
            ("Artisan" in target.SkillAction ||
              "Cooking" in target.SkillAction ||
              "Herblore" in target.SkillAction ||
              "Firemaking" in target.SkillAction));
        setCalculatorMode(opts.usesBankStock && isCraftLike ? "MaxFromStock" : "SteadyState");
      }
      setActiveTab("calculator");
    },
    [handleChangeProfile],
  );

  const handleNavigateCombatLab = useCallback((target: CombatTarget) => {
    setSelectedCombatTarget(target);
    setActiveTab("combat");
  }, []);

  const handleSelectSidebarSkill = useCallback((skillId: string) => {
    setActiveSkillId(skillId);
    setActiveTab("calculator");
  }, []);

  const handleChangeWidgetLayout = useCallback((next: PersistedWidgetLayout) => {
    setWidgetLayout(next);
    saveWidgetLayout(next);
  }, []);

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
      preset: "osrsSplit",
      widgets: WIDGET_PRESETS.osrsSplit.map((w) => ({ ...w })),
    };
    setWidgetLayout(resetWidgets);
    saveWidgetLayout(resetWidgets);
  }, []);

  const handleCheckForUpdates = useCallback(async () => {
    const currentVersion = await getInstalledAppVersion();
    if (!isMountedRef.current) return;
    setUpdateState({ status: "checking", currentVersion });
    const next = await checkForOtaUpdate();
    if (isMountedRef.current) {
      setUpdateState(next);
    }
  }, []);

  const handleInstallUpdate = useCallback(async () => {
    const result = await downloadAndInstallOtaUpdate((progress) => {
      if (isMountedRef.current) {
        setUpdateState(progress);
      }
    });
    if (isMountedRef.current) {
      setUpdateState(result);
      if (result.status === "error") {
        setStatusNotice({ kind: "error", text: `OTA update error: ${result.message}` });
      }
    }
  }, []);

  // Load installed app version, show cumulative patch notes if updated since last run,
  // & silently check .34 OTA update server on startup (Tauri desktop only)
  useEffect(() => {
    let active = true;
    void getInstalledAppVersion().then(async (v) => {
      if (!active) return;
      setUpdateState((prev) => ({ ...prev, currentVersion: v }));
      const lastSeen = getLastSeenAppVersion();
      if (!lastSeen) {
        markAppVersionSeen(v);
      } else if (compareSemver(v, lastSeen) > 0) {
        const remote = await fetchRemoteChangelog();
        if (!active) return;
        const entries = getReleaseNotesSince(lastSeen, v, remote);
        if (entries.length > 0) {
          setWhatsNewModal({
            open: true,
            fromVersion: lastSeen,
            toVersion: v,
            entries,
          });
        }
        markAppVersionSeen(v);
      }
    });
    if (
      typeof window === "undefined" ||
      !("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
    ) {
      return () => {
        active = false;
      };
    }
    const timer = window.setTimeout(() => {
      void checkForOtaUpdate().then((res) => {
        if (!active) return;
        // Stay quiet on startup if server is unreachable; surface only when an update is actually available
        if (res.status === "available") {
          setUpdateState(res);
        } else if (res.status === "up-to-date") {
          setUpdateState(res);
        }
      });
    }, 3000);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, []);

  // Apply persisted UI zoom to Tauri WebView (or CSS zoom fallback) on load & change
  useEffect(() => {
    void applyUiZoom(uiDisplayPrefs.zoom);
  }, [uiDisplayPrefs.zoom]);

  // Global Ctrl/Cmd + / - / 0 and Ctrl + Mouse Wheel zoom shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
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
    const onWheel = (e: WheelEvent) => {
      if (!(e.ctrlKey || e.metaKey)) return;
      // Don't hijack React Flow DAG canvas Ctrl+wheel zoom
      const target = e.target as HTMLElement | null;
      if (target?.closest(".react-flow")) return;
      e.preventDefault();
      const delta = e.deltaY < 0 ? 0.05 : -0.05;
      updateUiDisplayPrefs((prev) => ({
        ...prev,
        zoom: clampUiZoom(prev.zoom + delta),
      }));
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("wheel", onWheel);
    };
  }, [updateUiDisplayPrefs]);

  const closedByAny = { closedby: "any" } as Record<string, string>;

  return (
    <div className="flex min-h-screen bg-[var(--mi2-bg)] text-[var(--mi2-text)]">
      <a href="#main-content" className="visually-hidden">
        Skip to main content
      </a>

      <AppSidebar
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
      />

      <div className="flex min-w-0 flex-1 flex-col">
        <GlobalHeader
          layout="topbar"
          sidebarCollapsed={sidebarCollapsed}
          onExpandSidebar={() => setSidebarCollapsed(false)}
          activeSkillId={activeSkillId}
          editWidgetsMode={editWidgetsMode}
          onToggleEditWidgets={() => setEditWidgetsMode((v) => !v)}
          activeWidgetPreset={widgetLayout.preset}
          onSelectWidgetPreset={handleSelectWidgetPreset}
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
          onCheckForUpdates={() => void handleCheckForUpdates()}
          onInstallUpdate={() => void handleInstallUpdate()}
          onOpenWhatsNew={() => {
            const v = updateState.currentVersion || "0.1.9";
            setWhatsNewModal({
              open: true,
              fromVersion: null,
              toVersion: v,
              entries: mergeReleaseNotes(null),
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
          denominator={denominator}
          onChangeDenominator={setDenominator}
          previewLocked={previewLocked}
          onTogglePreviewLocked={() => setPreviewLocked((v) => !v)}
          trialDepth={trialDepth}
          onChangeTrialDepth={setTrialDepth}
          simProgress={simProgress}
          onCancelSim={handleCancelSim}
          prewarmStatus={prewarmStatus}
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

        <main
          id="main-content"
          tabIndex={-1}
          className={`w-full flex-1 p-4 ${uiDisplayPrefs.fullWidth ? "" : "mx-auto max-w-[1640px]"}`}
        >
        {activeTab === "profile" && (
          <div role="tabpanel" id="workspace-panel-profile" aria-labelledby="workspace-tab-profile">
            <ProfileView
              key={activeProfile.id}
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

        {activeTab === "calculator" && (
          <div
            role="tabpanel"
            id="workspace-panel-calculator"
            aria-labelledby="workspace-tab-calculator"
          >
            <CalculatorView
              catalog={catalog}
              profile={activeProfile}
              syncStatus={syncStatus}
              denominator={denominator}
              previewLocked={previewLocked}
              trialDepth={trialDepth}
              selectedTarget={selectedCalculatorTarget}
              activeSkillId={activeSkillId}
              onSelectSkillId={setActiveSkillId}
              widgetLayout={widgetLayout}
              editWidgetsMode={editWidgetsMode}
              onChangeWidgetLayout={handleChangeWidgetLayout}
              onDoneEditWidgets={() => setEditWidgetsMode(false)}
              cancelGeneration={simCancelGeneration}
              initialMode={calculatorMode}
              onModeChange={setCalculatorMode}
              initialObjective={calculatorObjective}
              onObjectiveChange={setCalculatorObjective}
              onSelectTarget={setSelectedCalculatorTarget}
              onChangeProfile={handleChangeProfile}
              onSaveProfile={handleSaveProfile}
              onToggleGlobalKeepItem={handleToggleGlobalKeepItem}
              onOpenAfkSchedule={() => setAfkModalOpen(true)}
              onOpenCombatLab={handleNavigateCombatLab}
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
                  setSimProgress(prog);
                } else {
                  setSimProgress((prev) => (prev?.channel === "chain" ? null : prev));
                }
              }}
              onSimCancelled={() => {
                latestChainJobIdRef.current =
                  Math.max(
                    latestChainJobIdRef.current,
                    simProgress?.channel === "chain" ? simProgress.jobId : 0,
                  ) + 1;
                setSimProgress((prev) => (prev?.channel === "chain" ? null : prev));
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
                  setSimProgress(prog);
                } else {
                  setSimProgress((prev) => (prev?.channel === "rankings" ? null : prev));
                }
              }}
              onSimCancelled={() => {
                latestRankingsJobIdRef.current =
                  Math.max(
                    latestRankingsJobIdRef.current,
                    simProgress?.channel === "rankings" ? simProgress.jobId : 0,
                  ) + 1;
                setSimProgress((prev) => (prev?.channel === "rankings" ? null : prev));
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
              onOpenCalculator={handleNavigateCalculator}
            />
          </div>
        )}
        </main>
      </div>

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
        onClose={() => setWhatsNewModal((prev) => ({ ...prev, open: false }))}
      />
    </div>
  );
}

export default App;
