// Reuse the synthetic encounter catalog and player builders.
include!("encounter_regressions.rs");

fn opening_effect(kind: &str, target: &str) -> GameCatalog {
    let mut catalog = regression_catalog();
    let enemy = catalog.enemies.get_mut("MelvorBase:SafeBruiser").unwrap();
    enemy.passives.push("MelvorBase:Opening".into());
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.);
    catalog.combat_passives.insert("MelvorBase:Opening".into(), CombatPassive {
        id:"MelvorBase:Opening".into(),display_name:"Opening".into(),
        modifiers:ModifierBundle {
            combat_effect: vec![json!({
                "Character":{"Entity":"MelvorBase:Combat","Component":"Enemy"},
                "Modifier":{
                    "Effect":{"Type":kind,"Data":{"Effect":"MelvorBase:OpeningEffect","Configuration":{"Turns":2}}},
                    "Trigger":{"Type":"MelvorBase:AtStartOfFight","Data":{}},
                    "AppliesTo":target
                },"Chance":1.0
            })], ..Default::default()
        }
    });
    catalog
}

#[test]
fn expired_haste_does_not_shorten_an_extra_turn() {
    let mut catalog = opening_effect("MelvorBase:TurnCounting", "Self");
    let haste: CombatEffectDef = serde_json::from_value(json!({
        "id":"MelvorBase:OpeningEffect","display_name":"Haste","icon":"","is_positive":true,
        "default_turns":2,
        "modifiers":[comp_mod("MelvorBase:Character","PercentAttackInterval",-0.15,placeholder_char_ctx())]
    })).unwrap();
    catalog
        .turn_counting_effects
        .insert(haste.id.clone(), haste);
    // Spawn 3s, first attack at 4s, second at 4.85s. Haste expires before scheduling the third.
    for (seconds, attacks) in [(4.9, 2), (5.8, 2), (5.9, 3)] {
        let out = simulate_combat_trial(
            &catalog,
            &combat_profile(80),
            &SkillLoadout::default(),
            &CombatTarget::Enemy("MelvorBase:SafeBruiser".into()),
            CombatStopCondition::DurationHours(seconds / 3600.),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(202),
        );
        assert_eq!(out.enemy_attacks_performed, attacks, "at {seconds}s");
    }
}

#[test]
fn zero_roll_end_of_turn_damage_still_deals_one() {
    let mut catalog = opening_effect("MelvorBase:EndOfTurnDamage", "Target");
    let acid: CombatEffectDef = serde_json::from_value(json!({
        "id":"MelvorBase:OpeningEffect","display_name":"Acid Burn","icon":"","is_positive":false,
        "damage_per_turn":{"Character":"Source","Formula":{"Type":"MelvorBase:MaxHit","Data":{"Percent":0.01}}},
        "modifiers":[]
    })).unwrap();
    catalog
        .end_of_turn_damage_effects
        .insert(acid.id.clone(), acid);
    catalog
        .enemies
        .get_mut("MelvorBase:SafeBruiser")
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60000.);
    let out = simulate_combat_trial(
        &catalog,
        &combat_profile(80),
        &SkillLoadout::default(),
        &CombatTarget::Enemy("MelvorBase:SafeBruiser".into()),
        CombatStopCondition::DurationHours(7. / 3600.),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    assert!(out.player_attacks_performed > 0);
    assert_eq!(
        out.total_damage_taken_by_player,
        out.player_attacks_performed
    );
}

#[test]
fn flesh_mending_uses_current_hp_once_per_turn() {
    let mut catalog = opening_effect("MelvorBase:EndOfTurnHealing", "Self");
    let healing: CombatEffectDef = serde_json::from_value(json!({
        "id":"MelvorBase:OpeningEffect","display_name":"Flesh Mending","icon":"","is_positive":false,
        "healing_per_turn":{"Character":"Source","Formula":{"Type":"MelvorBase:CurrentHitpoints","Data":{"Percent":0.005}}},
        "modifiers":[]
    })).unwrap();
    catalog
        .end_of_turn_healing_effects
        .insert(healing.id.clone(), healing);
    let enemy = catalog.enemies.get_mut("MelvorBase:SafeBruiser").unwrap();
    enemy.stats.protection_ratings.clear();
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2800.);
    let mut flurry = normal_attack("MelvorBase:Flurry", 0.75);
    flurry.hits[0]["Count"] = json!(4);
    flurry.hits[0]["Interval"] = json!(250);
    enemy.attacks = vec![AttackChance {
        attack_id: flurry.id.clone(),
        chance: 1.,
    }];
    catalog.attacks.insert(flurry.id.clone(), flurry);
    let mut strike = normal_attack("MelvorBase:Strike", 1.);
    strike.is_avoidable = false;
    strike.hits[0]["Damage"][0]["Formula"] =
        json!({"Type":"MelvorBase:Fixed","Data":{"Damage":450}});
    catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .attacks = vec![AttackChance {
        attack_id: strike.id.clone(),
        chance: 1.,
    }];
    catalog.attacks.insert(strike.id.clone(), strike);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    let out = simulate_combat_trial(
        &catalog,
        &combat_profile(80),
        &loadout,
        &CombatTarget::Enemy("MelvorBase:SafeBruiser".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    // At 2s the player leaves 350 HP. One four-hit turn completes at 3.55s
    // and heals floor(350 * .005) = 1 before the 4s killing blow.
    assert_eq!(out.enemy_attacks_performed, 4);
    assert_eq!(out.total_damage_dealt_to_enemy, 801);
}
