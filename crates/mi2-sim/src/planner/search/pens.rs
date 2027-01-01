//! Compare construction against using the pens already available. Capacity
//! only ranks candidates for replay. It never supplies time, XP or items.
use super::*;
use crate::mastery::{MasteryRushTaskRow, MasteryTaskStatus};
use crate::passive::PassiveTarget;

const SKILL: &str = "MelvorBase:Ranching";

// A trigger listens for a new placement. Already owning the requested
// count in a full pen does not create the event.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Need {
    #[default]
    Produce,
    Place(u32),
}

impl Need {
    fn minimum(self, p: &PlayerProfile, land: &str, species: &str) -> u32 {
        match self {
            Self::Produce => 1,
            Self::Place(n) => {
                let owned = p
                    .ranching
                    .enclosures
                    .get(land)
                    .into_iter()
                    .flat_map(|pen| &pen.animals)
                    .filter(|slot| slot.animal_id == species)
                    .fold(0u32, |sum, slot| sum.saturating_add(slot.count));
                n.max(owned.saturating_add(1))
            }
        }
    }
}

type Animals = BTreeMap<String, Need>;

fn sources(catalog: &GameCatalog, item: &str) -> Animals {
    catalog
        .ranching_animals
        .values()
        .filter(|animal| {
            animal
                .products
                .iter()
                .any(|prod| prod.item_id == item && prod.quantity > 0)
        })
        .map(|a| (a.id.clone(), Need::Produce))
        .collect()
}

fn relevant(ctx: &Context<'_>) -> Option<Animals> {
    match &ctx.req.goal {
        Goal::Level { skill_id, pin, .. } if skill_id == SKILL => match pin {
            Some(ChainTarget::Passive(PassiveTarget::Ranching { animal_id, .. })) => {
                Some([(animal_id.clone(), Need::Produce)].into())
            }
            None => Some(Animals::new()),
            _ => None,
        },
        Goal::Mastery { skill_id, .. } if skill_id == SKILL => Some(Animals::new()),
        Goal::Item { item_id, .. } => {
            let animals = sources(ctx.catalog(), item_id);
            (!animals.is_empty()).then_some(animals)
        }
        _ => None,
    }
}

// A same-enclosure trigger has to fit on one land. Two occupied pens don't
// become a bigger pen simply because they can tick at the same time.
fn capacity(catalog: &GameCatalog, path: &Path, species: &str) -> u32 {
    available(catalog, path, species, Need::Produce)
}

fn available(catalog: &GameCatalog, path: &Path, species: &str, need: Need) -> u32 {
    let p = &path.ledger.profile;
    let explicit = !p.ranching.unlocked_lands.is_empty() || !p.unlocked_ranching_lands.is_empty();
    p.ranching
        .enclosures
        .keys()
        .chain(p.unlocked_ranching_enclosures.keys())
        .filter_map(|land| {
            if (explicit && !p.is_ranching_land_unlocked(land))
                || !path.ledger.ranching.can_stock(p, land, species)
            {
                return None;
            }
            let id = p
                .ranching
                .enclosures
                .get(land)
                .map(|pen| &pen.enclosure_id)
                .or_else(|| p.unlocked_ranching_enclosures.get(land))?;
            let enc = catalog.ranching_enclosures.get(id)?;
            if enc.animal_limit < need.minimum(p, land, species) {
                return None;
            }
            enc.animals
                .iter()
                .any(|id| id == species)
                .then_some(enc.animal_limit)
        })
        .max()
        .unwrap_or(0)
}

