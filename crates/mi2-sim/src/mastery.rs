use std::collections::{BTreeMap, BTreeSet, HashMap};

use mi2_data::profile::PlayerProfile;
use mi2_data::raw::RawTypedData;
use mi2_data::requirements::{
    RequirementKind, evaluate_requirements_with_lookup, parse_requirements,
};
use mi2_data::{GameCatalog, MasteryGuildBonus, MasteryGuildTask};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chain::{
    CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator, aggregate_chain_trials,
    resolve_dag_plan, simulate_chain_trial,
};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache, build_encounter_summary,
    simulate_combat_trial_with_config,
};
use crate::passive::{
    PassiveDemand, PassiveTarget, partition_passive_slots, simulate_passive_trial,
};
use crate::runner::{SimError, SimJobToken};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};

/// Request for [`plan_mastery_rush`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRushRequest {
    pub profile: PlayerProfile,
    /// Canonical skill entity ID (e.g. `"MelvorBase:Woodcutting"`).
    pub skill_id: String,
    /// Optional explicit Mastery Guild Rank ID to target; defaults to the next unreached rank.
    #[serde(default)]
    pub target_rank_id: Option<String>,
    /// Whether upstream ingredients draw from bank stock before gathering/crafting from scratch.
    #[serde(default = "default_true")]
    pub use_bank_stock: bool,
    /// Include locked tasks in `all_tasks` (never selected into `recommended_steps`).
    #[serde(default)]
    pub include_locked: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MasteryTaskStatus {
    Ready,
    Locked,
    ManualOrRng,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRankSummary {
    pub id: String,
    pub display_name: String,
    pub point_percent_required: f64,
    pub required_points: i64,
    pub unlocked: bool,
    pub reward_summaries: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRushTaskRow {
    pub task_id: String,
    pub category_id: String,
    pub category_name: String,
    pub points: i64,
    pub title: String,
    pub detail: String,
    pub current_progress: f64,
    pub target_progress: f64,
    pub remaining_progress: f64,
    pub status: MasteryTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_chain_root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_activity_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_activity_icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_activity_target: Option<ChainTarget>,
    /// Recommended Priority Fish display name when Fishing Priority is unlocked for this spot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_fish_name: Option<String>,
    /// Rate of progress per wall-clock hour for this task (e.g. trees/hr, items/hr, kills/hr).
    pub progress_per_hour: f64,
    /// Total estimated hours from current progress to complete this task standalone.
    pub estimated_hours: f64,
    /// Incremental hours added when part of a linked milestone chain in `recommended_steps`.
    pub incremental_hours: f64,
    pub points_per_hour: f64,
    pub hours_per_point: f64,
    pub includes_upstream_crafting: bool,
    pub upstream_time_share: f64,
    pub in_recommended_plan: bool,
    /// Cumulative hours/points along `recommended_steps`.
    pub cumulative_hours: f64,
    pub cumulative_points: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRushReport {
    pub skill_id: String,
    pub skill_name: String,
    pub total_points: i64,
    pub earned_points: i64,
    pub earned_percent: f64,
    pub completed_task_count: usize,
    pub total_task_count: usize,
    pub has_saved_task_progress: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_rank: Option<MasteryRankSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_rank: Option<MasteryRankSummary>,
    pub all_ranks: Vec<MasteryRankSummary>,
    pub points_needed: i64,
    pub can_reach_target: bool,
    pub total_rush_hours: f64,
    pub rush_points_gained: i64,
    pub recommended_steps: Vec<MasteryRushTaskRow>,
    pub all_tasks: Vec<MasteryRushTaskRow>,
}

// ==================== Precomputed Activity Rates ====================

#[derive(Debug, Clone)]
struct ActivityRate {
    target: ChainTarget,
    target_id: String,
    display_name: String,
    priority_fish_name: Option<String>,
    icon: String,
    category: Option<String>,
    subcategory: Option<String>,
    goal_categories: Vec<String>,
    potion_group: Option<String>,
    potency_id: Option<String>,
    location_id: Option<String>,
    thieving_target_type: Option<String>,
    enemy_combat_level: u32,
    is_safe_combat: bool,
    actions_per_hr: f64,
    outputs_per_hr: f64,
    steps_per_hr: f64,
    xp_per_hr: f64,
    value_per_hr: f64,
    preservation_per_hr: f64,
    instant_or_skip_per_hr: f64,
    items_per_hr: HashMap<String, f64>,
    damage_per_hr: f64,
    evades_per_hr: f64,
    max_single_hit: f64,
    kill_time_ms: f64,
    prayer_spent_per_hr: f64,
    auto_eat_heal_per_hr: f64,
    lifesteal_per_hr: f64,
    astrology_knowledge_per_hr: f64,
    astrology_events_per_hr: HashMap<String, f64>,
    agility_technique_xp_per_hr: HashMap<String, f64>,
    upstream_time_share: f64,
}

fn short_id(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

fn format_bonus_rewards(catalog: &GameCatalog, bonus: &MasteryGuildBonus) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(desc) = bonus.custom_description.as_deref()
        && !desc.trim().is_empty()
    {
        out.push(desc.trim().to_string());
    }
    if let Some(mods) = &bonus.rewards.bonuses {
        for m in &mods.component {
            let sign = if m.value >= 0.0 { "+" } else { "" };
            let sname = m.stat.name.as_str();
            let pct_or_flat = if sname.starts_with("Percent")
                || sname.contains("Chance")
                || sname.contains("Preservation")
                || sname.contains("Doubling")
                || sname.contains("Multiplier")
            {
                format!("{sign}{:.1}%", m.value * 100.0)
            } else {
                format!("{sign}{:.0}", m.value)
            };
            let clean_stat = sname
                .trim_start_matches("Percent")
                .trim_start_matches("Flat");
            out.push(format!("{pct_or_flat} {clean_stat}"));
        }
        for g in &mods.global {
            let sign = if g.value >= 0.0 { "+" } else { "" };
            out.push(format!(
                "{sign}{:.1}% {}",
                g.value * 100.0,
                short_id(&g.stat_group)
            ));
        }
    }
    for it in &bonus.rewards.items {
        let name = catalog.items.get(&it.item_id).map_or_else(
            || short_id(&it.item_id).to_string(),
            |i| i.display_name.clone(),
        );
        out.push(format!("{}× {name}", it.quantity));
    }
    for cur in &bonus.rewards.currencies {
        let name = catalog.currencies.get(&cur.currency_id).map_or_else(
            || short_id(&cur.currency_id).to_string(),
            |c| c.display_name.clone(),
        );
        out.push(format!("{} {name}", cur.quantity));
    }
    if out.is_empty() {
        out.push(bonus.display_name.clone());
    }
    out
}

fn goal_max_progress(goal: &serde_json::Value) -> Option<f64> {
    goal.get("Data")
        .and_then(|d| d.get("MaxProgress"))
        .and_then(serde_json::Value::as_f64)
}

fn goal_type(goal: &serde_json::Value) -> &str {
    goal.get("Type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
}

fn goal_str<'a>(goal: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    goal.get("Data")
        .and_then(|d| d.get(key))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
}

fn goal_f64(goal: &serde_json::Value, key: &str) -> Option<f64> {
    goal.get("Data")
        .and_then(|d| d.get(key))
        .and_then(serde_json::Value::as_f64)
}

fn goal_bool(goal: &serde_json::Value, key: &str) -> bool {
    goal.get("Data")
        .and_then(|d| d.get(key))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn category_name(catalog: &GameCatalog, id: &str) -> String {
    if let Some(c) = catalog.recipe_categories.get(id) {
        return c.display_name.clone();
    }
    if let Some(c) = catalog.woodcutting_recipe_categories.get(id) {
        return c.display_name.clone();
    }
    if let Some(c) = catalog.mining_recipe_categories.get(id) {
        return c.display_name.clone();
    }
    short_id(id).to_string()
}

fn subcategory_name(catalog: &GameCatalog, id: &str) -> String {
    if let Some(s) = catalog.recipe_subcategories.get(id) {
        return s.display_name.clone();
    }
    short_id(id).to_string()
}

fn format_cat_subcat(
    catalog: &GameCatalog,
    cat: Option<&str>,
    sub: Option<&str>,
) -> Option<String> {
    match (cat, sub) {
        (Some(c), Some(s)) => Some(format!(
            "{} · {}",
            category_name(catalog, c),
            subcategory_name(catalog, s)
        )),
        (Some(c), None) => Some(category_name(catalog, c)),
        (None, Some(s)) => Some(subcategory_name(catalog, s)),
        (None, None) => None,
    }
}

fn item_name(catalog: &GameCatalog, id: &str) -> String {
    catalog
        .items
        .get(id)
        .map_or_else(|| short_id(id).to_string(), |i| i.display_name.clone())
}

fn recipe_or_entity_name(catalog: &GameCatalog, id: &str) -> String {
    if let Some(r) = catalog.woodcutting_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.mining_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.fishing_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.artisan_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.cooking_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.herblore_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.firemaking_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(a) = catalog.hunting_animals.get(id) {
        return a.display_name.clone();
    }
    if let Some(e) = catalog.enemies.get(id) {
        return e.display_name.clone();
    }
    if let Some(c) = catalog.agility_courses.get(id) {
        return c.display_name.clone();
    }
    if let Some(r) = catalog.farming_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(a) = catalog.ranching_animals.get(id) {
        return a.display_name.clone();
    }
    if let Some(c) = catalog.astrology_constellations.get(id) {
        return c.display_name.clone();
    }
    if let Some(m) = catalog.slayer_masters.get(id) {
        return m.display_name.clone();
    }
    if let Some(i) = catalog.items.get(id) {
        return i.display_name.clone();
    }
    short_id(id).to_string()
}

/// Evaluates a `ConditionGoal` directly against `profile` to obtain `(current, target, completed, title)`.
fn evaluate_condition_goal_progress(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    raw_cond: &serde_json::Value,
) -> (f64, f64, bool, String) {
    let ctype = raw_cond
        .get("Type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let data = raw_cond.get("Data");
    let d_str = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_str)
    };
    let d_f64 = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_f64)
    };

    // Exact requirement evaluation for `completed`
    let lookup = catalog.acquisition_index.lookup();
    let req_met = serde_json::from_value::<RawTypedData>(raw_cond.clone())
        .ok()
        .is_some_and(|typed| {
            let mut scratch = Vec::new();
            let reqs = parse_requirements(&[typed], "MasteryRush.ConditionGoal", &mut scratch);
            evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked()
        });

    match ctype {
        "MelvorBase:ItemStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let item = d_str("Item").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .item_statistics
                .get(stat)
                .and_then(|m| m.get(item))
                .copied()
                .unwrap_or(0.0);
            let title = format!("Obtain {} {}", target as u64, item_name(catalog, item));
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:Level" => {
            let skill_id = data
                .and_then(|d| d.get("Component"))
                .and_then(|c| c.get("Entity"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let target_lvl = d_f64("Level").unwrap_or(1.0).max(1.0) as u32;
            let cur_lvl = profile.skill_level(skill_id);
            let sname = catalog.skills.get(skill_id).map_or_else(
                || short_id(skill_id).to_string(),
                |s| s.display_name.clone(),
            );
            let title = format!("Reach {sname} Level {target_lvl}");
            (
                (cur_lvl as f64).min(target_lvl as f64),
                target_lvl as f64,
                req_met || cur_lvl >= target_lvl,
                title,
            )
        }
        "MelvorBase:AgilityCourseStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let course = d_str("Course").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .agility_course_statistics
                .get(stat)
                .and_then(|m| m.get(course))
                .copied()
                .unwrap_or(0.0);
            let title = format!(
                "Complete {} laps of {}",
                target as u64,
                recipe_or_entity_name(catalog, course)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AgilityTechniqueLevel" => {
            let tech = d_str("Technique").unwrap_or("");
            let target = d_f64("Level").unwrap_or(1.0).max(1.0);
            let cur = profile
                .agility_techniques
                .get(tech)
                .map_or(1.0, |p| p.level as f64);
            let tname = catalog
                .agility_techniques
                .get(tech)
                .map_or_else(|| short_id(tech).to_string(), |t| t.display_name.clone());
            let title = format!("Reach {tname} Technique Lv {}", target as u32);
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:SlayerMasterStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let master = d_str("Master").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .slayer_master_statistics
                .get(stat)
                .and_then(|m| m.get(master))
                .copied()
                .unwrap_or(0.0);
            let title = format!(
                "Complete {} {} Slayer tasks",
                target as u64,
                recipe_or_entity_name(catalog, master)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:RanchingAnimalStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let animal = d_str("Animal").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .ranching_animal_statistics
                .get(stat)
                .and_then(|m| m.get(animal))
                .copied()
                .unwrap_or(0.0);
            let title = format!(
                "{} ({} {})",
                short_id(stat),
                target as u64,
                recipe_or_entity_name(catalog, animal)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AstrologyEventStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let ev = d_str("Event").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .astrology_event_statistics
                .get(stat)
                .and_then(|m| m.get(ev))
                .copied()
                .unwrap_or(0.0);
            let title = format!("Observe {} ({}×)", short_id(ev), target as u64);
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AstrologyMinorNodeUnlockCount" => {
            let cid = d_str("Constellation").unwrap_or("");
            let target = d_f64("Count").unwrap_or(1.0).max(1.0);
            let cur = profile
                .astrology_constellations
                .get(cid)
                .map_or(0.0, |c| c.unlocked_minor_nodes.len() as f64);
            let title = format!(
                "Unlock {} minor nodes in {}",
                target as u64,
                recipe_or_entity_name(catalog, cid)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AstrologyMajorNodeUnlockCount" => {
            let cid = d_str("Constellation").unwrap_or("");
            let target = d_f64("Count").unwrap_or(1.0).max(1.0);
            let cur = profile
                .astrology_constellations
                .get(cid)
                .map_or(0.0, |c| c.unlocked_major_nodes.len() as f64);
            let title = format!(
                "Unlock {} major nodes in {}",
                target as u64,
                recipe_or_entity_name(catalog, cid)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:PetUnlocked" => {
            let pet = d_str("Pet").unwrap_or("");
            let pname = catalog
                .pets
                .get(pet)
                .map_or_else(|| short_id(pet).to_string(), |p| p.display_name.clone());
            let title = format!("Unlock Pet: {pname}");
            (if req_met { 1.0 } else { 0.0 }, 1.0, req_met, title)
        }
        "MelvorBase:ValueStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile.simple_statistics.get(stat).copied().unwrap_or(0.0);
            let title = format!("{}: {}", short_id(stat), target as u64);
            (cur.min(target), target, req_met || cur >= target, title)
        }
        _ => {
            let target = d_f64("Count")
                .or_else(|| d_f64("Value"))
                .unwrap_or(1.0)
                .max(1.0);
            let title = format!("{} ({})", short_id(ctype), target as u64);
            (if req_met { target } else { 0.0 }, target, req_met, title)
        }
    }
}

fn describe_active_goal(catalog: &GameCatalog, goal: &serde_json::Value) -> String {
    let gt = goal_type(goal);
    let max_p = goal_max_progress(goal).unwrap_or(1.0).round() as u64;
    match gt {
        "MelvorBase:WoodcuttingCutTree" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any tree".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Cut {max_p} {r}")
        }
        "MelvorBase:WoodcuttingDamageTree" => format!("Deal {max_p} Woodcutting tree damage"),
        "MelvorBase:WoodcuttingInstantCut" => format!("Trigger {max_p} Instant Tree Cuts"),
        "MelvorBase:MiningMineRock" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any rock".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Mine {max_p} {r}")
        }
        "MelvorBase:MiningEarlyBreak" => format!("Trigger {max_p} Early Rock Breaks"),
        "MelvorBase:FishingFishRecipe" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any fishing spot".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Fish {max_p}× at {r}")
        }
        "MelvorBase:FiremakingBurnRecipe" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any logs".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Burn {max_p} {r}")
        }
        "MelvorBase:CookRecipe" => {
            let r = goal_str(goal, "Recipe")
                .map(|id| recipe_or_entity_name(catalog, id))
                .or_else(|| {
                    format_cat_subcat(
                        catalog,
                        goal_str(goal, "Category"),
                        goal_str(goal, "Subcategory"),
                    )
                })
                .unwrap_or_else(|| "any food".to_string());
            format!("Cook {max_p} {r}")
        }
        "MelvorBase:ArtisanCreateRecipe" => {
            let r = goal_str(goal, "Recipe")
                .map(|id| recipe_or_entity_name(catalog, id))
                .or_else(|| {
                    format_cat_subcat(
                        catalog,
                        goal_str(goal, "Category"),
                        goal_str(goal, "Subcategory"),
                    )
                })
                .unwrap_or_else(|| "any recipe".to_string());
            format!("Craft {max_p} {r}")
        }
        "MelvorBase:ArtisanCompleteStep" => {
            let r = goal_str(goal, "Recipe")
                .map(|id| recipe_or_entity_name(catalog, id))
                .or_else(|| {
                    format_cat_subcat(
                        catalog,
                        goal_str(goal, "Category"),
                        goal_str(goal, "Subcategory"),
                    )
                })
                .unwrap_or_else(|| "crafting".to_string());
            format!("Complete {max_p} steps ({r})")
        }
        "MelvorBase:ArtisanCreateRecipeGoalCategory" => {
            let gc = goal_str(goal, "GoalCategory").map_or("recipes", short_id);
            format!("Craft {max_p} {gc}")
        }
        "MelvorBase:ArtisanSkipStep" => format!("Skip {max_p} crafting steps"),
        "MelvorBase:ArtisanPreserveItem"
        | "MelvorBase:PreserveHerbloreItem"
        | "MelvorBase:PreserveCookingItem" => {
            let it = goal_str(goal, "Item")
                .map_or_else(|| "any ingredient".to_string(), |id| item_name(catalog, id));
            format!("Preserve {max_p} {it}")
        }
        "MelvorBase:HerbloreBrewPotionGroup" => {
            let grp = goal_str(goal, "PotionGroup").map_or_else(
                || "potions".to_string(),
                |id| {
                    catalog
                        .herblore_potion_groups
                        .get(id)
                        .map_or_else(|| short_id(id).to_string(), |g| g.display_name.clone())
                },
            );
            let pot = goal_str(goal, "Potency")
                .map(|id| {
                    catalog
                        .herblore_potion_potencies
                        .get(id)
                        .map_or_else(|| short_id(id).to_string(), |p| p.display_name.clone())
                })
                .unwrap_or_default();
            if pot.is_empty() {
                format!("Brew {max_p} {grp}")
            } else {
                format!("Brew {max_p} {grp} ({pot})")
            }
        }
        "MelvorBase:HerbloreBrewPotionCategory" => {
            let cat = goal_str(goal, "Category")
                .map_or_else(|| "potions".to_string(), |id| category_name(catalog, id));
            let pot = goal_str(goal, "Potency")
                .map(|id| {
                    catalog
                        .herblore_potion_potencies
                        .get(id)
                        .map_or_else(|| short_id(id).to_string(), |p| p.display_name.clone())
                })
                .unwrap_or_default();
            if pot.is_empty() {
                format!("Brew {max_p} {cat}")
            } else {
                format!("Brew {max_p} {cat} ({pot})")
            }
        }
        "MelvorBase:HuntingTrapAnimal" => {
            let a = goal_str(goal, "Animal").map_or_else(
                || "any animal".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Trap {max_p} {a}")
        }
        "MelvorBase:HuntingTrapAnimalLocation" => {
            let loc = goal_str(goal, "Location").map_or("any location", short_id);
            format!("Trap {max_p} animals in {loc}")
        }
        "MelvorBase:ThievingPickpocketTargetType" => {
            let loc = goal_str(goal, "Location")
                .map(short_id)
                .unwrap_or("any location");
            let tt = goal_str(goal, "TargetType")
                .map(short_id)
                .unwrap_or("targets");
            format!("Pickpocket {max_p} {tt} ({loc})")
        }
        "MelvorBase:FarmingHarvestRecipe" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any crop".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Harvest {max_p} {r}")
        }
        "MelvorBase:RanchingPetAnimal" => format!("Pet {max_p} Ranching animals"),
        "MelvorBase:ActionGainItemValue" => format!("Gain {max_p} GP worth of items"),
        "MelvorBase:CombatKillEnemy" => {
            let e = goal_str(goal, "Enemy")
                .map(|id| recipe_or_entity_name(catalog, id))
                .unwrap_or_else(|| {
                    if let Some(min_lv) = extract_min_enemy_combat_level(goal) {
                        format!("Lv {min_lv}+ enemies")
                    } else {
                        "enemies".to_string()
                    }
                });
            format!("Kill {max_p} {e}")
        }
        "MelvorBase:CombatDamageEnemy" => format!("Deal {max_p} Combat damage"),
        "MelvorBase:CombatEvadeAttacks" => format!("Evade {max_p} enemy attacks"),
        "MelvorBase:CombatSingleHitDamage" => {
            let min_d = goal_f64(goal, "MinDamage").unwrap_or(0.0).round() as u64;
            format!("Land {max_p} hits of {min_d}+ damage")
        }
        "MelvorBase:CombatKillEnemyTime" => {
            let e = goal_str(goal, "Enemy").map_or_else(
                || "boss".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            let sec = goal_f64(goal, "TimeMS").unwrap_or(0.0) / 1000.0;
            format!("Kill {e} in under {sec:.0}s")
        }
        "MelvorBase:SpendPrayerCurrency" => format!("Spend {max_p} Prayer Points"),
        "MelvorBase:CombatHealFromAutoEat" => format!("Heal {max_p} HP via Auto-Eat"),
        "MelvorBase:CombatStealHitpoints" => format!("Heal {max_p} HP via Lifesteal"),
        "MelvorBase:CombatDamageDealtByEffect" => format!("Deal {max_p} status-effect damage"),
        "MelvorBase:CombatApplyEffect" => format!("Apply {max_p} combat status effects"),
        "MelvorBase:CombatDamageNegatedByWard" => format!("Block {max_p} damage with Ward"),
        _ => format!("{} ({max_p})", short_id(gt)),
    }
}

