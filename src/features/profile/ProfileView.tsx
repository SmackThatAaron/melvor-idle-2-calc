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

import { formatCompact, formatNumber } from "../../lib/format";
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
    profile.owned_pool.currencies["MelvorBase:GP"] ??
    profile.owned_pool.currencies["MelvorBase:GoldPieces"] ??
    0;
  const slayerCoins = profile.owned_pool.currencies["MelvorBase:SlayerCoins"] ?? 0;
  const schemaWarnings =
    catalog?.unmodeled_schema_warnings ?? syncStatus?.unmodeled_schema_warnings ?? [];

  if (!catalog) {
    return (
      <div className="mx-auto max-w-2xl rounded-xl border border-slate-800 bg-slate-900/70 p-8 text-center">
        <Sparkles className="mx-auto mb-3 h-8 w-8 text-amber-400" aria-hidden="true" />
        <h1 className="text-lg font-bold text-slate-100">Sync Melvor Idle 2 Game Data</h1>
        <p className="mt-2 text-xs text-slate-400">
          {syncStatus?.message ||
            "Connect your local Melvor Idle 2 Steam installation to extract live items, skills, recipes, enemies, and icons."}
        </p>
        <div className="mt-5 flex justify-center gap-3">
          <button
            type="button"
            onClick={() => void onSyncSteam().catch(() => {})}
            className="inline-flex items-center gap-2 rounded-md bg-amber-500 px-4 py-2 text-xs font-semibold text-slate-950 hover:bg-amber-400"
          >
            <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
            Sync from Steam
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-4">
      {/* Top Profile Identity & Persistence Strip */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-slate-800 bg-slate-900/70 px-4 py-3">
        <div className="flex flex-wrap items-center gap-4">
          <div className="flex items-center gap-2">
            <label htmlFor="profile-display-name" className="text-xs font-medium text-slate-400">
              Profile Name
            </label>
            <input
              id="profile-display-name"
              type="text"
              value={profile.name}
              onChange={(e) => onChangeProfile({ ...profile, name: e.target.value })}
              className="w-48 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1 text-sm font-semibold text-slate-100"
            />
          </div>

          <div className="flex flex-wrap items-center gap-3 text-xs text-slate-300 tabular-nums">
            <span className="rounded bg-slate-800 px-2 py-1">
              Total Lv <strong className="text-amber-300">{formatNumber(totalLevel)}</strong>
            </span>
            <span className="rounded bg-slate-800 px-2 py-1">
              GP <strong className="text-emerald-300">{formatCompact(gp)}</strong>
            </span>
            <span className="rounded bg-slate-800 px-2 py-1">
              Slayer Coins <strong className="text-sky-300">{formatCompact(slayerCoins)}</strong>
            </span>
            <span className="rounded bg-slate-800 px-2 py-1">
              Owned Gear{" "}
              <strong className="text-slate-100">{profile.owned_pool.owned_items.length}</strong>
            </span>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {schemaWarnings.length > 0 && (
            <button
              type="button"
              aria-expanded={showWarnings}
              onClick={() => setShowWarnings((w) => !w)}
              className="inline-flex items-center gap-1.5 rounded-md border border-amber-500/40 bg-amber-500/10 px-2.5 py-1.5 text-xs font-medium text-amber-200 hover:bg-amber-500/20"
            >
              <AlertTriangle className="h-3.5 w-3.5" aria-hidden="true" />
              {schemaWarnings.length} Schema Warning{schemaWarnings.length === 1 ? "" : "s"}
            </button>
          )}

          <button
            type="button"
            onClick={onOpenSaveImport}
            className="inline-flex items-center gap-1.5 rounded-md border border-emerald-500/35 bg-emerald-500/10 px-3 py-1.5 text-xs font-semibold text-emerald-300 hover:bg-emerald-500/20"
          >
            <FileUp className="h-3.5 w-3.5" aria-hidden="true" />
            Import .sav
          </button>

          <button
            type="button"
            disabled={saving}
            onClick={() => void onSaveProfile(profile).catch(() => {})}
            className={`inline-flex items-center gap-1.5 rounded-md px-3.5 py-1.5 text-xs font-semibold transition ${
              isDirty
                ? "bg-amber-500 text-slate-950 hover:bg-amber-400"
                : "border border-slate-700 bg-slate-800 text-slate-200 hover:bg-slate-700"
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
