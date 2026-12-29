//! Active work loses bonuses from the slots reserved for this trial's supplies.
use super::*;

#[derive(Debug, Clone, Default)]
pub(super) struct Displacement {
    pub(super) plots: BTreeSet<String>,
    pub(super) lands: BTreeSet<String>,
}

impl Displacement {
    pub(super) fn from_nodes(nodes: &mut [NodeTrialSample]) -> Self {
        let mut result = Self::default();
        for slot in nodes
            .iter_mut()
            .flat_map(|s| s.replay_displaced_slots.drain(..))
        {
            match slot {
                PassiveSlotRef::FarmingPlot { plot_id, .. } => {
                    result.plots.insert(plot_id);
                }
                PassiveSlotRef::RanchingEnclosure { land_id, .. } => {
                    result.lands.insert(land_id);
                }
                PassiveSlotRef::GrainMill { .. } => {}
            }
        }
        result
    }

    pub(super) fn across(samples: &[ChainTrialSample]) -> Self {
        let mut result = Self::default();
        for sample in samples {
            result.plots.extend(sample.displaced.plots.iter().cloned());
            result.lands.extend(sample.displaced.lands.iter().cloned());
        }
        result
    }

    fn apply(&self, profile: &mut PlayerProfile) {
        for id in &self.plots {
            if let Some(plot) = profile.farming.plot_assignments.get_mut(id) {
                plot.recipe_id = None;
                plot.providing_bonuses = false;
            }
        }
        for id in &self.lands {
            if let Some(pen) = profile.ranching.enclosures.get_mut(id) {
                pen.animals.clear();
            }
            if let Some(snap) = profile.ranching.snapshot.as_mut() {
                snap.lands.remove(id);
            }
        }
    }
}