fn extract_min_enemy_combat_level(goal: &serde_json::Value) -> Option<u32> {
    let conds = goal.get("Data")?.get("Conditions")?.as_array()?;
    for c in conds {
        if c.get("Type").and_then(serde_json::Value::as_str)
            == Some("MelvorBase:EnemyCombatLevelCondition")
            && let Some(lv) = c
                .get("Data")
                .and_then(|d| d.get("MinCombatLevel"))
                .and_then(serde_json::Value::as_u64)
        {
            return Some(lv as u32);
        }
    }
    None
}

fn estimate_enemy_combat_level(e: &mi2_data::Enemy) -> u32 {
    let atk = e.levels.get("MelvorBase:Attack").copied().unwrap_or(1) as f64;
    let str_l = e.levels.get("MelvorBase:Strength").copied().unwrap_or(1) as f64;
    let def = e.levels.get("MelvorBase:Defence").copied().unwrap_or(1) as f64;
    let hp = e.levels.get("MelvorBase:Hitpoints").copied().unwrap_or(10) as f64;
    let rng = e.levels.get("MelvorBase:Ranged").copied().unwrap_or(1) as f64;
    let mag = e.levels.get("MelvorBase:Magic").copied().unwrap_or(1) as f64;
    let base = 0.25 * (def + hp);
    let melee = 0.325 * (atk + str_l);
    let ranged = 0.325 * (rng * 1.5);
    let magic = 0.325 * (mag * 1.5);
    (base + melee.max(ranged).max(magic)).floor().max(1.0) as u32
}

