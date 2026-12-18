import {
  AlertTriangle,
  Calculator,
  Clock,
  CloudSun,
  CopyPlus,
  Eye,
  FileUp,
  FolderSearch,
  Layers,
  RefreshCw,
  Save,
  Shield,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Trophy,
  X,
  XCircle,
} from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";

import { formatAfkScheduleSummary, formatNumber } from "../lib/format";
import { pickSteamDirectory } from "../lib/ipc";
import type {
  CatalogIndexDto,
  PlayerProfile,
  ProfileSummary,
  RateDenominator,
  SimProgressState,
  SyncStatusDto,
  TimeWeatherConfig,
  TrialDepth,
  WorkspaceTab,
} from "../lib/types";

export interface GlobalHeaderProps {
  activeTab: WorkspaceTab;
  onSelectTab: (tab: WorkspaceTab) => void;
  profiles: ProfileSummary[];
  activeProfile: PlayerProfile;
  isProfileDirty: boolean;
  savingProfile: boolean;
  onSelectProfile: (profileId: string) => void;
  onSaveProfile: () => Promise<void>;
  onOpenCreateClone: () => void;
  onDeleteProfile: (profileId: string) => Promise<void>;
  onOpenSaveImport: () => void;
  syncStatus: SyncStatusDto | null;
  syncing: boolean;
  onSyncSteam: (customPath?: string | null) => Promise<void>;
  catalog: CatalogIndexDto | null;
  denominator: RateDenominator;
  onChangeDenominator: (next: RateDenominator) => void;
  previewLocked: boolean;
  onTogglePreviewLocked: () => void;
  trialDepth: TrialDepth;
  onChangeTrialDepth: (depth: TrialDepth) => void;
  simProgress: SimProgressState | null;
  onCancelSim: () => void;
  onOpenAfkSchedule: () => void;
  onChangeTimeWeather: (next: TimeWeatherConfig) => void;
}

const WORKSPACE_TABS: Array<{ id: WorkspaceTab; label: string; icon: typeof Calculator }> = [
  { id: "calculator", label: "Calculator", icon: Calculator },
  { id: "rankings", label: "Rankings", icon: Trophy },
  { id: "profile", label: "Profile & Loadouts", icon: SlidersHorizontal },
  { id: "combat", label: "Combat Lab", icon: Shield },
];

