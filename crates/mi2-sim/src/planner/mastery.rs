//! Use the guild solver to select compatible activities. Replay the counters
//! together, since completing an easy task need not interrupt a longer one.
pub(super) mod fight;
pub(super) mod passive;
pub(super) mod support;
use super::*;
use crate::mastery::{MasteryRushRequest, MasteryRushTaskRow, plan_mastery_with_handoff_cost};
use crate::skills::StopCondition;
use mi2_data::requirements::{RequirementKind, evaluate_requirements};

/// Record `mastery_guild_bonuses` IDs for any ranks on `skill` that `profile` already
/// owns (e.g. legacy profiles with `mastery_guild_ranks` populated without bonus IDs)
/// without double-awarding their one-time item or currency rewards.
pub(super) fn backfill_owned_mastery_guild_bonuses(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    skill: &str,
) {
    for bonus in catalog.mastery_guild_bonuses.values() {
        if bonus.requirements.iter().any(|r| {
            matches!(
                &r.kind,
                RequirementKind::MasteryGuildRank { skill_id, .. } if skill_id == skill
            )
        }) && evaluate_requirements(&bonus.requirements, profile, catalog).is_unlocked()
        {
            profile.mastery_guild_bonuses.insert(bonus.id.clone());
        }
    }
}

#[derive(Clone)]
pub(super) struct Task {
    pub(super) skill: String,
    label: String,
    pub(super) rows: Vec<MasteryRushTaskRow>,
    milestone: Option<Milestone>,
    combat: Option<Box<fight::Order>>,
}
fn step_goals(skill: &str, rows: &[MasteryRushTaskRow]) -> Option<ledger::MasteryStep> {
    if rows.is_empty() || rows.iter().any(|r| r.category_id == "LevelBridge") {
        return None;
    }
    Some(ledger::MasteryStep {
        skill_id: skill.into(),
        task_ids: rows.iter().map(|r| r.task_id.clone()).collect(),
        bundle_titles: if rows.len() > 1 {
            rows.iter().map(|r| r.title.clone()).collect()
        } else {
            Vec::new()
        },
    })
}

#[derive(Clone)]
struct Milestone {
    ranks: Vec<String>,
    required: i64,
    // Immutable targets only. Even pre-route preparation can earn different
    // tasks in different trials, so no pilot completion belongs in this table.
    tasks: std::sync::Arc<[(String, f64, i64)]>,
}

fn mastery_slot_skill<'a>(catalog: &GameCatalog, skill: &'a str) -> &'a str {
    if catalog.skills.get(skill).is_some_and(|s| s.is_combat) {
        "MelvorBase:Combat"
    } else {
        skill
    }
}

fn row_base_loadout(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    target: Option<&ChainTarget>,
) -> SkillLoadout {
    match target {
        Some(ChainTarget::Combat(
            CombatTarget::EnemyInArea { enemy_id, .. } | CombatTarget::Enemy(enemy_id),
        )) => profile.loadout_for_enemy(enemy_id),
        Some(ChainTarget::Combat(_)) => profile.loadout_for_skill("MelvorBase:Combat"),
        Some(ChainTarget::SkillAction(sa)) => profile.loadout_for_skill(sa.skill_id()),
        Some(ChainTarget::Passive(pt)) => profile.loadout_for_skill(pt.skill_id()),
        _ => profile.loadout_for_skill(mastery_slot_skill(catalog, skill)),
    }
}

/// Prevent `plan_mastery_with_handoff_cost` from pricing unbudgeted Herblore
/// potion brews when called from the Goal Planner. Legitimate `SelfSustain`
/// potions already equipped on `profile` remain funded, while optional paid
/// potion upgrades are discovered, full-stack sized, and budget-checked by
/// `planner::search`.
pub(in crate::planner) fn mastery_probes_for_profile<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    base: &'a crate::chain::probes::ProbeBook,
) -> std::borrow::Cow<'a, crate::chain::probes::ProbeBook> {
    use mi2_data::profile::DepletionMode;
    if skill == "MelvorBase:Herblore" || catalog.herblore_recipes.is_empty() {
        return std::borrow::Cow::Borrowed(base);
    }
    let slot_skill = mastery_slot_skill(catalog, skill);
    let mut sustained: BTreeSet<String> = BTreeSet::new();
    let mut collect_sustained = |lo: &SkillLoadout| {
        if let Some(p) = lo
            .potion
            .as_ref()
            .filter(|p| p.enabled && p.depletion_mode == DepletionMode::SelfSustain)
        {
            sustained.insert(p.item_id.clone());
        }
    };
    collect_sustained(&profile.loadout_for_skill(slot_skill));
    if slot_skill == "MelvorBase:Combat" {
        for lo in profile.slayer_preferences.enemy_loadouts.values() {
            collect_sustained(lo);
        }
    }
    let mut avoid = Vec::new();
    for (id, recipe) in &catalog.herblore_recipes {
        if recipe.products.is_empty() {
            continue;
        }
        let all_unauthorized_potions = recipe.products.iter().all(|prod| {
            !sustained.contains(prod.item_id.as_str())
                && catalog
                    .items
                    .get(&prod.item_id)
                    .and_then(|item| item.capabilities.toolbelt.as_ref())
                    .is_some_and(|tool| {
                        catalog.toolbelt_slots.iter().any(|(sid, slot)| {
                            (slot.fits_type == tool.fits_in_slot || sid == &tool.fits_in_slot)
                                && (sid.contains("Potion") || slot.fits_type.contains("Potion"))
                        })
                    })
        });
        if !all_unauthorized_potions {
            continue;
        }
        let needed_as_ingredient = recipe.products.iter().any(|prod| {
            let pid = &prod.item_id;
            catalog
                .artisan_recipes
                .values()
                .any(|r| r.ingredients.items.iter().any(|i| &i.item_id == pid))
                || catalog
                    .cooking_recipes
                    .values()
                    .any(|r| r.ingredients.items.iter().any(|i| &i.item_id == pid))
                || catalog
                    .firemaking_recipes
                    .values()
                    .any(|r| r.ingredients.items.iter().any(|i| &i.item_id == pid))
                || catalog.farming_recipes.values().any(|r| {
                    r.ingredients.items.iter().any(|i| &i.item_id == pid)
                        || r.automation_costs.items.iter().any(|i| &i.item_id == pid)
                })
                || catalog.ranching_animals.values().any(|a| {
                    a.eats.iter().any(|i| &i.item_id == pid)
                        || a.purchase_costs.items.iter().any(|i| &i.item_id == pid)
                        || a.treats.iter().any(|t| &t.item_id == pid)
                })
                || catalog
                    .shop_purchases
                    .values()
                    .any(|sp| sp.costs.items.iter().any(|i| &i.item_id == pid))
                || catalog.agility_obstacles.values().any(|obs| {
                    obs.shortcut_costs
                        .as_ref()
                        .is_some_and(|c| c.items.iter().any(|i| &i.item_id == pid))
                })
        });
        if !needed_as_ingredient {
            let src = format!("recipe:MelvorBase:Herblore:{id}");
            if !base.avoided_sources.contains(&src) {
                avoid.push(src);
            }
        }
    }
    if avoid.is_empty() {
        return std::borrow::Cow::Borrowed(base);
    }
    let mut probes = base.clone();
    probes.avoided_sources.extend(avoid);
    std::borrow::Cow::Owned(probes)
}

fn is_potion_toolbelt_slot(catalog: &GameCatalog, slot_id: &str) -> bool {
    catalog
        .toolbelt_slots
        .get(slot_id)
        .is_some_and(|slot| slot_id.contains("Potion") || slot.fits_type.contains("Potion"))
}

fn restore_profile_potion(
    catalog: &GameCatalog,
    base: &SkillLoadout,
    setup: &mut SkillLoadout,
    label: Option<&mut String>,
) {
    let toolbelt_potion_changed =
        setup
            .toolbelt
            .iter()
            .chain(base.toolbelt.iter())
            .any(|(slot_id, _)| {
                is_potion_toolbelt_slot(catalog, slot_id)
                    && setup.toolbelt.get(slot_id) != base.toolbelt.get(slot_id)
            });
    if setup.potion == base.potion && !toolbelt_potion_changed {
        return;
    }
    let setup_potion_id = setup
        .potion
        .as_ref()
        .filter(|p| p.enabled)
        .map(|p| p.item_id.as_str());
    if let Some(name) = label {
        if let Some(sp_id) = setup_potion_id {
            if let Some(item) = catalog.items.get(sp_id) {
                let tag = format!(" · {}", item.display_name);
                if let Some(stripped) = name.strip_suffix(&tag) {
                    *name = stripped.to_owned();
                } else if name.contains(&tag) {
                    *name = name.replace(&tag, "");
                }
            }
        } else if let Some(stripped) = name.strip_suffix(" · no potion") {
            *name = stripped.to_owned();
        } else if name.contains(" · no potion") {
            *name = name.replace(" · no potion", "");
        }
    }
    crate::optimizer::strip_toolbelt_potion_slots(catalog, setup);
    for (slot_id, item_id) in &base.toolbelt {
        if is_potion_toolbelt_slot(catalog, slot_id) {
            setup.toolbelt.insert(slot_id.clone(), item_id.clone());
        }
    }
    setup.potion = base.potion.clone();
}

/// Reconcile any synthetic potion override returned by `mastery.rs` back to
/// `profile`'s configured potion slot while preserving non-potion choices
/// (owned combat gear/stance, hunting traps/bait).
pub(in crate::planner) fn reconcile_row_potion(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    row: &mut MasteryRushTaskRow,
) {
    if let Some(setup) = &mut row.supply_bill.setup {
        let base = row_base_loadout(catalog, profile, skill, row.best_activity_target.as_ref());
        restore_profile_potion(catalog, &base, setup, row.best_activity_name.as_mut());
        if *setup == base {
            row.supply_bill.setup = None;
        }
    }
    if let Some(work) = &mut row.supply_bill.training
        && work.legs.iter().any(|leg| leg.setup.is_some())
    {
        for leg in &mut std::sync::Arc::make_mut(work).legs {
            if let Some(setup) = &mut leg.setup {
                let base = profile.loadout_for_skill(leg.target.skill_id());
                restore_profile_potion(catalog, &base, setup, Some(&mut leg.label));
                if *setup == base {
                    leg.setup = None;
                }
            }
        }
    }
}

fn condition<'a>(catalog: &'a GameCatalog, id: &str) -> Option<&'a serde_json::Value> {
    catalog.mastery_guild_tasks.get(id)?.condition_goal.as_ref()
}

fn is_item_goal(catalog: &GameCatalog, row: &MasteryRushTaskRow) -> bool {
    condition(catalog, &row.task_id).is_some_and(|c| c["Type"] == "MelvorBase:ItemStatistic")
}

#[derive(Clone, Default)]
pub(super) enum IngredientPolicy {
    #[default]
    Direct,
    Observe(std::sync::Arc<std::sync::atomic::AtomicBool>),
    Reprice,
}

// The same recipe can advance both the ingredient order and the active
// goal. Forecast their joint demand, then pay and recalibrate on actual gains.
#[derive(Clone)]
enum IngredientGoal {
    Level(u32),
    ItemValue { task: String, target: u64 },
}

