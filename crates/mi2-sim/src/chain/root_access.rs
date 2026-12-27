//! Explicit targets have no item-source lookup. Use the same gates as rankings,
//! leaving purchase and ingredient costs to the chain's funding logic.
use super::*;

pub(super) fn passive(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &PassiveTarget,
) -> RequirementStatus {
    let (direct, alternatives) = match target {
        PassiveTarget::Farming { recipe_id } => (
            catalog.effective_farming_recipe_requirements(&catalog.farming_recipes[recipe_id]),
            Vec::new(),
        ),
        PassiveTarget::GrainMill { recipe_id } => (
            catalog
                .effective_grain_mill_recipe_requirements(&catalog.grain_mill_recipes[recipe_id]),
            catalog
                .grain_mills
                .values()
                .map(|m| (m.display_name.clone(), m.requirements.clone()))
                .collect(),
        ),
        PassiveTarget::Ranching { animal_id, .. } => (
            catalog.effective_ranching_animal_requirements(&catalog.ranching_animals[animal_id]),
            catalog.ranching_animal_base_enclosure_requirement_groups(animal_id),
        ),
    };
    let lookup = catalog.acquisition_index.lookup();
    let status = evaluate_requirements_with_lookup(&direct, profile, lookup);
    if !status.is_unlocked() || alternatives.is_empty() {
        return status;
    }
    let mut unmet = Vec::new();
    for (_, requirements) in alternatives {
        match evaluate_requirements_with_lookup(&requirements, profile, lookup) {
            RequirementStatus::Unlocked => return RequirementStatus::Unlocked,
            RequirementStatus::Locked(reasons) => unmet.extend(reasons),
        }
    }
    RequirementStatus::Locked(unmet)
}

pub(super) fn combat(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &CombatTarget,
    kind: &mut SourceKind,
) -> Result<RequirementStatus, String> {
    let evaluate = |reqs: &[Requirement]| {
        evaluate_requirements_with_lookup(reqs, profile, catalog.acquisition_index.lookup())
    };
    match target {
        CombatTarget::Dungeon(id) => Ok(evaluate(
            &catalog.effective_dungeon_requirements(&catalog.dungeons[id]),
        )),
        CombatTarget::SlayerMaster(id) => Ok(evaluate(
            &catalog.effective_slayer_master_requirements(&catalog.slayer_masters[id]),
        )),
        CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. } => {
            let SourceKind::CombatDrop { area_ids, .. } = kind else {
                unreachable!()
            };
            let direct = evaluate(&catalog.effective_enemy_requirements(&catalog.enemies[id]));
            let mut unmet = Vec::new();
            let mut eligible = Vec::new();
            for aid in area_ids.iter() {
                let area = catalog
                    .combat_areas
                    .get(aid)
                    .ok_or_else(|| format!("unknown combat area `{aid}`"))?;
                if !area.enemies.contains(id) {
                    return Err(format!("enemy `{id}` is not in area `{aid}`"));
                }
                match evaluate(&catalog.effective_combat_area_requirements(area)) {
                    RequirementStatus::Unlocked => eligible.push(aid.clone()),
                    RequirementStatus::Locked(reasons) => unmet.extend(reasons),
                }
            }
            // A standalone fight defaults to its first combat area. Only use
            // dungeon access for enemies with no regular combat area.
            if area_ids.is_empty() {
                for dungeon in catalog.dungeons.values().filter(|d| {
                    d.waves
                        .iter()
                        .any(|wave| wave.enemies.iter().any(|e| &e.enemy_id == id))
                }) {
                    match evaluate(&catalog.effective_dungeon_requirements(dungeon)) {
                        RequirementStatus::Unlocked => return Ok(direct),
                        RequirementStatus::Locked(reasons) => unmet.extend(reasons),
                    }
                }
            }
            if !eligible.is_empty() {
                // The combat resolver otherwise checks only unlock, not display, conditions.
                *area_ids = eligible;
            } else if !unmet.is_empty() && direct.is_unlocked() {
                return Ok(RequirementStatus::Locked(unmet));
            }
            Ok(direct)
        }
    }
}