pub(super) fn replay(
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    run: impl Fn(&ResolvedDagPlan) -> ChainTrialSample,
) -> ChainTrialSample {
    let mut sample = run(plan);
    if sample.died
        || sample.aborted_by_budget
        || !req.effective_displace_global_buffs()
        || plan.nodes.len() == 1
        || (sample.displaced.plots.is_empty() && sample.displaced.lands.is_empty())
    {
        return sample;
    }

    // Reserve before active work. Losing a bonus can change RNG consumption,
    // preservation or survival. A smaller resulting order cannot unplant a
    // reserved crop retroactively. Only charge work/XP from the final run.
    // Every additional replay must reserve at least one new finite slot.
    let mut working = plan.clone();
    let mut reserved = std::mem::take(&mut sample.displaced);
    loop {
        reserved.apply(&mut working.active_working_profile);
        working.invalidate_skill_caches();
        working.displaced = reserved.clone();
        let previous = sample;
        sample = run(&working);
        // A later change in RNG consumption must not erase an observed
        // one-shot risk. A death ends the trial even if it reveals more slots.
        if previous.lethal_oneshot_warning {
            sample.lethal_oneshot_warning = true;
            for (node, prior) in sample.node_samples.iter_mut().zip(previous.node_samples) {
                node.lethal_oneshot_warning |= prior.lethal_oneshot_warning;
            }
        }
        let count = reserved.plots.len() + reserved.lands.len();
        reserved.plots.append(&mut sample.displaced.plots);
        reserved.lands.append(&mut sample.displaced.lands);
        if sample.died || reserved.plots.len() + reserved.lands.len() == count {
            sample.displaced = reserved;
            return sample;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{ComponentModifier, ModifierBundle, StatKey, acquisition::AcquisitionIndex};
    use serde_json::json;

    // Two crafts need either the free plot alone or both plots. A separate
    // category supplies preservation in the skip-step case.
    fn order(bonus: &str) -> (GameCatalog, ChainRequest) {
        let mut cat = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        for id in ["MelvorBase:Smithing", "MelvorBase:Farming"] {
            profile.set_skill_level(id, 50);
            cat.skills.insert(
                id.into(),
                serde_json::from_value(json!({
                    "id":id,"display_name":id,"icon":"","is_combat":false,"requirements":[]
                }))
                .unwrap(),
            );
        }
        for id in ["herb", "bundle", "flower"] {
            cat.items.insert(
                id.into(),
                mi2_data::Item {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    },
                    capabilities: Default::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        let empty = CostBundle::default();
        let herb = ItemQty {
            item_id: "herb".into(),
            quantity: 1,
        };
        cat.artisan_recipes.insert(
            "craft".into(),
            serde_json::from_value(json!({
                "id":"craft","skill_id":"MelvorBase:Smithing","display_name":"craft","icon":"",
                "base_experience":10,"base_interval":1000,"steps":2,
                "ingredients":{"items":[herb],"currencies":[]},
                "products":[{"item_id":"bundle","quantity":1,"chance":1.0,"is_collectable":false}],
                "requirements":[],"display_requirements":[]
            }))
            .unwrap(),
        );
        let crop: mi2_data::FarmingRecipe = serde_json::from_value(json!({
            "id":"grow","display_name":"grow","icon":"","category":"patch","base_experience":1,
            "base_interval":3600000,"product":herb,"ingredients":empty,"disease_value_adjuster":-10,
            "pest_value_adjuster":-10,"automation_costs":empty,"automation_requirements":[],
            "free_auto_watering_requirements":[],"regrows":0,"regrow_interval":0,"grown_interval":0,
            "requirements":[],"display_requirements":[]
        }))
        .unwrap();
        for (id, category, stat) in [
            ("free", "patch", ""),
            ("buff", "patch", bonus),
            ("other", "garden", "PreservationChance"),
        ] {
            if id == "other" && bonus == "PreservationChance" {
                continue;
            }
            cat.farming_categories.insert(
                category.into(),
                mi2_data::FarmingCategory {
                    id: category.into(),
                    display_name: category.into(),
                    icon: String::new(),
                    disease_value_adjuster: 0.,
                    pest_value_adjuster: 0.,
                    can_water: false,
                    can_compost: false,
                    attracts_disease: false,
                    attracts_pests: false,
                    watering_modifier_template: vec![],
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
            cat.farming_plots.insert(
                id.into(),
                mi2_data::FarmingPlot {
                    id: id.into(),
                    display_name: id.into(),
                    category: category.into(),
                    costs: empty.clone(),
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
            profile.farming.unlocked_plots.insert(id.into());
            let plot = profile
                .farming
                .plot_assignments
                .entry(id.into())
                .or_default();
            plot.auto_harvest = true;
            plot.auto_plant = true;
            if stat.is_empty() {
                continue;
            }
            plot.recipe_id = Some(id.into());
            plot.providing_bonuses = true;
            let mut flower = crop.clone();
            flower.id = id.into();
            flower.category = category.into();
            flower.product.item_id = "flower".into();
            flower.bonuses_when_grown = Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ArtisanAction".into(),
                        name: stat.into(),
                    },
                    value: 0.5,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            });
            cat.farming_recipes.insert(id.into(), flower);
        }
        cat.farming_recipes.insert("grow".into(), crop);
        cat.acquisition_index = AcquisitionIndex::build(&cat);
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "bundle".into(),
            },
        );
        req.displace_global_buffs = Some(true);
        req.mode = CalcMode::TargetQuantity(2);
        (cat, req)
    }

    #[test]
    fn each_seed_can_keep_the_flower_even_after_a_two_plot_order() {
        let (cat, mut req) = order("PreservationChance");
        let plan = resolve_dag_plan(&cat, &req, None).unwrap();
        let trial = |seed| simulate_chain_trial(&cat, &req, &plan, None, seed, true);
        let both = (0..64)
            .find(|&s| trial(s).displaced.plots.contains("buff"))
            .unwrap();
        let free = (0..64)
            .find(|&s| trial(s).displaced.plots.is_empty())
            .unwrap();
        for first in [both, free] {
            req.seed = first;
            let plan = resolve_dag_plan(&cat, &req, None).unwrap();
            let samples =
                [free, both].map(|s| simulate_chain_trial(&cat, &req, &plan, None, s, true));
            assert!(samples[0].displaced.plots.is_empty());
            assert!(samples[1].displaced.plots.contains("buff"));
            assert_eq!(
                samples[0]
                    .node_samples
                    .iter()
                    .map(|n| n.passive_slots_allocated)
                    .sum::<usize>(),
                1
            );
            let report = aggregate_chain_trials(&cat, &req, &plan, &samples, 2);
            assert!(report.displaced_farming_plots.contains("buff"));
            assert!(
                aggregate_chain_trials(&cat, &req, &plan, &samples[..1], 2)
                    .displaced_farming_plots
                    .is_empty()
            );
        }
    }

    #[test]
    fn losing_skip_step_can_reduce_supply_demand_without_invalidating_the_order() {
        let (cat, req) = order("SkipStepChance");
        let plan = resolve_dag_plan(&cat, &req, None).unwrap();
        let mut stripped = plan.clone();
        let mut reservation = Displacement::default();
        reservation.plots.insert("buff".into());
        reservation.apply(&mut stripped.active_working_profile);
        let run = |p: &ResolvedDagPlan, s| {
            run_quantity_once(&cat, &req, p, 2, None, s, true, Default::default(), false)
        };
        let seed = (0..128)
            .find(|&s| {
                run(&plan, s).displaced.plots.contains("buff")
                    && run(&stripped, s).displaced.plots.is_empty()
            })
            .unwrap();
        let expected = run(&stripped, seed);
        let sample = simulate_chain_trial(&cat, &req, &plan, None, seed, true);
        assert!(!sample.incomplete);
        assert!(sample.displaced.plots.contains("buff"));
        assert_eq!(sample.active_hours, expected.active_hours);
        assert_eq!(sample.passive_wall_hours, expected.passive_wall_hours);
        assert_eq!(sample.xp_by_skill, expected.xp_by_skill);
    }

    #[test]
    fn fatal_replay_cannot_restore_the_buff_by_cutting_supply_demand_short() {
        let (cat, req) = order("PreservationChance");
        let plan = resolve_dag_plan(&cat, &req, None).unwrap();
        // Isolate the combat outcome at the replay boundary. With protection
        // the order needs both plots. Without it the first hit ends the trial.
        let sample = replay(&req, &plan, |working| {
            let mut sample = ChainTrialSample::default();
            if working.active_working_profile.farming.plot_assignments["buff"].providing_bonuses {
                sample.displaced.plots.insert("buff".into());
            } else {
                sample.died = true;
                sample.incomplete = true;
                sample.lethal_oneshot_warning = true;
            }
            sample
        });
        assert!(sample.died && sample.incomplete && sample.lethal_oneshot_warning);
        assert!(sample.displaced.plots.contains("buff"));
    }
}
