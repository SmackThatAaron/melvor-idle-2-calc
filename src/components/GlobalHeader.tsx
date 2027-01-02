import {
  AlertTriangle,
  Anvil,
  Route,
  Coins,
  ScrollText,
  Sprout,
  Swords,
  UserRound,
  Check,
  Clock,
  CloudSun,
  CopyPlus,
  Search,
  FileUp,
  FolderSearch,
  LayoutGrid,
  Maximize2,
  Minus,
  PanelLeftOpen,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Settings,
  Sparkles,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";

import { formatAfkScheduleSummary, formatNumber } from "../lib/format";
import { getGameUiIcon, getSkillIconUrl, type GameUiIconKey } from "../lib/gameIcons";
import { pickSteamDirectory } from "../lib/ipc";
import type { PrewarmStatus } from "../lib/prewarmCache";
import { useGlobalPrewarmStatus, useGlobalSimProgress } from "../lib/simProgressStore";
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
import type { WidgetPresetId } from "../lib/widgetLayout";
import {
  UI_ZOOM_MAX,
  UI_ZOOM_MIN,
  UI_ZOOM_PRESETS,
  UI_ZOOM_STEP,
  clampUiZoom,
} from "../lib/uiLayout";
import brand from "../../src-tauri/icons/128x128.png";
import { type AppUpdateState } from "../lib/updater";
import { GameIcon } from "./GameIcon";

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
  simProgress?: SimProgressState | null;
  onCancelSim: () => void;
  prewarmStatus?: PrewarmStatus | null;
  onRefreshAllSims?: () => void;
  onCancelPrewarm?: () => void;
  onOpenAfkSchedule: () => void;
  onChangeTimeWeather: (next: TimeWeatherConfig) => void;
  // Optional App-shell topbar integration props
  layout?: "standalone" | "topbar" | "companion";
  sidebarCollapsed?: boolean;
  onExpandSidebar?: () => void;
  activeSkillId?: string | null;
  editWidgetsMode?: boolean;
  onToggleEditWidgets?: () => void;
  activeWidgetPreset?: WidgetPresetId;
  onSelectWidgetPreset?: (preset: Exclude<WidgetPresetId, "custom">) => void;
  onRestoreCustomLayout?: () => void;
  steamModalOpen?: boolean;
  onSteamModalOpenChange?: (open: boolean) => void;
  deleteDialogOpen?: boolean;
  onDeleteDialogOpenChange?: (open: boolean) => void;
  uiZoom?: number;
  onChangeUiZoom?: (zoom: number) => void;
  fullWidthLayout?: boolean;
  onToggleFullWidthLayout?: () => void;
  onResetLayoutAndZoom?: () => void;
  updateState?: AppUpdateState;
  onReviewUpdate?: () => void;
  onSearch?: () => void;
  onOpenWhatsNew?: () => void;
}

const STANDALONE_TABS: Array<{
  id: WorkspaceTab;
  label: string;
  accessibleName: string;
  iconKey: GameUiIconKey;
}> = [
  { id: "calculator", label: "XP Calculator", accessibleName: "XP Calculator", iconKey: "xp" },
  { id: "planner", label: "Route Planner", accessibleName: "Route Planner", iconKey: "guide" },
  {
    id: "rankings",
    label: "Money Guide",
    accessibleName: "Money Guide & Rankings",
    iconKey: "gp",
  },
  { id: "quests", label: "Quests", accessibleName: "Quests & Progression Guide", iconKey: "quests" },
  { id: "seeds", label: "Seed Finder", accessibleName: "Seed Finder", iconKey: "farming" },
  { id: "profile", label: "Profile & Loadouts", accessibleName: "Profile & Loadouts", iconKey: "bank" },
  { id: "combat", label: "Combat Lab", accessibleName: "Combat Lab", iconKey: "combat" },
];

const TAB_FALLBACKS = {planner: Route, calculator: Anvil, rankings: Coins, combat: Swords, seeds: Sprout, quests: ScrollText, profile: UserRound};
const COMPANION_TABS = (["calculator", "planner", "rankings", "combat", "seeds", "quests", "profile"] as const)
  .map(id => STANDALONE_TABS.find(tab => tab.id === id)!);