fn offers(
    ctx: &Context<'_>,
    path: &Path,
    animals: &Animals,
    required: bool,
    best: Option<&Path>,
) -> Vec<ranch::Investment> {
    let p = &path.ledger.profile;
    let catalog = ctx.catalog();
    let mut workload = BTreeMap::<&str, f64>::new();
    if let Some(best) = best {
        for step in &best.ledger.steps {
            if step.step.skill_id == SKILL && step.step.passive_hours > 0. {
                *workload.entry(&step.step.activity_id).or_default() += step.step.passive_hours;
            }
        }
    }
    let mut choices = vec![];
    for order in ranch::options(catalog, p, &animals.keys().cloned().collect()) {
        if path.acquiring.contains(&order.id)
            || (!required && path.upgrade_count() + order.count > ctx.req.max_upgrades)
        {
            continue;
        }
        let Some(enc) = order.enclosure(catalog, p) else {
            continue;
        };
        let before = p
            .ranching
            .enclosures
            .get(&order.land)
            .and_then(|e| catalog.ranching_enclosures.get(&e.enclosure_id));
        let mut benefit = 0f64;
        let mut useful = false;
        for id in &enc.animals {
            let need = animals.get(id).copied().unwrap_or_default();
            if (!animals.is_empty() && !animals.contains_key(id))
                || need.minimum(p, &order.land, id) > enc.animal_limit
                || !path.ledger.ranching.can_stock(p, &order.land, id)
                || (required && available(catalog, path, id, need) > 0)
            {
                continue;
            }
            let old = before
                .filter(|old| old.animals.contains(id))
                .map_or(0, |old| old.animal_limit);
            let gain = enc.animal_limit.saturating_sub(old);
            if required && gain == 0 {
                continue;
            }
            let hours = workload.get(id.as_str()).copied().unwrap_or(1.);
            let current = capacity(catalog, path, id);
            let possible = current.saturating_add(gain).max(1);
            benefit = benefit.max(hours * f64::from(gain) / f64::from(possible));
            useful = true;
        }
        if !useful {
            continue;
        }
        let missing = order
            .costs
            .items
            .iter()
            .filter(|i| ctx.balance(p, &i.item_id) < i.quantity as u64)
            .count()
            + order
                .costs
                .currencies
                .iter()
                .filter(|c| ctx.balance(p, &c.currency_id) < c.quantity as u64)
                .count();
        let tier = enc.animal_limit;
        choices.push((benefit, missing, tier, order));
    }
    choices.sort_by(|a, b| {
        if required {
            // Prefer the smallest sufficient build. Expanding an existing
            // usable facility is a separate optional decision.
            a.3.count
                .cmp(&b.3.count)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
        } else {
            b.0.total_cmp(&a.0)
                .then(a.1.cmp(&b.1))
                .then(a.3.count.cmp(&b.3.count))
        }
        .then(a.3.id.cmp(&b.3.id))
    });
    choices.into_iter().map(|(_, _, _, order)| order).collect()
}

