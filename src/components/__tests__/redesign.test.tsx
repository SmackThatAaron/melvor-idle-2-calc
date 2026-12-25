import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import { SkillRail } from "../../features/calculator/CompanionGoal";
import { SkillMethodsWidget } from "../../features/calculator/SkillMethodsWidget";
import { readPlan, writePlan, type SavedPlan } from "../../features/calculator/savedPlan";
import { RankingsView } from "../../features/rankings/RankingsView";
import { clearSimCache } from "../../lib/simCache";
import { createDefaultProfile, createEmptySkillLoadout, type CatalogIndexDto, type SkillRankingRow, type SyncStatusDto } from "../../lib/types";
import { loadCustomWidgetLayout, loadWidgetLayout, saveWidgetLayout } from "../../lib/widgetLayout";

const mockInvoke = vi.fn();
const mockListen = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

type EventHandler = (event: { payload: unknown }) => void;
let eventListeners: Map<string, Set<EventHandler>>;

function emitEvent(name: string, payload: unknown) {
  const set = eventListeners.get(name);
  if (!set) return;
  for (const h of [...set]) h({ payload });
}

function buildCatalog(): CatalogIndexDto {
  return {
    namespace: "MelvorBase",
    fingerprint: {
      binary_size: 1000,
      binary_mtime_secs: 1700000000,
      melvor_base_md5: "abc123",
      pck_entry_count: 500,
    },
    skills: [
      {
        id: "MelvorBase:Smithing",
        display_name: "Smithing",
        icon_url: "mi2icon://localhost/smithing.webp",
        category: "Artisan",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Mining",
        display_name: "Mining",
        icon_url: "mi2icon://localhost/mining.webp",
        category: "Gathering",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Farming",
        display_name: "Farming",
        icon_url: "mi2icon://localhost/farming.webp",
        category: "Passive",
        is_combat: false,
        requirements: [],
      },
      {
        id: "MelvorBase:Attack",
        display_name: "Attack",
        icon_url: "mi2icon://localhost/attack.webp",
        category: "Combat",
        is_combat: true,
        requirements: [],
      },
    ],
    currencies: [
      {
        id: "MelvorBase:GP",
        display_name: "Gold Pieces",
        display_name_short: "GP",
        icon_url: "mi2icon://localhost/gp.webp",
        display_priority: 1,
      },
    ],
    items: [
      {
        id: "MelvorBase:BronzeBar",
        display_name: "Bronze Bar",
        description: "Bronze bar",
        icon_url: "mi2icon://localhost/bronze_bar.webp",
        sells_for: { currency_id: "MelvorBase:GP", quantity: 45 },
        bank_tags: ["Smithing"],
        is_consumable: false,
        is_equipment: false,
        is_toolbelt: false,
        is_weapon: false,
        is_food: false,
        is_compost: false,
        is_openable: false,
        equipment_slot_type: null,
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
    equipment_slots: [],
    equipment_set_bonuses: [],
    toolbelt_slots: [],
    recipes: [
      {
        id: "MelvorBase:SmeltBronzeBar",
        skill_id: "MelvorBase:Smithing",
        kind: "artisan",
        display_name: "Smelt Bronze Bar",
        icon_url: "mi2icon://localhost/bronze_bar.webp",
        category: "Bars",
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Smithing",
              recipe_id: "MelvorBase:SmeltBronzeBar",
              alternative_reward_mode_id: null,
            },
          },
        },
        product_item_ids: ["MelvorBase:BronzeBar"],
        ingredient_item_ids: ["MelvorBase:CopperOre", "MelvorBase:TinOre"],
        base_experience: 12,
        base_interval: 2.0,
        requirements: [],
      },
      {
        id: "MelvorBase:MineCopperOre",
        skill_id: "MelvorBase:Mining",
        kind: "mining",
        display_name: "Mine Copper Ore",
        icon_url: "mi2icon://localhost/copper.webp",
        category: "Ores",
        target: { SkillAction: { Mining: { recipe_id: "MelvorBase:MineCopperOre" } } },
        product_item_ids: [],
        ingredient_item_ids: [],
        base_experience: 10,
        base_interval: 3.0,
        requirements: [],
      },
    ],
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
    icon_urls: {
      "res://Assets/Currencies/GoldPieces.svg": "mi2icon://localhost/gp.webp",
      "res://Assets/Icons/Bank.png": "mi2icon://localhost/bank.webp",
      "res://Assets/Icons/Mastery_Icon.png": "mi2icon://localhost/mastery.webp",
    },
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
      raw_artisan_recipes: 1,
      live_artisan_recipes: 1,
      raw_equipment_slots: 0,
      live_equipment_slots: 0,
      raw_prayer_slots: 0,
      live_prayer_slots: 0,
      raw_farming_categories: 0,
      live_farming_categories: 0,
    },
  };
}

function buildSyncStatus(catalog: CatalogIndexDto): SyncStatusDto {
  return {
    synced: true,
    patch_updated: false,
    install: null,
    fingerprint: catalog.fingerprint,
    cache_dir: "/tmp/mi2-cache",
    icons_cached: 12,
    item_count: 1792,
    skill_count: catalog.skills.length,
    enemy_count: 0,
    dungeon_count: 0,
    tier1_stats: catalog.tier1_stats,
    synced_at_epoch_ms: Date.now(),
    unmodeled_schema_warnings: [],
    message: "Synced",
  };
}

