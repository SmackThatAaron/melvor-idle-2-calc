import { getVersion } from "@tauri-apps/api/app";
import { relaunch } from "@tauri-apps/plugin-process";
import { check, type DownloadEvent, type Update } from "@tauri-apps/plugin-updater";

import {
  fetchRemoteChangelog,
  getReleaseNotesSince,
  type ReleaseNoteEntry,
} from "./changelog";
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
  | { status: "error"; currentVersion: string; message: string };

let pendingUpdateHandle: Update | null = null;

export async function getInstalledAppVersion(): Promise<string> {
  if (!isTauriRuntime()) return "0.1.0";
  try {
    return await getVersion();
  } catch {
    return "0.1.0";
  }
}

export async function checkForOtaUpdate(): Promise<AppUpdateState> {
  const currentVersion = await getInstalledAppVersion();
  if (!isTauriRuntime()) {
    return {
      status: "up-to-date",
      currentVersion,
      checkedAtMs: Date.now(),
    };
  }

  try {
    const update = await check({ timeout: 10_000 });
    if (pendingUpdateHandle && pendingUpdateHandle !== update) {
      void pendingUpdateHandle.close().catch(() => {});
      pendingUpdateHandle = null;
    }
    if (!update) {
      return {
        status: "up-to-date",
        currentVersion,
        checkedAtMs: Date.now(),
      };
    }
    pendingUpdateHandle = update;
    const resolvedCurrent = update.currentVersion || currentVersion;
    const remoteChangelog = await fetchRemoteChangelog();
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
    const raw = err instanceof Error ? err.message : String(err);
    return {
      status: "error",
      currentVersion,
      message: raw,
    };
  }
}

export async function downloadAndInstallOtaUpdate(
  onProgress: (state: AppUpdateState) => void,
): Promise<AppUpdateState> {
  const currentVersion = await getInstalledAppVersion();
  if (!isTauriRuntime()) {
    return {
      status: "error",
      currentVersion,
      message: "OTA updates are only available in the desktop app.",
    };
  }

  try {
    let update = pendingUpdateHandle;
    if (!update) {
      update = await check({ timeout: 10_000 });
      pendingUpdateHandle = update;
    }
    if (!update) {
      return {
        status: "up-to-date",
        currentVersion,
        checkedAtMs: Date.now(),
      };
    }

    const targetVersion = update.version;
    let totalBytes: number | null = null;
    let downloadedBytes = 0;

    onProgress({
      status: "downloading",
      currentVersion,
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
          currentVersion,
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
          currentVersion,
          version: targetVersion,
          percent,
          downloadedBytes,
          totalBytes,
        });
      } else if (event.event === "Finished") {
        onProgress({
          status: "installing",
          currentVersion,
          version: targetVersion,
        });
      }
    });

    pendingUpdateHandle = null;
    onProgress({
      status: "installing",
      currentVersion,
      version: targetVersion,
    });
    await relaunch();
    return {
      status: "installing",
      currentVersion,
      version: targetVersion,
    };
  } catch (err) {
    const raw = err instanceof Error ? err.message : String(err);
    const friendly =
      raw.toLowerCase().includes("appimage") || raw.toLowerCase().includes("env var")
        ? "Launch via the installed AppImage shortcut to apply in-place OTA updates."
        : raw;
    return {
      status: "error",
      currentVersion,
      message: friendly,
    };
  }
}
