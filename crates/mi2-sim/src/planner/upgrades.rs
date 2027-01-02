//! Discover concrete setup changes and the work needed to make them available.

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::acquisition::{CandidateSource, SourceKind};
use mi2_data::availability::DISABLED_EQUIPMENT_SLOTS;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind, evaluate_requirements};
use mi2_data::{AstrologyConstellation, GameCatalog, HuntingAnimal, Item, ModifierBundle};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::chain::{CalcMode, ChainTarget};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget,
    simulate_combat_trial_with_config,
};
use crate::optimizer::{equip_item_safely, equip_toolbelt_safely, strip_toolbelt_potion_slots};
use crate::runner::SimJobToken;
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillTrialOutcome, available_minor_nodes,
    simulate_astrology_to_knowledge_with_token,
};

mod account;

pub(super) fn account_upgrades(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skills: &BTreeSet<String>,
    excluded: &BTreeSet<String>,
) -> Vec<(UpgradeCandidate, BTreeMap<String, u32>)> {
    account::discover(catalog, profile, skills, excluded)
}

const COMBAT: &str = "MelvorBase:Combat";
const HUNTING: &str = "MelvorBase:Hunting";
const ASTROLOGY: &str = "MelvorBase:Astrology";
const WEAPON_SLOT: &str = "MelvorBase:Weapon";
const AMMO_SLOT: &str = "MelvorBase:Ammo";
const MAX_SKILL_CONTEXTS: usize = 6;
const MAX_HUNTING_TARGETS: usize = 3;
const MAX_PAID_PER_SLOT_KIND: usize = 3;
const MAX_OWNED_PER_SLOT_KIND: usize = 4;
const MAX_ITEM_SOURCES: usize = 2;
const MAX_TRAINING_LOADOUTS: usize = 4;
const MAX_TRAINING_ENEMIES: usize = 8;
const MAX_TRAINING_RESULTS: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct UpgradeCandidate {
    pub id: String,
    pub label: String,
    pub prep: Vec<UpgradePrep>,
    pub setup: UpgradeSetup,
    /// Skills whose configuration or effective rates may change after this upgrade.
    pub target_skill_ids: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UpgradePrep {
    Chain {
        target: ChainTarget,
        mode: CalcMode,
        loadout: Option<Box<SkillLoadout>>,
        source_id: Option<String>,
    },
    Study {
        constellation_id: String,
        target_knowledge: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpgradeSetup {
    Hunting {
        animal_id: String,
        trap_item_id: Option<String>,
        mode: DepletionMode,
    },
    Gear {
        skill_id: String,
        item_id: String,
        slot: UpgradeSlot,
    },
    CombatStance {
        stance_id: String,
    },
    AstrologyNodes {
        constellation_id: String,
        minor_nodes: Vec<String>,
        major_node: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum UpgradeSlot {
    Food,
    Potion(String),
    Equipment(String),
    Toolbelt(String),
}

impl UpgradeSlot {
    fn kind(&self) -> &'static str {
        match self {
            Self::Food => "food",
            Self::Potion(_) => "potion",
            Self::Equipment(_) => "equipment",
            Self::Toolbelt(_) => "toolbelt",
        }
    }
}

impl UpgradeCandidate {
    pub(super) fn counts_as_upgrade(&self) -> bool {
        !self.prep.is_empty() || matches!(self.setup, UpgradeSetup::AstrologyNodes { .. })
    }

    /// Apply an action after its prep has been replayed. No resource or experience is created here.
    pub fn apply(&self, catalog: &GameCatalog, profile: &mut PlayerProfile) -> Result<(), String> {
        match &self.setup {
            UpgradeSetup::Hunting {
                animal_id,
                trap_item_id,
                mode,
            } => apply_hunting(catalog, profile, animal_id, trap_item_id.as_deref(), *mode),
            UpgradeSetup::Gear {
                skill_id,
                item_id,
                slot,
            } => apply_gear(catalog, profile, skill_id, item_id, slot),
            UpgradeSetup::CombatStance { stance_id } => {
                let mut loadout = profile.loadout_for_skill(COMBAT);
                if !weapon_stances(catalog, &loadout).contains(stance_id) {
                    return Err(format!("Equipped weapon cannot use {stance_id}"));
                }
                loadout.attack_stance = Some(stance_id.clone());
                profile.skill_loadouts.insert(COMBAT.into(), loadout);
                Ok(())
            }
            UpgradeSetup::AstrologyNodes {
                constellation_id,
                minor_nodes,
                major_node,
            } => apply_astrology(
                catalog,
                profile,
                constellation_id,
                minor_nodes,
                major_node.as_deref(),
            ),
        }
    }
}

fn unlocked(catalog: &GameCatalog, profile: &PlayerProfile, requirements: &[Requirement]) -> bool {
    evaluate_requirements(requirements, profile, catalog).is_unlocked()
}

pub(crate) fn profile_owns(profile: &PlayerProfile, item_id: &str) -> bool {
    profile.owned_pool.is_owned(item_id)
        || profile
            .equipped_items
            .get(item_id)
            .is_some_and(|&quantity| quantity > 0)
        || profile
            .equipped_toolbelt_items
            .get(item_id)
            .is_some_and(|&quantity| quantity > 0)
        || profile.skill_loadouts.values().any(|loadout| {
            loadout
                .equipment
                .values()
                .chain(loadout.toolbelt.values())
                .any(|id| id == item_id)
        })
}

fn apply_hunting(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    animal_id: &str,
    trap_item_id: Option<&str>,
    mode: DepletionMode,
) -> Result<(), String> {
    let animal = catalog
        .hunting_animals
        .get(animal_id)
        .ok_or_else(|| format!("Unknown Hunting target {animal_id}"))?;
    if !unlocked(
        catalog,
        profile,
        &catalog.effective_hunting_animal_requirements(animal),
    ) {
        return Err(format!("{} is locked", animal.display_name));
    }
    let mut loadout = profile.loadout_for_skill(HUNTING);
    if let Some(item_id) = trap_item_id {
        if !catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.hunting_trap.as_ref())
            .is_some_and(|trap| Some(&trap.trap_type) == animal.trap_type.as_ref())
        {
            return Err(format!("{item_id} cannot trap {}", animal.display_name));
        }
        if profile.owned_pool.consumable_quantity(item_id) == 0
            && (mode != DepletionMode::SelfSustain
                || !catalog
                    .acquisition_index
                    .sources_for_item(item_id, profile, false)
                    .iter()
                    .any(executable_item_source))
        {
            return Err(format!("No {item_id} is available"));
        }
        loadout.trapless_enabled = false;
        loadout.trap = Some(ConsumableSlotConfig::new(item_id, mode));
    } else {
        if !animal.enable_trapless || !unlocked(catalog, profile, &animal.trapless_requirements) {
            return Err(format!(
                "Trapless Hunting is locked for {}",
                animal.display_name
            ));
        }
        loadout.trapless_enabled = true;
        loadout.trap = None;
    }
    profile.skill_loadouts.insert(HUNTING.into(), loadout);
    Ok(())
}

fn food_capability_applies(item: &Item, skill_id: &str) -> bool {
    item.capabilities.food.as_ref().is_some_and(|food| {
        if skill_id == COMBAT {
            // All foods can heal Combat, but only Combat food bonuses apply there.
            food.base_healing > 0
        } else {
            matches!(skill_id, "MelvorBase:Thieving" | "MelvorBase:Agility")
                && food.base_healing > 0
        }
    })
}

pub(crate) fn gear_requirements_met(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    item: &Item,
    slot: &UpgradeSlot,
) -> bool {
    match slot {
        UpgradeSlot::Food => food_capability_applies(item, skill_id),
        UpgradeSlot::Equipment(slot_id) => catalog
            .equipment_slots
            .get(slot_id)
            .zip(item.capabilities.equipment.as_ref())
            .is_some_and(|(slot, equipment)| {
                !DISABLED_EQUIPMENT_SLOTS.contains(&slot_id.as_str())
                    && equipment.equipment_type == slot.fits_type
                    && unlocked(catalog, profile, &slot.unlock_requirements)
                    && unlocked(catalog, profile, &equipment.requirements)
            }),
        UpgradeSlot::Toolbelt(slot_id) | UpgradeSlot::Potion(slot_id) => catalog
            .toolbelt_slots
            .get(slot_id)
            .zip(item.capabilities.toolbelt.as_ref())
            .is_some_and(|(slot, tool)| {
                (tool.fits_in_slot == slot.fits_type || tool.fits_in_slot == *slot_id)
                    && slot
                        .skill_id
                        .as_deref()
                        .is_none_or(|skill| skill == skill_id)
                    && unlocked(catalog, profile, &slot.unlock_requirements)
                    && unlocked(catalog, profile, &tool.requirements)
            }),
    }
}

pub(super) fn needs_stock(item: &Item, slot: &UpgradeSlot) -> bool {
    match slot {
        UpgradeSlot::Food | UpgradeSlot::Potion(_) => true,
        UpgradeSlot::Equipment(id) => {
            id == AMMO_SLOT
                || item
                    .capabilities
                    .equipment
                    .as_ref()
                    .is_some_and(|equipment| {
                        equipment.ammo_type.is_some()
                            || (equipment.can_equip_quantity && !equipment.consumes_on.is_empty())
                    })
        }
        UpgradeSlot::Toolbelt(_) => item
            .capabilities
            .toolbelt
            .as_ref()
            .is_some_and(|tool| tool.can_equip_quantity && !tool.consumes_on.is_empty()),
    }
}

pub(crate) fn gear_owned(profile: &PlayerProfile, item: &Item, slot: &UpgradeSlot) -> bool {
    if needs_stock(item, slot) {
        profile.owned_pool.consumable_quantity(&item.id) > 0
    } else {
        profile_owns(profile, &item.id)
    }
}

fn apply_gear(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    skill_id: &str,
    item_id: &str,
    slot: &UpgradeSlot,
) -> Result<(), String> {
    let item = catalog
        .items
        .get(item_id)
        .ok_or_else(|| format!("Unknown item {item_id}"))?;
    if !gear_requirements_met(catalog, profile, skill_id, item, slot) {
        return Err(format!(
            "{} cannot be equipped in this setup",
            item.display_name
        ));
    }
    if !gear_owned(profile, item, slot) {
        return Err(format!("No {} is available to equip", item.display_name));
    }
    let base = profile.loadout_for_skill(skill_id);
    let mut loadout = base.clone();
    let finite = || ConsumableSlotConfig::new(item_id, DepletionMode::Deplete);
    match slot {
        UpgradeSlot::Food => loadout.food = Some(finite()),
        UpgradeSlot::Potion(_) => {
            strip_toolbelt_potion_slots(catalog, &mut loadout);
            loadout.potion = Some(finite());
        }
        UpgradeSlot::Equipment(id) => {
            equip_item_safely(catalog, &mut loadout, id, item_id, &base);
            if id == AMMO_SLOT {
                loadout.ammo = Some(finite());
            } else if needs_stock(item, slot) {
                loadout.extra_consumables.insert(id.clone(), finite());
            }
        }
        UpgradeSlot::Toolbelt(id) => {
            if loadout
                .toolbelt
                .iter()
                .any(|(other_slot, other_id)| other_slot != id && other_id == item_id)
            {
                return Err(format!(
                    "{} is already equipped in another toolbelt slot",
                    item.display_name
                ));
            }
            equip_toolbelt_safely(catalog, &mut loadout, id, item_id, &base);
            if needs_stock(item, slot) {
                loadout.extra_consumables.insert(id.clone(), finite());
            }
        }
    }
    if skill_id == COMBAT && !required_ammo_available(catalog, profile, &loadout) {
        return Err(format!("{} needs compatible ammunition", item.display_name));
    }
    profile.skill_loadouts.insert(skill_id.into(), loadout);
    Ok(())
}

pub(crate) fn apply_astrology(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    constellation_id: &str,
    minor_nodes: &[String],
    major_node: Option<&str>,
) -> Result<(), String> {
    let constellation = catalog
        .astrology_constellations
        .get(constellation_id)
        .ok_or_else(|| format!("Unknown constellation {constellation_id}"))?;
    if !unlocked(
        catalog,
        profile,
        &catalog.effective_astrology_constellation_requirements(constellation),
    ) {
        return Err(format!("{} is locked", constellation.display_name));
    }
    // A later node can depend on earlier selections from the same constellation. Roll back this
    // small portion of the profile if any requirement fails, including occupied slots.
    let original = profile
        .astrology_constellations
        .get(constellation_id)
        .cloned();
    let result = unlock_astrology_nodes(catalog, profile, constellation, minor_nodes, major_node);
    if result.is_err() {
        if let Some(original) = original {
            profile
                .astrology_constellations
                .insert(constellation_id.into(), original);
        } else {
            profile.astrology_constellations.remove(constellation_id);
        }
    } else if let Some(after) = profile.astrology_constellations.get(constellation_id) {
        // Imported saves may have explicit lifetime counters. Profiles
        // without those counters derive the totals from the unlocked sets.
        for (id, before, now) in [
            (
                "MelvorBase:AstrologyTotalMinorNodesUnlocked",
                original
                    .as_ref()
                    .map_or(0, |s| s.unlocked_minor_nodes.len()),
                after.unlocked_minor_nodes.len(),
            ),
            (
                "MelvorBase:AstrologyTotalMajorNodesUnlocked",
                original
                    .as_ref()
                    .map_or(0, |s| s.unlocked_major_nodes.len()),
                after.unlocked_major_nodes.len(),
            ),
        ] {
            if let Some(n) = profile.simple_statistics.get_mut(id) {
                *n += now.saturating_sub(before) as f64;
            }
        }
    }
    result
}

fn unlock_astrology_nodes(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    constellation: &AstrologyConstellation,
    minor_nodes: &[String],
    major_node: Option<&str>,
) -> Result<(), String> {
    let state = profile
        .astrology_constellations
        .entry(constellation.id.clone())
        .or_default();
    let minor_slots = available_minor_nodes(constellation, state.knowledge) as usize;
    for id in minor_nodes {
        let state = &profile.astrology_constellations[&constellation.id];
        if state.unlocked_minor_nodes.contains(id) {
            continue;
        }
        let available = state.unlocked_minor_nodes.len() < minor_slots
            && constellation.minor_nodes.contains(id)
            && catalog
                .astrology_nodes
                .get(id)
                .is_some_and(|node| unlocked(catalog, profile, &node.unlock_requirements));
        if !available {
            return Err(format!("Astrology minor node {id} is unavailable"));
        }
        profile
            .astrology_constellations
            .get_mut(&constellation.id)
            .unwrap()
            .unlocked_minor_nodes
            .insert(id.clone());
    }
    if let Some(id) = major_node {
        let state = &profile.astrology_constellations[&constellation.id];
        if state.unlocked_major_nodes.contains(id) {
            return Ok(());
        }
        let slots = state
            .unlocked_minor_nodes
            .len()
            .checked_div(constellation.minor_nodes_per_major_node as usize)
            .unwrap_or(0);
        let available = state.unlocked_major_nodes.len() < slots
            && constellation.major_nodes.iter().any(|node| node == id)
            && catalog
                .astrology_nodes
                .get(id)
                .is_some_and(|node| unlocked(catalog, profile, &node.unlock_requirements));
        if !available {
            return Err(format!("Astrology major node {id} is unavailable"));
        }
        profile
            .astrology_constellations
            .get_mut(&constellation.id)
            .unwrap()
            .unlocked_major_nodes
            .insert(id.into());
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct GoalScope {
    pub(super) skills: BTreeSet<String>,
    hunting_animals: BTreeSet<String>,
}

fn add_source_scope(scope: &mut GoalScope, source: &CandidateSource) {
    if matches!(source.kind, SourceKind::UseBankStock) {
        return;
    }
    if let Some(skill) = &source.skill_id {
        scope.skills.insert(skill.clone());
    }
    match &source.kind {
        SourceKind::CombatDrop { .. }
        | SourceKind::DungeonReward { .. }
        | SourceKind::CombatAreaReward { .. }
        | SourceKind::SlayerMaster { .. } => {
            scope.skills.insert(COMBAT.into());
        }
        SourceKind::Gathering {
            skill_id,
            recipe_id,
        } if skill_id == HUNTING => {
            scope.hunting_animals.insert(recipe_id.clone());
        }
        _ => {}
    }
}

pub(super) fn goal_scope(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &ChainTarget,
) -> GoalScope {
    let mut scope = GoalScope::default();
    match target {
        ChainTarget::SkillAction(action) => {
            scope.skills.insert(action.skill_id().into());
            if let SkillActionTarget::Hunting { animal_id } = action {
                scope.hunting_animals.insert(animal_id.clone());
            }
        }
        ChainTarget::Passive(action) => {
            scope.skills.insert(action.skill_id().into());
        }
        ChainTarget::Combat(_) => {
            scope.skills.insert(COMBAT.into());
        }
        ChainTarget::Item { item_id } => {
            for source in catalog
                .acquisition_index
                .sources_for_item(item_id, profile, true)
            {
                add_source_scope(&mut scope, &source);
            }
        }
        ChainTarget::Currency { currency_id } => {
            for source in catalog
                .acquisition_index
                .sources_for_currency(currency_id, profile, true)
            {
                add_source_scope(&mut scope, &source);
            }
        }
    }
    scope
}

fn executable_item_source(source: &CandidateSource) -> bool {
    source.status.is_unlocked() && supported_item_source(source)
}

fn supported_item_source(source: &CandidateSource) -> bool {
    !matches!(
        source.kind,
        SourceKind::UseBankStock
            | SourceKind::QuestReward { .. }
            | SourceKind::MasteryGuildReward { .. }
    )
}

fn skill_excluded(excluded: &BTreeSet<String>, skill_id: &str) -> bool {
    excluded.contains(skill_id)
        || excluded.contains(skill_id.strip_prefix("MelvorBase:").unwrap_or(skill_id))
}

pub(super) fn excludes_training(
    catalog: &GameCatalog,
    excluded: &BTreeSet<String>,
    skill_id: &str,
) -> bool {
    if excluded.is_empty() {
        return false;
    }
    skill_excluded(excluded, skill_id)
        || (skill_excluded(excluded, COMBAT)
            && catalog.skills.get(skill_id).is_some_and(|s| s.is_combat))
        || (skill_id == COMBAT && {
            let mut combat = catalog.skills.values().filter(|s| s.is_combat).peekable();
            combat.peek().is_some() && combat.all(|s| skill_excluded(excluded, &s.id))
        })
}

// Enemy and dungeon receipts name Combat, but a specific stance can train
// several individual skills. Respect the user's exclusions on the actual
// optional detour, even when combat is nested under a different purchase.
pub(super) fn excludes_step(
    catalog: &GameCatalog,
    excluded: &BTreeSet<String>,
    step: &super::TimedStep,
) -> bool {
    !excluded.is_empty()
        && (excludes_training(catalog, excluded, &step.skill_id)
            || step
                .xp_by_skill
                .iter()
                .any(|(skill, &xp)| xp > 0. && excludes_training(catalog, excluded, skill)))
}

fn allowed_source(source: &CandidateSource, excluded: &BTreeSet<String>) -> bool {
    source.status.is_unlocked() && permitted_source(source, excluded)
}

fn permitted_source(source: &CandidateSource, excluded: &BTreeSet<String>) -> bool {
    supported_item_source(source)
        && source
            .skill_id
            .as_deref()
            .is_none_or(|skill| !skill_excluded(excluded, skill))
        && (!matches!(
            source.kind,
            SourceKind::CombatDrop { .. }
                | SourceKind::DungeonReward { .. }
                | SourceKind::CombatAreaReward { .. }
                | SourceKind::SlayerMaster { .. }
        ) || !skill_excluded(excluded, COMBAT))
}

fn allowed_item_sources(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    item_id: &str,
    excluded: &BTreeSet<String>,
) -> Vec<CandidateSource> {
    let mut sources = catalog
        .acquisition_index
        .sources_for_item(item_id, profile, false);
    sources.retain(|source| allowed_source(source, excluded));
    sources.sort_by(|a, b| {
        let prefer = |source: &CandidateSource| {
            let pinned = profile.preferred_sources.get(item_id) == Some(&source.source_id);
            let kind_rank = match source.kind {
                SourceKind::ShopPurchase { .. } | SourceKind::Recipe { .. } => 0,
                SourceKind::Gathering { .. } => 1,
                _ => 2,
            };
            (!pinned, kind_rank)
        };
        prefer(a)
            .cmp(&prefer(b))
            .then_with(|| a.source_id.cmp(&b.source_id))
    });
    sources.truncate(MAX_ITEM_SOURCES);
    sources
}

#[derive(Default)]
pub(super) struct UpgradeMemo {
    training: BTreeMap<String, Vec<CombatTrainingOption>>,
    combat_stance: Option<Vec<UpgradeCandidate>>,
    astrology: rustc_hash::FxHashMap<BTreeSet<String>, Vec<UpgradeCandidate>>,
    gear: rustc_hash::FxHashMap<String, Vec<UpgradeCandidate>>,
}

/// Deterministic and bounded. Call with a newly replayed profile to discover newly available setups.
pub fn discover_upgrades(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    goal: &ChainTarget,
    excluded_skills: &BTreeSet<String>,
) -> Vec<UpgradeCandidate> {
    let mut memo = UpgradeMemo::default();
    discover_upgrades_memo(catalog, profile, goal, excluded_skills, &mut memo, None)
}

pub(super) fn discover_upgrades_memo(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    goal: &ChainTarget,
    excluded_skills: &BTreeSet<String>,
    memo: &mut UpgradeMemo,
    token: Option<&SimJobToken>,
) -> Vec<UpgradeCandidate> {
    if token.is_some_and(SimJobToken::is_cancelled) {
        return Vec::new();
    }
    let scope = goal_scope(catalog, profile, goal);
    let mut candidates = Vec::new();
    for animal_id in scope.hunting_animals.iter().take(MAX_HUNTING_TARGETS) {
        if token.is_some_and(SimJobToken::is_cancelled) {
            return candidates;
        }
        if let Some(animal) = catalog.hunting_animals.get(animal_id) {
            candidates.extend(hunting_setups(
                catalog,
                profile,
                animal,
                excluded_skills,
                &mut memo.training,
                token,
            ));
        }
    }
    if token.is_some_and(SimJobToken::is_cancelled) {
        return candidates;
    }
    if scope.skills.contains(COMBAT) {
        let stances = memo.combat_stance.get_or_insert_with(|| {
            let mut out = Vec::new();
            let loadout = profile.loadout_for_skill(COMBAT);
            for stance_id in weapon_stances(catalog, &loadout) {
                if loadout.attack_stance.as_ref() != Some(stance_id)
                    && let Some(stance) = catalog.attack_stances.get(stance_id)
                {
                    out.push(UpgradeCandidate {
                        id: format!("stance:{stance_id}"),
                        label: format!("Use {} stance", stance.display_name),
                        prep: vec![],
                        setup: UpgradeSetup::CombatStance {
                            stance_id: stance_id.clone(),
                        },
                        target_skill_ids: BTreeSet::from([COMBAT.into()]),
                    });
                }
            }
            out
        });
        candidates.extend(stances.iter().cloned());
    }
    if !skill_excluded(excluded_skills, ASTROLOGY) {
        let astro = memo
            .astrology
            .entry(scope.skills.clone())
            .or_insert_with(|| astrology_setups(catalog, profile, &scope.skills));
        candidates.extend(astro.iter().cloned());
    }
    for skill_id in scope.skills.iter().take(MAX_SKILL_CONTEXTS) {
        if token.is_some_and(SimJobToken::is_cancelled) {
            return candidates;
        }
        let gear = memo
            .gear
            .entry(skill_id.clone())
            .or_insert_with(|| gear_setups(catalog, profile, skill_id, excluded_skills));
        candidates.extend(gear.iter().cloned());
    }
    candidates
}

/// Exact Knowledge boundary using normal Astrology actions, tracking XP, loot and consumed stock.
pub fn simulate_study_to_knowledge(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    constellation_id: &str,
    target_knowledge: f64,
    max_duration_hours: f64,
    rng: &mut Xoshiro256PlusPlus,
) -> SkillTrialOutcome {
    simulate_study_to_knowledge_with_token(
        catalog,
        profile,
        constellation_id,
        target_knowledge,
        max_duration_hours,
        rng,
        None,
    )
}

/// Exact Knowledge boundary using normal Astrology actions with cooperative cancellation.
pub fn simulate_study_to_knowledge_with_token(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    constellation_id: &str,
    target_knowledge: f64,
    max_duration_hours: f64,
    rng: &mut Xoshiro256PlusPlus,
    cancel_token: Option<&SimJobToken>,
) -> SkillTrialOutcome {
    use crate::skills::StopReason;
    if cancel_token.is_some_and(SimJobToken::is_cancelled) {
        return SkillTrialOutcome {
            skill_id: ASTROLOGY.into(),
            target_id: constellation_id.into(),
            stop_reason: StopReason::Cancelled,
            ..SkillTrialOutcome::default()
        };
    }
    if !target_knowledge.is_finite()
        || target_knowledge < 0.0
        || !max_duration_hours.is_finite()
        || max_duration_hours < 0.0
        || catalog
            .astrology_constellations
            .get(constellation_id)
            .is_none_or(|constellation| {
                !unlocked(
                    catalog,
                    profile,
                    &catalog.effective_astrology_constellation_requirements(constellation),
                )
            })
    {
        return SkillTrialOutcome {
            skill_id: ASTROLOGY.into(),
            target_id: constellation_id.into(),
            stop_reason: StopReason::InvalidTarget,
            ..SkillTrialOutcome::default()
        };
    }
    if max_duration_hours == 0.0 {
        return SkillTrialOutcome {
            skill_id: ASTROLOGY.into(),
            target_id: constellation_id.into(),
            stop_reason: StopReason::MaxDurationSafetyCap,
            ..SkillTrialOutcome::default()
        };
    }
    simulate_astrology_to_knowledge_with_token(
        catalog,
        profile,
        constellation_id,
        target_knowledge,
        max_duration_hours,
        rng,
        cancel_token,
    )
}

fn hunting_setups(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    animal: &HuntingAnimal,
    excluded: &BTreeSet<String>,
    training: &mut BTreeMap<String, Vec<CombatTrainingOption>>,
    token: Option<&SimJobToken>,
) -> Vec<UpgradeCandidate> {
    if !unlocked(
        catalog,
        profile,
        &catalog.effective_hunting_animal_requirements(animal),
    ) {
        return Vec::new();
    }
    let loadout = profile.loadout_for_skill(HUNTING);
    let traps = hunting_trap_options(catalog, profile, animal, excluded);
    let target_skill_ids = BTreeSet::from([HUNTING.into()]);
    let mut candidates = Vec::new();
    if animal.enable_trapless {
        let unlocked_now = unlocked(catalog, profile, &animal.trapless_requirements);
        let setup = UpgradeSetup::Hunting {
            animal_id: animal.id.clone(),
            trap_item_id: None,
            mode: DepletionMode::Deplete,
        };
        if unlocked_now && !loadout.trapless_enabled {
            candidates.push(UpgradeCandidate {
                id: format!("trapless:{}", animal.id),
                label: format!("Hunt {} without traps", animal.display_name),
                prep: vec![],
                setup: setup.clone(),
                target_skill_ids: target_skill_ids.clone(),
            });
        }
        if !unlocked_now {
            for requirement_path in
                trapless_level_paths(catalog, profile, &animal.trapless_requirements, excluded)
            {
                let mut choices = vec![(String::new(), Vec::new())];
                for (skill_id, level) in requirement_path {
                    let options: Vec<_> = if skill_id == HUNTING {
                        let for_trap = |trap: Option<(&Item, DepletionMode)>| {
                            let mut ordinary_hunt = loadout.clone();
                            ordinary_hunt.trapless_enabled = false;
                            ordinary_hunt.trap =
                                trap.map(|(item, mode)| ConsumableSlotConfig::new(&item.id, mode));
                            let key = trap
                                .map_or("no-trap", |(item, _)| item.id.as_str())
                                .to_owned();
                            let target = ChainTarget::SkillAction(SkillActionTarget::Hunting {
                                animal_id: animal.id.clone(),
                            });
                            (key, target, ordinary_hunt)
                        };
                        if animal.trap_type.is_none() {
                            vec![for_trap(None)]
                        } else {
                            traps
                                .iter()
                                .take(2)
                                .map(|&trap| for_trap(Some(trap)))
                                .collect()
                        }
                    } else {
                        if token.is_some_and(SimJobToken::is_cancelled) {
                            return candidates;
                        }
                        if !training.contains_key(&skill_id) {
                            let computed = combat_training_options_with_token(
                                catalog, profile, &skill_id, excluded, token,
                            );
                            if token.is_some_and(SimJobToken::is_cancelled) {
                                return candidates;
                            }
                            training.insert(skill_id.clone(), computed);
                        }
                        training
                            .get(&skill_id)
                            .into_iter()
                            .flatten()
                            .take(2)
                            .map(|option| {
                                (
                                    option.key.clone(),
                                    ChainTarget::Combat(option.target.clone()),
                                    option.loadout.clone(),
                                )
                            })
                            .collect()
                    };
                    let mut new_choices = Vec::new();
                    for (route_key, existing) in &choices {
                        for (key, target, loadout) in &options {
                            let mut prep = existing.clone();
                            prep.push(UpgradePrep::Chain {
                                target: target.clone(),
                                mode: CalcMode::TargetLevel {
                                    skill_id: Some(skill_id.clone()),
                                    target_level: level,
                                },
                                loadout: Some(Box::new(loadout.clone())),
                                source_id: None,
                            });
                            new_choices
                                .push((format!("{route_key}/{skill_id}:{level}:{key}"), prep));
                        }
                    }
                    new_choices.truncate(4);
                    choices = new_choices;
                }
                for (route_key, prep) in choices.into_iter().filter(|(_, prep)| !prep.is_empty()) {
                    candidates.push(UpgradeCandidate {
                        id: format!("trapless:{}:{route_key}", animal.id),
                        label: format!("Train for Trapless Hunting of {}", animal.display_name),
                        prep,
                        setup: setup.clone(),
                        target_skill_ids: target_skill_ids.clone(),
                    });
                }
            }
        }
    }
    for (trap, mode) in traps {
        if !loadout.trapless_enabled
            && loadout.trap.as_ref().is_some_and(|cfg| {
                cfg.enabled && cfg.item_id == trap.id && cfg.depletion_mode == mode
            })
        {
            continue;
        }
        candidates.push(UpgradeCandidate {
            id: format!("trap:{}:{}", animal.id, trap.id),
            label: format!("Hunt {} using {}", animal.display_name, trap.display_name),
            // Traps are mandatory supplies of this method and priced by its execution chain.
            prep: vec![],
            setup: UpgradeSetup::Hunting {
                animal_id: animal.id.clone(),
                trap_item_id: Some(trap.id.clone()),
                mode,
            },
            target_skill_ids: target_skill_ids.clone(),
        });
    }
    candidates
}

fn hunting_trap_options<'a>(
    catalog: &'a GameCatalog,
    profile: &PlayerProfile,
    animal: &HuntingAnimal,
    excluded: &BTreeSet<String>,
) -> Vec<(&'a Item, DepletionMode)> {
    let Some(trap_type) = &animal.trap_type else {
        return vec![];
    };
    let mut traps: Vec<_> = catalog
        .items
        .values()
        .filter(|item| {
            item.capabilities
                .hunting_trap
                .as_ref()
                .is_some_and(|trap| &trap.trap_type == trap_type)
        })
        .collect();
    traps.sort_by(|a, b| {
        profile
            .owned_pool
            .consumable_quantity(&b.id)
            .cmp(&profile.owned_pool.consumable_quantity(&a.id))
            .then_with(|| a.id.cmp(&b.id))
    });
    traps
        .into_iter()
        .filter_map(|trap| {
            if !allowed_item_sources(catalog, profile, &trap.id, excluded).is_empty() {
                Some((trap, DepletionMode::SelfSustain))
            } else if profile.owned_pool.consumable_quantity(&trap.id) > 0 {
                Some((trap, DepletionMode::Deplete))
            } else {
                None
            }
        })
        .take(6)
        .collect()
}

/// Expand unsatisfied alternative groups into a small set of level combinations.
fn trapless_level_paths(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    requirements: &[Requirement],
    excluded: &BTreeSet<String>,
) -> Vec<BTreeMap<String, u32>> {
    let mut paths = vec![BTreeMap::new()];
    let mut index = 0;
    while index < requirements.len() {
        let start = index;
        index += 1;
        while index < requirements.len() && requirements[index].is_or {
            index += 1;
        }
        let group = &requirements[start..index];
        if unlocked(catalog, profile, group) {
            continue;
        }
        let mut next = Vec::new();
        for requirement in group {
            let RequirementKind::Level { skill_id, level } = &requirement.kind else {
                continue;
            };
            let combat_training = !skill_excluded(excluded, COMBAT)
                && catalog.attack_stances.values().any(|stance| {
                    stance
                        .experience_gain
                        .iter()
                        .any(|gain| &gain.skill_id == skill_id && gain.experience_per_damage > 0.0)
                });
            if skill_excluded(excluded, skill_id) || (skill_id != HUNTING && !combat_training) {
                continue;
            }
            for path in &paths {
                let mut path: BTreeMap<String, u32> = path.clone();
                path.entry(skill_id.clone())
                    .and_modify(|known| *known = (*known).max(*level))
                    .or_insert(*level);
                next.push(path);
            }
        }
        next.sort();
        next.dedup();
        next.truncate(3);
        if next.is_empty() {
            return next;
        }
        paths = next;
    }
    paths
}

fn weapon_stances<'a>(catalog: &'a GameCatalog, loadout: &SkillLoadout) -> &'a [String] {
    let weapon_type = loadout
        .equipment
        .get(WEAPON_SLOT)
        .and_then(|item_id| catalog.items.get(item_id))
        .and_then(|item| item.capabilities.weapon.as_ref())
        .map_or("MelvorBase:Melee", |weapon| weapon.weapon_type.as_str());
    catalog
        .weapon_types
        .get(weapon_type)
        .map_or(&[], |weapon| weapon.stances.as_slice())
}

fn required_ammo_available(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
) -> bool {
    let weapon = loadout
        .equipment
        .get(WEAPON_SLOT)
        .and_then(|id| catalog.items.get(id));
    let Some(required_type) = weapon
        .and_then(|item| item.capabilities.weapon.as_ref())
        .and_then(|weapon| weapon.required_ammo_type.as_ref())
    else {
        return true;
    };
    // Combat resolves ammo by type across equipped items. Thrown weapons supply
    // their own ammunition, so check the stack and requirements in the weapon slot.
    let matches_type = |item: &Item| {
        item.capabilities
            .equipment
            .as_ref()
            .is_some_and(|eq| eq.ammo_type.as_ref() == Some(required_type))
    };
    let (item, slot) = if let Some(item) = weapon.filter(|item| matches_type(item)) {
        (item, WEAPON_SLOT)
    } else {
        let ammo = loadout.equipment.get(AMMO_SLOT).or_else(|| {
            loadout
                .ammo
                .as_ref()
                .filter(|config| config.enabled)
                .map(|config| &config.item_id)
        });
        let Some(item) = ammo
            .and_then(|id| catalog.items.get(id))
            .filter(|item| matches_type(item))
        else {
            return false;
        };
        (item, AMMO_SLOT)
    };
    profile.owned_pool.consumable_quantity(&item.id) > 0
        && gear_requirements_met(
            catalog,
            profile,
            COMBAT,
            item,
            &UpgradeSlot::Equipment(slot.into()),
        )
}

fn finite_combat_loadout(loadout: &mut SkillLoadout) {
    for config in [
        &mut loadout.food,
        &mut loadout.potion,
        &mut loadout.ammo,
        &mut loadout.bait,
        &mut loadout.trap,
    ]
    .into_iter()
    .filter_map(Option::as_mut)
    .chain(loadout.extra_consumables.values_mut())
    {
        config.depletion_mode = DepletionMode::Deplete;
        config.quantity_override = None;
    }
    loadout.rune_depletion_mode = DepletionMode::Deplete;
    loadout.prayer_depletion_mode = DepletionMode::Deplete;
}

#[derive(Debug, Clone, PartialEq)]
pub struct CombatTrainingOption {
    pub target: CombatTarget,
    pub loadout: SkillLoadout,
    pub label: String,
    pub xp_per_hr: f64,
    key: String,
}

/// Shortlist actual owned setups and permitted enemies that earn the specified combat skill XP.
/// A brief finite-stock screen orders the options. Full preparation must be replayed separately.
pub fn combat_training_options(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
) -> Vec<CombatTrainingOption> {
    combat_training_options_with_token(catalog, profile, skill_id, &BTreeSet::new(), None)
}

pub(crate) fn combat_training_options_with_token(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    excluded: &BTreeSet<String>,
    token: Option<&SimJobToken>,
) -> Vec<CombatTrainingOption> {
    if token.is_some_and(SimJobToken::is_cancelled) {
        return Vec::new();
    }
    let base = profile.loadout_for_skill(COMBAT);
    let weapon_slot = UpgradeSlot::Equipment(WEAPON_SLOT.into());
    let trainable =
        |id: &str| super::guide::matrix::training_stance(catalog, excluded, id, skill_id);
    let mut weapons: Vec<_> = catalog
        .items
        .values()
        .filter(|item| {
            profile_owns(profile, &item.id)
                && gear_requirements_met(catalog, profile, COMBAT, item, &weapon_slot)
                && item
                    .capabilities
                    .weapon
                    .as_ref()
                    .and_then(|weapon| catalog.weapon_types.get(&weapon.weapon_type))
                    .is_some_and(|weapon| weapon.stances.iter().any(|stance| trainable(stance)))
        })
        .collect();
    weapons.sort_by(|a, b| {
        let power = |item: &Item| {
            item.capabilities
                .equipment
                .as_ref()
                .map_or(0.0, |equipment| {
                    let interval = equipment
                        .stats
                        .stats
                        .get("MelvorBase:AttackInterval")
                        .copied()
                        .unwrap_or(3000.0);
                    equipment.stats.power_ratings.values().copied().sum::<f64>()
                        / interval.max(250.0)
                })
        };
        power(b).total_cmp(&power(a)).then_with(|| a.id.cmp(&b.id))
    });
    let base_weapon = base.equipment.get(WEAPON_SLOT);
    let base_allowed = base_weapon.is_none_or(|id| {
        catalog.items.get(id).is_some_and(|item| {
            profile_owns(profile, id)
                && gear_requirements_met(catalog, profile, COMBAT, item, &weapon_slot)
        })
    });
    let mut loadouts = Vec::new();
    let add_stances = |loadouts: &mut Vec<SkillLoadout>, loadout: SkillLoadout| {
        if !required_ammo_available(catalog, profile, &loadout) {
            return;
        }
        for stance_id in weapon_stances(catalog, &loadout)
            .iter()
            .filter(|id| trainable(id))
        {
            let mut candidate = loadout.clone();
            candidate.attack_stance = Some(stance_id.clone());
            finite_combat_loadout(&mut candidate);
            if !loadouts.contains(&candidate) {
                loadouts.push(candidate);
            }
        }
    };
    if base_allowed {
        add_stances(&mut loadouts, base.clone());
    }
    for weapon in weapons
        .into_iter()
        .filter(|item| Some(&item.id) != base_weapon)
    {
        // Weapons rejected for missing ammunition must not consume a trial slot.
        if loadouts.len() >= MAX_TRAINING_LOADOUTS {
            break;
        }
        let mut loadout = base.clone();
        equip_item_safely(catalog, &mut loadout, WEAPON_SLOT, &weapon.id, &base);
        add_stances(&mut loadouts, loadout);
    }
    if loadouts.is_empty() {
        let mut unarmed = base;
        unarmed.equipment.remove(WEAPON_SLOT);
        add_stances(&mut loadouts, unarmed);
    }
    loadouts.truncate(MAX_TRAINING_LOADOUTS);
    if loadouts.is_empty() {
        return Vec::new();
    }
    let mut enemies: Vec<_> = catalog
        .combat_areas
        .values()
        .filter(|area| {
            unlocked(
                catalog,
                profile,
                &catalog.effective_combat_area_requirements(area),
            )
        })
        .flat_map(|area| {
            area.enemies
                .iter()
                .filter_map(move |id| catalog.enemies.get(id).map(|enemy| (area, enemy)))
        })
        .filter(|(_, enemy)| {
            unlocked(
                catalog,
                profile,
                &catalog.effective_enemy_requirements(enemy),
            )
        })
        .collect();
    let player_hp_level = profile.skill_level("MelvorBase:Hitpoints");
    let challenge = |enemy: &mi2_data::Enemy| {
        enemy
            .levels
            .iter()
            .filter(|(id, _)| !id.ends_with(":Hitpoints"))
            .map(|(_, level)| *level)
            .max()
            .unwrap_or(1)
    };
    enemies.sort_by(|(area_a, a), (area_b, b)| {
        challenge(a)
            .cmp(&challenge(b))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| area_a.id.cmp(&area_b.id))
    });
    // Include easy prey and foes closer to the player's current durability. This places a hard
    // ceiling on expensive combat screens even on a fully unlocked profile.
    let mut enemy_indices = BTreeSet::new();
    for start in [0, player_hp_level / 3, player_hp_level * 2 / 3] {
        let start = enemies.partition_point(|(_, enemy)| challenge(enemy) < start);
        enemy_indices.extend((start..start + 2).filter(|&index| index < enemies.len()));
    }
    // Armour and Ward also award XP on each kill. Consider those enemies separately so an
    // inexpensive, high-XP fight is not dropped solely on its ordinary combat level.
    let mut bonus_experience_enemies: Vec<_> = enemies
        .iter()
        .enumerate()
        .filter_map(|(index, (_, enemy))| {
            let stat = |id| enemy.stats.stats.get(id).copied().unwrap_or(0.0);
            let bonus = 4.0 * stat("MelvorBase:Armour") + 50.0 * stat("MelvorBase:MaximumWard");
            (bonus > 0.0 && challenge(enemy) <= player_hp_level.saturating_add(10))
                .then_some((bonus, index))
        })
        .collect();
    bonus_experience_enemies.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    enemy_indices.extend(
        bonus_experience_enemies
            .into_iter()
            .take(2)
            .map(|(_, index)| index),
    );
    let config = CombatSimConfig {
        fresh_slayer_tasks: true,
        progression_mode: ProgressionMode::FrozenSnapshot,
        populate_bracket_cache: false,
        cancel_token: token.cloned(),
        collect_stat_provenance: false,
        ..CombatSimConfig::default()
    };
    let selected_enemies: Vec<_> = enemy_indices
        .into_iter()
        .take(MAX_TRAINING_ENEMIES)
        .map(|index| enemies[index])
        .collect();
    let pairs: Vec<_> = loadouts
        .iter()
        .flat_map(|loadout| selected_enemies.iter().map(move |&e| (loadout, e)))
        .collect();
    use rayon::prelude::*;
    let mut rated: Vec<_> = pairs
        .into_par_iter()
        .filter_map(|(loadout, (area, enemy))| {
            if token.is_some_and(SimJobToken::is_cancelled) {
                return None;
            }
            let target = CombatTarget::EnemyInArea {
                enemy_id: enemy.id.clone(),
                area_id: area.id.clone(),
            };
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x4D49325F55504752);
            let trial = simulate_combat_trial_with_config(
                catalog,
                profile,
                loadout,
                &target,
                CombatStopCondition::DurationHours(0.04),
                None,
                &config,
                &mut rng,
            );
            if token.is_some_and(SimJobToken::is_cancelled) {
                return None;
            }
            let gain = trial.xp_gained.get(skill_id).copied().unwrap_or(0.0);
            if trial.stop_reason != CombatStopReason::DurationReached
                || trial.deaths > 0
                || trial.lethal_oneshot_warning
                || !gain.is_finite()
                || gain <= 0.0
            {
                return None;
            }
            let stance = loadout.attack_stance.as_deref().unwrap_or_default();
            let stance_name = catalog
                .attack_stances
                .get(stance)
                .map_or(stance, |def| def.display_name.as_str());
            let weapon = loadout
                .equipment
                .get(WEAPON_SLOT)
                .map_or("unarmed", String::as_str);
            let key = format!("{}:{}:{weapon}:{stance}", area.id, enemy.id);
            let xp_per_hr = if trial.elapsed_hours > 0.0 {
                gain / trial.elapsed_hours
            } else {
                0.0
            };
            Some((
                gain,
                trial.starting_food_spent(),
                CombatTrainingOption {
                    target,
                    loadout: loadout.clone(),
                    label: format!("{} using {}", enemy.display_name, stance_name),
                    xp_per_hr,
                    key,
                },
            ))
        })
        .collect();
    rated.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.key.cmp(&b.2.key))
    });
    let mut ordered = Vec::new();
    let mut alternatives = Vec::new();
    for (_, _, candidate) in rated {
        if ordered
            .iter()
            .any(|option: &CombatTrainingOption| option.loadout == candidate.loadout)
        {
            alternatives.push(candidate);
        } else {
            ordered.push(candidate);
        }
    }
    ordered.extend(alternatives);
    ordered.truncate(MAX_TRAINING_RESULTS);
    ordered
}

