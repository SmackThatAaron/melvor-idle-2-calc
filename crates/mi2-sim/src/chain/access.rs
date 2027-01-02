//! Required equipped `ToolbeltItemEquipped` access consumables derived from
//! actual requirement groups (recipe, access, display, location/area, and skill
//! conditions). Optional potions and non-consumable tools are never promoted.

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::GameCatalog;
use mi2_data::acquisition::{CandidateSource, SourceKind};
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementStatus, append_condition_group,
    evaluate_requirements_with_lookup, partition_condition_group,
};

use super::{
    CalcMode, ChainNodeOverride, ChainRequest, effective_loadout_for_source, find_override,
    is_repeatable_source, probes, remaining_shop_purchases, reward_mode_recipe,
    shop_purchase_yield, source_can_produce_item, source_kind_to_skill_target,
};
use crate::skills::SkillActionTarget;

const THIEVING_SKILL_ID: &str = "MelvorBase:Thieving";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfiguredSlot {
    Potion,
    Extra(String),
    Toolbelt(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequiredAccessConsumable {
    pub item_id: String,
    pub min_quantity: u32,
    pub slot: ConfiguredSlot,
}

pub(crate) fn is_goal_procurement_mode(mode: &CalcMode) -> bool {
    matches!(
        mode,
        CalcMode::TargetQuantity(_) | CalcMode::TargetLevel { .. } | CalcMode::TargetXp { .. }
    )
}

fn is_toolbelt_consumable_item(catalog: &GameCatalog, item_id: &str) -> bool {
    catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.toolbelt.as_ref())
        .is_some_and(|tb| !tb.consumes_on.is_empty())
}

pub(crate) fn thieving_requirement_groups<'a>(
    catalog: &'a GameCatalog,
    recipe_id: &str,
) -> Vec<&'a [Requirement]> {
    let mut groups = Vec::new();
    if let Some(skill) = catalog.skills.get(THIEVING_SKILL_ID)
        && !skill.requirements.is_empty()
    {
        groups.push(skill.requirements.as_slice());
    }
    if let Some(recipe) = catalog.thieving_recipes.get(recipe_id) {
        if !recipe.requirements.is_empty() {
            groups.push(recipe.requirements.as_slice());
        }
        if !recipe.access_requirements.is_empty() {
            groups.push(recipe.access_requirements.as_slice());
        }
        if !recipe.display_requirements.is_empty() {
            groups.push(recipe.display_requirements.as_slice());
        }
        if let Some(loc) = catalog.thieving_locations.get(&recipe.category) {
            if !loc.requirements.is_empty() {
                groups.push(loc.requirements.as_slice());
            }
            if !loc.display_requirements.is_empty() {
                groups.push(loc.display_requirements.as_slice());
            }
        }
    }
    groups
}

pub(crate) fn effective_thieving_requirements_with_skill(
    catalog: &GameCatalog,
    recipe_id: &str,
) -> Vec<Requirement> {
    let mut reqs = Vec::new();
    for group in thieving_requirement_groups(catalog, recipe_id) {
        append_condition_group(&mut reqs, group);
    }
    reqs
}

fn skill_target_requirement_groups(
    catalog: &GameCatalog,
    target: &SkillActionTarget,
) -> Vec<Vec<Requirement>> {
    if let SkillActionTarget::Thieving { recipe_id } = target {
        return thieving_requirement_groups(catalog, recipe_id)
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
    }
    let mut groups = Vec::new();
    let effective = match target {
        SkillActionTarget::Woodcutting { recipe_id } => catalog
            .woodcutting_recipes
            .get(recipe_id)
            .map(|r| catalog.effective_woodcutting_recipe_requirements(r)),
        SkillActionTarget::Mining { recipe_id } => catalog
            .mining_recipes
            .get(recipe_id)
            .map(|r| catalog.effective_mining_recipe_requirements(r)),
        SkillActionTarget::Fishing { recipe_id, .. } => catalog
            .fishing_recipes
            .get(recipe_id)
            .map(|r| catalog.effective_fishing_recipe_requirements(r)),
        SkillActionTarget::Artisan {
            recipe_id,
            alternative_reward_mode_id,
            ..
        } => catalog.artisan_recipes.get(recipe_id).map(|r| {
            let mut reqs = catalog.effective_artisan_recipe_requirements(r);
            if let Some(mode_id) = alternative_reward_mode_id {
                if let Some(mode) = catalog.sacrificial_anvil_reward_modes.get(mode_id) {
                    append_condition_group(&mut reqs, &mode.unlock_requirements);
                } else if let Some(mode) = catalog.astral_offerings_reward_modes.get(mode_id) {
                    append_condition_group(&mut reqs, &mode.unlock_requirements);
                }
            }
            reqs
        }),
        SkillActionTarget::Cooking { recipe_id } => catalog
            .cooking_recipes
            .get(recipe_id)
            .map(|r| catalog.effective_cooking_recipe_requirements(r)),
        SkillActionTarget::Herblore { recipe_id } => catalog
            .herblore_recipes
            .get(recipe_id)
            .map(|r| catalog.effective_herblore_recipe_requirements(r)),
        SkillActionTarget::Firemaking { recipe_id } => catalog
            .firemaking_recipes
            .get(recipe_id)
            .map(|r| catalog.effective_firemaking_recipe_requirements(r)),
        SkillActionTarget::Hunting { animal_id } => catalog
            .hunting_animals
            .get(animal_id)
            .map(|a| catalog.effective_hunting_animal_requirements(a)),
        SkillActionTarget::Agility { course_id, .. } => catalog
            .agility_courses
            .get(course_id)
            .map(|c| catalog.effective_agility_course_requirements(c)),
        SkillActionTarget::Astrology { constellation_id } => catalog
            .astrology_constellations
            .get(constellation_id)
            .map(|c| catalog.effective_astrology_constellation_requirements(c)),
        SkillActionTarget::Thieving { .. } => unreachable!(),
    };
    if let Some(reqs) = effective
        && !reqs.is_empty()
    {
        groups.push(reqs);
    }
    groups
}

