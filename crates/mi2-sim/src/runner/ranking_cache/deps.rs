//! Canonical, exact-equality dependency records for incremental ranking cache reuse.
//!
//! Every persisted or cross-profile cache hit verifies exact structural equality against
//! canonical dependency records (never relying on 64-bit hashes alone).
use crate::chain::ChainTarget;
use crate::chain::access::skill_required_access_consumables;
use crate::optimizer::OwnedCombatPreset;
use crate::runner::{RankingCandidate, RankingSimOptions};
use crate::skills::SkillActionTarget;
use mi2_data::{
    GameCatalog,
    profile::{
        ActiveAstrologyBonusEvent, ActiveQuestStepProgress, ActiveRareBonusEvent, AfkSchedule,
        AstrologyConstellationState, DepletionMode, FarmingPlotAssignment, FarmingProfileState,
        HuntingAnimalConfig, OvergrowthStacks, PlayerProfile, QuestGoalProgress, QuestTaskProgress,
        RanchingAnimalSnapshot, RanchingEnclosureAssignment, RanchingLandSnapshot,
        RanchingProfileState, RanchingSnapshot, SavedGrainMill, SkillLoadout, SlayerPreferences,
        TimeWeatherConfig,
    },
    requirements::{Requirement, RequirementKind, evaluate_requirements},
    statistic_inputs::Targets as StatTargets,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Canonical IEEE-754 float wrapper preserving exact round-trip fidelity and `Eq`.
/// Normalizes `-0.0` to `+0.0` and all NaNs to a single canonical quiet NaN bit pattern.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub(crate) struct CanonF64(u64);

impl CanonF64 {
    #[inline]
    pub(crate) fn from_f64(v: f64) -> Self {
        if v.is_nan() {
            Self(0x7ff8_0000_0000_0000)
        } else if v == 0.0 {
            Self(0.0f64.to_bits())
        } else {
            Self(v.to_bits())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonRankingOptions {
    pub schedule_aware: bool,
    pub preview_locked: bool,
    pub use_bank_stock: bool,
    pub optimize_owned_gear: bool,
    pub include_craft_ups: bool,
    pub dynamic_leveling: bool,
    pub steady_state_hours: CanonF64,
    pub trials: usize,
}

impl From<RankingSimOptions> for CanonRankingOptions {
    fn from(o: RankingSimOptions) -> Self {
        Self {
            schedule_aware: o.schedule_aware,
            preview_locked: o.preview_locked,
            use_bank_stock: o.use_bank_stock,
            optimize_owned_gear: o.optimize_owned_gear,
            include_craft_ups: o.include_craft_ups,
            dynamic_leveling: o.dynamic_leveling,
            steady_state_hours: CanonF64::from_f64(o.steady_state_hours),
            trials: o.trials,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CanonAfkSchedule {
    Continuous,
    SingleWindow {
        hours: CanonF64,
        offline_cap_hours: Option<CanonF64>,
    },
    Repeating(Vec<CanonF64>),
}

impl From<&AfkSchedule> for CanonAfkSchedule {
    fn from(s: &AfkSchedule) -> Self {
        match s {
            AfkSchedule::Continuous => Self::Continuous,
            AfkSchedule::SingleWindow {
                hours,
                offline_cap_hours,
            } => Self::SingleWindow {
                hours: CanonF64::from_f64(*hours),
                offline_cap_hours: offline_cap_hours.map(CanonF64::from_f64),
            },
            AfkSchedule::Repeating(blocks) => {
                Self::Repeating(blocks.iter().copied().map(CanonF64::from_f64).collect())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonQuestGoalProgress {
    pub progress: CanonF64,
    pub is_complete: bool,
    pub is_active: bool,
}

impl From<&QuestGoalProgress> for CanonQuestGoalProgress {
    fn from(g: &QuestGoalProgress) -> Self {
        Self {
            progress: CanonF64::from_f64(g.progress),
            is_complete: g.is_complete,
            is_active: g.is_active,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonQuestTaskProgress {
    pub task_index: u32,
    pub task_id: Option<String>,
    pub is_active: bool,
    pub is_complete: bool,
    pub goals: BTreeMap<String, CanonQuestGoalProgress>,
}

impl From<&QuestTaskProgress> for CanonQuestTaskProgress {
    fn from(t: &QuestTaskProgress) -> Self {
        Self {
            task_index: t.task_index,
            task_id: t.task_id.clone(),
            is_active: t.is_active,
            is_complete: t.is_complete,
            goals: t
                .goals
                .iter()
                .map(|(k, v)| (k.clone(), CanonQuestGoalProgress::from(v)))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonActiveQuestStepProgress {
    pub step: u32,
    pub tasks: BTreeMap<u32, CanonQuestTaskProgress>,
}

impl From<&ActiveQuestStepProgress> for CanonActiveQuestStepProgress {
    fn from(p: &ActiveQuestStepProgress) -> Self {
        Self {
            step: p.step,
            tasks: p
                .tasks
                .iter()
                .map(|(k, v)| (*k, CanonQuestTaskProgress::from(v)))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonAstrologyState {
    pub knowledge: CanonF64,
    pub unlocked_minor_nodes: BTreeSet<String>,
    pub unlocked_major_nodes: BTreeSet<String>,
}

impl From<&AstrologyConstellationState> for CanonAstrologyState {
    fn from(a: &AstrologyConstellationState) -> Self {
        Self {
            knowledge: CanonF64::from_f64(a.knowledge),
            unlocked_minor_nodes: a.unlocked_minor_nodes.clone(),
            unlocked_major_nodes: a.unlocked_major_nodes.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonFarmingState {
    pub bonus_ticks_left: BTreeMap<String, u32>,
    pub grain_mill: Option<SavedGrainMill>,
    pub unlocked_plots: BTreeSet<String>,
    pub plot_assignments: BTreeMap<String, FarmingPlotAssignment>,
    pub manual_checkin_lag_hours: CanonF64,
    pub displace_global_buffs: bool,
    pub default_compost_item: Option<String>,
    pub default_water_plots: bool,
}

impl From<&FarmingProfileState> for CanonFarmingState {
    fn from(f: &FarmingProfileState) -> Self {
        Self {
            bonus_ticks_left: f.bonus_ticks_left.clone(),
            grain_mill: f.grain_mill.clone(),
            unlocked_plots: f.unlocked_plots.clone(),
            plot_assignments: f.plot_assignments.clone(),
            manual_checkin_lag_hours: CanonF64::from_f64(f.manual_checkin_lag_hours),
            displace_global_buffs: f.displace_global_buffs,
            default_compost_item: f.default_compost_item.clone(),
            default_water_plots: f.default_water_plots,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonRanchingAnimalSnapshot {
    pub animal_id: String,
    pub variant_id: Option<String>,
    pub active_treats: BTreeSet<String>,
    pub is_sick: bool,
    pub hunger: CanonF64,
    pub safety: CanonF64,
    pub satisfaction: CanonF64,
    pub wants_pets: bool,
    pub pet_count: i32,
    pub lifespan_ticks: CanonF64,
    pub variant_ticks: CanonF64,
    pub pet_ticks: CanonF64,
}

impl From<&RanchingAnimalSnapshot> for CanonRanchingAnimalSnapshot {
    fn from(a: &RanchingAnimalSnapshot) -> Self {
        Self {
            animal_id: a.animal_id.clone(),
            variant_id: a.variant_id.clone(),
            active_treats: a.active_treats.clone(),
            is_sick: a.is_sick,
            hunger: CanonF64::from_f64(a.hunger),
            safety: CanonF64::from_f64(a.safety),
            satisfaction: CanonF64::from_f64(a.satisfaction),
            wants_pets: a.wants_pets,
            pet_count: a.pet_count,
            lifespan_ticks: CanonF64::from_f64(a.lifespan_ticks),
            variant_ticks: CanonF64::from_f64(a.variant_ticks),
            pet_ticks: CanonF64::from_f64(a.pet_ticks),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonRanchingLandSnapshot {
    pub enclosure_id: String,
    pub maintenance: CanonF64,
    pub custom_ticks: Option<u32>,
    pub breed_ticks: Option<u32>,
    pub animals: Vec<CanonRanchingAnimalSnapshot>,
}

impl From<&RanchingLandSnapshot> for CanonRanchingLandSnapshot {
    fn from(l: &RanchingLandSnapshot) -> Self {
        Self {
            enclosure_id: l.enclosure_id.clone(),
            maintenance: CanonF64::from_f64(l.maintenance),
            custom_ticks: l.custom_ticks,
            breed_ticks: l.breed_ticks,
            animals: l
                .animals
                .iter()
                .map(CanonRanchingAnimalSnapshot::from)
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonRanchingSnapshot {
    pub maintenance_ticks: Option<u32>,
    pub food_ticks: Option<u32>,
    pub product_ticks: Option<u32>,
    pub treat_ticks: Option<u32>,
    pub lands: BTreeMap<String, CanonRanchingLandSnapshot>,
}

impl From<&RanchingSnapshot> for CanonRanchingSnapshot {
    fn from(s: &RanchingSnapshot) -> Self {
        Self {
            maintenance_ticks: s.maintenance_ticks,
            food_ticks: s.food_ticks,
            product_ticks: s.product_ticks,
            treat_ticks: s.treat_ticks,
            lands: s
                .lands
                .iter()
                .map(|(k, v)| (k.clone(), CanonRanchingLandSnapshot::from(v)))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonRanchingState {
    pub snapshot: Option<CanonRanchingSnapshot>,
    pub unlocked_lands: BTreeSet<String>,
    pub enclosures: BTreeMap<String, RanchingEnclosureAssignment>,
    pub discovered_variants: BTreeMap<String, u32>,
    pub blacklisted_treats: BTreeSet<String>,
    pub manual_checkin_lag_hours: CanonF64,
    pub displace_global_buffs: bool,
}

impl From<&RanchingProfileState> for CanonRanchingState {
    fn from(r: &RanchingProfileState) -> Self {
        Self {
            snapshot: r.snapshot.as_ref().map(CanonRanchingSnapshot::from),
            unlocked_lands: r.unlocked_lands.clone(),
            enclosures: r.enclosures.clone(),
            discovered_variants: r.discovered_variants.clone(),
            blacklisted_treats: r.blacklisted_treats.clone(),
            manual_checkin_lag_hours: CanonF64::from_f64(r.manual_checkin_lag_hours),
            displace_global_buffs: r.displace_global_buffs,
        }
    }
}

pub(crate) type CanonStatTable = BTreeMap<String, BTreeMap<String, CanonF64>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonStatistics {
    pub item_statistics: CanonStatTable,
    pub enemy_statistics: CanonStatTable,
    pub dungeon_statistics: CanonStatTable,
    pub slayer_master_statistics: CanonStatTable,
    pub agility_course_statistics: CanonStatTable,
    pub astrology_event_statistics: CanonStatTable,
    pub hunting_animal_statistics: CanonStatTable,
    pub hunting_species_statistics: CanonStatTable,
    pub farming_recipe_statistics: CanonStatTable,
    pub currency_statistics: CanonStatTable,
    pub ranching_animal_statistics: CanonStatTable,
    pub simple_statistics: BTreeMap<String, CanonF64>,
}

fn canonicalize_stat_table(
    table: &HashMap<String, HashMap<String, f64>>,
    gates: Option<&StatTargets>,
) -> CanonStatTable {
    let mut out = CanonStatTable::new();
    for (stat_id, inner) in table {
        let allowed = match gates {
            Some(g) => match g.get(stat_id) {
                Some(targets) => Some(targets),
                None => continue,
            },
            None => None,
        };
        let mut bucket = BTreeMap::new();
        for (target_id, &val) in inner {
            if let Some(allowed_targets) = allowed
                && !allowed_targets.contains(target_id)
            {
                continue;
            }
            bucket.insert(target_id.clone(), CanonF64::from_f64(val));
        }
        // Match `combat/cache.rs::hash_gate_statistics` / `hash_nested_f64_map`:
        // when `gates` is `None` (unfiltered / hunting_species_statistics), empty outer buckets
        // are hashed into the combat RNG seed and MUST be preserved; when `gates` is `Some`,
        // `hash_gate_statistics` skips empty matched buckets via `matches.peek()?`.
        if gates.is_none() || !bucket.is_empty() {
            out.insert(stat_id.clone(), bucket);
        }
    }
    out
}

impl CanonStatistics {
    pub(crate) fn from_profile(catalog: &GameCatalog, profile: &PlayerProfile) -> Self {
        let stat_inputs = if catalog.unmodeled_schema_warnings.is_empty()
            && profile.schema_version == mi2_data::profile::PROFILE_SCHEMA_VERSION
        {
            catalog.acquisition_index.statistic_inputs.as_ref()
        } else {
            None
        };
        let gates = stat_inputs.map(|si| &si.gates);
        let simple_statistics = profile
            .simple_statistics
            .iter()
            .filter(|(k, _)| {
                !stat_inputs.is_some_and(|si| si.unreferenced_activity_timers.contains(*k))
            })
            .map(|(k, &v)| (k.clone(), CanonF64::from_f64(v)))
            .collect();

        Self {
            item_statistics: canonicalize_stat_table(&profile.item_statistics, gates),
            enemy_statistics: canonicalize_stat_table(&profile.enemy_statistics, gates),
            dungeon_statistics: canonicalize_stat_table(&profile.dungeon_statistics, gates),
            slayer_master_statistics: canonicalize_stat_table(
                &profile.slayer_master_statistics,
                gates,
            ),
            agility_course_statistics: canonicalize_stat_table(
                &profile.agility_course_statistics,
                gates,
            ),
            astrology_event_statistics: canonicalize_stat_table(
                &profile.astrology_event_statistics,
                gates,
            ),
            hunting_animal_statistics: canonicalize_stat_table(
                &profile.hunting_animal_statistics,
                gates,
            ),
            // Keep hunting_species_statistics complete including empty buckets (matches combat/cache.rs).
            hunting_species_statistics: canonicalize_stat_table(
                &profile.hunting_species_statistics,
                None,
            ),
            farming_recipe_statistics: canonicalize_stat_table(
                &profile.farming_recipe_statistics,
                gates,
            ),
            currency_statistics: canonicalize_stat_table(&profile.currency_statistics, gates),
            ranching_animal_statistics: canonicalize_stat_table(
                &profile.ranching_animal_statistics,
                gates,
            ),
            simple_statistics,
        }
    }
}

/// Collects every item ID referenced anywhere inside a [`SkillLoadout`].
pub(crate) fn collect_loadout_item_ids(loadout: &SkillLoadout, out: &mut BTreeSet<String>) {
    for id in loadout.equipment.values() {
        out.insert(id.clone());
    }
    for id in loadout.toolbelt.values() {
        out.insert(id.clone());
    }
    for slot in [
        &loadout.food,
        &loadout.potion,
        &loadout.ammo,
        &loadout.trap,
        &loadout.bait,
    ]
    .into_iter()
    .flatten()
    {
        out.insert(slot.item_id.clone());
    }
    for slot in loadout.extra_consumables.values() {
        out.insert(slot.item_id.clone());
    }
}

/// Captures `(bank_qty, consumable_qty, toolbelt_resolved_qty)` for every item in `loadout`.
fn collect_loadout_stocks(
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
) -> BTreeMap<String, (u64, u64, u32)> {
    let mut ids = BTreeSet::new();
    collect_loadout_item_ids(loadout, &mut ids);
    let mut stocks = BTreeMap::new();
    for id in ids {
        let bank = profile.owned_pool.bank_quantity(&id);
        let cons = profile.owned_pool.consumable_quantity(&id);
        let tb = profile.toolbelt_quantity_for_loadout(loadout, &id);
        stocks.insert(id, (bank, cons, tb));
    }
    stocks
}

/// Conservative global environment shared across all rows of a profile scan.
///
/// Includes ALL skill levels (preserving exact map keys), all global modifier sources, quests,
/// discoveries, gate statistics (and complete `hunting_species_statistics`), weather,
/// keep/lock/preferred lists, Farming global-buff loadout + stocks, and Combat equipment.
/// Excludes profile metadata, `mastery_guild_task_progress`, non-gate stats, raw skill XP,
/// unrelated bank/consumable stocks, and unrelated per-skill loadouts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GlobalGameplayEnv {
    pub schema_version: u32,
    pub gamemode: String,
    pub is_demo: bool,
    pub unmodeled_warnings_len: usize,
    pub skill_levels: BTreeMap<String, u32>,
    pub shop_purchases: BTreeMap<String, u32>,
    pub completed_quests: BTreeSet<String>,
    pub claimable_quests: BTreeSet<String>,
    pub active_quest_steps: BTreeMap<String, u32>,
    pub active_quest_step_progress: BTreeMap<String, CanonActiveQuestStepProgress>,
    pub mastery_guild_ranks: BTreeMap<String, BTreeSet<String>>,
    pub mastery_guild_bonuses: BTreeSet<String>,
    pub owned_pets: BTreeSet<String>,
    pub discovered_items: BTreeSet<String>,
    pub equipped_items: BTreeMap<String, u32>,
    pub equipped_toolbelt_items: BTreeMap<String, u32>,
    pub skill_loadouts_empty: bool,
    /// Mirrors `profile.rs:1292`: whether any skill loadout configures toolbelt/potion/extra
    /// consumables (which disables flat `equipped_toolbelt_items` fallback across all skills).
    pub has_any_skill_toolbelts: bool,
    pub farming_loadout: Option<SkillLoadout>,
    pub farming_loadout_stocks: BTreeMap<String, (u64, u64, u32)>,
    pub combat_equipment: BTreeMap<String, String>,
    pub combat_attack_stance: Option<String>,
    pub farming: CanonFarmingState,
    pub unlocked_farming_plots: BTreeSet<String>,
    pub ranching: CanonRanchingState,
    pub unlocked_ranching_lands: BTreeSet<String>,
    pub unlocked_ranching_enclosures: BTreeMap<String, String>,
    pub active_agility_course: Option<String>,
    pub active_agility_path: Option<String>,
    pub agility_shortcuts: BTreeSet<String>,
    pub agility_technique_levels: BTreeMap<String, u32>,
    pub astrology_constellations: BTreeMap<String, CanonAstrologyState>,
    pub active_astrology_bonus_event: Option<ActiveAstrologyBonusEvent>,
    pub active_rare_bonus_events: BTreeMap<String, ActiveRareBonusEvent>,
    pub rare_bonus_timer_ticks: BTreeMap<String, u32>,
    pub thieving_distractions: BTreeSet<String>,
    pub thieving_heist_bonuses: BTreeSet<String>,
    pub hunting_journal_levels: BTreeMap<String, (bool, u32)>,
    pub hunting_unique_rare_species_found: u32,
    pub hunting_unique_collectables_found: u32,
    pub keep_items: BTreeSet<String>,
    pub locked_bank_items: BTreeSet<String>,
    pub preferred_sources: BTreeMap<String, String>,
    pub time_weather: TimeWeatherConfig,
    pub gate_statistics: CanonStatistics,
}

impl GlobalGameplayEnv {
    pub(crate) fn from_profile(catalog: &GameCatalog, profile: &PlayerProfile) -> Self {
        // Keep exact map keys/values (including explicit level-1, 0-count, and empty-set entries)
        // so `combat/cache.rs::hash_env` is 100% invariant whenever `GlobalGameplayEnv` matches.
        let skill_levels = profile
            .skills
            .iter()
            .map(|(k, v)| (k.clone(), v.level))
            .collect();
        let shop_purchases = profile
            .shop_purchases
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        let mastery_guild_ranks = profile
            .mastery_guild_ranks
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let equipped_items = profile
            .equipped_items
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        let equipped_toolbelt_items = profile
            .equipped_toolbelt_items
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        let farming_loadout = profile.skill_loadouts.get("MelvorBase:Farming").cloned();
        let farming_loadout_stocks = farming_loadout
            .as_ref()
            .map(|lo| collect_loadout_stocks(profile, lo))
            .unwrap_or_default();
        let combat_equipment = profile
            .skill_loadouts
            .get("MelvorBase:Combat")
            .map(|lo| lo.equipment.clone())
            .unwrap_or_default();
        let combat_attack_stance = profile
            .skill_loadouts
            .get("MelvorBase:Combat")
            .and_then(|lo| lo.attack_stance.clone());
        let agility_technique_levels = profile
            .agility_techniques
            .iter()
            .map(|(k, v)| (k.clone(), v.level))
            .collect();
        let hunting_journal_levels = profile
            .hunting_journal
            .iter()
            .map(|(k, v)| (k.clone(), (v.discovered, v.journal_level)))
            .collect();

        Self {
            schema_version: profile.schema_version,
            gamemode: profile.gamemode.clone(),
            is_demo: profile.is_demo,
            unmodeled_warnings_len: catalog.unmodeled_schema_warnings.len(),
            skill_levels,
            shop_purchases,
            completed_quests: profile.completed_quests.clone(),
            claimable_quests: profile.claimable_quests.clone(),
            active_quest_steps: profile
                .active_quest_steps
                .iter()
                .map(|(k, &v)| (k.clone(), v))
                .collect(),
            active_quest_step_progress: profile
                .active_quest_step_progress
                .iter()
                .map(|(k, v)| (k.clone(), CanonActiveQuestStepProgress::from(v)))
                .collect(),
            mastery_guild_ranks,
            mastery_guild_bonuses: profile.mastery_guild_bonuses.clone(),
            owned_pets: profile.owned_pets.clone(),
            discovered_items: (*profile.discovered_items).clone(),
            equipped_items,
            equipped_toolbelt_items,
            skill_loadouts_empty: profile.skill_loadouts.is_empty(),
            has_any_skill_toolbelts: profile.has_any_skill_toolbelts(),
            farming_loadout,
            farming_loadout_stocks,
            combat_equipment,
            combat_attack_stance,
            farming: CanonFarmingState::from(&profile.farming),
            unlocked_farming_plots: profile.unlocked_farming_plots.clone(),
            ranching: CanonRanchingState::from(&profile.ranching),
            unlocked_ranching_lands: profile.unlocked_ranching_lands.clone(),
            unlocked_ranching_enclosures: profile
                .unlocked_ranching_enclosures
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            active_agility_course: profile.active_agility_course.clone(),
            active_agility_path: profile.active_agility_path.clone(),
            agility_shortcuts: profile.agility_shortcuts.clone(),
            agility_technique_levels,
            astrology_constellations: profile
                .astrology_constellations
                .iter()
                .map(|(k, v)| (k.clone(), CanonAstrologyState::from(v)))
                .collect(),
            active_astrology_bonus_event: profile.active_astrology_bonus_event.clone(),
            active_rare_bonus_events: profile.active_rare_bonus_events.clone(),
            rare_bonus_timer_ticks: profile.rare_bonus_timer_ticks.clone(),
            thieving_distractions: profile.thieving_distractions.clone(),
            thieving_heist_bonuses: profile.thieving_heist_bonuses.clone(),
            hunting_journal_levels,
            hunting_unique_rare_species_found: profile.hunting_unique_rare_species_found,
            hunting_unique_collectables_found: profile.hunting_unique_collectables_found,
            keep_items: profile.keep_items.clone(),
            locked_bank_items: profile.locked_bank_items.clone(),
            preferred_sources: profile
                .preferred_sources
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            time_weather: profile.time_weather.clone(),
            gate_statistics: CanonStatistics::from_profile(catalog, profile),
        }
    }
}

/// Full effective gameplay delta over [`GlobalGameplayEnv`] for rows whose dependencies are not
/// provably narrow (e.g., crafting chains, passive skills, Hunting, Thieving, paid Agility,
/// Stage-2 Combat).
///
/// Built from `scan_profile` (already sanitized by `sanitize_profile_for_no_bank` when
/// `use_bank_stock == false`), so No Bank rows automatically ignore irrelevant raw bank churn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EffectiveProfileState {
    pub current_hp: Option<CanonF64>,
    pub bank_placeholders: BTreeSet<String>,
    pub hunting_survey_blocked: bool,
    pub hunting_auto_swap: bool,
    pub skill_xps: BTreeMap<String, CanonF64>,
    pub owned_items: BTreeSet<String>,
    /// Complete currency map including explicit zero entries (GP alias resolution uses key presence!).
    pub currencies: BTreeMap<String, i64>,
    pub bank_quantities: BTreeMap<String, u64>,
    pub consumable_quantities: BTreeMap<String, u64>,
    pub skill_loadouts: BTreeMap<String, SkillLoadout>,
    pub woodcutting_overgrowth: OvergrowthStacks,
    pub hunting_journal_xps: BTreeMap<String, CanonF64>,
    pub hunting_selected_animal: Option<String>,
    pub hunting_animal_configs: BTreeMap<String, HuntingAnimalConfig>,
    pub agility_technique_xps: BTreeMap<String, CanonF64>,
    pub slayer_preferences: SlayerPreferences,
    pub slayer_current_task_extended: BTreeSet<String>,
    pub schedule: Option<(CanonAfkSchedule, Option<CanonF64>)>,
}

impl EffectiveProfileState {
    pub(crate) fn from_scan_profile(
        scan_profile: &PlayerProfile,
        schedule_opt: Option<(&AfkSchedule, Option<f64>)>,
    ) -> Self {
        let skill_xps = scan_profile
            .skills
            .iter()
            .filter_map(|(k, v)| (v.xp != 0.0).then_some((k.clone(), CanonF64::from_f64(v.xp))))
            .collect();
        // Preserve ALL currency keys including explicit `0` (GP alias lookup checks key presence).
        let currencies = scan_profile
            .owned_pool
            .currencies
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        let bank_quantities = scan_profile
            .owned_pool
            .bank_quantities
            .iter()
            .filter_map(|(k, &v)| (v > 0).then_some((k.clone(), v)))
            .collect();
        let consumable_quantities = scan_profile
            .owned_pool
            .consumable_quantities
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        let hunting_journal_xps = scan_profile
            .hunting_journal
            .iter()
            .filter_map(|(k, v)| {
                (v.journal_xp != 0.0).then_some((k.clone(), CanonF64::from_f64(v.journal_xp)))
            })
            .collect();
        let agility_technique_xps = scan_profile
            .agility_techniques
            .iter()
            .filter_map(|(k, v)| (v.xp != 0.0).then_some((k.clone(), CanonF64::from_f64(v.xp))))
            .collect();

        Self {
            current_hp: scan_profile.current_hp.map(CanonF64::from_f64),
            bank_placeholders: (*scan_profile.bank_placeholders).clone(),
            hunting_survey_blocked: scan_profile.hunting_survey_blocked,
            hunting_auto_swap: scan_profile.hunting_auto_swap,
            skill_xps,
            owned_items: (*scan_profile.owned_pool.owned_items).clone(),
            currencies,
            bank_quantities,
            consumable_quantities,
            skill_loadouts: scan_profile.skill_loadouts.clone(),
            woodcutting_overgrowth: scan_profile.woodcutting_overgrowth.clone(),
            hunting_journal_xps,
            hunting_selected_animal: scan_profile.hunting_selected_animal.clone(),
            hunting_animal_configs: scan_profile.hunting_animal_configs.clone(),
            agility_technique_xps,
            slayer_preferences: scan_profile.slayer_preferences.clone(),
            slayer_current_task_extended: scan_profile.slayer_current_task_extended.clone(),
            schedule: schedule_opt
                .map(|(sched, cap)| (CanonAfkSchedule::from(sched), cap.map(CanonF64::from_f64))),
        }
    }
}

/// Narrow, statically-proven dependency scope for pure zero-input single-skill actions
/// (`Mining`, `Woodcutting`, `Fishing`, `Astrology`, and zero-entry-cost `Agility`) with no
/// non-combat `SelfSustain` consumables and no required toolbelt access consumables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DirectSkillDep {
    pub skill_xp: Option<CanonF64>,
    pub has_explicit_skill_loadout: bool,
    pub effective_loadout: SkillLoadout,
    pub loadout_stocks: BTreeMap<String, (u64, u64, u32)>,
    pub baseline_loadout: Option<SkillLoadout>,
    pub baseline_loadout_stocks: BTreeMap<String, (u64, u64, u32)>,
    pub woodcutting_overgrowth: Option<OvergrowthStacks>,
    pub agility_technique_xps: Option<BTreeMap<String, CanonF64>>,
    pub agility_current_hp: Option<CanonF64>,
    pub fishing_priority_unlocked: Option<bool>,
    pub schedule: Option<(CanonAfkSchedule, Option<CanonF64>)>,
}

/// Checks only non-combat consumable slots (`food`, `potion`, `ammo`, `trap`, `bait`,
/// `extra_consumables`), ignoring combat-only `rune_depletion_mode` / `prayer_depletion_mode`
/// which `sanitize_profile_for_no_bank` promotes on non-combat loadouts.
fn non_combat_loadout_has_self_sustain(loadout: &SkillLoadout) -> bool {
    for slot in [
        &loadout.food,
        &loadout.potion,
        &loadout.ammo,
        &loadout.trap,
        &loadout.bait,
    ]
    .into_iter()
    .flatten()
    {
        if slot.enabled && slot.depletion_mode == DepletionMode::SelfSustain {
            return true;
        }
    }
    loadout
        .extra_consumables
        .values()
        .any(|s| s.enabled && s.depletion_mode == DepletionMode::SelfSustain)
}

fn requirements_touch_external_loadout_or_unknown(
    reqs: &[Requirement],
    own_skill_id: &str,
) -> bool {
    reqs.iter().any(|r| match &r.kind {
        RequirementKind::EquipmentItemEquipped { .. }
        | RequirementKind::CharacterUsingCombatStyle { .. }
        | RequirementKind::Unknown { .. } => true,
        RequirementKind::ToolbeltItemEquipped { skill_id, .. } => skill_id != own_skill_id,
        _ => false,
    })
}

/// Checks whether shared modifier/slot unlock registries evaluated by `stats.rs` (slot unlocks,
/// prayers & prayer slots, agility technique unlocks, derived mastery guild bonuses, thieving
/// bonuses, or configured loadout items) reference an external skill's toolbelt, equipment,
/// combat style, or unknown requirement.
fn catalog_has_external_shared_modifier_reqs(
    catalog: &GameCatalog,
    scan_profile: &PlayerProfile,
    own_skill_id: &str,
    effective_loadout: &SkillLoadout,
) -> bool {
    let touches =
        |reqs: &[Requirement]| requirements_touch_external_loadout_or_unknown(reqs, own_skill_id);
    if catalog
        .equipment_slots
        .values()
        .any(|s| touches(&s.unlock_requirements))
        || catalog
            .toolbelt_slots
            .values()
            .any(|s| touches(&s.unlock_requirements))
        || catalog
            .prayer_slots
            .values()
            .any(|s| touches(&s.unlock_requirements))
        || catalog
            .prayers
            .values()
            .any(|p| touches(&p.unlock_requirements))
        || catalog
            .agility_techniques
            .values()
            .any(|t| touches(&t.unlock_requirements))
        || catalog
            .mastery_guild_bonuses
            .values()
            .any(|b| touches(&b.requirements))
        || catalog
            .thieving_distractions
            .values()
            .any(|d| touches(&d.requirements))
        || catalog
            .thieving_heist_bonuses
            .values()
            .any(|h| touches(&h.requirements))
    {
        return true;
    }
    let loadout_touches = |lo: &SkillLoadout| {
        lo.equipment
            .values()
            .chain(lo.toolbelt.values())
            .chain(lo.potion.iter().map(|c| &c.item_id))
            .chain(lo.extra_consumables.values().map(|c| &c.item_id))
            .any(|item_id| {
                catalog.items.get(item_id).is_some_and(|it| {
                    it.capabilities
                        .equipment
                        .as_ref()
                        .is_some_and(|e| touches(&e.requirements))
                        || it
                            .capabilities
                            .toolbelt
                            .as_ref()
                            .is_some_and(|t| touches(&t.requirements))
                })
            })
    };
    if loadout_touches(effective_loadout) {
        return true;
    }
    if let Some(farm_lo) = scan_profile.skill_loadouts.get("MelvorBase:Farming")
        && loadout_touches(farm_lo)
    {
        return true;
    }
    false
}

/// Attempts to build a provably closed [`DirectSkillDep`] for `cand`.
/// Returns `None` whenever the target could touch other skills, crafting inputs, paid entry
/// costs (e.g. Agility Arenas), currencies, access consumables, external Astrology event
/// requirements, or unmodeled schema rules — forcing safe fallback to `EffectiveProfile`.
pub(crate) fn try_build_direct_skill_dep(
    catalog: &GameCatalog,
    scan_profile: &PlayerProfile,
    cand: &RankingCandidate,
    options: RankingSimOptions,
    use_schedule: bool,
    eval_schedule: &AfkSchedule,
    owned: Option<&(SkillLoadout, usize)>,
) -> Option<DirectSkillDep> {
    if !catalog.unmodeled_schema_warnings.is_empty()
        || scan_profile.schema_version != mi2_data::profile::PROFILE_SCHEMA_VERSION
    {
        return None;
    }
    let ChainTarget::SkillAction(action_target) = &cand.target else {
        return None;
    };
    // Only single-skill candidates whose skill_id matches the action's own skill.
    if cand.skill_id != action_target.skill_id() {
        return None;
    }

    let root_touches =
        |reqs: &[Requirement]| requirements_touch_external_loadout_or_unknown(reqs, &cand.skill_id);

    match action_target {
        SkillActionTarget::Mining { recipe_id } => {
            let r = catalog.mining_recipes.get(recipe_id)?;
            if root_touches(&catalog.effective_mining_recipe_requirements(r)) {
                return None;
            }
        }
        SkillActionTarget::Woodcutting { recipe_id } => {
            let r = catalog.woodcutting_recipes.get(recipe_id)?;
            if root_touches(&catalog.effective_woodcutting_recipe_requirements(r)) {
                return None;
            }
        }
        SkillActionTarget::Fishing { recipe_id, .. } => {
            let r = catalog.fishing_recipes.get(recipe_id)?;
            if root_touches(&catalog.effective_fishing_recipe_requirements(r)) {
                return None;
            }
            if let Some(loc) = catalog.fishing_locations.get(&r.location)
                && root_touches(&loc.priority_requirements)
            {
                return None;
            }
        }
        SkillActionTarget::Agility { course_id, .. } => {
            // Paid Agility courses (e.g. Arena1-4 charging Arena Entry Tickets) have positive
            // item/currency entry costs resolved as supply inputs in `chain.rs` and `schedule.rs`.
            let course = catalog.agility_courses.get(course_id)?;
            if root_touches(&catalog.effective_agility_course_requirements(course)) {
                return None;
            }
            if let Some(cost) = &course.entry_cost
                && (cost.items.iter().any(|iq| iq.quantity > 0)
                    || cost.currencies.iter().any(|cq| cq.quantity > 0))
            {
                return None;
            }
        }
        SkillActionTarget::Astrology { constellation_id } => {
            let c = catalog.astrology_constellations.get(constellation_id)?;
            if root_touches(&catalog.effective_astrology_constellation_requirements(c))
                || root_touches(&c.secondary_requirements)
            {
                return None;
            }
            // Astrology observation/item/bonus/table events evaluate their own requirements
            // independently of the root candidate (`astrology.rs:133, 146, 184, 218`). Reject
            // narrow reuse if any event in any of the 4 registries references an external
            // skill's toolbelt, equipped item, combat style, or unknown requirement.
            let astro_touches = |reqs: &[Requirement]| {
                requirements_touch_external_loadout_or_unknown(reqs, "MelvorBase:Astrology")
            };
            let has_external_event_req = catalog
                .astrology_observation_events
                .values()
                .any(|ev| astro_touches(&ev.requirements))
                || catalog
                    .astrology_item_events
                    .values()
                    .any(|ev| astro_touches(&ev.requirements))
                || catalog
                    .astrology_bonuses_events
                    .values()
                    .any(|ev| astro_touches(&ev.requirements))
                || catalog
                    .astrology_table_events
                    .values()
                    .any(|ev| astro_touches(&ev.requirements));
            if has_external_event_req {
                return None;
            }
        }
        _ => return None,
    }

    let baseline_loadout = scan_profile.loadout_for_skill(&cand.skill_id);
    let effective_loadout = owned
        .map(|(lo, _)| lo.clone())
        .unwrap_or_else(|| baseline_loadout.clone());

    let validate_loadout = |lo: &SkillLoadout| -> bool {
        if non_combat_loadout_has_self_sustain(lo) {
            return false;
        }
        if catalog_has_external_shared_modifier_reqs(catalog, scan_profile, &cand.skill_id, lo) {
            return false;
        }
        // Any required toolbelt access consumable can trigger supply-chain resolution or funding.
        if !skill_required_access_consumables(catalog, scan_profile, lo, action_target, false)
            .is_empty()
        {
            return false;
        }
        // Schedule-aware Agility with Deplete food sets `enforce_ingredient_stock: true` (enabling
        // `BankCapacity`), so fall back to `EffectiveProfile` whenever bank free slots could be tight.
        if use_schedule
            && matches!(action_target, SkillActionTarget::Agility { .. })
            && lo
                .food
                .as_ref()
                .is_some_and(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
            && crate::stats::BankCapacity::new(catalog, scan_profile).free_slots() < 64
        {
            return false;
        }
        true
    };

    if !validate_loadout(&effective_loadout) {
        return None;
    }

    let (baseline_loadout, baseline_loadout_stocks) =
        if owned.is_some() && baseline_loadout != effective_loadout {
            if !validate_loadout(&baseline_loadout) {
                return None;
            }
            let stocks = collect_loadout_stocks(scan_profile, &baseline_loadout);
            (Some(baseline_loadout), stocks)
        } else {
            (None, BTreeMap::new())
        };

    let skill_xp = if options.dynamic_leveling {
        let xp = scan_profile
            .skills
            .get(&cand.skill_id)
            .map_or(0.0, |s| s.xp);
        Some(CanonF64::from_f64(xp))
    } else {
        None
    };

    let loadout_stocks = collect_loadout_stocks(scan_profile, &effective_loadout);

    let woodcutting_overgrowth = matches!(action_target, SkillActionTarget::Woodcutting { .. })
        .then(|| scan_profile.woodcutting_overgrowth.clone());

    let agility_technique_xps = (matches!(action_target, SkillActionTarget::Agility { .. })
        && options.dynamic_leveling)
        .then(|| {
            scan_profile
                .agility_techniques
                .iter()
                .filter_map(|(k, v)| (v.xp != 0.0).then_some((k.clone(), CanonF64::from_f64(v.xp))))
                .collect()
        });

    let agility_current_hp = matches!(action_target, SkillActionTarget::Agility { .. })
        .then(|| scan_profile.current_hp.map(CanonF64::from_f64))
        .flatten();

    let fishing_priority_unlocked = match action_target {
        SkillActionTarget::Fishing {
            recipe_id,
            priority_product_id: None,
        } => {
            let unlocked = catalog
                .fishing_recipes
                .get(recipe_id)
                .and_then(|r| catalog.fishing_locations.get(&r.location))
                .is_none_or(|loc| {
                    loc.priority_requirements.is_empty()
                        || evaluate_requirements(&loc.priority_requirements, scan_profile, catalog)
                            .is_unlocked()
                });
            Some(unlocked)
        }
        _ => None,
    };

    let schedule = use_schedule.then(|| {
        (
            CanonAfkSchedule::from(eval_schedule),
            scan_profile.offline_cap_hours.map(CanonF64::from_f64),
        )
    });

    Some(DirectSkillDep {
        skill_xp,
        has_explicit_skill_loadout: scan_profile.skill_loadouts.contains_key(&cand.skill_id),
        effective_loadout,
        loadout_stocks,
        baseline_loadout,
        baseline_loadout_stocks,
        woodcutting_overgrowth,
        agility_technique_xps,
        agility_current_hp,
        fishing_priority_unlocked,
        schedule,
    })
}

/// Owned canonical mirror of [`OwnedCombatPreset`] for exact equality & serialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CanonOwnedCombatPreset {
    pub style_label: String,
    pub is_equipped_baseline: bool,
    pub loadout: SkillLoadout,
    pub swaps: usize,
}

impl From<&OwnedCombatPreset> for CanonOwnedCombatPreset {
    fn from(p: &OwnedCombatPreset) -> Self {
        Self {
            style_label: p.style_label.to_owned(),
            is_equipped_baseline: p.is_equipped_baseline,
            loadout: p.loadout.clone(),
            swaps: p.swaps,
        }
    }
}

fn collect_drop_pool_item_ids<'a>(pool: &'a mi2_data::DropPool, out: &mut BTreeSet<&'a str>) {
    for fi in &pool.fixed_items {
        out.insert(fi.item_id.as_str());
    }
    for dt in &pool.item_tables {
        for row in &dt.table {
            out.insert(row.item_id.as_str());
        }
    }
}

/// Dependency scope for Stage-1 Combat screening (`screen_combat_candidate`, FrozenSnapshot).
///
/// Independent of all skill XP (Stage-1 runs `FrozenSnapshot`), AFK schedule, and unrelated
/// non-combat bank items, while capturing:
/// - exact combat presets, `current_hp`, all skill loadouts & slayer preferences (required by
///   `ReachableSourceCache` renewable-supply traversal across Thieving/Farming/Combat/etc.),
/// - woodcutting overgrowth & hunting state (`hunting_survey_blocked`, `hunting_auto_swap`,
///   `hunting_selected_animal`, `hunting_animal_configs`),
/// - complete currencies map (preserving explicit zeros), owned items, resolved stocks for
///   every item referenced in any loadout plus every catalog spell & imbuement rune, and
///   bank slot/placeholder state whenever bank free slots could constrain combat drops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CombatScreenDep {
    pub current_hp: Option<CanonF64>,
    pub hunting_survey_blocked: bool,
    pub hunting_auto_swap: bool,
    pub presets: Vec<CanonOwnedCombatPreset>,
    pub skill_loadouts: BTreeMap<String, SkillLoadout>,
    pub slayer_preferences: SlayerPreferences,
    pub slayer_current_task_extended: BTreeSet<String>,
    pub woodcutting_overgrowth: OvergrowthStacks,
    pub hunting_selected_animal: Option<String>,
    pub hunting_animal_configs: BTreeMap<String, HuntingAnimalConfig>,
    pub currencies: BTreeMap<String, i64>,
    pub owned_items: BTreeSet<String>,
    pub tracked_item_stocks: BTreeMap<String, (u64, u64)>,
    pub skill_toolbelts_resolved: BTreeMap<String, BTreeMap<String, (String, u32)>>,
    pub crowded_bank_state: Option<(usize, BTreeSet<String>, BTreeSet<String>)>,
}

impl CombatScreenDep {
    pub(crate) fn from_scan_profile(
        catalog: &GameCatalog,
        scan_profile: &PlayerProfile,
        presets: &[OwnedCombatPreset],
    ) -> Self {
        let mut referenced_items = BTreeSet::new();
        for p in presets {
            collect_loadout_item_ids(&p.loadout, &mut referenced_items);
        }
        for lo in scan_profile.skill_loadouts.values() {
            collect_loadout_item_ids(lo, &mut referenced_items);
        }
        for lo in scan_profile.slayer_preferences.enemy_loadouts.values() {
            collect_loadout_item_ids(lo, &mut referenced_items);
        }
        // Include every catalog spell & imbuement rune (`combat/tick.rs:7168` checks actual rune
        // balances before attacking; mirrors `chain/probes.rs:285`).
        for cost in catalog
            .magic_spells
            .values()
            .flat_map(|s| &s.rune_costs)
            .chain(catalog.imbuements.values().flat_map(|s| &s.rune_costs))
        {
            referenced_items.insert(cost.item_id.clone());
        }

        let mut tracked_item_stocks = BTreeMap::new();
        for id in &referenced_items {
            let b = scan_profile.owned_pool.bank_quantity(id);
            let c = scan_profile.owned_pool.consumable_quantity(id);
            if b > 0
                || c > 0
                || scan_profile
                    .owned_pool
                    .consumable_quantities
                    .contains_key(id)
            {
                tracked_item_stocks.insert(id.clone(), (b, c));
            }
        }

        let mut max_target_drops = 1usize;
        let mut all_combat_drops: BTreeSet<&str> = BTreeSet::new();
        for enemy in catalog.enemies.values() {
            let mut per_enemy = BTreeSet::new();
            collect_drop_pool_item_ids(&enemy.drops, &mut per_enemy);
            max_target_drops = max_target_drops.max(per_enemy.len());
            all_combat_drops.extend(per_enemy);
        }
        for dungeon in catalog.dungeons.values() {
            let mut per_dungeon = BTreeSet::new();
            collect_drop_pool_item_ids(&dungeon.rewards, &mut per_dungeon);
            max_target_drops = max_target_drops.max(per_dungeon.len());
            all_combat_drops.extend(per_dungeon);
        }
        for master in catalog.slayer_masters.values() {
            let mut per_master = BTreeSet::new();
            for aid in &master.areas {
                if let Some(area) = catalog.combat_areas.get(aid) {
                    for eid in &area.enemies {
                        if let Some(enemy) = catalog.enemies.get(eid) {
                            collect_drop_pool_item_ids(&enemy.drops, &mut per_master);
                        }
                    }
                }
            }
            max_target_drops = max_target_drops.max(per_master.len());
        }
        let free_slots = crate::stats::BankCapacity::new(catalog, scan_profile).free_slots();
        let crowded_bank_state = if free_slots < max_target_drops {
            let occupied: BTreeSet<String> = all_combat_drops
                .into_iter()
                .chain(referenced_items.iter().map(String::as_str))
                .filter(|&id| {
                    scan_profile.owned_pool.bank_quantity(id) > 0
                        || scan_profile.bank_placeholders.contains(id)
                })
                .map(str::to_owned)
                .collect();
            let tracked_placeholders: BTreeSet<String> = referenced_items
                .iter()
                .filter(|id| scan_profile.bank_placeholders.contains(id.as_str()))
                .cloned()
                .collect();
            Some((free_slots, occupied, tracked_placeholders))
        } else {
            None
        };

        let mut skill_toolbelts_resolved = BTreeMap::new();
        for (skill_id, lo) in &scan_profile.skill_loadouts {
            if lo.toolbelt.is_empty() {
                continue;
            }
            let resolved: BTreeMap<String, (String, u32)> = lo
                .toolbelt
                .iter()
                .map(|(slot_id, item_id)| {
                    let qty = scan_profile.toolbelt_quantity_for_loadout(lo, item_id);
                    (slot_id.clone(), (item_id.clone(), qty))
                })
                .collect();
            skill_toolbelts_resolved.insert(skill_id.clone(), resolved);
        }

        // Preserve ALL currency keys including explicit `0` (GP alias resolution uses key presence).
        let currencies = scan_profile
            .owned_pool
            .currencies
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();

        Self {
            current_hp: scan_profile.current_hp.map(CanonF64::from_f64),
            hunting_survey_blocked: scan_profile.hunting_survey_blocked,
            hunting_auto_swap: scan_profile.hunting_auto_swap,
            presets: presets.iter().map(CanonOwnedCombatPreset::from).collect(),
            skill_loadouts: scan_profile.skill_loadouts.clone(),
            slayer_preferences: scan_profile.slayer_preferences.clone(),
            slayer_current_task_extended: scan_profile.slayer_current_task_extended.clone(),
            woodcutting_overgrowth: scan_profile.woodcutting_overgrowth.clone(),
            hunting_selected_animal: scan_profile.hunting_selected_animal.clone(),
            hunting_animal_configs: scan_profile.hunting_animal_configs.clone(),
            currencies,
            owned_items: (*scan_profile.owned_pool.owned_items).clone(),
            tracked_item_stocks,
            skill_toolbelts_resolved,
            crowded_bank_state,
        }
    }
}

/// Serialized row dependency scope stored in disk snapshots (interned indices).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PersistedRowDep {
    DirectSkill(Box<DirectSkillDep>),
    EffectiveProfile(u32),
}

/// Compact dependency tables used exclusively during disk serialization/deserialization.
/// In-memory rows hold reference-counted `Arc<T>` handles directly so evicted/cancelled
/// profiles reclaim memory immediately with zero unbounded table growth.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct DepTables {
    pub global_envs: Vec<GlobalGameplayEnv>,
    pub effective_profiles: Vec<EffectiveProfileState>,
    pub combat_screen_deps: Vec<CombatScreenDep>,
}

impl DepTables {
    pub(crate) fn intern_global_env(&mut self, env: &GlobalGameplayEnv) -> u32 {
        if let Some(idx) = self.global_envs.iter().position(|e| e == env) {
            return idx as u32;
        }
        let idx = self.global_envs.len() as u32;
        self.global_envs.push(env.clone());
        idx
    }

    pub(crate) fn intern_effective_profile(&mut self, eff: &EffectiveProfileState) -> u32 {
        if let Some(idx) = self.effective_profiles.iter().position(|e| e == eff) {
            return idx as u32;
        }
        let idx = self.effective_profiles.len() as u32;
        self.effective_profiles.push(eff.clone());
        idx
    }

    pub(crate) fn intern_combat_screen_dep(&mut self, dep: &CombatScreenDep) -> u32 {
        if let Some(idx) = self.combat_screen_deps.iter().position(|e| e == dep) {
            return idx as u32;
        }
        let idx = self.combat_screen_deps.len() as u32;
        self.combat_screen_deps.push(dep.clone());
        idx
    }
}
