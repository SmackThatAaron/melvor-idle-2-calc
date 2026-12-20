use mi2_data::profile::{DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::{
    AttackStance, ComponentModifier, CurrencyQty, Enemy, GameCatalog, ModifierBundle, Prayer,
    PrayerSlot, StatKey,
};
use mi2_sim::combat::tick::{ActiveConsumableMask, build_fight_snapshot};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, simulate_combat_trial_with_config,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const SLOT: &str = "MelvorBase:CombatSlot1";
const SECOND: &str = "MelvorBase:CombatSlot2";
const KIND: &str = "MelvorBase:CombatPrayer";
const PRAYER: &str = "MelvorBase:Rigour";
const POINTS: &str = "MelvorBase:PrayerPoints";
const STANCE: &str = "MelvorBase:Accurate";

fn fixture() -> GameCatalog {
    let mut c = GameCatalog::default();
    for id in [SLOT, SECOND, "test:Other"] {
        c.prayer_slots.insert(
            id.into(),
            PrayerSlot {
                id: id.into(),
                fits_type: if id == "test:Other" {
                    "test:Other"
                } else {
                    KIND
                }
                .into(),
                unlock_requirements: vec![],
            },
        );
    }
    c.attack_stances.insert(
        STANCE.into(),
        AttackStance {
            id: STANCE.into(),
            display_name: String::new(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".into(),
            evasion_stat: String::new(),
            accuracy_stat: "MelvorBase:AccurateAttackBonus".into(),
            experience_gain: vec![],
            bonuses: None,
        },
    );
    let modifier = |kind: &str, name: &str, value, context| ComponentModifier {
        stat: StatKey {
            stats_type: kind.into(),
            name: name.into(),
        },
        value,
        local_context: Some(context),
        from_context: None,
        condition: None,
        scaling: None,
    };
    let ranged = modifier(
        "MelvorBase:Character",
        "PercentMaxHit",
        0.12,
        json!({
            "Component": {"Entity": "MelvorBase:Combat", "Component": "Player"},
            "CombatStyle": "MelvorBase:Ranged"
        }),
    );
    // Synthetic discount with all three PrayerStats selectors.
    let discount = modifier(
        "MelvorBase:Prayer",
        "FlatPrayerCost",
        -3.0,
        json!({"SlotType": KIND, "Prayer": PRAYER, "Currency": POINTS}),
    );
    c.prayers.insert(
        PRAYER.into(),
        Prayer {
            id: PRAYER.into(),
            display_name: "Rigour".into(),
            icon: String::new(),
            fits_in_slot: KIND.into(),
            cost: CurrencyQty {
                currency_id: POINTS.into(),
                quantity: 9,
            },
            consumes_on: None,
            unlock_requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![ranged, discount],
                ..Default::default()
            }),
        },
    );
    c.enemies.insert(
        "test:Dummy".into(),
        Enemy {
            id: "test:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: [("MelvorBase:Hitpoints".into(), 200)].into(),
            stats: Default::default(),
            damage_type: None,
            element: None,
            stances: vec![],
            drops: Default::default(),
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c
}

fn setup(slots: &[&str], points: i64) -> (PlayerProfile, SkillLoadout) {
    let mut p = PlayerProfile::default();
    p.owned_pool.set_currency(POINTS, points);
    p.set_skill_level("MelvorBase:Hitpoints", 99);
    let kit = SkillLoadout {
        prayers: slots
            .iter()
            .map(|s| (s.to_string(), PRAYER.into()))
            .collect(),
        prayer_depletion_mode: DepletionMode::Deplete,
        attack_stance: Some(STANCE.into()),
        ..Default::default()
    };
    (p, kit)
}

#[test]
fn prayer_cost_and_ranged_bonus_share_one_valid_slot() {
    let c = fixture();
    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let snapshot = |slots: &[&str], points, ranged: bool| {
        let (p, mut kit) = setup(slots, points);
        if !ranged {
            kit.attack_stance = None;
        }
        let mask = ActiveConsumableMask::initial(&c, &p, &kit, &cfg);
        build_fight_snapshot(
            &c,
            &p,
            &kit,
            &mask,
            &c.enemies["test:Dummy"],
            "MelvorBase:Stab",
            None,
            false,
            &cfg,
        )
    };
    for slots in [&[][..], &[KIND], &["test:Other"]] {
        let snap = snapshot(slots, 100, true);
        assert!(snap.player_prayers.is_empty());
        assert_eq!(snap.player_static_mods.percent_max_hit, 0.0);
    }
    for slots in [&[SLOT][..], &[SECOND], &[SLOT, SECOND]] {
        let snap = snapshot(slots, 6, true);
        assert_eq!(snap.player_prayers.len(), 1);
        assert_eq!(snap.player_prayers[0].modified_cost, 6);
        assert_eq!(snap.player_static_mods.percent_max_hit, 0.12);
    }
    assert_eq!(
        snapshot(&[SLOT], 6, false)
            .player_static_mods
            .percent_max_hit,
        0.0
    );
    assert!(snapshot(&[SLOT], 5, true).player_prayers.is_empty());
}

#[test]
fn last_discounted_charge_expires_before_later_turns() {
    let c = fixture();
    let run = |slots: &[&str], points| {
        let (p, kit) = setup(slots, points);
        simulate_combat_trial_with_config(
            &c,
            &p,
            &kit,
            &CombatTarget::Enemy("test:Dummy".into()),
            CombatStopCondition::DurationHours(25.0 / 3600.0),
            None,
            &CombatSimConfig::default(),
            &mut Xoshiro256PlusPlus::seed_from_u64(568),
        )
    };
    let bonus = |r: &mi2_sim::combat::CombatTrialOutcome| {
        r.final_stats
            .component_value("MelvorBase:Character", "PercentMaxHit")
    };
    for r in [
        run(&[], 100),
        run(&[KIND], 100),
        run(&[SLOT], 0),
        run(&[SLOT], 5),
    ] {
        assert_eq!(r.prayer_points_consumed, 0);
        assert_eq!(bonus(&r), 0.0);
    }
    let last = run(&[SLOT], 6);
    assert!(last.player_attacks_performed > 1);
    assert_eq!(last.prayer_points_consumed, 6);
    assert_eq!(bonus(&last), 0.0);
    let funded = run(&[SLOT], 100);
    assert!(funded.prayer_points_consumed > 6);
    assert_eq!(bonus(&funded), 0.12);
}

#[test]
fn guild_prayer_progress_uses_the_base_cost_on_discounted_and_preserved_charges() {
    use mi2_data::MasteryGuildTask;
    use mi2_sim::combat::CombatStopReason;
    let mut catalog = fixture();
    let skill = "MelvorBase:Prayer";
    for (id, base) in [("base", true), ("current", false)] {
        catalog.mastery_guild_tasks.insert(
            id.into(),
            MasteryGuildTask {
                id: id.into(),
                skill_id: Some(skill.into()),
                category: "Novice".into(),
                custom_description: None,
                has_trigger_goal: false,
                condition_goal: None,
                linked_task: None,
                goal: Some(json!({"Type":"MelvorBase:SpendPrayerCurrency","Data":{
                    "Currency":POINTS,"MaxProgress":9,"UseBaseCost":base
                }})),
            },
        );
    }
    let (profile, setup) = setup(&[SLOT], 6);
    let run = |c: &GameCatalog| {
        simulate_combat_trial_with_config(
            c,
            &profile,
            &setup,
            &CombatTarget::Enemy("test:Dummy".into()),
            CombatStopCondition::MasteryTasks(vec![("base".into(), 9)]),
            None,
            &CombatSimConfig {
                mastery_skill_id: Some(skill.into()),
                max_duration_hours: 0.02,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(568),
        )
    };
    let paid = run(&catalog);
    assert_eq!(paid.stop_reason, CombatStopReason::MasteryReached);
    assert_eq!(paid.mastery_increments["base"], 9);
    assert_eq!(paid.mastery_increments["current"], 6);
    assert_eq!(paid.prayer_points_consumed, 6);
    let bonuses = catalog
        .prayers
        .get_mut(PRAYER)
        .unwrap()
        .bonuses
        .as_mut()
        .unwrap();
    let mut free = bonuses.component[1].clone();
    free.stat.name = "CostPreservationChance".into();
    free.value = 1.;
    bonuses.component.push(free);
    let kept = run(&catalog);
    assert_eq!(kept.stop_reason, CombatStopReason::MasteryReached);
    assert_eq!(kept.prayer_points_consumed, 0);
    assert_eq!(kept.mastery_increments, paid.mastery_increments);
    assert_eq!(kept.elapsed_ticks, paid.elapsed_ticks);
}
