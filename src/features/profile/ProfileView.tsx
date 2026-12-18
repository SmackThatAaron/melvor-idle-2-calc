import {
  AlertTriangle,
  Backpack,
  FileUp,
  RefreshCw,
  Save,
  ShieldCheck,
  Sparkles,
} from "lucide-react";
import { useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatCompact, formatNumber } from "../../lib/format";
import { getGameUiIcon } from "../../lib/gameIcons";
import type { CatalogIndexDto, PlayerProfile, SyncStatusDto } from "../../lib/types";
import { LoadoutBuilder } from "./LoadoutBuilder";
import { OwnedItemsPanel } from "./OwnedItemsPanel";
import { UnlocksPanel } from "./UnlocksPanel";

export interface ProfileViewProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  isDirty: boolean;
  saving: boolean;
  previewLocked: boolean;
  syncStatus: SyncStatusDto | null;
  onChangeProfile: (next: PlayerProfile) => void;
  onSaveProfile: (profile: PlayerProfile) => Promise<void>;
  onOpenSaveImport: () => void;
  onSyncSteam: () => Promise<void>;
}

type ProfileSubTab = "unlocks" | "owned" | "loadouts";

export function ProfileView({
  catalog,
  profile,
  isDirty,
  saving,
  previewLocked,
  syncStatus,
  onChangeProfile,
  onSaveProfile,
  onOpenSaveImport,
  onSyncSteam,
}: ProfileViewProps) {
  const [subTab, setSubTab] = useState<ProfileSubTab>("unlocks");
  const [showWarnings, setShowWarnings] = useState(false);

  const totalLevel =
    Object.keys(profile.skills).length > 0
      ? Object.values(profile.skills).reduce((sum, s) => sum + (s?.level ?? 0), 0)
      : (catalog?.skills ?? []).reduce(
          (sum, s) => sum + (s.id === "MelvorBase:Hitpoints" ? 10 : 1),
          0,
        );
  const gp =
    profile.owned_pool.currencies["MelvorBase:GoldPieces"] ||
    profile.owned_pool.currencies["MelvorBase:GP"] ||
    0;
  const slayerCoins = profile.owned_pool.currencies["MelvorBase:SlayerCoins"] ?? 0;
  const schemaWarnings =
    catalog?.unmodeled_schema_warnings ?? syncStatus?.unmodeled_schema_warnings ?? [];

  if (!catalog) {
    return (
      <div className="mi2-card mx-auto max-w-2xl p-8 text-center">
        <Sparkles className="mx-auto mb-3 h-8 w-8 text-[var(--mi2-gold)]" aria-hidden="true" />
        <h1 className="text-lg font-bold text-[var(--mi2-text)]">Sync Melvor Idle 2 Game Data</h1>
        <p className="mt-2 text-xs text-[var(--mi2-text-muted)]">
          {syncStatus?.message ||
            "Connect your local Melvor Idle 2 Steam installation to extract live items, skills, recipes, enemies, and icons."}
        </p>
        <div className="mt-5 flex justify-center gap-3">
          <button
            type="button"
            onClick={() => void onSyncSteam().catch(() => {})}
            className="mi2-btn-gold inline-flex items-center gap-2 rounded-lg px-4 py-2 text-xs font-semibold"
          >
            <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
            Sync from Steam
          </button>
        </div>
      </div>
    );
  }

  const gpIconUrl = getGameUiIcon(catalog, "gp");
  const bankIconUrl = getGameUiIcon(catalog, "bank");

  return (
    <div className="space-y-4">
      {/* Top Profile Identity & Persistence Strip */}
      <div className="mi2-card flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <div className="flex flex-wrap items-center gap-4">
          <div className="flex items-center gap-2">
            <label htmlFor="profile-display-name" className="text-xs font-medium text-[var(--mi2-text-muted)]">
              Profile Name
            </label>
            <input
              id="profile-display-name"
              type="text"
              value={profile.name}
              onChange={(e) => onChangeProfile({ ...profile, name: e.target.value })}
              className="w-48 rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1 text-sm font-semibold text-[var(--mi2-text)]"
            />
          </div>

          <div className="mi2-mono flex flex-wrap items-center gap-2 text-xs text-[var(--mi2-text-muted)]">
            <span className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/80 px-2.5 py-1">
              Total Lv <strong className="text-[var(--mi2-gold)]">{formatNumber(totalLevel)}</strong>
            </span>
            <span className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/80 px-2.5 py-1">
              {gpIconUrl && (
                <GameIcon iconUrl={gpIconUrl} label="GP" size={14} decorative className="mi2-sprite" />
              )}
              GP <strong className="text-[var(--mi2-emerald)]">{formatCompact(gp)}</strong>
            </span>
            <span className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/80 px-2.5 py-1">
              Slayer Coins <strong className="text-[var(--mi2-sky)]">{formatCompact(slayerCoins)}</strong>
            </span>
            <span className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/80 px-2.5 py-1">
              {bankIconUrl && (
                <GameIcon iconUrl={bankIconUrl} label="Bank" size={14} decorative className="mi2-sprite" />
              )}
              Owned Gear{" "}
              <strong className="text-[var(--mi2-text)]">{profile.owned_pool.owned_items.length}</strong>
            </span>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {schemaWarnings.length > 0 && (
            <button
              type="button"
              aria-expanded={showWarnings}
              onClick={() => setShowWarnings((w) => !w)}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2.5 py-1.5 text-xs font-medium text-[#f5d388] hover:brightness-110"
            >
              <AlertTriangle className="h-3.5 w-3.5" aria-hidden="true" />
              {schemaWarnings.length} Schema Warning{schemaWarnings.length === 1 ? "" : "s"}
            </button>
          )}

          <button
            type="button"
            onClick={onOpenSaveImport}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-emerald)]/35 bg-[var(--mi2-emerald-soft)] px-3 py-1.5 text-xs font-semibold text-[var(--mi2-emerald)] hover:brightness-110"
          >
            <FileUp className="h-3.5 w-3.5" aria-hidden="true" />
            Import .sav
          </button>

          <button
            type="button"
            disabled={saving}
            onClick={() => void onSaveProfile(profile).catch(() => {})}
            className={`inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 text-xs font-semibold transition ${
              isDirty
                ? "mi2-btn-gold"
                : "border border-[var(--mi2-border)] bg-[var(--mi2-surface-elevated)] text-[var(--mi2-text)] hover:bg-[var(--mi2-surface-hover)]"
            }`}
          >
            <Save className="h-3.5 w-3.5" aria-hidden="true" />
            {saving ? "Saving…" : isDirty ? "Save Profile*" : "Save Profile"}
          </button>
        </div>
      </div>

      {showWarnings && schemaWarnings.length > 0 && (
        <div
          role="region"
          aria-label="Unmodeled schema warnings"
          className="rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-xs text-amber-200"
        >
          <div className="mb-1.5 font-semibold">
            Unmodeled Patch Schema Warnings ({schemaWarnings.length})
          </div>
          <ul className="max-h-40 list-disc space-y-1 overflow-y-auto pl-5">
            {schemaWarnings.map((w, idx) => (
              <li key={idx}>
                <code className="text-amber-100">{w.kind}</code> at{" "}
                <code className="text-amber-100">{w.path}</code>: {w.detail}
              </li>
            ))}
          </ul>
        </div>
      )}

      {/* Sub-Tabs */}
      <div
        role="tablist"
        aria-label="Profile sections"
        className="flex flex-wrap gap-1.5 border-b border-slate-800 pb-2"
      >
        <button
          type="button"
          role="tab"
          aria-selected={subTab === "unlocks"}
          onClick={() => setSubTab("unlocks")}
          className={`inline-flex items-center gap-1.5 rounded-md px-3.5 py-2 text-xs font-semibold transition ${
            subTab === "unlocks"
              ? "bg-slate-800 text-amber-200 ring-1 ring-amber-500/50"
              : "text-slate-400 hover:bg-slate-900 hover:text-slate-100"
          }`}
        >
          <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
          Unlocks &amp; Progression
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={subTab === "owned"}
          onClick={() => setSubTab("owned")}
          className={`inline-flex items-center gap-1.5 rounded-md px-3.5 py-2 text-xs font-semibold transition ${
            subTab === "owned"
              ? "bg-slate-800 text-amber-200 ring-1 ring-amber-500/50"
              : "text-slate-400 hover:bg-slate-900 hover:text-slate-100"
          }`}
        >
          <Backpack className="h-3.5 w-3.5" aria-hidden="true" />
          Owned Items &amp; Consumables
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={subTab === "loadouts"}
          onClick={() => setSubTab("loadouts")}
          className={`inline-flex items-center gap-1.5 rounded-md px-3.5 py-2 text-xs font-semibold transition ${
            subTab === "loadouts"
              ? "bg-slate-800 text-amber-200 ring-1 ring-amber-500/50"
              : "text-slate-400 hover:bg-slate-900 hover:text-slate-100"
          }`}
        >
          <ShieldCheck className="h-3.5 w-3.5" aria-hidden="true" />
          Loadout Builder
        </button>
      </div>

      {/* Active Sub-Tab Body */}
      <div role="tabpanel">
        {subTab === "unlocks" && (
          <UnlocksPanel
            catalog={catalog}
            profile={profile}
            previewLocked={previewLocked}
            onChangeProfile={onChangeProfile}
          />
        )}

        {subTab === "owned" && (
          <OwnedItemsPanel
            catalog={catalog}
            profile={profile}
            onChangeProfile={onChangeProfile}
          />
        )}

        {subTab === "loadouts" && (
          <LoadoutBuilder
            catalog={catalog}
            profile={profile}
            previewLocked={previewLocked}
            onChangeProfile={onChangeProfile}
          />
        )}
      </div>
    </div>
  );
}
