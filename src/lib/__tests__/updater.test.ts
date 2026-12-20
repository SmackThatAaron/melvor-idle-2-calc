import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { checkForOtaUpdate, downloadAndInstallOtaUpdate, type AppUpdateState } from "../updater";

const { check, relaunch, downloadAndInstall } = vi.hoisted(() => ({
  check: vi.fn(),
  relaunch: vi.fn(),
  downloadAndInstall: vi.fn(),
}));
vi.mock("../ipc", () => ({ isTauriRuntime: () => true }));
vi.mock("@tauri-apps/api/app", () => ({ getVersion: async () => "0.1.8" }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch }));
vi.mock("@tauri-apps/plugin-updater", () => ({ check }));

describe("desktop update lifecycle", () => {
  afterEach(() => vi.unstubAllGlobals());
  beforeEach(() => {
    vi.resetAllMocks();
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("No connection")));
    check.mockResolvedValue({
      version: "0.1.10",
      currentVersion: "0.1.8",
      body: "New calculator",
      downloadAndInstall,
      close: async () => {},
    });
  });

  it("retains skipped releases and manifest notes when remote history is offline", async () => {
    const state = await checkForOtaUpdate();
    expect(state.status).toBe("available");
    if (state.status === "available")
      expect(state.releaseNotes.map((r) => r.version)).toEqual(["0.1.10", "0.1.9"]);
    expect(downloadAndInstall).not.toHaveBeenCalled();
    expect(await downloadAndInstallOtaUpdate("0.1.11", vi.fn())).toMatchObject({
      status: "error",
      phase: "check",
    });
    expect(downloadAndInstall).not.toHaveBeenCalled();
  });

  it("reports indeterminate and known lengths, then install and restart", async () => {
    await checkForOtaUpdate();
    const progress: AppUpdateState[] = [];
    downloadAndInstall.mockImplementation(async (emit) => {
      emit({ event: "Started", data: {} });
      emit({ event: "Progress", data: { chunkLength: 20 } });
      emit({ event: "Started", data: { contentLength: 100 } });
      emit({ event: "Progress", data: { chunkLength: 35 } });
      emit({ event: "Finished" });
    });
    await downloadAndInstallOtaUpdate("0.1.10", (s) => progress.push(s));
    expect(progress[2]).toMatchObject({ totalBytes: null, downloadedBytes: 20 });
    expect(progress[4]).toMatchObject({ percent: 35, totalBytes: 100 });
    expect(progress.slice(-2).map((s) => s.status)).toEqual(["installing", "restarting"]);
    expect(relaunch).toHaveBeenCalledTimes(1);
  });

  it("distinguishes network, download, installation and restart failures", async () => {
    check.mockRejectedValueOnce("Network error");
    expect(await checkForOtaUpdate()).toMatchObject({ status: "error", phase: "check" });
    await checkForOtaUpdate();
    downloadAndInstall.mockRejectedValueOnce("Transfer interrupted");
    expect(await downloadAndInstallOtaUpdate("0.1.10", vi.fn())).toMatchObject({ phase: "download" });
    downloadAndInstall.mockImplementationOnce(async (emit) => {
      emit({ event: "Finished" });
      throw new Error("AppImage unavailable");
    });
    expect(await downloadAndInstallOtaUpdate("0.1.10", vi.fn())).toMatchObject({
      phase: "install",
      message: expect.stringMatching(/installed AppImage/),
    });
    relaunch.mockRejectedValueOnce("Could not restart");
    expect(await downloadAndInstallOtaUpdate("0.1.10", vi.fn())).toMatchObject({ phase: "restart" });
    expect(relaunch).toHaveBeenCalledTimes(1);
  });
});