const PRESET_PILLS: Array<{ id: Exclude<WidgetPresetId, "custom">; label: string }> = [
  { id: "companion", label: "Companion" },
  { id: "osrsSplit", label: "Table + Chain" },
  { id: "tableOnly", label: "Full Table" },
  { id: "afkFocus", label: "AFK Focus" },
  { id: "studio", label: "Full Studio" },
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
  prewarmStatus,
  onRefreshAllSims,
  onCancelPrewarm,
  onOpenAfkSchedule,
  onChangeTimeWeather,
  layout = "standalone",
  sidebarCollapsed = false,
  onExpandSidebar,
  activeSkillId = null,
  editWidgetsMode = false,
  onToggleEditWidgets,
  activeWidgetPreset = "osrsSplit",
  onSelectWidgetPreset,
  onRestoreCustomLayout,
  steamModalOpen: controlledSteamOpen,
  onSteamModalOpenChange,
  deleteDialogOpen: controlledDeleteOpen,
  onDeleteDialogOpenChange,
  uiZoom = 1.0,
  onChangeUiZoom,
  fullWidthLayout = true,
  onToggleFullWidthLayout,
  onResetLayoutAndZoom,
  updateState,
  onReviewUpdate,
  onSearch,
  onOpenWhatsNew,
}: GlobalHeaderProps) {
  const [internalSteamOpen, setInternalSteamOpen] = useState(false);
  const [steamPathInput, setSteamPathInput] = useState("");
  const [steamModalBusy, setSteamModalBusy] = useState(false);
  const [steamModalError, setSteamModalError] = useState<string | null>(null);
  const [internalDeleteOpen, setInternalDeleteOpen] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);

  const steamModalOpen = controlledSteamOpen ?? internalSteamOpen;
  const setSteamModalOpen = (open: boolean) => {
    if (onSteamModalOpenChange) {
      onSteamModalOpenChange(open);
    } else {
      setInternalSteamOpen(open);
    }
  };

  const deleteDialogOpen = controlledDeleteOpen ?? internalDeleteOpen;
  const setDeleteDialogOpen = (open: boolean) => {
    if (onDeleteDialogOpenChange) {
      onDeleteDialogOpenChange(open);
    } else {
      setInternalDeleteOpen(open);
    }
  };

  const steamDialogRef = useRef<HTMLDialogElement | null>(null);
  const deleteDialogRef = useRef<HTMLDialogElement | null>(null);
  const settingsContainerRef = useRef<HTMLDivElement | null>(null);
  const settingsButtonRef = useRef<HTMLButtonElement | null>(null);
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

  // Light-dismiss Settings popover on click outside or Escape
  useEffect(() => {
    if (!settingsOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      const container = settingsContainerRef.current;
      if (container && !container.contains(e.target as Node)) {
        setSettingsOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setSettingsOpen(false);
        settingsButtonRef.current?.focus();
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [settingsOpen]);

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

  const tabs = layout === "companion" ? COMPANION_TABS : STANDALONE_TABS;
  const handleTabKeyDown = (e: React.KeyboardEvent, idx: number) => {
    let nextIdx: number | null = null;
    if (e.key === "ArrowRight") {
      nextIdx = (idx + 1) % tabs.length;
    } else if (e.key === "ArrowLeft") {
      nextIdx = (idx - 1 + tabs.length) % tabs.length;
    } else if (e.key === "Home") {
      nextIdx = 0;
    } else if (e.key === "End") {
      nextIdx = tabs.length - 1;
    }
    if (nextIdx !== null) {
      e.preventDefault();
      const nextTab = tabs[nextIdx].id;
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

  const activeSkillSummary =
    activeSkillId && catalog ? catalog.skills.find((s) => s.id === activeSkillId) ?? null : null;

  const nonDefaultSettingCount =
    (previewLocked ? 1 : 0) +
    (denominator !== "WallClockMax" ? 1 : 0) +
    (trialDepth !== (activeTab === "combat" ? 10000 : 2000) ? 1 : 0) +
    (isPinnedEnv ? 1 : 0);

  const closedByAny = { closedby: "any" } as Record<string, string>;

  const renderSettingsPopover = () => (
    <div ref={settingsContainerRef} className="relative">
      <button
        ref={settingsButtonRef}
        type="button"
        aria-expanded={settingsOpen}
        aria-haspopup="dialog"
        aria-label="Simulation Settings"
        title="Simulation settings, layout and updates"
        onClick={() => setSettingsOpen((o) => !o)}
        className={`inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-medium transition ${
          settingsOpen || nonDefaultSettingCount > 0
            ? "border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
            : "border-[var(--mi2-border)] bg-[var(--mi2-surface)] text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
        }`}
      >
        <Settings className="h-3.5 w-3.5" aria-hidden="true" />
        <span>Settings</span>
        {nonDefaultSettingCount > 0 && (
          <span className="mi2-mono rounded-full bg-[var(--mi2-gold)] px-1.5 py-0.2 text-[10px] font-bold text-[#16120b]">
            {nonDefaultSettingCount}
          </span>
        )}
      </button>

      {settingsOpen && (
        <div
          role="dialog"
          aria-label="Simulation Settings"
          className="mi2-popover mi2-pop-in absolute right-0 top-full z-50 mt-2 max-h-[calc(100dvh-105px)] w-[340px] overflow-y-auto space-y-3.5 p-4 text-xs"
        >
          <div className="flex items-center justify-between border-b border-[var(--mi2-border)] pb-2.5">
            <span className="text-[12.5px] font-semibold text-[var(--mi2-text)]">
              Simulation Settings
            </span>
            <button
              type="button"
              onClick={() => setSettingsOpen(false)}
              aria-label="Close settings"
              className="rounded p-1 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>

          {/* Rate Basis */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between">
              <span className="font-medium text-[var(--mi2-text)]">Rate Basis</span>
              <span className="text-[10.5px] text-[var(--mi2-text-dim)]">GP/hr &amp; XP/hr</span>
            </div>
            <div
              role="group"
              aria-label="Rate denominator"
              className="grid grid-cols-2 overflow-hidden rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] p-0.5"
            >
              <button
                type="button"
                aria-pressed={denominator === "ActiveTime"}
                onClick={() => onChangeDenominator("ActiveTime")}
                className={`rounded-md px-2 py-1.5 text-[11.5px] font-medium transition ${
                  denominator === "ActiveTime"
                    ? "bg-[var(--mi2-surface-elevated)] text-[var(--mi2-text)]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                Active Time
              </button>
              <button
                type="button"
                aria-pressed={denominator === "WallClockMax"}
                onClick={() => onChangeDenominator("WallClockMax")}
                className={`rounded-md px-2 py-1.5 text-[11.5px] font-medium transition ${
                  denominator === "WallClockMax"
                    ? "bg-[var(--mi2-surface-elevated)] text-[var(--mi2-text)]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                Wall-Clock
              </button>
            </div>
          </div>

          {/* Trial Depth */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between">
              <span className="font-medium text-[var(--mi2-text)]">Monte Carlo Depth</span>
              <span className="text-[10.5px] text-[var(--mi2-text-dim)]">Precision vs speed</span>
            </div>
            <div
              role="group"
              aria-label="Monte Carlo trial depth"
              className="grid grid-cols-2 overflow-hidden rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] p-0.5 tabular-nums"
            >
              <button
                type="button"
                aria-pressed={trialDepth === 2000}
                onClick={() => onChangeTrialDepth(2000)}
                className={`rounded-md px-2 py-1.5 text-[11.5px] font-medium transition ${
                  trialDepth === 2000
                    ? "bg-[var(--mi2-surface-elevated)] text-[var(--mi2-text)]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                {activeTab === "combat" ? "250 Fast" : "2,000 Fast"}
              </button>
              <button
                type="button"
                aria-pressed={trialDepth === 10000}
                onClick={() => onChangeTrialDepth(10000)}
                className={`inline-flex items-center justify-center gap-1 rounded-md px-2 py-1.5 text-[11.5px] font-medium transition ${
                  trialDepth === 10000
                    ? "bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                    : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                }`}
              >
                <Sparkles className="h-3 w-3" aria-hidden="true" />
                {activeTab === "combat" ? "1,000 Deep" : "10,000 Deep"}
              </button>
            </div>
            <p className="text-[11px] text-[var(--mi2-text-muted)]">
              New profiles start with Fast for chains and Deep for Combat Lab.
              Choosing a preset saves it for both. Deep reduces sampling noise.
            </p>
          </div>

          {/* Day & Weather */}
          <div className="space-y-1.5">
            <label
              htmlFor="global-env-mode"
              className="flex items-center gap-1.5 font-medium text-[var(--mi2-text)]"
            >
              <CloudSun className="h-3.5 w-3.5 text-[var(--mi2-sky)]" aria-hidden="true" />
              <span>Day &amp; Weather</span>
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
              className="w-full rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1.5 text-xs text-[var(--mi2-text)]"
            >
              <option value="average">Average Full Cycle</option>
              <option value="pinned">Pinned Time/Weather</option>
            </select>
            {isPinnedEnv && (
              <div className="grid grid-cols-2 gap-1.5 pt-1">
                <select
                  id="global-env-day"
                  aria-label="Pinned day segment"
                  value={pinnedDay}
                  onChange={(e) =>
                    onChangeTimeWeather({
                      Pinned: {
                        day_segment: e.target.value || null,
                        weather_type: pinnedWeather || null,
                      },
                    })
                  }
                  className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2 py-1 text-[11px] text-[var(--mi2-text)]"
                >
                  <option value="">Any Time</option>
                  {(catalog?.day_segments ?? []).map((ds) => (
                    <option key={ds.id} value={ds.id}>
                      {ds.display_name}
                    </option>
                  ))}
                </select>
                <select
                  id="global-env-weather"
                  aria-label="Pinned weather type"
                  value={pinnedWeather}
                  onChange={(e) =>
                    onChangeTimeWeather({
                      Pinned: {
                        day_segment: pinnedDay || null,
                        weather_type: e.target.value || null,
                      },
                    })
                  }
                  className="rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2 py-1 text-[11px] text-[var(--mi2-text)]"
                >
                  <option value="">Any Weather</option>
                  {(catalog?.weather_types ?? []).map((wt) => (
                    <option key={wt.id} value={wt.id}>
                      {wt.display_name}
                    </option>
                  ))}
                </select>
              </div>
            )}
          </div>

          {/* Preview Locked (What-If) Switch */}
          <div className="flex items-center justify-between gap-3 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/70 px-3 py-2.5">
            <div>
              <div className="font-medium text-[var(--mi2-text)]">Preview Locked (What-If)</div>
              <div className="text-[10.5px] text-[var(--mi2-text-dim)]">
                Include unowned items &amp; higher-level methods
              </div>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={previewLocked}
              aria-label="Preview Locked (What-If)"
              onClick={onTogglePreviewLocked}
              className="mi2-switch"
            />
          </div>

          {/* Display Scale & Resizing */}
          {onChangeUiZoom && (
            <div className="space-y-2 border-t border-[var(--mi2-border)] pt-2.5">
              <div className="flex items-center justify-between gap-2">
                <span className="font-medium text-[var(--mi2-text-muted)]">UI Zoom</span>
                <span className="mi2-mono text-[11px] font-semibold text-[var(--mi2-gold)]">
                  {Math.round(uiZoom * 100)}%
                </span>
              </div>
              <input
                type="range"
                aria-label="UI zoom percentage"
                min={Math.round(UI_ZOOM_MIN * 100)}
                max={Math.round(UI_ZOOM_MAX * 100)}
                step={5}
                value={Math.round(uiZoom * 100)}
                onChange={(e) => onChangeUiZoom(clampUiZoom(Number(e.target.value) / 100))}
                className="w-full cursor-pointer accent-[var(--mi2-gold)]"
              />
              <div className="grid grid-cols-6 gap-1">
                {UI_ZOOM_PRESETS.map((preset) => {
                  const active = Math.abs(uiZoom - preset) < 0.015;
                  return (
                    <button
                      key={preset}
                      type="button"
                      aria-pressed={active}
                      onClick={() => onChangeUiZoom(preset)}
                      className={`mi2-mono rounded-md border py-1 text-[10px] font-semibold transition ${
                        active
                          ? "border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                          : "border-[var(--mi2-border)] bg-[var(--mi2-bg)] text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                      }`}
                    >
                      {Math.round(preset * 100)}%
                    </button>
                  );
                })}
              </div>
              <div className="text-[10px] text-[var(--mi2-text-dim)]">
                Tip: use <span className="mi2-mono">Ctrl + / - / 0</span> or{" "}
                <span className="mi2-mono">Ctrl + Scroll</span> anytime, and drag widget/sidebar
                edges to resize.
              </div>
              {onToggleFullWidthLayout && (
                <div className="flex items-center justify-between gap-3 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/70 px-3 py-2">
                  <div>
                    <div className="flex items-center gap-1.5 font-medium text-[var(--mi2-text)]">
                      <Maximize2 className="h-3 w-3 text-[var(--mi2-gold)]" aria-hidden="true" />
                      <span>Full-Width Canvas</span>
                    </div>
                    <div className="text-[10.5px] text-[var(--mi2-text-dim)]">
                      Expand tables &amp; widgets across wide monitors
                    </div>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={fullWidthLayout}
                    aria-label="Full-Width Canvas"
                    onClick={onToggleFullWidthLayout}
                    className="mi2-switch"
                  />
                </div>
              )}
              {onResetLayoutAndZoom && (
                <button
                  type="button"
                  onClick={onResetLayoutAndZoom}
                  className="inline-flex w-full items-center justify-center gap-1.5 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--mi2-text-muted)] hover:border-[var(--mi2-gold-border)] hover:text-[var(--mi2-text)]"
                >
                  <RotateCcw className="h-3 w-3" aria-hidden="true" />
                  <span>Reset Zoom, Sidebar &amp; Widget Sizes</span>
                </button>
              )}
            </div>
          )}

          {/* OTA App Updates */}
          {layout !== "standalone" && (
            <div className="settings-row">
              {onSelectWidgetPreset && <label>Calculator layout
                <select value={activeWidgetPreset} onChange={e => {
                  if (e.target.value === "custom") onRestoreCustomLayout?.();
                  else onSelectWidgetPreset(e.target.value as Exclude<WidgetPresetId, "custom">);
                  setSettingsOpen(false);
                }}>
                  {(activeWidgetPreset === "custom" || onRestoreCustomLayout) &&
                    <option value="custom">Custom</option>}
                  {PRESET_PILLS.map(p => <option key={p.id} value={p.id}>{p.label}</option>)}
                </select>
              </label>}
              {layout === "companion" && onRefreshAllSims && catalog && (
                <CompanionRefreshButton
                  prewarmStatusOverride={prewarmStatus}
                  onRefresh={() => {
                    setSettingsOpen(false);
                    onRefreshAllSims();
                  }}
                />
              )}
            </div>
          )}
          {updateState && onReviewUpdate && (
            <div className="settings-row">
              <span>Calculator v{updateState.currentVersion}</span>
              <button className="forge-btn" onClick={() => { setSettingsOpen(false); onReviewUpdate() }}>App updates</button>
              <button className="forge-link" onClick={() => { setSettingsOpen(false); onOpenWhatsNew?.() }}>Release history</button>
            </div>
          )}


          {/* AFK Schedule quick link */}
          <div className="flex items-center justify-between border-t border-[var(--mi2-border)] pt-2.5">
            <span className="text-[11px] text-[var(--mi2-text-muted)]">
              AFK:{" "}
              <strong className="text-[var(--mi2-text)]">
                {formatAfkScheduleSummary(activeProfile.afk_schedule, activeProfile.offline_cap_hours)}
              </strong>
            </span>
            <button
              type="button"
              onClick={() => {
                setSettingsOpen(false);
                onOpenAfkSchedule();
              }}
              className="rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--mi2-gold)] hover:border-[var(--mi2-gold-border)]"
            >
              Edit AFK
            </button>
          </div>
        </div>
      )}
    </div>
  );

  // Page identity for thin topbar mode
  const topbarIdentity = (() => {
    if (activeTab === "calculator" && activeSkillSummary) {
      return {
        iconUrl: activeSkillSummary.icon_url ?? getSkillIconUrl(catalog, activeSkillSummary.id),
        title: `${activeSkillSummary.display_name} XP Calculator`,
        badge: `Lv ${activeProfile.skills[activeSkillSummary.id]?.level ?? 1}`,
      };
    }
    if (activeTab === "calculator") {
      return {
        iconUrl: getGameUiIcon(catalog, "crafting"),
        title: "XP Calculator",
        badge: null,
      };
    }
    if (activeTab === "planner") return { iconUrl: getGameUiIcon(catalog, "guide"), title: "Route Planner", badge: null };
    if (activeTab === "rankings") {
      return {
        iconUrl: getGameUiIcon(catalog, "gp"),
        title: "Money Making Guide",
        badge: "True Net GP/hr",
      };
    }
    if (activeTab === "quests") {
      return {
        iconUrl: getGameUiIcon(catalog, "quests"),
        title: "Quests & Progression Guide",
        badge: null,
      };
    }
    if (activeTab === "seeds") {
      return {
        iconUrl: getGameUiIcon(catalog, "farming"),
        title: "Seed Finder",
        badge: "Multi-Seed LP",
      };
    }
    if (activeTab === "combat") {
      return {
        iconUrl: getGameUiIcon(catalog, "combat"),
        title: "Combat & Auto-Eat Lab",
        badge: null,
      };
    }
    return {
      iconUrl: getGameUiIcon(catalog, "bank"),
      title: "Profile & Loadouts",
      badge: activeProfile.name,
    };
  })();

  return (
    <header className="sticky top-0 z-30 border-b border-[var(--mi2-border)] bg-[var(--mi2-bg)]">
      {layout === "companion" ? (
        <>
          <div className="game-header">
            <div className="game-brand"><img src={brand} alt="" /><strong>Melvor Idle 2<small>Calculator</small></strong></div>
            <div role="tablist" aria-label="Workspace" className="game-tabs">
              {tabs.map((tab, idx) => {
                const Fallback = TAB_FALLBACKS[tab.id];
                const icon = getGameUiIcon(catalog, tab.iconKey);
                return (
                <button key={tab.id} role="tab" type="button" id={`workspace-tab-${tab.id}`}
                  ref={el => { tabButtonRefs.current[tab.id] = el; }}
                  aria-controls={`workspace-panel-${tab.id}`} aria-label={tab.accessibleName}
                  title={tab.id === "profile" ? activeProfile.name + " · Profile & Loadouts" : tab.label}
                  aria-selected={activeTab === tab.id} tabIndex={activeTab === tab.id ? 0 : -1}
                  onKeyDown={e => handleTabKeyDown(e, idx)} onClick={() => onSelectTab(tab.id)}>
                  {icon ? <GameIcon iconUrl={icon} label={tab.label} size={30} decorative className="mi2-sprite" />
                    : <Fallback size={23} strokeWidth={1.75} aria-hidden="true" />}
                  <span>{tab.id === "profile" ? activeProfile.name + (isProfileDirty ? " *" : "") :
                    tab.label.replace(" Guide", " guide").replace(" Lab", " lab").replace(" Finder", " finder")}</span>
                </button>
              )})}
            </div>
            <div className="game-tools">
              <button type="button" onClick={onSearch} title="Search all targets (Ctrl+K)" aria-label="Search all targets">
                <Search size={18} />
              </button>
              {renderSettingsPopover()}
            </div>
          </div>
          {activeTab === "profile" && <div className="profile-tools">
            <label htmlFor="global-profile-select" className="visually-hidden">
              Profile
            </label>
            <select
              id="global-profile-select"
              value={activeProfile.id}
              onChange={(e) => onSelectProfile(e.target.value)}
              className="max-w-[160px] rounded-md border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2 py-1 text-xs text-[var(--mi2-text)]"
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
              onClick={onOpenCreateClone}
              aria-label="New or clone profile"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-xs text-[var(--mi2-text-muted)]"
            >
              <CopyPlus className="h-3.5 w-3.5" aria-hidden="true" />
              <span>New / Clone</span>
            </button>

            {isSavedInList && (
              <button
                type="button"
                onClick={() => setDeleteDialogOpen(true)}
                aria-label={`Delete profile ${activeProfile.name}`}
                className="rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-1 text-[var(--mi2-text-muted)] hover:text-[var(--mi2-crimson)]"
              >
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}

            <button
              type="button"
              onClick={onOpenAfkSchedule}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-xs text-[var(--mi2-text)]"
            >
              <Clock className="h-3.5 w-3.5 text-[var(--mi2-gold)]" aria-hidden="true" />
              <span>
                AFK:{" "}
                {formatAfkScheduleSummary(activeProfile.afk_schedule, activeProfile.offline_cap_hours)}
              </span>
            </button>
          </div>}
          <GlobalSimProgressIndicator
            variant="companion"
            simProgressOverride={simProgress}
            onCancelSim={onCancelSim}
          />
        </>
      ) : layout === "topbar" ? (
        <div className="flex min-h-12 flex-wrap items-center justify-between gap-x-3 gap-y-1.5 px-4 py-1">
          {/* Left: Sidebar expand + Active Context */}
          <div className="flex min-w-0 items-center gap-2.5">
            {sidebarCollapsed && onExpandSidebar && (
              <button
                type="button"
                onClick={onExpandSidebar}
                aria-label="Expand sidebar"
                title="Expand sidebar"
                className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-1.5 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
              >
                <PanelLeftOpen className="h-4 w-4" aria-hidden="true" />
              </button>
            )}
            <GameIcon
              iconUrl={topbarIdentity.iconUrl}
              label={topbarIdentity.title}
              size={22}
              decorative
              className="mi2-sprite"
            />
            <h1 className="truncate text-[14px] font-semibold tracking-tight text-[var(--mi2-text)]">
              {topbarIdentity.title}
            </h1>
            {topbarIdentity.badge && (
              <span className="mi2-mono hidden rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--mi2-text-muted)] sm:inline-flex">
                {topbarIdentity.badge}
              </span>
            )}
          </div>

          {/* Right: Live Progress, Active Override Chips, Layout Presets + Customize (Calculator), Settings Popover */}
          <div className="flex min-w-0 max-w-full flex-wrap items-center justify-end gap-2">
            <GlobalSimProgressIndicator
              variant="topbar"
              simProgressOverride={simProgress}
              onCancelSim={onCancelSim}
            />

            {/* Active Background Prewarm Live Progress Meter / Refresh estimates button */}
            <GlobalPrewarmStatusControl
              prewarmStatusOverride={prewarmStatus}
              catalogPresent={Boolean(catalog)}
              onRefreshAllSims={onRefreshAllSims}
              onCancelPrewarm={onCancelPrewarm}
            />

            {/* Quiet override badges so defaults stay calm */}
            {previewLocked && (
              <span className="hidden rounded-md border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2 py-0.5 text-[10.5px] font-semibold text-[#f5d388] lg:inline-flex">
                What-If
              </span>
            )}
            {denominator === "ActiveTime" && (
              <span className="hidden rounded-md border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2 py-0.5 text-[10.5px] font-medium text-[var(--mi2-text-muted)] lg:inline-flex">
                Active Time
              </span>
            )}
            {activeTab === "calculator" && (
              <span className="hidden rounded-md border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2 py-0.5 text-[10.5px] font-medium text-[var(--mi2-text-muted)] lg:inline-flex">
                {trialDepth === 2000 ? "2k Fast" : "10k Deep"}
              </span>
            )}


            {/* Quick UI Zoom Stepper (- 100% +) */}
            {onChangeUiZoom && (
              <div
                role="group"
                aria-label="UI zoom controls"
                className="inline-flex items-center rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-0.5 text-[11px]"
              >
                <button
                  type="button"
                  disabled={uiZoom <= UI_ZOOM_MIN + 0.001}
                  onClick={() => onChangeUiZoom(clampUiZoom(uiZoom - UI_ZOOM_STEP))}
                  aria-label="Zoom out"
                  title="Zoom out (Ctrl -)"
                  className="rounded-md p-1 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)] disabled:opacity-35"
                >
                  <Minus className="h-3 w-3" aria-hidden="true" />
                </button>
                <button
                  type="button"
                  onClick={() => onChangeUiZoom(1.0)}
                  aria-label={`Reset zoom from ${Math.round(uiZoom * 100)}% to 100%`}
                  title="Click to reset zoom to 100% (Ctrl 0)"
                  className={`mi2-mono min-w-[42px] rounded-md px-1.5 py-0.5 text-center text-[11px] font-semibold transition hover:bg-[var(--mi2-surface-hover)] ${
                    Math.abs(uiZoom - 1.0) > 0.01
                      ? "text-[var(--mi2-gold)]"
                      : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                  }`}
                >
                  {Math.round(uiZoom * 100)}%
                </button>
                <button
                  type="button"
                  disabled={uiZoom >= UI_ZOOM_MAX - 0.001}
                  onClick={() => onChangeUiZoom(clampUiZoom(uiZoom + UI_ZOOM_STEP))}
                  aria-label="Zoom in"
                  title="Zoom in (Ctrl +)"
                  className="rounded-md p-1 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)] disabled:opacity-35"
                >
                  <Plus className="h-3 w-3" aria-hidden="true" />
                </button>
              </div>
            )}

            {/* Calculator Widget Presets & Customize toggle */}
            {activeTab === "calculator" && onSelectWidgetPreset && (
              <div
                role="group"
                aria-label="Calculator layout presets"
                className="hidden items-center gap-0.5 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-0.5 xl:inline-flex"
              >
                {PRESET_PILLS.map((p) => {
                  const active = activeWidgetPreset === p.id;
                  return (
                    <button
                      key={p.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => onSelectWidgetPreset(p.id)}
                      className={`rounded-md px-2 py-1 text-[11px] font-medium transition ${
                        active
                          ? "bg-[var(--mi2-surface-hover)] text-[var(--mi2-text)]"
                          : "text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
                      }`}
                    >
                      {p.label}
                    </button>
                  );
                })}
              </div>
            )}

            {activeTab === "calculator" && onToggleEditWidgets && (
              <button
                type="button"
                aria-pressed={editWidgetsMode}
                onClick={onToggleEditWidgets}
                className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs font-semibold transition ${
                  editWidgetsMode
                    ? "mi2-btn-gold"
                    : "border border-[var(--mi2-border)] bg-[var(--mi2-surface)] text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)]"
                }`}
              >
                {editWidgetsMode ? (
                  <>
                    <Check className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Done</span>
                  </>
                ) : (
                  <>
                    <LayoutGrid className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Customize</span>
                  </>
                )}
              </button>
            )}

            {renderSettingsPopover()}
          </div>
        </div>
      ) : (
        /* Standalone fallback header (preserves standalone GlobalHeader unit tests cleanly) */
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5">
          <div className="flex flex-wrap items-center gap-3">
            <div className="flex items-center gap-2">
              <GameIcon
                iconUrl={getGameUiIcon(catalog, "mastery")}
                label="Melvor Idle 2"
                size={22}
                decorative
                className="mi2-sprite"
              />
              <span className="text-sm font-bold tracking-tight text-[var(--mi2-text)]">
                Melvor Idle 2
              </span>
            </div>

            <nav aria-label="Workspace">
              <div
                role="tablist"
                className="flex items-center gap-1 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-rail)] p-1"
              >
                {STANDALONE_TABS.map((tab, idx) => {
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
                      aria-label={tab.accessibleName}
                      onKeyDown={(e) => handleTabKeyDown(e, idx)}
                      onClick={() => onSelectTab(tab.id)}
                      className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-xs font-semibold transition ${
                        selected
                          ? "border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                          : "border border-transparent text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
                      }`}
                    >
                      <GameIcon
                        iconUrl={getGameUiIcon(catalog, tab.iconKey)}
                        label={tab.label}
                        size={16}
                        decorative
                        className="mi2-sprite"
                      />
                      <span>{tab.label}</span>
                    </button>
                  );
                })}
              </div>
            </nav>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <label htmlFor="global-profile-select" className="visually-hidden">
              Profile
            </label>
            <select
              id="global-profile-select"
              value={activeProfile.id}
              onChange={(e) => onSelectProfile(e.target.value)}
              className="max-w-[160px] rounded-md border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2 py-1 text-xs text-[var(--mi2-text)]"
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
              className={`inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs font-semibold ${
                isProfileDirty
                  ? "mi2-btn-gold"
                  : "border border-[var(--mi2-border)] bg-[var(--mi2-surface)] text-[var(--mi2-text)]"
              }`}
            >
              <Save className="h-3.5 w-3.5" aria-hidden="true" />
              {savingProfile ? "Saving…" : isProfileDirty ? "Save*" : "Save"}
            </button>

            <button
              type="button"
              onClick={onOpenCreateClone}
              aria-label="New or clone profile"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-xs text-[var(--mi2-text-muted)]"
            >
              <CopyPlus className="h-3.5 w-3.5" aria-hidden="true" />
              <span>New / Clone</span>
            </button>

            <button
              type="button"
              onClick={onOpenSaveImport}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-emerald)]/30 bg-[var(--mi2-emerald-soft)] px-2 py-1 text-xs text-[var(--mi2-emerald)]"
            >
              <FileUp className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Import .sav</span>
            </button>

            {isSavedInList && (
              <button
                type="button"
                onClick={() => setDeleteDialogOpen(true)}
                aria-label={`Delete profile ${activeProfile.name}`}
                className="rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-1 text-[var(--mi2-text-muted)] hover:text-[var(--mi2-crimson)]"
              >
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}

            <button
              type="button"
              onClick={onOpenAfkSchedule}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-xs text-[var(--mi2-text)]"
            >
              <Clock className="h-3.5 w-3.5 text-[var(--mi2-gold)]" aria-hidden="true" />
              <span>
                AFK:{" "}
                {formatAfkScheduleSummary(activeProfile.afk_schedule, activeProfile.offline_cap_hours)}
              </span>
            </button>

            <div
              role="status"
              className="inline-flex items-center gap-1.5 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-xs text-[var(--mi2-text-muted)] tabular-nums"
            >
              <span
                className={`h-2 w-2 rounded-full ${
                  syncing
                    ? "animate-pulse bg-[var(--mi2-gold)]"
                    : syncStatus?.synced
                      ? "bg-[var(--mi2-emerald)]"
                      : "bg-[var(--mi2-gold)]"
                }`}
                aria-hidden="true"
              />
              {syncing ? (
                <span>Syncing Steam data…</span>
              ) : syncStatus?.synced ? (
                <span>{formatNumber(syncStatus.item_count)} items</span>
              ) : (
                <span>Not Synced</span>
              )}
              {schemaWarningCount > 0 && (
                <span className="inline-flex items-center gap-0.5 text-[10px] text-[var(--mi2-gold)]">
                  <AlertTriangle className="h-3 w-3" aria-hidden="true" />
                  {schemaWarningCount}
                </span>
              )}
            </div>

            <button
              type="button"
              disabled={syncing}
              onClick={() => void onSyncSteam().catch(() => {})}
              className="inline-flex items-center gap-1.5 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2.5 py-1.5 text-xs font-semibold text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)] disabled:opacity-60"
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
              aria-label="Choose Steam folder"
              className="rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-1.5 text-[var(--mi2-text-muted)] hover:text-[var(--mi2-text)]"
            >
              <FolderSearch className="h-3.5 w-3.5" aria-hidden="true" />
            </button>

            <GlobalSimProgressIndicator
              variant="standalone"
              simProgressOverride={simProgress}
              onCancelSim={onCancelSim}
            />

            {renderSettingsPopover()}
          </div>
        </div>
      )}

      {/* Full-width slim live progress bar along bottom edge of topbar while prewarming */}
      <GlobalPrewarmTopBar prewarmStatusOverride={prewarmStatus} />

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
        className="w-full max-w-lg text-[var(--mi2-text)]"
        {...closedByAny}
      >
        <div className="flex items-center justify-between border-b border-[var(--mi2-border)] px-5 py-3.5">
          <h1 id={steamTitleId} className="text-sm font-semibold text-[var(--mi2-text)]">
            Melvor Idle 2 Steam Install Folder
          </h1>
          <button
            type="button"
            onClick={() => setSteamModalOpen(false)}
            aria-label="Close Steam folder dialog"
            className="rounded p-1 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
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
          <p className="text-xs text-[var(--mi2-text-muted)]">
            Select your Melvor Idle 2 Steam installation directory containing{" "}
            <code className="rounded bg-[var(--mi2-bg)] px-1 py-0.5 text-[var(--mi2-text)]">
              MelvorIdle2.x86_64
            </code>
            ,{" "}
            <code className="rounded bg-[var(--mi2-bg)] px-1 py-0.5 text-[var(--mi2-text)]">
              MelvorIdle2.exe
            </code>
            , or{" "}
            <code className="rounded bg-[var(--mi2-bg)] px-1 py-0.5 text-[var(--mi2-text)]">
              Melvor Idle 2.app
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
              className="min-w-0 flex-1 rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-3 py-1.5 text-xs text-[var(--mi2-text)]"
            />
            <button
              type="button"
              onClick={() => void handleBrowseSteamFolder()}
              className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--mi2-text)] hover:bg-[var(--mi2-surface-hover)]"
            >
              Browse
            </button>
          </div>
          {steamModalError && (
            <div
              role="alert"
              className="rounded-lg border border-[var(--mi2-crimson)]/40 bg-[var(--mi2-crimson-soft)] px-3 py-2 text-xs text-[var(--mi2-crimson)]"
            >
              {steamModalError}
            </div>
          )}
          <div className="flex items-center justify-between pt-2">
            <button
              type="button"
              disabled={steamModalBusy}
              onClick={() => void handleSteamSyncFromModal("")}
              className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)] px-3 py-1.5 text-xs font-medium text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] disabled:opacity-50"
            >
              Reset to Auto-Detect
            </button>
            <div className="flex gap-2">
              <button
                type="button"
                onClick={() => setSteamModalOpen(false)}
                className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--mi2-text)] hover:bg-[var(--mi2-surface-hover)]"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={steamModalBusy}
                className="mi2-btn-gold rounded-lg px-3.5 py-1.5 text-xs font-semibold disabled:opacity-50"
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
        className="w-full max-w-md text-[var(--mi2-text)]"
        {...closedByAny}
      >
        <div className="space-y-4 p-5">
          <h1 id={deleteTitleId} className="text-base font-semibold text-[var(--mi2-text)]">
            Delete profile &ldquo;{activeProfile.name}&rdquo;?
          </h1>
          <p className="text-xs text-[var(--mi2-text-muted)]">
            This removes{" "}
            <code className="rounded bg-[var(--mi2-bg)] px-1 py-0.5 text-[var(--mi2-text)]">
              {activeProfile.id}.json
            </code>{" "}
            from your local calculator profiles directory. Your Melvor Idle 2 Steam save files are
            never modified.
          </p>
          {deleteError && (
            <div
              role="alert"
              className="rounded-lg border border-[var(--mi2-crimson)]/40 bg-[var(--mi2-crimson-soft)] px-3 py-2 text-xs text-[var(--mi2-crimson)]"
            >
              {deleteError}
            </div>
          )}
          <div className="flex justify-end gap-2 pt-2">
            <button
              type="button"
              autoFocus
              onClick={() => setDeleteDialogOpen(false)}
              className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface-elevated)] px-3.5 py-1.5 text-xs font-semibold text-[var(--mi2-text)] hover:bg-[var(--mi2-surface-hover)]"
            >
              Cancel
            </button>
            <button
              type="button"
              disabled={deleting}
              onClick={() => void handleConfirmDelete()}
              className="rounded-lg bg-rose-600 px-3.5 py-1.5 text-xs font-semibold text-white hover:bg-rose-500 disabled:opacity-50"
            >
              {deleting ? "Deleting…" : "Delete Profile"}
            </button>
          </div>
        </div>
      </dialog>
    </header>
  );
}

