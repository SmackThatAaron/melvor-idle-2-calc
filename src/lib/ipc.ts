import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open as openNativeDialog } from "@tauri-apps/plugin-dialog";

import { normalizeLiveSkillLevels } from "./types";
import type {
  AfkScheduleOptimizeRequest,
  AfkScheduleReport,
  AlternativePreview,
  AutoEquipRequest,
  AutoEquipResult,
  CancelSimDto,
  CatalogIndexDto,
  ChainRequest,
  CombatLabReport,
  CombatLabRequest,
  DiscoveredSave,
  JobStartedDto,
  MasteryProgressPayload,
  MasteryRushReport,
  MasteryRushRequest,
  PlayerProfile,
  PrewarmProgressPayload,
  ProfileSummary,
  QuestProgressionReport,
  QuestProgressionRequest,
  RankingRequest,
  RankingsBatchPayload,
  RankingsCompletePayload,
  SaveImportDto,
  SeedCatalogEntry,
  SeedFinderReport,
  SeedFinderRequest,
  SimChannel,
  SimCompletePayload,
  SimErrorPayload,
  SimProgressPayload,
  SimStage1Payload,
  SkillRankingRow,
  SteamInstallDto,
  SyncStatusDto,
  ThievingSafetyAdvisory,
  UpgradeRoiReport,
  UpgradeRoiRequest,
} from "./types";

export const IPC_EVENTS = {
  SIM_STAGE1: "sim:stage1",
  SIM_PROGRESS: "sim:progress",
  SIM_COMPLETE: "sim:complete",
  SIM_ERROR: "sim:error",
  RANKINGS_BATCH: "rankings:batch",
  RANKINGS_COMPLETE: "rankings:complete",
  RANKINGS_ERROR: "rankings:error",
  PREWARM_PROGRESS: "prewarm:progress",
  MASTERY_PROGRESS: "mastery:progress",
  PLANNER_PROGRESS: "planner:progress",
  PLANNER_PREVIEW: "planner:preview",
  SYNC_STATUS: "sync:status",
} as const;

export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

// ==================== Steam & Catalog Commands ====================

export function detectSteamInstall(
  customPath?: string | null,
): Promise<SteamInstallDto | null> {
  return invoke<SteamInstallDto | null>("detect_steam_install", {
    custom_path: customPath ?? null,
  });
}

export function getSyncStatus(): Promise<SyncStatusDto> {
  return invoke<SyncStatusDto>("get_sync_status", {});
}

export function syncSteamData(customPath?: string | null): Promise<SyncStatusDto> {
  return invoke<SyncStatusDto>("sync_steam_data", {
    custom_path: customPath ?? null,
  });
}

export function getCatalogIndex(): Promise<CatalogIndexDto> {
  return invoke<CatalogIndexDto>("get_catalog_index", {});
}

// ==================== Profile & Save Import Commands ====================

export function listProfiles(): Promise<ProfileSummary[]> {
  return invoke<ProfileSummary[]>("list_profiles", {});
}

export function loadProfile(profileId: string): Promise<PlayerProfile> {
  return invoke<PlayerProfile>("load_profile", { profile_id: profileId }).then(normalizeLiveSkillLevels);
}

// Keep per-profile saves and deletes strictly ordered so queued writes never
// race with or resurrect a deleted profile.
const pendingProfileOps = new Map<string, Promise<unknown>>();
const profileDeleteGen = new Map<string, number>();

function enqueueProfileOp<T>(profileId: string, op: () => Promise<T>): Promise<T> {
  const previous = pendingProfileOps.get(profileId);
  const pending = previous ? previous.then(op, op) : op();
  pendingProfileOps.set(profileId, pending);
  const release = () => {
    if (pendingProfileOps.get(profileId) === pending) {
      pendingProfileOps.delete(profileId);
    }
  };
  void pending.then(release, release);
  return pending;
}

export function saveProfile(profile: PlayerProfile, stillCurrent?: () => boolean): Promise<ProfileSummary> {
  const gen = profileDeleteGen.get(profile.id) ?? 0;
  return enqueueProfileOp(profile.id, async () => {
    if ((profileDeleteGen.get(profile.id) ?? 0) !== gen) {
      throw new Error("Superseded save");
    }
    if (stillCurrent && !stillCurrent()) throw new Error("Superseded save");
    return invoke<ProfileSummary>("save_profile", { profile });
  });
}

export function cloneProfile(
  sourceId: string,
  newId: string,
  newName: string,
): Promise<PlayerProfile> {
  return invoke<PlayerProfile>("clone_profile", {
    source_id: sourceId,
    new_id: newId,
    new_name: newName,
  }).then(normalizeLiveSkillLevels);
}

