import { afterEach, expect, it } from "vitest";
import { createDefaultProfile } from "../types";
import {
  buildRankingsCacheKey,
  clearSimCache,
  getCachedOrPriorRankings,
  setCachedRankings,
} from "../simCache";

afterEach(() => clearSimCache());

it("rejects prior results across purchase edits while allowing other profile updates", () => {
  const profile = createDefaultProfile("shop-test", "Shop");
  const key = (shop_purchases: Record<string, number>, is_demo = false) =>
    buildRankingsCacheKey({ profile: { ...profile, shop_purchases, is_demo } }, null);
  const lookup = (k: string) => getCachedOrPriorRankings(k, profile.id);
  const original = key({ tier: 1, repeat: 1 });
  setCachedRankings(original, profile.id, []);
  expect(lookup(key({ repeat: 1, tier: 1 }))?.isPrior).toBe(false);
  expect(lookup(key({ tier: 1, repeat: 1 }, true))?.isPrior).toBe(true);
  expect(lookup(key({ tier: 1 }))).toBeNull();
  expect(lookup(key({ tier: 1, repeat: 2 }))).toBeNull();
  expect(lookup(key({ tier: 1, repeat: 1, other: 1 }))).toBeNull();
});

it("invalidates exact and prior results when bank sale locks change", () => {
  const profile = createDefaultProfile("locks", "Locks");
  const key = (locked_bank_items?: string[]) =>
    buildRankingsCacheKey({ profile: { ...profile, locked_bank_items } }, null);
  expect(key()).toBe(key([]));
  const original = key(["logs", "ore"]);
  setCachedRankings(original, profile.id, []);
  expect(getCachedOrPriorRankings(key(["ore", "logs"]), profile.id)?.isPrior).toBe(false);
  expect(getCachedOrPriorRankings(key(["logs"]), profile.id)).toBeNull();
});
