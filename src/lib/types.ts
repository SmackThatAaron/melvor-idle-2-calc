// Exact 1:1 TypeScript wire types matching Rust serde JSON representations
// across `mi2-pck`, `mi2-data`, `mi2-save`, `mi2-sim`, and `mi2-tauri`.

export const PROFILE_SCHEMA_VERSION = 1;
export const MAX_LIVE_SKILL_LEVEL = 99;
export const HUNTING_JOURNAL_LEVEL_CAP = 25;

// ==================== Core Data & Schema Primitives ====================

export interface GameFingerprint {
  binary_size: number;
  binary_mtime_secs: number;
  melvor_base_md5: string;
  pck_entry_count: number;
}

export type SteamPlatform = "Linux" | "Windows" | "MacOS";

export interface SteamInstallDto {
  root_dir: string;
  binary_path: string;
  platform: SteamPlatform;
  fingerprint: GameFingerprint | null;
}

export type SchemaWarningKind =
  | "UnknownField"
  | "UnknownObjectCollection"
  | "UnknownModifier"
  | "UnknownRequirement"
  | "UnknownCondition"
  | "UnknownScaling"
  | "UnknownCapability";

export interface SchemaWarning {
  kind: SchemaWarningKind;
  path: string;
  key: string;
  detail: string;
}

export interface Tier1FilterStats {
  raw_items: number;
  live_items: number;
  stripped_items: string[];
  reachability_iterations: number;
  raw_bonfires: number;
  live_bonfires: number;
  raw_shop_purchases: number;
  live_shop_purchases: number;
  raw_enemies: number;
  live_enemies: number;
  raw_combat_areas: number;
  live_combat_areas: number;
  raw_dungeons: number;
  live_dungeons: number;
  raw_quests: number;
  live_quests: number;
  raw_pets: number;
  live_pets: number;
  raw_imbuements: number;
  live_imbuements: number;
  raw_artisan_recipes: number;
  live_artisan_recipes: number;
  raw_equipment_slots: number;
  live_equipment_slots: number;
  raw_prayer_slots: number;
  live_prayer_slots: number;
  raw_farming_categories: number;
  live_farming_categories: number;
}

export interface SyncStatusDto {
  synced: boolean;
  patch_updated: boolean;
  install: SteamInstallDto | null;
  fingerprint: GameFingerprint | null;
  cache_dir: string;
  icons_cached: number;
  item_count: number;
  skill_count: number;
  enemy_count: number;
  dungeon_count: number;
  unmodeled_schema_warnings: SchemaWarning[];
  tier1_stats: Tier1FilterStats | null;
  synced_at_epoch_ms: number | null;
  message: string;
}

export interface ItemQty {
  item_id: string;
  quantity: number;
}

export interface CurrencyQty {
  currency_id: string;
  quantity: number;
}

export interface CostBundle {
  items: ItemQty[];
  currencies: CurrencyQty[];
}

// ==================== Requirements ====================

export type RequirementKind =
  | { Level: { skill_id: string; level: number } }
  | { ShopPurchase: { purchase_id: string; amount: number } }
  | { QuestComplete: { quest_id: string } }
  | {
      QuestStepActive: {
        quest_id: string;
        step: number;
        task: number | null;
        goal_id_incomplete: string | null;
      };
    }
  | {
      QuestTaskGoalActive: {
        quest_id: string;
        step: number;
        task: number;
        goal_id: string;
      };
    }
  | { MasteryGuildRank: { skill_id: string; rank_id: string } }
  | { AstrologyMajorNodeUnlocked: { major_node_id: string } }
  | { AstrologyMinorNodeUnlockCount: { constellation_id?: string | null; count: number } }
  | { AstrologyMajorNodeUnlockCount: { constellation_id?: string | null; count: number } }
  | { AgilityTechniqueLevel: { technique_id: string; level: number } }
  | { AgilityNumTechniquesLevel: { num_techniques: number; level: number } }
  | { AgilityShortcutsCreated: { count: number } }
  | { EquipmentItemEquipped: { item_id: string; quantity: number } }
  | { ToolbeltItemEquipped: { skill_id: string; item_id: string; quantity: number } }
  | { CharacterUsingCombatStyle: { style_id: string } }
  | { PetUnlocked: { pet_id: string } }
  | { ValueStatistic: { statistic_id: string; value: number } }
  | { RanchingAnimalStatistic: { statistic_id: string; animal_id: string; value: number } }
  | { HuntingMaxLevelAnimals: { level: number; count: number } }
  | { HuntingUniqueRareSpeciesFound: { count: number } }
  | { HuntingUniqueCollectablesFound: { count: number } }
  | { ItemStatistic: { statistic_id: string; item_id: string; value: number } }
  | { EnemyStatistic: { statistic_id: string; enemy_id: string; value: number } }
  | { DungeonStatistic: { statistic_id: string; dungeon_id: string; value: number } }
  | { SlayerMasterStatistic: { statistic_id: string; master_id: string; value: number } }
  | { AgilityCourseStatistic: { statistic_id: string; course_id: string; value: number } }
  | { AstrologyEventStatistic: { statistic_id: string; event_id: string; value: number } }
  | { HuntingAnimalStatistic: { statistic_id: string; animal_id: string; value: number } }
  | { HuntingAnimalSpecies: { statistic_id: string; species_id: string; value: number } }
  | { FarmingRecipeStatistic: { statistic_id: string; recipe_id: string; value: number } }
  | { CurrencyStatistic: { statistic_id: string; currency_id: string; value: number } }
  | "DemoLocked"
  | { RuntimeState: { state_type: string; data: unknown } }
  | { Unknown: { raw_type: string; data: unknown } };

export interface Requirement {
  is_or: boolean;
  kind: RequirementKind;
}

export function skillRequirementLevel(reqs: Requirement[], skillId: string): number {
  let level = 1;
  for (const {kind} of reqs) {
    if (kind && typeof kind === "object" && "Level" in kind && kind.Level.skill_id === skillId) {
      level = Math.max(level,kind.Level.level);
    }
  }
  return level;
}

export interface UnmetRequirement {
  kind: string;
  description: string;
  target_id: string | null;
  required: number | null;
  current: number | null;
}

export type RequirementStatus = "Unlocked" | { Locked: UnmetRequirement[] };

// ==================== Player Profile ====================

export interface ProfileSummary {
  id: string;
  name: string;
  schema_version: number;
  total_level: number;
  is_demo: boolean;
  updated_at_epoch_ms: number;
}

export interface SkillProgress {
  level: number;
  xp: number;
}

export interface HuntingAnimalProgress {
  discovered: boolean;
  journal_level: number;
  journal_xp: number;
}

export interface HuntingAnimalConfig {
  selected_trap?: string | null;
  use_bait: boolean;
  trapless_enabled: boolean;
}

export interface AgilityTechniqueProgress {
  level: number;
  xp: number;
}

export interface AstrologyConstellationState {
  knowledge: number;
  unlocked_minor_nodes: string[];
  unlocked_major_nodes: string[];
}

export interface ActiveAstrologyBonusEvent {
  event_id: string;
  charges_left: number;
  is_activated: boolean;
}

export interface ActiveRareBonusEvent {
  event_id: string;
  charges_left: number;
  is_activated: boolean;
}

export interface OwnedPool {
  owned_items: string[];
  bank_quantities: Record<string, number>;
  consumable_quantities: Record<string, number>;
  currencies: Record<string, number>;
}

export type DepletionMode = "Deplete" | "SelfSustain" | "Infinite";

export interface ConsumableSlotConfig {
  item_id: string;
  depletion_mode: DepletionMode;
  quantity_override?: number | null;
  enabled: boolean;
}

export interface SkillLoadout {
  equipment: Record<string, string>;
  toolbelt: Record<string, string>;
  food?: ConsumableSlotConfig | null;
  potion?: ConsumableSlotConfig | null;
  bait?: ConsumableSlotConfig | null;
  trap?: ConsumableSlotConfig | null;
  ammo?: ConsumableSlotConfig | null;
  extra_consumables: Record<string, ConsumableSlotConfig>;
  attack_stance?: string | null;
  magic_spell?: string | null;
  magic_imbuement?: string | null;
  prayers: Record<string, string>;
  rune_depletion_mode: DepletionMode;
  prayer_depletion_mode: DepletionMode;
  trapless_enabled: boolean;
}

export interface SlayerMasterConfig {
  blocked_enemies: string[];
  skipped_enemies: string[];
  extended_enemies: string[];
  auto_slayer: boolean;
  resume_current_task?: boolean;
  /** A newly rolled simulation assignment still needs its skip or extension decision. */
  pending_assignment?: boolean;
  current_task_enemy?: string | null;
  current_task_length: number;
  current_task_progress: number;
}

export interface SlayerPreferences {
  masters: Record<string, SlayerMasterConfig>;
  global_skip_enemies: string[];
  enemy_loadouts: Record<string, SkillLoadout>;
}

export type FarmingCrop =
  | { state: "growing"; ticks_left: number }
  | { state: "regrowing"; ticks_left: number; regrows_remaining: number }
  | { state: "ready"; item_id: string; quantity: number; regrows_remaining: number };

export interface FarmingPlotAssignment {
  crop?: FarmingCrop | null;
  recipe_id?: string | null;
  providing_bonuses: boolean;
  is_growing?: boolean | null;
  is_watered?: boolean;
  compost_item_id?: string | null;
  selected_recipe_id?: string | null;
  selected_compost_item_id?: string | null;
  auto_plant: boolean;
  auto_harvest: boolean;
  auto_compost: boolean;
  auto_water: boolean;
}

export interface FarmingProfileState {
  bonus_ticks_left?: Record<string, number>;
  grain_mill?: {
    recipe_id?: string | null;
    ticks_left?: number | null;
    hopper: Record<string, number>;
    ready?: [string, number] | null;
  };
  unlocked_plots: string[];
  plot_assignments: Record<string, FarmingPlotAssignment>;
  manual_checkin_lag_hours: number;
  displace_global_buffs: boolean;
  default_compost_item?: string | null;
  default_water_plots: boolean;
}

export interface RanchingAnimalSlot {
  animal_id: string;
  variant_id?: string | null;
  count: number;
}

export interface RanchingEnclosureAssignment {
  enclosure_id: string;
  active_upgrades: string[];
  animals: RanchingAnimalSlot[];
  auto_buy_animals: string[];
}

export interface RanchingSnapshot {
  maintenance_ticks: number | null;
  food_ticks: number | null;
  product_ticks: number | null;
  treat_ticks: number | null;
  lands: Record<string, {
    enclosure_id: string;
    maintenance: number;
    custom_ticks: number | null;
    breed_ticks?: number | null;
    animals: Array<{
      animal_id: string;
      variant_id: string | null;
      active_treats: string[];
      is_sick: boolean;
      hunger: number;
      safety: number;
      satisfaction: number;
      wants_pets: boolean;
      pet_count: number;
      lifespan_ticks: number;
      variant_ticks: number;
      pet_ticks: number;
    }>;
  }>;
}

export interface RanchingProfileState {
  snapshot?: RanchingSnapshot | null;
  unlocked_lands: string[];
  enclosures: Record<string, RanchingEnclosureAssignment>;
  discovered_variants: Record<string, number>;
  blacklisted_treats: string[];
  manual_checkin_lag_hours: number;
  displace_global_buffs: boolean;
}

export type AfkSchedule =
  | "Continuous"
  | { SingleWindow: { hours: number; offline_cap_hours?: number | null } }
  | { Repeating: number[] };

export type TimeWeatherConfig =
  | "AverageFullCycle"
  | { Pinned: { day_segment?: string | null; weather_type?: string | null } };

export interface QuestGoalProgress {
  progress: number;
  is_complete: boolean;
  is_active: boolean;
}

export interface QuestTaskProgress {
  task_index: number;
  task_id?: string | null;
  is_active: boolean;
  is_complete: boolean;
  goals?: Record<string, QuestGoalProgress>;
}

export interface ActiveQuestStepProgress {
  step: number;
  tasks?: Record<string, QuestTaskProgress>;
}

