use super::*;
use mi2_data::{CombatArea, CombatAreaEffect, Pet, StatKey};

fn modifier(ty: &str, name: &str, value: f64) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: format!("MelvorBase:{ty}"),
            name: name.into(),
        },
        value,
        local_context: None,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

#[test]
fn targeted_numbers_preserve_area_magnitude_global_xp_scope_and_clamps() {
    let mut catalog = GameCatalog::default();
    let mut level = modifier("Character", "FlatCombatLevel", 3.);
    level.local_context = Some(serde_json::json!({"CombatLevel":"MelvorBase:Magic"}));
    catalog.combat_areas.insert(
        "area".into(),
        CombatArea {
            id: "area".into(),
            display_name: "Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec![],
            passives: vec![],
            effect: Some(CombatAreaEffect {
                magnitude: 2,
                modifiers: ModifierBundle {
                    component: vec![level, modifier("Experience", "FlatXPGained", 0.5)],
                    ..Default::default()
                },
            }),
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    for (name, stat) in [
        ("flat", "FlatAreaEffectMagnitude"),
        ("disable", "DisableAreaEffect"),
    ] {
        catalog.pets.insert(
            name.into(),
            Pet {
                id: name.into(),
                display_name: name.into(),
                skill_id: None,
                description: None,
                icon: String::new(),
                bonuses: Some(ModifierBundle {
                    component: vec![
                        modifier("CombatAreas", stat, 0.01),
                        modifier("CombatEffect", "AvoidanceChance", 1.2),
                    ],
                    global: vec![GlobalModifier {
                        stat_group: "GlobalFlatXpGained".into(),
                        value: 2.0,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
        );
        profile.owned_pets.insert(name.into());
        let gear = SkillLoadout::default();
        for mut ctx in [ModifierContext::for_combat(), ModifierContext::for_enemy()] {
            ctx.combat_area_id = Some("area".into());
            let query = CombatQueries::new(&catalog, &profile, &gear, &ctx);
            assert_eq!(
                query.level("MelvorBase:Magic"),
                if name == "flat" { 9. } else { 0. }
            );
            assert_eq!(query.level("MelvorBase:Attack"), 0.);
            for skill in ["MelvorBase:Magic", "MelvorBase:Attack"] {
                ctx.combat_level = Some(skill.into());
                let full = aggregate_stats(&catalog, &profile, &gear, &ctx);
                let read = |ty: &str, field: &str| {
                    let [value] = component_values(&catalog, &profile, &gear, &ctx, ty, [field]);
                    assert_eq!(value.to_bits(), full.component_value(ty, field).to_bits());
                    value
                };
                let active = name == "flat";
                let magic = skill == "MelvorBase:Magic";
                assert_eq!(
                    read("MelvorBase:Character", "FlatCombatLevel"),
                    if active && magic { 9. } else { 0. }
                );
                assert_eq!(
                    read("MelvorBase:Experience", "FlatXPGained"),
                    if active { 3.5 } else { 4. }
                );
                assert_eq!(read("MelvorBase:CombatEffect", "AvoidanceChance"), 1.);
            }
        }
    }
}

#[test]
fn fight_queries_keep_unscoped_values_and_all_three_selector_locations() {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    let mut from = modifier("Character", "FlatCombatLevel", 2.);
    from.from_context = Some(serde_json::json!({"CombatLevel":"Magic"}));
    let mut nested = modifier("Character", "FlatCombatStatValue", 5.);
    nested.from_context = Some(serde_json::json!({"Data":{"CombatStat":"Armour"}}));
    let mut local = modifier("Character", "PercentCombatStatValue", 0.25);
    local.local_context = Some(serde_json::json!({"CombatStat":"Armour"}));
    catalog.pets.insert(
        "pet".into(),
        Pet {
            id: "pet".into(),
            display_name: "pet".into(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                component: vec![
                    modifier("Character", "FlatCombatLevel", 1.),
                    modifier("Character", "FlatCombatStatValue", 3.),
                    from,
                    nested,
                    local,
                ],
                ..Default::default()
            }),
        },
    );
    profile.owned_pets.insert("pet".into());
    let gear = SkillLoadout::default();
    let mut ctx = ModifierContext::for_combat();
    for scoped in [false, true] {
        if scoped {
            ctx.combat_level = Some("Magic".into());
            ctx.combat_stat = Some("Armour".into());
        }
        let query = CombatQueries::new(&catalog, &profile, &gear, &ctx);
        assert_eq!(query.level("Magic"), 3.);
        assert_eq!(query.level("Attack"), 1.);
        assert_eq!(query.stat("Armour"), [8., 0.25]);
        assert_eq!(query.stat("Accuracy"), [3., 0.]);
    }
}
