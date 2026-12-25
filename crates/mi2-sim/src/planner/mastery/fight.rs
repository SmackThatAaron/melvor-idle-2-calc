//! Replay guild goals against the exact finite combat profile that owns the
//! prepared stock. The duration forecast only sets the safety guard.
use super::*;
use crate::combat::CombatStopCondition as Stop;

const COMPLETIONS: &str = "MelvorBase:SlayerMasterTasksCompleted";

#[derive(Clone)]
pub(super) struct Order {
    candidate: CombatBlockCandidate,
    limit: Stop,
    seed: u64,
    blocks: usize,
}

// The funded path and the pilots can collect different incidental drops
// or complete different members of a bundle. Cover the largest observed
// outstanding counter for each task. Execution still stops at the live gap.
fn extend_limit(limit: &mut Stop, next: &Stop) -> Result<()> {
    match (limit, next) {
        (Stop::MasteryTasks(before), Stop::MasteryTasks(after)) => {
            for (id, n) in after {
                if let Some((_, held)) = before.iter_mut().find(|(key, _)| key == id) {
                    *held = (*held).max(*n);
                } else {
                    before.push((id.clone(), *n));
                }
            }
        }
        (
            Stop::TargetItemQty {
                item_id: a,
                quantity: x,
            },
            Stop::TargetItemQty {
                item_id: b,
                quantity: y,
            },
        ) if a == b => {
            *x = (*x).max(*y);
        }
        (Stop::DungeonClears(x), Stop::DungeonClears(y)) => *x = (*x).max(*y),
        (a, b) if a == b => {}
        _ => {
            return Err(invalid(
                "The guild combat goal changed while preparing supplies",
            ));
        }
    }
    Ok(())
}

// Repricing an alternative usually has an identical prefix. These are
// fixed-seed order calculations only. Every route validation runs fresh.
struct Quote {
    seq: u64,
    profile: PlayerProfile,
    req: combat::CombatBlockRequest,
    stop: Stop,
    skill: String,
    blocks: usize,
    candidate: CombatBlockCandidate,
}

const FIGHT_CHECKS_LIMIT: usize = 64;

#[derive(Default)]
struct CheckStore {
    next_seq: u64,
    buckets: rustc_hash::FxHashMap<u64, Vec<Quote>>,
    fifo: std::collections::VecDeque<(u64, u64)>,
}

#[derive(Default, Clone)]
pub(in crate::planner) struct Checks(std::sync::Arc<std::sync::RwLock<CheckStore>>);

fn hash_fight_stop(stop: &Stop, h: &mut rustc_hash::FxHasher) {
    use std::hash::Hash;
    std::mem::discriminant(stop).hash(h);
    match stop {
        Stop::DurationHours(hrs) => {
            let bits = if *hrs == 0.0 {
                0.0f64.to_bits()
            } else {
                hrs.to_bits()
            };
            bits.hash(h);
        }
        Stop::Kills(n) | Stop::DungeonClears(n) => n.hash(h),
        Stop::TargetItemQty { item_id, quantity } => {
            item_id.hash(h);
            quantity.hash(h);
        }
        Stop::MasteryTasks(tasks) => tasks.hash(h),
        Stop::TargetLevel {
            skill_id,
            target_level,
        } => {
            skill_id.hash(h);
            target_level.hash(h);
        }
    }
}

fn hash_fight_check(
    blocks: usize,
    skill: &str,
    stop: &Stop,
    req: &combat::CombatBlockRequest,
    profile: &PlayerProfile,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    blocks.hash(&mut h);
    skill.hash(&mut h);
    hash_fight_stop(stop, &mut h);
    req.target.hash(&mut h);
    req.trials.hash(&mut h);
    req.seed.hash(&mut h);
    req.fighting_slayer_task.hash(&mut h);
    crate::chain::probes::hash_profile_bucket(profile, &mut h);
    h.finish()
}

impl Task {
    pub(in crate::planner) fn execution(&self) -> Option<ChainTarget> {
        self.rows
            .first()
            .and_then(|row| row.best_activity_target.clone())
    }

