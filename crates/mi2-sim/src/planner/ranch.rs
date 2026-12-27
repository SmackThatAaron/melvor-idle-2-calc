//! Self-contained Ranching land, enclosure, and barn-upgrade investment model.
//!
//! Mirrors Melvor Idle 2's native `ActiveRanchingLand`, `ActiveRanchingEnclosure`,
//! `BuildEnclosureView`, `RanchingEnclosureView`, and `RanchingPassiveComponent` rules:
//! - Land purchases, enclosure builds, enclosure tier upgrades (`UpgradeTo`), and barn upgrades
//!   (`PurchaseEnclosureUpgrade`) all charge exact raw `CostBundle`s via
//!   `RanchingPassiveComponent.GetBuildCostsTransaction` (no cost-reduction modifiers).
//! - Building any tier directly on a land via `BuildEnclosureView` requires BOTH the base (Tier-I)
//!   enclosure's requirements and the chosen tier's requirements.
//! - Upgrading an existing enclosure via `UpgradeTo` may skip intermediate tiers in `upgrades_to`
//!   for the target tier's cost alone while preserving all animals, installed upgrades, and
//!   `auto_buy_animals`.
//! - Replacing an enclosure wipes animals and installed upgrades in-game, so housed pens and
//!   pens with installed upgrades are never torn down.

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{PlayerProfile, RanchingEnclosureAssignment};
use mi2_data::requirements::{
    Requirement, RequirementStatus, append_condition_group, evaluate_requirements,
    has_impossible_level,
};
use mi2_data::{
    CostBundle, CurrencyQty, GameCatalog, ItemQty, RanchingEnclosure, RanchingEnclosureUpgrade,
    RanchingLand,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    BuyLandAndBuild { land: String, enclosure: String },
    BuildEnclosure { land: String, enclosure: String },
    UpgradeEnclosure { land: String, target: String },
    InstallUpgrade { land: String, upgrade: String },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Investment {
    pub id: String,
    pub label: String,
    pub land: String,
    pub costs: CostBundle,
    pub count: usize,
    action: Action,
}

impl Investment {
    pub(super) fn enclosure<'a>(
        &self,
        catalog: &'a GameCatalog,
        profile: &PlayerProfile,
    ) -> Option<&'a RanchingEnclosure> {
        let id = match &self.action {
            Action::BuyLandAndBuild { enclosure, .. }
            | Action::BuildEnclosure { enclosure, .. } => enclosure,
            Action::UpgradeEnclosure { target, .. } => target,
            Action::InstallUpgrade { land, .. } => {
                let assignment = existing_assignment(profile, land)?;
                return catalog.ranching_enclosures.get(&assignment.enclosure_id);
            }
        };
        catalog.ranching_enclosures.get(id)
    }

    pub(super) fn keeps_animals(&self) -> bool {
        matches!(
            self.action,
            Action::UpgradeEnclosure { .. } | Action::InstallUpgrade { .. }
        )
    }

    /// Rechecks legality against the live catalog and profile and mutates Ranching state
    /// ONLY on success. Cost debit is handled by the caller's ledger prior to calling `apply`.
    pub(super) fn apply(
        &self,
        catalog: &GameCatalog,
        profile: &mut PlayerProfile,
    ) -> Result<(), String> {
        match &self.action {
            Action::BuyLandAndBuild { land, enclosure } => {
                let land_def = catalog
                    .ranching_lands
                    .get(land)
                    .ok_or_else(|| format!("Unknown Ranching land `{land}`"))?;
                let enc_def = catalog
                    .ranching_enclosures
                    .get(enclosure)
                    .ok_or_else(|| format!("Unknown Ranching enclosure `{enclosure}`"))?;
                if land_unlocked(profile, land) {
                    return Err(format!(
                        "Ranching land `{}` is already unlocked",
                        land_def.display_name
                    ));
                }
                if existing_assignment(profile, land).is_some() {
                    return Err(format!(
                        "Ranching land `{}` already has an enclosure record",
                        land_def.display_name
                    ));
                }
                if !land_requirements_met(catalog, profile, land_def) {
                    return Err(format!(
                        "Requirements not met for Ranching land `{}`",
                        land_def.display_name
                    ));
                }
                let base_def = base_enclosure(catalog, enclosure).ok_or_else(|| {
                    format!("No base enclosure found for `{}`", enc_def.display_name)
                })?;
                if !enclosure_requirements_met(catalog, profile, base_def)
                    || !enclosure_requirements_met(catalog, profile, enc_def)
                {
                    return Err(format!(
                        "Requirements not met to build `{}`",
                        enc_def.display_name
                    ));
                }
                let expected_costs = merge_costs(&[&land_def.costs, &enc_def.costs])?;
                if self.costs != expected_costs {
                    return Err(format!(
                        "Stale or mismatched costs for buying `{}` and building `{}`",
                        land_def.display_name, enc_def.display_name
                    ));
                }

                sync_ranching_legacy_into_canonical(profile, true);
                profile.ranching.unlocked_lands.insert(land.clone());
                profile.ranching.enclosures.insert(
                    land.clone(),
                    RanchingEnclosureAssignment {
                        enclosure_id: enclosure.clone(),
                        active_upgrades: BTreeSet::new(),
                        animals: Vec::new(),
                        auto_buy_animals: BTreeSet::new(),
                    },
                );
                sync_ranching_mirrors_out(profile);
                Ok(())
            }
            Action::BuildEnclosure { land, enclosure } => {
                let land_def = catalog
                    .ranching_lands
                    .get(land)
                    .ok_or_else(|| format!("Unknown Ranching land `{land}`"))?;
                let enc_def = catalog
                    .ranching_enclosures
                    .get(enclosure)
                    .ok_or_else(|| format!("Unknown Ranching enclosure `{enclosure}`"))?;
                if !land_unlocked(profile, land) {
                    return Err(format!(
                        "Ranching land `{}` is not unlocked",
                        land_def.display_name
                    ));
                }
                let base_def = base_enclosure(catalog, enclosure).ok_or_else(|| {
                    format!("No base enclosure found for `{}`", enc_def.display_name)
                })?;
                if !enclosure_requirements_met(catalog, profile, base_def)
                    || !enclosure_requirements_met(catalog, profile, enc_def)
                {
                    return Err(format!(
                        "Requirements not met to build `{}`",
                        enc_def.display_name
                    ));
                }
                if let Some(existing) = existing_assignment(profile, land) {
                    if has_housed_animals(&existing) {
                        return Err(format!(
                            "Refusing to tear down housed enclosure on `{}`",
                            land_def.display_name
                        ));
                    }
                    if !existing.active_upgrades.is_empty() {
                        return Err(format!(
                            "Refusing to replace enclosure with installed upgrades on `{}`",
                            land_def.display_name
                        ));
                    }
                    let existing_base =
                        base_enclosure(catalog, &existing.enclosure_id).map(|e| e.id.as_str());
                    if existing_base == Some(base_def.id.as_str()) {
                        return Err(format!(
                            "Enclosure family `{}` is already built on `{}`; use tier upgrade",
                            base_def.display_name, land_def.display_name
                        ));
                    }
                }
                let expected_costs = normalize_costs(&enc_def.costs)?;
                if self.costs != expected_costs {
                    return Err(format!(
                        "Stale or mismatched costs to build `{}`",
                        enc_def.display_name
                    ));
                }

                sync_ranching_legacy_into_canonical(profile, false);
                profile.ranching.enclosures.insert(
                    land.clone(),
                    RanchingEnclosureAssignment {
                        enclosure_id: enclosure.clone(),
                        active_upgrades: BTreeSet::new(),
                        animals: Vec::new(),
                        auto_buy_animals: BTreeSet::new(),
                    },
                );
                sync_ranching_mirrors_out(profile);
                Ok(())
            }
            Action::UpgradeEnclosure { land, target } => {
                let land_def = catalog
                    .ranching_lands
                    .get(land)
                    .ok_or_else(|| format!("Unknown Ranching land `{land}`"))?;
                let target_def = catalog
                    .ranching_enclosures
                    .get(target)
                    .ok_or_else(|| format!("Unknown Ranching enclosure `{target}`"))?;
                if !land_unlocked(profile, land) {
                    return Err(format!(
                        "Ranching land `{}` is not unlocked",
                        land_def.display_name
                    ));
                }
                let existing = existing_assignment(profile, land).ok_or_else(|| {
                    format!(
                        "No built enclosure on `{}` to upgrade",
                        land_def.display_name
                    )
                })?;
                if !catalog
                    .ranching_enclosures
                    .contains_key(&existing.enclosure_id)
                {
                    return Err(format!(
                        "Current enclosure `{}` on `{}` is unknown",
                        existing.enclosure_id, land_def.display_name
                    ));
                }
                if !is_strict_upgrade(catalog, &existing.enclosure_id, target) {
                    return Err(format!(
                        "`{}` is not a higher tier upgrade of `{}`",
                        target_def.display_name, existing.enclosure_id
                    ));
                }
                if !enclosure_requirements_met(catalog, profile, target_def) {
                    return Err(format!(
                        "Requirements not met to upgrade to `{}`",
                        target_def.display_name
                    ));
                }
                let stocked = existing
                    .animals
                    .iter()
                    .map(|slot| u64::from(slot.count))
                    .sum::<u64>();
                if stocked > u64::from(target_def.animal_limit)
                    || existing
                        .animals
                        .iter()
                        .any(|slot| slot.count > 0 && !target_def.animals.contains(&slot.animal_id))
                {
                    return Err("An enclosure upgrade must preserve all current animals".into());
                }
                let expected_costs = normalize_costs(&target_def.costs)?;
                if self.costs != expected_costs {
                    return Err(format!(
                        "Stale or mismatched costs to upgrade to `{}`",
                        target_def.display_name
                    ));
                }

                sync_ranching_legacy_into_canonical(profile, false);
                let entry = profile
                    .ranching
                    .enclosures
                    .get_mut(land)
                    .ok_or_else(|| format!("Missing enclosure entry on `{land}`"))?;
                entry.enclosure_id = target.clone();
                sync_ranching_mirrors_out(profile);
                Ok(())
            }
            Action::InstallUpgrade { land, upgrade } => {
                let land_def = catalog
                    .ranching_lands
                    .get(land)
                    .ok_or_else(|| format!("Unknown Ranching land `{land}`"))?;
                let upg_def = catalog
                    .ranching_enclosure_upgrades
                    .get(upgrade)
                    .ok_or_else(|| format!("Unknown Ranching enclosure upgrade `{upgrade}`"))?;
                if !land_unlocked(profile, land) {
                    return Err(format!(
                        "Ranching land `{}` is not unlocked",
                        land_def.display_name
                    ));
                }
                let existing = existing_assignment(profile, land).ok_or_else(|| {
                    format!(
                        "No built enclosure on `{}` for upgrade `{}`",
                        land_def.display_name, upg_def.display_name
                    )
                })?;
                if !catalog
                    .ranching_enclosures
                    .contains_key(&existing.enclosure_id)
                {
                    return Err(format!(
                        "Current enclosure `{}` on `{}` is unknown",
                        existing.enclosure_id, land_def.display_name
                    ));
                }
                if existing.active_upgrades.contains(upgrade) {
                    return Err(format!(
                        "Upgrade `{}` is already installed on `{}`",
                        upg_def.display_name, land_def.display_name
                    ));
                }
                if !upgrade_requirements_met(catalog, profile, upg_def) {
                    return Err(format!(
                        "Requirements not met for `{}`",
                        upg_def.display_name
                    ));
                }
                let expected_costs = normalize_costs(&upg_def.costs)?;
                if self.costs != expected_costs {
                    return Err(format!(
                        "Stale or mismatched costs for `{}`",
                        upg_def.display_name
                    ));
                }

                sync_ranching_legacy_into_canonical(profile, false);
                let entry = profile
                    .ranching
                    .enclosures
                    .get_mut(land)
                    .ok_or_else(|| format!("Missing enclosure entry on `{land}`"))?;
                entry.active_upgrades.insert(upgrade.clone());
                sync_ranching_mirrors_out(profile);
                Ok(())
            }
        }
    }
}

