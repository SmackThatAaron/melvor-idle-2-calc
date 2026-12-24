//! Use the guild solver to select compatible activities. Replay the counters
//! together, since completing an easy task need not interrupt a longer one.
pub(super) mod fight;
mod passive;
use super::*;
use crate::mastery::{MasteryRushRequest, MasteryRushTaskRow, plan_mastery_with_handoff_cost};
use crate::skills::StopCondition;
use mi2_data::requirements::{RequirementKind, evaluate_requirements};

#[derive(Clone)]
pub(super) struct Task {
    skill: String,
    label: String,
    rows: Vec<MasteryRushTaskRow>,
    milestone: Option<Milestone>,
    combat: Option<Box<fight::Order>>,
}
#[derive(Clone)]
struct Milestone {
    ranks: Vec<String>,
    required: i64,
    // Only tasks still incomplete at the start of this stage can add points.
    outstanding: Vec<(String, f64, i64)>,
    earned: i64,
}

fn condition<'a>(catalog: &'a GameCatalog, id: &str) -> Option<&'a serde_json::Value> {
    catalog.mastery_guild_tasks.get(id)?.condition_goal.as_ref()
}

fn is_item_goal(catalog: &GameCatalog, row: &MasteryRushTaskRow) -> bool {
    condition(catalog, &row.task_id).is_some_and(|c| c["Type"] == "MelvorBase:ItemStatistic")
}

fn bundle_end(catalog: &GameCatalog, rows: &[MasteryRushTaskRow], start: usize) -> usize {
    let row = &rows[start];
    if rows
        .get(start + 1)
        .is_some_and(|r| r.supply_bill.parallel_pen)
    {
        let mut end = start + 2;
        while end < rows.len() && rows[end].supply_bill.parallel_pen {
            end += 1;
        }
        return end;
    }
    // A level can unlock a different partition, bonus or production method.
    // Re-price across that boundary even when the next row uses the same pen.
    let parallel_passive = |r: &MasteryRushTaskRow| {
        matches!(r.best_activity_target, Some(ChainTarget::Passive(_)))
            && !condition(catalog, &r.task_id).is_some_and(|g| g["Type"] == "MelvorBase:Level")
    };
    let passive = parallel_passive(row);
    let mut end = start + 1;
    while end < rows.len()
        && row.supply_bill.training.is_none()
        && rows[end].supply_bill.training.is_none()
        && row.best_activity_target.is_some()
        && (if matches!(row.best_activity_target, Some(ChainTarget::Passive(_))) {
            passive && parallel_passive(&rows[end])
        } else {
            !is_item_goal(catalog, row) && !is_item_goal(catalog, &rows[end])
        })
        && (!matches!(
            row.best_activity_target,
            Some(ChainTarget::SkillAction(_) | ChainTarget::Combat(_))
        ) || (condition(catalog, &row.task_id).is_none()
            && condition(catalog, &rows[end].task_id).is_none()))
        && rows[end].best_activity_target == row.best_activity_target
        && (passive || rows[end].best_activity_name == row.best_activity_name)
        && rows[end].supply_bill.setup == row.supply_bill.setup
        && rows[end].category_id != "LevelBridge"
        && row.category_id != "LevelBridge"
    {
        end += 1;
    }
    end
}

fn planned_combat_blocks(catalog: &GameCatalog, rows: &[MasteryRushTaskRow]) -> usize {
    let mut start = 0;
    let mut blocks = 0;
    while start < rows.len() {
        if matches!(
            rows[start].best_activity_target,
            Some(ChainTarget::Combat(_))
        ) {
            blocks += 1;
        }
        start = bundle_end(catalog, rows, start);
    }
    blocks
}

fn journal_met(profile: &PlayerProfile, cond: &serde_json::Value) -> Option<bool> {
    let (actual, needed) = crate::skills::hunting::journal_condition(
        profile,
        cond["Type"].as_str()?,
        cond["Data"].as_object()?,
    )?;
    Some(actual >= needed)
}

fn achieved(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    id: &str,
    target: f64,
) -> bool {
    let Some(task) = catalog.mastery_guild_tasks.get(id) else {
        return false;
    };
    let saved = profile
        .mastery_guild_task_progress
        .get(skill)
        .and_then(|m| m.get(id));
    if saved.is_some_and(|entry| entry.completed) {
        return true;
    }
    // Older imports set trigger_met on all active goals with any progress.
    // A missing prerequisite is not a recorded event.
    if task.has_trigger_goal {
        if !saved.is_some_and(|entry| entry.trigger_met) {
            return false;
        }
        if task.goal.is_none() && task.condition_goal.is_none() {
            return true;
        }
    }
    if task.goal.is_some() && !saved.is_some_and(|entry| entry.progress >= target) {
        return false;
    }
    if let Some(cond) = condition(catalog, id) {
        let d = &cond["Data"];
        return match cond["Type"].as_str() {
            Some("MelvorBase:Level") => d["Component"]["Entity"]
                .as_str()
                .is_some_and(|sid| f64::from(profile.skill_level(sid)) >= target),
            Some("MelvorBase:ItemStatistic") => {
                profile.item_statistic(
                    d["Statistic"].as_str().unwrap_or_default(),
                    d["Item"].as_str().unwrap_or_default(),
                ) >= target
            }
            Some("MelvorBase:AgilityTechniqueLevel") => d["Technique"]
                .as_str()
                .and_then(|id| profile.agility_techniques.get(id))
                .is_some_and(|p| f64::from(p.level) >= target),
            Some("MelvorBase:AgilityCourseStatistic") => {
                profile.agility_course_statistic(
                    d["Statistic"].as_str().unwrap_or_default(),
                    d["Course"].as_str().unwrap_or_default(),
                ) >= target
            }
            Some("MelvorBase:RanchingAnimalStatistic") => {
                profile.ranching_animal_statistic(
                    d["Statistic"].as_str().unwrap_or_default(),
                    d["Animal"].as_str().unwrap_or_default(),
                ) + 1e-9
                    >= target
            }
            Some("MelvorBase:SlayerMasterStatistic") => {
                profile.slayer_master_statistic(
                    d["Statistic"].as_str().unwrap_or_default(),
                    d["Master"].as_str().unwrap_or_default(),
                ) >= target
            }
            Some("MelvorBase:AstrologyEventStatistic") => {
                profile.astrology_event_statistic(
                    d["Statistic"].as_str().unwrap_or_default(),
                    d["Event"].as_str().unwrap_or_default(),
                ) >= target
            }
            _ => journal_met(profile, cond).unwrap_or_else(|| {
                crate::mastery::evaluate_condition_goal_progress(catalog, profile, cond).2
            }),
        };
    }
    task.goal.is_some()
}