impl Context<'_> {
    pub(super) fn starter_pen(&self, path: &Path) -> Result<Path> {
        let catalog = self.catalog();
        let eligible: Animals = catalog
            .ranching_animals
            .values()
            .filter(|a| {
                mi2_data::requirements::evaluate_requirements(
                    &catalog.effective_ranching_animal_requirements(a),
                    &path.ledger.profile,
                    catalog,
                )
                .is_unlocked()
            })
            .map(|a| (a.id.clone(), Need::Produce))
            .collect();
        if eligible
            .keys()
            .any(|id| available(catalog, path, id, Need::Produce) > 0)
        {
            return Ok(path.clone());
        }
        if !eligible.is_empty() {
            if let Some(p) = self.pay_for_pen(path, &eligible)? {
                return Ok(p);
            }
            if let Some(p) = self.open_locked_pen(path, &eligible)? {
                return Ok(p);
            }
        }
        Err(invalid("No usable or affordable Ranching enclosure"))
    }

    pub(in crate::planner) fn producer_pen(&self, path: &Path, animal: &str) -> Result<Path> {
        if capacity(self.catalog(), path, animal) > 0 {
            return Ok(path.clone());
        }
        let missing = [(animal.to_owned(), Need::Produce)].into();
        if let Some(paid) = self.pay_for_pen(path, &missing)? {
            return Ok(paid);
        }
        self.open_locked_pen(path, &missing)?
            .ok_or_else(|| invalid("No compatible Ranching enclosure for this supplier"))
    }

    pub(in crate::planner) fn open_guild_pen(
        &self,
        path: &Path,
        tasks: &[MasteryRushTaskRow],
    ) -> Result<Option<Path>> {
        let catalog = self.catalog();
        let mut missing = Animals::new();
        for row in tasks
            .iter()
            .filter(|r| matches!(r.status, MasteryTaskStatus::Locked) && r.remaining_progress > 0.)
        {
            let Some(t) = catalog.mastery_guild_tasks.get(&row.task_id) else {
                continue;
            };
            let Some(g) = t
                .goal
                .as_ref()
                .or(t.condition_goal.as_ref())
                .or_else(|| catalog.mastery_guild_triggers.get(&t.id))
            else {
                continue;
            };
            let data = &g["Data"];
            let ids = if let Some(id) = data["Animal"].as_str() {
                let count = data["MinimumCount"]
                    .as_u64()
                    .unwrap_or(1)
                    .clamp(1, u32::MAX as u64) as u32;
                let need = if g["Type"] == "MelvorBase:RanchingSameAnimalCount" {
                    Need::Place(count)
                } else {
                    Need::Produce
                };
                [(id.to_owned(), need)].into()
            } else if let Some(item) = data["Item"].as_str() {
                sources(catalog, item)
            } else {
                catalog
                    .ranching_animals
                    .values()
                    .filter(|a| {
                        g["Type"] == "MelvorBase:Level"
                            || (g["Type"] == "MelvorBase:RanchingPetAnimal" && a.requires_pets)
                    })
                    .map(|a| (a.id.clone(), Need::Produce))
                    .collect()
            };
            if ids
                .iter()
                .any(|(id, &n)| available(catalog, path, id, n) > 0)
            {
                continue;
            }
            for (id, n) in ids {
                let entry = missing.entry(id).or_insert(n);
                *entry = (*entry).min(n);
            }
        }
        if missing.is_empty() {
            return Ok(None);
        }
        if let Some(opened) = self.pay_for_pen(path, &missing)? {
            return Ok(Some(opened));
        }
        self.open_locked_pen(path, &missing)
    }

    fn open_locked_pen(&self, path: &Path, missing: &Animals) -> Result<Option<Path>> {
        let profile = &path.ledger.profile;
        let gates = ranch::construction_gates(self.catalog(), profile, |land, id| {
            if !path.ledger.ranching.can_stock(profile, land, id) {
                return None;
            }
            if missing.is_empty() {
                return Some(1);
            }
            Some(missing.get(id)?.minimum(profile, land, id))
        });
        let mut best = None;
        for status in gates.iter().take(if self.req.deep { 10 } else { 5 }) {
            self.check()?;
            let opened = match Search::default().train_gates(self, path, status, true, None) {
                Ok(trained) => trained,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            // Re-evaluate from the trained profile. Opening a permit alone
            // never counts if the actual build still cannot be paid for.
            if let Some(p) = self.pay_for_pen(&opened, missing)?
                && best.as_ref().is_none_or(|b| path_order(&p, b).is_lt())
            {
                let ready = p.ready();
                best = Some(p);
                if ready <= path.ready() + 1e-9 {
                    break;
                }
            }
        }
        Ok(best)
    }

    fn pay_for_pen(&self, path: &Path, missing: &Animals) -> Result<Option<Path>> {
        let mut best = None;
        for order in offers(self, path, missing, true, None)
            .into_iter()
            .take(if self.req.deep { 10 } else { 5 })
        {
            self.check()?;
            let op = Op::Ranch {
                order: Box::new(order),
                required: true,
            };
            match run_ops(self, path, &[op], SEED).and_then(Path::checked_rank_setup) {
                Ok(p) if best.as_ref().is_none_or(|b| path_order(&p, b).is_lt()) => best = Some(p),
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                _ => (),
            }
            if best
                .as_ref()
                .is_some_and(|b| b.ready() <= path.ready() + 1e-9)
            {
                break;
            }
        }
        Ok(best)
    }
}

// Allow a flexible empty pen to work the longest job instead of
// automatically switching every compatible enclosure between herds. The
// unrestricted plan also competes and wins if sharing is actually faster.
fn dedicated(
    catalog: &GameCatalog,
    goal: &Goal,
    path: &Path,
    land: &str,
    best: &Path,
) -> Option<Op> {
    if !matches!(goal, Goal::Mastery{skill_id,..} if skill_id==SKILL)
        || path.ledger.ranching.reserved.contains_key(land)
    {
        return None;
    }
    let p = &path.ledger.profile;
    let pen = p.ranching.enclosures.get(land)?;
    if pen.animals.iter().any(|a| a.count > 0) {
        return None;
    }
    let enc = catalog.ranching_enclosures.get(&pen.enclosure_id)?;
    let mut times = BTreeMap::<&String, f64>::new();
    for step in &best.ledger.steps {
        let id = &step.step.activity_id;
        if step.step.skill_id == SKILL && step.step.passive_hours > 0. && enc.animals.contains(id) {
            *times.entry(id).or_default() += step.step.passive_hours;
        }
    }
    if times.len() < 2 {
        return None;
    }
    let species = times.iter().max_by(|a, b| a.1.total_cmp(b.1))?.0;
    let mut check = path.clone();
    check
        .ledger
        .ranching
        .reserved
        .insert(land.into(), (*species).clone());
    if times.keys().any(|id| capacity(catalog, &check, id) == 0) {
        return None;
    }
    Some(Op::ReservePen {
        land: land.into(),
        species: (*species).clone(),
    })
}

