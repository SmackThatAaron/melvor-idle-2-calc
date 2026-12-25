import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import {
  ThievingAdvisoryBadge,
  ThievingMinSuccessFilterBar,
} from "../../components/ThievingAdvisoryCard";
import { WhatsNewModal } from "../../components/WhatsNewModal";
import {
  compareSemver,
  getReleaseNotesSince,
} from "../changelog";
import type { ThievingSafetyAdvisory } from "../types";

describe("Cumulative OTA Patch Notes & Thieving Stealth Advisory", () => {
  it("returns every release between the user's previous version and the new version", () => {
    expect(compareSemver("0.1.9", "0.1.5")).toBeGreaterThan(0);
    expect(compareSemver("0.1.5", "0.1.5")).toBe(0);

    const missed = getReleaseNotesSince("0.1.5", "0.1.9");
    expect(missed.map((r) => r.version)).toEqual(["0.1.9", "0.1.8", "0.1.7", "0.1.6"]);

    const single = getReleaseNotesSince("0.1.8", "0.1.9");
    expect(single.map((r) => r.version)).toEqual(["0.1.9"]);

    const none = getReleaseNotesSince("0.1.9", "0.1.9");
    expect(none).toEqual([]);
  });

  it("renders WhatsNewModal with all missed releases since previous version", () => {
    const onClose = vi.fn();
    const entries = getReleaseNotesSince("0.1.6", "0.1.9");
    render(
      <WhatsNewModal
        open={true}
        fromVersion="0.1.6"
        toVersion="0.1.9"
        entries={entries}
        onClose={onClose}
      />,
    );
    expect(screen.getByText(/What's New Since v0\.1\.6/i)).toBeTruthy();
    expect(screen.getByText("v0.1.9")).toBeTruthy();
    expect(screen.getByText("v0.1.8")).toBeTruthy();
    expect(screen.getByText("v0.1.7")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Got It" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("dismisses WhatsNewModal on Escape key and backdrop click without closing on inner clicks", () => {
    const onClose = vi.fn();
    const entries = getReleaseNotesSince("0.1.8", "0.1.9");
    render(
      <WhatsNewModal
        open={true}
        fromVersion="0.1.8"
        toVersion="0.1.9"
        entries={entries}
        onClose={onClose}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: "Release Patch Notes" });
    // Clicking inside modal content must not close it.
    fireEvent.click(screen.getByText("v0.1.9"));
    expect(onClose).not.toHaveBeenCalled();
    // Clicking backdrop closes it.
    fireEvent.click(dialog);
    expect(onClose).toHaveBeenCalledTimes(1);
    // Pressing Escape closes it.
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("clamps custom Thieving Min Success percent inputs cleanly", () => {
    const onChange = vi.fn();
    render(<ThievingMinSuccessFilterBar value={0.85} onChange={onChange} />);
    const input = screen.getByLabelText("Custom minimum Thieving success percent");
    fireEvent.change(input, { target: { value: "250" } });
    expect(onChange).toHaveBeenLastCalledWith(1);
    fireEvent.change(input, { target: { value: "-20" } });
    expect(onChange).toHaveBeenLastCalledWith(0);
    fireEvent.change(input, { target: { value: "" } });
    expect(onChange).toHaveBeenLastCalledWith(0);
  });

  it("lets users pick Thieving Min Success % and expand Gear/Potion/Food stealth suggestions", () => {
    const onChange = vi.fn();
    render(<ThievingMinSuccessFilterBar value={0.85} onChange={onChange} />);
    fireEvent.click(screen.getByRole("button", { name: "95%" }));
    expect(onChange).toHaveBeenCalledWith(0.95);

    const advisory: ThievingSafetyAdvisory = {
      recipe_id: "MelvorBase:Farmer",
      stealth: 120,
      perception: 180,
      success_chance: 0.785,
      min_success_threshold: 0.95,
      meets_threshold: false,
      stealth_needed_for_threshold: 46,
      stealth_needed_for_100: 60,
      levels_needed_for_threshold: 46,
      levels_needed_for_100: 60,
      max_damage: 32,
      damage_avoidance_chance: 0.1,
      stun_avoidance_chance: 0.1,
      max_hitpoints: 500,
      auto_eat_threshold_hp: 200,
      needs_food: true,
      lethal_oneshot_warning: false,
      food_equipped_name: "Cooked Salmon",
      estimated_food_per_hr: 12,
      damage_per_hr: 1800,
      summary_badge: "79% · Need +46 Stealth for 95%",
      suggestions: [
        {
          kind: "Potion",
          id: "MelvorBase:ThievingPotionP1A",
          display_name: "Thieving Potion P1-A",
          icon: null,
          flat_stealth: 20,
          percent_stealth: 0,
          damage_avoidance: 0,
          stun_avoidance: 0,
          estimated_stealth_gain: 20,
          owned: true,
          bank_quantity: 184,
          currently_equipped: false,
          status_label: "In Bank (184) — Equip now",
        },
      ],
    };

    render(<ThievingAdvisoryBadge advisory={advisory} />);
    const btn = screen.getByRole("button", { name: /Need \+46 Stealth for 95%/i });
    fireEvent.click(btn);
    expect(screen.getByText("Thieving Potion P1-A")).toBeTruthy();
    expect(screen.getByText(/In Bank \(184\)/i)).toBeTruthy();
    expect(screen.getByText(/Cooked Salmon/i)).toBeTruthy();
  });
});
