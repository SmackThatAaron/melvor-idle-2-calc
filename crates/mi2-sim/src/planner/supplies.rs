//! Batch production, procurement and out-of-sample checks. Keep demand vectors
//! intact so two stacks are never classified independently as "95% enough".
pub(super) mod timeline;

use super::*;
use crate::skills::{SkillSimConfig, SkillTrialOutcome, SkillTrials, StopCondition, StopReason};
use crate::stock::{add, covers, proposal, skill_consumables, skill_costs};
use mi2_data::profile::DepletionMode;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
const PRAYER: &str = "MelvorBase:PrayerPoints";

impl combat::CombatSupplyVector {
    pub(super) fn order(&self) -> Stock {
        let mut order = self.items.clone();
        if self.prayer_points > 0 {
            order.insert(PRAYER.into(), self.prayer_points);
        }
        order
    }
}

/// Settle a simulated skill only once its full bill is affordable. A
/// productive depletion is a paid segment, never completion of its parent goal.
pub(super) fn apply_skill(
    ledger: &mut ledger::Ledger,
    catalog: &GameCatalog,
    mut out: SkillTrialOutcome,
    label: &str,
    setup_key: String,
    restock: bool,
) -> Result<()> {
    if out.stop_reason == StopReason::Cancelled {
        return Err(SimError::Cancelled);
    }
    if out.deaths > 0
        || matches!(
            out.stop_reason,
            StopReason::InvalidTarget
                | StopReason::PlayerDied
                | StopReason::MaxDurationSafetyCap
                | StopReason::MissingRequiredInput
                | StopReason::BankFull
        )
        || (!restock
            && matches!(
                out.stop_reason,
                StopReason::IngredientsDepleted | StopReason::RequiredConsumableDepleted
            ))
    {
        return Err(invalid(format!(
            "{label} stopped early ({:?})",
            out.stop_reason
        )));
    }
    let mut inputs = std::mem::take(&mut out.ingredients_consumed);
    add(&mut inputs, &out.consumables_consumed);
    let mut outputs = std::mem::take(&mut out.items_produced);
    add(&mut outputs, &out.byproducts_produced);
    let step = TimedStep {
        skill_id: out.skill_id.clone(),
        activity_id: std::mem::take(&mut out.target_id),
        label: label.into(),
        setup_key,
        active_hours: out.elapsed_hours,
        actions: out.actions_completed,
        sub_actions: out.sub_actions_performed,
        inputs,
        outputs,
        currencies_spent: std::mem::take(&mut out.currency_spent),
        currencies_gained: std::mem::take(&mut out.currency_gained),
        xp_by_skill: std::mem::take(&mut out.xp_gained),
        complete: true,
        ..Default::default()
    };
    if !ledger.apply_timed(catalog, step)? {
        return Err(invalid(format!("{label} could not be funded")));
    }
    carry_progress(&mut ledger.profile, &out);
    ledger::credit_tasks(catalog, &mut ledger.profile, &out.mastery_increments);
    Ok(())
}
#[derive(Clone)]
pub(super) struct Batch {
    pub target: SkillActionTarget,
    pub setup: SkillLoadout,
    pub stop: StopCondition,
    pub label: String,
    pub buffer: Option<Buffer>,
    /// Absolute item goals may be specific to the producing action.
    /// Unscoped item goals use the general bank discovery counter.
    pub item_statistic: Option<String>,
    pub mastery: Option<ledger::MasteryStep>,
    pub guard_hours: Option<f64>,
}
fn optional_slots(
    setup: &SkillLoadout,
) -> impl Iterator<Item = &mi2_data::profile::ConsumableSlotConfig> {
    [
        setup.bait.as_ref(),
        setup.potion.as_ref(),
        setup.food.as_ref(),
        setup.ammo.as_ref(),
    ]
    .into_iter()
    .flatten()
    .chain(setup.extra_consumables.values())
}
fn procured_consumable_ids<'a>(
    out: &SkillTrialOutcome,
    setup: &'a SkillLoadout,
) -> BTreeSet<&'a str> {
    let mut ids = BTreeSet::new();
    let hazardous = matches!(
        out.skill_id.as_str(),
        "MelvorBase:Agility" | "MelvorBase:Thieving"
    );
    if hazardous && let Some(food) = setup.food.as_ref().filter(|f| f.enabled) {
        ids.insert(food.item_id.as_str());
    }
    if out.skill_id == "MelvorBase:Hunting" {
        if let Some(bait) = setup.bait.as_ref().filter(|b| b.enabled) {
            ids.insert(bait.item_id.as_str());
        }
        if !setup.trapless_enabled
            && let Some(trap) = setup.trap.as_ref().filter(|t| t.enabled)
        {
            ids.insert(trap.item_id.as_str());
        }
    }
    for slot in optional_slots(setup).chain(setup.trap.iter()) {
        if slot.enabled && slot.depletion_mode == DepletionMode::SelfSustain {
            ids.insert(slot.item_id.as_str());
        }
    }
    ids
}

fn demand(out: &SkillTrialOutcome, setup: &SkillLoadout) -> Stock {
    let mut need = skill_costs(out);
    let procured = procured_consumable_ids(out, setup);
    if !procured.is_empty() {
        for (id, qty) in skill_consumables(out, setup) {
            if procured.contains(id.as_str()) {
                *need.entry(id).or_default() += qty;
            }
        }
    }
    // Equipped food provides its passive stats before the first Auto-Eat.
    // Preserve one serving even on a pilot that never needed to heal.
    if matches!(
        out.skill_id.as_str(),
        "MelvorBase:Agility" | "MelvorBase:Thieving"
    ) && let Some(food) = setup.food.as_ref().filter(|f| f.enabled)
    {
        let n = need.entry(food.item_id.clone()).or_default();
        *n = (*n).max(1);
    }
    // A trap is charged or recorded as preserved on every attempted placement.
    // An unused trap (e.g. Trapless) needs no reserve.
    for slot in optional_slots(setup) {
        if slot.enabled && slot.depletion_mode == DepletionMode::SelfSustain {
            let min = need.entry(slot.item_id.clone()).or_default();
            *min = (*min).max(1);
        }
    }
    need
}
fn is_currency(catalog: &GameCatalog, p: &PlayerProfile, id: &str) -> bool {
    catalog.currencies.contains_key(id)
        || crate::chain::is_gp_currency(id)
        || id == PRAYER
        || p.owned_pool.currencies.contains_key(id)
}
fn set_stock(profile: &mut PlayerProfile, catalog: &GameCatalog, stock: &Stock) {
    for (id, &n) in stock {
        if is_currency(catalog, profile, id) {
            let key = ledger::currency_balance_key(profile, id);
            profile
                .owned_pool
                .set_currency(key, n.min(i64::MAX as u64) as i64);
        } else {
            profile.owned_pool.set_bank_quantity(id, n);
            profile.owned_pool.set_consumable_quantity(id, n);
        }
    }
}
pub(super) fn carry_progress(p: &mut PlayerProfile, out: &SkillTrialOutcome) {
    use crate::skills::{agility_technique_xp_for_level, hunting_journal_xp_for_level};
    if let Some(hp) = out.final_hp {
        p.current_hp = Some(hp);
    }
    if let Some(blocked) = out.final_hunting_survey_blocked {
        p.hunting_survey_blocked = blocked;
    }
    if let Some(stacks) = &out.final_overgrowth {
        p.woodcutting_overgrowth.clone_from(stacks);
    }
    crate::skills::hunting::credit_species(p, &out.hunting_traps_by_species);
    for (id, gain) in &out.hunting_journal_xp_gained {
        let entry = p.hunting_journal.entry(id.clone()).or_default();
        entry.journal_xp = entry
            .journal_xp
            .max(hunting_journal_xp_for_level(entry.journal_level))
            + gain;
        if let Some(lvl) = out.final_hunting_journal_levels.get(id) {
            entry.journal_level = *lvl;
        }
    }
    for (id, gain) in &out.agility_technique_xp_gained {
        let entry = p.agility_techniques.entry(id.clone()).or_default();
        entry.xp = entry.xp.max(agility_technique_xp_for_level(entry.level)) + gain;
        if let Some(lvl) = out.final_agility_technique_levels.get(id) {
            entry.level = *lvl;
        }
    }
    for (id, n) in &out.final_astrology_knowledge {
        p.astrology_constellations
            .entry(id.clone())
            .or_default()
            .knowledge = *n;
    }
    for event in crate::skills::events::after_skill(p, out) {
        event.apply(p);
    }
}
enum MeasureErr {
    Cancelled,
    Calib(ledger::CalibErr),
}

pub(super) fn remaining_task(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    id: &str,
    target: u64,
) -> u64 {
    let saved = profile.mastery_guild_task_progress.get(skill);
    let mut progress = 0.0_f64;
    let mut cur = Some(id);
    let mut visited = BTreeSet::new();
    while let Some(key) = cur {
        if !visited.insert(key) {
            break;
        }
        let task = catalog.mastery_guild_tasks.get(key);
        if let Some(entry) = saved.and_then(|m| m.get(key)) {
            progress = progress.max(entry.progress);
            if entry.completed {
                let cap = task
                    .and_then(|t| t.goal.as_ref())
                    .and_then(|g| g["Data"]["MaxProgress"].as_f64())
                    .unwrap_or(0.);
                progress = progress.max(cap);
            }
        }
        cur = task.and_then(|t| t.linked_task.as_deref());
    }
    target.saturating_sub(progress.floor() as u64)
}

