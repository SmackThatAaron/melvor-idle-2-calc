use std::collections::{BTreeMap, HashSet};

use mi2_data::profile::{PlayerProfile, SkillLoadout, TimeWeatherConfig};
use mi2_data::requirements::evaluate_requirements;
use mi2_data::{ComponentModifier, GameCatalog, ThievingRecipe, TypedData};
use serde::{Deserialize, Serialize};

use crate::stats::{ModifierContext, TICK_INTERVAL_MS, combine_group_a, ms_to_ticks, ticks_to_ms};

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

fn matches_thieving_id(
    id: &str,
    recipe: &ThievingRecipe,
    allow_template_placeholder: bool,
) -> bool {
    id == recipe.id
        || id == recipe.category
        || recipe.recipe_type.as_deref() == Some(id)
        || id == "MelvorBase:Thieving"
        || (allow_template_placeholder && id == "Placeholder:Placeholder")
}

fn thieving_context_matches(
    val: &serde_json::Value,
    recipe: &ThievingRecipe,
    allow_template_placeholder: bool,
    allow_wrapper_keys: bool,
) -> bool {
    match val {
        serde_json::Value::Null => true,
        serde_json::Value::String(id) => {
            matches_thieving_id(id, recipe, allow_template_placeholder)
        }
        serde_json::Value::Object(map) => map.iter().all(|(k, v)| match k.as_str() {
            "Type" if allow_wrapper_keys => true,
            "Data" if allow_wrapper_keys => {
                thieving_context_matches(v, recipe, allow_template_placeholder, false)
            }
            "Component" => {
                v.is_null()
                    || v.as_object().is_some_and(|c| {
                        c.get("Entity").is_none_or(|ev| {
                            ev.is_null()
                                || ev.as_str().is_some_and(|e| {
                                    e == "MelvorBase:Thieving"
                                        || (allow_template_placeholder
                                            && e == "Placeholder:Placeholder")
                                })
                        })
                    })
            }
            _ => {
                v.is_null()
                    || v.as_str().is_some_and(|id| {
                        matches_thieving_id(id, recipe, allow_template_placeholder)
                    })
            }
        }),
        _ => false,
    }
}

fn day_segment_weight(catalog: &GameCatalog, seg_id: &str) -> f64 {
    const SECONDS_PER_DAY: f64 = 86_400.0;
    let day_max = SECONDS_PER_DAY as i64;
    let mut segments: Vec<(&str, i64)> = catalog
        .day_segments
        .values()
        .map(|s| (s.id.as_str(), s.start_time.clamp(0, day_max)))
        .collect();
    if segments.is_empty() {
        return match seg_id {
            "MelvorBase:Day" => 28_800.0 / SECONDS_PER_DAY,
            "MelvorBase:Sunset" => 14_400.0 / SECONDS_PER_DAY,
            "MelvorBase:Night" => 43_200.0 / SECONDS_PER_DAY,
            _ => 0.0,
        };
    }
    segments.sort_by_key(|&(_, start)| start);
    let n = segments.len();
    for i in 0..n {
        let (id, start) = segments[i];
        if id == seg_id {
            let duration = if i + 1 < n {
                segments[i + 1].1.saturating_sub(start).max(0) as f64
            } else {
                day_max
                    .saturating_sub(start)
                    .saturating_add(segments[0].1)
                    .max(0) as f64
            };
            return duration / SECONDS_PER_DAY;
        }
    }
    0.0
}

fn weather_weight(catalog: &GameCatalog, weather_id: &str) -> f64 {
    if catalog.weather_types.is_empty() {
        return match weather_id {
            "MelvorBase:Clear" => 0.9,
            "MelvorBase:Rain" => 0.1,
            _ => 0.0,
        };
    }
    let total: f64 = catalog
        .weather_types
        .values()
        .map(|w| {
            if w.weight.is_finite() && w.weight > 0.0 {
                w.weight
            } else {
                0.0
            }
        })
        .sum();
    if !total.is_finite() || total <= 0.0 {
        return if catalog.weather_types.contains_key(weather_id) {
            1.0 / catalog.weather_types.len() as f64
        } else {
            0.0
        };
    }
    catalog.weather_types.get(weather_id).map_or(0.0, |w| {
        if w.weight.is_finite() && w.weight > 0.0 {
            w.weight / total
        } else {
            0.0
        }
    })
}