export interface PlayerProfile {
  current_hp?: number | null;
  hunting_auto_swap?: boolean;
  hunting_survey_blocked?: boolean;
  schema_version: number;
  id: string;
  name: string;
  gamemode: string;
  updated_at_epoch_ms: number;
  source_save_path?: string | null;
  source_save_version?: number | null;
  skills: Record<string, SkillProgress>;
  shop_purchases: Record<string, number>;
  /** Quests with claimed rewards that satisfy completion requirements. */
  completed_quests: string[];
  claimable_quests?: string[];
  active_quest_steps: Record<string, number>;
  active_quest_step_progress?: Record<string, ActiveQuestStepProgress>;
  mastery_guild_ranks: Record<string, string[]>;
  mastery_guild_task_progress?: Record<string, Record<string, MasteryTaskProgress>>;
  mastery_guild_bonuses: string[];
  owned_pets: string[];
  equipped_items: Record<string, number>;
  equipped_toolbelt_items: Record<string, number>;
  discovered_items: string[];
  item_statistics: Record<string, Record<string, number>>;
  enemy_statistics: Record<string, Record<string, number>>;
  dungeon_statistics: Record<string, Record<string, number>>;
  slayer_master_statistics: Record<string, Record<string, number>>;
  agility_course_statistics: Record<string, Record<string, number>>;
  astrology_event_statistics: Record<string, Record<string, number>>;
  hunting_animal_statistics: Record<string, Record<string, number>>;
  hunting_species_statistics: Record<string, Record<string, number>>;
  farming_recipe_statistics: Record<string, Record<string, number>>;
  currency_statistics: Record<string, Record<string, number>>;
  ranching_animal_statistics?: Record<string, Record<string, number>>;
  simple_statistics?: Record<string, number>;
  hunting_unique_rare_species_found?: number;
  hunting_unique_collectables_found?: number;
  woodcutting_overgrowth?: Record<string, Record<string, number>>;
  hunting_journal: Record<string, HuntingAnimalProgress>;
  hunting_selected_animal?: string | null;
  hunting_animal_configs?: Record<string, HuntingAnimalConfig>;
  agility_techniques: Record<string, AgilityTechniqueProgress>;
  agility_shortcuts: string[];
  active_agility_course?: string | null;
  active_agility_path?: string | null;
  astrology_constellations: Record<string, AstrologyConstellationState>;
  active_astrology_bonus_event?: ActiveAstrologyBonusEvent | null;
  active_rare_bonus_events?: Record<string, ActiveRareBonusEvent>;
  rare_bonus_timer_ticks?: Record<string, number>;
  unlocked_farming_plots: string[];
  unlocked_ranching_lands: string[];
  unlocked_ranching_enclosures: Record<string, string>;
  thieving_distractions: string[];
  thieving_heist_bonuses: string[];
  preferred_sources: Record<string, string>;
  keep_items?: string[];
  locked_bank_items?: string[];
  bank_placeholders?: string[];
  is_demo: boolean;
  owned_pool: OwnedPool;
  skill_loadouts: Record<string, SkillLoadout>;
  slayer_preferences: SlayerPreferences;
  slayer_current_task_extended?: string[];
  farming: FarmingProfileState;
  ranching: RanchingProfileState;
  afk_schedule: AfkSchedule;
  offline_cap_hours?: number | null;
  time_weather: TimeWeatherConfig;
}

// ==================== Save Import DTOs ====================

export interface SaveHeaderPreview {
  version: number;
  uuid: string;
  character_name: string;
  gamemode: string;
  timestamp_binary: number;
  active_entity_name: string;
  active_action_name: string;
  total_level: number;
  gp: number;
  slayer_coins: number;
  is_demo: boolean;
}

export interface DiscoveredSave {
  path: string;
  steam_id: string;
  file_name: string;
  is_backup: boolean;
  modified_epoch_ms: number | null;
  header: SaveHeaderPreview | null;
}

export interface SaveImportDto {
  profile: PlayerProfile;
  warnings: string[];
}

// ==================== Simulation Targets & Requests ====================

export type SkillActionTarget =
  | { Woodcutting: { recipe_id: string } }
  | { Mining: { recipe_id: string } }
  | { Fishing: { recipe_id: string; priority_product_id?: string | null } }
  | {
      Artisan: {
        skill_id: string;
        recipe_id: string;
        alternative_reward_mode_id?: string | null;
      };
    }
  | { Cooking: { recipe_id: string } }
  | { Herblore: { recipe_id: string } }
  | { Firemaking: { recipe_id: string } }
  | { Hunting: { animal_id: string } }
  | { Agility: { course_id: string; path_id: string } }
  | { Thieving: { recipe_id: string } }
  | { Astrology: { constellation_id: string } };

export type PassiveTarget =
  | { Farming: { recipe_id: string } }
  | { GrainMill: { recipe_id: string } }
  | { Ranching: { animal_id: string; target_item_id?: string | null } };

export type CombatTarget =
  | { Enemy: string }
  | { EnemyInArea: { enemy_id: string; area_id: string } }
  | { Dungeon: string }
  | { SlayerMaster: string };

export type ChainTarget =
  | { Item: { item_id: string } }
  | { SkillAction: SkillActionTarget }
  | { Passive: PassiveTarget }
  | { Combat: CombatTarget }
  | { Currency: { currency_id: string } };

export type CalcMode =
  | "SteadyState"
  | { TargetQuantity: number }
  | { TargetLevel: { skill_id?: string | null; target_level: number } }
  | { TargetXp: { skill_id?: string | null; xp_gain: number } }
  | { TargetDuration: number }
  | "MaxFromStock"
  | "AfkSchedule";

export type RateDenominator = "ActiveTime" | "WallClockMax";

export type ObjectiveMetric =
  | "TrueNetGpPerHr"
  | "EffectiveTargetXpPerHr"
  | "TotalXpPerHr"
  | "FastestTime"
  | "BestAfkSchedule";

export type ProgressionMode = "Dynamic" | "FrozenSnapshot";

export type SourceKind =
  | { SellItem: { item_id: string; harvest_source_id: string } }
  | { Gathering: { skill_id: string; recipe_id: string } }
  | { Recipe: { skill_id: string; recipe_id: string } }
  | { Passive: { skill_id: string; recipe_id: string } }
  | { CombatDrop: { enemy_id: string; area_ids: string[] } }
  | { DungeonReward: { dungeon_id: string } }
  | { CombatAreaReward: { area_id: string } }
  | { Openable: { container_item_id: string } }
  | { ShopPurchase: { purchase_id: string } }
  | { AgilityReward: { course_id: string; path_id: string | null } }
  | { QuestReward: { quest_id: string } }
  | { MasteryGuildReward: { skill_id: string; bonus_id: string } }
  | { SlayerMaster: { master_id: string } }
  | { BuryItem: { item_id: string } }
  | { RewardMode: { skill_id: string; reward_mode_id: string } }
  | "UseBankStock";

export type SourceSelectionReason =
  | "AutoOptimized"
  | "ExplicitOverride"
  | "PreferredSource"
  | "StockSupplement"
  | "CycleFallback"
  | "TargetActivity";

export interface ChainNodeOverride {
  source_id?: string | null;
  loadout?: SkillLoadout | null;
  use_bank_first?: boolean | null;
  passive_slots?: number | null;
  /**
   * 3-state compost override (maps to Rust `Option<Option<String>>` via double-option serde):
   * - `undefined` (omitted): inherit the profile's default/configured compost setting (`None`).
   * - `null`: force-disable compost for this node (`Some(None)`).
   * - `string`: force-use the specified compost item ID (`Some(Some(itemId))`).
   */
  compost_override?: string | null;
  water_override?: boolean | null;
  automated_override?: boolean | null;
  consumable_modes?: Record<string, DepletionMode>;
  keep_byproduct?: boolean | null;
}

export interface ChainRequest {
  profile: PlayerProfile;
  target: ChainTarget;
  mode?: CalcMode;
  denominator?: RateDenominator;
  objective?: ObjectiveMetric;
  preview_locked?: boolean;
  progression_mode?: ProgressionMode | null;
  node_overrides?: Record<string, ChainNodeOverride>;
  keep_byproducts?: string[];
  displace_global_buffs?: boolean | null;
  afk_schedule?: AfkSchedule | null;
  time_weather?: TimeWeatherConfig | null;
  stage1_trials?: number;
  stage2_trials?: number;
  seed?: number;
  steady_state_hours?: number;
  target_skill_id?: string | null;
  use_bank_for_submaterials?: boolean;
  no_bank_consumables?: boolean;
  self_supply_quantity?: boolean;
  fund_gp?: boolean;
}

export interface HistogramBin {
  min: number;
  max: number;
  count: number;
  fraction: number;
}

export interface DistributionSummary {
  mean: number;
  p50: number;
  p10: number;
  p90: number;
  min: number;
  max: number;
  sample_count: number;
  histogram: HistogramBin[];
}

export interface MetricDelta {
  delta_time_hours: number;
  delta_active_hours: number;
  delta_passive_hours: number;
  delta_target_xp_per_hr: number;
  delta_total_xp_per_hr: number;
  delta_net_gp_per_hr: number;
  delta_death_probability: number;
  delta_death_pct: number;
}

export interface ConsumableUsageSummary {
  item_id: string;
  display_name: string;
  depletion_mode: DepletionMode;
  starting_stock: number;
  total_consumed: number;
  burn_rate_per_hr: number;
  stock_runtime_hours?: number | null;
  depleted_mid_run: boolean;
  gp_cost: number;
}

export type ModifierSourceKind =
  | "Equipment"
  | "SetBonus"
  | "Toolbelt"
  | "Potion"
  | "Prayer"
  | "Food"
  | "Shop"
  | "MasteryGuild"
  | "Quest"
  | "Pet"
  | "AstrologyNode"
  | "AstrologyPerMinorNode"
  | "AgilityDifficultyMet"
  | "FarmingGrown"
  | "FarmingWatering"
  | "FarmingCompost"
  | "RanchingGlobal"
  | "RanchingSelf"
  | "RanchingEnclosureUpgrade"
  | "RanchingPackSatisfaction"
  | "HuntingJournal"
  | "HuntingTrap"
  | "HuntingTrapFail"
  | "HuntingTrapless"
  | "HuntingBait"
  | "FishingBait"
  | "ThievingDistraction"
  | "ThievingHeist"
  | "AttackStance"
  | "Imbuement"
  | "CombatTriangle"
  | "ElementalBonus"
  | "CombatPassive"
  | "CombatAreaCategory"
  | "CombatAreaEffect"
  | "OvergrowthEffect"
  | "AstrologyBonusesEvent"
  | "RareBonusesEvent"
  | "Custom";

export interface ModifierContribution {
  source_kind: ModifierSourceKind;
  source_id: string;
  source_name: string;
  base_value: number;
  source_multiplier: number;
  scaling_factor: number;
  condition_weight: number;
  effective_value: number;
  via_stat_group?: string | null;
}

export interface StatBreakdown {
  stat_key: string;
  final_value: number;
  clamped_from?: number | null;
  contributions: ModifierContribution[];
}

export interface AggregatedStats {
  global_stats: Record<string, StatBreakdown>;
  component_stats: Record<string, StatBreakdown>;
  auto_eat_threshold: StatBreakdown;
  auto_eat_limit: StatBreakdown;
  auto_eat_efficiency: StatBreakdown;
  ranching_pack_satisfaction?: StatBreakdown | null;
  unmodeled_modifiers: SchemaWarning[];
}

export interface ActivityDropSummary {
  item_id: string;
  display_name: string;
  is_currency: boolean;
  qty_per_hr: number;
  total_qty: number;
  unit_gp: number;
  is_openable_ev: boolean;
  gp_per_hr: number;
  total_gp: number;
  kept: boolean;
  kept_globally: boolean;
  is_primary: boolean;
}

export interface ActiveBuffSummary {
  category: string;
  sources: string[];
}

export interface NodeReport {
  node_path: string[];
  node_path_key: string;
  item_id: string;
  display_name: string;
  is_self_sustain_consumable: boolean;
  source_id: string;
  source_kind: SourceKind;
  source_label: string;
  skill_id?: string | null;
  selection_reason: SourceSelectionReason;
  cycle_detected: boolean;
  cycle_note?: string | null;
  qty_demanded: number;
  qty_from_side_drops: number;
  qty_from_bank: number;
  qty_farmed: number;
  qty_produced: number;
  active_hours: number;
  passive_wall_hours: number;
  passive_slots_allocated: number;
  actions_completed: number;
  xp_by_skill: Record<string, number>;
  direct_gp_cost: number;
  /** Currency earned at this step, excluding any GP goal already in output_gp. */
  earned_gp?: number;
  /** Sell value of this step's spare products after internal use and keep rules. */
  surplus_gp?: number;
  banked_gp_cost: number;
  non_self_farmed_consumable_gp_cost: number;
  byproducts_produced: Record<string, number>;
  drops?: ActivityDropSummary[];
  active_buffs?: ActiveBuffSummary[];
  consumables: ConsumableUsageSummary[];
  shared_stock_items: string[];
  auto_eat_triggers_per_hr: number;
  food_per_hr: number;
  death_probability: number;
  lethal_oneshot_warning: boolean;
  requirement_status: RequirementStatus;
  stat_breakdown?: AggregatedStats | null;
  loadout_used?: SkillLoadout | null;
  children: NodeReport[];
}

export interface BlockStockRequirement {
  item_id: string;
  display_name: string;
  kind: string;
  assumed_supply?: boolean;
  mean_consumed?: number;
  mean_needed: number;
  p90_needed: number;
  available_at_block_start: number;
  p90_shortfall: number;
  has_p90_shortfall: boolean;
}

export interface AfkShopOrder {
  purchase_id: string;
  name: string;
  count: number;
  paid: Record<string, number>;
  received: Record<string, number>;
  assumed_gp: number;
}

