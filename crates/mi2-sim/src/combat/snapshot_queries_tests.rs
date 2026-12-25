use super::*;
use mi2_data::{AttackStance, ComponentModifier, ModifierBundle, StatKey};
use rand_core::SeedableRng;
use serde_json::json;

#[test]
fn snapshot_queries_match_separate_defense_and_evasion_with_stance_bonuses() {
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(419);
    let profile = PlayerProfile::default();
    let loadout = SkillLoadout::default();
    for side in ["Player", "Enemy"] {
        let mut catalog = GameCatalog::default();
        let bonus = |kind: &str, name: &str, element: &str, value: f64| ComponentModifier {
            stat: StatKey {
                stats_type: kind.into(),
                name: name.into(),
            },
            value,
            local_context: Some(json!({
                "Component": {"Entity": "MelvorBase:Combat", "Component": side},
                "Element": element, "CombatStyle": "Melee", "AttackStance": "Stab"
            })),
            from_context: None,
            condition: Some(TypedData {
                kind: "MelvorBase:CharacterUsingCombatStyle".into(),
                data: json!({"Component":{"Entity":"MelvorBase:Combat","Component":side},"Style":"Melee"}),
            }),
            scaling: None,
        };
        let rating = next_inclusive_i64(&mut rng, 1, 500) as f64;
        catalog.attack_stances.insert(
            "Stab".into(),
            AttackStance {
                id: "Stab".into(),
                display_name: "Stab".into(),
                icon: String::new(),
                combat_style: "Melee".into(),
                accuracy_stat: "Accuracy".into(),
                evasion_stat: "Evasion".into(),
                experience_gain: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    combat_effect: vec![],
                    component: vec![
                        bonus("MelvorBase:Character", "FlatEvasionRating", "Fire", rating),
                        bonus(
                            "MelvorBase:Target",
                            "PercentDamageTakenFrom",
                            "Water",
                            -0.25,
                        ),
                    ],
                }),
            },
        );
        let mut ctx = if side == "Player" {
            ModifierContext::for_combat()
        } else {
            ModifierContext::for_enemy()
        };
        ctx.combat_style = Some("Melee".into());
        ctx.attack_stance = Some("Stab".into());
        ctx.player_combat_style = ctx.combat_style.clone();
        ctx.enemy_combat_style = ctx.combat_style.clone();
        ctx.element = Some("Fire".into());
        let query =
            |c: &ModifierContext| crate::stats::aggregate_stats(&catalog, &profile, &loadout, c);
        let base = query(&ctx);
        for (style, stance) in [
            ("Melee", "Stab"),
            ("Melee", "Block"),
            ("Magic", "Cast"),
            ("Magic", "Stab"),
        ] {
            for element in ["Fire", "Water"] {
                let mut local = ctx.clone();
                local.local_combat_style = Some(style.into());
                local.local_attack_stance = Some(stance.into());
                let eva = query(&local);
                local.local_element = Some(element.into());
                let def = query(&local);
                let expected = extract_static_char_mods(&base, &def, &eva);
                let same = style == "Melee" && stance == "Stab";
                if same {
                    assert_eq!(base, eva);
                }
                if element == "Fire" {
                    assert_eq!(eva, def);
                }
                let mut calls = 0;
                let got = snapshot_char_mods(&ctx, &base, style, stance, element, |c| {
                    calls += 1;
                    query(c)
                });
                assert_eq!(calls, usize::from(!same) + usize::from(element != "Fire"));
                assert_eq!(got.flat_evasion_rating, expected.flat_evasion_rating);
                assert_eq!(
                    got.percent_damage_taken_from,
                    expected.percent_damage_taken_from
                );
                assert_eq!(got.flat_evasion_rating, if same { rating } else { 0.0 });
                assert_eq!(
                    got.percent_damage_taken_from,
                    if same && element == "Water" {
                        -0.25
                    } else {
                        0.0
                    }
                );
            }
        }
    }
}
