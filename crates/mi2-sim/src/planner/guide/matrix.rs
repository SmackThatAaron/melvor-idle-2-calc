//! Builds the synergy-aware macro activity matrix for multi-skill leveling guides.
//!
//! Responsibilities:
//! 1. Compute piecewise level epochs per skill anchored at live catalog unlock boundaries.
//! 2. Discover Pareto-distinct loadout variants (Best Owned + Byproduct/Synergy tools such
//!    as Essence Pickaxe, BarItemChance, StoneItemChance, extra-drop/preservation tools).
//! 3. Probe active skill actions, concurrent passive actions (Farming, Ranching, Grain Mill),
//!    safe Combat/Slayer encounters, shop item buys, openables, item upgrades, and bone burying
//!    in parallel using Rayon.
//! 4. Prune strictly dominated columns while preserving every unique byproduct stream.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::availability::DISABLED_EQUIPMENT_SLOTS;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::{MAX_LIVE_SKILL_LEVEL, RequirementKind, evaluate_requirements};
use mi2_data::{GameCatalog, Item, ModifierBundle};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;

use crate::chain::{ChainTarget, item_sell_price_gp};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, SlayerStopCondition,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
};
use crate::mastery::supplies::hunting_setups;
use crate::optimizer::{equip_item_safely, equip_toolbelt_safely};
use crate::passive::{
    PassiveDemand, PassiveSlotRef, PassiveTarget, passive_rate_horizon, simulate_passive_goal_at,
    training_slots,
};
use crate::planner::upgrades;
use crate::runner::{SimJobToken, SimRunner};
use crate::schedule::effective_offline_cap_hours;
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};

const MATRIX_SEED: u64 = 0x4755_4944_4500_0001;
const PROBE_ACTIONS: u64 = 24;
const MAX_EPOCHS_PER_SKILL: usize = 8;
const GOLD: &str = "MelvorBase:GoldPieces";
const COMBAT: &str = "MelvorBase:Combat";
const SLAYER: &str = "MelvorBase:Slayer";

fn canonical_currency_id(id: &str) -> String {
    if crate::chain::is_gp_currency(id) {
        GOLD.to_string()
    } else {
        id.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PassiveLane {
    Farming,
    Ranching,
    GrainMill,
}

impl PassiveLane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Farming => "Farming",
            Self::Ranching => "Ranching",
            Self::GrainMill => "GrainMill",
        }
    }
}

/// Concrete passive capacity partition key so Farming categories, compatible Ranching
/// enclosure families, and the Grain Mill never pool incompatible slot capacity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PassiveSlotBucket {
    FarmingCategory(String),
    RanchingFamily(String),
    GrainMill,
}

impl PassiveSlotBucket {
    pub fn lane(&self) -> PassiveLane {
        match self {
            Self::FarmingCategory(_) => PassiveLane::Farming,
            Self::RanchingFamily(_) => PassiveLane::Ranching,
            Self::GrainMill => PassiveLane::GrainMill,
        }
    }
}

