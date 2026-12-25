//! Reserve finite passive work per trial. Deliveries do not belong to the
//! active ledger until their harvest time, or the next offline check-in.
use super::*;
use crate::passive::PassiveTrialOutcome;
use std::sync::Arc;

#[derive(Default, Clone, PartialEq)]
pub(super) struct Production {
    pub hours: f64,
    pub xp: BTreeMap<String, f64>,
    pub net_gp: f64,
    pub deliveries: Arc<[(f64, ScheduleStock)]>,
    pub cursor: usize,
}

impl Production {
    fn record(&mut self, catalog: &GameCatalog, result: PassiveTrialOutcome) {
        self.hours = self.hours.max(result.passive_wall_hours);
        for (id, xp) in result.xp_by_skill {
            *self.xp.entry(id).or_default() += xp;
        }
        self.net_gp -= result.direct_gp_cost as f64;
        for (id, q) in result.products.iter().chain(&result.byproducts) {
            self.net_gp += *q as f64 * item_drop_value_gp(catalog, id).0;
        }
        for (id, q) in result
            .ingredients_consumed
            .iter()
            .chain(&result.automation_items_consumed)
            .chain(&result.compost_consumed)
            .chain(&result.consumables_consumed)
        {
            self.net_gp -= *q as f64 * item_opportunity_value_gp(catalog, id);
        }
    }
}

impl CycleState {
    pub fn release(&mut self, end: f64) {
        let p = &mut self.passive;
        while let Some((time, stock)) = p.deliveries.get(p.cursor) {
            if *time > end + 1e-9 {
                break;
            }
            crate::stock::add(&mut self.inventory, stock);
            p.cursor += 1;
        }
    }
    fn boundary(&self, clock: f64, end: f64, profile: &FastStepProfile) -> f64 {
        for (time, stock) in &self.passive.deliveries[self.passive.cursor..] {
            if *time > end + 1e-9 {
                break;
            }
            if stock.keys().any(|id| profile.uses(id)) {
                // Avoid interrupting an in-progress craft for a delivery
                // while its existing stock can still fund whole actions.
                let funded_end = profile.craft.as_ref().map_or(clock, |(interval, costs)| {
                    let actions = costs
                        .iter()
                        .map(|(id, qty)| self.inventory.get(id).copied().unwrap_or(0) / qty)
                        .min()
                        .unwrap_or(0);
                    clock + *interval * actions as f64
                });
                return end.min(time.max(funded_end).max(clock));
            }
        }
        end
    }
}

impl Ledgers {
    pub fn boundary(&self, clock: f64, end: f64, profile: &FastStepProfile) -> f64 {
        self.states
            .iter()
            .fold(end, |bound, s| s.boundary(clock, bound, profile))
    }
    pub fn release(&mut self, end: f64) {
        for s in &mut self.states {
            s.release(end);
        }
    }
    pub fn production_totals(&self, xp: &mut BTreeMap<String, f64>) -> (f64, f64) {
        let mut hours = 0.;
        let mut net = 0.;
        let mut gains = BTreeMap::<&str, f64>::new();
        let n = self.lane.len() as f64;
        for &i in &self.lane {
            let p = &self.states[i].passive;
            hours += p.hours;
            net += p.net_gp;
            for (id, gain) in &p.xp {
                *gains.entry(id).or_default() += gain;
            }
        }
        for (id, amount) in gains {
            *xp.entry(id.to_owned()).or_default() += amount / n;
        }
        (hours / n, net / n)
    }
}

pub(super) struct ProductionRun<'a> {
    pub catalog: &'a GameCatalog,
    pub req: &'a ChainRequest,
    pub plan: &'a ResolvedDagPlan,
    pub schedule: &'a AfkSchedule,
    pub offers: &'a Offers<'a>,
    pub profiles: &'a [FastStepProfile],
}

