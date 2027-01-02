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
    const finalState = await downloadAndInstallOtaUpdate("0.1.10", (s) => progress.push(s));
    expect(progress[2]).toMatchObject({ totalBytes: null, downloadedBytes: 20 });
    expect(progress[4]).toMatchObject({ percent: 35, totalBytes: 100 });
    expect(progress.slice(-3).map((s) => s.status)).toEqual(["installing", "restarting", "error"]);
    expect(finalState).toMatchObject({
      status: "error",
      phase: "restart",
      version: "0.1.10",
    });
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

  it("serializes overlapping checkForOtaUpdate calls across fetchRemoteChangelog without closing the latest handle", async () => {
    let resolveFetchA!: () => void;
    let resolveFetchB!: () => void;
    const fetchMock = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<Response>((_, reject) => {
            resolveFetchA = () => reject(new Error("offline A"));
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<Response>((_, reject) => {
            resolveFetchB = () => reject(new Error("offline B"));
          }),
      );
    vi.stubGlobal("fetch", fetchMock);

    const closeA = vi.fn().mockResolvedValue(undefined);
    const closeB = vi.fn().mockResolvedValue(undefined);
    const installA = vi.fn().mockResolvedValue(undefined);
    const installB = vi.fn().mockResolvedValue(undefined);

    check
      .mockResolvedValueOnce({
        version: "0.1.10",
        currentVersion: "0.1.8-a",
        body: "Release A",
        downloadAndInstall: installA,
        close: closeA,
      })
      .mockResolvedValueOnce({
        version: "0.1.11",
        currentVersion: "0.1.8-b",
        body: "Release B",
        downloadAndInstall: installB,
        close: closeB,
      });

    const checkA = checkForOtaUpdate();
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1));

    const checkB = checkForOtaUpdate();
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));

    // Newer check B finishes first and commits handle B.
    resolveFetchB();
    const stateB = await checkB;
    expect(stateB).toMatchObject({
      status: "available",
      version: "0.1.11",
      currentVersion: "0.1.8-b",
    });
    expect(closeB).not.toHaveBeenCalled();

    // Older check A finishes later: must close handle A, never close handle B, and never return available.
    resolveFetchA();
    const stateA = await checkA;
    expect(stateA).toMatchObject({ status: "error", phase: "check" });
    expect(closeA).toHaveBeenCalledTimes(1);
    expect(closeB).not.toHaveBeenCalled();

    // Installing B works cleanly, uses update.currentVersion consistently, and falls back to manual restart if relaunch resolves.
    const progress: AppUpdateState[] = [];
    relaunch.mockResolvedValueOnce(undefined);
    const installed = await downloadAndInstallOtaUpdate("0.1.11", (s) => progress.push(s));
    expect(installed).toMatchObject({
      status: "error",
      phase: "restart",
      version: "0.1.11",
      currentVersion: "0.1.8-b",
    });
    expect(progress.some((s) => s.status === "restarting")).toBe(true);
    expect(progress[0]).toMatchObject({ currentVersion: "0.1.8-b" });
    expect(installB).toHaveBeenCalledTimes(1);
    expect(installA).not.toHaveBeenCalled();
  });

  it("rejects and closes a check handle if downloadAndInstallOtaUpdate starts during fetchRemoteChangelog", async () => {
    const close1 = vi.fn().mockResolvedValue(undefined);
    const close2 = vi.fn().mockResolvedValue(undefined);
    let finishInstall1!: () => void;
    const install1 = vi.fn().mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          finishInstall1 = resolve;
        }),
    );

    check.mockResolvedValueOnce({
      version: "0.1.10",
      currentVersion: "0.1.8",
      body: "First",
      downloadAndInstall: install1,
      close: close1,
    });
    expect(await checkForOtaUpdate()).toMatchObject({ status: "available", version: "0.1.10" });

    let resolveFetch2!: () => void;
    vi.stubGlobal(
      "fetch",
      vi.fn().mockImplementationOnce(
        () =>
          new Promise<Response>((_, reject) => {
            resolveFetch2 = () => reject(new Error("offline"));
          }),
      ),
    );
    check.mockResolvedValueOnce({
      version: "0.1.11",
      currentVersion: "0.1.8",
      body: "Second",
      downloadAndInstall: vi.fn(),
      close: close2,
    });

    const check2 = checkForOtaUpdate();
    await vi.waitFor(() => expect(resolveFetch2).toBeTypeOf("function"));

    // Start installing the already-reviewed 0.1.10 while check2 is paused in fetchRemoteChangelog.
    relaunch.mockResolvedValueOnce(undefined);
    const installing = downloadAndInstallOtaUpdate("0.1.10", vi.fn());
    await vi.waitFor(() => expect(install1).toHaveBeenCalledTimes(1));

    // check2 resumes while install is active: must close handle2 and leave handle1 untouched.
    resolveFetch2();
    const state2 = await check2;
    expect(state2).toMatchObject({
      status: "error",
      phase: "check",
      message: expect.stringMatching(/already being installed/i),
    });
    expect(close2).toHaveBeenCalledTimes(1);
    expect(close1).not.toHaveBeenCalled();

    finishInstall1();
    expect(await installing).toMatchObject({
      status: "error",
      phase: "restart",
      version: "0.1.10",
    });
    expect(close1).toHaveBeenCalledTimes(1);
  });
});
