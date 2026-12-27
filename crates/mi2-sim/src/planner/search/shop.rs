//! Candidate discovery for specific goals. Mandatory access and optional
//! improvements share the order builder and the funded replay in purchases.
use super::*;
#[path = "herblore.rs"]
mod herblore;
use crate::combat::tick::find_enemy_area;
use mi2_data::requirements::{RequirementKind, evaluate_requirements};

/// A single access purchase can open an entire category. Train to the
/// earliest usable recipe for each combination, then let normal level
/// checkpoints discover later recipes without ordering the same tier again.
pub(super) fn method_gates(
    methods: &[crate::runner::RankingCandidate],
    skill: &str,
    goal: u32,
    profile: &PlayerProfile,
) -> Vec<RequirementStatus> {
    let mut choices = BTreeMap::new();
    for method in methods {
        let status = &method.requirement_status;
        if !status
            .unmet()
            .iter()
            .any(|m| matches!(m.kind.as_str(), "ShopPurchase" | "QuestComplete"))
            || !plannable_gates(status, profile)
        {
            continue;
        }
        let level = gate(status, skill).unwrap_or(0);
        if level >= goal {
            continue;
        }
        let key: BTreeSet<_> = status
            .unmet()
            .iter()
            .filter(|m| m.kind != "Level" || m.target_id.as_deref() != Some(skill))
            .map(|m| (&m.kind, &m.target_id, m.required.map(f64::to_bits)))
            .collect();
        let entry = choices.entry(key).or_insert((level, status));
        if level < entry.0 {
            *entry = (level, status);
        }
    }
    let mut ordered = choices.into_values().collect::<Vec<_>>();
    ordered.sort_by_key(|(level, _)| *level);
    ordered
        .into_iter()
        .map(|(_, status)| status.clone())
        .collect()
}

fn target_area<'a>(catalog: &'a GameCatalog, target: &'a CombatTarget) -> Option<&'a str> {
    match target {
        CombatTarget::Enemy(id) => find_enemy_area(catalog, id),
        CombatTarget::EnemyInArea { area_id, .. } | CombatTarget::Dungeon(area_id) => Some(area_id),
        CombatTarget::SlayerMaster(_) => None,
    }
}

pub(super) fn combat_gate(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &CombatTarget,
) -> Option<RequirementStatus> {
    let mut requirements = Vec::new();
    match target {
        CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. } => {
            requirements.extend(catalog.effective_enemy_requirements(catalog.enemies.get(id)?));
        }
        CombatTarget::SlayerMaster(id) => requirements
            .extend(catalog.effective_slayer_master_requirements(catalog.slayer_masters.get(id)?)),
        CombatTarget::Dungeon(_) => (),
    }
    if let Some(area) = target_area(catalog, target) {
        if let Some(a) = catalog.combat_areas.get(area) {
            requirements.extend(catalog.effective_combat_area_requirements(a));
        } else if let Some(d) = catalog.dungeons.get(area) {
            requirements.extend(catalog.effective_dungeon_requirements(d));
        }
    }
    let status = evaluate_requirements(&requirements, profile, catalog);
    status
        .unmet()
        .iter()
        .any(|m| matches!(m.kind.as_str(), "ShopPurchase" | "QuestComplete"))
        .then_some(status)
}