impl Batch {
    // Store absolute counters on the route. Recompute the remaining work for
    // each replay, since other tasks, training or prep may advance this goal.
    pub(super) fn residual(&self, catalog: &GameCatalog, profile: &PlayerProfile) -> StopCondition {
        if let StopCondition::TargetItemQty { item_id, quantity } = &self.stop {
            let stat = self
                .item_statistic
                .as_deref()
                .unwrap_or("MelvorBase:BankItemFound");
            let found = profile.item_statistic(stat, item_id);
            return StopCondition::TargetItemQty {
                item_id: item_id.clone(),
                quantity: quantity.saturating_sub(found.floor() as u64),
            };
        }
        let StopCondition::MasteryTasks(goals) = &self.stop else {
            return self.stop.clone();
        };
        StopCondition::MasteryTasks(
            goals
                .iter()
                .map(|(id, &target)| {
                    (
                        id.clone(),
                        remaining_task(catalog, profile, self.target.skill_id(), id, target),
                    )
                })
                .collect(),
        )
    }
    pub(super) fn done(&self, catalog: &GameCatalog, profile: &PlayerProfile) -> bool {
        match self.residual(catalog, profile) {
            StopCondition::TargetLevel { target_level, .. } => {
                profile.skill_level(self.target.skill_id()) >= target_level
            }
            StopCondition::HuntingJournalLevel(level) => profile
                .hunting_journal
                .get(self.target.target_id())
                .is_some_and(|entry| entry.journal_level >= level),
            StopCondition::HuntingSpecies { species_id, count } => {
                profile.hunting_species_statistic(crate::skills::hunting::TRAPPED, &species_id)
                    >= count as f64
            }
            StopCondition::AstrologyKnowledge(target) => profile
                .astrology_constellations
                .get(self.target.target_id())
                .is_some_and(|s| s.knowledge >= target),
            StopCondition::AstrologyObservation { event_id, count } => {
                profile
                    .astrology_event_statistic("MelvorBase:AstrologyTimesEventObserved", &event_id)
                    >= count as f64
            }
            StopCondition::AgilityTechnique {
                technique_id,
                level,
            } => profile.agility_technique_level(&technique_id) >= level,
            StopCondition::TargetItemQty { quantity, .. } => quantity == 0,
            StopCondition::MasteryTasks(m) => m.values().all(|v| *v == 0),
            _ => false,
        }
    }
    fn batch_demand(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        out: &SkillTrialOutcome,
    ) -> Stock {
        let required_access = crate::chain::access::skill_required_access_consumables(
            catalog,
            profile,
            &self.setup,
            &self.target,
            true,
        );
        self.batch_demand_with_access(out, &required_access)
    }

