use std::collections::{BTreeMap, BTreeSet, HashMap};

use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{
    RequirementKind, evaluate_requirements, evaluate_requirements_with_lookup,
};
use mi2_data::{GameCatalog, Quest};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chain::ChainTarget;
use crate::combat::tick::find_enemy_area;
use crate::combat::{CombatSimConfig, CombatTarget};
use crate::passive::PassiveTarget;
use crate::runner::{SimError, SimJobToken};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};
use crate::thieving_advisor::{ThievingSafetyAdvisory, evaluate_thieving_advisory};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestProgressionRequest {
    pub profile: PlayerProfile,
    #[serde(default = "default_true")]
    pub use_bank_stock: bool,
    /// Optional minimum Thieving success chance (`0.0..=1.0`) used for Thieving quest step advisories.
    #[serde(default)]
    pub min_thieving_success_chance: Option<f64>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuestStatus {
    Completed,
    Claimable,
    InProgress,
    Available,
    Locked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestRewardItem {
    pub item_id: String,
    pub display_name: String,
    pub icon: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestRewardCurrency {
    pub currency_id: String,
    pub display_name: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestSkillRequirement {
    pub skill_id: String,
    pub skill_name: String,
    pub current_level: u32,
    pub required_level: u32,
    pub is_required: bool,
    pub is_met: bool,
    pub xp_needed: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_method_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_method_icon: Option<String>,
    pub best_method_xp_per_hr: f64,
    pub estimated_hours: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_method_target: Option<ChainTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestCombatAdvisory {
    pub enemy_id: String,
    pub enemy_name: String,
    pub enemy_icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_name: Option<String>,
    pub enemy_combat_level: u32,
    pub enemy_style: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_player_style: Option<String>,
    pub recommended_player_style: String,
    pub safe_in_current_gear: bool,
    pub lethal_oneshot_warning: bool,
    pub enemy_max_hit: i64,
    pub auto_eat_threshold_hp: f64,
    pub estimated_kill_time_s: f64,
    pub kills_required: u64,
    pub estimated_total_hours: f64,
    pub gear_tips: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combat_target: Option<CombatTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestObjectivePlan {
    pub kind: String,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub target_quantity: u64,
    pub owned_in_bank: u64,
    pub remaining_quantity: u64,
    pub is_satisfied: bool,
    pub estimated_hours: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calculator_target: Option<ChainTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combat_advisory: Option<QuestCombatAdvisory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thieving_advisory: Option<ThievingSafetyAdvisory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestStepPlan {
    pub step_index: usize,
    pub step_id: String,
    pub description: String,
    pub completed: bool,
    pub is_current: bool,
    pub estimated_hours: f64,
    pub objectives: Vec<QuestObjectivePlan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestPlanSummary {
    pub quest_id: String,
    pub display_name: String,
    pub category_id: String,
    pub category_name: String,
    pub description: String,
    pub status: QuestStatus,
    pub current_step_index: usize,
    pub total_steps: usize,
    pub prerequisite_quests: Vec<String>,
    pub unmet_prerequisites: Vec<String>,
    pub skill_requirements: Vec<QuestSkillRequirement>,
    pub custom_requirements: Vec<String>,
    pub combat_advisories: Vec<QuestCombatAdvisory>,
    pub thieving_advisories: Vec<ThievingSafetyAdvisory>,
    pub steps: Vec<QuestStepPlan>,
    pub reward_items: Vec<QuestRewardItem>,
    pub reward_currencies: Vec<QuestRewardCurrency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rewards: Option<String>,
    pub skill_prep_hours: f64,
    /// One or more mandatory prerequisites or objectives lack a usable quote.
    #[serde(default)]
    pub timing_incomplete: bool,
    pub execution_hours: f64,
    pub total_estimated_hours: f64,
    pub ready_to_start: bool,
    pub fast_path_tips: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestProgressionReport {
    pub total_quests: usize,
    pub completed_quests: usize,
    pub in_progress_quests: usize,
    pub available_quests: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_recommended_quest_id: Option<String>,
    pub quests: Vec<QuestPlanSummary>,
}

#[derive(Debug, Clone)]
struct BestSkillXpMethod {
    display_name: String,
    icon: String,
    xp_per_hr: f64,
    target: ChainTarget,
}

fn short_id(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

fn strip_bbcode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '[' => in_tag = true,
            ']' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_playable_quest(q: &Quest) -> bool {
    if q.ignore_completion {
        return false;
    }
    // Filter out Tier-1 placeholder SideQuests whose tasks have zero goals and only
    // NormalLog x1 / OakLog x1 stub costs.
    if q.category.as_deref() == Some("MelvorBase:SideQuests") {
        let has_real_goal = q.steps.iter().any(|s| {
            s.tasks
                .iter()
                .any(|t| !t.goals.is_empty() || !t.condition_goals.is_empty())
        });
        if !has_real_goal {
            let all_stub_logs = q.steps.iter().all(|s| {
                s.tasks.iter().all(|t| {
                    t.cost_items.iter().all(|c| {
                        (c.item_id == "MelvorBase:NormalLog" || c.item_id == "MelvorBase:OakLog")
                            && c.quantity <= 1
                    })
                })
            });
            if all_stub_logs {
                return false;
            }
        }
    }
    !q.steps.is_empty()
}

fn quest_sort_key(q: &Quest) -> (u8, u32, String) {
    let cat_ord = match q.category.as_deref() {
        Some("MelvorBase:Act1") => 0,
        Some("MelvorBase:Act2") => 1,
        Some("MelvorBase:Act3") => 2,
        Some("MelvorBase:Act4") => 3,
        Some("MelvorBase:MainQuests") => 4,
        Some("MelvorBase:SideQuests") => 5,
        _ => 6,
    };
    let tail = short_id(&q.id);
    let num = tail
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .parse::<u32>()
        .unwrap_or(9999);
    (cat_ord, num, q.id.clone())
}

fn category_label(cat_id: Option<&str>) -> String {
    match cat_id {
        Some("MelvorBase:Act1") => "Act 1".to_string(),
        Some("MelvorBase:Act2") => "Act 2".to_string(),
        Some("MelvorBase:Act3") => "Act 3".to_string(),
        Some("MelvorBase:Act4") => "Act 4".to_string(),
        Some("MelvorBase:MainQuests") => "Main Quests".to_string(),
        Some("MelvorBase:SideQuests") => "Side Quests".to_string(),
        Some(other) => short_id(other).to_string(),
        None => "Quests".to_string(),
    }
}

fn estimate_enemy_combat_level(catalog: &GameCatalog, e: &mi2_data::Enemy) -> u32 {
    crate::combat::tick::compute_enemy_combat_level(catalog, e)
}

fn combat_style_label(style_id: &str) -> Option<&'static str> {
    match style_id {
        "MelvorBase:Melee" => Some("Melee"),
        "MelvorBase:Ranged" => Some("Ranged"),
        "MelvorBase:Magic" => Some("Magic"),
        _ => None,
    }
}

fn infer_enemy_style(catalog: &GameCatalog, e: &mi2_data::Enemy) -> &'static str {
    for st in &e.stances {
        if let Some(stance) = catalog.attack_stances.get(&st.stance_id)
            && let Some(label) = combat_style_label(&stance.combat_style)
        {
            return label;
        }
    }
    let atk = e.levels.get("MelvorBase:Attack").copied().unwrap_or(1);
    let rng = e.levels.get("MelvorBase:Ranged").copied().unwrap_or(1);
    let mag = e.levels.get("MelvorBase:Magic").copied().unwrap_or(1);
    if mag > atk && mag >= rng {
        "Magic"
    } else if rng > atk {
        "Ranged"
    } else {
        "Melee"
    }
}

fn weapon_combat_style(catalog: &GameCatalog, item: &mi2_data::Item) -> Option<&'static str> {
    let w = item.capabilities.weapon.as_ref()?;
    let wt = catalog.weapon_types.get(&w.weapon_type)?;
    for st_id in &wt.stances {
        if let Some(stance) = catalog.attack_stances.get(st_id)
            && let Some(label) = combat_style_label(&stance.combat_style)
        {
            return Some(label);
        }
    }
    None
}

fn counter_style_for(enemy_style: &str) -> &'static str {
    match enemy_style {
        "Melee" => "Magic",
        "Ranged" => "Melee",
        "Magic" => "Ranged",
        _ => "Melee",
    }
}

fn find_best_skill_xp_method(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    token: &SimJobToken,
) -> Option<BestSkillXpMethod> {
    if token.is_cancelled() {
        return None;
    }
    let lookup = catalog.acquisition_index.lookup();
    let mut candidates: Vec<(ChainTarget, String, String)> = Vec::new();

    if skill_id == "MelvorBase:Woodcutting" {
        for r in catalog.woodcutting_recipes.values() {
            let reqs = catalog.effective_woodcutting_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                        recipe_id: r.id.clone(),
                    }),
                    r.display_name.clone(),
                    r.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Mining" {
        for r in catalog.mining_recipes.values() {
            let reqs = catalog.effective_mining_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Mining {
                        recipe_id: r.id.clone(),
                    }),
                    r.display_name.clone(),
                    r.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Fishing" {
        for r in catalog.fishing_recipes.values() {
            let reqs = catalog.effective_fishing_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Fishing {
                        recipe_id: r.id.clone(),
                        priority_product_id: None,
                    }),
                    r.display_name.clone(),
                    r.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Firemaking" {
        for r in catalog.firemaking_recipes.values() {
            let reqs = catalog.effective_firemaking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                        recipe_id: r.id.clone(),
                    }),
                    r.display_name.clone(),
                    r.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Cooking" {
        for r in catalog.cooking_recipes.values() {
            let reqs = catalog.effective_cooking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Cooking {
                        recipe_id: r.id.clone(),
                    }),
                    r.display_name.clone(),
                    r.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Herblore" {
        for r in catalog.herblore_recipes.values() {
            let reqs = catalog.effective_herblore_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Herblore {
                        recipe_id: r.id.clone(),
                    }),
                    r.display_name.clone(),
                    r.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Thieving" {
        for r in catalog.thieving_recipes.values() {
            let reqs = catalog.effective_thieving_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Thieving {
                        recipe_id: r.id.clone(),
                    }),
                    r.display_name.clone(),
                    r.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Hunting" {
        for a in catalog.hunting_animals.values() {
            let reqs = catalog.effective_hunting_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Hunting {
                        animal_id: a.id.clone(),
                    }),
                    a.display_name.clone(),
                    a.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Agility" {
        for c in catalog.agility_courses.values() {
            let reqs = catalog.effective_agility_course_requirements(c);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked()
                && let Some(pid) = c.paths.first()
            {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Agility {
                        course_id: c.id.clone(),
                        path_id: pid.clone(),
                    }),
                    c.display_name.clone(),
                    c.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Astrology" {
        for c in catalog.astrology_constellations.values() {
            let reqs = catalog.effective_astrology_constellation_requirements(c);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                candidates.push((
                    ChainTarget::SkillAction(SkillActionTarget::Astrology {
                        constellation_id: c.id.clone(),
                    }),
                    c.display_name.clone(),
                    c.icon.clone(),
                ));
            }
        }
    } else if skill_id == "MelvorBase:Farming" {
        // Multi-plot parallel Farming XP/hr (sum across all unlocked plots matching crop category)
        let has_plot_unlocks = !profile.farming.unlocked_plots.is_empty()
            || !profile.unlocked_farming_plots.is_empty();
        let mut best: Option<BestSkillXpMethod> = None;
        for r in catalog.farming_recipes.values() {
            if token.is_cancelled() {
                return None;
            }
            if r.category == "MelvorBase:CompostBins" {
                continue;
            }
            let reqs = catalog.effective_farming_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                let hrs = (r.base_interval / 3_600_000.0).max(0.05);
                let matching_plots = catalog
                    .farming_plots
                    .values()
                    .filter(|p| {
                        p.category == r.category
                            && if has_plot_unlocks {
                                profile.is_farming_plot_unlocked(&p.id)
                            } else {
                                evaluate_requirements_with_lookup(&p.requirements, profile, lookup)
                                    .is_unlocked()
                            }
                    })
                    .count()
                    .max(1) as f64;
                let xp_hr = (r.base_experience / hrs) * matching_plots;
                if best.as_ref().is_none_or(|b| xp_hr > b.xp_per_hr) {
                    best = Some(BestSkillXpMethod {
                        display_name: format!("{} ({:.0} plots)", r.display_name, matching_plots),
                        icon: r.icon.clone(),
                        xp_per_hr: xp_hr,
                        target: ChainTarget::Passive(PassiveTarget::Farming {
                            recipe_id: r.id.clone(),
                        }),
                    });
                }
            }
        }
        return best;
    } else if skill_id == "MelvorBase:Ranching" {
        // Precompute Ranching enclosure upgrade chains so we never sum multiple tiers in one chain.
        let upgraded_targets: BTreeSet<&str> = catalog
            .ranching_enclosures
            .values()
            .filter_map(|e| e.upgrades_to.as_deref())
            .collect();
        let mut chains: Vec<Vec<&mi2_data::RanchingEnclosure>> = Vec::new();
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        for enc in catalog.ranching_enclosures.values() {
            if upgraded_targets.contains(enc.id.as_str()) || !visited.insert(enc.id.as_str()) {
                continue;
            }
            let mut chain = vec![enc];
            let mut cur = enc;
            while let Some(next_id) = cur.upgrades_to.as_deref() {
                if !visited.insert(next_id) {
                    break;
                }
                let Some(next_enc) = catalog.ranching_enclosures.get(next_id) else {
                    break;
                };
                chain.push(next_enc);
                cur = next_enc;
            }
            chains.push(chain);
        }
        for enc in catalog.ranching_enclosures.values() {
            if visited.insert(enc.id.as_str()) {
                chains.push(vec![enc]);
            }
        }
        let built_pens: Vec<&mi2_data::RanchingEnclosure> =
            crate::passive::built_enclosures(catalog, profile)
                .map(|(_, pen, _)| pen)
                .collect();
        let has_explicit_lands = !profile.ranching.unlocked_lands.is_empty()
            || !profile.unlocked_ranching_lands.is_empty();
        let unlocked_lands: u32 = catalog
            .ranching_lands
            .values()
            .filter(|land| {
                if has_explicit_lands {
                    profile.is_ranching_land_unlocked(&land.id)
                } else {
                    evaluate_requirements_with_lookup(&land.requirements, profile, lookup)
                        .is_unlocked()
                        && evaluate_requirements_with_lookup(
                            &land.display_requirements,
                            profile,
                            lookup,
                        )
                        .is_unlocked()
                }
            })
            .count() as u32;

        let mut best: Option<BestSkillXpMethod> = None;
        for a in catalog.ranching_animals.values() {
            if token.is_cancelled() {
                return None;
            }
            let reqs = catalog.effective_ranching_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                let hrs = (a.product_interval / 3_600_000.0).max(0.05);
                let built_cap: u32 = built_pens
                    .iter()
                    .filter(|pen| pen.animals.contains(&a.id))
                    .map(|pen| pen.animal_limit.max(1))
                    .sum();
                let cap: u32 = if built_cap > 0 {
                    built_cap
                } else {
                    let best_per_chain: Vec<u32> = chains
                        .iter()
                        .filter_map(|chain| {
                            chain
                                .iter()
                                .filter(|e| {
                                    e.animals.contains(&a.id)
                                        && evaluate_requirements_with_lookup(
                                            &e.requirements,
                                            profile,
                                            lookup,
                                        )
                                        .is_unlocked()
                                        && evaluate_requirements_with_lookup(
                                            &e.display_requirements,
                                            profile,
                                            lookup,
                                        )
                                        .is_unlocked()
                                        && e.category
                                            .as_deref()
                                            .and_then(|cid| catalog.ranching_categories.get(cid))
                                            .is_none_or(|cat| {
                                                evaluate_requirements_with_lookup(
                                                    &cat.requirements,
                                                    profile,
                                                    lookup,
                                                )
                                                .is_unlocked()
                                                    && evaluate_requirements_with_lookup(
                                                        &cat.display_requirements,
                                                        profile,
                                                        lookup,
                                                    )
                                                    .is_unlocked()
                                            })
                                })
                                .map(|e| e.animal_limit.max(1))
                                .max()
                        })
                        .collect();
                    if !catalog.ranching_lands.is_empty() {
                        unlocked_lands.saturating_mul(best_per_chain.into_iter().max().unwrap_or(0))
                    } else {
                        best_per_chain.into_iter().sum()
                    }
                };
                if cap == 0 && !catalog.ranching_enclosures.is_empty() {
                    continue;
                }
                let mult = f64::from(cap.max(1));
                let xp_hr = (a.base_experience / hrs) * mult;
                if best.as_ref().is_none_or(|b| xp_hr > b.xp_per_hr) {
                    best = Some(BestSkillXpMethod {
                        display_name: a.display_name.clone(),
                        icon: a.icon.clone(),
                        xp_per_hr: xp_hr,
                        target: ChainTarget::Passive(PassiveTarget::Ranching {
                            animal_id: a.id.clone(),
                            target_item_id: None,
                        }),
                    });
                }
            }
        }
        return best;
    } else {
        // Artisan skills (Smithing, Crafting, Fletching, Runecrafting, Beastcrafting)
        // Sort by base_experience/interval descending and evaluate top 12 unlocked recipes to stay ultra-fast
        let mut artisan_cands: Vec<(&mi2_data::ArtisanRecipe, f64)> = catalog
            .artisan_recipes
            .values()
            .filter(|r| {
                r.skill_id == skill_id
                    && evaluate_requirements_with_lookup(
                        &catalog.effective_artisan_recipe_requirements(r),
                        profile,
                        lookup,
                    )
                    .is_unlocked()
            })
            .map(|r| {
                let dur = (r.base_interval * (r.steps.max(1) as f64)).max(500.0);
                (r, r.base_experience / dur)
            })
            .collect();
        artisan_cands.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (r, _) in artisan_cands.into_iter().take(12) {
            candidates.push((
                ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    skill_id: r.skill_id.clone(),
                    recipe_id: r.id.clone(),
                    alternative_reward_mode_id: None,
                }),
                r.display_name.clone(),
                r.icon.clone(),
            ));
        }
    }

    let sim_cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(0.5),
        progression_mode: ProgressionMode::FrozenSnapshot,
        max_duration_hours: 1.0,
        enforce_ingredient_stock: false,
        stop_on_death: true,
        time_weather: Some(profile.time_weather.clone()),
        ..SkillSimConfig::default()
    };

    let mut best: Option<BestSkillXpMethod> = None;
    for (target, display_name, icon) in candidates {
        if token.is_cancelled() {
            return None;
        }
        if let ChainTarget::SkillAction(ref sa) = target {
            let loadout = sa.default_loadout(catalog, profile);
            // Compare candidates over the same draws. Any observed death
            // disqualifies the quote, even if the other trials were fast.
            let mut hours = 0.;
            let mut xp = 0.;
            let mut safe = true;
            for i in 0..3 {
                if token.is_cancelled() {
                    return None;
                }
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x51A7_9901 + i * 997);
                let res = simulate_skill_trial(catalog, profile, &loadout, sa, &sim_cfg, &mut rng);
                if res.deaths > 0 {
                    safe = false;
                    break;
                }
                hours += res.elapsed_hours;
                xp += res.xp_gained.get(skill_id).copied().unwrap_or(0.);
            }
            let xp_hr = xp / hours.max(1e-6);
            if safe && xp_hr > 1e-3 && best.as_ref().is_none_or(|b| xp_hr > b.xp_per_hr) {
                best = Some(BestSkillXpMethod {
                    display_name,
                    icon,
                    xp_per_hr: xp_hr,
                    target,
                });
            }
        }
    }
    best
}