/// Checks how `item_id` is configured as a consumable on `loadout`, mirroring
/// `PlayerProfile::toolbelt_equipped_quantity` and `skills::consumables::prepare`
/// precedence (`potion` -> `extra_consumables` -> consumable `toolbelt`).
///
/// Returns `None` when the item is unconfigured, disabled, explicitly quantity-capped
/// (`quantity_override.is_some()`), or a static non-consumable tool.
fn configured_consumable_slot(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    item_id: &str,
    ignore_quantity_override: bool,
) -> Option<(ConfiguredSlot, DepletionMode)> {
    if let Some(cfg) = loadout.potion.as_ref().filter(|p| p.item_id == item_id) {
        if !cfg.enabled
            || (!ignore_quantity_override
                && cfg.quantity_override.is_some()
                && (cfg.depletion_mode != DepletionMode::SelfSustain
                    || cfg.quantity_override == Some(0)))
        {
            return None;
        }
        return Some((ConfiguredSlot::Potion, cfg.depletion_mode));
    }
    if let Some((slot_id, cfg)) = loadout
        .extra_consumables
        .iter()
        .find(|(_, c)| c.item_id == item_id)
    {
        if !cfg.enabled
            || (!ignore_quantity_override
                && cfg.quantity_override.is_some()
                && (cfg.depletion_mode != DepletionMode::SelfSustain
                    || cfg.quantity_override == Some(0)))
        {
            return None;
        }
        return Some((ConfiguredSlot::Extra(slot_id.clone()), cfg.depletion_mode));
    }
    if let Some((slot_id, _)) = loadout
        .toolbelt
        .iter()
        .find(|(_, id)| id.as_str() == item_id)
        && is_toolbelt_consumable_item(catalog, item_id)
    {
        return Some((
            ConfiguredSlot::Toolbelt(slot_id.clone()),
            DepletionMode::Deplete,
        ));
    }
    None
}

fn is_depletable_consumable_on_loadout(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    item_id: &str,
) -> bool {
    if let Some(cfg) = loadout.potion.as_ref().filter(|p| p.item_id == item_id) {
        return cfg.enabled && cfg.depletion_mode != DepletionMode::Infinite;
    }
    if let Some(cfg) = loadout
        .extra_consumables
        .values()
        .find(|c| c.item_id == item_id)
    {
        return cfg.enabled && cfg.depletion_mode != DepletionMode::Infinite;
    }
    loadout.toolbelt.values().any(|id| id == item_id)
        && is_toolbelt_consumable_item(catalog, item_id)
}

fn loadout_has_consumable_slots(loadout: &SkillLoadout) -> bool {
    !loadout.toolbelt.is_empty()
        || loadout.potion.is_some()
        || !loadout.extra_consumables.is_empty()
}

fn loadout_has_self_sustain_slot(loadout: &SkillLoadout) -> bool {
    loadout
        .potion
        .as_ref()
        .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::SelfSustain)
        || loadout
            .extra_consumables
            .values()
            .any(|c| c.enabled && c.depletion_mode == DepletionMode::SelfSustain)
}

fn profile_with_skill_loadout<'a>(
    profile: &'a PlayerProfile,
    skill_id: &str,
    loadout: &SkillLoadout,
) -> std::borrow::Cow<'a, PlayerProfile> {
    let mut eval = std::borrow::Cow::Borrowed(profile);
    let has_entries = loadout_has_consumable_slots(loadout);
    if (has_entries || eval.skill_loadouts.contains_key(skill_id))
        && profile.skill_loadouts.get(skill_id) != Some(loadout)
    {
        eval.to_mut()
            .skill_loadouts
            .insert(skill_id.to_string(), loadout.clone());
    }
    eval
}