    fn request(&self, target: &CombatTarget, deep: bool, seed: u64) -> combat::CombatBlockRequest {
        let hours = self
            .rows
            .iter()
            .map(|r| {
                r.supply_bill
                    .active_hours
                    .max(r.incremental_hours - r.supply_bill.hours)
                    .max(0.)
            })
            .sum::<f64>();
        combat::CombatBlockRequest {
            target: target.clone(),
            duration_hours: Some(hours.max(1. / 3600.)),
            trials: if deep { 96 } else { 32 },
            // Recheck the exact kit and stance that produced the quoted
            // events. Never substitute a setup based only on kill speed.
            loadout_override: self
                .rows
                .first()
                .and_then(|row| row.supply_bill.setup.clone()),
            include_owned_alternatives: false,
            seed,
            ..Default::default()
        }
    }

    fn remaining(&self, catalog: &GameCatalog, profile: &PlayerProfile) -> Result<Option<Stop>> {
        let mut counters = Vec::new();
        for row in &self.rows {
            if row.category_id == "LevelBridge" {
                let target_level = row.target_progress as u32;
                return Ok((profile.skill_level(&self.skill) < target_level).then(|| {
                    Stop::TargetLevel {
                        skill_id: self.skill.clone(),
                        target_level,
                    }
                }));
            }
            if achieved(
                catalog,
                profile,
                &self.skill,
                &row.task_id,
                row.target_progress,
            ) {
                continue;
            }
            if let Some(cond) = condition(catalog, &row.task_id) {
                let d = &cond["Data"];
                let get = |key: &str| {
                    d[key]
                        .as_str()
                        .ok_or_else(|| invalid(format!("{} is missing {key}", row.title)))
                };
                return Ok(Some(match cond["Type"].as_str() {
                    Some("MelvorBase:Level") => Stop::TargetLevel {
                        skill_id: d["Component"]["Entity"]
                            .as_str()
                            .unwrap_or(&self.skill)
                            .to_owned(),
                        target_level: row.target_progress as u32,
                    },
                    Some("MelvorBase:ItemStatistic") => {
                        let id = get("Item")?;
                        let gap =
                            row.target_progress - profile.item_statistic(get("Statistic")?, id);
                        Stop::TargetItemQty {
                            item_id: id.into(),
                            quantity: gap.ceil() as u64,
                        }
                    }
                    Some("MelvorBase:SlayerMasterStatistic")
                        if get("Statistic")? == COMPLETIONS =>
                    {
                        let gap = row.target_progress
                            - profile.slayer_master_statistic(COMPLETIONS, get("Master")?);
                        // The combat adapter maps this to whole Slayer tasks.
                        Stop::DungeonClears(gap.ceil() as u64)
                    }
                    _ => {
                        return Err(invalid(format!(
                            "Unsupported combat condition for {}",
                            row.title
                        )));
                    }
                }));
            }
            let prior = profile
                .mastery_guild_task_progress
                .get(&self.skill)
                .and_then(|m| m.get(&row.task_id))
                .map_or(0., |e| e.progress);
            counters.push((
                row.task_id.clone(),
                (row.target_progress - prior).ceil() as u64,
            ));
        }
        Ok((!counters.is_empty()).then_some(Stop::MasteryTasks(counters)))
    }

    fn pilot_demand(
        &self,
        ctx: &Context<'_>,
        path: &mut Path,
        nominal: &PlayerProfile,
        seed: u64,
    ) -> Result<combat::CombatSupplyVector> {
        let (Some(ChainTarget::Combat(target)), Some(checked)) = (
            self.execution(),
            self.combat.as_deref().map(|o| &o.candidate),
        ) else {
            return Ok(Default::default());
        };
        inherit_progress(ctx.catalog(), &mut path.ledger.profile, &self.skill);
        ctx.refresh_statistics(path, &self.skill);
        let profile = &path.ledger.profile;
        let Some(stop) = self.remaining(ctx.catalog(), profile)? else {
            return Ok(Default::default());
        };
        let req = self.request(&target, ctx.req.deep, seed);
        let measure = |state: &PlayerProfile, stop| {
            combat::goal_demand(
                ctx.catalog(),
                state,
                &req,
                ctx.token,
                checked,
                &self.skill,
                stop,
            )
            .inspect_err(|e| {
                if !matches!(e, SimError::Cancelled) {
                    ctx.reject_fight(state, &req);
                }
            })
        };
        let changed = measure(profile, stop.clone())?;
        if profile == nominal {
            return Ok(changed);
        }
        let Some(base_stop) = self.remaining(ctx.catalog(), nominal)? else {
            return Ok(changed);
        };
        // When the two states have the same stopping rule, the changed
        // sample already captures its actual cost. Differing goals need
        // an additional paired draw to isolate an earlier shortfall.
        if stop == base_stop {
            return Ok(changed);
        }
        let base = measure(nominal, base_stop)?;
        Ok(checked.recommended_stock.with_prefix_cost(&base, &changed))
    }

