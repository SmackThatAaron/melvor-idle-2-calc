use super::*;
use mi2_data::profile::RanchingLandSnapshot;

const TICKS_PER_HOUR: f64 = 60. * 3600.;

pub(super) fn matching_land<'a>(
    profile: &'a PlayerProfile,
    land: &str,
    enclosure: &str,
) -> Option<&'a RanchingLandSnapshot> {
    let state = &profile.ranching;
    let snapshot = state.snapshot.as_ref()?.lands.get(land)?;
    let assignment = state.enclosures.get(land)?;
    if snapshot.enclosure_id != enclosure || assignment.enclosure_id != enclosure {
        return None;
    }
    // Grouping, splitting and reordering rows do not change the animals.
    let mut counts = BTreeMap::new();
    for slot in &assignment.animals {
        *counts
            .entry((&slot.animal_id, &slot.variant_id))
            .or_insert(0u64) += u64::from(slot.count);
    }
    for a in &snapshot.animals {
        let count = counts.get_mut(&(&a.animal_id, &a.variant_id))?;
        *count = count.checked_sub(1)?;
    }
    counts.values().all(|&n| n == 0).then_some(snapshot)
}

// A newly stocked pen joins the running global timer. Missed events before
// stocking don't pay out. A stopped timer starts with a full interval.
pub(super) fn remaining(ticks: Option<u32>, elapsed: f64, interval: f64) -> f64 {
    if !interval.is_finite() || interval <= 0.0 {
        return interval;
    }
    let Some(ticks) = ticks.filter(|&t| t > 0) else {
        return interval;
    };
    let left = f64::from(ticks) / TICKS_PER_HOUR - elapsed;
    if left > TIME_EPS {
        return left;
    }
    let phase = left.rem_euclid(interval);
    if phase <= TIME_EPS || (interval - phase).abs() <= TIME_EPS {
        interval
    } else {
        phase
    }
}

/// Like [`remaining`], except a periodic timer whose deadline falls exactly on `elapsed`
/// returns `0.0` so the boundary event fires at `start_hours` instead of skipping a full interval.
pub(super) fn remaining_due(ticks: Option<u32>, elapsed: f64, interval: f64) -> f64 {
    if !interval.is_finite() || interval <= 0.0 {
        return interval;
    }
    let Some(ticks) = ticks.filter(|&t| t > 0) else {
        return interval;
    };
    let left = f64::from(ticks) / TICKS_PER_HOUR - elapsed;
    if left > TIME_EPS {
        return left;
    }
    let phase = left.rem_euclid(interval);
    if phase <= TIME_EPS || (interval - phase).abs() <= TIME_EPS {
        0.0
    } else {
        phase
    }
}