fn collect_required_access_consumables<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    skill_id: &str,
    groups: impl IntoIterator<Item = &'a [Requirement]>,
    explicit_modes: Option<&BTreeMap<String, DepletionMode>>,
    ignore_quantity_override: bool,
) -> Vec<RequiredAccessConsumable> {
    if !loadout_has_consumable_slots(loadout) {
        return Vec::new();
    }
    let groups: Vec<&[Requirement]> = groups.into_iter().collect();
    let has_candidate_toolbelt_req = groups.iter().any(|group| {
        group.iter().any(|req| {
            matches!(
                &req.kind,
                RequirementKind::ToolbeltItemEquipped { skill_id: s, item_id, .. }
                    if s == skill_id
                        && configured_consumable_slot(
                            catalog,
                            loadout,
                            item_id,
                            ignore_quantity_override,
                        )
                        .is_some_and(|(_, mode)| mode != DepletionMode::Infinite)
            )
        })
    });
    if !has_candidate_toolbelt_req {
        return Vec::new();
    }

    let lookup = catalog.acquisition_index.lookup();
    let mut eval_profile: Option<std::borrow::Cow<'_, PlayerProfile>> = None;

    let mut by_item: BTreeMap<String, RequiredAccessConsumable> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut record = |item_id: &str, qty: u32, slot: ConfiguredSlot| {
        let min_q = qty.max(1);
        if let Some(existing) = by_item.get_mut(item_id) {
            existing.min_quantity = existing.min_quantity.max(min_q);
        } else {
            order.push(item_id.to_string());
            by_item.insert(
                item_id.to_string(),
                RequiredAccessConsumable {
                    item_id: item_id.to_string(),
                    min_quantity: min_q,
                    slot,
                },
            );
        }
    };

    for group in &groups {
        let (and_entries, or_groups) = partition_condition_group(group);
        for req in and_entries {
            if let RequirementKind::ToolbeltItemEquipped {
                skill_id: s,
                item_id,
                quantity,
            } = &req.kind
                && s == skill_id
                && let Some((slot, mode)) =
                    configured_consumable_slot(catalog, loadout, item_id, ignore_quantity_override)
                && mode != DepletionMode::Infinite
            {
                record(item_id, *quantity, slot);
            }
        }
        for or_group in or_groups {
            let candidates: Vec<(&str, u32, ConfiguredSlot, DepletionMode)> = or_group
                .iter()
                .filter_map(|req| {
                    let RequirementKind::ToolbeltItemEquipped {
                        skill_id: s,
                        item_id,
                        quantity,
                    } = &req.kind
                    else {
                        return None;
                    };
                    if s != skill_id {
                        return None;
                    }
                    let (slot, mode) = configured_consumable_slot(
                        catalog,
                        loadout,
                        item_id,
                        ignore_quantity_override,
                    )?;
                    if mode == DepletionMode::Infinite {
                        return None;
                    }
                    Some((item_id.as_str(), *quantity, slot, mode))
                })
                .collect();
            if candidates.is_empty() {
                continue;
            }
            let permanently_met = or_group.iter().any(|req| {
                if let RequirementKind::ToolbeltItemEquipped {
                    skill_id: s,
                    item_id,
                    quantity,
                } = &req.kind
                    && s == skill_id
                {
                    // The proposed kit replaces this skill's toolbelt. A
                    // depleting alternative cannot keep the gate open forever.
                    return !is_depletable_consumable_on_loadout(catalog, loadout, item_id)
                        && profile.toolbelt_quantity_for_loadout(loadout, item_id) >= *quantity;
                }
                let eval = eval_profile
                    .get_or_insert_with(|| profile_with_skill_loadout(profile, skill_id, loadout));
                evaluate_requirements_with_lookup(std::slice::from_ref(req), eval, lookup)
                    .is_unlocked()
            });
            if permanently_met {
                continue;
            }
            let self_sustain: Vec<_> = candidates
                .iter()
                .filter(|(_, _, _, mode)| *mode == DepletionMode::SelfSustain)
                .collect();
            if !self_sustain.is_empty() {
                for (item_id, qty, slot, _) in self_sustain {
                    record(item_id, *qty, slot.clone());
                }
                continue;
            }
            if let Some(modes) = explicit_modes {
                let non_overridden: Vec<_> = candidates
                    .iter()
                    .filter(|(item_id, _, _, _)| !modes.contains_key(*item_id))
                    .collect();
                if !non_overridden.is_empty() {
                    for (item_id, qty, slot, _) in non_overridden {
                        record(item_id, *qty, slot.clone());
                    }
                    continue;
                }
            }
            for (item_id, qty, slot, _) in candidates {
                record(item_id, qty, slot);
            }
        }
    }

    order
        .into_iter()
        .filter_map(|id| by_item.remove(&id))
        .collect()
}