/// Returns legal at-current-level Ranching investment options for `animals` (empty = any eligible
/// animal species).
pub(super) fn options(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    animals: &BTreeSet<String>,
) -> Vec<Investment> {
    let families = enclosure_families(catalog);
    let mut out = Vec::new();

    // Classify all catalog lands by current ownership and enclosure state.
    let mut empty_unlocked_lands: Vec<&RanchingLand> = Vec::new();
    let mut built_unlocked_lands: Vec<(
        &RanchingLand,
        RanchingEnclosureAssignment,
        &RanchingEnclosure,
    )> = Vec::new();
    let mut locked_accessible_lands: Vec<(&RanchingLand, CostBundle)> = Vec::new();

    for land in catalog.ranching_lands.values() {
        if land_unlocked(profile, &land.id) {
            if let Some(assign) = existing_assignment(profile, &land.id) {
                if let Some(enc) = catalog.ranching_enclosures.get(&assign.enclosure_id) {
                    built_unlocked_lands.push((land, assign, enc));
                }
            } else {
                empty_unlocked_lands.push(land);
            }
        } else if existing_assignment(profile, &land.id).is_none()
            && land_requirements_met(catalog, profile, land)
            && let Ok(costs) = normalize_costs(&land.costs)
        {
            locked_accessible_lands.push((land, costs));
        }
    }

    // 1. Existing built enclosures: next tier upgrades & individual applicable barn upgrades.
    // Deduplicate symmetric pens by (enclosure_id, active_upgrades, relevant_auto_buy, global_buff).
    #[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
    struct BuiltPenKey {
        enclosure_id: String,
        active_upgrades: BTreeSet<String>,
        relevant_auto_buy: BTreeSet<String>,
        has_global_buff: bool,
    }

    let mut canonical_built: Vec<(
        &RanchingLand,
        &RanchingEnclosureAssignment,
        &RanchingEnclosure,
    )> = Vec::new();
    let mut seen_built: BTreeSet<BuiltPenKey> = BTreeSet::new();

    // Sort so higher-capacity pens and non-global-buff / already-housed matching pens come first.
    let mut built_ranked: Vec<(bool, bool, u32, &str, usize)> = built_unlocked_lands
        .iter()
        .enumerate()
        .map(|(idx, (land, assign, enc))| {
            let global_buff = land_has_global_buff(catalog, profile, &land.id);
            let housed_match = assign.animals.iter().any(|slot| {
                slot.count > 0 && (animals.is_empty() || animals.contains(&slot.animal_id))
            });
            (
                global_buff,
                !housed_match,
                u32::MAX - enc.animal_limit,
                land.id.as_str(),
                idx,
            )
        })
        .collect();
    built_ranked.sort();

    for (global_buff, _, _, _, idx) in built_ranked {
        let (land, assign, enc) = &built_unlocked_lands[idx];
        if global_buff && !profile.ranching.displace_global_buffs {
            continue;
        }
        if !enclosure_matches_animals(catalog, profile, enc, Some(assign), animals) {
            continue;
        }
        let relevant_auto_buy: BTreeSet<String> = assign
            .auto_buy_animals
            .iter()
            .filter(|aid| {
                enc.animals.contains(*aid) && (animals.is_empty() || animals.contains(*aid))
            })
            .cloned()
            .collect();
        let key = BuiltPenKey {
            enclosure_id: enc.id.clone(),
            active_upgrades: assign.active_upgrades.clone(),
            relevant_auto_buy,
            has_global_buff: global_buff,
        };
        if seen_built.insert(key) {
            canonical_built.push((land, assign, enc));
        }
    }

    // 1a. Existing enclosures' next tiers (skip-tier UpgradeTo supported by DLL).
    for &(land, assign, cur_enc) in &canonical_built {
        let next_tiers = reachable_upgrade_tiers(catalog, &cur_enc.id)
            .into_iter()
            .filter(|tier| {
                enclosure_requirements_met(catalog, profile, tier)
                    && enclosure_matches_animals(catalog, profile, tier, Some(assign), animals)
            })
            .filter_map(|tier| normalize_costs(&tier.costs).ok().map(|c| (tier, c)))
            .collect::<Vec<_>>();
        for (target, costs) in select_enclosure_variants(&next_tiers, None, profile) {
            out.push(Investment {
                id: format!("ranch:upgrade_enclosure:{}:{}", land.id, target.id),
                label: format!(
                    "Upgrade {} on {} to {}",
                    cur_enc.display_name, land.display_name, target.display_name
                ),
                land: land.id.clone(),
                costs,
                count: 1,
                action: Action::UpgradeEnclosure {
                    land: land.id.clone(),
                    target: target.id.clone(),
                },
            });
        }
    }

    // 1b. Individual applicable barn/enclosure upgrades on existing enclosures.
    let mut unlocked_upgrades: Vec<(&RanchingEnclosureUpgrade, CostBundle)> = catalog
        .ranching_enclosure_upgrades
        .values()
        .filter(|u| upgrade_requirements_met(catalog, profile, u))
        .filter_map(|u| normalize_costs(&u.costs).ok().map(|c| (u, c)))
        .collect();
    unlocked_upgrades.sort_by(|(a, _), (b, _)| {
        upgrade_priority_rank(a)
            .cmp(&upgrade_priority_rank(b))
            .then_with(|| a.id.cmp(&b.id))
    });

    for &(land, assign, _) in &canonical_built {
        for (upg, costs) in &unlocked_upgrades {
            if assign.active_upgrades.contains(&upg.id) {
                continue;
            }
            out.push(Investment {
                id: format!("ranch:enclosure_upgrade:{}:{}", land.id, upg.id),
                label: format!("Install {} on {}", upg.display_name, land.display_name),
                land: land.id.clone(),
                costs: costs.clone(),
                count: 1,
                action: Action::InstallUpgrade {
                    land: land.id.clone(),
                    upgrade: upg.id.clone(),
                },
            });
        }
    }

    // Precompute eligible buildable enclosure families (base + unlocked tiers matching `animals`).
    let buildable_families: Vec<(&RanchingEnclosure, Vec<(&RanchingEnclosure, CostBundle)>)> =
        families
            .iter()
            .filter(|(base, _)| enclosure_requirements_met(catalog, profile, base))
            .filter_map(|(base, chain)| {
                let tiers: Vec<(&RanchingEnclosure, CostBundle)> = chain
                    .iter()
                    .copied()
                    .filter(|enc| {
                        enclosure_requirements_met(catalog, profile, enc)
                            && enclosure_matches_animals(catalog, profile, enc, None, animals)
                    })
                    .filter_map(|enc| normalize_costs(&enc.costs).ok().map(|c| (enc, c)))
                    .collect();
                if tiers.is_empty() {
                    None
                } else {
                    Some((*base, tiers))
                }
            })
            .collect();

    if buildable_families.is_empty() {
        return out;
    }

    // 2. Empty already-unlocked land: build starter / relevant capacity variants (count = 1).
    if let Some(&land) = empty_unlocked_lands.first() {
        for (_, tiers) in &buildable_families {
            for (enc, costs) in select_enclosure_variants(tiers, None, profile) {
                out.push(Investment {
                    id: format!("ranch:build:{}:{}", land.id, enc.id),
                    label: format!("Build {} on {}", enc.display_name, land.display_name),
                    land: land.id.clone(),
                    costs,
                    count: 1,
                    action: Action::BuildEnclosure {
                        land: land.id.clone(),
                        enclosure: enc.id.clone(),
                    },
                });
            }
        }
        return out;
    }

    // 3. No completely empty unlocked land: offer combined locked land purchase + starter/relevant
    //    enclosure build for Pareto-minimal accessible locked lands (count = 2).
    let pareto_lands = pareto_minimal_lands(locked_accessible_lands);
    for (land, land_costs) in pareto_lands {
        for (_, tiers) in &buildable_families {
            for (enc, enc_costs) in select_enclosure_variants(tiers, Some(&land_costs), profile) {
                if let Ok(combined_costs) = merge_costs(&[&land_costs, &enc_costs]) {
                    out.push(Investment {
                        id: format!("ranch:land_build:{}:{}", land.id, enc.id),
                        label: format!("Buy {} and build {}", land.display_name, enc.display_name),
                        land: land.id.clone(),
                        costs: combined_costs,
                        count: 2,
                        action: Action::BuyLandAndBuild {
                            land: land.id.clone(),
                            enclosure: enc.id.clone(),
                        },
                    });
                }
            }
        }
    }

    // 4. Empty, un-upgraded built enclosures may be replaced with a DIFFERENT enclosure family
    //    when no unbuilt unlocked land exists (never tears down housed or upgraded pens).
    let mut replaceable_by_base: BTreeMap<&str, (&RanchingLand, &RanchingEnclosure)> =
        BTreeMap::new();
    for (land, assign, enc) in &built_unlocked_lands {
        if has_housed_animals(assign) || !assign.active_upgrades.is_empty() {
            continue;
        }
        let Some(cur_base) = base_enclosure(catalog, &enc.id) else {
            continue;
        };
        replaceable_by_base
            .entry(cur_base.id.as_str())
            .and_modify(|existing| {
                if (enc.animal_limit, land.id.as_str())
                    < (existing.1.animal_limit, existing.0.id.as_str())
                {
                    *existing = (*land, *enc);
                }
            })
            .or_insert((*land, *enc));
    }

    for (cur_base_id, (land, cur_enc)) in replaceable_by_base {
        for (new_base, tiers) in &buildable_families {
            if new_base.id == cur_base_id {
                continue;
            }
            for (enc, costs) in select_enclosure_variants(tiers, None, profile) {
                out.push(Investment {
                    id: format!("ranch:build:{}:{}", land.id, enc.id),
                    label: format!(
                        "Replace {} on {} with {}",
                        cur_enc.display_name, land.display_name, enc.display_name
                    ),
                    land: land.id.clone(),
                    costs,
                    count: 1,
                    action: Action::BuildEnclosure {
                        land: land.id.clone(),
                        enclosure: enc.id.clone(),
                    },
                });
            }
        }
    }

    out
}

