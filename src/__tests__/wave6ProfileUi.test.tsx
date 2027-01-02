import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { AutoEatGauge } from "../features/combat/AutoEatGauge";
import { LoadoutBuilder } from "../features/profile/LoadoutBuilder";
import { SaveImportModal } from "../features/profile/SaveImportModal";
import { UnlocksPanel } from "../features/profile/UnlocksPanel";
import { syncLegacyEquippedMirrors } from "../features/profile/legacyEquipped";
import { hasActiveForegroundSim, resetSimScheduler } from "../lib/simScheduler";
import {
  createDefaultProfile,
  createEmptySkillLoadout,
  type AutoEquipResult,
  type CatalogIndexDto,
  type PlayerProfile,
  type SaveImportDto,
} from "../lib/types";

const mockInvoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function buildMinimalCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1024,
      binary_mtime_secs: 1734480000,
      melvor_base_md5: "wave6-profile-ui",
      pck_entry_count: 100,
    },
    skills: [
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
        icon_url: null,
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
      {
        id: "MelvorBase:Farming",
        display_name: "Farming",
        icon_url: null,
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
    ],
    currencies: [
      {
        id: "MelvorBase:GP",
        display_name: "Gold",
        display_name_short: "GP",
        icon_url: null,
        display_priority: 0,
      },
    ],
    items: [
      {
        id: "MelvorBase:IronSword",
        display_name: "Iron Sword",
        description: null,
        icon_url: null,
        sells_for: { currency_id: "MelvorBase:GP", quantity: 100 },
        bank_tags: [],
        is_consumable: false,
        is_equipment: true,
        is_toolbelt: false,
        is_weapon: true,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: "MelvorBase:Weapon",
        occupies_slots: [],
        toolbelt_slot: null,
        weapon_type: null,
        damage_type: null,
        elements: [],
        ammo_type: null,
        base_healing: null,
        can_equip_quantity: false,
        equipment_requirements: [],
        toolbelt_requirements: [],
      },
    ],
    equipment_slots: [
      {
        id: "MelvorBase:Weapon",
        display_name: "Weapon",
        fits_type: "MelvorBase:Weapon",
        unlock_requirements: [],
      },
    ],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [
      {
        id: "MelvorBase:Rose",
        skill_id: "MelvorBase:Farming",
        kind: "farming",
        display_name: "Rose",
        icon_url: null,
        category: "MelvorBase:Flowers",
        target: { Passive: { Farming: { recipe_id: "MelvorBase:Rose" } } },
        product_item_ids: [],
        ingredient_item_ids: [],
        base_experience: 20,
        base_interval: 60,
        requirements: [],
      },
      {
        id: "MelvorBase:Lily",
        skill_id: "MelvorBase:Farming",
        kind: "farming",
        display_name: "Lily",
        icon_url: null,
        category: "MelvorBase:Flowers",
        target: { Passive: { Farming: { recipe_id: "MelvorBase:Lily" } } },
        product_item_ids: [],
        ingredient_item_ids: [],
        base_experience: 35,
        base_interval: 90,
        requirements: [],
      },
    ],
    enemies: [
      {
        id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon_url: null,
        levels: { "MelvorBase:Attack": 1, "MelvorBase:Hitpoints": 3 },
        damage_type: null,
        element: null,
        area_ids: [],
        drop_item_ids: [],
        requirements: [],
      },
    ],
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
    farming_categories: [
      {
        id: "MelvorBase:Flowers",
        display_name: "Flowers",
        icon_url: null,
        can_compost: true,
        can_water: true,
      },
    ],
    farming_plots: [
      {
        id: "MelvorBase:FlowerPlot1",
        display_name: "Flower Plot 1",
        category: "MelvorBase:Flowers",
        costs: { currencies: [], items: [] },
        requirements: [],
      },
      {
        id: "MelvorBase:FlowerPlot2",
        display_name: "Flower Plot 2",
        category: "MelvorBase:Flowers",
        costs: { currencies: [], items: [] },
        requirements: [],
      },
    ],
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
      raw_items: 1,
      live_items: 1,
      stripped_items: [],
      reachability_iterations: 1,
      raw_bonfires: 0,
      live_bonfires: 0,
      raw_shop_purchases: 0,
      live_shop_purchases: 0,
      raw_enemies: 1,
      live_enemies: 1,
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
      raw_equipment_slots: 1,
      live_equipment_slots: 1,
      raw_prayer_slots: 0,
      live_prayer_slots: 0,
      raw_farming_categories: 1,
      live_farming_categories: 1,
    },
  };
}