/// Identifies required equipped `ToolbeltItemEquipped` access consumables for a
/// Thieving recipe on `loadout`.
pub(crate) fn thieving_required_access_consumables(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    recipe_id: &str,
    override_cfg: Option<&ChainNodeOverride>,
) -> Vec<RequiredAccessConsumable> {
    if !loadout_has_consumable_slots(loadout) {
        return Vec::new();
    }
    let groups = thieving_requirement_groups(catalog, recipe_id);
    collect_required_access_consumables(
        catalog,
        profile,
        loadout,
        THIEVING_SKILL_ID,
        groups,
        override_cfg.map(|o| &o.consumable_modes),
        false,
    )
}

fn set_slot_mode(
    loadout: &mut SkillLoadout,
    req: &RequiredAccessConsumable,
    mode: DepletionMode,
    quantity_override: Option<u64>,
) {
    match &req.slot {
        ConfiguredSlot::Potion => {
            if let Some(cfg) = loadout.potion.as_mut()
                && cfg.item_id == req.item_id
            {
                cfg.depletion_mode = mode;
                cfg.quantity_override = quantity_override;
            }
        }
        ConfiguredSlot::Extra(slot_id) => {
            if let Some(cfg) = loadout.extra_consumables.get_mut(slot_id)
                && cfg.item_id == req.item_id
            {
                cfg.depletion_mode = mode;
                cfg.quantity_override = quantity_override;
            }
        }
        ConfiguredSlot::Toolbelt(slot_id) => {
            let mut cfg = ConsumableSlotConfig::new(req.item_id.clone(), mode);
            cfg.quantity_override = quantity_override;
            loadout.extra_consumables.insert(slot_id.clone(), cfg);
        }
    }
}

/// Promotes required configured Thieving access consumables to `DepletionMode::SelfSustain`
/// for goal-based procurement unless explicitly overridden via `override_cfg.consumable_modes`.
pub(crate) fn promote_thieving_loadout_for_goal(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    recipe_id: &str,
    override_cfg: Option<&ChainNodeOverride>,
) -> Vec<RequiredAccessConsumable> {
    let required =
        thieving_required_access_consumables(catalog, profile, loadout, recipe_id, override_cfg);
    let mut promoted = Vec::new();
    for mut req in required {
        if override_cfg.is_some_and(|o| o.consumable_modes.contains_key(&req.item_id)) {
            continue;
        }
        set_slot_mode(loadout, &req, DepletionMode::SelfSustain, None);
        if let ConfiguredSlot::Toolbelt(slot_id) = &req.slot {
            req.slot = ConfiguredSlot::Extra(slot_id.clone());
        }
        promoted.push(req);
    }
    promoted
}

/// Returns active `SelfSustain` required access consumables for any `SkillActionTarget`.
pub(crate) fn skill_self_sustain_access_consumables(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
) -> Vec<RequiredAccessConsumable> {
    if !loadout_has_self_sustain_slot(loadout) {
        return Vec::new();
    }
    let required = skill_required_access_consumables(catalog, profile, loadout, target, false);
    required
        .into_iter()
        .filter(|req| match &req.slot {
            ConfiguredSlot::Potion => loadout
                .potion
                .as_ref()
                .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::SelfSustain),
            ConfiguredSlot::Extra(slot_id) => loadout
                .extra_consumables
                .get(slot_id)
                .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::SelfSustain),
            ConfiguredSlot::Toolbelt(_) => false,
        })
        .collect()
}