export interface BlockSupplies {
  mean: Record<string, number>;
  recommended: Record<string, number>;
  available: Record<string, number>;
  stocked_starts?: number;
  replay_trials?: number;
  covered: number;
  trials: number;
  meets_target: boolean;
  lethal_hit: boolean;
  deaths: number;
  calibration_deaths?: number;
  prep_spent?: Record<string, number>;
  extra_spent?: Record<string, number>;
  mean_prep_hours?: number | null;
  prep_hours?: number | null;
  extra_prep_hours?: number | null;
  warnings: string[];
}

export interface SessionBlockAssignment {
  supplies?: BlockSupplies | null;
  block_index: number;
  block_hours: number;
  effective_cap_hours: number;
  node_path_key: string;
  item_id: string;
  skill_id?: string | null;
  activity_label: string;
  is_input_bounded: boolean;
  active_hours_used: number;
  completed_actions?: number;
  lethal_hit?: boolean;
  idle_waste_hours: number;
  offline_cap_waste_hours: number;
  stall_reason?: string | null;
  items_produced: Record<string, number>;
  xp_by_skill: Record<string, number>;
  net_gp: number;
  death_probability: number;
  stock_requirements: BlockStockRequirement[];
  warnings: string[];
}

export interface AfkScheduleEvaluation {
  blocks: SessionBlockAssignment[];
  cycle_hours: number;
  total_active_hours: number;
  total_idle_waste_hours: number;
  idle_waste_fraction: number;
  true_target_xp_per_day: number;
  true_total_xp_per_day: number;
  true_net_gp_per_day: number;
  xp_by_skill_per_day: Record<string, number>;
  passive_wall_hours_aligned: number;
  p90_shortfall_warnings: string[];
  shop_orders?: AfkShopOrder[];
  max_death_probability: number;
}

export interface AfkScheduleReport {
  schedule: AfkSchedule;
  offline_cap_hours?: number | null;
  cycle_hours: number;
  blocks: SessionBlockAssignment[];
  total_active_hours: number;
  total_idle_waste_hours: number;
  idle_waste_fraction: number;
  true_xp_per_day: number;
  true_total_xp_per_day: number;
  true_net_gp_per_day: number;
  xp_by_skill_per_day: Record<string, number>;
  passive_wall_hours_aligned: number;
  p90_shortfall_warnings: string[];
  shop_orders?: AfkShopOrder[];
  max_death_probability: number;
  baseline_evaluation?: AfkScheduleEvaluation | null;
  idle_waste_saved_hours: number;
  xp_per_day_gain: number;
  total_xp_per_day_gain?: number;
  net_gp_per_day_gain: number;
}

export interface ChainSimulationReport {
  stage: number;
  trials_completed: number;
  goal_completed_trials?: number | null;
  blocked_reason?: string | null;
  target: ChainTarget;
  mode: CalcMode;
  denominator: RateDenominator;
  objective: ObjectiveMetric;
  target_skill_id?: string | null;
  any_cycle_detected: boolean;
  output_quantity: number;
  output_is_actions?: boolean;
  active_hours: number;
  passive_wall_hours: number;
  wall_clock_hours?: number;
  denominator_hours: number;
  output_gp: number;
  byproduct_gp: number;
  direct_gp: number;
  banked_gp: number;
  gp_non_self_farmed_consumables: number;
  raw_farmed_inputs_gp: number;
  opportunity_cost_margin_total: number;
  true_net_gp_per_hr: number;
  effective_target_xp_per_hr: number;
  total_combined_xp_per_hr: number;
  xp_by_skill: Record<string, number>;
  xp_per_hr_by_skill: Record<string, number>;
  step_only_xp_per_hr: number;
  step_only_gp_per_hr: number;
  opportunity_cost_margin_per_hr: number;
  net_surplus_byproducts: Record<string, number>;
  side_drops_credited: Record<string, number>;
  activity_drops?: ActivityDropSummary[];
  active_buffs?: ActiveBuffSummary[];
  auto_eat_triggers_per_hr: number;
  food_per_hr: number;
  death_probability: number;
  lethal_oneshot_warning: boolean;
  time_hours_dist: DistributionSummary;
  net_gp_per_hr_dist: DistributionSummary;
  target_xp_per_hr_dist: DistributionSummary;
  total_xp_per_hr_dist: DistributionSummary;
  food_per_hr_dist: DistributionSummary;
  root: NodeReport;
  displaced_farming_plots: string[];
  displaced_ranching_lands: string[];
  afk_schedule_report?: AfkScheduleReport | null;
  warnings: string[];
}

export interface AlternativePreview {
  source_id: string;
  source_kind: SourceKind;
  label: string;
  skill_id?: string | null;
  requirement_status: RequirementStatus;
  is_current_selection: boolean;
  cycle_detected: boolean;
  blocked_reason?: string | null;
  wall_clock_hours?: number;
  active_hours: number;
  passive_wall_hours: number;
  denominator_hours: number;
  effective_target_xp_per_hr: number;
  total_combined_xp_per_hr: number;
  true_net_gp_per_hr: number;
  net_gp_total?: number;
  death_probability: number;
  delta: MetricDelta;
}

export interface ChainStepSummary {
  skill_id: string;
  target_id: string;
  display_name: string;
  icon: string;
  time_share: number;
  depth: number;
}

export interface StockEstimate {
  /** A shorter, separately priced period before replenishment begins. */
  before_restock?: boolean;
  quoted_elapsed_hours?: number;
  target_xp?: number;
  actions?: number;
  output_quantity: number;
  output_is_actions: boolean;
  elapsed_hours: number;
  active_hours: number;
  net_gp_per_hr: number;
  suppliers: string[];
}

export interface CraftUpOption {
  calculator_settings?: RankingCalculatorSettings | null;
  loadout_node_key?: string | null;
  recommended_loadout?: SkillLoadout | null;
  target: ChainTarget;
  skill_id: string;
  target_id: string;
  display_name: string;
  icon: string;
  true_net_gp_per_hr: number;
  effective_target_xp_per_hr: number;
  delta_gp_per_hr: number;
  is_endless: boolean;
  sustainable_hours?: number | null;
  stock_warning?: string | null;
  stock_estimate?: StockEstimate | null;
  chain_steps?: ChainStepSummary[];
  is_best_stop: boolean;
}

export interface RankingCalculatorSettings {
  mode: CalcMode;
  use_bank_for_submaterials?: boolean;
  no_bank_consumables?: boolean;
  objective: ObjectiveMetric;
  denominator: RateDenominator;
  progression_mode: ProgressionMode;
  afk_schedule: AfkSchedule;
  steady_state_hours: number;
  preview_locked: boolean;
  fund_gp: boolean;
}

export interface SkillRankingRow {
  training_breaks?: { actions: number; elapsed_hours: number; target_xp: number }[];
  blocked_reason?: string | null;
  stock_warning?: string | null;
  stock_estimate?: StockEstimate | null;
  calculator_settings?: RankingCalculatorSettings | null;
  combat_xp_per_hr?: Record<string, number>;
  target: ChainTarget;
  skill_id: string;
  target_id: string;
  display_name: string;
  icon: string;
  requirement_status: RequirementStatus;
  true_net_gp_per_hr: number;
  effective_target_xp_per_hr: number;
  total_combined_xp_per_hr: number;
  step_only_xp_per_hr: number;
  step_only_gp_per_hr: number;
  kills_per_hr?: number | null;
  actions_per_hr?: number | null;
  death_probability: number;
  lethal_oneshot_warning: boolean;
  active_hours: number;
  passive_wall_hours: number;
  afk_xp_per_day?: number | null;
  afk_net_gp_per_day?: number | null;
  afk_idle_waste_fraction?: number | null;
  afk_stall_warning: boolean;
  is_endless?: boolean;
  sustainable_hours?: number | null;
  bank_limited_actions?: number | null;
  bank_target_xp?: number | null;
  uses_bank_stock?: boolean;
  drops?: ActivityDropSummary[];
  active_buffs?: ActiveBuffSummary[];
  auto_selected_badge?: string | null;
  loadout_node_key?: string | null;
  recommended_loadout?: SkillLoadout | null;
  chain_steps?: ChainStepSummary[];
  craft_up_options?: CraftUpOption[];
  is_best_stop?: boolean;
  best_stop_label?: string | null;
  best_stop_delta_gp_per_hr?: number | null;
  best_stop_target?: ChainTarget | null;
  thieving_advisory?: ThievingSafetyAdvisory | null;
  rank_score: number;
}

export type AutoEquipTarget =
  | { SkillAction: SkillActionTarget }
  | { Passive: PassiveTarget }
  | { Combat: CombatTarget }
  | { Chain: ChainRequest };

export type AutoEquipGoal =
  | "MaxXpPerHr"
  | "MaxNetGpPerHr"
  | "FastestActionSpeed"
  | "BestCombatSafeAutoEat";

export interface AutoEquipRequest {
  profile: PlayerProfile;
  target: AutoEquipTarget;
  goal?: AutoEquipGoal;
  include_consumables?: boolean;
}

export interface AutoEquipSlotDiff {
  category: string;
  slot_id: string;
  previous_item_id?: string | null;
  recommended_item_id?: string | null;
}

export interface AutoEquipResult {
  goal: AutoEquipGoal;
  skill_id: string;
  recommended_loadout: SkillLoadout;
  active_set_bonuses: string[];
  slot_diffs: AutoEquipSlotDiff[];
  baseline_xp_per_hr: number;
  baseline_net_gp_per_hr: number;
  baseline_actions_per_hr: number;
  baseline_death_probability: number;
  baseline_lethal_oneshot_warning: boolean;
  recommended_xp_per_hr: number;
  recommended_net_gp_per_hr: number;
  recommended_actions_per_hr: number;
  recommended_death_probability: number;
  recommended_lethal_oneshot_warning: boolean;
  delta_xp_per_hr: number;
  delta_net_gp_per_hr: number;
  delta_actions_per_hr: number;
  delta_death_probability: number;
  consumables_modified: boolean;
  candidates_evaluated: number;
  warnings: string[];
}

export interface CombatCharacterSnapshot {
  combat_style: string;
  attack_stance: string;
  element: string;
  damage_type: string;
  combat_level: number;
  max_hitpoints: number;
  max_ward: number;
  base_max_ward: number;
  armour: number;
  base_armour: number;
  attack_interval_ms: number;
  attack_interval_ticks: number;
  base_max_hit: number;
  max_hit: number;
  min_hit: number;
  accuracy_rating: number;
  evasion_ratings: Record<string, number>;
  power_ratings: Record<string, number>;
  protection_ratings: Record<string, number>;
  lifesteal: number;
  crit_chance: number;
  crit_multiplier: number;
  percent_damage_dealt: number;
  percent_damage_taken: number;
  attack_damage_negation_chance: number;
  double_ward_damage_chance: number;
  percent_attack_reflect: number;
  darkness_penalty: number;
}

export interface CombatEncounterSummary {
  target_id: string;
  area_id?: string | null;
  player_snapshot: CombatCharacterSnapshot;
  enemy_snapshot: CombatCharacterSnapshot;
  player_hit_chance: number;
  enemy_hit_chance: number;
  player_resistance: number;
  enemy_resistance: number;
  player_effective_max_hit: number;
  enemy_effective_max_hit: number;
  enemy_worst_case_hit: number;
  auto_eat_threshold_hp: number;
  auto_eat_safe_max_hit: number;
  lethal_oneshot_warning: boolean;
  spawn_interval_ms: number;
  spawn_interval_ticks: number;
  combat_triangle_bonus_active: boolean;
  elemental_bonus_active: boolean;
  active_passives: string[];
  active_area_effect_magnitude: number;
  no_death_penalty?: boolean;
}

export interface DungeonWaveSummary {
  wave_index: number;
  enemy_id: string;
  enemy_name: string;
  count: number;
  encounter_summary: CombatEncounterSummary;
}

export interface SlayerEnemyBreakdown {
  enemy_id: string;
  area_id: string;
  tasks_assigned: number;
  tasks_completed: number;
  tasks_skipped: number;
  tasks_extended: number;
  kills: number;
  elapsed_hours: number;
  slayer_xp: number;
  slayer_coins_gross: number;
  deaths: number;
}

export interface CombatLabRequest {
  profile: PlayerProfile;
  target: CombatTarget;
  loadout_override?: SkillLoadout | null;
  duration_hours?: number;
  trials?: number;
  progression_mode?: ProgressionMode;
  fighting_slayer_task?: boolean;
  slayer_master_id?: string | null;
  time_weather?: TimeWeatherConfig | null;
  seed?: number;
}

