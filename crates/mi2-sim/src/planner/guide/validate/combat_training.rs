//! Independent combat pricing, finite supply orders and a single paid draw.
use super::*;
use crate::planner::guide::matrix::{self, ActivityColumn};
use crate::planner::{Context, Goal, Path, PlannerRequest};
use crate::stock::Stock;

// Reassess after the assignment is known. Covering a whole multi-hour
// level target before seeing the first enemy can overbuy thousands of meals.
const SLAYER_CHECK_HOURS: f64 = 0.25;
const PROBE_SEED: u64 = 0x6775_6964_6566_6974;
fn allowance(average: f64) -> u64 {
    if !average.is_finite() || average <= 0. {
        return 0;
    }
    // A small buffer for variable hits and food on a duration order.
    (average + 2. * average.sqrt()).ceil() as u64
}

pub(super) fn column_food(catalog: &GameCatalog, col: &ActivityColumn, hours: f64) -> FoodOrder {
    // Convert the simulated stack to healing before choosing a substitute.
    let hp = col
        .inputs_per_unit
        .iter()
        .filter_map(|(id, rate)| {
            let heal = catalog
                .items
                .get(id)?
                .capabilities
                .food
                .as_ref()?
                .base_healing
                .max(0) as u64;
            Some(allowance(rate * hours).saturating_mul(heal))
        })
        .fold(0, u64::saturating_add);
    FoodOrder::Healing(hp)
}

pub(super) fn column_prayer(col: &ActivityColumn, hours: f64) -> u64 {
    let rate = -col
        .currency_net_per_unit
        .get(PRAYER_POINTS)
        .copied()
        .unwrap_or(0.);
    allowance(rate * hours)
}

pub(super) fn column_attacks(catalog: &GameCatalog, col: &ActivityColumn, hours: f64) -> u64 {
    let ColumnAction::Combat {
        loadout: Some(kit), ..
    } = &col.action
    else {
        return 1;
    };
    let spell = kit
        .magic_spell
        .as_ref()
        .and_then(|id| catalog.magic_spells.get(id));
    let mut attacks = 0.0_f64;
    for (id, rate) in &col.inputs_per_unit {
        if let Some(cost) = spell.and_then(|sp| {
            sp.rune_costs
                .iter()
                .find(|c| c.item_id == *id && c.quantity > 0)
        }) {
            attacks = attacks.max(rate / cost.quantity as f64);
        } else if catalog
            .items
            .get(id)
            .and_then(|i| i.capabilities.equipment.as_ref())
            .is_some_and(|e| e.ammo_type.is_some())
        {
            attacks = attacks.max(*rate);
        }
    }
    allowance(attacks * hours).max(1)
}