fn requirements_ok(reqs: &[Requirement], profile: &PlayerProfile, catalog: &GameCatalog) -> bool {
    !has_impossible_level(reqs) && evaluate_requirements(reqs, profile, catalog).is_unlocked()
}

fn land_requirements_met(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    land: &RanchingLand,
) -> bool {
    if crate::mastery::locked_skill(catalog, profile, "MelvorBase:Ranching").is_some() {
        return false;
    }
    let mut reqs = Vec::new();
    append_condition_group(&mut reqs, &land.requirements);
    append_condition_group(&mut reqs, &land.display_requirements);
    requirements_ok(&reqs, profile, catalog)
}

fn enclosure_requirements_met(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    enc: &RanchingEnclosure,
) -> bool {
    crate::mastery::locked_skill(catalog, profile, "MelvorBase:Ranching").is_none()
        && requirements_ok(&enclosure_requirements(catalog, enc), profile, catalog)
}

fn enclosure_requirements(catalog: &GameCatalog, enc: &RanchingEnclosure) -> Vec<Requirement> {
    let mut reqs = Vec::new();
    append_condition_group(&mut reqs, &enc.requirements);
    append_condition_group(&mut reqs, &enc.display_requirements);
    if let Some(cat_id) = &enc.category
        && let Some(cat) = catalog.ranching_categories.get(cat_id)
    {
        append_condition_group(&mut reqs, &cat.requirements);
        append_condition_group(&mut reqs, &cat.display_requirements);
    }
    reqs
}

/// Only used after the immediately buildable options fail. Each candidate
/// describes one physical pen. A higher tier on a new plot needs both its
/// own permit and the base permit. Existing plots and tiers are already paid.
pub(super) fn construction_gates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    minimum: impl Fn(&str, &str) -> Option<u32>,
) -> Vec<RequirementStatus> {
    let families = enclosure_families(catalog);
    let mut unique = BTreeMap::new();
    for land in catalog.ranching_lands.values() {
        let unlocked = land_unlocked(profile, &land.id);
        let assigned = existing_assignment(profile, &land.id);
        if !unlocked && assigned.is_some() {
            continue;
        }
        let mut foundation = vec![];
        if !unlocked {
            append_condition_group(&mut foundation, &land.requirements);
            append_condition_group(&mut foundation, &land.display_requirements);
        }
        for (base, tiers) in &families {
            let current = assigned
                .as_ref()
                .and_then(|a| tiers.iter().position(|t| t.id == a.enclosure_id));
            if current.is_none()
                && assigned
                    .as_ref()
                    .is_some_and(|a| has_housed_animals(a) || !a.active_upgrades.is_empty())
            {
                continue;
            }
            let mut build = foundation.clone();
            if current.is_none() {
                append_condition_group(&mut build, &enclosure_requirements(catalog, base));
            }
            for enc in tiers.iter().skip(current.map_or(0, |i| i + 1)) {
                for species in &enc.animals {
                    let Some(need) = minimum(&land.id, species) else {
                        continue;
                    };
                    if enc.animal_limit < need {
                        continue;
                    }
                    let Some(animal) = catalog.ranching_animals.get(species) else {
                        continue;
                    };
                    let mut gates = build.clone();
                    if enc.id != base.id {
                        append_condition_group(&mut gates, &enclosure_requirements(catalog, enc));
                    }
                    append_condition_group(
                        &mut gates,
                        &catalog.effective_ranching_animal_requirements(animal),
                    );
                    if has_impossible_level(&gates) {
                        continue;
                    }
                    let status = evaluate_requirements(&gates, profile, catalog);
                    if status.is_unlocked()
                        || status.unmet().iter().any(|m| {
                            !matches!(m.kind.as_str(), "ShopPurchase" | "Level")
                                || m.target_id.is_none()
                        })
                    {
                        continue;
                    }
                    let mut key = status
                        .unmet()
                        .iter()
                        .map(|m| {
                            (
                                m.kind.clone(),
                                m.target_id.clone(),
                                m.required.unwrap_or(1.).ceil() as u32,
                            )
                        })
                        .collect::<Vec<_>>();
                    key.sort_unstable();
                    key.dedup();
                    let levels = key
                        .iter()
                        .filter(|(kind, _, _)| kind == "Level")
                        .map(|(_, _, n)| u64::from(*n))
                        .sum::<u64>();
                    unique.entry((levels, key.len(), key)).or_insert(status);
                }
            }
        }
    }
    unique.into_values().collect()
}

fn upgrade_requirements_met(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    upg: &RanchingEnclosureUpgrade,
) -> bool {
    let mut reqs = Vec::new();
    append_condition_group(&mut reqs, &upg.requirements);
    append_condition_group(&mut reqs, &upg.display_requirements);
    requirements_ok(&reqs, profile, catalog)
}

fn animal_unlocked(catalog: &GameCatalog, profile: &PlayerProfile, animal_id: &str) -> bool {
    let Some(animal) = catalog.ranching_animals.get(animal_id) else {
        return false;
    };
    let reqs = catalog.effective_ranching_animal_requirements(animal);
    requirements_ok(&reqs, profile, catalog)
}

fn enclosure_matches_animals(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    enc: &RanchingEnclosure,
    existing: Option<&RanchingEnclosureAssignment>,
    animals: &BTreeSet<String>,
) -> bool {
    enc.animals.iter().any(|aid| {
        if !animals.is_empty() && !animals.contains(aid) {
            return false;
        }
        let housed = existing.is_some_and(|assign| {
            assign
                .animals
                .iter()
                .any(|slot| slot.count > 0 && slot.animal_id == *aid)
        });
        housed || animal_unlocked(catalog, profile, aid)
    })
}

fn land_unlocked(profile: &PlayerProfile, land_id: &str) -> bool {
    if profile.is_ranching_land_unlocked(land_id) {
        return true;
    }
    let has_explicit_unlocks =
        !profile.ranching.unlocked_lands.is_empty() || !profile.unlocked_ranching_lands.is_empty();
    !has_explicit_unlocks && existing_assignment(profile, land_id).is_some()
}

fn existing_assignment(
    profile: &PlayerProfile,
    land_id: &str,
) -> Option<RanchingEnclosureAssignment> {
    if let Some(assign) = profile.ranching.enclosures.get(land_id) {
        return (!assign.enclosure_id.is_empty()).then(|| assign.clone());
    }
    if profile.ranching.enclosures.is_empty()
        && let Some(enc_id) = profile.unlocked_ranching_enclosures.get(land_id)
        && !enc_id.is_empty()
    {
        return Some(RanchingEnclosureAssignment {
            enclosure_id: enc_id.clone(),
            ..RanchingEnclosureAssignment::default()
        });
    }
    None
}

fn has_housed_animals(assign: &RanchingEnclosureAssignment) -> bool {
    assign.animals.iter().any(|slot| slot.count > 0)
}

fn land_has_global_buff(catalog: &GameCatalog, profile: &PlayerProfile, land_id: &str) -> bool {
    let Some(enc) = profile.ranching.enclosures.get(land_id) else {
        return false;
    };
    for slot in &enc.animals {
        if slot.count == 0 {
            continue;
        }
        let variant_id = slot.variant_id.as_deref().or_else(|| {
            catalog
                .ranching_animals
                .get(&slot.animal_id)
                .and_then(|a| a.base_variant.as_deref())
        });
        let Some(vid) = variant_id else {
            continue;
        };
        if let Some(variant) = catalog.ranching_animal_variants.get(vid)
            && let Some(gb) = &variant.global_bonuses
            && (!gb.global.is_empty() || !gb.component.is_empty() || !gb.combat_effect.is_empty())
        {
            return true;
        }
    }
    false
}

fn sync_ranching_legacy_into_canonical(profile: &mut PlayerProfile, preserve_implicit_lands: bool) {
    if profile.ranching.unlocked_lands.is_empty() && !profile.unlocked_ranching_lands.is_empty() {
        profile.ranching.unlocked_lands = profile.unlocked_ranching_lands.clone();
    }
    if profile.ranching.enclosures.is_empty() && !profile.unlocked_ranching_enclosures.is_empty() {
        for (land_id, enc_id) in &profile.unlocked_ranching_enclosures {
            if !enc_id.is_empty() {
                profile.ranching.enclosures.insert(
                    land_id.clone(),
                    RanchingEnclosureAssignment {
                        enclosure_id: enc_id.clone(),
                        ..RanchingEnclosureAssignment::default()
                    },
                );
            }
        }
    }
    if preserve_implicit_lands && profile.ranching.unlocked_lands.is_empty() {
        for land_id in profile.ranching.enclosures.keys() {
            profile.ranching.unlocked_lands.insert(land_id.clone());
        }
    }
}

fn sync_ranching_mirrors_out(profile: &mut PlayerProfile) {
    profile.unlocked_ranching_lands = profile.ranching.unlocked_lands.clone();
    profile.unlocked_ranching_enclosures = profile
        .ranching
        .enclosures
        .iter()
        .map(|(land_id, enc)| (land_id.clone(), enc.enclosure_id.clone()))
        .collect();
}

