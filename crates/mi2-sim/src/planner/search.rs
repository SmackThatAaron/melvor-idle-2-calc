use super::*;
use crate::mastery::supplies::hunting_setups;
use crate::skills::{SkillSimConfig, StopCondition, simulate_skill_trial, standard_xp_for_level};
use mi2_data::acquisition::SourceKind;
use mi2_data::requirements::{MAX_LIVE_SKILL_LEVEL, RequirementStatus};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

pub(super) mod access;
#[cfg(test)]
mod guild_replays;
pub(super) mod next;
mod passive;
mod pens;
mod shop;

impl Context<'_> {
    pub(super) fn rank_purchase(&self, prefix: &Path, order: purchases::Purchase) -> Result<Path> {
        let mut path = prefix.rank_preview();
        for (skill, &level) in &order.levels {
            if path.ledger.profile.skill_level(skill) < level {
                if upgrades::excludes_training(self.catalog(), &self.req.excluded_skills, skill) {
                    return Err(invalid(format!("{} training is excluded", short(skill))));
                }
                path = self.open_skill(&path, skill)?;
            }
        }
        Search::default().prepare_unlock(self, &path, order.levels.clone(), Some(order), true)
    }

    // Rankings reflect immediate access. A funded plan can also prepare a
    // configured tool through an unlocked source before training starts.
    fn training_candidates(
        &self,
        profile: &PlayerProfile,
        skill: Option<&str>,
        include_locked: bool,
    ) -> Vec<crate::runner::RankingCandidate> {
        let thieving = skill.is_none_or(|id| id == "MelvorBase:Thieving");
        let mut rows = self.runner.enumerate_ranking_candidates(
            profile,
            skill,
            include_locked || thieving,
            false,
        );
        if thieving {
            for row in &mut rows {
                if let ChainTarget::SkillAction(SkillActionTarget::Thieving { recipe_id }) =
                    &row.target
                    && row
                        .requirement_status
                        .unmet()
                        .iter()
                        .any(|r| matches!(r.kind.as_str(), "ToolbeltItemEquipped" | "OrGroup"))
                {
                    row.requirement_status = crate::chain::access::thieving_training_status(
                        self.catalog(),
                        profile,
                        recipe_id,
                    );
                }
            }
            if !include_locked {
                rows.retain(|row| row.requirement_status.is_unlocked());
            }
        }
        rows
    }
}

#[derive(Default)]
struct Search {
    rejected: Vec<String>,
    evaluated: usize,
    combat: Vec<CombatBlockCandidate>,
    candidates: Vec<Path>,
    targets: Vec<ChainTarget>,
    // Reuse initial method openings as setup states for the gear/shop beam.
    openings: Vec<(Path, f64)>,
}

fn message(e: SimError) -> String {
    match e {
        SimError::InvalidTarget(s) => s,
        other => other.to_string(),
    }
}
pub(super) fn reason(status: &RequirementStatus) -> String {
    status
        .unmet()
        .iter()
        .map(|r| r.description.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}
fn plannable_gates(status: &RequirementStatus, profile: &PlayerProfile) -> bool {
    status.unmet().iter().all(|r| {
        matches!(r.kind.as_str(), "Level" | "ShopPurchase")
            || (r.kind == "QuestComplete"
                && r.target_id
                    .as_ref()
                    .is_some_and(|id| profile.claimable_quests.contains(id)))
    })
}
fn gate(status: &RequirementStatus, skill: &str) -> Option<u32> {
    status
        .unmet()
        .iter()
        .filter(|r| r.kind == "Level" && r.target_id.as_deref() == Some(skill))
        .filter_map(|r| r.required.map(|n| n.ceil() as u32))
        .max()
}
// Training this skill can only clear a checkpoint when every remaining
// prerequisite is one of its own levels. Other gates are planned separately.
fn reachable_level(status: &RequirementStatus, skill: &str) -> Option<u32> {
    if status
        .unmet()
        .iter()
        .any(|r| r.kind != "Level" || r.target_id.as_deref() != Some(skill))
    {
        return None;
    }
    gate(status, skill)
}

fn train_mode(skill: &str, level: u32) -> CalcMode {
    CalcMode::TargetLevel {
        skill_id: Some(skill.into()),
        target_level: level,
    }
}
fn op_target(op: &Op) -> Option<ChainTarget> {
    match op {
        Op::Earn(order) => Some(order.target.clone()),
        Op::Chain { target, .. } => Some(target.clone()),
        Op::Skill(b) => Some(ChainTarget::SkillAction(b.target.clone())),
        Op::Block { target, .. } => Some(ChainTarget::Combat(target.clone())),
        Op::Task(t) => t.execution(),
        _ => None,
    }
}
/// A random payout or earlier incidental progress may shorten a mastery
/// batch. Keep using the last funded method only until the next method's
/// level gate is met. Other requirements must still be satisfied normally.
fn cover_guild_level_gap(
    ctx: &Context<'_>,
    path: &mut Path,
    next: &supplies::Batch,
    seed: u64,
) -> Result<()> {
    let skill = next.target.skill_id();
    let catalog = ctx.catalog();
    let profile = &path.ledger.profile;
    let Some(mut prior) = path
        .ops
        .iter()
        .rev()
        .find_map(|op| match op {
            Op::Skill(b) if b.target.skill_id() == skill => Some(b),
            _ => None,
        })
        .filter(|b| b.target.target_id() != next.target.target_id())
        .cloned()
    else {
        return Ok(());
    };
    if next.done(catalog, profile) {
        return Ok(());
    }
    let (_, _, _, next_label, requirements) =
        crate::chain::skill_target_to_root_source(catalog, &next.target).map_err(invalid)?;
    let status = mi2_data::requirements::evaluate_requirements(&requirements, profile, catalog);
    let mut level = reachable_level(&status, skill);
    let mut safety_gate = false;
    if let SkillActionTarget::Thieving { recipe_id } = &next.target
        && let Some(recipe) = catalog.thieving_recipes.get(recipe_id)
        && let Goal::Mastery {
            min_thieving_success_chance,
            ..
        } = &ctx.req.goal
    {
        // A short rare-item order can unlock the next NPC before the
        // player can safely survive it. Check the actual stealth level.
        // The next paid order still has to obtain the proposed food.
        let mut equipped = next.setup.clone();
        if let Some(f) = &mut equipped.food {
            f.depletion_mode = mi2_data::profile::DepletionMode::Infinite;
        }
        let advice = crate::thieving_advisor::evaluate_thieving_advisory(
            catalog,
            profile,
            &equipped,
            recipe,
            min_thieving_success_chance.unwrap_or_default(),
        );
        let extra = if advice.lethal_oneshot_warning {
            advice.levels_needed_for_100
        } else {
            advice.levels_needed_for_threshold
        };
        if extra > 0 {
            let mut target = profile.skill_level(skill).saturating_add(extra);
            if let StopCondition::TargetLevel { target_level, .. } = next.stop {
                target = target.min(target_level);
            }
            if target <= mi2_data::requirements::MAX_LIVE_SKILL_LEVEL {
                level = Some(level.unwrap_or_default().max(target));
                safety_gate = true;
            }
        }
    }
    let Some(level) = level else {
        return Ok(());
    };
    let (_, _, _, previous_label, _) =
        crate::chain::skill_target_to_root_source(catalog, &prior.target).map_err(invalid)?;
    prior.stop = StopCondition::TargetLevel {
        skill_id: Some(skill.into()),
        target_level: level,
    };
    prior.item_statistic = None;
    prior.buffer = None;
    prior.guard_hours = None;
    prior.mastery = None;
    prior.label = format!("Continue {previous_label} to level {level} for {next_label}");
    prior.calibrate(ctx, profile)?;
    let action = Op::Gate {
        skill: skill.into(),
        level,
        required: true,
        actions: vec![Op::Skill(prior)],
    };
    ctx.advance(path, &action, seed)?;
    let reason = if safety_gate { "is safe" } else { "unlocks" };
    path.conditions.insert(format!(
        "If {} is below level {level}, continue {previous_label} until {next_label} {reason}. The estimate includes this extra training when needed.",
        short(skill)
    ));
    Ok(())
}

// Calibration prefixes and holdouts must follow the same recovery policy.
// Neither can spend incidental progress from the pilot.
fn replay_op(ctx: &Context<'_>, path: &mut Path, op: &Op, seed: u64) -> Result<()> {
    if matches!(ctx.req.goal, Goal::Mastery { .. })
        && let Op::Skill(next) = op
    {
        let after_ingredient = matches!(next.target, SkillActionTarget::Artisan { .. })
            && (matches!(path.ops.last(), Some(Op::PrepareIngredient(_)))
                || matches!(path.ops.last(), Some(Op::Skill(previous))
                    if previous.target == next.target
                        && matches!(previous.stop, StopCondition::TargetLevel { .. })
                        && matches!(next.stop, StopCondition::TargetLevel { .. })));
        cover_guild_level_gap(ctx, path, next, seed.wrapping_add(0x627269646765))?;
        // A rare drop can arrive many levels earlier than in the pilot.
        // An unlocked target may now need much more food. Size a new order
        // from the observed prefix only, before the paid RNG stream starts.
        if path.bulk_prep.is_none()
            && (after_ingredient
                || matches!(
                    next.target,
                    SkillActionTarget::Thieving { .. } | SkillActionTarget::Agility { .. }
                ))
            && !next.done(ctx.catalog(), &path.ledger.profile)
        {
            let mut current = next.clone();
            current.calibrate(ctx, &path.ledger.profile)?;
            if !after_ingredient
                && current.buffer.as_ref().map(|b| &b.recommended)
                    != next.buffer.as_ref().map(|b| &b.recommended)
            {
                path.conditions.insert(format!("Check food before {}. Earlier drops may change your level and how much you need. The estimate includes resupply.",next.label));
            }
            return ctx.advance(path, &Op::Skill(current), seed);
        }
    }
    if let Op::Task(task) = op {
        ctx.cover_guild_point_gap(path, task, seed.wrapping_add(0x6775696c64))?;
    }
    ctx.advance(path, op, seed)
}

pub(super) fn run_ops(ctx: &Context<'_>, prefix: &Path, ops: &[Op], seed: u64) -> Result<Path> {
    let mut path = prefix.clone();
    for op in ops {
        let seed = seed.wrapping_add(path.ops.len().saturating_sub(path.bulk_offset) as u64);
        replay_op(ctx, &mut path, op, seed)?;
    }
    if matches!(ctx.req.goal, Goal::Next {}) {
        path.ledger.check_next_window()?;
    }
    Ok(path)
}
/// Buying the order can spend the same coins used to skip and extend
/// Slayer tasks. Validate against the wallet at the start of the fight,
/// always paying for a revised order from the original prefix.
fn run_combat_order(
    ctx: &Context<'_>,
    prefix: &Path,
    config: &combat::CombatBlockRequest,
    candidate: &mut CombatBlockCandidate,
    hours: f64,
    price: impl Fn(&SkillLoadout, &combat::CombatSupplyVector) -> Option<f64>,
) -> Result<Path> {
    let profile = &prefix.ledger.profile;
    let currency = slayer_currency(ctx.catalog(), &config.target);
    let mut wallet = currency.map(|id| profile.owned_pool.currency(id));
    if let Some(id) = currency {
        let mut tried = BTreeSet::new();
        while candidate.feasible {
            ctx.check()?;
            let missing = &candidate.additional_stock;
            let after = if missing.prayer_points > 0 || !missing.items.is_empty() {
                let order = candidate.recommended_stock.order();
                let mut prep = prefix.clone();
                let seed = SEED.wrapping_add(prefix.ops.len() as u64);
                ctx.procure(&mut prep, &order, seed)?;
                prep.ledger.profile.owned_pool.currency(id)
            } else {
                profile.owned_pool.currency(id)
            };
            if wallet == Some(after) {
                break;
            }
            if !tried.insert(after) || tried.len() > 8 {
                return Err(invalid(
                    "Slayer fees and supplies kept changing. Bank the full order and retry.",
                ));
            }
            wallet = Some(after);
            let mut adjusted = profile.clone();
            adjusted.owned_pool.set_currency(id, after);
            let check = combat::CombatBlockRequest {
                duration_hours: Some(hours),
                loadout_override: Some(candidate.loadout.clone()),
                include_owned_alternatives: false,
                ..config.clone()
            };
            let plan = combat::plan_combat_block_with_pricing(
                ctx.catalog(),
                &adjusted,
                &check,
                ctx.token,
                &price,
            )?;
            let mut updated = plan
                .candidates
                .into_iter()
                .next()
                .ok_or_else(|| invalid("No combat setup after paying for Slayer supplies"))?;
            updated.label = candidate.label.clone();
            *candidate = updated;
        }
    }
    let op = Op::Block {
        candidate: Box::new(candidate.clone()),
        hours,
        target: config.target.clone(),
        slayer_wallet: wallet,
    };
    run_ops(ctx, prefix, &[op], SEED)
}

/// A checkpoint is an opportunity to change methods, not a forced stop.
/// Price the single longer order from the state before the first batch.
/// Keep the staged edge too: earlier training may unlock cheaper supplies.
fn extend_training(ctx: &Context<'_>, prefix: &Path, path: &Path, op: &Op) -> Option<Result<Path>> {
    let Op::Skill(next) = op else { return None };
    let StopCondition::TargetLevel {
        skill_id,
        target_level,
    } = &next.stop
    else {
        return None;
    };
    let tail = path.ops.get(prefix.ops.len()..)?;
    let split = tail.iter().rposition(|prior| {
        !matches!(prior, Op::Skill(b)
            if b.target == next.target && b.setup == next.setup
                && b.item_statistic.is_none() && b.guard_hours.is_none()
                && matches!(&b.stop, StopCondition::TargetLevel { skill_id: old, target_level: level }
                    if old == skill_id && level < target_level))
    }).map_or(0, |i| i + 1);
    if split == tail.len() {
        return None;
    }
    let mut merged = op.clone();
    if let Op::Skill(batch) = &mut merged {
        batch.buffer = None;
        if matches!(batch.target, SkillActionTarget::Hunting { .. }) {
            let mut base = match run_ops(ctx, prefix, &tail[..split], SEED) {
                Ok(p) => p,
                Err(err) => return Some(Err(err)),
            };
            if let Err(err) = batch.calibrate(ctx, &base.ledger.profile) {
                return Some(Err(err));
            }
            let seed = SEED.wrapping_add(base.ops.len().saturating_sub(base.bulk_offset) as u64);
            if let Err(err) = replay_op(ctx, &mut base, &merged, seed) {
                return Some(Err(err));
            }
            if matches!(ctx.req.goal, Goal::Next {})
                && let Err(err) = base.ledger.check_next_window()
            {
                return Some(Err(err));
            }
            return Some(Ok(base));
        }
    }
    let mut ops = tail[..split].to_vec();
    ops.push(merged);
    Some(run_ops(ctx, prefix, &ops, SEED))
}

fn method(
    target: ChainTarget,
    setup: Option<SkillLoadout>,
    label: String,
    skill: &str,
    level: u32,
    profile: &PlayerProfile,
) -> Op {
    let label = format!("{label} to {} {level}", short(skill));
    match target {
        ChainTarget::SkillAction(target) => Op::Skill(Box::new(supplies::Batch {
            setup: setup.unwrap_or_else(|| profile.loadout_for_skill(skill)),
            target,
            stop: StopCondition::TargetLevel {
                skill_id: Some(skill.into()),
                target_level: level,
            },
            label,
            buffer: None,
            item_statistic: None,
            mastery: None,
            guard_hours: None,
        })),
        other => Op::Chain {
            label,
            target: other,
            mode: train_mode(skill, level),
            source: None,
            loadout: setup.map(Box::new),
        },
    }
}
fn path_order(a: &Path, b: &Path) -> std::cmp::Ordering {
    time_key(a.cost())
        .total_cmp(&time_key(b.cost()))
        .then_with(|| a.ledger.manual_switches.cmp(&b.ledger.manual_switches))
}

impl Context<'_> {
    /// A guild search can be stuck before its first task when no usable
    /// trap or recipe exists yet. Reopen the search after earning prerequisites.
    pub(super) fn unlock_guild_inputs(
        &self,
        path: &Path,
        blocked: &BTreeSet<Vec<String>>,
    ) -> Result<Option<Path>> {
        let mut best: Option<Path> = None;
        for group in blocked.iter().take(if self.req.deep { 6 } else { 2 }) {
            // A recipe can look unlocked while one of its inputs is still
            // gated. Establish a real supply route with a small, paid order
            // before falling back to training a single gate in isolation.
            let needs = group
                .iter()
                .filter(|id| self.catalog().items.contains_key(*id))
                .map(|id| {
                    (
                        id.clone(),
                        self.balance(&path.ledger.profile, id).saturating_add(1),
                    )
                })
                .collect::<Stock>();
            if !needs.is_empty() {
                let op = Op::BulkRaw {
                    items: needs.keys().cloned().collect(),
                    target: needs,
                };
                match run_ops(self, path, &[op], SEED) {
                    Ok(p) if p.ledger.steps.len() > path.ledger.steps.len() => {
                        if best.as_ref().is_none_or(|b| p.cost() < b.cost()) {
                            best = Some(p);
                        }
                        continue;
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    _ => {}
                }
            }
            let mut trial = path.clone();
            for id in group {
                self.check()?;
                let mut sources = self
                    .catalog()
                    .acquisition_index
                    .planning_sources_for_item(id, &trial.ledger.profile);
                sources.retain(|s| self.source_permitted(&trial, &s.source_id));
                if sources
                    .iter()
                    .any(|s| !matches!(s.kind, SourceKind::UseBankStock) && s.status.is_unlocked())
                {
                    continue;
                }
                let Some(source) = sources
                    .iter()
                    .filter(|s| {
                        !matches!(s.kind, SourceKind::UseBankStock)
                            && !s.status.is_unlocked()
                            && plannable_gates(&s.status, &trial.ledger.profile)
                    })
                    .min_by_key(|s| {
                        s.status
                            .unmet()
                            .iter()
                            .filter_map(|r| r.required.map(|v| v as u32))
                            .sum::<u32>()
                    })
                else {
                    continue;
                };
                let trained =
                    Search::default().train_gates(self, &trial, &source.status, true, None);
                match trained {
                    Ok(p) => trial = p,
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => continue,
                }
            }
            if trial.ops.len() > path.ops.len()
                && best.as_ref().is_none_or(|b| trial.cost() < b.cost())
            {
                best = Some(trial);
            }
        }
        Ok(best)
    }
    fn recipe_inputs(
        &self,
        source: &mi2_data::acquisition::CandidateSource,
        count: u64,
    ) -> Result<Stock> {
        let costs = crate::chain::source_direct_costs(self.catalog(), &source.kind);
        let (mut inputs, _) = purchases::quantities(&costs.items, &costs.currencies)?;
        let yield_per_action = source.expected_quantity_per_action.unwrap_or(1.);
        if inputs.is_empty() || !yield_per_action.is_finite() || yield_per_action <= 0. {
            return Err(invalid("No actionable recipe inputs"));
        }
        let actions = (count as f64 / yield_per_action).ceil() as u64;
        for qty in inputs.values_mut() {
            *qty = qty
                .checked_mul(actions)
                .ok_or_else(|| invalid("Recipe input overflow"))?;
        }
        Ok(inputs)
    }

    fn prepare_recipe(
        &self,
        prefix: &Path,
        source: &mi2_data::acquisition::CandidateSource,
        target: &ChainTarget,
        count: u64,
        seed: u64,
    ) -> Result<Path> {
        let need = count.saturating_sub(self.balance(&prefix.ledger.profile, target_key(target)));
        if need == 0 {
            return Ok(prefix.clone());
        }
        let inputs = self.recipe_inputs(source, need)?;
        if inputs
            .iter()
            .all(|(id, n)| self.balance(&prefix.ledger.profile, id) >= *n)
        {
            return Err(invalid("Recipe ingredients already available"));
        }
        let mut trial = prefix.clone();
        self.procure(&mut trial, &inputs, seed.wrapping_add(0x696e707574))?;
        let remaining =
            count.saturating_sub(self.balance(&trial.ledger.profile, target_key(target)));
        if remaining > 0 {
            self.chain(
                &mut trial,
                target,
                &CalcMode::TargetQuantity(remaining),
                Some(&source.source_id),
                None,
                seed,
            )?;
        }
        Ok(trial)
    }

    fn finish_supply(
        &self,
        path: &mut Path,
        source: &mi2_data::acquisition::CandidateSource,
        target: &ChainTarget,
        count: u64,
        seed: u64,
    ) -> Result<()> {
        let remaining =
            count.saturating_sub(self.balance(&path.ledger.profile, target_key(target)));
        if remaining == 0 {
            return Ok(());
        }
        if matches!(
            source.kind,
            SourceKind::Recipe { .. } | SourceKind::ShopPurchase { .. }
        ) && self.recipe_inputs(source, remaining).is_ok_and(|inputs| {
            inputs
                .iter()
                .any(|(id, qty)| self.balance(&path.ledger.profile, id) < *qty)
        }) {
            *path = self.prepare_recipe(path, source, target, count, seed)?;
            Ok(())
        } else {
            self.chain(
                path,
                target,
                &CalcMode::TargetQuantity(remaining),
                Some(&source.source_id),
                None,
                seed,
            )
        }
    }

    /// Resolve a locked mandatory supply using the same training search as a
    /// level goal. Keep the unlock on the timeline inside this prep phase.
    pub(super) fn supply_chain(
        &self,
        p: &mut Path,
        target: &ChainTarget,
        count: u64,
        seed: u64,
    ) -> Result<()> {
        let mode = CalcMode::TargetQuantity(count);
        let id = target_key(target);

        let catalog = self.catalog();
        let index = &catalog.acquisition_index;
        let profile = &p.ledger.profile;
        let mut sources = match target {
            ChainTarget::Item { .. } => index.planning_sources_for_item(id, profile),
            ChainTarget::Currency { .. } => index.sources_for_currency(id, profile, true),
            _ => return self.chain(p, target, &mode, None, None, seed),
        };
        sources.retain(|source| self.source_permitted(p, &source.source_id));
        // Count outstanding supplies, excluding shop and training cycle guards.
        if p.acquiring.contains(id)
            || p.acquiring
                .iter()
                .filter(|key| {
                    catalog.items.contains_key(*key) || catalog.currencies.contains_key(*key)
                })
                .count()
                >= 4
        {
            return Err(invalid(format!(
                "Could not resolve the prerequisites for {}",
                short(id)
            )));
        }
        // The chain can fund GP through sales absent from the acquisition index.
        let open = matches!(target, ChainTarget::Currency { .. })
            || sources
                .iter()
                .any(|s| !matches!(s.kind, SourceKind::UseBankStock) && s.status.is_unlocked());
        if matches!(self.req.goal, Goal::Next {}) {
            return if open {
                self.chain(p, target, &mode, None, None, seed)
            } else {
                Err(invalid(format!("No unlocked source for {}", short(id))))
            };
        }
        let recipes = sources
            .iter()
            .filter(|s| {
                s.status.is_unlocked()
                    && matches!(
                        s.kind,
                        SourceKind::Recipe { .. } | SourceKind::ShopPurchase { .. }
                    )
                    && profile
                        .preferred_sources
                        .get(id)
                        .is_none_or(|pin| pin == &s.source_id)
            })
            .cloned()
            .collect::<Vec<_>>();
        if self.plans.screen_supplies
            && !recipes.is_empty()
            && let Some(selected) =
                guide::matrix::ammo_source(catalog, profile, id, &self.plans.probes.excluded_skills)
            && let Some(recipe) = recipes.iter().find(|s| s.source_id == selected)
        {
            let mut prepared = p.clone();
            prepared.acquiring.insert(id.to_owned());
            self.finish_supply(&mut prepared, recipe, target, count, seed)?;
            prepared.acquiring.remove(id);
            *p = prepared;
            return Ok(());
        }
        let safe_gather = |s: &mi2_data::acquisition::CandidateSource| {
            matches!(s.kind, SourceKind::Gathering { .. })
                && !crate::chain::can_take_damage(&s.kind)
                && !s.status.is_unlocked()
                && s.status.unmet().iter().all(|r| {
                    r.kind == "Level"
                        && r.required
                            .zip(r.current)
                            .is_some_and(|(goal, now)| goal - now <= 5.)
                })
        };
        let nearby = |item: &str, choices: &[mi2_data::acquisition::CandidateSource]| {
            !profile.preferred_sources.contains_key(item)
                && choices.iter().any(safe_gather)
                && choices
                    .iter()
                    .filter(|s| s.status.is_unlocked())
                    .all(|s| match &s.kind {
                        SourceKind::UseBankStock | SourceKind::Openable { .. } => true,
                        kind => crate::chain::can_take_damage(kind),
                    })
        };
        let screen =
            self.plans.screen_supplies && open && matches!(target, ChainTarget::Item { .. });
        let try_gathering = screen && nearby(id, &sources);
        // An open parent recipe can otherwise hide the same choice one
        // level down, e.g. cutting gems from incidental geodes instead of
        // opening the vein. Let the ingredient planner make that decision.
        let prepare_inputs = screen
            && recipes.iter().any(|recipe| {
                let actions = (count as f64 / recipe.expected_quantity_per_action.unwrap_or(1.))
                    .ceil() as u64;
                crate::chain::source_direct_costs(catalog, &recipe.kind)
                    .items
                    .iter()
                    .any(|cost| {
                        if self.balance(profile, &cost.item_id)
                            >= (cost.quantity.max(0) as u64).saturating_mul(actions)
                        {
                            return false;
                        }
                        let mut options = index.planning_sources_for_item(&cost.item_id, profile);
                        options.retain(|s| self.source_permitted(p, &s.source_id));
                        nearby(&cost.item_id, &options)
                    })
            });
        // An openable can win the quote on the expected yield of banked
        // packs. If those rolls fall short, reprice only the remainder from
        // the updated bank instead of committing to gathering more packs.
        let gather_open = screen
            && !profile.preferred_sources.contains_key(id)
            && sources.iter().any(|s| {
                s.status.is_unlocked()
                    && matches!(s.kind, SourceKind::Gathering { .. })
                    && !crate::chain::can_take_damage(&s.kind)
            });
        // A direct chain requests additional output. The unlock and
        // recipe helpers instead compare the original order to the bank.
        let mut remaining = count;
        if try_gathering || gather_open {
            // A fallback may roll the same container again.
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed ^ 0x7061636b73);
            for s in sources.iter().filter(|s| s.status.is_unlocked()) {
                let SourceKind::Openable { container_item_id } = &s.kind else {
                    continue;
                };
                let here = &p.ledger.profile;
                let stock = self.balance(here, container_item_id);
                if stock == 0
                    || container_item_id == id
                    || here
                        .preferred_sources
                        .get(container_item_id)
                        .is_some_and(|pin| pin != "bank_stock")
                    || (!try_gathering
                        && !s.expected_quantity_per_action.is_some_and(|rate| {
                            rate.is_finite() && stock as f64 * rate >= remaining as f64
                        }))
                {
                    continue;
                }
                let Some(packs) = catalog
                    .items
                    .get(container_item_id)
                    .and_then(|i| i.capabilities.openable.as_ref())
                else {
                    continue;
                };
                let (opened, outputs) = crate::chain::open_from_stock(
                    packs, id, remaining, stock, self.token, &mut rng,
                )
                .ok_or(SimError::Cancelled)?;
                if opened == 0 {
                    continue;
                }
                let made = outputs.get(id).copied().unwrap_or_default();
                let step = TimedStep {
                    activity_id: s.source_id.clone(),
                    label: s.label.clone(),
                    actions: opened,
                    inputs: BTreeMap::from([(container_item_id.clone(), opened)]),
                    outputs,
                    complete: true,
                    ..Default::default()
                };
                if !p.ledger.apply_timed(catalog, step)? {
                    return Err(invalid(format!("Could not pay for {}", s.label)));
                }
                remaining = remaining.saturating_sub(made);
                if remaining == 0 {
                    return Ok(());
                }
            }
        }
        let mode = CalcMode::TargetQuantity(remaining);
        let profile = &p.ledger.profile;
        let mut locked = sources
            .into_iter()
            .filter(|s| {
                !matches!(s.kind, SourceKind::UseBankStock)
                    && !s.status.is_unlocked()
                    && profile
                        .preferred_sources
                        .get(id)
                        .is_none_or(|pin| pin == &s.source_id)
                    && (plannable_gates(&s.status, profile) || self.locked_producer(p, s).is_some())
            })
            .collect::<Vec<_>>();
        if recipes.is_empty()
            && (locked.is_empty() || (open && p.ledger.profile.preferred_sources.contains_key(id)))
        {
            return self.chain(p, target, &mode, None, None, seed);
        }
        // A nominal drop is not necessarily a practical source. When
        // none of the visible producers is safe, price a nearby gathering
        // unlock before committing to self-fed combat for the whole order.
        // The training and the actual delivery are still both paid.
        if open && !try_gathering && !prepare_inputs {
            // A failed acquisition may have prepared food or other inputs
            // before discovering a locked ingredient. These belong to the
            // discarded order. Never seed the fallback with its side effects.
            // A paid target attempt, death or lethal risk cannot be rerolled.
            let mut trial = p.clone();
            let start = trial.ledger.steps.len();
            match self.chain(&mut trial, target, &mode, None, None, seed) {
                Ok(()) => {
                    *p = trial;
                    return Ok(());
                }
                Err(SimError::InvalidTarget(_))
                    if trial.ledger.steps[start..].iter().all(|s| {
                        s.step.complete
                            && !s.step.outputs.contains_key(id)
                            && !s.step.currencies_gained.contains_key(id)
                    }) => {}
                outcome => return outcome,
            }
        }
        // An unlocked combat zone says nothing about safe killability.
        // Do not let multiple lethal drops crowd a gatherer out of the search.
        locked.sort_by_key(|s| {
            (
                try_gathering && !safe_gather(s),
                crate::chain::can_take_damage(&s.kind),
                s.status
                    .unmet()
                    .iter()
                    .filter_map(|r| r.required.map(|v| v as u32))
                    .fold(0_u32, u32::saturating_add),
            )
        });
        let mut why = locked.first().map_or_else(
            || format!("Could not fund {}", short(id)),
            |s| format!("{} requires {}", short(id), reason(&s.status)),
        );
        let mut start = p.clone();
        start.acquiring.insert(id.to_owned());
        let required = start.optional_depth == 0;
        let mut best: Option<Path> = None;
        let mut source = None;
        // An unlocked recipe may still depend on a locked producer. Fund a
        // measured batch of its inputs, including any mandatory level gates,
        // before resorting to higher-level alternative sources.
        for recipe in recipes {
            self.check()?;
            let result = self.prepare_recipe(&start, &recipe, target, count, SEED);
            match result {
                Ok(candidate) => {
                    if best.as_ref().is_none_or(|b| candidate.cost() < b.cost()) {
                        source = Some((recipe, true));
                        best = Some(candidate);
                    }
                }
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(e) => why = message(e),
            }
        }
        if best.is_some() || profile.preferred_sources.contains_key(id) && open {
            locked.clear();
        }
        for (i, option) in locked.into_iter().enumerate() {
            if try_gathering && !safe_gather(&option) && best.is_some() {
                break;
            }
            if best.is_some()
                && (i >= if self.req.deep { 4 } else { 2 }
                    || crate::chain::can_take_damage(&option.kind))
            {
                break;
            }
            self.check()?;
            let mut acquired = match self.open_source(&start, id, &option, required) {
                Ok(trained) => trained,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(err) => {
                    why = format!(
                        "{} requires {} ({})",
                        short(id),
                        reason(&option.status),
                        message(err)
                    );
                    continue;
                }
            };
            // Opening the producer may expose another locked ingredient.
            // Price and repeat that bill after paying the producer's own gate.
            match self.finish_supply(&mut acquired, &option, target, count, SEED) {
                Ok(()) => (),
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(e) => {
                    why = message(e);
                    continue;
                }
            }
            if !required && acquired.current_setup_hours() > self.req.setup_hours + 1e-9 {
                why = format!("{} exceeds the setup budget", short(id));
                continue;
            }
            if best.as_ref().is_none_or(|old| acquired.cost() < old.cost()) {
                source = Some((option, false));
                best = Some(acquired);
            }
        }
        if (try_gathering || prepare_inputs) && best.is_none() {
            return self.chain(p, target, &mode, None, None, seed);
        }
        let pilot = best.ok_or_else(|| invalid(why))?;
        // Choose on independent pilots. The live draw must fund the same
        // prerequisite sequence and may have a different residual order.

        let mut funded = if seed == SEED {
            pilot
        } else if let Some((chosen, recipe)) = source {
            if recipe {
                self.prepare_recipe(&start, &chosen, target, count, seed)?
            } else {
                let mut paid = run_ops(
                    self,
                    &start,
                    &pilot.ops[start.ops.len()..],
                    seed.wrapping_add(0x67617465),
                )?;
                self.finish_supply(&mut paid, &chosen, target, count, seed)?;
                paid
            }
        } else {
            return Err(invalid("Missing supply source"));
        };
        funded.acquiring.remove(id);
        funded.phases.truncate(p.phases.len());
        funded.ops.truncate(p.ops.len());
        funded.op_step_starts.truncate(p.op_step_starts.len());
        *p = funded;
        Ok(())
    }
}