fn first_safe_hp(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master: &mi2_data::SlayerMaster,
) -> Option<u32> {
    const HP: &str = "MelvorBase:Hitpoints";
    let mut low = profile.skill_level(HP);
    let mut high = mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;
    if matrix::safe_slayer_pool(catalog, profile, master) {
        return Some(low);
    }
    let mut probe = profile.clone();
    let mut safe = |level| {
        probe.set_skill_progress(HP, level, crate::skills::standard_xp_for_level(level));
        matrix::safe_slayer_pool(catalog, &probe, master)
    };
    if !safe(high) {
        return None;
    }
    while low + 1 < high {
        let mid = low + (high - low) / 2;
        if safe(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    Some(high)
}

// Rank-only plans can also need the HP prerequisite. Never make the
// projected safety level available to a paid replay without training it.
pub(in crate::planner) fn slayer_hp_gate(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> Option<u32> {
    let kit = profile.loadout_for_skill(COMBAT);
    let projected = combat::projected_stock(catalog, profile, &kit, true);
    slayer_thresholds(catalog, profile, &projected)
        .min()
        .filter(|&level| level > profile.skill_level("MelvorBase:Hitpoints"))
}

fn slayer_thresholds<'a>(
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    projected: &'a PlayerProfile,
) -> impl Iterator<Item = u32> + 'a {
    catalog
        .slayer_masters
        .values()
        .filter(move |m| {
            evaluate_requirements(
                &catalog.effective_slayer_master_requirements(m),
                profile,
                catalog,
            )
            .is_unlocked()
        })
        .filter_map(move |m| first_safe_hp(catalog, projected, m))
}

/// Optional training can open the next safe task pool even if an
/// earlier master is already usable. The paid run still checks each fight.
pub(in crate::planner) fn next_slayer_gate(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> Option<u32> {
    let kit = profile.loadout_for_skill(COMBAT);
    let projected = combat::projected_stock(catalog, profile, &kit, true);
    slayer_thresholds(catalog, profile, &projected)
        .filter(|&level| level > profile.skill_level("MelvorBase:Hitpoints"))
        .min()
}

pub(in crate::planner) fn train_combat_gate(
    ctx: &Context<'_>,
    ledger: &mut Ledger,
    skill: &str,
    level: u32,
    seed: u64,
) -> Result<(), SimError> {
    let excluded = &ctx.req.excluded_skills;
    if upgrades::excludes_training(ctx.catalog(), excluded, skill) {
        return Err(SimError::InvalidTarget(format!(
            "Prerequisite {} training is excluded",
            crate::planner::short(skill)
        )));
    }
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
    let mut supplies = Stock::new();
    let goals = TrainingGoals {
        levels: &BTreeMap::new(),
        ranks: &BTreeMap::new(),
        allow_sell_surplus: false,
    };
    for block in 0..600 {
        ctx.check()?;
        let current = ledger.profile.skill_level(skill);
        if current >= level {
            return Ok(());
        }
        if !train(
            ctx.runner,
            &ctx.plans,
            goals,
            excluded,
            ledger,
            &mut supplies,
            skill,
            level.min(current + 6),
            false,
            seed.wrapping_add(block),
            &mut rng,
            ctx.token,
        )? {
            break;
        }
    }
    Err(SimError::InvalidTarget(format!(
        "Could not safely train {} to {level}",
        crate::planner::short(skill)
    )))
}

#[derive(Clone, Copy)]
pub(super) struct TrainingGoals<'a> {
    pub(super) levels: &'a BTreeMap<String, u32>,
    pub(super) ranks: &'a BTreeMap<String, String>,
    pub(super) allow_sell_surplus: bool,
}

// ActiveSlayerMaster.StartInitialTask exposes the enemy before combat.
fn request_assignment(
    catalog: &GameCatalog,
    ledger: &mut Ledger,
    master: &str,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> Result<bool, SimError> {
    let Some(m) = catalog.slayer_masters.get(master) else {
        return Ok(false);
    };
    let cfg = CombatSimConfig {
        request_slayer_assignment: true,
        cancel_token: Some(token.clone()),
        time_weather: Some(ledger.profile.time_weather.clone()),
        collect_stat_provenance: false,
        populate_bracket_cache: false,
        ..Default::default()
    };
    let rolled = simulate_slayer_master_trial_with_config(
        catalog,
        &ledger.profile,
        master,
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        rng,
    );
    if token.is_cancelled() || rolled.stop_reason == CombatStopReason::Cancelled {
        return Err(SimError::Cancelled);
    }
    let Some(task) = &rolled.slayer_task_update else {
        return Ok(false);
    };
    let Some(enemy) = task
        .enemy_id
        .as_ref()
        .and_then(|id| catalog.enemies.get(id))
    else {
        return Ok(false);
    };
    let cost = rolled
        .slayer_coins_spent_rerolls
        .saturating_add(rolled.slayer_coins_spent_extensions);
    if cost == 0 && rolled.tasks_assigned == 0 && rolled.tasks_extended == 0 {
        return Ok(true);
    }
    let mut spent = Stock::new();
    if cost > 0 {
        spent.insert(m.reward_currency.clone(), cost);
    }
    let remaining = task.length.saturating_sub(task.progress);
    let step = TimedStep {
        activity_id: format!("slayer_assignment:{master}"),
        label: format!(
            "{} assignment · {} ({} remaining)",
            m.display_name, enemy.display_name, remaining
        ),
        skill_id: COMBAT.into(),
        currencies_spent: spent,
        complete: true,
        ..Default::default()
    };
    ledger.apply_observed_combat(
        catalog,
        &CombatTarget::SlayerMaster(master.into()),
        step,
        rolled.completions(),
        &Stock::new(),
    )
}

struct OptionRate {
    target: CombatTarget,
    label: String,
    loadout: SkillLoadout,
    hours: f64,
    food: u64,
    charges: u64,
    // Stop at a kill boundary. A slow opponent can otherwise consume
    // the whole restock interval without awarding any Slayer XP.
    slayer_kills: Option<u64>,
}

// A training window limits the next order, never the XP-rate ranking.
// Short fights, Slayer assignments and final level stops stay exact.
fn training_window(hours: f64) -> f64 {
    if hours > 10. {
        (hours * 0.5).clamp(5., 18.)
    } else {
        hours.min(5.)
    }
}

impl OptionRate {
    fn cost_with_supplies(&self, preparation: f64) -> f64 {
        if self.slayer_kills.is_some() {
            self.hours + preparation
        } else {
            self.hours * (1. + preparation / training_window(self.hours))
        }
    }
}

struct CombatProbe<'a> {
    catalog: &'a GameCatalog,
    excluded: &'a BTreeSet<String>,
    sid: &'a str,
    gap: f64,
    token: &'a SimJobToken,
}

impl CombatProbe<'_> {
    fn rate(
        &self,
        profile: &PlayerProfile,
        target: CombatTarget,
        label: String,
        loadout: SkillLoadout,
    ) -> Option<OptionRate> {
        let Self {
            catalog,
            excluded,
            sid,
            gap,
            token,
        } = *self;
        let slayer = matches!(target, CombatTarget::SlayerMaster(_));
        let projected = combat::projected_stock(catalog, profile, &loadout, slayer);
        let cfg = CombatSimConfig {
            cancel_token: Some(token.clone()),
            progression_mode: ProgressionMode::FrozenSnapshot,
            stop_on_death: true,
            max_duration_hours: if slayer { 8. } else { 0.35 },
            time_weather: Some(profile.time_weather.clone()),
            populate_bracket_cache: false,
            collect_stat_provenance: false,
            ..Default::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(PROBE_SEED);
        let out = simulate_combat_trial_with_config(
            catalog,
            &projected,
            &loadout,
            &target,
            if slayer {
                CombatStopCondition::Kills(1)
            } else {
                CombatStopCondition::DurationHours(0.15)
            },
            None,
            &cfg,
            &mut rng,
        )
        .into_inventory();
        let xp = out.xp_gained.get(sid).copied().unwrap_or_default();
        if out.deaths > 0
            || out.lethal_oneshot_warning
            || out.elapsed_hours <= 0.
            || xp <= 0.
            || matrix::xp_map_trains_excluded(catalog, excluded, &out.xp_gained)
        {
            return None;
        }
        let hours = (gap * out.elapsed_hours / xp).max(0.01);
        if !hours.is_finite() {
            return None;
        }
        let hours = if slayer { hours.min(20.) } else { hours };
        let factor = hours / out.elapsed_hours;
        let food = (out.food_consumed as f64 * factor).ceil() as u64;
        let charges = ((out.prayer_points_consumed
            + out.ammo_consumed
            + out.runes_consumed.values().sum::<u64>()) as f64
            * factor)
            .ceil() as u64;
        let slayer_kills = if let CombatTarget::SlayerMaster(master) = &target {
            // The opening pilot samples one kill. Later pricing can use the
            // visible assignment, the time window and the remaining XP gap.
            let remaining = profile
                .slayer_preferences
                .masters
                .get(master)
                .filter(|m| m.resume_current_task && m.current_task_enemy.is_some())
                .map_or(1, |m| {
                    u64::from(
                        m.current_task_length
                            .saturating_sub(m.current_task_progress),
                    )
                });
            let by_time = (SLAYER_CHECK_HOURS / out.elapsed_hours).floor() as u64;
            Some(remaining.min(by_time).min((gap / xp).ceil() as u64).max(1))
        } else {
            None
        };
        Some(OptionRate {
            target,
            label,
            loadout,
            hours,
            food,
            charges,
            slayer_kills,
        })
    }
}

/// Keep even the short route's initial costs. A stocked dose can be needed for
/// a passive effect or preserved during the first attack.
fn calibration(
    plans: &Plans,
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    opt: &OptionRate,
    sid: &str,
    milestone: u32,
    token: &SimJobToken,
) -> Result<Option<Stock>, SimError> {
    let slayer = matches!(opt.target, CombatTarget::SlayerMaster(_));
    let paid_window = training_window(opt.hours);
    // Long ordinary training is an adaptive duration order. Estimate
    // supplies on a bounded set of short windows, then procure and
    // replay every tick of the longer order against the real bank.
    // Never extrapolate kills, XP, drops, deaths, or a guild counter.
    let window = if slayer {
        SLAYER_CHECK_HOURS
    } else if opt.hours > 10. {
        0.5
    } else {
        paid_window
    };
    let stop = if let Some(kills) = opt.slayer_kills {
        CombatStopCondition::Kills(kills)
    } else if opt.hours > window {
        CombatStopCondition::DurationHours(window)
    } else {
        CombatStopCondition::TargetLevel {
            skill_id: sid.into(),
            target_level: milestone,
        }
    };
    let req = combat::CombatBlockRequest {
        target: opt.target.clone(),
        loadout_override: Some(opt.loadout.clone()),
        trials: if slayer { 96 } else { 20 },
        include_owned_alternatives: false,
        duration_hours: Some(window),
        seed: PROBE_SEED.wrapping_add(0x6f72646572),
        ..Default::default()
    };
    // Cover the upper demand tail, allowing for several successive orders.
    let kit = match plans.fight_checks.measure(
        catalog,
        profile,
        &req,
        sid,
        &stop,
        if slayer { 8 } else { 1 },
        &Default::default(),
        token,
    ) {
        Ok(kit) if kit.feasible => kit,
        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
        _ => return Ok(None),
    };
    let mut stock = kit.recommended_stock.order();
    if !slayer && paid_window > window {
        let periods = (paid_window / window).ceil() as u64;
        for q in stock.values_mut() {
            *q = q.saturating_mul(periods);
        }
    }
    for (id, q) in &mut stock {
        // A joint 95% order is useful for ranking. Guide fights must also
        // survive a long tail on the unobserved validation seed.
        if *q > 0
            && catalog
                .items
                .get(id)
                .is_some_and(|i| i.capabilities.food.is_some())
        {
            // Single hard kills have a far wider tail than a large batch.
            // Use the measured spread when it exceeds the count-based reserve.
            let reserve = if slayer {
                let mean = kit.mean_stock.items.get(id).copied().unwrap_or_default();
                (2. * (*q as f64).sqrt()).max(q.saturating_sub(mean) as f64 * 0.5)
            } else {
                (*q as f64).sqrt()
            };
            *q = q.saturating_add(reserve.ceil() as u64);
        }
    }
    Ok(Some(stock))
}

#[allow(clippy::too_many_arguments)]
fn prepare(
    runner: &SimRunner,
    plans: &Plans,
    supply_probes: &crate::chain::probes::ProbeBook,
    goals: TrainingGoals<'_>,
    excluded: &BTreeSet<String>,
    ledger: &Ledger,
    lo: &SkillLoadout,
    stock: &Stock,
    seed: u64,
    token: &SimJobToken,
) -> Result<Ledger, SimError> {
    let req = PlannerRequest {
        profile: ledger.profile.clone(),
        goal: Goal::Guide {
            targets: goals.levels.clone(),
            mastery_targets: goals.ranks.clone(),
            max_all_masteries: false,
            use_bank_stock: true,
            allow_sell_surplus: goals.allow_sell_surplus,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        deep: false,
        excluded_skills: excluded.clone(),
    };
    let ctx = Context {
        runner,
        req: &req,
        token,
        plans: Plans::for_job_with_probes(&req.goal, supply_probes.clone()),
    };
    let mut path = Path::new(&req);
    path.ledger = ledger.clone();
    let mut order = stock.clone();
    let prayer = order.remove(PRAYER_POINTS).unwrap_or_default();
    // Obtaining bones can consume supplies and gain levels. The order
    // for the main fight must still be present *after* that preparation.
    if prayer > 0 {
        ensure_prayer_points(
            runner,
            plans,
            excluded,
            true,
            &mut path.ledger,
            &mut Stock::new(),
            prayer,
            seed.wrapping_add(0x7070),
            token,
        );
    }
    ctx.procure(&mut path, &order, seed)?;
    if stock
        .iter()
        .any(|(id, &amount)| ctx.balance(&path.ledger.profile, id) < amount)
    {
        return Err(SimError::InvalidTarget(
            "Combat preparation left insufficient stock".into(),
        ));
    }
    path.ledger
        .profile
        .skill_loadouts
        .insert(COMBAT.into(), lo.clone());
    Ok(path.ledger)
}

#[allow(clippy::too_many_arguments)]
fn fight(
    catalog: &GameCatalog,
    excluded: &BTreeSet<String>,
    ledger: &mut Ledger,
    opt: &OptionRate,
    sid: &str,
    milestone: u32,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> Result<bool, SimError> {
    let cfg = CombatSimConfig {
        observe_all_combat_guilds: true,
        cancel_token: Some(token.clone()),
        progression_mode: ProgressionMode::Dynamic,
        stop_on_death: true,
        max_duration_hours: if opt.slayer_kills.is_some() { 8. } else { 20. },
        time_weather: Some(ledger.profile.time_weather.clone()),
        populate_bracket_cache: false,
        collect_stat_provenance: false,
        ..Default::default()
    };
    let stop = if let Some(kills) = opt.slayer_kills {
        CombatStopCondition::Kills(kills)
    } else if opt.hours > training_window(opt.hours) {
        CombatStopCondition::DurationHours(training_window(opt.hours))
    } else {
        CombatStopCondition::TargetLevel {
            skill_id: sid.into(),
            target_level: milestone,
        }
    };
    let mut spent = Stock::new();
    let out = if let CombatTarget::SlayerMaster(id) = &opt.target {
        let run = simulate_slayer_master_trial_with_config(
            catalog,
            &ledger.profile,
            id,
            crate::combat::slayer_stop_condition(&stop),
            None,
            &cfg,
            rng,
        )
        .into_inventory();
        let fee = run
            .slayer_coins_spent_rerolls
            .saturating_add(run.slayer_coins_spent_extensions);
        if fee > 0
            && let Some(master) = catalog.slayer_masters.get(id)
        {
            spent.insert(master.reward_currency.clone(), fee);
        }
        crate::combat::project_slayer_outcome(run)
    } else {
        simulate_combat_trial_with_config(
            catalog,
            &ledger.profile,
            &opt.loadout,
            &opt.target,
            stop,
            None,
            &cfg,
            rng,
        )
        .into_inventory()
    };
    if token.is_cancelled() || out.stop_reason == CombatStopReason::Cancelled {
        return Err(SimError::Cancelled);
    }
    if out.deaths > 0 || out.lethal_oneshot_warning {
        let reason = if out.food_exhausted || out.food_exhaustion_deaths > 0 {
            "ran out of food"
        } else if out.lethal_oneshot_warning {
            "exposed a hit above the Auto-Eat margin"
        } else {
            "caused a death"
        };
        return Err(SimError::UnsafeRoute(format!(
            "{} {reason} on a paid combat replay",
            opt.label
        )));
    }
    if out.elapsed_hours <= 0.
        || out.xp_gained.get(sid).copied().unwrap_or(0.) <= 0.
        || matrix::xp_map_trains_excluded(catalog, excluded, &out.xp_gained)
    {
        return Ok(false);
    }
    if out.prayer_points_consumed > 0 {
        spent.insert(PRAYER_POINTS.into(), out.prayer_points_consumed);
    }
    let events = out.completions();
    let inputs = out.charges(catalog, &opt.loadout);
    let step = TimedStep {
        activity_id: crate::planner::target_key(&ChainTarget::Combat(opt.target.clone())).into(),
        label: opt.label.clone(),
        skill_id: COMBAT.into(),
        active_hours: out.elapsed_hours,
        actions: out.kills,
        sub_actions: out.player_attacks_performed,
        inputs,
        outputs: out.items_looted,
        currencies_spent: spent,
        currencies_gained: out.currency_looted,
        xp_by_skill: out.xp_gained,
        setup_key: serde_json::to_string(&opt.loadout).unwrap_or_default(),
        complete: true,
        ..Default::default()
    };
    ledger.apply_observed_combat(catalog, &opt.target, step, events, &out.mastery_increments)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn train(
    runner: &SimRunner,
    plans: &Plans,
    goals: TrainingGoals<'_>,
    excluded: &BTreeSet<String>,
    ledger: &mut Ledger,
    newly: &mut Stock,
    sid: &str,
    milestone: u32,
    want_prayer: bool,
    seed: u64,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> Result<bool, SimError> {
    let catalog = runner.catalog();
    let mut base = ledger.clone();
    let mut lo = sanitize_loadout_for_ledger(catalog, &base.profile, COMBAT, excluded, None);
    let general = matches!(sid, SLAYER | PRAYER | "MelvorBase:Hitpoints");
    let style = if general {
        matrix::allowed_general_combat_styles(catalog, excluded)
            .into_iter()
            .filter(|id| {
                goals
                    .levels
                    .get(*id)
                    .is_some_and(|&goal| base.profile.skill_level(id) < goal)
            })
            .max_by_key(|id| goals.levels[*id] - base.profile.skill_level(id))
            .unwrap_or_else(|| {
                matrix::infer_general_combat_style(catalog, &base.profile, &lo, excluded)
            })
    } else {
        sid
    };
    if style.is_empty() {
        return Ok(false);
    }
    if style != MAGIC {
        lo.magic_spell = None;
        lo.magic_imbuement = None;
    }
    if style != RANGED {
        lo.ammo = None;
        lo.equipment.remove(AMMO_SLOT);
    }
    if !want_prayer {
        lo.prayers.clear();
    }
    // Unlock and equip only a starter. Orders for the whole fight depend
    // on the actual weapon, spell, stance, enemy, and remaining XP.
    let mut dummy = Stock::new();
    ensure_combat_style_supplies(
        runner,
        plans,
        excluded,
        true,
        &mut base,
        &mut dummy,
        style,
        &mut lo,
        1,
        seed.wrapping_add(0x6b6974),
        token,
    );
    if want_prayer {
        matrix::equip_efficient_unlocked_prayers(catalog, &base.profile, &mut lo);
    }
    if !matrix::ensure_legal_combat_stance(catalog, excluded, style, &mut lo) {
        return Ok(false);
    }
    let stocked = pick_best_stocked_food(catalog, &base.profile);
    let supply = matrix::pick_best_probe_food(catalog, &base.profile, excluded);
    if let Some(id) = supply.as_ref().or(stocked.as_ref()) {
        lo.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
            id,
            mi2_data::profile::DepletionMode::Deplete,
        ));
    }
    base.profile
        .skill_loadouts
        .insert(COMBAT.into(), lo.clone());
    if sid == SLAYER {
        sanitize_slayer_enemy_loadouts(catalog, &mut base.profile, excluded, style, want_prayer);
    }
    let xp = base.profile.skills.get(sid).map_or(0., |s| {
        s.xp.max(crate::skills::standard_xp_for_level(s.level))
    });
    let gap = crate::skills::standard_xp_for_level(milestone) - xp;
    if gap <= 0. {
        sync_newly_produced_steps(&base.steps, ledger.steps.len(), newly);
        *ledger = base;
        return Ok(true);
    }
    let probe = CombatProbe {
        catalog,
        excluded,
        sid,
        gap,
        token,
    };
    let mut options = Vec::new();
    if sid == SLAYER {
        let projected = combat::projected_stock(catalog, &base.profile, &lo, true);
        let mut hp_required = None;
        let hp = base.profile.skill_level("MelvorBase:Hitpoints");
        for m in catalog.slayer_masters.values() {
            if !evaluate_requirements(
                &catalog.effective_slayer_master_requirements(m),
                &base.profile,
                catalog,
            )
            .is_unlocked()
            {
                continue;
            }
            let Some(gate) = first_safe_hp(catalog, &projected, m) else {
                continue;
            };
            if gate > hp {
                hp_required = Some(hp_required.map_or(gate, |n: u32| n.min(gate)));
                continue;
            }
            if let Some(r) = probe.rate(
                &base.profile,
                CombatTarget::SlayerMaster(m.id.clone()),
                format!("Slayer · {}", m.display_name),
                lo.clone(),
            ) {
                options.push(r);
            }
        }
        // Pick a master before looking at any real assignment. Charge all
        // configured rolls once, then price the actual enemy. No resampling.
        if let Some(best) = options.iter().min_by(|a, b| a.hours.total_cmp(&b.hours))
            && let CombatTarget::SlayerMaster(id) = &best.target
        {
            if !request_assignment(catalog, &mut base, id, rng, token)? {
                return Ok(false);
            }
            let target = best.target.clone();
            let label = best.label.clone();
            let master = &catalog.slayer_masters[id];
            let mut kits = vec![lo.clone()];
            // A defensive stance used to raise HP can be extremely slow
            // against the assigned opponent. Compare legal owned weapons
            // and their stances again now that the player knows the target.
            let styles = matrix::allowed_general_combat_styles(catalog, excluded);
            for preset in crate::optimizer::combat_presets(catalog, &base.profile, false, |s| {
                styles
                    .iter()
                    .any(|preferred| matrix::training_stance(catalog, excluded, &s.id, preferred))
            }) {
                let mut candidate = sanitize_loadout_for_ledger(
                    catalog,
                    &base.profile,
                    COMBAT,
                    excluded,
                    Some(&preset.loadout),
                );
                candidate.food.clone_from(&lo.food);
                if !want_prayer {
                    candidate.prayers.clear();
                }
                for preferred in &styles {
                    let mut kit = candidate.clone();
                    if !matrix::ensure_legal_combat_stance(catalog, excluded, preferred, &mut kit)
                        || kits.contains(&kit)
                    {
                        continue;
                    }
                    let projected = combat::projected_stock(catalog, &base.profile, &kit, true);
                    if matrix::safe_slayer_pool(catalog, &projected, master) {
                        kits.push(kit);
                    }
                }
            }
            options = kits
                .into_iter()
                .filter_map(|kit| probe.rate(&base.profile, target.clone(), label.clone(), kit))
                .collect();
        }
        // Train the shortfall on a safe enemy, then recheck with the actual
        // paid profile. A hypothetical Hitpoints level never reaches the ledger.
        else if let Some(level) = hp_required
            && !upgrades::excludes_training(catalog, excluded, "MelvorBase:Hitpoints")
        {
            return train(
                runner,
                plans,
                goals,
                excluded,
                ledger,
                newly,
                "MelvorBase:Hitpoints",
                level.min(hp + 6),
                want_prayer,
                seed.wrapping_add(0x6870),
                rng,
                token,
            );
        }
    } else {
        let mut styles = vec![style];
        if general {
            styles.extend(
                matrix::allowed_general_combat_styles(catalog, excluded)
                    .into_iter()
                    .filter(|s| *s != style),
            );
        }
        // The shortlister also runs a finite 0.04 h simulation. A single
        // charged shot is a valid starter but cannot pass its rate screen.
        // Never use the projection for paid stock or ownership checks.
        let projected = combat::projected_stock(catalog, &base.profile, &lo, false);
        for preferred in styles {
            for opt in upgrades::combat_training_options_with_token(
                catalog,
                &projected,
                preferred,
                excluded,
                Some(token),
            ) {
                let mut candidate = opt.loadout;
                if !matrix::ensure_legal_combat_stance(catalog, excluded, preferred, &mut candidate)
                {
                    continue;
                }
                if preferred == MAGIC
                    && let Some((id, _)) =
                        matrix::pick_best_unlocked_spell(catalog, &base.profile, &candidate)
                    && candidate.magic_spell.is_none()
                {
                    candidate.magic_spell = Some(id);
                }
                if let Some(r) = probe.rate(&base.profile, opt.target, opt.label, candidate) {
                    options.push(r);
                }
            }
            if !options.is_empty() {
                break;
            }
        }
    }
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    options.sort_by(|a, b| a.hours.total_cmp(&b.hours));
    // A banked stack (even a rare drop) need not be replaced if it
    // actually covers a full order. Compare paid cost before switching.
    let initial = options.len();
    if let Some(food) = stocked.as_ref().filter(|id| Some(*id) != supply.as_ref()) {
        for i in 0..initial {
            let candidate = &options[i];
            let mut kit = candidate.loadout.clone();
            kit.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
                food,
                mi2_data::profile::DepletionMode::Deplete,
            ));
            if let Some(r) = probe.rate(
                &base.profile,
                candidate.target.clone(),
                candidate.label.clone(),
                kit,
            ) && r.food <= base.profile.owned_pool.consumable_quantity(food)
            {
                options.push(r);
            }
        }
    }
    // Price a fast setup and an efficient one. Time spent gathering and
    // cooking is often longer than the fight itself on a new account.
    let mut picks = vec![0];
    if let Some((i, _)) = options.iter().enumerate().min_by_key(|(_, o)| o.food)
        && i != 0
    {
        picks.push(i);
    }
    if let Some((i, _)) = options.iter().enumerate().min_by_key(|(_, o)| o.charges)
        && !picks.contains(&i)
    {
        picks.push(i);
    }
    if let Some((i, _)) = options.iter().enumerate().find(|(_, o)| {
        o.loadout
            .food
            .as_ref()
            .is_some_and(|f| base.profile.owned_pool.consumable_quantity(&f.item_id) >= o.food)
    }) && !picks.contains(&i)
    {
        picks.push(i);
    }
    let preferred = picks.len();
    for i in 1..options.len().min(8) {
        if !picks.contains(&i) {
            picks.push(i);
        }
    }
    // Identical orders within this milestone can share their resolved supply
    // graphs. Each pilot and the paid fight still start with a private ledger,
    // hazard list and draws from the caller's seed.
    let supply_probes = plans
        .probes
        .with_fresh_caches(token)
        .with_excluded_skills(excluded.clone());
    let mut best = None;
    for (idx, i) in picks.into_iter().enumerate() {
        if idx >= preferred && best.is_some() {
            break;
        }
        let Some(opt) = options.get(i) else { break };
        let Some(order) = calibration(plans, catalog, &base.profile, opt, sid, milestone, token)?
        else {
            continue;
        };
        let pilot = match prepare(
            runner,
            plans,
            &supply_probes,
            goals,
            excluded,
            &base,
            &opt.loadout,
            &order,
            PROBE_SEED,
            token,
        ) {
            Ok(p) => p,
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(_) => continue,
        };
        let hours = opt.cost_with_supplies((pilot.elapsed_hours - base.elapsed_hours).max(0.));
        if best.as_ref().is_none_or(|(_, _, time)| hours < *time) {
            best = Some((i, order, hours));
        }
    }
    let Some((index, order, _)) = best else {
        return Ok(false);
    };
    let opt = &options[index];
    let mut paid = prepare(
        runner,
        plans,
        &supply_probes,
        goals,
        excluded,
        &base,
        &opt.loadout,
        &order,
        seed,
        token,
    )?;
    let progress = paid.profile.skill_level(sid) >= milestone
        || fight(
            catalog, excluded, &mut paid, opt, sid, milestone, rng, token,
        )?;
    if progress {
        sync_newly_produced_steps(&paid.steps, ledger.steps.len(), newly);
        *ledger = paid;
    }
    Ok(progress)
}

#[cfg(test)]
#[test]
fn long_training_prices_the_xp_gap_and_repeated_resupply() {
    let rate = |hours| OptionRate {
        target: CombatTarget::Enemy("enemy".into()),
        label: String::new(),
        loadout: Default::default(),
        hours,
        food: 0,
        charges: 0,
        slayer_kills: None,
    };
    assert!(rate(42.).cost_with_supplies(2.) < rate(80.).cost_with_supplies(0.));
    assert_eq!(rate(108.).cost_with_supplies(1.), 114.);
    assert_eq!(rate(2.).cost_with_supplies(1.), 3.);
}

#[cfg(test)]
#[test]
fn viewing_a_slayer_assignment_pays_its_extension_once_without_a_free_kill() {
    let Some(catalog) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let id = "MelvorBase:Kuren";
    let master = &catalog.slayer_masters[id];
    let token = SimJobToken::new();
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(448);
    let mut p = PlayerProfile::default();
    p.set_skill_progress("MelvorBase:Hitpoints", 10, 1154.);
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    p.owned_pool
        .set_currency(master.reward_currency.clone(), 1_000_000);
    p.slayer_preferences
        .masters
        .entry(id.into())
        .or_default()
        .extended_enemies = catalog.enemies.keys().cloned().collect();
    let mut ledger = Ledger::new(p, Default::default());
    assert!(request_assignment(catalog, &mut ledger, id, &mut rng, &token).unwrap());
    let first = &ledger.steps[0].step;
    assert_eq!(first.actions, 0);
    assert!(first.xp_by_skill.is_empty() && first.outputs.is_empty());
    let price = first.currencies_spent[&master.reward_currency];
    assert!(price > 0);
    assert!(ledger.profile.is_slayer_current_task_extended(id));
    let assigned = ledger.profile.slayer_preferences.masters[id].clone();
    assert_eq!(assigned.current_task_progress, 0);
    assert!(assigned.current_task_enemy.is_some());
    assert!(assigned.current_task_length > master.base_task_length);
    assert!(request_assignment(catalog, &mut ledger, id, &mut rng, &token).unwrap());
    assert_eq!(ledger.steps.len(), 1);
    assert_eq!(ledger.profile.slayer_preferences.masters[id], assigned);
    assert_eq!(
        ledger.profile.owned_pool.currency(&master.reward_currency),
        1_000_000 - price as i64
    );
    assert!(ledger.profile.enemy_statistics.is_empty());
}