describe("Wave 6 profile UI fixes", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    resetSimScheduler();
  });

  it("Fix #1: syncLegacyEquippedMirrors treats HelmetSlot and Torso extra_consumables as equipment, preserving legacy equipped_toolbelt_items", () => {
    const profile = createDefaultProfile("legacy-hero", "LegacyHero");
    profile.equipped_toolbelt_items = { "MelvorBase:BronzeAxe": 1 };
    const combatLoadout = createEmptySkillLoadout();
    combatLoadout.extra_consumables = {
      "MelvorBase:HelmetSlot": {
        item_id: "MelvorBase:ChargeHelm",
        depletion_mode: "Deplete",
        quantity_override: null,
        enabled: true,
      },
      "MelvorBase:Torso": {
        item_id: "MelvorBase:ChargeBody",
        depletion_mode: "Deplete",
        quantity_override: null,
        enabled: true,
      },
    };
    profile.skill_loadouts["MelvorBase:Combat"] = combatLoadout;

    const synced = syncLegacyEquippedMirrors(profile);
    expect(synced.equipped_toolbelt_items).toEqual({ "MelvorBase:BronzeAxe": 1 });

    // Contrast: an actual non-equipment toolbelt extra_consumables key still triggers toolbelt mirror rebuild.
    const withToolbeltExtra: PlayerProfile = {
      ...profile,
      skill_loadouts: {
        ...profile.skill_loadouts,
        "MelvorBase:Combat": {
          ...combatLoadout,
          extra_consumables: {
            ...combatLoadout.extra_consumables,
            "MelvorBase:HerbSackSlot": {
              item_id: "MelvorBase:HerbSack",
              depletion_mode: "Deplete",
              quantity_override: null,
              enabled: true,
            },
          },
        },
      },
    };
    const rebuilt = syncLegacyEquippedMirrors(withToolbeltExtra);
    expect(rebuilt.equipped_toolbelt_items).toEqual({});
  });

  it("Fix #2: LoadoutBuilder Undo for a newly created per-enemy override cancels an in-flight second Auto-Equip and releases the foreground sim slot", async () => {
    const user = userEvent.setup();
    const catalog = buildMinimalCatalog();
    const initialProfile = createDefaultProfile("combat-hero", "CombatHero", catalog);
    initialProfile.owned_pool.owned_items = ["MelvorBase:IronSword"];
    initialProfile.skill_loadouts["MelvorBase:Combat"] = createEmptySkillLoadout();

    const firstResult: AutoEquipResult = {
      goal: "MaxXpPerHr",
      skill_id: "MelvorBase:Combat",
      recommended_loadout: {
        ...createEmptySkillLoadout(),
        equipment: { "MelvorBase:Weapon": "MelvorBase:IronSword" },
      },
      active_set_bonuses: [],
      slot_diffs: [],
      baseline_xp_per_hr: 100,
      recommended_xp_per_hr: 150,
      delta_xp_per_hr: 50,
      baseline_net_gp_per_hr: 10,
      recommended_net_gp_per_hr: 20,
      delta_net_gp_per_hr: 10,
      baseline_actions_per_hr: 100,
      recommended_actions_per_hr: 120,
      delta_actions_per_hr: 20,
      baseline_death_probability: 0,
      baseline_lethal_oneshot_warning: false,
      recommended_death_probability: 0,
      recommended_lethal_oneshot_warning: false,
      delta_death_probability: 0,
      consumables_modified: false,
      candidates_evaluated: 4,
      warnings: [],
    };
    const secondRun = deferred<AutoEquipResult>();
    let autoEquipCalls = 0;

    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "run_auto_equip") {
        autoEquipCalls += 1;
        return autoEquipCalls === 1 ? Promise.resolve(firstResult) : secondRun.promise;
      }
      if (cmd === "cancel_sim") {
        return Promise.resolve(true);
      }
      return Promise.resolve(null);
    });

    const latestRef: { current: PlayerProfile } = { current: initialProfile };
    function Harness() {
      const [profile, setProfile] = useState(initialProfile);
      return (
        <LoadoutBuilder
          catalog={catalog}
          profile={profile}
          previewLocked={false}
          onChangeProfile={(next) => {
            latestRef.current = next;
            setProfile(next);
          }}
        />
      );
    }

    render(<Harness />);

    await user.selectOptions(
      screen.getByLabelText("Per-Enemy Combat Override"),
      "MelvorBase:Goblin",
    );

    // Run #1 creates a brand-new per-enemy override (`hadEnemyOverride === false`).
    await user.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));
    await screen.findByRole("button", { name: /Undo/i });
    expect(latestRef.current.slayer_preferences.enemy_loadouts["MelvorBase:Goblin"]).toBeDefined();

    // Start run #2 and keep it pending in flight.
    await user.click(screen.getByRole("button", { name: /Auto-Equip Best Owned/i }));
    const optimizingBtn = screen.getByRole("button", { name: /Optimizing…/i });
    expect(optimizingBtn).toBeDisabled();
    expect(hasActiveForegroundSim()).toBe(true);

    // Click Undo while run #2 is in flight.
    await user.click(screen.getByRole("button", { name: /Undo/i }));

    expect(mockInvoke).toHaveBeenCalledWith("cancel_sim", { channel: "auto_equip" });
    expect(hasActiveForegroundSim()).toBe(false);
    expect(
      latestRef.current.slayer_preferences.enemy_loadouts["MelvorBase:Goblin"],
    ).toBeUndefined();
    expect(screen.getByRole("button", { name: /Auto-Equip Best Owned/i })).toBeEnabled();
    expect(screen.queryByRole("button", { name: /Undo/i })).not.toBeInTheDocument();

    // Resolving the stale run #2 afterwards must be ignored.
    await act(async () => {
      secondRun.resolve(firstResult);
      await secondRun.promise;
    });
    expect(
      latestRef.current.slayer_preferences.enemy_loadouts["MelvorBase:Goblin"],
    ).toBeUndefined();
    expect(screen.queryByRole("button", { name: /Undo/i })).not.toBeInTheDocument();
  });

  it("Fix #3: UnlocksPanel clears farming bonus_ticks_left for a plot on lock, crop change, or disabling bonuses without mutating or touching other plots", async () => {
    const user = userEvent.setup();
    const catalog = buildMinimalCatalog();
    const plot1 = "MelvorBase:FlowerPlot1";
    const plot2 = "MelvorBase:FlowerPlot2";

    const makeProfile = (): PlayerProfile => {
      const p = createDefaultProfile("farmer-hero", "FarmerHero", catalog);
      p.unlocked_farming_plots = [plot1, plot2];
      p.farming.unlocked_plots = [plot1, plot2];
      p.farming.bonus_ticks_left = { [plot1]: 12, [plot2]: 55 };
      p.farming.plot_assignments[plot1] = {
        recipe_id: "MelvorBase:Rose",
        selected_recipe_id: "MelvorBase:Rose",
        providing_bonuses: true,
        compost_item_id: null,
        selected_compost_item_id: null,
        auto_plant: false,
        auto_harvest: false,
        auto_compost: false,
        auto_water: false,
      };
      return p;
    };

    const baseProfile = makeProfile();
    const onChange = vi.fn<(next: PlayerProfile) => void>();
    const { rerender } = render(
      <UnlocksPanel
        catalog={catalog}
        profile={baseProfile}
        previewLocked={false}
        onChangeProfile={onChange}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Farming" }));

    const plot1Card = screen.getByText("Flower Plot 1").closest("div.rounded-lg") as HTMLElement;
    expect(plot1Card).toBeTruthy();

    // Unrelated edit (Auto Plant) keeps bonus_ticks_left intact.
    await user.click(within(plot1Card).getByLabelText("Auto Plant"));
    expect(onChange.mock.lastCall?.[0].farming.bonus_ticks_left).toEqual({
      [plot1]: 12,
      [plot2]: 55,
    });

    // Disabling Grown Bonus Active clears plot1 from bonus_ticks_left while preserving plot2 and original object.
    await user.click(within(plot1Card).getByLabelText("Grown Bonus Active"));
    expect(onChange.mock.lastCall?.[0].farming.bonus_ticks_left).toEqual({ [plot2]: 55 });
    expect(baseProfile.farming.bonus_ticks_left).toEqual({ [plot1]: 12, [plot2]: 55 });

    // Changing planted crop clears plot1 from bonus_ticks_left.
    const freshForCrop = makeProfile();
    rerender(
      <UnlocksPanel
        catalog={catalog}
        profile={freshForCrop}
        previewLocked={false}
        onChangeProfile={onChange}
      />,
    );
    const cropSelect = within(plot1Card).getByLabelText("Planted Crop");
    await user.selectOptions(cropSelect, "MelvorBase:Lily");
    expect(onChange.mock.lastCall?.[0].farming.bonus_ticks_left).toEqual({ [plot2]: 55 });
    expect(freshForCrop.farming.bonus_ticks_left).toEqual({ [plot1]: 12, [plot2]: 55 });

    // Locking the plot clears plot1 from bonus_ticks_left.
    const freshForLock = makeProfile();
    rerender(
      <UnlocksPanel
        catalog={catalog}
        profile={freshForLock}
        previewLocked={false}
        onChangeProfile={onChange}
      />,
    );
    await user.click(within(plot1Card).getByLabelText("Flower Plot 1"));
    expect(onChange.mock.lastCall?.[0].farming.bonus_ticks_left).toEqual({ [plot2]: 55 });
    expect(freshForLock.farming.bonus_ticks_left).toEqual({ [plot1]: 12, [plot2]: 55 });
  });

  it("Fix #4: AutoEatGauge omits bonus disclaimer for healing-only food and avoids leading separator when foodName is absent", () => {
    const baseProps = {
      enemyMaxHit: 100,
      autoEatThresholdHp: 200,
      autoEatSafeMaxHit: 250,
      playerMaxHp: 500,
      lethalOneShotWarning: false,
      foodExhaustionDeathRate: 0,
      deathProbability: 0,
      survivalProbability: 1,
      autoEatTriggersPerHr: 10,
      foodPerHr: 10,
      foodGpCostPerHr: 100,
    };

    const { rerender } = render(
      <AutoEatGauge {...baseProps} foodName="Shrimp" foodStats="20 base HP per portion" />,
    );
    expect(screen.getByText("Shrimp · 20 base HP per portion.")).toBeInTheDocument();
    expect(
      screen.queryByText(/Bonuses apply in the listed skill while stocked\./),
    ).not.toBeInTheDocument();

    rerender(
      <AutoEatGauge
        {...baseProps}
        foodName="Spiced Shrimp"
        foodStats="20 base HP per portion · Combat · +5% Accuracy"
      />,
    );
    expect(
      screen.getByText(
        "Spiced Shrimp · 20 base HP per portion · Combat · +5% Accuracy. Bonuses apply in the listed skill while stocked.",
      ),
    ).toBeInTheDocument();

    rerender(
      <AutoEatGauge {...baseProps} foodName={null} foodStats="20 base HP per portion" />,
    );
    expect(screen.getByText("20 base HP per portion.")).toBeInTheDocument();
    expect(screen.queryByText(/^·/)).not.toBeInTheDocument();

    rerender(
      <AutoEatGauge
        {...baseProps}
        foodName="Custom Food"
        foodStats="20 base HP per portion"
        hasFoodBonuses={true}
      />,
    );
    expect(
      screen.getByText(
        "Custom Food · 20 base HP per portion. Bonuses apply in the listed skill while stocked.",
      ),
    ).toBeInTheDocument();

    rerender(
      <AutoEatGauge
        {...baseProps}
        foodName="Spiced Shrimp"
        foodStats="20 base HP per portion · Combat · +5% Accuracy"
        hasFoodBonuses={false}
      />,
    );
    expect(
      screen.getByText("Spiced Shrimp · 20 base HP per portion · Combat · +5% Accuracy."),
    ).toBeInTheDocument();
  });

  it("Fix #5: SaveImportModal stale saveProfile settling after close+reopen+second-save does not unlock dismissal mid-commit", async () => {
    const user = userEvent.setup();
    const save1 = deferred<void>();
    const save2 = deferred<void>();
    let saveCalls = 0;

    const makeDto = (id: string, name: string): SaveImportDto => ({
      profile: createDefaultProfile(id, name),
      warnings: [],
    });

    const dto1 = makeDto("first-hero", "FirstHero");
    const dto2 = makeDto("second-hero", "SecondHero");

    mockInvoke.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "discover_local_saves") return Promise.resolve([]);
      if (cmd === "import_local_save") {
        return Promise.resolve(args?.path === "/tmp/save1.sav" ? dto1 : dto2);
      }
      if (cmd === "save_profile") {
        saveCalls += 1;
        return saveCalls === 1 ? save1.promise : save2.promise;
      }
      return Promise.resolve(null);
    });

    const onClose = vi.fn();
    const onImported = vi.fn();
    const onSavedAfterClose = vi.fn();

    const { rerender, container } = render(
      <SaveImportModal
        open={true}
        catalogReady={true}
        onClose={onClose}
        onImported={onImported}
        onSavedAfterClose={onSavedAfterClose}
      />,
    );

    const getDialog = () => container.querySelector("dialog") as HTMLDialogElement;

    // Import #1 enters committingSave state.
    const pathInput = screen.getByLabelText("Manual .sav File Path");
    await user.type(pathInput, "/tmp/save1.sav");
    await user.click(screen.getByRole("button", { name: "Import Path" }));
    await waitFor(() => {
      expect(getDialog().getAttribute("closedby")).toBe("none");
    });

    // Close and reopen the modal while save #1 is still pending on disk.
    rerender(
      <SaveImportModal
        open={false}
        catalogReady={true}
        onClose={onClose}
        onImported={onImported}
        onSavedAfterClose={onSavedAfterClose}
      />,
    );
    rerender(
      <SaveImportModal
        open={true}
        catalogReady={true}
        onClose={onClose}
        onImported={onImported}
        onSavedAfterClose={onSavedAfterClose}
      />,
    );

    // Import #2 enters committingSave state.
    const pathInput2 = screen.getByLabelText("Manual .sav File Path");
    await user.clear(pathInput2);
    await user.type(pathInput2, "/tmp/save2.sav");
    await user.click(screen.getByRole("button", { name: "Import Path" }));
    await waitFor(() => {
      expect(saveCalls).toBe(2);
      expect(getDialog().getAttribute("closedby")).toBe("none");
    });

    // Stale save #1 settles while save #2 is still committing.
    await act(async () => {
      save1.resolve();
      await save1.promise;
    });

    // Dialog MUST remain locked against dismissal while save #2 is still in flight.
    expect(getDialog().getAttribute("closedby")).toBe("none");
    expect(screen.getByRole("button", { name: "Close save import dialog" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Done" })).toBeDisabled();
    const cancelEvent = new Event("cancel", { cancelable: true });
    fireEvent(getDialog(), cancelEvent);
    expect(cancelEvent.defaultPrevented).toBe(true);
    expect(onSavedAfterClose).toHaveBeenCalledWith(dto1);

    // Once save #2 finishes, dialog unlocks and reports import #2 cleanly.
    await act(async () => {
      save2.resolve();
      await save2.promise;
    });
    await waitFor(() => {
      expect(getDialog().getAttribute("closedby")).toBe("any");
    });
    expect(screen.getByRole("button", { name: "Done" })).toBeEnabled();
    expect(onImported).toHaveBeenCalledWith(dto2, true);
  });
});
