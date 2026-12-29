//! A reachable rank can still be a poor route. Before committing a long
//! production order, try stopping at a recipe unlock which offers points.
//! Compare both the training and the remaining tasks on the projected bank.
use super::*;

fn recipe_levels(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    goals: &[&serde_json::Value],
    ceiling: u32,
) -> BTreeMap<u32, BTreeSet<String>> {
    let mut levels = BTreeMap::<u32, BTreeSet<String>>::new();
    let mut consider = |id: &str,
                        cat: Option<&str>,
                        sub: Option<&str>,
                        tags: &[String],
                        inputs: &[mi2_data::ItemQty],
                        products: &[mi2_data::ChanceItemQty],
                        reqs: Vec<mi2_data::requirements::Requirement>| {
        if !goals.iter().any(|g| {
            if !matches_recipe_goal(g, id, cat, sub, tags) {
                return false;
            }
            match goal_type(g) {
                "MelvorBase:ItemStatistic" => {
                    goal_str(g, "Statistic")
                        .is_some_and(|stat| crate::skills::earns_item_statistic(stat, skill))
                        && goal_str(g, "Item").is_some_and(|item| {
                            products
                                .iter()
                                .any(|p| p.item_id == item && p.chance > 0. && p.quantity > 0)
                        })
                }
                "MelvorBase:ActionGainItemValue" => products.iter().any(|p| {
                    p.chance > 0.
                        && p.quantity > 0
                        && goal_str(g, "Item").is_none_or(|i| p.item_id == i)
                        && catalog.items.get(&p.item_id).is_some_and(|i| {
                            i.sells_for.quantity > 0
                                && goal_str(g, "Currency")
                                    .is_none_or(|c| c == i.sells_for.currency_id)
                        })
                }),
                "MelvorBase:ArtisanPreserveItem" | "MelvorBase:PreserveCookingItem" => {
                    inputs.iter().any(|input| {
                        input.quantity > 0 && goal_str(g, "Item").is_none_or(|i| input.item_id == i)
                    })
                }
                "MelvorBase:ArtisanCreateRecipe"
                | "MelvorBase:ArtisanCreateRecipeGoalCategory"
                | "MelvorBase:ArtisanCompleteStep"
                | "MelvorBase:ArtisanSkipStep"
                | "MelvorBase:CookRecipe" => true,
                _ => false,
            }
        }) {
            return;
        }
        for req in reqs {
            if let RequirementKind::Level { skill_id, level } = &req.kind
                && skill_id == skill
                && *level > profile.skill_level(skill)
                && *level <= ceiling
            {
                levels.entry(*level).or_default().insert(id.to_owned());
            }
        }
    };
    if skill == "MelvorBase:Cooking" {
        for r in catalog.cooking_recipes.values() {
            consider(
                &r.id,
                r.category.as_deref(),
                r.subcategory.as_deref(),
                &[],
                &r.ingredients.items,
                &r.products,
                catalog.effective_cooking_recipe_requirements(r),
            );
        }
    } else {
        for r in catalog
            .artisan_recipes
            .values()
            .filter(|r| r.skill_id == skill)
        {
            consider(
                &r.id,
                r.category.as_deref(),
                r.subcategory.as_deref(),
                &r.goal_categories,
                &r.ingredients.items,
                &r.products,
                catalog.effective_artisan_recipe_requirements(r),
            );
        }
    }
    levels
}

/// Reject speculative detours before re-solving the whole guild if
/// every new recipe needs an item with no currently open source. Apply
/// this to the state *after* paying for training and leveling suppliers.
pub(super) fn can_try(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    recipes: &BTreeSet<String>,
    rates: &[ActivityRate],
) -> bool {
    rates
        .iter()
        .filter(|r| recipes.contains(&r.target_id))
        .any(|r| {
            r.inputs.per_hour.iter().all(|(id, rate)| {
                *rate <= 0.
                    || !catalog.items.contains_key(id)
                    || profile.owned_pool.consumable_quantity(id) > 0
                    || catalog
                        .acquisition_index
                        .planning_sources_for_item(id, profile)
                        .iter()
                        .any(|s| {
                            s.status.is_unlocked()
                                && !matches!(
                                    s.kind,
                                    mi2_data::acquisition::SourceKind::UseBankStock
                                )
                        })
            })
        })
}