export function GlobalHeader({
  activeTab,
  onSelectTab,
  profiles,
  activeProfile,
  isProfileDirty,
  savingProfile,
  onSelectProfile,
  onSaveProfile,
  onOpenCreateClone,
  onDeleteProfile,
  onOpenSaveImport,
  syncStatus,
  syncing,
  onSyncSteam,
  catalog,
  denominator,
  onChangeDenominator,
  previewLocked,
  onTogglePreviewLocked,
  trialDepth,
  onChangeTrialDepth,
  simProgress,
  onCancelSim,
  onOpenAfkSchedule,
  onChangeTimeWeather,
}: GlobalHeaderProps) {
  const [steamModalOpen, setSteamModalOpen] = useState(false);
  const [steamPathInput, setSteamPathInput] = useState("");
  const [steamModalBusy, setSteamModalBusy] = useState(false);
  const [steamModalError, setSteamModalError] = useState<string | null>(null);
  const [deleteDialogOpen, setDeleteDialogOpen] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  const steamDialogRef = useRef<HTMLDialogElement | null>(null);
  const deleteDialogRef = useRef<HTMLDialogElement | null>(null);
  const tabButtonRefs = useRef<Partial<Record<WorkspaceTab, HTMLButtonElement | null>>>({});
  const isMountedRef = useRef(true);
  const steamSeqRef = useRef(0);
  const deleteSeqRef = useRef(0);
  const prevSteamOpenRef = useRef(false);
  const steamRootDirRef = useRef(syncStatus?.install?.root_dir ?? "");
  steamRootDirRef.current = syncStatus?.install?.root_dir ?? "";
  const steamTitleId = useId();
  const deleteTitleId = useId();

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      steamSeqRef.current += 1;
      deleteSeqRef.current += 1;
    };
  }, []);

  useEffect(() => {
    const dialog = steamDialogRef.current;
    const wasOpen = prevSteamOpenRef.current;
    prevSteamOpenRef.current = steamModalOpen;
    if (steamModalOpen) {
      if (!wasOpen) {
        setSteamPathInput(steamRootDirRef.current);
        setSteamModalBusy(false);
        setSteamModalError(null);
      }
      if (dialog && !dialog.open) dialog.showModal();
    } else {
      steamSeqRef.current += 1;
      setSteamModalBusy(false);
      setSteamModalError(null);
      if (dialog && dialog.open) dialog.close();
    }
  }, [steamModalOpen]);

  useEffect(() => {
    const dialog = deleteDialogRef.current;
    if (deleteDialogOpen) {
      setDeleting(false);
      setDeleteError(null);
      if (dialog && !dialog.open) dialog.showModal();
    } else {
      deleteSeqRef.current += 1;
      setDeleting(false);
      setDeleteError(null);
      if (dialog && dialog.open) dialog.close();
    }
  }, [deleteDialogOpen]);

  // Light-dismiss fallback for engines without HTMLDialogElement `closedBy` support.
  useEffect(() => {
    if (typeof HTMLDialogElement === "undefined" || "closedBy" in HTMLDialogElement.prototype) {
      return;
    }
    const dialogs = [steamDialogRef.current, deleteDialogRef.current].filter(
      (d): d is HTMLDialogElement => d !== null,
    );
    const cleanups = dialogs.map((dialog) => {
      let pressedOutside = false;
      const isOutside = (e: PointerEvent) => {
        const r = dialog.getBoundingClientRect();
        return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
      };
      const onDown = (e: PointerEvent) => {
        pressedOutside = isOutside(e);
      };
      const onUp = (e: PointerEvent) => {
        if (pressedOutside && isOutside(e)) dialog.close();
        pressedOutside = false;
      };
      dialog.addEventListener("pointerdown", onDown);
      dialog.addEventListener("pointerup", onUp);
      return () => {
        dialog.removeEventListener("pointerdown", onDown);
        dialog.removeEventListener("pointerup", onUp);
      };
    });
    return () => {
      for (const cleanup of cleanups) cleanup();
    };
  }, []);

  const handleBrowseSteamFolder = async () => {
    const seq = steamSeqRef.current;
    setSteamModalError(null);
    try {
      const picked = await pickSteamDirectory();
      if (!isMountedRef.current || seq !== steamSeqRef.current) return;
      if (picked) {
        setSteamPathInput(picked);
      }
    } catch {
      if (!isMountedRef.current || seq !== steamSeqRef.current) return;
      setSteamModalError("Native folder dialog unavailable — enter the Steam folder path directly.");
    }
  };

  const handleSteamSyncFromModal = async (overridePath: string | null) => {
    if (steamModalBusy) return;
    const seq = ++steamSeqRef.current;
    setSteamModalBusy(true);
    setSteamModalError(null);
    try {
      await onSyncSteam(overridePath);
      if (!isMountedRef.current || seq !== steamSeqRef.current) return;
      setSteamModalBusy(false);
      setSteamModalOpen(false);
    } catch (err) {
      if (!isMountedRef.current || seq !== steamSeqRef.current) return;
      setSteamModalBusy(false);
      setSteamModalError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleConfirmDelete = async () => {
    if (deleting) return;
    const seq = ++deleteSeqRef.current;
    setDeleting(true);
    setDeleteError(null);
    try {
      await onDeleteProfile(activeProfile.id);
      if (!isMountedRef.current || seq !== deleteSeqRef.current) return;
      setDeleting(false);
      setDeleteDialogOpen(false);
    } catch (err) {
      if (!isMountedRef.current || seq !== deleteSeqRef.current) return;
      setDeleting(false);
      setDeleteError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleTabKeyDown = (e: React.KeyboardEvent, idx: number) => {
    let nextIdx: number | null = null;
    if (e.key === "ArrowRight") {
      nextIdx = (idx + 1) % WORKSPACE_TABS.length;
    } else if (e.key === "ArrowLeft") {
      nextIdx = (idx - 1 + WORKSPACE_TABS.length) % WORKSPACE_TABS.length;
    } else if (e.key === "Home") {
      nextIdx = 0;
    } else if (e.key === "End") {
      nextIdx = WORKSPACE_TABS.length - 1;
    }
    if (nextIdx !== null) {
      e.preventDefault();
      const nextTab = WORKSPACE_TABS[nextIdx].id;
      onSelectTab(nextTab);
      const nextEl =
        tabButtonRefs.current[nextTab] ?? document.getElementById(`workspace-tab-${nextTab}`);
      nextEl?.focus();
    }
  };

  const pinnedEnv =
    typeof activeProfile.time_weather === "object" && "Pinned" in activeProfile.time_weather
      ? activeProfile.time_weather.Pinned
      : null;
  const isPinnedEnv = pinnedEnv !== null;
  const pinnedDay = pinnedEnv?.day_segment ?? "";
  const pinnedWeather = pinnedEnv?.weather_type ?? "";

  const isSavedInList = profiles.some((p) => p.id === activeProfile.id);
  const schemaWarningCount =
    syncStatus?.unmodeled_schema_warnings.length ?? catalog?.unmodeled_schema_warnings.length ?? 0;

  const closedByAny = { closedby: "any" } as Record<string, string>;

  return (
    <header className="sticky top-0 z-30 border-b border-slate-800 bg-[#0b111e]/95 backdrop-blur">
      {/* Row 1: Brand, Workspace Tabs, Steam Sync */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-800/80 px-4 py-2.5">
        <div className="flex items-center gap-4">
          <div className="flex items-center gap-2">
            <div className="flex h-7 w-7 items-center justify-center rounded-md bg-amber-500/20 text-amber-400 ring-1 ring-amber-500/40">
              <Layers className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <span className="text-sm font-bold tracking-tight text-slate-100">
                Melvor Idle 2
              </span>
              <span className="ml-1.5 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold tracking-wider text-amber-300 uppercase">
                Calc
              </span>
            </div>
          </div>

          <nav aria-label="Workspace">
            <div role="tablist" className="flex items-center gap-1 rounded-lg bg-slate-900/90 p-1 ring-1 ring-slate-800">
              {WORKSPACE_TABS.map((tab, idx) => {
                const Icon = tab.icon;
                const selected = activeTab === tab.id;
                return (
                  <button
                    key={tab.id}
                    ref={(el) => {
                      tabButtonRefs.current[tab.id] = el;
                    }}
                    type="button"
                    role="tab"
                    id={`workspace-tab-${tab.id}`}
                    tabIndex={selected ? 0 : -1}
                    aria-selected={selected}
                    aria-controls={`workspace-panel-${tab.id}`}
                    onKeyDown={(e) => handleTabKeyDown(e, idx)}
                    onClick={() => onSelectTab(tab.id)}
                    className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-semibold transition ${
                      selected
                        ? "bg-amber-500/20 text-amber-200 ring-1 ring-amber-500/50"
                        : "text-slate-400 hover:bg-slate-800/80 hover:text-slate-100"
                    }`}
                  >
                    <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>{tab.label}</span>
                  </button>
                );
              })}
            </div>
          </nav>
        </div>

        {/* Steam Sync Status + Controls */}
        <div className="flex flex-wrap items-center gap-2">
          <div
            role="status"
            className={`inline-flex items-center gap-2 rounded-md border px-2.5 py-1 text-xs tabular-nums ${
              syncStatus?.synced
                ? syncStatus.patch_updated
                  ? "border-sky-500/40 bg-sky-500/10 text-sky-200"
                  : "border-emerald-500/35 bg-emerald-500/10 text-emerald-200"
                : "border-amber-500/40 bg-amber-500/10 text-amber-200"
            }`}
          >
            <span
              className={`h-2 w-2 rounded-full ${
                syncing
                  ? "animate-pulse bg-amber-400"
                  : syncStatus?.synced
                    ? "bg-emerald-400"
                    : "bg-amber-400"
              }`}
              aria-hidden="true"
            />
            {syncing ? (
              <span>Syncing Steam data…</span>
            ) : syncStatus?.synced ? (
              <span>
                {syncStatus.patch_updated ? "Patch Updated" : "Steam Synced"} ·{" "}
                {formatNumber(syncStatus.item_count)} items
              </span>
            ) : (
              <span>Not Synced</span>
            )}
            {schemaWarningCount > 0 && (
              <span
                className="inline-flex items-center gap-1 rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-300"
                title={`${schemaWarningCount} unmodeled schema warning(s)`}
              >
                <AlertTriangle className="h-3 w-3" aria-hidden="true" />
                {schemaWarningCount}
              </span>
            )}
          </div>

          <button
            type="button"
            disabled={syncing}
            onClick={() => void onSyncSteam().catch(() => {})}
            className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1.5 text-xs font-semibold text-slate-100 transition hover:border-amber-500/60 hover:bg-slate-700 disabled:cursor-not-allowed disabled:opacity-60"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${syncing ? "animate-spin" : ""}`}
              aria-hidden="true"
            />
            Sync from Steam
          </button>

          <button
            type="button"
            disabled={syncing}
            onClick={() => setSteamModalOpen(true)}
            className="inline-flex items-center gap-1 rounded-md border border-slate-700/80 bg-slate-900 px-2 py-1.5 text-xs text-slate-300 transition hover:bg-slate-800 hover:text-slate-100 disabled:opacity-60"
            aria-label="Choose Steam folder"
          >
            <FolderSearch className="h-3.5 w-3.5" aria-hidden="true" />
            <span className="hidden xl:inline">Steam Folder</span>
          </button>
        </div>
      </div>

      {/* Row 2: Profile Actions, Environment, AFK Schedule, Denominator, Preview Locked, Trial Depth */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 px-4 py-2 text-xs">
        {/* Profile Controls */}
        <div className="flex flex-wrap items-center gap-1.5">
          <label htmlFor="global-profile-select" className="text-[11px] font-medium text-slate-400">
            Profile
          </label>
          <select
            id="global-profile-select"
            value={activeProfile.id}
            onChange={(e) => onSelectProfile(e.target.value)}
            className="max-w-[180px] rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1 text-xs font-medium text-slate-100"
          >
            {!isSavedInList && (
              <option value={activeProfile.id}>{activeProfile.name} (Unsaved)</option>
            )}
            {profiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name} (Lv {p.total_level})
              </option>
            ))}
          </select>

          <button
            type="button"
            disabled={savingProfile}
            onClick={() => void onSaveProfile().catch(() => {})}
            className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-xs font-semibold transition ${
              isProfileDirty
                ? "bg-amber-500 text-slate-950 hover:bg-amber-400"
                : "border border-slate-700 bg-slate-800 text-slate-200 hover:bg-slate-700"
            }`}
          >
            <Save className="h-3.5 w-3.5" aria-hidden="true" />
            {savingProfile ? "Saving…" : isProfileDirty ? "Save*" : "Save"}
          </button>

          <button
            type="button"
            onClick={onOpenCreateClone}
            className="inline-flex items-center gap-1 rounded-md border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-300 hover:bg-slate-800 hover:text-slate-100"
            aria-label="New or clone profile"
          >
            <CopyPlus className="h-3.5 w-3.5" aria-hidden="true" />
            <span>New / Clone</span>
          </button>

          <button
            type="button"
            onClick={onOpenSaveImport}
            className="inline-flex items-center gap-1 rounded-md border border-emerald-500/35 bg-emerald-500/10 px-2 py-1 text-xs font-medium text-emerald-300 hover:bg-emerald-500/20"
          >
            <FileUp className="h-3.5 w-3.5" aria-hidden="true" />
            <span>Import .sav</span>
          </button>

          {isSavedInList && (
            <button
              type="button"
              onClick={() => setDeleteDialogOpen(true)}
              aria-label={`Delete profile ${activeProfile.name}`}
              className="rounded-md border border-slate-800 bg-slate-900 p-1 text-slate-400 hover:border-rose-500/40 hover:bg-rose-500/10 hover:text-rose-300"
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>

        {/* Simulation Context Controls */}
        <div className="flex flex-wrap items-center gap-2">
          {/* Environment Time/Weather */}
          <div className="flex items-center gap-1 rounded-md border border-slate-800 bg-slate-900/90 px-2 py-1">
            <CloudSun className="h-3.5 w-3.5 text-sky-400" aria-hidden="true" />
            <label htmlFor="global-env-mode" className="visually-hidden">
              Environment time and weather mode
            </label>
            <select
              id="global-env-mode"
              value={isPinnedEnv ? "pinned" : "average"}
              onChange={(e) => {
                if (e.target.value === "average") {
                  onChangeTimeWeather("AverageFullCycle");
                } else {
                  onChangeTimeWeather({
                    Pinned: {
                      day_segment: catalog?.day_segments[0]?.id ?? null,
                      weather_type: catalog?.weather_types[0]?.id ?? null,
                    },
                  });
                }
              }}
              className="bg-transparent text-xs font-medium text-slate-200 focus:outline-none"
            >
              <option value="average" className="bg-slate-900">
                Average Full Cycle
              </option>
              <option value="pinned" className="bg-slate-900">
                Pinned Time/Weather
              </option>
            </select>

            {isPinnedEnv && (
              <>
                <label htmlFor="global-env-day" className="visually-hidden">
                  Pinned day segment
                </label>
                <select
                  id="global-env-day"
                  value={pinnedDay}
                  onChange={(e) =>
                    onChangeTimeWeather({
                      Pinned: {
                        day_segment: e.target.value || null,
                        weather_type: pinnedWeather || null,
                      },
                    })
                  }
                  className="rounded border border-slate-700 bg-slate-950 px-1.5 py-0.5 text-[11px] text-slate-200"
                >
                  <option value="">Any Time</option>
                  {(catalog?.day_segments ?? []).map((ds) => (
                    <option key={ds.id} value={ds.id}>
                      {ds.display_name}
                    </option>
                  ))}
                </select>
                <label htmlFor="global-env-weather" className="visually-hidden">
                  Pinned weather type
                </label>
                <select
                  id="global-env-weather"
                  value={pinnedWeather}
                  onChange={(e) =>
                    onChangeTimeWeather({
                      Pinned: {
                        day_segment: pinnedDay || null,
                        weather_type: e.target.value || null,
                      },
                    })
                  }
                  className="rounded border border-slate-700 bg-slate-950 px-1.5 py-0.5 text-[11px] text-slate-200"
                >
                  <option value="">Any Weather</option>
                  {(catalog?.weather_types ?? []).map((wt) => (
                    <option key={wt.id} value={wt.id}>
                      {wt.display_name}
                    </option>
                  ))}
                </select>
              </>
            )}
          </div>

          {/* AFK Schedule Pill */}
          <button
            type="button"
            onClick={onOpenAfkSchedule}
            className="inline-flex items-center gap-1.5 rounded-md border border-slate-700 bg-slate-900 px-2.5 py-1 text-xs font-medium text-slate-200 tabular-nums transition hover:border-amber-500/60 hover:text-amber-200"
          >
            <Clock className="h-3.5 w-3.5 text-amber-400" aria-hidden="true" />
            <span>
              AFK: {formatAfkScheduleSummary(activeProfile.afk_schedule, activeProfile.offline_cap_hours)}
            </span>
          </button>

          {/* Denominator Switch */}
          <div
            role="group"
            aria-label="Rate denominator"
            className="inline-flex overflow-hidden rounded-md border border-slate-700 bg-slate-950"
          >
            <button
              type="button"
              aria-pressed={denominator === "ActiveTime"}
              onClick={() => onChangeDenominator("ActiveTime")}
              className={`px-2 py-1 text-xs font-medium transition ${
                denominator === "ActiveTime"
                  ? "bg-slate-700 text-slate-100"
                  : "text-slate-400 hover:text-slate-200"
              }`}
            >
              Active Time
            </button>
            <button
              type="button"
              aria-pressed={denominator === "WallClockMax"}
              onClick={() => onChangeDenominator("WallClockMax")}
              className={`px-2 py-1 text-xs font-medium transition ${
                denominator === "WallClockMax"
                  ? "bg-slate-700 text-slate-100"
                  : "text-slate-400 hover:text-slate-200"
              }`}
            >
              Wall-Clock
            </button>
          </div>

          {/* Preview Locked (What-If) Toggle */}
          <button
            type="button"
            aria-pressed={previewLocked}
            onClick={onTogglePreviewLocked}
            className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs font-medium transition ${
              previewLocked
                ? "border-amber-500/70 bg-amber-500/15 text-amber-200"
                : "border-slate-700 bg-slate-900 text-slate-300 hover:bg-slate-800"
            }`}
          >
            <Eye className="h-3.5 w-3.5" aria-hidden="true" />
            <span>Preview Locked (What-If)</span>
          </button>

          {/* Trial Depth + Live Progress */}
          <div
            role="group"
            aria-label="Monte Carlo trial depth"
            className="inline-flex items-center overflow-hidden rounded-md border border-slate-700 bg-slate-950 tabular-nums"
          >
            <button
              type="button"
              aria-pressed={trialDepth === 2000}
              onClick={() => onChangeTrialDepth(2000)}
              className={`px-2 py-1 text-xs font-medium transition ${
                trialDepth === 2000
                  ? "bg-slate-700 text-slate-100"
                  : "text-slate-400 hover:text-slate-200"
              }`}
            >
              2,000
            </button>
            <button
              type="button"
              aria-pressed={trialDepth === 10000}
              onClick={() => onChangeTrialDepth(10000)}
              className={`inline-flex items-center gap-1 px-2 py-1 text-xs font-medium transition ${
                trialDepth === 10000
                  ? "bg-amber-500/25 text-amber-200"
                  : "text-slate-400 hover:text-slate-200"
              }`}
            >
              <Sparkles className="h-3 w-3" aria-hidden="true" />
              10,000 Deep
            </button>
          </div>

          {simProgress && (
            <div
              role="status"
              className="inline-flex items-center gap-2 rounded-md border border-sky-500/40 bg-sky-500/10 px-2.5 py-1 text-[11px] text-sky-200 tabular-nums"
            >
              <span>
                {simProgress.label} {Math.round(simProgress.fraction * 100)}% (
                {formatNumber(simProgress.trialsCompleted)}/{formatNumber(simProgress.trialsTotal)})
              </span>
              <button
                type="button"
                onClick={onCancelSim}
                aria-label="Cancel active simulation"
                className="text-sky-300 hover:text-rose-300"
              >
                <XCircle className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Steam Folder Picker Modal */}
      <dialog
        ref={steamDialogRef}
        aria-labelledby={steamTitleId}
        onClose={() => {
          if (steamDialogRef.current) steamDialogRef.current.returnValue = "";
          steamSeqRef.current += 1;
          setSteamModalBusy(false);
          setSteamModalError(null);
          setSteamModalOpen(false);
        }}
        className="w-full max-w-lg text-slate-100"
        {...closedByAny}
      >
        <div className="flex items-center justify-between border-b border-slate-700 px-5 py-3.5">
          <h1 id={steamTitleId} className="text-sm font-semibold text-slate-100">
            Melvor Idle 2 Steam Install Folder
          </h1>
          <button
            type="button"
            onClick={() => setSteamModalOpen(false)}
            aria-label="Close Steam folder dialog"
            className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void handleSteamSyncFromModal(steamPathInput.trim() || "");
          }}
          className="space-y-4 p-5"
        >
          <p className="text-xs text-slate-400">
            Select your Melvor Idle 2 Steam installation directory containing{" "}
            <code className="rounded bg-slate-800 px-1 py-0.5 text-slate-200">
              MelvorIdle2.x86_64
            </code>{" "}
            or{" "}
            <code className="rounded bg-slate-800 px-1 py-0.5 text-slate-200">
              MelvorIdle2.exe
            </code>
            . Leave blank and click Reset to use automatic Steam library detection.
          </p>
          <div className="flex gap-2">
            <label htmlFor="steam-folder-input" className="visually-hidden">
              Steam installation directory
            </label>
            <input
              id="steam-folder-input"
              type="text"
              value={steamPathInput}
              onChange={(e) => setSteamPathInput(e.target.value)}
              placeholder="/path/to/steamapps/common/Melvor Idle 2"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              className="min-w-0 flex-1 rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-xs text-slate-100"
            />
            <button
              type="button"
              onClick={() => void handleBrowseSteamFolder()}
              className="rounded-md border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 hover:bg-slate-700"
            >
              Browse
            </button>
          </div>
          {steamModalError && (
            <div
              role="alert"
              className="rounded border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300"
            >
              {steamModalError}
            </div>
          )}
          <div className="flex items-center justify-between pt-2">
            <button
              type="button"
              disabled={steamModalBusy}
              onClick={() => void handleSteamSyncFromModal("")}
              className="rounded-md border border-slate-700 bg-slate-900 px-3 py-1.5 text-xs font-medium text-slate-300 hover:bg-slate-800 disabled:opacity-50"
            >
              Reset to Auto-Detect
            </button>
            <div className="flex gap-2">
              <button
                type="button"
                onClick={() => setSteamModalOpen(false)}
                className="rounded-md border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 hover:bg-slate-700"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={steamModalBusy}
                className="rounded-md bg-amber-500 px-3.5 py-1.5 text-xs font-semibold text-slate-950 hover:bg-amber-400 disabled:opacity-50"
              >
                {steamModalBusy ? "Syncing…" : "Sync Folder"}
              </button>
            </div>
          </div>
        </form>
      </dialog>

      {/* Delete Profile Confirmation Modal (autofocus on Cancel per Modern Web Guidance) */}
      <dialog
        ref={deleteDialogRef}
        aria-labelledby={deleteTitleId}
        onClose={() => {
          if (deleteDialogRef.current) deleteDialogRef.current.returnValue = "";
          deleteSeqRef.current += 1;
          setDeleting(false);
          setDeleteError(null);
          setDeleteDialogOpen(false);
        }}
        className="w-full max-w-md text-slate-100"
        {...closedByAny}
      >
        <div className="space-y-4 p-5">
          <h1 id={deleteTitleId} className="text-base font-semibold text-slate-100">
            Delete profile &ldquo;{activeProfile.name}&rdquo;?
          </h1>
          <p className="text-xs text-slate-400">
            This removes{" "}
            <code className="rounded bg-slate-800 px-1 py-0.5 text-slate-200">
              {activeProfile.id}.json
            </code>{" "}
            from your local calculator profiles directory. Your Melvor Idle 2 Steam save files are
            never modified.
          </p>
          {deleteError && (
            <div
              role="alert"
              className="rounded border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300"
            >
              {deleteError}
            </div>
          )}
          <div className="flex justify-end gap-2 pt-2">
            <button
              type="button"
              autoFocus
              onClick={() => setDeleteDialogOpen(false)}
              className="rounded-md border border-slate-700 bg-slate-800 px-3.5 py-1.5 text-xs font-semibold text-slate-200 hover:bg-slate-700"
            >
              Cancel
            </button>
            <button
              type="button"
              disabled={deleting}
              onClick={() => void handleConfirmDelete()}
              className="rounded-md bg-rose-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-rose-500 disabled:opacity-50"
            >
              {deleting ? "Deleting…" : "Delete Profile"}
            </button>
          </div>
        </div>
      </dialog>
    </header>
  );
}