/// Builds `(base_enclosure, full_chain)` pairs for every base (Tier-I) enclosure in the catalog.
fn enclosure_families(catalog: &GameCatalog) -> Vec<(&RanchingEnclosure, Vec<&RanchingEnclosure>)> {
    let upgraded_targets: BTreeSet<&str> = catalog
        .ranching_enclosures
        .values()
        .filter_map(|e| e.upgrades_to.as_deref())
        .collect();
    let mut families = Vec::new();
    for base in catalog.ranching_enclosures.values() {
        if upgraded_targets.contains(base.id.as_str()) {
            continue;
        }
        let mut chain = Vec::new();
        let mut visited = BTreeSet::new();
        let mut cursor = Some(base);
        while let Some(enc) = cursor {
            if !visited.insert(enc.id.as_str()) {
                break;
            }
            chain.push(enc);
            cursor = enc
                .upgrades_to
                .as_deref()
                .and_then(|next_id| catalog.ranching_enclosures.get(next_id));
        }
        families.push((base, chain));
    }
    families
}

/// Canonical base (Tier-I) enclosure family ID for `enclosure_id`.
pub(crate) fn enclosure_family_id(catalog: &GameCatalog, enclosure_id: &str) -> String {
    base_enclosure(catalog, enclosure_id).map_or_else(|| enclosure_id.to_string(), |b| b.id.clone())
}

/// Canonical base (Tier-I) enclosure family ID capable of housing `animal_id`, if any.
pub(crate) fn animal_enclosure_family_id(catalog: &GameCatalog, animal_id: &str) -> Option<String> {
    catalog
        .ranching_enclosures
        .values()
        .filter(|e| e.animals.iter().any(|a| a == animal_id))
        .map(|e| enclosure_family_id(catalog, &e.id))
        .min()
}

fn base_enclosure<'a>(
    catalog: &'a GameCatalog,
    enclosure_id: &str,
) -> Option<&'a RanchingEnclosure> {
    if !catalog.ranching_enclosures.contains_key(enclosure_id) {
        return None;
    }
    let upgraded_targets: BTreeSet<&str> = catalog
        .ranching_enclosures
        .values()
        .filter_map(|e| e.upgrades_to.as_deref())
        .collect();
    for base in catalog.ranching_enclosures.values() {
        if upgraded_targets.contains(base.id.as_str()) {
            continue;
        }
        let mut visited = BTreeSet::new();
        let mut cursor = Some(base);
        while let Some(enc) = cursor {
            if enc.id == enclosure_id {
                return Some(base);
            }
            if !visited.insert(enc.id.as_str()) {
                break;
            }
            cursor = enc
                .upgrades_to
                .as_deref()
                .and_then(|next_id| catalog.ranching_enclosures.get(next_id));
        }
    }
    None
}

fn reachable_upgrade_tiers<'a>(
    catalog: &'a GameCatalog,
    current_id: &str,
) -> Vec<&'a RanchingEnclosure> {
    let Some(cur) = catalog.ranching_enclosures.get(current_id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut visited = BTreeSet::new();
    visited.insert(cur.id.as_str());
    let mut cursor = cur
        .upgrades_to
        .as_deref()
        .and_then(|id| catalog.ranching_enclosures.get(id));
    while let Some(enc) = cursor {
        if !visited.insert(enc.id.as_str()) {
            break;
        }
        out.push(enc);
        cursor = enc
            .upgrades_to
            .as_deref()
            .and_then(|id| catalog.ranching_enclosures.get(id));
    }
    out
}

fn is_strict_upgrade(catalog: &GameCatalog, current_id: &str, target_id: &str) -> bool {
    reachable_upgrade_tiers(catalog, current_id)
        .iter()
        .any(|enc| enc.id == target_id)
}

fn normalize_costs(bundle: &CostBundle) -> Result<CostBundle, String> {
    merge_costs(&[bundle])
}

fn merge_costs(bundles: &[&CostBundle]) -> Result<CostBundle, String> {
    let mut items: BTreeMap<String, i64> = BTreeMap::new();
    let mut currencies: BTreeMap<String, i64> = BTreeMap::new();

    for bundle in bundles {
        for item in &bundle.items {
            if item.item_id.is_empty() {
                return Err("Cost bundle contains an empty item ID".into());
            }
            if item.quantity < 0 {
                return Err(format!(
                    "Negative item cost {} for `{}`",
                    item.quantity, item.item_id
                ));
            }
            if item.quantity == 0 {
                continue;
            }
            let entry = items.entry(item.item_id.clone()).or_insert(0);
            *entry = entry
                .checked_add(item.quantity)
                .ok_or_else(|| format!("Overflow summing item cost for `{}`", item.item_id))?;
        }
        for curr in &bundle.currencies {
            if curr.currency_id.is_empty() {
                return Err("Cost bundle contains an empty currency ID".into());
            }
            if curr.quantity < 0 {
                return Err(format!(
                    "Negative currency cost {} for `{}`",
                    curr.quantity, curr.currency_id
                ));
            }
            if curr.quantity == 0 {
                continue;
            }
            let entry = currencies.entry(curr.currency_id.clone()).or_insert(0);
            *entry = entry.checked_add(curr.quantity).ok_or_else(|| {
                format!("Overflow summing currency cost for `{}`", curr.currency_id)
            })?;
        }
    }

    Ok(CostBundle {
        items: items
            .into_iter()
            .map(|(item_id, quantity)| ItemQty { item_id, quantity })
            .collect(),
        currencies: currencies
            .into_iter()
            .map(|(currency_id, quantity)| CurrencyQty {
                currency_id,
                quantity,
            })
            .collect(),
    })
}

fn cost_dominates(a: &CostBundle, b: &CostBundle) -> bool {
    let b_items: BTreeMap<&str, i64> = b
        .items
        .iter()
        .map(|i| (i.item_id.as_str(), i.quantity))
        .collect();
    let b_currencies: BTreeMap<&str, i64> = b
        .currencies
        .iter()
        .map(|c| (c.currency_id.as_str(), c.quantity))
        .collect();

    a.items
        .iter()
        .all(|i| b_items.get(i.item_id.as_str()).copied().unwrap_or(0) >= i.quantity)
        && a.currencies.iter().all(|c| {
            b_currencies
                .get(c.currency_id.as_str())
                .copied()
                .unwrap_or(0)
                >= c.quantity
        })
}

fn cost_total_qty(bundle: &CostBundle) -> u128 {
    bundle
        .items
        .iter()
        .map(|i| i.quantity.max(0) as u128)
        .chain(bundle.currencies.iter().map(|c| c.quantity.max(0) as u128))
        .sum()
}

fn pareto_minimal_lands<'a>(
    mut lands: Vec<(&'a RanchingLand, CostBundle)>,
) -> Vec<(&'a RanchingLand, CostBundle)> {
    lands.sort_by(|(la, ca), (lb, cb)| {
        (ca.items.len() + ca.currencies.len())
            .cmp(&(cb.items.len() + cb.currencies.len()))
            .then_with(|| cost_total_qty(ca).cmp(&cost_total_qty(cb)))
            .then_with(|| la.id.cmp(&lb.id))
    });
    let mut kept: Vec<(&'a RanchingLand, CostBundle)> = Vec::new();
    for (land, costs) in lands {
        if kept
            .iter()
            .any(|(_, existing)| cost_dominates(existing, &costs))
        {
            continue;
        }
        kept.retain(|(_, existing)| !cost_dominates(&costs, existing));
        kept.push((land, costs));
    }
    kept
}

fn can_afford_now(profile: &PlayerProfile, costs: &CostBundle) -> bool {
    costs.items.iter().all(|item| {
        item.quantity >= 0
            && profile.owned_pool.consumable_quantity(&item.item_id) >= item.quantity as u64
    }) && costs.currencies.iter().all(|curr| {
        curr.quantity >= 0
            && profile
                .owned_pool
                .currency(super::ledger::currency_balance_key(
                    profile,
                    &curr.currency_id,
                ))
                >= curr.quantity
    })
}

/// Picks a compact, high-signal set of tier variants from a family's unlocked tiers:
/// - Starter / lowest-capacity tier (cheapest entry)
/// - Highest currently bank-affordable tier (zero-prep-time capacity boost)
/// - Highest simpler-ingredient tier when the max tier introduces extra material types
/// - Mid-capacity stepping stone on longer chains when not already covered
/// - Highest-capacity unlocked tier (maximum throughput at current level)
fn select_enclosure_variants<'a>(
    tiers: &[(&'a RanchingEnclosure, CostBundle)],
    extra_cost: Option<&CostBundle>,
    profile: &PlayerProfile,
) -> Vec<(&'a RanchingEnclosure, CostBundle)> {
    if tiers.is_empty() {
        return Vec::new();
    }

    let mut ordered: Vec<(&'a RanchingEnclosure, CostBundle)> = tiers.to_vec();
    ordered.sort_by(|(ea, ca), (eb, cb)| {
        ea.animal_limit
            .cmp(&eb.animal_limit)
            .then_with(|| ca.items.len().cmp(&cb.items.len()))
            .then_with(|| cost_total_qty(ca).cmp(&cost_total_qty(cb)))
            .then_with(|| ea.id.cmp(&eb.id))
    });

    if ordered.len() <= 3 {
        return ordered;
    }

    let mut picked_indices: BTreeSet<usize> = BTreeSet::new();
    picked_indices.insert(0);
    picked_indices.insert(ordered.len() - 1);

    // Highest bank-affordable tier (including land purchase cost when combined).
    let best_affordable = ordered
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, (_, costs))| {
            let total = match extra_cost {
                Some(base) => merge_costs(&[base, costs]).ok()?,
                None => costs.clone(),
            };
            can_afford_now(profile, &total).then_some(idx)
        });
    if let Some(idx) = best_affordable {
        picked_indices.insert(idx);
    }

    // Highest tier requiring strictly fewer distinct item types than the max tier
    // (e.g. log-only Tier V before metal-bar Tiers VI..XI).
    let max_item_kinds = ordered.last().map_or(0, |(_, c)| c.items.len());
    if max_item_kinds > 1
        && let Some(idx) = ordered
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, (_, c))| (c.items.len() < max_item_kinds).then_some(idx))
    {
        picked_indices.insert(idx);
    }

    // Mid-capacity stepping stone if we still only picked the two endpoints.
    if picked_indices.len() < 3 {
        let min_cap = ordered[0].0.animal_limit;
        let max_cap = ordered[ordered.len() - 1].0.animal_limit;
        let target_cap = min_cap + (max_cap.saturating_sub(min_cap)) / 2;
        if let Some((idx, _)) = ordered[1..ordered.len() - 1]
            .iter()
            .enumerate()
            .min_by_key(|(offset, (enc, _))| (enc.animal_limit.abs_diff(target_cap), *offset))
        {
            picked_indices.insert(idx + 1);
        }
    }

    picked_indices
        .into_iter()
        .map(|idx| ordered[idx].clone())
        .collect()
}

