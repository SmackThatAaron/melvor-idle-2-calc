//! Refine short Hunting milestones at their actual stopping condition. A
//! long, frozen pilot misses journal bonuses earned during the task.
use super::*;

#[derive(Debug, Clone, Default)]
pub(super) struct Batch {
    pub hours: f64,
    pub xp: f64,
    pub catches: f64,
    pub journal: f64,
    pub inputs: supplies::Inputs,
}

#[derive(Clone, Hash, Eq, PartialEq)]
struct Key {
    animal: String,
    trap: Option<String>,
    bait: Option<String>,
    potion: Option<(String, mi2_data::profile::DepletionMode)>,
    quantity: u64,
    first_attempt: bool,
}

#[derive(Default)]
pub(super) struct StageBatches(std::sync::RwLock<rustc_hash::FxHashMap<Key, Option<Batch>>>);

// A batch can only be reused within the profile snapshot it measured.
pub(super) struct Batches<'a> {
    profile: &'a PlayerProfile,
    shared: std::sync::Arc<StageBatches>,
}

impl<'a> Batches<'a> {
    pub fn with_shared(profile: &'a PlayerProfile, shared: &std::sync::Arc<StageBatches>) -> Self {
        Self {
            profile,
            shared: std::sync::Arc::clone(shared),
        }
    }

    // Only run after the winning pilot exceeded its budget. Keep the same
    // goal filters, and refine alternatives in order of funded pilot time.
    pub fn fallback<'r>(
        &mut self,
        catalog: &GameCatalog,
        rates: impl Iterator<Item = &'r ActivityRate>,
        goal: &serde_json::Value,
        remaining: f64,
        prices: &mut supplies::Estimator<'_>,
        token: &SimJobToken,
    ) -> Option<(&'r ActivityRate, Batch, supplies::Bill)> {
        let mut alternatives: Vec<_> = rates
            .filter_map(|act| {
                let hours = remaining / active_goal_rate(catalog, goal, act, remaining)?;
                let pilot = prices.quote(&act.inputs, hours)?;
                Some((act, hours + pilot.hours))
            })
            .collect();
        alternatives.sort_by(|a, b| a.1.total_cmp(&b.1));
        alternatives.into_iter().find_map(|(act, _)| {
            let batch = self.measure(catalog, act, goal, remaining, token)?;
            let bill = prices.quote(&batch.inputs, batch.hours)?;
            Some((act, batch, bill))
        })
    }

    pub fn measure(
        &mut self,
        catalog: &GameCatalog,
        act: &ActivityRate,
        goal: &serde_json::Value,
        remaining: f64,
        token: &SimJobToken,
    ) -> Option<Batch> {
        let ChainTarget::SkillAction(target @ SkillActionTarget::Hunting { animal_id }) =
            &act.target
        else {
            return None;
        };
        let setup = act.action_setup.as_ref()?;
        if !matches!(
            goal_type(goal),
            "MelvorBase:HuntingTrapAnimal" | "MelvorBase:HuntingTrapAnimalLocation"
        ) || goal_str(goal, "Species").is_some()
            || remaining > 512.0
            || remaining <= 0.0
        {
            return None;
        }
        let quantity = (remaining - 1e-8).ceil().max(1.0) as u64;
        let trial_count = if quantity <= 128 { 16 } else { 4 };
        let first_attempt = goal_bool(goal, "WithoutFail");
        let key = Key {
            animal: animal_id.clone(),
            trap: setup.trap.as_ref().map(|s| s.item_id.clone()),
            bait: setup.bait.as_ref().map(|s| s.item_id.clone()),
            potion: setup
                .potion
                .as_ref()
                .filter(|s| s.enabled)
                .map(|s| (s.item_id.clone(), s.depletion_mode)),
            quantity,
            first_attempt,
        };
        let profile = self.profile;
        if let Ok(guard) = self.shared.0.read()
            && let Some(cached) = guard.get(&key)
        {
            return cached.clone();
        }
        // Never hold any lock across nested Rayon parallel trials.
        let cfg = SkillSimConfig {
            stop_condition: if first_attempt {
                StopCondition::HuntingFirstAttemptCatches(quantity)
            } else {
                StopCondition::Actions(quantity)
            },
            cancel_token: Some(token.clone()),
            max_duration_hours: 96.0,
            progression_mode: ProgressionMode::Dynamic,
            time_weather: Some(profile.time_weather.clone()),
            evaluate_mastery_hints: false,
            collect_stat_provenance: false,
            ..Default::default()
        };
        let group = crate::skills::SkillTrials::new(catalog, profile, setup.clone(), target, cfg);
        let trials: Vec<_> = (0..trial_count)
            .into_par_iter()
            .map(|i| {
                if token.is_cancelled() {
                    return None;
                }
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x4855_4e54_0000_0000 + i as u64);
                let out = group.run(&mut rng);
                let caught = if first_attempt {
                    out.hunting_traps_without_fail
                } else {
                    out.actions_completed
                };
                (caught >= quantity).then_some(out)
            })
            .collect();
        let mut batch = Batch::default();
        for trial in trials {
            let Some(out) = trial else {
                if !token.is_cancelled() {
                    let mut map = match self.shared.0.write() {
                        Ok(g) => g,
                        Err(e) => {
                            let mut g = e.into_inner();
                            g.clear();
                            self.shared.0.clear_poison();
                            g
                        }
                    };
                    map.insert(key, None);
                }
                return None;
            };
            batch.hours += out.elapsed_hours;
            batch.catches += out.actions_completed as f64 / trial_count as f64;
            batch.xp += out
                .xp_gained
                .get(target.skill_id())
                .copied()
                .unwrap_or_default();
            batch.journal += out
                .hunting_journal_xp_gained
                .get(animal_id)
                .copied()
                .unwrap_or_default();
            for (id, peak) in &out.preserved_consumable_peaks {
                let used = out.consumables_consumed.get(id).copied().unwrap_or(0);
                // Average full-probe requirements before rounding.
                // The final preserved trap is reusable after this block.
                *batch.inputs.reserve.entry(id.clone()).or_default() +=
                    peak.saturating_sub(used) as f64 / trial_count as f64;
                batch.inputs.per_hour.entry(id.clone()).or_default();
                batch.inputs.minimum.insert(id.clone(), 1);
            }
            for (id, q) in out.consumables_consumed {
                *batch.inputs.per_hour.entry(id).or_default() += q as f64;
            }
        }
        for v in batch.inputs.per_hour.values_mut() {
            *v /= batch.hours.max(1e-9);
        }
        batch.inputs.require_potion(Some(setup));
        batch.xp /= trial_count as f64;
        batch.journal /= trial_count as f64;
        batch.hours /= trial_count as f64;
        if !token.is_cancelled() {
            let mut map = match self.shared.0.write() {
                Ok(g) => g,
                Err(e) => {
                    let mut g = e.into_inner();
                    g.clear();
                    self.shared.0.clear_poison();
                    g
                }
            };
            map.insert(key, Some(batch.clone()));
        }
        Some(batch)
    }
}