export function deleteProfile(profileId: string): Promise<void> {
  profileDeleteGen.set(profileId, (profileDeleteGen.get(profileId) ?? 0) + 1);
  return enqueueProfileOp(profileId, () =>
    invoke<void>("delete_profile", { profile_id: profileId }),
  );
}

export function discoverLocalSaves(): Promise<DiscoveredSave[]> {
  return invoke<DiscoveredSave[]>("discover_local_saves", {});
}

export function importLocalSave(
  path: string,
  saveToProfiles = true,
): Promise<SaveImportDto> {
  return invoke<SaveImportDto>("import_local_save", {
    path,
    save_to_profiles: saveToProfiles,
  }).then((result) => ({ ...result, profile: normalizeLiveSkillLevels(result.profile) }));
}

// ==================== Simulation, Rankings & Optimizer Commands ====================

export function startChainSim(req: ChainRequest): Promise<JobStartedDto> {
  return invoke<JobStartedDto>("start_chain_sim", { req });
}

export function previewAlternatives(
  req: ChainRequest,
  nodePath: string[],
): Promise<AlternativePreview[]> {
  return invoke<AlternativePreview[]>("preview_alternatives", {
    req,
    node_path: nodePath,
  });
}

export function startSkillRankings(req: RankingRequest): Promise<JobStartedDto> {
  return invoke<JobStartedDto>("start_skill_rankings", { req });
}

export function evaluateUpgradeRoi(req: UpgradeRoiRequest): Promise<UpgradeRoiReport> {
  return invoke<UpgradeRoiReport>("evaluate_upgrade_roi", { req });
}

export function prewarmSkillRankings(req: RankingRequest): Promise<SkillRankingRow[]> {
  return invoke<SkillRankingRow[]>("prewarm_skill_rankings", { req });
}

export function prewarmUpgradeRoi(req: UpgradeRoiRequest): Promise<UpgradeRoiReport> {
  return invoke<UpgradeRoiReport>("prewarm_upgrade_roi", { req });
}

export function prewarmMasteryRush(req: MasteryRushRequest): Promise<MasteryRushReport> {
  return invoke<MasteryRushReport>("prewarm_mastery_rush", { req });
}

export function runAutoEquip(req: AutoEquipRequest): Promise<AutoEquipResult> {
  return invoke<AutoEquipResult>("run_auto_equip", { req });
}

export function runCombatLab(req: CombatLabRequest): Promise<CombatLabReport> {
  return invoke<CombatLabReport>("run_combat_lab", { req });
}

export function optimizeAfkSchedule(
  req: AfkScheduleOptimizeRequest,
): Promise<AfkScheduleReport> {
  return invoke<AfkScheduleReport>("optimize_afk_schedule", { req });
}

export function cancelSim(channel: SimChannel): Promise<CancelSimDto> {
  return invoke<CancelSimDto>("cancel_sim", { channel });
}

// ==================== Native File / Folder Pickers ====================

export async function pickSteamDirectory(): Promise<string | null> {
  const selected = await openNativeDialog({
    directory: true,
    multiple: false,
    title: "Select Melvor Idle 2 Steam Install Folder",
  });
  if (typeof selected === "string" && selected.trim()) {
    return selected;
  }
  return null;
}

export async function pickSaveFile(): Promise<string | null> {
  const selected = await openNativeDialog({
    directory: false,
    multiple: false,
    title: "Select Melvor Idle 2 Save File (.sav)",
    filters: [
      {
        name: "Melvor Idle 2 Save",
        extensions: ["sav", "bak"],
      },
    ],
  });
  if (typeof selected === "string" && selected.trim()) {
    return selected;
  }
  return null;
}

// ==================== Streaming Event Subscriptions ====================

async function safeListen<T>(
  eventName: string,
  handler: (payload: T) => void,
): Promise<UnlistenFn> {
  try {
    return await listen<T>(eventName, (event) => handler(event.payload));
  } catch {
    return () => {};
  }
}

export function onSyncStatus(
  handler: (payload: SyncStatusDto) => void,
): Promise<UnlistenFn> {
  return safeListen<SyncStatusDto>(IPC_EVENTS.SYNC_STATUS, handler);
}

export function onSimStage1(
  handler: (payload: SimStage1Payload) => void,
): Promise<UnlistenFn> {
  return safeListen<SimStage1Payload>(IPC_EVENTS.SIM_STAGE1, handler);
}

