import {
  AlertTriangle,
  Clock,
  CopyPlus,
  FileUp,
  FolderSearch,
  PanelLeftClose,
  RefreshCw,
  Save,
  Trash2,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { formatAfkScheduleSummary, formatNumber } from "../lib/format";
import { skillGroups } from "../lib/skillGroups";
import { getGameUiIcon, type GameUiIconKey } from "../lib/gameIcons";
import {
  SIDEBAR_WIDTH_DEFAULT,
  SIDEBAR_WIDTH_MAX,
  SIDEBAR_WIDTH_MIN,
  clampSidebarWidth,
} from "../lib/uiLayout";
import type {
  CatalogIndexDto,
  PlayerProfile,
  ProfileSummary,
  SyncStatusDto,
  WorkspaceTab,
} from "../lib/types";
import { GameIcon } from "./GameIcon";

export interface AppSidebarProps {
  collapsed: boolean;
  onToggleCollapse: () => void;
  sidebarWidth?: number;
  onChangeSidebarWidth?: (width: number) => void;
  activeTab: WorkspaceTab;
  onSelectTab: (tab: WorkspaceTab) => void;
  activeSkillId: string | null;
  onSelectSkill: (skillId: string) => void;
  catalog: CatalogIndexDto | null;
  profiles: ProfileSummary[];
  activeProfile: PlayerProfile;
  isProfileDirty: boolean;
  savingProfile: boolean;
  onSelectProfile: (profileId: string) => void;
  onSaveProfile: () => Promise<void>;
  onOpenCreateClone: () => void;
  onOpenDeleteProfile: () => void;
  onOpenSaveImport: () => void;
  onOpenAfkSchedule: () => void;
  syncStatus: SyncStatusDto | null;
  syncing: boolean;
  onSyncSteam: () => Promise<void>;
  onOpenSteamFolder: () => void;
}

const WORKSPACE_NAV: Array<{
  id: WorkspaceTab;
  label: string;
  accessibleName: string;
  iconKey: GameUiIconKey;
}> = [
  {
    id: "calculator",
    label: "XP Calculator",
    accessibleName: "XP Calculator",
    iconKey: "xp",
  },
  { id: "planner", label: "Route Planner", accessibleName: "Route Planner", iconKey: "guide" },
  {
    id: "rankings",
    label: "Money Guide",
    accessibleName: "Money Guide & Rankings",
    iconKey: "gp",
  },
  {
    id: "quests",
    label: "Quests",
    accessibleName: "Quests & Progression Guide",
    iconKey: "quests",
  },
  {
    id: "seeds",
    label: "Seed Finder",
    accessibleName: "Seed Finder",
    iconKey: "farming",
  },
  {
    id: "combat",
    label: "Combat Lab",
    accessibleName: "Combat Lab",
    iconKey: "combat",
  },
  {
    id: "profile",
    label: "Profile & Loadouts",
    accessibleName: "Profile & Loadouts",
    iconKey: "bank",
  },
];

export function AppSidebar({
  collapsed,
  onToggleCollapse,
  sidebarWidth = SIDEBAR_WIDTH_DEFAULT,
  onChangeSidebarWidth,
  activeTab,
  onSelectTab,
  activeSkillId,
  onSelectSkill,
  catalog,
  profiles,
  activeProfile,
  isProfileDirty,
  savingProfile,
  onSelectProfile,
  onSaveProfile,
  onOpenCreateClone,
  onOpenDeleteProfile,
  onOpenSaveImport,
  onOpenAfkSchedule,
  syncStatus,
  syncing,
  onSyncSteam,
  onOpenSteamFolder,
}: AppSidebarProps) {
  const tabButtonRefs = useRef<Partial<Record<WorkspaceTab, HTMLButtonElement | null>>>({});
  const [resizingSidebar, setResizingSidebar] = useState(false);
  const [previewSidebarWidth, setPreviewSidebarWidth] = useState<number | null>(null);
  const activeDragCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => () => {
    activeDragCleanupRef.current?.();
  }, []);

  const handleResizePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!onChangeSidebarWidth || e.button !== 0) return;
    e.preventDefault();
    activeDragCleanupRef.current?.();
    const handleEl = e.currentTarget;
    const pointerId = e.pointerId;
    try {
      handleEl.setPointerCapture?.(pointerId);
    } catch {
      // ignore unsupported synthetic pointer capture
    }
    const startX = e.clientX;
    const startWidth = clampSidebarWidth(sidebarWidth);
    let lastWidth = startWidth;
    let rafId: number | null = null;
    let finished = false;

    setResizingSidebar(true);
    setPreviewSidebarWidth(startWidth);
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";

    const flushPreview = () => {
      rafId = null;
      if (finished) return;
      setPreviewSidebarWidth(lastWidth);
    };

    const onMove = (ev: PointerEvent) => {
      const nextWidth = clampSidebarWidth(startWidth + (ev.clientX - startX));
      if (nextWidth !== lastWidth) {
        lastWidth = nextWidth;
        if (rafId === null) {
          if (typeof window.requestAnimationFrame === "function") {
            rafId = window.requestAnimationFrame(flushPreview);
          } else {
            flushPreview();
          }
        }
      }
    };

    const finish = (commit: boolean) => {
      if (finished) return;
      finished = true;
      activeDragCleanupRef.current = null;
      if (rafId !== null) {
        window.cancelAnimationFrame?.(rafId);
        rafId = null;
      }
      try {
        if (handleEl.hasPointerCapture?.(pointerId)) {
          handleEl.releasePointerCapture?.(pointerId);
        }
      } catch {
        // ignore
      }
      setResizingSidebar(false);
      setPreviewSidebarWidth(null);
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("blur", onUp);
      if (commit && lastWidth !== startWidth) {
        onChangeSidebarWidth(lastWidth);
      }
    };

    const onUp = () => finish(true);
    activeDragCleanupRef.current = () => finish(false);
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    window.addEventListener("blur", onUp);
  };

  const groups = skillGroups(catalog?.skills ?? []);

  const isSavedInList = profiles.some((p) => p.id === activeProfile.id);
  const schemaWarningCount =
    syncStatus?.unmodeled_schema_warnings.length ?? catalog?.unmodeled_schema_warnings.length ?? 0;

  const handleTabKeyDown = (e: React.KeyboardEvent, idx: number) => {
    let nextIdx: number | null = null;
    if (e.key === "ArrowRight" || e.key === "ArrowDown") {
      nextIdx = (idx + 1) % WORKSPACE_NAV.length;
    } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
      nextIdx = (idx - 1 + WORKSPACE_NAV.length) % WORKSPACE_NAV.length;
    } else if (e.key === "Home") {
      nextIdx = 0;
    } else if (e.key === "End") {
      nextIdx = WORKSPACE_NAV.length - 1;
    }
    if (nextIdx !== null) {
      e.preventDefault();
      const nextTab = WORKSPACE_NAV[nextIdx].id;
      onSelectTab(nextTab);
      const nextEl =
        tabButtonRefs.current[nextTab] ?? document.getElementById(`workspace-tab-${nextTab}`);
      nextEl?.focus();
    }
  };

  if (collapsed) {
    return null;
  }

  const displayedWidth = previewSidebarWidth ?? clampSidebarWidth(sidebarWidth);

  return (
    <aside
      aria-label="Skill directory and character sidebar"
      style={{ width: `${displayedWidth}px` }}
      className="sticky top-0 flex h-[calc(100dvh-var(--foot))] shrink-0 flex-col border-r border-[var(--mi2-border)] bg-[var(--mi2-rail)]"
    >
      {/* Brand Crest */}
      <div className="flex h-12 shrink-0 items-center justify-between border-b border-[var(--mi2-border)] px-3.5">
        <div className="flex min-w-0 items-center gap-2.5">
          <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)]">
            <GameIcon
              iconUrl={getGameUiIcon(catalog, "mastery")}
              label="Melvor Idle 2"
              size={18}
              decorative
              className="mi2-sprite"
            />
          </div>
          <div className="min-w-0">
            <div className="truncate text-[13px] font-bold tracking-tight text-[var(--mi2-text)]">
              Melvor Idle 2
            </div>
            <div className="text-[10px] font-semibold tracking-wider text-[var(--mi2-gold)] uppercase leading-none">
              1:1 Calculator
            </div>
          </div>
        </div>
        <button
          type="button"
          onClick={onToggleCollapse}
          aria-label="Collapse sidebar"
          title="Collapse sidebar"
          className="rounded-md p-1.5 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
        >
          <PanelLeftClose className="h-4 w-4" aria-hidden="true" />
        </button>
      </div>

      {/* Primary Workspace Tabs */}
      <nav aria-label="Workspace" className="shrink-0 border-b border-[var(--mi2-border)] p-2">
        <div role="tablist" aria-orientation="vertical" className="space-y-0.5">
          {WORKSPACE_NAV.map((tab, idx) => {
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
                className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-[12.5px] font-semibold transition ${
                  selected
                    ? "border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] text-[#f5d388]"
                    : "border border-transparent text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
                }`}
              >
                <GameIcon
                  iconUrl={getGameUiIcon(catalog, tab.iconKey)}
                  label={tab.label}
                  size={18}
                  decorative
                  className="mi2-sprite"
                />
                <span className="truncate">{tab.label}</span>
              </button>
            );
          })}
        </div>
      </nav>

      {/* Scrollable Skill Directory */}
      <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2.5">
        <div className="mb-1.5 flex items-center justify-between px-2">
          <span className="text-[10px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
            Skill Directory
          </span>
          {catalog && (
            <span className="mi2-mono text-[10px] text-[var(--mi2-text-dim)]">
              {catalog.skills.length}
            </span>
          )}
        </div>

        {groups.length === 0 ? (
          <div className="px-2 py-3 text-[11px] text-[var(--mi2-text-dim)]">
            Sync Steam data to load all skills &amp; live icons.
          </div>
        ) : (
          <div className="space-y-2.5">
            {groups.map(({ label, skills }) => (
              <section key={label} className="space-y-0.5">
                <h3 className="mb-1 px-2 text-[10px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
                  {label}
                </h3>
                {skills.map((skill) => {
                  const level = activeProfile.skills[skill.id]?.level ?? 1;
                  const isSelected = activeTab === "calculator" && activeSkillId === skill.id;
                  return (
                    <button
                      key={skill.id}
                      type="button"
                      onClick={() => onSelectSkill(skill.id)}
                      className={`flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-[12px] transition ${
                        isSelected
                          ? "bg-[var(--mi2-surface-elevated)] text-[var(--mi2-text)] ring-1 ring-[var(--mi2-gold-border)]"
                          : "text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)]/75 hover:text-[var(--mi2-text)]"
                      }`}
                    >
                      <span className="flex min-w-0 items-center gap-2">
                        <GameIcon
                          iconUrl={skill.icon_url}
                          label={skill.display_name}
                          size={18}
                          decorative
                          className="mi2-sprite"
                        />
                        <span className="truncate font-medium">{skill.display_name}</span>
                      </span>
                      <span
                        className={`mi2-mono shrink-0 text-[11px] ${
                          isSelected
                            ? "font-semibold text-[var(--mi2-gold)]"
                            : "text-[var(--mi2-text-dim)]"
                        }`}
                      >
                        {level}
                      </span>
                    </button>
                  );
                })}
              </section>
            ))}
          </div>
        )}
      </div>

      {/* Bottom Character, AFK & Steam Footer */}
      <div className="shrink-0 space-y-2 border-t border-[var(--mi2-border)] bg-[var(--mi2-bg)]/60 p-2.5 text-xs">
        {/* Profile Selector */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between">
            <label
              htmlFor="global-profile-select"
              className="text-[10px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase"
            >
              Character Profile
            </label>
            {isSavedInList && (
              <button
                type="button"
                onClick={onOpenDeleteProfile}
                aria-label={`Delete profile ${activeProfile.name}`}
                title={`Delete profile ${activeProfile.name}`}
                className="rounded p-1 text-[var(--mi2-text-dim)] hover:bg-[var(--mi2-crimson-soft)] hover:text-[var(--mi2-crimson)]"
              >
                <Trash2 className="h-3 w-3" aria-hidden="true" />
              </button>
            )}
          </div>
          <select
            id="global-profile-select"
            value={activeProfile.id}
            onChange={(e) => onSelectProfile(e.target.value)}
            className="w-full rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-surface)] px-2.5 py-1.5 text-[12px] font-medium text-[var(--mi2-text)]"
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

          <div className="grid grid-cols-3 gap-1">
            <button
              type="button"
              disabled={savingProfile}
              onClick={() => void onSaveProfile().catch(() => {})}
              className={`inline-flex items-center justify-center gap-1 rounded-md px-2 py-1.5 text-[11px] font-semibold ${
                isProfileDirty
                  ? "mi2-btn-gold"
                  : "border border-[var(--mi2-border)] bg-[var(--mi2-surface)] text-[var(--mi2-text)] hover:bg-[var(--mi2-surface-hover)]"
              }`}
            >
              <Save className="h-3 w-3" aria-hidden="true" />
              <span>{savingProfile ? "Saving…" : isProfileDirty ? "Save*" : "Save"}</span>
            </button>

            <button
              type="button"
              onClick={onOpenCreateClone}
              aria-label="New or clone profile"
              className="inline-flex items-center justify-center gap-1 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-1.5 py-1.5 text-[11px] font-medium text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)]"
            >
              <CopyPlus className="h-3 w-3" aria-hidden="true" />
              <span className="truncate">Clone</span>
            </button>

            <button
              type="button"
              onClick={onOpenSaveImport}
              className="inline-flex items-center justify-center gap-1 rounded-md border border-[var(--mi2-emerald)]/30 bg-[var(--mi2-emerald-soft)] px-1.5 py-1.5 text-[11px] font-medium text-[var(--mi2-emerald)] hover:brightness-110"
            >
              <FileUp className="h-3 w-3" aria-hidden="true" />
              <span className="truncate">Import .sav</span>
            </button>
          </div>
        </div>

        {/* AFK Schedule Quick Button */}
        <button
          type="button"
          onClick={onOpenAfkSchedule}
          className="flex w-full items-center justify-between gap-1.5 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)] hover:text-[#f5d388]"
        >
          <span className="inline-flex min-w-0 items-center gap-1.5">
            <Clock className="h-3.5 w-3.5 shrink-0 text-[var(--mi2-gold)]" aria-hidden="true" />
            <span className="truncate tabular-nums">
              AFK:{" "}
              {formatAfkScheduleSummary(activeProfile.afk_schedule, activeProfile.offline_cap_hours)}
            </span>
          </span>
        </button>

        {/* Steam Sync Compact Footer */}
        <div className="flex items-center justify-between gap-1.5 pt-0.5">
          <div
            role="status"
            className="flex min-w-0 items-center gap-1.5 text-[10.5px] text-[var(--mi2-text-muted)] tabular-nums"
          >
            <span
              className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                syncing
                  ? "animate-pulse bg-[var(--mi2-gold)]"
                  : syncStatus?.synced
                    ? "bg-[var(--mi2-emerald)]"
                    : "bg-[var(--mi2-gold)]"
              }`}
              aria-hidden="true"
            />
            <span className="truncate">
              {syncing
                ? "Syncing…"
                : syncStatus?.synced
                  ? `${formatNumber(syncStatus.item_count)} items`
                  : "Not synced"}
            </span>
            {schemaWarningCount > 0 && (
              <span
                className="inline-flex items-center gap-0.5 text-[10px] text-[var(--mi2-gold)]"
                title={`${schemaWarningCount} unmodeled schema warning(s)`}
              >
                <AlertTriangle className="h-2.5 w-2.5" aria-hidden="true" />
                {schemaWarningCount}
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              disabled={syncing}
              onClick={() => void onSyncSteam().catch(() => {})}
              aria-label="Sync from Steam"
              title="Sync Steam game data & re-import latest .sav"
              className="inline-flex items-center gap-1 rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] px-2 py-1 text-[10.5px] font-medium text-[var(--mi2-text)] hover:border-[var(--mi2-gold-border)] disabled:opacity-50"
            >
              <RefreshCw
                className={`h-3 w-3 ${syncing ? "animate-spin" : ""}`}
                aria-hidden="true"
              />
              <span>Sync</span>
            </button>
            <button
              type="button"
              disabled={syncing}
              onClick={onOpenSteamFolder}
              aria-label="Choose Steam folder"
              title="Choose Steam folder"
              className="rounded-md border border-[var(--mi2-border)] bg-[var(--mi2-surface)] p-1 text-[var(--mi2-text-muted)] hover:bg-[var(--mi2-surface-hover)] hover:text-[var(--mi2-text)] disabled:opacity-50"
            >
              <FolderSearch className="h-3 w-3" aria-hidden="true" />
            </button>
          </div>
        </div>
      </div>
      {onChangeSidebarWidth && (
        <div
          role="separator"
          tabIndex={0}
          aria-orientation="vertical"
          aria-label="Resize sidebar width"
          aria-valuemin={SIDEBAR_WIDTH_MIN}
          aria-valuemax={SIDEBAR_WIDTH_MAX}
          aria-valuenow={displayedWidth}
          title="Drag to resize sidebar (double-click to reset)"
          onPointerDown={handleResizePointerDown}
          onDoubleClick={() => onChangeSidebarWidth(SIDEBAR_WIDTH_DEFAULT)}
          onKeyDown={(e) => {
            if (e.key === "ArrowLeft") {
              e.preventDefault();
              onChangeSidebarWidth(clampSidebarWidth(sidebarWidth - 16));
            } else if (e.key === "ArrowRight") {
              e.preventDefault();
              onChangeSidebarWidth(clampSidebarWidth(sidebarWidth + 16));
            } else if (e.key === "Home") {
              e.preventDefault();
              onChangeSidebarWidth(SIDEBAR_WIDTH_MIN);
            } else if (e.key === "End") {
              e.preventDefault();
              onChangeSidebarWidth(SIDEBAR_WIDTH_MAX);
            } else if (e.key === "0") {
              e.preventDefault();
              onChangeSidebarWidth(SIDEBAR_WIDTH_DEFAULT);
            }
          }}
          className={`group absolute inset-y-0 -right-1.5 z-40 w-3 cursor-col-resize select-none focus-visible:outline-none ${
            resizingSidebar ? "bg-[var(--mi2-gold)]/20" : ""
          }`}
        >
          <span
            aria-hidden="true"
            className={`absolute inset-y-0 left-1/2 w-[2px] -translate-x-1/2 transition-colors ${
              resizingSidebar
                ? "bg-[var(--mi2-gold)]"
                : "bg-transparent group-hover:bg-[var(--mi2-gold)]/65 group-focus-visible:bg-[var(--mi2-gold)]"
            }`}
          />
        </div>
      )}
    </aside>
  );
}