/// Resolve the concrete [`PassiveSlotBucket`] for a [`PassiveTarget`].
pub fn passive_target_bucket(
    catalog: &GameCatalog,
    target: &PassiveTarget,
) -> Option<PassiveSlotBucket> {
    match target {
        PassiveTarget::Farming { recipe_id } => catalog
            .farming_recipes
            .get(recipe_id)
            .map(|r| PassiveSlotBucket::FarmingCategory(r.category.clone())),
        PassiveTarget::Ranching { animal_id, .. } => {
            crate::planner::ranch::animal_enclosure_family_id(catalog, animal_id)
                .map(PassiveSlotBucket::RanchingFamily)
        }
        PassiveTarget::GrainMill { .. } => Some(PassiveSlotBucket::GrainMill),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ActivityKind {
    #[default]
    Active,
    Passive(PassiveLane),
    Instant,
}

#[derive(Clone, Debug, Default)]
pub struct EpochSpec {
    pub skill_id: String,
    pub idx: usize,
    pub start_level: u32,
    pub end_level: u32,
    pub start_xp: f64,
    pub end_xp: f64,
    pub delta_xp: f64,
}

/// Execution handle enabling Stage 2/3 to replay an LP column on the real `Ledger`.
#[derive(Clone, Debug, Default)]
pub enum ColumnAction {
    #[default]
    None,
    Skill {
        target: SkillActionTarget,
        loadout: SkillLoadout,
        variant_label: String,
    },
    Passive {
        target: PassiveTarget,
        loadout: SkillLoadout,
    },
    Combat {
        target: CombatTarget,
        loadout: Option<SkillLoadout>,
        stance_skill: String,
    },
    ShopBuy {
        purchase_id: String,
    },
    Openable {
        item_id: String,
    },
    Bury {
        item_id: String,
    },
    ItemUpgrade {
        upgrade_id: String,
    },
}

/// One column in the macro LP: represents 1 hour of active work, 1 slot-hour of passive work,
/// or 1 execution of an instant conversion.
#[derive(Clone, Debug, Default)]
pub struct ActivityColumn {
    pub id: String,
    pub label: String,
    pub primary_skill_id: Option<String>,
    pub epoch_idx: usize,
    pub min_level_required: u32,
    pub kind: ActivityKind,
    pub passive_bucket: Option<PassiveSlotBucket>,
    pub action: ColumnAction,
    /// Per-hour (or per-exec for Instant) XP gained by skill.
    pub xp_per_unit: BTreeMap<String, f64>,
    /// Per-hour (or per-exec) outputs including ALL byproducts/side drops.
    pub outputs_per_unit: BTreeMap<String, f64>,
    /// Per-hour (or per-exec) consumed ingredients & consumables.
    pub inputs_per_unit: BTreeMap<String, f64>,
    /// Per-hour (or per-exec) net currency change (`gained - spent`).
    pub currency_net_per_unit: BTreeMap<String, f64>,
    /// Scaling factor for `Instant` columns to keep LP coefficients well-conditioned.
    pub instant_unit_scale: f64,
    /// Optional unlock ID required to enable this column (e.g., an unowned synergy tool
    /// like Essence Pickaxe or a locked shop purchase/enclosure).
    pub requires_unlock_id: Option<String>,
    /// Optional tag describing the synergy/variant (e.g. `"Essence Pickaxe"`).
    pub synergy_tag: Option<String>,
}

/// Complete macro activity matrix ready for `lp::solve_macro_lp`.
#[derive(Clone, Debug, Default)]
pub struct ActivityMatrix {
    pub target_levels: BTreeMap<String, u32>,
    pub starting_levels: BTreeMap<String, u32>,
    pub starting_xp: BTreeMap<String, f64>,
    pub starting_bank: BTreeMap<String, f64>,
    pub starting_currencies: BTreeMap<String, f64>,
    pub item_sell_prices_gp: BTreeMap<String, f64>,
    pub skill_epochs: BTreeMap<String, Vec<EpochSpec>>,
    pub columns: Vec<ActivityColumn>,
    pub passive_lane_slots: BTreeMap<PassiveLane, f64>,
    pub passive_bucket_slots: BTreeMap<PassiveSlotBucket, f64>,
    pub active_schedule_efficiency: f64,
    pub allow_sell_surplus: bool,
    pub use_bank_stock: bool,
}

/// Normalize requested targets: empty map means all live catalog skills -> 99.
/// Skips any skill excluded by `excluded_skills` (including `"Combat"` / short-name aliases).
pub fn normalize_targets(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    requested: &BTreeMap<String, u32>,
    excluded_skills: &BTreeSet<String>,
) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    if requested.is_empty() {
        for skill_id in catalog.skills.keys() {
            if upgrades::excludes_training(catalog, excluded_skills, skill_id) {
                continue;
            }
            if profile.skill_level(skill_id) < MAX_LIVE_SKILL_LEVEL {
                out.insert(skill_id.clone(), MAX_LIVE_SKILL_LEVEL);
            }
        }
        return out;
    }
    for (skill_id, &lvl) in requested {
        if !catalog.skills.contains_key(skill_id)
            || upgrades::excludes_training(catalog, excluded_skills, skill_id)
        {
            continue;
        }
        let clamped = lvl.clamp(1, MAX_LIVE_SKILL_LEVEL);
        if profile.skill_level(skill_id) < clamped {
            out.insert(skill_id.clone(), clamped);
        }
    }
    out
}

fn schedule_active_efficiency(profile: &PlayerProfile) -> f64 {
    if profile.afk_schedule.is_continuous() {
        return 1.0;
    }
    let blocks = profile.afk_schedule.block_hours();
    let cycle: f64 = blocks.iter().sum();
    if !cycle.is_finite() || cycle <= 1e-9 {
        return 1.0;
    }
    let cap = effective_offline_cap_hours(&profile.afk_schedule, profile);
    let active: f64 = blocks.iter().map(|&b| cap.map_or(b, |c| b.min(c))).sum();
    (active / cycle).clamp(0.05, 1.0)
}

/// Count currently usable passive slots partitioned by concrete Farming category,
/// compatible Ranching enclosure family, and Grain Mill unlock status, honoring legacy
/// unlock mirrors (`is_farming_plot_unlocked`, `built_enclosures`) and `displace_global_buffs`.
pub fn count_passive_bucket_slots(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> BTreeMap<PassiveSlotBucket, f64> {
    let mut buckets: BTreeMap<PassiveSlotBucket, f64> = BTreeMap::new();

    let allow_farm = profile.farming.displace_global_buffs;
    for (plot_id, plot) in &catalog.farming_plots {
        if plot.category == "MelvorBase:Distillery" {
            continue;
        }
        if !profile.is_farming_plot_unlocked(plot_id) {
            continue;
        }
        if !allow_farm
            && crate::passive::detect_farming_plot_global_buff(catalog, profile, plot_id).is_some()
        {
            continue;
        }
        *buckets
            .entry(PassiveSlotBucket::FarmingCategory(plot.category.clone()))
            .or_default() += 1.0;
    }

    let allow_ranch = profile.ranching.displace_global_buffs;
    for (land_id, enc, _assignment) in crate::passive::built_enclosures(catalog, profile) {
        if !allow_ranch
            && !crate::passive::detect_ranching_land_global_buffs(catalog, profile, &land_id)
                .is_empty()
        {
            continue;
        }
        let family = crate::planner::ranch::enclosure_family_id(catalog, &enc.id);
        *buckets
            .entry(PassiveSlotBucket::RanchingFamily(family))
            .or_default() += 1.0;
    }

    let mill_slots = if catalog.grain_mills.is_empty()
        || catalog
            .grain_mills
            .values()
            .any(|mill| evaluate_requirements(&mill.requirements, profile, catalog).is_unlocked())
    {
        1.0
    } else {
        0.0
    };
    buckets.insert(PassiveSlotBucket::GrainMill, mill_slots);

    buckets
}

/// Count currently usable passive slots per lane (sum of compatible buckets per lane).
pub fn count_passive_lane_slots(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> BTreeMap<PassiveLane, f64> {
    let buckets = count_passive_bucket_slots(catalog, profile);
    let mut slots = BTreeMap::from([
        (PassiveLane::Farming, 0.0),
        (PassiveLane::Ranching, 0.0),
        (PassiveLane::GrainMill, 0.0),
    ]);
    for (bucket, count) in buckets {
        *slots.entry(bucket.lane()).or_default() += count;
    }
    slots
}

/// Compute piecewise level epochs for each skill in `catalog`.
fn build_skill_epochs(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    targets: &BTreeMap<String, u32>,
) -> BTreeMap<String, Vec<EpochSpec>> {
    // Collect level breakpoints per skill from all recipes, equipment, toolbelt, constellations.
    let mut raw_breaks: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut add_reqs = |reqs: &[mi2_data::requirements::Requirement]| {
        for r in reqs {
            if let RequirementKind::Level { skill_id, level } = &r.kind
                && *level > 1
                && *level <= MAX_LIVE_SKILL_LEVEL
            {
                raw_breaks
                    .entry(skill_id.clone())
                    .or_default()
                    .insert(*level);
            }
        }
    };

    for r in catalog.woodcutting_recipes.values() {
        add_reqs(&catalog.effective_woodcutting_recipe_requirements(r));
    }
    for r in catalog.mining_recipes.values() {
        add_reqs(&catalog.effective_mining_recipe_requirements(r));
    }
    for r in catalog.fishing_recipes.values() {
        add_reqs(&catalog.effective_fishing_recipe_requirements(r));
    }
    for r in catalog.artisan_recipes.values() {
        add_reqs(&catalog.effective_artisan_recipe_requirements(r));
    }
    for r in catalog.cooking_recipes.values() {
        add_reqs(&catalog.effective_cooking_recipe_requirements(r));
    }
    for r in catalog.herblore_recipes.values() {
        add_reqs(&catalog.effective_herblore_recipe_requirements(r));
    }
    for r in catalog.firemaking_recipes.values() {
        add_reqs(&catalog.effective_firemaking_recipe_requirements(r));
    }
    for r in catalog.thieving_recipes.values() {
        add_reqs(&catalog.effective_thieving_recipe_requirements(r));
    }
    for a in catalog.hunting_animals.values() {
        add_reqs(&catalog.effective_hunting_animal_requirements(a));
    }
    for c in catalog.agility_courses.values() {
        add_reqs(&catalog.effective_agility_course_requirements(c));
    }
    for c in catalog.astrology_constellations.values() {
        add_reqs(&catalog.effective_astrology_constellation_requirements(c));
    }
    for r in catalog.farming_recipes.values() {
        add_reqs(&catalog.effective_farming_recipe_requirements(r));
    }
    for a in catalog.ranching_animals.values() {
        add_reqs(&catalog.effective_ranching_animal_requirements(a));
    }
    for p in catalog.prayers.values() {
        add_reqs(&p.unlock_requirements);
    }
    for s in catalog.prayer_slots.values() {
        add_reqs(&s.unlock_requirements);
    }
    for s in catalog.magic_spells.values() {
        add_reqs(&catalog.effective_magic_spell_requirements(s));
    }
    for m in catalog.slayer_masters.values() {
        add_reqs(&catalog.effective_slayer_master_requirements(m));
    }
    for a in catalog.combat_areas.values() {
        add_reqs(&catalog.effective_combat_area_requirements(a));
    }
    for d in catalog.dungeons.values() {
        add_reqs(&catalog.effective_dungeon_requirements(d));
    }
    for item in catalog.items.values() {
        if let Some(eq) = &item.capabilities.equipment {
            add_reqs(&eq.requirements);
        }
        if let Some(tb) = &item.capabilities.toolbelt {
            add_reqs(&tb.requirements);
        }
    }

    let mut out = BTreeMap::new();
    for skill_id in catalog.skills.keys() {
        let cur_lvl = profile.skill_level(skill_id).clamp(1, MAX_LIVE_SKILL_LEVEL);
        let cur_xp = profile
            .skills
            .get(skill_id)
            .map_or(0.0, |s| s.xp.max(standard_xp_for_level(s.level)));
        let end_lvl = targets
            .get(skill_id)
            .copied()
            .unwrap_or(cur_lvl)
            .max(cur_lvl);

        if end_lvl <= cur_lvl {
            // Single current-level epoch so untargeted skills can still produce supplies
            // at their current level!
            out.insert(
                skill_id.clone(),
                vec![EpochSpec {
                    skill_id: skill_id.clone(),
                    idx: 0,
                    start_level: cur_lvl,
                    end_level: cur_lvl,
                    start_xp: cur_xp,
                    end_xp: cur_xp,
                    delta_xp: 0.0,
                }],
            );
            continue;
        }

        let candidates: Vec<u32> = raw_breaks
            .get(skill_id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&lvl| lvl > cur_lvl && lvl < end_lvl)
            .collect();

        // Compact to at most MAX_EPOCHS_PER_SKILL - 1 interior breakpoints, keeping
        // even coverage across the level span.
        let max_interior = MAX_EPOCHS_PER_SKILL.saturating_sub(1);
        let chosen: Vec<u32> = if candidates.len() <= max_interior {
            candidates
        } else {
            let mut picked = Vec::with_capacity(max_interior);
            for i in 0..max_interior {
                let pos = (i + 1) * candidates.len() / (max_interior + 1);
                let lvl = candidates[pos.min(candidates.len() - 1)];
                if picked.last() != Some(&lvl) {
                    picked.push(lvl);
                }
            }
            picked
        };

        let mut boundaries = Vec::with_capacity(chosen.len() + 2);
        boundaries.push(cur_lvl);
        boundaries.extend(chosen);
        boundaries.push(end_lvl);

        let mut epochs = Vec::with_capacity(boundaries.len() - 1);
        for (idx, win) in boundaries.windows(2).enumerate() {
            let lo = win[0];
            let hi = win[1];
            let s_xp = if idx == 0 {
                cur_xp
            } else {
                standard_xp_for_level(lo)
            };
            let e_xp = standard_xp_for_level(hi);
            epochs.push(EpochSpec {
                skill_id: skill_id.clone(),
                idx,
                start_level: lo,
                end_level: hi,
                start_xp: s_xp,
                end_xp: e_xp,
                delta_xp: (e_xp - s_xp).max(0.0),
            });
        }
        out.insert(skill_id.clone(), epochs);
    }
    out
}

/// Detect whether a modifier bundle grants a distinct byproduct / cross-skill synergy
/// (e.g., `EssenceItemChance` on Essence Pickaxe, `BarItemChance`, `StoneItemChance`,
/// `FlatOnHitItemChance`, `FlatOnCutItemChance`, extra drop/doubling/preservation).
fn synergy_modifier_tag(bundle: Option<&ModifierBundle>) -> Option<&'static str> {
    let bundle = bundle?;
    for m in &bundle.component {
        if m.value <= 0.0 {
            continue;
        }
        let name = m.stat.name.as_str();
        if name.contains("EssenceItemChance") {
            return Some("Essence");
        }
        if name.contains("BarItemChance") {
            return Some("Auto-Smelt");
        }
        if name.contains("StoneItemChance") {
            return Some("Stone/Gems");
        }
        if name.contains("OnHitItemChance") || name.contains("OnCutItemChance") {
            return Some("Extra Drops");
        }
        if name.contains("Preservation") || name.contains("CostReduction") {
            return Some("Preservation");
        }
        if name.contains("Doubling") || name.contains("AdditionalProduct") {
            return Some("Doubling");
        }
    }
    None
}

/// Check if an item fits a skill's equipment or toolbelt slot and its requirements are met
/// on `projected` profile.
fn matching_slot_for_skill(
    catalog: &GameCatalog,
    projected: &PlayerProfile,
    skill_id: &str,
    item: &Item,
) -> Option<(bool, String)> {
    // Prefer toolbelt slots matching this skill first.
    if let Some(tb) = &item.capabilities.toolbelt
        && evaluate_requirements(&tb.requirements, projected, catalog).is_unlocked()
    {
        for slot in catalog.toolbelt_slots.values() {
            if (tb.fits_in_slot == slot.fits_type || tb.fits_in_slot == slot.id)
                && slot.skill_id.as_deref().is_none_or(|s| s == skill_id)
                && evaluate_requirements(&slot.unlock_requirements, projected, catalog)
                    .is_unlocked()
            {
                return Some((true, slot.id.clone()));
            }
        }
    }
    // Check equipment slots if the item's bonuses affect this skill (or global).
    if let Some(eq) = &item.capabilities.equipment
        && evaluate_requirements(&eq.requirements, projected, catalog).is_unlocked()
    {
        let relevant = eq.bonuses.as_ref().is_some_and(|b| {
            b.component.iter().any(|m| {
                m.stat.stats_type == skill_id
                    || m.stat.stats_type.strip_prefix(skill_id) == Some("Action")
                    || m.stat.stats_type == "MelvorBase:ArtisanAction"
            }) || !b.global.is_empty()
        });
        if relevant {
            for slot in catalog.equipment_slots.values() {
                if !DISABLED_EQUIPMENT_SLOTS.contains(&slot.id.as_str())
                    && eq.equipment_type == slot.fits_type
                    && evaluate_requirements(&slot.unlock_requirements, projected, catalog)
                        .is_unlocked()
                {
                    return Some((false, slot.id.clone()));
                }
            }
        }
    }
    None
}

fn is_item_owned(profile: &PlayerProfile, item_id: &str) -> bool {
    profile.owned_pool.is_owned(item_id)
        || profile.equipped_items.get(item_id).is_some_and(|&q| q > 0)
        || profile
            .equipped_toolbelt_items
            .get(item_id)
            .is_some_and(|&q| q > 0)
        || profile.skill_loadouts.values().any(|lo| {
            lo.equipment
                .values()
                .chain(lo.toolbelt.values())
                .any(|id| id == item_id)
        })
}

/// Build Pareto-distinct loadout variants for a skill at a projected epoch level:
/// 0: Current/best owned baseline loadout
/// 1..k: Owned synergy/byproduct variants (e.g., Essence Pickaxe if owned!)
/// k+1..m: Candidate-unlockable synergy variants (tagged with `unlock:<item_id>` so Stage 2
///         can evaluate acquiring the Essence Pickaxe or other synergy gear!).
struct LoadoutVariantSpec {
    label: String,
    loadout: SkillLoadout,
    requires_unlock_id: Option<String>,
    synergy_tag: Option<String>,
}

fn build_skill_loadout_variants(
    catalog: &GameCatalog,
    base_profile: &PlayerProfile,
    projected: &PlayerProfile,
    skill_id: &str,
    include_unlockable_synergy: bool,
) -> Vec<LoadoutVariantSpec> {
    let mut base_lo = projected.loadout_for_skill(skill_id);
    // Strip save-equipped consumable potions/charges from the baseline variant so skills like
    // Herblore never inherit a circular potion-on-potion dependency in Stage 1, while
    // PRESERVING Stage-2-injected preview potions (`DepletionMode::SelfSustain` set by
    // `unlocks.rs::apply_preview_to_profile`) so Stage 2 evaluates Herblore potion unlocks!
    let preview_potion = base_lo
        .potion
        .as_ref()
        .filter(|p| p.depletion_mode == mi2_data::profile::DepletionMode::SelfSustain)
        .cloned();
    let preview_extra: Vec<(String, mi2_data::profile::ConsumableSlotConfig)> = base_lo
        .extra_consumables
        .iter()
        .filter(|(_, c)| c.depletion_mode == mi2_data::profile::DepletionMode::SelfSustain)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let preview_pot_ids: BTreeSet<String> = preview_potion
        .iter()
        .map(|p| p.item_id.clone())
        .chain(preview_extra.iter().map(|(_, c)| c.item_id.clone()))
        .collect();
    let preview_tb: Vec<(String, String)> = base_lo
        .toolbelt
        .iter()
        .filter(|(_, iid)| preview_pot_ids.contains(*iid))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    strip_consumable_toolbelt_items_for_skill(catalog, Some(skill_id), &mut base_lo);
    if let Some(p) = preview_potion {
        base_lo.potion = Some(p);
    }
    for (slot, cfg) in preview_extra {
        base_lo.extra_consumables.insert(slot, cfg);
    }
    for (slot, iid) in preview_tb {
        base_lo.toolbelt.insert(slot, iid);
    }
    let mut variants = vec![LoadoutVariantSpec {
        label: String::new(),
        loadout: base_lo.clone(),
        requires_unlock_id: None,
        synergy_tag: None,
    }];

    let mut seen_tags: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    let mut best_owned_by_tag: BTreeMap<&'static str, (f64, &Item, bool, String)> = BTreeMap::new();
    let mut best_unowned_by_tag: BTreeMap<&'static str, (f64, &Item, bool, String)> =
        BTreeMap::new();

    for (item_id, tag, strength) in cached_synergy_items(catalog).iter() {
        let Some(item) = catalog.items.get(item_id) else {
            continue;
        };
        let Some((is_toolbelt, slot_id)) =
            matching_slot_for_skill(catalog, projected, skill_id, item)
        else {
            continue;
        };
        let owned = is_item_owned(base_profile, &item.id);
        let target_map = if owned {
            &mut best_owned_by_tag
        } else if include_unlockable_synergy {
            &mut best_unowned_by_tag
        } else {
            continue;
        };
        if target_map
            .get(*tag)
            .is_none_or(|(prev, ..)| *strength > *prev)
        {
            target_map.insert(*tag, (*strength, item, is_toolbelt, slot_id));
        }
    }

    for (owned, map) in [(true, best_owned_by_tag), (false, best_unowned_by_tag)] {
        for (tag, (_, item, is_toolbelt, slot_id)) in map {
            let mut lo = base_lo.clone();
            if is_toolbelt {
                equip_toolbelt_safely(catalog, &mut lo, &slot_id, &item.id, &base_lo);
            } else {
                equip_item_safely(catalog, &mut lo, &slot_id, &item.id, &base_lo);
            }
            if lo == base_lo && owned {
                // Already equipped on the base loadout — tag the base variant so synergies
                // still surface cleanly in explanations!
                if variants[0].synergy_tag.is_none() {
                    variants[0].synergy_tag = Some(format!("{} ({tag})", item.display_name));
                }
                continue;
            }
            let unlock_id = (!owned).then(|| format!("gear|{skill_id}|{slot_id}|{}", item.id));
            if seen_tags.insert((item.id.clone(), unlock_id.clone())) {
                variants.push(LoadoutVariantSpec {
                    label: item.display_name.clone(),
                    loadout: lo,
                    requires_unlock_id: unlock_id,
                    synergy_tag: Some(format!("{} ({tag})", item.display_name)),
                });
            }
        }
    }

    variants
}

/// A reusable hourly rate cannot assume a permanent stock of treats.
/// The finite guide replay spends owned treats at their actual cooldowns.
/// Normal feed, repairs and animal purchases are still priced here.
pub(super) fn passive_rate_demand(target: PassiveTarget) -> PassiveDemand {
    // A one-pen sample always picks the largest eligible enclosure. Use
    // the whole family so the per-slot average includes smaller pens too.
    let slot_override = (!matches!(target, PassiveTarget::Ranching { .. })).then_some(1);
    PassiveDemand {
        target,
        duration_hours_cap: Some(1.),
        slot_override,
        use_treats: false,
        ..PassiveDemand::farming("", 0)
    }
}

/// Build the full multi-skill `ActivityMatrix` for `profile` and `targets`.
#[allow(clippy::too_many_arguments)]
pub fn build_activity_matrix(
    runner: &SimRunner,
    profile: &PlayerProfile,
    targets: &BTreeMap<String, u32>,
    excluded_skills: &BTreeSet<String>,
    allow_sell_surplus: bool,
    use_bank_stock: bool,
    include_unlockable_synergy: bool,
    token: &SimJobToken,
) -> Result<ActivityMatrix, crate::runner::SimError> {
    build_activity_matrix_for_skills(
        runner,
        profile,
        targets,
        excluded_skills,
        allow_sell_surplus,
        use_bank_stock,
        include_unlockable_synergy,
        None,
        None,
        true,
        token,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_activity_matrix_for_skills(
    runner: &SimRunner,
    profile: &PlayerProfile,
    targets: &BTreeMap<String, u32>,
    excluded_skills: &BTreeSet<String>,
    allow_sell_surplus: bool,
    use_bank_stock: bool,
    include_unlockable_synergy: bool,
    only_skills: Option<&BTreeSet<String>>,
    base_columns: Option<&[ActivityColumn]>,
    rebuild_instants: bool,
    token: &SimJobToken,
) -> Result<ActivityMatrix, crate::runner::SimError> {
    let catalog = runner.catalog();
    let skill_epochs = build_skill_epochs(catalog, profile, targets);

    let mut starting_levels = BTreeMap::new();
    let mut starting_xp = BTreeMap::new();
    for skill_id in catalog.skills.keys() {
        let lvl = profile.skill_level(skill_id);
        let xp = profile
            .skills
            .get(skill_id)
            .map_or(0.0, |s| s.xp.max(standard_xp_for_level(s.level)));
        starting_levels.insert(skill_id.clone(), lvl);
        starting_xp.insert(skill_id.clone(), xp);
    }

    // Honor `OwnedPool::consumable_quantity` (`consumable_quantities.get(id).or_else(|| bank_quantities.get(id))`),
    // respecting explicit `consumable_quantities[id] = 0` or reduced overrides instead of `.max()`.
    let mut starting_bank = BTreeMap::new();
    for id in profile
        .owned_pool
        .bank_quantities
        .keys()
        .chain(profile.owned_pool.consumable_quantities.keys())
    {
        if starting_bank.contains_key(id) {
            continue;
        }
        let qty = profile.owned_pool.consumable_quantity(id);
        if qty > 0 {
            starting_bank.insert(id.clone(), qty as f64);
        }
    }

    let mut starting_currencies = BTreeMap::new();
    for (id, &qty) in &profile.owned_pool.currencies {
        *starting_currencies
            .entry(canonical_currency_id(id))
            .or_default() += qty.max(0) as f64;
    }

    let mut item_sell_prices_gp = BTreeMap::new();
    for id in catalog.items.keys() {
        if profile.locked_bank_items.contains(id) || profile.keep_items.contains(id) {
            continue;
        }
        let gp = item_sell_price_gp(catalog, id);
        if gp > 0.0 {
            item_sell_prices_gp.insert(id.clone(), gp);
        }
    }

    let passive_bucket_slots = count_passive_bucket_slots(catalog, profile);
    let mut passive_lane_slots = BTreeMap::from([
        (PassiveLane::Farming, 0.0),
        (PassiveLane::Ranching, 0.0),
        (PassiveLane::GrainMill, 0.0),
    ]);
    for (bucket, &count) in &passive_bucket_slots {
        *passive_lane_slots.entry(bucket.lane()).or_default() += count;
    }
    let active_schedule_efficiency = schedule_active_efficiency(profile);

    // Build work items for parallel probing across all non-excluded skills & epochs.
    // Share each `(skill, epoch)` projected profile via `Arc<PlayerProfile>` so probing
    // thousands of recipes never clones full player saves per job.
    #[derive(Clone)]
    struct SkillProbeJob {
        skill_id: String,
        epoch_idx: usize,
        min_level: u32,
        projected: Arc<PlayerProfile>,
        target: SkillActionTarget,
        loadout: SkillLoadout,
        label: String,
        variant_label: String,
        requires_unlock_id: Option<String>,
        synergy_tag: Option<String>,
    }

    let mut skill_jobs: Vec<SkillProbeJob> = Vec::new();
    let mut passive_jobs: Vec<(
        String,
        usize,
        u32,
        Arc<PlayerProfile>,
        PassiveTarget,
        String,
    )> = Vec::new();

    for (skill_id, epochs) in &skill_epochs {
        if token.is_cancelled() {
            return Err(crate::runner::SimError::Cancelled);
        }
        if only_skills.is_some_and(|set| !set.contains(skill_id)) {
            continue;
        }
        if upgrades::excludes_training(catalog, excluded_skills, skill_id) {
            continue;
        }
        if catalog.skills.get(skill_id).is_some_and(|s| s.is_combat) {
            continue;
        }

        for ep in epochs {
            let mut projected = profile.clone();
            // Satisfy only actual cross-skill level unlock gates for other skills that are ALSO
            // targeted in this guide (e.g., Cooking 15 unlocks Agility, Woodcutting 8 unlocks
            // Astrology, Cooking 10 unlocks Thieving) — capped at the gate level, never inflating
            // Hitpoints/Defence to 99 during Epoch-0 Thieving/Agility safety probes!
            let gates = cross_skill_level_gates(catalog, skill_id, ep.start_level);
            for (other_sid, gate_lvl) in gates {
                if ep.idx == 0
                    && matches!(
                        skill_id.as_str(),
                        "MelvorBase:Thieving" | "MelvorBase:Agility"
                    )
                    && matches!(
                        other_sid.as_str(),
                        "MelvorBase:Hitpoints" | "MelvorBase:Defence"
                    )
                {
                    continue;
                }
                if let Some(&other_target) = targets.get(&other_sid) {
                    let bump_lvl = gate_lvl.min(other_target);
                    if projected.skill_level(&other_sid) < bump_lvl {
                        projected.set_skill_progress(
                            &other_sid,
                            bump_lvl,
                            standard_xp_for_level(bump_lvl),
                        );
                    }
                }
            }
            projected.set_skill_progress(skill_id, ep.start_level, ep.start_xp);
            let projected = Arc::new(projected);
            let variants = build_skill_loadout_variants(
                catalog,
                profile,
                &projected,
                skill_id,
                include_unlockable_synergy,
            );
            let rows =
                runner.enumerate_ranking_candidates(&projected, Some(skill_id), false, false);
            for row in rows {
                match row.target {
                    ChainTarget::SkillAction(action_target) => {
                        if let SkillActionTarget::Hunting { ref animal_id } = action_target {
                            if let Some(animal) = catalog.hunting_animals.get(animal_id) {
                                for (kit_name, lo) in hunting_setups(catalog, &projected, animal) {
                                    skill_jobs.push(SkillProbeJob {
                                        skill_id: skill_id.clone(),
                                        epoch_idx: ep.idx,
                                        min_level: ep.start_level,
                                        projected: Arc::clone(&projected),
                                        target: action_target.clone(),
                                        loadout: lo,
                                        label: format!("{} · {kit_name}", row.display_name),
                                        variant_label: kit_name,
                                        requires_unlock_id: None,
                                        synergy_tag: None,
                                    });
                                }
                            }
                            continue;
                        }
                        for v in &variants {
                            let label = if v.label.is_empty() {
                                row.display_name.clone()
                            } else {
                                format!("{} · {}", row.display_name, v.label)
                            };
                            let job = SkillProbeJob {
                                skill_id: skill_id.clone(),
                                epoch_idx: ep.idx,
                                min_level: ep.start_level,
                                projected: Arc::clone(&projected),
                                target: action_target.clone(),
                                loadout: v.loadout.clone(),
                                label,
                                variant_label: v.label.clone(),
                                requires_unlock_id: v.requires_unlock_id.clone(),
                                synergy_tag: v.synergy_tag.clone(),
                            };
                            // The guide probes actions directly, bypassing the ranking UI's
                            // priority expansion. Keep the default and every legal product.
                            if let SkillActionTarget::Fishing {
                                recipe_id,
                                priority_product_id: None,
                            } = &job.target
                                && let Some(recipe) = catalog.fishing_recipes.get(recipe_id)
                                && let Some(location) =
                                    catalog.fishing_locations.get(&recipe.location)
                                && evaluate_requirements(
                                    &location.priority_requirements,
                                    &projected,
                                    catalog,
                                )
                                .is_unlocked()
                            {
                                let mut seen = BTreeSet::new();
                                for item in &recipe.random_products {
                                    if !seen.insert(&item.item_id) {
                                        continue;
                                    }
                                    let mut priority = job.clone();
                                    let name = catalog
                                        .items
                                        .get(&item.item_id)
                                        .map_or(&item.item_id, |i| &i.display_name);
                                    priority.label.push_str(&format!(" · Priority {name}"));
                                    priority
                                        .variant_label
                                        .push_str(&format!("|priority:{}", item.item_id));
                                    priority.target = SkillActionTarget::Fishing {
                                        recipe_id: recipe_id.clone(),
                                        priority_product_id: Some(item.item_id.clone()),
                                    };
                                    skill_jobs.push(priority);
                                }
                            }
                            skill_jobs.push(job);
                        }
                    }
                    ChainTarget::Passive(passive_target) => {
                        passive_jobs.push((
                            skill_id.clone(),
                            ep.idx,
                            ep.start_level,
                            Arc::clone(&projected),
                            passive_target,
                            row.display_name,
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    // 1. Parallel skill probes
    let mut columns: Vec<ActivityColumn> = skill_jobs
        .into_par_iter()
        .filter_map(|job| {
            if token.is_cancelled() {
                return None;
            }
            if let SkillActionTarget::Thieving { ref recipe_id } = job.target {
                let recipe = catalog.thieving_recipes.get(recipe_id)?;
                let adv = crate::thieving_advisor::evaluate_thieving_advisory(
                    catalog,
                    &job.projected,
                    &job.loadout,
                    recipe,
                    0.0,
                );
                if adv.lethal_oneshot_warning {
                    return None;
                }
            }
            let mut probe_lo = job.loadout.clone();
            crate::chain::access::promote_skill_for_probe(
                catalog,
                &job.projected,
                &mut probe_lo,
                &job.target,
                false,
            );
            let cfg = SkillSimConfig {
                cancel_token: Some(token.clone()),
                stop_condition: StopCondition::Actions(PROBE_ACTIONS),
                progression_mode: ProgressionMode::FrozenSnapshot,
                time_weather: Some(job.projected.time_weather.clone()),
                max_duration_hours: 4.0,
                evaluate_mastery_hints: false,
                collect_stat_provenance: false,
                ..Default::default()
            };
            let out = simulate_skill_trial(
                catalog,
                &job.projected,
                &probe_lo,
                &job.target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(MATRIX_SEED),
            );
            if out.deaths > 0 || out.elapsed_hours <= 1e-9 || out.actions_completed == 0 {
                return None;
            }
            let h = out.elapsed_hours;
            let mut xp_per_unit = BTreeMap::new();
            for (sid, xp) in out.xp_gained {
                if xp > 0.0 {
                    xp_per_unit.insert(sid, xp / h);
                }
            }
            let mut outputs_per_unit: BTreeMap<String, f64> = BTreeMap::new();
            for (iid, qty) in out.items_produced.iter().chain(&out.byproducts_produced) {
                if *qty > 0 {
                    *outputs_per_unit.entry(iid.clone()).or_default() += *qty as f64 / h;
                }
            }
            let mut inputs_per_unit: BTreeMap<String, f64> = BTreeMap::new();
            for (iid, qty) in out
                .ingredients_consumed
                .iter()
                .chain(&out.consumables_consumed)
            {
                if *qty > 0 {
                    *inputs_per_unit.entry(iid.clone()).or_default() += *qty as f64 / h;
                }
            }
            let mut currency_net_per_unit: BTreeMap<String, f64> = BTreeMap::new();
            for (cid, qty) in out.currency_gained {
                if qty > 0 {
                    *currency_net_per_unit
                        .entry(canonical_currency_id(&cid))
                        .or_default() += qty as f64 / h;
                }
            }
            for (cid, qty) in out.currency_spent {
                if qty > 0 {
                    *currency_net_per_unit
                        .entry(canonical_currency_id(&cid))
                        .or_default() -= qty as f64 / h;
                }
            }
            if xp_per_unit.is_empty()
                && outputs_per_unit.is_empty()
                && currency_net_per_unit.values().all(|&v| v <= 0.0)
            {
                return None;
            }

            let id = format!(
                "skill:{}:e{}:{}:{}",
                job.skill_id,
                job.epoch_idx,
                job.target.target_id(),
                job.variant_label
            );
            Some(ActivityColumn {
                id,
                label: job.label,
                primary_skill_id: Some(job.skill_id),
                epoch_idx: job.epoch_idx,
                min_level_required: job.min_level,
                kind: ActivityKind::Active,
                passive_bucket: None,
                action: ColumnAction::Skill {
                    target: job.target,
                    loadout: job.loadout,
                    variant_label: job.variant_label,
                },
                xp_per_unit,
                outputs_per_unit,
                inputs_per_unit,
                currency_net_per_unit,
                instant_unit_scale: 1.0,
                requires_unlock_id: job.requires_unlock_id,
                synergy_tag: job.synergy_tag,
            })
        })
        .collect();

    if token.is_cancelled() {
        return Err(crate::runner::SimError::Cancelled);
    }

    // 2. Parallel passive probes (Farming, Grain Mill, Ranching — normalized per 1 slot-hour)
    let passive_cols: Vec<ActivityColumn> = passive_jobs
        .into_par_iter()
        .filter_map(
            |(skill_id, epoch_idx, min_level, projected, ptarget, label)| {
                if token.is_cancelled() {
                    return None;
                }
                let lane = match &ptarget {
                    PassiveTarget::Farming { .. } => PassiveLane::Farming,
                    PassiveTarget::GrainMill { .. } => PassiveLane::GrainMill,
                    PassiveTarget::Ranching { .. } => PassiveLane::Ranching,
                };
                let demand = passive_rate_demand(ptarget.clone());
                let mut plan = training_slots(catalog, &projected, demand);
                if let PassiveTarget::Ranching { ref animal_id, .. } = ptarget
                    && let Some(alloc) = plan.allocations.first_mut()
                {
                    alloc.assigned_slots.retain(|s| {
                        matches!(s.slot, PassiveSlotRef::RanchingEnclosure { .. })
                            && !animal_id.is_empty()
                    });
                }
                let allocation = plan.allocations.first()?;
                if allocation.assigned_slots.is_empty() {
                    return None;
                }
                let slots_used = allocation.assigned_slots.len().max(1) as f64;
                let hours = passive_rate_horizon(catalog, &projected, &plan, allocation, 1.0);
                plan.allocations[0].demand.duration_hours_cap = Some(hours);
                let trial = simulate_passive_goal_at(
                    catalog,
                    &projected,
                    &plan,
                    &mut Xoshiro256PlusPlus::seed_from_u64(MATRIX_SEED),
                    token,
                    None,
                    0.0,
                )?;
                let denom = trial.passive_wall_hours * slots_used;
                if denom <= 1e-9 {
                    return None;
                }
                let mut xp_per_unit = BTreeMap::new();
                for (sid, xp) in trial.xp_by_skill {
                    if xp > 0.0 {
                        xp_per_unit.insert(sid, xp / denom);
                    }
                }
                let mut outputs_per_unit: BTreeMap<String, f64> = BTreeMap::new();
                for (iid, qty) in trial.products.iter().chain(&trial.byproducts) {
                    if *qty > 0 {
                        *outputs_per_unit.entry(iid.clone()).or_default() += *qty as f64 / denom;
                    }
                }
                let mut inputs_per_unit: BTreeMap<String, f64> = BTreeMap::new();
                for (iid, qty) in trial
                    .ingredients_consumed
                    .iter()
                    .chain(&trial.automation_items_consumed)
                    .chain(&trial.compost_consumed)
                    .chain(&trial.consumables_consumed)
                {
                    if *qty > 0 {
                        *inputs_per_unit.entry(iid.clone()).or_default() += *qty as f64 / denom;
                    }
                }
                let mut currency_net_per_unit: BTreeMap<String, f64> = BTreeMap::new();
                for (cid, qty) in trial.currencies_consumed {
                    if qty > 0 {
                        *currency_net_per_unit
                            .entry(canonical_currency_id(&cid))
                            .or_default() -= qty as f64 / denom;
                    }
                }
                if xp_per_unit.is_empty() && outputs_per_unit.is_empty() {
                    return None;
                }
                let lo = projected.loadout_for_skill(&skill_id);
                let passive_bucket = passive_target_bucket(catalog, &ptarget);
                Some(ActivityColumn {
                    id: format!("passive:{skill_id}:e{epoch_idx}:{}", ptarget.target_id()),
                    label,
                    primary_skill_id: Some(skill_id),
                    epoch_idx,
                    min_level_required: min_level,
                    kind: ActivityKind::Passive(lane),
                    passive_bucket,
                    action: ColumnAction::Passive {
                        target: ptarget,
                        loadout: lo,
                    },
                    xp_per_unit,
                    outputs_per_unit,
                    inputs_per_unit,
                    currency_net_per_unit,
                    instant_unit_scale: 1.0,
                    requires_unlock_id: None,
                    synergy_tag: Some(format!("Concurrent {}", lane.as_str())),
                })
            },
        )
        .collect();
    columns.extend(passive_cols);

    // 3. Safe Combat & Slayer training options (0 deaths, no lethal hit risk!)
    let combat_skills: Vec<String> = catalog
        .skills
        .values()
        .filter(|s| s.is_combat)
        .map(|s| s.id.clone())
        .collect();
    let any_combat_targeted = combat_skills.iter().any(|s| {
        targets.contains_key(s) && !upgrades::excludes_training(catalog, excluded_skills, s)
    });
    let combat_excluded = upgrades::excludes_training(catalog, excluded_skills, COMBAT)
        || combat_skills
            .iter()
            .all(|s| upgrades::excludes_training(catalog, excluded_skills, s));
    let any_combat_in_filter = only_skills.is_none_or(|set| {
        combat_skills.iter().any(|s| set.contains(s))
            || set.contains(COMBAT)
            || set.contains(SLAYER)
    });
    let mut matrix_food: Option<String> = None;
    if (any_combat_targeted || !combat_excluded) && any_combat_in_filter {
        // Choose a probe food guaranteed to have a fast, in-matrix supply chain (so the LP
        // NEVER hits `Missing supply for Pike` or farms 100,000h of rare chests for food!).
        // On scoped `only_skills` rebuilds, include preserved `base_columns` so Cooking/Fishing
        // food and Fletching/Runecrafting ammo/runes remain visible!
        matrix_food =
            pick_best_matrix_food(catalog, profile, &columns, base_columns, excluded_skills);
        // Collect all items actively produced by UNLOCKED BASE (`requires_unlock_id.is_none()`)
        // columns so Ranged/Magic combat probes ONLY pick ammo/runes with a base producer!
        let produced_in_matrix: BTreeSet<String> = columns
            .iter()
            .chain(base_columns.into_iter().flatten())
            .filter(|c| c.requires_unlock_id.is_none())
            .flat_map(|c| {
                c.outputs_per_unit
                    .iter()
                    .filter(|&(_, &r)| r > 0.0)
                    .map(|(k, _)| k.clone())
            })
            .collect();
        columns.extend(probe_combat_columns(
            catalog,
            profile,
            &skill_epochs,
            targets,
            excluded_skills,
            only_skills,
            matrix_food.as_deref(),
            &produced_in_matrix,
            token,
        ));
    }

    // 4. Zero-time instant conversions (also rebuild on Shop/Quest scoped rebuilds).
    if only_skills.is_none() || rebuild_instants {
        columns.extend(build_instant_columns(catalog, profile));
    }

    // 5. Dominance pruning per (primary_skill, epoch_idx, requires_unlock_id)
    let columns = prune_dominated_columns(catalog, columns, matrix_food.as_deref());

    Ok(ActivityMatrix {
        target_levels: targets.clone(),
        starting_levels,
        starting_xp,
        starting_bank,
        starting_currencies,
        item_sell_prices_gp,
        skill_epochs,
        columns,
        passive_lane_slots,
        passive_bucket_slots,
        active_schedule_efficiency,
        allow_sell_surplus,
        use_bank_stock,
    })
}

struct CombatProbeJob {
    skill_id: String,
    epoch_idx: usize,
    min_level: u32,
    projected: Arc<PlayerProfile>,
    target: CombatTarget,
    loadout: Option<SkillLoadout>,
    label: String,
}

const PRAYER: &str = "MelvorBase:Prayer";
const PRAYER_POINTS: &str = "MelvorBase:PrayerPoints";
const RANGED: &str = "MelvorBase:Ranged";
const MAGIC: &str = "MelvorBase:Magic";
const WEAPON_SLOT: &str = "MelvorBase:Weapon";

/// Equip the **most Prayer-Point-efficient** (lowest base cost, `cost = 1` first!) unlocked
/// prayers in each unlocked prayer slot. Because Melvor Idle 2 computes Prayer XP as
/// `sqrt(3 + 0.2 * dmg * sumBaseCost)`, Prayer XP per Prayer Point scales as `1 / sqrt(cost)`:
/// two cost-1 prayers yield ~3–4× MORE Prayer XP per Prayer Point (burning ~9× fewer Prayer
/// Points per fight) than two cost-9 prayers — ideal for passive Prayer co-training across
/// long Melee/Ranged/Magic/Slayer campaigns!
pub(crate) fn equip_efficient_unlocked_prayers(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
) -> bool {
    let mut equipped_any = false;
    let mut used_prayers: BTreeSet<String> = BTreeSet::new();
    for slot in catalog.prayer_slots.values() {
        if !evaluate_requirements(&slot.unlock_requirements, profile, catalog).is_unlocked() {
            continue;
        }
        let best = catalog
            .prayers
            .values()
            .filter(|p| {
                (p.fits_in_slot == slot.fits_type || p.fits_in_slot == slot.id)
                    && !used_prayers.contains(&p.id)
                    && p.cost.quantity > 0
                    && evaluate_requirements(&p.unlock_requirements, profile, catalog).is_unlocked()
            })
            .min_by(|a, b| {
                a.cost
                    .quantity
                    .cmp(&b.cost.quantity)
                    .then_with(|| a.id.cmp(&b.id))
            });
        if let Some(p) = best {
            used_prayers.insert(p.id.clone());
            loadout.prayers.insert(slot.id.clone(), p.id.clone());
            equipped_any = true;
        }
    }
    if equipped_any {
        loadout.prayer_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
    }
    equipped_any
}

/// Equip the highest-XP (highest base point cost) unlocked prayer in each unlocked prayer slot.
/// Matches `p.fits_in_slot` against `slot.fits_type` (the Prayer slot type in `mi2-data`) as
/// well as `slot.id`, deduplicating across slots so two slots never equip the same prayer.
/// Returns `true` if at least one prayer was activated.
pub(crate) fn equip_best_unlocked_prayers(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
) -> bool {
    let mut equipped_any = false;
    let mut used_prayers: BTreeSet<String> = BTreeSet::new();
    for slot in catalog.prayer_slots.values() {
        if !evaluate_requirements(&slot.unlock_requirements, profile, catalog).is_unlocked() {
            continue;
        }
        let best = catalog
            .prayers
            .values()
            .filter(|p| {
                (p.fits_in_slot == slot.fits_type || p.fits_in_slot == slot.id)
                    && !used_prayers.contains(&p.id)
                    && p.cost.quantity > 0
                    && evaluate_requirements(&p.unlock_requirements, profile, catalog).is_unlocked()
            })
            .max_by(|a, b| {
                a.cost
                    .quantity
                    .cmp(&b.cost.quantity)
                    .then_with(|| a.id.cmp(&b.id))
            });
        if let Some(p) = best {
            used_prayers.insert(p.id.clone());
            loadout.prayers.insert(slot.id.clone(), p.id.clone());
            equipped_any = true;
        }
    }
    if equipped_any {
        loadout.prayer_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
    }
    equipped_any
}

fn collect_cross_skill_level_gates(
    reqs: &[mi2_data::requirements::Requirement],
    own_skill_id: &str,
    max_own_level: u32,
    check_own_level: bool,
    out: &mut BTreeMap<String, u32>,
) {
    if check_own_level {
        let own_req = reqs
            .iter()
            .filter_map(|r| match &r.kind {
                RequirementKind::Level { skill_id, level }
                    if skill_id == own_skill_id && !r.is_or =>
                {
                    Some(*level)
                }
                _ => None,
            })
            .max()
            .unwrap_or(1);
        if own_req > max_own_level {
            return;
        }
    }
    for r in reqs {
        if let RequirementKind::Level { skill_id, level } = &r.kind
            && skill_id != own_skill_id
        {
            let e = out.entry(skill_id.clone()).or_default();
            *e = (*e).max(*level);
        }
    }
}

/// Collect cross-skill `RequirementKind::Level` unlock gates required by `skill_id` or any
/// recipe/course/constellation/animal of `skill_id` accessible at `<= max_own_level`.
pub(crate) fn cross_skill_level_gates(
    catalog: &GameCatalog,
    skill_id: &str,
    max_own_level: u32,
) -> BTreeMap<String, u32> {
    let mut gates = BTreeMap::new();
    if let Some(sk) = catalog.skills.get(skill_id) {
        collect_cross_skill_level_gates(
            &sk.requirements,
            skill_id,
            max_own_level,
            false,
            &mut gates,
        );
    }
    match skill_id {
        "MelvorBase:Woodcutting" => {
            for r in catalog.woodcutting_recipes.values() {
                let reqs = catalog.effective_woodcutting_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Mining" => {
            for r in catalog.mining_recipes.values() {
                let reqs = catalog.effective_mining_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Fishing" => {
            for r in catalog.fishing_recipes.values() {
                let reqs = catalog.effective_fishing_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Cooking" => {
            for r in catalog.cooking_recipes.values() {
                let reqs = catalog.effective_cooking_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Herblore" => {
            for r in catalog.herblore_recipes.values() {
                let reqs = catalog.effective_herblore_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Firemaking" => {
            for r in catalog.firemaking_recipes.values() {
                let reqs = catalog.effective_firemaking_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Hunting" => {
            for a in catalog.hunting_animals.values() {
                let reqs = catalog.effective_hunting_animal_requirements(a);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Agility" => {
            for c in catalog.agility_courses.values() {
                let reqs = catalog.effective_agility_course_requirements(c);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Thieving" => {
            for r in catalog.thieving_recipes.values() {
                let reqs = catalog.effective_thieving_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Astrology" => {
            for c in catalog.astrology_constellations.values() {
                let reqs = catalog.effective_astrology_constellation_requirements(c);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        "MelvorBase:Farming" => {
            for r in catalog.farming_recipes.values() {
                let reqs = catalog.effective_farming_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
            for r in catalog.grain_mill_recipes.values() {
                let reqs = catalog.effective_grain_mill_recipe_requirements(r);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
            for p in catalog.farming_plots.values() {
                collect_cross_skill_level_gates(
                    &catalog.effective_farming_plot_requirements(p),
                    skill_id,
                    max_own_level,
                    true,
                    &mut gates,
                );
            }
        }
        "MelvorBase:Ranching" => {
            for a in catalog.ranching_animals.values() {
                let reqs = catalog.effective_ranching_animal_requirements(a);
                collect_cross_skill_level_gates(&reqs, skill_id, max_own_level, true, &mut gates);
            }
        }
        _ => {
            for r in catalog.artisan_recipes.values() {
                if r.skill_id == skill_id {
                    let reqs = catalog.effective_artisan_recipe_requirements(r);
                    collect_cross_skill_level_gates(
                        &reqs,
                        skill_id,
                        max_own_level,
                        true,
                        &mut gates,
                    );
                }
            }
        }
    }
    gates
}

fn collect_toolbelt_access_item_ids(
    reqs: &[mi2_data::requirements::Requirement],
    skill_filter: Option<&str>,
    out: &mut BTreeSet<String>,
) {
    for r in reqs {
        if let RequirementKind::ToolbeltItemEquipped {
            skill_id, item_id, ..
        } = &r.kind
            && skill_filter.is_none_or(|sid| sid == skill_id)
        {
            out.insert(item_id.clone());
        }
    }
}

fn cached_synergy_items(catalog: &GameCatalog) -> std::sync::Arc<Vec<(String, &'static str, f64)>> {
    use std::sync::{Arc, OnceLock, RwLock, Weak};
    type SynergyEntry = (Weak<()>, u64, Arc<Vec<(String, &'static str, f64)>>);
    static CACHE: OnceLock<RwLock<Vec<SynergyEntry>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| RwLock::new(Vec::new()));
    let id = catalog.identity.downgrade();
    let fp = crate::chain::catalog_access_len_fingerprint(catalog);
    if let Ok(guard) = lock.read()
        && let Some((_, cached_fp, items)) = guard.iter().find(|(w, _, _)| w.ptr_eq(&id))
        && *cached_fp == fp
    {
        return Arc::clone(items);
    }
    let mut list = Vec::new();
    for item in catalog.items.values() {
        if item.id.ends_with("Damaged") || item.display_name.contains("(Damaged)") {
            continue;
        }
        if item
            .capabilities
            .toolbelt
            .as_ref()
            .is_some_and(|t| t.can_equip_quantity && !t.consumes_on.is_empty())
            || item
                .capabilities
                .equipment
                .as_ref()
                .is_some_and(|e| e.can_equip_quantity && !e.consumes_on.is_empty())
        {
            continue;
        }
        let bonuses = item
            .capabilities
            .toolbelt
            .as_ref()
            .and_then(|t| t.bonuses.as_ref())
            .or_else(|| {
                item.capabilities
                    .equipment
                    .as_ref()
                    .and_then(|e| e.bonuses.as_ref())
            });
        let Some(tag) = synergy_modifier_tag(bonuses) else {
            continue;
        };
        let strength: f64 = bonuses
            .map(|b| b.component.iter().map(|m| m.value.abs()).sum::<f64>())
            .unwrap_or(0.0);
        list.push((item.id.clone(), tag, strength));
    }
    let built = Arc::new(list);
    let mut guard = match lock.write() {
        Ok(g) => g,
        Err(e) => {
            lock.clear_poison();
            e.into_inner()
        }
    };
    guard.retain(|(w, _, _)| w.strong_count() > 0);
    if let Some((_, cached_fp, items)) = guard.iter_mut().find(|(w, _, _)| w.ptr_eq(&id)) {
        *cached_fp = fp;
        *items = Arc::clone(&built);
    } else {
        guard.push((id, fp, Arc::clone(&built)));
    }
    built
}

fn cached_required_toolbelt_access_items(
    catalog: &GameCatalog,
    skill_id: Option<&str>,
) -> std::sync::Arc<BTreeSet<String>> {
    use rustc_hash::FxHashMap;
    use std::sync::{Arc, OnceLock, RwLock, Weak};
    type AccessEntry = (
        Weak<()>,
        u64,
        FxHashMap<Option<String>, Arc<BTreeSet<String>>>,
    );
    static CACHE: OnceLock<RwLock<Vec<AccessEntry>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| RwLock::new(Vec::new()));
    let id = catalog.identity.downgrade();
    let fp = crate::chain::catalog_access_len_fingerprint(catalog);
    if let Ok(guard) = lock.read()
        && let Some((_, cached_fp, map)) = guard.iter().find(|(w, _, _)| w.ptr_eq(&id))
        && *cached_fp == fp
        && let Some(found) = match skill_id {
            Some(s) => map.get(&Some(s.to_owned())),
            None => map.get(&None),
        }
    {
        return Arc::clone(found);
    }
    let built = Arc::new(compute_required_toolbelt_access_items(catalog, skill_id));
    let mut guard = match lock.write() {
        Ok(g) => g,
        Err(e) => {
            lock.clear_poison();
            e.into_inner()
        }
    };
    guard.retain(|(w, _, _)| w.strong_count() > 0);
    let key = skill_id.map(str::to_owned);
    if let Some((_, cached_fp, map)) = guard.iter_mut().find(|(w, _, _)| w.ptr_eq(&id)) {
        if *cached_fp != fp {
            map.clear();
            *cached_fp = fp;
        }
        map.insert(key, Arc::clone(&built));
    } else {
        let mut map = FxHashMap::default();
        map.insert(key, Arc::clone(&built));
        guard.push((id, fp, map));
    }
    built
}

/// Collect all item IDs required by any `RequirementKind::ToolbeltItemEquipped` gate in `catalog`
/// (optionally scoped to `skill_id`), so `strip_consumable_toolbelt_items` never strips required
/// access consumables (e.g. Lockpicks, Keys, Torches, Slayer/Combat access items).
pub(crate) fn required_toolbelt_access_items(
    catalog: &GameCatalog,
    skill_id: Option<&str>,
) -> BTreeSet<String> {
    (*cached_required_toolbelt_access_items(catalog, skill_id)).clone()
}

fn compute_required_toolbelt_access_items(
    catalog: &GameCatalog,
    skill_id: Option<&str>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for sk in catalog.skills.values() {
        collect_toolbelt_access_item_ids(&sk.requirements, skill_id, &mut out);
    }
    for r in catalog.woodcutting_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_woodcutting_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.mining_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_mining_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.fishing_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_fishing_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.artisan_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_artisan_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.cooking_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_cooking_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.herblore_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_herblore_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.firemaking_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_firemaking_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for a in catalog.hunting_animals.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_hunting_animal_requirements(a),
            skill_id,
            &mut out,
        );
        collect_toolbelt_access_item_ids(&a.trapless_requirements, skill_id, &mut out);
    }
    for c in catalog.agility_courses.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_agility_course_requirements(c),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.thieving_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_thieving_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for d in catalog.thieving_distractions.values() {
        collect_toolbelt_access_item_ids(&d.requirements, skill_id, &mut out);
    }
    for c in catalog.astrology_constellations.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_astrology_constellation_requirements(c),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.farming_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_farming_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for r in catalog.grain_mill_recipes.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_grain_mill_recipe_requirements(r),
            skill_id,
            &mut out,
        );
    }
    for a in catalog.ranching_animals.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_ranching_animal_requirements(a),
            skill_id,
            &mut out,
        );
    }
    for a in catalog.combat_areas.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_combat_area_requirements(a),
            skill_id,
            &mut out,
        );
    }
    for d in catalog.dungeons.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_dungeon_requirements(d),
            skill_id,
            &mut out,
        );
    }
    for e in catalog.enemies.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_enemy_requirements(e),
            skill_id,
            &mut out,
        );
    }
    for m in catalog.slayer_masters.values() {
        collect_toolbelt_access_item_ids(
            &catalog.effective_slayer_master_requirements(m),
            skill_id,
            &mut out,
        );
    }
    out
}

/// Collect `ToolbeltItemEquipped` access item IDs required specifically by `target` (including
/// its parent skill requirements).
pub(crate) fn target_required_toolbelt_access_items(
    catalog: &GameCatalog,
    target: &SkillActionTarget,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let sid = target.skill_id();
    if let Some(sk) = catalog.skills.get(sid) {
        collect_toolbelt_access_item_ids(&sk.requirements, Some(sid), &mut out);
    }
    match target {
        SkillActionTarget::Woodcutting { recipe_id } => {
            if let Some(r) = catalog.woodcutting_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_woodcutting_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Mining { recipe_id } => {
            if let Some(r) = catalog.mining_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_mining_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Fishing { recipe_id, .. } => {
            if let Some(r) = catalog.fishing_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_fishing_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Artisan { recipe_id, .. } => {
            if let Some(r) = catalog.artisan_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_artisan_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Cooking { recipe_id } => {
            if let Some(r) = catalog.cooking_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_cooking_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Herblore { recipe_id } => {
            if let Some(r) = catalog.herblore_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_herblore_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Firemaking { recipe_id } => {
            if let Some(r) = catalog.firemaking_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_firemaking_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Hunting { animal_id } => {
            if let Some(a) = catalog.hunting_animals.get(animal_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_hunting_animal_requirements(a),
                    Some(sid),
                    &mut out,
                );
                collect_toolbelt_access_item_ids(&a.trapless_requirements, Some(sid), &mut out);
            }
        }
        SkillActionTarget::Agility { course_id, .. } => {
            if let Some(c) = catalog.agility_courses.get(course_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_agility_course_requirements(c),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Thieving { recipe_id } => {
            if let Some(r) = catalog.thieving_recipes.get(recipe_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_thieving_recipe_requirements(r),
                    Some(sid),
                    &mut out,
                );
            }
        }
        SkillActionTarget::Astrology { constellation_id } => {
            if let Some(c) = catalog.astrology_constellations.get(constellation_id) {
                collect_toolbelt_access_item_ids(
                    &catalog.effective_astrology_constellation_requirements(c),
                    Some(sid),
                    &mut out,
                );
            }
        }
    }
    out
}

/// Returns `true` if `item_id` is an explicit recipe ingredient of `target`.
pub(crate) fn target_has_recipe_ingredient(
    catalog: &GameCatalog,
    target: &SkillActionTarget,
    item_id: &str,
) -> bool {
    let items: &[mi2_data::ItemQty] = match target {
        SkillActionTarget::Artisan { recipe_id, .. } => catalog
            .artisan_recipes
            .get(recipe_id)
            .map_or(&[], |r| r.ingredients.items.as_slice()),
        SkillActionTarget::Cooking { recipe_id } => catalog
            .cooking_recipes
            .get(recipe_id)
            .map_or(&[], |r| r.ingredients.items.as_slice()),
        SkillActionTarget::Herblore { recipe_id } => catalog
            .herblore_recipes
            .get(recipe_id)
            .map_or(&[], |r| r.ingredients.items.as_slice()),
        SkillActionTarget::Firemaking { recipe_id } => catalog
            .firemaking_recipes
            .get(recipe_id)
            .map_or(&[], |r| r.ingredients.items.as_slice()),
        _ => &[],
    };
    items
        .iter()
        .any(|iq| iq.item_id == item_id && iq.quantity > 0)
}

/// Returns `true` iff `item_id` is an optional consumable toolbelt item stripped from the
/// loadout (and NOT an explicit recipe ingredient or required `ToolbeltItemEquipped` access
/// consumable of `target`).
pub(crate) fn is_stripped_optional_toolbelt_input(
    catalog: &GameCatalog,
    target: &SkillActionTarget,
    item_id: &str,
) -> bool {
    let is_consumable_toolbelt = catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.toolbelt.as_ref())
        .is_some_and(|tb| !tb.consumes_on.is_empty());
    if !is_consumable_toolbelt {
        return false;
    }
    !target_has_recipe_ingredient(catalog, target, item_id)
        && !target_required_toolbelt_access_items(catalog, target).contains(item_id)
}

fn strip_consumable_toolbelt_items_preserving(
    catalog: &GameCatalog,
    protected: &BTreeSet<String>,
    lo: &mut SkillLoadout,
) {
    if lo
        .potion
        .as_ref()
        .is_some_and(|p| !protected.contains(&p.item_id))
    {
        lo.potion = None;
    }
    lo.toolbelt.retain(|_, item_id| {
        protected.contains(item_id)
            || catalog
                .items
                .get(item_id)
                .and_then(|it| it.capabilities.toolbelt.as_ref())
                .is_none_or(|tb| tb.consumes_on.is_empty())
    });
    lo.equipment.retain(|_, item_id| {
        catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_none_or(|eq| !(eq.can_equip_quantity && !eq.consumes_on.is_empty()))
    });
    lo.extra_consumables.retain(|_, cfg| {
        protected.contains(&cfg.item_id)
            || catalog
                .items
                .get(&cfg.item_id)
                .and_then(|it| it.capabilities.toolbelt.as_ref())
                .is_none_or(|tb| tb.consumes_on.is_empty())
    });
}

/// Strip optional consumable toolbelt & consumable-charge equipment items (e.g., save-equipped
/// Combat Potions like `MagicPotionP1A`, `HerblorePotionP2B`, `CookingPotionP1A`,
/// `RabbitOvenMitts`, charges) while protecting required `ToolbeltItemEquipped` access
/// consumables for `skill_id` (or catalog-wide when `skill_id` is `None`).
pub(crate) fn strip_consumable_toolbelt_items_for_skill(
    catalog: &GameCatalog,
    skill_id: Option<&str>,
    lo: &mut SkillLoadout,
) {
    let protected = cached_required_toolbelt_access_items(catalog, skill_id);
    strip_consumable_toolbelt_items_preserving(catalog, &protected, lo);
}

/// Strip optional consumable toolbelt & consumable-charge equipment items while protecting
/// `ToolbeltItemEquipped` access consumables required by `target`.
pub(crate) fn strip_consumable_toolbelt_items_for_target(
    catalog: &GameCatalog,
    target: &SkillActionTarget,
    lo: &mut SkillLoadout,
) {
    let protected = target_required_toolbelt_access_items(catalog, target);
    strip_consumable_toolbelt_items_preserving(catalog, &protected, lo);
}

/// Strip optional consumable toolbelt & consumable-charge equipment items while protecting
/// any catalog-wide `ToolbeltItemEquipped` access consumables.
#[cfg(test)]
pub(crate) fn strip_consumable_toolbelt_items(catalog: &GameCatalog, lo: &mut SkillLoadout) {
    strip_consumable_toolbelt_items_for_skill(catalog, None, lo);
}

/// Rank renewable meals by expected healing per second of catching and
/// cooking. This is a shortlist estimate using the current level and base
/// intervals. The actual order replays both skills with their modifiers,
/// ingredients, failures, preservation, doubling and level gains.
pub(crate) fn simple_fast_food_score(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    item_id: &str,
    excluded: &BTreeSet<String>,
) -> Option<f64> {
    if upgrades::excludes_training(catalog, excluded, "MelvorBase:Cooking") {
        return None;
    }
    let food_cap = catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.food.as_ref())?;
    if food_cap.base_healing <= 0 || food_cap.base_healing > 800 {
        return None;
    }
    let proficiency = crate::skills::compute_cooking_proficiency(
        profile.skill_level("MelvorBase:Cooking").max(1),
        0.,
    );
    let mut best = 0.0_f64;
    for r in catalog.cooking_recipes.values() {
        if r.ingredients.items.len() == 1
            && r.ingredients.currencies.is_empty()
            && evaluate_requirements(
                &catalog.effective_cooking_recipe_requirements(r),
                profile,
                catalog,
            )
            .is_unlocked()
            && r.products.iter().any(|p| p.item_id == item_id)
            && profile
                .preferred_sources
                .get(item_id)
                .is_none_or(|pin| pin == &format!("recipe:MelvorBase:Cooking:{}", r.id))
        {
            let ingredient = &r.ingredients.items[0];
            let raw_id = &ingredient.item_id;
            let yield_per_cook =
                crate::skills::compute_cooking_success_chance(proficiency, r.difficulty.max(0.))
                    * r.products
                        .iter()
                        .filter(|p| p.item_id == item_id)
                        .map(|p| p.chance.clamp(0., 1.) * p.quantity.max(1) as f64)
                        .sum::<f64>();
            for s in catalog
                .acquisition_index
                .sources_for_item(raw_id, profile, false)
            {
                // Combat drops and containers are not renewable catch rates.
                // In particular, feeding a cow hunt with more Beef creates a cycle.
                if let mi2_data::acquisition::SourceKind::Gathering {
                    skill_id,
                    recipe_id,
                } = &s.kind
                    && skill_id == "MelvorBase:Fishing"
                    && let Some(fish) = catalog.fishing_recipes.get(recipe_id)
                    && let Some(rate) = s.expected_quantity_per_action.filter(|rate| *rate >= 0.45)
                    && profile
                        .preferred_sources
                        .get(raw_id)
                        .is_none_or(|pin| pin == &s.source_id)
                    && !crate::chain::probes::source_uses_excluded_skill(
                        catalog,
                        profile,
                        excluded,
                        &s.source_id,
                    )
                {
                    let catch_ms = (fish.base_min_interval + fish.base_max_interval) * 0.5;
                    let cook_ms =
                        r.base_interval + catch_ms * ingredient.quantity.max(1) as f64 / rate;
                    if cook_ms > 0. {
                        best = best
                            .max(1000. * food_cap.base_healing as f64 * yield_per_cook / cook_ms);
                    }
                }
            }
        }
    }
    (best.is_finite() && best > 0.).then_some(best)
}

/// Only change the provisioning kit on orders that may actually need a
/// fight. Applying a combat profile to every ingredient breaks sharing
/// across the many identical noncombat suborders in a rank scan.
pub(crate) fn needs_supply_fight(catalog: &GameCatalog, profile: &PlayerProfile, id: &str) -> bool {
    use mi2_data::acquisition::SourceKind;
    fn visit(c: &GameCatalog, p: &PlayerProfile, id: &str, seen: &mut BTreeSet<String>) -> bool {
        if !seen.insert(id.to_owned()) {
            return false;
        }
        let sources = if c.currencies.contains_key(id) {
            c.acquisition_index.sources_for_currency(id, p, false)
        } else {
            c.acquisition_index.sources_for_item(id, p, false)
        };
        sources
            .iter()
            .filter(|s| {
                p.preferred_sources
                    .get(id)
                    .is_none_or(|pin| pin == &s.source_id)
            })
            .any(|s| match &s.kind {
                SourceKind::CombatDrop { .. }
                | SourceKind::DungeonReward { .. }
                | SourceKind::CombatAreaReward { .. }
                | SourceKind::SlayerMaster { .. } => true,
                // Arrows need headless arrows, which in turn need feathers.
                // A recipe pin on the parent does not pay for those kills.
                SourceKind::Recipe { .. } | SourceKind::ShopPurchase { .. } => {
                    let costs = crate::chain::source_direct_costs(c, &s.kind);
                    costs
                        .items
                        .iter()
                        .any(|line| line.quantity > 0 && visit(c, p, &line.item_id, seen))
                        || costs.currencies.iter().any(|line| {
                            line.quantity > 0
                                && !crate::chain::is_gp_currency(&line.currency_id)
                                && visit(c, p, &line.currency_id, seen)
                        })
                }
                SourceKind::Openable { container_item_id } => visit(c, p, container_item_id, seen),
                _ => false,
            })
    }
    id == "MelvorBase:PrayerPoints" || visit(catalog, profile, id, &mut BTreeSet::new())
}

/// Pin the same affordable candidate for both the quote and the order.
/// A shop can supply arrows whose tips are still locked.
pub(crate) fn ammo_source(
    catalog: &GameCatalog,
    p: &PlayerProfile,
    id: &str,
    excluded: &BTreeSet<String>,
) -> Option<String> {
    crate::optimizer::ammo::refill(catalog, p, id, excluded).map(|s| s.source_id)
}

pub(crate) fn needs_supply_kit(catalog: &GameCatalog, p: &PlayerProfile, id: &str) -> bool {
    crate::optimizer::ammo::is_ammo(catalog, id) || needs_supply_fight(catalog, p, id)
}

/// Keep supply estimates and the replay on the same choice of producer.
pub(crate) fn prepare_supply_kit(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    excluded: &BTreeSet<String>,
    id: &str,
) {
    if let Some(source) = ammo_source(catalog, profile, id, excluded) {
        profile.preferred_sources.insert(id.to_owned(), source);
        if !needs_supply_fight(catalog, profile, id) {
            return;
        }
    }
    fund_combat_rations(catalog, profile, excluded, id == "MelvorBase:PrayerPoints");
}

/// Use a real ingredient chain to replenish food during supply fights.
/// Depleting one starter ration is not sufficient for a large bone order.
/// This only touches a chain request, never the player's saved loadout.
pub(crate) fn fund_combat_rations(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    excluded: &BTreeSet<String>,
    bones: bool,
) {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let combat = "MelvorBase:Combat";
    let fallback = best_renewable_food(catalog, profile, excluded);
    let mut renew = BTreeSet::new();
    for kit in profile
        .skill_loadouts
        .get(combat)
        .into_iter()
        .chain(profile.slayer_preferences.enemy_loadouts.values())
    {
        if let Some(food) = kit
            .food
            .as_ref()
            .filter(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
            && simple_fast_food_score(catalog, profile, &food.item_id, excluded).is_some()
        {
            renew.insert(food.item_id.clone());
        }
    }
    // Keep finite ammunition and runes for the intended training fight.
    // Spending them on a suborder (often their own ingredients) can make
    // that fight impossible. Only substitute an owned, permitted weapon.
    let finite_attack = profile.skill_loadouts.get(combat).is_some_and(|kit| {
        use crate::combat::tick::{
            resolved_loadout_ammo_depletes, resolved_loadout_ammo_id, resolved_loadout_spell_id,
        };
        resolved_loadout_ammo_id(catalog, kit)
            .is_some_and(|id| resolved_loadout_ammo_depletes(catalog, kit, &id))
            || kit.rune_depletion_mode == DepletionMode::Deplete
                && resolved_loadout_spell_id(catalog, Some(profile), kit, false).is_some()
    });
    if bones
        || finite_attack
        || profile
            .skill_loadouts
            .get(combat)
            .is_none_or(|kit| !kit.equipment.contains_key("MelvorBase:Weapon"))
    {
        let melee = crate::optimizer::combat_presets(catalog, profile, false, |stance| {
            stance.combat_style == "MelvorBase:Melee"
                && !stance_trains_excluded_skill(catalog, excluded, &stance.id)
        })
        .into_iter()
        .filter(|preset| !preset.is_equipped_baseline)
        .map(|p| p.loadout)
        .find(|lo| {
            lo.attack_stance
                .as_ref()
                .and_then(|id| catalog.attack_stances.get(id))
                .is_some_and(|s| {
                    s.combat_style == "MelvorBase:Melee"
                        && !stance_trains_excluded_skill(catalog, excluded, &s.id)
                })
        });
        let kit = profile
            .skill_loadouts
            .entry(combat.to_string())
            .or_default();
        if let Some(gear) = melee {
            *kit = gear;
        }
        // Spending points to obtain the bones used to fund those same prayers
        // is a cycle. Equip a renewable food even when all of it is reserved.
        kit.prayers.clear();
    }
    if let Some(id) = fallback {
        let kit = profile
            .skill_loadouts
            .entry(combat.to_string())
            .or_default();
        if bones
            || kit.food.as_ref().is_none_or(|f| {
                f.enabled
                    && f.depletion_mode == DepletionMode::Deplete
                    && !renew.contains(&f.item_id)
            })
        {
            kit.food = Some(ConsumableSlotConfig::new(id, DepletionMode::SelfSustain));
        }
    }
    for kit in profile
        .skill_loadouts
        .get_mut(combat)
        .into_iter()
        .chain(profile.slayer_preferences.enemy_loadouts.values_mut())
    {
        if bones {
            kit.prayers.clear();
        }
        if let Some(food) = kit.food.as_mut().filter(|f| {
            f.enabled && f.depletion_mode == DepletionMode::Deplete && renew.contains(&f.item_id)
        }) {
            food.depletion_mode = DepletionMode::SelfSustain;
            food.quantity_override = None;
        }
    }
}

/// The best unlocked cooked fish by healing per second of prep. Other owned food can
/// cover a short fight, but cannot be assumed available for an entire rank.
pub(crate) fn best_renewable_food(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
) -> Option<String> {
    let simple_best = catalog
        .items
        .values()
        .filter_map(|it| {
            Some((
                it.id.as_str(),
                simple_fast_food_score(catalog, profile, &it.id, excluded)?,
            ))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(b.0)));
    simple_best.map(|(id, _)| id.to_string())
}

pub(crate) fn pick_best_probe_food(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
) -> Option<String> {
    if let Some(id) = best_renewable_food(catalog, profile, excluded) {
        return Some(id);
    }
    // 2. Fallback: highest-healing food currently stocked in bank or consumables.
    let owned_best = catalog
        .items
        .values()
        .filter(|it| {
            it.capabilities
                .food
                .as_ref()
                .is_some_and(|f| f.base_healing > 0)
                && (profile.owned_pool.bank_quantity(&it.id) > 0
                    || profile.owned_pool.consumable_quantity(&it.id) > 0)
        })
        .max_by_key(|it| it.capabilities.food.as_ref().map_or(0, |f| f.base_healing));
    if let Some(f) = owned_best {
        return Some(f.id.clone());
    }
    // 3. Last resort: any edible food in catalog.
    catalog
        .items
        .values()
        .filter(|it| {
            it.capabilities
                .food
                .as_ref()
                .is_some_and(|f| f.base_healing > 0)
                && catalog
                    .acquisition_index
                    .sources_for_item(&it.id, profile, false)
                    .iter()
                    .any(|source| {
                        source.kind != mi2_data::acquisition::SourceKind::UseBankStock
                            && !crate::chain::probes::source_uses_excluded_skill(
                                catalog,
                                profile,
                                excluded,
                                &source.source_id,
                            )
                    })
        })
        .max_by_key(|it| it.capabilities.food.as_ref().map_or(0, |f| f.base_healing))
        .map(|it| it.id.clone())
}

/// Strength ranking key for a `MagicSpell`: in live `mi2-data`, `sp.stats.power_ratings`
/// is empty on spells, so rank primarily by Magic unlock level (e.g. Air Torrent 90 > Air Crush
/// 70 > Air Vortex 60 > Air Surge 50 > Air Wave 40 > Air Blast 30 > Air Bolt 20 > Air Strike 1),
/// with any positive `power_ratings` / `stats` sum as secondary tie-breaker!
pub(crate) fn spell_strength_key(sp: &mi2_data::MagicSpell) -> (u32, i64) {
    let req_lvl = sp
        .unlock_requirements
        .iter()
        .filter_map(|r| match &r.kind {
            RequirementKind::Level { level, .. } => Some(*level),
            _ => None,
        })
        .max()
        .unwrap_or(1);
    let pwr: f64 = sp.stats.power_ratings.values().copied().sum::<f64>()
        + sp.stats.stats.values().copied().sum::<f64>();
    (req_lvl, (pwr * 100.0).round() as i64)
}

/// Equip the best unlocked Magic spell matching the weapon's elements (or default element)
/// and return the spell's rune item IDs so callers can seed probe stock or check bank stock.
pub(crate) fn pick_best_unlocked_spell(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
) -> Option<(String, Vec<String>)> {
    let weapon_elements: Vec<String> = loadout
        .equipment
        .get(WEAPON_SLOT)
        .and_then(|id| catalog.items.get(id))
        .and_then(|it| it.capabilities.weapon.as_ref())
        .map(|w| w.elements.clone())
        .unwrap_or_default();

    let best = catalog
        .magic_spells
        .values()
        .filter(|sp| {
            let el_ok =
                weapon_elements.is_empty() || weapon_elements.iter().any(|el| el == &sp.element);
            el_ok
                && evaluate_requirements(
                    &catalog.effective_magic_spell_requirements(sp),
                    profile,
                    catalog,
                )
                .is_unlocked()
        })
        .max_by(|a, b| {
            spell_strength_key(a)
                .cmp(&spell_strength_key(b))
                .then_with(|| a.id.cmp(&b.id))
        })?;

    let runes = best
        .rune_costs
        .iter()
        .filter(|r| r.quantity > 0)
        .map(|r| r.item_id.clone())
        .collect();
    Some((best.id.clone(), runes))
}

/// Choose the highest-throughput edible food whose Cooking column AND raw-ingredient producer
/// (`>= 5/hr` from zero-input gathering, or shop-buyable / large bank stock) BOTH exist inside
/// `columns`! Guarantees the LP has a fast, strictly feasible supply chain for combat food.
fn pick_best_matrix_food(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    columns: &[ActivityColumn],
    base_columns: Option<&[ActivityColumn]>,
    excluded: &BTreeSet<String>,
) -> Option<String> {
    // 1. Collect all items ACTUALLY produced at >= 5/hr by zero-input Active gathering columns
    // (or unlimited repeatable Shop purchases). NEVER count finite starting bank stock here —
    // otherwise a finite stack like 1,000 Raw Pike tricks the LP into picking Pike with zero
    // Fishing producer, causing unsolvable Ranged/Combat LP deficits once starting stock runs out!
    let mut fast_raw: BTreeMap<String, f64> = BTreeMap::new();
    for shop in catalog.shop_purchases.values() {
        if shop.default_buy_limit == 0
            && evaluate_requirements(
                &catalog.effective_shop_purchase_requirements(shop),
                profile,
                catalog,
            )
            .is_unlocked()
        {
            for it in &shop.provides.items {
                if it.quantity > 0 {
                    fast_raw
                        .entry(it.item_id.clone())
                        .and_modify(|r| *r = r.max(200.0))
                        .or_insert(200.0);
                }
            }
        }
    }
    for col in columns.iter().chain(base_columns.into_iter().flatten()) {
        if matches!(col.kind, ActivityKind::Active)
            && col.requires_unlock_id.is_none()
            && col.inputs_per_unit.is_empty()
        {
            for (iid, &rate) in &col.outputs_per_unit {
                if rate >= 5.0 {
                    fast_raw
                        .entry(iid.clone())
                        .and_modify(|r| *r = r.max(rate))
                        .or_insert(rate);
                }
            }
        }
    }

    // 2. Find the best edible food produced by an UNLOCKED BASE Active Cooking column whose
    // inputs are ALL in `fast_raw` (ranking by `base_healing * min_input_rate.min(200)`).
    let mut best: Option<(String, f64)> = None;
    for col in columns.iter().chain(base_columns.into_iter().flatten()) {
        if !matches!(col.kind, ActivityKind::Active)
            || col.requires_unlock_id.is_some()
            || col.primary_skill_id.as_deref() != Some("MelvorBase:Cooking")
            || col.inputs_per_unit.is_empty()
        {
            continue;
        }
        let mut min_raw_rate = f64::INFINITY;
        let mut all_ok = true;
        for iid in col.inputs_per_unit.keys() {
            if let Some(&r) = fast_raw.get(iid) {
                min_raw_rate = min_raw_rate.min(r);
            } else {
                all_ok = false;
                break;
            }
        }
        if !all_ok {
            continue;
        }
        for (oid, &rate) in &col.outputs_per_unit {
            if rate < 10.0 {
                continue;
            }
            if let Some(heal) = catalog
                .items
                .get(oid)
                .and_then(|it| it.capabilities.food.as_ref())
                .map(|f| f.base_healing)
                && heal > 0
                && heal <= 800
            {
                let score = (heal as f64) * min_raw_rate.min(350.0);
                if best.as_ref().is_none_or(|b| score > b.1) {
                    best = Some((oid.clone(), score));
                }
            }
        }
    }
    best.map(|(id, _)| id)
        .or_else(|| pick_best_probe_food(catalog, profile, excluded))
}

/// Return `true` if `stance_id` grants combat XP in any skill excluded by `excluded_skills`.
pub(crate) fn stance_trains_excluded_skill(
    catalog: &GameCatalog,
    excluded_skills: &BTreeSet<String>,
    stance_id: &str,
) -> bool {
    catalog.attack_stances.get(stance_id).is_some_and(|st| {
        st.experience_gain.iter().any(|g| {
            g.experience_per_damage > 0.0
                && upgrades::excludes_training(catalog, excluded_skills, &g.skill_id)
        })
    })
}

/// Return `true` if `xp_gained` awards positive XP in any skill excluded by `excluded_skills`.
pub(crate) fn xp_map_trains_excluded(
    catalog: &GameCatalog,
    excluded_skills: &BTreeSet<String>,
    xp_gained: &BTreeMap<String, f64>,
) -> bool {
    xp_gained
        .iter()
        .any(|(sk, &xp)| xp > 0.0 && upgrades::excludes_training(catalog, excluded_skills, sk))
}

/// Resolve the equipped weapon's allowed stances (matching `combat/tick.rs:1797-1814`) and
/// ensure `lo.attack_stance` is set to a valid, non-excluded stance (preferring one that
/// trains `preferred_skill` when specified). Returns `false` if NO non-excluded stance exists
/// on the currently equipped weapon.
pub(crate) fn training_stance(
    catalog: &GameCatalog,
    excluded: &BTreeSet<String>,
    stance: &str,
    skill: &str,
) -> bool {
    !stance_trains_excluded_skill(catalog, excluded, stance)
        && catalog.attack_stances.get(stance).is_some_and(|st| {
            st.experience_gain
                .iter()
                .any(|g| g.skill_id == skill && g.experience_per_damage > 0.)
        })
}

pub(crate) fn ensure_legal_combat_stance(
    catalog: &GameCatalog,
    excluded_skills: &BTreeSet<String>,
    preferred_skill: &str,
    lo: &mut SkillLoadout,
) -> bool {
    let weapon_type_id = lo
        .equipment
        .get(WEAPON_SLOT)
        .and_then(|wid| catalog.items.get(wid))
        .and_then(|i| i.capabilities.weapon.as_ref())
        .map(|w| w.weapon_type.as_str())
        .unwrap_or("MelvorBase:Melee");
    // A weapon that only grants the requested XP via an excluded split
    // stance must not force unrelated training. Unarmed melee can be legal.
    if matches!(
        preferred_skill,
        "MelvorBase:Attack" | "MelvorBase:Strength" | "MelvorBase:Defence"
    ) && weapon_type_id != "MelvorBase:Melee"
        && !catalog.weapon_types.get(weapon_type_id).is_some_and(|w| {
            w.stances
                .iter()
                .any(|s| training_stance(catalog, excluded_skills, s, preferred_skill))
        })
        && let Some(stance) = catalog.weapon_types.get("MelvorBase:Melee").and_then(|w| {
            w.stances
                .iter()
                .find(|s| training_stance(catalog, excluded_skills, s, preferred_skill))
        })
    {
        lo.equipment.remove(WEAPON_SLOT);
        lo.attack_stance = Some(stance.clone());
        lo.ammo = None;
        lo.equipment.remove("MelvorBase:Ammo");
        lo.magic_spell = None;
        lo.magic_imbuement = None;
        return true;
    }
    let fallback_stances = vec!["MelvorBase:Stab".to_string()];
    let allowed: &[String] = catalog
        .weapon_types
        .get(weapon_type_id)
        .map(|wt| wt.stances.as_slice())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_stances.as_slice());

    let stance_trains = |stance_id: &str, sid: &str| {
        !sid.is_empty()
            && catalog.attack_stances.get(stance_id).is_some_and(|st| {
                st.experience_gain
                    .iter()
                    .any(|g| g.skill_id == sid && g.experience_per_damage > 0.0)
            })
    };

    // Keep current stance ONLY if it is explicitly set, valid for this weapon, non-excluded,
    // and (when `preferred_skill` has a matching non-excluded stance) trains `preferred_skill`.
    let preferred_stance = allowed.iter().find(|st| {
        !stance_trains_excluded_skill(catalog, excluded_skills, st)
            && stance_trains(st, preferred_skill)
    });
    if let Some(cur) = lo.attack_stance.as_deref()
        && allowed.iter().any(|a| a == cur)
        && !stance_trains_excluded_skill(catalog, excluded_skills, cur)
        && (preferred_stance.is_none() || stance_trains(cur, preferred_skill))
    {
        return true;
    }
    if let Some(st) = preferred_stance {
        lo.attack_stance = Some(st.clone());
        return true;
    }
    if let Some(any_ok) = allowed
        .iter()
        .find(|st| !stance_trains_excluded_skill(catalog, excluded_skills, st))
    {
        lo.attack_stance = Some(any_ok.clone());
        return true;
    }
    false
}

/// Ordered candidate combat styles for training `Hitpoints`, `Prayer`, or `Slayer`,
/// filtered strictly by `!upgrades::excludes_training(catalog, excluded_skills, s)`.
pub(crate) fn allowed_general_combat_styles(
    catalog: &GameCatalog,
    excluded_skills: &BTreeSet<String>,
) -> Vec<&'static str> {
    [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        RANGED,
        MAGIC,
    ]
    .into_iter()
    .filter(|&s| !upgrades::excludes_training(catalog, excluded_skills, s))
    .collect()
}

/// Infer the combat style to use for `Hitpoints`, `Prayer`, or `Slayer`:
/// 1. Prefer the style of the current combat loadout's equipped weapon / active stance
///    (provided that style is non-excluded and has a legal non-excluded stance).
/// 2. Fall back to the highest-level non-excluded style in [`allowed_general_combat_styles`]
///    (preserving canonical order on ties).
pub(crate) fn infer_general_combat_style(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    lo: &SkillLoadout,
    excluded_skills: &BTreeSet<String>,
) -> &'static str {
    let allowed = allowed_general_combat_styles(catalog, excluded_skills);
    if allowed.is_empty() {
        return "";
    }

    let style_from_stance = |stance_id: &str| -> Option<&'static str> {
        if stance_trains_excluded_skill(catalog, excluded_skills, stance_id) {
            return None;
        }
        let st = catalog.attack_stances.get(stance_id)?;
        let trains = |sid: &str| {
            st.experience_gain
                .iter()
                .any(|g| g.skill_id == sid && g.experience_per_damage > 0.0)
        };
        for primary in [RANGED, MAGIC] {
            if allowed.contains(&primary) && trains(primary) {
                return Some(primary);
            }
        }
        let mut best: Option<(&'static str, u32)> = None;
        for &cand in &allowed {
            if matches!(cand, RANGED | MAGIC) || !trains(cand) {
                continue;
            }
            let lvl = profile.skill_level(cand);
            if best.is_none_or(|(_, bl)| lvl > bl) {
                best = Some((cand, lvl));
            }
        }
        best.map(|(s, _)| s)
    };

    let weapon_stances: Option<&[String]> = lo
        .equipment
        .get(WEAPON_SLOT)
        .and_then(|wid| catalog.items.get(wid))
        .and_then(|it| it.capabilities.weapon.as_ref())
        .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
        .map(|wt| wt.stances.as_slice())
        .filter(|s| !s.is_empty());

    if let Some(cur_stance) = lo.attack_stance.as_deref()
        && weapon_stances.is_none_or(|ws| ws.iter().any(|s| s == cur_stance))
        && let Some(style) = style_from_stance(cur_stance)
    {
        return style;
    }

    if let Some(ws) = weapon_stances {
        for primary in [RANGED, MAGIC] {
            if allowed.contains(&primary)
                && ws.iter().any(|st| style_from_stance(st) == Some(primary))
            {
                return primary;
            }
        }
        let mut best_melee: Option<(&'static str, u32)> = None;
        for st in ws {
            if let Some(style) = style_from_stance(st) {
                let lvl = profile.skill_level(style);
                if best_melee.is_none_or(|(_, bl)| lvl > bl) {
                    best_melee = Some((style, lvl));
                }
            }
        }
        if let Some((style, _)) = best_melee {
            return style;
        }
    }

    let mut best_style = allowed[0];
    let mut best_lvl = profile.skill_level(best_style);
    for &style in &allowed[1..] {
        let lvl = profile.skill_level(style);
        if lvl > best_lvl {
            best_lvl = lvl;
            best_style = style;
        }
    }
    best_style
}

/// Prepare a projected profile for combat rate probing so Ranged (ammo), Magic (spell + runes),
/// Prayer (prayers + prayer points), and Food all have preview stock during the 0.25h rate
/// measurement while keeping `DepletionMode::Deplete` so exact consumption rates are captured
/// in `inputs_per_unit` and `currency_net_per_unit`.
fn prepare_combat_probe_profile(
    catalog: &GameCatalog,
    projected: &mut PlayerProfile,
    skill_id: &str,
    with_prayer: bool,
    preferred_food: Option<&str>,
    produced_in_matrix: &BTreeSet<String>,
    excluded_skills: &BTreeSet<String>,
) {
    let mut lo = projected.loadout_for_skill(COMBAT);
    // Strip any inherited consumable toolbelt potions/charges (e.g., MagicPotionP1A in toolbelt!)
    // while preserving required Combat `ToolbeltItemEquipped` access consumables.
    strip_consumable_toolbelt_items_for_skill(catalog, Some(COMBAT), &mut lo);
    if upgrades::excludes_training(catalog, excluded_skills, PRAYER) {
        lo.prayers.clear();
    }

    // 1. Always equip the matrix-verified fast 1-ingredient cooked food (or best simple food)
    // and seed preview stock for the 0.25h rate measurement.
    let food_id = preferred_food
        .map(str::to_string)
        .or_else(|| pick_best_probe_food(catalog, projected, excluded_skills));
    if let Some(fid) = food_id {
        lo.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
            &fid,
            mi2_data::profile::DepletionMode::Deplete,
        ));
        let cur = projected.owned_pool.bank_quantity(&fid);
        if cur < 50_000 {
            projected.owned_pool.set_bank_quantity(&fid, 50_000);
            projected.owned_pool.set_consumable_quantity(&fid, 50_000);
        }
    }

    // 1b. Determine the effective weapon style, strictly honoring `excluded_skills`!
    let effective_style = match skill_id {
        "MelvorBase:Hitpoints" | PRAYER | SLAYER => {
            infer_general_combat_style(catalog, projected, &lo, excluded_skills)
        }
        other => other,
    };
    let melee_stance_target = match effective_style {
        "MelvorBase:Attack" | "MelvorBase:Strength" | "MelvorBase:Defence" => Some(effective_style),
        _ => None,
    };
    if let Some(melee_sid) = melee_stance_target {
        let trainable = |id: &str| training_stance(catalog, excluded_skills, id, melee_sid);
        let weapon_slot = upgrades::UpgradeSlot::Equipment(WEAPON_SLOT.into());
        let has_owned = catalog.items.values().any(|it| {
            upgrades::profile_owns(projected, &it.id)
                && upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &weapon_slot)
                && it
                    .capabilities
                    .weapon
                    .as_ref()
                    .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                    .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
        });
        if !has_owned
            && let Some(starter) = catalog
                .items
                .values()
                .filter(|it| {
                    upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &weapon_slot)
                        && it
                            .capabilities
                            .weapon
                            .as_ref()
                            .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                            .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
                        && catalog
                            .acquisition_index
                            .sources_for_item(&it.id, projected, false)
                            .iter()
                            .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                })
                .min_by_key(|it| {
                    it.capabilities
                        .equipment
                        .as_ref()
                        .map_or(0, |e| e.requirements.len())
                })
        {
            projected.owned_pool.set_bank_quantity(&starter.id, 1);
            lo.equipment.insert(WEAPON_SLOT.into(), starter.id.clone());
        }
    }

    // 2. For Ranged, ensure matching ammo (and an obtainable unlocked weapon if player owns none)
    // is available during rate probing so LP can discover Ranged columns + arrow consumption.
    if effective_style == RANGED {
        let trainable = |id: &str| training_stance(catalog, excluded_skills, id, RANGED);
        let weapon_slot = upgrades::UpgradeSlot::Equipment(WEAPON_SLOT.into());
        let has_owned_ranged = catalog.items.values().any(|it| {
            upgrades::profile_owns(projected, &it.id)
                && upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &weapon_slot)
                && it
                    .capabilities
                    .weapon
                    .as_ref()
                    .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                    .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
        });
        if !has_owned_ranged
            && let Some(starter) = catalog
                .items
                .values()
                .filter(|it| {
                    upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &weapon_slot)
                        && it
                            .capabilities
                            .weapon
                            .as_ref()
                            .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                            .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
                        && catalog
                            .acquisition_index
                            .sources_for_item(&it.id, projected, false)
                            .iter()
                            .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                })
                .min_by_key(|it| {
                    it.capabilities
                        .equipment
                        .as_ref()
                        .map_or(0, |e| e.requirements.len())
                })
        {
            projected.owned_pool.set_bank_quantity(&starter.id, 1);
            lo.equipment.insert(WEAPON_SLOT.into(), starter.id.clone());
        }
        // Seed preview ammo for every owned unlocked ranged weapon's required_ammo_type.
        let ammo_slot = upgrades::UpgradeSlot::Equipment("MelvorBase:Ammo".into());
        let required_ammo_types: BTreeSet<String> = catalog
            .items
            .values()
            .filter(|it| {
                upgrades::profile_owns(projected, &it.id)
                    && upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &weapon_slot)
            })
            .filter_map(|it| {
                it.capabilities
                    .weapon
                    .as_ref()
                    .and_then(|w| w.required_ammo_type.clone())
            })
            .collect();
        for req_type in required_ammo_types {
            // Strongly prefer ammo ACTUALLY produced by a column in `produced_in_matrix`
            // (e.g. Fletching arrows/bolts!) so the LP NEVER stalls when finite bank-only ammo
            // runs out!
            let best_ammo = catalog
                .items
                .values()
                .filter(|it| {
                    upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &ammo_slot)
                        && it
                            .capabilities
                            .equipment
                            .as_ref()
                            .is_some_and(|eq| eq.ammo_type.as_deref() == Some(req_type.as_str()))
                        && (produced_in_matrix.contains(&it.id)
                            || upgrades::profile_owns(projected, &it.id)
                            || catalog
                                .acquisition_index
                                .sources_for_item(&it.id, projected, false)
                                .iter()
                                .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock))
                })
                .max_by(|a, b| {
                    let prod_a = produced_in_matrix.contains(&a.id);
                    let prod_b = produced_in_matrix.contains(&b.id);
                    prod_a.cmp(&prod_b).then_with(|| {
                        let owned_a = upgrades::profile_owns(projected, &a.id);
                        let owned_b = upgrades::profile_owns(projected, &b.id);
                        owned_a.cmp(&owned_b).then_with(|| {
                            let pa: f64 = a
                                .capabilities
                                .equipment
                                .as_ref()
                                .map_or(0.0, |e| e.stats.power_ratings.values().sum());
                            let pb: f64 = b
                                .capabilities
                                .equipment
                                .as_ref()
                                .map_or(0.0, |e| e.stats.power_ratings.values().sum());
                            pa.total_cmp(&pb)
                        })
                    })
                });
            if let Some(ammo) = best_ammo {
                lo.ammo = Some(mi2_data::profile::ConsumableSlotConfig::new(
                    &ammo.id,
                    mi2_data::profile::DepletionMode::Deplete,
                ));
                lo.equipment
                    .insert("MelvorBase:Ammo".into(), ammo.id.clone());
                let cur = projected.owned_pool.bank_quantity(&ammo.id);
                if cur < 50_000 {
                    projected.owned_pool.set_bank_quantity(&ammo.id, 50_000);
                    projected
                        .owned_pool
                        .set_consumable_quantity(&ammo.id, 50_000);
                }
            }
        }
    }

    // 3. For Magic, ensure an obtainable unlocked magic weapon (if none owned), best unlocked
    // spell, and preview rune stock so LP discovers Magic columns + real rune consumption!
    if effective_style == MAGIC {
        let trainable = |id: &str| training_stance(catalog, excluded_skills, id, MAGIC);
        let weapon_slot = upgrades::UpgradeSlot::Equipment(WEAPON_SLOT.into());
        let has_owned_magic = catalog.items.values().any(|it| {
            upgrades::profile_owns(projected, &it.id)
                && upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &weapon_slot)
                && it
                    .capabilities
                    .weapon
                    .as_ref()
                    .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                    .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
        });
        if !has_owned_magic
            && let Some(starter) = catalog
                .items
                .values()
                .filter(|it| {
                    upgrades::gear_requirements_met(catalog, projected, COMBAT, it, &weapon_slot)
                        && it
                            .capabilities
                            .weapon
                            .as_ref()
                            .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                            .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
                        && catalog
                            .acquisition_index
                            .sources_for_item(&it.id, projected, false)
                            .iter()
                            .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                })
                .min_by_key(|it| {
                    it.capabilities
                        .equipment
                        .as_ref()
                        .map_or(0, |e| e.requirements.len())
                })
        {
            projected.owned_pool.set_bank_quantity(&starter.id, 1);
            lo.equipment.insert(WEAPON_SLOT.into(), starter.id.clone());
        }
        if let Some((spell_id, runes)) = pick_best_unlocked_spell(catalog, projected, &lo) {
            lo.magic_spell = Some(spell_id);
            lo.rune_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
            for rid in runes {
                let cur = projected.owned_pool.bank_quantity(&rid);
                if cur < 50_000 {
                    projected.owned_pool.set_bank_quantity(&rid, 50_000);
                    projected.owned_pool.set_consumable_quantity(&rid, 50_000);
                }
            }
        }
    }

    // 4. For Prayer (or Prayer-synergy variants), activate best unlocked prayers + preview points.
    if with_prayer && equip_best_unlocked_prayers(catalog, projected, &mut lo) {
        let cur = projected.owned_pool.currency(PRAYER_POINTS).max(0);
        if cur < 500_000 {
            projected.owned_pool.set_currency(PRAYER_POINTS, 500_000);
        }
    }

    // 5. Assign an explicit non-excluded attack stance (so Slayer/Hitpoints/Prayer never fall
    // back to `allowed[0]` = Stab when Attack is excluded!) and sanitize any per-enemy Slayer
    // overrides against `excluded_skills` + finite depletion modes.
    let _ = ensure_legal_combat_stance(catalog, excluded_skills, effective_style, &mut lo);
    projected.skill_loadouts.insert(COMBAT.into(), lo);

    let prayer_excluded = upgrades::excludes_training(catalog, excluded_skills, PRAYER);
    projected
        .slayer_preferences
        .enemy_loadouts
        .retain(|_, ov_lo| {
            strip_consumable_toolbelt_items_for_skill(catalog, Some(COMBAT), ov_lo);
            if prayer_excluded {
                ov_lo.prayers.clear();
            }
            for slot_cfg in [
                &mut ov_lo.food,
                &mut ov_lo.ammo,
                &mut ov_lo.potion,
                &mut ov_lo.trap,
                &mut ov_lo.bait,
            ]
            .into_iter()
            .flatten()
            {
                slot_cfg.depletion_mode = mi2_data::profile::DepletionMode::Deplete;
                slot_cfg.quantity_override = None;
            }
            for slot_cfg in ov_lo.extra_consumables.values_mut() {
                slot_cfg.depletion_mode = mi2_data::profile::DepletionMode::Deplete;
                slot_cfg.quantity_override = None;
            }
            ov_lo.rune_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
            ov_lo.prayer_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
            ensure_legal_combat_stance(catalog, excluded_skills, effective_style, ov_lo)
        });
}

/// A short random draw can miss a dangerous first assignment. Check every
/// eligible enemy in its own area and loadout, including unaffordable skips.
pub(super) fn safe_slayer_pool(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master: &mi2_data::SlayerMaster,
) -> bool {
    let pool = crate::combat::slayer::slayer_supply_pool(catalog, profile, master, false);
    let config = CombatSimConfig {
        slayer_master_id: Some(master.id.clone()),
        fighting_slayer_task: true,
        time_weather: Some(profile.time_weather.clone()),
        collect_stat_provenance: false,
        ..Default::default()
    };
    !pool.is_empty()
        && pool.iter().all(|(enemy, area)| {
            let loadout = profile.loadout_for_enemy(enemy);
            crate::combat::build_worst_snapshot_and_summary_with_cfg(
                catalog,
                profile,
                &loadout,
                enemy,
                Some(area),
                &config,
            )
            .is_some_and(|(_, summary)| !summary.lethal_oneshot_warning)
        })
}

#[allow(clippy::too_many_arguments)]
fn probe_combat_columns(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_epochs: &BTreeMap<String, Vec<EpochSpec>>,
    targets: &BTreeMap<String, u32>,
    excluded_skills: &BTreeSet<String>,
    only_skills: Option<&BTreeSet<String>>,
    preferred_food: Option<&str>,
    produced_in_matrix: &BTreeSet<String>,
    token: &SimJobToken,
) -> Vec<ActivityColumn> {
    let mut jobs: Vec<CombatProbeJob> = Vec::new();
    let prayer_targeted = targets.contains_key(PRAYER);

    for (skill_id, epochs) in skill_epochs {
        if !catalog.skills.get(skill_id).is_some_and(|s| s.is_combat) {
            continue;
        }
        if only_skills.is_some_and(|set| !set.contains(skill_id) && !set.contains(COMBAT)) {
            continue;
        }
        // Strictly honor individual combat skill exclusions for non-target skills (F8).
        if !targets.contains_key(skill_id)
            && upgrades::excludes_training(catalog, excluded_skills, skill_id)
        {
            continue;
        }
        // Only probe full epochs for targeted combat skills; untargeted combat skills get epoch 0.
        let max_ep = if targets.contains_key(skill_id) {
            epochs.len()
        } else {
            1.min(epochs.len())
        };
        for ep in epochs.iter().take(max_ep) {
            let mut projected = profile.clone();
            // Epoch 0 keeps other combat skills at the player's REAL starting levels so
            // early combat columns are strictly safe at current Defence/Hitpoints!
            // Later epochs conservatively scale other targeted skills to `ep.start_level`.
            for (other_sid, &other_target) in targets {
                if other_sid != skill_id && projected.skill_level(other_sid) < other_target {
                    let is_other_combat =
                        catalog.skills.get(other_sid).is_some_and(|s| s.is_combat);
                    if is_other_combat && ep.idx == 0 {
                        continue;
                    }
                    let lvl = if is_other_combat {
                        ep.start_level.max(10).min(other_target)
                    } else {
                        other_target
                    };
                    if projected.skill_level(other_sid) < lvl {
                        projected.set_skill_progress(other_sid, lvl, standard_xp_for_level(lvl));
                    }
                }
            }
            projected.set_skill_progress(skill_id, ep.start_level, ep.start_xp);
            let prayer_excluded = upgrades::excludes_training(catalog, excluded_skills, PRAYER);
            let activate_prayer = skill_id == PRAYER && !prayer_excluded;
            prepare_combat_probe_profile(
                catalog,
                &mut projected,
                skill_id,
                activate_prayer,
                preferred_food,
                produced_in_matrix,
                excluded_skills,
            );
            let projected = Arc::new(projected);
            if skill_id == SLAYER {
                for master in catalog.slayer_masters.values() {
                    if evaluate_requirements(
                        &catalog.effective_slayer_master_requirements(master),
                        &projected,
                        catalog,
                    )
                    .is_unlocked()
                        && safe_slayer_pool(catalog, &projected, master)
                    {
                        jobs.push(CombatProbeJob {
                            skill_id: skill_id.clone(),
                            epoch_idx: ep.idx,
                            min_level: ep.start_level,
                            projected: Arc::clone(&projected),
                            target: CombatTarget::SlayerMaster(master.id.clone()),
                            loadout: None,
                            label: format!("Slayer · {}", master.display_name),
                        });
                    }
                }
            } else {
                // Hitpoints & Prayer XP come from combat damage on ANY non-excluded combat stance
                // (Attack/Strength/Defence/Ranged/Magic), strictly honoring `excluded_skills`!
                let preferred_style =
                    if matches!(skill_id.as_str(), PRAYER | "MelvorBase:Hitpoints") {
                        let cur_lo = projected.loadout_for_skill(COMBAT);
                        infer_general_combat_style(catalog, &projected, &cur_lo, excluded_skills)
                    } else {
                        skill_id.as_str()
                    };
                let mut chosen_style = preferred_style;
                let mut opts = if matches!(skill_id.as_str(), PRAYER | "MelvorBase:Hitpoints") {
                    let mut v = if !preferred_style.is_empty() {
                        upgrades::combat_training_options(catalog, &projected, preferred_style)
                    } else {
                        Vec::new()
                    };
                    if v.is_empty() {
                        for cand_style in allowed_general_combat_styles(catalog, excluded_skills) {
                            if cand_style == preferred_style {
                                continue;
                            }
                            v = upgrades::combat_training_options(catalog, &projected, cand_style);
                            if !v.is_empty() {
                                chosen_style = cand_style;
                                break;
                            }
                        }
                    }
                    v
                } else {
                    upgrades::combat_training_options(catalog, &projected, skill_id.as_str())
                };
                opts.retain(|opt| {
                    opt.loadout.attack_stance.as_deref().is_none_or(|st| {
                        !stance_trains_excluded_skill(catalog, excluded_skills, st)
                    })
                });
                for mut opt in opts {
                    if prayer_excluded {
                        opt.loadout.prayers.clear();
                    }
                    if (skill_id == MAGIC || chosen_style == MAGIC)
                        && let Some((spell_id, _)) =
                            pick_best_unlocked_spell(catalog, &projected, &opt.loadout)
                    {
                        opt.loadout.magic_spell = Some(spell_id);
                        opt.loadout.rune_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
                    }
                    if activate_prayer {
                        equip_best_unlocked_prayers(catalog, &projected, &mut opt.loadout);
                    }
                    jobs.push(CombatProbeJob {
                        skill_id: skill_id.clone(),
                        epoch_idx: ep.idx,
                        min_level: ep.start_level,
                        projected: Arc::clone(&projected),
                        target: opt.target.clone(),
                        loadout: Some(opt.loadout.clone()),
                        label: if activate_prayer {
                            format!("{} (Prayer)", opt.label)
                        } else {
                            opt.label.clone()
                        },
                    });
                    // When Prayer is ALSO targeted (and not excluded) alongside Melee/Ranged/Magic,
                    // add a Prayer-Point-efficient (`cost=1`!) co-training variant so LP gets ~3–4×
                    // MORE Prayer XP per Prayer Point during long combat campaigns!
                    if prayer_targeted && !prayer_excluded && !activate_prayer && ep.idx % 2 == 0 {
                        let mut p_proj = (*projected).clone();
                        let mut p_lo = opt.loadout;
                        if equip_efficient_unlocked_prayers(catalog, &p_proj, &mut p_lo) {
                            let cur = p_proj.owned_pool.currency(PRAYER_POINTS).max(0);
                            if cur < 500_000 {
                                p_proj.owned_pool.set_currency(PRAYER_POINTS, 500_000);
                            }
                            jobs.push(CombatProbeJob {
                                skill_id: skill_id.clone(),
                                epoch_idx: ep.idx,
                                min_level: ep.start_level,
                                projected: Arc::new(p_proj),
                                target: opt.target,
                                loadout: Some(p_lo),
                                label: format!("{} · Active Prayer", opt.label),
                            });
                        }
                    }
                }
            }
        }
    }

    jobs.into_par_iter()
        .filter_map(|job| {
            let CombatProbeJob {
                skill_id,
                epoch_idx,
                min_level,
                projected,
                target,
                loadout,
                label,
            } = job;
            if token.is_cancelled() {
                return None;
            }
            let cfg = CombatSimConfig {
                fresh_slayer_tasks: true,
                cancel_token: Some(token.clone()),
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: true,
                max_duration_hours: 0.5,
                time_weather: Some(projected.time_weather.clone()),
                populate_bracket_cache: false,
                collect_stat_provenance: false,
                ..CombatSimConfig::default()
            };
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(MATRIX_SEED);
            match &target {
                CombatTarget::SlayerMaster(mid) => {
                    let out = simulate_slayer_master_trial_with_config(
                        catalog,
                        &projected,
                        mid,
                        SlayerStopCondition::DurationHours(0.25),
                        None,
                        &cfg,
                        &mut rng,
                    );
                    if out.stop_reason == CombatStopReason::Cancelled
                        || out.deaths > 0
                        || out.lethal_oneshot_warning
                        || out.elapsed_hours <= 1e-9
                        || xp_map_trains_excluded(catalog, excluded_skills, &out.xp_gained)
                    {
                        return None;
                    }
                    let h = out.elapsed_hours;
                    let xp_per_unit = out
                        .xp_gained
                        .into_iter()
                        .filter(|(_, v)| *v > 0.0)
                        .map(|(k, v)| (k, v / h))
                        .collect();
                    let outputs_per_unit = out
                        .items_looted
                        .into_iter()
                        .filter(|(_, q)| *q > 0)
                        .map(|(k, q)| (k, q as f64 / h))
                        .collect();
                    let mut inputs_per_unit: BTreeMap<String, f64> = BTreeMap::new();
                    for (k, q) in out
                        .food_consumed_by_item
                        .iter()
                        .chain(&out.ammo_consumed_by_item)
                        .chain(&out.runes_consumed)
                        .chain(&out.consumables_consumed)
                    {
                        if *q > 0 {
                            *inputs_per_unit.entry(k.clone()).or_default() += *q as f64 / h;
                        }
                    }
                    let mut currency_net_per_unit: BTreeMap<String, f64> = BTreeMap::new();
                    for (c, q) in out.currency_looted {
                        if q > 0 {
                            *currency_net_per_unit
                                .entry(canonical_currency_id(&c))
                                .or_default() += q as f64 / h;
                        }
                    }
                    if out.prayer_points_consumed > 0 {
                        *currency_net_per_unit
                            .entry("MelvorBase:PrayerPoints".into())
                            .or_default() -= out.prayer_points_consumed as f64 / h;
                    }
                    let fees = out.slayer_coins_spent_rerolls + out.slayer_coins_spent_extensions;
                    if fees > 0
                        && let Some(master) = catalog.slayer_masters.get(mid)
                        && !master.reward_currency.is_empty()
                    {
                        *currency_net_per_unit
                            .entry(canonical_currency_id(&master.reward_currency))
                            .or_default() -= fees as f64 / h;
                    }
                    Some(ActivityColumn {
                        id: format!("combat:{skill_id}:e{epoch_idx}:slayer:{mid}"),
                        label,
                        primary_skill_id: Some(skill_id.clone()),
                        epoch_idx,
                        min_level_required: min_level,
                        kind: ActivityKind::Active,
                        passive_bucket: None,
                        action: ColumnAction::Combat {
                            target,
                            loadout: None,
                            stance_skill: skill_id,
                        },
                        xp_per_unit,
                        outputs_per_unit,
                        inputs_per_unit,
                        currency_net_per_unit,
                        instant_unit_scale: 1.0,
                        requires_unlock_id: None,
                        synergy_tag: Some("Slayer + Combat + Loot".into()),
                    })
                }
                _ => {
                    let effective_lo = loadout
                        .clone()
                        .unwrap_or_else(|| projected.loadout_for_skill(COMBAT));
                    let out = simulate_combat_trial_with_config(
                        catalog,
                        &projected,
                        &effective_lo,
                        &target,
                        CombatStopCondition::DurationHours(0.25),
                        None,
                        &cfg,
                        &mut rng,
                    );
                    if out.stop_reason == CombatStopReason::Cancelled
                        || out.deaths > 0
                        || out.lethal_oneshot_warning
                        || out.elapsed_hours <= 1e-9
                        || xp_map_trains_excluded(catalog, excluded_skills, &out.xp_gained)
                    {
                        return None;
                    }
                    let h = out.elapsed_hours;
                    let xp_per_unit = out
                        .xp_gained
                        .into_iter()
                        .filter(|(_, v)| *v > 0.0)
                        .map(|(k, v)| (k, v / h))
                        .collect();
                    let outputs_per_unit = out
                        .items_looted
                        .into_iter()
                        .filter(|(_, q)| *q > 0)
                        .map(|(k, q)| (k, q as f64 / h))
                        .collect();
                    let mut inputs_per_unit: BTreeMap<String, f64> = BTreeMap::new();
                    for (k, q) in out
                        .food_consumed_by_item
                        .iter()
                        .chain(&out.ammo_consumed_by_item)
                        .chain(&out.runes_consumed)
                        .chain(&out.consumables_consumed)
                    {
                        if *q > 0 {
                            *inputs_per_unit.entry(k.clone()).or_default() += *q as f64 / h;
                        }
                    }
                    let mut currency_net_per_unit: BTreeMap<String, f64> = BTreeMap::new();
                    for (c, q) in out.currency_looted {
                        if q > 0 {
                            *currency_net_per_unit
                                .entry(canonical_currency_id(&c))
                                .or_default() += q as f64 / h;
                        }
                    }
                    if out.prayer_points_consumed > 0 {
                        *currency_net_per_unit
                            .entry("MelvorBase:PrayerPoints".into())
                            .or_default() -= out.prayer_points_consumed as f64 / h;
                    }
                    Some(ActivityColumn {
                        id: format!("combat:{skill_id}:e{epoch_idx}:{label}"),
                        label,
                        primary_skill_id: Some(skill_id.clone()),
                        epoch_idx,
                        min_level_required: min_level,
                        kind: ActivityKind::Active,
                        passive_bucket: None,
                        action: ColumnAction::Combat {
                            target,
                            loadout,
                            stance_skill: skill_id,
                        },
                        xp_per_unit,
                        outputs_per_unit,
                        inputs_per_unit,
                        currency_net_per_unit,
                        instant_unit_scale: 1.0,
                        requires_unlock_id: None,
                        synergy_tag: Some("Safe Combat".into()),
                    })
                }
            }
        })
        .collect()
}

fn build_instant_columns(catalog: &GameCatalog, profile: &PlayerProfile) -> Vec<ActivityColumn> {
    let mut cols = Vec::new();

    // 1. Repeatable / bulk shop item purchases (e.g., vials, thread, compost, packs, coal, etc.)
    for shop in catalog.shop_purchases.values() {
        if mi2_data::availability::DISABLED_SHOP_PURCHASES.contains(&shop.id.as_str()) {
            continue;
        }
        if shop.provides.items.is_empty() && shop.provides.currencies.is_empty() {
            continue;
        }
        // Only treat unlimited/repeatable item purchases as continuous flow columns.
        // One-time upgrades are modeled as discrete CampaignUnlocks in Stage 2!
        if shop.default_buy_limit > 0 {
            continue;
        }
        if !evaluate_requirements(
            &catalog.effective_shop_purchase_requirements(shop),
            profile,
            catalog,
        )
        .is_unlocked()
        {
            continue;
        }
        let mut outputs_per_unit = BTreeMap::new();
        for it in &shop.provides.items {
            if it.quantity > 0 {
                *outputs_per_unit.entry(it.item_id.clone()).or_default() += it.quantity as f64;
            }
        }
        let mut inputs_per_unit = BTreeMap::new();
        for it in &shop.costs.items {
            if it.quantity > 0 {
                *inputs_per_unit.entry(it.item_id.clone()).or_default() += it.quantity as f64;
            }
        }
        let mut currency_net_per_unit = BTreeMap::new();
        for cur in &shop.provides.currencies {
            if cur.quantity > 0 {
                *currency_net_per_unit
                    .entry(canonical_currency_id(&cur.currency_id))
                    .or_default() += cur.quantity as f64;
            }
        }
        for cur in &shop.costs.currencies {
            if cur.quantity > 0 {
                *currency_net_per_unit
                    .entry(canonical_currency_id(&cur.currency_id))
                    .or_default() -= cur.quantity as f64;
            }
        }
        if outputs_per_unit.is_empty() && currency_net_per_unit.values().all(|&v| v <= 0.0) {
            continue;
        }
        cols.push(ActivityColumn {
            id: format!("shop_buy:{}", shop.id),
            label: format!("Buy {}", shop.display_name),
            primary_skill_id: None,
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Instant,
            passive_bucket: None,
            action: ColumnAction::ShopBuy {
                purchase_id: shop.id.clone(),
            },
            xp_per_unit: BTreeMap::new(),
            outputs_per_unit,
            inputs_per_unit,
            currency_net_per_unit,
            instant_unit_scale: 100.0,
            requires_unlock_id: None,
            synergy_tag: None,
        });
    }

    // 2. Openables (Bird Nests -> Farming seeds, Chests -> gems/ores/GP, etc.)
    for item in catalog.items.values() {
        if let Some(openable) = &item.capabilities.openable
            && evaluate_requirements(&openable.requirements, profile, catalog).is_unlocked()
        {
            let mut outputs_per_unit: BTreeMap<String, f64> = BTreeMap::new();
            for fixed in &openable.always_drops {
                if fixed.quantity > 0 {
                    *outputs_per_unit.entry(fixed.item_id.clone()).or_default() +=
                        fixed.quantity as f64;
                }
            }
            let total_weight: f64 = openable.drop_table.iter().map(|d| d.weight.max(0.0)).sum();
            if total_weight > 0.0 {
                for entry in &openable.drop_table {
                    if entry.weight > 0.0 {
                        let p = entry.weight / total_weight;
                        let avg_qty = 0.5 * (entry.min_quantity + entry.max_quantity) as f64;
                        if avg_qty > 0.0 {
                            *outputs_per_unit.entry(entry.item_id.clone()).or_default() +=
                                p * avg_qty;
                        }
                    }
                }
            }
            if !outputs_per_unit.is_empty() {
                cols.push(ActivityColumn {
                    id: format!("open:{}", item.id),
                    label: format!("Open {}", item.display_name),
                    primary_skill_id: None,
                    epoch_idx: 0,
                    min_level_required: 1,
                    kind: ActivityKind::Instant,
                    passive_bucket: None,
                    action: ColumnAction::Openable {
                        item_id: item.id.clone(),
                    },
                    xp_per_unit: BTreeMap::new(),
                    outputs_per_unit,
                    inputs_per_unit: BTreeMap::from([(item.id.clone(), 1.0)]),
                    currency_net_per_unit: BTreeMap::new(),
                    instant_unit_scale: 10.0,
                    requires_unlock_id: None,
                    synergy_tag: Some("Openable Loot".into()),
                });
            }
        }

        // 3. Burying bones -> Prayer Points!
        if let Some(bury) = &item.capabilities.bury {
            let per_bone = crate::chain::bury_reward_per_item(catalog, profile, &item.id);
            if per_bone > 0 {
                cols.push(ActivityColumn {
                    id: format!("bury:{}", item.id),
                    label: format!("Bury {}", item.display_name),
                    primary_skill_id: None,
                    epoch_idx: 0,
                    min_level_required: 1,
                    kind: ActivityKind::Instant,
                    passive_bucket: None,
                    action: ColumnAction::Bury {
                        item_id: item.id.clone(),
                    },
                    xp_per_unit: BTreeMap::new(),
                    outputs_per_unit: BTreeMap::new(),
                    inputs_per_unit: BTreeMap::from([(item.id.clone(), 1.0)]),
                    currency_net_per_unit: BTreeMap::from([(
                        canonical_currency_id(&bury.currency_gain.currency_id),
                        per_bone as f64,
                    )]),
                    instant_unit_scale: 10.0,
                    requires_unlock_id: None,
                    synergy_tag: Some("Prayer Points".into()),
                });
            }
        }
    }

    // 4. Item Upgrades (combining items/currencies into upgraded items)
    for upg in catalog.item_upgrades.values() {
        if upg.quantity_per_upgrade <= 0
            || !evaluate_requirements(
                &catalog.effective_item_upgrade_requirements(upg),
                profile,
                catalog,
            )
            .is_unlocked()
        {
            continue;
        }
        let mut inputs_per_unit = BTreeMap::new();
        for it in &upg.costs.items {
            if it.quantity > 0 {
                *inputs_per_unit.entry(it.item_id.clone()).or_default() += it.quantity as f64;
            }
        }
        let mut currency_net_per_unit = BTreeMap::new();
        for cur in &upg.costs.currencies {
            if cur.quantity > 0 {
                *currency_net_per_unit
                    .entry(canonical_currency_id(&cur.currency_id))
                    .or_default() -= cur.quantity as f64;
            }
        }
        cols.push(ActivityColumn {
            id: format!("upgrade_item:{}", upg.id),
            label: format!(
                "Upgrade {}",
                catalog
                    .items
                    .get(&upg.upgraded_item)
                    .map_or(upg.upgraded_item.as_str(), |i| i.display_name.as_str())
            ),
            primary_skill_id: None,
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Instant,
            passive_bucket: None,
            action: ColumnAction::ItemUpgrade {
                upgrade_id: upg.id.clone(),
            },
            xp_per_unit: BTreeMap::new(),
            outputs_per_unit: BTreeMap::from([(
                upg.upgraded_item.clone(),
                upg.quantity_per_upgrade as f64,
            )]),
            inputs_per_unit,
            currency_net_per_unit,
            instant_unit_scale: 1.0,
            requires_unlock_id: None,
            synergy_tag: None,
        });
    }

    cols
}

/// Remove strictly dominated columns within the same
/// `(primary_skill_id, epoch_idx, kind, passive_bucket, requires_unlock_id)` bucket.
/// A column with ANY unique output item or strictly lower input usage is ALWAYS preserved!
type PruneBucketKey = (
    Option<String>,
    usize,
    u8,
    Option<PassiveSlotBucket>,
    Option<String>,
);

fn prune_dominated_columns(
    catalog: &GameCatalog,
    columns: Vec<ActivityColumn>,
    protected_food: Option<&str>,
) -> Vec<ActivityColumn> {
    let mut kept: Vec<ActivityColumn> = Vec::with_capacity(columns.len());
    let mut by_bucket: BTreeMap<PruneBucketKey, Vec<usize>> = BTreeMap::new();

    let kind_key = |k: ActivityKind| match k {
        ActivityKind::Active => 0u8,
        ActivityKind::Passive(PassiveLane::Farming) => 1,
        ActivityKind::Passive(PassiveLane::Ranching) => 2,
        ActivityKind::Passive(PassiveLane::GrainMill) => 3,
        ActivityKind::Instant => 4,
    };

    for col in columns {
        if matches!(col.kind, ActivityKind::Instant) {
            kept.push(col);
            continue;
        }
        let bkey = (
            col.primary_skill_id.clone(),
            col.epoch_idx,
            kind_key(col.kind),
            col.passive_bucket.clone(),
            col.requires_unlock_id.clone(),
        );
        let bucket = by_bucket.entry(bkey).or_default();
        let dominated = bucket.iter().any(|&idx| dominates(&kept[idx], &col));
        if dominated {
            continue;
        }
        let new_idx = kept.len();
        kept.push(col);
        bucket.push(new_idx);
    }

    // Cap redundant middle-tier Active columns per `(skill, epoch)` bucket consistently
    // across BOTH full builds and partial `only_skills` rebuilds (preventing full vs partial
    // splice mismatches!) while ALWAYS preserving:
    // - the best producer of EVERY unique output item & positive currency (across the whole matrix!),
    // - top 4 XP/hr columns for the primary skill,
    // - top 3 zero-input XP/hr columns,
    // - top 2 net GP/hr columns,
    // - top 2 Prayer/Slayer/Essence synergy columns.
    if by_bucket.values().all(|b| b.len() <= 10) {
        return kept;
    }

    let mut preserve = vec![false; kept.len()];
    // 1. Keep all Instant and Passive columns unconditionally, plus any column producing
    // our selected combat probe food so combat food supply is never pruned!
    for (idx, col) in kept.iter().enumerate() {
        if !matches!(col.kind, ActivityKind::Active)
            || protected_food
                .is_some_and(|fid| col.outputs_per_unit.get(fid).copied().unwrap_or(0.0) > 0.0)
        {
            preserve[idx] = true;
        }
    }

    // 2. Globally preserve the best (and best epoch-0) Active producer of every output item &
    // positive currency, keyed by `requires_unlock_id.is_none()` so a LOCKED synergy variant
    // (`Lost Fishing Ring`, `Beastcrafter's Knife`, `Smithing Gloves II`) NEVER evicts the
    // unlocked base producer column!
    let mut best_item_prod: BTreeMap<(String, bool), (usize, f64)> = BTreeMap::new();
    let mut best_item_e0: BTreeMap<(String, bool), (usize, f64)> = BTreeMap::new();
    let mut best_cur_prod: BTreeMap<(String, bool), (usize, f64)> = BTreeMap::new();
    for (idx, col) in kept.iter().enumerate() {
        if !matches!(col.kind, ActivityKind::Active) {
            continue;
        }
        let is_base = col.requires_unlock_id.is_none();
        for (iid, &rate) in &col.outputs_per_unit {
            if rate <= 0.0 {
                continue;
            }
            best_item_prod
                .entry((iid.clone(), is_base))
                .and_modify(|e| {
                    if rate > e.1 {
                        *e = (idx, rate);
                    }
                })
                .or_insert((idx, rate));
            if col.epoch_idx == 0 {
                best_item_e0
                    .entry((iid.clone(), is_base))
                    .and_modify(|e| {
                        if rate > e.1 {
                            *e = (idx, rate);
                        }
                    })
                    .or_insert((idx, rate));
            }
        }
        for (cid, &rate) in &col.currency_net_per_unit {
            if rate <= 0.0 {
                continue;
            }
            best_cur_prod
                .entry((cid.clone(), is_base))
                .and_modify(|e| {
                    if rate > e.1 {
                        *e = (idx, rate);
                    }
                })
                .or_insert((idx, rate));
        }
    }
    for (idx, _) in best_item_prod
        .into_values()
        .chain(best_item_e0.into_values())
        .chain(best_cur_prod.into_values())
    {
        preserve[idx] = true;
    }

    // 3. Per-bucket top XP/hr, zero-input XP/hr, net GP/hr, and multi-skill synergy columns.
    for ((sid_opt, _, kind_k, _, _), indices) in &by_bucket {
        if *kind_k != 0 {
            continue;
        }
        let sid = sid_opt.as_deref().unwrap_or("");
        let primary_xp =
            |idx: usize| -> f64 { kept[idx].xp_per_unit.get(sid).copied().unwrap_or(0.0) };
        let net_gp = |idx: usize| -> f64 {
            let c = &kept[idx];
            let cur_gp = c.currency_net_per_unit.get(GOLD).copied().unwrap_or(0.0);
            let out_gp: f64 = c
                .outputs_per_unit
                .iter()
                .map(|(iid, &r)| r * crate::chain::item_sell_price_gp(catalog, iid))
                .sum();
            cur_gp + out_gp
        };

        let mut by_xp = indices.clone();
        by_xp.sort_by(|&a, &b| primary_xp(b).total_cmp(&primary_xp(a)));
        for &idx in by_xp.iter().take(4) {
            preserve[idx] = true;
        }

        let mut zero_in: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| kept[i].inputs_per_unit.is_empty())
            .collect();
        zero_in.sort_by(|&a, &b| primary_xp(b).total_cmp(&primary_xp(a)));
        for &idx in zero_in.iter().take(3) {
            preserve[idx] = true;
        }

        let mut by_gp = indices.clone();
        by_gp.sort_by(|&a, &b| net_gp(b).total_cmp(&net_gp(a)));
        for &idx in by_gp.iter().take(2) {
            if net_gp(idx) > 0.0 {
                preserve[idx] = true;
            }
        }

        let mut by_prayer: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| kept[i].xp_per_unit.get(PRAYER).copied().unwrap_or(0.0) > 0.0)
            .collect();
        by_prayer.sort_by(|&a, &b| {
            kept[b]
                .xp_per_unit
                .get(PRAYER)
                .copied()
                .unwrap_or(0.0)
                .total_cmp(&kept[a].xp_per_unit.get(PRAYER).copied().unwrap_or(0.0))
        });
        for &idx in by_prayer.iter().take(2) {
            preserve[idx] = true;
        }

        for &idx in indices {
            if kept[idx]
                .synergy_tag
                .as_deref()
                .is_some_and(|t| t.contains("Essence") || t.contains("Potion"))
            {
                preserve[idx] = true;
            }
        }
    }

    kept.into_iter()
        .enumerate()
        .filter_map(|(i, c)| preserve[i].then_some(c))
        .collect()
}

fn dominates(a: &ActivityColumn, b: &ActivityColumn) -> bool {
    if a.passive_bucket != b.passive_bucket {
        return false;
    }
    // `a` dominates `b` only if `a` is >= `b` on EVERY XP, output, and currency,
    // AND <= `b` on EVERY input, with at least one strict advantage.
    for (sid, &b_xp) in &b.xp_per_unit {
        if a.xp_per_unit.get(sid).copied().unwrap_or(0.0) + 1e-9 < b_xp {
            return false;
        }
    }
    for (iid, &b_out) in &b.outputs_per_unit {
        if a.outputs_per_unit.get(iid).copied().unwrap_or(0.0) + 1e-9 < b_out {
            return false;
        }
    }
    for (iid, &a_in) in &a.inputs_per_unit {
        if a_in > b.inputs_per_unit.get(iid).copied().unwrap_or(0.0) + 1e-9 {
            return false;
        }
    }
    for (cid, &b_cur) in &b.currency_net_per_unit {
        if a.currency_net_per_unit.get(cid).copied().unwrap_or(0.0) + 1e-9 < b_cur {
            return false;
        }
    }
    for (cid, &a_cur) in &a.currency_net_per_unit {
        if a_cur < 0.0 && a_cur + 1e-9 < b.currency_net_per_unit.get(cid).copied().unwrap_or(0.0) {
            return false;
        }
    }
    true
}

/// Helper to summarize GP sell price used by callers.
#[allow(dead_code)]
pub fn gold_currency_id() -> &'static str {
    GOLD
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    use mi2_data::{
        CombatStatsBlock, CurrencyQty, EquipmentCapability, ItemCapabilities, Prayer, PrayerSlot,
        ToolbeltCapability, TypedData,
    };

    fn test_item(id: &str) -> Item {
        Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GOLD.into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities::default(),
            bank_tags: vec![],
            ignore_completion: false,
        }
    }

    fn consume_trigger(kind: &str) -> TypedData {
        TypedData {
            kind: kind.into(),
            data: serde_json::Value::Null,
        }
    }

    #[test]
    fn prune_dominated_columns_preserves_base_producer_alongside_locked_synergy_variant() {
        let catalog = GameCatalog::default();
        let skill = "MelvorBase:Fishing";
        let mut cols = Vec::new();
        for i in 0..10 {
            cols.push(ActivityColumn {
                id: format!("filler_{i}"),
                label: format!("Filler {i}"),
                primary_skill_id: Some(skill.into()),
                epoch_idx: 0,
                kind: ActivityKind::Active,
                xp_per_unit: BTreeMap::from([(skill.into(), 1000.0 + i as f64 * 100.0)]),
                outputs_per_unit: BTreeMap::from([(format!("MelvorBase:Filler{i}"), 10.0)]),
                ..Default::default()
            });
        }
        cols.push(ActivityColumn {
            id: "base_pike".into(),
            label: "Base Pier Walk".into(),
            primary_skill_id: Some(skill.into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([(skill.into(), 50.0)]),
            outputs_per_unit: BTreeMap::from([("MelvorBase:RawPike".into(), 20.0)]),
            requires_unlock_id: None,
            ..Default::default()
        });
        cols.push(ActivityColumn {
            id: "locked_pike".into(),
            label: "Pier Walk · Lost Fishing Ring".into(),
            primary_skill_id: Some(skill.into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([(skill.into(), 60.0)]),
            outputs_per_unit: BTreeMap::from([("MelvorBase:RawPike".into(), 35.0)]),
            requires_unlock_id: Some("gear|LostFishingRing".into()),
            ..Default::default()
        });

        let pruned = prune_dominated_columns(&catalog, cols, None);
        let ids: BTreeSet<&str> = pruned.iter().map(|c| c.id.as_str()).collect();
        assert!(
            ids.contains("base_pike"),
            "Locked synergy variant must NEVER evict the unlocked base producer column! Kept: {ids:?}"
        );
        assert!(
            ids.contains("locked_pike"),
            "Locked synergy variant should also be preserved for Stage 2 evaluation! Kept: {ids:?}"
        );
    }

    #[test]
    fn equip_best_unlocked_prayers_matches_fits_type_and_deduplicates() {
        let mut catalog = GameCatalog::default();
        for slot_id in ["MelvorBase:PrayerSlot1", "MelvorBase:PrayerSlot2"] {
            catalog.prayer_slots.insert(
                slot_id.into(),
                PrayerSlot {
                    id: slot_id.into(),
                    fits_type: "MelvorBase:Prayer".into(),
                    unlock_requirements: vec![],
                },
            );
        }
        for (pid, cost) in [
            ("MelvorBase:PrayerLow", 1),
            ("MelvorBase:PrayerMid", 3),
            ("MelvorBase:PrayerHigh", 6),
        ] {
            catalog.prayers.insert(
                pid.into(),
                Prayer {
                    id: pid.into(),
                    display_name: pid.into(),
                    icon: String::new(),
                    fits_in_slot: "MelvorBase:Prayer".into(),
                    cost: CurrencyQty {
                        currency_id: "MelvorBase:PrayerPoints".into(),
                        quantity: cost,
                    },
                    bonuses: None,
                    consumes_on: None,
                    unlock_requirements: vec![],
                },
            );
        }

        let profile = PlayerProfile::default();
        let mut loadout = SkillLoadout::default();
        assert!(equip_best_unlocked_prayers(
            &catalog,
            &profile,
            &mut loadout
        ));
        assert_eq!(loadout.prayers.len(), 2);
        let equipped: BTreeSet<&str> = loadout.prayers.values().map(String::as_str).collect();
        assert_eq!(
            equipped,
            BTreeSet::from(["MelvorBase:PrayerHigh", "MelvorBase:PrayerMid"]),
            "Must equip two distinct highest-cost prayers matching PrayerSlot.fits_type"
        );

        let mut eff_lo = SkillLoadout::default();
        assert!(equip_efficient_unlocked_prayers(
            &catalog,
            &profile,
            &mut eff_lo
        ));
        let eff_equipped: BTreeSet<&str> = eff_lo.prayers.values().map(String::as_str).collect();
        assert_eq!(
            eff_equipped,
            BTreeSet::from(["MelvorBase:PrayerLow", "MelvorBase:PrayerMid"]),
            "Efficient co-training prayers must pick lowest-cost prayers for sqrt(cost)/cost efficiency"
        );
    }

    #[test]
    fn spell_strength_key_ranks_by_unlock_level_when_power_ratings_empty() {
        use mi2_data::requirements::{Requirement, RequirementKind};
        use mi2_data::{CombatStatsBlock, MagicSpell};

        let mk_spell = |id: &str, lvl: u32| MagicSpell {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            book: "Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock::default(),
            rune_costs: vec![],
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: MAGIC.into(),
                    level: lvl,
                },
            }],
            attack_override: None,
        };
        let blast = mk_spell("MelvorBase:AirBlast", 30);
        let surge = mk_spell("MelvorBase:AirSurge", 50);
        let torrent = mk_spell("MelvorBase:AirTorrent", 90);
        assert!(spell_strength_key(&torrent) > spell_strength_key(&surge));
        assert!(spell_strength_key(&surge) > spell_strength_key(&blast));
    }

    #[test]
    fn strip_consumable_toolbelt_items_strips_potions_and_charge_gear_only() {
        let mut catalog = GameCatalog::default();

        let mut perm_pick = test_item("MelvorBase:IronPickaxe");
        perm_pick.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:MiningTool".into(),
            requirements: vec![],
            bonuses: None,
            can_equip_quantity: false,
            consumes_on: vec![],
        });
        catalog.items.insert(perm_pick.id.clone(), perm_pick);

        let mut pot = test_item("MelvorBase:MagicPotionP1A");
        pot.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:CombatPotion".into(),
            requirements: vec![],
            bonuses: None,
            can_equip_quantity: true,
            consumes_on: vec![consume_trigger("Action")],
        });
        catalog.items.insert(pot.id.clone(), pot);

        let mut perm_helm = test_item("MelvorBase:SteelHelmet");
        perm_helm.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Helmet".into(),
            occupies_slots: vec!["MelvorBase:Helmet".into()],
            requirements: vec![],
            stats: CombatStatsBlock::default(),
            bonuses: None,
            can_equip_quantity: false,
            attacks: vec![],
            ammo_type: None,
            consumes_on: vec![],
        });
        catalog.items.insert(perm_helm.id.clone(), perm_helm);

        let mut charge_mitts = test_item("MelvorBase:RabbitOvenMitts");
        charge_mitts.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Gloves".into(),
            occupies_slots: vec!["MelvorBase:Gloves".into()],
            requirements: vec![],
            stats: CombatStatsBlock::default(),
            bonuses: None,
            can_equip_quantity: true,
            attacks: vec![],
            ammo_type: None,
            consumes_on: vec![consume_trigger("CookingAction")],
        });
        catalog.items.insert(charge_mitts.id.clone(), charge_mitts);

        let mut lo = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:MagicPotionP1A",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        lo.toolbelt.insert(
            "MelvorBase:MiningTool".into(),
            "MelvorBase:IronPickaxe".into(),
        );
        lo.toolbelt.insert(
            "MelvorBase:CombatPotion".into(),
            "MelvorBase:MagicPotionP1A".into(),
        );
        lo.equipment
            .insert("MelvorBase:Helmet".into(), "MelvorBase:SteelHelmet".into());
        lo.equipment.insert(
            "MelvorBase:Gloves".into(),
            "MelvorBase:RabbitOvenMitts".into(),
        );
        lo.extra_consumables.insert(
            "MelvorBase:CombatPotion".into(),
            ConsumableSlotConfig::new("MelvorBase:MagicPotionP1A", DepletionMode::Deplete),
        );

        strip_consumable_toolbelt_items(&catalog, &mut lo);

        assert!(lo.potion.is_none());
        assert_eq!(
            lo.toolbelt.get("MelvorBase:MiningTool").map(String::as_str),
            Some("MelvorBase:IronPickaxe")
        );
        assert!(!lo.toolbelt.contains_key("MelvorBase:CombatPotion"));
        assert_eq!(
            lo.equipment.get("MelvorBase:Helmet").map(String::as_str),
            Some("MelvorBase:SteelHelmet")
        );
        assert!(!lo.equipment.contains_key("MelvorBase:Gloves"));
        assert!(lo.extra_consumables.is_empty());
    }

    #[test]
    fn ensure_legal_combat_stance_avoids_excluded_attack_for_default_and_saved_stab() {
        use mi2_data::{AttackStance, DamageExperienceGain, WeaponType};

        let mut catalog = GameCatalog::default();
        catalog.weapon_types.insert(
            "MelvorBase:Melee".into(),
            WeaponType {
                id: "MelvorBase:Melee".into(),
                display_name: "Melee".into(),
                stances: vec!["MelvorBase:Stab".into(), "MelvorBase:Slash".into()],
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Stab".into(),
            AttackStance {
                id: "MelvorBase:Stab".into(),
                display_name: "Stab".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 4.0,
                }],
                bonuses: None,
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Slash".into(),
            AttackStance {
                id: "MelvorBase:Slash".into(),
                display_name: "Slash".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![DamageExperienceGain {
                    skill_id: "MelvorBase:Strength".into(),
                    experience_per_damage: 4.0,
                }],
                bonuses: None,
            },
        );

        let excl = BTreeSet::from(["MelvorBase:Attack".to_string()]);
        // Case 1: attack_stance == None (default) -> must select Slash, NOT None/Stab!
        let mut lo_default = SkillLoadout::default();
        assert!(ensure_legal_combat_stance(
            &catalog,
            &excl,
            "MelvorBase:Strength",
            &mut lo_default
        ));
        assert_eq!(
            lo_default.attack_stance.as_deref(),
            Some("MelvorBase:Slash")
        );

        // Case 2: saved attack_stance == Some("MelvorBase:Stab") -> must rewrite to Slash!
        let mut lo_saved = SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..Default::default()
        };
        assert!(ensure_legal_combat_stance(
            &catalog,
            &excl,
            "MelvorBase:Strength",
            &mut lo_saved
        ));
        assert_eq!(lo_saved.attack_stance.as_deref(), Some("MelvorBase:Slash"));

        // Case 3: both Attack and Strength excluded -> returns false!
        let excl_both = BTreeSet::from([
            "MelvorBase:Attack".to_string(),
            "MelvorBase:Strength".to_string(),
        ]);
        let mut lo_blocked = SkillLoadout::default();
        assert!(!ensure_legal_combat_stance(
            &catalog,
            &excl_both,
            "",
            &mut lo_blocked
        ));
    }

    #[test]
    fn plan_14_strip_preserves_required_access_consumables_and_keeps_recipe_ingredients() {
        use mi2_data::requirements::Requirement;
        use mi2_data::{ChanceItemQty, CostBundle, HerbloreRecipe, ItemQty, ThievingRecipe};

        let mut catalog = GameCatalog::default();

        // Required ToolbeltItemEquipped access consumable (e.g., Lockpick)
        let mut lockpick = test_item("MelvorBase:Lockpick");
        lockpick.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:ThievingUtility".into(),
            requirements: vec![],
            bonuses: None,
            can_equip_quantity: true,
            consumes_on: vec![consume_trigger("ThievingAction")],
        });
        catalog.items.insert(lockpick.id.clone(), lockpick);

        // Optional save-equipped potion (should be stripped)
        let mut opt_pot = test_item("MelvorBase:OptionalPotion");
        opt_pot.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:ThievingPotion".into(),
            requirements: vec![],
            bonuses: None,
            can_equip_quantity: true,
            consumes_on: vec![consume_trigger("Action")],
        });
        catalog.items.insert(opt_pot.id.clone(), opt_pot);

        // Tier-1 potion used as an explicit recipe ingredient for Tier-2 potion
        let mut tier1_pot = test_item("MelvorBase:Tier1Potion");
        tier1_pot.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:CombatPotion".into(),
            requirements: vec![],
            bonuses: None,
            can_equip_quantity: true,
            consumes_on: vec![consume_trigger("Action")],
        });
        catalog.items.insert(tier1_pot.id.clone(), tier1_pot);

        catalog.thieving_recipes.insert(
            "MelvorBase:Vault".into(),
            ThievingRecipe {
                id: "MelvorBase:Vault".into(),
                display_name: "Vault".into(),
                icon: String::new(),
                category: "MelvorBase:City".into(),
                recipe_type: None,
                base_experience: 50.0,
                base_interval: 3000.0,
                stages: 1,
                damage: 5,
                perception: 10.0,
                base_currency_loot_chance: 0.0,
                currency_reward: None,
                base_common_loot_chance: 0.0,
                common_drop_table: vec![],
                base_rare_loot_chance: 0.0,
                rare_drop_table: vec![],
                completion_drop_table: vec![],
                heist_bonuses: vec![],
                requirements: vec![],
                access_requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: "MelvorBase:Thieving".into(),
                        item_id: "MelvorBase:Lockpick".into(),
                        quantity: 1,
                    },
                }],
                display_requirements: vec![],
            },
        );

        catalog.herblore_recipes.insert(
            "MelvorBase:Tier2PotionRecipe".into(),
            HerbloreRecipe {
                id: "MelvorBase:Tier2PotionRecipe".into(),
                display_name: "Tier 2 Potion".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                potion_group: None,
                potency: None,
                potion_class: None,
                base_experience: 40.0,
                base_preparing_interval: 1000.0,
                base_heating_interval: 1000.0,
                base_stirring_interval: 1000.0,
                base_bottling_interval: 1000.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:Tier1Potion".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "MelvorBase:OptionalPotion".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mut lo = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:OptionalPotion",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        lo.toolbelt.insert(
            "MelvorBase:ThievingUtility".into(),
            "MelvorBase:Lockpick".into(),
        );
        lo.toolbelt.insert(
            "MelvorBase:ThievingPotion".into(),
            "MelvorBase:OptionalPotion".into(),
        );
        lo.extra_consumables.insert(
            "MelvorBase:ThievingUtility".into(),
            ConsumableSlotConfig::new("MelvorBase:Lockpick", DepletionMode::Deplete),
        );
        lo.extra_consumables.insert(
            "MelvorBase:ThievingPotion".into(),
            ConsumableSlotConfig::new("MelvorBase:OptionalPotion", DepletionMode::Deplete),
        );

        strip_consumable_toolbelt_items(&catalog, &mut lo);

        assert!(lo.potion.is_none(), "Optional potion must be stripped");
        assert_eq!(
            lo.toolbelt
                .get("MelvorBase:ThievingUtility")
                .map(String::as_str),
            Some("MelvorBase:Lockpick"),
            "Required ToolbeltItemEquipped access consumable must be preserved in toolbelt"
        );
        assert!(
            lo.extra_consumables
                .contains_key("MelvorBase:ThievingUtility"),
            "Required ToolbeltItemEquipped access consumable must be preserved in extra_consumables"
        );
        assert!(
            !lo.toolbelt.contains_key("MelvorBase:ThievingPotion"),
            "Optional consumable toolbelt item must still be stripped"
        );

        let herb_target = SkillActionTarget::Herblore {
            recipe_id: "MelvorBase:Tier2PotionRecipe".into(),
        };
        assert!(
            !is_stripped_optional_toolbelt_input(&catalog, &herb_target, "MelvorBase:Tier1Potion"),
            "Recipe ingredient with toolbelt.consumes_on must NOT be skipped"
        );
        assert!(
            is_stripped_optional_toolbelt_input(
                &catalog,
                &herb_target,
                "MelvorBase:OptionalPotion"
            ),
            "Optional non-ingredient potion must still be treated as stripped"
        );
        let thiev_target = SkillActionTarget::Thieving {
            recipe_id: "MelvorBase:Vault".into(),
        };
        assert!(
            !is_stripped_optional_toolbelt_input(&catalog, &thiev_target, "MelvorBase:Lockpick"),
            "Required ToolbeltItemEquipped access consumable must NOT be skipped"
        );
    }

    #[test]
    fn raw_requirements_pick_best_unlocked_spell_uses_effective_magic_spell_requirements() {
        use mi2_data::requirements::Requirement;
        use mi2_data::{MagicSpell, SpellBook};

        let mut catalog = GameCatalog::default();
        catalog.spell_books.insert(
            "MelvorBase:AncientBook".into(),
            SpellBook {
                id: "MelvorBase:AncientBook".into(),
                display_name: "Ancient".into(),
                icon: String::new(),
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::QuestComplete {
                        quest_id: "MelvorBase:AncientQuest".into(),
                    },
                }],
            },
        );
        catalog.spell_books.insert(
            "MelvorBase:StandardBook".into(),
            SpellBook {
                id: "MelvorBase:StandardBook".into(),
                display_name: "Standard".into(),
                icon: String::new(),
                requirements: vec![],
            },
        );
        // High-level spell in locked AncientBook
        catalog.magic_spells.insert(
            "MelvorBase:AncientBlast".into(),
            MagicSpell {
                id: "MelvorBase:AncientBlast".into(),
                display_name: "Ancient Blast".into(),
                icon: String::new(),
                book: "MelvorBase:AncientBook".into(),
                element: "MelvorBase:Air".into(),
                stats: CombatStatsBlock::default(),
                rune_costs: vec![],
                unlock_requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: MAGIC.into(),
                        level: 50,
                    },
                }],
                attack_override: None,
            },
        );
        // Low-level spell in unlocked StandardBook
        catalog.magic_spells.insert(
            "MelvorBase:AirStrike".into(),
            MagicSpell {
                id: "MelvorBase:AirStrike".into(),
                display_name: "Air Strike".into(),
                icon: String::new(),
                book: "MelvorBase:StandardBook".into(),
                element: "MelvorBase:Air".into(),
                stats: CombatStatsBlock::default(),
                rune_costs: vec![],
                unlock_requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: MAGIC.into(),
                        level: 1,
                    },
                }],
                attack_override: None,
            },
        );

        let mut profile = PlayerProfile::default();
        profile.set_skill_progress(MAGIC, 60, standard_xp_for_level(60));
        let lo = SkillLoadout::default();

        // Book quest incomplete -> must pick AirStrike, NOT AncientBlast
        let picked = pick_best_unlocked_spell(&catalog, &profile, &lo);
        assert_eq!(
            picked.as_ref().map(|(id, _)| id.as_str()),
            Some("MelvorBase:AirStrike")
        );

        // Complete book quest -> AncientBlast is now unlocked via effective_magic_spell_requirements
        profile
            .completed_quests
            .insert("MelvorBase:AncientQuest".into());
        let picked2 = pick_best_unlocked_spell(&catalog, &profile, &lo);
        assert_eq!(
            picked2.as_ref().map(|(id, _)| id.as_str()),
            Some("MelvorBase:AncientBlast")
        );
    }

    #[test]
    fn c3_prune_dominated_columns_respects_passive_slot_bucket() {
        let catalog = GameCatalog::default();
        let make_col = |id: &str,
                        bucket: PassiveSlotBucket,
                        inputs: BTreeMap<String, f64>,
                        xp: f64| ActivityColumn {
            id: id.into(),
            label: id.into(),
            primary_skill_id: Some("MelvorBase:Ranching".into()),
            epoch_idx: 0,
            kind: ActivityKind::Passive(bucket.lane()),
            passive_bucket: Some(bucket),
            xp_per_unit: BTreeMap::from([("MelvorBase:Ranching".into(), xp)]),
            inputs_per_unit: inputs,
            ..Default::default()
        };

        let col_a = make_col(
            "fam_a_best",
            PassiveSlotBucket::RanchingFamily("fam:A".into()),
            BTreeMap::new(),
            100.0,
        );
        let col_b_disjoint = make_col(
            "fam_b_disjoint",
            PassiveSlotBucket::RanchingFamily("fam:B".into()),
            BTreeMap::from([("test:Feed".into(), 1.0)]),
            50.0,
        );
        let col_a_dominated = make_col(
            "fam_a_dominated",
            PassiveSlotBucket::RanchingFamily("fam:A".into()),
            BTreeMap::from([("test:Feed".into(), 1.0)]),
            50.0,
        );
        let pruned =
            prune_dominated_columns(&catalog, vec![col_a, col_b_disjoint, col_a_dominated], None);
        let ids: Vec<&str> = pruned.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["fam_a_best", "fam_b_disjoint"]);
    }
}