describe("Draft v4 UI Redesign: Skill Rail, Settings Popover, Widget Grid & Money Guide", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockListen.mockReset();
    eventListeners = new Map();
    mockListen.mockImplementation(async (name: string, handler: EventHandler) => {
      let set = eventListeners.get(name);
      if (!set) {
        set = new Set();
        eventListeners.set(name, set);
      }
      set.add(handler);
      return () => {
        set?.delete(handler);
      };
    });
    if (typeof window !== "undefined" && typeof window.localStorage?.removeItem === "function") {
      window.localStorage.removeItem("mi2.calc.widgetLayout.v1");
      window.localStorage.removeItem("mi2.calc.widgetLayout.v2");
      window.localStorage.removeItem("mi2.calc.widgetLayout.v3");
      window.localStorage.removeItem("mi2.calc.customWidgetLayout.v1");
      window.localStorage.removeItem("mi2.ui.displayPrefs.v1");
    }
    document.documentElement.style.removeProperty("zoom");
  });

  it("keeps the game sidebar order and groups on XP Calc", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const sections = [
      ["Combat", ["Attack", "Strength", "Defence", "Hitpoints", "Ranged", "Magic", "Prayer", "Slayer"]],
      ["Passive", ["Farming", "Ranching"]],
      ["Non-Combat", ["Woodcutting", "Firemaking", "Fishing", "Cooking", "Mining", "Smithing",
        "Fletching", "Crafting", "Runecrafting", "Hunting", "Beastcrafting", "Astrology",
        "Herblore", "Thieving", "Agility"]],
    ] as const;
    catalog.skills = sections.flatMap(([label, names]) => names.map((name) => ({
      id: `MelvorBase:${name}`, display_name: name, icon_url: null, requirements: [],
      category: `MelvorBase:${label.replace("-", "")}`, is_combat: label === "Combat",
    })));
    const onSkill = vi.fn();
    render(<SkillRail catalog={catalog} profile={createDefaultProfile("a", "A", catalog)}
      skillId="MelvorBase:Fishing" onSkill={onSkill} onSearch={vi.fn()} />);
    const rail = within(screen.getByRole("complementary", { name: "Skill directory" }));
    expect(rail.getAllByRole("heading", { level: 3 }).map((h) => h.textContent))
      .toEqual(["Combat", "Passive", "Non-Combat"]);
    const rows = rail.getAllByRole("button", { name: / Lv / });
    expect(rows).toHaveLength(25);
    rows.forEach((row, i) => expect(row).toHaveAccessibleName(
      new RegExp(`^${catalog.skills[i].display_name} Lv `),
    ));
    expect(rows[12]).toHaveAttribute("aria-pressed", "true");
    await user.click(rows[19]);
    expect(onSkill).toHaveBeenCalledWith("MelvorBase:Hunting");
  });

  it("navigates via the collapsible Skill Directory rail, updates Settings popover overrides, and customizes Calculator widgets", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Eclipse", catalog);
    profile.skills["MelvorBase:Smithing"] = { level: 35, xp: 22406 };
    profile.skills["MelvorBase:Mining"] = { level: 42, xp: 45142 };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: profile.id,
            name: profile.name,
            schema_version: 1,
            total_level: 100,
            is_demo: false,
            updated_at_epoch_ms: Date.now(),
          },
        ];
      }
      if (cmd === "load_profile") return profile;
      if (cmd === "start_chain_sim") return { job_id: 1 };
      if (cmd === "cancel_sim") return { channel: "all", new_generation: 1 };
      return null;
    });

    render(<App />);
    await user.click(screen.getByRole("button", {name: "Simulation Settings"}));
    await user.selectOptions(screen.getByLabelText("Calculator layout"), "osrsSplit");

    // Wait for Skill Directory rail to populate and click Smithing
    const smithingRailBtn = await screen.findByRole("button", { name: /Smithing\s+35/i });
    const sidebar = within(screen.getByLabelText(/Skill directory and character sidebar/i));
    expect(sidebar.getAllByRole("heading", { level: 3 }).map((h) => h.textContent))
      .toEqual(["Combat", "Passive", "Non-Combat"]);
    await user.click(smithingRailBtn);

    // Calculator opens with Smithing Methods & Goal Strip visible
    expect(await screen.findByText(/Smithing Methods/i)).toBeInTheDocument();
    expect(screen.getByTestId("calc-widget-methods")).toBeInTheDocument();
    expect(screen.getByTestId("calc-widget-chain")).toBeInTheDocument();

    // Collapse & re-expand sidebar
    await user.click(screen.getByRole("button", { name: /Collapse sidebar/i }));
    expect(screen.queryByLabelText(/Skill directory and character sidebar/i)).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Expand sidebar/i }));
    expect(screen.getByLabelText(/Skill directory and character sidebar/i)).toBeInTheDocument();

    // Settings popover defaults to 10,000 Deep, toggles Wall-Clock, 2,000 Fast, Preview Locked (What-If) and dismisses on Escape
    await user.click(screen.getByRole("button", { name: /Simulation Settings/i }));
    const popover = screen.getByRole("dialog", { name: /Simulation Settings/i });
    expect(within(popover).getByRole("button", { name: /10,000 Deep/i })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await user.click(within(popover).getByRole("button", { name: /Wall-Clock/i }));
    await user.click(within(popover).getByRole("button", { name: /2,000 Fast/i }));
    await user.click(within(popover).getByRole("switch", { name: /Preview Locked \(What-If\)/i }));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: /Simulation Settings/i })).not.toBeInTheDocument();
    expect(screen.getByText("What-If")).toBeInTheDocument();
    expect(screen.getByText("2k Fast")).toBeInTheDocument();

    // Enter Apple Customize Widgets mode, add Equipped Gear & Buffs, switch preset, and finish
    await user.click(screen.getByRole("button", { name: /Customize/i }));
    const dock = screen.getByRole("region", { name: /Widget dock/i });
    await user.click(within(dock).getByRole("button", { name: /Equipped Gear & Buffs/i }));
    expect(screen.getByTestId("calc-widget-gear")).toBeInTheDocument();

    // Resize Gear widget to Full width and reorder it earlier
    const gearWidthGroup = screen.getByRole("group", { name: /Width for Equipped Gear & Buffs/i });
    await user.click(within(gearWidthGroup).getByRole("button", { name: "Full" }));
    expect(screen.getByTestId("calc-widget-gear")).toHaveClass("col-span-12");

    await user.click(screen.getByRole("button", { name: /Move Equipped Gear & Buffs earlier/i }));

    // Switch to AFK Focus preset via dock
    await user.click(within(dock).getByRole("button", { name: "AFK Focus" }));
    expect(screen.getByTestId("calc-widget-afk")).toBeInTheDocument();
    expect(screen.queryByTestId("calc-widget-gear")).not.toBeInTheDocument();

    await user.click(screen.getAllByRole("button", { name: /^Done$/i })[0]);
    expect(screen.queryByRole("region", { name: /Widget dock/i })).not.toBeInTheDocument();
  });

  it("filters OSRS Wiki Money Making Guide rows by Combat, Processing, Gathering, and Passive categories", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Eclipse", catalog);

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "start_skill_rankings") return { job_id: 1 };
      return null;
    });

    const rows: SkillRankingRow[] = [
      {
        target: { Combat: { Enemy: "MelvorBase:Goblin" } },
        skill_id: "MelvorBase:Combat",
        target_id: "MelvorBase:Goblin",
        display_name: "Goblin",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 120000,
        effective_target_xp_per_hr: 45000,
        total_combined_xp_per_hr: 45000,
        step_only_xp_per_hr: 45000,
        step_only_gp_per_hr: 120000,
        kills_per_hr: 180,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 1,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        rank_score: 120000,
      },
      {
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Smithing",
              recipe_id: "MelvorBase:SmeltBronzeBar",
              alternative_reward_mode_id: null,
            },
          },
        },
        skill_id: "MelvorBase:Smithing",
        target_id: "MelvorBase:SmeltBronzeBar",
        display_name: "Smelt Bronze Bar",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 65000,
        effective_target_xp_per_hr: 20000,
        total_combined_xp_per_hr: 30000,
        step_only_xp_per_hr: 40000,
        step_only_gp_per_hr: 70000,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 1,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        rank_score: 65000,
      },
      {
        target: { SkillAction: { Mining: { recipe_id: "MelvorBase:MineCopperOre" } } },
        skill_id: "MelvorBase:Mining",
        target_id: "MelvorBase:MineCopperOre",
        display_name: "Mine Copper Ore",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 32000,
        effective_target_xp_per_hr: 15000,
        total_combined_xp_per_hr: 15000,
        step_only_xp_per_hr: 15000,
        step_only_gp_per_hr: 32000,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 1,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        rank_score: 32000,
      },
      {
        target: { Passive: { Farming: { recipe_id: "MelvorBase:Potato" } } },
        skill_id: "MelvorBase:Farming",
        target_id: "MelvorBase:Potato",
        display_name: "Grow Potatoes",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 18000,
        effective_target_xp_per_hr: 9000,
        total_combined_xp_per_hr: 9000,
        step_only_xp_per_hr: 9000,
        step_only_gp_per_hr: 18000,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 0,
        passive_wall_hours: 1,
        afk_stall_warning: false,
        rank_score: 18000,
      },
    ];

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={() => {}}
        onOpenAfkSchedule={() => {}}
      />,
    );

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("start_skill_rankings", expect.anything());
    });

    act(() => {
      emitEvent("rankings:complete", {
        job_id: 1,
        total_rows: rows.length,
        rows,
      });
    });

    const catGroup = screen.getByRole("group", { name: /Money guide categories/i });
    expect(screen.getByTestId("ranking-row-MelvorBase:Goblin")).toBeInTheDocument();
    expect(screen.getByTestId("ranking-row-MelvorBase:SmeltBronzeBar")).toBeInTheDocument();

    // Filter Combat only
    await user.click(within(catGroup).getByRole("button", { name: "Combat" }));
    expect(screen.getByTestId("ranking-row-MelvorBase:Goblin")).toBeInTheDocument();
    expect(screen.queryByTestId("ranking-row-MelvorBase:SmeltBronzeBar")).not.toBeInTheDocument();

    // Filter Processing only
    await user.click(within(catGroup).getByRole("button", { name: "Processing" }));
    expect(screen.getByTestId("ranking-row-MelvorBase:SmeltBronzeBar")).toBeInTheDocument();
    expect(screen.queryByTestId("ranking-row-MelvorBase:MineCopperOre")).not.toBeInTheDocument();

    // Filter Gathering only
    await user.click(within(catGroup).getByRole("button", { name: "Gathering" }));
    expect(screen.getByTestId("ranking-row-MelvorBase:MineCopperOre")).toBeInTheDocument();
    expect(screen.queryByTestId("ranking-row-MelvorBase:Potato")).not.toBeInTheDocument();

    // Filter Passive only
    await user.click(within(catGroup).getByRole("button", { name: "Passive" }));
    expect(screen.getByTestId("ranking-row-MelvorBase:Potato")).toBeInTheDocument();
    expect(screen.queryByTestId("ranking-row-MelvorBase:Goblin")).not.toBeInTheDocument();
  });

  it("defaults Money Making Guide to Use Bank, toggles No Bank, and filters Endless vs Bank-Limited methods", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Eclipse", catalog);
    const seenReqs: Array<{ use_bank_stock?: boolean }> = [];
    let jobId = 0;

    mockInvoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "start_skill_rankings") {
        seenReqs.push(args.req as { use_bank_stock?: boolean });
        return { job_id: ++jobId };
      }
      return null;
    });

    const rows: SkillRankingRow[] = [
      {
        target: {
          SkillAction: {
            Artisan: {
              skill_id: "MelvorBase:Smithing",
              recipe_id: "MelvorBase:SmeltBronzeBar",
              alternative_reward_mode_id: null,
            },
          },
        },
        skill_id: "MelvorBase:Smithing",
        target_id: "MelvorBase:SmeltBronzeBar",
        display_name: "Smelt Bronze Bar",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 85000,
        effective_target_xp_per_hr: 20000,
        total_combined_xp_per_hr: 20000,
        step_only_xp_per_hr: 20000,
        step_only_gp_per_hr: 85000,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 0.75,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        is_endless: false,
        sustainable_hours: 0.75,
        uses_bank_stock: true,
        rank_score: 85000,
      },
      {
        target: { SkillAction: { Mining: { recipe_id: "MelvorBase:MineCopperOre" } } },
        skill_id: "MelvorBase:Mining",
        target_id: "MelvorBase:MineCopperOre",
        display_name: "Mine Copper Ore",
        icon: "",
        requirement_status: "Unlocked",
        true_net_gp_per_hr: 40000,
        effective_target_xp_per_hr: 15000,
        total_combined_xp_per_hr: 15000,
        step_only_xp_per_hr: 15000,
        step_only_gp_per_hr: 40000,
        death_probability: 0,
        lethal_oneshot_warning: false,
        active_hours: 1,
        passive_wall_hours: 0,
        afk_stall_warning: false,
        is_endless: true,
        sustainable_hours: null,
        uses_bank_stock: false,
        rank_score: 40000,
      },
    ];

    render(
      <RankingsView
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        onSelectTarget={() => {}}
        onOpenAfkSchedule={() => {}}
      />,
    );

    await waitFor(() => {
      expect(seenReqs.length).toBeGreaterThanOrEqual(1);
    });
    expect(seenReqs[0].use_bank_stock).toBe(true);

    act(() => {
      emitEvent("rankings:complete", {
        job_id: 1,
        total_rows: rows.length,
        rows,
      });
    });

    // Badges show Bank-Limited + runtime and ∞ Endless
    expect(screen.getByText(/Bank-Limited · 45m/i)).toBeInTheDocument();
    expect(
      within(screen.getByTestId("ranking-row-MelvorBase:MineCopperOre")).getByText(/∞ Endless/i),
    ).toBeInTheDocument();

    // Filter to Endless only -> hides bank-limited Smelt Bronze Bar
    const susGroup = screen.getByRole("group", { name: /Sustainability filter/i });
    await user.click(within(susGroup).getByRole("button", { name: /∞ Endless/i }));
    expect(screen.getByTestId("ranking-row-MelvorBase:MineCopperOre")).toBeInTheDocument();
    expect(screen.queryByTestId("ranking-row-MelvorBase:SmeltBronzeBar")).not.toBeInTheDocument();

    // Filter to Bank-Limited only -> shows Smelt Bronze Bar only
    await user.click(within(susGroup).getByRole("button", { name: /Bank-Limited/i }));
    expect(screen.getByTestId("ranking-row-MelvorBase:SmeltBronzeBar")).toBeInTheDocument();
    expect(screen.queryByTestId("ranking-row-MelvorBase:MineCopperOre")).not.toBeInTheDocument();

    // Toggle No Bank -> triggers fresh ranking scan with use_bank_stock: false
    const bankGroup = screen.getByRole("group", { name: /Bank stock sourcing mode/i });
    await user.click(within(bankGroup).getByRole("button", { name: /^No Bank$/i }));
    await waitFor(() => {
      expect(seenReqs[seenReqs.length - 1].use_bank_stock).toBe(false);
    });
  });

  it("shows locked enemies and their requirements without changing global preview settings", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    catalog.enemies = [
      {
        id: "MelvorBase:RedSlime",
        display_name: "Red Slime",
        icon_url: "mi2icon://localhost/red_slime.webp",
        levels: { "MelvorBase:Attack": 30 },
        damage_type: "MelvorBase:Physical",
        element: "MelvorBase:Neutral",
        area_ids: [],
        drop_item_ids: [],
        requirements: [],
      },
    ];
    catalog.enemies.push({
      ...catalog.enemies[0],
      id: "MelvorBase:IceSlime",
      display_name: "Ice Slime",
      requirements: [{ is_or: false, kind: { Level: { skill_id: "MelvorBase:Attack", level: 70 } } }],
    });
    const profile = createDefaultProfile("hero", "Eclipse", catalog);
    profile.skills["MelvorBase:Attack"] = { level: 50, xp: 103659 };
    profile.skills["MelvorBase:Strength"] = { level: 59, xp: 248448 };
    profile.skills["MelvorBase:Defence"] = { level: 50, xp: 107140 };
    profile.skills["MelvorBase:Hitpoints"] = { level: 55, xp: 166751 };
    profile.skills["MelvorBase:Prayer"] = { level: 43, xp: 52057 };

    render(
      <SkillMethodsWidget
        catalog={catalog}
        profile={profile}
        previewLocked={false}
        activeSkillId="MelvorBase:Combat"
        selectedTarget={{ Combat: { Enemy: "MelvorBase:RedSlime" } }}
        onSelectTarget={() => {}}
        mode="SteadyState"
        onChangeMode={() => {}}
        objective="TrueNetGpPerHr"
        report={null}
      />,
    );

    expect(screen.getByText(/Combat Level/i)).toBeInTheDocument();
    expect(screen.getByText(/Lv 66/i)).toBeInTheDocument();
    expect(screen.getByText("Red Slime")).toBeInTheDocument();
    expect(screen.getByText(/1 unlocked/i)).toBeInTheDocument();
    expect(screen.queryByText("Ice Slime")).not.toBeInTheDocument();
    const show = screen.getByRole("checkbox", { name: "Show locked items" });
    await user.click(show);
    expect(screen.getByText("Ice Slime")).toBeInTheDocument();
    expect(screen.getByText(/2 shown/i)).toBeInTheDocument();
    expect(screen.getByText(/Locked · .*70/i)).toBeInTheDocument();
    await user.click(show);
    expect(screen.queryByText("Ice Slime")).not.toBeInTheDocument();
  });

  it("supports global UI zoom controls, resizable sidebar, and resizable widget width/height with persistence", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const profile = createDefaultProfile("hero", "Eclipse", catalog);
    profile.skills["MelvorBase:Smithing"] = { level: 35, xp: 22406 };

    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") {
        return [
          {
            id: profile.id,
            name: profile.name,
            schema_version: 1,
            total_level: 100,
            is_demo: false,
            updated_at_epoch_ms: Date.now(),
          },
        ];
      }
      if (cmd === "load_profile") return profile;
      if (cmd === "start_chain_sim") return { job_id: 1 };
      if (cmd === "cancel_sim") return { channel: "all", new_generation: 1 };
      return null;
    });

    render(<App />);
    await user.click(screen.getByRole("button", {name: "Simulation Settings"}));
    await user.selectOptions(screen.getByLabelText("Calculator layout"), "osrsSplit");
    const smithingRailBtn = await screen.findByRole("button", { name: /Smithing\s+35/i });
    await user.click(smithingRailBtn);

    // 1. Zoom in via header stepper -> persists & updates indicator
    const zoomInBtn = screen.getByRole("button", { name: /^Zoom in$/i });
    await user.click(zoomInBtn);
    await user.click(zoomInBtn);
    expect(screen.getByRole("button", { name: /Reset zoom from 120% to 100%/i })).toBeInTheDocument();
    expect(document.documentElement.dataset.uiZoom).toBe("120");

    // 2. Resize sidebar via keyboard on vertical separator
    const sidebarResizer = screen.getByRole("separator", { name: /Resize sidebar width/i });
    sidebarResizer.focus();
    await user.keyboard("{ArrowRight}{ArrowRight}");
    expect(sidebarResizer).toHaveAttribute("aria-valuenow", "268");

    // 3. Resize Calculator widget width (3..12 cols) and height via separators
    const methodsWidthSep = screen.getByRole("separator", {
      name: /Resize Skill Methods Table width/i,
    });
    methodsWidthSep.focus();
    await user.keyboard("{ArrowRight}{ArrowRight}");
    expect(methodsWidthSep).toHaveAttribute("aria-valuenow", "9");
    expect(screen.getByTestId("calc-widget-methods")).toHaveClass("xl:col-span-9");

    const methodsHeightSep = screen.getByRole("separator", {
      name: /Resize Skill Methods Table height/i,
    });
    methodsHeightSep.focus();
    await user.keyboard("{ArrowDown}");
    expect(methodsHeightSep).toHaveAttribute("aria-valuenow", "520");

    // 4. Reset Zoom, Sidebar & Widget Sizes from Settings popover
    await user.click(screen.getByRole("button", { name: /Simulation Settings/i }));
    await user.click(screen.getByRole("button", { name: /Reset Zoom, Sidebar & Widget Sizes/i }));
    expect(screen.getByRole("button", { name: /Reset zoom from 100% to 100%/i })).toBeInTheDocument();
    expect(sidebarResizer).toHaveAttribute("aria-valuenow", "236");
    expect(methodsWidthSep).toHaveAttribute("aria-valuenow", "7");

    // 5. Typing a multi-digit goal target level (e.g. 75) works cleanly without jumping to the cap
    const goalLevelInput = screen.getByLabelText(/Goal target level/i);
    await user.click(goalLevelInput);
    await user.clear(goalLevelInput);
    await user.type(goalLevelInput, "75");
    expect(goalLevelInput).toHaveValue("75");
    await user.keyboard("{Enter}");
    expect(goalLevelInput).toHaveValue("75");
  });
  it("compares only the chosen skill by XP and net GP without starting an item job", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const requests: string[] = [];
    mockInvoke.mockImplementation(async (cmd: string, args) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [];
      if (cmd === "start_skill_rankings") {
        requests.push(args.req.skill_id);
        return { job_id: requests.length };
      }
      if (cmd === "start_chain_sim") return { job_id: 25 };
      return null;
    });
    render(<App/>);
    await screen.findByRole("heading", {name:"Smithing"});
    const rail = screen.getByRole("complementary", {name:"Skill directory"});
    expect(within(rail).queryByRole("button", {name:/Smelt Bronze Bar/i})).not.toBeInTheDocument();
    await waitFor(() => expect(requests).toEqual(["MelvorBase:Smithing"]));
    await user.click(within(rail).getByRole("button",{name:/Mining Lv/}));
    await waitFor(() => expect(requests.at(-1)).toBe("MelvorBase:Mining"));
    const row = (name:string, rate:number, gold:number):SkillRankingRow => ({
      target: {SkillAction:{Mining:{recipe_id:name}}}, skill_id:"MelvorBase:Mining",
      target_id:name,display_name:name,icon:"",requirement_status:"Unlocked",
      true_net_gp_per_hr:gold,effective_target_xp_per_hr:rate,total_combined_xp_per_hr:rate+2000,
      step_only_xp_per_hr:rate+1000,step_only_gp_per_hr:gold+500,death_probability:0,
      lethal_oneshot_warning:false,active_hours:1,passive_wall_hours:0,afk_stall_warning:false,rank_score:rate,
    });
    const gear = { ...createEmptySkillLoadout(), toolbelt: { Pickaxe: "SteelPickaxe" } };
    const rows=[{...row("Rich ore",1500,22000), loadout_node_key:"Ore", recommended_loadout:gear},
      row("Quick ore",4800,-1200),
      {...row("Unrelated",9000,99000),skill_id:"MelvorBase:Smithing"}];
    await act(async()=>emitEvent("rankings:complete",{job_id:requests.length,rows,total_rows:rows.length}));
    const table = within(await screen.findByRole("table",{name:/Mining XP and gold/}));
    expect(table.getAllByRole("row")[1]).toHaveTextContent("Quick ore");
    expect(table.getByText("4,800")).toBeInTheDocument();
    expect(table.getByText("-1,200")).toBeInTheDocument();
    expect(table.queryByText("Unrelated")).not.toBeInTheDocument();
    await user.click(table.getByRole("button",{name:"Net GP/hr"}));
    expect(table.getAllByRole("row")[1]).toHaveTextContent("Rich ore");
    expect(requests).toHaveLength(2);
    expect(mockInvoke.mock.calls.some(([cmd])=>cmd==="start_chain_sim")).toBe(false);
    await user.selectOptions(screen.getByLabelText("Training supplies"), "self");
    await waitFor(() => expect(requests).toHaveLength(3));
    await act(async()=>emitEvent("rankings:complete",{job_id:requests.length,rows,total_rows:rows.length}));
    await screen.findByText("Rich ore");
    const goal=screen.getByRole("spinbutton",{name:"Target level"});
    await user.clear(goal);
    await user.type(goal,"75{Enter}");
    await user.click(table.getByRole("button",{name:"Open Rich ore"}));
    await waitFor(()=>expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim",{req:expect.objectContaining({
      mode:{TargetLevel:{skill_id:"MelvorBase:Mining",target_level:75}},
      target:rows[0].target,
      self_supply_quantity:true,
      node_overrides:{Ore:{loadout:gear}},
    })}));
    expect(screen.getByLabelText("Ingredient supply")).toHaveValue("self");
    await user.click(screen.getByRole("button",{name:/Mining training methods/}));
    expect(await screen.findByText("Rich ore")).toBeInTheDocument();
    const returned = within(screen.getByRole("table", {name:/Mining XP and gold/}));
    expect(returned.getAllByRole("row")[1]).toHaveTextContent("Rich ore");
    expect(screen.getByLabelText("Training supplies")).toHaveValue("self");
    expect(screen.getByRole("spinbutton",{name:"Target level"})).toHaveValue(75);
  });

  it("reopens the actual bank-first XP batch and resupply warning when the skill is maxed", async ({ onTestFinished }) => {
    clearSimCache();
    onTestFinished(() => clearSimCache());
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const recipe = catalog.recipes[0];
    const profile = createDefaultProfile("max", "Max", catalog);
    profile.skills[recipe.skill_id] = { level: 99, xp: 13_034_431 };
    const row: SkillRankingRow = {
      target: recipe.target, skill_id: recipe.skill_id, target_id: recipe.id,
      display_name: recipe.display_name, icon: "", requirement_status: "Unlocked",
      true_net_gp_per_hr: 100, effective_target_xp_per_hr: 1200,
      total_combined_xp_per_hr: 1200, step_only_xp_per_hr: 1200, step_only_gp_per_hr: 100,
      actions_per_hr: 100, death_probability: 0, lethal_oneshot_warning: false,
      active_hours: 1, passive_wall_hours: 0, afk_stall_warning: false, rank_score: 1200,
      uses_bank_stock: true, is_endless: false, sustainable_hours: 1,
      stock_warning: "Larger order could not be verified.",
      calculator_settings: {
        mode: { TargetQuantity: 100 }, objective: "EffectiveTargetXpPerHr",
        denominator: "WallClockMax", progression_mode: "Dynamic", steady_state_hours: 24,
        use_bank_for_submaterials: true, afk_schedule: "Continuous", preview_locked: false, fund_gp: true,
      },
    };
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [{ id: profile.id, name: profile.name, schema_version: 1,
        total_level: 100, is_demo: false, updated_at_epoch_ms: Date.now() }];
      if (cmd === "load_profile") return profile;
      if (cmd === "start_skill_rankings") return { job_id: 17 };
      if (cmd === "start_chain_sim") return { job_id: 25 };
      return null;
    });
    render(<App />);
    await screen.findByText(/Maximum level reached/);
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("start_skill_rankings", expect.anything()));
    act(() => emitEvent("rankings:complete", { job_id: 17, rows: [row], total_rows: 1 }));
    await user.click(await screen.findByRole("button", { name: "Open Smelt Bronze Bar" }));
    await waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", {
      req: expect.objectContaining({ ...row.calculator_settings, target: row.target, self_supply_quantity: false }),
    }));
    expect(screen.getByText(/Representative sample of 100/)).toHaveTextContent(row.stock_warning!);
    await user.click(screen.getByRole("button", { name: /Smithing training methods/ }));
    expect(await screen.findByText(/Maximum level reached/)).toBeInTheDocument();
    expect(screen.queryByText(/Representative sample of 100/)).toBeNull();
  });

  it("previews locked XP methods locally without changing the saved plan or the next unlocked method", async ({ onTestFinished }) => {
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: storage.set.bind(storage),
      removeItem: storage.delete.bind(storage),
    });
    onTestFinished(() => {
      vi.unstubAllGlobals();
      clearSimCache();
    });
    clearSimCache();
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const base = catalog.recipes[0];
    const skill_id = base.skill_id;
    const recipe_id = "MelvorBase:SmeltIronBar";
    const iron = {
      ...base, id: recipe_id, display_name: "Smelt Iron Bar",
      requirements: [{ is_or: false, kind: { Level: { skill_id, level: 15 } } }],
      target: { SkillAction: { Artisan: { skill_id, recipe_id, alternative_reward_mode_id: null } } },
    };
    catalog.recipes.push(iron);
    const bronze: SkillRankingRow = {
      target: base.target, skill_id, target_id: base.id, display_name: base.display_name, icon: "",
      requirement_status: "Unlocked", true_net_gp_per_hr: 100, effective_target_xp_per_hr: 1200,
      total_combined_xp_per_hr: 1200, step_only_xp_per_hr: 1200, step_only_gp_per_hr: 100,
      actions_per_hr: 100, death_probability: 0, lethal_oneshot_warning: false,
      active_hours: 1, passive_wall_hours: 0, afk_stall_warning: false, rank_score: 1200,
    };
    const locked: SkillRankingRow = {
      ...bronze, target: iron.target, target_id: iron.id, display_name: iron.display_name,
      requirement_status: { Locked: [{ kind: "Level", description: "Requires Smithing 15", target_id: skill_id, current: 1, required: 15 }] },
    };
    const scans: boolean[] = [];
    const plans: boolean[] = [];
    let profileId = "";
    mockInvoke.mockImplementation(async (cmd: string, args) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [];
      if (cmd === "start_skill_rankings") {
        profileId = args.req.profile.id;
        return { job_id: scans.push(args.req.preview_locked) };
      }
      if (cmd === "start_chain_sim") return { job_id: 10 + plans.push(args.req.preview_locked) };
      return null;
    });
    render(<App />);
    await waitFor(() => expect(scans).toEqual([false]));
    const finish = async (rows: SkillRankingRow[]) =>
      act(async () => emitEvent("rankings:complete", { job_id: scans.length, rows, total_rows: rows.length }));
    await finish([bronze]);
    const show = screen.getByRole("checkbox", { name: "Show locked items" });
    expect(show).not.toBeChecked();
    expect(screen.queryByText(iron.display_name)).not.toBeInTheDocument();
    writePlan(profileId, {
      target: base.target, mode: { TargetQuantity: 47 }, selfSupply: true,
      fingerprint: catalog.fingerprint?.melvor_base_md5 ?? "", objective: "FastestTime",
      progressionMode: "Dynamic", nodeOverrides: {}, keepByproducts: [],
      denominator: "ActiveTime", previewLocked: false, trialDepth: 2000, baseline: null,
    });
    const before = readPlan(profileId, catalog);
    expect(before?.mode).toEqual({ TargetQuantity: 47 });
    await user.click(show);
    await waitFor(() => expect(scans).toEqual([false, true]));
    await finish([bronze, locked]);
    expect(screen.getByText(/Locked · Preview · Requires Smithing 15/)).toBeInTheDocument();
    expect(screen.getAllByText(/≈ .* crafts/)).toHaveLength(2);
    expect(plans).toEqual([]);
    await user.type(screen.getByRole("searchbox", { name: "Filter methods" }), "iron");
    expect(screen.queryByText(base.display_name)).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Preview Smelt Iron Bar" }));
    await waitFor(() => expect(plans).toEqual([true]));
    expect(screen.getByText(/Locked item preview/)).toBeInTheDocument();
    expect(readPlan(profileId, catalog)).toEqual(before);
    await user.click(screen.getByRole("button", { name: /Smithing training methods/ }));
    await screen.findByText(iron.display_name);
    const again = screen.getByRole("checkbox", { name: "Show locked items" });
    expect(again).toBeChecked();
    await user.click(again);
    expect(screen.queryByText(iron.display_name)).not.toBeInTheDocument();
    await user.click(await screen.findByRole("button", { name: "Open Smelt Bronze Bar" }));
    await waitFor(() => expect(plans).toEqual([true, false]));
    expect(scans).toEqual([false, true]);
    expect(readPlan(profileId, catalog)?.mode).toHaveProperty("TargetLevel");
  });

  it("keeps item planning available via Ctrl+K and sends the edited quantity and supply policy", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    let jobId = 0;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [];
      if (cmd === "start_chain_sim") return { job_id: ++jobId };
      return null;
    });
    render(<App />);
    await screen.findByRole("tab", { name: "XP Calculator" });
    await screen.findByRole("button", { name: /Plan an item/ });
    await user.keyboard("{Control>}k{/Control}");
    const picker = await screen.findByRole("combobox", { name: "Search target" });
    await waitFor(() => expect(picker).toHaveFocus());
    await user.type(picker, "Smelt Bronze");
    await user.click(await screen.findByRole("option", { name: /Smelt Bronze Bar/i }));
    const quantity = await screen.findByRole("textbox", { name: "Target quantity" });
    await user.clear(quantity);
    await user.type(quantity, "47{Enter}");
    await user.selectOptions(screen.getByLabelText("Ingredient supply"), "self");
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("start_chain_sim", {
        req: expect.objectContaining({
          mode: { TargetQuantity: 47 },
          self_supply_quantity: true,
          target: catalog.recipes[0].target,
        }),
      }),
    );
    await user.keyboard("{Control>}k{/Control}");
    await waitFor(() => expect(screen.getByRole("combobox", { name: "Search target" })).toHaveFocus());
    await user.click(screen.getByRole("button", { name: /Mining Lv/ }));
    expect(await screen.findByRole("heading", {name:"Mining"})).toBeInTheDocument();
    expect(screen.queryByRole("textbox", {name:"Target quantity"})).not.toBeInTheDocument();
  });

  it("migrates legacy v1 and v2 layouts to Companion while keeping post-upgrade v3 choices", () => {
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: storage.get.bind(storage), setItem: storage.set.bind(storage) });
    try {
      const original = loadWidgetLayout("osrsSplit");
      const studio = { preset: "studio", widgets: [{ id: "methods", span: 7 }, { id: "chain", span: 5 }] } as const;
      const custom = { preset: "custom", widgets: [{ id: "gear", span: 8, heightPx: 490 }] } as const;
      storage.set("mi2.calc.widgetLayout.v1", JSON.stringify(original));
      expect(loadWidgetLayout("companion").preset).toBe("companion");
      storage.set("mi2.calc.widgetLayout.v2", JSON.stringify(studio));
      expect(loadWidgetLayout("companion").preset).toBe("companion");
      storage.set("mi2.calc.widgetLayout.v2", JSON.stringify(custom));
      expect(loadWidgetLayout("companion").preset).toBe("companion");
      saveWidgetLayout(original);
      expect(loadWidgetLayout("companion")).toEqual(original);
      expect(storage.has("mi2.calc.widgetLayout.v3")).toBe(true);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("preserves legacy v1 and v2 custom layouts in loadCustomWidgetLayout without side effects", () => {
    const storage = new Map<string, string>();
    const setItem = vi.fn(storage.set.bind(storage));
    vi.stubGlobal("localStorage", { getItem: storage.get.bind(storage), setItem });
    try {
      const companion = loadWidgetLayout("companion");
      const customV1 = { preset: "custom", widgets: [{ id: "gear", span: 8, heightPx: 490 }] } as const;
      const customV2 = { preset: "custom", widgets: [{ id: "roi", span: 6, heightPx: 380 }] } as const;
      storage.set("mi2.calc.widgetLayout.v1", JSON.stringify(customV1));
      setItem.mockClear();
      expect(loadWidgetLayout("companion")).toEqual(companion);
      expect(loadCustomWidgetLayout()).toEqual(customV1);
      expect(setItem).not.toHaveBeenCalled();

      storage.set("mi2.calc.widgetLayout.v2", JSON.stringify(customV2));
      setItem.mockClear();
      expect(loadWidgetLayout("companion")).toEqual(companion);
      expect(loadCustomWidgetLayout()).toEqual(customV2);
      expect(setItem).not.toHaveBeenCalled();

      saveWidgetLayout(companion);
      expect(loadWidgetLayout()).toEqual(companion);
      expect(loadCustomWidgetLayout()).toEqual(customV2);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("restores a goal per profile and clears stale sources when the game catalog changes", () => {
    const catalog = buildCatalog();
    if (!catalog.fingerprint) throw new Error("Missing catalog fixture fingerprint");
    const plan: SavedPlan = {
      fingerprint: catalog.fingerprint.melvor_base_md5,
      target: catalog.recipes[0].target,
      mode: { TargetQuantity: 47 },
      selfSupply: true,
      objective: "FastestTime",
      progressionMode: "Dynamic",
      nodeOverrides: { ore: { use_bank_first: true } },
      keepByproducts: ["ore"],
      denominator: "ActiveTime",
      view: "afk",
      previewLocked: false,
      trialDepth: 2000,
      baseline: null,
    };
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: storage.get.bind(storage),
      setItem: storage.set.bind(storage),
    });
    try {
      writePlan("first", { ...plan, mode: { TargetLevel: { target_level: 100 } } });
      expect(readPlan("first", catalog)).toBeNull();
      writePlan("first", { ...plan, mode: { TargetXp: { xp_gain: 150_000_000 } } });
      expect(readPlan("first", catalog)?.mode).toEqual({ TargetXp: { xp_gain: 150_000_000 } });
      writePlan("first", plan);
      expect(readPlan("other", catalog)).toBeNull();
      expect(readPlan("first", catalog)).toEqual(plan);
      catalog.fingerprint.melvor_base_md5 = "next-patch";
      expect(readPlan("first", catalog)).toEqual({ ...plan, nodeOverrides: {}, keepByproducts: [] });
      catalog.recipes = [];
      expect(readPlan("first", catalog)).toBeNull();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("requires an explicit review and a successful save before installing", async () => {
    const user = userEvent.setup();
    const catalog = buildCatalog();
    const updates = await import("../../lib/updater");
    const check = vi.spyOn(updates, "checkForOtaUpdate").mockResolvedValue({
      status: "available",
      version: "0.1.10",
      currentVersion: "0.1.9",
      notes: "Improved navigation",
      releaseNotes: [],
      pubDate: null,
    });
    const install = vi.spyOn(updates, "downloadAndInstallOtaUpdate").mockResolvedValue({
      status: "error",
      phase: "download",
      version: "0.1.10",
      currentVersion: "0.1.9",
      message: "Download interrupted",
    });
    let failSave = true;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_sync_status") return buildSyncStatus(catalog);
      if (cmd === "get_catalog_index") return catalog;
      if (cmd === "list_profiles") return [];
      if (cmd === "save_profile" && failSave) throw new Error("Unable to save");
      if (cmd === "start_chain_sim") return { job_id: 1 };
      return null;
    });
    render(<App />);
    await user.click(screen.getByRole("tab", { name: /Profile & Loadouts/ }));
    await user.type(await screen.findByLabelText("Profile Name"), " edits");
    await user.click(screen.getByRole("button", { name: /App updates/ }));
    await user.click(screen.getByRole("button", { name: "Check for updates" }));
    expect(check).toHaveBeenCalledOnce();
    expect(screen.getByText("Improved navigation")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await user.click(screen.getByRole("button", { name: /Update available/ }));
    expect(install).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Save & restart" }));
    await screen.findByText("Profile save failed");
    expect(install).not.toHaveBeenCalled();
    failSave = false;
    await user.click(screen.getByRole("button", { name: "Save & restart" }));
    await screen.findByText("Download interrupted");
    expect(install).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Retry & restart" })).toBeEnabled();
    check.mockRestore();
    install.mockRestore();
  });

  it("clarifies Thieving stealth vs target perception and distinguishes Needs Inputs from Endless", async () => {
    const { ThievingAdvisoryBadge } = await import("../ThievingAdvisoryCard");
    render(
      <ThievingAdvisoryBadge
        advisory={{
          recipe_id: "MelvorBase:Archivist",
          stealth: 129,
          perception: 550,
          success_chance: 229 / 650,
          min_success_threshold: 0.85,
          meets_threshold: false,
          stealth_needed_for_threshold: 324,
          stealth_needed_for_100: 421,
          levels_needed_for_threshold: 324,
          levels_needed_for_100: 421,
          max_damage: 140,
          damage_avoidance_chance: 0,
          stun_avoidance_chance: 0,
          max_hitpoints: 500,
          auto_eat_threshold_hp: 125,
          needs_food: true,
          lethal_oneshot_warning: true,
          estimated_food_per_hr: 0,
          damage_per_hr: 0,
          summary_badge: "35% · Need +324 Stealth for 85%",
          suggestions: [],
        }}
        defaultExpanded
      />,
    );
    expect(
      screen.getByText(/Your Stealth 129 vs Target Perception 550 \(35% · Need 453 total for 85%\)/i),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/\+324 more Stealth \(453 total\) for 85% min/i),
    ).toBeInTheDocument();
  });
});