pub(super) fn beneficial_modifier_value(modifier: &mi2_data::ComponentModifier) -> f64 {
    let stat = &modifier.stat.name;
    let stat_type = modifier.stat.stats_type.as_str();
    let targets_enemy = modifier
        .local_context
        .as_ref()
        .and_then(|c| c.get("Component"))
        .and_then(|c| c.get("Component"))
        .and_then(serde_json::Value::as_str)
        == Some("Enemy");
    let positive_interval = matches!(
        stat.as_str(),
        "PercentMaintenanceInterval"
            | "FlatMaintenanceInterval"
            | "PercentFoodConsumptionInterval"
            | "FlatFoodConsumptionInterval"
            | "PercentLifespanInterval"
            | "FlatLifespanInterval"
    );
    let base_negate = (stat.contains("Interval") && !positive_interval)
        || stat.contains("DamageTaken")
        || stat.contains("Difficulty")
        || stat.contains("Cost")
        || stat.contains("Steps")
        || (stat_type == "MelvorBase:WoodcuttingAction" && stat.ends_with("MaxHealth"));
    let negate = base_negate ^ targets_enemy;
    if negate {
        -modifier.value
    } else {
        modifier.value
    }
}

pub(super) fn scoped_bundle_weight(
    catalog: &GameCatalog,
    bundle: &ModifierBundle,
    skill_id: &str,
) -> f64 {
    let stat_matches = |modifier: &mi2_data::ComponentModifier| {
        if let Some(entity) = modifier
            .local_context
            .as_ref()
            .and_then(|local| local.get("Component"))
            .and_then(|component| component.get("Entity"))
            .and_then(serde_json::Value::as_str)
            && !entity.starts_with("Placeholder:")
        {
            return entity == skill_id
                || (skill_id == COMBAT
                    && catalog
                        .skills
                        .get(entity)
                        .is_some_and(|skill| skill.is_combat));
        }
        let stat_type = modifier.stat.stats_type.as_str();
        stat_type == skill_id
            || stat_type.strip_prefix(skill_id) == Some("Action")
            || stat_type == "MelvorBase:Experience"
            || (skill_id == COMBAT
                && matches!(
                    stat_type,
                    "MelvorBase:Character"
                        | "MelvorBase:Target"
                        | "MelvorBase:CombatAction"
                        | "MelvorBase:CombatEffect"
                        | "MelvorBase:CombatLoot"
                        | "MelvorBase:CombatFood"
                        | "MelvorBase:MagicSpell"
                        | "MelvorBase:AmmoConsumption"
                        | "MelvorBase:Prayer"
                        | "MelvorBase:SlayerTasks"
                ))
    };
    let weight = bundle
        .component
        .iter()
        .filter(|modifier| stat_matches(modifier))
        .map(|modifier| {
            // This is only a shortlist priority. Different units and conditional applicability
            // are resolved by the trial, not inferred from this score.
            beneficial_modifier_value(modifier).max(0.0).ln_1p()
        })
        .sum::<f64>();
    let globals = bundle
        .global
        .iter()
        .filter(|modifier| skill_id == COMBAT || !modifier.stat_group.contains("AutoEat"))
        .map(|modifier| modifier.value.abs().ln_1p())
        .sum::<f64>();
    weight
        + globals
        + if skill_id == COMBAT && !bundle.combat_effect.is_empty() {
            0.2
        } else {
            0.0
        }
}

