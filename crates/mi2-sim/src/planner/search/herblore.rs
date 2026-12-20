use super::*;
use mi2_data::HerbloreRecipe;

const GAINED: &str = "MelvorBase:HerbloreItemGained";

fn matches_goal(recipe: &HerbloreRecipe, data: &serde_json::Value) -> bool {
    [
        ("Recipe", Some(recipe.id.as_str())),
        ("Category", recipe.category.as_deref()),
        ("Subcategory", recipe.subcategory.as_deref()),
        ("PotionGroup", recipe.potion_group.as_deref()),
        ("Potency", recipe.potency.as_deref()),
        ("GoalCategory", None),
        ("Location", None),
        ("TargetType", None),
        ("Animal", None),
        ("Enemy", None),
    ]
    .into_iter()
    .all(|(key, actual)| {
        data[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .is_none_or(|s| Some(s) == actual)
    })
}

pub(super) fn unlock(
    ctx: &Context<'_>,
    path: &Path,
    tasks: &[crate::mastery::MasteryRushTaskRow],
) -> Result<Option<Path>> {
    let catalog = ctx.catalog();
    let mut tried = BTreeSet::new();
    let mut best = None;
    for task in tasks {
        if !matches!(task.status, crate::mastery::MasteryTaskStatus::Locked)
            || task.remaining_progress <= 0.
            || task.points <= 0
        {
            continue;
        }
        let Some(goal) = catalog
            .mastery_guild_tasks
            .get(&task.task_id)
            .and_then(|t| t.goal.as_ref())
        else {
            continue;
        };
        if !matches!(
            goal["Type"].as_str(),
            Some("MelvorBase:HerbloreBrewPotionGroup" | "MelvorBase:HerbloreBrewPotionCategory")
        ) {
            continue;
        }
        let recipes = catalog
            .herblore_recipes
            .values()
            .filter(|r| matches_goal(r, &goal["Data"]));
        // A locked task may be waiting for supplies or another guild condition.
        // If a matching recipe is already legal, history isn't mandatory.
        if recipes.clone().any(|r| {
            evaluate_requirements(
                &catalog.effective_herblore_recipe_requirements(r),
                &path.ledger.profile,
                catalog,
            )
            .is_unlocked()
        }) {
            continue;
        }
        for recipe in recipes {
            ctx.check()?;
            if !tried.insert(&recipe.id) {
                continue;
            }
            let reqs = catalog.effective_herblore_recipe_requirements(recipe);
            if !evaluate_requirements(&reqs, &path.ledger.profile, catalog)
                .unmet()
                .iter()
                .any(|m| m.kind == "ItemStatistic")
            {
                continue;
            }
            consider(&mut best, open(ctx, path, recipe, BTreeSet::new()))?;
        }
    }
    Ok(best)
}

fn consider(best: &mut Option<Path>, candidate: Result<Path>) -> Result<()> {
    match candidate {
        Ok(p) if best.as_ref().is_none_or(|b| path_order(&p, b).is_lt()) => *best = Some(p),
        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
        _ => (),
    }
    Ok(())
}

fn open<'a>(
    ctx: &'a Context<'_>,
    path: &Path,
    recipe: &'a HerbloreRecipe,
    mut ancestors: BTreeSet<&'a str>,
) -> Result<Path> {
    ctx.check()?;
    let catalog = ctx.catalog();
    let reqs = catalog.effective_herblore_recipe_requirements(recipe);
    ancestors.insert(&recipe.id);
    let mut trial = path.clone();
    // Only standalone AND entries are mandatory. Never split an OR group.
    for (i, req) in reqs.iter().enumerate() {
        let RequirementKind::ItemStatistic {
            statistic_id,
            item_id,
            value,
        } = &req.kind
        else {
            continue;
        };
        if req.is_or
            || reqs.get(i + 1).is_some_and(|r| r.is_or)
            || statistic_id != GAINED
            || trial.ledger.profile.item_statistic(GAINED, item_id) >= *value
        {
            continue;
        }
        let mut best = None;
        for source in catalog.herblore_recipes.values().filter(|r| {
            r.products
                .iter()
                .any(|p| p.item_id == *item_id && p.quantity > 0 && p.chance > 0.)
        }) {
            if ancestors.contains(source.id.as_str()) {
                continue;
            }
            let candidate = open(ctx, &trial, source, ancestors.clone()).and_then(|mut p| {
                let target = SkillActionTarget::Herblore {
                    recipe_id: source.id.clone(),
                };
                let op = Op::Skill(Box::new(supplies::Batch {
                    setup: p.ledger.profile.loadout_for_skill(target.skill_id()),
                    target,
                    stop: StopCondition::TargetItemQty {
                        item_id: item_id.clone(),
                        quantity: value.ceil() as u64,
                    },
                    label: format!(
                        "Brew {} to unlock {}",
                        source.display_name, recipe.display_name
                    ),
                    buffer: None,
                    item_statistic: Some(GAINED.into()),
                    guard_hours: None,
                }));
                ctx.advance(&mut p, &op, SEED)?;
                Ok(p)
            });
            consider(&mut best, candidate)?;
        }
        trial = best.ok_or_else(|| invalid(format!("Cannot brew {item_id}")))?;
    }
    let status = evaluate_requirements(&reqs, &trial.ledger.profile, catalog);
    if status.is_unlocked() {
        return Ok(trial);
    }
    if plannable_gates(&status, &trial.ledger.profile) {
        trial = Search::default().train_gates(ctx, &trial, &status, true, None)?;
        if evaluate_requirements(&reqs, &trial.ledger.profile, catalog).is_unlocked() {
            return Ok(trial);
        }
    }
    Err(invalid(reason(&status)))
}
