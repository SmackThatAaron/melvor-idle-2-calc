// Exact 1:1 TypeScript wire types matching Rust serde JSON representations
// across `mi2-pck`, `mi2-data`, `mi2-save`, `mi2-sim`, and `mi2-tauri`.

export const PROFILE_SCHEMA_VERSION = 1;
export const MAX_LIVE_SKILL_LEVEL = 120;
export const HUNTING_JOURNAL_LEVEL_CAP = 25;

// ==================== Core Data & Schema Primitives ====================

export interface GameFingerprint {
  binary_size: number;
  binary_mtime_secs: number;
  melvor_base_md5: string;
  pck_entry_count: number;
}

export type SteamPlatform = "Linux" | "Windows";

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
  | { AgilityTechniqueLevel: { technique_id: string; level: number } }
  | { AgilityNumTechniquesLevel: { num_techniques: number; level: number } }
  | { EquipmentItemEquipped: { item_id: string; quantity: number } }
  | { ToolbeltItemEquipped: { skill_id: string; item_id: string; quantity: number } }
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
  current_task_enemy?: string | null;
  current_task_length: number;
  current_task_progress: number;
}

export interface SlayerPreferences {
  masters: Record<string, SlayerMasterConfig>;
  global_skip_enemies: string[];
  enemy_loadouts: Record<string, SkillLoadout>;
}

export interface FarmingPlotAssignment {
  recipe_id?: string | null;
  providing_bonuses: boolean;
  compost_item_id?: string | null;
  auto_plant: boolean;
  auto_harvest: boolean;
  auto_compost: boolean;
  auto_water: boolean;
}

