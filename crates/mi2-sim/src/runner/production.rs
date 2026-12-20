//! Rate tables use short, reusable orders. Recover the point where an
//! ingredient starts to require work from its actual share paid out of the
//! bank, without resimulating every level or assuming a second inventory.
use super::{ChainSimulationReport, NodeReport, SourceKind};
use crate::chain::{is_gp_currency, SourceSelectionReason};
use serde::{Deserialize, Serialize};

/// Cumulative root work and whole-chain time and XP at an ingredient boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrainingPoint {
    pub actions: f64,
    pub elapsed_hours: f64,
    pub target_xp: f64,
}

struct Work {
    start: f64,
    hours: f64,
    xp: f64,
}

#[derive(Default)]
struct Costs<'a> {
    work: Vec<Work>,
    gold: Vec<(&'a NodeReport, f64)>,
    split_start: Option<f64>,
}

impl<'a> Costs<'a> {
    fn collect(&mut self, node: &'a NodeReport, skill: &str, start: f64) -> bool {
        if node.qty_from_side_drops > 0.
            || !node.shared_stock_items.is_empty()
            || node.cycle_detected
            || node.is_self_sustain_consumable
        {
            // The order of sibling debits or side drops can move these boundaries.
            return false;
        }
        let xp = node.xp_by_skill.get(skill).copied().unwrap_or_default();
        if node.active_hours > 0. || xp > 0. {
            self.work.push(Work {
                start,
                hours: node.active_hours,
                xp,
            });
        }
        for child in &node.children {
            if child.qty_demanded <= 0. {
                continue;
            }
            if is_gp_currency(&child.item_id) {
                // Include fully funded purchases too. Their charges reduce the
                // same wallet before another purchase starts earning gold.
                self.gold.push((child, start));
                continue;
            }
            if child.qty_from_bank >= child.qty_demanded {
                continue;
            }
            let mut demand = 0.;
            let mut bank = 0.;
            let mut primary = 0;
            let mut suppliers = 0;
            for sibling in node
                .children
                .iter()
                .filter(|n| n.item_id == child.item_id && n.qty_demanded > 0.)
            {
                demand += sibling.qty_demanded;
                bank += sibling.qty_from_bank;
                suppliers += 1;
                if sibling.selection_reason != SourceSelectionReason::StockSupplement {
                    primary += 1;
                }
            }
            if primary > 1 {
                return false;
            }
            // Finished stock delays every supplier of this ingredient. The
            // report doesn't say which recipe runs first after that point.
            let next = start + (1. - start) * (bank / demand);
            if suppliers > 1 {
                self.split_start = Some(self.split_start.map_or(next, |old| old.min(next)));
            }
            if !self.collect(child, skill, next) {
                return false;
            }
        }
        true
    }

    fn fund(&mut self, skill: &str) -> bool {
        let gold = std::mem::take(&mut self.gold);
        let Some(&(_, start)) = gold.first() else {
            return true;
        };
        // A single coverage fraction requires purchases that start together.
        // Staggered debits or recursive funding need a ledger replay.
        if gold.iter().any(|(_, at)| *at != start) {
            return false;
        }
        let demand = gold.iter().map(|(n, _)| n.qty_demanded).sum::<f64>();
        let bank = gold.iter().map(|(n, _)| n.qty_from_bank).sum::<f64>();
        let next = start + (1. - start) * (bank / demand);
        for (node, _) in gold {
            if node.qty_from_bank < node.qty_demanded && !self.collect(node, skill, next) {
                return false;
            }
        }
        self.gold.is_empty()
    }
}

/// Estimate only intermediate points. The measured endpoints and the
/// actual level simulation remain authoritative. A passive schedule or
/// overlapping job cannot be reconstructed by adding the individual times.
pub(super) fn boundaries(report: &ChainSimulationReport, skill: &str) -> Vec<TrainingPoint> {
    let mut result = Vec::new();
    if report.passive_wall_hours > 0.
        || report.root.actions_completed <= 1.
        || !matches!(report.root.source_kind, SourceKind::Recipe { .. })
        || report.death_probability > 0.
        || report.lethal_oneshot_warning
    {
        return result;
    }
    let mut costs = Costs::default();
    if !costs.collect(&report.root, skill, 0.) || !costs.fund(skill) {
        return result;
    }
    let mut work = costs.work;
    if !work.iter().any(|w| w.start > 0.)
        || (work.iter().map(|w| w.hours).sum::<f64>() - report.wall_clock_hours).abs() > 1e-7
        || (work.iter().map(|w| w.xp).sum::<f64>()
            - report.xp_by_skill.get(skill).copied().unwrap_or_default())
        .abs()
            > 1e-6
    {
        return result;
    }
    // Accumulate marginal rates once per start, in order. The last point
    // (the complete order) is already on the row.
    work.sort_by(|a, b| a.start.total_cmp(&b.start));
    let (mut start, mut hours, mut xp) = (0., 0., 0.);
    let (mut time_rate, mut xp_rate) = (0., 0.);
    for w in work {
        if w.start >= 1. || costs.split_start.is_some_and(|limit| w.start > limit) {
            break;
        }
        if w.start > start {
            hours += (w.start - start) * time_rate;
            xp += (w.start - start) * xp_rate;
            start = w.start;
            let actions = start * report.root.actions_completed;
            if actions >= 1. - 1e-9 && hours > 0. && xp > 0. {
                result.push(TrainingPoint {
                    actions,
                    elapsed_hours: hours,
                    target_xp: xp,
                });
            }
        }
        time_rate += w.hours / (1. - start);
        xp_rate += w.xp / (1. - start);
    }
    result
}