    // A supply chain can change combat XP, unlocks, and the number of
    // items still needed. Recheck on the paid state, keeping these samples
    // separate from the independent route validation. No bank or progress
    // from the preflight can leak into the eventual execution.
    fn paid_demand(
        &self,
        ctx: &Context<'_>,
        path: &Path,
        seed: u64,
        order: &Stock,
    ) -> Result<Option<combat::CombatSupplyVector>> {
        if order
            .iter()
            .all(|(id, &n)| ctx.balance(&path.ledger.profile, id) >= n)
            || self
                .remaining(ctx.catalog(), &path.ledger.profile)?
                .is_none()
        {
            return Ok(None);
        }
        let (Some(ChainTarget::Combat(target)), Some(checked)) = (
            self.execution(),
            self.combat.as_deref().map(|o| &o.candidate),
        ) else {
            return Ok(None);
        };
        let mut paid = path.clone();
        ctx.procure(&mut paid, order, seed)?;
        ctx.refresh_statistics(&mut paid, &self.skill);
        let profile = &paid.ledger.profile;
        let Some(stop) = self.remaining(ctx.catalog(), profile)? else {
            return Ok(None);
        };
        let req = self.request(&target, ctx.req.deep, seed);
        combat::goal_demand(
            ctx.catalog(),
            profile,
            &req,
            ctx.token,
            checked,
            &self.skill,
            stop,
        )
        .map(Some)
        .inspect_err(|err| {
            if !matches!(err, SimError::Cancelled) {
                ctx.reject_fight(profile, &req);
            }
        })
    }

    pub(in crate::planner) fn check_fight(
        &mut self,
        ctx: &Context<'_>,
        path: &mut Path,
        seed: u64,
        planned_blocks: usize,
        prefixes: &mut [(u64, Path)],
    ) -> Result<()> {
        if !matches!(self.execution(), Some(ChainTarget::Combat(_))) {
            return Ok(());
        }
        inherit_progress(ctx.catalog(), &mut path.ledger.profile, &self.skill);
        ctx.refresh_statistics(path, &self.skill);
        let mut limit = self.remaining(ctx.catalog(), &path.ledger.profile)?;
        let measured: Vec<_> = prefixes
            .par_iter_mut()
            .map(|(base, prefix)| {
                let trial_seed = *base + prefix.ops.len() as u64;
                self.pilot_demand(ctx, prefix, &path.ledger.profile, trial_seed)
            })
            .collect();
        let mut minimum = combat::CombatSupplyVector::default();
        for demand in measured {
            minimum = minimum.max_union(&demand?);
        }
        for (_, prefix) in prefixes.iter() {
            if let Some(stop) = self.remaining(ctx.catalog(), &prefix.ledger.profile)? {
                match &mut limit {
                    Some(previous) => extend_limit(previous, &stop)?,
                    None => limit = Some(stop),
                }
            }
        }
        let Some(limit) = limit else { return Ok(()) };
        for _ in 0..4 {
            self.quote_fight(ctx, path, seed, planned_blocks, &limit, &minimum)?;
            let Some(checked) = self.combat.as_deref() else {
                return Ok(());
            };
            let stock = &checked.candidate.recommended_stock;
            let order = stock.order();
            let measured: Vec<_> = (0..=prefixes.len())
                .into_par_iter()
                .map(|i| {
                    if let Some((base, prefix)) = prefixes.get(i) {
                        self.paid_demand(ctx, prefix, *base + prefix.ops.len() as u64, &order)
                    } else {
                        self.paid_demand(ctx, path, seed, &order)
                    }
                })
                .collect();
            minimum = stock.clone();
            for demand in measured {
                if let Some(demand) = demand? {
                    minimum = minimum.max_union(&demand);
                }
            }
            if stock.covers(&minimum) {
                return Ok(());
            }
        }
        Err(invalid(format!(
            "{} needs a larger supply order after each preparation",
            self.label
        )))
    }