type EtaCacheKey = (SkillActionTarget, Option<String>, Option<(String, u32)>);
type EtaCacheMap = rustc_hash::FxHashMap<EtaCacheKey, Option<(f64, u64)>>;

fn has_quest_step_requirement(reqs: &[mi2_data::requirements::Requirement]) -> bool {
    reqs.iter().any(|r| {
        matches!(
            r.kind,
            RequirementKind::QuestStepActive { .. } | RequirementKind::QuestTaskGoalActive { .. }
        )
    })
}

fn collect_quest_step_gates(reqs: &[mi2_data::requirements::Requirement]) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    for r in reqs {
        let pair = match &r.kind {
            RequirementKind::QuestStepActive { quest_id, step, .. }
            | RequirementKind::QuestTaskGoalActive { quest_id, step, .. } => {
                Some((quest_id.clone(), *step))
            }
            _ => None,
        };
        if let Some(p) = pair
            && !out.contains(&p)
        {
            out.push(p);
        }
    }
    out
}

fn skill_action_has_quest_step_req(catalog: &GameCatalog, sa: &SkillActionTarget) -> bool {
    match sa {
        SkillActionTarget::Woodcutting { recipe_id } => {
            catalog.woodcutting_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_woodcutting_recipe_requirements(r))
            })
        }
        SkillActionTarget::Mining { recipe_id } => {
            catalog.mining_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_mining_recipe_requirements(r))
            })
        }
        SkillActionTarget::Fishing { recipe_id, .. } => {
            catalog.fishing_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_fishing_recipe_requirements(r))
            })
        }
        SkillActionTarget::Firemaking { recipe_id } => {
            catalog.firemaking_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_firemaking_recipe_requirements(r))
            })
        }
        SkillActionTarget::Cooking { recipe_id } => {
            catalog.cooking_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_cooking_recipe_requirements(r))
            })
        }
        SkillActionTarget::Herblore { recipe_id } => {
            catalog.herblore_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_herblore_recipe_requirements(r))
            })
        }
        SkillActionTarget::Artisan { recipe_id, .. } => {
            catalog.artisan_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_artisan_recipe_requirements(r))
            })
        }
        SkillActionTarget::Thieving { recipe_id } => {
            catalog.thieving_recipes.get(recipe_id).is_some_and(|r| {
                has_quest_step_requirement(&catalog.effective_thieving_recipe_requirements(r))
            })
        }
        SkillActionTarget::Hunting { animal_id } => {
            catalog.hunting_animals.get(animal_id).is_some_and(|a| {
                has_quest_step_requirement(&catalog.effective_hunting_animal_requirements(a))
            })
        }
        SkillActionTarget::Agility { course_id, .. } => {
            catalog.agility_courses.get(course_id).is_some_and(|c| {
                has_quest_step_requirement(&catalog.effective_agility_course_requirements(c))
            })
        }
        SkillActionTarget::Astrology { constellation_id } => catalog
            .astrology_constellations
            .get(constellation_id)
            .is_some_and(|c| {
                has_quest_step_requirement(
                    &catalog.effective_astrology_constellation_requirements(c),
                )
            }),
    }
}

fn chain_target_skill_id(target: &ChainTarget) -> Option<&str> {
    match target {
        ChainTarget::SkillAction(sa) => Some(sa.skill_id()),
        ChainTarget::Passive(p) => Some(p.skill_id()),
        ChainTarget::Combat(_) => Some("MelvorBase:Combat"),
        _ => None,
    }
}

type SkillTargetMap<'a> =
    rustc_hash::FxHashMap<&'a str, rustc_hash::FxHashMap<String, ChainTarget>>;

struct QuestPlanCache<'a> {
    best_weapon_by_style: rustc_hash::FxHashMap<&'static str, &'a str>,
    item_best_target: rustc_hash::FxHashMap<&'a str, ChainTarget>,
    item_targets_by_skill: SkillTargetMap<'a>,
    step_scoped_targets:
        rustc_hash::FxHashMap<(String, u32), rustc_hash::FxHashMap<&'a str, ChainTarget>>,
    step_scoped_targets_by_skill: rustc_hash::FxHashMap<(String, u32), SkillTargetMap<'a>>,
    eta_cache: std::sync::Mutex<EtaCacheMap>,
}

impl<'a> QuestPlanCache<'a> {
    fn build(catalog: &'a GameCatalog, profile: &PlayerProfile) -> Self {
        let mut best_weapons: rustc_hash::FxHashMap<&'static str, (i64, &'a str)> =
            rustc_hash::FxHashMap::default();
        for it in catalog.items.values() {
            if !profile.owned_pool.is_owned(&it.id) {
                continue;
            }
            let Some(style) = weapon_combat_style(catalog, it) else {
                continue;
            };
            let unlocked = it.capabilities.equipment.as_ref().is_none_or(|eq| {
                evaluate_requirements(&eq.requirements, profile, catalog).is_unlocked()
            });
            if !unlocked {
                continue;
            }
            let price = it.sells_for.quantity;
            match best_weapons.get(&style) {
                Some(&(cur_price, _)) if price <= cur_price => {}
                _ => {
                    best_weapons.insert(style, (price, it.display_name.as_str()));
                }
            }
        }
        let best_weapon_by_style = best_weapons
            .into_iter()
            .map(|(style, (_, name))| (style, name))
            .collect();

        let item_best_target: rustc_hash::FxHashMap<&'a str, ChainTarget> =
            rustc_hash::FxHashMap::default();
        let item_targets_by_skill: SkillTargetMap<'a> = rustc_hash::FxHashMap::default();
        let step_scoped_targets: rustc_hash::FxHashMap<
            (String, u32),
            rustc_hash::FxHashMap<&'a str, ChainTarget>,
        > = rustc_hash::FxHashMap::default();
        let step_scoped_targets_by_skill: rustc_hash::FxHashMap<
            (String, u32),
            SkillTargetMap<'a>,
        > = rustc_hash::FxHashMap::default();