fn node_weight(
    catalog: &GameCatalog,
    bonus: Option<&ModifierBundle>,
    skills: &BTreeSet<String>,
) -> (f64, BTreeSet<String>) {
    let mut score = 0.0;
    let mut relevant = BTreeSet::new();
    if let Some(bonus) = bonus {
        for skill in skills {
            let value = scoped_bundle_weight(catalog, bonus, skill);
            if value > 0.0 {
                score += value;
                relevant.insert(skill.clone());
            }
        }
    }
    (score, relevant)
}

fn astrology_setups(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skills: &BTreeSet<String>,
) -> Vec<UpgradeCandidate> {
    let mut ranked = Vec::new();
    for constellation in catalog
        .astrology_constellations
        .values()
        .filter(|constellation| {
            !constellation.minor_nodes.is_empty()
                && unlocked(
                    catalog,
                    profile,
                    &catalog.effective_astrology_constellation_requirements(constellation),
                )
        })
    {
        let mut thresholds = constellation.minor_node_unlock_knowledge.clone();
        thresholds.sort_unstable();
        let state = profile.astrology_constellations.get(&constellation.id);
        let current_knowledge = state.map_or(0.0, |state| state.knowledge);
        let minor_count = state.map_or(0, |state| state.unlocked_minor_nodes.len());
        let major_count = state.map_or(0, |state| state.unlocked_major_nodes.len());
        let (minor_bonus, minor_skills) = node_weight(
            catalog,
            constellation.per_minor_node_bonuses.as_ref(),
            skills,
        );
        let mut available_minor: Vec<_> = constellation
            .minor_nodes
            .iter()
            .filter_map(|id| {
                let node = catalog.astrology_nodes.get(id)?;
                if state.is_some_and(|state| state.unlocked_minor_nodes.contains(id))
                    || !unlocked(catalog, profile, &node.unlock_requirements)
                {
                    return None;
                }
                let (score, relevant) = node_weight(catalog, node.bonuses.as_ref(), skills);
                Some((score, relevant, node))
            })
            .collect();
        available_minor.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.id.cmp(&b.2.id)));
        let mut push = |node: &mi2_data::AstrologyNode,
                        minor_nodes: Vec<String>,
                        major_node: Option<String>,
                        knowledge: f64,
                        score: f64,
                        target_skill_ids: BTreeSet<String>| {
            if target_skill_ids.is_empty() || !knowledge.is_finite() {
                return;
            }
            let shortfall = (knowledge - current_knowledge).max(0.0);
            if shortfall > 0.0 && constellation.base_knowledge <= 0.0 {
                return;
            }
            let approximate_hours = shortfall / constellation.base_knowledge.max(0.001)
                * constellation.base_interval
                / 3_600_000.0;
            let prep = if shortfall > 0.0 {
                vec![UpgradePrep::Study {
                    constellation_id: constellation.id.clone(),
                    target_knowledge: knowledge,
                }]
            } else {
                vec![]
            };
            ranked.push((
                prep.is_empty(),
                score / (1.0 + approximate_hours),
                UpgradeCandidate {
                    id: format!("astrology:{}:{}", constellation.id, node.id),
                    label: format!(
                        "Unlock {} in {}",
                        node.display_name, constellation.display_name
                    ),
                    prep,
                    setup: UpgradeSetup::AstrologyNodes {
                        constellation_id: constellation.id.clone(),
                        minor_nodes,
                        major_node,
                    },
                    target_skill_ids,
                },
            ));
        };
        if let Some(&threshold) = thresholds.get(minor_count) {
            for (score, relevant, node) in available_minor.iter().take(2) {
                push(
                    node,
                    vec![node.id.clone()],
                    None,
                    threshold as f64,
                    score + minor_bonus,
                    relevant.union(&minor_skills).cloned().collect(),
                );
            }
        }
        let per_major = constellation.minor_nodes_per_major_node as usize;
        if per_major == 0 {
            continue;
        }
        let required_minors = (major_count + 1) * per_major;
        let missing_minor_count = required_minors.saturating_sub(minor_count);
        if missing_minor_count > available_minor.len() {
            continue;
        }
        let knowledge = if missing_minor_count > 0 {
            let Some(&threshold) = thresholds.get(required_minors - 1) else {
                continue;
            };
            threshold as f64
        } else {
            current_knowledge
        };
        let prereqs: Vec<_> = available_minor
            .iter()
            .take(missing_minor_count)
            .map(|(_, _, node)| node.id.clone())
            .collect();
        let mut projected = profile.clone();
        let projected_state = projected
            .astrology_constellations
            .entry(constellation.id.clone())
            .or_default();
        projected_state
            .unlocked_minor_nodes
            .extend(prereqs.iter().cloned());
        for id in &constellation.major_nodes {
            let Some(node) = catalog.astrology_nodes.get(id) else {
                continue;
            };
            if state.is_some_and(|state| state.unlocked_major_nodes.contains(id))
                || !unlocked(catalog, &projected, &node.unlock_requirements)
            {
                continue;
            }
            let (score, relevant) = node_weight(catalog, node.bonuses.as_ref(), skills);
            push(
                node,
                prereqs.clone(),
                Some(id.clone()),
                knowledge,
                score,
                relevant,
            );
        }
    }
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });
    ranked
        .into_iter()
        .take(6)
        .map(|(_, _, candidate)| candidate)
        .collect()
}