export interface CombatLabReport {
  target: CombatTarget;
  trials_completed: number;
  window?: CombatLabWindowSummary;
  loadout_used: SkillLoadout;
  encounter_summary?: CombatEncounterSummary | null;
  dungeon_waves: DungeonWaveSummary[];
  kills_per_hr: number;
  dungeon_clears_per_hr: number;
  death_probability: number;
  survival_probability: number;
  lethal_oneshot_warning: boolean;
  food_exhaustion_death_rate: number;
  auto_eat_triggers_per_hr: number;
  food_per_hr: number;
  food_gp_cost_per_hr: number;
  prayer_points_per_hr: number;
  runes_per_hr: Record<string, number>;
  total_runes_per_hr: number;
  ammo_per_hr: number;
  consumable_gp_cost_per_hr: number;
  gross_loot_gp_per_hr: number;
  net_gp_per_hr: number;
  xp_per_hr: Record<string, number>;
  total_xp_per_hr: number;
  slayer_coins_per_hr: number;
  effects_applied_per_hr: Record<string, number>;
  kills_per_hr_dist: DistributionSummary;
  food_per_hr_dist: DistributionSummary;
  net_gp_per_hr_dist: DistributionSummary;
  final_stats: AggregatedStats;
  slayer_per_enemy: Record<string, SlayerEnemyBreakdown>;
  slayer_blocked_enemies?: string[];
  slayer_available_enemies?: string[];
  slayer_effective_block_cost?: number | null;
  slayer_effective_reroll_cost?: number | null;
  slayer_effective_extension_cost?: number | null;
  slayer_min_task_length?: number | null;
  slayer_max_task_length?: number | null;
}

export interface CombatLabWindowSummary {
  duration_hours: number;
  average_kills: number;
  average_clears: number;
  average_food_consumed: number;
  average_death_hours: number | null;
  hit_death_trials: number;
  stalled_trials: number;
  food_starting_quantity: number | null;
  food_depleted_trials: number;
  food_stock_p95?: number | null;
  food_full_window_mean?: number | null;
  food_budget_trials?: number;
}

export interface RankingRequest {
  force_refresh?: boolean;
  profile: PlayerProfile;
  skill_id?: string | null;
  objective?: ObjectiveMetric;
  schedule_aware?: boolean;
  preview_locked?: boolean;
  use_bank_stock?: boolean;
  optimize_owned_gear?: boolean;
  include_craft_ups?: boolean;
}

export type UpgradeKind =
  | "ShopPurchase"
  | "AstrologyNode"
  | "AgilityShortcut"
  | "AgilityTechnique"
  | "ThievingDistraction"
  | "ThievingHeistBonus"
  | "MasteryGuildBonus"
  | "Pet"
  | "EquipmentUpgrade";

export interface UpgradeRoiRequest {
  profile: PlayerProfile;
  target: ChainTarget;
  objective?: ObjectiveMetric;
  use_bank_stock?: boolean;
  include_unaffordable?: boolean;
  max_results?: number;
  seed?: number;
}

export interface UpgradeRoiEntry {
  upgrade_id: string;
  display_name: string;
  icon: string;
  kind: UpgradeKind;
  constellation_name?: string | null;
  cost_label: string;
  cost_gp: number;
  affordable_now: boolean;
  baseline_gp_per_hr: number;
  upgraded_gp_per_hr: number;
  delta_gp_per_hr: number;
  baseline_xp_per_hr: number;
  upgraded_xp_per_hr: number;
  delta_xp_per_hr: number;
  payback_hours?: number | null;
}

export interface UpgradeRoiReport {
  target_label: string;
  baseline_gp_per_hr: number;
  baseline_xp_per_hr: number;
  candidates_evaluated: number;
  entries: UpgradeRoiEntry[];
}

export interface AfkScheduleOptimizeRequest {
  chain_request: ChainRequest;
  schedule?: AfkSchedule | null;
}

// ==================== Job Control & Streaming Events ====================

export type SimChannel =
  | "chain"
  | "rankings"
  | "alternatives"
  | "upgrade_roi"
  | "mastery_rush"
  | "quest_progression"
  | "seed_finder"
  | "combat_lab"
  | "afk_schedule"
  | "auto_equip"
  | "planner"
  | "prewarm"
  | "all";

export interface JobStartedDto {
  job_id: number;
}

export interface CancelSimDto {
  channel: SimChannel;
  new_generation: number;
}

export interface SimStage1Payload {
  job_id: number;
  trials_completed: number;
  report: ChainSimulationReport;
}

export interface SimProgressPayload {
  job_id: number;
  trials_completed: number;
  trials_total: number;
  fraction: number;
}

export interface SimCompletePayload {
  job_id: number;
  trials_completed: number;
  report: ChainSimulationReport;
}

export interface SimErrorPayload {
  job_id: number;
  message: string;
}

export interface RankingsBatchPayload {
  job_id: number;
  batch_index: number;
  completed?: number;
  total?: number;
  rows: SkillRankingRow[];
}

export interface RankingsCompletePayload {
  job_id: number;
  total_rows: number;
  rows: SkillRankingRow[];
}

export interface MasteryTaskProgress {
  progress: number;
  completed: boolean;
  trigger_met: boolean;
}

export interface ThievingStealthSuggestion {
  kind: "Gear" | "Potion" | "Food" | "Distraction" | "Shop" | "Level" | string;
  id: string;
  display_name: string;
  icon?: string | null;
  flat_stealth: number;
  percent_stealth: number;
  damage_avoidance: number;
  stun_avoidance: number;
  estimated_stealth_gain: number;
  owned: boolean;
  bank_quantity: number;
  currently_equipped: boolean;
  status_label: string;
}

export interface ThievingSafetyAdvisory {
  recipe_id: string;
  stealth: number;
  perception: number;
  success_chance: number;
  min_success_threshold: number;
  meets_threshold: boolean;
  stealth_needed_for_threshold: number;
  stealth_needed_for_100: number;
  levels_needed_for_threshold: number;
  levels_needed_for_100: number;
  max_damage: number;
  damage_avoidance_chance: number;
  stun_avoidance_chance: number;
  max_hitpoints: number;
  auto_eat_threshold_hp: number;
  needs_food: boolean;
  lethal_oneshot_warning: boolean;
  food_equipped_name?: string | null;
  estimated_food_per_hr: number;
  damage_per_hr: number;
  summary_badge: string;
  suggestions: ThievingStealthSuggestion[];
}

export interface MasteryRushRequest {
  profile: PlayerProfile;
  skill_id: string;
  target_rank_id?: string | null;
  use_bank_stock?: boolean;
  include_locked?: boolean;
  min_thieving_success_chance?: number | null;
}

export type MasteryTaskStatus = "Ready" | "Locked" | "ManualOrRng";

export interface MasteryRankSummary {
  id: string;
  display_name: string;
  point_percent_required: number;
  required_points: number;
  unlocked: boolean;
  reward_summaries: string[];
}

export interface MasteryBankInput {
  item_id: string;
  item_name: string;
  icon: string;
  qty_needed: number;
  qty_from_bank: number;
}

export interface MasteryPrepStep {
  item_id: string;
  item_name: string;
  icon: string;
  source_label: string;
  skill_id?: string | null;
  skill_name?: string | null;
  kind: "cook" | "craft" | "gather" | "shop" | "passive" | "combat" | "bank" | string;
  qty_needed: number;
  qty_from_bank: number;
  qty_to_produce: number;
  hours: number;
  is_passive: boolean;
  gp_cost: number;
  depth: number;
  parent_item_id?: string | null;
  parent_item_name?: string | null;
  target?: ChainTarget | null;
}

export interface MasteryRushTaskRow {
  task_id: string;
  category_id: string;
  category_name: string;
  points: number;
  title: string;
  detail: string;
  current_progress: number;
  target_progress: number;
  remaining_progress: number;
  status: MasteryTaskStatus;
  lock_reason?: string | null;
  linked_chain_root_id?: string | null;
  best_activity_name?: string | null;
  best_activity_icon?: string | null;
  best_activity_target?: ChainTarget | null;
  priority_fish_name?: string | null;
  progress_per_hour: number;
  estimated_hours: number;
  incremental_hours: number;
  points_per_hour: number;
  hours_per_point: number;
  includes_upstream_crafting: boolean;
  upstream_time_share: number;
  active_hours?: number;
  prep_hours?: number;
  bank_inputs?: MasteryBankInput[];
  carryover_inputs?: MasteryBankInput[];
  prep_steps?: MasteryPrepStep[];
  in_recommended_plan: boolean;
  cumulative_hours: number;
  cumulative_points: number;
  unlocked_at_level?: number | null;
  level_after_step?: number | null;
  xp_gained_during_step?: number;
  thieving_advisory?: ThievingSafetyAdvisory | null;
}

export type QuestStatus = "Completed" | "Claimable" | "InProgress" | "Available" | "Locked";

export interface QuestProgressionRequest {
  profile: PlayerProfile;
  use_bank_stock?: boolean;
  min_thieving_success_chance?: number | null;
}

export interface QuestRewardItem {
  item_id: string;
  display_name: string;
  icon: string;
  quantity: number;
}

export interface QuestRewardCurrency {
  currency_id: string;
  display_name: string;
  quantity: number;
}

export interface QuestSkillRequirement {
  skill_id: string;
  skill_name: string;
  current_level: number;
  required_level: number;
  is_required: boolean;
  is_met: boolean;
  xp_needed: number;
  best_method_name?: string | null;
  best_method_icon?: string | null;
  best_method_xp_per_hr: number;
  estimated_hours: number;
  best_method_target?: ChainTarget | null;
}

export interface QuestCombatAdvisory {
  enemy_id: string;
  enemy_name: string;
  enemy_icon: string;
  area_id?: string | null;
  area_name?: string | null;
  enemy_combat_level: number;
  enemy_style: string;
  required_player_style?: string | null;
  recommended_player_style: string;
  safe_in_current_gear: boolean;
  lethal_oneshot_warning: boolean;
  enemy_max_hit: number;
  auto_eat_threshold_hp: number;
  estimated_kill_time_s: number;
  kills_required: number;
  estimated_total_hours: number;
  gear_tips: string[];
  combat_target?: CombatTarget | null;
}

export interface QuestObjectivePlan {
  kind: string;
  title: string;
  detail: string;
  icon?: string | null;
  target_quantity: number;
  owned_in_bank: number;
  remaining_quantity: number;
  is_satisfied: boolean;
  estimated_hours: number;
  calculator_target?: ChainTarget | null;
  combat_advisory?: QuestCombatAdvisory | null;
  thieving_advisory?: ThievingSafetyAdvisory | null;
}

export interface QuestStepPlan {
  step_index: number;
  step_id: string;
  description: string;
  completed: boolean;
  is_current: boolean;
  estimated_hours: number;
  objectives: QuestObjectivePlan[];
}

export interface QuestPlanSummary {
  timing_incomplete?: boolean;
  quest_id: string;
  display_name: string;
  category_id: string;
  category_name: string;
  description: string;
  status: QuestStatus;
  current_step_index: number;
  total_steps: number;
  prerequisite_quests: string[];
  unmet_prerequisites: string[];
  skill_requirements: QuestSkillRequirement[];
  custom_requirements: string[];
  combat_advisories: QuestCombatAdvisory[];
  thieving_advisories: ThievingSafetyAdvisory[];
  steps: QuestStepPlan[];
  reward_items: QuestRewardItem[];
  reward_currencies: QuestRewardCurrency[];
  custom_rewards?: string | null;
  skill_prep_hours: number;
  execution_hours: number;
  total_estimated_hours: number;
  ready_to_start: boolean;
  fast_path_tips: string[];
}

export interface QuestProgressionReport {
  total_quests: number;
  completed_quests: number;
  in_progress_quests: number;
  available_quests: number;
  next_recommended_quest_id?: string | null;
  quests: QuestPlanSummary[];
}

export interface MasteryPetTask {
  pet_id: string;
  pet_name: string;
  points: number;
  required_for_target: boolean;
  projected_xp: number;
  estimated_chance: number | null;
}

export interface MasteryRushReport {
  pending_pets?: MasteryPetTask[];
  skill_id: string;
  skill_name: string;
  total_points: number;
  earned_points: number;
  earned_percent: number;
  completed_task_count: number;
  total_task_count: number;
  has_saved_task_progress: boolean;
  current_rank?: MasteryRankSummary | null;
  target_rank?: MasteryRankSummary | null;
  all_ranks: MasteryRankSummary[];
  points_needed: number;
  can_reach_target: boolean;
  total_rush_hours: number;
  rush_points_gained: number;
  starting_skill_level?: number;
  projected_skill_level?: number;
  mid_plan_unlocks_count?: number;
  recommended_steps: MasteryRushTaskRow[];
  all_tasks: MasteryRushTaskRow[];
}

export interface PrewarmProgressPayload {
  done: number;
  total: number;
  current_name: string;
}

export interface MasteryProgressPayload {
  skill_id: string;
  done: number;
  total: number;
  phase: string;
}

// ==================== Catalog Index DTOs ====================

export interface SkillSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  category: string | null;
  is_combat: boolean;
  requirements: Requirement[];
}

