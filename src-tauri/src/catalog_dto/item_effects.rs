//! Compact display lines keep the raw attack and modifier trees out of the IPC response.
use std::collections::BTreeMap;

use mi2_data::{
    AttackChance, CombatEffectDef, ComponentModifier, GameCatalog, GlobalModifier, ModifierBundle,
    TypedData,
};
use serde_json::Value;

fn label(id: &str) -> String {
    let mut out = String::new();
    let mut lower = false;
    for c in id.rsplit(':').next().unwrap_or(id).chars() {
        if lower && c.is_uppercase() {
            out.push(' ');
        }
        out.push(c);
        lower = c.is_lowercase();
    }
    out
}

fn percent(n: f64) -> String {
    format!("{}%", (n * 100_000.).round() / 1000.)
}

fn context(data: &Value) -> String {
    let mut parts = Vec::new();
    let component = &data["Component"];
    if let Some(entity) = component["Entity"]
        .as_str()
        .filter(|id| !id.starts_with("Placeholder:"))
    {
        parts.push(label(entity));
        if let Some(role @ ("Enemy" | "Player")) = component["Component"].as_str() {
            parts.push(role.into());
        }
    }
    for (key, value) in data.as_object().into_iter().flatten() {
        match (key.as_str(), value) {
            ("Chance" | "IsOr" | "Component" | "Conditions", _) => (),
            ("DamageType", Value::String(id)) => parts.push(format!("{} damage", label(id))),
            ("CombatStat" | "CombatLevel", Value::String(_)) => (),
            (_, Value::String(id)) => parts.push(format!("{}: {}", label(key), label(id))),
            (_, Value::Number(n)) => parts.push(format!("{} {n}", label(key))),
            (_, Value::Bool(true)) => parts.push(label(key)),
            _ => (),
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

fn scaling_suffix(scaling: &TypedData) -> String {
    if scaling.kind == "MelvorBase:Level" {
        if let Some(id) = scaling.data["Experience"]["Entity"]
            .as_str()
            .or_else(|| scaling.data["Experience"].as_str())
            .or_else(|| scaling.data["Skill"].as_str())
        {
            return format!(" per {} level", label(id));
        }
        return " per level".into();
    }
    format!(" per {}{}", label(&scaling.kind), context(&scaling.data))
}

fn global_modifier(m: &GlobalModifier) -> String {
    let name = m.stat_group.as_str();
    let title = match name {
        "GlobalPercentXpGained" | "GlobalFlatXpGained" => "global XP gained".into(),
        "GlobalPercentActionInterval" | "GlobalFlatActionInterval" => {
            "global action interval".into()
        }
        "GlobalFlatAutoEatThreshold" => "Auto-Eat threshold".into(),
        "GlobalFlatAutoEatLimit" => "Auto-Eat HP limit".into(),
        "GlobalFlatAutoEatEfficiency" => "Auto-Eat efficiency".into(),
        _ => {
            let stripped = name.trim_start_matches("Global");
            format!(
                "global {}",
                label(
                    stripped
                        .trim_start_matches("Percent")
                        .trim_start_matches("Flat")
                )
            )
        }
    };
    let sign = if m.value > 0. { "+" } else { "" };
    let amount = if name.contains("Percent")
        || matches!(
            name,
            "GlobalFlatAutoEatThreshold" | "GlobalFlatAutoEatLimit" | "GlobalFlatAutoEatEfficiency"
        ) {
        percent(m.value)
    } else if name.ends_with("Interval") {
        format!("{}s", m.value / 1000.)
    } else {
        m.value.to_string()
    };
    let mut line = format!("{sign}{amount} {title}");
    if let Some(scaling) = &m.scaling {
        line.push_str(&scaling_suffix(scaling));
    }
    if let Some(cond) = &m.condition {
        line.push_str(&format!(" if {}{}", label(&cond.kind), context(&cond.data)));
    }
    line
}

fn modifier(c: &GameCatalog, m: &ComponentModifier) -> String {
    let name = m.stat.name.as_str();
    let local = m.local_context.as_ref().unwrap_or(&Value::Null);
    let mut line = if name == "DisableLifesteal" && m.value > 0. {
        format!("Lifesteal Disabled{}", context(local))
    } else {
        let stat = local["CombatStat"]
            .as_str()
            .and_then(|id| c.combat_stats.get(id));
        let title = match name {
            "MinHitBasedOnMaxHit" => "of max hit added to minimum hit".into(),
            "PercentXPGained" => "XP gained".into(),
            "JunkToGP" => "of junk sale price in GP".into(),
            "FlatCombatStatValue" | "PercentCombatStatValue" => local["CombatStat"]
                .as_str()
                .map(label)
                .unwrap_or_else(|| "Combat stat".into()),
            "FlatCombatLevel" => local["CombatLevel"]
                .as_str()
                .map(|id| format!("{} level", label(id)))
                .unwrap_or_else(|| "Combat level".into()),
            _ => label(
                name.trim_start_matches("Percent")
                    .trim_start_matches("Flat"),
            ),
        };
        let sign = if m.value > 0. { "+" } else { "" };
        let amount = if name.starts_with("Percent")
            || name.starts_with("Increased")
            || matches!(
                name,
                "MinHitBasedOnMaxHit"
                    | "EffectLifesteal"
                    | "FlatAutoEatThreshold"
                    | "FlatAutoEatLimit"
                    | "FlatAutoEatEfficiency"
                    | "FlatCriticalHitMultiplier"
                    | "FlatHappiness"
                    | "FlatMinimumProspecting"
                    | "JunkToGP"
            )
            || stat.is_some_and(|s| s.is_percent)
        {
            percent(m.value)
        } else if name.ends_with("Chance") {
            format!(
                "{} percentage points to",
                percent(m.value).trim_end_matches('%')
            )
        } else if name.ends_with("Interval") {
            format!("{}s", m.value / 1000.)
        } else {
            m.value.to_string()
        };
        format!("{sign}{amount} {title}{}", context(local))
    };
    if let Some(scaling) = &m.scaling {
        line.push_str(&scaling_suffix(scaling));
    }
    if let Some(cond) = &m.condition {
        line.push_str(&format!(" if {}{}", label(&cond.kind), context(&cond.data)));
    }
    line
}

fn formula(v: &Value) -> Option<String> {
    let f = &v["Formula"];
    if let Some(n) = f["Data"]["Damage"].as_f64() {
        return Some(format!("{n} HP"));
    }
    Some(format!(
        "{} of {} {}",
        percent(f["Data"]["Percent"].as_f64()?),
        v["Character"].as_str().unwrap_or(""),
        label(f["Type"].as_str()?)
    ))
}

fn effect_table<'a>(
    c: &'a GameCatalog,
    effect_type: &str,
) -> Option<&'a BTreeMap<String, CombatEffectDef>> {
    match effect_type.rsplit(':').next().unwrap_or_default() {
        "Stun" => Some(&c.stun_effects),
        "DamageOverTime" => Some(&c.damage_over_time_effects),
        "Bleed" => Some(&c.bleed_effects),
        "EndOfTurnDamage" => Some(&c.end_of_turn_damage_effects),
        "EndOfTurnHealing" => Some(&c.end_of_turn_healing_effects),
        "TurnCounting" => Some(&c.turn_counting_effects),
        "AttackCharging" => Some(&c.attack_charging_effects),
        "AttackCounting" => Some(&c.attack_counting_effects),
        "Stacking" => Some(&c.stacking_effects),
        "RandomMagnitude" => Some(&c.random_magnitude_effects),
        _ => None,
    }
}

fn removal_effect_summary(c: &GameCatalog, rem: &Value) -> Option<String> {
    let data = &rem["Data"];
    let id = data["Effect"].as_str().filter(|s| !s.is_empty())?;
    let def = rem["Type"]
        .as_str()
        .and_then(|t| effect_table(c, t))
        .and_then(|table| table.get(id));
    let name = def.map_or_else(|| label(id), |d| d.display_name.clone());
    let config = &data["Configuration"];
    if let Some(turns) = config["Turns"]
        .as_i64()
        .or_else(|| def.and_then(|d| d.default_turns))
    {
        Some(format!(
            "{name} ({turns} turn{})",
            if turns == 1 { "" } else { "s" }
        ))
    } else if let Some(attacks) = config["Attacks"]
        .as_i64()
        .or_else(|| def.and_then(|d| d.default_attacks))
    {
        Some(format!(
            "{name} ({attacks} attack{})",
            if attacks == 1 { "" } else { "s" }
        ))
    } else {
        Some(name)
    }
}

fn proc_line(c: &GameCatalog, v: &Value, when: &str, chance: f64) -> String {
    let data = &v["Effect"]["Data"];
    let id = data["Effect"].as_str().unwrap_or_default();
    // IDs can be shared between effect families (e.g. Bleed).
    let Some(table) = v["Effect"]["Type"]
        .as_str()
        .and_then(|t| effect_table(c, t))
    else {
        return format!(
            "{when} · {} {} → {}",
            percent(chance),
            label(id),
            v["AppliesTo"].as_str().unwrap_or("Target")
        );
    };
    let def = table.get(id);
    let name = def.map_or_else(|| label(id), |d| d.display_name.clone());
    let target = v["AppliesTo"].as_str().unwrap_or("Target");
    let mut details = vec![format!("{when} · {} {name} → {target}", percent(chance))];
    let config = &data["Configuration"];
    if let Some(turns) = config["Turns"]
        .as_i64()
        .or_else(|| def.and_then(|d| d.default_turns))
    {
        details.push(format!("{turns} turn{}", if turns == 1 { "" } else { "s" }));
    }
    if let Some(d) = def {
        if let (Some(min), Some(max)) = (d.default_min_stacks, d.default_max_stacks) {
            details.push(format!("{min}–{max} stacks"));
        }
        let stacks = config["StacksToAdd"].as_i64().or(d.default_stacks_to_add);
        if let Some(max) = d.max_stacks.filter(|n| *n > 1) {
            let n = stacks.unwrap_or(1);
            details.push(format!(
                "+{n} stack{} (max {max})",
                if n == 1 { "" } else { "s" }
            ));
        }
        if let Some(n) = d.default_attacks {
            details.push(format!("{n} attacks"));
        }
        if let Some(n) = d.stacks_required {
            details.push(format!("{n} stacks required"));
        }
        for m in &d.modifiers {
            let suffix = if d.max_stacks.unwrap_or(1) > 1 || d.default_max_stacks.is_some() {
                " per stack"
            } else {
                ""
            };
            details.push(format!("{}{suffix}", modifier(c, m)));
        }
        if let (Some(n), Some(ms)) = (d.proc_count, d.proc_interval) {
            let damage = d.damage_per_proc.as_ref().and_then(formula).or_else(|| {
                d.percent_damage_dealt_per_proc
                    .map(|p| format!("{} of damage dealt", percent(p)))
            });
            if let Some(damage) = damage {
                details.push(format!("{n} × {damage} every {}s", ms / 1000.));
            }
        }
        for (kind, f) in [
            ("heal", &d.healing_per_turn),
            ("damage", &d.damage_per_turn),
        ] {
            if let Some(value) = f.as_ref().and_then(formula) {
                details.push(format!("{kind} {value} per turn"));
            }
        }
        if let Some(rem) = &d.removal_effect
            && let Some(rem_summary) = removal_effect_summary(c, rem)
        {
            details.push(format!("then {rem_summary}"));
        }
    }
    details.join(", ")
}

pub(super) fn effects(
    c: &GameCatalog,
    bonuses: Option<&ModifierBundle>,
    consumes: &[TypedData],
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(b) = bonuses {
        lines.extend(b.global.iter().map(global_modifier));
        lines.extend(b.component.iter().map(|m| modifier(c, m)));
        for p in &b.combat_effect {
            let v = &p["Modifier"];
            let t = &v["Trigger"];
            let when = label(
                t["Data"]["Type"]
                    .as_str()
                    .or(t["Type"].as_str())
                    .unwrap_or("Trigger"),
            );
            let mut line = proc_line(c, v, &when, p["Chance"].as_f64().unwrap_or(1.));
            if let Some(kind) = p["Scaling"]["Type"].as_str() {
                let td = TypedData {
                    kind: kind.into(),
                    data: p["Scaling"]["Data"].clone(),
                };
                line.push_str(&scaling_suffix(&td));
            }
            if let Some(kind) = p["Condition"]["Type"].as_str() {
                line.push_str(&format!(
                    " if {}{}",
                    label(kind),
                    context(&p["Condition"]["Data"])
                ));
            }
            lines.push(line);
        }
    }
    for e in consumes {
        let chance = e.data["Chance"]
            .as_f64()
            .map(|p| format!("{} chance to spend", percent(p)))
            .unwrap_or_else(|| "Spend".into());
        let event = match e.kind.as_str() {
            "MelvorBase:CharacterAttacked" => "attacking".into(),
            "MelvorBase:CharacterDefended" => "defending".into(),
            _ => label(&e.kind),
        };
        let mut line = format!("{chance} 1 charge on {event}{}", context(&e.data));
        for (i, cond) in e.data["Conditions"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let join = if i == 0 {
                "if"
            } else if cond["Data"]["IsOr"] == true {
                "or"
            } else {
                "and"
            };
            line.push_str(&format!(
                " {join} {}{}",
                label(cond["Type"].as_str().unwrap_or_default()),
                context(&cond["Data"])
            ));
        }
        lines.push(line);
    }
    lines
}

pub(super) fn attack(c: &GameCatalog, a: &AttackChance) -> String {
    let chance = percent(a.chance);
    let Some(def) = c.attacks.get(&a.attack_id) else {
        return format!("{chance} · {}", label(&a.attack_id));
    };
    let mut lines = vec![format!("{chance} · {}", def.display_name)];
    if !def.is_avoidable {
        lines.push("Unavoidable".into());
    }
    if let Some(id) = &def.damage_type {
        lines.push(format!("{} damage", label(id)));
    }
    for h in &def.hits {
        let count = h["Count"].as_u64().unwrap_or(1);
        let damage = h["Damage"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(formula)
            .collect::<Vec<_>>()
            .join(" + ");
        let mut hit = format!("{count} × {damage}");
        if let Some(ms) = h["Interval"].as_f64().filter(|n| *n > 0.) {
            hit.push_str(&format!(" ({}s interval)", ms / 1000.));
        }
        lines.push(hit);
    }
    for (when, procs) in [
        ("Before hit", &def.pre_hit_effects),
        ("On hit", &def.on_hit_effects),
    ] {
        lines.extend(
            procs
                .iter()
                .map(|v| proc_line(c, v, when, v["Chance"].as_f64().unwrap_or(1.))),
        );
    }
    lines.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn distinguishes_intervals_rates_and_relative_bonuses() {
        let catalog = GameCatalog::default();
        let line = |name: &str, value: f64| {
            modifier(
                &catalog,
                &ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:MiningAction".into(),
                        name: name.into(),
                    },
                    value,
                    local_context: Some(
                        json!({"Component":{"Entity":"MelvorBase:Mining"},"Category":"MelvorBase:Ore"}),
                    ),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            )
        };
        assert_eq!(
            line("FlatInterval", -500.),
            "-0.5s Interval (Mining, Category: Ore)"
        );
        assert_eq!(
            line("DoublingChance", 0.02),
            "+2 percentage points to Doubling Chance (Mining, Category: Ore)"
        );
        assert_eq!(
            line("PercentIncreaseRockBreakChance", 0.08),
            "+8% Increase Rock Break Chance (Mining, Category: Ore)"
        );
    }

    #[test]
    fn formats_global_modifiers_and_component_scaling() {
        let catalog = GameCatalog::default();
        let bundle = ModifierBundle {
            global: vec![
                GlobalModifier {
                    stat_group: "GlobalPercentXpGained".into(),
                    value: 0.05,
                    condition: None,
                    scaling: None,
                },
                GlobalModifier {
                    stat_group: "GlobalFlatActionInterval".into(),
                    value: -250.,
                    condition: None,
                    scaling: None,
                },
                GlobalModifier {
                    stat_group: "GlobalFlatAutoEatThreshold".into(),
                    value: 0.1,
                    condition: None,
                    scaling: None,
                },
                GlobalModifier {
                    stat_group: "GlobalFlatAutoEatLimit".into(),
                    value: 0.2,
                    condition: Some(TypedData {
                        kind: "MelvorBase:InCombat".into(),
                        data: json!({}),
                    }),
                    scaling: None,
                },
                GlobalModifier {
                    stat_group: "GlobalFlatAutoEatEfficiency".into(),
                    value: 0.15,
                    condition: None,
                    scaling: Some(TypedData {
                        kind: "MelvorBase:Level".into(),
                        data: json!({"Experience": {"Entity": "MelvorBase:Cooking", "Component": "Experience"}}),
                    }),
                },
            ],
            component: vec![
                ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:MiningAction".into(),
                        name: "FlatXPGained".into(),
                    },
                    value: 2.,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: Some(TypedData {
                        kind: "MelvorBase:Level".into(),
                        data: json!({"Experience": {"Entity": "MelvorBase:Mining", "Component": "Experience"}}),
                    }),
                },
                ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:CombatAction".into(),
                        name: "FlatDamage".into(),
                    },
                    value: 1.,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: Some(TypedData {
                        kind: "MelvorBase:Level".into(),
                        data: json!({"Skill": "MelvorBase:Strength"}),
                    }),
                },
                ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:AutoEat".into(),
                        name: "FlatAutoEatThreshold".into(),
                    },
                    value: 0.1,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:AutoEat".into(),
                        name: "FlatAutoEatLimit".into(),
                    },
                    value: 0.2,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            combat_effect: vec![],
        };
        assert_eq!(
            effects(&catalog, Some(&bundle), &[]),
            vec![
                "+5% global XP gained",
                "-0.25s global action interval",
                "+10% Auto-Eat threshold",
                "+20% Auto-Eat HP limit if In Combat",
                "+15% Auto-Eat efficiency per Cooking level",
                "+2 XPGained per Mining level",
                "+1 Damage per Strength level",
                "+10% Auto Eat Threshold",
                "+20% Auto Eat Limit",
            ]
        );
    }

    #[test]
    fn consumption_preserves_actor_and_alternatives() {
        let event = TypedData {
            kind: "MelvorBase:CharacterDefended".into(),
            data: json!({
                "Chance":0.25,"WasHit":true,"Conditions":[
                    {"Type":"CharacterUsingCombatStyle","Data":{"Component":{"Entity":"Combat","Component":"Enemy"},"Style":"Magic"}},
                    {"Type":"PrayerActive","Data":{"IsOr":true}}
                ]
            }),
        };
        assert_eq!(
            effects(&GameCatalog::default(), None, &[event]),
            [
                "25% chance to spend 1 charge on defending (Was Hit) if Character Using Combat Style (Combat, Enemy, Style: Magic) or Prayer Active"
            ]
        );
    }

    #[test]
    fn formats_disable_lifesteal_boolean_and_removal_effect() {
        let mut catalog = GameCatalog::default();
        let disable_line = modifier(
            &catalog,
            &ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:Character".into(),
                    name: "DisableLifesteal".into(),
                },
                value: 1.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            },
        );
        assert_eq!(disable_line, "Lifesteal Disabled");

        let disable_scoped = modifier(
            &catalog,
            &ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:Character".into(),
                    name: "DisableLifesteal".into(),
                },
                value: 1.0,
                local_context: Some(
                    json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}}),
                ),
                from_context: None,
                condition: None,
                scaling: None,
            },
        );
        assert_eq!(disable_scoped, "Lifesteal Disabled (Combat, Player)");

        catalog.turn_counting_effects.insert(
            "MelvorBase:StunImmunity".to_string(),
            CombatEffectDef {
                id: "MelvorBase:StunImmunity".to_string(),
                display_name: "Stun Immunity".to_string(),
                icon: String::new(),
                is_positive: true,
                modifiers: Default::default(),
                default_turns: Some(2),
                default_attacks: None,
                removal_effect: None,
                proc_interval: None,
                proc_count: None,
                damage_per_proc: None,
                percent_damage_dealt_per_proc: None,
                damage_per_turn: None,
                healing_per_turn: None,
                max_stacks: None,
                default_stacks_to_add: None,
                stacks_required: None,
                remove_on_miss: None,
                should_interrupt_turn: None,
                default_min_stacks: None,
                default_max_stacks: None,
            },
        );
        catalog.stun_effects.insert(
            "MelvorBase:Stun".to_string(),
            CombatEffectDef {
                id: "MelvorBase:Stun".to_string(),
                display_name: "Stun".to_string(),
                icon: String::new(),
                is_positive: false,
                modifiers: Default::default(),
                default_turns: Some(1),
                default_attacks: None,
                removal_effect: Some(json!({
                    "Type": "MelvorBase:TurnCounting",
                    "Data": {
                        "Effect": "MelvorBase:StunImmunity",
                        "Configuration": { "Turns": 2 }
                    }
                })),
                proc_interval: None,
                proc_count: None,
                damage_per_proc: None,
                percent_damage_dealt_per_proc: None,
                damage_per_turn: None,
                healing_per_turn: None,
                max_stacks: None,
                default_stacks_to_add: None,
                stacks_required: None,
                remove_on_miss: None,
                should_interrupt_turn: None,
                default_min_stacks: None,
                default_max_stacks: None,
            },
        );

        let proc = json!({
            "Effect": {
                "Type": "MelvorBase:Stun",
                "Data": {
                    "Effect": "MelvorBase:Stun",
                    "Configuration": { "Turns": 1 }
                }
            },
            "AppliesTo": "Target"
        });
        assert_eq!(
            proc_line(&catalog, &proc, "On hit", 0.25),
            "On hit · 25% Stun → Target, 1 turn, then Stun Immunity (2 turns)"
        );
    }

    #[test]
    #[ignore = "set MI2_ITEM_CATALOG to extracted MelvorBase.json"]
    fn installed_item_summary() {
        let input = std::fs::read_to_string(std::env::var("MI2_ITEM_CATALOG").unwrap()).unwrap();
        let catalog = mi2_data::load_catalog_from_str(&input, "", Default::default()).unwrap();
        let mut dto = super::super::build_catalog_index(&catalog, None);
        let bytes = serde_json::to_vec(&dto).unwrap().len();
        let mut counts = [0; 3];
        for item in &mut dto.items {
            for (count, lines) in counts.iter_mut().zip([
                &mut item.equipment_effects,
                &mut item.toolbelt_effects,
                &mut item.special_attacks,
            ]) {
                *count += lines.len();
                lines.clear();
            }
        }
        let baseline = serde_json::to_vec(&dto).unwrap().len();
        eprintln!(
            "{} items, {counts:?} lines, {baseline} -> {bytes} bytes",
            dto.items.len()
        );
        assert!(counts.iter().all(|n| *n > 0));
        assert!(bytes - baseline < 200_000);
        let attack_line = attack(
            &catalog,
            &AttackChance {
                attack_id: "MelvorBase:ToxicRazors".into(),
                chance: 0.1,
            },
        );
        assert!(
            attack_line
                .contains("10% · Toxic Razors · 2 × 70% of Attacker Normal Damage (0.3s interval)"),
            "{attack_line}"
        );
        assert!(
            attack_line.contains("30% Poison → Target")
                && attack_line.contains("10 × 4% of Source Max Hit every 2s"),
            "{attack_line}"
        );
    }
}