fn gear_options(
    catalog: &GameCatalog,
    skill_id: &str,
    item: &Item,
    score: impl Fn(Option<&ModifierBundle>) -> f64,
    include_healing: bool,
) -> Vec<(UpgradeSlot, f64)> {
    let mut options = Vec::new();
    if let Some(food) = &item.capabilities.food
        && food_capability_applies(item, skill_id)
    {
        let active = food
            .bonuses_component
            .as_ref()
            .is_none_or(|component| component.entity == skill_id);
        let weight = if active {
            score(food.bonuses.as_ref())
        } else {
            0.0
        };
        if include_healing || weight > 0.0 {
            options.push((
                UpgradeSlot::Food,
                weight + (food.base_healing as f64).ln_1p() / 5.0,
            ));
        }
    }
    if let Some(tool) = &item.capabilities.toolbelt {
        let weight = score(tool.bonuses.as_ref());
        if weight > 0.0 {
            for (id, slot) in &catalog.toolbelt_slots {
                if slot
                    .skill_id
                    .as_deref()
                    .is_none_or(|skill| skill == skill_id)
                    && (slot.fits_type == tool.fits_in_slot || *id == tool.fits_in_slot)
                {
                    let purpose = if id.contains("Potion") || slot.fits_type.contains("Potion") {
                        UpgradeSlot::Potion(id.clone())
                    } else {
                        UpgradeSlot::Toolbelt(id.clone())
                    };
                    options.push((purpose, weight));
                }
            }
        }
    }
    if let Some(equipment) = &item.capabilities.equipment {
        let mut weight = score(equipment.bonuses.as_ref());
        if skill_id == COMBAT {
            weight += equipment
                .stats
                .stats
                .iter()
                .filter(|(id, _)| id.as_str() != "MelvorBase:AttackInterval")
                .map(|(_, value)| value.max(0.0).ln_1p() / 10.0)
                .sum::<f64>();
            weight += equipment
                .stats
                .power_ratings
                .values()
                .chain(equipment.stats.protection_ratings.values())
                .map(|value| value.max(0.0).ln_1p() / 10.0)
                .sum::<f64>();
            weight += if item.capabilities.weapon.is_some() {
                0.1
            } else {
                0.0
            };
        }
        if weight > 0.0 {
            for (id, slot) in &catalog.equipment_slots {
                if slot.fits_type == equipment.equipment_type {
                    options.push((UpgradeSlot::Equipment(id.clone()), weight));
                }
            }
        }
    }
    options
}

