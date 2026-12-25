//! Hands-free read-only audit of every live modifier StatKey, ConsumesOn trigger,
//! scaling rule, condition type, and combat effect kind in the installed MelvorBase catalog.
//! Cross-checks against `mi2-data` whitelists and scans `crates/mi2-sim/src/` for references
//! so parsed-but-unhandled mechanics surface automatically without reading files by hand.

#[path = "support/real_catalog.rs"]
mod real_catalog;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mi2_data::ModifierBundle;
use mi2_data::raw::{is_known_component_stat, is_known_global_stat_group};

fn collect_rust_sources(dir: &Path, out: &mut String) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_sources(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            out.push_str(&text);
            out.push('\n');
        }
    }
}

fn record_component(
    c: &mi2_data::ComponentModifier,
    component_stats: &mut BTreeMap<(String, String), usize>,
    condition_kinds: &mut BTreeMap<String, usize>,
    scaling_kinds: &mut BTreeMap<String, usize>,
) {
    *component_stats
        .entry((c.stat.stats_type.clone(), c.stat.name.clone()))
        .or_default() += 1;
    if let Some(cond) = &c.condition {
        *condition_kinds.entry(cond.kind.clone()).or_default() += 1;
    }
    if let Some(sc) = &c.scaling {
        *scaling_kinds.entry(sc.kind.clone()).or_default() += 1;
    }
}

fn record_bundle(
    b: &ModifierBundle,
    global_groups: &mut BTreeMap<String, usize>,
    component_stats: &mut BTreeMap<(String, String), usize>,
    condition_kinds: &mut BTreeMap<String, usize>,
    scaling_kinds: &mut BTreeMap<String, usize>,
) {
    for g in &b.global {
        *global_groups.entry(g.stat_group.clone()).or_default() += 1;
        if let Some(cond) = &g.condition {
            *condition_kinds.entry(cond.kind.clone()).or_default() += 1;
        }
        if let Some(sc) = &g.scaling {
            *scaling_kinds.entry(sc.kind.clone()).or_default() += 1;
        }
    }
    for c in &b.component {
        record_component(c, component_stats, condition_kinds, scaling_kinds);
    }
}