/// Identifies required equipped `ToolbeltItemEquipped` access consumables for any
/// `SourceKind` (active skills as well as combat enemies, areas, and dungeons).
pub(crate) fn source_required_access_consumables(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    ignore_quantity_override: bool,
) -> Vec<RequiredAccessConsumable> {
    if !loadout_has_consumable_slots(loadout) {
        return Vec::new();
    }
    if let Some(st) = source_kind_to_skill_target(catalog, kind, None, None) {
        return skill_required_access_consumables(
            catalog,
            profile,
            loadout,
            &st,
            ignore_quantity_override,
        );
    }
    let mut groups: Vec<&[Requirement]> = Vec::new();
    match kind {
        SourceKind::CombatDrop { enemy_id, area_ids } => {
            if let Some(skill) = catalog.skills.get("MelvorBase:Combat")
                && !skill.requirements.is_empty()
            {
                groups.push(skill.requirements.as_slice());
            }
            if let Some(enemy) = catalog.enemies.get(enemy_id) {
                if !enemy.requirements.is_empty() {
                    groups.push(enemy.requirements.as_slice());
                }
                if !enemy.display_requirements.is_empty() {
                    groups.push(enemy.display_requirements.as_slice());
                }
            }
            if !area_ids.is_empty() {
                for aid in area_ids {
                    if let Some(area) = catalog.combat_areas.get(aid) {
                        if !area.unlock_requirements.is_empty() {
                            groups.push(area.unlock_requirements.as_slice());
                        }
                        if !area.display_requirements.is_empty() {
                            groups.push(area.display_requirements.as_slice());
                        }
                    }
                }
            } else if let Some(area) = catalog
                .combat_areas
                .values()
                .find(|a| a.enemies.contains(enemy_id))
            {
                if !area.unlock_requirements.is_empty() {
                    groups.push(area.unlock_requirements.as_slice());
                }
                if !area.display_requirements.is_empty() {
                    groups.push(area.display_requirements.as_slice());
                }
            }
        }
        SourceKind::CombatAreaReward { area_id } => {
            if let Some(skill) = catalog.skills.get("MelvorBase:Combat")
                && !skill.requirements.is_empty()
            {
                groups.push(skill.requirements.as_slice());
            }
            if let Some(area) = catalog.combat_areas.get(area_id) {
                if !area.unlock_requirements.is_empty() {
                    groups.push(area.unlock_requirements.as_slice());
                }
                if !area.display_requirements.is_empty() {
                    groups.push(area.display_requirements.as_slice());
                }
            }
        }
        SourceKind::DungeonReward { dungeon_id } => {
            if let Some(skill) = catalog.skills.get("MelvorBase:Combat")
                && !skill.requirements.is_empty()
            {
                groups.push(skill.requirements.as_slice());
            }
            if let Some(dungeon) = catalog.dungeons.get(dungeon_id) {
                if !dungeon.unlock_requirements.is_empty() {
                    groups.push(dungeon.unlock_requirements.as_slice());
                }
                if !dungeon.display_requirements.is_empty() {
                    groups.push(dungeon.display_requirements.as_slice());
                }
            }
        }
        _ => return Vec::new(),
    }
    collect_required_access_consumables(
        catalog,
        profile,
        loadout,
        "MelvorBase:Combat",
        groups,
        None,
        ignore_quantity_override,
    )
}

/// Ensures `SelfSustain` / `Infinite` required access consumables satisfy `min_quantity > 1`
/// even when current bank/ledger stock is zero.
pub(crate) fn apply_self_sustain_min_qty(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    configured: &SkillLoadout,
    loadout: &mut SkillLoadout,
    kind: &SourceKind,
) {
    if !loadout_has_self_sustain_slot(configured) {
        return;
    }
    let Some(target) = source_kind_to_skill_target(catalog, kind, None, None) else {
        return;
    };
    let skill_id = target.skill_id();
    let groups = skill_target_requirement_groups(catalog, &target);
    let has_multi_qty = groups.iter().any(|group| {
        group.iter().any(|req| {
            matches!(
                &req.kind,
                RequirementKind::ToolbeltItemEquipped {
                    skill_id: s,
                    quantity,
                    ..
                } if s == skill_id && *quantity > 1
            )
        })
    });
    if !has_multi_qty {
        return;
    }
    // prepare_sim_loadout converts funded charges to Infinite. Resolve
    // which slots were funded from the original configuration.
    for req in skill_self_sustain_access_consumables(catalog, profile, configured, &target) {
        if req.min_quantity > 1 {
            set_slot_mode(
                loadout,
                &req,
                DepletionMode::Infinite,
                Some(u64::from(req.min_quantity)),
            );
        }
    }
}

/// Identifies required equipped `ToolbeltItemEquipped` access consumables for any
/// `SkillActionTarget` (used by `mastery.rs` frozen probes and `planner/supplies.rs`
/// funded batch calibration).
pub(crate) fn skill_required_access_consumables(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    ignore_quantity_override: bool,
) -> Vec<RequiredAccessConsumable> {
    if !loadout_has_consumable_slots(loadout) {
        return Vec::new();
    }
    let groups = skill_target_requirement_groups(catalog, target);
    collect_required_access_consumables(
        catalog,
        profile,
        loadout,
        target.skill_id(),
        groups.iter().map(Vec::as_slice),
        None,
        ignore_quantity_override,
    )
}

/// Promotes required configured toolbelt access consumables to `DepletionMode::Infinite`
/// for non-finite probes (like food in `mastery.rs` and `planner/supplies.rs`).
pub(crate) fn promote_skill_for_probe(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    target: &SkillActionTarget,
    ignore_quantity_override: bool,
) -> Vec<RequiredAccessConsumable> {
    let required = skill_required_access_consumables(
        catalog,
        profile,
        loadout,
        target,
        ignore_quantity_override,
    );
    for req in &required {
        let qty_override = (req.min_quantity > 1).then_some(u64::from(req.min_quantity));
        set_slot_mode(loadout, req, DepletionMode::Infinite, qty_override);
    }
    required
}

