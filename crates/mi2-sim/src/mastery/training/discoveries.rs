//! Rank first discoveries by expected time. The planner replays each
//! absolute event stop with real supplies and may finish early or run out.
use super::*;
use crate::skills::hunting::{TRAPPED, journal_condition};

pub(super) const RARE: &str = "MelvorBase:HuntingUniqueRareSpeciesFound";
pub(super) const COLLECTABLE: &str = "MelvorBase:HuntingUniqueCollectablesFound";
const FOUND: &str = "MelvorBase:BankItemFound";

fn history<'a>(
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    items: bool,
    current: u64,
) -> Result<HashSet<&'a str>, String> {
    let known: HashSet<_> = if items {
        catalog
            .hunting_animal_species
            .values()
            .flat_map(|sp| &sp.extra_products)
            .filter(|p| p.is_collectable && profile.item_statistic(FOUND, &p.item_id) >= 1.)
            .map(|p| p.item_id.as_str())
            .collect()
    } else {
        profile
            .hunting_species_statistics
            .get(TRAPPED)
            .into_iter()
            .flatten()
            .filter(|(_, n)| **n >= 1.)
            .map(|(id, _)| id.as_str())
            .collect()
    };
    let kind = if items { "collectable" } else { "rare species" };
    if known.len() as u64 != current {
        return Err(format!(
            "Manual review required. Hunting reports {current} {kind} discoveries but lifetime history identifies {}.",
            known.len()
        ));
    }
    Ok(known)
}

pub(super) fn quote(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    cond: &Value,
    rates: &[ActivityRate],
    prices: &mut supplies::Estimator<'_>,
    token: &SimJobToken,
) -> Result<Quote, String> {
    let items = goal_type(cond) == COLLECTABLE;
    let invalid = || "Missing Hunting discovery threshold".to_string();
    let (current, count) = journal_condition(
        profile,
        goal_type(cond),
        cond["Data"].as_object().ok_or_else(invalid)?,
    )
    .ok_or_else(invalid)?;
    let mut seen = history(catalog, profile, items, current)?;
    let mut options = Vec::new();
    for rate in rates {
        if token.is_cancelled() {
            return Err("Cancelled".into());
        }
        let ChainTarget::SkillAction(target @ SkillActionTarget::Hunting { .. }) = &rate.target
        else {
            continue;
        };
        let Some(species) = hunts::species_rates(catalog, profile, rate) else {
            continue;
        };
        // One catch rolls one species. Multiple eligible species can give
        // the same item. Repeated rolls within a species are independent.
        let mut events = BTreeMap::<&str, f64>::new();
        for (id, per_hour) in species {
            if !items && seen.contains(id) {
                continue;
            }
            let Some(sp) = catalog.hunting_animal_species.get(id) else {
                continue;
            };

            if items {
                let mut misses = BTreeMap::new();
                for product in &sp.extra_products {
                    if product.is_collectable && !seen.contains(product.item_id.as_str()) {
                        *misses.entry(product.item_id.as_str()).or_insert(1.) *=
                            1. - product.chance.clamp(0., 1.);
                    }
                }
                for (item, miss) in misses {
                    *events.entry(item).or_default() += per_hour * (1. - miss);
                }
            } else {
                events.insert(id, per_hour);
            }
        }
        for (id, per_hour) in events {
            let hours = 1. / per_hour;
            if !(hours > 0. && hours <= 10_000.) {
                continue;
            }
            if let Some(bill) = prices.quote(&rate.inputs, hours) {
                options.push((hours + bill.hours, hours, id, rate, target));
            }
        }
    }
    options.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(b.2))
            .then(a.3.target_id.cmp(&b.3.target_id))
    });
    let mut legs = Vec::new();
    let mut discoveries = BTreeMap::new();
    for (_, hours, id, rate, target) in options {
        if token.is_cancelled() {
            return Err("Cancelled".into());
        }
        if seen.contains(id) {
            continue;
        }
        let (stop, name) = if items {
            (
                StopCondition::TargetItemQty {
                    item_id: id.into(),
                    quantity: 1,
                },
                recipe_or_entity_name(catalog, id),
            )
        } else {
            (
                StopCondition::HuntingSpecies {
                    species_id: id.into(),
                    count: 1,
                },
                catalog.hunting_animal_species[id].display_name.clone(),
            )
        };
        let leg = Leg {
            target: target.clone(),
            stop,
            setup: rate.action_setup.clone(),
            journal_xp: rate.journal_xp_per_hr * hours,
            label: format!(
                "{} until first {name} (random, estimated time)",
                rate.display_name
            ),
            hours,
            laps: (rate.actions_per_hr * hours).ceil() as u64,
            gains: BTreeMap::new(),
            knowledge: 0.,
            minor: vec![],
            major: vec![],
        };
        legs.push((leg, rate));
        // Requote the entire prefix so two discoveries cannot both spend
        // the same banked traps. Try another setup if this one is unfunded.
        let Ok(mut q) = finish(catalog, legs.clone(), prices) else {
            legs.pop();
            continue;
        };
        seen.insert(id);
        discoveries.insert(id.to_owned(), 1);
        if seen.len() as u64 >= count {
            // Project only the required event. Incidental drops and catches
            // are stochastic and must come from the planner's actual replay.
            let work = std::sync::Arc::make_mut(q.bill.training.as_mut().unwrap());
            if items {
                work.drops = discoveries;
            } else {
                work.species = discoveries;
            }
            return Ok(q);
        }
    }
    let kind = if items {
        "collectables"
    } else {
        "rare species"
    };
    Err(format!(
        "Found funded, eligible hunts for {} of {} additional unique {kind} within the simulation limit.",
        legs.len(),
        count.saturating_sub(current)
    ))
}

#[test]
fn incomplete_history_requires_manual_review() {
    let catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    for items in [true, false] {
        assert!(
            history(&catalog, &profile, items, 1)
                .unwrap_err()
                .contains("Manual review")
        );
    }
    crate::skills::hunting::credit_species(&mut profile, &BTreeMap::from([("rare".into(), 2)]));
    assert!(history(&catalog, &profile, false, 0).is_err());
}
