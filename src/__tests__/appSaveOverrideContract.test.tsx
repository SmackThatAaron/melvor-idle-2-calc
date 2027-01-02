import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../App";
import { clearSimCache } from "../lib/simCache";
import { resetSimScheduler } from "../lib/simScheduler";
import { createDefaultProfile, type CatalogIndexDto, type PlayerProfile, type SyncStatusDto } from "../lib/types";

const mockInvoke = vi.fn();
const mockListen = vi.fn();

const capturedCombatProps: {
  profile: PlayerProfile | null;
  onChangeProfile: ((next: PlayerProfile) => void) | null;
  onSaveProfile: ((override?: PlayerProfile) => Promise<void>) | null;
} = {
  profile: null,
  onChangeProfile: null,
  onSaveProfile: null,
};

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("../features/combat/CombatLabView", () => ({
  CombatLabView: (props: {
    profile: PlayerProfile;
    onChangeProfile: (next: PlayerProfile) => void;
    onSaveProfile: (override?: PlayerProfile) => Promise<void>;
  }) => {
    capturedCombatProps.profile = props.profile;
    capturedCombatProps.onChangeProfile = props.onChangeProfile;
    capturedCombatProps.onSaveProfile = props.onSaveProfile;
    return <div data-testid="combat-lab-probe">{props.profile.name}</div>;
  },
}));

function makeCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1024,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "save-override-md5",
      pck_entry_count: 50,
    },
    skills: [
      {
        id: "MelvorBase:Woodcutting",
        display_name: "Woodcutting",
        icon_url: "",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
    ],
    currencies: [],
    items: [],
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [],
    enemies: [],
    combat_areas: [],
    dungeons: [],
    slayer_masters: [],
    shop_categories: [],
    shop_purchases: [],
    quests: [],
    pets: [],
    mastery_guild_ranks: [],
    mastery_guild_bonuses: [],
    hunting_animals: [],
    agility_techniques: [],
    agility_courses: [],
    agility_obstacles: [],
    astrology_constellations: [],
    astrology_nodes: [],
    thieving_distractions: [],
    thieving_heist_bonuses: [],
    farming_categories: [],
    farming_plots: [],
    ranching_lands: [],
    ranching_enclosures: [],
    ranching_enclosure_upgrades: [],
    ranching_animals: [],
    ranching_animal_variants: [],
    day_segments: [],
    weather_types: [],
    prayers: [],
    prayer_slots: [],
    magic_spells: [],
    imbuements: [],
    attack_stances: [],
    weapon_types: [],
    icon_urls: {},
    unmodeled_schema_warnings: [],
    tier1_stats: {
      raw_items: 0,
      live_items: 0,
      stripped_items: [],
      reachability_iterations: 0,
      raw_bonfires: 0,
      live_bonfires: 0,
      raw_shop_purchases: 0,
      live_shop_purchases: 0,
      raw_enemies: 0,
      live_enemies: 0,
      raw_combat_areas: 0,
      live_combat_areas: 0,
      raw_dungeons: 0,
      live_dungeons: 0,
      raw_quests: 0,
      live_quests: 0,
      raw_pets: 0,
      live_pets: 0,
      raw_imbuements: 0,
      live_imbuements: 0,
      raw_artisan_recipes: 0,
      live_artisan_recipes: 0,
      raw_equipment_slots: 0,
      live_equipment_slots: 0,
      raw_prayer_slots: 0,
      live_prayer_slots: 0,
      raw_farming_categories: 0,
      live_farming_categories: 0,
    },
  };
}

function makeSyncStatus(catalog: CatalogIndexDto): SyncStatusDto {
  return {
    synced: true,
    patch_updated: false,
    install: null,
    fingerprint: catalog.fingerprint,
    cache_dir: "/tmp/cache",
    icons_cached: 0,
    item_count: 0,
    skill_count: 1,
    enemy_count: 0,
    dungeon_count: 0,
    unmodeled_schema_warnings: [],
    tier1_stats: catalog.tier1_stats,
    synced_at_epoch_ms: 1700000000000,
    message: "Synced.",
  };
}