// Batch residuals already subtract inherited progress. Seed the ledger with
// the same value before adding each replay's increments to a linked counter.
fn inherit_progress(catalog: &GameCatalog, profile: &mut PlayerProfile, skill: &str) {
    let Some(saved) = profile.mastery_guild_task_progress.get_mut(skill) else {
        return;
    };
    for task in catalog.mastery_guild_tasks.values().filter(|t| {
        t.skill_id.as_deref() == Some(skill) && t.linked_task.is_some() && t.goal.is_some()
    }) {
        let mut current = task.linked_task.as_deref();
        let mut visited = BTreeSet::new();
        let mut inherited = 0_f64;
        while let Some(key) = current {
            if !visited.insert(key) {
                break;
            }
            let Some(parent) = catalog.mastery_guild_tasks.get(key) else {
                break;
            };
            if let Some(e) = saved.get(key) {
                inherited = inherited.max(e.progress);
                if e.completed {
                    inherited = inherited.max(
                        parent
                            .goal
                            .as_ref()
                            .and_then(|g| g["Data"]["MaxProgress"].as_f64())
                            .unwrap_or(0.),
                    );
                }
            }
            current = parent.linked_task.as_deref();
        }
        if inherited > 0. {
            let entry = saved.entry(task.id.clone()).or_default();
            entry.progress = entry.progress.max(inherited);
        }
    }
}

impl Milestone {
    fn points(&self, catalog: &GameCatalog, profile: &PlayerProfile, skill: &str) -> i64 {
        self.earned
            + self
                .outstanding
                .iter()
                .filter(|(id, target, _)| achieved(catalog, profile, skill, id, *target))
                .map(|(_, _, pts)| pts)
                .sum::<i64>()
    }
}