    fn quote_fight(
        &mut self,
        ctx: &Context<'_>,
        path: &Path,
        seed: u64,
        planned_blocks: usize,
        limit: &Stop,
        minimum: &combat::CombatSupplyVector,
    ) -> Result<()> {
        let Some(ChainTarget::Combat(target)) = self.execution() else {
            return Ok(());
        };
        ctx.check()?;
        let profile = &path.ledger.profile;
        let stop = limit.clone();
        let mut req = self.request(&target, ctx.req.deep, seed);
        // Give the order statistic at least one observation per tail
        // interval where the per-job trial cap permits it.
        req.trials = req.trials.max(planned_blocks.saturating_mul(20)).min(256);
        let store = &ctx.plans.fight_checks.0;
        let hash = hash_fight_check(planned_blocks, &self.skill, &stop, &req, profile);
        let previous = store.read().ok().and_then(|guard| {
            guard.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|q| {
                        q.blocks == planned_blocks
                            && q.skill == self.skill
                            && q.stop == stop
                            && q.req == req
                            && q.profile == *profile
                            && q.candidate.recommended_stock.covers(minimum)
                    })
                    .map(|q| q.candidate.clone())
            })
        });
        let mut choice = if let Some(previous) = previous {
            previous
        } else {
            let block = combat::plan_until(
                ctx.catalog(),
                profile,
                &req,
                ctx.token,
                Some((&self.skill, stop.clone(), minimum)),
                planned_blocks,
                |_, _| None,
            )?;
            let measured = block
                .candidates
                .into_iter()
                .next()
                .ok_or_else(|| invalid(format!("{} has no available setup", self.label)))?;
            let mut st = match store.write() {
                Ok(g) => g,
                Err(e) => {
                    let mut g = e.into_inner();
                    g.buckets.clear();
                    g.fifo.clear();
                    g.next_seq = 0;
                    store.clear_poison();
                    g
                }
            };
            while st.fifo.len() >= FIGHT_CHECKS_LIMIT {
                if let Some((old_hash, old_seq)) = st.fifo.pop_front()
                    && let Some(bucket) = st.buckets.get_mut(&old_hash)
                {
                    bucket.retain(|q| q.seq != old_seq);
                    if bucket.is_empty() {
                        st.buckets.remove(&old_hash);
                    }
                }
            }
            let seq = st.next_seq;
            st.next_seq = st.next_seq.wrapping_add(1);
            st.fifo.push_back((hash, seq));
            st.buckets.entry(hash).or_default().push(Quote {
                seq,
                profile: profile.clone(),
                req: req.clone(),
                stop,
                skill: self.skill.clone(),
                blocks: planned_blocks,
                candidate: measured.clone(),
            });
            measured
        };
        if !choice.feasible {
            ctx.reject_fight(profile, &req);
            return Err(invalid(format!(
                "{} failed the combat check. {}",
                self.label,
                choice.actionable_reasons.join(" ")
            )));
        }
        choice.label = self.label.clone();
        self.combat = Some(Box::new(Order {
            candidate: choice,
            limit: limit.clone(),
            seed,
            blocks: planned_blocks,
        }));
        Ok(())
    }
}