impl Search {
    fn reject(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        if self.rejected.len() < 64 && !self.rejected.contains(&reason) {
            self.rejected.push(reason);
        }
    }
    fn track(&mut self, target: ChainTarget) {
        if self.targets.len() < 16 && !self.targets.contains(&target) {
            self.targets.push(target);
        }
    }
    fn merge(&mut self, other: Search) {
        self.evaluated += other.evaluated;
        for r in other.rejected {
            self.reject(r);
        }
        self.combat.extend(other.combat);
        self.candidates.extend(other.candidates);
        for t in other.targets {
            self.track(t);
        }
        self.openings.extend(other.openings);
    }
    fn take(&mut self, result: Result<Path>) -> Result<Option<Path>> {
        self.evaluated += 1;
        match result {
            Ok(p) => Ok(Some(p)),
            Err(SimError::Cancelled) => Err(SimError::Cancelled),
            Err(e) => {
                self.reject(message(e));
                Ok(None)
            }
        }
    }
    // Resolve level gates using the very same method search as a standalone
    // goal. Record the work as an edge so every finalist must earn it again.
    fn train_gates(
        &mut self,
        ctx: &Context<'_>,
        prefix: &Path,
        status: &RequirementStatus,
        required: bool,
        except: Option<&str>,
    ) -> Result<Path> {
        let required = required && prefix.optional_depth == 0;
        // A claim can both clear the gate and supply a subsequent purchase.
        // Replay it before pricing either training or the shop order.
        let mut claimed = None;
        for gate in status.unmet().iter().filter(|r| r.kind == "QuestComplete") {
            let id = gate
                .target_id
                .as_ref()
                .ok_or_else(|| invalid(&gate.description))?;
            let path = claimed.get_or_insert_with(|| prefix.clone());
            ctx.advance(path, &Op::Claim(id.clone()), SEED)?;
        }
        let prefix = claimed.as_ref().unwrap_or(prefix);
        let purchases = purchases::for_gates_options(
            ctx.catalog(),
            &prefix.ledger.profile,
            status,
            required,
            ctx.req.max_upgrades.saturating_sub(prefix.upgrade_count()),
        )?;
        let mut levels = BTreeMap::<String, u32>::new();
        for unmet in status.unmet() {
            if unmet.kind == "Level"
                && let (Some(id), Some(value)) = (&unmet.target_id, unmet.required)
                && Some(id.as_str()) != except
            {
                let current = levels.entry(id.clone()).or_default();
                *current = (*current).max(value.ceil() as u32);
            }
        }
        if purchases.is_empty() {
            if levels.is_empty() {
                return claimed.ok_or_else(|| invalid(reason(status)));
            }
            return self.prepare_unlock(ctx, prefix, levels, None, required);
        }
        // The lowest nominal prerequisite can be excluded or more expensive
        // than a checkpoint already on the way to the requested skill level.
        let mut best: Option<Path> = None;
        let mut failure = None;
        for purchase in purchases {
            ctx.check()?;
            let mut goals = levels.clone();
            for (skill, level) in &purchase.levels {
                let entry = goals.entry(skill.clone()).or_default();
                *entry = (*entry).max(*level);
            }
            match self.prepare_unlock(ctx, prefix, goals, Some(purchase), required) {
                Ok(path) => {
                    if best
                        .as_ref()
                        .is_none_or(|prior| path_order(&path, prior).is_lt())
                    {
                        best = Some(path);
                    }
                }
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(err) => failure = Some(err),
            }
        }
        best.ok_or_else(|| failure.unwrap_or_else(|| invalid(reason(status))))
    }

