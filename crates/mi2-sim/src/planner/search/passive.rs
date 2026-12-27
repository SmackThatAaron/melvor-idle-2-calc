//! A passive level method must compete on XP and elapsed time before the
//! frontier is truncated. Only the subsequent funded replay can win.
use super::*;
use crate::passive::{
    PassiveDemand, PassiveSlotRef, PassiveTarget, passive_rate_horizon, simulate_passive_goal_at,
    training_slots,
};

pub(super) fn score(
    ctx: &Context<'_>,
    path: &Path,
    target: &PassiveTarget,
    skill: &str,
    need_xp: f64,
) -> Option<(f64, bool)> {
    let catalog = ctx.catalog();
    let profile = &path.ledger.profile;
    let demand = PassiveDemand {
        target: target.clone(),
        duration_hours_cap: Some(1.),
        ..PassiveDemand::farming("", 0)
    };
    let mut plan = training_slots(catalog, profile, demand);
    if let PassiveTarget::Ranching { animal_id, .. } = target {
        plan.ranching = path.ledger.ranching.clone();
        plan.allocations.first_mut()?.assigned_slots.retain(|s| {
            let PassiveSlotRef::RanchingEnclosure { land_id, .. } = &s.slot else {
                return false;
            };
            plan.ranching.can_stock(profile, land_id, animal_id)
        });
    }
    let allocation = plan.allocations.first()?;
    if allocation.assigned_slots.is_empty() {
        return None;
    }
    let hours = passive_rate_horizon(catalog, profile, &plan, allocation, 1.);
    plan.allocations[0].demand.duration_hours_cap = Some(hours);
    let trial = simulate_passive_goal_at(
        catalog,
        profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(SEED),
        ctx.token,
        None,
        path.ready(),
    )?;
    let xp = trial.xp_by_skill.get(skill).copied().unwrap_or_default();
    if xp <= 0. || trial.passive_wall_hours <= 0. {
        // A partial growth cycle, short pilot or unlucky harvest doesn't
        // establish that the method is impossible. Keep it as a fallback.
        return Some((0., false));
    }
    let mut inputs = Stock::new();
    for (id, n) in trial
        .ingredients_consumed
        .iter()
        .chain(&trial.automation_items_consumed)
        .chain(&trial.compost_consumed)
        .chain(&trial.consumables_consumed)
    {
        let count = inputs.entry(id.clone()).or_default();
        *count = count.saturating_add(*n);
    }
    let required = |n: u64| (n as f64 * need_xp / xp).ceil() as u64;
    let funded = inputs
        .iter()
        .all(|(id, n)| profile.owned_pool.consumable_quantity(id) >= required(*n))
        && trial
            .currencies_consumed
            .iter()
            .all(|(id, n)| profile.owned_pool.currency(id).max(0) as u64 >= required(*n));
    Some((xp / trial.passive_wall_hours, funded))
}
