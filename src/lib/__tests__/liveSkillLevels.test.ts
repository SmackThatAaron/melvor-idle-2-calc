import { describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { cloneProfile, importLocalSave, loadProfile } from "../ipc";
import { createDefaultProfile, standardLevelFromXp, standardXpForLevel } from "../types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

describe("live skill levels", () => {
  it("retains the custom XP curve above the live cap", () => {
    expect(standardXpForLevel(100)).toBe(14_391_157);
    expect(standardLevelFromXp(13_034_426.9)).toBe(98);
    expect(standardLevelFromXp(13_034_427)).toBe(99);
    expect(standardLevelFromXp(14_391_160)).toBe(99);
    expect(standardLevelFromXp(14_391_160, 120)).toBe(100);
  });

  it("normalizes legacy combat and gathering levels without losing XP", async () => {
    const profile = createDefaultProfile("test", "Test");
    profile.locked_bank_items = ["ore"];
    profile.skills.Magic = { level: 100, xp: 14_391_160 };
    profile.skills.Mining = { level: 120, xp: 150_000_000 };
    vi.mocked(invoke)
      .mockResolvedValueOnce(profile)
      .mockResolvedValueOnce(profile)
      .mockResolvedValueOnce({ profile, warnings: [] });
    for (const result of [
      await loadProfile("test"),
      await cloneProfile("test", "copy", "Copy"),
      (await importLocalSave("mock", false)).profile,
    ]) {
      expect(result.locked_bank_items).toEqual(["ore"]);
      expect(result.skills.Magic).toEqual({ level: 99, xp: 14_391_160 });
      expect(result.skills.Mining).toEqual({ level: 99, xp: 150_000_000 });
    }
    expect(profile.skills.Magic.level).toBe(100);
  });
});