/// Normalizes bare toolbelt required access consumables with `min_quantity > 1` into
/// `extra_consumables` with `DepletionMode::Deplete` for finite validation trials so
/// `toolbelt_equipped_quantity` reads actual bank stock rather than slot count `1`.
pub(crate) fn normalize_skill_for_finite_probe(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    target: &SkillActionTarget,
) -> Vec<RequiredAccessConsumable> {
    let required = skill_required_access_consumables(catalog, profile, loadout, target, true);
    for req in &required {
        if req.min_quantity > 1
            && let ConfiguredSlot::Toolbelt(slot_id) = &req.slot
        {
            loadout.extra_consumables.insert(
                slot_id.clone(),
                ConsumableSlotConfig::new(req.item_id.clone(), DepletionMode::Deplete),
            );
        }
    }
    required
}

fn has_unlocked_source_for_item_rec(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    req_opt: Option<&ChainRequest>,
    item_id: &str,
    visited_items: &mut BTreeSet<String>,
    visited_sources: &mut BTreeSet<String>,
    probes: Option<&probes::Scope<'_>>,
) -> bool {
    if !visited_items.insert(item_id.to_string()) {
        return false;
    }
    let found = catalog
        .acquisition_index
        .sources_for_item(item_id, profile, true)
        .into_iter()
        .any(|src| {
            if visited_sources.contains(&src.source_id)
                || probes.is_some_and(|scope| scope.avoids(&src.source_id))
                || !is_repeatable_source(catalog, &src)
            {
                return false;
            }
            if let SourceKind::ShopPurchase { purchase_id } = &src.kind
                && let Some(sp) = catalog.shop_purchases.get(purchase_id)
                && (remaining_shop_purchases(sp, profile, 0) == 0
                    || shop_purchase_yield(sp, item_id) == 0)
            {
                return false;
            }
            if let SourceKind::RewardMode { .. } = &src.kind
                && let Some(req) = req_opt
                && reward_mode_recipe(catalog, req, &src.kind, item_id).is_none()
            {
                return false;
            }
            if src.status.is_unlocked() {
                let loadout = src
                    .skill_id
                    .as_deref()
                    .map(|sid| profile.loadout_for_skill(sid))
                    .unwrap_or_default();
                return matches!(src.kind, SourceKind::AgilityReward { .. })
                    || source_can_produce_item(catalog, profile, &loadout, &src.kind, item_id);
            }
            if let SourceKind::Gathering {
                skill_id,
                recipe_id,
            } = &src.kind
                && skill_id == THIEVING_SKILL_ID
            {
                let ov = req_opt.and_then(|r| find_override(r, item_id, item_id));
                return thieving_status_rec(
                    catalog,
                    profile,
                    req_opt,
                    recipe_id,
                    &src.source_id,
                    ov,
                    visited_items,
                    visited_sources,
                    probes,
                )
                .is_unlocked();
            }
            false
        });
    visited_items.remove(item_id);
    found
}

#[allow(clippy::too_many_arguments)]
fn thieving_status_rec(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    req_opt: Option<&ChainRequest>,
    recipe_id: &str,
    source_id: &str,
    override_cfg: Option<&ChainNodeOverride>,
    visited_items: &mut BTreeSet<String>,
    visited_sources: &mut BTreeSet<String>,
    probes: Option<&probes::Scope<'_>>,
) -> RequirementStatus {
    let kind = SourceKind::Gathering {
        skill_id: THIEVING_SKILL_ID.to_string(),
        recipe_id: recipe_id.to_string(),
    };
    let mut base_loadout = effective_loadout_for_source(
        catalog,
        profile,
        &kind,
        Some(THIEVING_SKILL_ID),
        override_cfg,
        None,
        false,
        req_opt.is_some_and(|r| r.no_bank_consumables),
        req_opt.is_some_and(|r| r.preview_locked),
    );
    let all_reqs = effective_thieving_requirements_with_skill(catalog, recipe_id);
    let lookup = catalog.acquisition_index.lookup();

    let has_toolbelt_req = all_reqs.iter().any(|r| {
        matches!(
            &r.kind,
            RequirementKind::ToolbeltItemEquipped { skill_id, .. } if skill_id == THIEVING_SKILL_ID
        )
    });
    if !has_toolbelt_req {
        return if override_cfg.and_then(|o| o.loadout.as_ref()).is_some() {
            let eval_profile =
                profile_with_skill_loadout(profile, THIEVING_SKILL_ID, &base_loadout);
            evaluate_requirements_with_lookup(&all_reqs, &eval_profile, lookup)
        } else {
            evaluate_requirements_with_lookup(&all_reqs, profile, lookup)
        };
    }

    let promoted = promote_thieving_loadout_for_goal(
        catalog,
        profile,
        &mut base_loadout,
        recipe_id,
        override_cfg,
    );
    if promoted.is_empty() {
        let eval_profile = profile_with_skill_loadout(profile, THIEVING_SKILL_ID, &base_loadout);
        return evaluate_requirements_with_lookup(&all_reqs, &eval_profile, lookup);
    }

    visited_sources.insert(source_id.to_string());
    let mut eval_loadout = base_loadout;
    for req in &promoted {
        let have = profile.owned_pool.consumable_quantity(&req.item_id);
        let sourceable = have >= u64::from(req.min_quantity)
            || has_unlocked_source_for_item_rec(
                catalog,
                profile,
                req_opt,
                &req.item_id,
                visited_items,
                visited_sources,
                probes,
            );
        if sourceable {
            let qty_override = (req.min_quantity > 1).then_some(u64::from(req.min_quantity));
            set_slot_mode(
                &mut eval_loadout,
                req,
                DepletionMode::SelfSustain,
                qty_override,
            );
        } else {
            // Unfunded zero-stock access consumable with no unlocked repeatable source stays locked.
            set_slot_mode(&mut eval_loadout, req, DepletionMode::Deplete, None);
        }
    }
    visited_sources.remove(source_id);

    let eval_profile = profile_with_skill_loadout(profile, THIEVING_SKILL_ID, &eval_loadout);
    evaluate_requirements_with_lookup(&all_reqs, &eval_profile, lookup)
}