export interface CurrencySummaryDto {
  id: string;
  display_name: string;
  display_name_short: string;
  icon_url: string | null;
  display_priority: number;
}

export interface FoodModifier {
  stat: { stats_type: string; name: string };
  value: number;
  local_context?: { DamageType?: string | null } | null;
  condition?: { kind: string; data?: { Category?: string | null; Area?: string | null } | null } | null;
  scaling?: { kind: string } | null;
}

export interface ItemSummaryDto {
  id: string;
  display_name: string;
  description: string | null;
  icon_url: string | null;
  sells_for: CurrencyQty;
  bank_tags: string[];
  is_consumable: boolean;
  is_equipment: boolean;
  is_toolbelt: boolean;
  is_weapon: boolean;
  is_food: boolean;
  is_compost: boolean;
  is_openable: boolean;
  is_hunting_trap?: boolean;
  hunting_trap_type?: string | null;
  is_fishing_bait?: boolean;
  equipment_slot_type: string | null;
  occupies_slots: string[];
  toolbelt_slot: string | null;
  weapon_type: string | null;
  damage_type: string | null;
  elements: string[];
  ammo_type: string | null;
  required_ammo_type?: string | null;
  base_healing: number | null;
  food_scope?: string | null;
  food_modifiers?: FoodModifier[];
  equipment_effects?: string[];
  toolbelt_effects?: string[];
  special_attacks?: string[];
  equipment_ratings?: { label: string; value: number; unit: string }[];
  can_equip_quantity: boolean;
  equipment_requirements: Requirement[];
  toolbelt_requirements: Requirement[];
}

export interface EquipmentSlotSummaryDto {
  id: string;
  display_name: string;
  fits_type: string;
  unlock_requirements: Requirement[];
}

export interface EquipmentSetBonusSummaryDto {
  id: string;
  display_name: string;
  items: string[];
  tier_counts: number[];
}

export interface ToolbeltSlotSummaryDto {
  id: string;
  display_name: string;
  skill_id: string | null;
  fits_type: string;
  unlock_requirements: Requirement[];
}

export interface RecipeSummaryDto {
  id: string;
  skill_id: string;
  kind: string;
  display_name: string;
  icon_url: string | null;
  category: string | null;
  target: ChainTarget;
  product_item_ids: string[];
  ingredient_item_ids: string[];
  ingredients?: ItemQty[];
  base_experience: number;
  base_interval: number;
  requirements: Requirement[];
}

export interface EnemySummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  levels: Record<string, number>;
  damage_type: string | null;
  element: string | null;
  area_ids: string[];
  drop_item_ids: string[];
  requirements: Requirement[];
}

export interface CombatAreaSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  category: string;
  difficulty: string | null;
  darkness: number;
  enemies: string[];
  unlock_requirements: Requirement[];
}

export interface DungeonSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  category: string;
  difficulty: string | null;
  darkness: number;
  wave_count: number;
  enemy_ids: string[];
  reward_item_ids: string[];
  unlock_requirements: Requirement[];
}

export interface SlayerMasterSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  areas: string[];
  enemy_ids: string[];
  base_task_length: number;
  reroll_cost: CurrencyQty;
  block_slot_count: number;
  block_slot_requirements?: Requirement[][];
  block_cost: CurrencyQty;
  reward_currency: string;
  unlock_requirements: Requirement[];
}

export interface ShopCategorySummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  skill_id: string | null;
}

export interface ShopPurchaseSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  description: string | null;
  category_id: string | null;
  subcategory_id: string;
  costs: CostBundle;
  default_buy_limit: number;
  requirements: Requirement[];
}

export interface QuestSummaryDto {
  id: string;
  display_name: string;
  category: string | null;
  step_count: number;
  requirements: Requirement[];
}

export interface PetSummaryDto {
  id: string;
  display_name: string;
  skill_id: string | null;
  icon_url: string | null;
  description: string | null;
}

export interface MasteryGuildRankSummaryDto {
  id: string;
  skill_id: string | null;
  display_name: string;
  point_percent_required: number;
}

export interface MasteryGuildBonusSummaryDto {
  id: string;
  skill_id: string | null;
  display_name: string;
  custom_description: string | null;
  requirements: Requirement[];
}

export interface FishingLocationSummaryDto {
  id: string;
  display_name: string;
  priority_requirements: Requirement[];
}

export interface ArtisanRewardModeSummaryDto {
  id: string;
  skill_id: string;
  display_name: string;
  allowed_categories: string[];
  disallowed_categories: string[];
  unlock_requirements: Requirement[];
}

export interface HuntingAnimalSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  location: string;
  log_to_journal: boolean;
  preferred_bait: string | null;
  trap_type: string | null;
  enable_trapless: boolean;
  trapless_requirements?: Requirement[];
  requirements: Requirement[];
}

export interface AgilityTechniqueSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  level_cap: number;
  unlock_requirements: Requirement[];
}

export interface AgilityCoursePathSummaryDto {
  id: string;
  display_name: string;
  obstacles: string[];
  base_experience: number;
  base_technique_experience: number;
}

export interface AgilityCourseSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  location: string;
  paths: AgilityCoursePathSummaryDto[];
  requirements: Requirement[];
}

export interface AgilityObstacleSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  technique: string | null;
  difficulty: number;
  damage: number;
  is_trap: boolean;
  has_shortcut: boolean;
}

export interface AstrologyConstellationSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  minor_nodes: string[];
  major_nodes: string[];
  minor_node_unlock_knowledge: number[];
  requirements: Requirement[];
}

export interface AstrologyNodeSummaryDto {
  id: string;
  display_name: string;
  node_type: string;
  description: string | null;
  unlock_requirements: Requirement[];
}

export interface AstrologyBonusEventSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  charges: number;
  requirements: Requirement[];
}

export interface RareBonusEventSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  skill_id: string | null;
  charges: number;
  requirements: Requirement[];
}

export interface ThievingUnlockSummaryDto {
  id: string;
  display_name: string;
  linked_shop_purchase: string | null;
  requirements: Requirement[];
}

export interface FarmingCategorySummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  can_water: boolean;
  can_compost: boolean;
}

export interface FarmingPlotSummaryDto {
  id: string;
  display_name: string;
  category: string;
  costs: CostBundle;
  requirements: Requirement[];
}

export interface RanchingLandSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  costs: CostBundle;
  requirements: Requirement[];
}

export interface RanchingEnclosureSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  animals: string[];
  animal_limit: number;
  costs: CostBundle;
  upgrades_to: string | null;
  requirements: Requirement[];
}

export interface RanchingUpgradeSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  costs: CostBundle;
  requirements: Requirement[];
}

export interface RanchingAnimalSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  base_variant: string | null;
  variants: string[];
  products: ItemQty[];
  eats?: ItemQty[];
  treats?: Array<ItemQty & { satisfaction?: number }>;
  requirements: Requirement[];
}

export interface RanchingVariantSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  has_global_bonuses: boolean;
  requirements: Requirement[];
}

export interface DaySegmentSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  start_time: number;
}

export interface WeatherTypeSummaryDto {
  id: string;
  display_name: string;
  weight: number;
}

export interface PrayerSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  fits_in_slot: string;
  cost: CurrencyQty;
  unlock_requirements: Requirement[];
}

export interface PrayerSlotSummaryDto {
  id: string;
  fits_type: string;
  unlock_requirements: Requirement[];
}

export interface MagicSpellSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  book: string;
  element: string;
  rune_costs: ItemQty[];
  unlock_requirements: Requirement[];
}

export interface ImbuementSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  element: string;
  rune_costs: ItemQty[];
  unlock_requirements: Requirement[];
}

export interface AttackStanceSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  combat_style: string;
}

export interface WeaponTypeSummaryDto {
  id: string;
  display_name: string;
  stances: string[];
}

export interface CatalogIndexDto {
  planner_output_only?: string[];
  statistic_inputs?: {
    gates: Record<string, string[]>;
    mastery: Record<string, Record<string, string[]>>;
    unreferenced_activity_timers?: string[];
  } | null;
  namespace: string;
  fingerprint: GameFingerprint | null;
  skills: SkillSummaryDto[];
  currencies: CurrencySummaryDto[];
  items: ItemSummaryDto[];
  equipment_slots: EquipmentSlotSummaryDto[];
  equipment_set_bonuses: EquipmentSetBonusSummaryDto[];
  toolbelt_slots: ToolbeltSlotSummaryDto[];
  recipes: RecipeSummaryDto[];
  enemies: EnemySummaryDto[];
  combat_areas: CombatAreaSummaryDto[];
  dungeons: DungeonSummaryDto[];
  slayer_masters: SlayerMasterSummaryDto[];
  shop_categories: ShopCategorySummaryDto[];
  shop_purchases: ShopPurchaseSummaryDto[];
  quests: QuestSummaryDto[];
  pets: PetSummaryDto[];
  mastery_guild_ranks: MasteryGuildRankSummaryDto[];
  mastery_guild_bonuses: MasteryGuildBonusSummaryDto[];
  fishing_locations?: FishingLocationSummaryDto[];
  fishing_priority_items?: Record<string, string[]>;
  artisan_reward_modes?: ArtisanRewardModeSummaryDto[];
  hunting_animals: HuntingAnimalSummaryDto[];
  agility_techniques: AgilityTechniqueSummaryDto[];
  agility_courses: AgilityCourseSummaryDto[];
  agility_obstacles: AgilityObstacleSummaryDto[];
  astrology_constellations: AstrologyConstellationSummaryDto[];
  astrology_nodes: AstrologyNodeSummaryDto[];
  astrology_bonuses_events?: AstrologyBonusEventSummaryDto[];
  rare_bonuses_events?: RareBonusEventSummaryDto[];
  thieving_distractions: ThievingUnlockSummaryDto[];
  thieving_heist_bonuses: ThievingUnlockSummaryDto[];
  farming_categories: FarmingCategorySummaryDto[];
  farming_plots: FarmingPlotSummaryDto[];
  ranching_lands: RanchingLandSummaryDto[];
  ranching_enclosures: RanchingEnclosureSummaryDto[];
  ranching_enclosure_upgrades: RanchingUpgradeSummaryDto[];
  ranching_animals: RanchingAnimalSummaryDto[];
  ranching_animal_variants: RanchingVariantSummaryDto[];
  day_segments: DaySegmentSummaryDto[];
  weather_types: WeatherTypeSummaryDto[];
  prayers: PrayerSummaryDto[];
  prayer_slots: PrayerSlotSummaryDto[];
  magic_spells: MagicSpellSummaryDto[];
  imbuements: ImbuementSummaryDto[];
  attack_stances: AttackStanceSummaryDto[];
  weapon_types: WeaponTypeSummaryDto[];
  icon_urls: Record<string, string>;
  unmodeled_schema_warnings: SchemaWarning[];
  tier1_stats: Tier1FilterStats;
}

// ==================== Shared Frontend Shell Contracts (Tasks 10–12) ====================

export type WorkspaceTab = "planner" | "calculator" | "rankings" | "quests" | "seeds" | "profile" | "combat";

export type TrialDepth = 2000 | 10000;

export interface SimProgressState {
  channel: SimChannel;
  jobId: number;
  trialsCompleted: number;
  trialsTotal: number;
  fraction: number;
  label: string;
}

export interface WorkspaceSharedProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  syncStatus: SyncStatusDto | null;
  denominator: RateDenominator;
  previewLocked: boolean;
  trialDepth: TrialDepth;
  onChangeProfile: (next: PlayerProfile) => void;
  onSaveProfile: (profile?: PlayerProfile) => Promise<void>;
  onNavigateCalculator: (target: ChainTarget) => void;
  onNavigateCombatLab: (target: CombatTarget) => void;
}

// ==================== Profile & Requirement Helpers ====================

export function createEmptySkillLoadout(): SkillLoadout {
  return {
    equipment: {},
    toolbelt: {},
    food: null,
    potion: null,
    bait: null,
    trap: null,
    ammo: null,
    extra_consumables: {},
    attack_stance: null,
    magic_spell: null,
    magic_imbuement: null,
    prayers: {},
    rune_depletion_mode: "Deplete",
    prayer_depletion_mode: "Deplete",
    trapless_enabled: false,
  };
}

// ==================== Calibrated Melvor Idle 2 XP Curves ====================

export function standardXpForLevel(level: number): number {
  const lvl = Math.floor(level);
  if (!Number.isFinite(lvl) || lvl <= 1) return 0;
  const base = Math.pow(2, 1 / 7);
  let xpSum = 0;
  let threshold = 0;
  for (let i = 1; i < lvl; i += 1) {
    xpSum += Math.floor(i + 300 * Math.pow(base, i));
    threshold = Math.floor(0.25 * xpSum);
  }
  return threshold;
}