/// Precomputes real simulated rates (honoring player stats, gear, potions, Astrology, Mastery,
/// and upstream gathering/crafting time under `use_bank_stock`) for all unlocked activities in
/// `skill_id`, in parallel across all CPU cores.
fn precompute_skill_activity_rates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    use_bank_stock: bool,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<Vec<ActivityRate>, SimError> {
    let lookup = catalog.acquisition_index.lookup();

    // Collect unlocked candidate specs for this skill
    struct CandSpec {
        target: ChainTarget,
        target_id: String,
        display_name: String,
        priority_fish_name: Option<String>,
        icon: String,
        category: Option<String>,
        subcategory: Option<String>,
        goal_categories: Vec<String>,
        potion_group: Option<String>,
        potency_id: Option<String>,
        location_id: Option<String>,
        thieving_target_type: Option<String>,
        enemy_combat_level: u32,
        needs_chain_eval: bool,
    }

    let mut specs: Vec<CandSpec> = Vec::new();
    let is_combat_skill = catalog.skills.get(skill_id).is_some_and(|s| s.is_combat)
        || skill_id == "MelvorBase:Combat";

    if skill_id == "MelvorBase:Woodcutting" {
        for r in catalog.woodcutting_recipes.values() {
            let reqs = catalog.effective_woodcutting_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Mining" {
        for r in catalog.mining_recipes.values() {
            let reqs = catalog.effective_mining_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Mining {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Fishing" {
        for r in catalog.fishing_recipes.values() {
            let reqs = catalog.effective_fishing_recipe_requirements(r);
            if !evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                continue;
            }
            let priority_unlocked = catalog
                .fishing_locations
                .get(&r.location)
                .is_none_or(|loc| {
                    loc.priority_requirements.is_empty()
                        || evaluate_requirements_with_lookup(
                            &loc.priority_requirements,
                            profile,
                            lookup,
                        )
                        .is_unlocked()
                });
            if priority_unlocked && !r.random_products.is_empty() {
                let mut seen_fish: BTreeSet<&str> = BTreeSet::new();
                for prod in &r.random_products {
                    if !seen_fish.insert(prod.item_id.as_str()) {
                        continue;
                    }
                    let fish_name = item_name(catalog, &prod.item_id);
                    specs.push(CandSpec {
                        target: ChainTarget::SkillAction(SkillActionTarget::Fishing {
                            recipe_id: r.id.clone(),
                            priority_product_id: Some(prod.item_id.clone()),
                        }),
                        target_id: r.id.clone(),
                        display_name: r.display_name.clone(),
                        priority_fish_name: Some(fish_name),
                        icon: r.icon.clone(),
                        category: Some(r.location.clone()),
                        subcategory: r.subcategory.clone(),
                        goal_categories: Vec::new(),
                        potion_group: None,
                        potency_id: None,
                        location_id: None,
                        thieving_target_type: None,
                        enemy_combat_level: 0,
                        needs_chain_eval: false,
                    });
                }
            } else {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Fishing {
                        recipe_id: r.id.clone(),
                        priority_product_id: None,
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: Some(r.location.clone()),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Cooking" {
        for r in catalog.cooking_recipes.values() {
            let reqs = catalog.effective_cooking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Cooking {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    } else if skill_id == "MelvorBase:Herblore" {
        for r in catalog.herblore_recipes.values() {
            let reqs = catalog.effective_herblore_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: r.potion_group.clone(),
                    potency_id: r.potency.clone(),
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    } else if skill_id == "MelvorBase:Firemaking" {
        for r in catalog.firemaking_recipes.values() {
            let reqs = catalog.effective_firemaking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    } else if skill_id == "MelvorBase:Hunting" {
        for a in catalog.hunting_animals.values() {
            let reqs = catalog.effective_hunting_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Hunting {
                        animal_id: a.id.clone(),
                    }),
                    target_id: a.id.clone(),
                    display_name: a.display_name.clone(),
                    priority_fish_name: None,
                    icon: a.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: Some(a.location.clone()),
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Agility" {
        for c in catalog.agility_courses.values() {
            if evaluate_requirements_with_lookup(&c.requirements, profile, lookup).is_unlocked()
                && let Some(path_id) = c.paths.first()
            {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                        course_id: c.id.clone(),
                        path_id: path_id.clone(),
                    }),
                    target_id: c.id.clone(),
                    display_name: c.display_name.clone(),
                    priority_fish_name: None,
                    icon: c.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Thieving" {
        for r in catalog.thieving_recipes.values() {
            let reqs = catalog.effective_thieving_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Thieving {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: Some(r.category.clone()),
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: Some(r.category.clone()),
                    thieving_target_type: r.recipe_type.clone(),
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Astrology" {
        for c in catalog.astrology_constellations.values() {
            if evaluate_requirements_with_lookup(&c.requirements, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Astrology {
                        constellation_id: c.id.clone(),
                    }),
                    target_id: c.id.clone(),
                    display_name: c.display_name.clone(),
                    priority_fish_name: None,
                    icon: c.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Farming" {
        for r in catalog.farming_recipes.values() {
            let reqs = catalog.effective_farming_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::Passive(PassiveTarget::Farming {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: Some(r.category.clone()),
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Ranching" {
        for a in catalog.ranching_animals.values() {
            let reqs = catalog.effective_ranching_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::Passive(PassiveTarget::Ranching {
                        animal_id: a.id.clone(),
                        target_item_id: None,
                    }),
                    target_id: a.id.clone(),
                    display_name: a.display_name.clone(),
                    priority_fish_name: None,
                    icon: a.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Slayer" {
        for m in catalog.slayer_masters.values() {
            if evaluate_requirements_with_lookup(&m.unlock_requirements, profile, lookup)
                .is_unlocked()
            {
                specs.push(CandSpec {
                    target: ChainTarget::Combat(CombatTarget::SlayerMaster(m.id.clone())),
                    target_id: m.id.clone(),
                    display_name: m.display_name.clone(),
                    priority_fish_name: None,
                    icon: m.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if is_combat_skill {
        let mut seen_enemies: BTreeSet<String> = BTreeSet::new();
        for area in catalog.combat_areas.values() {
            if !evaluate_requirements_with_lookup(&area.unlock_requirements, profile, lookup)
                .is_unlocked()
            {
                continue;
            }
            for eid in &area.enemies {
                if !seen_enemies.insert(eid.clone()) {
                    continue;
                }
                let Some(enemy) = catalog.enemies.get(eid) else {
                    continue;
                };
                if !evaluate_requirements_with_lookup(&enemy.requirements, profile, lookup)
                    .is_unlocked()
                {
                    continue;
                }
                specs.push(CandSpec {
                    target: ChainTarget::Combat(CombatTarget::EnemyInArea {
                        enemy_id: eid.clone(),
                        area_id: area.id.clone(),
                    }),
                    target_id: eid.clone(),
                    display_name: enemy.display_name.clone(),
                    priority_fish_name: None,
                    icon: enemy.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: Some(area.id.clone()),
                    thieving_target_type: None,
                    enemy_combat_level: estimate_enemy_combat_level(enemy),
                    needs_chain_eval: false,
                });
            }
        }
    } else {
        // Multi-step Artisan skills (Smithing, Fletching, Crafting, Runecrafting, Beastcrafting)
        for r in catalog.artisan_recipes.values() {
            if r.skill_id != skill_id {
                continue;
            }
            let reqs = catalog.effective_artisan_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
                        skill_id: r.skill_id.clone(),
                        recipe_id: r.id.clone(),
                        alternative_reward_mode_id: None,
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: r.goal_categories.clone(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    }

    let results: Result<Vec<Option<ActivityRate>>, SimError> = specs
        .par_iter()
        .map(|spec| {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            // Common random numbers per `target_id` so Fishing priority fish variants at the same
            // spot experience identical catch intervals and tie-break cleanly on GP/hr!
            let mut h: u64 = 0x51A7_E910_9E37_79B9;
            for b in spec.target_id.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(0x1000_0000_01B3);
            }
            let seed = h;
            match &spec.target {
                ChainTarget::SkillAction(sa) => {
                    let loadout = profile.loadout_for_skill(sa.skill_id());
                    let sim_cfg = SkillSimConfig {
                        stop_condition: StopCondition::DurationHours(1.0),
                        progression_mode: ProgressionMode::FrozenSnapshot,
                        max_duration_hours: 2.0,
                        enforce_ingredient_stock: false,
                        stop_on_death: true,
                        time_weather: Some(profile.time_weather.clone()),
                        ..SkillSimConfig::default()
                    };
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let res =
                        simulate_skill_trial(catalog, profile, &loadout, sa, &sim_cfg, &mut rng);
                    let h = res.elapsed_hours.max(1e-6);

                    // If crafting recipe needs upstream ingredients, evaluate chain time multiplier
                    // so No-Bank (or bank-depleted) crafting honestly includes gathering/sub-crafting time!
                    let mut time_scale = 1.0_f64;
                    let mut upstream_share = 0.0_f64;
                    if spec.needs_chain_eval {
                        let req = ChainRequest {
                            target: spec.target.clone(),
                            mode: CalcMode::SteadyState,
                            objective: ObjectiveMetric::FastestTime,
                            denominator: RateDenominator::ActiveTime,
                            progression_mode: Some(ProgressionMode::FrozenSnapshot),
                            profile: profile.clone(),
                            node_overrides: BTreeMap::new(),
                            keep_byproducts: BTreeSet::new(),
                            preview_locked: false,
                            steady_state_hours: 2.0,
                            stage1_trials: 4,
                            stage2_trials: 4,
                            use_bank_for_submaterials: use_bank_stock,
                            displace_global_buffs: Some(false),
                            afk_schedule: None,
                            time_weather: Some(profile.time_weather.clone()),
                            seed,
                            target_skill_id: Some(skill_id.to_string()),
                        };
                        if let Ok(plan) = resolve_dag_plan(catalog, &req, cache) {
                            let sample =
                                simulate_chain_trial(catalog, &req, &plan, cache, seed, false);
                            let rep = aggregate_chain_trials(catalog, &req, &plan, &[sample], 1);
                            let total_h = rep.active_hours.max(1e-9);
                            let root_h = rep.root.active_hours.max(1e-9);
                            if total_h > root_h * 1.01 {
                                time_scale = root_h / total_h;
                                upstream_share = ((total_h - root_h) / total_h).clamp(0.0, 0.99);
                            }
                        }
                    }

                    let mut items_per_hr: HashMap<String, f64> = HashMap::new();
                    let mut value_per_hr = 0.0;
                    for (iid, &q) in res
                        .items_produced
                        .iter()
                        .chain(res.byproducts_produced.iter())
                    {
                        let rate = (q as f64 / h) * time_scale;
                        *items_per_hr.entry(iid.clone()).or_insert(0.0) += rate;
                        let sell = catalog
                            .items
                            .get(iid)
                            .map_or(0.0, |i| i.sells_for.quantity.max(0) as f64);
                        value_per_hr += rate * sell;
                    }
                    let xp_per_hr = (res
                        .xp_gained
                        .get(skill_id)
                        .copied()
                        .unwrap_or_else(|| res.xp_gained.values().sum())
                        / h)
                        * time_scale;
                    let actions_per_hr = (res.actions_completed as f64 / h) * time_scale;
                    let outputs_per_hr = ((res.items_produced.values().sum::<u64>() as f64 / h)
                        * time_scale)
                        .max(actions_per_hr);
                    let steps_per_hr = (res.sub_actions_performed as f64 / h) * time_scale;
                    let preservation_per_hr = (res.preservation_procs as f64 / h) * time_scale;
                    let astrology_knowledge_per_hr =
                        (res.astrology_knowledge_gained.values().sum::<f64>() / h) * time_scale;
                    let astrology_events_per_hr: HashMap<String, f64> = res
                        .astrology_events_triggered
                        .iter()
                        .map(|(k, &v)| (k.clone(), (v as f64 / h) * time_scale))
                        .collect();
                    let agility_technique_xp_per_hr: HashMap<String, f64> = res
                        .agility_technique_xp_gained
                        .iter()
                        .map(|(k, &v)| (k.clone(), (v / h) * time_scale))
                        .collect();

                    // Estimate instant cut / early break / skip step rate (~5% of actions baseline fallback if not directly tracked)
                    let instant_or_skip_per_hr = (actions_per_hr * 0.05).max(steps_per_hr * 0.02);

                    Ok(Some(ActivityRate {
                        target: spec.target.clone(),
                        target_id: spec.target_id.clone(),
                        display_name: spec.display_name.clone(),
                        priority_fish_name: spec.priority_fish_name.clone(),
                        icon: spec.icon.clone(),
                        category: spec.category.clone(),
                        subcategory: spec.subcategory.clone(),
                        goal_categories: spec.goal_categories.clone(),
                        potion_group: spec.potion_group.clone(),
                        potency_id: spec.potency_id.clone(),
                        location_id: spec.location_id.clone(),
                        thieving_target_type: spec.thieving_target_type.clone(),
                        enemy_combat_level: 0,
                        is_safe_combat: true,
                        actions_per_hr,
                        outputs_per_hr,
                        steps_per_hr,
                        xp_per_hr,
                        value_per_hr,
                        preservation_per_hr,
                        instant_or_skip_per_hr,
                        items_per_hr,
                        damage_per_hr: 0.0,
                        evades_per_hr: 0.0,
                        max_single_hit: 0.0,
                        kill_time_ms: 0.0,
                        prayer_spent_per_hr: 0.0,
                        auto_eat_heal_per_hr: 0.0,
                        lifesteal_per_hr: 0.0,
                        astrology_knowledge_per_hr,
                        astrology_events_per_hr,
                        agility_technique_xp_per_hr,
                        upstream_time_share: upstream_share,
                    }))
                }
                ChainTarget::Passive(pt) => {
                    let demand = PassiveDemand {
                        demand_id: "mastery_rush".to_string(),
                        target: pt.clone(),
                        target_quantity: 20,
                        duration_hours_cap: Some(24.0),
                        ..PassiveDemand::farming("", 20)
                    };
                    let displace = profile.farming.displace_global_buffs
                        || profile.ranching.displace_global_buffs;
                    let plan = partition_passive_slots(
                        catalog,
                        profile,
                        &[demand],
                        &profile.afk_schedule,
                        displace,
                    );
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let res = simulate_passive_trial(catalog, profile, &plan, &mut rng);
                    let h = res.passive_wall_hours.max(1e-6);
                    let mut items_per_hr: HashMap<String, f64> = HashMap::new();
                    let mut value_per_hr = 0.0;
                    for (iid, &q) in res.products.iter().chain(res.byproducts.iter()) {
                        let rate = q as f64 / h;
                        *items_per_hr.entry(iid.clone()).or_insert(0.0) += rate;
                        let sell = catalog
                            .items
                            .get(iid)
                            .map_or(0.0, |i| i.sells_for.quantity.max(0) as f64);
                        value_per_hr += rate * sell;
                    }
                    let harvests = res.harvests_completed.values().copied().sum::<u64>() as f64;
                    let xp_per_hr = res.xp_by_skill.values().sum::<f64>() / h;
                    Ok(Some(ActivityRate {
                        target: spec.target.clone(),
                        target_id: spec.target_id.clone(),
                        display_name: spec.display_name.clone(),
                        priority_fish_name: spec.priority_fish_name.clone(),
                        icon: spec.icon.clone(),
                        category: spec.category.clone(),
                        subcategory: None,
                        goal_categories: Vec::new(),
                        potion_group: None,
                        potency_id: None,
                        location_id: None,
                        thieving_target_type: None,
                        enemy_combat_level: 0,
                        is_safe_combat: true,
                        actions_per_hr: harvests / h,
                        outputs_per_hr: (res.products.values().sum::<u64>() as f64 / h)
                            .max(harvests / h),
                        steps_per_hr: harvests / h,
                        xp_per_hr,
                        value_per_hr,
                        preservation_per_hr: 0.0,
                        instant_or_skip_per_hr: 0.0,
                        items_per_hr,
                        damage_per_hr: 0.0,
                        evades_per_hr: 0.0,
                        max_single_hit: 0.0,
                        kill_time_ms: 0.0,
                        prayer_spent_per_hr: 0.0,
                        auto_eat_heal_per_hr: 0.0,
                        lifesteal_per_hr: 0.0,
                        astrology_knowledge_per_hr: 0.0,
                        astrology_events_per_hr: HashMap::new(),
                        agility_technique_xp_per_hr: HashMap::new(),
                        upstream_time_share: 0.0,
                    }))
                }
                ChainTarget::Combat(ct) => {
                    let loadout = profile.loadout_for_skill("MelvorBase:Combat");
                    let cfg = CombatSimConfig {
                        progression_mode: ProgressionMode::FrozenSnapshot,
                        stop_on_death: true,
                        max_duration_hours: 1.0,
                        time_weather: Some(profile.time_weather.clone()),
                        populate_bracket_cache: false,
                        ..CombatSimConfig::default()
                    };
                    match ct {
                        CombatTarget::EnemyInArea { enemy_id, area_id } => {
                            let Some(sum) = build_encounter_summary(
                                catalog,
                                profile,
                                &loadout,
                                enemy_id,
                                Some(area_id),
                                false,
                            ) else {
                                return Ok(None);
                            };
                            let avg_hit = 0.5
                                * (sum.player_snapshot.min_hit + sum.player_effective_max_hit)
                                    as f64;
                            let crit_mult = 1.0
                                + sum.player_snapshot.crit_chance.clamp(0.0, 1.0)
                                    * (sum.player_snapshot.crit_multiplier - 1.0).max(0.0);
                            let p_int_s =
                                (sum.player_snapshot.attack_interval_ms / 1000.0).max(0.2);
                            let p_dps =
                                (sum.player_hit_chance.clamp(0.0, 1.0) * avg_hit * crit_mult)
                                    / p_int_s;
                            if p_dps <= 1e-6 {
                                return Ok(None);
                            }
                            let enemy_ehp = (sum.enemy_snapshot.max_hitpoints
                                + sum.enemy_snapshot.max_ward)
                                .max(1) as f64;
                            let fight_s = enemy_ehp / p_dps;
                            let spawn_s = (sum.spawn_interval_ms / 1000.0).max(0.0);
                            let total_s = (fight_s + spawn_s).max(0.1);
                            let kph = 3600.0 / total_s;
                            let active_ratio = fight_s / total_s;
                            let e_int_s = (sum.enemy_snapshot.attack_interval_ms / 1000.0).max(0.2);
                            let enemy_attacks_hr = (3600.0 * active_ratio) / e_int_s;
                            let evades_per_hr =
                                enemy_attacks_hr * (1.0 - sum.enemy_hit_chance.clamp(0.0, 1.0));
                            let e_avg_hit = 0.5
                                * (sum.enemy_snapshot.min_hit + sum.enemy_effective_max_hit) as f64;
                            let dmg_taken_hr =
                                enemy_attacks_hr * sum.enemy_hit_chance.clamp(0.0, 1.0) * e_avg_hit;
                            let lifesteal_per_hr =
                                (kph * enemy_ehp) * sum.player_snapshot.lifesteal.max(0.0);
                            let xp_per_hr = kph * enemy_ehp * 0.4;
                            let prayer_cost_per_attack: f64 = loadout
                                .prayers
                                .values()
                                .filter_map(|pid| catalog.prayers.get(pid))
                                .map(|p| p.cost.quantity.max(0) as f64)
                                .sum();
                            let player_attacks_hr = (3600.0 * active_ratio) / p_int_s;

                            Ok(Some(ActivityRate {
                                target: spec.target.clone(),
                                target_id: spec.target_id.clone(),
                                display_name: spec.display_name.clone(),
                                priority_fish_name: spec.priority_fish_name.clone(),
                                icon: spec.icon.clone(),
                                category: None,
                                subcategory: None,
                                goal_categories: Vec::new(),
                                potion_group: None,
                                potency_id: None,
                                location_id: spec.location_id.clone(),
                                thieving_target_type: None,
                                enemy_combat_level: spec.enemy_combat_level,
                                is_safe_combat: !sum.lethal_oneshot_warning,
                                actions_per_hr: kph,
                                outputs_per_hr: kph,
                                steps_per_hr: player_attacks_hr,
                                xp_per_hr,
                                value_per_hr: 0.0,
                                preservation_per_hr: 0.0,
                                instant_or_skip_per_hr: 0.0,
                                items_per_hr: HashMap::new(),
                                damage_per_hr: kph * enemy_ehp,
                                evades_per_hr,
                                max_single_hit: (sum.player_effective_max_hit as f64)
                                    * sum.player_snapshot.crit_multiplier.max(1.0),
                                kill_time_ms: fight_s * 1000.0,
                                prayer_spent_per_hr: player_attacks_hr * prayer_cost_per_attack,
                                auto_eat_heal_per_hr: dmg_taken_hr,
                                lifesteal_per_hr,
                                astrology_knowledge_per_hr: 0.0,
                                astrology_events_per_hr: HashMap::new(),
                                agility_technique_xp_per_hr: HashMap::new(),
                                upstream_time_share: 0.0,
                            }))
                        }
                        CombatTarget::SlayerMaster(_) => {
                            let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                            let res = simulate_combat_trial_with_config(
                                catalog,
                                profile,
                                &loadout,
                                ct,
                                CombatStopCondition::DurationHours(0.5),
                                cache,
                                &cfg,
                                &mut rng,
                            );
                            let h = res.elapsed_hours.max(1e-6);
                            let xp_per_hr = res.xp_gained.values().sum::<f64>() / h;
                            Ok(Some(ActivityRate {
                                target: spec.target.clone(),
                                target_id: spec.target_id.clone(),
                                display_name: spec.display_name.clone(),
                                priority_fish_name: spec.priority_fish_name.clone(),
                                icon: spec.icon.clone(),
                                category: None,
                                subcategory: None,
                                goal_categories: Vec::new(),
                                potion_group: None,
                                potency_id: None,
                                location_id: None,
                                thieving_target_type: None,
                                enemy_combat_level: 0,
                                is_safe_combat: !res.lethal_oneshot_warning && res.deaths == 0,
                                actions_per_hr: (res.kills_per_hr / 25.0).max(0.01),
                                outputs_per_hr: (res.kills_per_hr / 25.0).max(0.01),
                                steps_per_hr: res.kills_per_hr,
                                xp_per_hr,
                                value_per_hr: 0.0,
                                preservation_per_hr: 0.0,
                                instant_or_skip_per_hr: 0.0,
                                items_per_hr: HashMap::new(),
                                damage_per_hr: 0.0,
                                evades_per_hr: 0.0,
                                max_single_hit: 0.0,
                                kill_time_ms: 0.0,
                                prayer_spent_per_hr: 0.0,
                                auto_eat_heal_per_hr: 0.0,
                                lifesteal_per_hr: 0.0,
                                astrology_knowledge_per_hr: 0.0,
                                astrology_events_per_hr: HashMap::new(),
                                agility_technique_xp_per_hr: HashMap::new(),
                                upstream_time_share: 0.0,
                            }))
                        }
                        _ => Ok(None),
                    }
                }
                _ => Ok(None),
            }
        })
        .collect();

    Ok(results?.into_iter().flatten().collect())
}

/// Evaluates the fastest unlocked activity in `rates` that advances `task` and returns
/// `(rate_per_hour, best_activity_ref, status, lock_reason, detail)`.
fn match_task_to_best_activity<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    task: &MasteryGuildTask,
    remaining_progress: f64,
    rates: &'a [ActivityRate],
) -> (
    f64,
    Option<&'a ActivityRate>,
    MasteryTaskStatus,
    Option<String>,
    String,
) {
    let pick_fastest = |iter: Vec<(&'a ActivityRate, f64)>| -> Option<(&'a ActivityRate, f64)> {
        let mut best: Option<(&'a ActivityRate, f64)> = None;
        for (cand, rate) in iter.into_iter().filter(|(_, r)| r.is_finite() && *r > 1e-6) {
            best = match best {
                None => Some((cand, rate)),
                Some((cur, cur_rate)) => {
                    let rel_diff = (rate - cur_rate).abs() / cur_rate.max(rate).max(1e-9);
                    let better = if rel_diff <= 0.005 {
                        // Effectively tied on task completion speed (e.g. two Priority Fish at the
                        // same Fishing spot for a spot-action task): prefer highest GP/hr fish!
                        cand.value_per_hr
                            .total_cmp(&cur.value_per_hr)
                            .then_with(|| rate.total_cmp(&cur_rate))
                            .then_with(|| cand.display_name.cmp(&cur.display_name))
                            .is_gt()
                    } else {
                        rate > cur_rate
                    };
                    if better {
                        Some((cand, rate))
                    } else {
                        Some((cur, cur_rate))
                    }
                }
            };
        }
        best
    };

    let format_activity_label = |act: &ActivityRate| -> String {
        match act.priority_fish_name.as_deref() {
            Some(fish) => format!("{} · Priority: {fish}", act.display_name),
            None => act.display_name.clone(),
        }
    };

    if task.has_trigger_goal && task.goal.is_none() && task.condition_goal.is_none() {
        return (
            0.0,
            None,
            MasteryTaskStatus::ManualOrRng,
            None,
            "Special trigger milestone (manual / one-time event)".to_string(),
        );
    }

    // 1. Active `Goal`-based task
    if let Some(goal) = &task.goal {
        let gt = goal_type(goal);
        let recipe_filter = goal_str(goal, "Recipe");
        let cat_filter = goal_str(goal, "Category");
        let subcat_filter = goal_str(goal, "Subcategory");
        let goal_cat_filter = goal_str(goal, "GoalCategory");
        let animal_filter = goal_str(goal, "Animal");
        let loc_filter = goal_str(goal, "Location");
        let target_type_filter = goal_str(goal, "TargetType");
        let potion_group_filter = goal_str(goal, "PotionGroup");
        let potency_filter = goal_str(goal, "Potency");
        let enemy_filter = goal_str(goal, "Enemy");
        let item_filter = goal_str(goal, "Item");
        let min_enemy_lv = extract_min_enemy_combat_level(goal);

        let matches_filters = |a: &ActivityRate| -> bool {
            if let Some(rf) = recipe_filter
                && a.target_id != rf
            {
                return false;
            }
            if let Some(af) = animal_filter
                && a.target_id != af
            {
                return false;
            }
            if let Some(ef) = enemy_filter
                && a.target_id != ef
            {
                return false;
            }
            if let Some(cf) = cat_filter
                && a.category.as_deref() != Some(cf)
            {
                return false;
            }
            if let Some(scf) = subcat_filter
                && a.subcategory.as_deref() != Some(scf)
            {
                return false;
            }
            if let Some(gcf) = goal_cat_filter
                && !a.goal_categories.iter().any(|g| g == gcf)
            {
                return false;
            }
            if let Some(lf) = loc_filter
                && a.location_id.as_deref() != Some(lf)
            {
                return false;
            }
            if let Some(ttf) = target_type_filter
                && a.thieving_target_type.as_deref() != Some(ttf)
            {
                return false;
            }
            if let Some(pgf) = potion_group_filter
                && a.potion_group.as_deref() != Some(pgf)
            {
                return false;
            }
            if let Some(pf) = potency_filter
                && a.potency_id.as_deref() != Some(pf)
            {
                return false;
            }
            if let Some(min_lv) = min_enemy_lv
                && a.enemy_combat_level < min_lv
            {
                return false;
            }
            true
        };

        let use_output_qty = goal_bool(goal, "UseOutputQuantity");
        let scored: Vec<(&ActivityRate, f64)> = rates
            .iter()
            .filter(|a| matches_filters(a))
            .filter_map(|a| {
                let r = match gt {
                    "MelvorBase:WoodcuttingCutTree"
                    | "MelvorBase:MiningMineRock"
                    | "MelvorBase:FishingFishRecipe"
                    | "MelvorBase:FiremakingBurnRecipe"
                    | "MelvorBase:CookRecipe"
                    | "MelvorBase:ArtisanCreateRecipe"
                    | "MelvorBase:ArtisanCreateRecipeGoalCategory"
                    | "MelvorBase:HerbloreBrewPotionGroup"
                    | "MelvorBase:HerbloreBrewPotionCategory"
                    | "MelvorBase:HuntingTrapAnimal"
                    | "MelvorBase:HuntingTrapAnimalLocation"
                    | "MelvorBase:ThievingPickpocketTargetType"
                    | "MelvorBase:FarmingHarvestRecipe" => {
                        if use_output_qty {
                            a.outputs_per_hr
                        } else {
                            a.actions_per_hr
                        }
                    }
                    "MelvorBase:ArtisanCompleteStep" => a.steps_per_hr.max(a.actions_per_hr),
                    "MelvorBase:WoodcuttingDamageTree" => {
                        a.steps_per_hr.max(a.actions_per_hr) * 25.0
                    }
                    "MelvorBase:WoodcuttingInstantCut"
                    | "MelvorBase:MiningEarlyBreak"
                    | "MelvorBase:ArtisanSkipStep" => a.instant_or_skip_per_hr,
                    "MelvorBase:ActionGainItemValue" => a.value_per_hr,
                    "MelvorBase:ArtisanPreserveItem"
                    | "MelvorBase:PreserveHerbloreItem"
                    | "MelvorBase:PreserveCookingItem" => {
                        if let Some(iid) = item_filter {
                            // Prefer recipes that actually consume `iid`
                            let uses_item =
                                catalog.artisan_recipes.get(&a.target_id).is_some_and(|r| {
                                    r.ingredients.items.iter().any(|iq| iq.item_id == iid)
                                }) || catalog.herblore_recipes.get(&a.target_id).is_some_and(|r| {
                                    r.ingredients.items.iter().any(|iq| iq.item_id == iid)
                                }) || catalog.cooking_recipes.get(&a.target_id).is_some_and(|r| {
                                    r.ingredients.items.iter().any(|iq| iq.item_id == iid)
                                });
                            if uses_item {
                                a.preservation_per_hr
                            } else {
                                0.0
                            }
                        } else {
                            a.preservation_per_hr
                        }
                    }
                    "MelvorBase:CombatKillEnemy" => {
                        if a.is_safe_combat {
                            a.actions_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatDamageEnemy" => {
                        if a.is_safe_combat {
                            a.damage_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatEvadeAttacks" => {
                        if a.is_safe_combat {
                            a.evades_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatSingleHitDamage" => {
                        let min_d = goal_f64(goal, "MinDamage").unwrap_or(1.0);
                        if a.is_safe_combat && a.max_single_hit >= min_d {
                            let frac = ((a.max_single_hit - min_d) / a.max_single_hit.max(1.0))
                                .clamp(0.15, 0.9);
                            a.steps_per_hr * frac
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatKillEnemyTime" => {
                        let limit_ms = goal_f64(goal, "TimeMS").unwrap_or(0.0);
                        if a.is_safe_combat && a.kill_time_ms > 0.0 && a.kill_time_ms <= limit_ms {
                            a.actions_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:SpendPrayerCurrency" => {
                        if a.is_safe_combat {
                            a.prayer_spent_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatHealFromAutoEat" => {
                        if a.is_safe_combat {
                            a.auto_eat_heal_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatStealHitpoints" => {
                        if a.is_safe_combat {
                            a.lifesteal_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:RanchingPetAnimal" => return None,
                    _ => return None,
                };
                (r > 1e-6).then_some((a, r))
            })
            .collect();

        if let Some((best, rate)) = pick_fastest(scored) {
            let detail = format!("{} ({:.0}/hr)", format_activity_label(best), rate);
            return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
        }

        // Not matched by any unlocked activity: classify as Locked vs ManualOrRng
        let target_label = recipe_filter
            .or(animal_filter)
            .or(enemy_filter)
            .map(|id| recipe_or_entity_name(catalog, id))
            .or_else(|| potion_group_filter.map(|s| short_id(s).to_string()))
            .or_else(|| cat_filter.map(|s| short_id(s).to_string()));
        if matches!(
            gt,
            "MelvorBase:RanchingPetAnimal"
                | "MelvorBase:CombatDamageDealtByEffect"
                | "MelvorBase:CombatApplyEffect"
                | "MelvorBase:CombatDamageNegatedByWard"
        ) {
            return (
                0.0,
                None,
                MasteryTaskStatus::ManualOrRng,
                None,
                "Requires specific build / manual interaction".to_string(),
            );
        }
        let reason = match target_label {
            Some(lbl) => format!("{lbl} is not yet unlocked (or unsafe in current gear)"),
            None => "Requires higher skill level, gear, or unlock".to_string(),
        };
        return (
            0.0,
            None,
            MasteryTaskStatus::Locked,
            Some(reason.clone()),
            reason,
        );
    }

    // 2. `ConditionGoal`-based task
    if let Some(cond) = &task.condition_goal {
        let ctype = cond
            .get("Type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let data = cond.get("Data");
        let d_str = |k: &str| {
            data.and_then(|d| d.get(k))
                .and_then(serde_json::Value::as_str)
        };
        let d_f64 = |k: &str| {
            data.and_then(|d| d.get(k))
                .and_then(serde_json::Value::as_f64)
        };

        match ctype {
            "MelvorBase:ItemStatistic" => {
                if let Some(iid) = d_str("Item") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter_map(|a| {
                            a.items_per_hr
                                .get(iid)
                                .copied()
                                .filter(|&r| r > 1e-6)
                                .map(|r| (a, r))
                        })
                        .collect();
                    if let Some((best, rate)) = pick_fastest(scored) {
                        let detail = format!(
                            "{} ({:.1} {}/hr)",
                            format_activity_label(best),
                            rate,
                            item_name(catalog, iid)
                        );
                        return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "No currently unlocked {} source drops {}",
                        short_id(skill_id),
                        item_name(catalog, iid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:Level" => {
                let target_lvl = d_f64("Level").unwrap_or(1.0) as u32;
                let cur_xp = profile
                    .skills
                    .get(skill_id)
                    .map_or(0.0, |p| p.xp.max(standard_xp_for_level(p.level)));
                let target_xp = standard_xp_for_level(target_lvl);
                let rem_xp = (target_xp - cur_xp).max(1.0);
                let scored: Vec<(&ActivityRate, f64)> = rates
                    .iter()
                    .filter(|a| a.xp_per_hr > 1e-6 && a.is_safe_combat)
                    .map(|a| (a, a.xp_per_hr))
                    .collect();
                if let Some((best, xp_hr)) = pick_fastest(scored) {
                    let hours = rem_xp / xp_hr;
                    let prog_per_hr = remaining_progress / hours.max(1e-6);
                    let detail = format!("{} ({:.0} XP/hr)", best.display_name, xp_hr);
                    return (
                        prog_per_hr,
                        Some(best),
                        MasteryTaskStatus::Ready,
                        None,
                        detail,
                    );
                }
            }
            "MelvorBase:AgilityCourseStatistic" => {
                if let Some(cid) = d_str("Course") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.target_id == cid && a.actions_per_hr > 1e-6)
                        .map(|a| (a, a.actions_per_hr))
                        .collect();
                    if let Some((best, laps_hr)) = pick_fastest(scored) {
                        let detail = format!("{} ({:.1} laps/hr)", best.display_name, laps_hr);
                        return (laps_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, cid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:AgilityTechniqueLevel" => {
                if let Some(tid) = d_str("Technique") {
                    let target_lv = d_f64("Level").unwrap_or(1.0) as u32;
                    let cur_xp = profile.agility_techniques.get(tid).map_or(0.0, |p| p.xp);
                    // Approximate technique XP needed using standard scaling if above current
                    let rem_xp = (standard_xp_for_level(target_lv) * 0.25 - cur_xp).max(50.0);
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter_map(|a| {
                            a.agility_technique_xp_per_hr
                                .get(tid)
                                .copied()
                                .filter(|&r| r > 1e-6)
                                .map(|r| (a, r))
                        })
                        .collect();
                    if let Some((best, txp_hr)) = pick_fastest(scored) {
                        let hours = rem_xp / txp_hr;
                        let prog_per_hr = remaining_progress / hours.max(1e-6);
                        let detail = format!("{} ({:.0} Tech XP/hr)", best.display_name, txp_hr);
                        return (
                            prog_per_hr,
                            Some(best),
                            MasteryTaskStatus::Ready,
                            None,
                            detail,
                        );
                    }
                }
            }
            "MelvorBase:SlayerMasterStatistic" => {
                if let Some(mid) = d_str("Master") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| {
                            a.target_id == mid && a.actions_per_hr > 1e-6 && a.is_safe_combat
                        })
                        .map(|a| (a, a.actions_per_hr))
                        .collect();
                    if let Some((best, tasks_hr)) = pick_fastest(scored) {
                        let detail = format!("{} ({:.2} tasks/hr)", best.display_name, tasks_hr);
                        return (tasks_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, mid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:AstrologyEventStatistic" => {
                if let Some(ev) = d_str("Event") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter_map(|a| {
                            a.astrology_events_per_hr
                                .get(ev)
                                .copied()
                                .filter(|&r| r > 1e-6)
                                .map(|r| (a, r))
                        })
                        .collect();
                    if let Some((best, ev_hr)) = pick_fastest(scored) {
                        let detail = format!("{} ({:.2} events/hr)", best.display_name, ev_hr);
                        return (ev_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                }
            }
            "MelvorBase:AstrologyMinorNodeUnlockCount"
            | "MelvorBase:AstrologyMajorNodeUnlockCount" => {
                if let Some(cid) = d_str("Constellation") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.target_id == cid && a.astrology_knowledge_per_hr > 1e-6)
                        .map(|a| (a, a.astrology_knowledge_per_hr))
                        .collect();
                    if let Some((best, k_hr)) = pick_fastest(scored) {
                        // ~250 knowledge per minor node, ~1000 per major node
                        let k_per_node = if ctype.contains("Major") {
                            1000.0
                        } else {
                            250.0
                        };
                        let nodes_hr = k_hr / k_per_node;
                        let detail = format!("{} ({:.0} Knowledge/hr)", best.display_name, k_hr);
                        return (nodes_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, cid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:RanchingAnimalStatistic" => {
                if let Some(aid) = d_str("Animal") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.target_id == aid)
                        .map(|a| (a, a.actions_per_hr.max(1.0)))
                        .collect();
                    if let Some((best, rate)) = pick_fastest(scored) {
                        let detail = format!("Raise {}", best.display_name);
                        return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, aid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            _ => {}
        }
    }

    (
        0.0,
        None,
        MasteryTaskStatus::ManualOrRng,
        None,
        "RNG / collection / manual milestone".to_string(),
    )
}

/// Solves the exact fastest combination of unlocked Mastery Guild tasks (respecting shared
/// `LinkedTask` chains so time is never double-counted) to earn at least `points_needed`.
pub fn plan_mastery_rush(
    catalog: &GameCatalog,
    req: &MasteryRushRequest,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<MasteryRushReport, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    let skill_id = req.skill_id.as_str();
    let skill_name = catalog.skills.get(skill_id).map_or_else(
        || short_id(skill_id).to_string(),
        |s| s.display_name.clone(),
    );

    let tasks: Vec<&MasteryGuildTask> = catalog
        .mastery_guild_tasks
        .values()
        .filter(|t| t.skill_id.as_deref() == Some(skill_id))
        .collect();
    let task_by_id: HashMap<&str, &MasteryGuildTask> =
        tasks.iter().map(|t| (t.id.as_str(), *t)).collect();

    let saved_for_skill = req.profile.mastery_guild_task_progress.get(skill_id);
    let has_saved_task_progress = saved_for_skill.is_some_and(|m| !m.is_empty());

    // 1. Reconstruct exact per-task `(progress, max_progress, completed)` mirroring `derive_mastery_guild_unlocks`
    let mut goal_prog: HashMap<&str, (f64, f64, bool)> = HashMap::with_capacity(tasks.len());
    for task in &tasks {
        let saved = saved_for_skill.and_then(|m| m.get(&task.id));
        if let Some(goal) = &task.goal {
            let max_p = goal_max_progress(goal).unwrap_or(1.0).max(1.0);
            let mut cur = saved.map_or(0.0, |s| s.progress);
            let mut comp = saved.is_some_and(|s| s.completed);
            if comp {
                cur = cur.max(max_p);
            }
            if cur >= max_p {
                comp = true;
            }
            goal_prog.insert(task.id.as_str(), (cur, max_p, comp));
        } else if let Some(cond) = &task.condition_goal {
            let (cur, max_p, cond_ok, _) =
                evaluate_condition_goal_progress(catalog, &req.profile, cond);
            let comp = cond_ok || saved.is_some_and(|s| s.completed);
            goal_prog.insert(
                task.id.as_str(),
                (if comp { max_p } else { cur }, max_p, comp),
            );
        } else {
            let comp = saved.is_some_and(|s| s.completed || s.trigger_met);
            goal_prog.insert(task.id.as_str(), (if comp { 1.0 } else { 0.0 }, 1.0, comp));
        }
    }

    // Propagate `LinkedTask` chains to fixed point
    let max_passes = tasks.len().max(1);
    for _ in 0..max_passes {
        let mut changed = false;
        for task in &tasks {
            let Some(linked_id) = task.linked_task.as_deref() else {
                continue;
            };
            if task.goal.is_none() {
                continue;
            }
            let Some(&(l_prog, l_max, l_comp)) = goal_prog.get(linked_id) else {
                continue;
            };
            let eff = if l_comp { l_prog.max(l_max) } else { l_prog };
            if let Some((prog, max_p, comp)) = goal_prog.get_mut(task.id.as_str())
                && eff > *prog
            {
                *prog = eff;
                if *prog >= *max_p {
                    *comp = true;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Tally points & rank thresholds
    let mut total_points: i64 = 0;
    let mut earned_points: i64 = 0;
    let mut completed_task_count = 0usize;
    for task in &tasks {
        let pts = catalog
            .mastery_guild_categories
            .get(&task.category)
            .map_or(1, |c| c.base_points);
        total_points += pts;
        let is_comp = goal_prog.get(task.id.as_str()).is_some_and(|&(_, _, c)| c);
        if is_comp {
            earned_points += pts;
            completed_task_count += 1;
        }
    }

    // Build sorted ranks + their associated MasteryGuildBonus rewards
    let mut raw_ranks: Vec<&mi2_data::MasteryGuildRank> = catalog
        .mastery_guild_ranks
        .values()
        .filter(|r| r.skill_id.as_deref() == Some(skill_id))
        .collect();
    raw_ranks.sort_by(|a, b| {
        a.point_percent_required
            .total_cmp(&b.point_percent_required)
            .then_with(|| a.id.cmp(&b.id))
    });

    // If profile has unlocked ranks recorded (e.g. from older save before per-task progress was stored),
    // ensure `earned_points` reflects at least the highest unlocked rank floor!
    if !has_saved_task_progress
        && let Some(unlocked_set) = req.profile.mastery_guild_ranks.get(skill_id)
    {
        for r in &raw_ranks {
            if unlocked_set.contains(&r.id) {
                let req_pts = ((total_points as f64) * r.point_percent_required).ceil() as i64;
                earned_points = earned_points.max(req_pts);
            }
        }
    }

    let all_ranks: Vec<MasteryRankSummary> = raw_ranks
        .iter()
        .map(|r| {
            let req_pts = ((total_points as f64) * r.point_percent_required).ceil() as i64;
            let unlocked =
                earned_points >= req_pts || req.profile.has_mastery_guild_rank(skill_id, &r.id);
            let mut reward_summaries: Vec<String> = Vec::new();
            for b in catalog.mastery_guild_bonuses.values() {
                let matches_rank = b.requirements.iter().any(|req_item| {
                    matches!(
                        &req_item.kind,
                        RequirementKind::MasteryGuildRank {
                            skill_id: bs,
                            rank_id: br
                        } if bs == skill_id && br == &r.id
                    )
                });
                if matches_rank {
                    reward_summaries.extend(format_bonus_rewards(catalog, b));
                }
            }
            MasteryRankSummary {
                id: r.id.clone(),
                display_name: r.display_name.clone(),
                point_percent_required: r.point_percent_required,
                required_points: req_pts,
                unlocked,
                reward_summaries,
            }
        })
        .collect();

    let current_rank = all_ranks.iter().rev().find(|r| r.unlocked).cloned();
    let target_rank = req
        .target_rank_id
        .as_deref()
        .and_then(|tid| all_ranks.iter().find(|r| r.id == tid).cloned())
        .or_else(|| all_ranks.iter().find(|r| !r.unlocked).cloned())
        .or_else(|| all_ranks.last().cloned());

    let points_needed = target_rank
        .as_ref()
        .map_or(0, |tr| (tr.required_points - earned_points).max(0));

    // 2. Precompute real 1:1 activity rates for all unlocked activities in this skill
    let rates = precompute_skill_activity_rates(
        catalog,
        &req.profile,
        skill_id,
        req.use_bank_stock,
        cache,
        token,
    )?;

    // Helper: resolve root task ID of any `LinkedTask` chain (with cycle guard)
    let resolve_chain_root = |start_id: &str| -> String {
        let mut cur = start_id;
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        visited.insert(cur);
        while let Some(t) = task_by_id.get(cur) {
            if let Some(prev) = t.linked_task.as_deref()
                && task_by_id.contains_key(prev)
                && visited.insert(prev)
            {
                cur = prev;
            } else {
                break;
            }
        }
        cur.to_string()
    };

    // 3. Score every incomplete Mastery Guild task
    let mut rows: Vec<MasteryRushTaskRow> = Vec::new();
    for task in &tasks {
        let (cur_prog, max_prog, is_comp) = goal_prog
            .get(task.id.as_str())
            .copied()
            .unwrap_or((0.0, 1.0, false));
        if is_comp {
            continue;
        }
        let remaining = (max_prog - cur_prog).max(0.0);
        let cat = catalog.mastery_guild_categories.get(&task.category);
        let cat_name = cat.map_or_else(
            || short_id(&task.category).to_string(),
            |c| c.display_name.clone(),
        );
        let points = cat.map_or(1, |c| c.base_points);

        let title =
            if let Some(goal) = &task.goal {
                describe_active_goal(catalog, goal)
            } else if let Some(cond) = &task.condition_goal {
                evaluate_condition_goal_progress(catalog, &req.profile, cond).3
            } else if let Some(desc) = task.custom_description.as_deref().filter(|d| {
                !d.trim().is_empty() && !d.contains("custom description for a custom task")
            }) {
                desc.trim().to_string()
            } else {
                short_id(&task.id).to_string()
            };

        let (rate_hr, best_act, status, lock_reason, detail) =
            match_task_to_best_activity(catalog, &req.profile, skill_id, task, remaining, &rates);

        if status == MasteryTaskStatus::Locked && !req.include_locked {
            continue;
        }

        let estimated_hours = if status == MasteryTaskStatus::Ready && rate_hr > 1e-6 {
            remaining / rate_hr
        } else {
            f64::INFINITY
        };
        let points_per_hour = if estimated_hours.is_finite() && estimated_hours > 1e-9 {
            points as f64 / estimated_hours
        } else {
            0.0
        };
        let hours_per_point = if estimated_hours.is_finite() && points > 0 {
            estimated_hours / points as f64
        } else {
            f64::INFINITY
        };

        let chain_root = if task.linked_task.is_some()
            || tasks
                .iter()
                .any(|other| other.linked_task.as_deref() == Some(task.id.as_str()))
        {
            Some(resolve_chain_root(&task.id))
        } else {
            None
        };

        rows.push(MasteryRushTaskRow {
            task_id: task.id.clone(),
            category_id: task.category.clone(),
            category_name: cat_name,
            points,
            title,
            detail,
            current_progress: cur_prog,
            target_progress: max_prog,
            remaining_progress: remaining,
            status,
            lock_reason,
            linked_chain_root_id: chain_root,
            best_activity_name: best_act.map(|a| a.display_name.clone()),
            best_activity_icon: best_act.map(|a| a.icon.clone()),
            best_activity_target: best_act.map(|a| a.target.clone()),
            priority_fish_name: best_act.and_then(|a| a.priority_fish_name.clone()),
            progress_per_hour: rate_hr,
            estimated_hours: if estimated_hours.is_finite() {
                estimated_hours
            } else {
                -1.0
            },
            incremental_hours: if estimated_hours.is_finite() {
                estimated_hours
            } else {
                -1.0
            },
            points_per_hour,
            hours_per_point: if hours_per_point.is_finite() {
                hours_per_point
            } else {
                -1.0
            },
            includes_upstream_crafting: best_act.is_some_and(|a| a.upstream_time_share > 0.01),
            upstream_time_share: best_act.map_or(0.0, |a| a.upstream_time_share),
            in_recommended_plan: false,
            cumulative_hours: 0.0,
            cumulative_points: 0,
        });
    }

    // 4. Exact Multiple-Choice DP Knapsack over Activity/Spot Groups to minimize total hours
    //    needed to reach `points_needed`!
    //    Any ready tasks whose fastest activity is the exact same spot/recipe (e.g. "Fish 100x at
    //    Windswept Shores" + "Obtain 1 Steadfast Net" at Windswept Shores, or LinkedTask ladders)
    //    progress simultaneously while doing that single activity, so staying for `max(hours)`
    //    completes all of them without leaving and returning or double-counting time.
    let mut recommended_steps: Vec<MasteryRushTaskRow> = Vec::new();
    let mut total_rush_hours = 0.0_f64;
    let mut rush_points_gained: i64 = 0;
    let mut can_reach_target = points_needed == 0;

    if points_needed > 0 {
        let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (idx, r) in rows.iter().enumerate() {
            if r.status != MasteryTaskStatus::Ready || r.estimated_hours < 0.0 {
                continue;
            }
            let gk = match r.best_activity_target.as_ref() {
                Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
                    recipe_id, ..
                })) => {
                    format!("act:Fishing:{recipe_id}")
                }
                Some(other) => serde_json::to_string(other)
                    .map(|k| format!("act:{k}"))
                    .unwrap_or_else(|_| r.task_id.clone()),
                None => r
                    .linked_chain_root_id
                    .clone()
                    .unwrap_or_else(|| r.task_id.clone()),
            };
            groups.entry(gk).or_default().push(idx);
        }

        // For each activity/spot group, sort tasks by `estimated_hours` ascending and build
        // mutually-exclusive stopping options `(cum_points, total_hours, included_row_indices)`.
        let mut chain_options: Vec<Vec<(usize, f64, Vec<usize>)>> =
            Vec::with_capacity(groups.len());
        for (_, mut member_indices) in groups {
            member_indices.sort_by(|&a, &b| {
                rows[a]
                    .estimated_hours
                    .total_cmp(&rows[b].estimated_hours)
                    .then_with(|| rows[a].task_id.cmp(&rows[b].task_id))
            });
            let mut opts: Vec<(usize, f64, Vec<usize>)> = Vec::with_capacity(member_indices.len());
            let mut cum_pts = 0usize;
            let mut included = Vec::new();
            for ridx in member_indices {
                cum_pts += rows[ridx].points.max(0) as usize;
                included.push(ridx);
                // Because all tasks in this activity group progress simultaneously at the same
                // spot/recipe, total time to finish up to `ridx` is `rows[ridx].estimated_hours`
                // (NOT the sum!).
                opts.push((cum_pts, rows[ridx].estimated_hours, included.clone()));
            }
            chain_options.push(opts);
        }

        let need = points_needed as usize;
        let mut dp = vec![f64::INFINITY; need + 1];
        dp[0] = 0.0;
        // parent[group_idx][p] = Some((prev_p, opt_idx))
        let mut parent: Vec<Vec<Option<(usize, usize)>>> =
            vec![vec![None; need + 1]; chain_options.len()];

        for (g_idx, opts) in chain_options.iter().enumerate() {
            let prev_dp = dp.clone();
            for (p, &base_hrs) in prev_dp.iter().enumerate().take(need + 1) {
                if !base_hrs.is_finite() {
                    continue;
                }
                for (opt_idx, &(opt_pts, opt_hrs, _)) in opts.iter().enumerate() {
                    let next_p = (p + opt_pts).min(need);
                    let cand_hrs = base_hrs + opt_hrs;
                    if cand_hrs + 1e-9 < dp[next_p] {
                        dp[next_p] = cand_hrs;
                        parent[g_idx][next_p] = Some((p, opt_idx));
                    }
                }
            }
        }

        // Backtrack either exact `need` (if reachable) or highest reachable points
        let target_p = if dp[need].is_finite() {
            can_reach_target = true;
            need
        } else {
            (0..=need).rev().find(|&p| dp[p].is_finite()).unwrap_or(0)
        };

        let mut chosen_groups: Vec<(f64, Vec<(usize, f64)>)> = Vec::new();
        let mut cur_p = target_p;
        for g_idx in (0..chain_options.len()).rev() {
            if let Some((prev_p, opt_idx)) = parent[g_idx][cur_p] {
                let indices = &chain_options[g_idx][opt_idx].2;
                let mut prev_h = 0.0_f64;
                let mut group_steps: Vec<(usize, f64)> = Vec::with_capacity(indices.len());
                for &ridx in indices {
                    let h = rows[ridx].estimated_hours.max(prev_h);
                    let inc = (h - prev_h).max(0.0);
                    prev_h = h;
                    group_steps.push((ridx, inc));
                }
                // Keep every task at the same spot bundled together; sort spots by total spot time
                chosen_groups.push((prev_h, group_steps));
                cur_p = prev_p;
            }
        }

        // Sort spot bundles quickest-stop-first so you finish each spot cleanly without backtracking
        chosen_groups.sort_by(|a, b| {
            a.0.total_cmp(&b.0).then_with(|| {
                let ak = a.1.first().map_or("", |(i, _)| rows[*i].task_id.as_str());
                let bk = b.1.first().map_or("", |(i, _)| rows[*i].task_id.as_str());
                ak.cmp(bk)
            })
        });

        let mut cum_h = 0.0;
        let mut cum_pts: i64 = 0;
        for (_, group_steps) in chosen_groups {
            // If this Fishing spot bundle includes a specific fish-obtain task (e.g. "Obtain 500
            // Raw Sardine") alongside a generic spot task ("Fish 200x at Calm Shallows"), align
            // the generic task's recommended priority fish to match the specific fish!
            let specific_fish_override: Option<(String, String)> =
                group_steps.iter().find_map(|(ridx, _)| {
                    let row = &rows[*ridx];
                    if row.title.starts_with("Obtain ")
                        && let Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
                            priority_product_id: Some(pid),
                            ..
                        })) = &row.best_activity_target
                        && let Some(fname) = &row.priority_fish_name
                        && row.title.contains(fname.as_str())
                    {
                        Some((pid.clone(), fname.clone()))
                    } else {
                        None
                    }
                });
            for (ridx, inc_h) in group_steps {
                if let Some((ref pid, ref fname)) = specific_fish_override
                    && !rows[ridx].title.starts_with("Obtain ")
                {
                    let mut updated = false;
                    if let Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
                        priority_product_id,
                        ..
                    })) = rows[ridx].best_activity_target.as_mut()
                    {
                        *priority_product_id = Some(pid.clone());
                        updated = true;
                    }
                    if updated {
                        let old_name = rows[ridx].priority_fish_name.clone();
                        rows[ridx].priority_fish_name = Some(fname.clone());
                        if let Some(old) = old_name
                            && old != *fname
                        {
                            rows[ridx].detail = rows[ridx].detail.replace(
                                &format!("Priority: {old}"),
                                &format!("Priority: {fname}"),
                            );
                        }
                    }
                }
                cum_h += inc_h;
                cum_pts += rows[ridx].points;
                rows[ridx].in_recommended_plan = true;
                rows[ridx].incremental_hours = inc_h;
                rows[ridx].cumulative_hours = cum_h;
                rows[ridx].cumulative_points = cum_pts;
                recommended_steps.push(rows[ridx].clone());
            }
        }
        total_rush_hours = cum_h;
        rush_points_gained = cum_pts;
    }

    // Sort `all_tasks`: Ready first (fastest ETA -> highest pts/hr), then ManualOrRng, then Locked
    rows.sort_by(|a, b| {
        let rank_status = |s: MasteryTaskStatus| match s {
            MasteryTaskStatus::Ready => 0,
            MasteryTaskStatus::ManualOrRng => 1,
            MasteryTaskStatus::Locked => 2,
        };
        rank_status(a.status)
            .cmp(&rank_status(b.status))
            .then_with(|| {
                let ah = if a.estimated_hours >= 0.0 {
                    a.estimated_hours
                } else {
                    f64::INFINITY
                };
                let bh = if b.estimated_hours >= 0.0 {
                    b.estimated_hours
                } else {
                    f64::INFINITY
                };
                ah.total_cmp(&bh)
            })
            .then_with(|| b.points.cmp(&a.points))
            .then_with(|| a.task_id.cmp(&b.task_id))
    });

    let earned_percent = if total_points > 0 {
        (earned_points as f64 / total_points as f64) * 100.0
    } else {
        100.0
    };

    Ok(MasteryRushReport {
        skill_id: skill_id.to_string(),
        skill_name,
        total_points,
        earned_points,
        earned_percent,
        completed_task_count,
        total_task_count: tasks.len(),
        has_saved_task_progress,
        current_rank,
        target_rank,
        all_ranks,
        points_needed,
        can_reach_target,
        total_rush_hours,
        rush_points_gained,
        recommended_steps,
        all_tasks: rows,
    })
}