fn owned_reservation_ops(
    catalog: &GameCatalog,
    goal: &Goal,
    initial: &Path,
    best: &Path,
) -> Vec<Op> {
    let mut staged = initial.clone();
    let mut ops = Vec::new();
    for land in initial.ledger.profile.ranching.enclosures.keys() {
        if let Some(op) = dedicated(catalog, goal, &staged, land, best) {
            if let Op::ReservePen {
                ref land,
                ref species,
            } = op
            {
                staged
                    .ledger
                    .ranching
                    .reserved
                    .insert(land.clone(), species.clone());
            }
            ops.push(op);
        }
    }
    ops
}

pub(super) fn compare_owned(ctx: &Context<'_>, search: &mut Search, initial: &Path) -> Result<()> {
    if !matches!(&ctx.req.goal,Goal::Mastery{skill_id,..} if skill_id==SKILL) {
        return Ok(());
    }
    let Some(best) = search.candidates.iter().min_by(|a, b| path_order(a, b)) else {
        return Ok(());
    };
    let ops = owned_reservation_ops(ctx.catalog(), &ctx.req.goal, initial, best);
    if !ops.is_empty()
        && let Some(prefix) = search.take(run_ops(ctx, initial, &ops, SEED))?
    {
        search.expand(ctx, &prefix)?;
    }
    Ok(())
}