pub(super) fn uses_recipe(target: Option<&ChainTarget>, recipes: &BTreeSet<String>) -> bool {
    matches!(target, Some(ChainTarget::SkillAction(
        SkillActionTarget::Cooking { recipe_id }
        | SkillActionTarget::Artisan { recipe_id, .. }
    )) if recipes.contains(recipe_id))
}

pub(super) fn fastest<'a>(
    rates: &'a [ActivityRate],
    prices: &mut supplies::Estimator<'_>,
    xp: f64,
    limit: f64,
) -> Option<(&'a ActivityRate, f64, supplies::Bill)> {
    let eligible: Vec<(&'a ActivityRate, f64)> = rates
        .iter()
        .filter(|a| {
            a.xp_per_hr > 1e-6
                && a.is_safe_combat
                && a.thieving_advisory
                    .as_ref()
                    .is_none_or(|adv| adv.meets_threshold)
        })
        .filter_map(|a| {
            let active = if let Some(h) = a.batch_hours {
                h
            } else {
                match finite_consumables::hours_for_xp(a, xp) {
                    finite_consumables::Query::Unreachable => return None,
                    finite_consumables::Query::Value(h) => h,
                    finite_consumables::Query::NoProjection => xp / a.xp_per_hr,
                }
            };
            (active <= limit).then_some((a, active))
        })
        .collect();
    if eligible.is_empty() {
        return None;
    }

    // Tight upper bound on total hours (`active + supply_hours`). Start at `limit`
    // (anything strictly slower than `limit` is already discarded by callers or beaten
    // by the incumbent) and tighten using the fastest zero-input or lowest-active
    // candidate first so slow passive-supply losers abort early without altering
    // original-order tie-breaking.
    let mut best_total = limit;
    if let Some(&(seed_act, seed_active)) = eligible.iter().min_by(|(a, ha), (b, hb)| {
        a.inputs
            .per_hour
            .is_empty()
            .cmp(&b.inputs.per_hour.is_empty())
            .reverse()
            .then_with(|| ha.total_cmp(hb))
    }) && seed_active <= best_total
    {
        let budget = (best_total - seed_active).max(0.0) + 1e-2;
        let seed_bill = match finite_consumables::blended(seed_act, seed_active) {
            finite_consumables::Query::Unreachable => None,
            finite_consumables::Query::Value(bl) => {
                prices.quote_bounded(&bl.inputs, seed_active, budget)
            }
            finite_consumables::Query::NoProjection => {
                prices.quote_bounded(&seed_act.inputs, seed_active, budget)
            }
        };
        if let Some(bill) = seed_bill {
            let total = seed_active + bill.hours;
            if total < best_total {
                best_total = total;
            }
        }
    }

    let mut best: Option<(&'a ActivityRate, f64, supplies::Bill)> = None;
    for (a, active) in eligible {
        if active > best_total {
            continue;
        }
        let budget = (best_total - active).max(0.0) + 1e-2;
        let Some(bill) = (match finite_consumables::blended(a, active) {
            finite_consumables::Query::Unreachable => None,
            finite_consumables::Query::Value(bl) => {
                prices.quote_bounded(&bl.inputs, active, budget)
            }
            finite_consumables::Query::NoProjection => {
                prices.quote_bounded(&a.inputs, active, budget)
            }
        }) else {
            continue;
        };
        let total = active + bill.hours;
        let beats = match &best {
            None => true,
            Some((_, prev, _)) => total.total_cmp(prev).is_lt(),
        };
        if beats {
            if total < best_total {
                best_total = total;
            }
            best = Some((a, total, bill));
        }
    }
    best
}

/// Only search for methods the proposed order itself would unlock.
pub(super) fn production_ceiling(
    order: &MasteryRushTaskRow,
    xp_rate: f64,
    xp: f64,
    level: u32,
) -> Option<u32> {
    if order.estimated_hours < 1.
        || xp_rate <= 0.
        || !matches!(
            order.best_activity_target,
            Some(ChainTarget::SkillAction(
                SkillActionTarget::Cooking { .. } | SkillActionTarget::Artisan { .. }
            ))
        )
    {
        return None;
    }
    let ceiling = standard_level_from_xp(xp + order.active_hours * xp_rate, MAX_LIVE_SKILL_LEVEL);
    (ceiling > level).then_some(ceiling)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compare<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    xp: f64,
    ceiling: u32,
    tasks: &[&MasteryGuildTask],
    progress: &HashMap<&str, (f64, f64, bool)>,
    done: &HashSet<String>,
    rates: &[ActivityRate],
    make_estimator: &(impl Fn() -> supplies::Estimator<'a> + Sync),
    remaining: i64,
    mut best: f64,
    handoff: f64,
    price_tail: &(
         impl Fn(
        &BTreeSet<String>,
        &PlayerProfile,
        &HashMap<&str, (f64, f64, bool)>,
        &HashSet<String>,
        i64,
        f64,
        f64,
    ) -> Result<Option<f64>, SimError>
         + Sync
     ),
) -> Result<Option<u32>, SimError> {
    if !best.is_finite() {
        return Ok(None);
    }
    let pending = |t: &&&MasteryGuildTask| {
        !done.contains(&t.id) && !progress.get(t.id.as_str()).is_some_and(|item| item.2)
    };
    let goals: Vec<_> = tasks
        .iter()
        .filter(pending)
        .filter_map(|t| t.goal.as_ref().or(t.condition_goal.as_ref()))
        .collect();
    let levels: Vec<(u32, BTreeSet<String>)> =
        recipe_levels(catalog, profile, skill, &goals, ceiling)
            .into_iter()
            .collect();
    let eval_level = |level: u32,
                      recipes: &BTreeSet<String>,
                      bound: f64|
     -> Result<Option<(f64, f64)>, SimError> {
        let target_xp = standard_xp_for_level(level);
        let gap = target_xp - xp;
        if gap <= 0. {
            return Ok(None);
        }
        let mut prices = make_estimator();
        let Some((act, hours, bill)) =
            fastest(rates, &mut prices, gap, (bound - handoff).min(200.))
        else {
            return Ok(None);
        };
        let cost = hours + handoff;
        if cost >= bound || hours > 200. || !hours.is_finite() {
            return Ok(None);
        }
        let active = (hours - bill.hours).max(0.);
        let mut future = profile.clone();
        bill.commit(catalog, &mut future, &Default::default());
        bill.project_suppliers(&mut future, &Default::default(), skill);
        finite_consumables::advance(&mut future, skill, act, active);
        future.set_skill_progress(skill, level, target_xp);
        let bridge_actions = match finite_consumables::actions_in_hours(act, active) {
            finite_consumables::Query::Value(n) => n,
            _ => active * act.actions_per_hr,
        };
        let mut prog = progress.clone();
        credit_incidental_task_progress(
            catalog,
            tasks,
            done,
            act,
            active,
            bridge_actions,
            &mut prog,
            &mut future,
            None,
            None,
            false,
            None,
        );
        let mut completed = done.clone();
        let mut need = remaining;
        for t in tasks.iter().filter(pending) {
            if prog
                .get(t.id.as_str())
                .is_some_and(|(n, target, _)| n >= target)
                || t.condition_goal
                    .as_ref()
                    .is_some_and(|g| evaluate_condition_goal_progress(catalog, &future, g).2)
            {
                completed.insert(t.id.clone());
                need -= catalog
                    .mastery_guild_categories
                    .get(&t.category)
                    .map_or(1, |c| c.base_points);
            }
        }
        let tail = if need <= 0 {
            Some(0.)
        } else {
            price_tail(
                recipes,
                &future,
                &prog,
                &completed,
                need,
                hours,
                bound - cost,
            )?
        };
        Ok(tail.map(|t| (cost, t)))
    };

    let mut choice = None;
    // Evaluate unlock levels in parallel batches while folding in exact ascending
    // order. If an earlier level in a chunk tightens `best`, re-evaluate remaining
    // levels in that chunk against the tighter `best` for 100% bit-exact parity.
    for chunk in levels.chunks(8) {
        let chunk_best = best;
        let batch_results: Vec<Result<Option<(f64, f64)>, SimError>> = if chunk.len() == 1 {
            vec![eval_level(chunk[0].0, &chunk[0].1, chunk_best)]
        } else {
            chunk
                .par_iter()
                .map(|(level, recipes)| eval_level(*level, recipes, chunk_best))
                .collect()
        };
        for ((level, recipes), result) in chunk.iter().zip(batch_results) {
            let outcome = if best < chunk_best {
                eval_level(*level, recipes, best)?
            } else {
                result?
            };
            if let Some((cost, tail)) = outcome
                && cost + tail < best - 1e-9
            {
                choice = Some(*level);
                best = cost + tail;
            }
        }
    }
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlocks_match_guild_tags_tiers_and_preserved_ingredients() {
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let unlocks = |task: &str| {
            let t = &c.mastery_guild_tasks[task];
            recipe_levels(
                c,
                &PlayerProfile::default(),
                t.skill_id.as_deref().unwrap(),
                &[t.goal.as_ref().or(t.condition_goal.as_ref()).unwrap()],
                99,
            )
        };
        let wands = unlocks("MelvorBase:RunecraftingTask40");
        assert!(wands[&35].contains("MelvorBase:AirBattlewand"));
        let steel = unlocks("MelvorBase:SmithingTask20");
        assert!(steel[&25].contains("MelvorBase:SteelDagger"));
        assert!(
            !steel
                .values()
                .flatten()
                .any(|s| s.ends_with("AdamantDagger"))
        );
        let preserve = unlocks("MelvorBase:SmithingTask37");
        assert!(preserve[&45].contains("MelvorBase:AdamantDagger"));
        assert!(!preserve[&45].contains("MelvorBase:AdamantiteBar"));

        let gear = unlocks("MelvorBase:RunecraftingTask30");
        assert!(gear[&3].contains("MelvorBase:BasicWizardBoots"));

        // Production guilds also use ItemStatistic condition goals.
        let oak_bow = unlocks("MelvorBase:FletchingTask4");
        assert!(oak_bow[&15].contains("MelvorBase:OakBow"));
        let water_rune = unlocks("MelvorBase:RunecraftingTask6");
        assert!(water_rune[&5].contains("MelvorBase:WaterRune"));
        let sapphire = unlocks("MelvorBase:CraftingTask4");
        assert!(sapphire[&32].contains("MelvorBase:Sapphire"));
        // Level-1 AirRune is already unlocked at Lv 1, so no bridge level is needed.
        assert!(unlocks("MelvorBase:RunecraftingTask4").is_empty());
        let wrong_stat = serde_json::json!({
            "Type": "MelvorBase:ItemStatistic",
            "Data": {
                "Statistic": "MelvorBase:WoodcuttingItemGained",
                "Item": "MelvorBase:OakBow",
                "Value": 10
            }
        });
        assert!(
            recipe_levels(
                c,
                &PlayerProfile::default(),
                "MelvorBase:Fletching",
                &[&wrong_stat],
                99
            )
            .is_empty()
        );
        // Combination rune recipes have a rank gate, and their guild
        // tasks are absent from the skill's active task list in this build.
        assert!(
            !c.mastery_guild_tasks
                .contains_key("MelvorBase:RunecraftingTask26")
        );
        let goal = serde_json::json!({
            "Type":"MelvorBase:ArtisanCreateRecipe",
            "Data":{"Category":"MelvorBase:CombinationRunes"}
        });
        assert!(
            recipe_levels(
                c,
                &PlayerProfile::default(),
                "MelvorBase:Runecrafting",
                &[&goal],
                99
            )
            .is_empty()
        );
    }
}