fn evaluate_thieving_condition(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    cond: Option<&TypedData>,
) -> f64 {
    let Some(cond) = cond else {
        return 1.0;
    };
    let data = &cond.data;
    match cond.kind.as_str() {
        "MelvorBase:DaySegment" => {
            let Some(seg_id) = data
                .get("DaySegment")
                .or_else(|| data.get("Segment"))
                .and_then(serde_json::Value::as_str)
            else {
                return 0.0;
            };
            match &profile.time_weather {
                TimeWeatherConfig::Pinned {
                    day_segment: Some(pinned),
                    ..
                } => {
                    if pinned == seg_id {
                        1.0
                    } else {
                        0.0
                    }
                }
                TimeWeatherConfig::AverageFullCycle
                | TimeWeatherConfig::Pinned {
                    day_segment: None, ..
                } => day_segment_weight(catalog, seg_id),
            }
        }
        "MelvorBase:Weather" => {
            let Some(w_id) = data
                .get("Weather")
                .or_else(|| data.get("WeatherType"))
                .and_then(serde_json::Value::as_str)
            else {
                return 0.0;
            };
            match &profile.time_weather {
                TimeWeatherConfig::Pinned {
                    weather_type: Some(pinned),
                    ..
                } => {
                    if pinned == w_id {
                        1.0
                    } else {
                        0.0
                    }
                }
                TimeWeatherConfig::AverageFullCycle
                | TimeWeatherConfig::Pinned {
                    weather_type: None, ..
                } => weather_weight(catalog, w_id),
            }
        }
        "MelvorBase:EquipmentSlotEquipped" => {
            let Some(slot) = data.get("Slot").and_then(serde_json::Value::as_str) else {
                return 0.0;
            };
            if loadout.equipment.contains_key(slot) {
                1.0
            } else {
                0.0
            }
        }
        "MelvorBase:PrayerActive" => {
            let prayer = data.get("Prayer").and_then(serde_json::Value::as_str);
            match prayer {
                None => {
                    if loadout.prayers.is_empty() {
                        0.0
                    } else {
                        1.0
                    }
                }
                Some(p) => {
                    if loadout.prayers.values().any(|v| v == p) {
                        1.0
                    } else {
                        0.0
                    }
                }
            }
        }
        "MelvorBase:UsingSpell" => {
            let target = data.get("Spell").and_then(serde_json::Value::as_str);
            if target.is_some() && loadout.magic_spell.as_deref() == target {
                1.0
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn evaluate_thieving_scaling(profile: &PlayerProfile, scaling: Option<&TypedData>) -> f64 {
    let Some(scaling) = scaling else {
        return 1.0;
    };
    match scaling.kind.as_str() {
        "MelvorBase:Level" => {
            let entity = scaling
                .data
                .get("Experience")
                .and_then(|e| e.get("Entity"))
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    scaling
                        .data
                        .get("Skill")
                        .and_then(serde_json::Value::as_str)
                });
            match entity {
                Some(skill_id) => f64::from(profile.skill_level(skill_id)),
                None => 0.0,
            }
        }
        _ => 1.0,
    }
}

fn extract_thieving_mods(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    mods: &[ComponentModifier],
    recipe: &ThievingRecipe,
    allow_template_placeholder: bool,
) -> (f64, f64, f64, f64, f64, f64) {
    let mut flat_stealth = 0.0;
    let mut pct_stealth = 0.0;
    let mut flat_perc = 0.0;
    let mut pct_perc = 0.0;
    let mut dmg_avoid = 0.0;
    let mut stun_avoid = 0.0;

    for m in mods {
        if m.stat.stats_type != "MelvorBase:ThievingAction" {
            continue;
        }
        let local_ok = m
            .local_context
            .as_ref()
            .is_none_or(|v| thieving_context_matches(v, recipe, allow_template_placeholder, false));
        if !local_ok {
            continue;
        }
        let from_ok = m
            .from_context
            .as_ref()
            .is_none_or(|v| thieving_context_matches(v, recipe, allow_template_placeholder, true));
        if !from_ok {
            continue;
        }
        let cond_mult =
            evaluate_thieving_condition(catalog, profile, loadout, m.condition.as_ref());
        if cond_mult <= 0.0 {
            continue;
        }
        let scale_mult = evaluate_thieving_scaling(profile, m.scaling.as_ref());
        let val = m.value * cond_mult * scale_mult;
        if !val.is_finite() {
            continue;
        }
        match m.stat.name.as_str() {
            "FlatStealth" => flat_stealth += val,
            "PercentStealth" => pct_stealth += val,
            "FlatPerception" => flat_perc += val,
            "PercentPerception" => pct_perc += val,
            "DamageAvoidanceChance" => dmg_avoid += val,
            "StunAvoidanceChance" => stun_avoid += val,
            _ => {}
        }
    }
    (
        flat_stealth,
        pct_stealth,
        flat_perc,
        pct_perc,
        dmg_avoid,
        stun_avoid,
    )
}

fn compute_player_max_hp(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
) -> f64 {
    let mut ctx = ModifierContext::for_combat();
    ctx.time_weather = Some(profile.time_weather.clone());
    ctx.require_consumable_stock = true;
    crate::stats::populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Thieving"));
    crate::stats::compute_player_max_hp(catalog, profile, loadout, &ctx)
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
    let threshold = if min_success_threshold.is_nan() {
        0.0
    } else {
        min_success_threshold.clamp(0.0, 1.0)
    };
    let mut ctx = ModifierContext::for_skill("MelvorBase:Thieving")
        .with_recipe(&recipe.id)
        .with_category(&recipe.category)
        .with_location(&recipe.category);
    ctx.recipe_type = recipe.recipe_type.clone();
    ctx.time_weather = Some(profile.time_weather.clone());
    ctx.require_consumable_stock = true;
    crate::stats::populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Thieving"));

    let eff_loadout = crate::skills::thieving::strip_zero_stock_bare_toolbelt_consumables(
        catalog, profile, loadout,
    );
    let stats = crate::stats::aggregate_stats_numeric(catalog, profile, &eff_loadout, &ctx);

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
        (threshold * (100.0 + perception) - 100.0 - 1e-9)
            .ceil()
            .max(0.0)
    };
    let required_stealth_for_100 = (perception - 1e-9).ceil().max(0.0);

    let stealth_needed_for_threshold = (required_stealth_for_threshold - stealth - 1e-9)
        .ceil()
        .max(0.0) as i64;
    let stealth_needed_for_100 = (required_stealth_for_100 - stealth - 1e-9).ceil().max(0.0) as i64;

    let pct_mult = (1.0 + pct_stealth).max(0.1);
    let levels_needed_for_threshold = if stealth_needed_for_threshold > 0 {
        ((required_stealth_for_threshold / pct_mult - (f64::from(thieving_lvl) + flat_stealth))
            - 1e-9)
            .ceil()
            .max(1.0) as u32
    } else {
        0
    };
    let levels_needed_for_100 = if stealth_needed_for_100 > 0 {
        ((required_stealth_for_100 / pct_mult - (f64::from(thieving_lvl) + flat_stealth)) - 1e-9)
            .ceil()
            .max(1.0) as u32
    } else {
        0
    };

    // Food & Auto-Eat safety evaluation
    let max_hitpoints = compute_player_max_hp(catalog, profile, &eff_loadout);
    let consumable_active = |c: &mi2_data::profile::ConsumableSlotConfig| -> bool {
        c.enabled
            && c.quantity_override != Some(0)
            && (c.depletion_mode != mi2_data::profile::DepletionMode::Deplete
                || c.quantity_override
                    .unwrap_or_else(|| profile.owned_pool.consumable_quantity(&c.item_id))
                    > 0)
    };
    let has_usable_food = eff_loadout.food.as_ref().is_some_and(consumable_active);
    let mut effective_loadout = loadout.clone();
    if !has_usable_food {
        effective_loadout.food = None;
    }
    let ae_cfg = stats.build_auto_eat_config(catalog, &effective_loadout, max_hitpoints);
    let auto_eat_threshold_hp = ae_cfg.threshold_hp();
    let food_equipped_name = effective_loadout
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

    let raw_effective_heal = ae_cfg.auto_eat_healing();
    let headroom = (ae_cfg.max_hp.max(1.0) - auto_eat_threshold_hp).max(1.0);
    let capped_effective_heal = raw_effective_heal.min(headroom);
    let estimated_food_per_hr = if needs_food && capped_effective_heal > 0.0 {
        let raw_food = damage_per_hr / capped_effective_heal;
        raw_food * (1.0 - ae_cfg.food_preservation_chance.clamp(0.0, 1.0))
    } else {
        0.0
    };

    let lethal_oneshot_warning = needs_food
        && (!has_usable_food
            || ae_cfg.threshold_fraction <= 0.0
            || raw_effective_heal <= 0.0
            || (recipe.damage as f64) > ae_cfg.safe_max_hit());

    let meets_threshold = success_chance + 1e-6 >= threshold;

    // Gather concrete stealth / safety upgrade suggestions when < 100% success
    let mut suggestions: Vec<ThievingStealthSuggestion> = Vec::new();
    if stealth_needed_for_100 > 0 || needs_food {
        let mut equipped_ids: HashSet<&str> = HashSet::new();
        let mut active_equipment: BTreeMap<&str, &str> = BTreeMap::new();
        let mut active_toolbelt: BTreeMap<&str, &str> = BTreeMap::new();

        for (slot_id, item_id) in &eff_loadout.equipment {
            if eff_loadout
                .ammo
                .as_ref()
                .is_some_and(|a| a.item_id == *item_id && !consumable_active(a))
            {
                continue;
            }
            if eff_loadout
                .extra_consumables
                .get(slot_id)
                .or_else(|| {
                    eff_loadout
                        .extra_consumables
                        .values()
                        .find(|c| c.item_id == *item_id)
                })
                .is_some_and(|ec| !consumable_active(ec))
            {
                continue;
            }
            active_equipment.insert(slot_id.as_str(), item_id.as_str());
            equipped_ids.insert(item_id.as_str());
        }
        for (slot_id, item_id) in &eff_loadout.toolbelt {
            if eff_loadout
                .potion
                .as_ref()
                .is_some_and(|p| p.item_id == *item_id && !consumable_active(p))
            {
                continue;
            }
            if eff_loadout
                .extra_consumables
                .get(slot_id)
                .or_else(|| {
                    eff_loadout
                        .extra_consumables
                        .values()
                        .find(|c| c.item_id == *item_id)
                })
                .is_some_and(|ec| !consumable_active(ec))
            {
                continue;
            }
            active_toolbelt.insert(slot_id.as_str(), item_id.as_str());
            equipped_ids.insert(item_id.as_str());
        }
        let active_potion = eff_loadout
            .potion
            .as_ref()
            .filter(|p| consumable_active(p))
            .map(|p| p.item_id.as_str());
        if let Some(pid) = active_potion {
            equipped_ids.insert(pid);
        }
        let active_food = if has_usable_food {
            eff_loadout.food.as_ref().map(|f| f.item_id.as_str())
        } else {
            None
        };
        if let Some(fid) = active_food {
            equipped_ids.insert(fid);
        }
        for (slot_id, extra_cfg) in &eff_loadout.extra_consumables {
            if !consumable_active(extra_cfg) {
                continue;
            }
            let iid = extra_cfg.item_id.as_str();
            equipped_ids.insert(iid);
            let is_tb = catalog.toolbelt_slots.contains_key(slot_id)
                || catalog
                    .items
                    .get(iid)
                    .is_some_and(|it| it.capabilities.toolbelt.is_some());
            if is_tb {
                if !active_toolbelt.contains_key(slot_id.as_str())
                    && !active_toolbelt.values().any(|&v| v == iid)
                {
                    active_toolbelt.insert(slot_id.as_str(), iid);
                }
            } else {
                let is_eq = catalog.equipment_slots.contains_key(slot_id)
                    || catalog
                        .items
                        .get(iid)
                        .is_some_and(|it| it.capabilities.equipment.is_some());
                if is_eq
                    && !active_equipment.contains_key(slot_id.as_str())
                    && !active_equipment.values().any(|&v| v == iid)
                {
                    active_equipment.insert(slot_id.as_str(), iid);
                }
            }
        }

        let item_thieving_mods = |item: &mi2_data::Item| -> (f64, f64, f64, f64, f64, f64) {
            let mut mods: Vec<ComponentModifier> = Vec::new();
            if let Some(tb) = &item.capabilities.toolbelt
                && let Some(b) = &tb.bonuses
            {
                mods.extend(b.component.iter().cloned());
            }
            if let Some(eq) = &item.capabilities.equipment
                && let Some(b) = &eq.bonuses
            {
                mods.extend(b.component.iter().cloned());
            }
            if let Some(fd) = &item.capabilities.food
                && let Some(b) = &fd.bonuses
            {
                mods.extend(b.component.iter().cloned());
            }
            if mods.is_empty() {
                return (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            }
            extract_thieving_mods(catalog, profile, &eff_loadout, &mods, recipe, false)
        };

        let sum_incumbent_mods = |incumbents: &HashSet<&str>| -> (f64, f64, f64, f64, f64, f64) {
            let mut total = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            for &inc_id in incumbents {
                if let Some(inc_item) = catalog.items.get(inc_id) {
                    let m = item_thieving_mods(inc_item);
                    total.0 += m.0;
                    total.1 += m.1;
                    total.2 += m.2;
                    total.3 += m.3;
                    total.4 += m.4;
                    total.5 += m.5;
                }
            }
            total
        };

        let eval_slot_delta = |cand: (f64, f64, f64, f64, f64, f64),
                               inc: (f64, f64, f64, f64, f64, f64)|
         -> Option<(f64, f64, f64, f64, f64)> {
            let d_fs = cand.0 - inc.0;
            let d_ps = cand.1 - inc.1;
            let d_fp = cand.2 - inc.2;
            let d_pp = cand.3 - inc.3;
            let d_da = cand.4 - inc.4;
            let d_sa = cand.5 - inc.5;

            let new_stealth = combine_group_a(
                f64::from(thieving_lvl),
                flat_stealth + d_fs,
                pct_stealth + d_ps,
            )
            .floor()
            .max(0.0);
            let new_perc = combine_group_a(recipe.perception, flat_perc + d_fp, pct_perc + d_pp)
                .floor()
                .max(0.0);
            let net_gain = (new_stealth - stealth) + (perception - new_perc);
            let new_da = (damage_avoidance_chance + d_da).clamp(0.0, 1.0);
            let new_sa = (stun_avoidance_chance + d_sa).clamp(0.0, 1.0);
            let eff_da_gain = new_da - damage_avoidance_chance;
            let eff_sa_gain = new_sa - stun_avoidance_chance;
            if net_gain < 0.0 || (net_gain <= 0.0 && eff_da_gain <= 0.0 && eff_sa_gain <= 0.0) {
                return None;
            }
            Some((d_fs, d_ps, eff_da_gain, eff_sa_gain, net_gain.max(0.0)))
        };

        for item in catalog.items.values() {
            let cand_mods = item_thieving_mods(item);
            let (fs, ps, fp, pp, da, sa) = cand_mods;
            if fs <= 0.0 && ps <= 0.0 && fp >= 0.0 && pp >= 0.0 && da <= 0.0 && sa <= 0.0 {
                continue;
            }
            let currently_equipped = equipped_ids.contains(item.id.as_str());
            if currently_equipped {
                continue;
            }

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

            // Resolve candidate target slot(s) and collect active incumbent(s) displaced in each.
            let mut incumbent_sets: Vec<HashSet<&str>> = Vec::new();
            if kind == "Food" {
                let mut set = HashSet::new();
                if let Some(fid) = active_food {
                    set.insert(fid);
                }
                incumbent_sets.push(set);
            } else if kind == "Potion" {
                let mut set = HashSet::new();
                if let Some(pid) = active_potion {
                    set.insert(pid);
                }
                if let Some(tb) = &item.capabilities.toolbelt {
                    for (&slot_id, &inc_id) in &active_toolbelt {
                        let slot_matches = slot_id == tb.fits_in_slot
                            || slot_id.contains("Potion")
                            || catalog
                                .toolbelt_slots
                                .get(slot_id)
                                .is_some_and(|sd| sd.fits_type == tb.fits_in_slot);
                        if slot_matches {
                            set.insert(inc_id);
                        }
                    }
                }
                incumbent_sets.push(set);
            } else if let Some(tb) = &item.capabilities.toolbelt {
                let mut has_catalog_slot_def = false;
                for (slot_id, slot_def) in &catalog.toolbelt_slots {
                    if slot_id.as_str() != tb.fits_in_slot && slot_def.fits_type != tb.fits_in_slot
                    {
                        continue;
                    }
                    has_catalog_slot_def = true;
                    if mi2_data::availability::DISABLED_EQUIPMENT_SLOTS.contains(&slot_id.as_str())
                        || slot_def
                            .skill_id
                            .as_deref()
                            .is_some_and(|sk| sk != "MelvorBase:Thieving")
                        || !evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                            .is_unlocked()
                    {
                        continue;
                    }
                    let mut set = HashSet::new();
                    if let Some(&inc_id) = active_toolbelt.get(slot_id.as_str()) {
                        set.insert(inc_id);
                    }
                    incumbent_sets.push(set);
                }
                if !has_catalog_slot_def {
                    let mut set = HashSet::new();
                    if let Some(&inc_id) = active_toolbelt.get(tb.fits_in_slot.as_str()) {
                        set.insert(inc_id);
                    }
                    for &inc_id in active_toolbelt.values() {
                        if catalog
                            .items
                            .get(inc_id)
                            .and_then(|it| it.capabilities.toolbelt.as_ref())
                            .is_some_and(|itb| itb.fits_in_slot == tb.fits_in_slot)
                        {
                            set.insert(inc_id);
                        }
                    }
                    incumbent_sets.push(set);
                }
            } else if let Some(eq) = &item.capabilities.equipment {
                let mut has_catalog_slot_def = false;
                for slot_def in catalog.equipment_slots.values() {
                    if slot_def.fits_type != eq.equipment_type {
                        continue;
                    }
                    has_catalog_slot_def = true;
                    if mi2_data::availability::DISABLED_EQUIPMENT_SLOTS
                        .contains(&slot_def.id.as_str())
                        || !evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                            .is_unlocked()
                    {
                        continue;
                    }
                    let mut set = HashSet::new();
                    if let Some(&inc_id) = active_equipment.get(slot_def.id.as_str()) {
                        set.insert(inc_id);
                    }
                    for occ in &eq.occupies_slots {
                        if let Some(&inc_id) = active_equipment.get(occ.as_str()) {
                            set.insert(inc_id);
                        }
                    }
                    for &inc_id in active_equipment.values() {
                        if catalog
                            .items
                            .get(inc_id)
                            .and_then(|it| it.capabilities.equipment.as_ref())
                            .is_some_and(|ieq| ieq.occupies_slots.iter().any(|o| o == &slot_def.id))
                        {
                            set.insert(inc_id);
                        }
                    }
                    incumbent_sets.push(set);
                }
                if !has_catalog_slot_def {
                    let mut set = HashSet::new();
                    if let Some(&inc_id) = active_equipment.get(eq.equipment_type.as_str()) {
                        set.insert(inc_id);
                    }
                    for occ in &eq.occupies_slots {
                        if let Some(&inc_id) = active_equipment.get(occ.as_str()) {
                            set.insert(inc_id);
                        }
                    }
                    for (&other_slot, &inc_id) in &active_equipment {
                        if let Some(ieq) = catalog
                            .items
                            .get(inc_id)
                            .and_then(|it| it.capabilities.equipment.as_ref())
                            && (ieq.equipment_type == eq.equipment_type
                                || ieq.occupies_slots.iter().any(|o| o == &eq.equipment_type)
                                || eq.occupies_slots.iter().any(|o| o == other_slot))
                        {
                            set.insert(inc_id);
                        }
                    }
                    incumbent_sets.push(set);
                }
            } else {
                incumbent_sets.push(HashSet::new());
            }

            let best_delta = incumbent_sets
                .iter()
                .filter_map(|inc_set| eval_slot_delta(cand_mods, sum_incumbent_mods(inc_set)))
                .max_by(|a, b| {
                    a.4.total_cmp(&b.4)
                        .then_with(|| a.2.total_cmp(&b.2))
                        .then_with(|| a.3.total_cmp(&b.3))
                });
            let Some((d_fs, d_ps, eff_da_gain, eff_sa_gain, est_gain)) = best_delta else {
                continue;
            };
            let bank_qty = profile.owned_pool.consumable_quantity(&item.id);
            let owned = profile.owned_pool.is_owned(&item.id) || bank_qty > 0;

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
                flat_stealth: d_fs,
                percent_stealth: d_ps,
                damage_avoidance: eff_da_gain,
                stun_avoidance: eff_sa_gain,
                estimated_stealth_gain: est_gain,
                owned,
                bank_quantity: bank_qty,
                currently_equipped: false,
                status_label,
            });
        }

        // Location-scoped Thieving Distractions not yet active (matching `stats.rs`)
        if let Some(loc) = catalog.thieving_locations.get(&recipe.category) {
            for dist_id in &loc.available_distractions {
                let Some(dist) = catalog.thieving_distractions.get(dist_id) else {
                    continue;
                };
                let derived_ok = (!dist.requirements.is_empty()
                    || dist.linked_shop_purchase.is_some())
                    && dist
                        .linked_shop_purchase
                        .as_deref()
                        .is_none_or(|p| profile.shop_purchase_count(p) > 0)
                    && evaluate_requirements(&dist.requirements, profile, catalog).is_unlocked();
                if profile.thieving_distractions.contains(dist_id) || derived_ok {
                    continue;
                }
                let (fs, ps, fp, pp, da, sa) = extract_thieving_mods(
                    catalog,
                    profile,
                    &eff_loadout,
                    &dist.bonuses,
                    recipe,
                    true,
                );
                if fs <= 0.0 && ps <= 0.0 && fp >= 0.0 && pp >= 0.0 && da <= 0.0 && sa <= 0.0 {
                    continue;
                }
                let new_stealth =
                    combine_group_a(f64::from(thieving_lvl), flat_stealth + fs, pct_stealth + ps)
                        .floor()
                        .max(0.0);
                let new_perc = combine_group_a(recipe.perception, flat_perc + fp, pct_perc + pp)
                    .floor()
                    .max(0.0);
                let net_gain = (new_stealth - stealth) + (perception - new_perc);
                if net_gain <= 0.0 && da <= 0.0 && sa <= 0.0 {
                    continue;
                }
                let est_gain = net_gain.max(0.0);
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
        }

        // Shop purchases with stealth/safety mods not yet bought
        for sp in catalog.shop_purchases.values() {
            if profile.shop_purchases.get(&sp.id).copied().unwrap_or(0) > 0 {
                continue;
            }
            let Some(bonuses) = &sp.provides.bonuses else {
                continue;
            };
            let (fs, ps, fp, pp, da, sa) = extract_thieving_mods(
                catalog,
                profile,
                &eff_loadout,
                &bonuses.component,
                recipe,
                false,
            );
            if fs <= 0.0 && ps <= 0.0 && fp >= 0.0 && pp >= 0.0 && da <= 0.0 && sa <= 0.0 {
                continue;
            }
            let new_stealth =
                combine_group_a(f64::from(thieving_lvl), flat_stealth + fs, pct_stealth + ps)
                    .floor()
                    .max(0.0);
            let new_perc = combine_group_a(recipe.perception, flat_perc + fp, pct_perc + pp)
                .floor()
                .max(0.0);
            let net_gain = (new_stealth - stealth) + (perception - new_perc);
            if net_gain <= 0.0 && da <= 0.0 && sa <= 0.0 {
                continue;
            }
            let est_gain = net_gain.max(0.0);
            let unlocked = evaluate_requirements(
                &catalog.effective_shop_purchase_requirements(sp),
                profile,
                catalog,
            )
            .is_unlocked();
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

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{
        ComponentModifier, Item, ModifierBundle, StatKey, ThievingDistraction, ThievingLocation,
    };

    #[test]
    fn advisory_uses_character_hp_safe_max_hit_stock_check_levels_and_template_distractions() {
        let mut catalog = GameCatalog::default();
        catalog.thieving_locations.insert(
            "loc:Town".into(),
            ThievingLocation {
                id: "loc:Town".into(),
                display_name: "Town".into(),
                icon: String::new(),
                available_distractions: vec!["dist:Town".into()],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.thieving_locations.insert(
            "loc:Other".into(),
            ThievingLocation {
                id: "loc:Other".into(),
                display_name: "Other".into(),
                icon: String::new(),
                available_distractions: vec!["dist:Other".into()],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.thieving_distractions.insert(
            "dist:Town".into(),
            ThievingDistraction {
                id: "dist:Town".into(),
                display_name: "Town Distraction".into(),
                bonuses: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ThievingAction".into(),
                        name: "FlatStealth".into(),
                    },
                    value: 15.0,
                    local_context: Some(
                        serde_json::json!({ "Category": "Placeholder:Placeholder" }),
                    ),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                requirements: vec![],
                linked_shop_purchase: Some("sp:Town".into()),
            },
        );
        catalog.thieving_distractions.insert(
            "dist:Other".into(),
            ThievingDistraction {
                id: "dist:Other".into(),
                display_name: "Other Distraction".into(),
                bonuses: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ThievingAction".into(),
                        name: "FlatStealth".into(),
                    },
                    value: 99.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                requirements: vec![],
                linked_shop_purchase: None,
            },
        );
        catalog.items.insert(
            "i:HpRing".into(),
            Item {
                id: "i:HpRing".into(),
                display_name: "HP Ring".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 0,
                },
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Ring".into(),
                        occupies_slots: vec![],
                        requirements: vec![],
                        stats: Default::default(),
                        bonuses: Some(ModifierBundle {
                            component: vec![
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:Character".into(),
                                        name: "FlatMaxHitpoints".into(),
                                    },
                                    value: 200.0,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:Character".into(),
                                        name: "PercentMaxHitpoints".into(),
                                    },
                                    value: 0.10,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:ThievingAction".into(),
                                        name: "PercentStealth".into(),
                                    },
                                    value: 0.25,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                            ],
                            ..Default::default()
                        }),
                        can_equip_quantity: false,
                        attacks: vec![],
                        consumes_on: vec![],
                        ammo_type: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.items.insert(
            "i:Food".into(),
            Item {
                id: "i:Food".into(),
                display_name: "Bread".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 0,
                },
                capabilities: mi2_data::ItemCapabilities {
                    food: Some(mi2_data::FoodCapability {
                        base_healing: 100,
                        bonuses: None,
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let recipe = ThievingRecipe {
            id: "th:Man".into(),
            display_name: "Man".into(),
            icon: String::new(),
            category: "loc:Town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            stages: 1,
            perception: 15.0,
            damage: 188,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        };
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Hitpoints", 50);
        profile.set_skill_level("MelvorBase:Thieving", 10);
        profile.owned_pool.owned_items.insert("i:HpRing".into());
        profile.owned_pool.set_consumable_quantity("i:Food", 10);
        // Enable Auto-Eat I (25% threshold, 80% limit, 60% eff) via global bonuses or direct shop.
        catalog.shop_purchases.insert(
            "sp:AE".into(),
            mi2_data::ShopPurchase {
                id: "sp:AE".into(),
                display_name: "AE".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                costs: Default::default(),
                provides: mi2_data::ShopProvides {
                    bonuses: Some(ModifierBundle {
                        component: vec![
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:Character".into(),
                                    name: "AutoEatThreshold".into(),
                                },
                                value: 0.25,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:Character".into(),
                                    name: "AutoEatLimit".into(),
                                },
                                value: 0.80,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:Character".into(),
                                    name: "AutoEatEfficiency".into(),
                                },
                                value: 0.60,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        profile.shop_purchases.insert("sp:AE".into(), 1);
        let mut lo = SkillLoadout::default();
        lo.equipment
            .insert("MelvorBase:Ring".into(), "i:HpRing".into());
        lo.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
            "i:Food",
            mi2_data::profile::DepletionMode::Deplete,
        ));
        let adv = evaluate_thieving_advisory(&catalog, &profile, &lo, &recipe, 1.0);
        assert_eq!(adv.max_hitpoints, 750.0, "Group B on MelvorBase:Character");
        assert!(
            !adv.lethal_oneshot_warning,
            "damage 188 == safe_max_hit 188"
        );
        assert_eq!(adv.levels_needed_for_100, 2, "Lv 12 * 1.25 = 15");
        assert!(adv.suggestions.iter().any(|s| s.id == "dist:Town"));
        assert!(!adv.suggestions.iter().any(|s| s.id == "dist:Other"));

        // Zero stock on Deplete food triggers lethal warning.
        profile.owned_pool.set_consumable_quantity("i:Food", 0);
        let adv_empty = evaluate_thieving_advisory(&catalog, &profile, &lo, &recipe, 1.0);
        assert!(adv_empty.lethal_oneshot_warning);
    }

    #[test]
    fn archivist_stealth_deficit_and_perception_reduction_suggestions() {
        let mut catalog = GameCatalog::default();
        catalog.thieving_locations.insert(
            "loc:Athenaeum".into(),
            ThievingLocation {
                id: "loc:Athenaeum".into(),
                display_name: "Ivory Athenaeum".into(),
                icon: String::new(),
                available_distractions: vec!["dist:Noise".into()],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.thieving_distractions.insert(
            "dist:Noise".into(),
            ThievingDistraction {
                id: "dist:Noise".into(),
                display_name: "Library Distraction".into(),
                bonuses: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ThievingAction".into(),
                        name: "PercentPerception".into(),
                    },
                    value: -0.05,
                    local_context: Some(
                        serde_json::json!({ "Category": "Placeholder:Placeholder" }),
                    ),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                requirements: vec![],
                linked_shop_purchase: None,
            },
        );
        catalog.items.insert(
            "i:Shoes".into(),
            Item {
                id: "i:Shoes".into(),
                display_name: "Commoner Shoes".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 0,
                },
                capabilities: mi2_data::ItemCapabilities {
                    toolbelt: Some(mi2_data::ToolbeltCapability {
                        fits_in_slot: "MelvorBase:ThievingBoots".into(),
                        requirements: vec![],
                        bonuses: Some(ModifierBundle {
                            component: vec![ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:ThievingAction".into(),
                                    name: "FlatPerception".into(),
                                },
                                value: -35.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            }],
                            ..Default::default()
                        }),
                        can_equip_quantity: false,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let archivist = ThievingRecipe {
            id: "MelvorBase:Archivist".into(),
            display_name: "Archivist".into(),
            icon: String::new(),
            category: "loc:Athenaeum".into(),
            recipe_type: Some("MelvorBase:NPC".into()),
            base_experience: 48.0,
            base_interval: 3000.0,
            stages: 1,
            perception: 550.0,
            damage: 140,
            base_currency_loot_chance: 1.0,
            currency_reward: None,
            base_common_loot_chance: 0.7,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.01,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        };
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Thieving", 129);
        profile.owned_pool.mark_owned("i:Shoes");
        let adv = evaluate_thieving_advisory(
            &catalog,
            &profile,
            &SkillLoadout::default(),
            &archivist,
            0.85,
        );
        assert_eq!(adv.stealth, 129.0);
        assert_eq!(adv.perception, 550.0);
        assert!((adv.success_chance - 229.0 / 650.0).abs() < 1e-9);
        assert_eq!(adv.stealth_needed_for_threshold, 324);
        assert_eq!(adv.stealth_needed_for_100, 421);
        let shoes = adv
            .suggestions
            .iter()
            .find(|s| s.id == "i:Shoes")
            .expect("Commoner Shoes suggestion");
        assert_eq!(shoes.estimated_stealth_gain, 35.0);
        let dist = adv
            .suggestions
            .iter()
            .find(|s| s.id == "dist:Noise")
            .expect("Distraction suggestion");
        assert!(
            (dist.estimated_stealth_gain - 28.0).abs() < 1e-9,
            "floor(550*0.95)=522 -> gain 28, got {}",
            dist.estimated_stealth_gain
        );
    }
}