    fn batch_demand_with_access(
        &self,
        out: &SkillTrialOutcome,
        required_access: &[crate::chain::access::RequiredAccessConsumable],
    ) -> Stock {
        let mut need = demand(out, &self.setup);
        for req in required_access {
            let spent = out
                .consumables_consumed
                .get(&req.item_id)
                .copied()
                .unwrap_or(0);
            let peak = out
                .preserved_consumable_peaks
                .get(&req.item_id)
                .copied()
                .unwrap_or(0);
            let startup = u64::from(req.min_quantity.max(1));
            let min_total = spent
                .saturating_add(startup.saturating_sub(1))
                .max(peak)
                .max(startup);
            let entry = need.entry(req.item_id.clone()).or_default();
            *entry = (*entry).max(min_total);
        }
        need
    }
    fn trials<'a>(
        &'a self,
        ctx: &'a Context<'_>,
        profile: &'a PlayerProfile,
        finite: bool,
        progression_mode: ProgressionMode,
        record_progress: bool,
    ) -> SkillTrials<'a> {
        let mut lo = self.setup.clone();
        for slot in [
            &mut lo.food,
            &mut lo.bait,
            &mut lo.trap,
            &mut lo.potion,
            &mut lo.ammo,
        ]
        .into_iter()
        .flatten()
        .chain(lo.extra_consumables.values_mut())
        {
            slot.quantity_override = None;
            if finite || slot.depletion_mode == DepletionMode::Infinite {
                slot.depletion_mode = DepletionMode::Deplete;
            }
        }
        // Food and required toolbelt access consumables can be prepared before
        // an activity. Measure the uncensored requirement even when the current
        // stack is very small or empty.
        if !finite {
            if matches!(
                self.target,
                SkillActionTarget::Thieving { .. } | SkillActionTarget::Agility { .. }
            ) && let Some(food) = &mut lo.food
            {
                food.depletion_mode = DepletionMode::Infinite;
            }
            crate::chain::access::promote_skill_for_probe(
                ctx.catalog(),
                profile,
                &mut lo,
                &self.target,
                true,
            );
        } else {
            crate::chain::access::normalize_skill_for_finite_probe(
                ctx.catalog(),
                profile,
                &mut lo,
                &self.target,
            );
        }
        let cfg = SkillSimConfig {
            cancel_token: Some(ctx.token.clone()),
            progression_mode,
            // Calibration only measures demand and goal completion. Avoid
            // rescanning all guild tasks per seed until a real ledger replay.
            evaluate_mastery_hints: record_progress,
            ignore_bank_capacity: !record_progress,
            stop_condition: self.residual(ctx.catalog(), profile),
            max_duration_hours: self.guard_hours.unwrap_or(10_000.),
            skill_level_cap: mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
            enforce_ingredient_stock: finite,
            time_weather: Some(profile.time_weather.clone()),
            ..Default::default()
        };
        SkillTrials::new(ctx.catalog(), profile, lo, &self.target, cfg)
    }
    fn run(
        &self,
        ctx: &Context<'_>,
        profile: &PlayerProfile,
        finite: bool,
        seed: u64,
    ) -> SkillTrialOutcome {
        self.trials(ctx, profile, finite, ProgressionMode::Dynamic, true)
            .run(&mut Xoshiro256PlusPlus::seed_from_u64(seed))
    }
    fn finished(&self, out: &SkillTrialOutcome) -> bool {
        if out.deaths != 0
            || out.stop_reason == StopReason::BankFull
            || (matches!(self.target, SkillActionTarget::Hunting { .. })
                && self.setup.bait.as_ref().is_some_and(|s| s.enabled)
                && out.hunting_traps_with_bait < out.actions_completed)
        {
            return false;
        }
        match &self.stop {
            StopCondition::DurationHours(_) => {
                out.stop_reason == StopReason::DurationReached && out.actions_completed > 0
            }
            StopCondition::TargetLevel { .. } => out.stop_reason == StopReason::TargetLevelReached,
            StopCondition::TargetItemQty { .. } => out.stop_reason == StopReason::TargetItemReached,
            StopCondition::HuntingJournalLevel(_)
            | StopCondition::HuntingSpecies { .. }
            | StopCondition::AstrologyKnowledge(_)
            | StopCondition::AstrologyObservation { .. }
            | StopCondition::AgilityTechnique { .. }
            | StopCondition::MasteryTasks(_) => out.stop_reason == StopReason::ActionsReached,
            StopCondition::Actions(n) => out.actions_completed >= *n,
            StopCondition::HuntingFirstAttemptCatches(n) => out.hunting_traps_without_fail >= *n,
            _ => false,
        }
    }
    fn format_calib_err(&self, err: ledger::CalibErr) -> SimError {
        match err {
            ledger::CalibErr::Death => SimError::UnsafeRoute(format!(
                "{} caused a death during supply calibration",
                self.label
            )),
            ledger::CalibErr::FullSupplyDeath => SimError::UnsafeRoute(format!(
                "{} caused a death with full supplies. Check maximum hit, Auto-Eat and protection.",
                self.label
            )),
            ledger::CalibErr::ExhaustedFood => SimError::UnsafeRoute(format!(
                "{} exhausted its food in validation. Consider a shorter batch or stronger Auto-Eat.",
                self.label
            )),
            ledger::CalibErr::StillFailedAfterFood => {
                SimError::UnsafeRoute(format!("{} still failed after adding food", self.label))
            }
            ledger::CalibErr::StoppedBeforeGoal => {
                invalid(format!("{} stopped before the goal", self.label))
            }
        }
    }

    pub(super) fn calibrate(&mut self, ctx: &Context<'_>, profile: &PlayerProfile) -> Result<()> {
        use std::hash::{Hash, Hasher};
        self.buffer = None;
        let stop = self.residual(ctx.catalog(), profile);
        let setup_hash = ledger::setup_key(&self.setup);
        let guard_hours_bits = self.guard_hours.map(f64::to_bits);
        let mut h = rustc_hash::FxHasher::default();
        crate::chain::probes::hash_profile_bucket(profile, &mut h);
        self.target.target_id().hash(&mut h);
        self.target.skill_id().hash(&mut h);
        setup_hash.hash(&mut h);
        ctx.req.deep.hash(&mut h);
        guard_hours_bits.hash(&mut h);
        let hash = h.finish();
        let key = ledger::CalibKey {
            profile: profile.clone(),
            target: self.target.clone(),
            setup: self.setup.clone(),
            stop,
            deep: ctx.req.deep,
            guard_hours_bits,
        };
        let order = match ctx
            .plans
            .probes
            .guild
            .planner_cache
            .get_or_compute_calibration(
                hash,
                key,
                ctx.token,
                || MeasureErr::Cancelled,
                || match self.measure_inner(ctx, profile, ProgressionMode::Dynamic, SEED) {
                    Ok(buf) => Ok(Ok(buf)),
                    Err(MeasureErr::Calib(err)) => Ok(Err(err)),
                    Err(MeasureErr::Cancelled) => Err(MeasureErr::Cancelled),
                },
            ) {
            Ok(Ok(buf)) => buf,
            Ok(Err(err)) => return Err(self.format_calib_err(err)),
            Err(MeasureErr::Cancelled) => return Err(SimError::Cancelled),
            Err(MeasureErr::Calib(err)) => return Err(self.format_calib_err(err)),
        };
        if order
            .as_ref()
            .is_some_and(|b| b.covered * 100 < 95 * b.trials)
        {
            return Err(invalid(format!(
                "{} fell below 95% on independent finite-supply trials",
                self.label
            )));
        }
        self.buffer = order.map(|mut b| {
            b.label = self.label.clone();
            b
        });
        Ok(())
    }

    fn measure(
        &self,
        ctx: &Context<'_>,
        profile: &PlayerProfile,
        mode: ProgressionMode,
        base_seed: u64,
    ) -> Result<Option<Buffer>> {
        self.measure_inner(ctx, profile, mode, base_seed)
            .map_err(|err| match err {
                MeasureErr::Cancelled => SimError::Cancelled,
                MeasureErr::Calib(e) => self.format_calib_err(e),
            })
    }

    // A trap and its optional bait have identical effects in finite and
    // self-supplied hunts until a stack empties. Restrict the shortcut to
    // orders covering exactly those slots and inventory-independent stops.
    fn simple_hunting_order(&self, order: &Stock) -> bool {
        let setup = &self.setup;
        matches!(self.target, SkillActionTarget::Hunting { .. })
            && matches!(
                self.stop,
                StopCondition::TargetLevel { .. } | StopCondition::Actions(_)
            )
            && setup.trap.is_some()
            && order.len() == 1 + usize::from(setup.bait.is_some())
            && setup.trap.iter().chain(&setup.bait).all(|slot| {
                slot.enabled
                    && slot.depletion_mode == DepletionMode::SelfSustain
                    && order.get(&slot.item_id).is_some_and(|n| *n > 0)
            })
            && *setup
                == (SkillLoadout {
                    trap: setup.trap.clone(),
                    bait: setup.bait.clone(),
                    ..Default::default()
                })
    }

    // Report a failed holdout on the timeline, but never execute it on a goal route.
    fn measure_inner(
        &self,
        ctx: &Context<'_>,
        profile: &PlayerProfile,
        mode: ProgressionMode,
        base_seed: u64,
    ) -> std::result::Result<Option<Buffer>, MeasureErr> {
        let check = || {
            if ctx.token.is_cancelled() {
                Err(MeasureErr::Cancelled)
            } else {
                Ok(())
            }
        };
        if self.done(ctx.catalog(), profile) {
            return Ok(None);
        }
        let required_access = crate::chain::access::skill_required_access_consumables(
            ctx.catalog(),
            profile,
            &self.setup,
            &self.target,
            true,
        );
        let unlimited = self.trials(ctx, profile, false, mode, false);
        let init = Xoshiro256PlusPlus::seed_from_u64(base_seed.wrapping_add(700));
        let mut rng = init.clone();
        let pilot = unlimited.run(&mut rng);
        // A trial which never consumed a random draw cannot change its
        // unlimited demand with a different seed. The finite-stock checks
        // still run independently, including cases that activate new effects.
        let fixed = init == rng && self.finished(&pilot);
        check()?;
        if pilot.deaths > 0 {
            return Err(MeasureErr::Calib(ledger::CalibErr::Death));
        }
        if self.finished(&pilot)
            && !matches!(
                self.target,
                SkillActionTarget::Thieving { .. } | SkillActionTarget::Agility { .. }
            )
            && self
                .batch_demand_with_access(&pilot, &required_access)
                .is_empty()
            && !optional_slots(&self.setup).any(|slot| slot.enabled)
            && !self.setup.trap.as_ref().is_some_and(|slot| slot.enabled)
            && !self.setup.toolbelt.values().any(|id| {
                ctx.catalog()
                    .items
                    .get(id)
                    .and_then(|item| item.capabilities.toolbelt.as_ref())
                    .is_some_and(|tool| !tool.consumes_on.is_empty())
            })
        {
            return Ok(None);
        }
        let n = if ctx.req.deep { 96usize } else { 40 };
        let rows: Vec<_> = if fixed {
            vec![self.batch_demand_with_access(&pilot, &required_access); n]
        } else {
            (0..n)
                .into_par_iter()
                .map(|i| {
                    check()?;
                    let out = unlimited.measure_demand(base_seed.wrapping_add(1000 + i as u64));
                    check()?;
                    if out.deaths > 0 {
                        return Err(MeasureErr::Calib(ledger::CalibErr::Death));
                    }
                    if !self.finished(&out) {
                        return Err(MeasureErr::Calib(ledger::CalibErr::StoppedBeforeGoal));
                    }
                    Ok(self.batch_demand_with_access(&out, &required_access))
                })
                .collect::<std::result::Result<_, MeasureErr>>()?
        };
        // Variable demand has a tail that a short pilot can miss entirely.
        // Keep the rounded baseline fixed if validation informs a second order.
        let trials = if rows.iter().all(|row| row == &rows[0]) {
            n
        } else {
            128.max(n * 2)
        };
        let (mean, mut recommended) = proposal(&rows, n - n / 50);
        let food = self.setup.food.as_ref().filter(|f| {
            f.enabled
                && matches!(
                    self.target,
                    SkillActionTarget::Thieving { .. } | SkillActionTarget::Agility { .. }
                )
        });
        // A 95th-percentile consumable is fine for a recoverable
        // shortage, but a shortfall here can kill the player. Size the
        // reserve before observing any holdout, including the route pilot.
        if let Some(f) = food {
            let peak = rows
                .iter()
                .filter_map(|r| r.get(&f.item_id))
                .copied()
                .max()
                .unwrap_or_default();
            let average = mean.get(&f.item_id).copied().unwrap_or_default();
            if peak > average {
                let qty = recommended.entry(f.item_id.clone()).or_default();
                *qty = (*qty).max(peak.saturating_add(peak - average));
            }
        }
        let mut covered = 0;
        let mut failed_seeds = Vec::new();
        let max_cohorts = if food.is_some() { 4 } else { 2 };
        for i in 0..max_cohorts {
            let mut finite = profile.clone();
            let mut order = recommended.clone();
            // A small calibration sample might never need Auto-Eat. The
            // independent order must not silently inherit the entire bank.
            if let Some(f) = food {
                order.entry(f.item_id.clone()).or_default();
            }
            for req in &required_access {
                order.entry(req.item_id.clone()).or_default();
            }
            set_stock(&mut finite, ctx.catalog(), &order);
            let finite_trials = self.trials(ctx, &finite, true, mode, false);
            // A replacement order has to resolve the actual fatal examples
            // as well as pass a fresh holdout. Never include these in its score.
            for &seed in &failed_seeds {
                check()?;
                let out = finite_trials.measure_demand(seed);
                if out.deaths > 0 || !self.finished(&out) {
                    return Err(MeasureErr::Calib(ledger::CalibErr::StillFailedAfterFood));
                }
            }
            let simple_no_death = food.is_none()
                && required_access.is_empty()
                && !matches!(
                    self.target,
                    SkillActionTarget::Thieving { .. } | SkillActionTarget::Agility { .. }
                );
            let finite_first = !fixed
                && simple_no_death
                && self.finished(&pilot)
                && self.simple_hunting_order(&order);
            let checks = (0..trials)
                .into_par_iter()
                .map(|j| {
                    check()?;
                    let seed = base_seed.wrapping_add(3000 + (i * trials + j) as u64);
                    // Always run the independent finite check. Only reuse
                    // its demand when stock stayed strictly positive. The
                    // last trap can change stats or trigger an auto-swap.
                    let finite_draw = finite_first.then(|| finite_trials.measure_demand(seed));
                    if let Some(out) = &finite_draw
                        && self.finished(out)
                        && order.iter().all(|(id, qty)| {
                            out.consumables_consumed.get(id).copied().unwrap_or(0) < *qty
                        })
                    {
                        let need = self.batch_demand_with_access(out, &required_access);
                        return Ok((covers(&recommended, &need), need, None));
                    }
                    let draw;
                    let full = if fixed {
                        &pilot
                    } else {
                        draw = unlimited.measure_demand(seed);
                        &draw
                    };
                    if full.deaths > 0 {
                        return Err(MeasureErr::Calib(ledger::CalibErr::FullSupplyDeath));
                    }
                    let need = self.batch_demand_with_access(full, &required_access);
                    if simple_no_death && (!self.finished(full) || !covers(&recommended, &need)) {
                        return Ok((false, need, None));
                    }
                    // A fallback to unbaited hunting or the loss of a food
                    // bonus can change success on the very same roll.
                    let out = finite_draw.unwrap_or_else(|| finite_trials.measure_demand(seed));
                    let fatal = out.deaths > 0;
                    if fatal
                        && !food.is_some_and(|f| {
                            self.finished(full)
                                && need.get(&f.item_id).copied().unwrap_or(0) > order[&f.item_id]
                        })
                    {
                        return Err(MeasureErr::Calib(ledger::CalibErr::Death));
                    }
                    let passed = self.finished(full)
                        && covers(&recommended, &need)
                        && self.finished(&out)
                        && covers(
                            &recommended,
                            &self.batch_demand_with_access(&out, &required_access),
                        );
                    Ok((passed, need, fatal.then_some(seed)))
                })
                .collect::<std::result::Result<Vec<_>, MeasureErr>>()?;
            check()?;
            covered = checks.iter().filter(|(passed, _, _)| *passed).count();
            let prior = failed_seeds.len();
            failed_seeds.extend(checks.iter().filter_map(|(_, _, seed)| *seed));
            let ran_out = failed_seeds.len() > prior;
            if !ran_out && covered * 100 >= 95 * trials {
                break;
            }
            if i + 1 == max_cohorts {
                if ran_out {
                    return Err(MeasureErr::Calib(ledger::CalibErr::ExhaustedFood));
                }
                break;
            }
            let observed: Vec<_> = checks.into_iter().map(|(_, need, _)| need).collect();
            let (_, mut resized) = proposal(&observed, trials - trials / 50);
            if let Some(f) = food
                && ran_out
            {
                // Rare-drop goals have much longer tails than a fixed window.
                // Supply the largest witnessed need. On repeated overshoots
                // retain a second span above the mean before validating again.
                let peak = observed
                    .iter()
                    .filter_map(|r| r.get(&f.item_id))
                    .copied()
                    .max()
                    .unwrap_or(0);
                let margin = if prior > 0 {
                    peak.saturating_sub(mean.get(&f.item_id).copied().unwrap_or(0))
                } else {
                    0
                };
                resized.insert(f.item_id.clone(), peak.saturating_add(margin));
            }
            if covers(&recommended, &resized) {
                // Retesting an unchanged order would select a lucky sample.
                break;
            }
            for (id, qty) in resized {
                let current = recommended.entry(id).or_default();
                *current = (*current).max(qty);
            }
        }
        Ok(Some(Buffer {
            label: self.label.clone(),
            mean,
            recommended,
            covered,
            trials,
            extra_hours: 0.,
            mean_hours: 0.,
            prepared_hours: 0.,
        }))
    }
}
impl Context<'_> {
    pub(super) fn note_slayer_start(&self, p: &mut Path, target: &CombatTarget) {
        let CombatTarget::SlayerMaster(id) = target else {
            return;
        };
        let Some(master) = self.catalog().slayer_masters.get(id) else {
            return;
        };
        let prefix = format!("{} — Slayer starts", master.display_name);
        if p.warnings.iter().any(|w| w.starts_with(&prefix)) {
            return;
        }
        let assignment =
            if crate::combat::slayer::saved_assignment(self.catalog(), &p.ledger.profile, master)
                .is_some()
            {
                "by continuing the current assignment"
            } else {
                "with a new assignment"
            };
        p.warnings.push(format!(
            "{prefix} {assignment} and uses the profile’s task preferences."
        ));
    }

    pub(super) fn balance(&self, p: &PlayerProfile, id: &str) -> u64 {
        if is_currency(self.catalog(), p, id) {
            p.owned_pool
                .currency(ledger::currency_balance_key(p, id))
                .max(0) as u64
        } else {
            p.owned_pool.consumable_quantity(id)
        }
    }
    pub(super) fn procure(&self, p: &mut Path, needs: &Stock, seed: u64) -> Result<()> {
        let order: Vec<String> = needs.keys().cloned().collect();
        self.procure_in_order(p, &order, needs, seed)
    }

    pub(super) fn procure_in_order(
        &self,
        p: &mut Path,
        order: &[String],
        needs: &Stock,
        seed: u64,
    ) -> Result<()> {
        let start = p.ledger.steps.len();
        // Reserve the whole order up front and after each delivery. The
        // previous child may have produced several of the remaining stacks,
        // including shop packs, byproducts or spare currency from a sale.
        let reserve = |profile: &mut PlayerProfile, held: &mut Stock| {
            let mut changed = Stock::new();
            for (id, &n) in needs {
                let missing = n.saturating_sub(held.get(id).copied().unwrap_or(0));
                if missing == 0 {
                    continue;
                }
                let have = self.balance(profile, id);
                let reserved = have.min(missing);
                if reserved > 0 {
                    *held.entry(id.clone()).or_default() += reserved;
                    changed.insert(id.clone(), have - reserved);
                }
            }
            set_stock(profile, self.catalog(), &changed);
        };
        let mut held = Stock::new();
        reserve(&mut p.ledger.profile, &mut held);

        let mut ordered_ids = Vec::with_capacity(needs.len());
        let mut seen_ids = BTreeSet::new();
        for id in order {
            if needs.contains_key(id) && seen_ids.insert(id.as_str()) {
                ordered_ids.push(id.clone());
            }
        }
        for id in needs.keys() {
            if seen_ids.insert(id.as_str()) {
                ordered_ids.push(id.clone());
            }
        }

        let acquire =
            |p: &mut Path, held: &mut Stock, id: &str, qty: u64, step_seed: u64| -> Result<()> {
                let target = if is_currency(self.catalog(), &p.ledger.profile, id) {
                    ChainTarget::Currency {
                        currency_id: id.to_owned(),
                    }
                } else {
                    ChainTarget::Item {
                        item_id: id.to_owned(),
                    }
                };
                let before = p.ledger.steps.len();
                self.supply_chain(p, &target, qty, step_seed)?;
                if p.optional_depth > 0 && p.current_setup_hours() > self.req.setup_hours + 1e-9 {
                    return Err(invalid(format!(
                        "Preparing {} exceeds the setup budget",
                        short(id)
                    )));
                }
                // Reservations prevent siblings spending each other's inputs.
                // The items still belong to the player on the visible timeline.
                for step in &mut p.ledger.steps[before..] {
                    for (key, amt) in &mut step.leftovers {
                        *amt = amt.saturating_add(held.get(key).copied().unwrap_or_default());
                    }
                }
                reserve(&mut p.ledger.profile, held);
                Ok(())
            };

        let missing_entries: Vec<(String, u64)> = ordered_ids
            .iter()
            .filter_map(|id| {
                let n = needs.get(id).copied().unwrap_or(0);
                let miss = n.saturating_sub(held.get(id).copied().unwrap_or(0));
                (miss > 0).then(|| (id.clone(), miss))
            })
            .collect();

        // When multiple missing items share safe gatherable leaf inputs (e.g.
        // Iron Bar + Steel Bar sharing Iron Ore), gather each shared leaf once
        // before its users. When only active siblings need it, wait
        // until after planting so the shared order can run concurrently.
        let mut shared_active = Vec::new();
        let mut final_order = ordered_ids;
        let mut passive = BTreeSet::new();
        let mut active = BTreeMap::new();
        if missing_entries.len() > 1 {
            let mut leaves: Vec<String> = Vec::new();
            let mut composites: Vec<String> = Vec::new();
            let mut leaf_demand: BTreeMap<String, u64> = BTreeMap::new();
            let mut leaf_users: BTreeMap<String, usize> = BTreeMap::new();
            let mut leaf_first_seen: Vec<String> = Vec::new();
            let mut preview_profile = p.ledger.profile.clone();
            for loadout in preview_profile.skill_loadouts.values_mut().chain(
                preview_profile
                    .slayer_preferences
                    .enemy_loadouts
                    .values_mut(),
            ) {
                for slot in [
                    &mut loadout.food,
                    &mut loadout.potion,
                    &mut loadout.bait,
                    &mut loadout.trap,
                    &mut loadout.ammo,
                ]
                .into_iter()
                .filter_map(Option::as_mut)
                .chain(loadout.extra_consumables.values_mut())
                {
                    if slot.depletion_mode == DepletionMode::Infinite {
                        slot.depletion_mode = DepletionMode::Deplete;
                    }
                    slot.quantity_override = None;
                }
                if loadout.rune_depletion_mode == DepletionMode::Infinite {
                    loadout.rune_depletion_mode = DepletionMode::Deplete;
                }
                if loadout.prayer_depletion_mode == DepletionMode::Infinite {
                    loadout.prayer_depletion_mode = DepletionMode::Deplete;
                }
            }
            let plans = if p.optional_depth > 0 {
                self.plans.optional(&self.req.excluded_skills)
            } else {
                &self.plans
            };
            for (id, miss) in &missing_entries {
                if is_currency(self.catalog(), &preview_profile, id) {
                    composites.push(id.clone());
                    continue;
                }
                let mut req = ChainRequest::new(
                    preview_profile.clone(),
                    ChainTarget::Item {
                        item_id: id.clone(),
                    },
                );
                req.objective = ObjectiveMetric::FastestTime;
                req.denominator = RateDenominator::WallClockMax;
                req.use_bank_for_submaterials = true;
                req.fund_gp = true;
                req.mode = CalcMode::TargetQuantity(*miss);
                req.progression_mode = Some(ProgressionMode::Dynamic);
                req.afk_schedule = Some(self.req.profile.afk_schedule.clone());
                let Ok(plan) = plans.get(self.catalog(), &req, Some(self.runner.cache())) else {
                    composites.push(id.clone());
                    continue;
                };
                // A passive root can run alongside a separate active
                // ingredient. Never speculate on a hazardous sibling or
                // spend the harvest on a dependent job before completion.
                if self.plans.screen_supplies && p.ledger.can_record_planting() {
                    use mi2_data::acquisition::SourceKind;
                    if matches!(&plan.nodes[plan.root_idx].source_kind, SourceKind::Passive { skill_id, .. }
                        if matches!(skill_id.as_str(), "MelvorBase:Farming" | "MelvorBase:Ranching"))
                    {
                        passive.insert(id.clone());
                    } else if plan.nodes.iter().all(|n| {
                        !matches!(n.source_kind, SourceKind::Passive { .. })
                            && !crate::chain::can_take_damage(&n.source_kind)
                    }) {
                        active.insert(
                            id.clone(),
                            plan.nodes
                                .iter()
                                .map(|n| n.item_id.clone())
                                .collect::<BTreeSet<_>>(),
                        );
                    }
                }
                if plan.nodes.len() == 1 {
                    leaves.push(id.clone());
                    *leaf_demand.entry(id.clone()).or_default() += *miss;
                    *leaf_users.entry(id.clone()).or_default() += 1;
                    if !leaf_first_seen.contains(id) {
                        leaf_first_seen.push(id.clone());
                    }
                    continue;
                }
                composites.push(id.clone());
                if p.optional_depth > 0 {
                    continue;
                }
                let has_safe_leaf_child = plan.nodes.iter().any(|n| {
                    n.idx != plan.root_idx
                        && !n.is_currency
                        && !plan.nodes.iter().any(|c| c.parent_idx == Some(n.idx))
                        && matches!(
                            &n.source_kind,
                            mi2_data::acquisition::SourceKind::Gathering { skill_id, .. }
                                if !matches!(
                                    skill_id.as_str(),
                                    "MelvorBase:Thieving"
                                        | "MelvorBase:Hunting"
                                        | "MelvorBase:Agility"
                                )
                        )
                });
                if !has_safe_leaf_child {
                    continue;
                }
                let sample = crate::chain::simulate_chain_trial_at(
                    self.catalog(),
                    &req,
                    &plan,
                    Some(self.runner.cache()),
                    // Estimate shared leaf demand before seeing any paid rolls.
                    SEED.wrapping_add(0x6c656166),
                    false,
                    crate::chain::PassiveStartSchedule::default(),
                );
                if sample.died || sample.incomplete {
                    continue;
                }
                let mut seen_in_plan = BTreeSet::new();
                for (node, outcome) in plan.nodes.iter().zip(&sample.node_samples) {
                    if node.idx == plan.root_idx
                        || node.is_currency
                        || plan.nodes.iter().any(|c| c.parent_idx == Some(node.idx))
                        || !matches!(
                            &node.source_kind,
                            mi2_data::acquisition::SourceKind::Gathering { skill_id, .. }
                                if !matches!(
                                    skill_id.as_str(),
                                    "MelvorBase:Thieving"
                                        | "MelvorBase:Hunting"
                                        | "MelvorBase:Agility"
                                )
                        )
                        || !outcome.replay_ingredients.is_empty()
                        || outcome.passive_wall_hours > 0.0
                        || outcome.active_hours <= 0.0
                        || outcome.died
                        || !outcome.consumables_consumed.is_empty()
                    {
                        continue;
                    }
                    let need = (outcome.qty_demanded - outcome.qty_from_side_drops)
                        .max(0.0)
                        .ceil() as u64;
                    if need > 0 {
                        *leaf_demand.entry(node.item_id.clone()).or_default() += need;
                        if seen_in_plan.insert(node.item_id.clone()) {
                            *leaf_users.entry(node.item_id.clone()).or_default() += 1;
                        }
                        if !leaf_first_seen.contains(&node.item_id) {
                            leaf_first_seen.push(node.item_id.clone());
                        }
                    }
                }
            }
            if p.optional_depth == 0 {
                let mut shared_idx = 0_u64;
                for leaf_id in &leaf_first_seen {
                    if leaf_users.get(leaf_id).copied().unwrap_or(0) < 2 {
                        continue;
                    }
                    let total_needed = leaf_demand.get(leaf_id).copied().unwrap_or(0);
                    let have = self.balance(&p.ledger.profile, leaf_id);
                    let extra = total_needed.saturating_sub(have);
                    if extra == 0 {
                        continue;
                    }
                    let step_seed = seed.wrapping_add(0x4C45_4146 + shared_idx);
                    shared_idx += 1;
                    if !passive.is_empty()
                        && active
                            .values()
                            .filter(|deps| deps.contains(leaf_id) && deps.is_disjoint(&passive))
                            .count()
                            == leaf_users[leaf_id]
                    {
                        shared_active.push((leaf_id.clone(), total_needed, step_seed));
                    } else {
                        acquire(p, &mut held, leaf_id, extra, step_seed)?;
                    }
                }
            }
            let mut reordered = Vec::with_capacity(final_order.len());
            for id in leaves {
                reordered.push(id);
            }
            for id in composites {
                reordered.push(id);
            }
            for id in &final_order {
                if !reordered.contains(id) {
                    reordered.push(id.clone());
                }
            }
            final_order = reordered;
            if !active.is_empty() && !passive.is_empty() {
                final_order.sort_by_key(|id| !passive.contains(id));
            }
        }

        for (i, id) in final_order.iter().enumerate() {
            let n = needs.get(id).copied().unwrap_or(0);
            let missing = n.saturating_sub(held.get(id).copied().unwrap_or(0));
            if missing == 0 {
                continue;
            }
            let launch =
                passive.contains(id) && !active.is_empty() && p.ledger.can_record_planting();
            let prior = launch.then(|| held.clone());
            if launch {
                p.ledger.record_planting();
            }
            acquire(p, &mut held, id, missing, seed.wrapping_add(i as u64))?;
            if let Some(mut concurrent) = prior
                && let Some((opening, pending)) = p.ledger.take_planting()
            {
                let mut working = p.clone();
                working.ledger = opening;
                // Retain byproducts from obtaining seeds, without exposing
                // the harvest itself to jobs launched at the same check-in.
                reserve(&mut working.ledger.profile, &mut concurrent);
                let first = working.ledger.steps.len();
                for (leaf, total, step_seed) in std::mem::take(&mut shared_active) {
                    if working.ready() >= p.ledger.elapsed_hours - 1e-9 {
                        break;
                    }
                    let extra = total.saturating_sub(self.balance(&working.ledger.profile, &leaf));
                    if extra > 0 {
                        acquire(&mut working, &mut concurrent, &leaf, extra, step_seed)?;
                    }
                }
                for (j, sibling) in final_order.iter().enumerate().skip(i + 1) {
                    if working.ready() >= p.ledger.elapsed_hours - 1e-9 {
                        break;
                    }
                    if active.get(sibling).is_none_or(|deps| deps.contains(id)) {
                        continue;
                    }
                    let n = needs[sibling]
                        .saturating_sub(concurrent.get(sibling).copied().unwrap_or_default());
                    if n == 0 {
                        continue;
                    }
                    let mut trial = working.clone();
                    let mut reserved = concurrent.clone();
                    match acquire(
                        &mut trial,
                        &mut reserved,
                        sibling,
                        n,
                        seed.wrapping_add(j as u64),
                    ) {
                        Ok(())
                            if reserved.get(sibling).copied().unwrap_or_default()
                                >= needs[sibling] =>
                        {
                            working = trial;
                            concurrent = reserved;
                        }
                        Ok(()) | Err(SimError::InvalidTarget(_)) => {}
                        Err(e) => return Err(e),
                    }
                }
                if working.ledger.steps.len() > first
                    && working.ledger.finish_planting(self.catalog(), pending)?
                {
                    reserve(&mut working.ledger.profile, &mut concurrent);
                    *p = working;
                    held = concurrent;
                }
            }
            let reserved = held.get(id).copied().unwrap_or(0);
            if reserved < n {
                return Err(invalid(format!(
                    "Missing {} ×{} after preparation",
                    short(id),
                    n - reserved
                )));
            }
        }
        for (id, n) in &mut held {
            *n = n.saturating_add(self.balance(&p.ledger.profile, id));
        }
        set_stock(&mut p.ledger.profile, self.catalog(), &held);
        p.phase(start, "Prepare", "Prepare supplies in bulk".into());
        Ok(())
    }
    fn prepare_buffer(&self, p: &mut Path, mut b: Buffer, seed: u64) -> Result<()> {
        let start = p.ready();
        let same = b.mean == b.recommended;
        if !same {
            let mut baseline = p.clone();
            self.procure(&mut baseline, &b.mean, seed)?;
            b.mean_hours = baseline.ready() - start;
        }
        self.procure(p, &b.recommended, seed)?;
        if same {
            b.mean_hours = p.ready() - start;
        }
        b.prepared_hours = p.ready() - start;
        b.extra_hours = (b.prepared_hours - b.mean_hours).max(0.);
        p.buffers.push(b);
        Ok(())
    }
    pub(super) fn skill(&self, p: &mut Path, b: &Batch, seed: u64) -> Result<()> {
        self.skill_segment(p, b, seed, 0)
    }

    fn skill_segment(&self, p: &mut Path, b: &Batch, seed: u64, restocks: u8) -> Result<()> {
        let sid = b.target.skill_id();
        let done = |path: &Path| b.done(self.catalog(), &path.ledger.profile);
        if done(p) {
            return Ok(());
        }
        // Forecasts inform preparation only. Never size an order from a
        // holdout's future preservation, stun or food rolls. A calibrated
        // batch has already passed its own independent danger checks.
        if b.buffer.is_none() {
            let quote_seed = SEED.wrapping_add(0x6f72646572);
            let forecast = b.run(self, &p.ledger.profile, false, quote_seed);
            self.check()?;
            if forecast.deaths > 0 {
                return Err(SimError::UnsafeRoute(format!(
                    "{} caused a death during the supply forecast",
                    b.label
                )));
            }
            if !b.finished(&forecast) {
                return Err(invalid(format!(
                    "{} could not finish ({:?})",
                    b.label, forecast.stop_reason
                )));
            }
            let needs = b.batch_demand(self.catalog(), &p.ledger.profile, &forecast);
            if !needs.is_empty() {
                let before = p.ledger.steps.len();
                self.procure(p, &needs, seed)?;
                if p.ledger.steps.len() > before && !done(p) {
                    // Prep can change the residual goal and the active bonuses.
                    // Requote before observing any paid outcome.
                    let probe = b.run(self, &p.ledger.profile, false, quote_seed);
                    self.check()?;
                    let revised = b.batch_demand(self.catalog(), &p.ledger.profile, &probe);
                    if b.finished(&probe)
                        && revised
                            .iter()
                            .any(|(id, n)| self.balance(&p.ledger.profile, id) < *n)
                    {
                        self.procure(p, &revised, seed.wrapping_add(41))?;
                    }
                }
            }
        }
        if let Some(buf) = &b.buffer {
            if p.bulk_prep.is_some() {
                if buf
                    .recommended
                    .iter()
                    .any(|(id, n)| self.balance(&p.ledger.profile, id) < *n)
                {
                    return Err(invalid(format!("Bulk order fell short before {}", b.label)));
                }
                p.buffers.push(buf.clone());
            } else {
                self.prepare_buffer(p, buf.clone(), seed)?;
            }
        }
        if done(p) {
            return Ok(());
        }
        // Preparation may itself earn the required level or history.
        if let Some(status) = crate::mastery::locked_skill(self.catalog(), &p.ledger.profile, sid) {
            return Err(invalid(search::reason(&status)));
        }
        let out = b.run(self, &p.ledger.profile, true, seed);
        self.check()?;
        if out.deaths > 0 {
            return Err(SimError::UnsafeRoute(format!(
                "{} caused a death during the funded replay",
                b.label
            )));
        }
        // A rank inside the guide uses Goal::Mastery. Both can react
        // to depletion with a new paid order. Fixed bulk orders cannot.
        // Only split absolute goals with productive, non-damaging segments.
        let restock = !b.finished(&out)
            && matches!(self.req.goal, Goal::Guide { .. } | Goal::Mastery { .. })
            && p.bulk_prep.is_none()
            && restocks < 3
            && out.actions_completed > 0
            && matches!(
                out.stop_reason,
                StopReason::IngredientsDepleted | StopReason::RequiredConsumableDepleted
            )
            && matches!(
                b.stop,
                StopCondition::TargetLevel { .. }
                    | StopCondition::MasteryTasks(_)
                    | StopCondition::HuntingJournalLevel(_)
                    | StopCondition::HuntingSpecies { .. }
                    | StopCondition::AstrologyKnowledge(_)
                    | StopCondition::AstrologyObservation { .. }
                    | StopCondition::TargetItemQty { .. }
            )
            && !matches!(
                b.target,
                SkillActionTarget::Thieving { .. } | SkillActionTarget::Agility { .. }
            );
        if !restock && !b.finished(&out) {
            return Err(invalid(format!(
                "{} ran out of supplies or stopped early ({:?})",
                b.label, out.stop_reason
            )));
        }
        let start = p.ledger.steps.len();
        let label = if restock {
            format!("{} · until resupply", b.label)
        } else {
            b.label.clone()
        };
        let setup = serde_json::to_string(&b.setup).unwrap_or_default();
        apply_skill(&mut p.ledger, self.catalog(), out, &label, setup, restock)?;
        p.ledger.steps[start].mastery.clone_from(&b.mastery);
        p.ledger
            .profile
            .skill_loadouts
            .insert(sid.into(), b.setup.clone());
        p.phase(start, "Execute", label);
        if restock && !done(p) {
            let mut remaining = b.clone();
            remaining.calibrate(self, &p.ledger.profile)?;
            return self.skill_segment(p, &remaining, seed.wrapping_add(0x7461696c), restocks + 1);
        }
        Ok(())
    }
    pub(super) fn prepare_combat(
        &self,
        p: &mut Path,
        c: &CombatBlockCandidate,
        seed: u64,
    ) -> Result<()> {
        if !c.feasible
            || c.validation.coverage < COVERAGE
            || c.validation.deaths > 0
            || c.validation.lethal_hit_warning
            || c.validation.stalled > 0
        {
            return Err(invalid(format!(
                "{} did not pass combat safety checks",
                c.label
            )));
        }
        let mean = c.mean_stock.order();
        let recommended = c.recommended_stock.order();
        self.prepare_buffer(
            p,
            Buffer {
                label: c.label.clone(),
                mean,
                recommended,
                covered: c.validation.covered,
                trials: c.validation.trials,
                extra_hours: 0.,
                mean_hours: 0.,
                prepared_hours: 0.,
            },
            seed,
        )?;
        Ok(())
    }
    pub(super) fn block(
        &self,
        p: &mut Path,
        c: &CombatBlockCandidate,
        target: &CombatTarget,
        hours: f64,
        slayer_wallet: Option<i64>,
        seed: u64,
    ) -> Result<()> {
        self.prepare_combat(p, c, seed)?;
        if let Some(currency) = slayer_currency(self.catalog(), target)
            && slayer_wallet != Some(p.ledger.profile.owned_pool.currency(currency))
        {
            return Err(SimError::UnsafeRoute(
                "Preparing supplies changed the available Slayer fees. Bank the order before retrying.".into(),
            ));
        }
        let delayed = if matches!(
            self.req.goal,
            Goal::Combat {
                duration_hours: None,
                ..
            }
        ) {
            p.ledger.align_combat_window(self.catalog(), hours)?
        } else {
            0.
        };
        let start = p.ledger.steps.len();
        let rounded = |values: &BTreeMap<String, f64>, debit: bool| -> Stock {
            values
                .iter()
                .filter_map(|(id, n)| {
                    let units = if debit {
                        (n - 1e-9).ceil()
                    } else {
                        (n + 1e-9).floor()
                    } as u64;
                    (units > 0).then(|| (id.clone(), units))
                })
                .collect()
        };
        let currencies_gained = rounded(&c.validation.average_currency_looted, false);
        let mut currencies_spent = rounded(&c.validation.average_currency_consumed, true);
        if let CombatTarget::SlayerMaster(mid) = target
            && let Some(master) = self.catalog().slayer_masters.get(mid)
        {
            let reward_id = &master.reward_currency;
            if !reward_id.is_empty()
                && reward_id != PRAYER
                && let Some(&avg_spent) = c.validation.average_currency_consumed.get(reward_id)
            {
                let avg_looted = c
                    .validation
                    .average_currency_looted
                    .get(reward_id)
                    .copied()
                    .unwrap_or(0.0);
                let bal = self.balance(&p.ledger.profile, reward_id);
                if avg_spent.is_finite()
                    && avg_looted.is_finite()
                    && bal as f64 + avg_looted + 1e-9 >= avg_spent
                    && let Some(spent) = currencies_spent.get_mut(reward_id)
                {
                    let gained = currencies_gained.get(reward_id).copied().unwrap_or(0);
                    *spent = (*spent).min(bal.saturating_add(gained));
                }
            }
        }
        if c.validation.average_prayer_points > 0. {
            currencies_spent.insert(
                PRAYER.into(),
                (c.validation.average_prayer_points - 1e-9).ceil() as u64,
            );
        }
        p.warnings.push("Combat steps show average consumption and XP from finite blocks. Bring the full recommended stock. Loot is rounded down.".to_owned());
        self.note_slayer_start(p, target);
        let id = target_key(&ChainTarget::Combat(target.clone())).to_string();
        let step = TimedStep {
            activity_id: id,
            skill_id: "MelvorBase:Combat".into(),
            label: c.label.clone(),
            active_hours: hours,
            inputs: rounded(&c.validation.average_items_consumed, true),
            outputs: rounded(&c.validation.average_items_looted, false),
            currencies_gained,
            currencies_spent,
            xp_by_skill: c.validation.average_xp_by_skill.clone(),
            actions: c.validation.average_kills.round() as u64,
            complete: true,
            setup_key: serde_json::to_string(&c.loadout).unwrap_or_default(),
            ..Default::default()
        };
        if !p
            .ledger
            .apply_verified_combat(self.catalog(), target, step)?
        {
            return Err(invalid("Combat supplies unavailable after prep"));
        }
        if delayed > 0. {
            p.ledger.steps[start].wait_hours += delayed;
            p.warnings.push(format!(
                "After preparing supplies, wait for the check-in at {:.2} h. The food and combat checks cover a {:.2} h block.",
                p.ledger.steps[start].start_hours, hours,
            ));
        }
        p.phase(start, "Execute", c.label.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_skills_do_not_reset_injuries_or_survey_eligibility() {
        let mut profile = PlayerProfile::default();
        carry_progress(
            &mut profile,
            &SkillTrialOutcome {
                final_hp: Some(42.0),
                final_hunting_survey_blocked: Some(true),
                ..Default::default()
            },
        );
        carry_progress(&mut profile, &SkillTrialOutcome::default());
        assert_eq!(profile.current_hp, Some(42.0));
        assert!(profile.hunting_survey_blocked);
        carry_progress(
            &mut profile,
            &SkillTrialOutcome {
                final_hunting_survey_blocked: Some(false),
                ..Default::default()
            },
        );
        assert!(!profile.hunting_survey_blocked);
    }

    #[test]
    fn tails_are_joint() {
        let mut rows = vec![Stock::from([("a".into(), 1), ("b".into(), 1)]); 100];
        for r in &mut rows[..5] {
            r.insert("a".into(), 15);
        }
        for r in &mut rows[5..10] {
            r.insert("b".into(), 20);
        }
        let (mean, order) = proposal(&rows, 95);
        assert_eq!(rows.iter().filter(|v| covers(&mean, v)).count(), 90);
        assert_eq!(rows.iter().filter(|v| covers(&order, v)).count(), 95);
    }

    use mi2_data::{HuntingAnimal, profile::ConsumableSlotConfig as Slot};

    #[test]
    fn rejected_skill_keeps_bonus_journal_and_mastery_unchanged() {
        let mut catalog = GameCatalog::default();
        let sid = "MelvorBase:Woodcutting";
        catalog.mastery_guild_tasks.insert(
            "Task".into(),
            mi2_data::MasteryGuildTask {
                id: "Task".into(),
                skill_id: Some(sid.into()),
                category: "Test".into(),
                custom_description: None,
                goal: Some(serde_json::json!({"Data":{"MaxProgress":10}})),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        let mut l = ledger::Ledger::new(PlayerProfile::default(), Default::default());
        l.profile.active_astrology_bonus_event =
            Some(mi2_data::profile::ActiveAstrologyBonusEvent {
                event_id: "Event".into(),
                charges_left: 5,
                is_activated: true,
            });
        let mut out = SkillTrialOutcome {
            skill_id: sid.into(),
            target_id: "Tree".into(),
            actions_completed: 1,
            elapsed_hours: 1.,
            stop_reason: StopReason::TargetLevelReached,
            final_overgrowth: Some(BTreeMap::from([(
                "Bush".into(),
                BTreeMap::from([("Effect".into(), 3)]),
            )])),
            ..Default::default()
        };
        out.mastery_increments.insert("Task".into(), 1);
        out.hunting_journal_xp_gained.insert("Species".into(), 30.);
        out.ingredients_consumed.insert("Item".into(), 1);
        assert!(apply_skill(&mut l, &catalog, out.clone(), "Tree", String::new(), false).is_err());
        assert_eq!(
            l.profile
                .active_astrology_bonus_event
                .as_ref()
                .unwrap()
                .charges_left,
            5
        );
        assert!(l.profile.hunting_journal.is_empty());
        assert!(l.profile.woodcutting_overgrowth.is_empty());
        assert!(l.profile.mastery_guild_task_progress.is_empty());
        assert!(l.steps.is_empty());
        l.profile.owned_pool.set_bank_quantity("Item", 1);
        apply_skill(&mut l, &catalog, out, "Tree", String::new(), false).unwrap();
        assert!(l.profile.active_astrology_bonus_event.is_none());
        assert_eq!(l.profile.hunting_journal["Species"].journal_xp, 30.);
        assert_eq!(l.profile.woodcutting_overgrowth["Bush"]["Effect"], 3);
        assert_eq!(
            l.profile.mastery_guild_task_progress[sid]["Task"].progress,
            1.
        );
    }

    #[test]
    fn a_hit_free_pilot_still_needs_the_equipped_food() {
        let setup = SkillLoadout {
            food: Some(Slot::new("soup", DepletionMode::Deplete)),
            ..Default::default()
        };
        let mut out = SkillTrialOutcome {
            skill_id: "MelvorBase:Thieving".into(),
            ..Default::default()
        };
        assert_eq!(demand(&out, &setup)["soup"], 1);
        out.food_consumed = 2;
        out.food_required = 3;
        out.consumables_consumed.insert("soup".into(), 2);
        assert_eq!(demand(&out, &setup)["soup"], 3);
    }

    #[test]
    fn preservation_reserves_only_the_peak_in_each_pool() {
        let mut out = SkillTrialOutcome::default();
        out.ingredients_consumed.insert("ore".into(), 6);
        out.currency_spent.insert("gold".into(), 4);
        out.preserved_cost_peaks = Stock::from([("ore".into(), 9), ("gold".into(), 2)]);
        out.consumables_consumed.insert("potion".into(), 2);
        out.preserved_consumable_peaks = Stock::from([("trap".into(), 1), ("potion".into(), 3)]);
        let sustained = SkillLoadout {
            potion: Some(Slot::new("potion", DepletionMode::SelfSustain)),
            trap: Some(Slot::new("trap", DepletionMode::SelfSustain)),
            ..Default::default()
        };
        assert_eq!(
            demand(&out, &sustained),
            Stock::from([
                ("ore".into(), 9),
                ("gold".into(), 4),
                ("trap".into(), 1),
                ("potion".into(), 3)
            ])
        );
        // Optional Deplete consumables expire gracefully and must not be
        // demanded as new procurement orders.
        let deplete = SkillLoadout {
            potion: Some(Slot::new("potion", DepletionMode::Deplete)),
            ..Default::default()
        };
        assert_eq!(
            demand(&out, &deplete),
            Stock::from([("ore".into(), 9), ("gold".into(), 4)])
        );
    }

    fn hunt(chance: f64) -> (SimRunner, PlannerRequest, Batch) {
        hunt_with_products(chance, vec![])
    }

    fn hunt_with_products(
        chance: f64,
        products: Vec<mi2_data::ChanceItemQty>,
    ) -> (SimRunner, PlannerRequest, Batch) {
        let mut catalog = GameCatalog::default();
        let animal = "test:Boar";
        catalog.hunting_animals.insert(
            animal.into(),
            HuntingAnimal {
                id: animal.into(),
                display_name: "Boar".into(),
                icon: String::new(),
                location: String::new(),
                tool: None,
                preferred_bait: Some("bait".into()),
                bait_modifier_template: vec![],
                trap_type: Some("test:Snare".into()),
                base_experience: 1.0,
                log_to_journal: false,
                base_journal_tracking_experience: 0.0,
                base_journal_trapping_experience: 0.0,
                base_min_tracking_steps: 1,
                base_max_tracking_steps: 1,
                base_min_track_interval: 1000.0,
                base_max_track_interval: 1000.0,
                base_min_trap_interval: 1000.0,
                base_max_trap_interval: 1000.0,
                base_track_success_chance: 1.0,
                base_trap_success_chance: chance,
                products,
                surveying_products: vec![],
                rare_species: vec![],
                base_rare_species_chance: 0.0,
                enable_trapless: true,
                trapless_bonuses: vec![],
                trapless_requirements: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.items.insert(
            "trap".into(),
            mi2_data::Item {
                id: "trap".into(),
                display_name: "Trap".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "gold".into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    hunting_trap: Some(mi2_data::HuntingTrapCapability {
                        trap_type: "test:Snare".into(),
                        trap_bonuses: vec![],
                        fail_bonuses: vec![],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
        let req = PlannerRequest {
            profile: PlayerProfile::default(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Hunting".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: false,
        };
        let batch = Batch {
            target: SkillActionTarget::Hunting {
                animal_id: animal.into(),
            },
            setup: SkillLoadout {
                trapless_enabled: true,
                ..Default::default()
            },
            stop: StopCondition::Actions(4),
            label: "Hunt".into(),
            item_statistic: None,
            mastery: None,
            guard_hours: None,
            buffer: None,
        };
        (runner, req, batch)
    }

    #[test]
    fn afk_hunt_prepares_only_active_buffs_and_compatible_bait() {
        use crate::chain::{CalcMode, ChainRequest};
        use mi2_data::profile::AfkSchedule;

        let (runner, req, b) = hunt(1.);
        for (bait, held, potions) in [("wrong", 1, 0), ("bait", 0, 0), ("bait", 1, 1)] {
            let mut profile = req.profile.clone();
            profile.owned_pool.set_bank_quantity("potion", potions);
            profile.owned_pool.set_bank_quantity(bait, held);
            let mut setup = b.setup.clone();
            setup.potion = Some(Slot::new("potion", DepletionMode::Deplete));
            setup.bait = Some(Slot::new(bait, DepletionMode::Deplete));
            setup.food = Some(Slot::new("soup", DepletionMode::Deplete));
            profile
                .skill_loadouts
                .insert(b.target.skill_id().into(), setup);
            let mut request =
                ChainRequest::new(profile, ChainTarget::SkillAction(b.target.clone()));
            request.mode = CalcMode::AfkSchedule;
            let report = runner
                .optimize_afk_schedule(
                    &request,
                    &AfkSchedule::Repeating(vec![8. / 3600.]),
                    &SimJobToken::new(),
                )
                .unwrap();
            let block = &report.blocks[0];
            assert_eq!(block.completed_actions, 2.);
            if bait == "wrong" {
                if let Some(s) = &block.supplies {
                    assert!(s.meets_target && s.recommended.is_empty(), "{s:?}");
                }
            } else {
                let s = block.supplies.as_ref().unwrap();
                assert!(s.meets_target && s.covered == s.trials, "{s:?}");
                let mut expected = Stock::from([("bait".into(), 2)]);
                if potions > 0 {
                    expected.insert("potion".into(), 2);
                }
                assert_eq!(s.recommended, expected);
                assert_eq!(s.stocked_starts, 0);
            }
        }
    }

    #[test]
    fn finite_potion_expires_but_more_stock_is_a_separate_choice() {
        let (runner, mut req, mut b) = hunt(1.);
        req.profile.owned_pool.set_bank_quantity("potion", 1);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        b.setup.potion = Some(Slot::new("potion", DepletionMode::Deplete));
        b.calibrate(&ctx, &req.profile).unwrap();
        let buf = b.buffer.as_ref().unwrap();
        assert_eq!((buf.covered, buf.trials), (40, 40));
        assert!(!buf.recommended.contains_key("potion"));
        let mut path = Path::new(&req);
        ctx.skill(&mut path, &b, SEED).unwrap();
        assert_eq!(path.ledger.steps.len(), 1);
        assert_eq!(path.ledger.steps[0].step.actions, 4);
        assert_eq!(path.ledger.steps[0].step.inputs["potion"], 1);
        assert_eq!(path.buffers[0].extra_hours, 0.);
        b.setup.potion = Some(Slot::new("potion", DepletionMode::SelfSustain));
        b.calibrate(&ctx, &req.profile).unwrap();
        assert_eq!(b.buffer.as_ref().unwrap().recommended["potion"], 4);
    }

    #[test]
    fn hunting_batches_match_independent_trials_through_level_and_stock_changes() {
        use mi2_data::{ComponentModifier, StatKey};
        use rand_core::Rng;
        let (runner, mut req, mut batch) = hunt(0.25);
        let mut catalog = (**runner.catalog()).clone();
        let boost = |value| ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:HuntingAction".into(),
                name: "FlatTrappingSuccessChance".into(),
            },
            value,
            local_context: Some(serde_json::json!({
                "Component": {"Entity":"MelvorBase:Hunting", "Component":"Action"}
            })),
            from_context: None,
            condition: None,
            scaling: None,
        };
        let animal = catalog.hunting_animals.get_mut("test:Boar").unwrap();
        animal.bait_modifier_template.push(boost(0.2));
        animal.log_to_journal = true;
        animal.base_experience = 35.;
        animal.base_journal_trapping_experience = 20.;
        catalog
            .items
            .get_mut("trap")
            .unwrap()
            .capabilities
            .hunting_trap
            .as_mut()
            .unwrap()
            .fail_bonuses
            .push(boost(0.1));
        req.profile.active_rare_bonus_events.insert(
            "MelvorBase:Hunting".into(),
            mi2_data::profile::ActiveRareBonusEvent {
                event_id: "test:Event".into(),
                charges_left: 1,
                is_activated: true,
            },
        );
        req.profile.owned_pool.set_bank_quantity("bait", 9);
        req.profile.owned_pool.set_bank_quantity("trap", 33);
        batch.setup.trapless_enabled = false;
        for mode in [DepletionMode::Deplete, DepletionMode::SelfSustain] {
            batch.setup.trap = Some(Slot::new("trap", mode));
            batch.setup.bait = Some(Slot::new("bait", mode));
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::Actions(15),
                ..Default::default()
            };
            let group = SkillTrials::new(
                &catalog,
                &req.profile,
                batch.setup.clone(),
                &batch.target,
                cfg.clone(),
            );
            (0..64_u64).into_par_iter().for_each(|i| {
                let mut a = Xoshiro256PlusPlus::seed_from_u64(SEED + i);
                let mut b = a.clone();
                let expected = crate::skills::simulate_skill_trial(
                    &catalog,
                    &req.profile,
                    &batch.setup,
                    &batch.target,
                    &cfg,
                    &mut a,
                );
                let actual = group.run(&mut b);
                assert!(actual.failures > 0 || actual.actions_completed == 15);
                assert!(!actual.milestones.is_empty());
                assert_eq!(expected, actual, "trial {i} with {mode:?}");
                assert_eq!(a.next_u64(), b.next_u64());
            });
        }
    }

    #[test]
    fn a_first_rare_catch_credits_hunting_discoveries_and_levels_once() {
        use mi2_data::{
            HuntingAnimalSpecies, MasteryGuildRank, MasteryGuildTask, WeightedSpeciesRef,
        };
        use serde_json::json;
        const SKILL: &str = "MelvorBase:Hunting";
        const STAT: &str = "MelvorBase:HuntingAnimalSpeciesTrapped";
        let (base, req, mut b) = hunt(1.);
        let mut catalog = (**base.catalog()).clone();
        let animal = catalog.hunting_animals.get_mut("test:Boar").unwrap();
        animal.log_to_journal = true;
        animal.base_journal_trapping_experience = crate::skills::hunting_journal_xp_for_level(5);
        animal.base_rare_species_chance = 1.;
        animal.rare_species.push(WeightedSpeciesRef {
            species_id: "rare".into(),
            weight: 1.,
        });
        catalog.hunting_animal_species.insert(
            "rare".into(),
            HuntingAnimalSpecies {
                id: "rare".into(),
                display_name: "Rare".into(),
                icon: String::new(),
                extra_products: vec![mi2_data::ChanceItemQty {
                    item_id: "egg".into(),
                    chance: 1.,
                    quantity: 2,
                    is_collectable: true,
                }],
                requirements: vec![],
            },
        );
        for (kind, data) in [
            ("HuntingMaxLevelAnimals", json!({"Level":5, "Count":1})),
            ("HuntingUniqueRareSpeciesFound", json!({"Count":1})),
            (
                "HuntingAnimalSpecies",
                json!({"Statistic":STAT,"Species":"rare","Value":1}),
            ),
            ("HuntingUniqueCollectablesFound", json!({"Count":1})),
        ] {
            catalog.mastery_guild_tasks.insert(
                kind.into(),
                MasteryGuildTask {
                    id: kind.into(),
                    skill_id: Some(SKILL.into()),
                    category: "Novice".into(),
                    custom_description: None,
                    goal: None,
                    condition_goal: Some(json!({"Type":format!("MelvorBase:{kind}"),"Data":data})),
                    has_trigger_goal: false,
                    linked_task: None,
                },
            );
        }
        catalog.mastery_guild_ranks.insert(
            "rank".into(),
            MasteryGuildRank {
                id: "rank".into(),
                skill_id: Some(SKILL.into()),
                display_name: "Rank".into(),
                point_percent_required: 1.,
            },
        );
        let runner = SimRunner::new(catalog.into(), Default::default());
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: Default::default(),
        };
        let mut p = Path::new(&req);
        b.stop = StopCondition::Actions(1);
        assert!(ctx.batch_promotion(&mut p, SKILL, "rank", SEED).is_err());
        let first = b.run(&ctx, &req.profile, true, SEED);
        assert_eq!(first.hunting_traps_by_species["rare"], 1);
        assert_eq!(first.mastery_guild_hints.len(), 4);
        ctx.skill(&mut p, &b, SEED).unwrap();
        assert_eq!(
            p.ledger.profile.hunting_journal["test:Boar"].journal_level,
            5
        );
        p.ledger
            .profile
            .hunting_journal
            .get_mut("test:Boar")
            .unwrap()
            .journal_level = 4;
        assert!(ctx.batch_promotion(&mut p, SKILL, "rank", SEED).is_err());
        p.ledger
            .profile
            .hunting_journal
            .get_mut("test:Boar")
            .unwrap()
            .journal_level = 5;
        ctx.batch_promotion(&mut p, SKILL, "rank", SEED).unwrap();
        assert!(p.ledger.profile.has_mastery_guild_rank(SKILL, "rank"));
        let repeat = b.run(&ctx, &p.ledger.profile, true, SEED + 1);
        assert!(repeat.mastery_guild_hints.is_empty());
        ctx.skill(&mut p, &b, SEED + 1).unwrap();
        let profile = &p.ledger.profile;
        assert_eq!(profile.hunting_species_statistic(STAT, "rare"), 2.);
        assert_eq!(
            profile.hunting_animal_statistic("MelvorBase:HuntingAnimalTrapped", "test:Boar"),
            2.
        );
        assert_eq!(
            profile.item_statistic("MelvorBase:BankItemFound", "egg"),
            4.
        );
        assert_eq!(profile.hunting_unique_rare_species_found, 1);
        assert_eq!(profile.hunting_unique_collectables_found, 1);
    }

    #[test]
    fn trapless_bait_must_last_and_disabled_slots_need_nothing() {
        let (runner, mut req, mut b) = hunt(1.);
        req.profile.owned_pool.set_bank_quantity("bait", 1);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        b.setup.bait = Some(Slot::new("bait", DepletionMode::SelfSustain));
        b.setup.trap = Some(Slot::new("trap", DepletionMode::SelfSustain));
        let partial = b.run(&ctx, &req.profile, true, SEED);
        assert_eq!(
            (partial.hunting_traps_with_bait, partial.actions_completed),
            (1, 4)
        );
        assert!(!b.finished(&partial));
        b.calibrate(&ctx, &req.profile).unwrap();
        assert_eq!(
            b.buffer.as_ref().unwrap().recommended,
            Stock::from([("bait".into(), 4)])
        );
        b.setup.trap = None;
        b.setup.bait.as_mut().unwrap().enabled = false;
        b.calibrate(&ctx, &req.profile).unwrap();
        assert!(b.buffer.is_none());
        assert!(b.finished(&b.run(&ctx, &req.profile, true, SEED)));
        b.setup.trapless_enabled = false;
        assert!(!b.finished(&b.run(&ctx, &req.profile, true, SEED)));
    }

    #[test]
    fn hunting_holdouts_match_full_and_finite_replay_with_variable_demand() {
        let (runner, req, mut batch) = hunt(0.35);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        batch.setup.trapless_enabled = false;
        batch.setup.trap = Some(Slot::new("trap", DepletionMode::SelfSustain));
        batch.stop = StopCondition::Actions(32);
        let mut stock = Stock::from([("trap".into(), 5)]);
        for baited in [false, true] {
            if baited {
                batch.setup.bait = Some(Slot::new("bait", DepletionMode::SelfSustain));
                assert!(!batch.simple_hunting_order(&stock));
                stock.insert("bait".into(), 4);
            }
            let mut reference = batch.clone();
            // The disabled slot has no bonuses but forces two separate replays.
            let mut disabled = Slot::new("potion", DepletionMode::Deplete);
            disabled.enabled = false;
            reference.setup.potion = Some(disabled);
            assert!(batch.simple_hunting_order(&stock));
            assert!(!reference.simple_hunting_order(&stock));
            for seed in [SEED, 20261229] {
                let run = |b: &Batch| {
                    b.measure(&ctx, &req.profile, ProgressionMode::Dynamic, seed)
                        .unwrap()
                        .unwrap()
                };
                let expected = run(&reference);
                let actual = run(&batch);
                assert!(actual.trials >= 128);
                assert_eq!(
                    serde_json::to_value(actual).unwrap(),
                    serde_json::to_value(expected).unwrap()
                );
            }
        }
        batch.setup.trap.as_mut().unwrap().depletion_mode = DepletionMode::Deplete;
        assert!(!batch.simple_hunting_order(&stock));
    }

    #[test]
    fn last_trap_can_complete_the_batch_but_one_short_cannot() {
        let (runner, mut req, mut b) = hunt(1.);
        req.profile.owned_pool.set_bank_quantity("trap", 4);
        b.setup.trapless_enabled = false;
        b.setup.trap = Some(Slot::new("trap", DepletionMode::SelfSustain));
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        b.calibrate(&ctx, &req.profile).unwrap();
        assert_eq!(b.buffer.as_ref().unwrap().recommended["trap"], 4);
        let mut path = Path::new(&req);
        ctx.skill(&mut path, &b, SEED).unwrap();
        assert_eq!(path.ledger.steps[0].step.inputs["trap"], 4);
        let mut short = req.profile.clone();
        short.owned_pool.set_bank_quantity("trap", 3);
        assert!(!b.finished(&b.run(&ctx, &short, true, SEED)));
    }

    #[test]
    fn funded_item_goal_counts_prep_and_requires_the_last_product() {
        let (runner, mut req, mut b) = hunt_with_products(
            1.,
            vec![
                mi2_data::ChanceItemQty {
                    item_id: "hide".into(),
                    quantity: 1,
                    chance: 1.,
                    is_collectable: false,
                };
                2
            ],
        );
        req.profile
            .set_item_statistic("MelvorBase:BankItemFound", "hide", 3.);
        req.profile.owned_pool.set_bank_quantity("hide", 100);
        req.profile.owned_pool.set_bank_quantity("trap", 4);
        b.setup.trapless_enabled = false;
        b.setup.trap = Some(Slot::new("trap", DepletionMode::SelfSustain));
        b.stop = StopCondition::TargetItemQty {
            item_id: "hide".into(),
            quantity: 11,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        b.calibrate(&ctx, &req.profile).unwrap();
        assert_eq!(b.buffer.as_ref().unwrap().recommended["trap"], 4);
        let exact = b.run(&ctx, &req.profile, true, SEED);
        assert!(b.finished(&exact));
        assert_eq!(exact.total_produced("hide"), 8);
        let mut short = req.profile.clone();
        short.owned_pool.set_bank_quantity("trap", 3);
        assert!(!b.finished(&b.run(&ctx, &short, true, SEED)));

        for (prepared, actions) in [(3, 3), (8, 0)] {
            let mut path = Path::new(&req);
            assert!(
                path.ledger
                    .apply_timed(
                        ctx.catalog(),
                        TimedStep {
                            label: "Prep".into(),
                            outputs: Stock::from([("hide".into(), prepared)]),
                            complete: true,
                            ..Default::default()
                        }
                    )
                    .unwrap()
            );
            ctx.skill(&mut path, &b, SEED).unwrap();
            assert_eq!(
                path.ledger.profile.owned_pool.bank_quantity("trap"),
                4 - actions
            );
            assert_eq!(
                path.ledger.profile.owned_pool.bank_quantity("hide"),
                100 + prepared + 2 * actions
            );
            assert_eq!(path.buffers.len(), usize::from(actions > 0));
            ctx.skill(&mut path, &b, SEED).unwrap();
            assert_eq!(path.ledger.steps.len(), 1 + usize::from(actions > 0));
        }
    }

    #[test]
    fn stochastic_hunt_orders_joint_attempts_without_extending_a_finite_potion() {
        let (runner, mut req, mut b) = hunt(0.5);
        req.profile.owned_pool.set_bank_quantity("potion", 1);
        b.setup.trapless_enabled = false;
        b.setup.trap = Some(Slot::new("trap", DepletionMode::SelfSustain));
        b.setup.bait = Some(Slot::new("bait", DepletionMode::SelfSustain));
        b.setup.potion = Some(Slot::new("potion", DepletionMode::Deplete));
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        b.calibrate(&ctx, &req.profile).unwrap();
        let buf = b.buffer.as_ref().unwrap();
        assert!(buf.covered * 100 >= 95 * buf.trials);
        assert_eq!(buf.recommended["trap"], buf.recommended["bait"]);
        assert!(!buf.recommended.contains_key("potion"));
        assert!(buf.recommended["trap"] > buf.mean["trap"]);
        let mut finite = req.profile.clone();
        set_stock(&mut finite, ctx.catalog(), &buf.recommended);
        let successful = (0..512)
            .filter(|i| b.finished(&b.run(&ctx, &finite, true, SEED + 50_000 + i)))
            .count();
        assert!(successful * 100 >= 95 * 512, "{successful} {buf:?}");
        eprintln!(
            "Independent hunt holdout: {successful}/512, order {:?}, mean {:?}, validation {}/{}",
            buf.recommended, buf.mean, buf.covered, buf.trials
        );
    }

    #[test]
    fn set_stock_clamps_currency_above_i64_max() {
        const GOLD: &str = "MelvorBase:GoldPieces";
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            GOLD.into(),
            mi2_data::Currency {
                id: GOLD.into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        let mut profile = PlayerProfile::default();
        let mut stock = Stock::new();
        stock.insert(GOLD.into(), (i64::MAX as u64) + 100);
        set_stock(&mut profile, &catalog, &stock);
        assert_eq!(profile.owned_pool.currency(GOLD), i64::MAX);
    }

    #[test]
    fn context_block_clamps_solvent_fractional_slayer_currency_rounding() {
        const SC: &str = "MelvorBase:SlayerCoins";
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            SC.into(),
            mi2_data::Currency {
                id: SC.into(),
                display_name: "Slayer Coins".into(),
                display_name_short: "SC".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.slayer_masters.insert(
            "MelvorBase:Master".into(),
            mi2_data::SlayerMaster {
                id: "MelvorBase:Master".into(),
                display_name: "Master".into(),
                icon: String::new(),
                areas: vec![],
                unlock_requirements: vec![],
                base_task_length: 10,
                reroll_cost: mi2_data::CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 0,
                },
                block_slots: vec![],
                block_cost: mi2_data::CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 0,
                },
                reward_currency: SC.into(),
            },
        );
        let target = CombatTarget::SlayerMaster("MelvorBase:Master".into());
        let profile = PlayerProfile::default();
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Combat {
                target: target.clone(),
                duration_hours: Some(1.0),
                loadout_override: None,
                fighting_slayer_task: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: ledger::Plans::for_goal(&req.goal),
        };
        let mut cand = combat::CombatBlockCandidate {
            duration_hours: Some(1.0),
            label: "Master".into(),
            loadout: SkillLoadout::default(),
            mean_stock: combat::CombatSupplyVector::default(),
            recommended_stock: combat::CombatSupplyVector::default(),
            additional_stock: combat::CombatSupplyVector::default(),
            calibration: combat::CombatBlockSample::default(),
            validation: combat::CombatBlockSample::default(),
            used_final_holdout: false,
            actionable_reasons: vec![],
            feasible: true,
        };
        cand.validation.coverage = 1.0;
        cand.validation.covered = 100;
        cand.validation.trials = 100;
        // Exact 0.5-coin tie: floor(49.5)=49 < ceil(49.5)=50, yet unrounded block is solvent.
        cand.validation
            .average_currency_looted
            .insert(SC.into(), 49.5);
        cand.validation
            .average_currency_consumed
            .insert(SC.into(), 49.5);
        let mut path = Path::new(&req);
        assert!(
            ctx.block(&mut path, &cand, &target, 1.0, Some(0), 0)
                .is_ok(),
            "solvent fractional Slayer currency tie must not be falsely rejected"
        );

        // Genuine deficit (49.0 looted vs 50.0 spent with 0 balance) must still fail.
        let mut deficit = cand;
        deficit
            .validation
            .average_currency_looted
            .insert(SC.into(), 49.0);
        deficit
            .validation
            .average_currency_consumed
            .insert(SC.into(), 50.0);
        let mut deficit_path = Path::new(&req);
        let err = ctx
            .block(&mut deficit_path, &deficit, &target, 1.0, Some(0), 0)
            .expect_err("genuine deficit must fail");
        assert!(
            err.to_string()
                .contains("Combat supplies unavailable after prep"),
            "got {err:?}"
        );
    }
}

#[cfg(test)]
mod artisan_tests;