#[test]
fn live_catalog_feature_and_modifier_audit() {
    let Some(catalog) = real_catalog::real_catalog() else {
        eprintln!("Skipping catalog_feature_audit (Melvor Idle 2 install not detected)");
        return;
    };

    assert!(
        catalog.unmodeled_schema_warnings.is_empty(),
        "Unmodeled schema warnings in live catalog: {:?}",
        catalog.unmodeled_schema_warnings
    );

    let mut global_groups: BTreeMap<String, usize> = BTreeMap::new();
    let mut component_stats: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut consumes_on: BTreeMap<String, usize> = BTreeMap::new();
    let mut scaling_kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut condition_kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut effect_kinds: BTreeMap<String, usize> = BTreeMap::new();

    for item in catalog.items.values() {
        if let Some(eq) = &item.capabilities.equipment {
            if let Some(b) = &eq.bonuses {
                record_bundle(
                    b,
                    &mut global_groups,
                    &mut component_stats,
                    &mut condition_kinds,
                    &mut scaling_kinds,
                );
            }
            for tr in &eq.consumes_on {
                *consumes_on.entry(tr.kind.clone()).or_default() += 1;
            }
        }
        if let Some(tb) = &item.capabilities.toolbelt {
            if let Some(b) = &tb.bonuses {
                record_bundle(
                    b,
                    &mut global_groups,
                    &mut component_stats,
                    &mut condition_kinds,
                    &mut scaling_kinds,
                );
            }
            for tr in &tb.consumes_on {
                *consumes_on.entry(tr.kind.clone()).or_default() += 1;
            }
        }
        if let Some(food) = &item.capabilities.food
            && let Some(b) = &food.bonuses
        {
            record_bundle(
                b,
                &mut global_groups,
                &mut component_stats,
                &mut condition_kinds,
                &mut scaling_kinds,
            );
        }
        if let Some(trap) = &item.capabilities.hunting_trap {
            for c in &trap.trap_bonuses {
                record_component(
                    c,
                    &mut component_stats,
                    &mut condition_kinds,
                    &mut scaling_kinds,
                );
            }
            for c in &trap.fail_bonuses {
                record_component(
                    c,
                    &mut component_stats,
                    &mut condition_kinds,
                    &mut scaling_kinds,
                );
            }
        }
    }
    for sp in catalog.shop_purchases.values() {
        if let Some(b) = &sp.provides.bonuses {
            record_bundle(
                b,
                &mut global_groups,
                &mut component_stats,
                &mut condition_kinds,
                &mut scaling_kinds,
            );
        }
    }
    for mb in catalog.mastery_guild_bonuses.values() {
        if let Some(b) = &mb.rewards.bonuses {
            record_bundle(
                b,
                &mut global_groups,
                &mut component_stats,
                &mut condition_kinds,
                &mut scaling_kinds,
            );
        }
    }
    for node in catalog.astrology_nodes.values() {
        if let Some(b) = &node.bonuses {
            record_bundle(
                b,
                &mut global_groups,
                &mut component_stats,
                &mut condition_kinds,
                &mut scaling_kinds,
            );
        }
    }
    for ev in catalog.rare_bonuses_events.values() {
        if let Some(b) = &ev.bonuses {
            record_bundle(
                b,
                &mut global_groups,
                &mut component_stats,
                &mut condition_kinds,
                &mut scaling_kinds,
            );
        }
        for tr in &ev.consumes_on {
            *consumes_on.entry(tr.kind.clone()).or_default() += 1;
        }
    }
    let effect_maps: &[(&str, &BTreeMap<String, mi2_data::CombatEffectDef>)] = &[
        ("Stun", &catalog.stun_effects),
        ("DamageOverTime", &catalog.damage_over_time_effects),
        ("Bleed", &catalog.bleed_effects),
        ("EndOfTurnDamage", &catalog.end_of_turn_damage_effects),
        ("EndOfTurnHealing", &catalog.end_of_turn_healing_effects),
        ("TurnCounting", &catalog.turn_counting_effects),
        ("AttackCharging", &catalog.attack_charging_effects),
        ("AttackCounting", &catalog.attack_counting_effects),
        ("Stacking", &catalog.stacking_effects),
        ("RandomMagnitude", &catalog.random_magnitude_effects),
    ];
    for &(kind, map) in effect_maps {
        for fx in map.values() {
            *effect_kinds.entry(kind.to_string()).or_default() += 1;
            for c in &fx.modifiers {
                record_component(
                    c,
                    &mut component_stats,
                    &mut condition_kinds,
                    &mut scaling_kinds,
                );
            }
        }
    }
    for og in catalog.overgrowth_effects.values() {
        *effect_kinds.entry("Overgrowth".to_string()).or_default() += 1;
        for c in &og.bonuses {
            record_component(
                c,
                &mut component_stats,
                &mut condition_kinds,
                &mut scaling_kinds,
            );
        }
    }

    let mut unknown_globals = Vec::new();
    for g in global_groups.keys() {
        if !is_known_global_stat_group(g) {
            unknown_globals.push(g.clone());
        }
    }
    let mut unknown_components = Vec::new();
    for (st, name) in component_stats.keys() {
        if !is_known_component_stat(st, name) {
            unknown_components.push(format!("{st}::{name}"));
        }
    }

    let sim_src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sim_src = String::new();
    collect_rust_sources(&sim_src_dir, &mut sim_src);

    let unreferenced_component_names: BTreeSet<String> = component_stats
        .keys()
        .filter(|(_, name)| !sim_src.contains(name.as_str()))
        .map(|(st, name)| format!("{st}::{name}"))
        .collect();
    let unreferenced_globals: BTreeSet<String> = global_groups
        .keys()
        .filter(|g| {
            let short = g.rsplit(':').next().unwrap_or(g.as_str());
            !sim_src.contains(short)
        })
        .cloned()
        .collect();
    let unreferenced_triggers: BTreeSet<String> = consumes_on
        .keys()
        .filter(|t| !sim_src.contains(t.as_str()))
        .cloned()
        .collect();
    let unreferenced_conditions: BTreeSet<String> = condition_kinds
        .keys()
        .filter(|c| {
            let short = c.rsplit(':').next().unwrap_or(c.as_str());
            !sim_src.contains(short)
        })
        .cloned()
        .collect();
    let unreferenced_scalings: BTreeSet<String> = scaling_kinds
        .keys()
        .filter(|s| {
            let short = s.rsplit(':').next().unwrap_or(s.as_str());
            !sim_src.contains(short)
        })
        .cloned()
        .collect();
    let unreferenced_effects: BTreeSet<String> = effect_kinds
        .keys()
        .filter(|e| {
            let short = e.rsplit(':').next().unwrap_or(e.as_str());
            !sim_src.contains(short)
        })
        .cloned()
        .collect();

    eprintln!("=== Live Catalog Feature & Modifier Audit ===");
    eprintln!("Global stat groups: {} distinct", global_groups.len());
    eprintln!("Component stats:    {} distinct", component_stats.len());
    eprintln!("ConsumesOn triggers:{} distinct", consumes_on.len());
    eprintln!("Condition kinds:    {} distinct", condition_kinds.len());
    eprintln!("Scaling kinds:      {} distinct", scaling_kinds.len());
    eprintln!("Combat effect kinds:{} distinct", effect_kinds.len());

    if !unreferenced_globals.is_empty() {
        eprintln!("Unreferenced global groups in mi2-sim/src: {unreferenced_globals:?}");
    }
    if !unreferenced_component_names.is_empty() {
        eprintln!(
            "Unreferenced component stats in mi2-sim/src ({}):",
            unreferenced_component_names.len()
        );
        for s in &unreferenced_component_names {
            eprintln!("  - {s}");
        }
    }
    if !unreferenced_triggers.is_empty() {
        eprintln!("Unreferenced ConsumesOn triggers in mi2-sim/src: {unreferenced_triggers:?}");
    }
    if !unreferenced_conditions.is_empty() {
        eprintln!("Unreferenced condition kinds in mi2-sim/src: {unreferenced_conditions:?}");
    }
    if !unreferenced_scalings.is_empty() {
        eprintln!("Unreferenced scaling kinds in mi2-sim/src: {unreferenced_scalings:?}");
    }
    if !unreferenced_effects.is_empty() {
        eprintln!("Unreferenced combat effect kinds in mi2-sim/src: {unreferenced_effects:?}");
    }

    assert!(
        unknown_globals.is_empty(),
        "Unknown global stat groups in live catalog: {unknown_globals:?}"
    );
    assert!(
        unknown_components.is_empty(),
        "Unknown component stats in live catalog: {unknown_components:?}"
    );

    const ALLOWED_UNREFERENCED_COMPONENT_STATS: &[&str] = &[
        // Bank slot count does not affect simulation rates or item math.
        "MelvorBase:BankInventory::FlatMaxStacks",
        // Verified via tools/inspect-dll: Melvor 2's own ActiveRanchingAnimal.UpdateHunger()
        // passes Recipe.Eats instead of Stats.Eats, matching passive.rs and passive_audit.rs.
        "MelvorBase:RanchingAction::PercentEatsQuantity",
    ];
    const ALLOWED_UNREFERENCED_TRIGGERS: &[&str] = &[
        // Implemented via RARE_EVENT_TIMER_TICKS timer in skills/mod.rs and combat/tick.rs.
        "MelvorBase:RareEventTimerFired",
    ];

    let unexpected_components: Vec<&String> = unreferenced_component_names
        .iter()
        .filter(|s| !ALLOWED_UNREFERENCED_COMPONENT_STATS.contains(&s.as_str()))
        .collect();
    let unexpected_triggers: Vec<&String> = unreferenced_triggers
        .iter()
        .filter(|s| !ALLOWED_UNREFERENCED_TRIGGERS.contains(&s.as_str()))
        .collect();

    assert!(
        unreferenced_globals.is_empty(),
        "Unreferenced global stat groups in mi2-sim/src: {unreferenced_globals:?}"
    );
    assert!(
        unexpected_components.is_empty(),
        "Unreferenced non-allowlisted component stats in mi2-sim/src: {unexpected_components:?}"
    );
    assert!(
        unexpected_triggers.is_empty(),
        "Unreferenced non-allowlisted ConsumesOn triggers in mi2-sim/src: {unexpected_triggers:?}"
    );
    assert!(
        unreferenced_conditions.is_empty(),
        "Unreferenced condition kinds in mi2-sim/src: {unreferenced_conditions:?}"
    );
    assert!(
        unreferenced_scalings.is_empty(),
        "Unreferenced scaling kinds in mi2-sim/src: {unreferenced_scalings:?}"
    );
    assert!(
        unreferenced_effects.is_empty(),
        "Unreferenced combat effect kinds in mi2-sim/src: {unreferenced_effects:?}"
    );
}
