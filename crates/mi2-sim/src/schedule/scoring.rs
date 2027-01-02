//! Compare fully replayed assignments with the same daily units used by
//! Rankings. Stock cushions and extrapolated rates only guide the search.
use super::*;

pub(crate) const AFK_STALL_FRACTION: f64 = 0.05;

pub(crate) fn afk_utility(xp: f64, gp: f64, waste: f64, death: f64, lethal: bool) -> f64 {
    xp + gp - waste * 1e6 - death * 1e9 - if lethal { 1e9 } else { 0. }
}

#[inline]
fn norm_f64_nan_low(v: f64) -> f64 {
    if v.is_nan() {
        f64::NEG_INFINITY
    } else if v == 0.0 {
        0.0
    } else {
        v
    }
}

#[inline]
fn cmp_f64_nan_low(a: f64, b: f64) -> std::cmp::Ordering {
    norm_f64_nan_low(a).total_cmp(&norm_f64_nan_low(b))
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Rank {
    safe: bool,
    survival: f64,
    avoids_lethal_hit: bool,
    progresses: bool,
    avoids_stall: bool,
    objective: f64,
    less_idle: f64,
    target_xp: f64,
    net_gp: f64,
    fewer_switches: std::cmp::Reverse<usize>,
}

impl PartialEq for Rank {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for Rank {}

impl PartialOrd for Rank {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Rank {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.safe
            .cmp(&other.safe)
            .then_with(|| cmp_f64_nan_low(self.survival, other.survival))
            .then_with(|| self.avoids_lethal_hit.cmp(&other.avoids_lethal_hit))
            .then_with(|| self.progresses.cmp(&other.progresses))
            .then_with(|| self.avoids_stall.cmp(&other.avoids_stall))
            .then_with(|| cmp_f64_nan_low(self.objective, other.objective))
            .then_with(|| cmp_f64_nan_low(self.less_idle, other.less_idle))
            .then_with(|| cmp_f64_nan_low(self.target_xp, other.target_xp))
            .then_with(|| cmp_f64_nan_low(self.net_gp, other.net_gp))
            .then_with(|| self.fewer_switches.cmp(&other.fewer_switches))
    }
}

pub(super) fn is_meaningful(root_active: f64, root_cap: f64, cycle_hours: f64) -> bool {
    let scale = 24. / cycle_hours.max(1e-9);
    root_cap > 1e-9 && root_active + 1e-9 >= root_cap * 0.25 && root_active * scale + 1e-9 >= 0.25
}

fn block_productive(b: &SessionBlockAssignment) -> bool {
    b.completed_actions > 0.
        || b.xp_by_skill.values().sum::<f64>() > 0.
        || !b.items_produced.is_empty()
        || b.net_gp > 0.
}

pub(super) fn rank(
    eval: &AfkScheduleEvaluation,
    req: &ChainRequest,
    root: Option<&ScheduleStepCandidate>,
    catalog: &GameCatalog,
    target_skill: Option<&str>,
) -> Rank {
    let mut root_xp = 0.;
    let mut actions = 0.;
    let mut quantity = 0.;
    let mut root_active = 0.;
    let mut root_cap = 0.;
    let mut unproductive_hours = 0.;
    for b in &eval.blocks {
        let productive = block_productive(b);
        if !productive {
            unproductive_hours += b.active_hours_used;
        }
        if root.is_some_and(|r| b.node_path_key != r.node_path_key) {
            continue;
        }
        if productive {
            root_active += b.active_hours_used;
        }
        root_cap += b.effective_cap_hours;
        actions += b.completed_actions;
        root_xp += resolve_target_skill_xp(
            catalog,
            &b.xp_by_skill,
            target_skill,
            b.xp_by_skill.values().sum(),
        );
        if let ChainTarget::Item { item_id } = &req.target {
            quantity += b.items_produced.get(item_id).copied().unwrap_or(0.);
        }
    }
    // A passive root can finish with no active assignment of its own.
    if root.is_none() {
        root_xp = eval.true_target_xp_per_day * eval.cycle_hours / 24.;
    }
    let scale = 24. / eval.cycle_hours.max(1e-9);
    let waste =
        (eval.idle_waste_fraction + unproductive_hours / eval.cycle_hours.max(1e-9)).clamp(0., 1.);
    Metrics {
        xp: eval.true_target_xp_per_day,
        total: eval.true_total_xp_per_day,
        gp: eval.true_net_gp_per_day,
        waste,
        death: eval.max_death_probability,
        lethal: eval.blocks.iter().any(|b| b.lethal_hit),
        root_xp: root_xp * scale,
        actions: actions * scale,
        quantity: quantity * scale,
        switches: eval
            .blocks
            .windows(2)
            .filter(|w| w[0].node_path_key != w[1].node_path_key)
            .count(),
        passive: root.is_none(),
        meaningful: root.is_some() && is_meaningful(root_active, root_cap, eval.cycle_hours),
    }
    .rank(req)
}

/// Common daily quantities for both the rate screen and the full replay.
pub(super) struct Metrics {
    pub xp: f64,
    pub total: f64,
    pub gp: f64,
    pub waste: f64,
    pub death: f64,
    pub lethal: bool,
    pub root_xp: f64,
    pub actions: f64,
    pub quantity: f64,
    pub switches: usize,
    pub passive: bool,
    pub meaningful: bool,
}

impl Metrics {
    pub(super) fn rank(self, req: &ChainRequest) -> Rank {
        let training = matches!(
            req.mode,
            CalcMode::TargetXp { .. } | CalcMode::TargetLevel { .. }
        ) || req.objective == ObjectiveMetric::EffectiveTargetXpPerHr;
        let requires_progress = training
            || matches!(req.mode, CalcMode::TargetQuantity(_))
            || matches!(
                req.objective,
                ObjectiveMetric::BestAfkSchedule | ObjectiveMetric::FastestTime
            );
        let progress = if training || self.passive {
            self.root_xp
        } else if matches!(req.target, ChainTarget::Item { .. }) {
            self.quantity
        } else {
            self.actions
        };
        let objective = match req.objective {
            ObjectiveMetric::EffectiveTargetXpPerHr => self.xp,
            ObjectiveMetric::TrueNetGpPerHr => self.gp,
            ObjectiveMetric::TotalXpPerHr => self.total,
            ObjectiveMetric::FastestTime => progress,
            ObjectiveMetric::BestAfkSchedule => {
                afk_utility(self.xp, self.gp, self.waste, self.death, self.lethal)
            }
        };
        // Finite goals prefer even a small quantity of requested work.
        // A steady-state comparison can prefer a full gathering window
        // over a few seconds of crafting followed by a long stall.
        let progresses = if requires_progress {
            progress > 0. || (matches!(req.target, ChainTarget::Combat(_)) && self.root_xp > 0.)
        } else {
            req.target_skill_id.is_some() && self.meaningful && self.root_xp > 0.
        };
        Rank {
            safe: !self.lethal && self.death == 0.,
            survival: -self.death,
            avoids_lethal_hit: !self.lethal,
            progresses,
            avoids_stall: req.objective == ObjectiveMetric::BestAfkSchedule
                && self.waste <= AFK_STALL_FRACTION,
            objective,
            less_idle: -self.waste,
            target_xp: self.xp,
            net_gp: self.gp,
            fewer_switches: std::cmp::Reverse(self.switches),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_handoff_competes_on_the_selected_metric_and_safety() {
        let c = GameCatalog::default();
        let mut req = ChainRequest::new(PlayerProfile::default(), ChainTarget::default());
        req.mode = CalcMode::AfkSchedule;
        let a = AfkScheduleEvaluation {
            cycle_hours: 4.,
            true_target_xp_per_day: 1200.,
            true_net_gp_per_day: 400.,
            ..Default::default()
        };
        let mut b = AfkScheduleEvaluation {
            true_target_xp_per_day: 1300.,
            true_net_gp_per_day: 150.,
            ..a.clone()
        };
        let prefers_handoff = |r: &ChainRequest, b: &AfkScheduleEvaluation| {
            rank(b, r, None, &c, None) > rank(&a, r, None, &c, None)
        };
        req.objective = ObjectiveMetric::TrueNetGpPerHr;
        assert!(!prefers_handoff(&req, &b));
        req.objective = ObjectiveMetric::BestAfkSchedule;
        assert!(!prefers_handoff(&req, &b));
        req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;
        assert!(prefers_handoff(&req, &b));
        b.blocks.push(SessionBlockAssignment {
            lethal_hit: true,
            ..Default::default()
        });
        assert!(!prefers_handoff(&req, &b));
    }

    #[test]
    fn split_windows_preserve_meaningful_root_work() {
        let c = GameCatalog::default();
        let mut req = ChainRequest::new(PlayerProfile::default(), ChainTarget::default());
        req.mode = CalcMode::SteadyState;
        req.objective = ObjectiveMetric::TrueNetGpPerHr;
        req.target_skill_id = Some("MelvorBase:Smithing".into());
        let root = ScheduleStepCandidate {
            node_path_key: "root".into(),
            item_id: "Bar".into(),
            activity_label: "Smelt".into(),
            target: ChainTarget::default(),
            loadout: Default::default(),
            is_input_bounded: true,
        };
        let block = |key: &str, h: f64, act: f64, actions: f64, xp: f64| SessionBlockAssignment {
            node_path_key: key.into(),
            block_hours: h,
            effective_cap_hours: h,
            active_hours_used: act,
            completed_actions: actions,
            xp_by_skill: if xp > 0. {
                BTreeMap::from([("MelvorBase:Smithing".into(), xp)])
            } else {
                BTreeMap::new()
            },
            ..Default::default()
        };
        let gather = AfkScheduleEvaluation {
            cycle_hours: 4.,
            true_net_gp_per_day: 240.,
            blocks: vec![block("ore", 4., 4., 400., 0.)],
            ..Default::default()
        };
        let unsplit = AfkScheduleEvaluation {
            cycle_hours: 4.,
            true_target_xp_per_day: 3000.,
            true_net_gp_per_day: 210.,
            blocks: vec![
                block("root", 0.5, 0.5, 50., 500.),
                block("ore", 3.5, 3.5, 350., 0.),
            ],
            ..Default::default()
        };
        let split = AfkScheduleEvaluation {
            blocks: vec![
                block("root", 0.2, 0.2, 20., 200.),
                block("root", 0.2, 0.2, 20., 200.),
                block("root", 0.1, 0.1, 10., 100.),
                block("ore", 3.5, 3.5, 350., 0.),
            ],
            ..unsplit.clone()
        };
        let sliver = AfkScheduleEvaluation {
            cycle_hours: 24.,
            true_target_xp_per_day: 60.,
            true_net_gp_per_day: 180.,
            blocks: vec![
                block("root", 6., 4. / 3600., 2., 60.),
                block("ore", 18., 18., 1800., 0.),
            ],
            ..Default::default()
        };
        let r =
            |e: &AfkScheduleEvaluation| rank(e, &req, Some(&root), &c, Some("MelvorBase:Smithing"));
        assert_eq!(r(&unsplit), r(&split));
        assert!(r(&split) > r(&gather));
        assert!(r(&gather) > r(&sliver));
    }

    #[test]
    fn unproductive_slow_block_cannot_beat_funded_batch_on_best_afk_schedule() {
        let c = GameCatalog::default();
        let mut req = ChainRequest::new(PlayerProfile::default(), ChainTarget::default());
        req.mode = CalcMode::AfkSchedule;
        req.objective = ObjectiveMetric::BestAfkSchedule;
        let root = ScheduleStepCandidate {
            node_path_key: "root".into(),
            item_id: "Bar".into(),
            activity_label: "Smelt".into(),
            target: ChainTarget::default(),
            loadout: Default::default(),
            is_input_bounded: true,
        };
        let slow_first = AfkScheduleEvaluation {
            cycle_hours: 0.5,
            total_active_hours: 0.5,
            total_idle_waste_hours: 0.,
            idle_waste_fraction: 0.,
            true_target_xp_per_day: 7200.,
            true_net_gp_per_day: 1440.,
            blocks: vec![
                SessionBlockAssignment {
                    node_path_key: "ore".into(),
                    block_hours: 0.25,
                    effective_cap_hours: 0.25,
                    active_hours_used: 0.25,
                    completed_actions: 0.,
                    ..Default::default()
                },
                SessionBlockAssignment {
                    node_path_key: "root".into(),
                    block_hours: 0.25,
                    effective_cap_hours: 0.25,
                    active_hours_used: 0.25,
                    completed_actions: 15.,
                    xp_by_skill: BTreeMap::from([("MelvorBase:Smithing".into(), 150.)]),
                    net_gp: 30.,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let funded = AfkScheduleEvaluation {
            cycle_hours: 0.5,
            total_active_hours: 1. / 3.,
            total_idle_waste_hours: 1. / 6.,
            idle_waste_fraction: 1. / 3.,
            true_target_xp_per_day: 9600.,
            true_net_gp_per_day: 1920.,
            blocks: vec![
                SessionBlockAssignment {
                    node_path_key: "root".into(),
                    block_hours: 0.25,
                    effective_cap_hours: 0.25,
                    active_hours_used: 0.25,
                    completed_actions: 15.,
                    xp_by_skill: BTreeMap::from([("MelvorBase:Smithing".into(), 150.)]),
                    net_gp: 30.,
                    ..Default::default()
                },
                SessionBlockAssignment {
                    node_path_key: "root".into(),
                    block_hours: 0.25,
                    effective_cap_hours: 0.25,
                    active_hours_used: 1. / 12.,
                    idle_waste_hours: 1. / 6.,
                    completed_actions: 5.,
                    xp_by_skill: BTreeMap::from([("MelvorBase:Smithing".into(), 50.)]),
                    net_gp: 10.,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(
            rank(&funded, &req, Some(&root), &c, Some("MelvorBase:Smithing"))
                > rank(
                    &slow_first,
                    &req,
                    Some(&root),
                    &c,
                    Some("MelvorBase:Smithing")
                )
        );
    }

    #[test]
    fn rank_is_strict_total_order_and_finite_beats_nan() {
        let c = GameCatalog::default();
        let mut req = ChainRequest::new(PlayerProfile::default(), ChainTarget::default());
        req.mode = CalcMode::AfkSchedule;
        req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;

        let nan_eval = AfkScheduleEvaluation {
            cycle_hours: 4.,
            true_target_xp_per_day: f64::NAN,
            true_total_xp_per_day: f64::NAN,
            true_net_gp_per_day: f64::NAN,
            max_death_probability: 0.,
            ..Default::default()
        };
        let zero_eval = AfkScheduleEvaluation {
            cycle_hours: 4.,
            true_target_xp_per_day: -0.0,
            true_total_xp_per_day: 0.0,
            true_net_gp_per_day: -0.0,
            max_death_probability: 0.,
            ..Default::default()
        };
        let pos_zero_eval = AfkScheduleEvaluation {
            cycle_hours: 4.,
            true_target_xp_per_day: 0.0,
            true_total_xp_per_day: 0.0,
            true_net_gp_per_day: 0.0,
            max_death_probability: 0.,
            ..Default::default()
        };
        let good_eval = AfkScheduleEvaluation {
            cycle_hours: 4.,
            true_target_xp_per_day: 100.0,
            true_total_xp_per_day: 100.0,
            true_net_gp_per_day: 10.0,
            max_death_probability: 0.,
            ..Default::default()
        };
        let r_nan = rank(&nan_eval, &req, None, &c, None);
        let r_neg0 = rank(&zero_eval, &req, None, &c, None);
        let r_pos0 = rank(&pos_zero_eval, &req, None, &c, None);
        let r_good = rank(&good_eval, &req, None, &c, None);

        assert_eq!(r_neg0, r_pos0);
        assert!(r_good > r_pos0);
        assert!(r_pos0 > r_nan);
        assert!(r_good > r_nan);

        let mut list = vec![r_good, r_nan, r_neg0, r_pos0, r_nan];
        list.sort();
        for w in list.windows(2) {
            assert!(w[0] <= w[1]);
        }
        assert_eq!(*list.last().unwrap(), r_good);
    }
}
