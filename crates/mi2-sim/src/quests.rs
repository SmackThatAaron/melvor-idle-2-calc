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
use crate::combat::{CombatTarget, build_encounter_summary};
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

impl QuestObjectivePlan {
    fn unpriced_target(&self) -> bool {
        !self.is_satisfied
            && self.estimated_hours == 0.0
            && (self.calculator_target.is_some() || self.kind == "Agility")
    }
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
            if evaluate_requirements_with_lookup(&c.requirements, profile, lookup).is_unlocked()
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
            if evaluate_requirements_with_lookup(&c.requirements, profile, lookup).is_unlocked() {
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
        let mut best: Option<BestSkillXpMethod> = None;
        for r in catalog.farming_recipes.values() {
            if token.is_cancelled() {
                return None;
            }
            if evaluate_requirements_with_lookup(&r.requirements, profile, lookup).is_unlocked() {
                let hrs = (r.base_interval / 3_600_000.0).max(0.05);
                let matching_plots = catalog
                    .farming_plots
                    .values()
                    .filter(|p| {
                        p.category == r.category
                            && (profile.farming.unlocked_plots.contains(&p.id)
                                || evaluate_requirements_with_lookup(
                                    &p.requirements,
                                    profile,
                                    lookup,
                                )
                                .is_unlocked())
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
        let mut best: Option<BestSkillXpMethod> = None;
        for a in catalog.ranching_animals.values() {
            if token.is_cancelled() {
                return None;
            }
            if evaluate_requirements_with_lookup(&a.requirements, profile, lookup).is_unlocked() {
                let hrs = (a.product_interval / 3_600_000.0).max(0.05);
                let cap: u32 = catalog
                    .ranching_enclosures
                    .values()
                    .filter(|e| {
                        e.animals.contains(&a.id)
                            && evaluate_requirements_with_lookup(&e.requirements, profile, lookup)
                                .is_unlocked()
                    })
                    .map(|e| e.animal_limit.max(1))
                    .sum();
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

    let loadout = profile.loadout_for_skill(skill_id);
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
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x51A7_9901);
            let res = simulate_skill_trial(catalog, profile, &loadout, sa, &sim_cfg, &mut rng);
            let h = res.elapsed_hours.max(1e-6);
            let xp_hr = res.xp_gained.get(skill_id).copied().unwrap_or(0.0) / h;
            if res.deaths == 0 && xp_hr > 1e-3 && best.as_ref().is_none_or(|b| xp_hr > b.xp_per_hr)
            {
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

type EtaCacheMap = rustc_hash::FxHashMap<(SkillActionTarget, Option<String>), Option<(f64, u64)>>;

struct QuestPlanCache<'a> {
    best_weapon_by_style: rustc_hash::FxHashMap<&'static str, &'a str>,
    item_best_target: rustc_hash::FxHashMap<&'a str, ChainTarget>,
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

        let mut item_best_target: rustc_hash::FxHashMap<&'a str, ChainTarget> =
            rustc_hash::FxHashMap::default();
        for r in catalog.artisan_recipes.values() {
            if evaluate_requirements(
                &catalog.effective_artisan_recipe_requirements(r),
                profile,
                catalog,
            )
            .is_unlocked()
            {
                for p in &r.products {
                    item_best_target.entry(p.item_id.as_str()).or_insert_with(|| {
                        ChainTarget::SkillAction(SkillActionTarget::Artisan {
                            skill_id: r.skill_id.clone(),
                            recipe_id: r.id.clone(),
                            alternative_reward_mode_id: None,
                        })
                    });
                }
            }
        }
        for r in catalog.herblore_recipes.values() {
            if evaluate_requirements(
                &catalog.effective_herblore_recipe_requirements(r),
                profile,
                catalog,
            )
            .is_unlocked()
            {
                for p in &r.products {
                    item_best_target.entry(p.item_id.as_str()).or_insert_with(|| {
                        ChainTarget::SkillAction(SkillActionTarget::Herblore {
                            recipe_id: r.id.clone(),
                        })
                    });
                }
            }
        }
        for r in catalog.cooking_recipes.values() {
            if evaluate_requirements(
                &catalog.effective_cooking_recipe_requirements(r),
                profile,
                catalog,
            )
            .is_unlocked()
            {
                for p in &r.products {
                    item_best_target.entry(p.item_id.as_str()).or_insert_with(|| {
                        ChainTarget::SkillAction(SkillActionTarget::Cooking {
                            recipe_id: r.id.clone(),
                        })
                    });
                }
            }
        }

        Self {
            best_weapon_by_style,
            item_best_target,
            eta_cache: std::sync::Mutex::new(rustc_hash::FxHashMap::default()),
        }
    }

    fn resolve_item_target(&self, item_id: &str) -> ChainTarget {
        self.item_best_target
            .get(item_id)
            .cloned()
            .unwrap_or_else(|| ChainTarget::Item {
                item_id: item_id.to_string(),
            })
    }

    fn eta_hours(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        target: &ChainTarget,
        qty: u64,
        item_filter: Option<&str>,
    ) -> f64 {
        if qty == 0 {
            return 0.0;
        }
        let ChainTarget::SkillAction(sa) = target else {
            return quick_target_eta_hours(catalog, profile, target, qty, item_filter);
        };
        let key = (sa.clone(), item_filter.map(str::to_owned));
        let cached = self.eta_cache.lock().unwrap().get(&key).copied();
        let entry = match cached {
            Some(v) => v,
            None => {
                let loadout = profile.loadout_for_skill(sa.skill_id());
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
                self.eta_cache.lock().unwrap().insert(key, val);
                val
            }
        };
        match entry {
            Some((elapsed_hours, completed)) => qty as f64 * elapsed_hours / completed as f64,
            None => 0.0,
        }
    }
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
    let combat_loadout = profile.loadout_for_skill("MelvorBase:Combat");
    let enemy_style = infer_enemy_style(catalog, enemy);
    let recommended_style = required_player_style
        .map(short_id)
        .unwrap_or_else(|| counter_style_for(enemy_style));
    let enemy_cl = estimate_enemy_combat_level(catalog, enemy);

    let sum = build_encounter_summary(
        catalog,
        profile,
        &combat_loadout,
        enemy_id,
        area_id.as_deref(),
        false,
    );

    let (safe, lethal, max_hit, ae_thresh, kill_time_s) = if let Some(s) = &sum {
        let est = crate::combat::analytical_encounter_estimate(s);
        let kill_s = if est.raw_dps > 1e-6 && est.kill_seconds.is_finite() {
            est.kill_seconds
        } else {
            120.0 + est.spawn_seconds
        };
        (
            !s.lethal_oneshot_warning && est.raw_dps > 1e-6,
            s.lethal_oneshot_warning,
            s.enemy_worst_case_hit.max(s.enemy_effective_max_hit),
            s.auto_eat_threshold_hp,
            kill_s,
        )
    } else {
        (false, true, 0, 0.0, 60.0)
    };

    let mut gear_tips: Vec<String> = Vec::new();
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
        estimated_total_hours: (kill_time_s * (kills_required.max(1) as f64)) / 3600.0,
        gear_tips,
        combat_target,
    })
}

fn quick_target_eta_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &ChainTarget,
    qty: u64,
    item_filter: Option<&str>,
) -> f64 {
    if qty == 0 {
        return 0.0;
    }
    match target {
        ChainTarget::SkillAction(sa) => {
            let loadout = profile.loadout_for_skill(sa.skill_id());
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
                return 0.0;
            }
            qty as f64 * res.elapsed_hours / completed as f64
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
            .map_or(0.0, |r| {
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
                let yield_per_batch = plots * (r.product.quantity.max(1) as u64);
                let batches = qty.max(1).div_ceil(yield_per_batch);
                batches as f64 * (r.base_interval / 3_600_000.0)
            }),
        _ => 0.0,
    }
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
            for r in &q.requirements {
                if let RequirementKind::QuestComplete { quest_id } = &r.kind {
                    let qname = catalog
                        .quests
                        .get(quest_id)
                        .map_or_else(|| short_id(quest_id).to_string(), |pq| pq.display_name.clone());
                    prereqs.push(qname.clone());
                    if !profile.completed_quests.contains(quest_id) {
                        unmet_prereqs.push(qname);
                    }
                }
            }

            let status = if claimed {
                QuestStatus::Completed
            } else if is_completed {
                QuestStatus::Claimable
            } else if active_step.is_some() {
                QuestStatus::InProgress
            } else if unmet_prereqs.is_empty()
                && evaluate_requirements(&q.requirements, profile, catalog).is_unlocked()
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

            let custom_requirements: Vec<String> = q
                .visual_required
                .custom_conditions
                .iter()
                .chain(q.visual_recommended.custom_conditions.iter())
                .map(|s| strip_bbcode(s))
                .filter(|s| !s.is_empty())
                .collect();

            // Step-by-step pathing
            let mut steps_out: Vec<QuestStepPlan> = Vec::with_capacity(q.steps.len());
            let mut combat_advisories: Vec<QuestCombatAdvisory> = Vec::new();
            let mut thieving_advisories: Vec<ThievingSafetyAdvisory> = Vec::new();
            let mut seen_enemies: BTreeSet<String> = BTreeSet::new();
            let mut seen_thiev: BTreeSet<String> = BTreeSet::new();
            let mut remaining_bank: BTreeMap<String, u64> = BTreeMap::new();
            let mut execution_hours = 0.0_f64;

            for (sidx, st) in q.steps.iter().enumerate() {
                let step_done = is_completed || sidx < current_step_index;
                let is_current = status == QuestStatus::InProgress && sidx == current_step_index;
                let mut objectives: Vec<QuestObjectivePlan> = Vec::new();
                let mut step_h = 0.0_f64;

                for task in &st.tasks {
                    // 1. Item Costs (Turn-ins)
                    for ci in &task.cost_items {
                        let need = ci.quantity.max(1) as u64;
                        let avail = remaining_bank
                            .entry(ci.item_id.clone())
                            .or_insert_with(|| profile.owned_pool.consumable_quantity(&ci.item_id));
                        let bank = *avail;
                        let rem = if req.use_bank_stock {
                            let used = if step_done { 0 } else { need.min(*avail) };
                            *avail = avail.saturating_sub(used);
                            need.saturating_sub(bank)
                        } else {
                            need
                        };
                        let (iname, icon) = item_name_and_icon(catalog, &ci.item_id);
                        let target = plan_cache.resolve_item_target(&ci.item_id);
                        let eta = if step_done || rem == 0 {
                            0.0
                        } else {
                            plan_cache.eta_hours(catalog, profile, &target, rem, Some(&ci.item_id))
                        };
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
                                        profile,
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
                                        adv.as_ref().map_or(0.15, |a| a.estimated_total_hours)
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
                                }
                            }
                            "MelvorBase:CompleteDungeon" => {
                                if let Some(did) = d_str("Dungeon") {
                                    let dname = catalog
                                        .dungeons
                                        .get(did)
                                        .map_or_else(|| short_id(did).to_string(), |d| d.display_name.clone());
                                    let icon = catalog.dungeons.get(did).map(|d| d.icon.clone());
                                    let boss_adv = catalog
                                        .dungeons
                                        .get(did)
                                        .and_then(|d| d.waves.last())
                                        .and_then(|w| w.enemies.first())
                                        .and_then(|we| {
                                            evaluate_quest_combat_advisory_cached(
                                                catalog,
                                                profile,
                                                &we.enemy_id,
                                                max_p,
                                                None,
                                                Some(did),
                                                Some(&plan_cache.best_weapon_by_style),
                                            )
                                        });
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        boss_adv
                                            .as_ref()
                                            .map_or(0.2, |a| (a.estimated_total_hours * 3.0).max(0.08))
                                    };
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
                                            profile,
                                            &thiev_loadout,
                                            r,
                                            min_thiev,
                                        )
                                    });
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Thieving {
                                        recipe_id: tid.to_string(),
                                    });
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, None)
                                    };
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
                                }
                            }
                            "MelvorBase:ActionGainItem" => {
                                if let Some(iid) = d_str("Item") {
                                    let (iname, icon) = item_name_and_icon(catalog, iid);
                                    let bank = profile.owned_pool.consumable_quantity(iid);
                                    let target = plan_cache.resolve_item_target(iid);
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, Some(iid))
                                    };
                                    step_h += eta;
                                    let comp_entity = data
                                        .and_then(|d| d.get("Component"))
                                        .and_then(|c| c.get("Entity"))
                                        .and_then(serde_json::Value::as_str)
                                        .map(short_id)
                                        .unwrap_or("Skill");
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
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
                                        skill_id: skill_id.clone(),
                                        recipe_id: rid.to_string(),
                                        alternative_reward_mode_id: None,
                                    });
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, None)
                                    };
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
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, None)
                                    };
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
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, None)
                                    };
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
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, None)
                                    };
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
                                }
                            }
                            "MelvorBase:HuntingTrapAnimal" => {
                                if let Some(aid) = d_str("Animal") {
                                    let a = catalog.hunting_animals.get(aid);
                                    let aname = a.map_or_else(|| short_id(aid).to_string(), |x| x.display_name.clone());
                                    let icon = a.map(|x| x.icon.clone());
                                    let target = ChainTarget::SkillAction(SkillActionTarget::Hunting {
                                        animal_id: aid.to_string(),
                                    });
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, None)
                                    };
                                    step_h += eta;
                                    let trap_hint = a
                                        .and_then(|x| x.trap_type.as_deref())
                                        .map(|tt| format!("Requires {} (or Trapless)", short_id(tt)))
                                        .unwrap_or_else(|| "Hunting".to_string());
                                    objectives.push(QuestObjectivePlan {
                                        kind: "Hunting".to_string(),
                                        title: format!("Trap {max_p}× {aname}"),
                                        detail: trap_hint,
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
                                    let eta = if step_done {
                                        0.0
                                    } else if let Some(ref t) = target {
                                        plan_cache.eta_hours(catalog, profile, t, max_p, None)
                                    } else {
                                        0.0
                                    };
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
                                    let eta = if step_done {
                                        0.0
                                    } else {
                                        plan_cache.eta_hours(catalog, profile, &target, max_p, None)
                                    };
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
                            }
                            _ => {}
                        }
                    }
                }

                // The numeric report uses zero for unpriced work. Keep this distinct
                // from satisfied goals and expose partial totals to the player.
                for objective in objectives.iter_mut().filter(|o| o.unpriced_target()) {
                    objective.detail.push_str(" · ETA unavailable for current profile");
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
            let incomplete_timing = steps_out
                .iter()
                .flat_map(|s| &s.objectives)
                .any(QuestObjectivePlan::unpriced_target);
            let ready_to_start = matches!(status, QuestStatus::InProgress | QuestStatus::Available)
                && all_req_skills_met
                && !incomplete_timing;

            // Fast-path tips
            let mut fast_path_tips: Vec<String> = Vec::new();
            if incomplete_timing {
                fast_path_tips.push("Timing is incomplete. Check objectives marked ETA unavailable before starting.".to_string());
            }
            if !unmet_prereqs.is_empty() {
                fast_path_tips.push(format!(
                    "Finish prerequisite quest(s) first: {}.",
                    unmet_prereqs.join(", ")
                ));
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
    use mi2_data::{
        Attack, AttackChance, AttackStance, CombatStatsBlock, ComponentModifier, CurrencyQty,
        Dungeon, DungeonWave, DungeonWaveEnemy, Enemy, EnemyStanceWeight, EquipmentCapability,
        FarmingPlot, FarmingRecipe, Item, ItemCapabilities, ItemQty, ModifierBundle,
        Quest, QuestStep, QuestStepTask, QuestVisualRequirements, Skill, StatKey, WeaponCapability,
        WeaponType,
    };
    use mi2_data::requirements::{Requirement, RequirementKind};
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
        assert_eq!(weapon_combat_style(&catalog, &catalog.items["test:Sword"]), Some("Melee"));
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
        assert!(!adv.safe_in_current_gear, "immune dungeon boss must not be marked safe");
        assert_eq!(adv.combat_target, Some(CombatTarget::Dungeon("test:ImmDungeon".into())));
        assert!(
            adv.gear_tips.iter().any(|t| t.contains("Owned weapon ready: equip Sword")),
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
        assert!((eta - 5.0).abs() < 1e-9, "expected 5h for 10 herbs across 2 plots, got {eta}");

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
            qp.skill_requirements.iter().filter(|r| r.is_required).all(|r| r.is_met),
            "level 30 must meet required 20 despite recommended 40"
        );
        assert!(qp.skill_requirements.iter().any(|r| r.required_level == 20 && r.is_required));
        assert!(qp.skill_requirements.iter().any(|r| r.required_level == 40 && !r.is_required));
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