#[derive(Clone)]
pub(super) struct IngredientOrder {
    skill: String,
    goal: IngredientGoal,
    item: String,
    active_per_item: f64,
    prep_per_item: f64,
}

impl IngredientOrder {
    fn from_bill(skill: &str, level: u32, bill: &crate::mastery::supplies::Bill) -> Option<Self> {
        let step = bill.direct_ingredient(skill)?;
        let active = bill.bridge_xp_per_input;
        let prep = bill.supplier_xp_for(skill) / step.qty_to_produce as f64;
        if active <= 0. || !active.is_finite() || prep <= 0. || !prep.is_finite() {
            return None;
        }
        Some(Self {
            skill: skill.into(),
            goal: IngredientGoal::Level(level),
            item: step.item_id.clone(),
            active_per_item: active,
            prep_per_item: prep,
        })
    }

    fn for_value(catalog: &GameCatalog, skill: &str, row: &MasteryRushTaskRow) -> Option<Self> {
        let goal = catalog
            .mastery_guild_tasks
            .get(&row.task_id)?
            .goal
            .as_ref()?;
        let data = &goal["Data"];
        if goal["Type"] != "MelvorBase:ActionGainItemValue"
            || data["Component"]["Entity"] != skill
            || !data["Item"].is_null()
            || !data["Conditions"].is_null()
        {
            return None;
        }
        let ChainTarget::SkillAction(SkillActionTarget::Artisan {
            recipe_id,
            alternative_reward_mode_id: None,
            ..
        }) = row.best_activity_target.as_ref()?
        else {
            return None;
        };
        let recipe = catalog.artisan_recipes.get(recipe_id)?;
        let step = row.supply_bill.direct_ingredient(skill)?;
        let cost = recipe
            .ingredients
            .items
            .iter()
            .find(|c| c.item_id == step.item_id && c.quantity > 0)?;
        let [product] = recipe.products.as_slice() else {
            return None;
        };
        if product.chance < 1. || product.quantity <= 0 {
            return None;
        }
        let price = |id: &str| {
            let p = &catalog.items.get(id)?.sells_for;
            (data["Currency"] == p.currency_id && p.quantity > 0).then_some(p.quantity as f64)
        };
        Some(Self {
            skill: skill.into(),
            goal: IngredientGoal::ItemValue {
                task: row.task_id.clone(),
                target: row.target_progress.ceil() as u64,
            },
            item: step.item_id.clone(),
            active_per_item: price(&product.item_id)? * product.quantity as f64
                / cost.quantity as f64,
            prep_per_item: price(&step.item_id)?,
        })
    }

    fn quantity(&self, catalog: &GameCatalog, profile: &PlayerProfile) -> u64 {
        let gap = match &self.goal {
            IngredientGoal::Level(level) => level_gap(profile, &self.skill, *level),
            IngredientGoal::ItemValue { task, target } => {
                supplies::remaining_task(catalog, profile, &self.skill, task, *target) as f64
            }
        };
        let have = profile.owned_pool.consumable_quantity(&self.item);
        let remaining = gap - have as f64 * self.active_per_item;
        // Banked units earn only assembly credit. Allow for floating-point
        // rate conversion at an exact integer boundary, then round once.
        let units = remaining / (self.active_per_item + self.prep_per_item);
        let buy = (units - 8. * f64::EPSILON * units.abs()).ceil() as u64;
        have.saturating_add(buy)
    }

    pub(super) fn prepare(&self, ctx: &Context<'_>, path: &mut Path, seed: u64) -> Result<()> {
        let profile = &path.ledger.profile;
        let qty = self.quantity(ctx.catalog(), profile);
        if qty > profile.owned_pool.consumable_quantity(&self.item) {
            ctx.procure(path, &Stock::from([(self.item.clone(), qty)]), seed)?;
        }
        Ok(())
    }
}

// Test all gates of the prospective recipe at the proposed skill level.
fn ingredient_checkpoint(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    row: &MasteryRushTaskRow,
) -> Option<MasteryRushTaskRow> {
    let current = profile.skill_level(skill);
    let target = row.target_progress as u32;
    if row.category_id != "LevelBridge"
        || IngredientOrder::from_bill(skill, target, &row.supply_bill).is_none()
    {
        return None;
    }
    let mut next = target;
    let mut trained = profile.clone();
    for recipe in catalog
        .artisan_recipes
        .values()
        .filter(|r| r.skill_id == skill)
    {
        let reqs = catalog.effective_artisan_recipe_requirements(recipe);
        let Some(level) = reqs
            .iter()
            .filter_map(|r| match &r.kind {
                RequirementKind::Level { skill_id, level } if skill_id == skill => Some(*level),
                _ => None,
            })
            .max()
            .filter(|&n| current < n && n < next)
        else {
            continue;
        };
        trained.set_skill_level(skill, level);
        if evaluate_requirements(&reqs, &trained, catalog).is_unlocked() {
            next = level;
        }
    }
    if next == target {
        return None;
    }
    let mut bridge = row.clone();
    bridge.target_progress = next as f64;
    bridge.remaining_progress = (next - current) as f64;
    bridge.level_after_step = Some(next);
    bridge.title = format!("Train {} to Level {next}", short(skill));
    Some(bridge)
}

fn level_gap(profile: &PlayerProfile, skill: &str, level: u32) -> f64 {
    use crate::skills::standard_xp_for_level;
    let xp = profile
        .skills
        .get(skill)
        .map_or(0., |s| s.xp)
        .max(standard_xp_for_level(profile.skill_level(skill)));
    (standard_xp_for_level(level) - xp).max(0.)
}

// Preparing ingredients can itself train the requested skill. Split a
// long level order before paying for all of it, then calibrate the rest
// from actual XP and leftovers. This estimate never awards XP or changes
// the final target. The first batch still stops at a real level.
fn preparation_checkpoint(current: u32, xp: f64, level: u32, prep_xp: f64) -> Option<u32> {
    use crate::skills::{standard_level_from_xp, standard_xp_for_level};
    if !prep_xp.is_finite() || prep_xp <= 0. || current.saturating_add(1) >= level {
        return None;
    }
    let xp = xp.max(standard_xp_for_level(current));
    let gap = standard_xp_for_level(level) - xp;
    if gap <= 0. {
        return None;
    }
    // If all inputs were made from scratch, the active share of the
    // missing XP would be gap / (gap + prep_xp).
    let first = standard_level_from_xp(xp + gap * (gap / (gap + prep_xp)), level);
    (first > current && first < level).then_some(first)
}

// Long combat orders can pass an earlier level task, a new Slayer
// master, and multiple gear unlocks. Pay up to the next milestone first,
// then reprice the remaining guild points with the actual loot and XP.
fn combat_checkpoint(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    row: &MasteryRushTaskRow,
) -> Option<MasteryRushTaskRow> {
    if !matches!(row.best_activity_target, Some(ChainTarget::Combat(_)))
        || row.supply_bill.training.is_some()
    {
        return None;
    }
    let is_level = |goal: &serde_json::Value| {
        goal["Type"] == "MelvorBase:Level" && goal["Data"]["Component"]["Entity"] == skill
    };
    if row.category_id != "LevelBridge" && !condition(catalog, &row.task_id).is_some_and(is_level) {
        return None;
    }
    let current = profile.skill_level(skill);
    let level = row.target_progress as u32;
    if current.saturating_add(1) >= level {
        return None;
    }
    let guild = catalog
        .mastery_guild_tasks
        .values()
        .filter(|t| t.skill_id.as_deref() == Some(skill))
        .filter_map(|t| t.condition_goal.as_ref())
        .filter(|g| is_level(g))
        .filter_map(|g| g["Data"]["Level"].as_u64().map(|v| v as u32))
        .filter(|&v| v > current && v < level)
        .min();
    let master = (skill == "MelvorBase:Slayer")
        .then(|| crate::mastery::find_next_skill_unlock_level(catalog, skill, current))
        .flatten();
    let target = guild
        .into_iter()
        .chain(master)
        .filter(|&n| n < level)
        .min()?;
    let xp = profile
        .skills
        .get(skill)
        .map_or(0., |s| s.xp)
        .max(crate::skills::standard_xp_for_level(current));
    let portion = ((crate::skills::standard_xp_for_level(target) - xp)
        / (crate::skills::standard_xp_for_level(level) - xp))
        .clamp(0., 1.);
    if !portion.is_finite() || portion <= 0. {
        return None;
    }
    let mut bridge = row.clone();
    bridge.category_id = "LevelBridge".into();
    bridge.target_progress = target as f64;
    bridge.remaining_progress = (target - current) as f64;
    bridge.points = 0;
    bridge.title = format!("Train {} to Level {target}", short(skill));
    bridge.supply_bill.active_hours *= portion;
    bridge.incremental_hours *= portion;
    bridge.estimated_hours *= portion;
    for count in bridge.supply_bill.needs.values_mut() {
        *count = (*count as f64 * portion).ceil() as u64;
    }
    Some(bridge)
}

