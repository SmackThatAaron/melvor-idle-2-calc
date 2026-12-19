use std::collections::HashSet;

use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements;
use mi2_data::{ComponentModifier, GameCatalog, ThievingRecipe};
use serde::{Deserialize, Serialize};

use crate::stats::{
    ModifierContext, TICK_INTERVAL_MS, aggregate_stats, combine_group_a, ms_to_ticks, ticks_to_ms,
};

const BASE_STUN_INTERVAL_MS: f64 = 2000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThievingStealthSuggestion {
    /// `"Gear" | "Potion" | "Food" | "Distraction" | "Shop" | "Level"`
    pub kind: String,
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub flat_stealth: f64,
    pub percent_stealth: f64,
    pub damage_avoidance: f64,
    pub stun_avoidance: f64,
    pub estimated_stealth_gain: f64,
    pub owned: bool,
    pub bank_quantity: u64,
    pub currently_equipped: bool,
    pub status_label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThievingSafetyAdvisory {
    pub recipe_id: String,
    pub stealth: f64,
    pub perception: f64,
    pub success_chance: f64,
    pub min_success_threshold: f64,
    pub meets_threshold: bool,
    pub stealth_needed_for_threshold: i64,
    pub stealth_needed_for_100: i64,
    pub levels_needed_for_threshold: u32,
    pub levels_needed_for_100: u32,
    pub max_damage: i64,
    pub damage_avoidance_chance: f64,
    pub stun_avoidance_chance: f64,
    pub max_hitpoints: f64,
    pub auto_eat_threshold_hp: f64,
    pub needs_food: bool,
    pub lethal_oneshot_warning: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub food_equipped_name: Option<String>,
    pub estimated_food_per_hr: f64,
    pub damage_per_hr: f64,
    pub summary_badge: String,
    #[serde(default)]
    pub suggestions: Vec<ThievingStealthSuggestion>,
}

fn extract_thieving_mods(
    mods: &[ComponentModifier],
    recipe: &ThievingRecipe,
) -> (f64, f64, f64, f64) {
    let mut flat_stealth = 0.0;
    let mut pct_stealth = 0.0;
    let mut dmg_avoid = 0.0;
    let mut stun_avoid = 0.0;

    for m in mods {
        if m.stat.stats_type != "MelvorBase:ThievingAction" {
            continue;
        }
        let scope_ok = match m
            .local_context
            .as_ref()
            .and_then(serde_json::Value::as_object)
        {
            None => true,
            Some(map) => map.values().all(|v| {
                v.as_str().is_none_or(|id| {
                    id == recipe.id
                        || id == recipe.category
                        || recipe.recipe_type.as_deref() == Some(id)
                        || id == "MelvorBase:Thieving"
                })
            }),
        };
        if !scope_ok {
            continue;
        }
        match m.stat.name.as_str() {
            "FlatStealth" => flat_stealth += m.value,
            "PercentStealth" => pct_stealth += m.value,
            "DamageAvoidanceChance" => dmg_avoid += m.value,
            "StunAvoidanceChance" => stun_avoid += m.value,
            _ => {}
        }
    }
    (flat_stealth, pct_stealth, dmg_avoid, stun_avoid)
}

fn compute_player_max_hp(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
) -> f64 {
    let mut ctx = ModifierContext::for_combat();
    ctx.time_weather = Some(profile.time_weather.clone());
    ctx.require_consumable_stock = true;
    let combat_stats = aggregate_stats(catalog, profile, loadout, &ctx);
    let hp_lvl = f64::from(profile.skill_level("MelvorBase:Hitpoints").max(10));
    let base_hp = hp_lvl * 10.0;
    let flat_hp = combat_stats.component_value("MelvorBase:Hitpoints", "FlatMaxHitpoints");
    let pct_hp = combat_stats.component_value("MelvorBase:Hitpoints", "PercentMaxHitpoints");
    combine_group_a(base_hp, flat_hp, pct_hp).floor().max(100.0)
}

/// Evaluates exact Thieving success rate, food/Auto-Eat safety, stealth deficit vs
/// `min_success_threshold`, and concrete owned/obtainable Gear, Potion, Food, Distraction,
/// Shop, and Level suggestions for `recipe`.
pub fn evaluate_thieving_advisory(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    recipe: &ThievingRecipe,
    min_success_threshold: f64,
) -> ThievingSafetyAdvisory {
    let threshold = min_success_threshold.clamp(0.0, 1.0);
    let mut ctx = ModifierContext::for_skill("MelvorBase:Thieving")
        .with_recipe(&recipe.id)
        .with_category(&recipe.category)
        .with_location(&recipe.category);
    ctx.recipe_type = recipe.recipe_type.clone();
    ctx.time_weather = Some(profile.time_weather.clone());
    ctx.require_consumable_stock = true;

    let stats = aggregate_stats(catalog, profile, loadout, &ctx);

    let flat_int = stats.component_value("MelvorBase:ThievingAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:ThievingAction", "PercentInterval");
    let interval_ms = combine_group_a(recipe.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);
    let int_ms = ticks_to_ms(ms_to_ticks(interval_ms));

    let flat_stun = stats.component_value("MelvorBase:ThievingAction", "FlatStunInterval");
    let pct_stun = stats.component_value("MelvorBase:ThievingAction", "PercentStunInterval");
    let stun_ms = ticks_to_ms(ms_to_ticks(
        combine_group_a(BASE_STUN_INTERVAL_MS, flat_stun, pct_stun)
            .floor()
            .max(TICK_INTERVAL_MS),
    ));

    let thieving_lvl = profile.skill_level("MelvorBase:Thieving").max(1);
    let flat_stealth = stats.component_value("MelvorBase:ThievingAction", "FlatStealth");
    let pct_stealth = stats.component_value("MelvorBase:ThievingAction", "PercentStealth");
    let stealth = combine_group_a(f64::from(thieving_lvl), flat_stealth, pct_stealth)
        .floor()
        .max(0.0);

    let flat_perc = stats.component_value("MelvorBase:ThievingAction", "FlatPerception");
    let pct_perc = stats.component_value("MelvorBase:ThievingAction", "PercentPerception");
    let perception = combine_group_a(recipe.perception, flat_perc, pct_perc)
        .floor()
        .max(0.0);

    let success_chance = ((100.0 + stealth) / (100.0 + perception)).clamp(0.0, 1.0);
    let damage_avoidance_chance = stats
        .component_value("MelvorBase:ThievingAction", "DamageAvoidanceChance")
        .clamp(0.0, 1.0);
    let stun_avoidance_chance = stats
        .component_value("MelvorBase:ThievingAction", "StunAvoidanceChance")
        .clamp(0.0, 1.0);

    let required_stealth_for_threshold = if threshold <= 0.0 {
        0.0
    } else {
        (threshold * (100.0 + perception) - 100.0).ceil().max(0.0)
    };
    let required_stealth_for_100 = perception.ceil().max(0.0);

    let stealth_needed_for_threshold =
        (required_stealth_for_threshold - stealth).ceil().max(0.0) as i64;
    let stealth_needed_for_100 = (required_stealth_for_100 - stealth).ceil().max(0.0) as i64;

    let pct_mult = (1.0 + pct_stealth).max(0.1);
    let levels_needed_for_threshold = if stealth_needed_for_threshold > 0 {
        ((stealth_needed_for_threshold as f64) / pct_mult)
            .ceil()
            .max(1.0) as u32
    } else {
        0
    };
    let levels_needed_for_100 = if stealth_needed_for_100 > 0 {
        ((stealth_needed_for_100 as f64) / pct_mult).ceil().max(1.0) as u32
    } else {
        0
    };

    // Food & Auto-Eat safety evaluation
    let max_hitpoints = compute_player_max_hp(catalog, profile, loadout);
    let ae_cfg = stats.build_auto_eat_config(catalog, loadout, max_hitpoints);
    let auto_eat_threshold_hp = max_hitpoints * ae_cfg.threshold_fraction;
    let food_equipped_name = loadout
        .food
        .as_ref()
        .filter(|f| f.enabled)
        .and_then(|f| catalog.items.get(&f.item_id))
        .map(|i| i.display_name.clone());

    let expected_attempt_ms =
        int_ms + (1.0 - success_chance) * (1.0 - stun_avoidance_chance) * stun_ms;
    let attempts_hr = 3_600_000.0 / expected_attempt_ms.max(TICK_INTERVAL_MS);
    let fails_hr = attempts_hr * (1.0 - success_chance);
    let avg_dmg_per_hit = if recipe.damage > 0 {
        0.5 * (1.0 + recipe.damage as f64)
    } else {
        0.0
    };
    let damage_per_hr = fails_hr * (1.0 - damage_avoidance_chance) * avg_dmg_per_hit;
    let needs_food =
        success_chance < 0.9999 && recipe.damage > 0 && damage_avoidance_chance < 0.9999;

    let estimated_food_per_hr = if needs_food && ae_cfg.food_healing > 0.0 {
        let effective_heal = ae_cfg.food_healing * ae_cfg.efficiency;
        let raw_food = damage_per_hr / effective_heal.max(1.0);
        raw_food * (1.0 - ae_cfg.food_preservation_chance.clamp(0.0, 1.0))
    } else {
        0.0
    };

    let lethal_oneshot_warning = needs_food
        && (food_equipped_name.is_none()
            || ae_cfg.threshold_fraction <= 0.0
            || (recipe.damage as f64) >= auto_eat_threshold_hp);

    let meets_threshold = success_chance + 1e-6 >= threshold;

    // Gather concrete stealth / safety upgrade suggestions when < 100% success
    let mut suggestions: Vec<ThievingStealthSuggestion> = Vec::new();
    if stealth_needed_for_100 > 0 || needs_food {
        let mut equipped_ids: HashSet<&str> = HashSet::new();
        for id in loadout.equipment.values() {
            equipped_ids.insert(id.as_str());
        }
        for tb in loadout.toolbelt.values() {
            equipped_ids.insert(tb.as_str());
        }
        if let Some(p) = loadout.potion.as_ref().filter(|p| p.enabled) {
            equipped_ids.insert(p.item_id.as_str());
        }
        if let Some(f) = loadout.food.as_ref().filter(|f| f.enabled) {
            equipped_ids.insert(f.item_id.as_str());
        }

        for item in catalog.items.values() {
            let mut mods: Vec<&ComponentModifier> = Vec::new();
            if let Some(tb) = &item.capabilities.toolbelt
                && let Some(b) = &tb.bonuses
            {
                mods.extend(b.component.iter());
            }
            if let Some(eq) = &item.capabilities.equipment
                && let Some(b) = &eq.bonuses
            {
                mods.extend(b.component.iter());
            }
            if let Some(fd) = &item.capabilities.food
                && let Some(b) = &fd.bonuses
            {
                mods.extend(b.component.iter());
            }
            if mods.is_empty() {
                continue;
            }
            let owned_mods: Vec<ComponentModifier> = mods.into_iter().cloned().collect();
            let (fs, ps, da, sa) = extract_thieving_mods(&owned_mods, recipe);
            if fs <= 0.0 && ps <= 0.0 && da <= 0.0 && sa <= 0.0 {
                continue;
            }
            let currently_equipped = equipped_ids.contains(item.id.as_str());
            if currently_equipped {
                continue;
            }

            let est_gain = fs * pct_mult + (f64::from(thieving_lvl) + flat_stealth) * ps;
            let bank_qty = profile.owned_pool.consumable_quantity(&item.id);
            let owned = profile.owned_pool.is_owned(&item.id) || bank_qty > 0;

            let kind =
                if item.capabilities.food.is_some() {
                    "Food"
                } else if item.capabilities.toolbelt.as_ref().is_some_and(|tb| {
                    tb.fits_in_slot.contains("Potion") || item.id.contains("Potion")
                }) {
                    "Potion"
                } else {
                    "Gear"
                };

            let req_ok = item.capabilities.toolbelt.as_ref().is_none_or(|tb| {
                evaluate_requirements(&tb.requirements, profile, catalog).is_unlocked()
            }) && item.capabilities.equipment.as_ref().is_none_or(|eq| {
                evaluate_requirements(&eq.requirements, profile, catalog).is_unlocked()
            });

            let status_label = if owned {
                if bank_qty > 0 && (kind == "Potion" || kind == "Food") {
                    format!("In Bank ({bank_qty}) — Equip now")
                } else {
                    "Owned — Equip now".to_string()
                }
            } else if req_ok {
                if kind == "Potion" {
                    "Brew via Herblore".to_string()
                } else if kind == "Food" {
                    "Cook via Cooking".to_string()
                } else {
                    "Obtain / Equip".to_string()
                }
            } else {
                "Locked (Higher Req)".to_string()
            };

            suggestions.push(ThievingStealthSuggestion {
                kind: kind.to_string(),
                id: item.id.clone(),
                display_name: item.display_name.clone(),
                icon: Some(item.icon.clone()),
                flat_stealth: fs,
                percent_stealth: ps,
                damage_avoidance: da,
                stun_avoidance: sa,
                estimated_stealth_gain: est_gain,
                owned,
                bank_quantity: bank_qty,
                currently_equipped: false,
                status_label,
            });
        }

        // Thieving Distractions not yet owned
        for dist in catalog.thieving_distractions.values() {
            if let Some(sp_id) = &dist.linked_shop_purchase
                && profile.shop_purchases.get(sp_id).copied().unwrap_or(0) > 0
            {
                continue;
            }
            let (fs, ps, da, sa) = extract_thieving_mods(&dist.bonuses, recipe);
            if fs <= 0.0 && ps <= 0.0 && da <= 0.0 && sa <= 0.0 {
                continue;
            }
            let est_gain = fs * pct_mult + (f64::from(thieving_lvl) + flat_stealth) * ps;
            suggestions.push(ThievingStealthSuggestion {
                kind: "Distraction".to_string(),
                id: dist.id.clone(),
                display_name: dist.display_name.clone(),
                icon: None,
                flat_stealth: fs,
                percent_stealth: ps,
                damage_avoidance: da,
                stun_avoidance: sa,
                estimated_stealth_gain: est_gain,
                owned: false,
                bank_quantity: 0,
                currently_equipped: false,
                status_label: "Unlock Thieving Distraction".to_string(),
            });
        }

        // Shop purchases with stealth/safety mods not yet bought
        for sp in catalog.shop_purchases.values() {
            if profile.shop_purchases.get(&sp.id).copied().unwrap_or(0) > 0 {
                continue;
            }
            let Some(bonuses) = &sp.provides.bonuses else {
                continue;
            };
            let (fs, ps, da, sa) = extract_thieving_mods(&bonuses.component, recipe);
            if fs <= 0.0 && ps <= 0.0 && da <= 0.0 && sa <= 0.0 {
                continue;
            }
            let est_gain = fs * pct_mult + (f64::from(thieving_lvl) + flat_stealth) * ps;
            let unlocked = evaluate_requirements(&sp.requirements, profile, catalog).is_unlocked();
            suggestions.push(ThievingStealthSuggestion {
                kind: "Shop".to_string(),
                id: sp.id.clone(),
                display_name: sp.display_name.clone(),
                icon: Some(sp.icon.clone()),
                flat_stealth: fs,
                percent_stealth: ps,
                damage_avoidance: da,
                stun_avoidance: sa,
                estimated_stealth_gain: est_gain,
                owned: false,
                bank_quantity: 0,
                currently_equipped: false,
                status_label: if unlocked {
                    "Buy in Shop".to_string()
                } else {
                    "Shop (Locked)".to_string()
                },
            });
        }

        // Sort: owned first, then highest estimated stealth gain, then damage avoidance
        suggestions.sort_by(|a, b| {
            b.owned
                .cmp(&a.owned)
                .then_with(|| {
                    b.estimated_stealth_gain
                        .total_cmp(&a.estimated_stealth_gain)
                })
                .then_with(|| b.damage_avoidance.total_cmp(&a.damage_avoidance))
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        suggestions.truncate(8);

        if levels_needed_for_threshold > 0 {
            let target_lv = thieving_lvl + levels_needed_for_threshold;
            suggestions.push(ThievingStealthSuggestion {
                kind: "Level".to_string(),
                id: "MelvorBase:Thieving".to_string(),
                display_name: format!(
                    "Train Thieving +{levels_needed_for_threshold} lv → Lv {target_lv}"
                ),
                icon: None,
                flat_stealth: f64::from(levels_needed_for_threshold),
                percent_stealth: 0.0,
                damage_avoidance: 0.0,
                stun_avoidance: 0.0,
                estimated_stealth_gain: f64::from(levels_needed_for_threshold) * pct_mult,
                owned: false,
                bank_quantity: 0,
                currently_equipped: false,
                status_label: format!("Reaches {:.0}% success", threshold * 100.0),
            });
        } else if levels_needed_for_100 > 0 {
            let target_lv = thieving_lvl + levels_needed_for_100;
            suggestions.push(ThievingStealthSuggestion {
                kind: "Level".to_string(),
                id: "MelvorBase:Thieving".to_string(),
                display_name: format!(
                    "Train Thieving +{levels_needed_for_100} lv → Lv {target_lv}"
                ),
                icon: None,
                flat_stealth: f64::from(levels_needed_for_100),
                percent_stealth: 0.0,
                damage_avoidance: 0.0,
                stun_avoidance: 0.0,
                estimated_stealth_gain: f64::from(levels_needed_for_100) * pct_mult,
                owned: false,
                bank_quantity: 0,
                currently_equipped: false,
                status_label: "Reaches 100% safe (no food)".to_string(),
            });
        }
    }

    let pct_display = (success_chance * 100.0).round() as i64;
    let summary_badge = if !meets_threshold {
        format!(
            "{pct_display}% · Need +{stealth_needed_for_threshold} Stealth for {:.0}%",
            threshold * 100.0
        )
    } else if lethal_oneshot_warning {
        format!("{pct_display}% · Lethal Risk (Equip Food / Auto-Eat!)")
    } else if needs_food {
        if estimated_food_per_hr >= 0.5 {
            format!(
                "{pct_display}% · Needs Food (~{:.0}/hr)",
                estimated_food_per_hr
            )
        } else {
            format!("{pct_display}% · Needs Food")
        }
    } else {
        "100% Safe · No Food".to_string()
    };

    ThievingSafetyAdvisory {
        recipe_id: recipe.id.clone(),
        stealth,
        perception,
        success_chance,
        min_success_threshold: threshold,
        meets_threshold,
        stealth_needed_for_threshold,
        stealth_needed_for_100,
        levels_needed_for_threshold,
        levels_needed_for_100,
        max_damage: recipe.damage,
        damage_avoidance_chance,
        stun_avoidance_chance,
        max_hitpoints,
        auto_eat_threshold_hp,
        needs_food,
        lethal_oneshot_warning,
        food_equipped_name,
        estimated_food_per_hr,
        damage_per_hr,
        summary_badge,
        suggestions,
    }
}