fn is_current_gear(loadout: &SkillLoadout, slot: &UpgradeSlot, item_id: &str) -> bool {
    match slot {
        UpgradeSlot::Food => loadout
            .food
            .as_ref()
            .is_some_and(|config| config.enabled && config.item_id == item_id),
        UpgradeSlot::Potion(slot_id) => {
            loadout
                .potion
                .as_ref()
                .is_some_and(|config| config.enabled && config.item_id == item_id)
                || loadout
                    .toolbelt
                    .get(slot_id)
                    .is_some_and(|id| id == item_id)
        }
        UpgradeSlot::Equipment(slot_id) => loadout
            .equipment
            .get(slot_id)
            .is_some_and(|id| id == item_id),
        UpgradeSlot::Toolbelt(_) => loadout.toolbelt.values().any(|id| id == item_id),
    }
}

fn gear_setups(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    excluded: &BTreeSet<String>,
) -> Vec<UpgradeCandidate> {
    let loadout = profile.loadout_for_skill(skill_id);
    let mut ranked: Vec<_> = catalog
        .items
        .values()
        .flat_map(|item| {
            gear_options(
                catalog,
                skill_id,
                item,
                |bonuses| {
                    bonuses.map_or(0.0, |bonus| scoped_bundle_weight(catalog, bonus, skill_id))
                },
                true,
            )
            .into_iter()
            .filter_map(|(slot, score)| {
                // A configured consumable may have run out since the last checkpoint.
                // Rediscover it as a paid refill only when there is no stock left.
                let owned = gear_owned(profile, item, &slot);
                if (owned && is_current_gear(&loadout, &slot, &item.id))
                    || !gear_requirements_met(catalog, profile, skill_id, item, &slot)
                {
                    return None;
                }
                Some((owned, score, item, slot))
            })
            .collect::<Vec<_>>()
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.id.cmp(&b.2.id))
            .then_with(|| a.3.cmp(&b.3))
    });
    let mut candidates = Vec::new();
    let mut per_kind = BTreeMap::<(bool, &str), usize>::new();
    let mut seen = BTreeSet::new();
    for (owned, _, item, slot) in ranked {
        let count = per_kind.entry((owned, slot.kind())).or_default();
        if *count
            >= if owned {
                MAX_OWNED_PER_SLOT_KIND
            } else {
                MAX_PAID_PER_SLOT_KIND
            }
        {
            continue;
        }
        let slot_key = match &slot {
            UpgradeSlot::Food => "food",
            UpgradeSlot::Potion(id) | UpgradeSlot::Equipment(id) | UpgradeSlot::Toolbelt(id) => id,
        };
        // Compatible potions are represented by a single active slot per skill.
        let key = (
            item.id.as_str(),
            if matches!(slot, UpgradeSlot::Potion(_)) {
                "potion".to_owned()
            } else {
                slot_key.to_owned()
            },
        );
        if !seen.insert(key) {
            continue;
        }
        // Skip unavailable sources before cloning a profile for the equip check.
        let sources = if owned {
            Vec::new()
        } else {
            let sources = allowed_item_sources(catalog, profile, &item.id, excluded);
            if sources.is_empty() {
                continue;
            }
            sources
        };
        let mut probe = profile.clone();
        if !owned {
            probe.owned_pool.set_bank_quantity(&item.id, 1);
            if needs_stock(item, &slot) {
                probe.owned_pool.set_consumable_quantity(&item.id, 1);
            }
        }
        if apply_gear(catalog, &mut probe, skill_id, &item.id, &slot).is_err() {
            continue;
        }
        if owned {
            candidates.push(gear_candidate(skill_id, item, &slot, slot_key, None));
        } else {
            candidates.extend(
                sources
                    .iter()
                    .map(|source| gear_candidate(skill_id, item, &slot, slot_key, Some(source))),
            );
        }
        *count += 1;
    }
    candidates
}