/// Evaluates requirement status for a Thieving source in a `ChainRequest`, allowing
/// configured zero-stock `ToolbeltItemEquipped` access consumables in goal-based
/// procurement modes when unlocked repeatable sources exist (unless explicitly overridden).
pub(super) fn thieving_status_for_chain(
    catalog: &GameCatalog,
    req: &ChainRequest,
    recipe_id: &str,
    source_id: &str,
    override_cfg: Option<&ChainNodeOverride>,
    probes: Option<&probes::Scope<'_>>,
) -> RequirementStatus {
    if !is_goal_procurement_mode(&req.mode) && !req.no_bank_consumables {
        let all_reqs = effective_thieving_requirements_with_skill(catalog, recipe_id);
        let kind = SourceKind::Gathering {
            skill_id: THIEVING_SKILL_ID.to_string(),
            recipe_id: recipe_id.to_string(),
        };
        let loadout = effective_loadout_for_source(
            catalog,
            &req.profile,
            &kind,
            Some(THIEVING_SKILL_ID),
            override_cfg,
            None,
            false,
            req.no_bank_consumables,
            req.preview_locked,
        );
        let eval_profile = profile_with_skill_loadout(&req.profile, THIEVING_SKILL_ID, &loadout);
        return evaluate_requirements_with_lookup(
            &all_reqs,
            &eval_profile,
            catalog.acquisition_index.lookup(),
        );
    }
    let mut visited_items = BTreeSet::new();
    let mut visited_sources = BTreeSet::new();
    thieving_status_rec(
        catalog,
        &req.profile,
        Some(req),
        recipe_id,
        source_id,
        override_cfg,
        &mut visited_items,
        &mut visited_sources,
        probes,
    )
}

/// Eligibility check for Thieving candidates in funded level and mastery plans (including zero-stock
/// configured access consumables when unlocked repeatable sources exist).
pub(crate) fn thieving_training_status(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    recipe_id: &str,
) -> RequirementStatus {
    let source_id = format!("gather:{THIEVING_SKILL_ID}:{recipe_id}");
    let mut visited_items = BTreeSet::new();
    let mut visited_sources = BTreeSet::new();
    thieving_status_rec(
        catalog,
        profile,
        None,
        recipe_id,
        &source_id,
        None,
        &mut visited_items,
        &mut visited_sources,
        None,
    )
}

pub(super) fn has_thieving_kit(profile: &PlayerProfile, ov: Option<&ChainNodeOverride>) -> bool {
    ov.and_then(|o| o.loadout.as_ref())
        .or_else(|| profile.skill_loadouts.get(THIEVING_SKILL_ID))
        .is_some_and(|kit| {
            !kit.toolbelt.is_empty() || kit.potion.is_some() || !kit.extra_consumables.is_empty()
        })
}

fn filter_chain_sources(
    catalog: &GameCatalog,
    req: &ChainRequest,
    all: Vec<CandidateSource>,
    ov: Option<&ChainNodeOverride>,
    probes: Option<&probes::Scope<'_>>,
) -> Vec<CandidateSource> {
    let mut results = Vec::with_capacity(all.len());
    for mut src in all {
        if let SourceKind::Gathering {
            skill_id,
            recipe_id,
        } = &src.kind
            && skill_id == THIEVING_SKILL_ID
            // The index already checked every gate on the current kit.
            // Only an override or an unsatisfied toolbelt condition can
            // change this result when we buy replacement charges.
            && (ov.is_some_and(|o| o.loadout.is_some() || !o.consumable_modes.is_empty())
                || src.status.unmet().iter().any(|r| matches!(r.kind.as_str(), "ToolbeltItemEquipped" | "OrGroup")))
        {
            let status =
                thieving_status_for_chain(catalog, req, recipe_id, &src.source_id, ov, probes);
            if status.is_unlocked() {
                src.status = status;
                results.push(src);
            }
        } else if src.status.is_unlocked() {
            results.push(src);
        }
    }
    results
}