pub(super) fn shortlist(
    ctx: &Context<'_>,
    path: &Path,
    search: &Search,
) -> Vec<purchases::Purchase> {
    let catalog = ctx.catalog();
    let profile = &path.ledger.profile;
    let limit = ctx.req.max_upgrades.saturating_sub(path.upgrade_count());
    let mut skills = BTreeSet::new();
    let mut counters = BTreeSet::new();
    let mut area = None;
    match &ctx.req.goal {
        Goal::Level { skill_id, .. } | Goal::Mastery { skill_id, .. } => {
            skills.insert(skill_id.clone());
            if catalog.skills.get(skill_id).is_some_and(|s| s.is_combat) {
                skills.insert("MelvorBase:Combat".into());
            }
        }
        Goal::Combat { target, .. } => {
            area = target_area(catalog, target);
            skills.insert("MelvorBase:Combat".into());
        }
        Goal::Item { .. } => (),
        Goal::Next {} | Goal::Guide { .. } => return vec![],
    }
    for target in &search.targets {
        skills.extend(upgrades::goal_scope(catalog, profile, target).skills);
    }
    // Consider improvements to the supplies of the best pilot, too.
    if let Some(best) = search.candidates.iter().min_by(|a, b| path_order(a, b)) {
        skills.extend(
            best.ledger
                .steps
                .iter()
                .filter_map(|s| catalog.skills.get(&s.step.skill_id).map(|s| s.id.clone())),
        );
    }
    if skills.contains("MelvorBase:Farming") {
        for r in catalog.farming_recipes.values() {
            for requirement in r
                .automation_requirements
                .iter()
                .chain(&r.free_auto_watering_requirements)
            {
                if let RequirementKind::ShopPurchase { purchase_id, .. } = &requirement.kind {
                    counters.insert(purchase_id.clone());
                }
            }
        }
    }
    let mut candidates = purchases::discover_including(catalog, profile, limit, &counters)
        .into_iter()
        .filter_map(|p| {
            p.priority(ctx, path, &skills, &counters, area)
                .map(|score| (score, p))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    candidates.into_iter().map(|(_, p)| p).collect()
}

impl Context<'_> {
    /// Some guild tasks name a recipe directly. If its gate is missing it
    /// never appears in the rate table, so there is no input bill to unlock.
    /// Reopen only activities matched to an outstanding task, then let the
    /// guild solver recompute rates, progress and eligibility from the new state.
    pub(in crate::planner) fn unlock_guild_activity(
        &self,
        path: &Path,
        skill: &str,
        tasks: &[crate::mastery::MasteryRushTaskRow],
    ) -> Result<Option<Path>> {
        let catalog = self.catalog();
        if crate::mastery::locked_skill(catalog, &path.ledger.profile, skill).is_some() {
            return self.open_skill(path, skill).map(Some);
        }
        if matches!(skill, "MelvorBase:Magic" | "MelvorBase:Ranged")
            && let Ok(opened) = self.open_training(path, skill)
            && opened.ops.len() > path.ops.len()
        {
            return Ok(Some(opened));
        }
        // A safe activity may be invisible without auto-eat. Bootstrap one
        // actual meal, then the batch planner funds the full measured order.
        let combat = catalog.skills.get(skill).is_some_and(|s| s.is_combat);
        if combat || matches!(skill, "MelvorBase:Agility" | "MelvorBase:Thieving") {
            let destination = if combat { "MelvorBase:Combat" } else { skill };
            let profile = &path.ledger.profile;
            if let Some(food) = guide::matrix::pick_best_probe_food(
                catalog,
                profile,
                &self.plans.probes.excluded_skills,
            ) && !profile
                .loadout_for_skill(destination)
                .food
                .is_some_and(|s| s.enabled && s.item_id == food)
            {
                let op = Op::Rations {
                    skill: destination.into(),
                    food,
                };
                match run_ops(self, path, &[op], SEED) {
                    Ok(opened) => return Ok(Some(opened)),
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => {}
                }
            }
        }
        if skill == "MelvorBase:Slayer"
            && let Some(level) =
                guide::validate::combat_training::slayer_hp_gate(catalog, &path.ledger.profile)
        {
            return run_ops(
                self,
                path,
                &[Op::CombatLevel {
                    skill: "MelvorBase:Hitpoints",
                    level,
                }],
                SEED,
            )
            .map(Some);
        }
        let filters = tasks
            .iter()
            .filter(|r| {
                matches!(r.status, crate::mastery::MasteryTaskStatus::Locked)
                    && r.remaining_progress > 0.
            })
            .filter_map(|r| {
                let task = catalog.mastery_guild_tasks.get(&r.task_id)?;
                task.goal
                    .as_ref()
                    .or(task.condition_goal.as_ref())
                    .or_else(|| catalog.mastery_guild_triggers.get(&r.task_id))?
                    .get("Data")
            })
            .collect::<Vec<_>>();
        if filters.is_empty() {
            return Ok(None);
        }
        if skill == "MelvorBase:Farming" {
            // A plot is its own purchase, not a ShopPurchase. Open only
            // categories needed for remaining tasks with a live recipe.
            let mut categories = BTreeSet::new();
            for recipe in catalog.farming_recipes.values() {
                if filters.iter().any(|data| {
                    if let Some(id) = data["Recipe"].as_str() {
                        return id == recipe.id;
                    }
                    if let Some(id) = data["Item"].as_str() {
                        return id == recipe.product.item_id;
                    }
                    false
                }) {
                    categories.insert(&recipe.category);
                }
            }
            let mut best = None;
            for category in categories {
                match self.farming_plot(path, Some(category)) {
                    Ok(opened)
                        if opened.ops.len() > path.ops.len()
                            && best
                                .as_ref()
                                .is_none_or(|b: &Path| opened.cost() < b.cost()) =>
                    {
                        best = Some(opened)
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    _ => {}
                }
            }
            if best.is_some() {
                return Ok(best);
            }
        }
        let mut best = if skill == "MelvorBase:Herblore" {
            herblore::unlock(self, path, tasks)?
        } else {
            None
        };
        let mut tried = BTreeSet::new();
        for row in self.training_candidates(&path.ledger.profile, Some(skill), true) {
            self.check()?;
            let status = &row.requirement_status;
            if !status
                .unmet()
                .iter()
                .any(|m| matches!(m.kind.as_str(), "ShopPurchase" | "QuestComplete"))
                || !plannable_gates(status, &path.ledger.profile)
            {
                continue;
            }
            let id = target_key(&row.target);
            let relevant = filters.iter().any(|data| {
                if let Some(target) = ["Recipe", "Animal", "Enemy"].into_iter().find_map(|key| {
                    data.get(key)
                        .and_then(|s| s.as_str())
                        .filter(|s| !s.is_empty())
                }) {
                    return target == id;
                }
                if let Some(animal) = catalog.ranching_animals.get(id)
                    && let Some(item) = data["Item"].as_str()
                {
                    return animal
                        .products
                        .iter()
                        .any(|product| product.item_id == item);
                }
                if let Some(r) = catalog.herblore_recipes.get(id) {
                    let mut restricted = false;
                    for (field, value) in [
                        ("Category", &r.category),
                        ("Subcategory", &r.subcategory),
                        ("PotionGroup", &r.potion_group),
                        ("Potency", &r.potency),
                    ] {
                        if let Some(filter) = data
                            .get(field)
                            .and_then(|s| s.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            if value.as_deref() != Some(filter) {
                                return false;
                            }
                            restricted = true;
                        }
                    }
                    return restricted;
                }
                false
            });
            if !relevant || !tried.insert(reason(status)) {
                continue;
            }
            match Search::default().train_gates(self, path, status, true, None) {
                Ok(p) if best.as_ref().is_none_or(|b| path_order(&p, b).is_lt()) => best = Some(p),
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                _ => (),
            }
            if tried.len() >= if self.req.deep { 6 } else { 2 } {
                break;
            }
        }
        Ok(best)
    }
}