export function onSimProgress(
  handler: (payload: SimProgressPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<SimProgressPayload>(IPC_EVENTS.SIM_PROGRESS, handler);
}

export function onSimComplete(
  handler: (payload: SimCompletePayload) => void,
): Promise<UnlistenFn> {
  return safeListen<SimCompletePayload>(IPC_EVENTS.SIM_COMPLETE, handler);
}

export function onSimError(
  handler: (payload: SimErrorPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<SimErrorPayload>(IPC_EVENTS.SIM_ERROR, handler);
}

export function onRankingsBatch(
  handler: (payload: RankingsBatchPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<RankingsBatchPayload>(IPC_EVENTS.RANKINGS_BATCH, handler);
}

export function onRankingsComplete(
  handler: (payload: RankingsCompletePayload) => void,
): Promise<UnlistenFn> {
  return safeListen<RankingsCompletePayload>(
    IPC_EVENTS.RANKINGS_COMPLETE,
    handler,
  );
}

export function onRankingsError(
  handler: (payload: SimErrorPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<SimErrorPayload>(IPC_EVENTS.RANKINGS_ERROR, handler);
}

export function onPrewarmProgress(
  handler: (payload: PrewarmProgressPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<PrewarmProgressPayload>(IPC_EVENTS.PREWARM_PROGRESS, handler);
}

export function onMasteryProgress(
  handler: (payload: MasteryProgressPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<MasteryProgressPayload>(IPC_EVENTS.MASTERY_PROGRESS, handler);
}

export function setWebviewZoom(scale: number): Promise<number> {
  return invoke<number>("set_webview_zoom", { scale });
}

export function planMasteryRush(req: MasteryRushRequest): Promise<MasteryRushReport> {
  return invoke<MasteryRushReport>("plan_mastery_rush", { req });
}

export function planQuestProgression(
  req: QuestProgressionRequest,
): Promise<QuestProgressionReport> {
  return invoke<QuestProgressionReport>("plan_quest_progression", { req });
}

export function prewarmQuestProgression(
  req: QuestProgressionRequest,
): Promise<QuestProgressionReport> {
  return invoke<QuestProgressionReport>("prewarm_quest_progression", { req });
}

export function listFarmingSeeds(profile: PlayerProfile): Promise<SeedCatalogEntry[]> {
  return invoke<SeedCatalogEntry[]>("list_farming_seeds", { profile });
}

export function planSeedFinder(req: SeedFinderRequest): Promise<SeedFinderReport> {
  return invoke<SeedFinderReport>("plan_seed_finder", { req });
}

export function getThievingAdvisories(
  profile: PlayerProfile,
  minSuccessChance?: number | null,
): Promise<Record<string, ThievingSafetyAdvisory>> {
  return invoke<Record<string, ThievingSafetyAdvisory>>("get_thieving_advisories", {
    profile,
    min_success_chance: minSuccessChance ?? 0,
  });
}

// ==================== Persistent Disk Simulation Cache Commands ====================

export function loadSimCacheBucket(bucket: string): Promise<string | null> {
  return invoke<string | null>("load_sim_cache_bucket", { bucket });
}

export function saveSimCacheBucket(bucket: string, payload: string): Promise<void> {
  return invoke<void>("save_sim_cache_bucket", { bucket, payload });
}

export function deleteSimCacheBucket(bucket: string): Promise<void> {
  return invoke<void>("delete_sim_cache_bucket", { bucket });
}

export function clearNativeSimCache(): Promise<void> {
  return invoke<void>("clear_native_sim_cache");
}

export function clearNativeSimCacheForProfile(profileId: string): Promise<void> {
  return invoke<void>("clear_native_sim_cache_for_profile", { profile_id: profileId });
}

export function planRoute(
  req: import("./planner").PlannerRequest,
  background = false,
  requestId?: string | null,
) {
  const args: Record<string, unknown> = { req, background };
  if (requestId != null) {
    args.request_id = requestId;
  }
  return invoke<import("./planner").PlannerReport>("plan_route", args);
}

export function onPlannerProgress(
  handler: (payload: import("./planner").PlannerProgressPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<import("./planner").PlannerProgressPayload>(
    IPC_EVENTS.PLANNER_PROGRESS,
    handler,
  );
}

export function onPlannerPreview(
  handler: (payload: import("./planner").PlannerPreviewPayload) => void,
): Promise<UnlistenFn> {
  return safeListen<import("./planner").PlannerPreviewPayload>(
    IPC_EVENTS.PLANNER_PREVIEW,
    handler,
  );
}