fn gear_candidate(
    skill_id: &str,
    item: &Item,
    slot: &UpgradeSlot,
    slot_key: &str,
    source: Option<&CandidateSource>,
) -> UpgradeCandidate {
    let skills = BTreeSet::from([skill_id.into()]);

    let setup = UpgradeSetup::Gear {
        skill_id: skill_id.into(),
        item_id: item.id.clone(),
        slot: slot.clone(),
    };
    if let Some(source) = source {
        UpgradeCandidate {
            id: format!(
                "acquire:{skill_id}:{slot_key}:{}:{}",
                item.id, source.source_id
            ),
            label: format!(
                "Acquire and equip {} via {}",
                item.display_name, source.label
            ),
            prep: vec![UpgradePrep::Chain {
                target: ChainTarget::Item {
                    item_id: item.id.clone(),
                },
                mode: CalcMode::TargetQuantity(1),
                loadout: None,
                source_id: Some(source.source_id.clone()),
            }],
            setup,
            target_skill_ids: skills,
        }
    } else {
        UpgradeCandidate {
            id: format!("equip:{skill_id}:{slot_key}:{}", item.id),
            label: format!("Equip {}", item.display_name),
            prep: vec![],
            setup,
            target_skill_ids: skills,
        }
    }
}

#[cfg(test)]
mod weight_tests {
    use super::*;
    use mi2_data::{ComponentModifier, ModifierBundle, StatKey};

