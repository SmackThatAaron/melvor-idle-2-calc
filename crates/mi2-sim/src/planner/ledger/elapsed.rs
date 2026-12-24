//! Price the sequence of work already paid for in a chain trial. This is
//! the timing-only counterpart of Ledger::simulate_replay. In particular,
//! it needs neither a second copy of the bank nor a second set of rolls.
use super::*;
use crate::chain::NodeTrialSample;

/// Give inputs of a long passive job priority over unrelated active work
/// that could run while the job is growing. Walk from each passive job
/// toward its inputs, visiting a shared supplier only once. Actual start
/// times, check-ins, shared slots and the order of waves remain binding.
pub(super) fn preparation_order<'a, I: Iterator<Item = &'a usize>>(
    durations: impl ExactSizeIterator<Item = f64>,
    inputs: impl Fn(usize) -> I,
) -> Vec<usize> {
    let count = durations.len();
    let mut delays: Vec<_> = durations.enumerate().filter(|&(_, h)| h > 0.).collect();
    if delays.is_empty() {
        return Vec::new();
    }
    delays.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut order = vec![usize::MAX; count];
    let mut pending = Vec::new();
    let mut previous = 0.;
    let mut rank = 0;
    for (node, delay) in delays {
        if previous != delay {
            rank += 1;
            previous = delay;
        }
        pending.push(node);
        while let Some(idx) = pending.pop() {
            if order[idx] == usize::MAX {
                order[idx] = rank;
                pending.extend(inputs(idx).copied());
            }
        }
    }
    order
}

pub(crate) struct TrialTiming {
    pub elapsed: f64,
    /// Duration of the union of passive work, including manual harvest
    /// waits. A delay before the first planting belongs only to elapsed.
    pub passive: f64,
}

pub(crate) fn elapsed(
    plan: &ResolvedDagPlan,
    samples: &[NodeTrialSample],
    schedule: &AfkSchedule,
    active: f64,
    passive: f64,
    mut starts: Option<&mut BTreeMap<usize, f64>>,
) -> Option<TrialTiming> {
    if passive <= 0. && schedule.is_continuous() {
        return Some(TrialTiming {
            elapsed: active,
            passive: 0.,
        });
    }
    let clock = Clock::new(schedule, &plan.active_working_profile).ok()?;
    let mut check_ins = CheckIns::default();
    let mut finished: Vec<Option<f64>> = vec![None; samples.len()];
    let mut active_until = 0.0_f64;
    let mut last_active: Option<&ResolvedDagNode> = None;
    let mut slots: BTreeMap<&str, f64> = BTreeMap::new();
    let mut left = samples.len();
    let mut elapsed = active;
    let mut passive_until = 0.0_f64;
    let mut passive_hours = 0.;
    let priority = preparation_order(samples.iter().map(|s| s.passive_wall_hours), |i| {
        samples[i]
            .input_demands
            .keys()
            .chain(&samples[i].replay_side_sources)
    });

    // A whole prep batch can run while independent crops grow. A recipe
    // starts only once *its* last ingredient is ready. An empty source
    // row (including a fully banked one) incurs no extra check-in.
    while left > 0 {
        let mut next = None;
        let mut progressed = false;
        for (index, (node, sample)) in plan.nodes.iter().zip(samples).enumerate() {
            if finished[index].is_some() {
                continue;
            }
            let Some(ready) = sample
                .input_demands
                .keys()
                .chain(&sample.replay_side_sources)
                .try_fold(0.0_f64, |at, &dep| finished[dep].map(|t| at.max(t)))
            else {
                continue;
            };
            let passive_step =
                sample.passive_wall_hours > 0. || !sample.replay_passive_slots.is_empty();
            if !passive_step && sample.active_hours <= 0. && sample.actions_completed <= 0. {
                finished[index] = Some(ready);
                left -= 1;
                progressed = true;
                continue;
            }
            let earliest = if passive_step {
                sample
                    .replay_passive_slots
                    .iter()
                    .filter_map(|s| slots.get(s.as_str()).copied())
                    .fold(ready, f64::max)
            } else {
                ready.max(active_until)
            };
            let continue_active = !passive_step
                && (earliest - active_until).abs() <= TIME_EPSILON
                && last_active.is_some_and(|prev| {
                    prev.source_id == node.source_id
                        && prev.loadout == node.loadout
                        && prev.fishing_priority_product_id == node.fishing_priority_product_id
                        && prev.artisan_reward_mode_id == node.artisan_reward_mode_id
                });
            let start = if continue_active {
                earliest
            } else {
                clock.interaction(earliest).0
            };
            // Buy or unpack ready supplies before starting a long job.
            // Otherwise buying a seed could wait behind hours of unrelated mining.
            let key = (
                start,
                !passive_step,
                sample.active_hours > 0. && !passive_step,
                sample.replay_passive_wave,
                if passive_step {
                    0
                } else {
                    priority.get(index).copied().unwrap_or(usize::MAX)
                },
                !continue_active,
                index,
            );
            if next.is_none_or(|old| key < old) {
                next = Some(key);
            }
        }
        // Finish resolving any zero-work dependencies before dispatching
        // another job. Their parents may already be ready now.
        if progressed {
            continue;
        }
        let (start, is_active, _, _, _, _, index) = next?;
        let sample = &samples[index];
        let finish = if is_active {
            active_until = clock.work(start, sample.active_hours, &mut check_ins);
            last_active = Some(&plan.nodes[index]);
            active_until
        } else {
            if let Some(map) = starts.as_deref_mut() {
                map.insert(index, start);
            }
            // The passive engine includes the grow ticks and manual harvest
            // wait. Its click overhead is part of active time, not an extra
            // grow cycle or a second job on the active skill.
            let finish = start + sample.passive_wall_hours;
            // Jobs are dispatched in increasing start order. Count only
            // the part of this interval outside all earlier intervals.
            passive_hours += (finish - start.max(passive_until)).max(0.);
            passive_until = passive_until.max(finish);
            for slot in &sample.replay_passive_slots {
                slots.insert(slot, finish);
            }
            finish
        };
        if !finish.is_finite() {
            return None;
        }
        finished[index] = Some(finish);
        left -= 1;
        elapsed = elapsed.max(finish);
    }
    Some(TrialTiming {
        elapsed,
        passive: passive_hours,
    })
}
