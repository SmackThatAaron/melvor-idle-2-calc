//! Price an independent full-window supply experiment without crediting
//! hypothetical prep or training to the chronological schedule being replayed.
use super::*;
use crate::schedule::{BlockSupplyPlan, ScheduleStepCandidate};

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_block(
    runner: &SimRunner,
    profile: &PlayerProfile,
    prep: &mut crate::schedule::Preparation,
    step: &ScheduleStepCandidate,
    setup: &SkillLoadout,
    hours: f64,
    seed: u64,
    token: &SimJobToken,
) -> Result<Option<BlockSupplyPlan>> {
    let goal = match &step.target {
        ChainTarget::SkillAction(target) => Goal::Level {
            skill_id: target.skill_id().into(),
            level: mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
            pin: Some(step.target.clone()),
        },
        ChainTarget::Combat(target) => Goal::Combat {
            target: target.clone(),
            duration_hours: Some(hours),
            loadout_override: Some(Box::new(setup.clone())),
            fighting_slayer_task: false,
        },
        _ => return Ok(None),
    };
    let req = PlannerRequest {
        profile: prep.bank.clone(),
        goal,
        max_upgrades: 0,
        setup_hours: 0.,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let ctx = Context {
        runner,
        req: &req,
        token,
        plans: ledger::Plans::for_job(&req.goal, token),
    };
    ctx.check()?;
    let mut order = match measure(&ctx, profile, step, setup, hours, seed) {
        Ok(Some(order)) => order,
        Ok(None) => return Ok(None),
        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
        Err(e) => {
            prep.incomplete = true;
            return Ok(Some(BlockSupplyPlan {
                // No complete validation cohort exists if a death stopped calibration.
                deaths: usize::from(matches!(e, SimError::UnsafeRoute(_))),
                warnings: vec![format!("Supply check stopped. {e}")],
                ..Default::default()
            }));
        }
    };
    // Demand (including any automatic shop decision) still uses the replay
    // profile. Only the independent quotes draw from the preparation bank.
    let profile = &prep.bank;
    for id in order.recommended.keys().chain(order.mean.keys()) {
        order.available.insert(id.clone(), ctx.balance(profile, id));
    }
    let reserve = |bank: &mut PlayerProfile| {
        let left = order
            .recommended
            .iter()
            .map(|(id, &n)| (id.clone(), ctx.balance(bank, id).saturating_sub(n)))
            .collect();
        set_stock(bank, ctx.catalog(), &left);
    };
    if !order.meets_target || prep.incomplete {
        if prep.incomplete {
            order
                .warnings
                .push("Cycle prep could not be priced after an earlier incomplete order.".into());
        }
        prep.incomplete = true;
        reserve(&mut prep.bank);
        if order.warnings.is_empty() {
            order
                .warnings
                .push("This order fell below 95% in the independent supply check.".into());
        }
        return Ok(Some(order));
    }

    // Price from two independent copies of the SAME pre-purchase bank. A
    // failed or unavailable acquisition path is not a zero-hour quote.
    let mut delivery = None;
    let mut quote = |stock: &Stock, commit: bool| -> Result<(f64, Stock)> {
        if covers(&order.available, stock) {
            return Ok((0., Stock::new()));
        }
        let mut path = Path::new(&req);
        ctx.procure(&mut path, stock, seed.wrapping_add(0x5052_4550))?;
        let mut paid = Stock::new();
        for step in &path.ledger.steps {
            add(&mut paid, &step.bank_withdrawals);
            for (id, &qty) in &step.step.currencies_spent {
                let key = ledger::currency_balance_key(profile, id);
                *paid.entry(key.into()).or_default() += qty;
            }
        }
        paid.retain(|_, amount| *amount > 0);
        let hours = path.ready();
        if commit {
            delivery = Some(path.ledger.profile);
        }
        Ok((hours, paid))
    };
    let mean = quote(&order.mean, order.mean == order.recommended);
    let prepared = if order.mean == order.recommended {
        mean.clone()
    } else {
        quote(&order.recommended, true)
    };
    ctx.check()?;
    if let Some(delivered) = delivery {
        sync_delivered_prep_state(&mut prep.bank, delivered);
    }
    prep.incomplete = prepared.is_err();
    reserve(&mut prep.bank);
    order.mean_prep_hours = mean.as_ref().ok().map(|(h, _)| *h);
    order.prep_hours = prepared.as_ref().ok().map(|(h, _)| *h);
    if let Ok((_, spent)) = &prepared {
        order.prep_spent.clone_from(spent);
    }
    match (mean, prepared) {
        (Ok((m, base)), Ok((p, spent))) => {
            order.extra_prep_hours = Some((p - m).max(0.));
            for (id, qty) in spent {
                let extra = qty.saturating_sub(base.get(&id).copied().unwrap_or(0));
                if extra > 0 {
                    order.extra_spent.insert(id, extra);
                }
            }
        }
        (Err(SimError::Cancelled), _) | (_, Err(SimError::Cancelled)) => {
            return Err(SimError::Cancelled);
        }
        (_, Err(e)) => order
            .warnings
            .push(format!("Could not plan all required supplies. {e}")),
        (Err(e), _) => order
            .warnings
            .push(format!("Could not price the mean stock. {e}")),
    }
    Ok(Some(order))
}

/// Carry forward persistent inventory, shop, quest, Farming plot, and Ranching
/// land/enclosure unlocks produced during independent supply preparation while
/// still withholding hypothetical skill XP/levels from `bank`.
pub(crate) fn sync_delivered_prep_state(bank: &mut PlayerProfile, delivered: PlayerProfile) {
    bank.owned_pool = delivered.owned_pool;
    bank.shop_purchases = delivered.shop_purchases;
    bank.claimable_quests = delivered.claimable_quests;
    bank.completed_quests = delivered.completed_quests;
    bank.active_quest_steps = delivered.active_quest_steps;
    bank.active_quest_step_progress = delivered.active_quest_step_progress;
    bank.unlocked_farming_plots = delivered.unlocked_farming_plots;
    bank.farming.unlocked_plots = delivered.farming.unlocked_plots;
    bank.ranching.unlocked_lands = delivered.ranching.unlocked_lands;
    bank.ranching.enclosures = delivered.ranching.enclosures;
    bank.unlocked_ranching_lands = delivered.unlocked_ranching_lands;
    bank.unlocked_ranching_enclosures = delivered.unlocked_ranching_enclosures;
}

fn skill_setup(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &SkillActionTarget,
    mut setup: SkillLoadout,
) -> SkillLoadout {
    // Bare consumable tools otherwise run without a stock check in a probe.
    // Keep required access tools even when they have to be procured first.
    let required = crate::chain::access::skill_required_access_consumables(
        catalog, profile, &setup, target, true,
    );
    setup.toolbelt.retain(|_, id| {
        profile.owned_pool.consumable_quantity(id) > 0
            || required.iter().any(|req| req.item_id == *id)
            || setup
                .potion
                .iter()
                .chain(setup.extra_consumables.values())
                .any(|s| s.item_id == *id)
            || !catalog
                .items
                .get(id)
                .and_then(|item| item.capabilities.toolbelt.as_ref())
                .is_some_and(|tool| !tool.consumes_on.is_empty())
    });

    crate::skills::retain_compatible_bait(
        catalog,
        target.skill_id(),
        target.target_id(),
        &mut setup,
    );
    // Price a whole window with active buffs. Empty Deplete slots stay
    // inactive unless the access probe identifies a required item.
    for slot in setup
        .potion
        .iter_mut()
        .chain(setup.extra_consumables.values_mut())
        .chain(setup.bait.iter_mut())
    {
        if slot.enabled
            && slot.depletion_mode == DepletionMode::Deplete
            && profile.owned_pool.consumable_quantity(&slot.item_id) > 0
        {
            slot.depletion_mode = DepletionMode::SelfSustain;
        }
    }
    // The animal determines whether the requested hunt is baited. Compatible
    // bait and required traps must last even when starting from zero stock.
    if matches!(target, SkillActionTarget::Hunting { .. }) {
        for slot in setup.bait.iter_mut().chain(setup.trap.iter_mut()) {
            slot.depletion_mode = DepletionMode::SelfSustain;
        }
    }
    setup
}

fn measure(
    ctx: &Context<'_>,
    profile: &PlayerProfile,
    step: &ScheduleStepCandidate,
    setup: &SkillLoadout,
    hours: f64,
    seed: u64,
) -> Result<Option<BlockSupplyPlan>> {
    let mode = ProgressionMode::FrozenSnapshot;
    let order = match &step.target {
        ChainTarget::SkillAction(target) => {
            let batch = Batch {
                label: step.activity_label.clone(),
                target: target.clone(),
                setup: skill_setup(ctx.catalog(), profile, target, setup.clone()),
                stop: StopCondition::DurationHours(hours),
                buffer: None,
                item_statistic: None,
                mastery: None,
                guard_hours: Some(hours + 0.5),
            };
            let Some(b) = batch.measure(ctx, profile, mode, seed)? else {
                return Ok(None);
            };
            BlockSupplyPlan {
                mean: b.mean,
                recommended: b.recommended,
                covered: b.covered,
                trials: b.trials,
                meets_target: b.trials > 0 && b.covered * 100 >= b.trials * 95,
                ..Default::default()
            }
        }
        ChainTarget::Combat(target) => {
            let req = combat::CombatBlockRequest {
                target: target.clone(),
                duration_hours: Some(hours),
                loadout_override: Some(setup.clone()),
                progression_mode: mode,
                trials: 40,
                seed,
                include_owned_alternatives: false,
                ..Default::default()
            };
            let c = combat::plan_combat_block(ctx.catalog(), profile, &req, ctx.token)?
                .candidates
                .into_iter()
                .next()
                .ok_or_else(|| invalid("No combat setup available"))?;
            let stock = |v: combat::CombatSupplyVector| {
                let mut stock = v.items;
                if v.prayer_points > 0 {
                    stock.insert(PRAYER.into(), v.prayer_points);
                }
                stock
            };
            BlockSupplyPlan {
                mean: stock(c.mean_stock),
                recommended: stock(c.recommended_stock),
                covered: c.validation.covered,
                trials: c.validation.trials,
                meets_target: c.feasible,
                deaths: c.validation.deaths,
                calibration_deaths: c.calibration.deaths,
                lethal_hit: c.validation.lethal_hit_warning || c.calibration.lethal_hit_warning,
                warnings: c.actionable_reasons,
                ..Default::default()
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(order))
}
