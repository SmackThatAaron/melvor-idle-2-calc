import { version as bundledVersion } from "../../package.json";
import { getVersion } from "@tauri-apps/api/app";
import { relaunch } from "@tauri-apps/plugin-process";
import { check, type DownloadEvent, type Update } from "@tauri-apps/plugin-updater";

import { fetchRemoteChangelog, getReleaseNotesSince, type ReleaseNoteEntry } from "./changelog";
import { isTauriRuntime } from "./ipc";

export const OTA_UPDATE_SERVER_LABEL = "melvor.ardynt.net";

export type AppUpdateState =
  | { status: "idle"; currentVersion: string }
  | { status: "checking"; currentVersion: string }
  | { status: "up-to-date"; currentVersion: string; checkedAtMs: number }
  | {
      status: "available";
      currentVersion: string;
      version: string;
      notes: string | null;
      pubDate: string | null;
      releaseNotes: ReleaseNoteEntry[];
    }
  | {
      status: "downloading";
      currentVersion: string;
      version: string;
      percent: number;
      downloadedBytes: number;
      totalBytes: number | null;
    }
  | { status: "installing"; currentVersion: string; version: string }
  | { status: "restarting"; currentVersion: string; version: string }
  | {
      status: "error";
      phase: "check" | "save" | "download" | "install" | "restart";
      currentVersion: string;
      version?: string;
      message: string;
    };

let pendingUpdateHandle: Update | null = null;
let isInstalling = false;
let checkSeq = 0;

export async function getInstalledAppVersion(): Promise<string> {
  if (!isTauriRuntime()) return bundledVersion;
  try {
    return await getVersion();
  } catch {
    return bundledVersion;
  }
}

export async function checkForOtaUpdate(): Promise<AppUpdateState> {
  const currentVersion = await getInstalledAppVersion();
  if (!isTauriRuntime()) {
    return {
      status: "error",
      phase: "check",
      currentVersion,
      message: "Check for updates in the desktop app.",
    };
  }

  if (isInstalling) {
    return {
      status: "error",
      phase: "check",
      currentVersion,
      message: "An update is already being installed.",
    };
  }

  const seq = ++checkSeq;
  let update: Update | null = null;
  try {
    update = await check({ timeout: 10_000 });
    if (isInstalling || seq !== checkSeq) {
      if (update && update !== pendingUpdateHandle) {
        void update.close().catch(() => {});
      }
      return {
        status: "error",
        phase: "check",
        currentVersion,
        message: isInstalling
          ? "An update is already being installed."
          : "Update check was superseded by a newer check.",
      };
    }
    if (!update) {
      if (pendingUpdateHandle) {
        void pendingUpdateHandle.close().catch(() => {});
        pendingUpdateHandle = null;
      }
      return {
        status: "up-to-date",
        currentVersion,
        checkedAtMs: Date.now(),
      };
    }
    const resolvedCurrent = update.currentVersion || currentVersion;
    const remoteChangelog = await fetchRemoteChangelog();
    if (isInstalling || seq !== checkSeq) {
      if (update !== pendingUpdateHandle) {
        void update.close().catch(() => {});
      }
      return {
        status: "error",
        phase: "check",
        currentVersion: resolvedCurrent,
        message: isInstalling
          ? "An update is already being installed."
          : "Update check was superseded by a newer check.",
      };
    }
    if (pendingUpdateHandle && pendingUpdateHandle !== update) {
      void pendingUpdateHandle.close().catch(() => {});
    }
    pendingUpdateHandle = update;
    const releaseNotes = getReleaseNotesSince(
      resolvedCurrent,
      update.version,
      remoteChangelog,
      update.body ?? null,
    );
    return {
      status: "available",
      currentVersion: resolvedCurrent,
      version: update.version,
      notes: update.body ?? null,
      pubDate: update.date ?? null,
      releaseNotes,
    };
  } catch (err) {
    if (update && update !== pendingUpdateHandle) {
      void update.close().catch(() => {});
    }
    const raw = err instanceof Error ? err.message : String(err);
    return {
      status: "error",
      phase: "check",
      currentVersion,
      message: raw,
    };
  }
}

export async function downloadAndInstallOtaUpdate(
  reviewedVersion: string,
  onProgress: (state: AppUpdateState) => void,
): Promise<AppUpdateState> {
  const currentVersion = await getInstalledAppVersion();
  if (!isTauriRuntime()) {
    return {
      status: "error",
      phase: "check",
      currentVersion,
      message: "OTA updates are only available in the desktop app.",
    };
  }

  if (isInstalling) {
    return {
      status: "error",
      phase: "install",
      version: reviewedVersion,
      currentVersion,
      message: "An update is already being installed.",
    };
  }

  // Only install the handle whose version was reviewed. A new check needs a fresh review.
  const update = pendingUpdateHandle;
  if (!update || update.version !== reviewedVersion) {
    return {
      status: "error",
      phase: "check",
      currentVersion,
      message: "Check for updates again to review the latest version.",
    };
  }
  const resolvedCurrent = update.currentVersion || currentVersion;
  let phase: "download" | "install" | "restart" = "download";
  isInstalling = true;
  try {
    const targetVersion = update.version;
    let totalBytes: number | null = null;
    let downloadedBytes = 0;

    onProgress({
      status: "downloading",
      currentVersion: resolvedCurrent,
      version: targetVersion,
      percent: 0,
      downloadedBytes: 0,
      totalBytes: null,
    });

    await update.downloadAndInstall((event: DownloadEvent) => {
      if (event.event === "Started") {
        totalBytes = event.data.contentLength ?? null;
        downloadedBytes = 0;
        onProgress({
          status: "downloading",
          currentVersion: resolvedCurrent,
          version: targetVersion,
          percent: 0,
          downloadedBytes: 0,
          totalBytes,
        });
      } else if (event.event === "Progress") {
        downloadedBytes += event.data.chunkLength;
        const percent =
          totalBytes && totalBytes > 0
            ? Math.min(100, Math.round((downloadedBytes / totalBytes) * 100))
            : 0;
        onProgress({
          status: "downloading",
          currentVersion: resolvedCurrent,
          version: targetVersion,
          percent,
          downloadedBytes,
          totalBytes,
        });
      } else if (event.event === "Finished") {
        phase = "install";
        onProgress({
          status: "installing",
          currentVersion: resolvedCurrent,
          version: targetVersion,
        });
      }
    });

    if (pendingUpdateHandle === update) {
      pendingUpdateHandle = null;
    }
    void update.close().catch(() => {});
    phase = "restart";
    onProgress({
      status: "restarting",
      currentVersion: resolvedCurrent,
      version: targetVersion,
    });
    await relaunch();
    const manualRestartFallback: AppUpdateState = {
      status: "error",
      phase: "restart",
      version: targetVersion,
      currentVersion: resolvedCurrent,
      message: `Update v${targetVersion} was installed, but automatic restart did not finish. Close and reopen the calculator to finish applying it.`,
    };
    onProgress(manualRestartFallback);
    return manualRestartFallback;
  } catch (err) {
    const raw = err instanceof Error ? err.message : String(err);
    const friendly =
      raw.toLowerCase().includes("appimage") || raw.toLowerCase().includes("env var")
        ? "Launch via the installed AppImage shortcut to apply in-place OTA updates."
        : raw;
    return {
      status: "error",
      phase,
      version: reviewedVersion,
      currentVersion: resolvedCurrent,
      message: friendly,
    };
  } finally {
    isInstalling = false;
  }
}
