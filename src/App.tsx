import { CopyPlus, X } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";

import { AfkScheduleModal } from "./components/AfkScheduleModal";
import { GlobalHeader } from "./components/GlobalHeader";
import { CalculatorView } from "./features/calculator/CalculatorView";
import { CombatLabView } from "./features/combat/CombatLabView";
import { ProfileView } from "./features/profile/ProfileView";
import { SaveImportModal } from "./features/profile/SaveImportModal";
import { RankingsView } from "./features/rankings/RankingsView";
import {
  slugifyProfileId,
  validateProfileIdClient,
} from "./lib/format";
import {
  cancelSim,
  cloneProfile,
  deleteProfile,
  getCatalogIndex,
  getSyncStatus,
  listProfiles,
  loadProfile,
  onSimComplete,
  onSimError,
  onSimProgress,
  onSyncStatus,
  saveProfile,
  syncSteamData,
} from "./lib/ipc";
import {
  buildDefaultSkills,
  createDefaultProfile,
  type AfkSchedule,
  type CatalogIndexDto,
  type ChainTarget,
  type CombatTarget,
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
  calculator: "Supply-Chain Calculator | Melvor Idle 2 Calculator",
  rankings: "Skill Rankings | Melvor Idle 2 Calculator",
  profile: "Profile & Loadouts | Melvor Idle 2 Calculator",
  combat: "Combat & Auto-Eat Lab | Melvor Idle 2 Calculator",
};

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
  const [trialDepth, setTrialDepth] = useState<TrialDepth>(2000);
  const [simProgress, setSimProgress] = useState<SimProgressState | null>(null);
  const [simCancelGeneration, setSimCancelGeneration] = useState(0);

  // Shared cross-tab navigation state reserved for Task 11 (Calculator) & Task 12 (Rankings/Combat Lab).
  const [selectedCalculatorTarget, setSelectedCalculatorTarget] = useState<ChainTarget | null>(
    null,
  );
  const [selectedCombatTarget, setSelectedCombatTarget] = useState<CombatTarget | null>(null);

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
  const catalogReqSeqRef = useRef(0);
  const profileLoadSeqRef = useRef(0);
  const createSeqRef = useRef(0);
  const latestChainJobIdRef = useRef(0);
  const latestRankingsJobIdRef = useRef(0);
  const createDialogRef = useRef<HTMLDialogElement | null>(null);
  const createPressedOutsideRef = useRef(false);
  const createTitleId = useId();

  useEffect(() => {
    document.title = TAB_TITLES[activeTab];
  }, [activeTab]);

  // Hydrate untouched starter profile's skills once the live catalog loads so first launch
  // displays realistic starting levels (Hitpoints 10, all others 1) instead of Total Lv 0.
  useEffect(() => {
    if (!catalog || isProfileDirty) return;
    setActiveProfile((prev) => {
      if (Object.keys(prev.skills).length > 0) return prev;
      return { ...prev, skills: buildDefaultSkills(catalog) };
    });
  }, [catalog, isProfileDirty]);

  useEffect(() => {
    isProfileDirtyRef.current = isProfileDirty;
  }, [isProfileDirty]);

  const fetchCatalog = useCallback(async () => {
    const seq = ++catalogReqSeqRef.current;
    try {
      const idx = await getCatalogIndex();
      if (!isMountedRef.current || seq !== catalogReqSeqRef.current) return;
      setCatalog(idx);
      if (!isProfileDirtyRef.current) {
        setActiveProfile((prev) =>
          Object.keys(prev.skills).length > 0
            ? prev
            : { ...prev, skills: buildDefaultSkills(idx) },
        );
      }
    } catch {
      // Catalog unavailable until synced.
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

  // StrictMode-safe startup bootstrap & Tauri event subscriptions.
  useEffect(() => {
    isMountedRef.current = true;
    let active = true;
    const unlisteners: Array<() => void> = [];

    const bind = async () => {
      const unSync = await onSyncStatus((status) => {
        if (!isMountedRef.current) return;
        setSyncStatus(status);
        setSyncing(false);
        if (status.synced) {
          void fetchCatalog();
        }
      });
      if (!active) {
        unSync();
        return;
      }
      unlisteners.push(unSync);

      const unProg = await onSimProgress((p) => {
        if (!isMountedRef.current || p.job_id < latestChainJobIdRef.current) return;
        latestChainJobIdRef.current = p.job_id;
        setSimProgress({
          channel: "chain",
          jobId: p.job_id,
          trialsCompleted: p.trials_completed,
          trialsTotal: p.trials_total,
          fraction: p.fraction,
          label: "Simulating",
        });
      });
      if (!active) {
        unProg();
        return;
      }
      unlisteners.push(unProg);

      const unDone = await onSimComplete((p) => {
        if (!isMountedRef.current || p.job_id < latestChainJobIdRef.current) return;
        latestChainJobIdRef.current = Math.max(latestChainJobIdRef.current, p.job_id);
        setSimProgress((prev) => (prev?.channel === "chain" ? null : prev));
      });
      if (!active) {
        unDone();
        return;
      }
      unlisteners.push(unDone);

      const unErr = await onSimError((e) => {
        if (!isMountedRef.current || e.job_id < latestChainJobIdRef.current) return;
        latestChainJobIdRef.current = Math.max(latestChainJobIdRef.current, e.job_id);
        setSimProgress((prev) => (prev?.channel === "chain" ? null : prev));
        setStatusNotice({ kind: "error", text: `Simulation error: ${e.message}` });
      });
      if (!active) {
        unErr();
        return;
      }
      unlisteners.push(unErr);
    };

    void bind();

    // Load initial sync status, catalog, and profiles.
    const bootstrap = async () => {
      try {
        const status = await getSyncStatus();
        if (!isMountedRef.current) return;
        setSyncStatus(status);
        if (status.synced) {
          await fetchCatalog();
        }
      } catch {
        // Non-Tauri browser preview without backend.
      }

      try {
        const list = await listProfiles();
        if (!isMountedRef.current) return;
        setProfiles(list);
        if (list.length > 0) {
          const loaded = await loadProfile(list[0].id);
          if (!isMountedRef.current) return;
          setActiveProfile(loaded);
          setIsProfileDirty(false);
        }
      } catch {
        // Keep starter profile.
      }
    };

    void bootstrap();

    return () => {
      active = false;
      isMountedRef.current = false;
      catalogReqSeqRef.current += 1;
      profileLoadSeqRef.current += 1;
      createSeqRef.current += 1;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [fetchCatalog]);

  // Synchronize Create/Clone native <dialog> & reset state cleanly on close.
  useEffect(() => {
    const dialog = createDialogRef.current;
    if (createModalOpen) {
      const defaultName =
        createMode === "clone" ? `${activeProfile.name} Copy` : "New Profile";
      setNewProfileName(defaultName);
      setNewProfileId(slugifyProfileId(defaultName));
      setCreateBusy(false);
      setCreateError(null);
      if (dialog && !dialog.open) {
        dialog.showModal();
      }
    } else {
      createSeqRef.current += 1;
      setCreateBusy(false);
      setCreateError(null);
      if (dialog && dialog.open) {
        dialog.close();
      }
    }
  }, [createModalOpen, createMode, activeProfile.name]);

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
      setSyncing(true);
      setStatusNotice(null);
      try {
        const status = await syncSteamData(customPath ?? null);
        if (!isMountedRef.current) return;
        setSyncStatus(status);
        setSyncing(false);
        if (status.synced) {
          await fetchCatalog();
          if (!isMountedRef.current) return;
          setStatusNotice({ kind: "info", text: status.message });
        }
      } catch (err) {
        if (!isMountedRef.current) return;
        setSyncing(false);
        const msg = err instanceof Error ? err.message : String(err);
        setStatusNotice({ kind: "error", text: `Steam sync failed: ${msg}` });
        throw err;
      }
    },
    [fetchCatalog],
  );

  const handleChangeProfile = useCallback((next: PlayerProfile) => {
    setActiveProfile(next);
    setIsProfileDirty(true);
  }, []);

  const handleSaveProfile = useCallback(
    async (overrideProfile?: PlayerProfile) => {
      const target = overrideProfile ?? activeProfile;
      setSavingProfile(true);
      setStatusNotice(null);
      try {
        await saveProfile(target);
        if (!isMountedRef.current) return;
        setIsProfileDirty(false);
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
    [activeProfile, refreshProfileList],
  );

  const handleSelectProfile = useCallback(async (profileId: string) => {
    const seq = ++profileLoadSeqRef.current;
    setStatusNotice(null);
    try {
      const loaded = await loadProfile(profileId);
      if (!isMountedRef.current || seq !== profileLoadSeqRef.current) return;
      setActiveProfile(loaded);
      setIsProfileDirty(false);
    } catch (err) {
      if (!isMountedRef.current || seq !== profileLoadSeqRef.current) return;
      const msg = err instanceof Error ? err.message : String(err);
      setStatusNotice({ kind: "error", text: `Failed to load profile: ${msg}` });
    }
  }, []);

  const handleDeleteProfile = useCallback(
    async (profileId: string) => {
      await deleteProfile(profileId);
      if (!isMountedRef.current) return;
      const remaining = await refreshProfileList();
      if (!isMountedRef.current) return;
      if (remaining.length > 0) {
        const next = await loadProfile(remaining[0].id);
        if (!isMountedRef.current) return;
        setActiveProfile(next);
      } else {
        setActiveProfile(createDefaultProfile("default", "Main Profile", catalog));
      }
      setIsProfileDirty(false);
      setStatusNotice({ kind: "info", text: `Deleted profile "${profileId}".` });
    },
    [catalog, refreshProfileList],
  );

  const handleCreateOrCloneSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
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
      const isSourceSaved = profiles.some((p) => p.id === activeProfile.id);
      if (createMode === "clone" && isSourceSaved && !isProfileDirty) {
        created = await cloneProfile(activeProfile.id, trimmedId, trimmedName);
      } else if (createMode === "clone") {
        created = {
          ...activeProfile,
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
      setActiveProfile(created);
      setIsProfileDirty(false);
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
      const next: PlayerProfile = {
        ...activeProfile,
        afk_schedule: schedule,
        offline_cap_hours: offlineCapHours,
      };
      setActiveProfile(next);
      const isSaved = profiles.some((p) => p.id === next.id);
      if (isSaved) {
        await saveProfile(next);
        if (!isMountedRef.current) return;
        setIsProfileDirty(false);
        await refreshProfileList();
      } else {
        setIsProfileDirty(true);
      }
    },
    [activeProfile, profiles, refreshProfileList],
  );

  const handleChangeTimeWeather = useCallback(
    (timeWeather: TimeWeatherConfig) => {
      setActiveProfile((prev) => ({
        ...prev,
        time_weather: timeWeather,
      }));
      setIsProfileDirty(true);
    },
    [],
  );

  const handleImportedSave = useCallback(
    (result: SaveImportDto, savedToProfiles: boolean) => {
      setActiveProfile(result.profile);
      setIsProfileDirty(!savedToProfiles);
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
    [refreshProfileList],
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

  const handleNavigateCalculator = useCallback((target: ChainTarget) => {
    setSelectedCalculatorTarget(target);
    setActiveTab("calculator");
  }, []);

  const handleNavigateCombatLab = useCallback((target: CombatTarget) => {
    setSelectedCombatTarget(target);
    setActiveTab("combat");
  }, []);

  const closedByAny = { closedby: "any" } as Record<string, string>;

  return (
    <div className="flex min-h-screen flex-col bg-[#080c14] text-slate-100">
      <a href="#main-content" className="visually-hidden">
        Skip to main content
      </a>

      <GlobalHeader
        activeTab={activeTab}
        onSelectTab={setActiveTab}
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
        onOpenAfkSchedule={() => setAfkModalOpen(true)}
        onChangeTimeWeather={handleChangeTimeWeather}
      />

      {statusNotice && (
        <div
          role={statusNotice.kind === "error" ? "alert" : "status"}
          className={`flex items-center justify-between border-b px-4 py-2 text-xs ${
            statusNotice.kind === "error"
              ? "border-rose-500/35 bg-rose-500/10 text-rose-200"
              : "border-emerald-500/30 bg-emerald-500/10 text-emerald-200"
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

      <main id="main-content" tabIndex={-1} className="mx-auto w-full max-w-[1600px] flex-1 p-4">
        {activeTab === "profile" && (
          <div role="tabpanel" id="workspace-panel-profile" aria-labelledby="workspace-tab-profile">
            <ProfileView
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
              cancelGeneration={simCancelGeneration}
              onSelectTarget={setSelectedCalculatorTarget}
              onChangeProfile={handleChangeProfile}
              onSaveProfile={handleSaveProfile}
              onOpenAfkSchedule={() => setAfkModalOpen(true)}
              onOpenCombatLab={handleNavigateCombatLab}
              onSimProgressChange={(prog) => {
                if (prog) {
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
              onSelectTarget={handleNavigateCalculator}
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
        className="w-full max-w-md text-slate-100"
        {...closedByAny}
      >
        <div className="flex items-center justify-between border-b border-slate-700 px-5 py-3.5">
          <div className="flex items-center gap-2">
            <CopyPlus className="h-4 w-4 text-amber-400" aria-hidden="true" />
            <h1 id={createTitleId} className="text-sm font-semibold text-slate-100">
              Create or Clone Profile
            </h1>
          </div>
          <button
            type="button"
            onClick={() => setCreateModalOpen(false)}
            aria-label="Close create profile dialog"
            className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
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
                checked={createMode === "clone"}
                onChange={() => setCreateMode("clone")}
              />
              <span>Clone &ldquo;{activeProfile.name}&rdquo;</span>
            </label>
            <label className="inline-flex items-center gap-1.5 text-xs text-slate-200">
              <input
                type="radio"
                name="profile_create_mode"
                value="new"
                checked={createMode === "new"}
                onChange={() => setCreateMode("new")}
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
              className="rounded-md bg-amber-500 px-3.5 py-1.5 text-xs font-semibold text-slate-950 hover:bg-amber-400 disabled:opacity-50"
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
    </div>
  );
}

export default App;