impl Context<'_> {
    fn reject_fight(&self, profile: &PlayerProfile, req: &combat::CombatBlockRequest) {
        let fight = crate::mastery::projections::Fight::new(
            profile,
            &req.target,
            req.loadout_override.as_ref(),
        );
        let mut failed = match self.plans.failed_fights.lock() {
            Ok(g) => g,
            Err(e) => {
                self.plans.failed_fights.clear_poison();
                e.into_inner()
            }
        };
        if !failed.contains(&fight) {
            failed.push(fight);
        }
    }

    pub(super) fn fight_task(
        &self,
        p: &mut Path,
        t: &Task,
        target: &CombatTarget,
        seed: u64,
    ) -> Result<()> {
        let Some(live) = t.remaining(self.catalog(), &p.ledger.profile)? else {
            return Ok(());
        };
        let order = t.combat.as_deref().ok_or_else(|| {
            invalid(format!(
                "{} needs an independently checked combat setup",
                t.label
            ))
        })?;
        let mut limit = order.limit.clone();
        extend_limit(&mut limit, &live)?;
        let mut adjusted;
        let checked = if limit == order.limit {
            &order.candidate
        } else {
            // At the check-in we know the progress already earned. Never
            // look ahead at this replay's fight or reroll after a failure.
            // A larger gap gets an independent block quote and real prep.
            adjusted = t.clone();
            let quote_seed = order.seed.wrapping_add(0x6368_6563_6b69_6e00);
            adjusted.quote_fight(
                self,
                p,
                quote_seed,
                order.blocks,
                &live,
                &order.candidate.recommended_stock,
            )?;
            p.conditions.insert(format!(
                "Before {}, check remaining progress. If earlier tasks earned less than planned, resize the supply order before starting. The estimate includes this extra prep when needed.", t.label
            ));
            &adjusted.combat.as_deref().unwrap().candidate
        };
        self.prepare_combat(p, checked, seed)?;
        self.refresh_statistics(p, &t.skill);
        let Some(stop) = t.remaining(self.catalog(), &p.ledger.profile)? else {
            return Ok(());
        };
        let req = t.request(target, self.req.deep, seed);
        let (step, increments, clears) = combat::replay_goal(
            self.catalog(),
            &p.ledger.profile,
            &req,
            self.token,
            checked,
            &t.skill,
            stop,
        )
        .inspect_err(|error| {
            if !matches!(error, SimError::Cancelled) {
                self.reject_fight(&p.ledger.profile, &req);
            }
        })?;
        let start = p.ledger.steps.len();
        if !p
            .ledger
            .apply_verified_combat(self.catalog(), target, step)?
        {
            return Err(invalid("Combat supplies unavailable after prep"));
        }
        let profile = &mut p.ledger.profile;
        ledger::credit_tasks(self.catalog(), profile, &increments);
        if let CombatTarget::SlayerMaster(id) = target {
            *profile
                .slayer_master_statistics
                .entry(COMPLETIONS.into())
                .or_default()
                .entry(id.clone())
                .or_default() += clears as f64;
            p.warnings.push(
                "Slayer starts with a new assignment and uses the profile’s task preferences."
                    .into(),
            );
        }
        self.refresh_statistics(p, &t.skill);
        p.phase(start, "Execute", t.label.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_covers_each_distinct_progress_gap_without_summing_alternatives() {
        let mut limit = Stop::MasteryTasks(vec![("first".into(), 4), ("second".into(), 12)]);
        let other = Stop::MasteryTasks(vec![
            ("second".into(), 9),
            ("first".into(), 5),
            ("third".into(), 10),
        ]);
        extend_limit(&mut limit, &other).unwrap();
        let expected = Stop::MasteryTasks(vec![
            ("first".into(), 5),
            ("second".into(), 12),
            ("third".into(), 10),
        ]);
        assert_eq!(limit, expected);
        extend_limit(&mut limit, &other).unwrap();
        assert_eq!(limit, expected);
        let logs = |quantity| Stop::TargetItemQty {
            item_id: "log".into(),
            quantity,
        };
        let mut limit = logs(134);
        extend_limit(&mut limit, &logs(151)).unwrap();
        extend_limit(&mut limit, &logs(120)).unwrap();
        assert_eq!(limit, logs(151));
        assert!(extend_limit(&mut limit, &Stop::DungeonClears(3)).is_err());
    }
}