impl ProductionRun<'_> {
    pub fn prepare(
        &self,
        base: CycleState,
        hours: f64,
        trials: usize,
        token: &SimJobToken,
    ) -> Result<Ledgers, SimError> {
        let trials = trials.max(1);
        let mut passive = self
            .plan
            .nodes
            .iter()
            .filter_map(|node| {
                source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
            })
            .peekable();
        if passive.peek().is_none() {
            return Ok(Ledgers::new(base, trials));
        }
        // Grain Mill crafts have no random outcomes. Other passive
        // activities receive the same independent seeds on each candidate.
        let draws = if passive.all(|t| matches!(t, crate::passive::PassiveTarget::GrainMill { .. }))
        {
            1
        } else {
            trials
        };
        let mut states = (0..draws)
            .into_par_iter()
            .map(|t| {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let mut state = base.clone();
                self.run(&mut state, 0.0..hours, t);
                Ok(state)
            })
            .collect::<Result<Vec<_>, SimError>>()?
            .into_iter();
        let mut ledgers = Ledgers::new(states.next().unwrap(), trials);
        for (i, other) in states.enumerate() {
            let group = ledgers.states.iter().position(|s| {
                s.inventory == other.inventory
                    && s.profile.owned_pool.currencies == other.profile.owned_pool.currencies
                    && s.profile.farming.plot_assignments == other.profile.farming.plot_assignments
                    && s.profile.ranching.enclosures == other.profile.ranching.enclosures
                    && s.passive == other.passive
                    && s.orders == other.orders
            });
            ledgers.lane[i + 1] = group.unwrap_or_else(|| {
                ledgers.states.push(other);
                ledgers.states.len() - 1
            });
        }
        Ok(ledgers)
    }

    pub fn handoff(&self, ledgers: &mut Ledgers, start: f64, horizon: f64) -> bool {
        // Keep the handoff armed until at least one trial holds enough input to
        // start passive work, so a short or slow first window does not burn it.
        let ready = self.plan.nodes.iter().any(|node| {
            if source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)).is_none() {
                return false;
            }
            let costs = source_direct_costs(self.catalog, &node.source_kind);
            let mut item_needs = ScheduleStock::new();
            for c in &costs.items {
                if c.quantity > 0 && !self.offers.provides(&c.item_id) {
                    *item_needs.entry(c.item_id.clone()).or_default() += c.quantity as u64;
                }
            }
            let mut curr_needs = ScheduleStock::new();
            for c in &costs.currencies {
                if c.quantity > 0 && !self.offers.provides(&c.currency_id) {
                    *curr_needs.entry(c.currency_id.clone()).or_default() += c.quantity as u64;
                }
            }
            ledgers.states.iter().any(|s| {
                s.passive.deliveries.is_empty()
                    && item_needs
                        .iter()
                        .all(|(id, &n)| s.inventory.get(id).copied().unwrap_or(0) >= n)
                    && curr_needs
                        .iter()
                        .all(|(id, &n)| s.available_currency(id) >= n)
            })
        });
        if !ready {
            return false;
        }
        // A post-gathering allocation must debit each trial's own stocks.
        let old = ledgers.states.len();
        let mut used = vec![false; old];
        let deterministic = self
            .plan
            .nodes
            .iter()
            .filter_map(|node| {
                source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
            })
            .all(|t| matches!(t, crate::passive::PassiveTarget::GrainMill { .. }));
        for group in &mut ledgers.lane {
            if std::mem::replace(&mut used[*group], true) && !deterministic {
                ledgers.states.push(ledgers.states[*group].clone());
                *group = ledgers.states.len() - 1;
            }
        }
        let mut seeds = vec![0; ledgers.states.len()];
        for (t, &group) in ledgers.lane.iter().enumerate().rev() {
            seeds[group] = t;
        }
        for (s, seed) in ledgers.states.iter_mut().zip(seeds) {
            if s.passive.deliveries.is_empty() {
                s.sync_balances();
                self.run(s, start..horizon, seed);
            }
        }
        ledgers
            .states
            .iter()
            .any(|s| !s.passive.deliveries.is_empty())
    }

    fn run(&self, state: &mut CycleState, window: std::ops::Range<f64>, trial: usize) {
        let Self {
            catalog,
            req,
            plan,
            schedule,
            offers,
            profiles,
        } = *self;
        let inventory = &mut state.inventory;
        let (start, horizon) = (window.start, window.end);
        let mut demands = Vec::new();
        for node in &plan.nodes {
            let Some(target) =
                source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
            else {
                continue;
            };
            let mut demand = PassiveDemand {
                demand_id: node.node_path_key.clone(),
                target,
                target_quantity: 0,
                duration_hours_cap: Some(horizon),
                assume_infinite_inputs: false,
                ..PassiveDemand::farming("", 0)
            };
            if let Some(ov) = &node.override_cfg {
                demand.slot_override = ov.passive_slots;
                demand.compost_override = ov.compost_override.clone();
                demand.water_override = ov.water_override;
                demand.automated_override = ov.automated_override;
            }
            let mut loadout = node.loadout.clone();
            // Keep quantity overrides in the shared inventory across passive and active assignments.
            if start == 0. {
                apply_loadout_inventory_overrides(inventory, &loadout);
            }
            clear_loadout_quantity_overrides(&mut loadout);
            demand.loadout_override = Some(loadout);
            demands.push(demand);
        }
        if demands.is_empty() {
            return;
        }

        // Resolve effective per-skill displacement flags from `req` (NOT `active_working_profile`,
        // which intentionally clears them to `false` so active work only loses actually-displaced slots).
        state.profile.farming.displace_global_buffs = req
            .displace_global_buffs
            .unwrap_or(req.profile.farming.displace_global_buffs);
        state.profile.ranching.displace_global_buffs = req
            .displace_global_buffs
            .unwrap_or(req.profile.ranching.displace_global_buffs);
        // The passive and active assignments draw from the same finite wallet.
        let pplan = partition_supply_slots(
            catalog,
            &state.profile,
            &demands,
            schedule,
            req.displace_global_buffs,
            true,
        );
        state.profile.farming.displace_global_buffs = false;
        state.profile.ranching.displace_global_buffs = false;
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(
            req.seed ^ 0xFA12_9901 ^ (trial as u64).wrapping_mul(0xAFE5_72D1_25D8_C453),
        );
        let mut timeline = PassiveScheduleTimeline {
            start,
            horizon,
            arrivals: Vec::new(),
        };
        if demands.iter().any(|d| offers.supplies(&d.demand_id)) {
            let mut preview = inventory.clone();
            offers.supply_preview(&mut preview);
            let mut dry_timeline = PassiveScheduleTimeline {
                start,
                horizon,
                arrivals: Vec::new(),
            };
            let trial = simulate_passive_trial_until(
                catalog,
                &state.profile,
                &pplan,
                &mut rng.clone(),
                &mut preview,
                &mut dry_timeline,
            );
            let mut needs = trial.ingredients_consumed;
            crate::stock::add(&mut needs, &trial.automation_items_consumed);
            crate::stock::add(&mut needs, &trial.compost_consumed);
            crate::stock::add(&mut needs, &trial.currencies_consumed);
            for (id, n) in trial.consumables_consumed {
                if offers.provides(&id) {
                    *needs.entry(id).or_default() += n;
                }
            }
            offers.buy(catalog, state, &needs);
        }
        let result = simulate_passive_trial_until(
            catalog,
            &state.profile,
            &pplan,
            &mut rng,
            &mut state.inventory,
            &mut timeline,
        );
        for plot_id in &pplan.displaced_farming_plots {
            if let Some(plot) = state.profile.farming.plot_assignments.get_mut(plot_id) {
                plot.recipe_id = None;
                plot.providing_bonuses = false;
            }
        }
        for land_id in &pplan.displaced_ranching_lands {
            if let Some(pen) = state.profile.ranching.enclosures.get_mut(land_id) {
                pen.animals.clear();
            }
            if let Some(snap) = state.profile.ranching.snapshot.as_mut() {
                snap.lands.remove(land_id);
            }
        }
        state.spend(&result.currencies_consumed);
        timeline.arrivals.sort_by(|a, b| a.0.total_cmp(&b.0));
        state.passive.record(catalog, result);
        let credits = if schedule.is_continuous() {
            continuous_passive_credits(&timeline.arrivals, profiles)
        } else {
            timeline
                .arrivals
                .into_iter()
                .map(|(time, id, qty)| (time, ScheduleStock::from([(id, qty)])))
                .collect()
        };
        state.passive.deliveries = credits.into();
        state.passive.cursor = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::{CalcMode, ChainTarget, resolve_dag_plan};
    use crate::passive::PassiveTarget;
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::{
        CostBundle, CurrencyQty, FarmingCategory, FarmingPlot, FarmingRecipe, Item,
        ItemCapabilities, ItemQty, Skill,
    };

    #[test]
    fn production_run_prepare_clamps_zero_trials() {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Farming".into(),
            Skill {
                id: "MelvorBase:Farming".into(),
                display_name: "Farming".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        for (id, name) in [("test:Seed", "Seed"), ("test:Herb", "Herb")] {
            catalog.items.insert(
                id.into(),
                Item {
                    id: id.into(),
                    display_name: name.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    },
                    capabilities: ItemCapabilities::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        catalog.farming_categories.insert(
            "test:Cat".into(),
            FarmingCategory {
                id: "test:Cat".into(),
                display_name: "Cat".into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: false,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_plots.insert(
            "test:Plot1".into(),
            FarmingPlot {
                id: "test:Plot1".into(),
                display_name: "Plot 1".into(),
                category: "test:Cat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "test:Herb".into(),
            FarmingRecipe {
                id: "test:Herb".into(),
                display_name: "Herb".into(),
                icon: String::new(),
                category: "test:Cat".into(),
                base_experience: 10.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "test:Herb".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:Seed".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Farming", 1);
        profile.farming.unlocked_plots.insert("test:Plot1".into());
        profile.owned_pool.set_bank_quantity("test:Seed", 5);

        let target = ChainTarget::Item {
            item_id: "test:Herb".into(),
        };
        let mut req = ChainRequest::new(profile.clone(), target);
        req.mode = CalcMode::TargetQuantity(1);
        let plan = resolve_dag_plan(&catalog, &req, None).expect("resolve farming plan");
        assert!(
            plan.nodes.iter().any(|n| matches!(
                source_kind_to_passive_target(&n.source_kind, Some(&n.item_id)),
                Some(PassiveTarget::Farming { .. })
            )),
            "plan must include a non-GrainMill Farming passive node"
        );
        let schedule = AfkSchedule::default();
        let offers = Offers::new(&catalog, &plan, &req);
        let run = ProductionRun {
            catalog: &catalog,
            req: &req,
            plan: &plan,
            schedule: &schedule,
            offers: &offers,
            profiles: &[],
        };
        let base = CycleState::new(&catalog, &profile, &[], false);
        let ledgers = run
            .prepare(base, 0.0, 0, &SimJobToken::new())
            .expect("trials=0 must not fail or panic");
        assert_eq!(ledgers.lane.len(), 1);
    }
}