        struct SourceRegistrar<'a, 'p> {
            catalog: &'a GameCatalog,
            profile: &'p PlayerProfile,
            item_best_target: rustc_hash::FxHashMap<&'a str, ChainTarget>,
            item_targets_by_skill: SkillTargetMap<'a>,
            step_scoped_targets:
                rustc_hash::FxHashMap<(String, u32), rustc_hash::FxHashMap<&'a str, ChainTarget>>,
            step_scoped_targets_by_skill: rustc_hash::FxHashMap<(String, u32), SkillTargetMap<'a>>,
        }
        impl<'a, 'p> SourceRegistrar<'a, 'p> {
            fn register_with(
                &mut self,
                reqs: &[mi2_data::requirements::Requirement],
                items: &[&'a str],
                make_target: impl Fn(&PlayerProfile) -> ChainTarget,
            ) {
                if items.is_empty() {
                    return;
                }
                if evaluate_requirements(reqs, self.profile, self.catalog).is_unlocked() {
                    let target = make_target(self.profile);
                    let target_skill = chain_target_skill_id(&target).map(str::to_owned);
                    for &iid in items {
                        self.item_best_target
                            .entry(iid)
                            .or_insert_with(|| target.clone());
                        if let Some(ref sid) = target_skill {
                            self.item_targets_by_skill
                                .entry(iid)
                                .or_default()
                                .entry(sid.clone())
                                .or_insert_with(|| target.clone());
                        }
                    }
                    return;
                }
                let gates = collect_quest_step_gates(reqs);
                for (qid, step) in gates {
                    let mut step_profile = self.profile.clone();
                    step_profile.active_quest_steps.insert(qid.clone(), step);
                    step_profile.active_quest_step_progress.remove(&qid);
                    if evaluate_requirements(reqs, &step_profile, self.catalog).is_unlocked() {
                        let target = make_target(&step_profile);
                        let target_skill = chain_target_skill_id(&target).map(str::to_owned);
                        let map = self
                            .step_scoped_targets
                            .entry((qid.clone(), step))
                            .or_default();
                        let skill_map = self
                            .step_scoped_targets_by_skill
                            .entry((qid, step))
                            .or_default();
                        for &iid in items {
                            map.entry(iid).or_insert_with(|| target.clone());
                            if let Some(ref sid) = target_skill {
                                skill_map
                                    .entry(iid)
                                    .or_default()
                                    .entry(sid.clone())
                                    .or_insert_with(|| target.clone());
                            }
                        }
                    }
                }
            }

            fn register(
                &mut self,
                reqs: &[mi2_data::requirements::Requirement],
                items: &[&'a str],
                target: &ChainTarget,
            ) {
                self.register_with(reqs, items, |_| target.clone());
            }
        }
        let mut reg = SourceRegistrar {
            catalog,
            profile,
            item_best_target,
            item_targets_by_skill,
            step_scoped_targets,
            step_scoped_targets_by_skill,
        };

        // Pass 1: Primary/direct crafting, gathering, farming, and fixed combat drop sources.
        for r in catalog.artisan_recipes.values() {
            let reqs = catalog.effective_artisan_recipe_requirements(r);
            let items: Vec<&'a str> = r.products.iter().map(|p| p.item_id.as_str()).collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
                skill_id: r.skill_id.clone(),
                recipe_id: r.id.clone(),
                alternative_reward_mode_id: None,
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.herblore_recipes.values() {
            let reqs = catalog.effective_herblore_recipe_requirements(r);
            let items: Vec<&'a str> = r.products.iter().map(|p| p.item_id.as_str()).collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Herblore {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.cooking_recipes.values() {
            let reqs = catalog.effective_cooking_recipe_requirements(r);
            let items: Vec<&'a str> = r.products.iter().map(|p| p.item_id.as_str()).collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Cooking {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.woodcutting_recipes.values() {
            let reqs = catalog.effective_woodcutting_recipe_requirements(r);
            let target = ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &[r.product.item_id.as_str()], &target);
        }
        for r in catalog.mining_recipes.values() {
            let reqs = catalog.effective_mining_recipe_requirements(r);
            let target = ChainTarget::SkillAction(SkillActionTarget::Mining {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &[r.product.item_id.as_str()], &target);
        }
        for r in catalog.farming_recipes.values() {
            let reqs = catalog.effective_farming_recipe_requirements(r);
            let target = ChainTarget::Passive(PassiveTarget::Farming {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &[r.product.item_id.as_str()], &target);
        }
        for r in catalog.fishing_recipes.values() {
            let reqs = catalog.effective_fishing_recipe_requirements(r);
            let loc = catalog.fishing_locations.get(&r.location);
            for p in &r.random_products {
                reg.register_with(&reqs, &[p.item_id.as_str()], |eval_profile| {
                    let priority_unlocked = loc.is_none_or(|l| {
                        l.priority_requirements.is_empty()
                            || evaluate_requirements(
                                &l.priority_requirements,
                                eval_profile,
                                catalog,
                            )
                            .is_unlocked()
                    });
                    ChainTarget::SkillAction(SkillActionTarget::Fishing {
                        recipe_id: r.id.clone(),
                        priority_product_id: priority_unlocked.then(|| p.item_id.clone()),
                    })
                });
            }
        }
        for a in catalog.hunting_animals.values() {
            let reqs = catalog.effective_hunting_animal_requirements(a);
            let items: Vec<&'a str> = a.products.iter().map(|p| p.item_id.as_str()).collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: a.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.firemaking_recipes.values() {
            let reqs = catalog.effective_firemaking_recipe_requirements(r);
            let items: Vec<&'a str> = r.products.iter().map(|p| p.item_id.as_str()).collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.thieving_recipes.values() {
            let reqs = catalog.effective_thieving_recipe_requirements(r);
            let items: Vec<&'a str> = r
                .completion_drop_table
                .iter()
                .chain(&r.common_drop_table)
                .map(|d| d.item_id.as_str())
                .collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Thieving {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for area in catalog.combat_areas.values() {
            let area_reqs = catalog.effective_combat_area_requirements(area);
            for eid in &area.enemies {
                let Some(enemy) = catalog.enemies.get(eid) else {
                    continue;
                };
                let items: Vec<&'a str> = enemy
                    .drops
                    .fixed_items
                    .iter()
                    .map(|d| d.item_id.as_str())
                    .collect();
                if items.is_empty() {
                    continue;
                }
                let mut combined = area_reqs.clone();
                combined.extend(catalog.effective_enemy_requirements(enemy));
                let target = ChainTarget::Combat(CombatTarget::EnemyInArea {
                    enemy_id: enemy.id.clone(),
                    area_id: area.id.clone(),
                });
                reg.register(&combined, &items, &target);
            }
        }

        // Pass 2: Secondary/random drop sources (fallback when no primary source is unlocked).
        for r in catalog.woodcutting_recipes.values() {
            let reqs = catalog.effective_woodcutting_recipe_requirements(r);
            let items: Vec<&'a str> = r
                .random_products_per_cut
                .iter()
                .chain(&r.random_products_per_hit)
                .map(|p| p.item_id.as_str())
                .collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.mining_recipes.values() {
            let reqs = catalog.effective_mining_recipe_requirements(r);
            let mut items: Vec<&'a str> = r
                .random_products_per_hit
                .iter()
                .map(|p| p.item_id.as_str())
                .collect();
            if let Some(id) = r.bar_item.as_deref() {
                items.push(id);
            }
            if let Some(id) = r.stone_item.as_deref() {
                items.push(id);
            }
            if let Some(id) = r.essence_item.as_deref() {
                items.push(id);
            }
            let target = ChainTarget::SkillAction(SkillActionTarget::Mining {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.fishing_recipes.values() {
            let reqs = catalog.effective_fishing_recipe_requirements(r);
            let mut items: Vec<&'a str> = r
                .special_products
                .iter()
                .map(|p| p.item_id.as_str())
                .collect();
            if let Some(id) = r.junk_item.as_deref() {
                items.push(id);
            }
            let target = ChainTarget::SkillAction(SkillActionTarget::Fishing {
                recipe_id: r.id.clone(),
                priority_product_id: None,
            });
            reg.register(&reqs, &items, &target);
        }
        for a in catalog.hunting_animals.values() {
            let reqs = catalog.effective_hunting_animal_requirements(a);
            let items: Vec<&'a str> = a
                .surveying_products
                .iter()
                .map(|p| p.item_id.as_str())
                .collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: a.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for r in catalog.thieving_recipes.values() {
            let reqs = catalog.effective_thieving_recipe_requirements(r);
            let items: Vec<&'a str> = r
                .rare_drop_table
                .iter()
                .map(|d| d.item_id.as_str())
                .collect();
            let target = ChainTarget::SkillAction(SkillActionTarget::Thieving {
                recipe_id: r.id.clone(),
            });
            reg.register(&reqs, &items, &target);
        }
        for area in catalog.combat_areas.values() {
            let area_reqs = catalog.effective_combat_area_requirements(area);
            for eid in &area.enemies {
                let Some(enemy) = catalog.enemies.get(eid) else {
                    continue;
                };
                let items: Vec<&'a str> = enemy
                    .drops
                    .item_tables
                    .iter()
                    .filter(|dt| dt.chance > 0.0)
                    .flat_map(|dt| dt.table.iter())
                    .filter(|row| row.weight > 0.0)
                    .map(|row| row.item_id.as_str())
                    .collect();
                if items.is_empty() {
                    continue;
                }
                let mut combined = area_reqs.clone();
                combined.extend(catalog.effective_enemy_requirements(enemy));
                let target = ChainTarget::Combat(CombatTarget::EnemyInArea {
                    enemy_id: enemy.id.clone(),
                    area_id: area.id.clone(),
                });
                reg.register(&combined, &items, &target);
            }
        }

        Self {
            best_weapon_by_style,
            item_best_target: reg.item_best_target,
            item_targets_by_skill: reg.item_targets_by_skill,
            step_scoped_targets: reg.step_scoped_targets,
            step_scoped_targets_by_skill: reg.step_scoped_targets_by_skill,
            eta_cache: std::sync::Mutex::new(rustc_hash::FxHashMap::default()),
        }
    }

    fn resolve_item_target_for_step(
        &self,
        catalog: &GameCatalog,
        eval_profile: &PlayerProfile,
        item_id: &str,
        quest_id: &str,
        step_idx: u32,
        required_skill: Option<&str>,
    ) -> ChainTarget {
        let gate_fishing_priority = |mut target: ChainTarget| -> ChainTarget {
            if let ChainTarget::SkillAction(SkillActionTarget::Fishing {
                ref recipe_id,
                ref mut priority_product_id,
            }) = target
                && let Some(r) = catalog.fishing_recipes.get(recipe_id)
                && r.random_products.iter().any(|p| p.item_id == item_id)
            {
                let priority_unlocked = catalog
                    .fishing_locations
                    .get(&r.location)
                    .is_none_or(|loc| {
                        loc.priority_requirements.is_empty()
                            || evaluate_requirements(
                                &loc.priority_requirements,
                                eval_profile,
                                catalog,
                            )
                            .is_unlocked()
                    });
                *priority_product_id = priority_unlocked.then(|| item_id.to_string());
            }
            target
        };
        if let Some(req_skill) = required_skill {
            if let Some(t) = self
                .item_targets_by_skill
                .get(item_id)
                .and_then(|by_skill| by_skill.get(req_skill))
            {
                return gate_fishing_priority(t.clone());
            }
            if let Some(t) = self
                .step_scoped_targets_by_skill
                .get(&(quest_id.to_string(), step_idx))
                .and_then(|m| m.get(item_id))
                .and_then(|by_skill| by_skill.get(req_skill))
            {
                return gate_fishing_priority(t.clone());
            }
            return ChainTarget::Item {
                item_id: item_id.to_string(),
            };
        }
        if let Some(t) = self.item_best_target.get(item_id) {
            return gate_fishing_priority(t.clone());
        }
        if let Some(t) = self
            .step_scoped_targets
            .get(&(quest_id.to_string(), step_idx))
            .and_then(|m| m.get(item_id))
        {
            return gate_fishing_priority(t.clone());
        }
        ChainTarget::Item {
            item_id: item_id.to_string(),
        }
    }

    fn eta_hours_opt(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        target: &ChainTarget,
        qty: u64,
        item_filter: Option<&str>,
        step_scope: Option<(&str, u32)>,
    ) -> Option<f64> {
        if qty == 0 {
            return Some(0.0);
        }
        let ChainTarget::SkillAction(sa) = target else {
            return quick_target_eta_hours_opt(catalog, profile, target, qty, item_filter);
        };
        let cache_scope = if skill_action_has_quest_step_req(catalog, sa) {
            step_scope.map(|(qid, s)| (qid.to_string(), s))
        } else {
            None
        };
        let key = (sa.clone(), item_filter.map(str::to_owned), cache_scope);
        let cached = self
            .eta_cache
            .lock()
            .ok()
            .and_then(|g| g.get(&key).copied());
        let entry = match cached {
            Some(v) => v,
            None => {
                let loadout = sa.default_loadout(catalog, profile);
                let cfg = SkillSimConfig {
                    stop_condition: StopCondition::DurationHours(0.5),
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    max_duration_hours: 1.0,
                    enforce_ingredient_stock: false,
                    stop_on_death: true,
                    time_weather: Some(profile.time_weather.clone()),
                    ..SkillSimConfig::default()
                };
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x9E37_79B9);
                let res = simulate_skill_trial(catalog, profile, &loadout, sa, &cfg, &mut rng);
                let completed =
                    item_filter.map_or(res.actions_completed, |id| res.total_produced(id));
                let val = (completed > 0 && res.deaths == 0 && res.elapsed_hours > 0.0)
                    .then_some((res.elapsed_hours, completed));
                let mut guard = match self.eta_cache.lock() {
                    Ok(g) => g,
                    Err(e) => {
                        let mut g = e.into_inner();
                        g.clear();
                        self.eta_cache.clear_poison();
                        g
                    }
                };
                guard.insert(key, val);
                val
            }
        };
        entry.map(|(elapsed_hours, completed)| qty as f64 * elapsed_hours / completed as f64)
    }

    /// Estimates hours for `target` AND recursively debits recipe ingredients from
    /// `remaining_bank` (when `use_bank_stock` is enabled), adding upstream gather/craft
    /// hours for any ingredient shortfall so sequential quest steps never double-count
    /// the same limited bank stock or ignore upstream crafting time.
    #[allow(clippy::too_many_arguments)]
    fn eta_hours_with_ingredients_opt(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        target: &ChainTarget,
        qty: u64,
        item_filter: Option<&str>,
        step_scope: Option<(&str, u32)>,
        use_bank_stock: bool,
        remaining_bank: &mut BTreeMap<String, u64>,
        depth: u8,
        visited: &mut BTreeSet<String>,
    ) -> Option<f64> {
        let mut total_h = self.eta_hours_opt(
            catalog,
            profile,
            target,
            qty,
            item_filter,
            step_scope,
        )?;
        if qty == 0 || depth >= 6 {
            return Some(total_h);
        }
        let (ingredients, currencies, prod_per_action): (
            &[mi2_data::ItemQty],
            &[mi2_data::CurrencyQty],
            f64,
        ) = match target {
            ChainTarget::Passive(PassiveTarget::Farming { recipe_id }) => {
                let Some(r) = catalog.farming_recipes.get(recipe_id) else {
                    return Some(total_h);
                };
                let per = if let Some(fid) = item_filter {
                    if fid == r.product.item_id {
                        r.product.quantity.max(1) as f64
                    } else {
                        return Some(total_h);
                    }
                } else {
                    1.0
                };
                (&r.ingredients.items, &r.ingredients.currencies, per)
            }
            ChainTarget::SkillAction(sa) => match sa {
                SkillActionTarget::Artisan { recipe_id, .. } => {
                    let Some(r) = catalog.artisan_recipes.get(recipe_id) else {
                        return Some(total_h);
                    };
                    let per = item_filter
                        .and_then(|fid| r.products.iter().find(|p| p.item_id == fid))
                        .map_or(1.0, |p| {
                            (p.quantity.max(1) as f64) * p.chance.clamp(0.0, 1.0)
                        });
                    (&r.ingredients.items, &r.ingredients.currencies, per)
                }
                SkillActionTarget::Cooking { recipe_id } => {
                    let Some(r) = catalog.cooking_recipes.get(recipe_id) else {
                        return Some(total_h);
                    };
                    let per = item_filter
                        .and_then(|fid| r.products.iter().find(|p| p.item_id == fid))
                        .map_or(1.0, |p| {
                            (p.quantity.max(1) as f64) * p.chance.clamp(0.0, 1.0)
                        });
                    (&r.ingredients.items, &r.ingredients.currencies, per)
                }
                SkillActionTarget::Herblore { recipe_id } => {
                    let Some(r) = catalog.herblore_recipes.get(recipe_id) else {
                        return Some(total_h);
                    };
                    let per = item_filter
                        .and_then(|fid| r.products.iter().find(|p| p.item_id == fid))
                        .map_or(1.0, |p| {
                            (p.quantity.max(1) as f64) * p.chance.clamp(0.0, 1.0)
                        });
                    (&r.ingredients.items, &r.ingredients.currencies, per)
                }
                SkillActionTarget::Firemaking { recipe_id } => {
                    let Some(r) = catalog.firemaking_recipes.get(recipe_id) else {
                        return Some(total_h);
                    };
                    let per = item_filter
                        .and_then(|fid| r.products.iter().find(|p| p.item_id == fid))
                        .map_or(1.0, |p| {
                            (p.quantity.max(1) as f64) * p.chance.clamp(0.0, 1.0)
                        });
                    (&r.ingredients.items, &r.ingredients.currencies, per)
                }
                _ => return Some(total_h),
            },
            _ => return Some(total_h),
        };
        if ingredients.is_empty() && currencies.is_empty() {
            return Some(total_h);
        }
        let actions_needed = if item_filter.is_some() {
            if !prod_per_action.is_finite() || prod_per_action <= 0.0 {
                return None;
            }
            ((qty as f64) / prod_per_action).ceil().max(1.0) as u64
        } else {
            qty
        };
        let (qid, step_u32) = step_scope.unwrap_or(("", 0));
        let bank_snapshot = remaining_bank.clone();
        for cur in currencies {
            if cur.quantity <= 0 {
                continue;
            }
            let need = actions_needed.saturating_mul(cur.quantity as u64);
            if need == 0 {
                continue;
            }
            let key = format!("currency:{}", cur.currency_id);
            let avail = remaining_bank
                .entry(key)
                .or_insert_with(|| profile.owned_pool.currency(&cur.currency_id).max(0) as u64);
            let shortfall = if use_bank_stock {
                let used = need.min(*avail);
                *avail = avail.saturating_sub(used);
                need.saturating_sub(used)
            } else {
                need
            };
            if shortfall == 0 {
                continue;
            }
            if crate::chain::is_gp_currency(&cur.currency_id) {
                continue;
            }
            *remaining_bank = bank_snapshot;
            return None;
        }
        for ing in ingredients {
            if ing.quantity <= 0 {
                continue;
            }
            let need = actions_needed.saturating_mul(ing.quantity as u64);
            if need == 0 {
                continue;
            }
            let avail = remaining_bank
                .entry(ing.item_id.clone())
                .or_insert_with(|| profile.owned_pool.consumable_quantity(&ing.item_id));
            let shortfall = if use_bank_stock {
                let used = need.min(*avail);
                *avail = avail.saturating_sub(used);
                need.saturating_sub(used)
            } else {
                need
            };
            if shortfall == 0 {
                continue;
            }
            if !visited.insert(ing.item_id.clone()) {
                if has_unlocked_gp_only_shop_source(
                    catalog,
                    profile,
                    &ing.item_id,
                    shortfall,
                    remaining_bank,
                ) {
                    continue;
                }
                *remaining_bank = bank_snapshot;
                return None;
            }
            let ing_target =
                self.resolve_item_target_for_step(catalog, profile, &ing.item_id, qid, step_u32, None);
            let ing_h_opt = self.eta_hours_with_ingredients_opt(
                catalog,
                profile,
                &ing_target,
                shortfall,
                Some(&ing.item_id),
                step_scope,
                use_bank_stock,
                remaining_bank,
                depth + 1,
                visited,
            );
            visited.remove(&ing.item_id);
            match ing_h_opt {
                Some(ing_h) => total_h += ing_h,
                None if has_unlocked_gp_only_shop_source(
                    catalog,
                    profile,
                    &ing.item_id,
                    shortfall,
                    remaining_bank,
                ) => {}
                None => {
                    *remaining_bank = bank_snapshot;
                    return None;
                }
            }
        }
        Some(total_h)
    }
}

fn has_unlocked_gp_only_shop_source(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    item_id: &str,
    qty_needed: u64,
    remaining_bank: &mut BTreeMap<String, u64>,
) -> bool {
    let mut best_limited: Option<(&str, u64, u64)> = None;
    for sp in catalog.shop_purchases.values() {
        let yield_each = sp
            .provides
            .items
            .iter()
            .filter(|p| p.item_id == item_id && p.quantity > 0)
            .fold(0u64, |acc, p| acc.saturating_add(p.quantity as u64));
        if yield_each == 0 {
            continue;
        }
        let gp_only = sp.costs.items.iter().all(|i| i.quantity <= 0)
            && sp
                .costs
                .currencies
                .iter()
                .all(|c| c.quantity <= 0 || crate::chain::is_gp_currency(&c.currency_id));
        if !gp_only {
            continue;
        }
        if !evaluate_requirements(
            &catalog.effective_shop_purchase_requirements(sp),
            profile,
            catalog,
        )
        .is_unlocked()
        {
            continue;
        }
        if sp.default_buy_limit <= 0 {
            return true;
        }
        let buys_needed = qty_needed.div_ceil(yield_each);
        let key = format!("shop_buy_limit:{}", sp.id);
        let rem_buys = remaining_bank.get(&key).copied().unwrap_or_else(|| {
            let bought = u64::from(profile.shop_purchases.get(&sp.id).copied().unwrap_or(0));
            (sp.default_buy_limit as u64).saturating_sub(bought)
        });
        if rem_buys >= buys_needed
            && best_limited.is_none_or(|(best_id, _, _)| sp.id.as_str() < best_id)
        {
            best_limited = Some((sp.id.as_str(), rem_buys, buys_needed));
        }
    }
    if let Some((sp_id, rem_buys, buys_needed)) = best_limited {
        remaining_bank.insert(
            format!("shop_buy_limit:{sp_id}"),
            rem_buys.saturating_sub(buys_needed),
        );
        return true;
    }
    false
}

#[cfg(test)]
fn evaluate_quest_combat_advisory(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    enemy_id: &str,
    kills_required: u64,
    required_player_style: Option<&str>,
    area_override: Option<&str>,
) -> Option<QuestCombatAdvisory> {
    evaluate_quest_combat_advisory_cached(
        catalog,
        profile,
        enemy_id,
        kills_required,
        required_player_style,
        area_override,
        None,
    )
}

fn evaluate_quest_combat_advisory_cached(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    enemy_id: &str,
    kills_required: u64,
    required_player_style: Option<&str>,
    area_override: Option<&str>,
    best_weapons: Option<&rustc_hash::FxHashMap<&'static str, &str>>,
) -> Option<QuestCombatAdvisory> {
    let enemy = catalog.enemies.get(enemy_id)?;
    let area_id = area_override
        .map(str::to_string)
        .or_else(|| find_enemy_area(catalog, enemy_id).map(str::to_string));
    let area_name = area_id.as_deref().and_then(|aid| {
        catalog
            .combat_areas
            .get(aid)
            .map(|a| a.display_name.clone())
            .or_else(|| catalog.dungeons.get(aid).map(|d| d.display_name.clone()))
    });
    let combat_loadout = profile.loadout_for_enemy(enemy_id);
    let enemy_style = infer_enemy_style(catalog, enemy);
    let recommended_style = required_player_style
        .map(short_id)
        .unwrap_or_else(|| counter_style_for(enemy_style));
    let enemy_cl = estimate_enemy_combat_level(catalog, enemy);

    let cfg = CombatSimConfig {
        time_weather: Some(profile.time_weather.clone()),
        collect_stat_provenance: false,
        ..CombatSimConfig::default()
    };
    let snap_sum = crate::combat::build_worst_snapshot_and_summary_with_cfg(
        catalog,
        profile,
        &combat_loadout,
        enemy_id,
        area_id.as_deref(),
        &cfg,
    );

    let (safe, lethal, max_hit, ae_thresh, kill_time_s, cannot_attack_reason) =
        if let Some((snap, s)) = &snap_sum {
            let shared = &snap.shared;
            let missing_ammo = shared.player_required_ammo_type.is_some()
                && match shared.player_ammo_item_id.as_deref() {
                    None => true,
                    Some(ammo_id) => {
                        shared.player_ammo_depletion_mode
                            == mi2_data::profile::DepletionMode::Deplete
                            && profile.owned_pool.consumable_quantity(ammo_id) == 0
                    }
                };
            let missing_spell = shared.player_uses_spells && shared.player_spell_id.is_none();
            let missing_runes = shared.player_uses_spells
                && shared.player_spell_id.is_some()
                && combat_loadout.rune_depletion_mode == mi2_data::profile::DepletionMode::Deplete
                && shared.player_spell_rune_costs.iter().any(|rc| {
                    profile.owned_pool.consumable_quantity(&rc.item_id) < rc.quantity.max(1) as u64
                });
            let can_attack = !missing_ammo && !missing_spell && !missing_runes;
            let est = crate::combat::analytical_encounter_estimate(s);
            let has_dps = can_attack && est.raw_dps > 1e-6 && est.kill_seconds.is_finite();
            let kill_s = if has_dps { est.kill_seconds } else { 0.0 };
            let reason = if missing_ammo {
                Some("Cannot attack: equip matching ammo with stock in your Combat loadout.")
            } else if missing_spell {
                Some("Cannot attack: select a Magic spell in your Combat loadout.")
            } else if missing_runes {
                Some("Cannot attack: insufficient runes in bank for the selected Magic spell.")
            } else if !has_dps {
                Some("Current gear deals 0 DPS to this enemy (check combat style/immunity).")
            } else {
                None
            };
            (
                !s.lethal_oneshot_warning && has_dps,
                s.lethal_oneshot_warning,
                s.enemy_worst_case_hit.max(s.enemy_effective_max_hit),
                s.auto_eat_threshold_hp,
                kill_s,
                reason,
            )
        } else {
            (false, true, 0, 0.0, 0.0, None)
        };

    let mut gear_tips: Vec<String> = Vec::new();
    if let Some(reason) = cannot_attack_reason {
        gear_tips.push(reason.to_string());
    }
    if let Some(req_st) = required_player_style {
        gear_tips.push(format!(
            "Quest requires {} combat style — equip a {} weapon.",
            short_id(req_st),
            short_id(req_st)
        ));
    } else {
        gear_tips.push(format!(
            "Enemy uses {enemy_style} — {recommended_style} has Combat Triangle advantage."
        ));
    }
    if let Some(el) = enemy.element.as_deref() {
        gear_tips.push(format!("Enemy element: {}.", short_id(el)));
    }

    // Suggest an owned weapon matching `recommended_style` if current weapon doesn't match
    let cur_weapon_style = combat_loadout
        .equipment
        .get("MelvorBase:Weapon")
        .and_then(|wid| catalog.items.get(wid))
        .and_then(|it| weapon_combat_style(catalog, it));
    let cur_matches_style = cur_weapon_style == Some(recommended_style);
    if !cur_matches_style {
        let best_name: Option<&str> = if let Some(map) = best_weapons {
            map.get(recommended_style).copied()
        } else {
            let mut owned_weapons: Vec<&mi2_data::Item> = catalog
                .items
                .values()
                .filter(|it| {
                    profile.owned_pool.is_owned(&it.id)
                        && weapon_combat_style(catalog, it) == Some(recommended_style)
                        && it.capabilities.equipment.as_ref().is_none_or(|eq| {
                            evaluate_requirements(&eq.requirements, profile, catalog).is_unlocked()
                        })
                })
                .collect();
            owned_weapons.sort_by_key(|a| std::cmp::Reverse(a.sells_for.quantity));
            owned_weapons.first().map(|it| it.display_name.as_str())
        };
        if let Some(best_w) = best_name {
            gear_tips.push(format!(
                "Owned weapon ready: equip {best_w} ({recommended_style})."
            ));
        }
    }

    if lethal {
        gear_tips.push(format!(
            "Lethal Risk: enemy max hit ({max_hit}) exceeds Auto-Eat threshold ({:.0} HP) — upgrade armor/HP, use Damage Reduction prayers/potions, or equip high-heal Food.",
            ae_thresh
        ));
    } else if combat_loadout.food.as_ref().filter(|f| f.enabled).is_none() && max_hit > 0 {
        gear_tips.push("Equip Food in your Combat loadout for safe Auto-Eat.".to_string());
    }

    let combat_target = area_id.as_ref().map(|aid| {
        if catalog.dungeons.contains_key(aid) {
            CombatTarget::Dungeon(aid.clone())
        } else {
            CombatTarget::EnemyInArea {
                enemy_id: enemy.id.clone(),
                area_id: aid.clone(),
            }
        }
    });

    Some(QuestCombatAdvisory {
        enemy_id: enemy.id.clone(),
        enemy_name: enemy.display_name.clone(),
        enemy_icon: enemy.icon.clone(),
        area_id,
        area_name,
        enemy_combat_level: enemy_cl,
        enemy_style: enemy_style.to_string(),
        required_player_style: required_player_style.map(|s| short_id(s).to_string()),
        recommended_player_style: recommended_style.to_string(),
        safe_in_current_gear: safe,
        lethal_oneshot_warning: lethal,
        enemy_max_hit: max_hit,
        auto_eat_threshold_hp: ae_thresh,
        estimated_kill_time_s: kill_time_s,
        kills_required,
        estimated_total_hours: if kill_time_s > 0.0 {
            (kill_time_s * (kills_required.max(1) as f64)) / 3600.0
        } else {
            0.0
        },
        gear_tips,
        combat_target,
    })
}

fn hunting_rare_species_prob(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    animal_id: &str,
    species_id: &str,
) -> Option<f64> {
    let animal = catalog.hunting_animals.get(animal_id)?;
    let loadout = crate::skills::hunting::default_loadout(catalog, profile, animal_id);
    let eff_lo = crate::skills::thieving::strip_zero_stock_bare_toolbelt_consumables(
        catalog, profile, &loadout,
    );
    let mut ctx = crate::stats::ModifierContext::for_skill("MelvorBase:Hunting")
        .with_hunting_animal(&animal.id)
        .with_location(&animal.location);
    ctx.time_weather = Some(profile.time_weather.clone());
    ctx.require_consumable_stock = true;
    ctx.hunting_tool_id = animal.tool.clone();
    ctx.hunting_trap_type = animal.trap_type.clone();
    ctx.hunting_bait_active = eff_lo.bait.as_ref().is_some_and(|b| {
        b.enabled
            && animal.preferred_bait.as_deref() == Some(b.item_id.as_str())
            && (b.depletion_mode != mi2_data::profile::DepletionMode::Deplete
                || b.quantity_override
                    .unwrap_or_else(|| profile.owned_pool.consumable_quantity(&b.item_id))
                    > 0)
    });
    crate::stats::populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Hunting"));
    let stats = crate::stats::aggregate_stats_numeric(catalog, profile, &eff_lo, &ctx);
    let rare_species_chance = crate::stats::combine_group_c(
        animal.base_rare_species_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatRareSpeciesChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedRareSpeciesChance"),
    )
    .clamp(0.0, 1.0);

    let mut total_eligible_weight = 0.0_f64;
    let mut species_weight = 0.0_f64;
    for r in &animal.rare_species {
        let w = r.weight.max(0.0);
        if w <= 0.0 {
            continue;
        }
        if !catalog.hunting_animal_species.contains_key(&r.species_id) {
            continue;
        }
        total_eligible_weight += w;
        if r.species_id == species_id {
            species_weight += w;
        }
    }
    if rare_species_chance <= 0.0 || total_eligible_weight <= 0.0 || species_weight <= 0.0 {
        return None;
    }
    Some(rare_species_chance * (species_weight / total_eligible_weight))
}

fn quick_target_eta_hours_opt(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &ChainTarget,
    qty: u64,
    item_filter: Option<&str>,
) -> Option<f64> {
    if qty == 0 {
        return Some(0.0);
    }
    match target {
        ChainTarget::SkillAction(sa) => {
            let loadout = sa.default_loadout(catalog, profile);
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(0.5),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: 1.0,
                enforce_ingredient_stock: false,
                stop_on_death: true,
                time_weather: Some(profile.time_weather.clone()),
                ..SkillSimConfig::default()
            };
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x9E37_79B9);
            let res = simulate_skill_trial(catalog, profile, &loadout, sa, &cfg, &mut rng);
            let completed = item_filter.map_or(res.actions_completed, |id| res.total_produced(id));
            if completed == 0 || res.deaths > 0 || res.elapsed_hours <= 0.0 {
                return None;
            }
            Some(qty as f64 * res.elapsed_hours / completed as f64)
        }
        ChainTarget::Passive(PassiveTarget::Farming { recipe_id }) => catalog
            .farming_recipes
            .get(recipe_id)
            .filter(|r| {
                evaluate_requirements(
                    &catalog.effective_farming_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
            .map(|r| {
                let has_plot_unlocks = !profile.farming.unlocked_plots.is_empty()
                    || !profile.unlocked_farming_plots.is_empty();
                let plots = catalog
                    .farming_plots
                    .values()
                    .filter(|p| {
                        p.category == r.category
                            && if has_plot_unlocks {
                                profile.is_farming_plot_unlocked(&p.id)
                            } else {
                                evaluate_requirements(&p.requirements, profile, catalog)
                                    .is_unlocked()
                            }
                    })
                    .count()
                    .max(1) as u64;
                if item_filter.is_none() {
                    // Planting count (`FarmingPlantRecipe`): planting up to `plots` seeds is
                    // immediate (`0.0` growth time); each extra wave beyond the first requires
                    // one growth cycle to free the plots.
                    let grow_cycles = qty.div_ceil(plots).saturating_sub(1);
                    grow_cycles as f64 * (r.base_interval / 3_600_000.0)
                } else {
                    let yield_per_batch = plots * (r.product.quantity.max(1) as u64);
                    let batches = qty.max(1).div_ceil(yield_per_batch);
                    batches as f64 * (r.base_interval / 3_600_000.0)
                }
            }),
        ChainTarget::Combat(ct) => {
            let (enemy_id, area_id) = match ct {
                CombatTarget::EnemyInArea { enemy_id, area_id } => {
                    (enemy_id.as_str(), Some(area_id.as_str()))
                }
                CombatTarget::Enemy(enemy_id) => {
                    (enemy_id.as_str(), find_enemy_area(catalog, enemy_id))
                }
                _ => return None,
            };
            let enemy = catalog.enemies.get(enemy_id)?;
            if let Some(aid) = area_id
                && let Some(area) = catalog.combat_areas.get(aid)
                && !evaluate_requirements(
                    &catalog.effective_combat_area_requirements(area),
                    profile,
                    catalog,
                )
                .is_unlocked()
            {
                return None;
            }
            if !evaluate_requirements(
                &catalog.effective_enemy_requirements(enemy),
                profile,
                catalog,
            )
            .is_unlocked()
            {
                return None;
            }
            let combat_loadout = profile.loadout_for_enemy(enemy_id);
            let mut stances: Vec<(&str, f64)> = enemy
                .stances
                .iter()
                .filter(|s| s.weight.is_finite() && s.weight > 0.0)
                .map(|s| (s.stance_id.as_str(), s.weight))
                .collect();
            if stances.is_empty() {
                stances.push((
                    enemy
                        .stances
                        .first()
                        .map_or("MelvorBase:Stab", |s| s.stance_id.as_str()),
                    1.0,
                ));
            }
            let cfg = CombatSimConfig {
                fresh_slayer_tasks: true,
                time_weather: Some(profile.time_weather.clone()),
                collect_stat_provenance: false,
                ..CombatSimConfig::default()
            };
            let mask = crate::combat::tick::ActiveConsumableMask::initial(
                catalog,
                profile,
                &combat_loadout,
                &cfg,
            );
            let mut total_weight = 0.0_f64;
            let mut weighted_kill_seconds = 0.0_f64;
            for (stance_id, weight) in stances {
                let snap = crate::combat::tick::build_fight_snapshot(
                    catalog,
                    profile,
                    &combat_loadout,
                    &mask,
                    enemy,
                    stance_id,
                    area_id,
                    false,
                    &cfg,
                );
                let shared = &snap.shared;
                let missing_ammo = shared.player_required_ammo_type.is_some()
                    && match shared.player_ammo_item_id.as_deref() {
                        None => true,
                        Some(ammo_id) => {
                            shared.player_ammo_depletion_mode
                                == mi2_data::profile::DepletionMode::Deplete
                                && profile.owned_pool.consumable_quantity(ammo_id) == 0
                        }
                    };
                if missing_ammo
                    || (shared.player_uses_spells
                        && (shared.player_spell_id.is_none()
                            || (combat_loadout.rune_depletion_mode
                                == mi2_data::profile::DepletionMode::Deplete
                                && shared.player_spell_rune_costs.iter().any(|rc| {
                                    profile.owned_pool.consumable_quantity(&rc.item_id)
                                        < rc.quantity.max(1) as u64
                                }))))
                {
                    return None;
                }
                let sum = crate::combat::tick::summarize_snapshot(catalog, &snap);
                let est = crate::combat::analytical_encounter_estimate(&sum);
                if est.raw_dps <= 1e-6 || !est.kill_seconds.is_finite() {
                    return None;
                }
                weighted_kill_seconds += weight * est.kill_seconds.max(0.2);
                total_weight += weight;
            }
            if total_weight <= 0.0 {
                return None;
            }
            let avg_kill_seconds = weighted_kill_seconds / total_weight;
            let kph = 3600.0 / avg_kill_seconds.max(0.2);
            if let Some(iid) = item_filter {
                let rate = if let Some(aid) = area_id {
                    crate::mastery::compute_analytical_combat_drops(
                        catalog,
                        profile,
                        &combat_loadout,
                        enemy_id,
                        aid,
                        kph,
                    )
                    .get(iid)
                    .copied()
                    .unwrap_or(0.0)
                } else {
                    let mut per_kill = 0.0_f64;
                    for fi in &enemy.drops.fixed_items {
                        if fi.item_id == iid {
                            per_kill +=
                                0.5 * (fi.min_quantity.max(0) + fi.max_quantity.max(0)) as f64;
                        }
                    }
                    for dt in &enemy.drops.item_tables {
                        let tc = dt.chance.clamp(0.0, 1.0);
                        let tw: f64 = dt.table.iter().map(|r| r.weight.max(0.0)).sum();
                        if tc <= 0.0 || tw <= 0.0 {
                            continue;
                        }
                        for row in &dt.table {
                            if row.item_id == iid && row.weight > 0.0 {
                                per_kill += tc
                                    * (row.weight / tw)
                                    * 0.5
                                    * (row.min_quantity.max(0) + row.max_quantity.max(0)) as f64;
                            }
                        }
                    }
                    per_kill * kph
                };
                if rate <= 1e-9 {
                    return None;
                }
                Some(qty as f64 / rate)
            } else {
                Some(qty as f64 / kph)
            }
        }
        _ => None,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn quick_target_eta_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &ChainTarget,
    qty: u64,
    item_filter: Option<&str>,
) -> f64 {
    quick_target_eta_hours_opt(catalog, profile, target, qty, item_filter).unwrap_or(0.0)
}

fn item_name_and_icon(catalog: &GameCatalog, item_id: &str) -> (String, Option<String>) {
    catalog
        .items
        .get(item_id)
        .map(|i| (i.display_name.clone(), Some(i.icon.clone())))
        .unwrap_or_else(|| (short_id(item_id).to_string(), None))
}

/// Computes the complete Quest Progression & Fastest Pathing Roadmap for all live playable quests.
pub fn plan_quest_progression(
    catalog: &GameCatalog,
    req: &QuestProgressionRequest,
    token: &SimJobToken,
) -> Result<QuestProgressionReport, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    let profile = &req.profile;
    let min_thiev = req
        .min_thieving_success_chance
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);

    let mut playable: Vec<&Quest> = catalog
        .quests
        .values()
        .filter(|q| is_playable_quest(q))
        .collect();
    playable.sort_by_key(|q| quest_sort_key(q));

    // 1. Collect all skills that have unmet level requirements across incomplete quests so we
    //    compute the fastest XP/hr training method for each deficit skill ONCE in parallel!
    let mut deficit_skills: BTreeSet<String> = BTreeSet::new();
    for q in &playable {
        if profile.completed_quests.contains(&q.id) || profile.claimable_quests.contains(&q.id) {
            continue;
        }
        for r in q
            .visual_required
            .conditions
            .iter()
            .chain(q.visual_recommended.conditions.iter())
            .chain(q.requirements.iter())
            .chain(q.display_requirements.iter())
        {
            if let RequirementKind::Level { skill_id, level } = &r.kind
                && profile.skill_level(skill_id) < *level
            {
                deficit_skills.insert(skill_id.clone());
            }
        }
    }

    let best_xp_by_skill: HashMap<String, BestSkillXpMethod> = deficit_skills
        .into_iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .filter_map(|sid| {
            if token.is_cancelled() {
                return None;
            }
            let best = find_best_skill_xp_method(catalog, profile, &sid, token)?;
            Some((sid, best))
        })
        .collect();
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    // 2. Evaluate each quest in parallel
    let plan_cache = QuestPlanCache::build(catalog, profile);
    let thiev_loadout = profile.loadout_for_skill("MelvorBase:Thieving");
    let quests: Result<Vec<QuestPlanSummary>, SimError> = playable
        .par_iter()
        .map(|q| {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }

            let claimed = profile.completed_quests.contains(&q.id);
            let is_completed = claimed || profile.claimable_quests.contains(&q.id);
            let active_step = profile.active_quest_steps.get(&q.id).copied();

            let mut prereqs: Vec<String> = Vec::new();
            let mut unmet_prereqs: Vec<String> = Vec::new();
            for r in q
                .requirements
                .iter()
                .chain(q.display_requirements.iter())
            {
                if let RequirementKind::QuestComplete { quest_id } = &r.kind {
                    let qname = catalog
                        .quests
                        .get(quest_id)
                        .map_or_else(|| short_id(quest_id).to_string(), |pq| pq.display_name.clone());
                    if !prereqs.contains(&qname) {
                        prereqs.push(qname.clone());
                    }
                    if !profile.completed_quests.contains(quest_id)
                        && !unmet_prereqs.contains(&qname)
                    {
                        unmet_prereqs.push(qname);
                    }
                }
            }

            // Handle non-Level entries in `visual_required.conditions` (e.g. MQ14 / MQ17)
            // before computing `status` so unmet visual/display gates cannot be marked Available.
            let mut non_level_visual_reqs: Vec<mi2_data::requirements::Requirement> = Vec::new();
            for r in &q.visual_required.conditions {
                if matches!(r.kind, RequirementKind::Level { .. }) {
                    continue;
                }
                if let RequirementKind::QuestComplete { quest_id } = &r.kind {
                    let qname = catalog.quests.get(quest_id).map_or_else(
                        || short_id(quest_id).to_string(),
                        |pq| pq.display_name.clone(),
                    );
                    if !prereqs.contains(&qname) {
                        prereqs.push(qname.clone());
                    }
                    if !profile.completed_quests.contains(quest_id)
                        && !unmet_prereqs.contains(&qname)
                    {
                        unmet_prereqs.push(qname);
                    }
                }
                non_level_visual_reqs.push(r.clone());
            }

            let reqs_unlocked = evaluate_requirements(&q.requirements, profile, catalog).is_unlocked();
            let display_status = evaluate_requirements(&q.display_requirements, profile, catalog);
            let display_reqs_unlocked = display_status.is_unlocked();
            let unmet_display_reasons: Vec<(String, String)> = match display_status {
                mi2_data::requirements::RequirementStatus::Unlocked => Vec::new(),
                mi2_data::requirements::RequirementStatus::Locked(reasons) => reasons
                    .into_iter()
                    .filter(|u| !u.description.is_empty())
                    .map(|u| (u.kind, u.description))
                    .collect(),
            };
            let visual_status = evaluate_requirements(&non_level_visual_reqs, profile, catalog);
            let visual_non_level_unlocked = visual_status.is_unlocked();
            let unmet_visual_non_level: Vec<(String, String)> = match visual_status {
                mi2_data::requirements::RequirementStatus::Unlocked => Vec::new(),
                mi2_data::requirements::RequirementStatus::Locked(reasons) => reasons
                    .into_iter()
                    .filter(|u| !u.description.is_empty())
                    .map(|u| (u.kind, u.description))
                    .collect(),
            };

            let status = if claimed {
                QuestStatus::Completed
            } else if is_completed {
                QuestStatus::Claimable
            } else if active_step.is_some() {
                QuestStatus::InProgress
            } else if unmet_prereqs.is_empty()
                && reqs_unlocked
                && display_reqs_unlocked
                && visual_non_level_unlocked
            {
                QuestStatus::Available
            } else {
                QuestStatus::Locked
            };
            let current_step_index = if is_completed {
                q.steps.len()
            } else {
                active_step.unwrap_or(0) as usize
            };

            // Skill requirements (keep required and recommended levels distinct)
            let mut skill_req_map: BTreeMap<String, (Option<u32>, Option<u32>)> = BTreeMap::new();
            for (r, is_req) in q
                .visual_required
                .conditions
                .iter()
                .map(|r| (r, true))
                .chain(q.requirements.iter().map(|r| (r, true)))
                .chain(q.display_requirements.iter().map(|r| (r, true)))
                .chain(q.visual_recommended.conditions.iter().map(|r| (r, false)))
            {
                if let RequirementKind::Level { skill_id, level } = &r.kind {
                    let entry = skill_req_map.entry(skill_id.clone()).or_insert((None, None));
                    if is_req {
                        entry.0 = Some(entry.0.map_or(*level, |v| v.max(*level)));
                    } else {
                        entry.1 = Some(entry.1.map_or(*level, |v| v.max(*level)));
                    }
                }
            }

            let mut skill_requirements: Vec<QuestSkillRequirement> = Vec::new();
            let mut skill_prep_hours = 0.0_f64;
            let mut push_skill_req = |skill_id: &str, req_lv: u32, is_required: bool| {
                let cur_lv = profile.skill_level(skill_id).max(1);
                let cur_xp = profile
                    .skills
                    .get(skill_id)
                    .map_or(0.0, |s| s.xp.max(standard_xp_for_level(cur_lv)));
                let target_xp = standard_xp_for_level(req_lv);
                let is_met = cur_lv >= req_lv;
                let xp_needed = if is_met {
                    0.0
                } else {
                    (target_xp - cur_xp).max(0.0)
                };
                let best_m = if !is_met {
                    best_xp_by_skill.get(skill_id)
                } else {
                    None
                };
                let est_h = if let Some(m) = best_m {
                    if m.xp_per_hr > 1e-6 {
                        xp_needed / m.xp_per_hr
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                if !is_met && is_required && !is_completed {
                    skill_prep_hours += est_h;
                }
                let skill_name = catalog
                    .skills
                    .get(skill_id)
                    .map_or_else(|| short_id(skill_id).to_string(), |s| s.display_name.clone());
                skill_requirements.push(QuestSkillRequirement {
                    skill_id: skill_id.to_string(),
                    skill_name,
                    current_level: cur_lv,
                    required_level: req_lv,
                    is_required,
                    is_met,
                    xp_needed,
                    best_method_name: best_m.map(|m| m.display_name.clone()),
                    best_method_icon: best_m.map(|m| m.icon.clone()),
                    best_method_xp_per_hr: best_m.map_or(0.0, |m| m.xp_per_hr),
                    estimated_hours: est_h,
                    best_method_target: best_m.map(|m| m.target.clone()),
                });
            };
            for (skill_id, (max_req, max_rec)) in skill_req_map {
                if let Some(req_lv) = max_req {
                    push_skill_req(&skill_id, req_lv, true);
                }
                if let Some(rec_lv) = max_rec
                    && max_req.is_none_or(|r| rec_lv > r)
                {
                    push_skill_req(&skill_id, rec_lv, false);
                }
            }
            skill_requirements.sort_by(|a, b| {
                a.is_met
                    .cmp(&b.is_met)
                    .then_with(|| b.is_required.cmp(&a.is_required))
                    .then_with(|| b.estimated_hours.total_cmp(&a.estimated_hours))
            });

            let mut custom_requirements: Vec<String> = q
                .visual_required
                .custom_conditions
                .iter()
                .chain(q.visual_recommended.custom_conditions.iter())
                .map(|s| strip_bbcode(s))
                .filter(|s| !s.is_empty())
                .collect();
            for (kind, desc) in unmet_visual_non_level
                .iter()
                .chain(unmet_display_reasons.iter())
            {
                if kind != "QuestComplete" && kind != "Level" && !custom_requirements.contains(desc)
                {
                    custom_requirements.push(desc.clone());
                }
            }

            // Step-by-step pathing
            let mut steps_out: Vec<QuestStepPlan> = Vec::with_capacity(q.steps.len());
            let mut combat_advisories: Vec<QuestCombatAdvisory> = Vec::new();
            let mut thieving_advisories: Vec<ThievingSafetyAdvisory> = Vec::new();
            let mut seen_enemies: BTreeSet<String> = BTreeSet::new();
            let mut seen_thiev: BTreeSet<String> = BTreeSet::new();
            let mut remaining_bank: BTreeMap<String, u64> = BTreeMap::new();
            let mut execution_hours = 0.0_f64;
            let mut incomplete_timing = !is_completed && skill_requirements.iter().any(|s|
                s.is_required && !s.is_met && s.estimated_hours <= 0.);

            for (sidx, st) in q.steps.iter().enumerate() {
                let step_done = is_completed || sidx < current_step_index;
                let is_current = status == QuestStatus::InProgress && sidx == current_step_index;
                let step_u32 = sidx as u32;
                let step_scope = Some((q.id.as_str(), step_u32));
                // Simulate objectives for `(quest.id, sidx)` with that quest step marked active so
                // `QuestStepActive`/`QuestTaskGoalActive` gates on THIS quest's step pass while
                // real skill/shop/other-quest gates continue to enforce lockouts.
                let step_profile_cow: std::borrow::Cow<'_, PlayerProfile> =
                    if profile.active_quest_steps.get(&q.id) == Some(&step_u32)
                        && !profile.active_quest_step_progress.contains_key(&q.id)
                    {
                        std::borrow::Cow::Borrowed(profile)
                    } else {
                        let mut p = profile.clone();
                        p.active_quest_steps.insert(q.id.clone(), step_u32);
                        p.active_quest_step_progress.remove(&q.id);
                        std::borrow::Cow::Owned(p)
                    };
                let step_profile = step_profile_cow.as_ref();
                let mut objectives: Vec<QuestObjectivePlan> = Vec::new();
                let mut objective_unpriced: Vec<bool> = Vec::new();
                let mut step_h = 0.0_f64;

                for task in &st.tasks {
                    // Collect item quantities already produced by `ArtisanCreateRecipe` /
                    // `ActionGainItem` goals in this same task so `cost_items` ETAs aren't
                    // double-counted.
                    let mut task_covered_items: HashMap<&str, u64> = HashMap::new();
                    for g in &task.goals {
                        let gt = g
                            .get("Type")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        let data = g.get("Data");
                        let max_p = data
                            .and_then(|d| d.get("MaxProgress"))
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(1)
                            .max(1);
                        match gt {
                            "MelvorBase:ActionGainItem" => {
                                if let Some(iid) = data
                                    .and_then(|d| d.get("Item"))
                                    .and_then(serde_json::Value::as_str)
                                {
                                    *task_covered_items.entry(iid).or_default() += max_p;
                                }
                            }
                            "MelvorBase:ArtisanCreateRecipe" => {
                                if let Some(rid) = data
                                    .and_then(|d| d.get("Recipe"))
                                    .and_then(serde_json::Value::as_str)
                                    && let Some(r) = catalog.artisan_recipes.get(rid)
                                {
                                    let use_output_qty = data
                                        .and_then(|d| d.get("UseOutputQuantity"))
                                        .and_then(serde_json::Value::as_bool)
                                        .unwrap_or(false);
                                    for p in &r.products {
                                        if p.chance <= 0.0 {
                                            continue;
                                        }
                                        let qty_covered = if use_output_qty {
                                            max_p
                                        } else {
                                            let per = ((p.quantity.max(1) as f64)
                                                * p.chance.clamp(0.0, 1.0))
                                            .floor()
                                            .max(0.0)
                                                as u64;
                                            max_p.saturating_mul(per)
                                        };
                                        if qty_covered > 0 {
                                            *task_covered_items
                                                .entry(p.item_id.as_str())
                                                .or_default() += qty_covered;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }

                    // Snapshot starting bank for items produced by same-task goals BEFORE `Provide`
                    // debits `remaining_bank`, so goal objectives report accurate `owned_in_bank`.
                    let mut task_start_bank: BTreeMap<&str, u64> = BTreeMap::new();
                    for &iid in task_covered_items.keys() {
                        let start_qty = *remaining_bank
                            .entry(iid.to_string())
                            .or_insert_with(|| profile.owned_pool.consumable_quantity(iid));
                        task_start_bank.insert(iid, start_qty);
                    }

                    // 1. Item Costs (Turn-ins)
                    // Consume same-task goal production (`task_covered_items`) before debiting
                    // `remaining_bank`, so a task requiring both `ActionGainItem(N× X)` and
                    // `Provide(N× X)` preserves the player's pre-existing `X` in `remaining_bank`
                    // (net bank delta = `start + produced - provided`).
                    for ci in &task.cost_items {
                        let need = ci.quantity.max(1) as u64;
                        let avail = remaining_bank
                            .entry(ci.item_id.clone())
                            .or_insert_with(|| profile.owned_pool.consumable_quantity(&ci.item_id));
                        let bank = *avail;
                        let covered_entry = task_covered_items
                            .entry(ci.item_id.as_str())
                            .or_default();
                        let used_covered = if step_done {
                            0
                        } else {
                            need.min(*covered_entry)
                        };
                        *covered_entry = covered_entry.saturating_sub(used_covered);
                        let need_after_covered = need.saturating_sub(used_covered);
                        let used_bank = if step_done || !req.use_bank_stock {
                            0
                        } else {
                            need_after_covered.min(*avail)
                        };
                        *avail = avail.saturating_sub(used_bank);
                        let rem = if req.use_bank_stock {
                            need.saturating_sub(bank)
                        } else {
                            need
                        };
                        let uncharged_rem = need_after_covered.saturating_sub(used_bank);
                        let (iname, icon) = item_name_and_icon(catalog, &ci.item_id);
                        let target = plan_cache.resolve_item_target_for_step(
                            catalog,
                            step_profile,
                            &ci.item_id,
                            &q.id,
                            step_u32,
                            None,
                        );
                        let eta_opt = if step_done || uncharged_rem == 0 {
                            Some(0.0)
                        } else {
                            let mut visited = BTreeSet::from([ci.item_id.clone()]);
                            plan_cache.eta_hours_with_ingredients_opt(
                                catalog,
                                step_profile,
                                &target,
                                uncharged_rem,
                                Some(&ci.item_id),
                                step_scope,
                                req.use_bank_stock,
                                &mut remaining_bank,
                                0,
                                &mut visited,
                            )
                        };
                        let eta = eta_opt.unwrap_or(0.0);
                        step_h += eta;
                        let detail = if rem == 0 {
                            format!("In Bank: {bank} / {need} (Ready to turn in)")
                        } else if bank > 0 {
                            format!("In Bank: {bank} / {need} (Need {rem} more)")
                        } else {
                            format!("Need {need} (Craft / gather via Calculator)")
                        };
                        objectives.push(QuestObjectivePlan {
                            kind: "Provide".to_string(),
                            title: format!("Provide {need}× {iname}"),
                            detail,
                            icon,
                            target_quantity: need,
                            owned_in_bank: bank,
                            remaining_quantity: rem,
                            is_satisfied: step_done || rem == 0,
                            estimated_hours: eta,
                            calculator_target: Some(target),
                            combat_advisory: None,
                            thieving_advisory: None,
                        });
                        objective_unpriced.push(!step_done && rem > 0 && eta_opt.is_none());
                    }

                    // 2. Active Goals
                    for g in &task.goals {
                        let gt = g
                            .get("Type")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        let data = g.get("Data");
                        let d_str = |k: &str| {
                            data.and_then(|d| d.get(k))
                                .and_then(serde_json::Value::as_str)
                        };
                        let max_p = data
                            .and_then(|d| d.get("MaxProgress"))
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(1)
                            .max(1);

                        match gt {
                            "MelvorBase:CombatKillEnemy" => {
                                if let Some(eid) = d_str("Enemy") {
                                    let req_style = d_str("PlayerCombatStyle");
                                    let adv = evaluate_quest_combat_advisory_cached(
                                        catalog,
                                        step_profile,
                                        eid,
                                        max_p,
                                        req_style,
                                        None,
                                        Some(&plan_cache.best_weapon_by_style),
                                    );
                                    let ename = catalog
                                        .enemies
                                        .get(eid)
                                        .map_or_else(|| short_id(eid).to_string(), |e| e.display_name.clone());
                                    let icon = catalog.enemies.get(eid).map(|e| e.icon.clone());
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        adv.as_ref().map_or(0.0, |a| a.estimated_total_hours)
                                    };
                                    step_h += eta;
                                    let detail = if let Some(a) = &adv {
                                        let safety = if a.lethal_oneshot_warning {
                                            "Lethal Risk — upgrade gear/food!"
                                        } else if a.safe_in_current_gear {
                                            "Safe in current gear"
                                        } else {
                                            "Check gear/Auto-Eat"
                                        };
                                        format!(
                                            "Lv {} {} · Use {} · {}",
                                            a.enemy_combat_level,
                                            a.enemy_style,
                                            a.recommended_player_style,
                                            safety
                                        )
                                    } else {
                                        format!("Defeat {max_p}× {ename}")
                                    };
                                    if let Some(a) = &adv
                                        && seen_enemies.insert(eid.to_string())
                                    {
                                        combat_advisories.push(a.clone());
                                    }
                                    let combat_unpriced = !step_done
                                        && adv.as_ref().is_none_or(|a| {
                                            !a.estimated_kill_time_s.is_finite()
                                                || a.estimated_kill_time_s <= 0.0
                                        });
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Combat".to_string(),
                                        title: format!("Defeat {max_p}× {ename}"),
                                        detail,
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: adv
                                            .as_ref()
                                            .and_then(|a| a.combat_target.clone())
                                            .map(ChainTarget::Combat),
                                        combat_advisory: adv,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(combat_unpriced);
                                }
                            }
                            "MelvorBase:CompleteDungeon" => {
                                if let Some(did) = d_str("Dungeon") {
                                    let dungeon = catalog.dungeons.get(did);
                                    let dname = dungeon.map_or_else(
                                        || short_id(did).to_string(),
                                        |d| d.display_name.clone(),
                                    );
                                    let icon = dungeon.map(|d| d.icon.clone());
                                    let req_style = d_str("PlayerCombatStyle");
                                    let mut total_clear_s = 0.0_f64;
                                    let mut wave_timing_valid =
                                        dungeon.is_some_and(|d| !d.waves.is_empty());
                                    let mut any_lethal = false;
                                    let mut any_unsafe = false;
                                    let mut last_wave_boss: Option<QuestCombatAdvisory> = None;
                                    let mut fallback_adv: Option<QuestCombatAdvisory> = None;
                                    if let Some(d) = dungeon {
                                        for (widx, wave) in d.waves.iter().enumerate() {
                                            let total_weight: f64 = wave
                                                .enemies
                                                .iter()
                                                .map(|we| we.weight.max(0.0))
                                                .sum();
                                            let uniform = total_weight <= 0.0;
                                            let denom = if uniform {
                                                wave.enemies.len().max(1) as f64
                                            } else {
                                                total_weight
                                            };
                                            let mut wave_kill_s = 0.0_f64;
                                            let mut wave_has_positive = false;
                                            let mut wave_all_valid = true;
                                            for we in &wave.enemies {
                                                let w = if uniform {
                                                    1.0
                                                } else {
                                                    we.weight.max(0.0)
                                                };
                                                if !uniform && w <= 0.0 {
                                                    continue;
                                                }
                                                wave_has_positive = true;
                                                let Some(adv) =
                                                    evaluate_quest_combat_advisory_cached(
                                                        catalog,
                                                        step_profile,
                                                        &we.enemy_id,
                                                        max_p,
                                                        req_style,
                                                        Some(did),
                                                        Some(&plan_cache.best_weapon_by_style),
                                                    )
                                                else {
                                                    wave_all_valid = false;
                                                    continue;
                                                };
                                                if adv.estimated_kill_time_s.is_finite()
                                                    && adv.estimated_kill_time_s > 0.0
                                                {
                                                    wave_kill_s +=
                                                        (w / denom) * adv.estimated_kill_time_s;
                                                } else {
                                                    wave_all_valid = false;
                                                }
                                                any_lethal |= adv.lethal_oneshot_warning;
                                                any_unsafe |= !adv.safe_in_current_gear;
                                                if widx + 1 == d.waves.len() {
                                                    if last_wave_boss.is_none() {
                                                        last_wave_boss = Some(adv);
                                                    }
                                                } else {
                                                    fallback_adv = Some(adv);
                                                }
                                            }
                                            if wave_has_positive && wave_all_valid {
                                                total_clear_s +=
                                                    wave_kill_s * (wave.count.max(1) as f64);
                                            } else {
                                                wave_timing_valid = false;
                                            }
                                        }
                                    }
                                    let has_waves = dungeon.is_some_and(|d| !d.waves.is_empty());
                                    let mut boss_adv = last_wave_boss.or(fallback_adv);
                                    if let Some(ref mut adv) = boss_adv {
                                        if any_lethal {
                                            adv.lethal_oneshot_warning = true;
                                            adv.safe_in_current_gear = false;
                                        } else if any_unsafe {
                                            adv.safe_in_current_gear = false;
                                        }
                                        if wave_timing_valid && total_clear_s > 0.0 {
                                            adv.estimated_total_hours =
                                                (total_clear_s * max_p as f64) / 3600.0;
                                        } else if has_waves {
                                            adv.estimated_total_hours = 0.0;
                                        }
                                    }
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else if wave_timing_valid && total_clear_s > 0.0 {
                                        Some((total_clear_s * max_p as f64) / 3600.0)
                                    } else if has_waves {
                                        None
                                    } else {
                                        boss_adv
                                            .as_ref()
                                            .filter(|a| {
                                                a.estimated_total_hours.is_finite()
                                                    && a.estimated_total_hours > 0.0
                                            })
                                            .map(|a| (a.estimated_total_hours * 3.0).max(0.08))
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    if let Some(a) = &boss_adv
                                        && seen_enemies.insert(a.enemy_id.clone())
                                    {
                                        combat_advisories.push(a.clone());
                                    }
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Dungeon".to_string(),
                                        title: format!("Complete {dname} ({max_p}×)"),
                                        detail: boss_adv.as_ref().map_or_else(
                                            || "Clear dungeon".to_string(),
                                            |a| {
                                                format!(
                                                    "Boss: {} (Lv {}) · Use {} · {}",
                                                    a.enemy_name,
                                                    a.enemy_combat_level,
                                                    a.recommended_player_style,
                                                    if a.lethal_oneshot_warning {
                                                        "Lethal Risk!"
                                                    } else if a.safe_in_current_gear {
                                                        "Safe"
                                                    } else {
                                                        "Check gear/Auto-Eat"
                                                    }
                                                )
                                            },
                                        ),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(ChainTarget::Combat(
                                            CombatTarget::Dungeon(did.to_string()),
                                        )),
                                        combat_advisory: boss_adv,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                } else {
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Dungeon".to_string(),
                                        title: format!("Complete any Dungeon ({max_p}×)"),
                                        detail: "Clear any unlocked dungeon".to_string(),
                                        icon: None,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: 0.0,
                                        calculator_target: None,
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done);
                                }
                            }
                            "MelvorBase:ThievingPickpocketTarget" => {
                                if let Some(tid) = d_str("Target") {
                                    let recipe = catalog.thieving_recipes.get(tid);
                                    let tname = recipe
                                        .map_or_else(|| short_id(tid).to_string(), |r| r.display_name.clone());
                                    let icon = recipe.map(|r| r.icon.clone());
                                    let adv = recipe.map(|r| {
                                        evaluate_thieving_advisory(
                                            catalog,
                                            step_profile,
                                            &thiev_loadout,
                                            r,
                                            min_thiev,
                                        )
                                    });
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Thieving {
                                        recipe_id: tid.to_string(),
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        plan_cache.eta_hours_with_ingredients_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            None,
                                            step_scope,
                                            req.use_bank_stock,
                                            &mut remaining_bank,
                                            0,
                                            &mut BTreeSet::new(),
                                        )
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    if let Some(a) = &adv
                                        && seen_thiev.insert(tid.to_string())
                                    {
                                        thieving_advisories.push(a.clone());
                                    }
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Thieving".to_string(),
                                        title: format!("Pickpocket {tname} ({max_p}×)"),
                                        detail: adv.as_ref().map_or_else(
                                            || format!("Thieving target: {tname}"),
                                            |a| a.summary_badge.clone(),
                                        ),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: adv,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:ActionGainItem" => {
                                if let Some(iid) = d_str("Item") {
                                    let (iname, icon) = item_name_and_icon(catalog, iid);
                                    let bank = task_start_bank.get(iid).copied().unwrap_or_else(|| {
                                        *remaining_bank
                                            .entry(iid.to_string())
                                            .or_insert_with(|| {
                                                profile.owned_pool.consumable_quantity(iid)
                                            })
                                    });
                                    let comp_entity_id = data
                                        .and_then(|d| d.get("Component"))
                                        .and_then(|c| c.get("Entity"))
                                        .and_then(serde_json::Value::as_str)
                                        .filter(|s| {
                                            !matches!(
                                                *s,
                                                "" | "Placeholder:Placeholder"
                                                    | "MelvorBase:EventBus"
                                                    | "MelvorBase:Bank"
                                            )
                                        });
                                    let comp_entity = comp_entity_id
                                        .map(short_id)
                                        .unwrap_or("Skill");
                                    let target = plan_cache.resolve_item_target_for_step(
                                        catalog,
                                        step_profile,
                                        iid,
                                        &q.id,
                                        step_u32,
                                        comp_entity_id,
                                    );
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        let mut visited = BTreeSet::from([iid.to_string()]);
                                        plan_cache.eta_hours_with_ingredients_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            Some(iid),
                                            step_scope,
                                            req.use_bank_stock,
                                            &mut remaining_bank,
                                            0,
                                            &mut visited,
                                        )
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    objectives.push(QuestObjectivePlan {
                                        kind: comp_entity.to_string(),
                                        title: format!("Obtain {max_p}× {iname} ({comp_entity})"),
                                        detail: if bank > 0 {
                                            format!("Currently in bank: {bank} · Gain via {comp_entity}")
                                        } else {
                                            format!("Gain {max_p}× via {comp_entity}")
                                        },
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: bank,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:ArtisanCreateRecipe" => {
                                if let Some(rid) = d_str("Recipe") {
                                    let r = catalog.artisan_recipes.get(rid);
                                    let rname = r.map_or_else(|| short_id(rid).to_string(), |x| x.display_name.clone());
                                    let icon = r.map(|x| x.icon.clone());
                                    let skill_id = r
                                        .map(|x| x.skill_id.clone())
                                        .unwrap_or_else(|| "MelvorBase:Crafting".to_string());
                                    let use_output_qty = data
                                        .and_then(|d| d.get("UseOutputQuantity"))
                                        .and_then(serde_json::Value::as_bool)
                                        .unwrap_or(false);
                                    let item_filter = if use_output_qty {
                                        r.and_then(|x| x.products.first())
                                            .map(|p| p.item_id.as_str())
                                    } else {
                                        None
                                    };
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
                                        skill_id: skill_id.clone(),
                                        recipe_id: rid.to_string(),
                                        alternative_reward_mode_id: None,
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        let mut visited = BTreeSet::new();
                                        if let Some(fid) = item_filter {
                                            visited.insert(fid.to_string());
                                        }
                                        plan_cache.eta_hours_with_ingredients_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            item_filter,
                                            step_scope,
                                            req.use_bank_stock,
                                            &mut remaining_bank,
                                            0,
                                            &mut visited,
                                        )
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    objectives.push(QuestObjectivePlan {
                                        kind: short_id(&skill_id).to_string(),
                                        title: format!("Craft {max_p}× {rname}"),
                                        detail: format!("Craft via {}", short_id(&skill_id)),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:WoodcuttingCutTree" => {
                                if let Some(rid) = d_str("Recipe") {
                                    let r = catalog.woodcutting_recipes.get(rid);
                                    let rname = r.map_or_else(|| short_id(rid).to_string(), |x| x.display_name.clone());
                                    let icon = r.map(|x| x.icon.clone());
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                                        recipe_id: rid.to_string(),
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        plan_cache.eta_hours_with_ingredients_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            None,
                                            step_scope,
                                            req.use_bank_stock,
                                            &mut remaining_bank,
                                            0,
                                            &mut BTreeSet::new(),
                                        )
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Woodcutting".to_string(),
                                        title: format!("Cut {max_p}× {rname}"),
                                        detail: format!("Woodcutting · {rname}"),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:MiningMineRock" => {
                                if let Some(rid) = d_str("Recipe") {
                                    let r = catalog.mining_recipes.get(rid);
                                    let rname = r.map_or_else(|| short_id(rid).to_string(), |x| x.display_name.clone());
                                    let icon = r.map(|x| x.icon.clone());
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Mining {
                                        recipe_id: rid.to_string(),
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        plan_cache.eta_hours_with_ingredients_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            None,
                                            step_scope,
                                            req.use_bank_stock,
                                            &mut remaining_bank,
                                            0,
                                            &mut BTreeSet::new(),
                                        )
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Mining".to_string(),
                                        title: format!("Mine {max_p}× {rname}"),
                                        detail: format!("Mining · {rname}"),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:FiremakingBurnRecipe" => {
                                if let Some(rid) = d_str("Recipe") {
                                    let r = catalog.firemaking_recipes.get(rid);
                                    let rname = r.map_or_else(|| short_id(rid).to_string(), |x| x.display_name.clone());
                                    let icon = r.map(|x| x.icon.clone());
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                                        recipe_id: rid.to_string(),
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        plan_cache.eta_hours_with_ingredients_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            None,
                                            step_scope,
                                            req.use_bank_stock,
                                            &mut remaining_bank,
                                            0,
                                            &mut BTreeSet::new(),
                                        )
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Firemaking".to_string(),
                                        title: format!("Burn {max_p}× {rname}"),
                                        detail: format!("Firemaking · {rname}"),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:HuntingTrapAnimal" => {
                                if let Some(aid) = d_str("Animal") {
                                    let a = catalog.hunting_animals.get(aid);
                                    let aname = a.map_or_else(|| short_id(aid).to_string(), |x| x.display_name.clone());
                                    let species_id = d_str("Species");
                                    let species = species_id
                                        .and_then(|sid| catalog.hunting_animal_species.get(sid));
                                    let icon = species
                                        .and_then(|s| (!s.icon.is_empty()).then(|| s.icon.clone()))
                                        .or_else(|| a.map(|x| x.icon.clone()));
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Hunting {
                                        animal_id: aid.to_string(),
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        let base = plan_cache.eta_hours_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            None,
                                            step_scope,
                                        );
                                        if let Some(sid) = species_id {
                                            base.and_then(|h| {
                                                let prob = hunting_rare_species_prob(
                                                    catalog,
                                                    step_profile,
                                                    aid,
                                                    sid,
                                                )?;
                                                (prob > 1e-9).then_some(h / prob)
                                            })
                                        } else {
                                            base
                                        }
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    let trap_hint = a
                                        .and_then(|x| x.trap_type.as_deref())
                                        .map(|tt| format!("Requires {} (or Trapless)", short_id(tt)))
                                        .unwrap_or_else(|| "Hunting".to_string());
                                    let (title, detail) = if let Some(sid) = species_id {
                                        let sname = species.map_or_else(
                                            || short_id(sid).to_string(),
                                            |s| s.display_name.clone(),
                                        );
                                        (
                                            format!("Trap {max_p}× {sname} ({aname})"),
                                            format!("Rare species of {aname} · {trap_hint}"),
                                        )
                                    } else {
                                        (format!("Trap {max_p}× {aname}"), trap_hint)
                                    };
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Hunting".to_string(),
                                        title,
                                        detail,
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:AgilityCompleteCourse" => {
                                if let Some(cid) = d_str("Course") {
                                    let c = catalog.agility_courses.get(cid);
                                    let cname = c.map_or_else(|| short_id(cid).to_string(), |x| x.display_name.clone());
                                    let icon = c.map(|x| x.icon.clone());
                                    let target = c.and_then(|x| x.paths.first()).map(|pid| {
                                        ChainTarget::SkillAction(SkillActionTarget::Agility {
                                            course_id: cid.to_string(),
                                            path_id: pid.clone(),
                                        })
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else if let Some(ref t) = target {
                                        plan_cache.eta_hours_opt(
                                            catalog,
                                            step_profile,
                                            t,
                                            max_p,
                                            None,
                                            step_scope,
                                        )
                                    } else {
                                        None
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Agility".to_string(),
                                        title: format!("Complete {cname} ({max_p}×)"),
                                        detail: format!("Agility course · {cname}"),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: target,
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:FarmingPlantRecipe" => {
                                if let Some(rid) = d_str("Recipe") {
                                    let r = catalog.farming_recipes.get(rid);
                                    let rname = r.map_or_else(|| short_id(rid).to_string(), |x| x.display_name.clone());
                                    let icon = r.map(|x| x.icon.clone());
                                    let target = ChainTarget::Passive(PassiveTarget::Farming {
                                        recipe_id: rid.to_string(),
                                    });
                                    let eta_opt = if step_done {
                                        Some(0.0)
                                    } else {
                                        plan_cache.eta_hours_with_ingredients_opt(
                                            catalog,
                                            step_profile,
                                            &target,
                                            max_p,
                                            None,
                                            step_scope,
                                            req.use_bank_stock,
                                            &mut remaining_bank,
                                            0,
                                            &mut BTreeSet::new(),
                                        )
                                    };
                                    let eta = eta_opt.unwrap_or(0.0);
                                    step_h += eta;
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Farming".to_string(),
                                        title: format!("Plant {max_p}× {rname}"),
                                        detail: format!("Farming · {rname}"),
                                        icon,
                                        target_quantity: max_p,
                                        owned_in_bank: 0,
                                        remaining_quantity: if step_done { 0 } else { max_p },
                                        is_satisfied: step_done,
                                        estimated_hours: eta,
                                        calculator_target: Some(target),
                                        combat_advisory: None,
                                        thieving_advisory: None,
                                    });
                                    objective_unpriced.push(!step_done && eta_opt.is_none());
                                }
                            }
                            "MelvorBase:AstrologyObserveEvent" => {
                                let ev = d_str("Event").unwrap_or("Event");
                                let target_const = catalog
                                    .astrology_constellations
                                    .values()
                                    .find(|c| ev.contains(short_id(&c.id)))
                                    .map(|c| {
                                        (
                                            c.display_name.clone(),
                                            c.icon.clone(),
                                            ChainTarget::SkillAction(SkillActionTarget::Astrology {
                                                constellation_id: c.id.clone(),
                                            }),
                                        )
                                    });
                                let eta = if step_done { 0.0 } else { 0.25 };
                                step_h += eta;
                                objectives.push(QuestObjectivePlan {
                                    kind: "Astrology".to_string(),
                                    title: format!("Observe {} ({max_p}×)", short_id(ev)),
                                    detail: target_const.as_ref().map_or_else(
                                        || "Study Constellation in Astrology".to_string(),
                                        |(cn, _, _)| format!("Study {cn} in Astrology"),
                                    ),
                                    icon: target_const.as_ref().map(|(_, ic, _)| ic.clone()),
                                    target_quantity: max_p,
                                    owned_in_bank: 0,
                                    remaining_quantity: if step_done { 0 } else { max_p },
                                    is_satisfied: step_done,
                                    estimated_hours: eta,
                                    calculator_target: target_const.map(|(_, _, t)| t),
                                    combat_advisory: None,
                                    thieving_advisory: None,
                                });
                                objective_unpriced.push(false);
                            }
                            _ => {
                                objectives.push(QuestObjectivePlan {
                                    kind: "Objective".to_string(),
                                    title: format!("{} ({max_p}×)", short_id(gt)),
                                    detail: "Complete quest objective".to_string(),
                                    icon: None,
                                    target_quantity: max_p,
                                    owned_in_bank: 0,
                                    remaining_quantity: if step_done { 0 } else { max_p },
                                    is_satisfied: step_done,
                                    estimated_hours: 0.0,
                                    calculator_target: None,
                                    combat_advisory: None,
                                    thieving_advisory: None,
                                });
                                objective_unpriced.push(false);
                            }
                        }
                    }

                    // 3. Condition Goals (Agility Technique Level, Astrology Major Nodes)
                    for cg in &task.condition_goals {
                        let ct = cg
                            .get("Type")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("");
                        let data = cg.get("Data");
                        let d_str = |k: &str| {
                            data.and_then(|d| d.get(k))
                                .and_then(serde_json::Value::as_str)
                        };
                        match ct {
                            "MelvorBase:AgilityTechniqueLevel" => {
                                let tid = d_str("Technique").unwrap_or("");
                                let target_lv = data
                                    .and_then(|d| d.get("Level"))
                                    .and_then(serde_json::Value::as_u64)
                                    .unwrap_or(1) as u32;
                                let cur_lv = profile.agility_technique_level(tid);
                                let met = step_done || cur_lv >= target_lv;
                                let eta = if met {
                                    0.0
                                } else {
                                    (f64::from(target_lv - cur_lv) * 0.15).max(0.1)
                                };
                                step_h += eta;
                                objectives.push(QuestObjectivePlan {
                                    kind: "Agility".to_string(),
                                    title: format!("Reach {} Lv {target_lv}", short_id(tid)),
                                    detail: format!(
                                        "Current {} Lv {cur_lv} / {target_lv}",
                                        short_id(tid)
                                    ),
                                    icon: None,
                                    target_quantity: u64::from(target_lv),
                                    owned_in_bank: u64::from(cur_lv),
                                    remaining_quantity: u64::from(target_lv.saturating_sub(cur_lv)),
                                    is_satisfied: met,
                                    estimated_hours: eta,
                                    calculator_target: None,
                                    combat_advisory: None,
                                    thieving_advisory: None,
                                });
                                objective_unpriced.push(false);
                            }
                            "MelvorBase:AstrologyMajorNodeUnlockCount" => {
                                let cid = d_str("Constellation").unwrap_or("");
                                let count = data
                                    .and_then(|d| d.get("Count"))
                                    .and_then(serde_json::Value::as_u64)
                                    .unwrap_or(1);
                                let cur = profile
                                    .astrology_constellations
                                    .get(cid)
                                    .map_or(0, |c| c.unlocked_major_nodes.len() as u64);
                                let met = step_done || cur >= count;
                                let eta = if met {
                                    0.0
                                } else {
                                    ((count - cur) as f64) * 1.5
                                };
                                step_h += eta;
                                let cname = catalog
                                    .astrology_constellations
                                    .get(cid)
                                    .map_or_else(|| short_id(cid).to_string(), |c| c.display_name.clone());
                                let icon = catalog
                                    .astrology_constellations
                                    .get(cid)
                                    .map(|c| c.icon.clone());
                                objectives.push(QuestObjectivePlan {
                                    kind: "Astrology".to_string(),
                                    title: format!("Unlock {count} Major Nodes in {cname}"),
                                    detail: format!("Current: {cur} / {count} Major Nodes"),
                                    icon,
                                    target_quantity: count,
                                    owned_in_bank: cur,
                                    remaining_quantity: count.saturating_sub(cur),
                                    is_satisfied: met,
                                    estimated_hours: eta,
                                    calculator_target: Some(ChainTarget::SkillAction(
                                        SkillActionTarget::Astrology {
                                            constellation_id: cid.to_string(),
                                        },
                                    )),
                                    combat_advisory: None,
                                    thieving_advisory: None,
                                });
                                objective_unpriced.push(false);
                            }
                            _ => {}
                        }
                    }
                    if !step_done && req.use_bank_stock {
                        for (iid, surplus) in task_covered_items {
                            if surplus > 0 {
                                let entry = remaining_bank
                                    .entry(iid.to_string())
                                    .or_insert_with(|| profile.owned_pool.consumable_quantity(iid));
                                *entry = entry.saturating_add(surplus);
                            }
                        }
                    }
                }

                // The numeric report uses zero for unpriced work. Keep this distinct
                // from satisfied goals and genuinely 0.0h priced goals (e.g. instant
                // planting when qty <= plots or deduplicated turn-ins).
                for (objective, &unpriced) in objectives.iter_mut().zip(&objective_unpriced) {
                    if unpriced {
                        objective
                            .detail
                            .push_str(" · ETA unavailable for current profile");
                        incomplete_timing = true;
                    }
                }
                if step_done {
                    step_h = 0.;
                    for objective in &mut objectives {
                        objective.remaining_quantity = 0;
                        objective.is_satisfied = true;
                        objective.estimated_hours = 0.;
                    }
                } else {
                    execution_hours += step_h;
                }

                steps_out.push(QuestStepPlan {
                    step_index: sidx,
                    step_id: st.id.clone(),
                    description: st
                        .description
                        .as_deref()
                        .map(strip_bbcode)
                        .unwrap_or_else(|| format!("Step {}", sidx + 1)),
                    completed: step_done,
                    is_current,
                    estimated_hours: step_h,
                    objectives,
                });
            }

            let reward_items: Vec<QuestRewardItem> = q
                .rewards
                .items
                .iter()
                .map(|iq| {
                    let (name, icon) = item_name_and_icon(catalog, &iq.item_id);
                    QuestRewardItem {
                        item_id: iq.item_id.clone(),
                        display_name: name,
                        icon: icon.unwrap_or_default(),
                        quantity: iq.quantity,
                    }
                })
                .collect();
            let reward_currencies: Vec<QuestRewardCurrency> = q
                .rewards
                .currencies
                .iter()
                .map(|cq| QuestRewardCurrency {
                    currency_id: cq.currency_id.clone(),
                    display_name: short_id(&cq.currency_id).to_string(),
                    quantity: cq.quantity,
                })
                .collect();

            let all_req_skills_met = skill_requirements
                .iter()
                .filter(|r| r.is_required)
                .all(|r| r.is_met);
            let ready_to_start = matches!(status, QuestStatus::InProgress | QuestStatus::Available)
                && all_req_skills_met
                && display_reqs_unlocked
                && visual_non_level_unlocked
                && !incomplete_timing;

            // Fast-path tips
            let mut fast_path_tips: Vec<String> = Vec::new();
            if incomplete_timing {
                fast_path_tips.push("Timing is incomplete. Check requirements and objectives marked ETA unavailable before starting.".to_string());
            }
            if !unmet_prereqs.is_empty() {
                fast_path_tips.push(format!(
                    "Finish prerequisite quest(s) first: {}.",
                    unmet_prereqs.join(", ")
                ));
            }
            for (kind, desc) in &unmet_visual_non_level {
                if kind != "QuestComplete" {
                    fast_path_tips.push(format!("Requirement: {desc}."));
                }
            }
            for sr in skill_requirements.iter().filter(|r| !r.is_met && r.is_required) {
                if let Some(m) = &sr.best_method_name {
                    fast_path_tips.push(format!(
                        "Level {} ({} → {}): train {} (~{:.1}h).",
                        sr.skill_name, sr.current_level, sr.required_level, m, sr.estimated_hours
                    ));
                } else {
                    fast_path_tips.push(format!(
                        "Level {} from Lv {} to Lv {}.",
                        sr.skill_name, sr.current_level, sr.required_level
                    ));
                }
            }
            for ca in &combat_advisories {
                if ca.lethal_oneshot_warning {
                    fast_path_tips.push(format!(
                        "Combat Prep ({}): {} max hit exceeds Auto-Eat ({:.0} HP) — use {} gear + Food!",
                        ca.enemy_name, ca.enemy_max_hit, ca.auto_eat_threshold_hp, ca.recommended_player_style
                    ));
                }
            }
            for ta in &thieving_advisories {
                if !ta.meets_threshold || ta.needs_food {
                    fast_path_tips.push(format!(
                        "Thieving Prep ({}): {}.",
                        short_id(&ta.recipe_id),
                        ta.summary_badge
                    ));
                }
            }
            if fast_path_tips.is_empty() && !is_completed {
                fast_path_tips.push(
                    "All skill & combat checks passed — you can rush this quest right now!"
                        .to_string(),
                );
            }
            if is_completed {
                fast_path_tips.clear();
                combat_advisories.clear();
                thieving_advisories.clear();
                if !claimed {
                    fast_path_tips.push("Claim the reward in game to unlock dependent quests.".into());
                }
            }

            let total_estimated_hours = if is_completed {
                0.0
            } else {
                skill_prep_hours + execution_hours
            };

            Ok(QuestPlanSummary {
                quest_id: q.id.clone(),
                display_name: q.display_name.clone(),
                category_id: q
                    .category
                    .clone()
                    .unwrap_or_else(|| "MelvorBase:MainQuests".to_string()),
                category_name: category_label(q.category.as_deref()),
                description: q
                    .description
                    .as_deref()
                    .map(strip_bbcode)
                    .unwrap_or_default(),
                status,
                current_step_index,
                total_steps: q.steps.len(),
                prerequisite_quests: prereqs,
                unmet_prerequisites: unmet_prereqs,
                skill_requirements,
                custom_requirements,
                combat_advisories,
                thieving_advisories,
                steps: steps_out,
                reward_items,
                reward_currencies,
                custom_rewards: q.rewards.custom_rewards.clone(),
                skill_prep_hours,
                timing_incomplete: incomplete_timing,
                execution_hours,
                total_estimated_hours,
                ready_to_start,
                fast_path_tips,
            })
        })
        .collect();

    let quests = quests?;
    let completed_quests = quests
        .iter()
        .filter(|q| q.status == QuestStatus::Completed)
        .count();
    let in_progress_quests = quests
        .iter()
        .filter(|q| q.status == QuestStatus::InProgress)
        .count();
    let available_quests = quests
        .iter()
        .filter(|q| q.status == QuestStatus::Available)
        .count();

    let next_recommended_quest_id = quests
        .iter()
        .filter(|q| q.status == QuestStatus::Claimable || q.ready_to_start)
        .min_by_key(|q| match q.status {
            QuestStatus::Claimable => 0,
            QuestStatus::InProgress => 1,
            _ => 2,
        })
        .map(|q| q.quest_id.clone());

    Ok(QuestProgressionReport {
        total_quests: quests.len(),
        completed_quests,
        in_progress_quests,
        available_quests,
        next_recommended_quest_id,
        quests,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        Attack, AttackChance, AttackStance, CombatStatsBlock, ComponentModifier, CurrencyQty,
        Dungeon, DungeonWave, DungeonWaveEnemy, Enemy, EnemyStanceWeight, EquipmentCapability,
        FarmingPlot, FarmingRecipe, Item, ItemCapabilities, ItemQty, ModifierBundle, Quest,
        QuestStep, QuestStepTask, QuestVisualRequirements, Skill, StatKey, WeaponCapability,
        WeaponType,
    };
    use serde_json::json;

    #[test]
    fn quest_math_fixes_cl_styles_dungeon_farming_bank_and_req_split() {
        let mut catalog = GameCatalog::default();
        for (id, style) in [
            ("MelvorBase:Stab", "MelvorBase:Melee"),
            ("MelvorBase:Accurate", "MelvorBase:Ranged"),
        ] {
            catalog.attack_stances.insert(
                id.into(),
                AttackStance {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    combat_style: style.into(),
                    accuracy_stat: "MelvorBase:StabAttackBonus".into(),
                    evasion_stat: "MelvorBase:StabDefenceBonus".into(),
                    experience_gain: vec![],
                    bonuses: None,
                },
            );
        }
        catalog.weapon_types.insert(
            "test:SwordType".into(),
            WeaponType {
                id: "test:SwordType".into(),
                display_name: "Sword".into(),
                stances: vec!["MelvorBase:Stab".into()],
            },
        );
        catalog.items.insert(
            "test:Sword".into(),
            Item {
                id: "test:Sword".into(),
                display_name: "Sword".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 100,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Weapon".into(),
                        occupies_slots: vec!["MelvorBase:Weapon".into()],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    weapon: Some(WeaponCapability {
                        weapon_type: "test:SwordType".into(),
                        damage_type: "MelvorBase:Normal".into(),
                        elements: vec![],
                        required_ammo_type: None,
                    }),
                    ..Default::default()
                },
            },
        );
        catalog.attacks.insert(
            "test:Hit1".into(),
            Attack {
                id: "test:Hit1".into(),
                display_name: "Hit".into(),
                damage_type: Some("MelvorBase:Normal".into()),
                hits: vec![json!({
                    "Count": 1,
                    "Interval": 1,
                    "Damage": [{
                        "Character": "Attacker",
                        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 1 } }
                    }]
                })],
                is_avoidable: false,
                pre_hit_effects: vec![],
                on_hit_effects: vec![],
            },
        );
        let enemy = Enemy {
            id: "test:Ranger".into(),
            display_name: "Ranger".into(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".into(), 40),
                ("MelvorBase:Strength".into(), 40),
                ("MelvorBase:Defence".into(), 40),
                ("MelvorBase:Hitpoints".into(), 100),
                ("MelvorBase:Ranged".into(), 40),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Accurate".into(),
                weight: 1.0,
            }],
            drops: Default::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Hit1".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        };
        assert_eq!(estimate_enemy_combat_level(&catalog, &enemy), 29);
        assert_eq!(infer_enemy_style(&catalog, &enemy), "Ranged");
        assert_eq!(
            weapon_combat_style(&catalog, &catalog.items["test:Sword"]),
            Some("Melee")
        );
        catalog.enemies.insert(enemy.id.clone(), enemy);

        // Immune dungeon effect (FlatResistance 1.0 on Enemy)
        catalog.combat_passives.insert(
            "test:Immune".into(),
            mi2_data::CombatPassive {
                id: "test:Immune".into(),
                display_name: "Immune".into(),
                modifiers: ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Target".into(),
                            name: "ImmunityFrom".into(),
                        },
                        value: 1.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" }
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                },
            },
        );
        catalog.dungeons.insert(
            "test:ImmDungeon".into(),
            Dungeon {
                id: "test:ImmDungeon".into(),
                display_name: "Immune Vault".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: vec![DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "test:Ranger".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                }],
                rewards: Default::default(),
                passives: vec!["test:Immune".into()],
                effect: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Hitpoints", 50);
        profile.set_skill_level("MelvorBase:Attack", 50);
        profile.set_skill_level("MelvorBase:Strength", 50);
        profile.owned_pool.set_bank_quantity("test:Sword", 1);
        let adv = evaluate_quest_combat_advisory(
            &catalog,
            &profile,
            "test:Ranger",
            1,
            None,
            Some("test:ImmDungeon"),
        )
        .expect("advisory");
        assert!(
            !adv.safe_in_current_gear,
            "immune dungeon boss must not be marked safe"
        );
        assert_eq!(
            adv.combat_target,
            Some(CombatTarget::Dungeon("test:ImmDungeon".into()))
        );
        assert!(
            adv.gear_tips
                .iter()
                .any(|t| t.contains("Owned weapon ready: equip Sword")),
            "expected owned Melee weapon tip, got {:?}",
            adv.gear_tips
        );

        // Farming ETA scales by qty and unlocked plot count
        for pid in ["p1", "p2"] {
            catalog.farming_plots.insert(
                pid.into(),
                FarmingPlot {
                    id: pid.into(),
                    display_name: pid.into(),
                    category: "cat:Herb".into(),
                    costs: Default::default(),
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        catalog.farming_recipes.insert(
            "r:Herb".into(),
            FarmingRecipe {
                id: "r:Herb".into(),
                display_name: "Herb".into(),
                icon: String::new(),
                category: "cat:Herb".into(),
                base_experience: 10.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "i:Herb".into(),
                    quantity: 1,
                },
                ingredients: Default::default(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: Default::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let eta = quick_target_eta_hours(
            &catalog,
            &profile,
            &ChainTarget::Passive(PassiveTarget::Farming {
                recipe_id: "r:Herb".into(),
            }),
            10,
            Some("i:Herb"),
        );
        assert!(
            (eta - 5.0).abs() < 1e-9,
            "expected 5h for 10 herbs across 2 plots, got {eta}"
        );

        // Repeated cost_items decrement remaining bank stock + required vs recommended level split
        catalog.skills.insert(
            "MelvorBase:Woodcutting".into(),
            Skill {
                id: "MelvorBase:Woodcutting".into(),
                display_name: "Woodcutting".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.items.insert(
            "i:Log".into(),
            Item {
                id: "i:Log".into(),
                display_name: "Log".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: Default::default(),
            },
        );
        catalog.quests.insert(
            "test:Q".into(),
            Quest {
                id: "test:Q".into(),
                display_name: "Test Quest".into(),
                description: None,
                category: None,
                step_count: 2,
                ignore_completion: false,
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Woodcutting".into(),
                        level: 20,
                    },
                }],
                display_requirements: vec![],
                visual_required: QuestVisualRequirements::default(),
                visual_recommended: QuestVisualRequirements {
                    conditions: vec![Requirement {
                        is_or: false,
                        kind: RequirementKind::Level {
                            skill_id: "MelvorBase:Woodcutting".into(),
                            level: 40,
                        },
                    }],
                    custom_conditions: vec![],
                },
                steps: vec![
                    QuestStep {
                        id: "s1".into(),
                        description: None,
                        completed_description: None,
                        tasks: vec![QuestStepTask {
                            id: "t1".into(),
                            goals: vec![],
                            condition_goals: vec![],
                            cost_items: vec![ItemQty {
                                item_id: "i:Log".into(),
                                quantity: 1,
                            }],
                            cost_currencies: vec![],
                        }],
                    },
                    QuestStep {
                        id: "s2".into(),
                        description: None,
                        completed_description: None,
                        tasks: vec![QuestStepTask {
                            id: "t2".into(),
                            goals: vec![],
                            condition_goals: vec![],
                            cost_items: vec![ItemQty {
                                item_id: "i:Log".into(),
                                quantity: 1,
                            }],
                            cost_currencies: vec![],
                        }],
                    },
                ],
                rewards: Default::default(),
            },
        );
        profile.set_skill_level("MelvorBase:Woodcutting", 30);
        profile.owned_pool.set_bank_quantity("i:Log", 1);
        let qrep = plan_quest_progression(
            &catalog,
            &QuestProgressionRequest {
                profile,
                use_bank_stock: true,
                min_thieving_success_chance: None,
            },
            &SimJobToken::new(),
        )
        .expect("quest plan");
        let qp = &qrep.quests[0];
        assert!(
            qp.skill_requirements
                .iter()
                .filter(|r| r.is_required)
                .all(|r| r.is_met),
            "level 30 must meet required 20 despite recommended 40"
        );
        assert!(
            qp.skill_requirements
                .iter()
                .any(|r| r.required_level == 20 && r.is_required)
        );
        assert!(
            qp.skill_requirements
                .iter()
                .any(|r| r.required_level == 40 && !r.is_required)
        );
        assert_eq!(qp.steps[0].objectives[0].remaining_quantity, 0);
        assert_eq!(qp.steps[1].objectives[0].remaining_quantity, 1);
    }

    #[test]
    fn cancelled_token_aborts_quest_progression_cleanly() {
        let catalog = GameCatalog::default();
        let profile = PlayerProfile::default();
        let token = SimJobToken::new();
        token.cancel();
        let err = plan_quest_progression(
            &catalog,
            &QuestProgressionRequest {
                profile,
                use_bank_stock: true,
                min_thieving_success_chance: None,
            },
            &token,
        )
        .expect_err("cancelled quest plan must return SimError::Cancelled");
        assert!(matches!(err, SimError::Cancelled));
    }

    #[test]
    fn find_best_skill_xp_method_honors_cancellation_token() {
        let mut catalog = GameCatalog::default();
        catalog.woodcutting_recipes.insert(
            "MelvorBase:NormalTree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "MelvorBase:NormalTree".into(),
                display_name: "Normal Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 25.0,
                base_interval: 3000.0,
                product: ItemQty {
                    item_id: "MelvorBase:NormalLog".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let profile = PlayerProfile::default();

        let active = SimJobToken::new();
        assert!(
            find_best_skill_xp_method(&catalog, &profile, "MelvorBase:Woodcutting", &active)
                .is_some(),
            "active token should return best Woodcutting XP method"
        );

        let cancelled = SimJobToken::new();
        cancelled.cancel();
        assert!(
            find_best_skill_xp_method(&catalog, &profile, "MelvorBase:Woodcutting", &cancelled)
                .is_none(),
            "cancelled token must return None"
        );
    }
}