/// A 256-catch pilot can miss an eligible rare species entirely. Use the
/// weighted chance for setup ordering only. A catch must still be simulated.
pub(super) fn species_rate(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    rate: &ActivityRate,
    species: &str,
) -> Option<f64> {
    species_rates(catalog, profile, rate)?.get(species).copied()
}

pub(super) fn species_rates<'a>(
    catalog: &'a GameCatalog,
    profile: &PlayerProfile,
    rate: &ActivityRate,
) -> Option<BTreeMap<&'a str, f64>> {
    let animal = catalog.hunting_animals.get(&rate.target_id)?;
    let setup = rate.action_setup.as_ref()?;
    let mut total = 0.;
    let mut weights = BTreeMap::new();
    for entry in &animal.rare_species {
        if entry.weight > 0.
            && catalog
                .hunting_animal_species
                .contains_key(&entry.species_id)
        {
            total += entry.weight;
            *weights.entry(entry.species_id.as_str()).or_insert(0.) += entry.weight;
        }
    }
    if total <= 0. {
        return None;
    }
    let mut ctx = analytical_base_ctx(profile, "MelvorBase:Hunting")
        .with_hunting_animal(&animal.id)
        .with_location(&animal.location);
    ctx.hunting_tool_id = animal.tool.clone();
    ctx.hunting_trap_type = animal.trap_type.clone();
    ctx.hunting_bait_active = setup.bait.is_some();
    let stats = crate::stats::aggregate_stats_numeric(catalog, profile, setup, &ctx);
    let chance = combine_group_c(
        animal.base_rare_species_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatRareSpeciesChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedRareSpeciesChance"),
    )
    .clamp(0., 1.);
    for weight in weights.values_mut() {
        *weight *= rate.actions_per_hr * chance / total;
    }
    Some(weights)
}
