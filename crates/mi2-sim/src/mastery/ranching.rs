//! Match simulated jobs to real lands before allowing wall-clock overlap.
//! The estimate keeps a separate clock per species. The funded planner
//! rechecks actual assignments and collects a single order before launch.
use super::*;

#[derive(Debug, Clone)]
pub(super) struct Pens {
    land: BTreeSet<String>,
    products: BTreeSet<String>,
}

impl Pens {
    pub(super) fn from_result(result: &PassiveTrialOutcome) -> Option<Self> {
        let land: BTreeSet<_> = result.successor_ranching.occupied().cloned().collect();
        (!land.is_empty()).then(|| Self {
            land,
            products: result
                .products
                .keys()
                .chain(result.byproducts.keys())
                .cloned()
                .collect(),
        })
    }
}

fn species(row: &MasteryRushTaskRow) -> Option<&str> {
    match &row.best_activity_target {
        Some(ChainTarget::Passive(PassiveTarget::Ranching { animal_id, .. })) => Some(animal_id),
        _ => None,
    }
}

fn boundary(catalog: &GameCatalog, row: &MasteryRushTaskRow) -> bool {
    row.category_id == "LevelBridge"
        || row.unlocked_at_level.is_some()
        || row.supply_bill.pens.is_none()
        || row.supply_bill.training.is_some()
        || catalog
            .mastery_guild_tasks
            .get(&row.task_id)
            .is_none_or(|task| {
                task.condition_goal
                    .as_ref()
                    .is_some_and(|g| goal_type(g) == "MelvorBase:Level")
                    || task.has_trigger_goal
            })
}

fn compatible(earlier: &MasteryRushTaskRow, later: &MasteryRushTaskRow) -> bool {
    if earlier.supply_bill.setup != later.supply_bill.setup {
        return false;
    }
    let (Some(a), Some(b)) = (&earlier.supply_bill.pens, &later.supply_bill.pens) else {
        return false;
    };
    if species(earlier) == species(later) {
        return a.land == b.land;
    }
    a.land.is_disjoint(&b.land)
        && !later
            .supply_bill
            .needs
            .keys()
            .chain(later.supply_bill.stock.keys())
            .any(|item| a.products.contains(item))
}

pub(super) fn schedule(
    catalog: &GameCatalog,
    rows: &mut [MasteryRushTaskRow],
    ranks: &[MasteryRankSummary],
    earned: i64,
) -> f64 {
    let mut elapsed = 0.;

    let mut start = 0;
    while start < rows.len() {
        let mut end = start + 1;
        if !boundary(catalog, &rows[start]) {
            // Incidental XP does not force a check-in. A newly unlocked
            // method, deliberate level target or promotion does change the
            // starting conditions and must be priced on its own side.
            let before = earned
                + start
                    .checked_sub(1)
                    .map_or(0, |i| rows[i].cumulative_points);
            let next = ranks
                .iter()
                .filter(|r| !r.unlocked && r.required_points > before)
                .map(|r| r.required_points)
                .min()
                .unwrap_or(i64::MAX);
            while end < rows.len()
                && earned + rows[end - 1].cumulative_points < next
                && !boundary(catalog, &rows[end])
                && rows[start..end].iter().all(|r| compatible(r, &rows[end]))
            {
                end += 1;
            }
        }
        let parallel = rows[start + 1..end]
            .iter()
            .any(|r| species(r) != species(&rows[start]));
        let mut clocks = BTreeMap::<String, f64>::new();
        let mut longest: f64 = 0.;
        for (i, row) in rows[start..end].iter_mut().enumerate() {
            if parallel && let Some(id) = species(row) {
                let lane = clocks.entry(id.to_owned()).or_default();
                let duration = row
                    .supply_bill
                    .active_hours
                    .min(row.incremental_hours)
                    .max(0.);
                *lane += duration;
                let extension = (*lane - longest).max(0.);
                longest += extension;
                row.incremental_hours = (row.incremental_hours - duration) + extension;
                row.supply_bill.parallel_pen = i > 0;
                row.detail.push_str(&format!(
                    " · Parallel pens · {duration:.2} h in this enclosure. Only additional elapsed time counts."
                ));
            }
            elapsed += row.incremental_hours;
            row.cumulative_hours = elapsed;
        }
        start = end;
    }
    elapsed
}