    fn prepare_unlock(
        &mut self,
        ctx: &Context<'_>,
        prefix: &Path,
        levels: BTreeMap<String, u32>,
        purchase: Option<purchases::Purchase>,
        required: bool,
    ) -> Result<Path> {
        let required = required && prefix.optional_depth == 0;
        let mut path = prefix.clone();
        if let Some(order) = &purchase {
            order.claim_pending(ctx, &mut path)?;
        }
        let purchase_reserved: Vec<String> = if !required {
            purchase
                .as_ref()
                .map(|order| {
                    order
                        .unowned_keys(&path.ledger.profile)
                        .into_iter()
                        .filter(|k| path.reserved_upgrades.insert(k.clone()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for (skill, level) in levels {
            if path.ledger.profile.skill_level(&skill) >= level {
                continue;
            }
            // Training to a checkpoint on the requested path is useful XP.
            // Only additional skills are charged to the optional prep budget.
            let required = required
                || matches!(&ctx.req.goal, Goal::Level{skill_id,level:goal,..} if skill_id==&skill && level<=*goal);
            if !required
                && (upgrades::excludes_training(ctx.catalog(), &ctx.req.excluded_skills, &skill)
                    || path.upgrade_count() >= ctx.req.max_upgrades
                    || path.current_setup_hours() > ctx.req.setup_hours + 1e-9)
            {
                return Err(invalid(format!(
                    "Optional {} training is outside your limits",
                    short(&skill)
                )));
            }
            if upgrades::excludes_training(ctx.catalog(), &ctx.plans.probes.excluded_skills, &skill)
            {
                return Err(invalid(format!(
                    "Prerequisite {} is excluded",
                    short(&skill)
                )));
            }
            let key = format!("train:{skill}:{level}");
            if !path.acquiring.insert(key.clone()) {
                return Err(invalid(format!(
                    "Circular level prerequisite for {}",
                    short(&skill)
                )));
            }
            let mut inner = Search::default();
            // A checkpoint on the requested skill is still part of that
            // training goal. Keep an available pin through intermediate shop
            // preparation. If this is what unlocks the pin, use a starter.
            let pin = match &ctx.req.goal {
                Goal::Level {
                    skill_id,
                    pin: Some(pin),
                    ..
                } if skill_id == &skill => ctx
                    .training_candidates(&path.ledger.profile, Some(&skill), false)
                    .iter()
                    .any(|m| target_key(&m.target) == target_key(pin))
                    .then_some(pin),
                _ => None,
            };
            let level_result = path.during_setup(!required, path.ready(), [key.clone()], |path| {
                inner.levels(ctx, path, &skill, level, pin)
            });
            path.acquiring.remove(&key);
            level_result?;
            self.evaluated += inner.evaluated;
            let best = inner
                .candidates
                .into_iter()
                .min_by(path_order)
                .ok_or_else(|| {
                    invalid(format!(
                        "Could not train {} to level {level}{}",
                        short(&skill),
                        inner
                            .rejected
                            .first()
                            .map(|why| format!(" ({why})"))
                            .unwrap_or_default()
                    ))
                })?;
            // The pilot has already paid for this training, including
            // its supplies. Do not calibrate dozens of full-length orders
            // for a proposal which is already outside the setup window.
            // The return to the next check-in is outside the paid setup
            // once the final action has finished.
            let best = best.checked_rank_setup()?;
            let mut actions = best
                .ops
                .into_iter()
                .skip(path.ops.len())
                .collect::<Vec<_>>();
            if !path.ledger.profile.afk_schedule.is_continuous()
                || matches!(ctx.req.goal, Goal::Mastery { .. } | Goal::Guide { .. })
            {
                let mut preview = path.clone();
                if !required {
                    if preview.optional_depth == 0 {
                        preview.optional_start = Some(preview.ready());
                    }
                    preview.optional_depth += 1;
                    preview.reserved_upgrades.insert(key);
                }
                let seed = SEED.wrapping_add(path.ops.len() as u64);
                let actions_len = actions.len();
                for (i, action) in actions.iter_mut().enumerate() {
                    if let Op::Skill(b) = action {
                        b.calibrate(ctx, &preview.ledger.profile)?;
                    }
                    // Price later actions against the same paid pilot prefix
                    // as the actual Gate. Do not add a second random veto.
                    if i + 1 < actions_len {
                        ctx.advance(&mut preview, action, seed.wrapping_add(i as u64))?;
                    }
                }
            }
            let op = Op::Gate {
                skill,
                level,
                required,
                actions,
            };
            let seed = SEED + path.ops.len() as u64;
            ctx.advance(&mut path, &op, seed)?;
            path = path.checked_rank_setup()?;
        }
        for k in purchase_reserved {
            path.reserved_upgrades.remove(&k);
        }
        if let Some(order) = purchase {
            let seed = SEED + path.ops.len() as u64;
            ctx.advance(&mut path, &Op::Purchase(Box::new(order)), seed)?;
        }
        path.checked_rank_setup()
    }
    fn items(
        &mut self,
        ctx: &Context<'_>,
        prefix: &Path,
        id: &str,
        n: u64,
        final_bank: bool,
    ) -> Result<()> {
        if !ctx.catalog().items.contains_key(id) || n == 0 {
            return Err(invalid("Select a valid item and a positive quantity"));
        }
        let profile = &prefix.ledger.profile;
        let target = ChainTarget::Item { item_id: id.into() };
        self.track(target.clone());
        let count = if final_bank {
            n.saturating_sub(profile.owned_pool.bank_quantity(id))
        } else {
            n
        };
        if count == 0 {
            self.candidates.push(prefix.clone());
            return Ok(());
        }
        let prior_count = self.candidates.len();
        let mut gates = vec![];
        let mut choices = vec![(None, ctx.catalog().items[id].display_name.clone())];
        for s in ctx
            .catalog()
            .acquisition_index
            .planning_sources_for_item(id, profile)
        {
            if matches!(s.kind, SourceKind::UseBankStock) {
                continue;
            }
            if !s.status.is_unlocked() {
                self.reject(format!("{} needs {}", s.label, reason(&s.status)));
                if plannable_gates(&s.status, profile) {
                    gates.push(s);
                }
                continue;
            }
            choices.push((Some(s.source_id), s.label));
        }
        let limit = if ctx.req.deep { 16 } else { 3 };
        let choices: Vec<_> = choices.into_iter().take(limit).collect();
        let choice_results: Vec<_> = choices
            .into_par_iter()
            .map(|(source, label)| {
                let op = Op::Chain {
                    label: format!("{label} ×{count}"),
                    target: target.clone(),
                    mode: CalcMode::TargetQuantity(count),
                    source,
                    loadout: None,
                };
                run_ops(ctx, prefix, &[op], SEED)
            })
            .collect();
        for res in choice_results {
            if let Some(p) = self.take(res)? {
                if final_bank && p.ledger.profile.owned_pool.bank_quantity(id) < n {
                    self.reject("Crafting spent some of the final stock");
                    continue;
                }
                if !self.candidates[prior_count..].iter().any(|a| {
                    a.ops.len() == p.ops.len()
                        && a.ledger
                            .steps
                            .iter()
                            .map(|s| (&s.step.activity_id, &s.step.setup_key))
                            .eq(p
                                .ledger
                                .steps
                                .iter()
                                .map(|s| (&s.step.activity_id, &s.step.setup_key)))
                }) {
                    self.candidates.push(p);
                }
            }
        }
        let required = self.candidates.len() == prior_count;
        if required
            || (ctx.req.deep
                && prefix.ops.is_empty()
                && prefix.upgrade_count() < ctx.req.max_upgrades)
        {
            // Try currently affordable gates before long training detours.
            // Source IDs are only tie-breakers, not a reason to train instead of buying.
            gates.sort_by_key(|s| {
                s.status
                    .unmet()
                    .iter()
                    .map(|m| {
                        if m.kind == "Level" {
                            m.required
                                .zip(m.current)
                                .map_or(1, |(n, v)| (n - v).max(1.) as u64)
                        } else {
                            0
                        }
                    })
                    .sum::<u64>()
            });
            for source in gates.into_iter().take(if ctx.req.deep { 6 } else { 3 }) {
                let gate = self.train_gates(ctx, prefix, &source.status, required, None);
                let Some(trained) = self.take(gate)? else {
                    continue;
                };
                if !ctx
                    .catalog()
                    .acquisition_index
                    .sources_for_item(id, &trained.ledger.profile, false)
                    .iter()
                    .any(|s| s.source_id == source.source_id)
                {
                    continue;
                }
                let count = if final_bank {
                    n.saturating_sub(trained.ledger.profile.owned_pool.bank_quantity(id))
                } else {
                    count
                };
                if count == 0 {
                    self.candidates.push(trained);
                    continue;
                }
                let op = Op::Chain {
                    label: format!("{} ×{count}", source.label),
                    target: target.clone(),
                    mode: CalcMode::TargetQuantity(count),
                    source: Some(source.source_id),
                    loadout: None,
                };
                if let Some(p) = self.take(run_ops(ctx, &trained, &[op], SEED))? {
                    if final_bank && p.ledger.profile.owned_pool.bank_quantity(id) < n {
                        continue;
                    }
                    self.candidates.push(p);
                    if !ctx.req.deep {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
    fn gear_unlocks(
        ctx: &Context<'_>,
        path: &Path,
        skill: &str,
        goal: u32,
        targets: &[ChainTarget],
    ) -> BTreeMap<u32, Vec<upgrades::UpgradeSetup>> {
        use mi2_data::requirements::{RequirementKind, requirements_met};
        use upgrades::{UpgradeSetup, UpgradeSlot};

        let catalog = ctx.catalog();
        let profile = &path.ledger.profile;
        let current = profile.skill_level(skill);
        let mut probe = path.clone();
        probe.ledger.profile.set_skill_level(skill, goal - 1);
        let mut unlocks = BTreeMap::<u32, Vec<UpgradeSetup>>::new();
        for c in upgrades_for(ctx, &probe, targets) {
            let UpgradeSetup::Gear { item_id, slot, .. } = &c.setup else {
                continue;
            };
            let caps = &catalog.items[item_id].capabilities;
            let (item, slot) = match slot {
                UpgradeSlot::Equipment(id) => (
                    &caps.equipment.as_ref().unwrap().requirements,
                    &catalog.equipment_slots[id].unlock_requirements,
                ),
                UpgradeSlot::Toolbelt(id) | UpgradeSlot::Potion(id) => (
                    &caps.toolbelt.as_ref().unwrap().requirements,
                    &catalog.toolbelt_slots[id].unlock_requirements,
                ),
                UpgradeSlot::Food => continue,
            };
            let eligible = |p: &PlayerProfile| {
                requirements_met(item, p, catalog) && requirements_met(slot, p, catalog)
            };
            if eligible(profile) {
                continue;
            }
            // Check complete requirement groups, including alternatives.
            let levels = item.iter().chain(slot).filter_map(|r| match &r.kind {
                RequirementKind::Level { skill_id, level }
                    if skill_id == skill && current < *level && *level < goal =>
                {
                    Some(*level)
                }
                _ => None,
            });
            if let Some(level) = levels
                .filter(|level| {
                    probe.ledger.profile.set_skill_level(skill, *level);
                    eligible(&probe.ledger.profile)
                })
                .min()
            {
                unlocks.entry(level).or_default().push(c.setup);
            }
        }
        unlocks
    }

    fn levels(
        &mut self,
        ctx: &Context<'_>,
        prefix: &Path,
        skill: &str,
        goal: u32,
        pin: Option<&ChainTarget>,
    ) -> Result<()> {
        let catalog = ctx.catalog();
        if !(1..=MAX_LIVE_SKILL_LEVEL).contains(&goal) || !catalog.skills.contains_key(skill) {
            return Err(invalid("Choose a live skill and valid target level"));
        }
        if prefix.ledger.profile.skill_level(skill) >= goal {
            self.candidates.push(prefix.clone());
            return Ok(());
        }
        let prepared;
        let prefix = if crate::mastery::locked_skill(catalog, &prefix.ledger.profile, skill)
            .is_some()
            || skill == "MelvorBase:Farming"
        {
            prepared = ctx.open_training(prefix, skill)?;
            if prepared.ledger.profile.skill_level(skill) >= goal {
                self.candidates.push(prepared);
                return Ok(());
            }
            &prepared
        } else {
            prefix
        };
        let methods = ctx.training_candidates(&prefix.ledger.profile, Some(skill), true);
        if let Some(pin) = pin
            && let Some(row) = methods
                .iter()
                .find(|r| target_key(&r.target) == target_key(pin))
            && row.requirement_status.unmet().iter().any(|r| {
                matches!(r.kind.as_str(), "ShopPurchase" | "QuestComplete")
                    || (r.kind == "Level" && r.target_id.as_deref() != Some(skill))
            })
        {
            let trial = self.train_gates(
                ctx,
                prefix,
                &row.requirement_status,
                prefix.optional_depth == 0,
                Some(skill),
            );
            if let Some(prepared) = self.take(trial)? {
                self.train_methods(ctx, &prepared, skill, goal, Some(pin), None)?;
            }
            return Ok(());
        }

        let gates = if pin.is_none() {
            shop::method_gates(&methods, skill, goal, &prefix.ledger.profile)
        } else {
            vec![]
        };
        let before = self.candidates.len();
        self.train_methods(ctx, prefix, skill, goal, pin, Some(methods))?;

        // Unlocked does not imply fundable. Only a completed pilot can
        // make opening another method an optional purchase. Replay each
        // opening from the original state, then rerank all methods there.
        let required = self.candidates.len() == before;
        let optional = ctx.req.deep
            && prefix.ops.is_empty()
            && prefix.acquiring.is_empty()
            && prefix.upgrade_count() < ctx.req.max_upgrades;
        if required || optional {
            let gate_required = required && prefix.optional_depth == 0;
            for status in gates.into_iter().take(if ctx.req.deep { 6 } else { 3 }) {
                ctx.check()?;
                let trial = self.train_gates(ctx, prefix, &status, gate_required, None);
                let Some(prepared) = self.take(trial)? else {
                    continue;
                };
                if prepared.ledger.profile.skill_level(skill) >= goal {
                    // A purchase after reaching the goal cannot improve it.
                    continue;
                }
                let start = self.candidates.len();
                self.train_methods(ctx, &prepared, skill, goal, pin, None)?;
                if ctx.req.deep
                    && prefix.ops.is_empty()
                    && prefix.acquiring.is_empty()
                    && matches!(&ctx.req.goal, Goal::Level { skill_id, level, .. } if skill_id == skill && *level == goal)
                    && let Some(best) = self.candidates[start..]
                        .iter()
                        .map(Path::cost)
                        .min_by(f64::total_cmp)
                {
                    self.openings.push((prepared, best));
                }
                if !ctx.req.deep && self.candidates.len() > before {
                    break;
                }
            }
        }
        Ok(())
    }

    fn train_methods(
        &mut self,
        ctx: &Context<'_>,
        prefix: &Path,
        skill: &str,
        goal: u32,
        pin: Option<&ChainTarget>,
        mut initial: Option<Vec<crate::runner::RankingCandidate>>,
    ) -> Result<()> {
        let catalog = ctx.catalog();
        let deep = ctx.req.deep;
        let root = prefix.clone();
        let mut frontier = vec![root];
        let mut depth = 0;
        let upgraded = !prefix.ops.is_empty() || !prefix.acquiring.is_empty();
        while !frontier.is_empty() {
            let mut next = Vec::new();
            for path in &frontier {
                ctx.check()?;
                let profile = &path.ledger.profile;
                let current = profile.skill_level(skill);
                let mut candidates = initial
                    .take()
                    .unwrap_or_else(|| ctx.training_candidates(profile, Some(skill), true));
                let mut methods = Vec::new();
                let mut next_unlock = goal;
                let mut stop_at_pin = false;
                if let Some(pin) = pin {
                    let Some(found) = candidates
                        .iter()
                        .find(|m| m.target == *pin || target_key(&m.target) == target_key(pin))
                    else {
                        return Err(invalid("The chosen method does not train this skill"));
                    };
                    if found.requirement_status.is_unlocked() {
                        candidates.retain(|m| target_key(&m.target) == target_key(pin));
                    } else {
                        let required = gate(&found.requirement_status, skill);
                        self.reject(format!(
                            "{} starts after {}",
                            found.display_name,
                            reason(&found.requirement_status)
                        ));
                        if let Some(level) = required.filter(|n| *n > current && *n < goal) {
                            next_unlock = level;
                            stop_at_pin = true;
                        } else if required.is_none() {
                            self.reject("The pinned method is locked by a separate requirement");
                            continue;
                        }
                    }
                }
                if pin.is_none() {
                    next_unlock = candidates
                        .iter()
                        .filter_map(|c| reachable_level(&c.requirement_status, skill))
                        .filter(|n| *n > current)
                        .min()
                        .unwrap_or(goal)
                        .min(goal);
                }
                let mut raw = Vec::new();
                let mut locked_kits = Vec::new();
                let mut access = BTreeMap::new();
                for candidate in candidates
                    .into_iter()
                    .filter(|m| m.requirement_status.is_unlocked())
                {
                    let target =
                        if let Some(t) = pin.filter(|t| target_key(t) == candidate.target_id) {
                            t.clone()
                        } else {
                            candidate.target
                        };
                    if let ChainTarget::SkillAction(SkillActionTarget::Hunting { animal_id }) =
                        &target
                    {
                        let Some(animal) = catalog.hunting_animals.get(animal_id) else {
                            continue;
                        };
                        for (name, lo) in hunting_setups(catalog, profile, animal) {
                            // A high-tier trap with no source is not a mandatory
                            // training detour when another legal setup is available.
                            // Keep one low-gate starter kit if everything is locked.
                            let gap = ctx.hunting_setup_gap(path, &lo, &mut access);
                            let method = (
                                target.clone(),
                                Some(lo),
                                format!("{} · {name}", candidate.display_name),
                            );
                            if gap == 0 {
                                raw.push(method);
                            } else {
                                locked_kits.push((gap, method));
                            }
                        }
                    } else {
                        raw.push((target, None, candidate.display_name));
                    }
                }
                if raw.is_empty() {
                    locked_kits.sort_by_key(|(gap, _)| *gap);
                    raw.extend(
                        locked_kits
                            .into_iter()
                            .take(if deep { 2 } else { 1 })
                            .map(|(_, m)| m),
                    );
                }
                let mut raw: Vec<(ChainTarget, Option<SkillLoadout>, String, Option<f64>)> = raw
                    .into_iter()
                    .map(|(t, lo, lbl)| (t, lo, lbl, None))
                    .collect();
                if catalog.skills[skill].is_combat && skill != "MelvorBase:Slayer" && pin.is_none()
                {
                    for option in upgrades::combat_training_options_with_token(
                        catalog,
                        profile,
                        skill,
                        &ctx.plans.probes.excluded_skills,
                        Some(ctx.token),
                    ) {
                        raw.push((
                            ChainTarget::Combat(option.target),
                            Some(option.loadout),
                            option.label,
                            Some(option.xp_per_hr),
                        ));
                    }
                }
                // The first dangerous skill may start without a saved food.
                // Measure a viable food setup and let the batch order its
                // finite requirements through the same supply ledger.
                if matches!(skill, "MelvorBase:Thieving" | "MelvorBase:Agility") {
                    let mut kit = profile.loadout_for_skill(skill);
                    if !kit.food.as_ref().is_some_and(|f| f.enabled)
                        && let Some(food) = guide::matrix::pick_best_probe_food(
                            catalog,
                            profile,
                            &ctx.plans.probes.excluded_skills,
                        )
                    {
                        kit.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
                            food,
                            mi2_data::profile::DepletionMode::Deplete,
                        ));
                    }
                    if kit.food.as_ref().is_some_and(|f| f.enabled) {
                        for (_, setup, _, _) in &mut raw {
                            setup.get_or_insert_with(|| kit.clone());
                        }
                    }
                }
                // Short frozen probes order the frontier. Every retained edge is
                // separately simulated to the real XP crossing with dynamic stats.
                let need_xp = standard_xp_for_level(goal)
                    - profile
                        .skills
                        .get(skill)
                        .map_or(0., |s| s.xp.max(standard_xp_for_level(s.level)));
                // Start prerequisite searches with materials already in the
                // bank or directly obtainable. Pure XP ordering can expand
                // a hide -> Hunting -> trap -> Crafting cycle before trying
                // a simple flax recipe. Keep every detour as a fallback.
                let gate = !path.acquiring.is_empty();
                let mut scored: Vec<_> = raw
                    .into_par_iter()
                    .filter_map(|(target, setup, label, preset_xp_hr)| {
                        if ctx.token.is_cancelled() {
                            return None;
                        }
                        let mut score = preset_xp_hr.unwrap_or(0.);
                        let mut funded = true;
                        let mut direct = true;
                        if let ChainTarget::SkillAction(t) = &target {
                            let mut lo = setup
                                .clone()
                                .unwrap_or_else(|| profile.loadout_for_skill(skill));
                            if matches!(skill, "MelvorBase:Thieving" | "MelvorBase:Agility")
                                && let Some(food) = &mut lo.food
                            {
                                food.depletion_mode = mi2_data::profile::DepletionMode::Infinite;
                            }
                            crate::chain::access::promote_skill_for_probe(
                                catalog, profile, &mut lo, t, false,
                            );
                            let cfg = SkillSimConfig {
                                cancel_token: Some(ctx.token.clone()),
                                stop_condition: StopCondition::Actions(12),
                                progression_mode: ProgressionMode::FrozenSnapshot,
                                max_duration_hours: 1.,
                                time_weather: Some(profile.time_weather.clone()),
                                ..Default::default()
                            };
                            let out = simulate_skill_trial(
                                catalog,
                                profile,
                                &lo,
                                t,
                                &cfg,
                                &mut Xoshiro256PlusPlus::seed_from_u64(SEED),
                            );
                            let xp = out.xp_gained.get(skill).copied().unwrap_or_default();
                            if out.deaths > 0 || xp <= 0. || out.elapsed_hours <= 0. {
                                return None;
                            }
                            score = xp / out.elapsed_hours;
                            funded = out
                                .ingredients_consumed
                                .iter()
                                .chain(out.consumables_consumed.iter())
                                .all(|(id, n)| {
                                    profile.owned_pool.consumable_quantity(id) as f64
                                        >= (*n as f64 * need_xp / xp).ceil()
                                });
                            if gate && !funded {
                                direct = out.ingredients_consumed.iter().all(|(id, n)| {
                                    let want = (*n as f64 * need_xp / xp).ceil() as u64;
                                    ctx.balance(profile, id) >= want
                                        || catalog
                                            .acquisition_index
                                            .sources_for_item(id, profile, false)
                                            .iter()
                                            .any(|s| {
                                                s.status.is_unlocked()
                                                    && ctx.source_permitted(path, &s.source_id)
                                                    && !crate::chain::can_take_damage(&s.kind)
                                                    && matches!(
                                                        s.kind,
                                                        SourceKind::Gathering { .. }
                                                            | SourceKind::ShopPurchase { .. }
                                                    )
                                            })
                                });
                            }
                        } else if let ChainTarget::Passive(t) = &target {
                            (score, funded) = passive::score(ctx, path, t, skill, need_xp)?;
                        } else if preset_xp_hr.is_none()
                            && let ChainTarget::Combat(CombatTarget::SlayerMaster(mid)) = &target
                        {
                            let srep = crate::combat::simulate_slayer_master_trial_with_config(
                                catalog,
                                profile,
                                mid,
                                crate::combat::SlayerStopCondition::DurationHours(0.25),
                                None,
                                &crate::combat::CombatSimConfig {
                                    fresh_slayer_tasks: true,
                                    cancel_token: Some(ctx.token.clone()),
                                    progression_mode: ProgressionMode::FrozenSnapshot,
                                    stop_on_death: true,
                                    max_duration_hours: 0.5,
                                    time_weather: Some(profile.time_weather.clone()),
                                    populate_bracket_cache: false,
                                    collect_stat_provenance: false,
                                    ..crate::combat::CombatSimConfig::default()
                                },
                                &mut Xoshiro256PlusPlus::seed_from_u64(SEED),
                            );
                            let xp = srep.xp_gained.get(skill).copied().unwrap_or_default();
                            if srep.stop_reason == crate::combat::CombatStopReason::Cancelled
                                || srep.deaths > 0
                                || xp <= 0.
                                || srep.elapsed_hours <= 0.
                            {
                                return None;
                            }
                            score = xp / srep.elapsed_hours;
                        }
                        Some((target, setup, label, score, funded, direct))
                    })
                    .collect();
                scored.sort_by(|a, b| {
                    b.5.cmp(&a.5)
                        .then_with(|| b.3.total_cmp(&a.3))
                        .then_with(|| a.2.cmp(&b.2))
                });
                let has_direct = scored.first().is_some_and(|s| s.5);
                // Probe only the best starting method, keeping the uninterrupted
                // route and action-unlock frontier independent of gear detours.
                if deep
                    && !upgraded
                    && depth == 0
                    && !stop_at_pin
                    && current + 1 < goal
                    && let Some((target, setup, label, ..)) = scored.first()
                {
                    let targets = std::slice::from_ref(target);
                    let mut unlocks = Self::gear_unlocks(ctx, path, skill, goal, targets);
                    unlocks.remove(&next_unlock);
                    for (level, setups) in unlocks.into_iter().take(2) {
                        let train = method(
                            target.clone(),
                            setup.clone(),
                            label.clone(),
                            skill,
                            level,
                            profile,
                        );
                        let Some(state) = self.take(run_ops(ctx, path, &[train], SEED))? else {
                            continue;
                        };
                        if state.ledger.profile.skill_level(skill) >= goal {
                            continue;
                        }
                        // Only a real crossing can authorize purchase and equip.
                        for c in upgrades_for(ctx, &state, targets)
                            .into_iter()
                            .filter(|c| setups.contains(&c.setup))
                            .take(2)
                        {
                            let equip = Op::Equip(Box::new(c));
                            if let Some(p) = self.take(run_ops(ctx, &state, &[equip], SEED))? {
                                self.levels(ctx, &p, skill, goal, pin)?;
                            }
                        }
                    }
                }
                // A fast raw crafting rate can hide a long detour for hides,
                // ore or thread. Compare the funded cost of cheaper starters
                // even when the first high-rate recipe is technically reachable.
                let breadth = if gate {
                    2
                } else if !deep {
                    4
                } else if depth == 0 && !upgraded {
                    12
                } else {
                    5
                };
                let previous = path.ops.iter().rev().find_map(op_target);
                let mut funded_count = 0;
                let mut fallback = vec![];
                for (i, (target, setup, label, _, funded, direct)) in scored.into_iter().enumerate()
                {
                    if funded {
                        funded_count += 1;
                    }
                    if (i >= breadth || (gate && has_direct && !direct))
                        && !(funded && funded_count <= 3)
                        && previous.as_ref() != Some(&target)
                    {
                        if !stop_at_pin {
                            fallback.push(method(target, setup, label, skill, goal, profile));
                        }
                        continue;
                    }
                    if i < 3 {
                        self.track(target.clone());
                    }
                    if !stop_at_pin {
                        methods.push((
                            method(
                                target.clone(),
                                setup.clone(),
                                label.clone(),
                                skill,
                                goal,
                                profile,
                            ),
                            true,
                        ));
                    }
                    if next_unlock < goal
                        && (stop_at_pin
                            || (gate
                                && depth < 2
                                && direct
                                && i == 0
                                && matches!(skill, "MelvorBase:Cooking" | "MelvorBase:Crafting"))
                            || (deep && !gate && depth < if upgraded { 2 } else { 6 }))
                        && (i < 4 || previous.as_ref() == Some(&target))
                    {
                        methods.push((
                            method(target, setup, label, skill, next_unlock, profile),
                            false,
                        ));
                    }
                }
                if methods.is_empty() {
                    self.reject(format!(
                        "No eligible {} method with positive XP and the selected setup",
                        short(skill)
                    ));
                }
                let found_before = self.candidates.len();
                let results: Vec<_> = methods
                    .into_par_iter()
                    .map(|(mut op, finish)| {
                        // Hunting consumes a random number of traps to reach a level.
                        // A single low quote must not discard the only legal starter.
                        if let Op::Skill(batch) = &mut op
                            && matches!(batch.target, SkillActionTarget::Hunting { .. })
                            && let Err(err) = batch.calibrate(ctx, profile)
                        {
                            return (Err(err), None, finish);
                        }
                        // The uninterrupted finish was already tried at the
                        // previous level. Only intermediate gates add a new edge.
                        let merged = if finish {
                            None
                        } else {
                            extend_training(ctx, prefix, path, &op)
                        };
                        (run_ops(ctx, path, &[op], SEED), merged, finish)
                    })
                    .collect();
                for (result, finish) in results.into_iter().flat_map(|(staged, merged, finish)| {
                    merged
                        .into_iter()
                        .chain([staged])
                        .map(move |trial| (trial, finish))
                }) {
                    if let Some(p) = self.take(result)? {
                        let lvl = p.ledger.profile.skill_level(skill);
                        if lvl >= goal {
                            self.candidates.push(p);
                        } else if !finish && lvl > current {
                            next.push(p);
                        }
                    }
                }
                // Fast raw XP does not imply fundable inputs. If every shortlisted
                // method failed, keep trying slower starters before declaring a
                // skill inaccessible (e.g. Bowstring before access to hides).
                if self.candidates.len() == found_before && next.is_empty() {
                    for method in fallback {
                        ctx.check()?;
                        if let Some(p) = self.take(run_ops(ctx, path, &[method], SEED))?
                            && p.ledger.profile.skill_level(skill) >= goal
                        {
                            self.candidates.push(p);
                            break;
                        }
                    }
                }
            }
            next.sort_by(path_order);
            next.truncate(if deep && !upgraded { 3 } else { 1 });
            if deep
                && !upgraded
                && depth < 3
                && let Some(state) = next.first()
            {
                let targets: Vec<_> = ctx
                    .training_candidates(&state.ledger.profile, Some(skill), false)
                    .into_iter()
                    .filter(|m| pin.is_none_or(|t| target_key(t) == target_key(&m.target)))
                    .map(|m| m.target)
                    .collect();
                let new_options = upgrades_for(ctx, state, &targets);
                let original = upgrades_for(ctx, prefix, &targets)
                    .into_iter()
                    .map(|c| c.id)
                    .collect::<BTreeSet<_>>();
                let mut added = Vec::new();
                for c in new_options
                    .into_iter()
                    .filter(|c| !original.contains(&c.id))
                    .take(2)
                {
                    if let Some(p) =
                        self.take(run_ops(ctx, state, &[Op::Equip(Box::new(c))], SEED))?
                    {
                        added.push(p);
                    }
                }
                next.extend(added);
            }
            frontier = next;
            depth += 1;
        }
        Ok(())
    }
    fn fights(&mut self, ctx: &Context<'_>, prefix: &Path) -> Result<()> {
        let Goal::Combat {
            target,
            duration_hours,
            loadout_override,
            fighting_slayer_task,
        } = &ctx.req.goal
        else {
            unreachable!()
        };
        self.track(ChainTarget::Combat(target.clone()));
        let baseline = prefix.ops.is_empty();
        let prepared;
        let prefix = if let Some(status) =
            shop::combat_gate(ctx.catalog(), &prefix.ledger.profile, target)
        {
            let gate = self.train_gates(ctx, prefix, &status, true, None);
            let Some(path) = self.take(gate)? else {
                return Ok(());
            };
            prepared = path;
            &prepared
        } else {
            prefix
        };
        let config = combat::CombatBlockRequest {
            target: target.clone(),
            duration_hours: Some(match duration_hours {
                Some(h) => *h,
                None => prefix.ledger.scheduled_combat_hours(prefix.ready())?,
            }),
            loadout_override: if baseline {
                loadout_override.as_deref().cloned()
            } else {
                Some(prefix.ledger.profile.loadout_for_skill("MelvorBase:Combat"))
            },
            fighting_slayer_task: *fighting_slayer_task,
            trials: if ctx.req.deep { 96 } else { 32 },
            seed: SEED,
            include_owned_alternatives: baseline && ctx.req.deep,
            ..Default::default()
        };
        let prices = std::cell::RefCell::new(BTreeMap::new());
        let price = |_: &SkillLoadout, missing: &combat::CombatSupplyVector| {
            if !ctx.req.deep {
                return None;
            }
            let mut order = missing.items.clone();
            if missing.prayer_points > 0 {
                order.insert("MelvorBase:PrayerPoints".to_owned(), missing.prayer_points);
            }
            if let Some(price) = prices.borrow().get(&order) {
                return *price;
            }
            let mut copy = prefix.clone();
            let mut total = order.clone();
            for (id, n) in &mut total {
                *n += if ctx.catalog().currencies.contains_key(id) {
                    copy.ledger.profile.owned_pool.currency(id).max(0) as u64
                } else {
                    copy.ledger.profile.owned_pool.consumable_quantity(id)
                };
            }
            let price = ctx
                .procure(&mut copy, &total, SEED)
                .ok()
                .map(|_| copy.ready() - prefix.ready());
            prices.borrow_mut().insert(order, price);
            price
        };
        let plan = combat::plan_combat_block_with_pricing(
            ctx.catalog(),
            &prefix.ledger.profile,
            &config,
            ctx.token,
            price,
        )?;
        for mut candidate in plan.candidates {
            if !baseline {
                candidate.label = format!("{} · {}", prefix.label(), candidate.label);
            }
            let mut hours = plan.duration_hours;
            let mut attempted = BTreeSet::new();
            let mut best: Option<(Path, CombatBlockCandidate)> = None;
            loop {
                ctx.check()?;
                attempted.insert(hours.to_bits());
                let evaluated =
                    run_combat_order(ctx, prefix, &config, &mut candidate, hours, price);
                if candidate.feasible
                    && let Err(err) = &evaluated
                {
                    candidate.feasible = false;
                    candidate
                        .actionable_reasons
                        .push(format!("Supply preparation failed. {err}"));
                }
                let Some(p) = self.take(evaluated)? else {
                    break;
                };
                let ready = prefix.ready() + p.buffers.last().map_or(0., |b| b.prepared_hours);
                let landed = if duration_hours.is_some() {
                    hours
                } else {
                    p.ledger.scheduled_combat_hours(ready)?
                };
                // Compare the block reached after paying for this exact kit.
                // A shorter fight can need no prep at all, in which case it
                // no longer lands in the short window. Keep the original
                // validated order as the fallback when repricing cycles.
                if best.is_none() || landed == hours {
                    best = Some((p, candidate.clone()));
                }
                // Preparation can change the duration to validate. Reprice the
                // same kit for that window and start over from the original
                // wallet. A cycle leaves the earlier, explicitly delayed route.
                if attempted.contains(&landed.to_bits()) {
                    break;
                }
                let updated = combat::CombatBlockRequest {
                    duration_hours: Some(landed),
                    loadout_override: Some(candidate.loadout.clone()),
                    include_owned_alternatives: false,
                    ..config.clone()
                };
                let fresh = combat::plan_combat_block_with_pricing(
                    ctx.catalog(),
                    &prefix.ledger.profile,
                    &updated,
                    ctx.token,
                    price,
                )?;
                let Some(mut next) = fresh.candidates.into_iter().next() else {
                    break;
                };
                next.label = candidate.label.clone();
                candidate = next;
                hours = landed;
            }
            if let Some((p, chosen)) = best {
                self.candidates.push(p);
                candidate = chosen;
            }
            self.combat.push(candidate);
        }
        Ok(())
    }
    fn expand(&mut self, ctx: &Context<'_>, prefix: &Path) -> Result<()> {
        self.expand_with_target_hint(ctx, prefix, !self.targets.is_empty())
    }
    fn expand_with_target_hint(
        &mut self,
        ctx: &Context<'_>,
        prefix: &Path,
        had_targets: bool,
    ) -> Result<()> {
        ctx.check()?;
        match &ctx.req.goal {
            Goal::Next {} | Goal::Guide { .. } => {
                unreachable!("account recommendations use a separate comparison")
            }
            Goal::Item {
                item_id,
                quantity,
                final_bank,
            } => self.items(ctx, prefix, item_id, *quantity, *final_bank)?,
            Goal::Level {
                skill_id,
                level,
                pin,
            } => self.levels(ctx, prefix, skill_id, *level, pin.as_ref())?,
            Goal::Mastery {
                skill_id,
                rank_id,
                min_thieving_success_chance,
            } => {
                if let Some(path) = self.take(ctx.mastery_path(
                    prefix.clone(),
                    skill_id,
                    rank_id.as_deref(),
                    *min_thieving_success_chance,
                    0.,
                ))? {
                    // Find an alternative that can finish more tasks per stop.
                    // Score both with the same unpenalized, fully funded replay.
                    if ctx.req.deep
                        && prefix.ops.is_empty()
                        && path.ledger.manual_switches > 0
                        && let Some(other) = self.take(ctx.mastery_path(
                            prefix.clone(),
                            skill_id,
                            rank_id.as_deref(),
                            *min_thieving_success_chance,
                            path.cost() * 0.05,
                        ))?
                    {
                        self.candidates.push(other);
                    }
                    for op in &path.ops {
                        if let Some(t) = op_target(op) {
                            self.track(t);
                        }
                    }
                    self.candidates.push(path);
                }
                if !had_targets && self.targets.is_empty() {
                    for m in ctx
                        .training_candidates(&prefix.ledger.profile, Some(skill_id), false)
                        .into_iter()
                        .take(3)
                    {
                        self.track(m.target);
                    }
                }
            }
            Goal::Combat { .. } => self.fights(ctx, prefix)?,
        }
        Ok(())
    }
}

// Reserve slots for each family: fifty near-identical pieces of armour must
// not crowd out training, Astrology, potions or the current setup.
fn upgrades_for(ctx: &Context<'_>, p: &Path, targets: &[ChainTarget]) -> Vec<UpgradeCandidate> {
    use upgrades::{UpgradeSetup, UpgradeSlot};
    let mut by_kind: BTreeMap<u8, Vec<UpgradeCandidate>> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut memo = upgrades::UpgradeMemo::default();
    for target in targets.iter().take(4) {
        if ctx.token.is_cancelled() {
            break;
        }
        for c in upgrades::discover_upgrades_memo(
            ctx.catalog(),
            &p.ledger.profile,
            target,
            &ctx.req.excluded_skills,
            &mut memo,
            Some(ctx.token),
        ) {
            if !seen.insert(c.id.clone())
                || p.ops
                    .iter()
                    .any(|op| matches!(op,Op::Equip(done) if done.id==c.id))
            {
                continue;
            }
            if p.upgrade_count_with(&p.upgrade_keys(&c)) > ctx.req.max_upgrades
                || (!c.prep.is_empty() && p.current_setup_hours() > ctx.req.setup_hours + 1e-9)
            {
                continue;
            }
            let kind = match &c.setup {
                UpgradeSetup::Hunting {
                    trap_item_id: None, ..
                } => 0,
                UpgradeSetup::Hunting { .. } => continue, // enumerated per animal
                UpgradeSetup::AstrologyNodes { .. } => 1,
                UpgradeSetup::Gear {
                    slot: UpgradeSlot::Potion(_),
                    ..
                } => 2,
                UpgradeSetup::Gear {
                    slot: UpgradeSlot::Food,
                    ..
                } => 3,
                UpgradeSetup::Gear { .. } if c.prep.is_empty() => 4,
                UpgradeSetup::Gear { .. } => 5,
                UpgradeSetup::CombatStance { .. } => continue, // validated with owned styles
            };
            by_kind.entry(kind).or_default().push(c);
        }
    }
    let mut result = vec![];
    for i in 0..by_kind.values().map(Vec::len).max().unwrap_or(0) {
        result.extend(by_kind.values().filter_map(|list| list.get(i).cloned()));
    }
    result
}
enum PotionPlan {
    /// The potion did not trigger on any action of the route.
    Unused,
    /// Existing stock (or the single craft already brewed) covers the full route.
    Covered,
    /// The route needs more charges than the probe stock; contains a full-batch
    /// upgrade candidate when within the upgrade and setup budgets.
    NeedsMore(Option<UpgradeCandidate>),
}

// Measure the full potion requirement for Level and Mastery goals. A probe is
// never applied to a player's stock or progress, and paid potion upgrades must
// either cover the full route or price the required batch honestly.
fn plan_potion_stock(
    ctx: &Context<'_>,
    p: &Path,
    upgrade: &UpgradeCandidate,
    probe_path: &Path,
    reference: &Path,
) -> Option<PotionPlan> {
    use upgrades::{UpgradeSetup, UpgradeSlot};
    let UpgradeSetup::Gear {
        skill_id,
        item_id,
        slot: UpgradeSlot::Potion(_),
    } = &upgrade.setup
    else {
        return None;
    };
    let measure_skill_batches = |route: &Path, trials: u64| -> Option<u64> {
        let batches: Vec<&supplies::Batch> = route
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Skill(b) if b.target.skill_id() == skill_id => Some(b.as_ref()),
                _ => None,
            })
            .collect();
        if batches.is_empty() {
            return Some(0);
        }
        let base_profile = &p.ledger.profile;
        (0..trials)
            .into_par_iter()
            .filter_map(|i| {
                let mut sim_profile = base_profile.clone();
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(SEED + 20_000 + i);
                let mut total = 0u64;
                for b in &batches {
                    if ctx.token.is_cancelled() {
                        return None;
                    }
                    if b.done(ctx.catalog(), &sim_profile) {
                        continue;
                    }
                    let mut setup = b.setup.clone();
                    if let Some(slot) = setup
                        .potion
                        .as_mut()
                        .filter(|s| s.enabled && s.item_id == *item_id)
                    {
                        slot.depletion_mode = mi2_data::profile::DepletionMode::SelfSustain;
                        slot.quantity_override = None;
                    }
                    if matches!(
                        b.target,
                        SkillActionTarget::Thieving { .. } | SkillActionTarget::Agility { .. }
                    ) && let Some(food) = &mut setup.food
                    {
                        food.depletion_mode = mi2_data::profile::DepletionMode::Infinite;
                        food.quantity_override = None;
                    }
                    crate::chain::access::promote_skill_for_probe(
                        ctx.catalog(),
                        &sim_profile,
                        &mut setup,
                        &b.target,
                        true,
                    );
                    let cfg = SkillSimConfig {
                        cancel_token: Some(ctx.token.clone()),
                        stop_condition: b.residual(ctx.catalog(), &sim_profile),
                        skill_level_cap: MAX_LIVE_SKILL_LEVEL,
                        max_duration_hours: b.guard_hours.unwrap_or(10_000.),
                        enforce_ingredient_stock: false,
                        ignore_bank_capacity: true,
                        time_weather: Some(sim_profile.time_weather.clone()),
                        ..Default::default()
                    };
                    let out = simulate_skill_trial(
                        ctx.catalog(),
                        &sim_profile,
                        &setup,
                        &b.target,
                        &cfg,
                        &mut rng,
                    );
                    if out.deaths > 0
                        || !matches!(
                            out.stop_reason,
                            crate::skills::StopReason::DurationReached
                                | crate::skills::StopReason::ActionsReached
                                | crate::skills::StopReason::TargetItemReached
                                | crate::skills::StopReason::TargetXpReached
                                | crate::skills::StopReason::TargetLevelReached
                        )
                    {
                        return None;
                    }
                    total = total.saturating_add(
                        out.consumables_consumed.get(item_id).copied().unwrap_or(0),
                    );
                    for (sid, &gain) in &out.xp_gained {
                        if gain > 0. {
                            let cur_xp = sim_profile.skills.get(sid).map_or(0., |s| s.xp).max(
                                crate::skills::standard_xp_for_level(sim_profile.skill_level(sid)),
                            );
                            let next_xp = cur_xp + gain;
                            let next_lvl = crate::skills::standard_level_from_xp(
                                next_xp,
                                MAX_LIVE_SKILL_LEVEL,
                            );
                            sim_profile.set_skill_progress(sid.clone(), next_lvl, next_xp);
                        }
                    }
                    supplies::carry_progress(&mut sim_profile, &out);
                    ledger::credit_tasks(ctx.catalog(), &mut sim_profile, &out.mastery_increments);
                }
                Some(total)
            })
            .max()
    };
    const PASSIVE_PROBE_STOCK: u64 = 1_000_000;
    let measure_passive_ops = |route: &Path, trials: u64| -> Option<u64> {
        let tail_ops = route.ops.get(probe_path.ops.len()..)?;
        let has_passive = tail_ops.iter().any(|op| match op {
            Op::Chain {
                target: ChainTarget::Passive(t),
                ..
            } => t.skill_id() == skill_id,
            Op::Task(t) => {
                t.skill == *skill_id && matches!(t.execution(), Some(ChainTarget::Passive(_)))
            }
            _ => false,
        });
        if !has_passive {
            return Some(0);
        }
        let mut funded = probe_path.clone();
        let stock = funded
            .ledger
            .profile
            .owned_pool
            .bank_quantity(item_id)
            .max(
                funded
                    .ledger
                    .profile
                    .owned_pool
                    .consumable_quantity(item_id),
            )
            .max(PASSIVE_PROBE_STOCK);
        funded
            .ledger
            .profile
            .owned_pool
            .set_bank_quantity(item_id, stock);
        funded
            .ledger
            .profile
            .owned_pool
            .set_consumable_quantity(item_id, stock);
        let mut lo = funded.ledger.profile.loadout_for_skill(skill_id);
        if let Some(slot) = lo
            .potion
            .as_mut()
            .filter(|s| s.enabled && s.item_id == *item_id)
        {
            slot.depletion_mode = mi2_data::profile::DepletionMode::Deplete;
            slot.quantity_override = None;
            funded
                .ledger
                .profile
                .skill_loadouts
                .insert(skill_id.clone(), lo);
        }
        let normalized_ops: Vec<Op> = tail_ops
            .iter()
            .cloned()
            .map(|mut op| {
                match &mut op {
                    Op::Chain {
                        loadout: Some(lo), ..
                    } => {
                        if let Some(slot) = lo
                            .potion
                            .as_mut()
                            .filter(|s| s.enabled && s.item_id == *item_id)
                        {
                            slot.depletion_mode = mi2_data::profile::DepletionMode::Deplete;
                            slot.quantity_override = None;
                        }
                    }
                    Op::Task(t) if t.skill == *skill_id => {
                        for row in &mut t.rows {
                            if let Some(slot) = row
                                .supply_bill
                                .setup
                                .as_mut()
                                .and_then(|lo| lo.potion.as_mut())
                                .filter(|s| s.enabled && s.item_id == *item_id)
                            {
                                slot.depletion_mode = mi2_data::profile::DepletionMode::Deplete;
                                slot.quantity_override = None;
                            }
                        }
                    }
                    _ => {}
                }
                op
            })
            .collect();
        let step_start = funded.ledger.steps.len();
        (0..trials.min(4))
            .into_par_iter()
            .filter_map(|i| {
                if ctx.token.is_cancelled() {
                    return None;
                }
                let replayed = run_ops(ctx, &funded, &normalized_ops, SEED + 20_000 + i).ok()?;
                let used: u64 = replayed.ledger.steps[step_start..]
                    .iter()
                    .filter(|s| s.step.skill_id == *skill_id)
                    .map(|s| s.step.inputs.get(item_id).copied().unwrap_or(0))
                    .sum();
                Some(used)
            })
            .max()
    };
    let measure_route = |route: &Path, trials: u64| -> Option<u64> {
        let skill_used = measure_skill_batches(route, trials)?;
        let passive_used = measure_passive_ops(route, trials)?;
        Some(skill_used.saturating_add(passive_used))
    };
    let wanted = match &ctx.req.goal {
        Goal::Level { skill_id: goal, .. } if skill_id == goal => {
            match measure_route(reference, 8) {
                Some(n) => n,
                None => {
                    return (!ctx.token.is_cancelled()).then_some(PotionPlan::NeedsMore(None));
                }
            }
        }
        Goal::Mastery {
            skill_id: goal,
            rank_id,
            min_thieving_success_chance,
        } if skill_id == goal => {
            let mut total = match measure_route(reference, 4) {
                Some(n) => n,
                None => {
                    return (!ctx.token.is_cancelled()).then_some(PotionPlan::NeedsMore(None));
                }
            };
            // A 1-craft Deplete probe may not have enough charges to flip task
            // selection from an unboosted task to a potion-boosted task. Re-check
            // on a throwaway funded probe so full-stack potion routes are still
            // discovered and honestly priced against the upgrade/setup budgets.
            if total == 0
                && p.upgrade_count_with([&upgrade.id]) <= ctx.req.max_upgrades
                && p.current_setup_hours() <= ctx.req.setup_hours + 1e-9
            {
                let mut funded_probe = probe_path.clone();
                let mut lo = funded_probe.ledger.profile.loadout_for_skill(skill_id);
                if let Some(slot) = lo
                    .potion
                    .as_mut()
                    .filter(|s| s.enabled && s.item_id == *item_id)
                {
                    slot.depletion_mode = mi2_data::profile::DepletionMode::SelfSustain;
                    slot.quantity_override = None;
                    funded_probe
                        .ledger
                        .profile
                        .skill_loadouts
                        .insert(skill_id.clone(), lo);
                    if matches!(
                        skill_id.as_str(),
                        "MelvorBase:Farming" | "MelvorBase:Ranching"
                    ) {
                        let stock = funded_probe
                            .ledger
                            .profile
                            .owned_pool
                            .bank_quantity(item_id)
                            .max(
                                funded_probe
                                    .ledger
                                    .profile
                                    .owned_pool
                                    .consumable_quantity(item_id),
                            )
                            .max(PASSIVE_PROBE_STOCK);
                        funded_probe
                            .ledger
                            .profile
                            .owned_pool
                            .set_bank_quantity(item_id, stock);
                        funded_probe
                            .ledger
                            .profile
                            .owned_pool
                            .set_consumable_quantity(item_id, stock);
                    }
                    if let Ok(funded_ref) = ctx.mastery_path(
                        funded_probe,
                        goal,
                        rank_id.as_deref(),
                        *min_thieving_success_chance,
                        0.,
                    ) {
                        total = match measure_route(&funded_ref, 4) {
                            Some(n) => n,
                            None => {
                                return (!ctx.token.is_cancelled())
                                    .then_some(PotionPlan::NeedsMore(None));
                            }
                        };
                    }
                }
            }
            total
        }
        _ => return None,
    };
    if wanted == 0 {
        return Some(PotionPlan::Unused);
    }
    let after_probe = probe_path
        .ledger
        .profile
        .owned_pool
        .consumable_quantity(item_id);
    if wanted <= after_probe {
        return Some(PotionPlan::Covered);
    }
    if p.upgrade_count_with([&upgrade.id]) > ctx.req.max_upgrades
        || p.current_setup_hours() > ctx.req.setup_hours + 1e-9
    {
        return Some(PotionPlan::NeedsMore(None));
    }
    let deficit = wanted.saturating_sub(p.ledger.profile.owned_pool.consumable_quantity(item_id));
    if deficit <= u64::from(!upgrade.prep.is_empty()) {
        return Some(PotionPlan::Covered);
    }
    let mut c = upgrade.clone();
    let mode = CalcMode::TargetQuantity(deficit);
    if let Some(UpgradePrep::Chain { mode: existing, .. }) = c.prep.last_mut() {
        *existing = mode;
    } else {
        c.prep.push(UpgradePrep::Chain {
            target: ChainTarget::Item {
                item_id: item_id.clone(),
            },
            mode,
            source_id: None,
            loadout: None,
        });
    }
    c.label = format!("{} · prepare {deficit} additional potions", c.label);
    Some(PotionPlan::NeedsMore(Some(c)))
}

fn candidate_routes(ctx: &Context<'_>, s: &mut Search) -> Result<()> {
    let initial = Path::new(ctx.req);
    s.expand(ctx, &initial)?;
    if s.candidates.is_empty() {
        let mut openings = Vec::new();
        let mut attempts = 6;
        pens::compare(ctx, s, &initial, true, &mut openings, &mut attempts)?;
        s.openings.extend(openings);
    }
    if !ctx.req.deep || s.candidates.iter().any(|p| p.ops.is_empty()) {
        return Ok(());
    }
    // Paid changes are bounded by both policy and remaining work. Keep an
    // independent branch for already owned equipment even with a zero budget.
    pens::compare_owned(ctx, s, &initial)?;
    let mut frontier = vec![initial];
    let costly = matches!(ctx.req.goal, Goal::Mastery { .. } | Goal::Combat { .. });
    let mut remaining = if costly { 8usize } else { 18 };
    let mut shop_budget = if costly { 4 } else { 9 };
    let mut pen_budget = if costly { 4 } else { 8 };
    // Paid changes are limited when applied. Free swaps still consume
    // search work, but a zero upgrade allowance must permit a whole kit.
    for depth in 0..=remaining + shop_budget {
        let mut next = std::mem::take(&mut s.openings);
        for path in &frontier {
            ctx.check()?;
            pens::compare(ctx, s, path, false, &mut next, &mut pen_budget)?;
            if shop_budget > 0 && path.upgrade_count() < ctx.req.max_upgrades {
                let cap = if depth > 0 {
                    2
                } else if costly {
                    3
                } else {
                    6
                };
                let shop_orders: Vec<_> = shop::shortlist(ctx, path, s)
                    .into_iter()
                    .take(cap.min(shop_budget))
                    .collect();
                shop_budget -= shop_orders.len();
                if shop_orders.len() > 1 && !s.targets.is_empty() {
                    type ShopEval = (Search, Option<(Path, f64)>);
                    let evaluated: Vec<Result<ShopEval>> = shop_orders
                        .into_par_iter()
                        .map(|order| {
                            ctx.check()?;
                            let mut local = Search::default();
                            let trial = local.prepare_unlock(
                                ctx,
                                path,
                                order.levels.clone(),
                                Some(order),
                                false,
                            );
                            let Some(p) = local.take(trial)? else {
                                return Ok((local, None));
                            };
                            match local.expand_with_target_hint(ctx, &p, true) {
                                Ok(()) => (),
                                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                                Err(e) => local.reject(message(e)),
                            }
                            let best = local
                                .candidates
                                .iter()
                                .map(Path::cost)
                                .min_by(f64::total_cmp)
                                .unwrap_or(f64::INFINITY);
                            Ok((local, Some((p, best))))
                        })
                        .collect();
                    for item in evaluated {
                        let (local, maybe_next) = item?;
                        s.merge(local);
                        if let Some(entry) = maybe_next {
                            next.push(entry);
                        }
                    }
                } else {
                    for order in shop_orders {
                        ctx.check()?;
                        let trial =
                            s.prepare_unlock(ctx, path, order.levels.clone(), Some(order), false);
                        let Some(p) = s.take(trial)? else { continue };
                        let old = s.candidates.len();
                        match s.expand(ctx, &p) {
                            Ok(()) => (),
                            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                            Err(e) => s.reject(message(e)),
                        }
                        let best = s.candidates[old..]
                            .iter()
                            .map(Path::cost)
                            .min_by(f64::total_cmp)
                            .unwrap_or(f64::INFINITY);
                        next.push((p, best));
                    }
                }
            }
            let candidates = upgrades_for(ctx, path, &s.targets);
            let budget = if depth == 0 {
                if costly { 5 } else { 9 }
            } else {
                3
            };
            let candidates: Vec<_> = candidates.into_iter().take(budget.min(remaining)).collect();
            remaining -= candidates.len();
            if candidates.len() > 1 && !s.targets.is_empty() {
                type CandEval = (Search, Vec<(Path, f64)>);
                let evaluated: Vec<Result<CandEval>> = candidates
                    .into_par_iter()
                    .map(|c| {
                        let mut local = Search::default();
                        let mut local_next = Vec::new();
                        let op = Op::Equip(Box::new(c.clone()));
                        let trial = run_ops(ctx, path, &[op], SEED);
                        let Some(p) = local.take(trial)? else {
                            return Ok((local, local_next));
                        };
                        match local.expand_with_target_hint(ctx, &p, true) {
                            Ok(()) => (),
                            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                            Err(e) => local.reject(message(e)),
                        }
                        let paid_potion = !c.prep.is_empty()
                            && matches!(
                                c.setup,
                                upgrades::UpgradeSetup::Gear {
                                    slot: upgrades::UpgradeSlot::Potion(_),
                                    ..
                                }
                            );
                        let potion_plan = local
                            .candidates
                            .iter()
                            .min_by(|a, b| path_order(a, b))
                            .and_then(|reference| plan_potion_stock(ctx, path, &c, &p, reference));
                        let keep_probe = match &potion_plan {
                            None | Some(PotionPlan::Covered) => true,
                            // A paid 1-craft potion probe that is unused or falls short of
                            // the route must not be recommended as a standalone upgrade.
                            // Equipping already-owned stock remains free and finite.
                            Some(PotionPlan::Unused | PotionPlan::NeedsMore(_)) => !paid_potion,
                        };
                        if keep_probe {
                            let best = local
                                .candidates
                                .iter()
                                .map(Path::cost)
                                .min_by(f64::total_cmp)
                                .unwrap_or(f64::INFINITY);
                            local_next.push((p, best));
                        } else {
                            local.candidates.clear();
                        }
                        if let Some(PotionPlan::NeedsMore(Some(batch))) = potion_plan
                            && let Some(prepared) = local.take(run_ops(
                                ctx,
                                path,
                                &[Op::Equip(Box::new(batch))],
                                SEED,
                            ))?
                        {
                            let start = local.candidates.len();
                            match local.expand_with_target_hint(ctx, &prepared, true) {
                                Ok(()) => (),
                                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                                Err(e) => local.reject(message(e)),
                            }
                            let best = local.candidates[start..]
                                .iter()
                                .map(Path::cost)
                                .min_by(f64::total_cmp)
                                .unwrap_or(f64::INFINITY);
                            local_next.push((prepared, best));
                        }
                        Ok((local, local_next))
                    })
                    .collect();
                for item in evaluated {
                    let (local, local_next) = item?;
                    s.merge(local);
                    next.extend(local_next);
                }
            } else {
                let cand_trials: Vec<_> = candidates
                    .par_iter()
                    .map(|c| {
                        let op = Op::Equip(Box::new(c.clone()));
                        run_ops(ctx, path, &[op], SEED)
                    })
                    .collect();
                for (c, trial) in candidates.into_iter().zip(cand_trials) {
                    let Some(p) = s.take(trial)? else {
                        continue;
                    };
                    let old_len = s.candidates.len();
                    match s.expand(ctx, &p) {
                        Ok(()) => (),
                        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                        Err(e) => s.reject(message(e)),
                    }
                    let paid_potion = !c.prep.is_empty()
                        && matches!(
                            c.setup,
                            upgrades::UpgradeSetup::Gear {
                                slot: upgrades::UpgradeSlot::Potion(_),
                                ..
                            }
                        );
                    let potion_plan = s.candidates[old_len..]
                        .iter()
                        .min_by(|a, b| path_order(a, b))
                        .and_then(|reference| plan_potion_stock(ctx, path, &c, &p, reference));
                    let keep_probe = match &potion_plan {
                        None | Some(PotionPlan::Covered) => true,
                        // A paid 1-craft potion probe that is unused or falls short of
                        // the route must not be recommended as a standalone upgrade.
                        // Equipping already-owned stock remains free and finite.
                        Some(PotionPlan::Unused | PotionPlan::NeedsMore(_)) => !paid_potion,
                    };
                    if keep_probe {
                        let best = s.candidates[old_len..]
                            .iter()
                            .map(Path::cost)
                            .min_by(f64::total_cmp)
                            .unwrap_or(f64::INFINITY);
                        next.push((p, best));
                    } else {
                        s.candidates.truncate(old_len);
                    }
                    if let Some(PotionPlan::NeedsMore(Some(batch))) = potion_plan
                        && let Some(prepared) =
                            s.take(run_ops(ctx, path, &[Op::Equip(Box::new(batch))], SEED))?
                    {
                        let start = s.candidates.len();
                        match s.expand(ctx, &prepared) {
                            Ok(()) => (),
                            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                            Err(e) => s.reject(message(e)),
                        }
                        let best = s.candidates[start..]
                            .iter()
                            .map(Path::cost)
                            .min_by(f64::total_cmp)
                            .unwrap_or(f64::INFINITY);
                        next.push((prepared, best));
                    }
                }
            }
        }
        if (remaining == 0 && shop_budget == 0) || next.is_empty() {
            break;
        }
        next.sort_by(|a, b| a.1.total_cmp(&b.1));
        frontier = next.into_iter().take(2).map(|(p, _)| p).collect();
    }
    Ok(())
}

/// Reuse the funded method search as a challenger to an aggregate LP
/// allocation. Calibrate the chosen sequence before the guide holds it fixed.
pub(super) fn direct_levels(
    ctx: &Context<'_>,
    prefix: &Path,
    targets: &[(String, u32)],
) -> Result<Path> {
    let mut path = prefix.clone();
    for (skill, level) in targets {
        let mut search = Search::default();
        search.levels(ctx, &path, skill, *level, None)?;
        path = search
            .candidates
            .into_iter()
            .filter(|p| p.ledger.profile.skill_level(skill) >= *level)
            .min_by(path_order)
            .ok_or_else(|| {
                invalid(format!(
                    "Could not train {}: {}",
                    short(skill),
                    search.rejected.join(", ")
                ))
            })?;
    }
    calibrate(ctx, &path)
}

fn calibrate(ctx: &Context<'_>, path: &Path) -> Result<Path> {
    let original = Path::new(ctx.req);
    let mut calibrated = original.clone();
    // A later rank can add combat after early orders have been measured.
    // Price the final sequence, using the state after prior AFK buffers.
    let fights = path
        .ops
        .iter()
        .filter(
            |op| matches!(op, Op::Task(t) if matches!(t.execution(), Some(ChainTarget::Combat(_)))),
        )
        .count();
    // Incidental healing, XP and kills change the later goals. Price
    // their joint stock on independent prefixes before checking the
    // complete route on fresh seeds. Keep pilot paths out of the report.
    let count = if fights <= 1 {
        0
    } else if ctx.req.deep {
        24
    } else {
        8
    };
    let mut prefixes: Vec<_> = (0..count)
        .map(|i| (SEED + 10_000 + i * 211, original.clone()))
        .collect();

    for mut op in path.ops.clone() {
        ctx.check()?;
        if let Op::Skill(b) = &mut op {
            b.calibrate(ctx, &calibrated.ledger.profile)?;
        }
        let seed = SEED + calibrated.ops.len() as u64;
        if let Op::Task(task) = &mut op
            && matches!(task.execution(), Some(ChainTarget::Combat(_)))
        {
            task.check_fight(ctx, &mut calibrated, seed, fights, &mut prefixes)?;
        }
        ctx.advance(&mut calibrated, &op, seed)?;
        if !prefixes.is_empty() {
            let updates: Vec<_> = prefixes
                .par_iter_mut()
                .map(|(base, prefix)| {
                    let seed = *base + prefix.ops.len() as u64;
                    replay_op(ctx, prefix, &op, seed)
                })
                .collect();
            for result in updates {
                result?;
            }
        }
    }
    Ok(calibrated)
}

pub(super) fn is_safe_leaf_gathering_step(step: &TimedStep) -> bool {
    step.passive_hours == 0.0
        && step.inputs.is_empty()
        && step.currencies_spent.is_empty()
        && step.active_hours > 0.0
        && !step.skill_id.is_empty()
        && step.skill_id != "MelvorBase:Shop"
        && !matches!(
            step.skill_id.as_str(),
            "MelvorBase:Combat"
                | "MelvorBase:Thieving"
                | "MelvorBase:Agility"
                | "MelvorBase:Hunting"
        )
}

fn is_bulk_raw_segment_op(op: &Op) -> bool {
    match op {
        Op::Skill(_) | Op::Chain { .. } => true,
        Op::Gate {
            required: true,
            actions,
            ..
        } => !actions.is_empty() && actions.iter().all(|a| matches!(a, Op::Skill(_))),
        Op::Task(t) => !matches!(
            t.execution(),
            Some(ChainTarget::Combat(_) | ChainTarget::Passive(_))
        ),
        _ => false,
    }
}

// Quote a single order at the first execution boundary. A locked source,
// shortfall, or unexpectedly expensive batch leaves the staged route intact.
fn bulk_variant(ctx: &Context<'_>, path: &Path) -> Result<Option<Path>> {
    if let Some(start) = path.ops.iter().position(|op| matches!(op, Op::Skill(_))) {
        let mut mean = Stock::new();
        let mut recommended = Stock::new();
        let mut blocks = 0;
        let mut eligible = true;
        for op in &path.ops[start..] {
            match op {
                Op::Skill(b) => {
                    if let Some(buf) = &b.buffer {
                        blocks += 1;
                        for (dst, src) in
                            [(&mut mean, &buf.mean), (&mut recommended, &buf.recommended)]
                        {
                            for (id, n) in src {
                                *dst.entry(id.clone()).or_default() += n;
                            }
                        }
                    }
                }
                Op::Task(t)
                    if !matches!(
                        t.execution(),
                        Some(ChainTarget::Combat(_) | ChainTarget::Passive(_))
                    ) => {}
                _ => {
                    eligible = false;
                    break;
                }
            }
        }
        // An intermediate made during training already contributes to a
        // later buffer. Pre-buy only the raw inputs in that case, otherwise
        // we smelt the same bars twice and discard the faster bulk route.
        let supplies_later_block = path
            .phases
            .iter()
            .filter(|ph| ph.kind == "Execute")
            .any(|ph| {
                path.ledger.steps[ph.start..ph.end]
                    .iter()
                    .any(|s| s.step.outputs.keys().any(|id| recommended.contains_key(id)))
            });
        if eligible
            && blocks >= 2
            && !(supplies_later_block && ctx.req.profile.afk_schedule.is_continuous())
            && path.phases.iter().filter(|p| p.kind == "Prepare").count() >= 2
        {
            let mut ops = path.ops.clone();
            ops.insert(start, Op::Bulk { mean, recommended });
            return run_ops(ctx, &Path::new(ctx.req), &ops, SEED).map(Some);
        }
    }

    // Generalized consolidation for Continuous / quick-mode / mixed spans
    // (Skill, Chain, required Skill Gate, non-combat/non-passive Task).
    if !ctx.req.profile.afk_schedule.is_continuous() {
        return Ok(None);
    }
    let n_ops = path.ops.len();
    if path.op_step_starts.len() != n_ops || n_ops == 0 {
        return Ok(None);
    }
    let op_range = |idx: usize| -> (usize, usize) {
        let lo = path.op_step_starts[idx];
        let hi = path
            .op_step_starts
            .get(idx + 1)
            .copied()
            .unwrap_or(path.ledger.steps.len());
        (lo, hi.max(lo))
    };
    let is_prepare_step = |step_idx: usize| -> bool {
        path.phases
            .iter()
            .any(|ph| ph.kind == "Prepare" && step_idx >= ph.start && step_idx < ph.end)
    };
    let mut segment_specs: Vec<(usize, usize, Vec<String>)> = Vec::new();
    let mut seg_start = 0;
    while seg_start < n_ops {
        if !is_bulk_raw_segment_op(&path.ops[seg_start]) {
            seg_start += 1;
            continue;
        }
        let mut seg_end = seg_start + 1;
        while seg_end < n_ops && is_bulk_raw_segment_op(&path.ops[seg_end]) {
            seg_end += 1;
        }
        let has_gate = path.ops[seg_start..seg_end]
            .iter()
            .any(|op| matches!(op, Op::Gate { .. }));
        if seg_end - seg_start >= 2 || has_gate {
            let (step_lo, _) = op_range(seg_start);
            let (_, step_hi) = op_range(seg_end - 1);
            let mut executed_outputs = BTreeSet::new();
            let mut consumed_inputs = BTreeSet::new();
            for step_idx in step_lo..step_hi {
                if let Some(ps) = path.ledger.steps.get(step_idx) {
                    for (id, &qty) in &ps.step.inputs {
                        if qty > 0 {
                            consumed_inputs.insert(id.clone());
                        }
                    }
                    if !is_prepare_step(step_idx) {
                        for (id, &qty) in &ps.step.outputs {
                            if qty > 0 {
                                executed_outputs.insert(id.clone());
                            }
                        }
                    }
                }
            }
            let mut items: Vec<String> = Vec::new();
            let mut ops_with_prep: BTreeSet<usize> = BTreeSet::new();
            let mut last_seen_step: BTreeMap<String, usize> = BTreeMap::new();
            let mut has_split_activity = false;
            for op_idx in seg_start..seg_end {
                let (lo, hi) = op_range(op_idx);
                for step_idx in lo..hi {
                    let Some(ps) = path.ledger.steps.get(step_idx) else {
                        continue;
                    };
                    let step = &ps.step;
                    if let Some(&prev_idx) = last_seen_step.get(&step.activity_id)
                        && prev_idx + 1 < step_idx
                    {
                        has_split_activity = true;
                    }
                    last_seen_step.insert(step.activity_id.clone(), step_idx);
                    if !is_safe_leaf_gathering_step(step) {
                        continue;
                    }
                    let in_prep = is_prepare_step(step_idx)
                        || (matches!(path.ops[op_idx], Op::Gate { .. }) && step_idx + 1 < hi);
                    if !in_prep {
                        continue;
                    }
                    let mut added_for_step = false;
                    for (id, &qty) in &step.outputs {
                        if qty > 0 && consumed_inputs.contains(id) && !executed_outputs.contains(id)
                        {
                            if !items.contains(id) {
                                items.push(id.clone());
                            }
                            added_for_step = true;
                        }
                    }
                    if added_for_step {
                        ops_with_prep.insert(op_idx);
                    }
                }
            }
            if !items.is_empty() && (has_split_activity || ops_with_prep.len() >= 2) {
                segment_specs.push((seg_start, seg_end, items));
            }
        }
        seg_start = seg_end;
    }
    if segment_specs.is_empty() {
        return Ok(None);
    }
    // Calibrate fixed procurement targets for each segment using fixed calibration seeds
    // (never peeking at Monte Carlo validation seeds during replay).
    let cal_trials: u64 = if ctx.req.deep { 5 } else { 3 };
    let mut ops: Vec<Op> = Vec::with_capacity(path.ops.len() + segment_specs.len());
    let mut cursor = 0usize;
    for (seg_idx, (seg_start, seg_end, items)) in segment_specs.into_iter().enumerate() {
        ops.extend(path.ops[cursor..seg_start].iter().cloned());
        let prefix = run_ops(ctx, &Path::new(ctx.req), &ops, SEED)?;
        let span_ops = &path.ops[seg_start..seg_end];
        let step_start = prefix.ledger.steps.len();
        let mut needed_gathered = Stock::new();
        for k in 0..cal_trials {
            let cal_seed = SEED.wrapping_add(0x4255_4c4b + (seg_idx as u64) * 997 + k * 97);
            let probe = run_ops(ctx, &prefix, span_ops, cal_seed)?;
            let mut trial_gathered = Stock::new();
            for s in &probe.ledger.steps[step_start..] {
                if !is_safe_leaf_gathering_step(&s.step) {
                    continue;
                }
                for id in &items {
                    if let Some(&qty) = s.step.outputs.get(id)
                        && qty > 0
                    {
                        *trial_gathered.entry(id.clone()).or_default() += qty;
                    }
                }
            }
            for (id, qty) in trial_gathered {
                let entry = needed_gathered.entry(id).or_default();
                *entry = (*entry).max(qty);
            }
        }
        let mut target = Stock::new();
        for id in &items {
            if let Some(&qty) = needed_gathered.get(id)
                && qty > 0
            {
                target.insert(
                    id.clone(),
                    ctx.balance(&prefix.ledger.profile, id).saturating_add(qty),
                );
            }
        }
        if !target.is_empty() {
            ops.push(Op::BulkRaw { items, target });
        }
        ops.extend(span_ops.iter().cloned());
        cursor = seg_end;
    }
    ops.extend(path.ops[cursor..].iter().cloned());
    if ops.len() == path.ops.len() {
        return Ok(None);
    }
    run_ops(ctx, &Path::new(ctx.req), &ops, SEED).map(Some)
}

fn coalesce_adjacent_steps(steps: &mut Vec<PlanStep>, phases: &mut [Phase]) {
    let mut i = 0;
    while i + 1 < steps.len() {
        let crosses_phase = phases.iter().any(|ph| ph.start == i + 1 || ph.end == i + 1);
        let can_merge = !crosses_phase && {
            let a = &steps[i];
            let b = &steps[i + 1];
            a.step.activity_id == b.step.activity_id
                && a.step.setup_key == b.step.setup_key
                && a.step.skill_id == b.step.skill_id
                && a.step.passive_hours == 0.0
                && b.step.passive_hours == 0.0
                && a.step.active_hours > 0.0
                && b.step.active_hours > 0.0
                && a.step.complete
                && b.step.complete
                && (b.start_hours - a.finish_hours).abs() <= 1e-6
                && b.wait_hours <= 1e-6
        };
        if !can_merge {
            i += 1;
            continue;
        }
        let b = steps.remove(i + 1);
        let a = &mut steps[i];
        a.step.active_hours += b.step.active_hours;
        a.step.actions = a.step.actions.saturating_add(b.step.actions);
        a.step.sub_actions = a.step.sub_actions.saturating_add(b.step.sub_actions);
        for (dst, src) in [
            (&mut a.step.inputs, &b.step.inputs),
            (&mut a.step.outputs, &b.step.outputs),
            (&mut a.step.currencies_spent, &b.step.currencies_spent),
            (&mut a.step.currencies_gained, &b.step.currencies_gained),
            (&mut a.bank_withdrawals, &b.bank_withdrawals),
        ] {
            for (k, &v) in src {
                let entry = dst.entry(k.clone()).or_default();
                *entry = entry.saturating_add(v);
            }
        }
        for (k, &v) in &b.step.xp_by_skill {
            *a.step.xp_by_skill.entry(k.clone()).or_default() += v;
        }
        a.finish_hours = b.finish_hours;
        a.next_interaction_hours = b.next_interaction_hours;
        a.leftovers = b.leftovers;
        for ph in phases.iter_mut() {
            if ph.start > i + 1 {
                ph.start -= 1;
            }
            if ph.end > i {
                ph.end -= 1;
            }
        }
    }
}

fn craft_estimates(catalog: &GameCatalog, successful: &[Path]) -> Vec<CraftEstimate> {
    let n = successful.len();
    let mut batches = BTreeMap::new();
    for (i, p) in successful.iter().enumerate() {
        for event in &p.ledger.steps {
            let step = &event.step;
            let id = &step.activity_id;
            let Some(primary) = catalog
                .artisan_recipes
                .get(id)
                .map(|r| &r.products)
                .or_else(|| catalog.herblore_recipes.get(id).map(|r| &r.products))
                .or_else(|| catalog.cooking_recipes.get(id).map(|r| &r.products))
                .or_else(|| catalog.firemaking_recipes.get(id).map(|r| &r.products))
            else {
                continue;
            };
            let (actions, products) = batches
                .entry(id)
                .or_insert_with(|| (vec![0u64; n], BTreeMap::<String, f64>::new()));
            actions[i] += step.actions;
            for (id, amount) in &step.outputs {
                if primary.iter().any(|item| &item.item_id == id) {
                    *products.entry(id.clone()).or_default() += *amount as f64;
                }
            }
        }
    }
    batches
        .into_iter()
        .map(|(id, (actions, mut products))| {
            for value in products.values_mut() {
                *value /= n as f64;
            }
            CraftEstimate {
                recipe_id: id.clone(),
                mean_actions: actions.iter().sum::<u64>() as f64 / n as f64,
                min_actions: *actions.iter().min().unwrap_or(&0),
                max_actions: *actions.iter().max().unwrap_or(&0),
                mean_products: products,
            }
        })
        .collect()
}

fn validate(ctx: &Context<'_>, calibrated: &Path) -> Result<Route> {
    validate_with(ctx, calibrated, |_| {})
}

fn validate_with(
    ctx: &Context<'_>,
    calibrated: &Path,
    observe: impl FnOnce(&[Path]),
) -> Result<Route> {
    let original = Path::new(ctx.req);
    let trials = if calibrated.ops.is_empty()
        || (matches!(calibrated.ops.as_slice(), [Op::Block { .. }])
            && calibrated.ledger.steps.len() == 1)
    {
        1
    } else if ctx.req.deep {
        24
    } else {
        5
    };
    let offset = if calibrated.ops.iter().any(
        |op| matches!(op, Op::Task(t) if matches!(t.execution(), Some(ChainTarget::Combat(_)))),
    ) {
        30_000
    } else {
        10_000
    };
    let results: Vec<_> = (0..trials)
        .into_par_iter()
        .map(|i| {
            if trials == 1 {
                return Ok(calibrated.clone());
            }
            let p = run_ops(
                ctx,
                &original,
                &calibrated.ops,
                SEED + offset + i as u64 * 211,
            )?;
            if let Goal::Item {
                item_id,
                quantity,
                final_bank: true,
            } = &ctx.req.goal
                && p.ledger.profile.owned_pool.bank_quantity(item_id) < *quantity
            {
                return Err(invalid("The final bank target was not met"));
            }
            Ok(p)
        })
        .collect();
    ctx.check()?;
    let mut last_error = String::new();
    let mut successful = Vec::new();
    for r in results {
        match r {
            Ok(p) => successful.push(p),
            Err(e @ SimError::UnsafeRoute(_)) => return Err(e),
            Err(e) => last_error = message(e),
        }
    }
    let completed = successful.len();
    if completed * 100 < trials * 95 {
        return Err(invalid(format!(
            "{} finished {completed}/{trials} replays. {last_error}",
            calibrated.label()
        )));
    }
    successful.sort_by(path_order);
    observe(&successful);
    let hours = successful.iter().map(Path::cost).sum::<f64>() / completed as f64;
    // Use the same completed trials for both parts of the ETA. The
    // displayed example can include a check-in other runs didn't need.
    let wait_hours = successful
        .iter()
        .map(|p| p.ledger.idle_hours())
        .sum::<f64>()
        / completed as f64;
    let p10 = successful[(completed - 1) / 10].cost();
    let p90 = successful[((completed - 1) * 9).div_ceil(10)].cost();
    let crafts = craft_estimates(ctx.catalog(), &successful);
    // Keep conditional instructions even when the displayed representative
    // trial earned the access level without additional training.
    let conditional: BTreeSet<_> = successful
        .iter()
        .flat_map(|path| path.conditions.iter().cloned())
        .collect();
    // Display one internally consistent execution nearest the expected time.
    // Averaging step counts would invent fractional crafts and inventory.
    let mut p = successful
        .into_iter()
        .min_by(|a, b| {
            (a.cost() - hours)
                .abs()
                .total_cmp(&(b.cost() - hours).abs())
        })
        .unwrap();
    let final_levels = p
        .ledger
        .profile
        .skills
        .iter()
        .filter_map(|(id, v)| {
            (ctx.req.profile.skill_level(id) != v.level).then_some((id.clone(), v.level))
        })
        .collect();
    let upgrades = p
        .phases
        .iter()
        .filter(|phase| phase.kind == "Upgrade")
        .map(|phase| phase.label.clone())
        .collect();
    p.warnings.extend(conditional);
    p.warnings.sort();
    p.warnings.dedup();
    coalesce_adjacent_steps(&mut p.ledger.steps, &mut p.phases);
    Ok(Route {
        label: if p.bulk_prep.is_some() {
            format!("Bulk prep → {}", p.label())
        } else {
            p.label()
        },
        bulk_prep: p.bulk_prep,
        hours,
        manual_switches: p.ledger.manual_switches,
        check_ins: p.ledger.check_ins,
        next_interaction_hours: p.ledger.next_interaction_hours,
        wait_hours,
        setup_hours: p.setup_hours,
        upgrade_count: p.upgrades.len(),
        upgrades,
        phases: p.phases,
        steps: p.ledger.steps,
        crafts,
        warnings: p.warnings,
        buffers: p.buffers,
        completed,
        trials,
        p10,
        p90,
        final_levels,
    })
}
fn choose(routes: &mut [Route]) -> (Option<Route>, Option<Route>) {
    let tie = |a: &Route, b: &Route| {
        time_key(a.hours)
            .total_cmp(&time_key(b.hours))
            .then_with(|| a.check_ins.cmp(&b.check_ins))
            .then_with(|| time_key(a.setup_hours).total_cmp(&time_key(b.setup_hours)))
            .then_with(|| b.reliability(a))
            .then_with(|| a.label.cmp(&b.label))
    };
    routes.sort_by(|a, b| a.fastest_order(b).then_with(|| tie(a, b)));
    let Some(first) = routes.first() else {
        return (None, None);
    };
    let simple = routes
        .iter()
        .filter(|r| r.fewer_switches_than(first))
        .min_by(|a, b| {
            a.manual_switches
                .cmp(&b.manual_switches)
                .then_with(|| tie(a, b))
        });
    (Some(first.clone()), simple.cloned())
}
/// Input is sorted by pilot time, breaking ties by switch count. Reserve
/// places for the simplest candidates inside the requested band. Keep the
/// fastest pilot first even if every reserved path yields a bulk variant.
fn replay_order(pilots: &[(f64, u64)], limit: usize) -> Vec<usize> {
    if pilots.len() <= limit || limit < 2 {
        return (0..pilots.len()).collect();
    }
    let (fastest, mut switches) = pilots[0];
    let mut frontier = Vec::new();
    for (index, &(hours, count)) in pilots.iter().enumerate().skip(1) {
        if time_key(hours) > time_key(fastest * 1.05) {
            break;
        }
        if count < switches {
            frontier.push(index);
            switches = count;
        }
    }
    let keep = frontier
        .into_iter()
        .rev()
        .take(limit / 2)
        .collect::<BTreeSet<_>>();
    std::iter::once(0)
        .chain(keep.iter().copied())
        .chain((1..pilots.len()).filter(|i| !keep.contains(i)))
        .collect()
}

pub(super) fn search(ctx: &Context<'_>) -> Result<PlannerReport> {
    if matches!(ctx.req.goal, Goal::Next {}) {
        return next::recommend(ctx);
    }
    let mut s = Search::default();
    candidate_routes(ctx, &mut s)?;
    ctx.check()?;
    s.candidates.sort_by(path_order);
    let candidates = std::mem::take(&mut s.candidates);
    let mut routes = vec![];
    let mut total = 0;
    let combat = matches!(ctx.req.goal, Goal::Combat { .. });
    let limit = if combat {
        candidates.len()
    } else if ctx.req.deep {
        10
    } else {
        3
    };
    let pilots = candidates
        .iter()
        .map(|p| (p.cost(), p.ledger.manual_switches))
        .collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    let mut validated_paths = 0;
    // A discarded pilot (e.g. an unsafe alternative) is not necessarily
    // why the most promising route failed to finish on independent seeds.
    let mut first_replay_error = None;
    // A well-stocked fight can be safe even when the preceding supply
    // order only succeeded on a lucky pilot. Keep the fight statistics and
    // report the separate preparation failure on the corresponding setup.
    let mut failed_blocks = Vec::new();
    let mut passed_blocks = Vec::new();
    for index in replay_order(&pilots, limit) {
        if validated_paths >= limit {
            break;
        }
        let p = &candidates[index];
        let key = (
            p.label(),
            p.ledger
                .steps
                .iter()
                .map(|s| (&s.step.activity_id, &s.step.setup_key))
                .collect::<Vec<_>>(),
        );
        if !combat && !seen.insert(key) {
            continue;
        }
        let block = match p.ops.last() {
            Some(Op::Block { candidate, .. }) => Some(candidate.as_ref()),
            _ => None,
        };
        let calibrated = match calibrate(ctx, p) {
            Ok(v) => v,
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(e) => {
                let detail = message(e);
                if let Some(c) = block {
                    failed_blocks.push((c, detail.clone()));
                }
                s.reject(detail);
                continue;
            }
        };
        let before = routes.len();
        let bulk = bulk_variant(ctx, &calibrated);
        let (bulk_validation, cal_validation) = match bulk {
            Ok(Some(batch)) => {
                total += 2;
                s.evaluated += 1;
                let (b, c) = rayon::join(|| validate(ctx, &batch), || validate(ctx, &calibrated));
                (Some(Ok(b)), c)
            }
            Ok(None) => {
                total += 1;
                (None, validate(ctx, &calibrated))
            }
            Err(err) => {
                ctx.check()?;
                total += 1;
                (Some(Err(err)), validate(ctx, &calibrated))
            }
        };
        match bulk_validation {
            Some(Ok(Ok(r))) => routes.push(r),
            Some(Ok(Err(SimError::Cancelled))) => return Err(SimError::Cancelled),
            Some(Ok(Err(e))) => s.reject(format!("Bulk preparation · {}", message(e))),
            Some(Err(err)) => s.reject(format!("Staged preparation needed · {}", message(err))),
            None => {}
        }
        match cal_validation {
            Ok(route) => routes.push(route),
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(e) => {
                let detail = message(e);
                if let Some(c) = block {
                    failed_blocks.push((c, detail.clone()));
                }
                first_replay_error.get_or_insert_with(|| detail.clone());
                s.reject(detail);
            }
        }
        // Both schedules refine the same pilot. Never spend two places
        // on one path or let a failed validation exclude the next path.
        if routes.len() > before {
            validated_paths += 1;
            if let Some(c) = block {
                passed_blocks.push(c);
            }
        }
    }
    ctx.check()?;
    for candidate in &mut s.combat {
        if !passed_blocks.iter().any(|c| *c == candidate)
            && let Some((_, reason)) = failed_blocks.iter().find(|(c, _)| *c == candidate)
        {
            candidate.feasible = false;
            candidate.actionable_reasons.push(format!(
                "The full route failed validation. {reason} Check the required supplies and prerequisites before starting."
            ));
        }
    }
    let (fastest, fewer_switches) = choose(&mut routes);
    let mut warnings = Vec::new();
    if routes
        .iter()
        .any(|r| r.steps.iter().any(|s| s.step.passive_hours > 0.))
    {
        warnings.push(
            "Fresh passive cycles assumed. A ready harvest can remove up to one cycle of waiting."
                .into(),
        );
    }
    if validated_paths < candidates.len() {
        warnings.push(format!(
            "{} candidate paths, {} validation runs including schedule variants. Other methods or setups may be faster.",
            candidates.len(),
            total
        ));
    }
    if routes.is_empty()
        && let Some(detail) = first_replay_error
    {
        s.rejected.retain(|reason| reason != &detail);
        s.rejected.insert(0, detail);
        s.rejected.truncate(64);
    }
    if routes.is_empty() && s.rejected.is_empty() {
        s.reject("No eligible route met the goal and safety requirements.");
    }
    let alternatives = routes
        .iter()
        .skip(1)
        .take(12)
        .map(|r| Comparison {
            label: r.label.clone(),
            hours: r.hours,
            manual_switches: r.manual_switches,
            setup_hours: r.setup_hours,
        })
        .collect();
    Ok(PlannerReport {
        deep: ctx.req.deep,
        next: None,
        guide: None,
        fastest,
        fewer_switches,
        alternatives,
        rejected: s.rejected,
        evaluated: s.evaluated,
        validated: routes.len(),
        warnings,
        combat: s.combat,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planner_upgrade_limits_count_reservations_and_distinct_nodes() {
        let req = PlannerRequest {
            profile: PlayerProfile::default(),
            goal: Goal::Next {},
            max_upgrades: 2,
            setup_hours: 1.,
            excluded_skills: BTreeSet::new(),
            deep: true,
        };
        let mut path = Path::new(&req);
        path.upgrades.insert("node:committed".into());
        path.reserved_upgrades
            .extend(["node:committed".into(), "node:pending".into()]);
        let mut candidate = UpgradeCandidate {
            id: "study".into(),
            label: "Study".into(),
            prep: vec![],
            setup: upgrades::UpgradeSetup::AstrologyNodes {
                constellation_id: "stars".into(),
                minor_nodes: vec!["pending".into(), "new".into(), "new".into()],
                major_node: None,
            },
            target_skill_ids: BTreeSet::new(),
        };
        assert_eq!(path.upgrades.len(), 1);
        assert_eq!(path.upgrade_count(), req.max_upgrades);
        assert_eq!(path.upgrade_count_with(&path.upgrade_keys(&candidate)), 3);

        path.ledger
            .profile
            .astrology_constellations
            .entry("stars".into())
            .or_default()
            .unlocked_minor_nodes
            .insert("new".into());
        assert_eq!(
            path.upgrade_count_with(&path.upgrade_keys(&candidate)),
            req.max_upgrades
        );

        candidate.setup = upgrades::UpgradeSetup::CombatStance {
            stance_id: "stance".into(),
        };
        assert_eq!(
            path.upgrade_count_with(&path.upgrade_keys(&candidate)),
            req.max_upgrades
        );
    }

    #[test]
    fn planner_upgrade_limits_required_training_only_charges_eta() {
        const MINING: &str = "MelvorBase:Mining";
        let mut catalog = GameCatalog::default();
        catalog.mining_recipes.insert(
            "rock".into(),
            mi2_data::MiningRecipe {
                id: "rock".into(),
                display_name: "Rock".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 100.,
                base_interval: 1000.,
                base_product_chance: 1.,
                product: mi2_data::ItemQty {
                    item_id: "ore".into(),
                    quantity: 1,
                },
                random_products_per_hit: vec![],
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let runner = SimRunner::new(catalog.into(), PlayerProfile::default());
        let req = PlannerRequest {
            profile: PlayerProfile::default(),
            goal: Goal::Item {
                item_id: "ore".into(),
                quantity: 1,
                final_bank: true,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: BTreeSet::from([MINING.into()]),
            deep: false,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let path = Path::new(&req);
        let actions = vec![method(
            ChainTarget::SkillAction(SkillActionTarget::Mining {
                recipe_id: "rock".into(),
            }),
            None,
            "Mine rock".into(),
            MINING,
            2,
            &req.profile,
        )];
        let gate = |required| Op::Gate {
            skill: MINING.into(),
            level: 2,
            required,
            actions: actions.clone(),
        };
        let required = run_ops(&ctx, &path, &[gate(true)], SEED).unwrap();
        assert!(required.cost() > 0.);
        assert_eq!(required.upgrade_count(), 0);
        assert_eq!(required.setup_hours, 0.);
        let excluded = run_ops(&ctx, &path, &[gate(false)], SEED).err().unwrap();
        assert!(excluded.to_string().contains("excluded skill"));

        let mut optional_req = req.clone();
        optional_req.excluded_skills.clear();
        optional_req.max_upgrades = 1;
        let ctx = Context {
            req: &optional_req,
            ..ctx
        };
        assert!(run_ops(&ctx, &path, &[gate(false)], SEED).is_err());

        let optional_req = PlannerRequest {
            setup_hours: 1.,
            ..optional_req.clone()
        };
        let ctx = Context {
            req: &optional_req,
            ..ctx
        };
        let optional = run_ops(&ctx, &path, &[gate(false)], SEED).unwrap();
        assert_eq!(optional.upgrade_count(), 1);
        assert_eq!(optional.setup_hours, required.cost());

        let mut reserved = path;
        reserved.reserved_upgrades.insert("outer".into());
        assert!(run_ops(&ctx, &reserved, &[gate(false)], SEED).is_err());
    }

    fn sample(hours: f64, switches: u64) -> Route {
        Route {
            label: format!("{hours}"),
            hours,
            next_interaction_hours: hours,
            wait_hours: 0.,
            manual_switches: switches,
            check_ins: 0,
            setup_hours: 0.,
            upgrade_count: 0,
            upgrades: vec![],
            phases: vec![],
            steps: vec![],
            crafts: vec![],
            warnings: vec![],
            buffers: vec![],
            bulk_prep: None,
            completed: 24,
            trials: 24,
            p10: hours,
            p90: hours,
            final_levels: BTreeMap::new(),
        }
    }
    #[test]
    fn combat_receipts_check_individual_and_whole_combat_exclusions() {
        let mut catalog = GameCatalog::default();
        for key in ["Attack", "Magic", "Hitpoints"] {
            let id = format!("MelvorBase:{key}");
            catalog.skills.insert(
                id.clone(),
                mi2_data::Skill {
                    id,
                    display_name: key.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: true,
                    requirements: vec![],
                },
            );
        }
        let mut step = TimedStep {
            skill_id: "MelvorBase:Combat".into(),
            xp_by_skill: BTreeMap::from([
                ("MelvorBase:Attack".into(), 4.),
                ("MelvorBase:Magic".into(), 0.),
                ("MelvorBase:Hitpoints".into(), 1.),
            ]),
            ..Default::default()
        };
        let banned = |ids: &[&str], step: &TimedStep| {
            let set = ids.iter().map(|s| s.to_string()).collect();
            upgrades::excludes_step(&catalog, &set, step)
        };
        assert!(banned(&["MelvorBase:Hitpoints"], &step));
        assert!(banned(&["Attack"], &step));
        assert!(!banned(&["MelvorBase:Magic"], &step));
        step.xp_by_skill.clear();
        assert!(banned(&["Combat"], &step));
        assert!(banned(&["Attack", "Magic", "Hitpoints"], &step));
        step.skill_id = "MelvorBase:Magic".into();
        assert!(banned(&["MelvorBase:Combat"], &step));
        step.skill_id = "MelvorBase:Mining".into();
        assert!(!banned(&["Combat"], &step));
    }

    #[test]
    fn replay_fastest_and_in_band_switch_options_before_slow_outliers() {
        let pilots = [(1., 2), (1.01, 2), (1.03, 1), (2., 0)];
        assert_eq!(replay_order(&pilots, 3), [0, 2, 1, 3]);
        let pilots = (0..=12)
            .map(|i| (1. + i as f64 / 100., 12 - i))
            .collect::<Vec<_>>();
        let order = replay_order(&pilots, 10);
        assert_eq!(&order[..6], &[0, 1, 2, 3, 4, 5]);
        assert_eq!(order.into_iter().collect::<BTreeSet<_>>().len(), 13);
        assert!(replay_order(&[], 0).is_empty());
    }

    #[test]
    fn guide_alternatives_use_unrounded_times_and_completion_rates() {
        let best = sample(4., 8);
        assert!(sample(4. + 10. / 60., 4).fewer_switches_than(&best));
        assert!(!sample(4. + 13. / 60., 4).fewer_switches_than(&best));
        assert!(!sample(4.2 + 1e-12, 4).fewer_switches_than(&best));
        let mut lucky = sample(3., 1);
        lucky.trials = 16;
        lucky.completed = 15;
        assert!(!lucky.fewer_switches_than(&best));
        assert_eq!(
            choose(&mut [lucky.clone(), best.clone()]).0.unwrap().hours,
            4.
        );
        lucky.completed = 16;
        assert!(lucky.fewer_switches_than(&best));
        assert_eq!(choose(&mut [lucky, best]).0.unwrap().hours, 3.);
    }

    #[test]
    fn band_is_inclusive_and_recomputed_after_a_faster_candidate() {
        let mut candidates = vec![
            sample(4.2, 2),
            sample(4.2000001, 1),
            sample(4., 6),
            sample(4.15, 4),
        ];
        let (a, b) = choose(&mut candidates);
        assert_eq!(a.unwrap().manual_switches, 6);
        assert_eq!(b.unwrap().manual_switches, 2);
        candidates.push(sample(3.95, 8));
        assert_eq!(choose(&mut candidates).1.unwrap().manual_switches, 6);
        candidates.push(sample(3.94, 1));
        assert!(choose(&mut candidates).1.is_none());
    }

    #[test]
    fn depleted_zero_stock_ammo_and_thrown_weapon_are_not_treated_as_owned() {
        const RANGED: &str = "MelvorBase:Ranged";
        const WEAPON_SLOT: &str = "MelvorBase:Weapon";
        const AMMO_SLOT: &str = "MelvorBase:Ammo";
        const BOW: &str = "MelvorBase:Shortbow";
        const ARROW: &str = "MelvorBase:BronzeArrow";
        const KNIFE: &str = "MelvorBase:BronzeKnife";

        let mut catalog = GameCatalog::default();
        catalog.equipment_slots.insert(
            WEAPON_SLOT.into(),
            mi2_data::EquipmentSlot {
                id: WEAPON_SLOT.into(),
                display_name: "Weapon".into(),
                fits_type: "MelvorBase:Weapon".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.equipment_slots.insert(
            AMMO_SLOT.into(),
            mi2_data::EquipmentSlot {
                id: AMMO_SLOT.into(),
                display_name: "Ammo".into(),
                fits_type: "MelvorBase:Ammo".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Rapid".into(),
            mi2_data::AttackStance {
                id: "MelvorBase:Rapid".into(),
                display_name: "Rapid".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Ranged".into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![mi2_data::DamageExperienceGain {
                    skill_id: RANGED.into(),
                    experience_per_damage: 1.0,
                }],
                bonuses: None,
            },
        );
        for (wt, stance) in [
            ("MelvorBase:Bow", "MelvorBase:Rapid"),
            ("MelvorBase:Thrown", "MelvorBase:Rapid"),
        ] {
            catalog.weapon_types.insert(
                wt.into(),
                mi2_data::WeaponType {
                    id: wt.into(),
                    display_name: wt.into(),
                    stances: vec![stance.into()],
                },
            );
        }
        catalog.items.insert(
            BOW.into(),
            mi2_data::Item {
                id: BOW.into(),
                display_name: "Shortbow".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Weapon".into(),
                        occupies_slots: vec![WEAPON_SLOT.into()],
                        requirements: vec![],
                        stats: Default::default(),
                        bonuses: None,
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    weapon: Some(mi2_data::WeaponCapability {
                        weapon_type: "MelvorBase:Bow".into(),
                        damage_type: String::new(),
                        elements: vec![],
                        required_ammo_type: Some("MelvorBase:Arrow".into()),
                    }),
                    ..Default::default()
                },
            },
        );
        catalog.items.insert(
            ARROW.into(),
            mi2_data::Item {
                id: ARROW.into(),
                display_name: "Bronze Arrow".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Ammo".into(),
                        occupies_slots: vec![AMMO_SLOT.into()],
                        requirements: vec![],
                        stats: Default::default(),
                        bonuses: None,
                        can_equip_quantity: true,
                        attacks: vec![],
                        ammo_type: Some("MelvorBase:Arrow".into()),
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            },
        );
        catalog.items.insert(
            KNIFE.into(),
            mi2_data::Item {
                id: KNIFE.into(),
                display_name: "Bronze Knife".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Weapon".into(),
                        occupies_slots: vec![WEAPON_SLOT.into()],
                        requirements: vec![],
                        stats: Default::default(),
                        bonuses: None,
                        can_equip_quantity: true,
                        attacks: vec![],
                        ammo_type: Some("MelvorBase:Knife".into()),
                        consumes_on: vec![],
                    }),
                    weapon: Some(mi2_data::WeaponCapability {
                        weapon_type: "MelvorBase:Thrown".into(),
                        damage_type: String::new(),
                        elements: vec![],
                        required_ammo_type: Some("MelvorBase:Knife".into()),
                    }),
                    ..Default::default()
                },
            },
        );
        catalog.shop_purchases.insert(
            "MelvorBase:BuyArrow".into(),
            mi2_data::ShopPurchase {
                id: "MelvorBase:BuyArrow".into(),
                display_name: "Buy Bronze Arrow".into(),
                description: None,
                icon: String::new(),
                subcategory: "MelvorBase:General".into(),
                costs: mi2_data::CostBundle {
                    currencies: vec![mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    }],
                    items: vec![],
                },
                provides: mi2_data::ShopProvides {
                    items: vec![mi2_data::ItemQty {
                        item_id: ARROW.into(),
                        quantity: 10,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                requirements: vec![],
                display_requirements: vec![],
                allow_bulk_purchase: true,
                default_buy_limit: 0,
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(RANGED, 1);
        profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 100);
        // Previously owned Bow, BronzeArrow, and BronzeKnife, but both consumables
        // are now depleted to 0 stock.
        profile.owned_pool.owned_items.insert(BOW.into());
        profile.owned_pool.owned_items.insert(ARROW.into());
        profile.owned_pool.owned_items.insert(KNIFE.into());
        profile
            .skill_loadouts
            .entry("MelvorBase:Combat".into())
            .or_default()
            .equipment
            .insert(AMMO_SLOT.into(), ARROW.into());

        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: RANGED.into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let runner = SimRunner::new(catalog.into(), profile);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };

        let weapon_slot = upgrades::UpgradeSlot::Equipment(WEAPON_SLOT.into());
        let ammo_slot = upgrades::UpgradeSlot::Equipment(AMMO_SLOT.into());
        assert!(ctx.starter_owned(&req.profile, BOW, Some(&weapon_slot)));
        assert!(!ctx.starter_owned(&req.profile, ARROW, Some(&ammo_slot)));
        assert!(!ctx.starter_owned(&req.profile, KNIFE, Some(&weapon_slot)));
        assert!(!ctx.starter_owned(&req.profile, ARROW, None));
        assert!(!ctx.starter_owned(&req.profile, KNIFE, None));

        let path = Path::new(&req);
        let funded = ctx
            .training_ammo(&path, RANGED)
            .expect("training_ammo must restock depleted arrows");
        assert!(
            funded.ledger.profile.owned_pool.consumable_quantity(ARROW) > 0,
            "training_ammo must acquire positive arrow stock instead of treating 0-stock owned_items as ready"
        );

        let mut starter_path = Path::new(&req);
        ctx.make_starter(&mut starter_path, ARROW, "shop:MelvorBase:BuyArrow", SEED)
            .expect("make_starter must purchase depleted arrows");
        assert!(
            starter_path
                .ledger
                .profile
                .owned_pool
                .consumable_quantity(ARROW)
                > 0,
            "make_starter must not short-circuit when consumable_quantity == 0"
        );
    }

    #[test]
    fn extend_training_recalibrates_hunting_trap_buffer_from_pre_split_level() {
        const HUNTING: &str = "MelvorBase:Hunting";
        const TRAP: &str = "MelvorBase:BasicTrap";
        const ANIMAL: &str = "MelvorBase:Rabbit";

        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            HUNTING.into(),
            mi2_data::Skill {
                id: HUNTING.into(),
                display_name: "Hunting".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.items.insert(
            TRAP.into(),
            mi2_data::Item {
                id: TRAP.into(),
                display_name: "Basic Trap".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: mi2_data::ItemCapabilities {
                    hunting_trap: Some(mi2_data::HuntingTrapCapability {
                        trap_type: "MelvorBase:Snare".into(),
                        trap_bonuses: vec![],
                        fail_bonuses: vec![],
                    }),
                    ..Default::default()
                },
            },
        );
        catalog.shop_purchases.insert(
            "MelvorBase:BuyTrap".into(),
            mi2_data::ShopPurchase {
                id: "MelvorBase:BuyTrap".into(),
                display_name: "Buy Basic Trap".into(),
                description: None,
                icon: String::new(),
                subcategory: "MelvorBase:General".into(),
                costs: mi2_data::CostBundle {
                    currencies: vec![mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    }],
                    items: vec![],
                },
                provides: mi2_data::ShopProvides {
                    items: vec![mi2_data::ItemQty {
                        item_id: TRAP.into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                requirements: vec![],
                display_requirements: vec![],
                allow_bulk_purchase: true,
                default_buy_limit: 0,
            },
        );
        catalog.hunting_animals.insert(
            ANIMAL.into(),
            mi2_data::HuntingAnimal {
                id: ANIMAL.into(),
                display_name: "Rabbit".into(),
                icon: String::new(),
                location: String::new(),
                tool: None,
                preferred_bait: None,
                bait_modifier_template: vec![],
                trap_type: Some("MelvorBase:Snare".into()),
                base_experience: 10.0,
                log_to_journal: false,
                base_journal_tracking_experience: 0.0,
                base_journal_trapping_experience: 0.0,
                base_min_tracking_steps: 1,
                base_max_tracking_steps: 1,
                base_min_track_interval: 1000.0,
                base_max_track_interval: 1000.0,
                base_min_trap_interval: 1000.0,
                base_max_trap_interval: 1000.0,
                base_track_success_chance: 100.0,
                base_trap_success_chance: 80.0,
                products: vec![],
                surveying_products: vec![],
                rare_species: vec![],
                base_rare_species_chance: 0.0,
                enable_trapless: false,
                trapless_bonuses: vec![],
                trapless_requirements: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(HUNTING, 1);
        profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 10_000);
        let lo = SkillLoadout {
            trap: Some(mi2_data::profile::ConsumableSlotConfig::new(
                TRAP,
                mi2_data::profile::DepletionMode::SelfSustain,
            )),
            ..Default::default()
        };
        profile.skill_loadouts.insert(HUNTING.into(), lo.clone());

        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: HUNTING.into(),
                level: 4,
                pin: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let runner = SimRunner::new(catalog.into(), profile);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let prefix = Path::new(&req);

        // Stage 1: train Hunting 1 -> 3
        let mut op_to_3 = method(
            ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: ANIMAL.into(),
            }),
            Some(lo.clone()),
            "Hunt Rabbit".into(),
            HUNTING,
            3,
            &prefix.ledger.profile,
        );
        if let Op::Skill(batch) = &mut op_to_3 {
            batch
                .calibrate(&ctx, &prefix.ledger.profile)
                .expect("calibrate 1 -> 3");
        }
        let path_at_3 = run_ops(&ctx, &prefix, &[op_to_3], SEED).expect("run Hunting 1 -> 3");
        assert!(path_at_3.ledger.profile.skill_level(HUNTING) >= 3);

        // Stage 2: calibrate Hunting 3 -> 4 at level 3 (buffer only covers 3 -> 4, far too small for 1 -> 4).
        let mut op_to_4 = method(
            ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: ANIMAL.into(),
            }),
            Some(lo),
            "Hunt Rabbit".into(),
            HUNTING,
            4,
            &path_at_3.ledger.profile,
        );
        let stale_traps = if let Op::Skill(batch) = &mut op_to_4 {
            batch
                .calibrate(&ctx, &path_at_3.ledger.profile)
                .expect("calibrate 3 -> 4");
            batch
                .buffer
                .as_ref()
                .and_then(|b| b.recommended.get(TRAP))
                .copied()
                .unwrap_or(0)
        } else {
            unreachable!()
        };
        assert!(stale_traps > 0);

        let merged = extend_training(&ctx, &prefix, &path_at_3, &op_to_4)
            .expect("extend_training should merge adjacent Hunting batches")
            .expect("merged Hunting 1 -> 4 must recalibrate trap buffer from level 1 without depleting traps");
        assert!(merged.ledger.profile.skill_level(HUNTING) >= 4);
        let merged_traps = merged
            .ops
            .last()
            .and_then(|op| match op {
                Op::Skill(b) => b
                    .buffer
                    .as_ref()
                    .and_then(|buf| buf.recommended.get(TRAP))
                    .copied(),
                _ => None,
            })
            .unwrap_or(0);
        assert!(
            merged_traps > stale_traps,
            "recalibrated 1->4 buffer ({merged_traps}) must exceed stale 3->4 buffer ({stale_traps})"
        );
    }

    #[test]
    fn prepare_recipe_sizes_inputs_for_remaining_deficit_and_finish_supply_unlocks_partial_ingredient()
     {
        const MINING: &str = "MelvorBase:Mining";
        const SMITHING: &str = "MelvorBase:Smithing";
        const PEBBLE: &str = "MelvorBase:Pebble";
        const ORE: &str = "MelvorBase:CopperOre";
        const BAR: &str = "MelvorBase:CopperBar";

        let mut catalog = GameCatalog::default();
        for (id, name) in [(MINING, "Mining"), (SMITHING, "Smithing")] {
            catalog.skills.insert(
                id.into(),
                mi2_data::Skill {
                    id: id.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: false,
                    requirements: vec![],
                },
            );
        }
        for (id, name) in [(PEBBLE, "Pebble"), (ORE, "Copper Ore"), (BAR, "Copper Bar")] {
            catalog.items.insert(
                id.into(),
                mi2_data::Item {
                    id: id.into(),
                    display_name: name.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 0,
                    },
                    bank_tags: vec![],
                    ignore_completion: false,
                    capabilities: Default::default(),
                },
            );
        }
        catalog.mining_recipes.insert(
            "MelvorBase:MinePebble".into(),
            mi2_data::MiningRecipe {
                id: "MelvorBase:MinePebble".into(),
                display_name: "Mine Pebble".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 100.0,
                base_interval: 1000.0,
                base_product_chance: 1.0,
                product: mi2_data::ItemQty {
                    item_id: PEBBLE.into(),
                    quantity: 1,
                },
                random_products_per_hit: vec![],
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.mining_recipes.insert(
            "MelvorBase:MineCopper".into(),
            mi2_data::MiningRecipe {
                id: "MelvorBase:MineCopper".into(),
                display_name: "Mine Copper".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 50.0,
                base_interval: 1000.0,
                base_product_chance: 1.0,
                product: mi2_data::ItemQty {
                    item_id: ORE.into(),
                    quantity: 1,
                },
                random_products_per_hit: vec![],
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: vec![mi2_data::requirements::Requirement {
                    is_or: false,
                    kind: mi2_data::requirements::RequirementKind::Level {
                        skill_id: MINING.into(),
                        level: 2,
                    },
                }],
                display_requirements: vec![],
            },
        );
        catalog.artisan_recipes.insert(
            "MelvorBase:SmeltCopper".into(),
            mi2_data::ArtisanRecipe {
                id: "MelvorBase:SmeltCopper".into(),
                skill_id: SMITHING.into(),
                display_name: "Smelt Copper".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                steps: 1,
                ingredients: mi2_data::CostBundle {
                    currencies: vec![],
                    items: vec![mi2_data::ItemQty {
                        item_id: ORE.into(),
                        quantity: 2,
                    }],
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: BAR.into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let catalog = std::sync::Arc::new(catalog);
        let bar_target = ChainTarget::Item {
            item_id: BAR.into(),
        };

        // Part A: prepare_recipe with 90/100 bars already in bank must procure ore only for 10 bars (20 ore), not 100 (200 ore).
        let mut profile_a = PlayerProfile::default();
        profile_a.set_skill_level(MINING, 2);
        profile_a.set_skill_level(SMITHING, 1);
        profile_a.owned_pool.bank_quantities.insert(BAR.into(), 90);
        let bar_source = catalog
            .acquisition_index
            .planning_sources_for_item(BAR, &profile_a)
            .into_iter()
            .find(|s| s.source_id.contains("SmeltCopper"))
            .expect("SmeltCopper source");
        let req_a = PlannerRequest {
            profile: profile_a.clone(),
            goal: Goal::Item {
                item_id: BAR.into(),
                quantity: 100,
                final_bank: true,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let runner_a = SimRunner::new(catalog.clone(), profile_a);
        let ctx_a = Context {
            runner: &runner_a,
            req: &req_a,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req_a.goal),
        };
        let start_a = Path::new(&req_a);
        let out_a = ctx_a
            .prepare_recipe(&start_a, &bar_source, &bar_target, 100, SEED)
            .expect("prepare_recipe should cover the 10-bar deficit");
        assert!(out_a.ledger.profile.owned_pool.bank_quantity(BAR) >= 100);
        let ore_mined: u64 = out_a
            .ledger
            .steps
            .iter()
            .filter_map(|s| s.step.outputs.get(ORE))
            .sum();
        assert!(
            ore_mined <= 30,
            "prepare_recipe must procure ore for the 10-bar deficit (~20 ore), not 100 bars (200 ore); got {ore_mined}"
        );

        // Part B: finish_supply with >=1 action of ore banked (2 >= 2) but < full remaining (20)
        // and Mining Lv 1 (CopperOre locked behind Mining Lv 2) must route through prepare_recipe
        // to train Mining 1 -> 2 and finish all 10 bars.
        let mut profile_b = PlayerProfile::default();
        profile_b.set_skill_level(MINING, 1);
        profile_b.set_skill_level(SMITHING, 1);
        profile_b.owned_pool.bank_quantities.insert(ORE.into(), 2);
        let req_b = PlannerRequest {
            profile: profile_b.clone(),
            goal: Goal::Item {
                item_id: BAR.into(),
                quantity: 10,
                final_bank: true,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let runner_b = SimRunner::new(catalog, profile_b);
        let ctx_b = Context {
            runner: &runner_b,
            req: &req_b,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req_b.goal),
        };
        let mut path_b = Path::new(&req_b);
        ctx_b
            .finish_supply(&mut path_b, &bar_source, &bar_target, 10, SEED)
            .expect("finish_supply must unlock CopperOre via prepare_recipe even when >=1 action of ore is banked");
        assert!(path_b.ledger.profile.skill_level(MINING) >= 2);
        assert!(path_b.ledger.profile.owned_pool.bank_quantity(BAR) >= 10);
    }
}