export function standardLevelFromXp(xp: number, levelCap = MAX_LIVE_SKILL_LEVEL): number {
  if (!Number.isFinite(xp) || xp <= 0 || levelCap <= 1) return 1;
  const base = Math.pow(2, 1 / 7);
  let xpSum = 0;
  let level = 1;
  for (let i = 1; i < levelCap; i += 1) {
    xpSum += Math.floor(i + 300 * Math.pow(base, i));
    const nextThreshold = Math.floor(0.25 * xpSum);
    if (xp >= nextThreshold) {
      level = i + 1;
    } else {
      break;
    }
  }
  return level;
}

export function huntingJournalXpForLevel(level: number): number {
  const lvl = Math.floor(level);
  if (!Number.isFinite(lvl) || lvl <= 1) return 0;
  const base = Math.pow(2, 1 / 7);
  return Math.floor(
    (1 / 12) * (lvl * lvl - lvl + 100 * ((Math.pow(2, lvl / 3.5) - base) / (base - 1))),
  );
}

export function huntingJournalLevelFromXp(
  xp: number,
  levelCap = HUNTING_JOURNAL_LEVEL_CAP,
): number {
  if (!Number.isFinite(xp) || xp <= 0 || levelCap <= 1) return 1;
  let level = 1;
  for (let candidate = 2; candidate <= levelCap; candidate += 1) {
    if (xp >= huntingJournalXpForLevel(candidate)) {
      level = candidate;
    } else {
      break;
    }
  }
  return level;
}

export function agilityTechniqueXpForLevel(level: number): number {
  const lvl = Math.floor(level);
  if (!Number.isFinite(lvl) || lvl <= 1) return 0;
  const c = 1 / 3.25;
  const twoC = Math.pow(2, c);
  return Math.floor(
    (1 / 6) * (lvl * lvl - lvl + 600 * ((Math.pow(2, lvl / 3.25) - twoC) / (twoC - 1))),
  );
}

export function agilityTechniqueLevelFromXp(
  xp: number,
  levelCap = MAX_LIVE_SKILL_LEVEL,
): number {
  if (!Number.isFinite(xp) || xp <= 0 || levelCap <= 1) return 1;
  let level = 1;
  for (let candidate = 2; candidate <= levelCap; candidate += 1) {
    if (xp >= agilityTechniqueXpForLevel(candidate)) {
      level = candidate;
    } else {
      break;
    }
  }
  return level;
}

export function buildDefaultSkills(
  catalog?: CatalogIndexDto | null,
): Record<string, SkillProgress> {
  const skills: Record<string, SkillProgress> = {
    "MelvorBase:Hitpoints": { level: 10, xp: 1154 },
  };
  if (catalog) {
    for (const s of catalog.skills) {
      skills[s.id] =
        s.id === "MelvorBase:Hitpoints"
          ? { level: 10, xp: 1154 }
          : { level: 1, xp: 0 };
    }
  }
  return skills;
}

export function normalizeLiveSkillLevels(profile: PlayerProfile): PlayerProfile {
  const skills = { ...profile.skills };
  for (const [id, progress] of Object.entries(skills)) {
    if (progress.level > MAX_LIVE_SKILL_LEVEL) {
      skills[id] = { ...progress, level: MAX_LIVE_SKILL_LEVEL };
    }
  }
  return { ...profile, skills };
}

export function createDefaultProfile(
  id: string,
  name: string,
  catalog?: CatalogIndexDto | null,
): PlayerProfile {
  const skills = buildDefaultSkills(catalog);
  return {
    schema_version: PROFILE_SCHEMA_VERSION,
    id,
    name,
    gamemode: "Standard",
    updated_at_epoch_ms: Date.now(),
    source_save_path: null,
    source_save_version: null,
    skills,
    shop_purchases: {},
    completed_quests: [],
    active_quest_steps: {},
    mastery_guild_ranks: {},
    mastery_guild_bonuses: [],
    owned_pets: [],
    equipped_items: {},
    equipped_toolbelt_items: {},
    discovered_items: [],
    item_statistics: {},
    enemy_statistics: {},
    dungeon_statistics: {},
    slayer_master_statistics: {},
    agility_course_statistics: {},
    astrology_event_statistics: {},
    hunting_animal_statistics: {},
    hunting_species_statistics: {},
    farming_recipe_statistics: {},
    currency_statistics: {},
    ranching_animal_statistics: {},
    simple_statistics: {},
    hunting_unique_rare_species_found: 0,
    hunting_unique_collectables_found: 0,
    hunting_journal: {},
    agility_techniques: {},
    agility_shortcuts: [],
    active_agility_course: null,
    active_agility_path: null,
    astrology_constellations: {},
    active_astrology_bonus_event: null,
    active_rare_bonus_events: {},
    unlocked_farming_plots: [],
    unlocked_ranching_lands: [],
    unlocked_ranching_enclosures: {},
    thieving_distractions: [],
    thieving_heist_bonuses: [],
    preferred_sources: {},
    keep_items: [],
    locked_bank_items: [],
    is_demo: false,
    owned_pool: {
      owned_items: [],
      bank_quantities: {},
      consumable_quantities: {},
      currencies: {},
    },
    skill_loadouts: {},
    slayer_preferences: {
      masters: {},
      global_skip_enemies: [],
      enemy_loadouts: {},
    },
    farming: {
      unlocked_plots: [],
      plot_assignments: {},
      manual_checkin_lag_hours: 0,
      displace_global_buffs: false,
      default_compost_item: null,
      default_water_plots: true,
    },
    ranching: {
      unlocked_lands: [],
      enclosures: {},
      discovered_variants: {},
      blacklisted_treats: [],
      manual_checkin_lag_hours: 0,
      displace_global_buffs: false,
    },
    afk_schedule: "Continuous",
    offline_cap_hours: null,
    time_weather: "AverageFullCycle",
  };
}

export function isItemOwnedInPool(pool: OwnedPool, itemId: string): boolean {
  return (
    pool.owned_items.includes(itemId) ||
    (pool.bank_quantities[itemId] ?? 0) > 0 ||
    (pool.consumable_quantities[itemId] ?? 0) > 0
  );
}

export function getEffectiveConsumableQty(pool: OwnedPool, itemId: string): number {
  if (Object.prototype.hasOwnProperty.call(pool.consumable_quantities, itemId)) {
    return pool.consumable_quantities[itemId] ?? 0;
  }
  return pool.bank_quantities[itemId] ?? 0;
}

/** Keep an explicit zero. Older imports can use either spelling of gold. */
export function currencyBalance(pool: OwnedPool, id: string): number | undefined {
  const balances = pool.currencies;
  if (id === "MelvorBase:GoldPieces") return balances[id] ?? balances["MelvorBase:GP"];
  if (id === "MelvorBase:GP") return balances[id] ?? balances["MelvorBase:GoldPieces"];
  return balances[id];
}

export interface LocalRequirementEvaluation {
  unlocked: boolean;
  reasons: string[];
}

function labelForId(id: string, catalog?: CatalogIndexDto | null): string {
  if (catalog) {
    const skill = catalog.skills.find((s) => s.id === id);
    if (skill) return skill.display_name;
    const shop = catalog.shop_purchases.find((s) => s.id === id);
    if (shop) return shop.display_name;
    const quest = catalog.quests.find((q) => q.id === id);
    if (quest) return quest.display_name;
    const rank = catalog.mastery_guild_ranks.find((r) => r.id === id);
    if (rank) return rank.display_name;
    const tech = catalog.agility_techniques.find((t) => t.id === id);
    if (tech) return tech.display_name;
    const node = catalog.astrology_nodes.find((n) => n.id === id);
    if (node) return node.display_name;
    const item = catalog.items.find((i) => i.id === id);
    if (item) return item.display_name;
  }
  const idx = id.lastIndexOf(":");
  return idx >= 0 ? id.slice(idx + 1) : id;
}

const KNOWN_EQUIPMENT_SLOT_LOCALS = new Set([
  "Head",
  "Helmet",
  "HelmetSlot",
  "Torso",
  "Body",
  "Platebody",
  "Legs",
  "Platelegs",
  "Feet",
  "Boots",
  "Hands",
  "Gloves",
  "Back",
  "Cape",
  "Neck",
  "Amulet",
  "Ring",
  "Ring1",
  "Ring2",
  "RingSlot1",
  "RingSlot2",
  "Weapon",
  "WeaponSlot",
  "Offhand",
  "OffhandSlot",
  "Shield",
  "Ammo",
  "AmmoSlot",
  "Quiver",
  "Passive",
]);

function slotLocalName(slotId: string): string {
  const idx = slotId.lastIndexOf(":");
  return idx >= 0 ? slotId.slice(idx + 1) : slotId;
}

function isKnownEquipmentSlotKey(slotId: string): boolean {
  return KNOWN_EQUIPMENT_SLOT_LOCALS.has(slotLocalName(slotId));
}

function isPotionSlotKey(slotId: string): boolean {
  const local = slotLocalName(slotId);
  return local.includes("Potion") || local.includes("potion");
}

function isKnownToolbeltSlotKey(slotId: string): boolean {
  const local = slotLocalName(slotId);
  return (
    local.includes("Utility") ||
    local.includes("utility") ||
    isPotionSlotKey(slotId) ||
    local.includes("Toolbelt")
  );
}

function isEquipmentExtraConsumableSlot(loadout: SkillLoadout, slotId: string): boolean {
  if (Object.prototype.hasOwnProperty.call(loadout.toolbelt, slotId)) {
    return false;
  }
  if (Object.prototype.hasOwnProperty.call(loadout.equipment, slotId)) {
    return true;
  }
  if (isKnownToolbeltSlotKey(slotId)) {
    return false;
  }
  return isKnownEquipmentSlotKey(slotId);
}

function isToolbeltExtraConsumableSlot(loadout: SkillLoadout, slotId: string): boolean {
  if (Object.prototype.hasOwnProperty.call(loadout.equipment, slotId)) {
    return false;
  }
  if (Object.prototype.hasOwnProperty.call(loadout.toolbelt, slotId)) {
    return true;
  }
  return !isKnownEquipmentSlotKey(slotId);
}

function resolveConsumableSlotQty(
  profile: PlayerProfile,
  itemId: string,
  cfg: ConsumableSlotConfig,
  slotsEquipped: number,
): number {
  if (!cfg.enabled) return 0;
  if (cfg.quantity_override != null) return Math.max(0, cfg.quantity_override);
  const poolQty = getEffectiveConsumableQty(profile.owned_pool, itemId);
  if (poolQty > 0) return poolQty;
  return cfg.depletion_mode === "Deplete" ? 0 : Math.max(slotsEquipped, 1);
}

export function equippedItemQuantityLocal(
  profile: PlayerProfile,
  itemId: string,
  activeLoadoutOverride?: SkillLoadout | null,
): number {
  const hasCombatLoadout = Object.prototype.hasOwnProperty.call(
    profile.skill_loadouts,
    "MelvorBase:Combat",
  );
  const combatLo = activeLoadoutOverride ?? profile.skill_loadouts["MelvorBase:Combat"];
  if (!combatLo) {
    return activeLoadoutOverride == null && !hasCombatLoadout
      ? (profile.equipped_items[itemId] ?? 0)
      : 0;
  }

  let slotsEquipped = 0;
  for (const eqId of Object.values(combatLo.equipment)) {
    if (eqId === itemId) slotsEquipped += 1;
  }

  const hasConflictingAmmoSlot = Object.entries(combatLo.equipment).some(
    ([slotId, eqId]) => {
      const local = slotLocalName(slotId);
      return (local === "Ammo" || local === "AmmoSlot" || local === "Quiver") && eqId !== itemId;
    },
  );

  let matchingConsumable: ConsumableSlotConfig | null = null;
  if (
    combatLo.ammo &&
    combatLo.ammo.item_id === itemId &&
    !hasConflictingAmmoSlot
  ) {
    matchingConsumable = combatLo.ammo;
  } else {
    for (const [slotId, cfg] of Object.entries(combatLo.extra_consumables)) {
      if (!isEquipmentExtraConsumableSlot(combatLo, slotId)) continue;
      if (
        cfg.item_id === itemId &&
        (!Object.prototype.hasOwnProperty.call(combatLo.equipment, slotId) ||
          combatLo.equipment[slotId] === itemId)
      ) {
        matchingConsumable = cfg;
        break;
      }
    }
  }

  if (matchingConsumable) {
    return resolveConsumableSlotQty(profile, itemId, matchingConsumable, slotsEquipped);
  }
  return slotsEquipped;
}