    fn comp(
        stats_type: &str,
        name: &str,
        value: f64,
        component: Option<&str>,
    ) -> ComponentModifier {
        ComponentModifier {
            stat: StatKey {
                stats_type: stats_type.into(),
                name: name.into(),
            },
            value,
            local_context: component.map(|c| {
                serde_json::json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": c } })
            }),
            from_context: None,
            condition: None,
            scaling: None,
        }
    }

    #[test]
    fn scoped_bundle_weight_scores_costs_intervals_and_enemy_debuffs() {
        let catalog = GameCatalog::default();
        for (skill, m) in [
            (
                "MelvorBase:Woodcutting",
                comp("MelvorBase:WoodcuttingAction", "FlatMaxHealth", -1.0, None),
            ),
            (
                "MelvorBase:Artisan",
                comp(
                    "MelvorBase:ArtisanAction",
                    "PercentIngredientCost",
                    -0.2,
                    None,
                ),
            ),
            (
                "MelvorBase:Ranching",
                comp(
                    "MelvorBase:RanchingAction",
                    "PercentMaintenanceInterval",
                    0.5,
                    None,
                ),
            ),
            (
                COMBAT,
                comp("MelvorBase:Prayer", "FlatPrayerCost", -1.0, None),
            ),
            (
                COMBAT,
                comp("MelvorBase:SlayerTasks", "PercentRerollCost", -0.2, None),
            ),
            (
                COMBAT,
                comp(
                    "MelvorBase:Character",
                    "FlatCombatStatValue",
                    -2.0,
                    Some("Enemy"),
                ),
            ),
            (
                COMBAT,
                comp(
                    "MelvorBase:Character",
                    "PercentAttackInterval",
                    0.1,
                    Some("Enemy"),
                ),
            ),
        ] {
            let bundle = ModifierBundle {
                component: vec![m.clone()],
                ..Default::default()
            };
            assert!(
                scoped_bundle_weight(&catalog, &bundle, skill) > 0.0,
                "expected positive weight for {skill} / {}::{} = {}",
                m.stat.stats_type,
                m.stat.name,
                m.value
            );
        }
    }