describe("App handleSaveProfile(overrideProfile) + handleChangeProfile contract (#86)", () => {
  beforeEach(() => {
    clearSimCache();
    resetSimScheduler();
    mockInvoke.mockReset();
    mockListen.mockReset();
    mockListen.mockResolvedValue(() => {});
    capturedCombatProps.profile = null;
    capturedCombatProps.onChangeProfile = null;
    capturedCombatProps.onSaveProfile = null;
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("adopts saved overrideProfile, keeps profile clean after follow-up onChangeProfile(next), syncs on unmount mid-save, and leaves state untouched on rejected save", async () => {
    const user = userEvent.setup();
    const catalog = makeCatalog();
    const baseProfile = createDefaultProfile("hero-86", "Hero 86", catalog);
    let rejectNextSave = false;

    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_sync_status") return makeSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: baseProfile.id,
            name: baseProfile.name,
            schema_version: baseProfile.schema_version,
            total_level: 11,
            is_demo: false,
            updated_at_epoch_ms: 1700000000000,
          },
        ];
      }
      if (cmd === "load_profile") return baseProfile;
      if (cmd === "discover_local_saves") return [];
      if (cmd === "save_profile") {
        if (rejectNextSave) throw new Error("Simulated save failure");
        const p = args?.profile as PlayerProfile;
        return {
          id: p.id,
          name: p.name,
          schema_version: p.schema_version,
          total_level: 11,
          is_demo: false,
          updated_at_epoch_ms: 1700000001000,
        };
      }
      if (cmd === "prewarm_skill_rankings") return [];
      if (cmd === "prewarm_mastery_rush") {
        return {
          skill_id: "MelvorBase:Woodcutting",
          skill_name: "Woodcutting",
          total_points: 10,
          earned_points: 0,
          earned_percent: 0,
          completed_task_count: 0,
          total_task_count: 0,
          has_saved_task_progress: false,
          all_ranks: [],
          points_needed: 0,
          can_reach_target: true,
          total_rush_hours: 0,
          rush_points_gained: 0,
          recommended_steps: [],
          all_tasks: [],
        };
      }
      return null;
    });

    render(<App />);
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("load_profile", { profile_id: "hero-86" }));

    await user.click(screen.getByRole("tab", { name: /Combat/i }));
    await screen.findByTestId("combat-lab-probe");
    expect(capturedCombatProps.profile?.name).toBe("Hero 86");

    // 1. Successful onSaveProfile(next) followed by onChangeProfile(next) must update activeProfile
    //    AND keep isProfileDirty === false (footer shows profile name, NOT "Unsaved changes").
    const savedNext: PlayerProfile = {
      ...capturedCombatProps.profile!,
      name: "Hero 86 Saved",
    };
    await act(async () => {
      await capturedCombatProps.onSaveProfile!(savedNext);
      capturedCombatProps.onChangeProfile!(savedNext);
    });

    expect(screen.getByTestId("combat-lab-probe")).toHaveTextContent("Hero 86 Saved");
    expect(screen.queryByText("Unsaved changes")).not.toBeInTheDocument();

    // 2. Rejected save must leave activeProfile untouched.
    rejectNextSave = true;
    const failedNext: PlayerProfile = {
      ...savedNext,
      name: "Hero 86 Rejected",
    };
    await act(async () => {
      await expect(capturedCombatProps.onSaveProfile!(failedNext)).rejects.toThrow("Simulated save failure");
    });
    expect(screen.getByTestId("combat-lab-probe")).toHaveTextContent("Hero 86 Saved");

    // 3. Successful onSaveProfile(next2) WITHOUT follow-up onChangeProfile (e.g. tab switch mid-save)
    //    must still adopt next2 into App's activeProfile cleanly.
    rejectNextSave = false;
    const unmountedSaveNext: PlayerProfile = {
      ...savedNext,
      name: "Hero 86 TabSwitched",
    };
    await act(async () => {
      await capturedCombatProps.onSaveProfile!(unmountedSaveNext);
    });
    expect(screen.getByTestId("combat-lab-probe")).toHaveTextContent("Hero 86 TabSwitched");
    expect(screen.queryByText("Unsaved changes")).not.toBeInTheDocument();
  });
});