function GlobalSimProgressIndicator({
  variant,
  simProgressOverride,
  onCancelSim,
}: {
  variant: "companion" | "topbar" | "standalone";
  simProgressOverride?: SimProgressState | null;
  onCancelSim: () => void;
}) {
  const storeProgress = useGlobalSimProgress();
  const simProgress = simProgressOverride !== undefined ? simProgressOverride : storeProgress;
  if (!simProgress) return null;

  const progressText = simProgress.trialsTotal > 0
    ? `${Math.round(simProgress.fraction * 100)}% (${formatNumber(simProgress.trialsCompleted)}/${formatNumber(simProgress.trialsTotal)})`
    : "working…";
  if (variant === "companion") {
    return (
      <div role="status" className="job-line">
        {simProgress.label} {progressText}
        <button aria-label="Cancel active simulation" onClick={onCancelSim}>
          <XCircle size={16} />
        </button>
      </div>
    );
  }
  if (variant === "topbar") {
    return (
      <div
        role="status"
        className="inline-flex items-center gap-2 rounded-lg border border-[var(--mi2-sky)]/35 bg-[var(--mi2-sky)]/10 px-2.5 py-1 text-[11px] text-[#9ec5fc] tabular-nums"
      >
        <span>
          {simProgress.label} {progressText}
        </span>
        <button
          type="button"
          onClick={onCancelSim}
          aria-label="Cancel active simulation"
          className="text-[#9ec5fc] hover:text-[var(--mi2-crimson)]"
        >
          <XCircle className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>
    );
  }
  return (
    <div
      role="status"
      className="inline-flex items-center gap-2 rounded-md border border-[var(--mi2-sky)]/40 bg-[var(--mi2-sky)]/10 px-2.5 py-1 text-[11px] text-[#9ec5fc] tabular-nums"
    >
      <span>
        {simProgress.label} {progressText}
      </span>
      <button
        type="button"
        onClick={onCancelSim}
        aria-label="Cancel active simulation"
        className="text-[#9ec5fc] hover:text-[var(--mi2-crimson)]"
      >
        <XCircle className="h-3.5 w-3.5" aria-hidden="true" />
      </button>
    </div>
  );
}