    #[test]
    fn cancelled_token_stops_combat_training_options_and_does_not_poison_memo() {
        let catalog = GameCatalog::default();
        let profile = PlayerProfile::default();
        let cancelled = SimJobToken::new();
        cancelled.cancel();

        let opts = combat_training_options_with_token(
            &catalog,
            &profile,
            "MelvorBase:Attack",
            &BTreeSet::new(),
            Some(&cancelled),
        );
        assert!(opts.is_empty());

        let mut memo = UpgradeMemo::default();
        let upgs = discover_upgrades_memo(
            &catalog,
            &profile,
            &ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: "MelvorBase:Duck".into(),
            }),
            &BTreeSet::new(),
            &mut memo,
            Some(&cancelled),
        );
        assert!(upgs.is_empty());
        assert!(
            memo.training.is_empty(),
            "cancelled discover_upgrades_memo must not cache empty training options"
        );
    }

    #[test]
    fn hunting_setups_and_discover_upgrades_respect_cancellation_without_poisoning_memo() {
        let mut catalog = GameCatalog::default();
        catalog.attack_stances.insert(
            "MelvorBase:Stab".into(),
            mi2_data::AttackStance {
                id: "MelvorBase:Stab".into(),
                display_name: "Stab".into(),
                icon: String::new(),
                combat_style: "Melee".into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![mi2_data::DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 4.0,
                }],
                bonuses: None,
            },
        );
        let animal = HuntingAnimal {
            id: "MelvorBase:Boar".into(),
            display_name: "Boar".into(),
            icon: String::new(),
            location: String::new(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 10.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Attack".into(),
                    level: 10,
                },
            }],
            requirements: vec![],
            display_requirements: vec![],
        };
        catalog
            .hunting_animals
            .insert(animal.id.clone(), animal.clone());

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Attack", 1);

        let cancelled = SimJobToken::new();
        cancelled.cancel();

        // Direct call bypasses discover_upgrades_memo's entry guard and hits hunting_setups.
        let mut training = BTreeMap::new();
        let direct = hunting_setups(
            &catalog,
            &profile,
            &animal,
            &BTreeSet::new(),
            &mut training,
            Some(&cancelled),
        );
        assert!(direct.is_empty());
        assert!(
            training.is_empty(),
            "cancelled hunting_setups must not insert into training memo"
        );

        let mut memo = UpgradeMemo::default();
        let upgs = discover_upgrades_memo(
            &catalog,
            &profile,
            &ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: animal.id.clone(),
            }),
            &BTreeSet::new(),
            &mut memo,
            Some(&cancelled),
        );
        assert!(upgs.is_empty());
        assert!(memo.training.is_empty());
        assert!(memo.combat_stance.is_none());
        assert!(memo.astrology.is_empty());
        assert!(memo.gear.is_empty());
    }

    #[test]
    fn apply_gear_and_is_current_gear_reject_duplicate_toolbelt_item() {
        let mut catalog = GameCatalog::default();
        for slot_id in ["MelvorBase:CombatUtility1", "MelvorBase:CombatUtility2"] {
            catalog.toolbelt_slots.insert(
                slot_id.into(),
                mi2_data::ToolbeltSlot {
                    id: slot_id.into(),
                    display_name: slot_id.into(),
                    skill_id: Some(COMBAT.into()),
                    fits_type: "MelvorBase:Utility".into(),
                    unlock_requirements: vec![],
                },
            );
        }
        catalog.items.insert(
            "MelvorBase:Charm".into(),
            Item {
                id: "MelvorBase:Charm".into(),
                display_name: "Charm".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: mi2_data::ItemCapabilities {
                    toolbelt: Some(mi2_data::ToolbeltCapability {
                        fits_in_slot: "MelvorBase:Utility".into(),
                        requirements: vec![],
                        bonuses: None,
                        can_equip_quantity: false,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            },
        );

        let mut profile = PlayerProfile::default();
        profile
            .owned_pool
            .owned_items
            .insert("MelvorBase:Charm".into());
        let slot1 = UpgradeSlot::Toolbelt("MelvorBase:CombatUtility1".into());
        let slot2 = UpgradeSlot::Toolbelt("MelvorBase:CombatUtility2".into());

        apply_gear(&catalog, &mut profile, COMBAT, "MelvorBase:Charm", &slot1)
            .expect("first toolbelt slot equip should succeed");

        let loadout = profile.loadout_for_skill(COMBAT);
        assert!(
            is_current_gear(&loadout, &slot2, "MelvorBase:Charm"),
            "is_current_gear must treat an item already in CombatUtility1 as equipped for CombatUtility2"
        );
        assert!(
            apply_gear(&catalog, &mut profile, COMBAT, "MelvorBase:Charm", &slot2).is_err(),
            "apply_gear must reject equipping the same toolbelt item into a second slot"
        );
        assert!(
            apply_gear(&catalog, &mut profile, COMBAT, "MelvorBase:Charm", &slot1).is_ok(),
            "re-equipping into the same toolbelt slot must remain allowed"
        );
    }
}