pub(super) fn animal(
    a: &mi2_data::profile::RanchingAnimalSnapshot,
    species: &RanchingAnimal,
    counter_origin: f64,
    resume: impl Fn(f64) -> f64,
) -> ActiveAnimalSim {
    // Counters fire only on crossing zero, including fractional last minutes.
    let deadline = |ticks: f64| {
        if ticks > 0. {
            resume(counter_origin + (ticks.ceil() - 1.) / 60.)
        } else {
            f64::INFINITY
        }
    };
    ActiveAnimalSim {
        order_idx: 0,
        variant_id: a
            .variant_id
            .clone()
            .or_else(|| species.base_variant.clone()),
        grew_up: a.variant_ticks <= 0.,
        hunger: a.hunger.max(0.),
        // Per DLL `ActiveRanchingAnimal.OnSaveLoaded -> UpdateSafety`:
        // loaded safety is immediately overwritten with `Enclosure.Maintenance`.
        safety: None,
        // Per DLL `ActiveRanchingAnimal.OnSaveLoaded -> UpdateFinalStats -> UpdateSatisfaction`:
        // saved `satisfaction` is the total, which is recomputed from 0.0 on load.
        satisfaction: 0.0,
        wants_pets: species.requires_pets && a.wants_pets,
        pet_count: a.pet_count.max(0) as u32,
        is_sick: a.is_sick,
        active_treats: a.active_treats.clone(),
        applied_treats: a.active_treats.clone(),
        pending_treat_sync: false,
        pending_init_treat: None,
        deferred_pet_aged_one_tick: false,
        // Per DLL `ActiveRanchingEnclosure.ReadFrom()`: save-loaded animals are NOT subscribed
        // to `AnimalFed`, unlike animals created via `AddNewAnimal`.
        fed_event_subscribed: false,
        deferred_auto_buy_at_death: None,
        grow_up_time: deadline(a.variant_ticks),
        death_time: deadline(a.lifespan_ticks),
        next_pet_time: if species.requires_pets {
            deadline(a.pet_ticks)
        } else {
            f64::INFINITY
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::SimJobToken;
    use mi2_data::profile::{RanchingAnimalSlot, RanchingAnimalSnapshot, RanchingSnapshot};

    fn fixture() -> (GameCatalog, PlayerProfile) {
        let (catalog, mut profile) =
            phase_and_terminal_tests::ranch_fixture(AfkSchedule::Repeating(vec![8.]), 100., true);
        profile.ranching.unlocked_lands.remove("B");
        profile.ranching.enclosures.remove("B");
        profile
            .ranching
            .enclosures
            .get_mut("A")
            .unwrap()
            .animals
            .push(RanchingAnimalSlot {
                animal_id: "Pig".into(),
                variant_id: None,
                count: 1,
            });
        profile.ranching.snapshot = Some(RanchingSnapshot {
            product_ticks: Some(60),
            food_ticks: Some(60),
            maintenance_ticks: Some(60),
            treat_ticks: Some(60),
            lands: BTreeMap::from([(
                "A".into(),
                RanchingLandSnapshot {
                    enclosure_id: "Pen".into(),
                    maintenance: 0.9,
                    custom_ticks: Some(120),
                    breed_ticks: None,
                    animals: vec![RanchingAnimalSnapshot {
                        animal_id: "Pig".into(),
                        hunger: 0.6,
                        safety: 0.55,
                        satisfaction: 0.1,
                        is_sick: true,
                        wants_pets: true,
                        pet_count: 2,
                        active_treats: BTreeSet::from(["apple".into()]),
                        lifespan_ticks: 0.5,
                        variant_ticks: -1.,
                        pet_ticks: -3.,
                        ..Default::default()
                    }],
                },
            )]),
        });
        (catalog, profile)
    }

    fn plan(catalog: &GameCatalog, profile: &PlayerProfile) -> SlotPartitionPlan {
        partition_passive_slots(
            catalog,
            profile,
            &[PassiveDemand::ranching("Pig", None, 0)
                .with_duration_hours(1.5 / 3600.)
                .with_use_treats(false)],
            &profile.afk_schedule,
            false,
        )
    }

    #[test]
    fn product_precedes_refresh_and_continuation_preserves_death_deadline() {
        let (catalog, mut profile) = fixture();
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
        let first =
            simulate_passive_trial_at(&catalog, &profile, &plan(&catalog, &profile), &mut rng, 0.);
        // DLL `OnSaveLoaded -> UpdateSafety` sets safety = maintenance (0.9 >= 0.75 -> eff_safety = 1.0):
        // floor(10 * (.6*.3 + 1.0*.3 + (.5+.4+.2)*.4 - .3)) = floor(6.2) = 6
        assert_eq!(first.products["Meat"], 6);
        assert_eq!(first.ingredients_consumed["grain"], 3);
        assert!(!first.ingredients_consumed.contains_key("apple"));
        let pen = &first.successor_ranching.lands["A"];
        assert!((pen.maintenance - 0.89).abs() < TIME_EPS);
        let a = &pen.animals[0];
        assert!(a.is_sick && a.wants_pets && a.active_treats.is_empty());
        assert_eq!(a.pet_count, 2);
        assert_eq!(a.hunger, 1.);
        assert!(a.next_pet_time.is_infinite() && a.grow_up_time.is_infinite());
        assert!((a.death_time - 0.5 / 3600.).abs() < TIME_EPS);
        let mut next = plan(&catalog, &profile);
        next.ranching.apply(first.successor_ranching, &mut profile);
        let second = simulate_passive_goal_at(
            &catalog,
            &profile,
            &next,
            &mut rng,
            &SimJobToken::new(),
            Some(PassiveGoal::AnimalMinutes(1)),
            1.5 / 3600.,
        )
        .unwrap();
        assert!((second.passive_wall_hours - 0.5 / 3600.).abs() < TIME_EPS);
        assert!(second.successor_ranching.lands["A"].animals.is_empty());
        assert!(second.products.is_empty());
    }

    #[test]
    fn edited_assignment_discards_individuals_but_new_stock_joins_global_clock() {
        let (catalog, mut profile) = fixture();
        let assignment = profile.ranching.enclosures.get_mut("A").unwrap();
        assignment.animals[0].variant_id = Some("edited".into());
        assert!(matching_land(&profile, "A", "Pen").is_none());
        profile
            .ranching
            .enclosures
            .get_mut("A")
            .unwrap()
            .animals
            .clear();
        assert!(matching_land(&profile, "A", "Pen").is_none());
        let result = simulate_passive_trial_at(
            &catalog,
            &profile,
            &plan(&catalog, &profile),
            &mut Xoshiro256PlusPlus::seed_from_u64(2),
            3599.75 / 3600.,
        );
        assert_eq!(result.products["Meat"], 9);
        let pen = &result.successor_ranching.lands["A"];
        assert!((pen.product - (1. - 0.25 / 3600.)).abs() < TIME_EPS);
        assert!(!pen.animals[0].is_sick);
        assert!(pen.animals[0].death_time > 99.);
    }

    #[test]
    fn delayed_first_order_preserves_the_imported_pen() {
        let (catalog, profile) = fixture();
        let plan = plan(&catalog, &profile);
        let id = plan.allocations[0].demand.demand_id.clone();
        let start = 0.25 / 3600.;
        let direct = simulate_passive_order_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(1),
            false,
            None,
            start,
            None,
        );
        let after_prep = simulate_passive_order_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(1),
            false,
            None,
            0.,
            Some(&BTreeMap::from([(id, start)])),
        );
        assert_eq!(direct.products["Meat"], 6);
        assert_eq!(after_prep.products, direct.products);
        assert_eq!(after_prep.ingredients_consumed, direct.ingredients_consumed);
        assert_eq!(after_prep.demand_wall_hours, direct.demand_wall_hours);
    }

    #[test]
    fn elapsed_updates_age_animals_without_granting_past_minutes() {
        let (catalog, mut profile) = fixture();
        let pen = profile
            .ranching
            .snapshot
            .as_mut()
            .unwrap()
            .lands
            .get_mut("A")
            .unwrap();
        // Updates at 2s, 62s, 122s. Start one second before the third.
        pen.animals[0].lifespan_ticks = 2.1;
        let result = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan(&catalog, &profile),
            &mut Xoshiro256PlusPlus::seed_from_u64(3),
            &SimJobToken::new(),
            Some(PassiveGoal::AnimalMinutes(1)),
            121. / 3600.,
        )
        .unwrap();
        assert!((result.passive_wall_hours - 1. / 3600.).abs() < TIME_EPS);
        assert_eq!(result.ranching_animal_minutes_alive["Pig"], 1);
        assert!(result.successor_ranching.lands["A"].animals.is_empty());
    }
}