function CompanionRefreshButton({
  prewarmStatusOverride,
  onRefresh,
}: {
  prewarmStatusOverride?: PrewarmStatus | null;
  onRefresh: () => void;
}) {
  const storeStatus = useGlobalPrewarmStatus();
  const prewarmStatus =
    prewarmStatusOverride !== undefined ? prewarmStatusOverride : storeStatus;
  return (
    <button className="forge-btn" disabled={prewarmStatus?.running} onClick={onRefresh}>
      Refresh background estimates
    </button>
  );
}

function GlobalPrewarmStatusControl({
  prewarmStatusOverride,
  catalogPresent,
  onRefreshAllSims,
  onCancelPrewarm,
}: {
  prewarmStatusOverride?: PrewarmStatus | null;
  catalogPresent: boolean;
  onRefreshAllSims?: () => void;
  onCancelPrewarm?: () => void;
}) {
  const storeStatus = useGlobalPrewarmStatus();
  const prewarmStatus =
    prewarmStatusOverride !== undefined ? prewarmStatusOverride : storeStatus;

  if (prewarmStatus?.running) {
    return (
      <div
        role="status"
        data-testid="prewarm-status-pill"
        className="flex items-center gap-2 rounded-lg border border-emerald-500/40 bg-emerald-950/55 px-2.5 py-1 text-[11px] font-medium text-emerald-100 tabular-nums"
      >
        <RefreshCw
          className="h-3.5 w-3.5 shrink-0 animate-spin text-emerald-300"
          aria-hidden="true"
        />
        <div className="flex flex-col gap-0.5">
          <div className="flex items-center gap-1.5 leading-none">
            <span className="mi2-mono font-bold text-emerald-300">
              {prewarmStatus.overallPercent}%
            </span>
            <span className="text-emerald-100/95">
              {Math.min(prewarmStatus.completedSteps + 1, prewarmStatus.totalSteps)}/
              {prewarmStatus.totalSteps} · {prewarmStatus.currentLabel}
            </span>
            {prewarmStatus.stepTotal > 0 && (
              <span className="mi2-mono text-[10px] text-emerald-300/85">
                ({prewarmStatus.stepDone}/{prewarmStatus.stepTotal})
              </span>
            )}
            {prewarmStatus.etaSeconds != null && (
              <span className="mi2-mono text-[10px] text-amber-300/90">
                ~
                {prewarmStatus.etaSeconds >= 60
                  ? `${Math.floor(prewarmStatus.etaSeconds / 60)}m ${prewarmStatus.etaSeconds % 60}s`
                  : `${prewarmStatus.etaSeconds}s`}{" "}
                left
              </span>
            )}
          </div>
          <div className="flex items-center gap-2">
            <div
              role="progressbar"
              aria-label="Simulation cache prewarm progress"
              aria-valuenow={prewarmStatus.overallPercent}
              aria-valuemin={0}
              aria-valuemax={100}
              className="h-1.5 w-36 overflow-hidden rounded-full bg-slate-900/90"
            >
              <div
                className="h-full rounded-full bg-gradient-to-r from-emerald-400 to-amber-300 transition-[width] duration-150"
                style={{ width: `${Math.max(3, prewarmStatus.overallPercent)}%` }}
              />
            </div>
            {prewarmStatus.currentItemName && (
              <span className="max-w-[130px] truncate text-[10px] text-slate-400">
                {prewarmStatus.currentItemName}
              </span>
            )}
          </div>
        </div>
        {onCancelPrewarm && (
          <button
            type="button"
            onClick={onCancelPrewarm}
            aria-label="Cancel background prewarm"
            className="ml-0.5 text-emerald-300 hover:text-[var(--mi2-crimson)]"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        )}
      </div>
    );
  }

  if (onRefreshAllSims && catalogPresent) {
    return (
      <button
        type="button"
        onClick={onRefreshAllSims}
        title="Refresh Gold & XP rankings (Money Guide and Combat XP/GP). Mastery plans run on demand when requested."
        className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--mi2-text-muted)] transition hover:border-emerald-500/45 hover:text-emerald-200"
      >
        <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
        <span className="hidden md:inline">Refresh estimates</span>
      </button>
    );
  }

  return null;
}

function GlobalPrewarmTopBar({
  prewarmStatusOverride,
}: {
  prewarmStatusOverride?: PrewarmStatus | null;
}) {
  const storeStatus = useGlobalPrewarmStatus();
  const prewarmStatus =
    prewarmStatusOverride !== undefined ? prewarmStatusOverride : storeStatus;
  if (!prewarmStatus?.running) return null;
  return (
    <div className="h-[2.5px] w-full overflow-hidden bg-slate-900/80">
      <div
        className="h-full bg-teal-500 transition-[width] duration-150"
        style={{ width: `${Math.max(3, prewarmStatus.overallPercent)}%` }}
      />
    </div>
  );
}