pub(in crate::planner) fn bundle_end(
    catalog: &GameCatalog,
    rows: &[MasteryRushTaskRow],
    start: usize,
) -> usize {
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
                ) >= target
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
pub(super) fn inherit_progress(catalog: &GameCatalog, profile: &mut PlayerProfile, skill: &str) {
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
    fn new(catalog: &GameCatalog, profile: &PlayerProfile, skill: &str) -> Self {
        let tasks = catalog
            .mastery_guild_tasks
            .values()
            .filter(|t| t.skill_id.as_deref() == Some(skill))
            .map(|t| {
                let target = t
                    .goal
                    .as_ref()
                    .and_then(crate::mastery::goal_max_progress)
                    .or_else(|| {
                        t.condition_goal.as_ref().map(|cond| {
                            crate::mastery::evaluate_condition_goal_progress(catalog, profile, cond)
                                .1
                        })
                    })
                    .unwrap_or(1.);
                let points = catalog
                    .mastery_guild_categories
                    .get(&t.category)
                    .map_or(1, |c| c.base_points);
                (t.id.clone(), target, points)
            })
            .collect();
        Self {
            ranks: vec![],
            required: 0,
            tasks,
        }
    }

    fn points(&self, catalog: &GameCatalog, profile: &PlayerProfile, skill: &str) -> i64 {
        self.tasks
            .iter()
            .filter(|(id, target, _)| achieved(catalog, profile, skill, id, *target))
            .map(|(_, _, pts)| pts)
            .sum()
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
        let catalog = self.catalog();
        let mut milestone = Milestone::new(catalog, &p.ledger.profile, skill);
        let total: i64 = milestone.tasks.iter().map(|(_, _, points)| points).sum();
        if total == 0 {
            return Err(invalid("No tasks found for this promotion"));
        }
        milestone.required =
            (total as f64 * catalog.mastery_guild_ranks[rank].point_percent_required).ceil() as i64;
        milestone.ranks.push(rank.into());
        self.task(
            p,
            &Task {
                skill: skill.into(),
                label: String::new(),
                rows: vec![],
                combat: None,
                milestone: Some(milestone),
            },
            seed,
        )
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
        let mut batch = supplies::Batch {
            target: target.clone(),
            setup,
            stop: StopCondition::Actions(actions),
            label: t.label.clone(),
            buffer: None,
            item_statistic: None,
            mastery: step_goals(&t.skill, &t.rows),
            guard_hours: Some(guard),
        };
        batch.calibrate(self, profile)?;
        self.skill(p, &batch, seed)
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
        if !t.rows.is_empty()
            && let Some(status) =
                crate::mastery::locked_skill(self.catalog(), &p.ledger.profile, &t.skill)
        {
            return Err(invalid(search::reason(&status)));
        }
        inherit_progress(self.catalog(), &mut p.ledger.profile, &t.skill);
        if let Some(row) = t.rows.first()
            && let Some(work) = &row.supply_bill.training
        {
            self.finish_training(p, t, row, work, seed)?;
        } else if let Some(ChainTarget::Combat(target)) = t.execution() {
            self.fight_task(p, t, &target, seed)?;
        } else if matches!(t.execution(), Some(ChainTarget::Passive(_))) {
            self.passive_task(p, t, seed)?;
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
                // This was earned incidentally on the pilot seed. Never invent
                // a drop or an XP gain. The rank check prices any real deficit.
                if row.best_activity_target.is_none()
                    && row.supply_bill.training.is_none()
                    && row.remaining_progress <= 0.
                    && row.incremental_hours == 0.
                {
                    continue;
                }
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
        // Recovery may already have issued the rewards and recorded the phase.
        if milestone
            .ranks
            .iter()
            .all(|id| profile.has_mastery_guild_rank(&t.skill, id))
        {
            return Ok(());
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
        backfill_owned_mastery_guild_bonuses(self.catalog(), profile, &t.skill);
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
    // A validation seed can miss the pilot's incidental points, or gain
    // different ones. Only recover at a real rank checkpoint and only from
    // paid state. Never retry deaths, failed orders or the same unlucky draw.
    pub(super) fn cover_guild_point_gap(
        &self,
        path: &mut Path,
        task: &Task,
        seed: u64,
    ) -> Result<()> {
        let Goal::Mastery {
            min_thieving_success_chance,
            ..
        } = &self.req.goal
        else {
            return Ok(());
        };
        let Some(m) = &task.milestone else {
            return Ok(());
        };
        let Some(rank) = m.ranks.last() else {
            return Ok(());
        };
        inherit_progress(self.catalog(), &mut path.ledger.profile, &task.skill);
        if m.points(self.catalog(), &path.ledger.profile, &task.skill) >= m.required {
            return Ok(());
        }
        // An adaptive purchase cannot be counted as an upfront bulk order.
        // The non-bulk candidate is validated independently.
        if path.bulk_prep.is_some() {
            return Err(invalid("Bulk order did not earn the required guild points"));
        }
        let before = path.ledger.steps.len();
        let mut next = self.mastery_path_seeded(
            path.clone(),
            &task.skill,
            Some(rank),
            *min_thieving_success_chance,
            0.,
            Some(seed),
        )?;
        if next.ledger.steps.len() > before {
            next.conditions.insert(format!(
                "If short of {}, replan from remaining tasks. The estimate includes extra work and supplies when needed.",
                self.catalog().mastery_guild_ranks[rank].display_name
            ));
        }
        *path = next;
        Ok(())
    }

    pub(super) fn mastery_path(
        &self,
        path: Path,
        skill: &str,
        rank: Option<&str>,
        threshold: Option<f64>,
        handoff_cost: f64,
    ) -> Result<Path> {
        self.mastery_path_seeded(path, skill, rank, threshold, handoff_cost, None)
    }

    pub(super) fn mastery_path_seeded(
        &self,
        mut path: Path,
        skill: &str,
        rank: Option<&str>,
        threshold: Option<f64>,
        handoff_cost: f64,
        recovery_seed: Option<u64>,
    ) -> Result<Path> {
        let base = recovery_seed.unwrap_or(SEED);
        let run_batch = |path: &mut Path, mut op: Op| -> Result<()> {
            // An uncalibrated pilot can die or run out of traps before the
            // proposed route even reaches validation. Use the same independent
            // order sizing as an adaptive replay for these variable demands.
            if let Op::Skill(b) = &mut op
                && !b.done(self.catalog(), &path.ledger.profile)
                && (recovery_seed.is_some()
                    || matches!(
                        b.target,
                        crate::skills::SkillActionTarget::Hunting { .. }
                            | crate::skills::SkillActionTarget::Thieving { .. }
                            | crate::skills::SkillActionTarget::Agility { .. }
                    ))
            {
                b.calibrate(self, &path.ledger.profile)?;
            }
            self.advance(path, &op, base.wrapping_add(path.ops.len() as u64))
        };
        // Prerequisite searches choose a fixed sequence on their pilot.
        // The validation path must pay it from its own current state and RNG.
        let pay_prerequisite = |path: &Path, pilot: Path| -> Result<Path> {
            if recovery_seed.is_some() {
                search::run_ops(self, path, &pilot.ops[path.ops.len()..], base)
            } else {
                Ok(pilot)
            }
        };
        // An optional pilot can exceed the budget on a different yield.
        // Keep the untouched prefix, retire further purchases for this rank,
        // and never replace a failed combat roll, cancellation or bad schedule.
        let pay_optional = |path: &mut Path, pilot: Path| -> Result<bool> {
            match pay_prerequisite(path, pilot) {
                Ok(paid) => {
                    *path = paid;
                    Ok(true)
                }
                Err(SimError::InvalidTarget(_)) => {
                    path.rank_budget = Default::default();
                    Ok(false)
                }
                Err(e) => Err(e),
            }
        };
        // Repeat initialization on every validation seed, including the
        // progress from any earlier training and procurement.
        let init = Op::Task(Box::new(Task {
            skill: skill.into(),
            label: String::new(),
            rows: vec![],
            milestone: None,
            combat: None,
        }));
        self.advance(&mut path, &init, base)?;
        let mut wanted = rank.map(str::to_owned);
        // The guide can still schedule the earlier ranks. Do not simulate
        // thousands of hours for a promotion that requires an unowned pet.
        let progress = crate::mastery::guild_progress(self.catalog(), &path.ledger.profile, skill);
        if let Some(goal) = progress.raw_ranks.iter().find(|r| {
            rank.is_none_or(|id| r.id == id)
                && !crate::mastery::owns_rank(self.catalog(), &path.ledger.profile, skill, &r.id)
                && crate::mastery::rank_points(progress.total_points, r) > progress.earned_points
        }) {
            let required = crate::mastery::rank_points(progress.total_points, goal);
            if let Some(pet) = progress
                .pending_pets
                .iter()
                .find(|p| required > progress.total_points - p.points)
            {
                return Err(invalid(format!(
                    "{} requires {}. Without this pet you can earn at most {} of {required} required points. Replan after it unlocks.",
                    goal.display_name,
                    pet.pet_name,
                    progress.total_points - pet.points,
                )));
            }
        }
        let mut baseline = None;
        let mut supply_unlocks = 0;
        let mut support_checks = support::Checks::default();
        let mut check_ingredient_unlock =
            !matches!(self.plans.ingredient_policy, IngredientPolicy::Direct);
        let mut fight_count = 0;
        // A replay can diverge from the rate projection after each funded
        // task. Each extra restart below completes at least one new task.
        let tasks = progress.tasks.len();
        let setup_steps = path.rank_budget.count;
        let plot_restarts = self.catalog().farming_plots.len();
        let ingredient_restart = usize::from(check_ingredient_unlock);
        for _ in 0..=self.catalog().mastery_guild_ranks.len()
            + tasks
            + 3
            + setup_steps
            + plot_restarts
            + ingredient_restart
        {
            self.check()?;
            let mastery_probes = mastery_probes_for_profile(
                self.catalog(),
                &path.ledger.profile,
                skill,
                &self.plans.probes,
            );
            let mut report = plan_mastery_with_handoff_cost(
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
                mastery_probes.as_ref(),
                &path.ledger.ranching,
                path.ready(),
            )?;
            for row in &mut report.recommended_steps {
                reconcile_row_potion(self.catalog(), &path.ledger.profile, skill, row);
            }
            let goal = report
                .target_rank
                .as_ref()
                .ok_or_else(|| invalid("No guild rank for this skill"))?;
            if wanted.as_ref().is_some_and(|id| id != &goal.id) {
                return Err(invalid("Guild rank does not belong to this skill"));
            }
            wanted = Some(goal.id.clone());
            if crate::mastery::owns_rank(self.catalog(), &path.ledger.profile, skill, &goal.id) {
                return Ok(path);
            }
            if goal.unlocked || report.points_needed == 0 {
                let mut milestone = Milestone::new(self.catalog(), &path.ledger.profile, skill);
                milestone.required = goal.required_points;
                for rank in report.all_ranks.iter().filter(|r| {
                    !crate::mastery::owns_rank(self.catalog(), &path.ledger.profile, skill, &r.id)
                        && r.point_percent_required <= goal.point_percent_required + 1e-9
                }) {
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
                    let seed = base.wrapping_add(path.ops.len() as u64);
                    self.advance(&mut path, &op, seed)?;
                }
                return Ok(path);
            }
            let (initial_points, mut milestone) = baseline
                .get_or_insert_with(|| {
                    (
                        report.earned_points,
                        Milestone::new(self.catalog(), &path.ledger.profile, skill),
                    )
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
                    path = pay_prerequisite(&path, trained)?;
                    supply_unlocks += 1;
                    continue;
                }
                if skill == "MelvorBase:Ranching"
                    && let Some(opened) = self.open_guild_pen(&path, &report.all_tasks)?
                {
                    path = pay_prerequisite(&path, opened)?;
                    continue;
                }
                if let Some(opened) = self.unlock_guild_activity(&path, skill, &report.all_tasks)? {
                    path = pay_prerequisite(&path, opened)?;
                    continue;
                }
                let gained = (report.earned_points - initial_points).max(0);
                let initial = (goal.required_points - initial_points).max(0);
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
            if path.can_expand_rank()
                && let Some(expanded) = support::choose(self, &path, &report, &mut support_checks)?
                && pay_optional(&mut path, expanded)?
            {
                continue;
            }
            let quote_start = path.ops.len();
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
            // Compare completed tasks on both sides. A saved rank can put
            // the displayed points ahead of the counters available for replay.
            let confirmed_before = milestone.points(self.catalog(), &path.ledger.profile, skill);
            let mut earned_in_replay = false;
            while start < rows.len() {
                self.check()?;
                if self
                    .plans
                    .pilot_cap
                    .is_some_and(|limit| path.cost() > limit + 1e-8)
                {
                    return Err(invalid("Comparison already exceeds the completed route"));
                }
                let row = &rows[start];
                let combat_levels =
                    matches!(row.best_activity_target, Some(ChainTarget::Combat(_))).then(|| {
                        (
                            path.ledger.profile.skill_level(skill),
                            path.ledger.profile.skill_level("MelvorBase:Hitpoints"),
                        )
                    });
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
                if start > 0 && path.can_expand_rank() {
                    let plot_ids = guide::access::rank_plot_candidates(
                        self,
                        &path,
                        quote_start,
                        &rows[start..],
                    );
                    if support_checks.has_unchecked_plot(
                        self.catalog(),
                        &path.ledger.profile,
                        skill,
                        &plot_ids,
                    ) {
                        // A newly unlocked or newly affordable plot should be
                        // priced by `support::choose` via a full mastery replan.
                        restart = true;
                        break;
                    }
                }
                // A forecast may cross a potion-production gate by a small
                // margin. Replan from the actual payout before the next tier.
                if start > 0
                    && let Some(ChainTarget::SkillAction(
                        crate::skills::SkillActionTarget::Herblore { recipe_id },
                    )) = &row.best_activity_target
                    && let Some(recipe) = self.catalog().herblore_recipes.get(recipe_id)
                    && !evaluate_requirements(
                        &self
                            .catalog()
                            .effective_herblore_recipe_requirements(recipe),
                        &path.ledger.profile,
                        self.catalog(),
                    )
                    .is_unlocked()
                {
                    restart = true;
                    break;
                }
                let end = bundle_end(self.catalog(), &rows, start);
                let bridge = combat_checkpoint(self.catalog(), &path.ledger.profile, skill, row)
                    .or_else(|| {
                        if !check_ingredient_unlock {
                            return None;
                        }
                        let checkpoint = ingredient_checkpoint(
                            self.catalog(),
                            &path.ledger.profile,
                            skill,
                            row,
                        )?;
                        check_ingredient_unlock = false;
                        if let IngredientPolicy::Observe(seen) = &self.plans.ingredient_policy {
                            seen.store(true, std::sync::atomic::Ordering::Relaxed);
                            return None;
                        }
                        Some(checkpoint)
                    });
                let row = bridge.as_ref().unwrap_or(row);
                let bundle = match &bridge {
                    Some(checkpoint) => std::slice::from_ref(checkpoint),
                    None => &rows[start..end],
                };
                let expected_suppliers = (end < rows.len()
                    && support::uses_suppliers(self.catalog(), skill))
                .then(|| {
                    crate::mastery::supplies::Bill::expected_supplier_levels(
                        self.catalog(),
                        &path.ledger.profile,
                        skill,
                        bundle.iter().map(|row| &row.supply_bill),
                    )
                });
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
                            item_statistic: matches!(
                                (&leg.target, &leg.stop),
                                (
                                    crate::skills::SkillActionTarget::Herblore { .. },
                                    StopCondition::TargetItemQty { .. }
                                )
                            )
                            .then(|| "MelvorBase:HerbloreItemGained".into()),
                            mastery: step_goals(skill, bundle),
                            guard_hours: Some((leg.hours * 12.).clamp(8., 10_000.)),
                        }));
                        run_batch(&mut path, op)?;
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
                        let batch = supplies::Batch {
                            target: target.clone(),
                            setup,
                            stop: stop.clone(),
                            label: label.clone(),
                            buffer: None,
                            item_statistic: item_goal
                                .and_then(|c| c["Data"]["Statistic"].as_str())
                                .map(str::to_owned),
                            mastery: step_goals(skill, bundle),
                            // Incidental event credit can reduce the projected
                            // time to zero even when this seed observed none.
                            // Apply the normal batch ceiling to the actual wait.
                            guard_hours: if matches!(
                                stop,
                                StopCondition::AstrologyObservation { .. }
                            ) {
                                None
                            } else {
                                Some(
                                    (bundle.iter().map(|r| r.estimated_hours).fold(0., f64::max)
                                        * 12.)
                                        .clamp(8., 10_000.),
                                )
                            },
                        };
                        let profile = &path.ledger.profile;
                        let artisan_level = row.category_id == "LevelBridge"
                            && matches!(target, crate::skills::SkillActionTarget::Artisan { .. })
                            && row.supply_bill.supplier_xp_for(skill) > 0.;
                        let order = if artisan_level {
                            IngredientOrder::from_bill(
                                skill,
                                row.target_progress as u32,
                                &row.supply_bill,
                            )
                        } else {
                            bundle
                                .iter()
                                .find_map(|r| IngredientOrder::for_value(self.catalog(), skill, r))
                        };
                        if let Some(order) = order {
                            run_batch(&mut path, Op::PrepareIngredient(Box::new(order)))?;
                        } else if artisan_level
                            && let Some(level) = preparation_checkpoint(
                                profile.skill_level(skill),
                                profile.skills.get(skill).map_or(0., |s| s.xp),
                                row.target_progress as u32,
                                row.supply_bill.supplier_xp_for(skill),
                            )
                        {
                            let mut first = batch.clone();
                            first.mastery = None;
                            first.stop = StopCondition::TargetLevel {
                                skill_id: Some(skill.into()),
                                target_level: level,
                            };
                            first.label = format!(
                                "{} to {} {level}",
                                row.best_activity_name.as_deref().unwrap_or("Train"),
                                short(skill)
                            );
                            run_batch(&mut path, Op::Skill(Box::new(first)))?;
                        }
                        run_batch(&mut path, Op::Skill(Box::new(batch)))?;
                    }
                }
                let mut task = Task {
                    skill: skill.into(),
                    label,
                    rows: bundle.to_vec(),
                    milestone: None,
                    combat: None,
                };
                let seed = base.wrapping_add(path.ops.len() as u64);
                // Recovery is itself part of a validation trial. Its combat
                // order must be sized independently of the paid fight.
                let quote_seed = if recovery_seed.is_some() {
                    SEED.wrapping_add(path.ops.len() as u64)
                } else {
                    seed
                };
                task.check_fight(self, &mut path, quote_seed, fight_count, &mut [])?;
                let op = Op::Task(Box::new(task));
                self.advance(&mut path, &op, seed)?;
                let points = milestone.points(self.catalog(), &path.ledger.profile, skill);
                earned_in_replay |= points > confirmed_before;
                for rank in report.all_ranks.iter().filter(|r| {
                    !crate::mastery::owns_rank(self.catalog(), &path.ledger.profile, skill, &r.id)
                        && r.point_percent_required <= goal.point_percent_required + 1e-9
                        && r.required_points <= points
                }) {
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
                    self.advance(&mut path, &op, seed.wrapping_add(1))?;
                    if points >= goal.required_points {
                        return Ok(path);
                    }
                    restart = true;
                    break;
                }
                // A discrete or stochastic batch can earn a level earlier
                // or later than its rate estimate. Reprice the remaining
                // bundles from the replayed bank, XP and available methods.
                // Also refresh on the exact boundary (e.g. level 60) or
                // when the paid fight raised HP beyond the lethal-hit gate.
                if bridge.is_some()
                    || end < rows.len()
                        && path.can_expand_rank()
                        && support::uses_suppliers(self.catalog(), skill)
                        && support::checkpoint(skill, report.starting_skill_level)
                            < support::checkpoint(skill, path.ledger.profile.skill_level(skill))
                    || end < rows.len()
                        && combat_levels.is_some_and(|(old, hp)| {
                            old != path.ledger.profile.skill_level(skill)
                                || hp != path.ledger.profile.skill_level("MelvorBase:Hitpoints")
                        })
                {
                    restart = true;
                    break;
                }
                if end < rows.len()
                    && bundle
                        .last()
                        .and_then(|r| r.level_after_step)
                        .is_some_and(|level| level != path.ledger.profile.skill_level(skill))
                {
                    restart = true;
                    break;
                }
                if expected_suppliers
                    .is_some_and(|expected| expected.diverged(&path.ledger.profile))
                {
                    // Reprice the remaining tasks when actual producer XP
                    // opened or missed a method relative to the forecast.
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

    #[test]
    fn level_ingredient_charges_only_new_units_and_rechecks_earned_xp() {
        let catalog = GameCatalog::default();
        let order = IngredientOrder {
            skill: "skill".into(),
            goal: IngredientGoal::Level(47),
            item: "part".into(),
            active_per_item: 21.,
            prep_per_item: 5.,
        };
        let mut profile = PlayerProfile::default();
        let target = crate::skills::standard_xp_for_level(47);
        profile.set_skill_progress("skill", 46, target - 260.);
        assert_eq!(order.quantity(&catalog, &profile), 10);
        // A quote of 26 / 21 assembly actions would round up to two
        // ingredients. Preparing the first one closes the 5 XP gap.
        profile.set_skill_progress("skill", 46, target - 26.);
        assert_eq!(order.quantity(&catalog, &profile), 1);
        profile.set_skill_progress("skill", 46, target - 260.);
        profile.owned_pool.set_bank_quantity("part", 5);
        // Five banked parts earn 105 XP on assembly. The 155 XP left
        // needs six parts when production and assembly both train us.
        assert_eq!(order.quantity(&catalog, &profile), 11);
        profile.set_skill_progress("skill", 46, target - 105.);
        assert_eq!(order.quantity(&catalog, &profile), 5);
        profile.set_skill_progress("skill", 47, target);
        assert_eq!(order.quantity(&catalog, &profile), 5);
    }

    #[test]
    fn previously_earned_item_value_and_banked_parts_are_counted_once() {
        let catalog = GameCatalog::default();
        let order = IngredientOrder {
            skill: "skill".into(),
            goal: IngredientGoal::ItemValue {
                task: "value".into(),
                target: 130,
            },
            item: "part".into(),
            active_per_item: 20.,
            prep_per_item: 5.,
        };
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("part", 2);
        let record = |p: &mut PlayerProfile, progress| {
            p.mastery_guild_task_progress
                .entry("skill".into())
                .or_default()
                .entry("value".into())
                .or_default()
                .progress = progress;
        };
        record(&mut profile, 15.);
        // Remaining value 115 = 2 banked assemblies + 3 new pairs.
        assert_eq!(order.quantity(&catalog, &profile), 5);
        record(&mut profile, 30.);
        profile.owned_pool.set_bank_quantity("part", 5);
        assert_eq!(order.quantity(&catalog, &profile), 5);
        record(&mut profile, 130.);
        profile.owned_pool.set_bank_quantity("part", 0);
        assert_eq!(order.quantity(&catalog, &profile), 0);
    }

    #[test]
    fn preparation_and_assembly_share_one_paid_level_goal() {
        let Some(catalog) = guide::game::real_catalog() else {
            return;
        };
        let mut profile = PlayerProfile::default();
        let craft = "MelvorBase:Crafting";
        let gem = "MelvorBase:Topaz";
        let raw = "MelvorBase:UncutTopaz";
        let bar = "MelvorBase:SilverBar";
        for (skill, level) in [
            (craft, 18),
            ("MelvorBase:Mining", 20),
            ("MelvorBase:Smithing", 18),
            ("MelvorBase:Woodcutting", 10),
        ] {
            profile.set_skill_progress(skill, level, crate::skills::standard_xp_for_level(level));
        }
        let initial = profile.skills[craft].xp;
        let pairs = (level_gap(&profile, craft, 47) / 26.).ceil() as u64;
        profile.owned_pool.set_bank_quantity(raw, pairs);
        profile.owned_pool.set_bank_quantity(bar, pairs);
        let runner = SimRunner::new(catalog.clone().into(), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: craft.into(),
                rank_id: None,
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: false,
        };
        let token = SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: ledger::Plans::for_job(&req.goal, &token),
        };
        let prep = Op::PrepareIngredient(Box::new(IngredientOrder {
            skill: craft.into(),
            goal: IngredientGoal::Level(47),
            item: gem.into(),
            active_per_item: 21.,
            prep_per_item: 5.,
        }));
        let mut batch = supplies::Batch {
            target: SkillActionTarget::Artisan {
                skill_id: craft.into(),
                recipe_id: "MelvorBase:SilverTopazRing".into(),
                alternative_reward_mode_id: None,
            },
            setup: Default::default(),
            stop: StopCondition::TargetLevel {
                skill_id: Some(craft.into()),
                target_level: 47,
            },
            label: "Make rings".into(),
            buffer: None,
            item_statistic: None,
            mastery: None,
            guard_hours: None,
        };
        let mut path = Path::new(&req);
        ctx.advance(&mut path, &prep, 17).unwrap();
        assert_eq!(
            path.ledger.profile.skills[craft].xp,
            initial + 5. * pairs as f64
        );
        batch.calibrate(&ctx, &path.ledger.profile).unwrap();
        ctx.advance(&mut path, &Op::Skill(Box::new(batch)), 18)
            .unwrap();
        let paid = &path.ledger.profile;
        assert_eq!(paid.skills[craft].xp, initial + 26. * pairs as f64);
        assert_eq!(paid.skill_level(craft), 47);
        assert_eq!(path.ledger.steps.len(), 2);
        for id in [raw, gem, bar] {
            assert_eq!(paid.owned_pool.bank_quantity(id), 0, "{id}");
        }
        assert_eq!(
            paid.item_statistic("MelvorBase:CraftingItemGained", gem),
            pairs as f64
        );
        ctx.advance(&mut path, &prep, 19).unwrap();
        assert_eq!(path.ledger.steps.len(), 2);
    }

    #[test]
    fn prep_xp_can_split_a_large_level_order_but_never_replace_it() {
        let xp = crate::skills::standard_xp_for_level(18);
        let gap = crate::skills::standard_xp_for_level(47) - xp;
        let first = preparation_checkpoint(18, xp, 47, gap * 5. / 21.).unwrap();
        assert!(first > 18 && first < 47);
        assert!(crate::skills::standard_xp_for_level(first) - xp <= gap * 21. / 26.);
        assert!(crate::skills::standard_xp_for_level(first + 1) - xp > gap * 21. / 26.);
        assert_eq!(preparation_checkpoint(18, xp, 19, 400.), None);
        assert_eq!(preparation_checkpoint(18, xp, 47, 0.), None);
        assert_eq!(preparation_checkpoint(18, xp, 47, f64::NAN), None);
    }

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
    fn checkpoints_recount_preparation_drops_and_seed_linked_counters_before_new_events() {
        replay_with(
            &[cuts(5), cuts(10), logs(1)],
            PlayerProfile::default(),
            |catalog| {
                catalog
                    .mastery_guild_tasks
                    .get_mut("task1")
                    .unwrap()
                    .linked_task = Some("task0".into());
                let mut pilot = PlayerProfile::default();
                pilot.set_item_statistic("MelvorBase:BankItemFound", LOG, 1.);
                let checkpoint = Milestone::new(catalog, &pilot, SKILL);
                assert_eq!(checkpoint.points(catalog, &pilot, SKILL), 1);
                let mut other = PlayerProfile::default();
                assert_eq!(checkpoint.points(catalog, &other, SKILL), 0);
                let parent = other
                    .mastery_guild_task_progress
                    .entry(SKILL.into())
                    .or_default()
                    .entry("task0".into())
                    .or_default();
                parent.completed = true;
                ledger::credit_tasks(catalog, &mut other, &[("task1".to_owned(), 2)].into());
                assert_eq!(
                    other.mastery_guild_task_progress[SKILL]["task1"].progress,
                    7.
                );
                assert_eq!(checkpoint.points(catalog, &other, SKILL), 1);
            },
        );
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
        let step = path.ledger.steps[0].mastery.as_ref().unwrap();
        assert_eq!(step.skill_id, SKILL);
        assert_eq!(step.task_ids, ["task1"]);
    }

    #[test]
    fn technique_and_lap_conditions_replay_the_same_course() {
        use mi2_data::{AgilityCourse, AgilityCoursePath, AgilityObstacle};
        let goals = [
            json!({"Type":"MelvorBase:AgilityCourseStatistic","Data":{"Statistic":"MelvorBase:AgilityCourseCompleted","Course":"course","Value":2}}),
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
                .agility_course_statistic("MelvorBase:AgilityCourseCompleted", "course"),
            3.
        );
        assert_eq!(path.ledger.profile.agility_techniques["jump"].level, 2);
    }

    #[test]
    fn v40_p1_3_parallel_mastery_ranching_settles_component_once() {
        use mi2_data::{CostBundle, ItemQty, RanchingAnimal, RanchingEnclosure};
        let goals = [
            json!({"Type":"MelvorBase:RanchingAnimalStatistic","Data":{"Statistic":"MelvorBase:RanchingAnimalTimeSpentAliveStatistic","Animal":"Chicken","Value":2}}),
            json!({"Type":"MelvorBase:RanchingAnimalStatistic","Data":{"Statistic":"MelvorBase:RanchingAnimalTimeSpentAliveStatistic","Animal":"Sheep","Value":2}}),
        ];
        let mut profile = PlayerProfile::default();
        profile.ranching.unlocked_lands.insert("Land1".into());
        profile.ranching.unlocked_lands.insert("Land2".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            mi2_data::profile::RanchingEnclosureAssignment {
                enclosure_id: "ChickenCoopI".into(),
                active_upgrades: BTreeSet::new(),
                animals: vec![mi2_data::profile::RanchingAnimalSlot {
                    animal_id: "Chicken".into(),
                    variant_id: Some("ChickenAdult".into()),
                    count: 2,
                }],
                auto_buy_animals: BTreeSet::new(),
            },
        );
        profile.ranching.enclosures.insert(
            "Land2".into(),
            mi2_data::profile::RanchingEnclosureAssignment {
                enclosure_id: "CowSheepI".into(),
                active_upgrades: BTreeSet::new(),
                animals: vec![mi2_data::profile::RanchingAnimalSlot {
                    animal_id: "Sheep".into(),
                    variant_id: Some("SheepAdult".into()),
                    count: 2,
                }],
                auto_buy_animals: BTreeSet::new(),
            },
        );
        let mk_snap = |aid: &str| mi2_data::profile::RanchingAnimalSnapshot {
            animal_id: aid.into(),
            variant_id: Some(format!("{aid}Adult")),
            hunger: 1.0,
            safety: 1.0,
            satisfaction: 0.0,
            wants_pets: false,
            pet_count: 1,
            is_sick: false,
            active_treats: BTreeSet::new(),
            variant_ticks: 0.0,
            lifespan_ticks: 6000.0,
            pet_ticks: 2880.0,
        };
        profile.ranching.snapshot = Some(mi2_data::profile::RanchingSnapshot {
            product_ticks: Some(216_000), // exact 1.0h!
            food_ticks: Some(216_000),
            maintenance_ticks: Some(216_000),
            treat_ticks: Some(216_000),
            lands: BTreeMap::from([
                (
                    "Land1".into(),
                    mi2_data::profile::RanchingLandSnapshot {
                        enclosure_id: "ChickenCoopI".into(),
                        maintenance: 1.0,
                        custom_ticks: None,
                        breed_ticks: None,
                        animals: vec![mk_snap("Chicken"), mk_snap("Chicken")],
                    },
                ),
                (
                    "Land2".into(),
                    mi2_data::profile::RanchingLandSnapshot {
                        enclosure_id: "CowSheepI".into(),
                        maintenance: 1.0,
                        custom_ticks: None,
                        breed_ticks: None,
                        animals: vec![mk_snap("Sheep"), mk_snap("Sheep")],
                    },
                ),
            ]),
        });
        let mut catalog = GameCatalog {
            ranching_land_order: vec!["Land1".into(), "Land2".into()],
            ..Default::default()
        };
        catalog.ranching_enclosures.insert(
            "ChickenCoopI".into(),
            RanchingEnclosure {
                id: "ChickenCoopI".into(),
                display_name: "ChickenCoopI".into(),
                icon: String::new(),
                category: None,
                animal_limit: 2,
                animals: vec!["Chicken".into()],
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_enclosures.insert(
            "CowSheepI".into(),
            RanchingEnclosure {
                id: "CowSheepI".into(),
                display_name: "CowSheepI".into(),
                icon: String::new(),
                category: None,
                animal_limit: 2,
                animals: vec!["Sheep".into()],
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mk_animal = |id: &str, prod: &str| RanchingAnimal {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            requirements: vec![],
            display_requirements: vec![],
            purchase_costs: CostBundle::default(),
            base_experience: 10.0,
            lifespan_interval: 36_000_000.0,
            product_interval: 3_600_000.0,
            base_variant: Some(format!("{id}Child")),
            base_variant_interval: 10_800_000.0,
            variants: vec![],
            eats: vec![],
            products: vec![ItemQty {
                item_id: prod.into(),
                quantity: 5,
            }],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
        };
        catalog
            .ranching_animals
            .insert("Chicken".into(), mk_animal("Chicken", "Egg"));
        catalog
            .ranching_animals
            .insert("Sheep".into(), mk_animal("Sheep", "Wool"));
        for (i, goal) in goals.iter().enumerate() {
            let id = format!("task{i}");
            catalog.mastery_guild_tasks.insert(
                id.clone(),
                MasteryGuildTask {
                    id,
                    skill_id: Some("MelvorBase:Ranching".into()),
                    category: "Novice".into(),
                    custom_description: None,
                    goal: None,
                    condition_goal: Some(goal.clone()),
                    has_trigger_goal: false,
                    linked_task: None,
                },
            );
        }
        catalog.mastery_guild_ranks.insert(
            "rank".into(),
            MasteryGuildRank {
                id: "rank".into(),
                skill_id: Some("MelvorBase:Ranching".into()),
                display_name: "Rank".into(),
                point_percent_required: 1.,
            },
        );
        let runner = SimRunner::new(catalog.into(), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Ranching".into(),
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
        let mk_row = |task_id: &str, animal_id: &str, parallel_pen: bool| {
            let mut row = MasteryRushTaskRow {
                task_id: task_id.into(),
                category_id: "Novice".into(),
                category_name: "Novice".into(),
                points: 1,
                title: format!("{animal_id} alive"),
                detail: String::new(),
                current_progress: 0.0,
                target_progress: 2.0,
                remaining_progress: 2.0,
                status: crate::mastery::MasteryTaskStatus::Ready,
                lock_reason: None,
                linked_chain_root_id: None,
                best_activity_name: Some(animal_id.into()),
                best_activity_icon: None,
                best_activity_target: Some(ChainTarget::Passive(
                    crate::passive::PassiveTarget::Ranching {
                        animal_id: animal_id.into(),
                        target_item_id: None,
                    },
                )),
                priority_fish_name: None,
                progress_per_hour: 2.0,
                estimated_hours: 1.0,
                incremental_hours: 1.0,
                points_per_hour: 1.0,
                hours_per_point: 1.0,
                supply_bill: Default::default(),
                includes_upstream_crafting: false,
                upstream_time_share: 0.0,
                active_hours: 1.0,
                prep_hours: 0.0,
                bank_inputs: Vec::new(),
                carryover_inputs: Vec::new(),
                prep_steps: Vec::new(),
                base_detail: String::new(),
                in_recommended_plan: true,
                cumulative_hours: 1.0,
                cumulative_points: 1,
                unlocked_at_level: None,
                level_after_step: None,
                xp_gained_during_step: 0.0,
                thieving_advisory: None,
            };
            row.supply_bill.active_hours = 1.0;
            row.supply_bill.parallel_pen = parallel_pen;
            row
        };
        let op = Op::Task(Box::new(Task {
            skill: "MelvorBase:Ranching".into(),
            label: "Chicken + Sheep".into(),
            rows: vec![
                mk_row("task0", "Chicken", false),
                mk_row("task1", "Sheep", true),
            ],
            milestone: None,
            combat: None,
        }));
        let mut path = Path::new(&req);
        ctx.advance(&mut path, &op, 0).unwrap();
        assert_eq!(
            path.ledger.steps.len(),
            2,
            "v40 P1 #3: must execute Chicken and Sheep together in ONE unified parallel batch (quoted.len() == 2), got {:?}",
            path.ledger
                .steps
                .iter()
                .map(|s| (&s.step.activity_id, s.start_hours, s.finish_hours))
                .collect::<Vec<_>>()
        );
        // 2 Chickens + 2 Sheep running together for 1.0h -> 1 global product tick:
        // Each animal has happiness 0.96 -> 2 * 5 * 0.96 = 9.6 -> floor = 9 Eggs and 9 Wool (NOT 18!),
        // and 4 animals * 10 * 0.96 XP = 38.4 XP (NOT doubled 76.8!).
        let eggs = path.ledger.profile.owned_pool.bank_quantity("Egg");
        let wool = path.ledger.profile.owned_pool.bank_quantity("Wool");
        let xp = path
            .ledger
            .profile
            .skills
            .get("MelvorBase:Ranching")
            .map_or(0.0, |s| s.xp);
        assert_eq!(
            eggs, 9,
            "v40 P1 #3: parallel Ranching replay must settle Eggs once (9, NOT doubled 18), got {eggs}"
        );
        assert_eq!(
            wool, 9,
            "v40 P1 #3: parallel Ranching replay must settle Wool once (9, NOT doubled 18), got {wool}"
        );
        assert!(
            (xp - 38.4).abs() < 1e-6,
            "v40 P1 #3: parallel Ranching replay must settle Ranching XP once (38.4, NOT doubled 76.8), got {xp}"
        );
    }

    #[test]
    fn v41_p1_3_unified_parallel_ranching_extends_when_unified_seed_does_not_double() {
        use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, SkillLoadout};
        use mi2_data::{
            CostBundle, CurrencyQty, Item, ItemCapabilities, ItemQty, RanchingAnimal,
            RanchingEnclosure,
        };
        // Two adult Chickens on Land1 (3 Eggs remaining), two adult Sheep on Land2 (8 Wool
        // remaining), 5% doubling potion (`Infinite` / sufficient stock), unified seed 45:
        // independent Sheep quote uses seed 46 whose 9th draw (0.0434) doubles Wool to 11 in 1h,
        // while unified seed 45 does NOT double in 1h (7 Wool). Unified replay MUST extend Sheep
        // to 2h and complete both tasks instead of failing the threshold check!
        let mut catalog = GameCatalog {
            ranching_land_order: vec!["Land1".into(), "Land2".into()],
            ..Default::default()
        };
        catalog.ranching_enclosures.insert(
            "ChickenCoopI".into(),
            RanchingEnclosure {
                id: "ChickenCoopI".into(),
                display_name: "ChickenCoopI".into(),
                icon: String::new(),
                category: None,
                animal_limit: 2,
                animals: vec!["Chicken".into()],
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_enclosures.insert(
            "CowSheepI".into(),
            RanchingEnclosure {
                id: "CowSheepI".into(),
                display_name: "CowSheepI".into(),
                icon: String::new(),
                category: None,
                animal_limit: 2,
                animals: vec!["Sheep".into()],
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_animals.insert(
            "Chicken".into(),
            RanchingAnimal {
                id: "Chicken".into(),
                display_name: "Chicken".into(),
                display_name_plural: None,
                icon: String::new(),
                category: None,
                requirements: vec![],
                display_requirements: vec![],
                purchase_costs: CostBundle::default(),
                base_experience: 10.0,
                lifespan_interval: 36_000_000.0,
                product_interval: 3_600_000.0,
                base_variant: Some("ChickenChild".into()),
                base_variant_interval: 10_800_000.0,
                variants: vec![],
                eats: vec![],
                products: vec![
                    ItemQty {
                        item_id: "Egg".into(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "Feathers".into(),
                        quantity: 4,
                    },
                    ItemQty {
                        item_id: "RawChicken".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "Fertiliser".into(),
                        quantity: 1,
                    },
                ],
                treats: vec![],
                requires_pets: false,
                pack_satisfaction_bonuses: vec![],
            },
        );
        catalog.ranching_animals.insert(
            "Sheep".into(),
            RanchingAnimal {
                id: "Sheep".into(),
                display_name: "Sheep".into(),
                display_name_plural: None,
                icon: String::new(),
                category: None,
                requirements: vec![],
                display_requirements: vec![],
                purchase_costs: CostBundle::default(),
                base_experience: 10.0,
                lifespan_interval: 36_000_000.0,
                product_interval: 3_600_000.0,
                base_variant: Some("SheepChild".into()),
                base_variant_interval: 10_800_000.0,
                variants: vec![],
                eats: vec![],
                products: vec![
                    ItemQty {
                        item_id: "Wool".into(),
                        quantity: 4,
                    },
                    ItemQty {
                        item_id: "RawMeat".into(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "Fertiliser".into(),
                        quantity: 2,
                    },
                ],
                treats: vec![],
                requires_pets: false,
                pack_satisfaction_bonuses: vec![],
            },
        );
        let toolbelt: mi2_data::ToolbeltCapability = serde_json::from_value(json!({
            "fits_in_slot": "MelvorBase:RanchingPotion",
            "requirements": [],
            "bonuses": {
                "global": [],
                "component": [{
                    "stat": {
                        "stats_type": "MelvorBase:RanchingAction",
                        "name": "DoublingChance"
                    },
                    "value": 0.05,
                    "from_context": null,
                    "condition": null,
                    "local_context": {
                        "Component": {
                            "Entity": "MelvorBase:Ranching",
                            "Component": "Passive"
                        },
                        "Animal": null,
                        "Item": null
                    },
                    "scaling": null
                }],
                "combat_effect": []
            },
            "can_equip_quantity": true,
            "consumes_on": []
        }))
        .unwrap();
        catalog.items.insert(
            "DoublePot".into(),
            Item {
                id: "DoublePot".into(),
                display_name: "DoublePot".into(),
                display_name_plural: None,
                icon: String::new(),
                description: None,
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                bank_tags: vec![],
                capabilities: ItemCapabilities {
                    toolbelt: Some(toolbelt),
                    ..Default::default()
                },
                ignore_completion: false,
            },
        );
        let goals = [
            json!({"Type":"MelvorBase:ItemStatistic","Data":{"Statistic":"MelvorBase:BankItemFound","Item":"Egg","Value":3}}),
            json!({"Type":"MelvorBase:ItemStatistic","Data":{"Statistic":"MelvorBase:BankItemFound","Item":"Wool","Value":8}}),
        ];
        for (i, goal) in goals.iter().enumerate() {
            let id = format!("task{i}");
            catalog.mastery_guild_tasks.insert(
                id.clone(),
                MasteryGuildTask {
                    id,
                    skill_id: Some("MelvorBase:Ranching".into()),
                    category: "Novice".into(),
                    custom_description: None,
                    goal: None,
                    condition_goal: Some(goal.clone()),
                    has_trigger_goal: false,
                    linked_task: None,
                },
            );
        }
        catalog.mastery_guild_ranks.insert(
            "rank".into(),
            MasteryGuildRank {
                id: "rank".into(),
                skill_id: Some("MelvorBase:Ranching".into()),
                display_name: "Rank".into(),
                point_percent_required: 1.,
            },
        );
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("DoublePot", 100);
        profile.owned_pool.set_consumable_quantity("DoublePot", 100);
        profile.skill_loadouts.insert(
            "MelvorBase:Ranching".into(),
            SkillLoadout {
                potion: Some(ConsumableSlotConfig::new(
                    "DoublePot",
                    DepletionMode::Infinite,
                )),
                ..Default::default()
            },
        );
        profile.ranching.unlocked_lands.insert("Land1".into());
        profile.ranching.unlocked_lands.insert("Land2".into());
        profile.ranching.enclosures.insert(
            "Land1".into(),
            mi2_data::profile::RanchingEnclosureAssignment {
                enclosure_id: "ChickenCoopI".into(),
                active_upgrades: BTreeSet::new(),
                animals: vec![mi2_data::profile::RanchingAnimalSlot {
                    animal_id: "Chicken".into(),
                    variant_id: Some("ChickenAdult".into()),
                    count: 2,
                }],
                auto_buy_animals: BTreeSet::new(),
            },
        );
        profile.ranching.enclosures.insert(
            "Land2".into(),
            mi2_data::profile::RanchingEnclosureAssignment {
                enclosure_id: "CowSheepI".into(),
                active_upgrades: BTreeSet::new(),
                animals: vec![mi2_data::profile::RanchingAnimalSlot {
                    animal_id: "Sheep".into(),
                    variant_id: Some("SheepAdult".into()),
                    count: 2,
                }],
                auto_buy_animals: BTreeSet::new(),
            },
        );
        let mk_snap = |aid: &str| mi2_data::profile::RanchingAnimalSnapshot {
            animal_id: aid.into(),
            variant_id: Some(format!("{aid}Adult")),
            hunger: 1.0,
            safety: 1.0,
            satisfaction: 0.0,
            wants_pets: false,
            pet_count: 1,
            is_sick: false,
            active_treats: BTreeSet::new(),
            variant_ticks: 0.0,
            lifespan_ticks: 6000.0,
            pet_ticks: 2880.0,
        };
        profile.ranching.snapshot = Some(mi2_data::profile::RanchingSnapshot {
            product_ticks: Some(216_000),
            food_ticks: Some(216_000),
            maintenance_ticks: Some(216_000),
            treat_ticks: Some(216_000),
            lands: BTreeMap::from([
                (
                    "Land1".into(),
                    mi2_data::profile::RanchingLandSnapshot {
                        enclosure_id: "ChickenCoopI".into(),
                        maintenance: 1.0,
                        custom_ticks: None,
                        breed_ticks: None,
                        animals: vec![mk_snap("Chicken"), mk_snap("Chicken")],
                    },
                ),
                (
                    "Land2".into(),
                    mi2_data::profile::RanchingLandSnapshot {
                        enclosure_id: "CowSheepI".into(),
                        maintenance: 1.0,
                        custom_ticks: None,
                        breed_ticks: None,
                        animals: vec![mk_snap("Sheep"), mk_snap("Sheep")],
                    },
                ),
            ]),
        });
        let runner = SimRunner::new(catalog.into(), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Ranching".into(),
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
        let mk_row = |task_id: &str,
                      title: &str,
                      animal_id: &str,
                      item_id: &str,
                      target: f64,
                      parallel_pen: bool| {
            let mut row = MasteryRushTaskRow {
                task_id: task_id.into(),
                category_id: "Novice".into(),
                category_name: "Novice".into(),
                points: 1,
                title: title.into(),
                detail: String::new(),
                current_progress: 0.0,
                target_progress: target,
                remaining_progress: target,
                status: crate::mastery::MasteryTaskStatus::Ready,
                lock_reason: None,
                linked_chain_root_id: None,
                best_activity_name: Some(animal_id.into()),
                best_activity_icon: None,
                best_activity_target: Some(ChainTarget::Passive(
                    crate::passive::PassiveTarget::Ranching {
                        animal_id: animal_id.into(),
                        target_item_id: Some(item_id.into()),
                    },
                )),
                priority_fish_name: None,
                progress_per_hour: target,
                estimated_hours: 1.0,
                incremental_hours: 1.0,
                points_per_hour: 1.0,
                hours_per_point: 1.0,
                supply_bill: Default::default(),
                includes_upstream_crafting: false,
                upstream_time_share: 0.0,
                active_hours: 1.0,
                prep_hours: 0.0,
                bank_inputs: Vec::new(),
                carryover_inputs: Vec::new(),
                prep_steps: Vec::new(),
                base_detail: String::new(),
                in_recommended_plan: true,
                cumulative_hours: 1.0,
                cumulative_points: 1,
                unlocked_at_level: None,
                level_after_step: None,
                xp_gained_during_step: 0.0,
                thieving_advisory: None,
            };
            row.supply_bill.active_hours = 1.0;
            row.supply_bill.parallel_pen = parallel_pen;
            row
        };
        let mk_parallel_op = |egg_target: f64, wool_target: f64| {
            let row0 = mk_row("task0", "Eggs", "Chicken", "Egg", egg_target, false);
            let row1 = mk_row("task1", "Wool", "Sheep", "Wool", wool_target, true);
            Op::Task(Box::new(Task {
                skill: "MelvorBase:Ranching".into(),
                label: "Chicken + Sheep".into(),
                rows: vec![row0, row1],
                milestone: None,
                combat: None,
            }))
        };
        let op45 = mk_parallel_op(3.0, 8.0);
        let mut replay = Path::new(&req);
        ctx.advance(&mut replay, &op45, 45).unwrap();
        assert_eq!(
            replay.ledger.steps.len(),
            2,
            "v41 P1 #3: seed 45 must execute both Chicken and Sheep in one parallel batch (quoted.len() == 2), got {:?}",
            replay
                .ledger
                .steps
                .iter()
                .map(|s| (&s.step.activity_id, s.start_hours, s.finish_hours))
                .collect::<Vec<_>>()
        );
        let chicken45 = replay
            .ledger
            .steps
            .iter()
            .find(|s| s.step.activity_id == "Chicken")
            .expect("Chicken step");
        let sheep45 = replay
            .ledger
            .steps
            .iter()
            .find(|s| s.step.activity_id == "Sheep")
            .expect("Sheep step");
        assert!(
            (chicken45.finish_hours - 1.0).abs() < 1e-3,
            "v41 P1 #3: Chicken finishes at 1.0h on seed 45, got {}h",
            chicken45.finish_hours
        );
        assert!(
            (sheep45.finish_hours - 2.0).abs() < 1e-3,
            "v41 P1 #3: Sheep extends to 2.0h on seed 45, got {}h",
            sheep45.finish_hours
        );
        assert!(
            (replay.cost() - 2.0).abs() < 1e-3,
            "v41 P1 #3: unified seed 45 must extend Sheep to 2.0h when independent seed 46 doubled but seed 45 did not, got {}h",
            replay.cost()
        );
        assert!(replay.ledger.profile.owned_pool.bank_quantity("Wool") >= 8);
        assert!(replay.ledger.profile.owned_pool.bank_quantity("Egg") >= 3);

        // v42 P1 #3 (inverse): require 4 Eggs and 8 Wool with unified seed 200.
        // Seed 200 doubles BOTH Egg (draw 1) and Wool (draw 12) in 1 hour (5 Eggs, 11 Wool),
        // while independent seed 201 doubles neither (would quote 2 hours). Unified replay MUST
        // finish both jobs in exact 1.0 hour (NOT 2.0 hours with extra production/XP)!
        let mut req200 = req.clone();
        let mut cat200: GameCatalog = (**runner.catalog()).clone();
        cat200
            .mastery_guild_tasks
            .get_mut("task0")
            .unwrap()
            .condition_goal = Some(
            json!({"Type":"MelvorBase:ItemStatistic","Data":{"Statistic":"MelvorBase:BankItemFound","Item":"Egg","Value":4}}),
        );
        let runner200 = SimRunner::new(cat200.into(), req200.profile.clone());
        req200.profile = req.profile.clone();
        let ctx200 = Context {
            runner: &runner200,
            req: &req200,
            token: &SimJobToken::new(),
            plans: Default::default(),
        };
        let op200 = mk_parallel_op(4.0, 8.0);
        let mut replay200 = Path::new(&req200);
        ctx200.advance(&mut replay200, &op200, 200).unwrap();
        assert_eq!(
            replay200.ledger.steps.len(),
            2,
            "v42 P1 #3: seed 200 must execute both Chicken and Sheep in one parallel batch (quoted.len() == 2), got {:?}",
            replay200
                .ledger
                .steps
                .iter()
                .map(|s| (&s.step.activity_id, s.start_hours, s.finish_hours))
                .collect::<Vec<_>>()
        );
        assert!(
            (replay200.cost() - 1.0).abs() < 1e-3,
            "v42 P1 #3: unified seed 200 doubles both Egg and Wool in 1.0h -> must finish in 1.0h (NOT 2.0h from seed 201), got {}h, eggs={}, wool={}, steps={:?}",
            replay200.cost(),
            replay200.ledger.profile.owned_pool.bank_quantity("Egg"),
            replay200.ledger.profile.owned_pool.bank_quantity("Wool"),
            replay200
                .ledger
                .steps
                .iter()
                .map(|s| (
                    &s.step.activity_id,
                    s.start_hours,
                    s.finish_hours,
                    &s.step.outputs
                ))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            replay200.ledger.profile.owned_pool.bank_quantity("Egg"),
            5,
            "v42 P1 #3: 1.0h on seed 200 yields exact 5 Eggs (no extra 2nd hour)"
        );
        assert_eq!(
            replay200.ledger.profile.owned_pool.bank_quantity("Wool"),
            11,
            "v42 P1 #3: 1.0h on seed 200 yields exact 11 Wool (no extra 2nd hour)"
        );
    }

    /// v43 P1 #3 + v44 P1 #3:
    /// 1. With a 119-animal-minute threshold (`119.0 / 60.0` hours), 2 animals reach 120
    ///    animal-minutes (`1.9999999999999978 >= 119/60`) at exact 59m59s (`215,940` ticks): the
    ///    exact integer game-tick search must NOT snap upward to 60m00s (`216,000` ticks) and pull
    ///    in an unearned hourly product/XP tick.
    /// 2. With a 2.0-hour threshold, DLL individual addition of `TimeSpan.FromMilliseconds(60000).TotalHours`
    ///    (`1.0 / 60.0`) yields `1.9999999999999978 < 2.0` after 120 additions, so the exact DLL
    ///    predicate (no tolerance) MUST run to the 61st custom minute tick at 60m59s (`219,540`
    ///    ticks), crossing the 60m00s product tick and earning 9 Eggs, 9 Wool, and 38.4 XP.
    #[test]
    fn v43_p1_3_parallel_ranching_tick_search_does_not_snap_upward_into_product_tick() {
        use mi2_data::{CostBundle, ItemQty, RanchingAnimal, RanchingEnclosure};
        let target_119 = 119.0 / 60.0;
        let run_case = |target_hours: f64| {
            let goals = [
                json!({"Type":"MelvorBase:RanchingAnimalStatistic","Data":{"Statistic":"MelvorBase:RanchingAnimalTimeSpentAliveStatistic","Animal":"Chicken","Value":target_hours}}),
                json!({"Type":"MelvorBase:RanchingAnimalStatistic","Data":{"Statistic":"MelvorBase:RanchingAnimalTimeSpentAliveStatistic","Animal":"Sheep","Value":target_hours}}),
            ];
            let mut catalog = GameCatalog {
                ranching_land_order: vec!["Land1".into(), "Land2".into()],
                ..Default::default()
            };
            catalog.ranching_enclosures.insert(
                "ChickenCoopI".into(),
                RanchingEnclosure {
                    id: "ChickenCoopI".into(),
                    display_name: "ChickenCoopI".into(),
                    icon: String::new(),
                    category: None,
                    animal_limit: 2,
                    animals: vec!["Chicken".into()],
                    costs: CostBundle::default(),
                    upgrades_to: None,
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
            catalog.ranching_enclosures.insert(
                "CowSheepI".into(),
                RanchingEnclosure {
                    id: "CowSheepI".into(),
                    display_name: "CowSheepI".into(),
                    icon: String::new(),
                    category: None,
                    animal_limit: 2,
                    animals: vec!["Sheep".into()],
                    costs: CostBundle::default(),
                    upgrades_to: None,
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
            let mk_animal = |id: &str, prod: &str| RanchingAnimal {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                icon: String::new(),
                category: None,
                requirements: vec![],
                display_requirements: vec![],
                purchase_costs: CostBundle::default(),
                base_experience: 10.0,
                lifespan_interval: 36_000_000.0,
                product_interval: 3_600_000.0,
                base_variant: Some(format!("{id}Child")),
                base_variant_interval: 10_800_000.0,
                variants: vec![],
                eats: vec![],
                products: vec![ItemQty {
                    item_id: prod.into(),
                    quantity: 5,
                }],
                treats: vec![],
                requires_pets: false,
                pack_satisfaction_bonuses: vec![],
            };
            catalog
                .ranching_animals
                .insert("Chicken".into(), mk_animal("Chicken", "Egg"));
            catalog
                .ranching_animals
                .insert("Sheep".into(), mk_animal("Sheep", "Wool"));
            for (i, goal) in goals.iter().enumerate() {
                let id = format!("task{i}");
                catalog.mastery_guild_tasks.insert(
                    id.clone(),
                    MasteryGuildTask {
                        id,
                        skill_id: Some("MelvorBase:Ranching".into()),
                        category: "Novice".into(),
                        custom_description: None,
                        goal: None,
                        condition_goal: Some(goal.clone()),
                        has_trigger_goal: false,
                        linked_task: None,
                    },
                );
            }
            catalog.mastery_guild_ranks.insert(
                "rank".into(),
                MasteryGuildRank {
                    id: "rank".into(),
                    skill_id: Some("MelvorBase:Ranching".into()),
                    display_name: "Rank".into(),
                    point_percent_required: 1.,
                },
            );
            let mut profile = PlayerProfile::default();
            profile.ranching.unlocked_lands.insert("Land1".into());
            profile.ranching.unlocked_lands.insert("Land2".into());
            profile.ranching.enclosures.insert(
                "Land1".into(),
                mi2_data::profile::RanchingEnclosureAssignment {
                    enclosure_id: "ChickenCoopI".into(),
                    active_upgrades: BTreeSet::new(),
                    animals: vec![mi2_data::profile::RanchingAnimalSlot {
                        animal_id: "Chicken".into(),
                        variant_id: Some("ChickenAdult".into()),
                        count: 2,
                    }],
                    auto_buy_animals: BTreeSet::new(),
                },
            );
            profile.ranching.enclosures.insert(
                "Land2".into(),
                mi2_data::profile::RanchingEnclosureAssignment {
                    enclosure_id: "CowSheepI".into(),
                    active_upgrades: BTreeSet::new(),
                    animals: vec![mi2_data::profile::RanchingAnimalSlot {
                        animal_id: "Sheep".into(),
                        variant_id: Some("SheepAdult".into()),
                        count: 2,
                    }],
                    auto_buy_animals: BTreeSet::new(),
                },
            );
            let mk_snap = |aid: &str| mi2_data::profile::RanchingAnimalSnapshot {
                animal_id: aid.into(),
                variant_id: Some(format!("{aid}Adult")),
                hunger: 1.0,
                safety: 1.0,
                satisfaction: 0.0,
                wants_pets: false,
                pet_count: 1,
                is_sick: false,
                active_treats: BTreeSet::new(),
                variant_ticks: 0.0,
                lifespan_ticks: 6000.0,
                pet_ticks: 2880.0,
            };
            profile.ranching.snapshot = Some(mi2_data::profile::RanchingSnapshot {
                product_ticks: Some(216_000), // 60m00s
                food_ticks: Some(216_000),
                maintenance_ticks: Some(216_000),
                treat_ticks: Some(216_000),
                lands: BTreeMap::from([
                    (
                        "Land1".into(),
                        mi2_data::profile::RanchingLandSnapshot {
                            enclosure_id: "ChickenCoopI".into(),
                            maintenance: 1.0,
                            custom_ticks: Some(3_540), // 59s -> 60th minute tick at 59m59s (215,940 ticks)
                            breed_ticks: None,
                            animals: vec![mk_snap("Chicken"), mk_snap("Chicken")],
                        },
                    ),
                    (
                        "Land2".into(),
                        mi2_data::profile::RanchingLandSnapshot {
                            enclosure_id: "CowSheepI".into(),
                            maintenance: 1.0,
                            custom_ticks: Some(3_540), // 59s -> 60th minute tick at 59m59s (215,940 ticks)
                            breed_ticks: None,
                            animals: vec![mk_snap("Sheep"), mk_snap("Sheep")],
                        },
                    ),
                ]),
            });
            let runner = SimRunner::new(catalog.into(), profile.clone());
            let req = PlannerRequest {
                profile,
                goal: Goal::Mastery {
                    skill_id: "MelvorBase:Ranching".into(),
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
            let mk_row = |task_id: &str, animal_id: &str, parallel_pen: bool| {
                let mut row = MasteryRushTaskRow {
                    task_id: task_id.into(),
                    category_id: "Novice".into(),
                    category_name: "Novice".into(),
                    points: 1,
                    title: format!("{animal_id} alive"),
                    detail: String::new(),
                    current_progress: 0.0,
                    target_progress: target_hours,
                    remaining_progress: target_hours,
                    status: crate::mastery::MasteryTaskStatus::Ready,
                    lock_reason: None,
                    linked_chain_root_id: None,
                    best_activity_name: Some(animal_id.into()),
                    best_activity_icon: None,
                    best_activity_target: Some(ChainTarget::Passive(
                        crate::passive::PassiveTarget::Ranching {
                            animal_id: animal_id.into(),
                            target_item_id: None,
                        },
                    )),
                    priority_fish_name: None,
                    progress_per_hour: 2.0,
                    estimated_hours: 1.0,
                    incremental_hours: 1.0,
                    points_per_hour: 1.0,
                    hours_per_point: 1.0,
                    supply_bill: Default::default(),
                    includes_upstream_crafting: false,
                    upstream_time_share: 0.0,
                    active_hours: 1.0,
                    prep_hours: 0.0,
                    bank_inputs: Vec::new(),
                    carryover_inputs: Vec::new(),
                    prep_steps: Vec::new(),
                    base_detail: String::new(),
                    in_recommended_plan: true,
                    cumulative_hours: 1.0,
                    cumulative_points: 1,
                    unlocked_at_level: None,
                    level_after_step: None,
                    xp_gained_during_step: 0.0,
                    thieving_advisory: None,
                };
                row.supply_bill.active_hours = 1.0;
                row.supply_bill.parallel_pen = parallel_pen;
                row
            };
            let op = Op::Task(Box::new(Task {
                skill: "MelvorBase:Ranching".into(),
                label: "Chicken + Sheep".into(),
                rows: vec![
                    mk_row("task0", "Chicken", false),
                    mk_row("task1", "Sheep", true),
                ],
                milestone: None,
                combat: None,
            }));
            let mut replay = Path::new(&req);
            ctx.advance(&mut replay, &op, 0).unwrap();
            replay
        };

        // Case 1 (v43 P1 #3): 119 animal-minute threshold finishes at exact 59m59s (215,940 ticks),
        // without snapping upward into the 60m00s product/XP tick.
        let replay_119 = run_case(target_119);
        assert_eq!(
            replay_119.ledger.steps.len(),
            2,
            "v43 P1 #3: must execute Chicken and Sheep together in one parallel batch"
        );
        let expected_59m59s = 215_940.0 / 216_000.0;
        assert!(
            (replay_119.cost() - expected_59m59s).abs() < 1e-6,
            "v43 P1 #3: 119-minute goal must finish at exact 59m59s ({expected_59m59s}h, NOT snapped upward to 1.0h), got {}h",
            replay_119.cost()
        );
        assert_eq!(
            replay_119.ledger.profile.owned_pool.bank_quantity("Egg"),
            0,
            "v43 P1 #3: finishing at 59m59s must NOT pull in 60m00s Eggs"
        );
        assert_eq!(
            replay_119.ledger.profile.owned_pool.bank_quantity("Wool"),
            0,
            "v43 P1 #3: finishing at 59m59s must NOT pull in 60m00s Wool"
        );
        let xp_119 = replay_119
            .ledger
            .profile
            .skills
            .get("MelvorBase:Ranching")
            .map_or(0.0, |s| s.xp);
        assert_eq!(
            xp_119, 0.0,
            "v43 P1 #3: finishing at 59m59s must NOT pull in 60m00s Ranching XP, got {xp_119}"
        );

        // Case 2 (v44 P1 #3): 2.0-hour threshold requires 121 individual DLL additions of
        // `1.0 / 60.0` (120 additions = 1.9999999999999978 < 2.0), so with 2 animals it completes
        // on the 61st custom tick at 60m59s (219,540 ticks), crossing the 60m00s product tick.
        let replay_2h = run_case(2.0);
        let expected_60m59s = 219_540.0 / 216_000.0;
        assert!(
            (replay_2h.cost() - expected_60m59s).abs() < 1e-6,
            "v44 P1 #3: 2.0h DLL threshold must complete at 60m59s ({expected_60m59s}h), got {}h",
            replay_2h.cost()
        );
        assert_eq!(
            replay_2h.ledger.profile.owned_pool.bank_quantity("Egg"),
            9,
            "v44 P1 #3: 60m59s crosses 60m00s product tick -> 9 Eggs"
        );
        assert_eq!(
            replay_2h.ledger.profile.owned_pool.bank_quantity("Wool"),
            9,
            "v44 P1 #3: 60m59s crosses 60m00s product tick -> 9 Wool"
        );
        let xp_2h = replay_2h
            .ledger
            .profile
            .skills
            .get("MelvorBase:Ranching")
            .map_or(0.0, |s| s.xp);
        assert!(
            (xp_2h - 38.4).abs() < 1e-6,
            "v44 P1 #3: 60m59s crosses 60m00s product tick -> 38.4 XP, got {xp_2h}"
        );
        assert!(
            replay_2h.ledger.profile.ranching_animal_statistic(
                "MelvorBase:RanchingAnimalTimeSpentAliveStatistic",
                "Chicken",
            ) >= 2.0,
            "v44 P1 #3: final Chicken stat must satisfy exact >= 2.0 without tolerance"
        );
    }

    #[test]
    fn reconcile_row_potion_restores_legacy_toolbelt_potion_and_strips_tag() {
        use mi2_data::{CurrencyQty, Item, ItemCapabilities, ToolbeltSlot};
        let mut catalog = GameCatalog::default();
        catalog.toolbelt_slots.insert(
            "MelvorBase:CookingPotion".into(),
            ToolbeltSlot {
                id: "MelvorBase:CookingPotion".into(),
                display_name: "Cooking Potion".into(),
                skill_id: Some("MelvorBase:Cooking".into()),
                fits_type: "MelvorBase:CookingPotion".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.items.insert(
            "test:Pot".into(),
            Item {
                id: "test:Pot".into(),
                display_name: "Speed Stew Potion".into(),
                display_name_plural: None,
                icon: String::new(),
                description: None,
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                bank_tags: vec![],
                capabilities: ItemCapabilities::default(),
                ignore_completion: false,
            },
        );
        let mut base = SkillLoadout::default();
        base.toolbelt
            .insert("MelvorBase:CookingPotion".into(), "test:Pot".into());
        let mut stripped = SkillLoadout::default();
        let mut label = "Beef · no potion".to_string();
        restore_profile_potion(&catalog, &base, &mut stripped, Some(&mut label));
        assert_eq!(
            stripped
                .toolbelt
                .get("MelvorBase:CookingPotion")
                .map(String::as_str),
            Some("test:Pot"),
            "legacy toolbelt potion slot must be restored even when setup.potion == base.potion == None"
        );
        assert_eq!(label, "Beef");
    }

    #[test]
    fn mastery_path_emits_milestone_op_and_unlocks_rank_when_points_already_earned() {
        let mut catalog = GameCatalog::default();
        catalog.mastery_guild_categories.insert(
            "test:Novice".into(),
            mi2_data::MasteryGuildCategory {
                id: "test:Novice".into(),
                display_name: "Novice".into(),
                icon: String::new(),
                base_points: 100,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.mastery_guild_tasks.insert(
            "test:Task1".into(),
            MasteryGuildTask {
                id: "test:Task1".into(),
                skill_id: Some(SKILL.into()),
                category: "test:Novice".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:WoodcuttingCutTree",
                    "Data": { "MaxProgress": 10 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.mastery_guild_ranks.insert(
            "test:Rank1".into(),
            MasteryGuildRank {
                id: "test:Rank1".into(),
                skill_id: Some(SKILL.into()),
                display_name: "Rank 1".into(),
                point_percent_required: 1.0,
            },
        );
        let mut profile = PlayerProfile::default();
        profile
            .mastery_guild_task_progress
            .entry(SKILL.into())
            .or_default()
            .insert(
                "test:Task1".into(),
                mi2_data::profile::MasteryTaskProgress {
                    progress: 10.0,
                    completed: true,
                    trigger_met: true,
                },
            );
        let runner = SimRunner::new(catalog.into(), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: SKILL.into(),
                rank_id: Some("test:Rank1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: Default::default(),
            deep: false,
        };
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &SimJobToken::new(),
            plans: Default::default(),
        };
        let out = ctx
            .mastery_path(Path::new(&req), SKILL, Some("test:Rank1"), None, 0.0)
            .expect("mastery_path succeeds");
        assert!(
            out.ledger
                .profile
                .has_mastery_guild_rank(SKILL, "test:Rank1"),
            "must unlock rank when points_needed == 0 and !goal.unlocked"
        );
        assert!(
            out.ops
                .iter()
                .any(|op| matches!(op, Op::Task(t) if t.milestone.is_some())),
            "must emit milestone Op::Task so holdout validation verifies rank points"
        );
        assert!(
            out.phases
                .iter()
                .any(|p| p.kind == "Milestone" && p.label.contains("Rank 1")),
            "must record Reach Rank 1 milestone phase"
        );
    }
}

#[cfg(test)]
mod training_tests;