export interface FarmingProfileState {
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

export interface RanchingProfileState {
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

export interface PlayerProfile {
  schema_version: number;
  id: string;
  name: string;
  gamemode: string;
  updated_at_epoch_ms: number;
  source_save_path?: string | null;
  source_save_version?: number | null;
  skills: Record<string, SkillProgress>;
  shop_purchases: Record<string, number>;
  completed_quests: string[];
  active_quest_steps: Record<string, number>;
  mastery_guild_ranks: Record<string, string[]>;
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
  hunting_journal: Record<string, HuntingAnimalProgress>;
  agility_techniques: Record<string, AgilityTechniqueProgress>;
  agility_shortcuts: string[];
  active_agility_course?: string | null;
  active_agility_path?: string | null;
  astrology_constellations: Record<string, AstrologyConstellationState>;
  active_astrology_bonus_event?: ActiveAstrologyBonusEvent | null;
  active_rare_bonus_events?: Record<string, ActiveRareBonusEvent>;
  unlocked_farming_plots: string[];
  unlocked_ranching_lands: string[];
  unlocked_ranching_enclosures: Record<string, string>;
  thieving_distractions: string[];
  thieving_heist_bonuses: string[];
  preferred_sources: Record<string, string>;
  is_demo: boolean;
  owned_pool: OwnedPool;
  skill_loadouts: Record<string, SkillLoadout>;
  slayer_preferences: SlayerPreferences;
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
  | "CycleFallback"
  | "TargetActivity";

export interface ChainNodeOverride {
  source_id?: string | null;
  loadout?: SkillLoadout | null;
  use_bank_first?: boolean | null;
  passive_slots?: number | null;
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
  banked_gp_cost: number;
  non_self_farmed_consumable_gp_cost: number;
  byproducts_produced: Record<string, number>;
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
  mean_needed: number;
  p90_needed: number;
  available_at_block_start: number;
  p90_shortfall: number;
  has_p90_shortfall: boolean;
}

export interface SessionBlockAssignment {
  block_index: number;
  block_hours: number;
  effective_cap_hours: number;
  node_path_key: string;
  item_id: string;
  skill_id?: string | null;
  activity_label: string;
  is_input_bounded: boolean;
  active_hours_used: number;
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
  max_death_probability: number;
  baseline_evaluation?: AfkScheduleEvaluation | null;
  idle_waste_saved_hours: number;
  xp_per_day_gain: number;
  net_gp_per_day_gain: number;
}

export interface ChainSimulationReport {
  stage: number;
  trials_completed: number;
  target: ChainTarget;
  mode: CalcMode;
  denominator: RateDenominator;
  objective: ObjectiveMetric;
  target_skill_id?: string | null;
  any_cycle_detected: boolean;
  output_quantity: number;
  active_hours: number;
  passive_wall_hours: number;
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
  active_hours: number;
  passive_wall_hours: number;
  denominator_hours: number;
  effective_target_xp_per_hr: number;
  total_combined_xp_per_hr: number;
  true_net_gp_per_hr: number;
  death_probability: number;
  delta: MetricDelta;
}

export interface SkillRankingRow {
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
  death_probability: number;
  lethal_oneshot_warning: boolean;
  active_hours: number;
  passive_wall_hours: number;
  afk_xp_per_day?: number | null;
  afk_net_gp_per_day?: number | null;
  afk_idle_waste_fraction?: number | null;
  afk_stall_warning: boolean;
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
  slayer_effective_block_cost?: number | null;
  slayer_effective_reroll_cost?: number | null;
  slayer_effective_extension_cost?: number | null;
  slayer_min_task_length?: number | null;
  slayer_max_task_length?: number | null;
}

export interface RankingRequest {
  profile: PlayerProfile;
  skill_id?: string | null;
  objective?: ObjectiveMetric;
  schedule_aware?: boolean;
  preview_locked?: boolean;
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
  | "combat_lab"
  | "afk_schedule"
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
  rows: SkillRankingRow[];
}

export interface RankingsCompletePayload {
  job_id: number;
  total_rows: number;
  rows: SkillRankingRow[];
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
  equipment_slot_type: string | null;
  occupies_slots: string[];
  toolbelt_slot: string | null;
  weapon_type: string | null;
  damage_type: string | null;
  elements: string[];
  ammo_type: string | null;
  base_healing: number | null;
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

export interface HuntingAnimalSummaryDto {
  id: string;
  display_name: string;
  icon_url: string | null;
  location: string;
  log_to_journal: boolean;
  preferred_bait: string | null;
  trap_type: string | null;
  enable_trapless: boolean;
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

export type WorkspaceTab = "calculator" | "rankings" | "profile" | "combat";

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

export function buildDefaultSkills(
  catalog?: CatalogIndexDto | null,
): Record<string, SkillProgress> {
  const skills: Record<string, SkillProgress> = {};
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

function evaluateSingleRequirement(
  req: Requirement,
  profile: PlayerProfile,
  catalog?: CatalogIndexDto | null,
): { met: boolean; reason: string } {
  const k = req.kind;
  if (k === "DemoLocked") {
    return {
      met: !profile.is_demo,
      reason: "Locked in Demo mode",
    };
  }
  if ("Level" in k) {
    const cur = profile.skills[k.Level.skill_id]?.level ?? 1;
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
    return { met, reason: `Quest: ${name}` };
  }
  if ("MasteryGuildRank" in k) {
    const ranks = profile.mastery_guild_ranks[k.MasteryGuildRank.skill_id] ?? [];
    const met = ranks.includes(k.MasteryGuildRank.rank_id);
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
  if ("AgilityTechniqueLevel" in k) {
    const cur = profile.agility_techniques[k.AgilityTechniqueLevel.technique_id]?.level ?? 1;
    const name = labelForId(k.AgilityTechniqueLevel.technique_id, catalog);
    return {
      met: cur >= k.AgilityTechniqueLevel.level,
      reason: `${name} Lv ${k.AgilityTechniqueLevel.level} (current ${cur})`,
    };
  }
  if ("AgilityNumTechniquesLevel" in k) {
    const count = Object.values(profile.agility_techniques).filter(
      (t) => t.level >= k.AgilityNumTechniquesLevel.level,
    ).length;
    return {
      met: count >= k.AgilityNumTechniquesLevel.num_techniques,
      reason: `${k.AgilityNumTechniquesLevel.num_techniques} Agility Techniques at Lv ${k.AgilityNumTechniquesLevel.level}`,
    };
  }
  // Statistic / runtime requirements default to permissive in client preview so users can inspect
  // while authoritative gating happens in Rust `mi2-data::requirements`.
  return { met: true, reason: "" };
}

/**
 * Mirrors Melvor Idle 2's ConditionGroup AND/OR grouping semantics for client-side
 * `Preview Locked (What-If)` filtering and lock-reason badges.
 */
export function evaluateRequirementsLocal(
  reqs: Requirement[],
  profile: PlayerProfile,
  catalog?: CatalogIndexDto | null,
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
      const res = evaluateSingleRequirement(reqs[i], profile, catalog);
      if (!res.met && res.reason) {
        reasons.push(res.reason);
      }
    } else {
      const groupResults = reqs
        .slice(i, end)
        .map((r) => evaluateSingleRequirement(r, profile, catalog));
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