export function toolbeltEquippedQuantityLocal(
  profile: PlayerProfile,
  skillId: string,
  itemId: string,
  activeLoadoutOverride?: SkillLoadout | null,
): number {
  let lo: SkillLoadout | undefined;
  if (activeLoadoutOverride != null) {
    lo = activeLoadoutOverride;
  } else {
    const hasSkillToolbelts = Object.values(profile.skill_loadouts).some(
      (l) =>
        Object.keys(l.toolbelt).length > 0 ||
        l.potion != null ||
        Object.keys(l.extra_consumables).some((slotId) =>
          isToolbeltExtraConsumableSlot(l, slotId),
        ),
    );
    if (
      !hasSkillToolbelts &&
      !Object.prototype.hasOwnProperty.call(profile.skill_loadouts, skillId)
    ) {
      return profile.equipped_toolbelt_items[itemId] ?? 0;
    }
    lo = profile.skill_loadouts[skillId];
    if (!lo) return 0;
  }

  let slotsEquipped = 0;
  for (const tbId of Object.values(lo.toolbelt)) {
    if (tbId === itemId) slotsEquipped += 1;
  }

  const hasConflictingPotionSlot = Object.entries(lo.toolbelt).some(
    ([slotId, eqId]) => isPotionSlotKey(slotId) && eqId !== itemId,
  );
  const slotOverriddenBySuffix = (suffixMatcher: (local: string) => boolean) =>
    Object.entries(lo.toolbelt).some(
      ([slotId, eqId]) => suffixMatcher(slotLocalName(slotId)) && eqId !== itemId,
    );

  let matchingConsumable: ConsumableSlotConfig | null = null;
  if (
    lo.potion &&
    lo.potion.item_id === itemId &&
    !hasConflictingPotionSlot
  ) {
    matchingConsumable = lo.potion;
  } else if (
    lo.bait &&
    lo.bait.item_id === itemId &&
    !slotOverriddenBySuffix((s) => s.endsWith("Bait"))
  ) {
    matchingConsumable = lo.bait;
  } else if (
    lo.trap &&
    lo.trap.item_id === itemId &&
    !slotOverriddenBySuffix((s) => s.endsWith("Trap"))
  ) {
    matchingConsumable = lo.trap;
  } else {
    for (const [slotId, cfg] of Object.entries(lo.extra_consumables)) {
      if (!isToolbeltExtraConsumableSlot(lo, slotId)) continue;
      if (
        cfg.item_id === itemId &&
        (!Object.prototype.hasOwnProperty.call(lo.toolbelt, slotId) ||
          lo.toolbelt[slotId] === itemId)
      ) {
        matchingConsumable = cfg;
        break;
      }
    }
  }

  if (matchingConsumable) {
    return resolveConsumableSlotQty(profile, itemId, matchingConsumable, slotsEquipped);
  }
  return slotsEquipped;
}

function readNestedStat(
  map: Record<string, Record<string, number>> | undefined,
  statId: string,
  targetId: string,
): number {
  return map?.[statId]?.[targetId] ?? 0;
}

export function resolveCombatStyleLocal(
  profile: PlayerProfile,
  catalog?: CatalogIndexDto | null,
  activeLoadoutOverride?: SkillLoadout | null,
): string {
  if (!catalog) return "MelvorBase:Melee";
  const weaponStyleForItem = (itemId: string, preferredStance?: string | null): string | null => {
    const item = catalog.items.find((i) => i.id === itemId);
    if (!item?.weapon_type) return null;
    const wt = catalog.weapon_types.find((w) => w.id === item.weapon_type);
    if (!wt || wt.stances.length === 0) return null;
    const chosenStanceId =
      preferredStance && wt.stances.includes(preferredStance) ? preferredStance : wt.stances[0];
    const st = catalog.attack_stances.find((s) => s.id === chosenStanceId);
    return st ? st.combat_style : null;
  };
  const deterministicEquippedStyle = (): string | null => {
    const itemIds = Object.entries(profile.equipped_items ?? {})
      .filter(([, qty]) => qty > 0)
      .map(([id]) => id)
      .sort();
    for (const itemId of itemIds) {
      const style = weaponStyleForItem(itemId);
      if (style) return style;
    }
    return null;
  };

  const combatLo = activeLoadoutOverride ?? profile.skill_loadouts["MelvorBase:Combat"];
  if (!combatLo) {
    return deterministicEquippedStyle() ?? "MelvorBase:Melee";
  }
  const weaponId = combatLo.equipment["MelvorBase:Weapon"];
  if (weaponId) {
    return weaponStyleForItem(weaponId, combatLo.attack_stance) ?? "MelvorBase:Melee";
  }
  const eqKeys = Object.keys(combatLo.equipment).sort();
  for (const key of eqKeys) {
    const style = weaponStyleForItem(combatLo.equipment[key], combatLo.attack_stance);
    if (style) return style;
  }
  if (eqKeys.length > 0) {
    return "MelvorBase:Melee";
  }
  if (combatLo.attack_stance) {
    const st = catalog.attack_stances.find((s) => s.id === combatLo.attack_stance);
    if (st) return st.combat_style;
  }
  return "MelvorBase:Melee";
}

function isMasteryRankMetLocal(
  skillId: string,
  rankId: string,
  profile: PlayerProfile,
  catalog?: CatalogIndexDto | null,
): boolean {
  const owned = profile.mastery_guild_ranks[skillId] ?? [];
  if (owned.includes(rankId)) return true;
  if (!catalog) return false;
  const reqRank = catalog.mastery_guild_ranks.find((r) => r.id === rankId);
  if (!reqRank) return false;
  if (!Number.isFinite(reqRank.point_percent_required) || reqRank.point_percent_required < 0) {
    return false;
  }
  if (reqRank.point_percent_required === 0) return true;
  for (const ownedId of owned) {
    const ownedRank = catalog.mastery_guild_ranks.find((r) => r.id === ownedId);
    if (
      ownedRank &&
      (!ownedRank.skill_id || !reqRank.skill_id || ownedRank.skill_id === reqRank.skill_id) &&
      Number.isFinite(ownedRank.point_percent_required) &&
      ownedRank.point_percent_required >= reqRank.point_percent_required
    ) {
      return true;
    }
  }
  return false;
}