impl Context<'_> {
    // Account recommendations consider a promotion reached by one ordinary
    // funded batch. Count only completed tasks, never a partial trigger.
    pub(super) fn batch_promotion(
        &self,
        p: &mut Path,
        skill: &str,
        rank: &str,
        seed: u64,
    ) -> Result<()> {
        self.refresh_statistics(p, skill);
        let catalog = self.catalog();
        let saved = p.ledger.profile.mastery_guild_task_progress.get(skill);
        let mut total = 0;
        let mut earned = 0;
        for task in catalog
            .mastery_guild_tasks
            .values()
            .filter(|t| t.skill_id.as_deref() == Some(skill))
        {
            let points = catalog
                .mastery_guild_categories
                .get(&task.category)
                .map_or(1, |c| c.base_points);
            total += points;
            let progress = saved.and_then(|m| m.get(&task.id));
            let triggered = progress.is_some_and(|entry| entry.trigger_met);
            if progress.is_some_and(|entry| entry.completed)
                || ((!task.has_trigger_goal || triggered)
                    && task.goal.is_none()
                    && task
                        .condition_goal
                        .as_ref()
                        .map_or(task.has_trigger_goal, |cond| {
                            crate::mastery::evaluate_condition_goal_progress(
                                catalog,
                                &p.ledger.profile,
                                cond,
                            )
                            .2
                        }))
            {
                earned += points;
            }
        }
        if total == 0 {
            return Err(invalid("No tasks found for this promotion"));
        }
        let required =
            (total as f64 * catalog.mastery_guild_ranks[rank].point_percent_required).ceil() as i64;
        self.task(
            p,
            &Task {
                skill: skill.into(),
                label: String::new(),
                rows: vec![],
                combat: None,
                milestone: Some(Milestone {
                    ranks: vec![rank.into()],
                    required,
                    earned,
                    outstanding: vec![],
                }),
            },
            seed,
        )
    }

    pub(super) fn refresh_found(&self, p: &mut Path, item: &str) {
        let stat = "MelvorBase:BankItemFound";
        let gained = p
            .ledger
            .steps
            .iter()
            .filter_map(|s| s.step.outputs.get(item))
            .map(|&n| n as f64)
            .sum::<f64>();
        p.ledger.profile.set_item_statistic(
            stat,
            item,
            self.req.profile.item_statistic(stat, item) + gained,
        );
    }

    // Statistics are cumulative, even when a later recipe spends the output.
    // Rebuild from the starting profile so overlapping rows never count a step twice.
    fn refresh_statistics(&self, p: &mut Path, skill: &str) {
        for task in self
            .catalog()
            .mastery_guild_tasks
            .values()
            .filter(|t| t.skill_id.as_deref() == Some(skill))
        {
            let Some(cond) = &task.condition_goal else {
                continue;
            };
            let data = &cond["Data"];
            let Some(stat) = data["Statistic"].as_str() else {
                continue;
            };
            match cond["Type"].as_str() {
                Some("MelvorBase:ItemStatistic") if stat == "MelvorBase:BankItemFound" => {
                    let Some(item) = data["Item"].as_str() else {
                        continue;
                    };
                    self.refresh_found(p, item);
                }
                Some("MelvorBase:AgilityCourseStatistic") => {
                    let Some(course) = data["Course"].as_str() else {
                        continue;
                    };
                    let laps = p
                        .ledger
                        .steps
                        .iter()
                        .filter(|s| s.step.skill_id == skill && s.step.activity_id == course)
                        .map(|s| s.step.actions as f64)
                        .sum::<f64>();
                    p.ledger
                        .profile
                        .agility_course_statistics
                        .entry(stat.into())
                        .or_default()
                        .insert(
                            course.into(),
                            self.req.profile.agility_course_statistic(stat, course) + laps,
                        );
                }
                _ => {}
            }
        }
    }

    fn statistic_task(
        &self,
        p: &mut Path,
        t: &Task,
        row: &MasteryRushTaskRow,
        seed: u64,
    ) -> Result<()> {
        let Some(cond) = condition(self.catalog(), &row.task_id) else {
            return Ok(());
        };
        let data = &cond["Data"];
        let profile = &p.ledger.profile;
        let stat = data["Statistic"].as_str().unwrap_or_default();
        let Some(ChainTarget::SkillAction(target)) = &row.best_activity_target else {
            return Ok(());
        };
        let setup = row
            .supply_bill
            .setup
            .clone()
            .unwrap_or_else(|| profile.loadout_for_skill(&t.skill));
        let guard = (row.estimated_hours * 12.).clamp(8., 10_000.);
        let actions = match cond["Type"].as_str() {
            // `MelvorBase:AgilityTechniqueLevel` is handled via `supply_bill.training`
            // (intercepted unconditionally in `mastery::training::quote`).
            Some("MelvorBase:AgilityCourseStatistic") => (row.target_progress
                - profile.agility_course_statistic(stat, target.target_id()))
            .ceil() as u64,
            _ => return Ok(()),
        };
        self.skill(
            p,
            &supplies::Batch {
                target: target.clone(),
                setup,
                stop: StopCondition::Actions(actions),
                label: t.label.clone(),
                buffer: None,
                item_statistic: None,
                guard_hours: Some(guard),
            },
            seed,
        )?;
        self.refresh_statistics(p, &t.skill);
        Ok(())
    }

    fn finish_training(
        &self,
        p: &mut Path,
        t: &Task,
        row: &MasteryRushTaskRow,
        work: &crate::mastery::training::Work,
        seed: u64,
    ) -> Result<()> {
        let catalog = self.catalog();
        if let Some(equip) = &work.equip {
            let id = &equip.item;
            if !upgrades::profile_owns(&p.ledger.profile, id) {
                self.procure(p, &Stock::from([(id.clone(), 1)]), seed)?;
            }
            let profile = &mut p.ledger.profile;
            let item = catalog
                .items
                .get(id)
                .ok_or_else(|| invalid("Unknown guild equipment"))?;
            if !upgrades::profile_owns(profile, id)
                || !upgrades::gear_requirements_met(
                    catalog,
                    profile,
                    &equip.skill,
                    item,
                    &equip.slot,
                )
            {
                return Err(invalid(format!("Cannot equip {}", item.display_name)));
            }
            // A deliberate equip event, followed by a return to the old kit.
            // All matching guilds observe the same event. No attacks, ammunition
            // charges or permanent loadout changes are assumed here.
            let trigger = &catalog.mastery_guild_triggers[&row.task_id];
            for (other, g) in &catalog.mastery_guild_triggers {
                if g != trigger {
                    continue;
                }
                if let Some(sid) = catalog
                    .mastery_guild_tasks
                    .get(other)
                    .and_then(|task| task.skill_id.as_ref())
                {
                    let entry = profile
                        .mastery_guild_task_progress
                        .entry(sid.clone())
                        .or_default()
                        .entry(other.clone())
                        .or_default();
                    entry.trigger_met = true;
                    entry.completed = true;
                    entry.progress = 1.;
                }
            }
            p.phase(p.ledger.steps.len(), "Milestone", row.detail.clone());
        }
        if work
            .legs
            .iter()
            .any(|l| matches!(l.target, SkillActionTarget::Astrology { .. }))
        {
            work.apply_nodes(catalog, &mut p.ledger.profile)
                .map_err(invalid)?;
            p.phase(p.ledger.steps.len(), "Milestone", t.label.clone());
        }
        Ok(())
    }

    pub(super) fn task(&self, p: &mut Path, t: &Task, seed: u64) -> Result<()> {
        inherit_progress(self.catalog(), &mut p.ledger.profile, &t.skill);
        self.refresh_statistics(p, &t.skill);
        if let Some(row) = t.rows.first()
            && let Some(work) = &row.supply_bill.training
        {
            self.finish_training(p, t, row, work, seed)?;
            self.refresh_statistics(p, &t.skill);
        } else if let Some(ChainTarget::Combat(target)) = t.execution() {
            self.fight_task(p, t, &target, seed)?;
        } else if matches!(t.execution(), Some(ChainTarget::Passive(_))) {
            self.passive_task(p, t, seed)?;
            self.refresh_statistics(p, &t.skill);
        } else if let Some(row) = t.rows.first()
            && !achieved(
                self.catalog(),
                &p.ledger.profile,
                &t.skill,
                &row.task_id,
                row.target_progress,
            )
        {
            self.statistic_task(p, t, row, seed)?;
        }
        let profile = &mut p.ledger.profile;
        for row in &t.rows {
            if row.category_id == "LevelBridge" {
                if f64::from(profile.skill_level(&t.skill)) < row.target_progress {
                    return Err(invalid(format!("{} stopped short", row.title)));
                }
                continue;
            }
            // Neither an estimated duration nor an incidental projection
            // earns credit. The replay must have crossed this exact threshold.
            if !achieved(
                self.catalog(),
                profile,
                &t.skill,
                &row.task_id,
                row.target_progress,
            ) {
                return Err(invalid(format!("{} stopped short", row.title)));
            }
            let entry = profile
                .mastery_guild_task_progress
                .entry(t.skill.clone())
                .or_default()
                .entry(row.task_id.clone())
                .or_default();
            entry.progress = entry.progress.max(row.target_progress);
            entry.completed = true;
        }
        let Some(milestone) = &t.milestone else {
            return Ok(());
        };
        if milestone.points(self.catalog(), profile, &t.skill) < milestone.required {
            return Err(invalid("Replayed guild points fell short of the rank"));
        }
        for rank in &milestone.ranks {
            profile.unlock_mastery_guild_rank(&t.skill, rank);
            for bonus in self.catalog().mastery_guild_bonuses.values() {
                if bonus.requirements.iter().any(|r| matches!(&r.kind,RequirementKind::MasteryGuildRank{skill_id,rank_id} if skill_id==&t.skill && rank_id==rank))
                    && evaluate_requirements(&bonus.requirements,profile,self.catalog()).is_unlocked()
                    && profile.mastery_guild_bonuses.insert(bonus.id.clone()) {
                    for it in &bonus.rewards.items {
                        let pool=&mut profile.owned_pool;
                        let n=pool.bank_quantity(&it.item_id).saturating_add(it.quantity.max(0) as u64);
                        pool.set_bank_quantity(&it.item_id,n);
                        if pool.consumable_quantities.contains_key(&it.item_id){pool.set_consumable_quantity(&it.item_id,n);}
                    }
                    for it in &bonus.rewards.currencies{
                        let pool=&mut profile.owned_pool;
                        pool.set_currency(&it.currency_id,pool.currency(&it.currency_id).saturating_add(it.quantity));
                    }
                }
            }
        }
        if !milestone.ranks.is_empty() {
            let ranks = milestone
                .ranks
                .iter()
                .map(|id| self.catalog().mastery_guild_ranks[id].display_name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            p.phase(p.ledger.steps.len(), "Milestone", format!("Reach {ranks}"));
        }
        Ok(())
    }
    pub(super) fn mastery_path(
        &self,
        mut path: Path,
        skill: &str,
        rank: Option<&str>,
        threshold: Option<f64>,
        handoff_cost: f64,
    ) -> Result<Path> {
        // Repeat initialization on every validation seed, including the
        // progress from any earlier training and procurement.
        let init = Op::Task(Box::new(Task {
            skill: skill.into(),
            label: String::new(),
            rows: vec![],
            milestone: None,
            combat: None,
        }));
        self.advance(&mut path, &init, SEED)?;
        let mut wanted = rank.map(str::to_owned);
        let mut baseline = None;
        let mut supply_unlocks = 0;
        let mut fight_count = 0;
        // A replay can diverge from the rate projection after each funded
        // task. Each extra restart below completes at least one new task.
        let tasks = self
            .catalog()
            .mastery_guild_tasks
            .values()
            .filter(|task| task.skill_id.as_deref() == Some(skill))
            .count();
        for _ in 0..=self.catalog().mastery_guild_ranks.len() + tasks + 3 {
            self.check()?;
            let report = plan_mastery_with_handoff_cost(
                self.catalog(),
                &MasteryRushRequest {
                    profile: path.ledger.profile.clone(),
                    skill_id: skill.into(),
                    target_rank_id: wanted.clone(),
                    use_bank_stock: true,
                    include_locked: true,
                    min_thieving_success_chance: threshold,
                },
                Some(self.runner.cache()),
                self.token,
                handoff_cost,
                &self.plans.probes,
                &path.ranching,
                path.ready(),
            )?;
            let goal = report
                .target_rank
                .as_ref()
                .ok_or_else(|| invalid("No guild rank for this skill"))?;
            if wanted.as_ref().is_some_and(|id| id != &goal.id) {
                return Err(invalid("Guild rank does not belong to this skill"));
            }
            wanted = Some(goal.id.clone());
            if goal.unlocked || report.points_needed == 0 {
                return Ok(path);
            }
            // Keep the original baseline across rank changes. Different seeds
            // can finish different incidental tasks at an earlier checkpoint.
            let mut milestone = baseline
                .get_or_insert_with(|| Milestone {
                    ranks: vec![],
                    required: 0,
                    earned: report.earned_points,
                    outstanding: report
                        .all_tasks
                        .iter()
                        .map(|r| (r.task_id.clone(), r.target_progress, r.points))
                        .collect(),
                })
                .clone();
            // A real batch can satisfy a new history gate even when it
            // doesn't earn a rank. Exhaust measured progress before taking
            // an extra prerequisite path or declaring the goal unavailable.
            if !report.can_reach_target && report.rush_points_gained == 0 {
                if supply_unlocks < 3
                    && let Some(trained) =
                        self.unlock_guild_inputs(&path, &report.blocked_inputs)?
                {
                    path = trained;
                    supply_unlocks += 1;
                    continue;
                }
                if skill == "MelvorBase:Ranching"
                    && let Some(opened) = self.open_guild_pen(&path, &report.all_tasks)?
                {
                    path = opened;
                    continue;
                }
                if let Some(opened) = self.unlock_guild_activity(&path, skill, &report.all_tasks)? {
                    path = opened;
                    continue;
                }
                let gained = (report.earned_points - milestone.earned).max(0);
                let initial = (goal.required_points - milestone.earned).max(0);
                let mut blocked: Vec<_> = report
                    .all_tasks
                    .iter()
                    .filter_map(|r| {
                        let reason = r.lock_reason.as_deref()?;
                        Some((r, reason))
                    })
                    .collect();
                // Lead with an attempted task or a concrete gate, then a
                // different example. A failed search does not prove that
                // all other methods are impossible.
                blocked.sort_by_key(|(r, reason)| {
                    (
                        r.current_progress <= 0.,
                        reason.starts_with("No matching opponent")
                            || reason.starts_with("No currently unlocked"),
                        r.status == crate::mastery::MasteryTaskStatus::ManualOrRng,
                    )
                });
                let mut hints = Vec::new();
                let mut seen = BTreeSet::new();
                for (r, reason) in blocked {
                    if seen.insert(reason) {
                        hints.push(format!("{} — {reason}", r.title));
                        if hints.len() == 2 {
                            break;
                        }
                    }
                }
                if hints.is_empty() {
                    hints.push(
                        "Check tasks that require manual progress or have no measured rate."
                            .to_string(),
                    );
                }
                return Err(invalid(format!(
                    "This route earned {gained} of {initial} additional points toward {}. The rank needs {} more. {}",
                    goal.display_name,
                    report.points_needed,
                    hints.join(" · ")
                )));
            }
            let rows = report.recommended_steps;
            let finished_fights = path
                .ops
                .iter()
                .filter(|op| matches!(op, Op::Task(task) if task.combat.is_some()))
                .count();
            fight_count =
                fight_count.max(finished_fights + planned_combat_blocks(self.catalog(), &rows));
            let mut start = 0;
            let mut restart = false;
            let mut earned_in_replay = false;
            while start < rows.len() {
                let row = &rows[start];
                // A projected incidental drop might not arrive on this roll.
                // Recompute its outstanding work from the funded replay.
                if start > 0
                    && row.best_activity_target.is_none()
                    && row.supply_bill.training.is_none()
                    && row.remaining_progress <= 0.
                    && !achieved(
                        self.catalog(),
                        &path.ledger.profile,
                        skill,
                        &row.task_id,
                        row.target_progress,
                    )
                {
                    restart = true;
                    break;
                }
                let end = bundle_end(self.catalog(), &rows, start);
                let bundle = &rows[start..end];
                let titles = bundle
                    .iter()
                    .map(|r| r.title.as_str())
                    .collect::<Vec<_>>()
                    .join(" + ");
                let label = match &row.best_activity_name {
                    Some(a) => format!("{a} · {titles}"),
                    None => titles,
                };
                if let Some(work) = &row.supply_bill.training {
                    for leg in &work.legs {
                        if leg.hours <= 0. {
                            continue;
                        }
                        let op = Op::Skill(Box::new(supplies::Batch {
                            target: leg.target.clone(),
                            setup: leg.setup.clone().unwrap_or_else(|| {
                                path.ledger.profile.loadout_for_skill(leg.target.skill_id())
                            }),
                            stop: leg.stop.clone(),
                            label: leg.label.clone(),
                            buffer: None,
                            item_statistic: None,
                            guard_hours: Some((leg.hours * 12.).clamp(8., 10_000.)),
                        }));
                        let seed = SEED + path.ops.len() as u64;
                        self.advance(&mut path, &op, seed)?;
                    }
                } else if let Some(ChainTarget::SkillAction(target)) = &row.best_activity_target {
                    let setup = row
                        .supply_bill
                        .setup
                        .clone()
                        .unwrap_or_else(|| path.ledger.profile.loadout_for_skill(skill));
                    let cond = condition(self.catalog(), &row.task_id);
                    let item_goal = cond.filter(|c| {
                        c["Type"] == "MelvorBase:ItemStatistic"
                            && c["Data"]["Statistic"].as_str().is_some_and(|stat| {
                                crate::skills::earns_item_statistic(stat, target.skill_id())
                            })
                    });
                    let stop = if row.category_id == "LevelBridge"
                        || cond.is_some_and(|c| {
                            c["Type"] == "MelvorBase:Level"
                                && c["Data"]["Component"]["Entity"] == skill
                        }) {
                        Some(StopCondition::TargetLevel {
                            skill_id: Some(skill.into()),
                            target_level: row.target_progress as u32,
                        })
                    } else if let Some(cond) =
                        cond.filter(|c| c["Type"] == "MelvorBase:AstrologyEventStatistic")
                    {
                        Some(StopCondition::AstrologyObservation {
                            event_id: cond["Data"]["Event"]
                                .as_str()
                                .ok_or_else(|| invalid("Missing event"))?
                                .into(),
                            count: row.target_progress.ceil() as u64,
                        })
                    } else if let Some(c) = item_goal {
                        // Keep the absolute goal as a route operation so supply
                        // calibration and finite replay use the same stop.
                        Some(StopCondition::TargetItemQty {
                            item_id: c["Data"]["Item"]
                                .as_str()
                                .ok_or_else(|| invalid("Missing guild item"))?
                                .into(),
                            quantity: row.target_progress.ceil() as u64,
                        })
                    } else if bundle.iter().all(|r| {
                        self.catalog()
                            .mastery_guild_tasks
                            .get(&r.task_id)
                            .is_some_and(|task| task.goal.is_some())
                    }) {
                        Some(StopCondition::MasteryTasks(
                            bundle
                                .iter()
                                .map(|r| (r.task_id.clone(), r.target_progress.ceil() as u64))
                                .collect(),
                        ))
                    } else {
                        None
                    };
                    if let Some(stop) = stop {
                        let op = Op::Skill(Box::new(supplies::Batch {
                            target: target.clone(),
                            setup,
                            stop,
                            label: label.clone(),
                            buffer: None,
                            item_statistic: item_goal
                                .and_then(|c| c["Data"]["Statistic"].as_str())
                                .map(str::to_owned),
                            guard_hours: Some(
                                (bundle.iter().map(|r| r.estimated_hours).fold(0., f64::max) * 12.)
                                    .clamp(8., 10_000.),
                            ),
                        }));
                        let seed = SEED + path.ops.len() as u64;
                        self.advance(&mut path, &op, seed)?;
                    }
                }
                let mut task = Task {
                    skill: skill.into(),
                    label,
                    rows: bundle.to_vec(),
                    milestone: None,
                    combat: None,
                };
                let seed = SEED + path.ops.len() as u64;
                task.check_fight(self, &mut path, seed, fight_count, &mut [])?;
                let op = Op::Task(Box::new(task));
                self.advance(&mut path, &op, seed)?;
                let points = milestone.points(self.catalog(), &path.ledger.profile, skill);
                earned_in_replay |= points > report.earned_points;
                for rank in report
                    .all_ranks
                    .iter()
                    .filter(|r| !r.unlocked && r.required_points <= points)
                {
                    milestone.required = milestone.required.max(rank.required_points);
                    milestone.ranks.push(rank.id.clone());
                }
                if !milestone.ranks.is_empty() {
                    let op = Op::Task(Box::new(Task {
                        skill: skill.into(),
                        label: String::new(),
                        rows: vec![],
                        milestone: Some(milestone),
                        combat: None,
                    }));
                    self.advance(&mut path, &op, seed + 1)?;
                    if points >= goal.required_points {
                        return Ok(path);
                    }
                    restart = true;
                    break;
                }
                // A discrete or stochastic batch can earn a level earlier
                // or later than its rate estimate. Reprice the remaining
                // bundles from the replayed bank, XP and available methods.
                if end < rows.len()
                    && bundle
                        .last()
                        .and_then(|r| r.level_after_step)
                        .is_some_and(|level| level != path.ledger.profile.skill_level(skill))
                {
                    restart = true;
                    break;
                }
                start = end;
            }
            // A funded batch can fall short of the projected incidental
            // counters even if the estimate said the rank was reachable.
            // Reprice residual work as long as replay earned real points.
            if !restart && !earned_in_replay {
                break;
            }
        }
        Err(invalid(
            "Guild task replay stopped short of the chosen rank",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{ItemQty, MasteryGuildRank, MasteryGuildTask, WoodcuttingRecipe};
    use serde_json::{Value, json};

    const SKILL: &str = "MelvorBase:Woodcutting";
    const TREE: &str = "MelvorBase:Tree";
    const LOG: &str = "MelvorBase:Log";

    fn replay(goals: &[Value], profile: PlayerProfile) -> Path {
        replay_with(goals, profile, |_| {})
    }

    fn replay_with(
        goals: &[Value],
        profile: PlayerProfile,
        modify: impl FnOnce(&mut GameCatalog),
    ) -> Path {
        replay_skill(SKILL, goals, profile, modify)
    }
    pub(super) fn replay_skill(
        skill: &str,
        goals: &[Value],
        profile: PlayerProfile,
        modify: impl FnOnce(&mut GameCatalog),
    ) -> Path {
        let mut catalog = GameCatalog::default();
        catalog.woodcutting_recipes.insert(
            TREE.into(),
            WoodcuttingRecipe {
                id: TREE.into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 25.,
                base_interval: 1000.,
                product: ItemQty {
                    item_id: LOG.into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        for (i, goal) in goals.iter().enumerate() {
            let id = format!("task{i}");
            let counter = goal["Data"]["MaxProgress"].is_number();
            catalog.mastery_guild_tasks.insert(
                id.clone(),
                MasteryGuildTask {
                    id,
                    skill_id: Some(skill.into()),
                    category: "Novice".into(),
                    custom_description: None,
                    goal: counter.then(|| goal.clone()),
                    condition_goal: (!counter).then(|| goal.clone()),
                    has_trigger_goal: false,
                    linked_task: None,
                },
            );
        }
        catalog.mastery_guild_ranks.insert(
            "rank".into(),
            MasteryGuildRank {
                id: "rank".into(),
                skill_id: Some(skill.into()),
                display_name: "Rank".into(),
                point_percent_required: 1.,
            },
        );
        modify(&mut catalog);
        let runner = SimRunner::new(catalog.into(), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: skill.into(),
                rank_id: Some("rank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: false,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: Default::default(),
        };
        let path = ctx
            .mastery_path(Path::new(&req), skill, Some("rank"), None, 0.)
            .unwrap();
        let mut empty = Path::new(&req);
        let last = path.ops.last().unwrap();
        assert!(
            ctx.advance(&mut empty, last, SEED).is_err(),
            "rank must require replayed progress"
        );
        assert!(!empty.ledger.profile.has_mastery_guild_rank(skill, "rank"));
        let mut replay = Path::new(&req);
        for (i, op) in path.ops.iter().enumerate() {
            ctx.advance(&mut replay, op, SEED + 100 + i as u64).unwrap();
        }
        assert!(replay.ledger.profile.has_mastery_guild_rank(skill, "rank"));
        replay
    }

    fn level() -> Value {
        json!({"Type":"MelvorBase:Level","Data":{"Component":{"Entity":SKILL},"Level":2}})
    }
    fn cuts(n: u64) -> Value {
        json!({"Type":"MelvorBase:WoodcuttingCutTree","Data":{"Recipe":TREE,"MaxProgress":n}})
    }
    fn logs(n: u64) -> Value {
        json!({"Type":"MelvorBase:ItemStatistic","Data":{"Statistic":"MelvorBase:BankItemFound","Item":LOG,"Value":n}})
    }
    #[test]
    fn level_only_trains_whole_actions() {
        let path = replay(&[level()], Default::default());
        let count = (crate::skills::standard_xp_for_level(2) / 25.).ceil() as u64;
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), count);
        assert_eq!(path.ledger.profile.skills[SKILL].xp, count as f64 * 25.);
    }
    #[test]
    fn item_condition_replays_only_missing_logs() {
        let mut profile = PlayerProfile::default();
        profile
            .item_statistics
            .entry("MelvorBase:BankItemFound".into())
            .or_default()
            .insert(LOG.into(), 3.);
        let path = replay(&[logs(8)], profile);
        assert!(path.ops.iter().any(|op| matches!(op, Op::Skill(b)
            if matches!(&b.stop, StopCondition::TargetItemQty { item_id, quantity: 8 } if item_id == LOG)
        )));
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 5);
        assert_eq!(
            path.ledger.profile.item_statistics["MelvorBase:BankItemFound"][LOG],
            8.
        );
    }
    #[test]
    fn guild_skill_item_goal_uses_its_own_statistic_and_full_payouts() {
        const STAT: &str = "MelvorBase:WoodcuttingItemGained";
        let mut profile = PlayerProfile::default();
        profile.set_item_statistic(STAT, LOG, 3.);
        profile.set_item_statistic("MelvorBase:BankItemFound", LOG, 100.);
        profile.owned_pool.set_bank_quantity(LOG, 50);
        let mut goal = logs(8);
        goal["Data"]["Statistic"] = json!(STAT);
        let path = replay_with(&[goal], profile, |catalog| {
            catalog
                .woodcutting_recipes
                .get_mut(TREE)
                .unwrap()
                .product
                .quantity = 2;
        });
        assert_eq!(path.ledger.steps.len(), 1);
        assert_eq!(path.ledger.steps[0].step.actions, 3);
        let p = &path.ledger.profile;
        assert_eq!(p.item_statistic(STAT, LOG), 9.);
        assert_eq!(p.owned_pool.bank_quantity(LOG), 56);
    }

    #[test]
    fn guild_skill_item_goal_and_tree_cuts_share_earned_logs() {
        let mut goal = logs(7);
        goal["Data"]["Statistic"] = json!("MelvorBase:WoodcuttingItemGained");
        let path = replay(&[cuts(10), goal], Default::default());
        assert_eq!(
            path.ledger
                .steps
                .iter()
                .map(|s| s.step.actions)
                .sum::<u64>(),
            10
        );
        assert_eq!(
            path.ledger
                .profile
                .item_statistic("MelvorBase:WoodcuttingItemGained", LOG),
            10.
        );
    }

    #[test]
    fn a_stick_can_finish_the_goal_before_a_tree_is_felled() {
        let item = json!({"Type":"MelvorBase:ItemStatistic","Data":{
            "Item":"test:Stick","Value":1,"Statistic":"MelvorBase:WoodcuttingItemGained"
        }});
        let path = replay_with(&[item], PlayerProfile::default(), |c| {
            let tree = c.woodcutting_recipes.get_mut(TREE).unwrap();
            tree.base_max_health = 5;
            tree.random_products_per_hit.push(mi2_data::ChanceItemQty {
                item_id: "test:Stick".into(),
                quantity: 2,
                chance: 1.,
                is_collectable: false,
            });
        });
        let hit = &path.ledger.steps[0].step;
        assert_eq!((hit.sub_actions, hit.actions), (1, 0));
        assert_eq!(hit.outputs["test:Stick"], 2);
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 0);
    }

    #[test]
    fn earlier_level_in_whole_action_replay_unlocks_a_faster_next_tree() {
        let mut profile = PlayerProfile::default();
        profile.set_skill_progress(SKILL, 1, crate::skills::standard_xp_for_level(2) - 20.);
        let mut second = logs(5);
        second["Data"]["Item"] = json!("test:NewLog");
        let path = replay_with(&[logs(1), second], profile, |catalog| {
            // The first whole cut pays both logs and 25 XP, enough to
            // unlock the faster tree before the second item batch.
            catalog
                .woodcutting_recipes
                .get_mut(TREE)
                .unwrap()
                .product
                .quantity = 2;
            for (id, interval, locked) in
                [("test:Slow", 10_000., false), ("test:Fast", 1_000., true)]
            {
                let mut tree = catalog.woodcutting_recipes[TREE].clone();
                tree.id = id.into();
                tree.display_name = id.into();
                tree.product = ItemQty {
                    item_id: "test:NewLog".into(),
                    quantity: 1,
                };
                tree.base_interval = interval;
                tree.base_experience = 0.;
                if locked {
                    tree.requirements.push(mi2_data::requirements::Requirement {
                        kind: RequirementKind::Level {
                            skill_id: SKILL.into(),
                            level: 2,
                        },
                        is_or: false,
                    });
                }
                catalog.woodcutting_recipes.insert(id.into(), tree);
            }
        });
        let actions = path
            .ledger
            .steps
            .iter()
            .map(|s| (s.step.activity_id.as_str(), s.step.actions))
            .collect::<Vec<_>>();
        assert!(actions.contains(&("test:Fast", 5)), "{actions:?}");
        assert!(!actions.iter().any(|(id, _)| *id == "test:Slow"));
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 2);
    }

    #[test]
    fn overlapping_level_item_and_cut_tasks_share_actions() {
        let path = replay(&[level(), logs(8), cuts(10)], Default::default());
        assert_eq!(
            path.ledger
                .steps
                .iter()
                .map(|s| s.step.actions)
                .sum::<u64>(),
            10
        );
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 10);
        assert_eq!(
            path.ledger.profile.item_statistics["MelvorBase:BankItemFound"][LOG],
            10.
        );
    }

    #[test]
    fn legacy_non_trigger_progress_cannot_promote_a_partial_task() {
        let mut profile = PlayerProfile::default();
        let saved = profile
            .mastery_guild_task_progress
            .entry(SKILL.into())
            .or_default();
        for i in 0..2 {
            saved.insert(
                format!("task{i}"),
                mi2_data::MasteryTaskProgress {
                    progress: 1.,
                    completed: false,
                    trigger_met: true,
                },
            );
        }
        let mut second = cuts(5);
        second["Data"]["Recipe"] = json!("MelvorBase:SecondTree");
        let path = replay_with(&[cuts(3), second], profile, |catalog| {
            let mut tree = catalog.woodcutting_recipes[TREE].clone();
            tree.id = "MelvorBase:SecondTree".into();
            catalog.woodcutting_recipes.insert(tree.id.clone(), tree);
        });
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 2 + 4);
    }

    #[test]
    fn history_gate_unlocks_after_paid_batch_without_intermediate_rank() {
        let mut second = cuts(3);
        second["Data"]["Recipe"] = json!("MelvorBase:SecondTree");
        let path = replay_with(&[cuts(2), second], Default::default(), |catalog| {
            let mut tree = catalog.woodcutting_recipes[TREE].clone();
            tree.id = "MelvorBase:SecondTree".into();
            tree.requirements.push(mi2_data::requirements::Requirement {
                kind: RequirementKind::ItemStatistic {
                    statistic_id: "MelvorBase:WoodcuttingItemGained".into(),
                    item_id: LOG.into(),
                    value: 2.,
                },
                is_or: false,
            });
            catalog.woodcutting_recipes.insert(tree.id.clone(), tree);
        });
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 5);
    }

    #[test]
    fn intermediate_rank_unlocks_remaining_task() {
        let mut second = cuts(3);
        second["Data"]["Recipe"] = json!("MelvorBase:SecondTree");
        let path = replay_with(&[cuts(2), second], Default::default(), |catalog| {
            let mut tree = catalog.woodcutting_recipes[TREE].clone();
            tree.id = "MelvorBase:SecondTree".into();
            tree.requirements.push(mi2_data::requirements::Requirement {
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: SKILL.into(),
                    rank_id: "first".into(),
                },
                is_or: false,
            });
            catalog.woodcutting_recipes.insert(tree.id.clone(), tree);
            let mut rank = catalog.mastery_guild_ranks["rank"].clone();
            rank.id = "first".into();
            rank.point_percent_required = 0.5;
            catalog.mastery_guild_ranks.insert(rank.id.clone(), rank);
        });
        assert!(path.ledger.profile.has_mastery_guild_rank(SKILL, "first"));
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 5);
    }

    #[test]
    fn linked_counter_carries_predecessor_progress() {
        let mut profile = PlayerProfile::default();
        let saved = profile
            .mastery_guild_task_progress
            .entry(SKILL.into())
            .or_default()
            .entry("task0".into())
            .or_default();
        saved.completed = true;
        saved.progress = 5.;
        let path = replay_with(&[cuts(5), cuts(10)], profile, |catalog| {
            catalog
                .mastery_guild_tasks
                .get_mut("task1")
                .unwrap()
                .linked_task = Some("task0".into());
        });
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(LOG), 5);
    }

    #[test]
    fn technique_and_lap_conditions_replay_the_same_course() {
        use mi2_data::{AgilityCourse, AgilityCoursePath, AgilityObstacle};
        let goals = [
            json!({"Type":"MelvorBase:AgilityCourseStatistic","Data":{"Statistic":"Laps","Course":"course","Value":2}}),
            json!({"Type":"MelvorBase:AgilityTechniqueLevel","Data":{"Technique":"jump","Level":2}}),
        ];
        let xp = crate::skills::agility_technique_xp_for_level(2);
        let path = replay_skill("MelvorBase:Agility", &goals, Default::default(), |c| {
            c.agility_obstacles.insert(
                "obstacle".into(),
                AgilityObstacle {
                    id: "obstacle".into(),
                    display_name: "Jump".into(),
                    icon: String::new(),
                    base_interval: 1000.,
                    technique: Some("jump".into()),
                    difficulty: 0.,
                    damage: 0.,
                    is_trap: false,
                    shortcut_costs: None,
                    shortcut_requirements: vec![],
                },
            );
            c.agility_course_paths.insert(
                "path".into(),
                AgilityCoursePath {
                    id: "path".into(),
                    display_name: "Path".into(),
                    obstacles: vec!["obstacle".into()],
                    base_experience: 1.,
                    base_technique_experience: xp / 2.5,
                    random_obstacle_products: vec![],
                },
            );
            c.agility_courses.insert(
                "course".into(),
                AgilityCourse {
                    id: "course".into(),
                    display_name: "Course".into(),
                    icon: String::new(),
                    location: String::new(),
                    paths: vec!["path".into()],
                    entry_cost: None,
                    completion_rewards: None,
                    timed_completion_rewards: vec![],
                    gives_technique_xp: true,
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        });
        assert_eq!(
            path.ledger
                .profile
                .agility_course_statistic("Laps", "course"),
            3.
        );
        assert_eq!(path.ledger.profile.agility_techniques["jump"].level, 2);
    }
}

#[cfg(test)]
mod training_tests;
