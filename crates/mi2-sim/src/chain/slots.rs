//! Explain a failed allocation only when there is an actual obstacle.
//! A zero count alone can mean a banked input, an earlier failure or a
//! time limit that left no work to do at this node.
use super::{
    ChainRequest, GameCatalog, NodeReport, PassiveTarget, find_override,
    source_kind_to_passive_target,
};
use crate::passive::{
    built_enclosures, detect_farming_plot_global_buff, detect_ranching_land_global_buffs,
};
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::evaluate_requirements;

/// Returns `true` iff `profile` has at least one usable passive slot for `target`,
/// mirroring the exact unlock, occupancy, and global-buff protection checks in `shortfall`.
pub(crate) fn has_usable_passive_slot(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &PassiveTarget,
    displace_global_buffs: Option<bool>,
) -> bool {
    match target {
        PassiveTarget::Farming { recipe_id } => {
            let Some(recipe) = catalog.farming_recipes.get(recipe_id) else {
                return false;
            };
            let allow = displace_global_buffs.unwrap_or(profile.farming.displace_global_buffs);
            catalog.farming_plots.iter().any(|(id, plot)| {
                plot.category == recipe.category
                    && profile.is_farming_plot_unlocked(id)
                    && (allow || detect_farming_plot_global_buff(catalog, profile, id).is_none())
            })
        }
        PassiveTarget::GrainMill { .. } => {
            catalog.grain_mills.is_empty()
                || catalog.grain_mills.values().any(|mill| {
                    evaluate_requirements(&mill.requirements, profile, catalog).is_unlocked()
                })
        }
        PassiveTarget::Ranching { animal_id, .. } => {
            let allow = displace_global_buffs.unwrap_or(profile.ranching.displace_global_buffs);
            built_enclosures(catalog, profile)
                .into_iter()
                .any(|(land, pen, assignment)| {
                    pen.animals.iter().any(|id| id == animal_id)
                        && (allow
                            || (!assignment
                                .animals
                                .iter()
                                .any(|a| a.count > 0 && a.animal_id != *animal_id)
                                && detect_ranching_land_global_buffs(catalog, profile, &land)
                                    .is_empty()))
                })
        }
    }
}

pub(crate) fn shortfall(
    catalog: &GameCatalog,
    req: &ChainRequest,
    node: &NodeReport,
) -> Option<String> {
    if node.passive_slots_allocated != 0
        || node.actions_completed > 0.
        || (!req.preview_locked && !node.requirement_status.is_unlocked())
    {
        return None;
    }
    let target = source_kind_to_passive_target(&node.source_kind, None)?;
    let prefix = format!("{} has no usable passive slot.", node.display_name);
    if find_override(req, &node.node_path_key, &node.item_id).and_then(|o| o.passive_slots)
        == Some(0)
    {
        return Some(format!(
            "{prefix} This step is set to zero slots. Choose Auto or assign at least one."
        ));
    }
    let profile = &req.profile;
    let advice = match target {
        PassiveTarget::Farming { recipe_id } => {
            let cat = &catalog.farming_recipes.get(&recipe_id)?.category;
            let name = &catalog.farming_categories.get(cat)?.display_name;
            let allow = req
                .displace_global_buffs
                .unwrap_or(profile.farming.displace_global_buffs);
            let mut protected = false;
            for (id, plot) in &catalog.farming_plots {
                if plot.category != *cat || !profile.is_farming_plot_unlocked(id) {
                    continue;
                }
                if allow || detect_farming_plot_global_buff(catalog, profile, id).is_none() {
                    return None;
                }
                protected = true;
            }
            if protected {
                format!(
                    "Your {name} plots provide protected bonuses. Free a plot or unlock another."
                )
            } else {
                format!("Unlock a Farming plot in {name}.")
            }
        }
        PassiveTarget::GrainMill { .. } => {
            let status = catalog
                .grain_mills
                .values()
                .map(|mill| evaluate_requirements(&mill.requirements, profile, catalog))
                .min_by_key(|status| status.unmet().len())?;
            format!(
                "Unlock the Grain Mill. {}",
                status.unmet().first()?.description
            )
        }
        PassiveTarget::Ranching { animal_id, .. } => ranch_blocker(catalog, req, &animal_id)?,
    };
    Some(format!("{prefix} {advice}"))
}

fn ranch_blocker(catalog: &GameCatalog, req: &ChainRequest, animal: &str) -> Option<String> {
    let profile = &req.profile;
    let name = &catalog.ranching_animals.get(animal)?.display_name;
    let allow = req
        .displace_global_buffs
        .unwrap_or(profile.ranching.displace_global_buffs);
    let mut occupied = None;
    for (land, pen, assignment) in built_enclosures(catalog, profile) {
        if !pen.animals.iter().any(|id| id == animal) {
            continue;
        }
        if allow {
            return None;
        }
        if let Some(other) = assignment
            .animals
            .iter()
            .find(|a| a.count > 0 && a.animal_id != animal)
        {
            let resident = catalog
                .ranching_animals
                .get(&other.animal_id)
                .map_or(other.animal_id.as_str(), |a| a.display_name.as_str());
            occupied = Some(format!(
                "{} already houses {resident}. Free a compatible enclosure for {name} or build another.",
                pen.display_name
            ));
        } else if !detect_ranching_land_global_buffs(catalog, profile, &land).is_empty() {
            occupied = Some(format!(
                "{} provides a protected bonus. Free an enclosure for {name} or build another.",
                pen.display_name
            ));
        } else {
            return None;
        }
    }
    if occupied.is_some() {
        return occupied;
    }
    let (pen, status) = catalog
        .ranching_animal_base_enclosure_requirement_groups(animal)
        .into_iter()
        .map(|(pen, gates)| (pen, evaluate_requirements(&gates, profile, catalog)))
        .min_by_key(|(_, status)| status.unmet().len())?;
    let mut message = format!("Build {pen} on unlocked Ranching land for {name}.");
    if let Some(gate) = status.unmet().first() {
        message.push(' ');
        message.push_str(&gate.description);
    }
    Some(message)
}