fn upgrade_priority_rank(upg: &RanchingEnclosureUpgrade) -> (u8, usize) {
    let has_xp = upg
        .bonuses
        .iter()
        .any(|m| m.stat.name.contains("XP") || m.stat.name.contains("Experience"));
    let has_happiness = upg
        .bonuses
        .iter()
        .any(|m| m.stat.name.contains("Happiness"));
    let tier = if has_xp {
        0
    } else if has_happiness {
        1
    } else {
        2
    };
    (tier, upg.costs.items.len() + upg.costs.currencies.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::profile::{RanchingAnimalSlot, SkillLoadout, SkillProgress};
    use mi2_data::requirements::RequirementKind;
    use mi2_data::{
        ComponentModifier, GlobalModifier, ModifierBundle, RanchingAnimal, RanchingAnimalVariant,
        RecipeCategory, StatKey,
    };

    const RANCHING: &str = "MelvorBase:Ranching";
    const GP: &str = "MelvorBase:GoldPieces";

    fn lvl_req(skill: &str, level: u32) -> Requirement {
        Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: skill.into(),
                level,
            },
        }
    }

    fn shop_req(purchase_id: &str, amount: u32) -> Requirement {
        Requirement {
            is_or: false,
            kind: RequirementKind::ShopPurchase {
                purchase_id: purchase_id.into(),
                amount,
            },
        }
    }

    fn enemy_task_req(enemy_id: &str, value: f64) -> Requirement {
        Requirement {
            is_or: false,
            kind: RequirementKind::EnemyStatistic {
                statistic_id: "MelvorBase:EnemyTasksCompleted".into(),
                enemy_id: enemy_id.into(),
                value,
            },
        }
    }

    fn hunting_species_req(species_id: &str, value: f64) -> Requirement {
        Requirement {
            is_or: false,
            kind: RequirementKind::HuntingAnimalSpecies {
                statistic_id: "MelvorBase:HuntingAnimalSpeciesTrapped".into(),
                species_id: species_id.into(),
                value,
            },
        }
    }

    fn item_cost(item_id: &str, quantity: i64) -> ItemQty {
        ItemQty {
            item_id: item_id.into(),
            quantity,
        }
    }

    fn gp_cost(quantity: i64) -> CurrencyQty {
        CurrencyQty {
            currency_id: GP.into(),
            quantity,
        }
    }

    fn make_land(id: &str, name: &str, gp: i64, reqs: Vec<Requirement>) -> RanchingLand {
        RanchingLand {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp_cost(gp)],
            },
            requirements: reqs,
            display_requirements: Vec::new(),
        }
    }

    fn make_enclosure(
        id: &str,
        name: &str,
        animals: &[&str],
        limit: u32,
        items: Vec<ItemQty>,
        upgrades_to: Option<&str>,
        reqs: Vec<Requirement>,
    ) -> RanchingEnclosure {
        RanchingEnclosure {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            category: Some("Cat:Enclosures".into()),
            animals: animals.iter().map(|s| (*s).into()).collect(),
            animal_limit: limit,
            costs: CostBundle {
                items,
                currencies: Vec::new(),
            },
            upgrades_to: upgrades_to.map(str::to_string),
            requirements: reqs,
            display_requirements: Vec::new(),
        }
    }

    fn make_animal(id: &str, name: &str, reqs: Vec<Requirement>) -> RanchingAnimal {
        RanchingAnimal {
            id: id.into(),
            display_name: name.into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp_cost(100)],
            },
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 86_400_000.0,
            product_interval: 3_600_000.0,
            base_variant: Some(format!("{id}:Base")),
            variants: Vec::new(),
            products: Vec::new(),
            eats: Vec::new(),
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: reqs,
            display_requirements: Vec::new(),
        }
    }

    fn make_upgrade(
        id: &str,
        name: &str,
        stat_name: &str,
        items: Vec<ItemQty>,
        reqs: Vec<Requirement>,
    ) -> RanchingEnclosureUpgrade {
        RanchingEnclosureUpgrade {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".into(),
                    name: stat_name.into(),
                },
                value: 0.05,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            costs: CostBundle {
                items,
                currencies: Vec::new(),
            },
            requirements: reqs,
            display_requirements: Vec::new(),
        }
    }

    fn synthetic_catalog() -> GameCatalog {
        let mut cat = GameCatalog::default();
        cat.ranching_categories.insert(
            "Cat:Enclosures".into(),
            RecipeCategory {
                id: "Cat:Enclosures".into(),
                display_name: "Enclosures".into(),
                icon: String::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        cat.ranching_lands.insert(
            "Land1".into(),
            make_land("Land1", "Land 1", 5_000, vec![lvl_req(RANCHING, 1)]),
        );
        cat.ranching_lands.insert(
            "Land2".into(),
            make_land("Land2", "Land 2", 35_000, vec![lvl_req(RANCHING, 5)]),
        );
        cat.ranching_lands.insert(
            "Land3".into(),
            make_land("Land3", "Land 3", 125_000, vec![lvl_req(RANCHING, 10)]),
        );

        cat.ranching_animals.insert(
            "Sheep".into(),
            make_animal("Sheep", "Sheep", vec![lvl_req(RANCHING, 1)]),
        );
        cat.ranching_animals.insert(
            "Cow".into(),
            make_animal("Cow", "Cow", vec![lvl_req(RANCHING, 15)]),
        );
        cat.ranching_animals.insert(
            "Chicken".into(),
            make_animal("Chicken", "Chicken", vec![lvl_req(RANCHING, 5)]),
        );
        cat.ranching_animals.insert(
            "GreenDragon".into(),
            make_animal(
                "GreenDragon",
                "Green Dragon",
                vec![lvl_req(RANCHING, 75), enemy_task_req("GreenDragon", 1.0)],
            ),
        );
        cat.ranching_animals.insert(
            "Elk".into(),
            make_animal(
                "Elk",
                "Elk",
                vec![lvl_req(RANCHING, 55), hunting_species_req("TameElk", 1.0)],
            ),
        );

        // Cow/Sheep 6-tier chain (log-only I..IV, log+bar V..VI)
        cat.ranching_enclosures.insert(
            "Pasture1".into(),
            make_enclosure(
                "Pasture1",
                "Pasture I",
                &["Sheep", "Cow"],
                2,
                vec![item_cost("NormalLog", 200)],
                Some("Pasture2"),
                vec![lvl_req(RANCHING, 1)],
            ),
        );
        cat.ranching_enclosures.insert(
            "Pasture2".into(),
            make_enclosure(
                "Pasture2",
                "Pasture II",
                &["Sheep", "Cow"],
                3,
                vec![item_cost("NormalLog", 300)],
                Some("Pasture3"),
                vec![lvl_req(RANCHING, 2)],
            ),
        );
        cat.ranching_enclosures.insert(
            "Pasture3".into(),
            make_enclosure(
                "Pasture3",
                "Pasture III",
                &["Sheep", "Cow"],
                4,
                vec![item_cost("OakLog", 750)],
                Some("Pasture4"),
                vec![lvl_req(RANCHING, 10)],
            ),
        );
        cat.ranching_enclosures.insert(
            "Pasture4".into(),
            make_enclosure(
                "Pasture4",
                "Pasture IV",
                &["Sheep", "Cow"],
                6,
                vec![item_cost("TeakLog", 750)],
                Some("Pasture5"),
                vec![lvl_req(RANCHING, 35)],
            ),
        );
        cat.ranching_enclosures.insert(
            "Pasture5".into(),
            make_enclosure(
                "Pasture5",
                "Pasture V",
                &["Sheep", "Cow"],
                8,
                vec![item_cost("MapleLog", 750), item_cost("AdamantBar", 100)],
                Some("Pasture6"),
                vec![lvl_req(RANCHING, 45)],
            ),
        );
        cat.ranching_enclosures.insert(
            "Pasture6".into(),
            make_enclosure(
                "Pasture6",
                "Pasture VI",
                &["Sheep", "Cow"],
                12,
                vec![item_cost("YewLog", 1500), item_cost("RuneBar", 200)],
                None,
                vec![lvl_req(RANCHING, 65)],
            ),
        );

        // Chicken Coop requires GrainMill shop purchase
        cat.ranching_enclosures.insert(
            "Coop1".into(),
            make_enclosure(
                "Coop1",
                "Chicken Coop I",
                &["Chicken"],
                2,
                vec![item_cost("NormalLog", 250)],
                Some("Coop2"),
                vec![lvl_req(RANCHING, 5), shop_req("GrainMill", 1)],
            ),
        );
        cat.ranching_enclosures.insert(
            "Coop2".into(),
            make_enclosure(
                "Coop2",
                "Chicken Coop II",
                &["Chicken"],
                4,
                vec![item_cost("OakLog", 500)],
                None,
                vec![lvl_req(RANCHING, 15), shop_req("GrainMill", 1)],
            ),
        );

        // Dragon Lair reproduces MelvorBase: Dragon1 has EnemyStatistic gate, Dragon2 omits it
        cat.ranching_enclosures.insert(
            "Dragon1".into(),
            make_enclosure(
                "Dragon1",
                "Dragon Lair I",
                &["GreenDragon"],
                2,
                vec![item_cost("Stone", 150)],
                Some("Dragon2"),
                vec![lvl_req(RANCHING, 75), enemy_task_req("GreenDragon", 1.0)],
            ),
        );
        cat.ranching_enclosures.insert(
            "Dragon2".into(),
            make_enclosure(
                "Dragon2",
                "Dragon Lair II",
                &["GreenDragon"],
                3,
                vec![item_cost("Stone", 300)],
                None,
                vec![lvl_req(RANCHING, 82)],
            ),
        );

        // Elk enclosure gated by HuntingAnimalSpecies
        cat.ranching_enclosures.insert(
            "Elk1".into(),
            make_enclosure(
                "Elk1",
                "Elk Enclosure I",
                &["Elk"],
                2,
                vec![item_cost("MahoganyLog", 1500)],
                None,
                vec![lvl_req(RANCHING, 55), hunting_species_req("TameElk", 1.0)],
            ),
        );

        // Barn upgrades
        cat.ranching_enclosure_upgrades.insert(
            "AshenSupport".into(),
            make_upgrade(
                "AshenSupport",
                "Ashen Support",
                "EnclosureMaintenanceSkipChance",
                vec![item_cost("AshenLog", 500)],
                Vec::new(),
            ),
        );
        cat.ranching_enclosure_upgrades.insert(
            "NightreedBedding".into(),
            make_upgrade(
                "NightreedBedding",
                "Nightreed Bedding",
                "PercentXPGained",
                vec![item_cost("NightreedBraid", 600), item_cost("Silk", 100)],
                vec![lvl_req(RANCHING, 45)],
            ),
        );

        // Global-buff animal variant
        let mut global_bundle = ModifierBundle::default();
        global_bundle.global.push(GlobalModifier {
            stat_group: "PercentXPGained".into(),
            value: 0.05,
            condition: None,
            scaling: None,
        });
        cat.ranching_animal_variants.insert(
            "Sheep:Golden".into(),
            RanchingAnimalVariant {
                id: "Sheep:Golden".into(),
                display_name: "Golden Sheep".into(),
                icon: String::new(),
                requirements: Vec::new(),
                self_bonuses: Vec::new(),
                global_bonuses: Some(global_bundle),
            },
        );

        cat
    }

    fn profile_at_level(level: u32) -> PlayerProfile {
        let mut p = PlayerProfile::default();
        p.skills
            .insert(RANCHING.into(), SkillProgress { level, xp: 0.0 });
        p
    }

    #[test]
    fn combined_locked_land_and_starter_enclosure_merges_exact_costs_and_applies() {
        let cat = synthetic_catalog();
        let mut profile = profile_at_level(1);
        let opts = options(&cat, &profile, &BTreeSet::new());

        assert_eq!(opts.len(), 1);
        let inv = &opts[0];
        assert_eq!(inv.land, "Land1");
        assert_eq!(inv.count, 2);
        assert_eq!(
            inv.costs,
            CostBundle {
                items: vec![item_cost("NormalLog", 200)],
                currencies: vec![gp_cost(5_000)],
            }
        );

        inv.apply(&cat, &mut profile).expect("legal apply");
        assert!(profile.ranching.unlocked_lands.contains("Land1"));
        assert!(profile.unlocked_ranching_lands.contains("Land1"));
        let pen = profile.ranching.enclosures.get("Land1").expect("built pen");
        assert_eq!(pen.enclosure_id, "Pasture1");
        assert!(pen.animals.is_empty());
        assert!(pen.active_upgrades.is_empty());
        // Never auto-buys animals on a newly built pen.
        assert!(pen.auto_buy_animals.is_empty());
        assert_eq!(
            profile
                .unlocked_ranching_enclosures
                .get("Land1")
                .map(String::as_str),
            Some("Pasture1")
        );

        // Re-applying the same BuyLandAndBuild must fail without mutating state.
        let before = profile.clone();
        assert!(inv.apply(&cat, &mut profile).is_err());
        assert_eq!(profile, before);
    }

    #[test]
    fn requirements_enforce_shop_native_conditions_base_gate_and_animal_eligibility() {
        let cat = synthetic_catalog();

        // Level 10 without GrainMill: Chicken Coop locked; Cow locked (needs lv 15).
        let profile_lv10 = profile_at_level(10);
        assert!(options(&cat, &profile_lv10, &BTreeSet::from(["Chicken".into()])).is_empty());
        assert!(options(&cat, &profile_lv10, &BTreeSet::from(["Cow".into()])).is_empty());

        // Adding GrainMill unlocks Chicken Coop I.
        let mut with_mill = profile_lv10.clone();
        with_mill.set_shop_purchase("GrainMill", 1);
        let chicken_opts = options(&cat, &with_mill, &BTreeSet::from(["Chicken".into()]));
        assert_eq!(chicken_opts.len(), 1);
        assert_eq!(chicken_opts[0].id, "ranch:land_build:Land1:Coop1");

        // Level 85 WITHOUT GreenDragon task: Dragon2 omits the enemy task condition,
        // yet BuildEnclosureView gates on base Dragon1 so neither Dragon1 nor Dragon2 is legal.
        let mut profile_lv85 = profile_at_level(85);
        assert!(options(&cat, &profile_lv85, &BTreeSet::from(["GreenDragon".into()])).is_empty());
        assert!(options(&cat, &profile_lv85, &BTreeSet::from(["Elk".into()])).is_empty());

        // Completing GreenDragon enemy task unlocks Dragon1 & Dragon2.
        profile_lv85
            .enemy_statistics
            .entry("MelvorBase:EnemyTasksCompleted".into())
            .or_default()
            .insert("GreenDragon".into(), 1.0);
        let dragon_opts = options(&cat, &profile_lv85, &BTreeSet::from(["GreenDragon".into()]));
        assert!(
            dragon_opts
                .iter()
                .any(|o| o.id == "ranch:land_build:Land1:Dragon1")
        );
        assert!(
            dragon_opts
                .iter()
                .any(|o| o.id == "ranch:land_build:Land1:Dragon2")
        );

        // Trapping TameElk unlocks Elk1.
        profile_lv85
            .hunting_species_statistics
            .entry("MelvorBase:HuntingAnimalSpeciesTrapped".into())
            .or_default()
            .insert("TameElk".into(), 1.0);
        let elk_opts = options(&cat, &profile_lv85, &BTreeSet::from(["Elk".into()]));
        assert_eq!(elk_opts.len(), 1);
        assert_eq!(elk_opts[0].id, "ranch:land_build:Land1:Elk1");
    }

    #[test]
    fn stocked_land_and_upgraded_pen_protection_and_skip_tier_upgrade_preserve_state() {
        let cat = synthetic_catalog();
        let mut profile = profile_at_level(65);
        profile.ranching.unlocked_lands.insert("Land1".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                active_upgrades: BTreeSet::from(["AshenSupport".into()]),
                animals: vec![RanchingAnimalSlot {
                    animal_id: "Sheep".into(),
                    variant_id: None,
                    count: 2,
                }],
                auto_buy_animals: BTreeSet::from(["Sheep".into()]),
            },
        );
        profile.set_shop_purchase("GrainMill", 1);
        profile.skill_loadouts.insert(
            RANCHING.into(),
            SkillLoadout {
                attack_stance: None,
                ..SkillLoadout::default()
            },
        );

        // Requesting Chicken: Land1 is housed with Sheep -> NEVER replaced; must buy Land2 instead.
        let chicken_opts = options(&cat, &profile, &BTreeSet::from(["Chicken".into()]));
        assert!(!chicken_opts.is_empty());
        assert!(
            chicken_opts
                .iter()
                .all(|o| o.land == "Land2" && o.count == 2)
        );

        // Manually crafted BuildEnclosure targeting housed Land1 MUST be rejected by apply().
        let illegal_replace = Investment {
            id: "ranch:build:Land1:Coop1".into(),
            label: "Replace housed pen".into(),
            land: "Land1".into(),
            costs: CostBundle {
                items: vec![item_cost("NormalLog", 250)],
                currencies: Vec::new(),
            },
            count: 1,
            action: Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "Coop1".into(),
            },
        };
        let before = profile.clone();
        assert!(illegal_replace.apply(&cat, &mut profile).is_err());
        assert_eq!(profile, before);

        // Requesting Sheep: offers skip-tier upgrade to Pasture6 AND NightreedBedding (not AshenSupport).
        let sheep_opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        assert!(
            !sheep_opts
                .iter()
                .any(|o| o.id == "ranch:enclosure_upgrade:Land1:AshenSupport")
        );
        let jump = sheep_opts
            .iter()
            .find(|o| o.id == "ranch:upgrade_enclosure:Land1:Pasture6")
            .expect("skip-tier Pasture6 upgrade");
        assert_eq!(jump.count, 1);
        assert_eq!(
            jump.costs,
            CostBundle {
                items: vec![item_cost("RuneBar", 200), item_cost("YewLog", 1500)],
                currencies: Vec::new(),
            }
        );

        let loadouts_before = profile.skill_loadouts.clone();
        jump.apply(&cat, &mut profile).expect("upgrade succeeds");
        let pen = &profile.ranching.enclosures["Land1"];
        assert_eq!(pen.enclosure_id, "Pasture6");
        assert_eq!(pen.animals.len(), 1);
        assert_eq!(pen.animals[0].count, 2);
        assert!(pen.active_upgrades.contains("AshenSupport"));
        assert!(pen.auto_buy_animals.contains("Sheep"));
        assert_eq!(profile.skill_loadouts, loadouts_before);

        // Install NightreedBedding and verify existing animals/upgrades remain intact.
        let bedding = sheep_opts
            .iter()
            .find(|o| o.id == "ranch:enclosure_upgrade:Land1:NightreedBedding")
            .expect("NightreedBedding option");
        bedding.apply(&cat, &mut profile).expect("install succeeds");
        let pen = &profile.ranching.enclosures["Land1"];
        assert!(pen.active_upgrades.contains("AshenSupport"));
        assert!(pen.active_upgrades.contains("NightreedBedding"));
        assert_eq!(pen.animals[0].count, 2);
    }

    #[test]
    fn empty_upgraded_pen_is_protected_while_empty_unupgraded_pen_can_switch_family() {
        let cat = synthetic_catalog();
        let mut profile = profile_at_level(20);
        profile.set_shop_purchase("GrainMill", 1);
        profile.ranching.unlocked_lands.insert("Land1".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                active_upgrades: BTreeSet::from(["AshenSupport".into()]),
                animals: Vec::new(),
                auto_buy_animals: BTreeSet::new(),
            },
        );

        // Installed upgrade protects Land1 from teardown even when empty.
        let opts = options(&cat, &profile, &BTreeSet::from(["Chicken".into()]));
        assert!(opts.iter().all(|o| o.land == "Land2"));

        // Removing the upgrade allows replacing the empty un-upgraded pen on Land1.
        profile
            .ranching
            .enclosures
            .get_mut("Land1")
            .unwrap()
            .active_upgrades
            .clear();
        let opts = options(&cat, &profile, &BTreeSet::from(["Chicken".into()]));
        let replace = opts
            .iter()
            .find(|o| o.id == "ranch:build:Land1:Coop1")
            .expect("replace empty un-upgraded pen");
        assert_eq!(replace.count, 1);
        replace.apply(&cat, &mut profile).expect("replace succeeds");
        assert_eq!(profile.ranching.enclosures["Land1"].enclosure_id, "Coop1");
    }

    #[test]
    fn global_buff_land_is_respected_by_options_and_preserved_on_apply() {
        let cat = synthetic_catalog();
        let mut profile = profile_at_level(65);
        profile.ranching.unlocked_lands.insert("Land1".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                active_upgrades: BTreeSet::new(),
                animals: vec![RanchingAnimalSlot {
                    animal_id: "Sheep".into(),
                    variant_id: Some("Sheep:Golden".into()),
                    count: 1,
                }],
                auto_buy_animals: BTreeSet::new(),
            },
        );
        profile.ranching.displace_global_buffs = false;

        // With displace_global_buffs = false, options() leaves Land1 untouched and offers Land2.
        let opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        assert!(!opts.is_empty());
        assert!(opts.iter().all(|o| o.land == "Land2"));

        // With displace_global_buffs = true, upgrading Land1 is offered and preserves the Golden Sheep.
        profile.ranching.displace_global_buffs = true;
        let opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        let upg = opts
            .iter()
            .find(|o| o.id == "ranch:upgrade_enclosure:Land1:Pasture2")
            .expect("upgrade on Land1");
        upg.apply(&cat, &mut profile).expect("apply upgrade");
        let pen = &profile.ranching.enclosures["Land1"];
        assert_eq!(pen.enclosure_id, "Pasture2");
        assert_eq!(pen.animals[0].variant_id.as_deref(), Some("Sheep:Golden"));
        assert_eq!(pen.animals[0].count, 1);
    }

    #[test]
    fn selects_starter_bank_affordable_log_only_and_max_variants_and_rejects_tampered_costs() {
        let cat = synthetic_catalog();
        let mut profile = profile_at_level(65);
        profile.ranching.unlocked_lands.insert("Land1".into());
        // Bank can afford Pasture3 (750 OakLog) right now, but not Pasture4..6.
        profile.owned_pool.set_bank_quantity("OakLog", 800);

        let opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        let ids: Vec<&str> = opts.iter().map(|o| o.id.as_str()).collect();
        // Should pick: Pasture1 (starter), Pasture3 (highest bank-affordable),
        // Pasture4 (highest single-material tier), Pasture6 (max capacity).
        assert_eq!(
            ids,
            vec![
                "ranch:build:Land1:Pasture1",
                "ranch:build:Land1:Pasture3",
                "ranch:build:Land1:Pasture4",
                "ranch:build:Land1:Pasture6",
            ]
        );
        // Must not offer buying Land2 while unlocked Land1 is empty.
        assert!(opts.iter().all(|o| o.land == "Land1" && o.count == 1));

        // Tampering with costs (assuming free goods) MUST be rejected without mutating profile.
        let mut tampered = opts[0].clone();
        tampered.costs = CostBundle::default();
        let before = profile.clone();
        assert!(tampered.apply(&cat, &mut profile).is_err());
        assert_eq!(profile, before);
    }

    #[test]
    fn impossible_level_negative_costs_and_display_requirements_are_rejected() {
        let mut cat = synthetic_catalog();
        // Add a land with an impossible level requirement (> 99) and a land with display reqs.
        cat.ranching_lands.insert(
            "LandImpossible".into(),
            make_land(
                "LandImpossible",
                "Impossible",
                1,
                vec![lvl_req(RANCHING, 120)],
            ),
        );
        let mut hidden_land = make_land("LandHidden", "Hidden", 1, vec![lvl_req(RANCHING, 1)]);
        hidden_land
            .display_requirements
            .push(shop_req("SecretPass", 1));
        cat.ranching_lands.insert("LandHidden".into(), hidden_land);

        // Add a negative-cost enclosure upgrade (invalid / malformed).
        cat.ranching_enclosure_upgrades.insert(
            "BrokenUpg".into(),
            make_upgrade(
                "BrokenUpg",
                "Broken",
                "FlatHappiness",
                vec![item_cost("AshenLog", -10)],
                Vec::new(),
            ),
        );

        let mut profile = profile_at_level(99);
        profile.ranching.unlocked_lands.insert("Land1".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                ..RanchingEnclosureAssignment::default()
            },
        );

        let opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        assert!(opts.iter().all(|o| o.land != "LandImpossible"));
        assert!(opts.iter().all(|o| o.land != "LandHidden"));
        assert!(opts.iter().all(|o| !o.id.contains("BrokenUpg")));
    }

    #[test]
    fn legacy_mirrors_are_preserved_without_touching_farming() {
        let cat = synthetic_catalog();
        let mut profile = profile_at_level(10);
        profile.unlocked_farming_plots.insert("FarmPlot1".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                ..RanchingEnclosureAssignment::default()
            },
        );
        // unlocked_lands intentionally empty (legacy fixture): Land1 implicitly owned, Land2 locked.
        let opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        let buy_land2 = opts
            .iter()
            .find(|o| o.id == "ranch:land_build:Land2:Pasture1")
            .expect("buy Land2");
        buy_land2.apply(&cat, &mut profile).expect("apply succeeds");

        // Both Land1 (existing) and Land2 (newly bought) are now in unlocked_lands.
        assert!(profile.ranching.unlocked_lands.contains("Land1"));
        assert!(profile.ranching.unlocked_lands.contains("Land2"));
        assert!(profile.unlocked_ranching_lands.contains("Land1"));
        assert!(profile.unlocked_ranching_lands.contains("Land2"));
        // Farming state untouched.
        assert!(profile.farming.unlocked_plots.is_empty());
        assert!(profile.unlocked_farming_plots.contains("FarmPlot1"));
    }

    #[test]
    fn apply_rechecks_staleness_downgrades_and_late_stocking_without_mutating_profile() {
        let cat = synthetic_catalog();
        let mut profile = profile_at_level(65);
        profile.set_shop_purchase("GrainMill", 1);
        profile.ranching.unlocked_lands.insert("Land1".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                ..RanchingEnclosureAssignment::default()
            },
        );

        let sheep_opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        let upg_p2 = sheep_opts
            .iter()
            .find(|o| o.id == "ranch:upgrade_enclosure:Land1:Pasture2")
            .unwrap()
            .clone();
        let upg_p6 = sheep_opts
            .iter()
            .find(|o| o.id == "ranch:upgrade_enclosure:Land1:Pasture6")
            .unwrap()
            .clone();
        let bedding = sheep_opts
            .iter()
            .find(|o| o.id == "ranch:enclosure_upgrade:Land1:NightreedBedding")
            .unwrap()
            .clone();
        let replace_coop = options(&cat, &profile, &BTreeSet::from(["Chicken".into()]))
            .into_iter()
            .find(|o| o.id == "ranch:build:Land1:Coop1")
            .unwrap();

        // 1. Late-stocked animal blocks replacement of previously empty pen.
        let mut stocked = profile.clone();
        stocked
            .ranching
            .enclosures
            .get_mut("Land1")
            .unwrap()
            .animals
            .push(RanchingAnimalSlot {
                animal_id: "Sheep".into(),
                variant_id: None,
                count: 1,
            });
        let before = stocked.clone();
        assert!(replace_coop.apply(&cat, &mut stocked).is_err());
        assert_eq!(stocked, before);

        // 2. Removing ShopPurchase blocks Coop build.
        let mut no_mill = profile.clone();
        no_mill.set_shop_purchase("GrainMill", 0);
        let before = no_mill.clone();
        assert!(replace_coop.apply(&cat, &mut no_mill).is_err());
        assert_eq!(no_mill, before);

        // 3. Downgrade rejected after already reaching Pasture6.
        let mut upgraded = profile.clone();
        upg_p6.apply(&cat, &mut upgraded).expect("upgrade to P6");
        let before = upgraded.clone();
        assert!(upg_p2.apply(&cat, &mut upgraded).is_err());
        assert_eq!(upgraded, before);

        // 4. Duplicate barn upgrade install rejected; level drop below 45 also rejected.
        let mut with_bedding = profile.clone();
        bedding
            .apply(&cat, &mut with_bedding)
            .expect("first install");
        let before = with_bedding.clone();
        assert!(bedding.apply(&cat, &mut with_bedding).is_err());
        assert_eq!(with_bedding, before);

        let mut low_lvl = profile.clone();
        low_lvl.skills.get_mut(RANCHING).unwrap().level = 44;
        let before = low_lvl.clone();
        assert!(bedding.apply(&cat, &mut low_lvl).is_err());
        assert_eq!(low_lvl, before);
    }

    #[test]
    fn pareto_incomparable_locked_lands_and_or_requirements_are_handled() {
        let mut cat = synthetic_catalog();
        // Add an alternate LandAlt costing items instead of GP, gated by an OR condition.
        cat.ranching_lands.insert(
            "LandAlt".into(),
            RanchingLand {
                id: "LandAlt".into(),
                display_name: "Timber Land".into(),
                icon: String::new(),
                costs: CostBundle {
                    items: vec![item_cost("NormalLog", 100)],
                    currencies: Vec::new(),
                },
                requirements: vec![
                    lvl_req(RANCHING, 50),
                    Requirement {
                        is_or: true,
                        kind: RequirementKind::ShopPurchase {
                            purchase_id: "Deed".into(),
                            amount: 1,
                        },
                    },
                ],
                display_requirements: Vec::new(),
            },
        );

        let mut profile = profile_at_level(1);
        // OR requirement unmet -> only Land1 (5k GP) offered.
        let opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].land, "Land1");

        // Owning Deed satisfies the OR group -> both Land1 (5k GP) and LandAlt (100 NormalLog)
        // are Pareto-incomparable; LandAlt merges NormalLog 100 + 200 = 300!
        profile.set_shop_purchase("Deed", 1);
        let opts = options(&cat, &profile, &BTreeSet::from(["Sheep".into()]));
        assert_eq!(opts.len(), 2);
        let alt = opts
            .iter()
            .find(|o| o.land == "LandAlt")
            .expect("Pareto-incomparable LandAlt");
        assert_eq!(alt.count, 2);
        assert_eq!(
            alt.costs,
            CostBundle {
                items: vec![item_cost("NormalLog", 300)],
                currencies: Vec::new(),
            }
        );
    }

    #[test]
    fn investment_apply_validates_all_guard_paths_without_mutation() {
        let mut cat = synthetic_catalog();
        // Add a pure 2-cycle enclosure pair with no base enclosure.
        let mut cyc_a = cat.ranching_enclosures["Pasture1"].clone();
        cyc_a.id = "CycA".into();
        cyc_a.display_name = "Cycle A".into();
        cyc_a.upgrades_to = Some("CycB".into());
        let mut cyc_b = cyc_a.clone();
        cyc_b.id = "CycB".into();
        cyc_b.display_name = "Cycle B".into();
        cyc_b.upgrades_to = Some("CycA".into());
        cat.ranching_enclosures.insert("CycA".into(), cyc_a);
        cat.ranching_enclosures.insert("CycB".into(), cyc_b);

        let inv = |action: Action, costs: CostBundle| Investment {
            id: "test".into(),
            label: "test".into(),
            land: "Land1".into(),
            costs,
            count: 1,
            action,
        };
        let assert_err = |action: Action, costs: CostBundle, p: &PlayerProfile, needle: &str| {
            let mut copy = p.clone();
            let err = inv(action, costs).apply(&cat, &mut copy).expect_err(needle);
            assert!(
                err.contains(needle),
                "expected error containing {needle:?}, got {err:?}"
            );
            assert_eq!(copy, *p, "profile must not mutate on error ({needle})");
        };

        let empty_cost = CostBundle::default();
        let land1_p1 = merge_costs(&[
            &cat.ranching_lands["Land1"].costs,
            &cat.ranching_enclosures["Pasture1"].costs,
        ])
        .unwrap();
        let p1_cost = normalize_costs(&cat.ranching_enclosures["Pasture1"].costs).unwrap();
        let p2_cost = normalize_costs(&cat.ranching_enclosures["Pasture2"].costs).unwrap();
        let upg_cost =
            normalize_costs(&cat.ranching_enclosure_upgrades["NightreedBedding"].costs).unwrap();

        let base_p = profile_at_level(99);
        // BuyLandAndBuild guards
        assert_err(
            Action::BuyLandAndBuild {
                land: "MissingLand".into(),
                enclosure: "Pasture1".into(),
            },
            empty_cost.clone(),
            &base_p,
            "Unknown Ranching land `MissingLand`",
        );
        assert_err(
            Action::BuyLandAndBuild {
                land: "Land1".into(),
                enclosure: "MissingEnc".into(),
            },
            empty_cost.clone(),
            &base_p,
            "Unknown Ranching enclosure `MissingEnc`",
        );
        let mut unlocked_p = base_p.clone();
        unlocked_p.ranching.unlocked_lands.insert("Land1".into());
        assert_err(
            Action::BuyLandAndBuild {
                land: "Land1".into(),
                enclosure: "Pasture1".into(),
            },
            land1_p1.clone(),
            &unlocked_p,
            "already unlocked",
        );
        let mut locked_with_rec = base_p.clone();
        locked_with_rec
            .ranching
            .unlocked_lands
            .insert("Land2".into());
        locked_with_rec.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                ..RanchingEnclosureAssignment::default()
            },
        );
        assert_err(
            Action::BuyLandAndBuild {
                land: "Land1".into(),
                enclosure: "Pasture1".into(),
            },
            land1_p1.clone(),
            &locked_with_rec,
            "already has an enclosure record",
        );
        let mut land_req_p = base_p.clone();
        land_req_p.skills.get_mut(RANCHING).unwrap().level = 1;
        assert_err(
            Action::BuyLandAndBuild {
                land: "Land2".into(),
                enclosure: "Pasture1".into(),
            },
            empty_cost.clone(),
            &land_req_p,
            "Requirements not met for Ranching land",
        );
        assert_err(
            Action::BuyLandAndBuild {
                land: "Land1".into(),
                enclosure: "CycA".into(),
            },
            empty_cost.clone(),
            &base_p,
            "No base enclosure found for `Cycle A`",
        );
        assert_err(
            Action::BuyLandAndBuild {
                land: "Land1".into(),
                enclosure: "Coop1".into(),
            },
            empty_cost.clone(),
            &base_p,
            "Requirements not met to build `Chicken Coop I`",
        );
        assert_err(
            Action::BuyLandAndBuild {
                land: "Land1".into(),
                enclosure: "Pasture1".into(),
            },
            empty_cost.clone(),
            &base_p,
            "Stale or mismatched costs for buying",
        );

        // BuildEnclosure guards
        assert_err(
            Action::BuildEnclosure {
                land: "MissingLand".into(),
                enclosure: "Pasture1".into(),
            },
            empty_cost.clone(),
            &unlocked_p,
            "Unknown Ranching land `MissingLand`",
        );
        assert_err(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "MissingEnc".into(),
            },
            empty_cost.clone(),
            &unlocked_p,
            "Unknown Ranching enclosure `MissingEnc`",
        );
        assert_err(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "Pasture1".into(),
            },
            p1_cost.clone(),
            &base_p,
            "is not unlocked",
        );
        assert_err(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "CycA".into(),
            },
            empty_cost.clone(),
            &unlocked_p,
            "No base enclosure found for `Cycle A`",
        );
        assert_err(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "Coop1".into(),
            },
            empty_cost.clone(),
            &unlocked_p,
            "Requirements not met to build `Chicken Coop I`",
        );
        let mut with_upg = unlocked_p.clone();
        with_upg.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                active_upgrades: BTreeSet::from(["AshenSupport".into()]),
                ..RanchingEnclosureAssignment::default()
            },
        );
        assert_err(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "Coop1".into(),
            },
            empty_cost.clone(),
            &{
                let mut p = with_upg.clone();
                p.set_shop_purchase("GrainMill", 1);
                p
            },
            "installed upgrades",
        );
        let mut with_empty_p1 = unlocked_p.clone();
        with_empty_p1.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pasture1".into(),
                ..RanchingEnclosureAssignment::default()
            },
        );
        assert_err(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "Pasture2".into(),
            },
            p2_cost.clone(),
            &with_empty_p1,
            "use tier upgrade",
        );
        assert_err(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "Pasture1".into(),
            },
            empty_cost.clone(),
            &unlocked_p,
            "Stale or mismatched costs to build",
        );

        // UpgradeEnclosure guards
        assert_err(
            Action::UpgradeEnclosure {
                land: "MissingLand".into(),
                target: "Pasture2".into(),
            },
            p2_cost.clone(),
            &with_empty_p1,
            "Unknown Ranching land `MissingLand`",
        );
        assert_err(
            Action::UpgradeEnclosure {
                land: "Land1".into(),
                target: "MissingEnc".into(),
            },
            empty_cost.clone(),
            &with_empty_p1,
            "Unknown Ranching enclosure `MissingEnc`",
        );
        assert_err(
            Action::UpgradeEnclosure {
                land: "Land1".into(),
                target: "Pasture2".into(),
            },
            p2_cost.clone(),
            &base_p,
            "is not unlocked",
        );
        assert_err(
            Action::UpgradeEnclosure {
                land: "Land1".into(),
                target: "Pasture2".into(),
            },
            p2_cost.clone(),
            &unlocked_p,
            "No built enclosure on",
        );
        let mut unknown_cur = unlocked_p.clone();
        unknown_cur.ranching.enclosures.insert(
            "Land1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "GhostPen".into(),
                ..RanchingEnclosureAssignment::default()
            },
        );
        assert_err(
            Action::UpgradeEnclosure {
                land: "Land1".into(),
                target: "Pasture2".into(),
            },
            p2_cost.clone(),
            &unknown_cur,
            "is unknown",
        );
        let mut low_req_upg = with_empty_p1.clone();
        low_req_upg.skills.get_mut(RANCHING).unwrap().level = 1;
        assert_err(
            Action::UpgradeEnclosure {
                land: "Land1".into(),
                target: "Pasture6".into(),
            },
            empty_cost.clone(),
            &low_req_upg,
            "Requirements not met to upgrade to",
        );
        let mut wrong_species = with_empty_p1.clone();
        wrong_species
            .ranching
            .enclosures
            .get_mut("Land1")
            .unwrap()
            .animals
            .push(RanchingAnimalSlot {
                animal_id: "Chicken".into(),
                variant_id: None,
                count: 1,
            });
        assert_err(
            Action::UpgradeEnclosure {
                land: "Land1".into(),
                target: "Pasture2".into(),
            },
            p2_cost.clone(),
            &wrong_species,
            "must preserve all current animals",
        );
        assert_err(
            Action::UpgradeEnclosure {
                land: "Land1".into(),
                target: "Pasture2".into(),
            },
            empty_cost.clone(),
            &with_empty_p1,
            "Stale or mismatched costs to upgrade to",
        );

        // InstallUpgrade guards
        assert_err(
            Action::InstallUpgrade {
                land: "MissingLand".into(),
                upgrade: "NightreedBedding".into(),
            },
            upg_cost.clone(),
            &with_empty_p1,
            "Unknown Ranching land `MissingLand`",
        );
        assert_err(
            Action::InstallUpgrade {
                land: "Land1".into(),
                upgrade: "MissingUpg".into(),
            },
            empty_cost.clone(),
            &with_empty_p1,
            "Unknown Ranching enclosure upgrade `MissingUpg`",
        );
        assert_err(
            Action::InstallUpgrade {
                land: "Land1".into(),
                upgrade: "NightreedBedding".into(),
            },
            upg_cost.clone(),
            &base_p,
            "is not unlocked",
        );
        assert_err(
            Action::InstallUpgrade {
                land: "Land1".into(),
                upgrade: "NightreedBedding".into(),
            },
            upg_cost.clone(),
            &unlocked_p,
            "No built enclosure on",
        );
        assert_err(
            Action::InstallUpgrade {
                land: "Land1".into(),
                upgrade: "NightreedBedding".into(),
            },
            upg_cost.clone(),
            &unknown_cur,
            "is unknown",
        );
        assert_err(
            Action::InstallUpgrade {
                land: "Land1".into(),
                upgrade: "NightreedBedding".into(),
            },
            empty_cost.clone(),
            &with_empty_p1,
            "Stale or mismatched costs for",
        );

        // Missing-ID helpers (ranch.rs:922, 956)
        assert!(base_enclosure(&cat, "MissingEnc").is_none());
        assert!(reachable_upgrade_tiers(&cat, "MissingEnc").is_empty());

        // Valid BuildEnclosure succeeds on unlocked empty land.
        let mut built = unlocked_p.clone();
        inv(
            Action::BuildEnclosure {
                land: "Land1".into(),
                enclosure: "Pasture1".into(),
            },
            p1_cost,
        )
        .apply(&cat, &mut built)
        .expect("valid build");
        assert_eq!(built.ranching.enclosures["Land1"].enclosure_id, "Pasture1");
    }
}