function evaluateSingleRequirement(
  req: Requirement,
  profile: PlayerProfile,
  catalog?: CatalogIndexDto | null,
  activeLoadoutOverride?: SkillLoadout | null,
): { met: boolean; reason: string } {
  const k = req.kind;
  if (k === "DemoLocked") {
    return {
      met: !profile.is_demo,
      reason: "Locked in Demo mode",
    };
  }
  if ("Level" in k) {
    const cur = Math.min(MAX_LIVE_SKILL_LEVEL, profile.skills[k.Level.skill_id]?.level ?? 1);
    const name = labelForId(k.Level.skill_id, catalog);
    return {
      met: cur >= k.Level.level,
      reason: `${name} Lv ${k.Level.level} (current ${cur})`,
    };
  }
  if ("ShopPurchase" in k) {
    const cur = profile.shop_purchases[k.ShopPurchase.purchase_id] ?? 0;
    const name = labelForId(k.ShopPurchase.purchase_id, catalog);
    return {
      met: cur >= k.ShopPurchase.amount,
      reason: `Shop: ${name} (${cur}/${k.ShopPurchase.amount})`,
    };
  }
  if ("QuestComplete" in k) {
    const met = profile.completed_quests.includes(k.QuestComplete.quest_id);
    const name = labelForId(k.QuestComplete.quest_id, catalog);
    if (!met && profile.claimable_quests?.includes(k.QuestComplete.quest_id)) {
      return { met, reason: `Claim rewards for ${name}` };
    }
    return { met, reason: `Quest: ${name}` };
  }
  if ("QuestStepActive" in k) {
    const { quest_id, step, task, goal_id_incomplete } = k.QuestStepActive;
    const stepActive = profile.active_quest_steps[quest_id] === step;
    const stepProg = profile.active_quest_step_progress?.[quest_id];
    const tasks =
      stepProg && stepProg.step === step && stepProg.tasks && Object.keys(stepProg.tasks).length > 0
        ? stepProg.tasks
        : null;
    let met: boolean;
    if (!stepActive) {
      met = false;
    } else if (tasks) {
      if (task !== null) {
        const t = tasks[String(task)];
        if (!t) {
          met = false;
        } else {
          const taskActive = t.is_active && !t.is_complete;
          const goalOk =
            !goal_id_incomplete ||
            !t.goals?.[goal_id_incomplete] ||
            !t.goals[goal_id_incomplete].is_complete;
          met = taskActive && goalOk;
        }
      } else if (!goal_id_incomplete) {
        met = true;
      } else {
        let found = false;
        let incomplete = false;
        for (const t of Object.values(tasks)) {
          const g = t.goals?.[goal_id_incomplete];
          if (g) {
            found = true;
            if (!g.is_complete) incomplete = true;
          }
        }
        met = !found || incomplete;
      }
    } else {
      met = true;
    }
    const name = labelForId(quest_id, catalog);
    let reason = `Quest Step: ${name} Step ${step}`;
    if (task !== null) reason += ` Task ${task + 1}`;
    if (goal_id_incomplete) reason += ` (goal ${goal_id_incomplete} incomplete)`;
    return { met, reason };
  }
  if ("QuestTaskGoalActive" in k) {
    const { quest_id, step, task, goal_id } = k.QuestTaskGoalActive;
    const stepActive = profile.active_quest_steps[quest_id] === step;
    const stepProg = profile.active_quest_step_progress?.[quest_id];
    const tasks =
      stepProg && stepProg.step === step && stepProg.tasks && Object.keys(stepProg.tasks).length > 0
        ? stepProg.tasks
        : null;
    let met: boolean;
    if (!stepActive) {
      met = false;
    } else if (tasks) {
      const t = tasks[String(task)];
      if (!t || !t.is_active || t.is_complete) {
        met = false;
      } else if (!goal_id) {
        met = true;
      } else {
        const g = t.goals?.[goal_id];
        met = Boolean(g && g.is_active && !g.is_complete);
      }
    } else {
      met = true;
    }
    const name = labelForId(quest_id, catalog);
    return {
      met,
      reason: goal_id
        ? `Quest Goal: ${name} Step ${step} Task ${task + 1} (${goal_id})`
        : `Quest Step: ${name} Step ${step} Task ${task + 1}`,
    };
  }
  if ("MasteryGuildRank" in k) {
    const met = isMasteryRankMetLocal(
      k.MasteryGuildRank.skill_id,
      k.MasteryGuildRank.rank_id,
      profile,
      catalog,
    );
    const name = labelForId(k.MasteryGuildRank.rank_id, catalog);
    return { met, reason: `Mastery Rank: ${name}` };
  }
  if ("AstrologyMajorNodeUnlocked" in k) {
    const met = Object.values(profile.astrology_constellations).some((c) =>
      c.unlocked_major_nodes.includes(k.AstrologyMajorNodeUnlocked.major_node_id),
    );
    const name = labelForId(k.AstrologyMajorNodeUnlocked.major_node_id, catalog);
    return { met, reason: `Astrology Star: ${name}` };
  }
  if ("AstrologyMinorNodeUnlockCount" in k) {
    const cid = k.AstrologyMinorNodeUnlockCount.constellation_id;
    const cur = cid
      ? (profile.astrology_constellations[cid]?.unlocked_minor_nodes.length ?? 0)
      : Object.values(profile.astrology_constellations).reduce(
          (sum, c) => sum + c.unlocked_minor_nodes.length,
          0,
        );
    return {
      met: cur >= k.AstrologyMinorNodeUnlockCount.count,
      reason: `Astrology Minor Nodes (${cur}/${k.AstrologyMinorNodeUnlockCount.count})`,
    };
  }
  if ("AstrologyMajorNodeUnlockCount" in k) {
    const cid = k.AstrologyMajorNodeUnlockCount.constellation_id;
    const cur = cid
      ? (profile.astrology_constellations[cid]?.unlocked_major_nodes.length ?? 0)
      : Object.values(profile.astrology_constellations).reduce(
          (sum, c) => sum + c.unlocked_major_nodes.length,
          0,
        );
    return {
      met: cur >= k.AstrologyMajorNodeUnlockCount.count,
      reason: `Astrology Major Nodes (${cur}/${k.AstrologyMajorNodeUnlockCount.count})`,
    };
  }
  if ("AgilityTechniqueLevel" in k) {
    const cur = profile.agility_techniques[k.AgilityTechniqueLevel.technique_id]?.level ?? 1;
    const name = labelForId(k.AgilityTechniqueLevel.technique_id, catalog);
    return {
      met: cur >= k.AgilityTechniqueLevel.level,
      reason: `${name} Lv ${k.AgilityTechniqueLevel.level} (current ${cur})`,
    };
  }
  if ("AgilityNumTechniquesLevel" in k) {
    const techIds = catalog?.agility_techniques.map((t) => t.id) ?? [];
    const count =
      techIds.length > 0
        ? techIds.filter(
            (tid) =>
              (profile.agility_techniques[tid]?.level ?? 1) >= k.AgilityNumTechniquesLevel.level,
          ).length
        : Object.values(profile.agility_techniques).filter(
            (t) => t.level >= k.AgilityNumTechniquesLevel.level,
          ).length;
    return {
      met: count >= k.AgilityNumTechniquesLevel.num_techniques,
      reason: `${k.AgilityNumTechniquesLevel.num_techniques} Agility Techniques at Lv ${k.AgilityNumTechniquesLevel.level}`,
    };
  }
  if ("AgilityShortcutsCreated" in k) {
    const cur = profile.agility_shortcuts.length;
    return {
      met: cur >= k.AgilityShortcutsCreated.count,
      reason: `Agility Shortcuts (${cur}/${k.AgilityShortcutsCreated.count})`,
    };
  }
  if ("EquipmentItemEquipped" in k) {
    const cur = equippedItemQuantityLocal(
      profile,
      k.EquipmentItemEquipped.item_id,
      activeLoadoutOverride,
    );
    const name = labelForId(k.EquipmentItemEquipped.item_id, catalog);
    return {
      met: cur >= k.EquipmentItemEquipped.quantity,
      reason: `Equip: ${name} (${cur}/${k.EquipmentItemEquipped.quantity})`,
    };
  }
  if ("ToolbeltItemEquipped" in k) {
    const cur = toolbeltEquippedQuantityLocal(
      profile,
      k.ToolbeltItemEquipped.skill_id,
      k.ToolbeltItemEquipped.item_id,
      activeLoadoutOverride,
    );
    const name = labelForId(k.ToolbeltItemEquipped.item_id, catalog);
    return {
      met: cur >= k.ToolbeltItemEquipped.quantity,
      reason: `Toolbelt: ${name} (${cur}/${k.ToolbeltItemEquipped.quantity})`,
    };
  }
  if ("CharacterUsingCombatStyle" in k) {
    const curStyle = resolveCombatStyleLocal(profile, catalog, activeLoadoutOverride);
    const name = labelForId(k.CharacterUsingCombatStyle.style_id, catalog);
    return {
      met: curStyle === k.CharacterUsingCombatStyle.style_id,
      reason: `Combat Style: ${name}`,
    };
  }
  if ("PetUnlocked" in k) {
    const met = profile.owned_pets.includes(k.PetUnlocked.pet_id);
    const name = labelForId(k.PetUnlocked.pet_id, catalog);
    return { met, reason: `Pet: ${name}` };
  }
  if ("ValueStatistic" in k) {
    const statId = k.ValueStatistic.statistic_id;
    let cur = profile.simple_statistics?.[statId] ?? 0;
    if (cur === 0 && statId === "MelvorBase:AstrologyTotalMinorNodesUnlocked") {
      cur = Object.values(profile.astrology_constellations).reduce(
        (sum, c) => sum + c.unlocked_minor_nodes.length,
        0,
      );
    } else if (cur === 0 && statId === "MelvorBase:AstrologyTotalMajorNodesUnlocked") {
      cur = Object.values(profile.astrology_constellations).reduce(
        (sum, c) => sum + c.unlocked_major_nodes.length,
        0,
      );
    }
    return {
      met: cur >= k.ValueStatistic.value,
      reason: `${labelForId(statId, catalog)} (${cur}/${k.ValueStatistic.value})`,
    };
  }
  if ("RanchingAnimalStatistic" in k) {
    const cur = readNestedStat(
      profile.ranching_animal_statistics,
      k.RanchingAnimalStatistic.statistic_id,
      k.RanchingAnimalStatistic.animal_id,
    );
    return {
      met: cur >= k.RanchingAnimalStatistic.value,
      reason: `${labelForId(k.RanchingAnimalStatistic.animal_id, catalog)} (${cur}/${k.RanchingAnimalStatistic.value})`,
    };
  }
  if ("HuntingMaxLevelAnimals" in k) {
    const cur = Object.values(profile.hunting_journal).filter(
      (h) => h.journal_level >= k.HuntingMaxLevelAnimals.level,
    ).length;
    return {
      met: cur >= k.HuntingMaxLevelAnimals.count,
      reason: `Hunting Journal Lv ${k.HuntingMaxLevelAnimals.level} (${cur}/${k.HuntingMaxLevelAnimals.count})`,
    };
  }
  if ("HuntingUniqueRareSpeciesFound" in k) {
    const cur = profile.hunting_unique_rare_species_found ?? 0;
    return {
      met: cur >= k.HuntingUniqueRareSpeciesFound.count,
      reason: `Rare Hunting Species (${cur}/${k.HuntingUniqueRareSpeciesFound.count})`,
    };
  }
  if ("HuntingUniqueCollectablesFound" in k) {
    const cur = profile.hunting_unique_collectables_found ?? 0;
    return {
      met: cur >= k.HuntingUniqueCollectablesFound.count,
      reason: `Hunting Collectables (${cur}/${k.HuntingUniqueCollectablesFound.count})`,
    };
  }
  if ("ItemStatistic" in k) {
    let cur = readNestedStat(
      profile.item_statistics,
      k.ItemStatistic.statistic_id,
      k.ItemStatistic.item_id,
    );
    if (
      cur === 0 &&
      k.ItemStatistic.statistic_id === "MelvorBase:BankItemFound" &&
      profile.discovered_items.includes(k.ItemStatistic.item_id)
    ) {
      cur = 1;
    }
    return {
      met: cur >= k.ItemStatistic.value,
      reason: `Item Stat: ${labelForId(k.ItemStatistic.item_id, catalog)} (${cur}/${k.ItemStatistic.value})`,
    };
  }
  if ("EnemyStatistic" in k) {
    const cur = readNestedStat(
      profile.enemy_statistics,
      k.EnemyStatistic.statistic_id,
      k.EnemyStatistic.enemy_id,
    );
    return {
      met: cur >= k.EnemyStatistic.value,
      reason: `Enemy Stat: ${labelForId(k.EnemyStatistic.enemy_id, catalog)} (${cur}/${k.EnemyStatistic.value})`,
    };
  }
  if ("DungeonStatistic" in k) {
    const cur = readNestedStat(
      profile.dungeon_statistics,
      k.DungeonStatistic.statistic_id,
      k.DungeonStatistic.dungeon_id,
    );
    return {
      met: cur >= k.DungeonStatistic.value,
      reason: `Dungeon Clears: ${labelForId(k.DungeonStatistic.dungeon_id, catalog)} (${cur}/${k.DungeonStatistic.value})`,
    };
  }
  if ("SlayerMasterStatistic" in k) {
    const cur = readNestedStat(
      profile.slayer_master_statistics,
      k.SlayerMasterStatistic.statistic_id,
      k.SlayerMasterStatistic.master_id,
    );
    return {
      met: cur >= k.SlayerMasterStatistic.value,
      reason: `Slayer Tasks: ${labelForId(k.SlayerMasterStatistic.master_id, catalog)} (${cur}/${k.SlayerMasterStatistic.value})`,
    };
  }
  if ("AgilityCourseStatistic" in k) {
    const cur = readNestedStat(
      profile.agility_course_statistics,
      k.AgilityCourseStatistic.statistic_id,
      k.AgilityCourseStatistic.course_id,
    );
    return {
      met: cur >= k.AgilityCourseStatistic.value,
      reason: `Agility Course: ${labelForId(k.AgilityCourseStatistic.course_id, catalog)} (${cur}/${k.AgilityCourseStatistic.value})`,
    };
  }
  if ("AstrologyEventStatistic" in k) {
    const cur = readNestedStat(
      profile.astrology_event_statistics,
      k.AstrologyEventStatistic.statistic_id,
      k.AstrologyEventStatistic.event_id,
    );
    return {
      met: cur >= k.AstrologyEventStatistic.value,
      reason: `Astrology Event: ${labelForId(k.AstrologyEventStatistic.event_id, catalog)} (${cur}/${k.AstrologyEventStatistic.value})`,
    };
  }
  if ("HuntingAnimalStatistic" in k) {
    const cur = readNestedStat(
      profile.hunting_animal_statistics,
      k.HuntingAnimalStatistic.statistic_id,
      k.HuntingAnimalStatistic.animal_id,
    );
    return {
      met: cur >= k.HuntingAnimalStatistic.value,
      reason: `Hunting: ${labelForId(k.HuntingAnimalStatistic.animal_id, catalog)} (${cur}/${k.HuntingAnimalStatistic.value})`,
    };
  }
  if ("HuntingAnimalSpecies" in k) {
    const cur = readNestedStat(
      profile.hunting_species_statistics,
      k.HuntingAnimalSpecies.statistic_id,
      k.HuntingAnimalSpecies.species_id,
    );
    return {
      met: cur >= k.HuntingAnimalSpecies.value,
      reason: `Hunting Species: ${labelForId(k.HuntingAnimalSpecies.species_id, catalog)} (${cur}/${k.HuntingAnimalSpecies.value})`,
    };
  }
  if ("FarmingRecipeStatistic" in k) {
    const cur = readNestedStat(
      profile.farming_recipe_statistics,
      k.FarmingRecipeStatistic.statistic_id,
      k.FarmingRecipeStatistic.recipe_id,
    );
    return {
      met: cur >= k.FarmingRecipeStatistic.value,
      reason: `Farming: ${labelForId(k.FarmingRecipeStatistic.recipe_id, catalog)} (${cur}/${k.FarmingRecipeStatistic.value})`,
    };
  }
  if ("CurrencyStatistic" in k) {
    const cur = readNestedStat(
      profile.currency_statistics,
      k.CurrencyStatistic.statistic_id,
      k.CurrencyStatistic.currency_id,
    );
    return {
      met: cur >= k.CurrencyStatistic.value,
      reason: `Currency Stat: ${labelForId(k.CurrencyStatistic.currency_id, catalog)} (${cur}/${k.CurrencyStatistic.value})`,
    };
  }
  if ("RuntimeState" in k) {
    return { met: true, reason: "" };
  }
  if ("Unknown" in k) {
    return {
      met: false,
      reason: `Requirement: ${labelForId(k.Unknown.raw_type, catalog)}`,
    };
  }
  return { met: false, reason: "Requirement unmet" };
}

export interface SeedCatalogEntry {
  item_id: string;
  display_name: string;
  icon: string;
  category_id: string;
  category_name: string;
  farming_level: number;
  crop_name: string;
  seeds_per_plant: number;
  bank_quantity: number;
  shop_gp_per_seed?: number | null;
}

export interface SeedTargetQty {
  item_id: string;
  quantity: number;
}

export interface SeedFinderRequest {
  profile: PlayerProfile;
  targets: SeedTargetQty[];
  use_bank_stock?: boolean;
  allow_shop_purchases?: boolean;
  include_locked?: boolean;
  min_thieving_success_chance?: number | null;
}

export interface SeedYieldDetail {
  item_id: string;
  display_name: string;
  icon: string;
  rate_per_hr: number;
  expected_quantity: number;
  via_container?: string | null;
}

export interface SeedPlanStep {
  activity_id: string;
  activity_name: string;
  skill_id: string;
  skill_name: string;
  icon: string;
  target?: ChainTarget | null;
  combat_target?: CombatTarget | null;
  hours: number;
  is_shop_purchase: boolean;
  shop_gp_cost: number;
  shop_purchases_count: number;
  is_unlocked: boolean;
  lock_reason?: string | null;
  safety_warning?: string | null;
  thieving_advisory?: ThievingSafetyAdvisory | null;
  yields: SeedYieldDetail[];
}

export interface SeedGoalSummary {
  item_id: string;
  display_name: string;
  icon: string;
  requested_quantity: number;
  bank_quantity: number;
  needed_quantity: number;
  expected_obtained: number;
  best_single_source_name?: string | null;
  best_single_source_rate_per_hr: number;
  best_single_source_hours?: number | null;
  unobtainable_reason?: string | null;
}

export interface SeedFinderReport {
  total_hours: number;
  naive_separate_hours: number;
  hours_saved_by_bundling: number;
  total_shop_gp_cost: number;
  steps: SeedPlanStep[];
  seed_summaries: SeedGoalSummary[];
  alternative_sources: SeedPlanStep[];
}

/**
 * Mirrors Melvor Idle 2's ConditionGroup AND/OR grouping semantics for client-side
 * `Preview Locked (What-If)` filtering and lock-reason badges.
 */
export function evaluateRequirementsLocal(
  reqs: Requirement[],
  profile: PlayerProfile,
  catalog?: CatalogIndexDto | null,
  activeLoadoutOverride?: SkillLoadout | null,
): LocalRequirementEvaluation {
  if (!reqs || reqs.length === 0) {
    return { unlocked: true, reasons: [] };
  }
  const reasons: string[] = [];
  let i = 0;
  while (i < reqs.length) {
    let end = i + 1;
    while (end < reqs.length && reqs[end].is_or) {
      end += 1;
    }
    if (end - i === 1) {
      const res = evaluateSingleRequirement(reqs[i], profile, catalog, activeLoadoutOverride);
      if (!res.met && res.reason) {
        reasons.push(res.reason);
      }
    } else {
      const groupResults = reqs
        .slice(i, end)
        .map((r) => evaluateSingleRequirement(r, profile, catalog, activeLoadoutOverride));
      if (!groupResults.some((r) => r.met)) {
        const joined = groupResults
          .map((r) => r.reason)
          .filter(Boolean)
          .join(" OR ");
        if (joined) reasons.push(joined);
      }
    }
    i = end;
  }
  return { unlocked: reasons.length === 0, reasons };
}