pub(super) fn item_sources_for_chain(
    catalog: &GameCatalog,
    req: &ChainRequest,
    item_id: &str,
    path_key: Option<&str>,
    probes: Option<&probes::Scope<'_>>,
) -> Vec<CandidateSource> {
    if req.preview_locked || (!is_goal_procurement_mode(&req.mode) && !req.no_bank_consumables) {
        return catalog.acquisition_index.sources_for_item(
            item_id,
            &req.profile,
            req.preview_locked,
        );
    }
    let lookup_path = path_key.unwrap_or(item_id);
    let ov = find_override(req, lookup_path, item_id);
    if !has_thieving_kit(&req.profile, ov) {
        return catalog
            .acquisition_index
            .sources_for_item(item_id, &req.profile, false);
    }
    let all = catalog
        .acquisition_index
        .sources_for_item(item_id, &req.profile, true);
    filter_chain_sources(catalog, req, all, ov, probes)
}

/// Reject an item only if every unlocked supplier lacks a mandatory
/// starting input. This is an optimistic check for any positive quantity,
/// never a prediction from a failed finite trial. Allow every source of
/// each ingredient, including indexed secondary products, unpriced shops
/// and any amount of bank stock. Unknowns go through normal resolution.
pub(crate) fn no_supplier_for_order(catalog: &GameCatalog, req: &ChainRequest, id: &str) -> bool {
    if req.preview_locked
        || !req.node_overrides.is_empty()
        || req.no_bank_consumables
        || has_thieving_kit(&req.profile, None)
    {
        return false;
    }
    fn blocked(
        c: &GameCatalog,
        req: &ChainRequest,
        id: &str,
        remaining: &mut u32,
        ingredient: bool,
    ) -> bool {
        if *remaining == 0 || (ingredient && super::available_stock(&req.profile, id, false) > 0) {
            return false;
        }
        *remaining -= 1;
        item_sources_for_chain(c, req, id, None, None)
            .iter()
            .all(|src| match &src.kind {
                SourceKind::UseBankStock => true,
                SourceKind::Openable { container_item_id } => {
                    blocked(c, req, container_item_id, remaining, true)
                }
                SourceKind::Recipe {
                    skill_id,
                    recipe_id,
                } => {
                    // Ingredient costs, even preserved costs, have a minimum
                    // startup quantity of one. Other recipe families have
                    // different input semantics and are deliberately left open.
                    c.artisan_recipes.get(recipe_id).is_some_and(|r| {
                        r.skill_id == *skill_id
                            && r.ingredients.items.iter().any(|line| {
                                line.quantity > 0 && blocked(c, req, &line.item_id, remaining, true)
                            })
                    })
                }
                SourceKind::Gathering {
                    skill_id,
                    recipe_id,
                } if skill_id == "MelvorBase:Hunting" => {
                    let Some(animal) = c.hunting_animals.get(recipe_id) else {
                        return false;
                    };
                    // A manually equipped trap can have its own supply
                    // mode. It can help only on a compatible animal.
                    let equipped = req
                        .profile
                        .skill_loadouts
                        .get(skill_id)
                        .and_then(|l| l.trap.as_ref());
                    // Use exactly the same accessible trapless and compatible
                    // trap choices as the solver. Bait is never mandatory.
                    let kits = crate::mastery::supplies::hunting_setups(c, &req.profile, animal);
                    !kits.is_empty()
                        && kits.iter().filter(|(_, k)| k.bait.is_none()).all(|(_, k)| {
                            k.trap.as_ref().is_some_and(|t| {
                                !equipped.is_some_and(|slot| slot.item_id == t.item_id)
                                    && blocked(c, req, &t.item_id, remaining, true)
                            })
                        })
                }
                _ => false,
            })
    }
    // Bound the optional check on cyclic or highly branching graphs.
    // Exhaustion falls back to the complete search.
    // This order is for additional production after the caller has taken
    // root stock. Stock is still a possible way to fund any ingredient.
    blocked(catalog, req, id, &mut 32, false)
}

pub(super) fn currency_sources_for_chain(
    catalog: &GameCatalog,
    req: &ChainRequest,
    currency_id: &str,
    path_key: Option<&str>,
    probes: Option<&probes::Scope<'_>>,
) -> Vec<CandidateSource> {
    if req.preview_locked || (!is_goal_procurement_mode(&req.mode) && !req.no_bank_consumables) {
        return catalog.acquisition_index.sources_for_currency(
            currency_id,
            &req.profile,
            req.preview_locked,
        );
    }
    let lookup_path = path_key.unwrap_or(currency_id);
    let ov = find_override(req, lookup_path, currency_id);
    if !has_thieving_kit(&req.profile, ov) {
        return catalog
            .acquisition_index
            .sources_for_currency(currency_id, &req.profile, false);
    }
    let all = catalog
        .acquisition_index
        .sources_for_currency(currency_id, &req.profile, true);
    filter_chain_sources(catalog, req, all, ov, probes)
}