pub(super) fn compare(
    ctx: &Context<'_>,
    search: &mut Search,
    path: &Path,
    required: bool,
    next: &mut Vec<(Path, f64)>,
    budget: &mut usize,
) -> Result<()> {
    if *budget == 0
        || (!required
            && (path.upgrade_count() >= ctx.req.max_upgrades
                || upgrades::excludes_training(ctx.catalog(), &ctx.req.excluded_skills, SKILL)))
    {
        return Ok(());
    }
    let Some(animals) = relevant(ctx) else {
        return Ok(());
    };
    if required && matches!(ctx.req.goal, Goal::Mastery { .. }) {
        return Ok(());
    }
    let best = search.candidates.iter().min_by(|a, b| path_order(a, b));
    let limit = (*budget).min(if required {
        6
    } else if path.ops.is_empty() {
        3
    } else {
        2
    });
    let mut evaluated = 0;
    for order in offers(ctx, path, &animals, required, best) {
        ctx.check()?;
        let land = order.land.clone();
        let op = Op::Ranch {
            order: Box::new(order),
            required,
        };
        let Some(prefix) = search.take(run_ops(ctx, path, &[op], SEED))? else {
            continue;
        };
        *budget -= 1;
        evaluated += 1;
        if !required
            && evaluated < limit
            && let Some(assignment) = search
                .candidates
                .iter()
                .min_by(|a, b| path_order(a, b))
                .and_then(|best| dedicated(ctx.catalog(), &ctx.req.goal, &prefix, &land, best))
            && let Some(allocated) = search.take(run_ops(ctx, &prefix, &[assignment], SEED))?
        {
            let start = search.candidates.len();
            *budget -= 1;
            evaluated += 1;
            search.expand(ctx, &allocated)?;
            let cost = search.candidates[start..]
                .iter()
                .map(Path::cost)
                .min_by(f64::total_cmp)
                .unwrap_or(f64::INFINITY);
            next.push((allocated, cost));
        }
        let before = search.candidates.len();
        if let Err(e) = search.expand(ctx, &prefix) {
            ctx.check()?;
            search.reject(message(e));
        }
        let cost = search.candidates[before..]
            .iter()
            .map(Path::cost)
            .min_by(f64::total_cmp)
            .unwrap_or(f64::INFINITY);
        next.push((prefix, cost));
        if evaluated >= limit || (required && cost.is_finite()) {
            break;
        }
    }
    if required
        && search.candidates.is_empty()
        && let Some(opened) = ctx.open_locked_pen(path, &animals)?
    {
        search.expand(ctx, &opened)?;
        let cost = search
            .candidates
            .iter()
            .map(Path::cost)
            .min_by(f64::total_cmp)
            .unwrap_or(f64::INFINITY);
        next.push((opened, cost));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::ledger::{Ledger, PlanStep, TimedStep};
    use mi2_data::profile::{AfkSchedule, RanchingEnclosureAssignment, RanchingProfileState};
    use mi2_data::{CostBundle, RanchingEnclosure, RanchingLand};

    #[test]
    fn c3_owned_reservation_ops_does_not_reserve_all_symmetric_pens_for_one_species() {
        let mut catalog = GameCatalog::default();
        for land_id in ["land:A", "land:B"] {
            catalog.ranching_lands.insert(
                land_id.into(),
                RanchingLand {
                    id: land_id.into(),
                    display_name: land_id.into(),
                    icon: String::new(),
                    costs: CostBundle::default(),
                    requirements: Vec::new(),
                    display_requirements: Vec::new(),
                },
            );
        }
        catalog.ranching_enclosures.insert(
            "enc:Barn".into(),
            RanchingEnclosure {
                id: "enc:Barn".into(),
                display_name: "Barn".into(),
                icon: String::new(),
                category: None,
                animals: vec!["animal:S1".into(), "animal:S2".into()],
                animal_limit: 2,
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        let profile = PlayerProfile {
            ranching: RanchingProfileState {
                enclosures: BTreeMap::from([
                    (
                        "land:A".into(),
                        RanchingEnclosureAssignment {
                            enclosure_id: "enc:Barn".into(),
                            animals: Vec::new(),
                            active_upgrades: BTreeSet::new(),
                            auto_buy_animals: BTreeSet::new(),
                        },
                    ),
                    (
                        "land:B".into(),
                        RanchingEnclosureAssignment {
                            enclosure_id: "enc:Barn".into(),
                            animals: Vec::new(),
                            active_upgrades: BTreeSet::new(),
                            auto_buy_animals: BTreeSet::new(),
                        },
                    ),
                ]),
                ..Default::default()
            },
            ..Default::default()
        };
        let initial = Path {
            rank_budget: Default::default(),
            rank_setup_window: None,
            ledger: Ledger::new(profile.clone(), AfkSchedule::default()),
            ops: Vec::new(),
            phases: Vec::new(),
            conditions: BTreeSet::new(),
            warnings: Vec::new(),
            buffers: Vec::new(),
            bulk_prep: None,
            bulk_offset: 0,
            op_step_starts: Vec::new(),
            upgrades: BTreeSet::new(),
            reserved_upgrades: BTreeSet::new(),
            optional_depth: 0,
            optional_start: None,
            acquiring: BTreeSet::new(),
            setup_hours: 0.0,
        };
        let mut best = initial.clone();
        for (aid, hours) in [("animal:S1", 10.0), ("animal:S2", 2.0)] {
            best.ledger.steps.push(PlanStep {
                mastery: None,
                passive_slots: 0,
                step: TimedStep {
                    activity_id: aid.into(),
                    skill_id: SKILL.into(),
                    passive_hours: hours,
                    ..Default::default()
                },
                start_hours: 0.0,
                finish_hours: hours,
                wait_hours: 0.0,
                next_interaction_hours: hours,
                bank_withdrawals: BTreeMap::new(),
                leftovers: BTreeMap::new(),
                required_outputs: BTreeMap::new(),
            });
        }
        let goal = Goal::Mastery {
            skill_id: SKILL.into(),
            rank_id: None,
            min_thieving_success_chance: None,
        };
        let ops = owned_reservation_ops(&catalog, &goal, &initial, &best);
        assert_eq!(
            ops.len(),
            1,
            "must reserve only 1 of 2 symmetric empty pens for S1, keeping capacity for S2"
        );
        let mut after = initial.clone();
        if let Op::ReservePen { land, species } = &ops[0] {
            after
                .ledger
                .ranching
                .reserved
                .insert(land.clone(), species.clone());
        }
        assert!(capacity(&catalog, &after, "animal:S1") > 0);
        assert!(capacity(&catalog, &after, "animal:S2") > 0);
    }
}
