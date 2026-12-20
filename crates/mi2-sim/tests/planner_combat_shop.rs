//! Required combat access must be funded and replayed before the selected fight.
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AttackStance, CombatArea, CostBundle, Currency, CurrencyQty, DamageExperienceGain, Enemy,
    GameCatalog, ShopPurchase, WeaponType,
};
use mi2_sim::combat::CombatTarget;
use mi2_sim::planner::{Goal, PlannerReport, PlannerRequest, plan_route};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use std::collections::BTreeMap;
use std::sync::Arc;

const STRENGTH: &str = "MelvorBase:Strength";
const ENEMY: &str = "test:TrainingEnemy";
const AREA: &str = "test:TrainingArea";
const STANCE: &str = "test:StrengthStance";
const GP: &str = "MelvorBase:GoldPieces";
const SC: &str = "MelvorBase:SlayerCoins";
const PASS: &str = "test:TrainingPass";
const LICENSE: &str = "test:EliteLicense";
fn add_combat_training(catalog: &mut GameCatalog) {
    let stance = STANCE;
    let weapon_type = "MelvorBase:Melee";
    catalog.attack_stances.insert(
        stance.into(),
        AttackStance {
            id: stance.into(),
            display_name: "Strength stance".into(),
            icon: String::new(),
            combat_style: weapon_type.into(),
            evasion_stat: "MelvorBase:CrushDefenceBonus".into(),
            accuracy_stat: "MelvorBase:CrushAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![DamageExperienceGain {
                skill_id: STRENGTH.into(),
                experience_per_damage: 0.4,
            }],
        },
    );
    catalog.weapon_types.insert(
        weapon_type.into(),
        WeaponType {
            id: weapon_type.into(),
            display_name: "Unarmed".into(),
            stances: vec![stance.into()],
        },
    );
    let enemy_id = ENEMY;
    catalog.enemies.insert(
        enemy_id.into(),
        Enemy {
            id: enemy_id.into(),
            display_name: "Training enemy".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]),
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
    let area_id = AREA;
    catalog.combat_areas.insert(
        area_id.into(),
        CombatArea {
            id: area_id.into(),
            display_name: "Training area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec![enemy_id.into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
}
fn shop_gate(id: &str) -> Requirement {
    Requirement {
        kind: RequirementKind::ShopPurchase {
            purchase_id: id.into(),
            amount: 1,
        },
        is_or: false,
    }
}
fn fixture(explicit: bool) -> (GameCatalog, PlannerRequest) {
    let mut catalog = GameCatalog::default();
    add_combat_training(&mut catalog);
    for id in [GP, SC] {
        catalog.currencies.insert(
            id.into(),
            Currency {
                id: id.into(),
                display_name: id.into(),
                display_name_short: id.into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
    }
    for (id, gp) in [(PASS, 20), (LICENSE, 30)] {
        let mut currencies = vec![CurrencyQty {
            currency_id: GP.into(),
            quantity: gp,
        }];
        let mut requirements = vec![];
        if id == LICENSE {
            currencies.push(CurrencyQty {
                currency_id: SC.into(),
                quantity: 5,
            });
            requirements.push(shop_gate(PASS));
        }
        catalog.shop_purchases.insert(
            id.into(),
            ShopPurchase {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                subcategory: String::new(),
                description: None,
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements,
                display_requirements: vec![],
                costs: CostBundle {
                    items: vec![],
                    currencies,
                },
                provides: Default::default(),
            },
        );
    }
    catalog
        .combat_areas
        .get_mut(AREA)
        .unwrap()
        .unlock_requirements = vec![shop_gate(PASS)];
    catalog.enemies.get_mut(ENEMY).unwrap().requirements = vec![shop_gate(LICENSE)];
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 60);
    profile.owned_pool.set_currency(GP, 50);
    profile.owned_pool.set_currency(SC, 5);
    let selected = SkillLoadout {
        attack_stance: Some(STANCE.into()),
        ..Default::default()
    };
    let (target, loadout_override) = if explicit {
        (
            CombatTarget::EnemyInArea {
                enemy_id: ENEMY.into(),
                area_id: AREA.into(),
            },
            Some(Box::new(selected)),
        )
    } else {
        profile
            .slayer_preferences
            .enemy_loadouts
            .insert(ENEMY.into(), selected);
        (CombatTarget::Enemy(ENEMY.into()), None)
    };
    (
        catalog,
        PlannerRequest {
            profile,
            goal: Goal::Combat {
                target,
                duration_hours: Some(1. / 60.),
                loadout_override,
                fighting_slayer_task: false,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            deep: false,
            excluded_skills: Default::default(),
        },
    )
}
fn solve(mut catalog: GameCatalog, req: &PlannerRequest) -> Result<PlannerReport, SimError> {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    plan_route(&runner, req, &SimJobToken::new())
}
#[test]
fn required_tiers_are_paid_once_before_the_selected_block() {
    for explicit in [true, false] {
        let (catalog, req) = fixture(explicit);
        let report = solve(catalog, &req).unwrap();
        let route = report
            .fastest
            .unwrap_or_else(|| panic!("explicit={explicit}: {:?}", report.rejected));
        let [pass, license, block] = route.steps.as_slice() else {
            panic!("{:?}", route.steps)
        };
        assert_eq!(pass.step.activity_id, format!("shop:{PASS}:1"));
        assert_eq!(license.step.activity_id, format!("shop:{LICENSE}:1"));
        assert_eq!(
            pass.step.currencies_spent,
            BTreeMap::from([(GP.into(), 20)])
        );
        assert_eq!(
            license.step.currencies_spent,
            BTreeMap::from([(GP.into(), 30), (SC.into(), 5)])
        );
        assert_eq!(block.step.activity_id, ENEMY);
        assert!(block.step.complete && block.step.actions > 0);
        assert_eq!(block.step.active_hours, 1. / 60.);
        assert!(report.combat.iter().any(|candidate| candidate.feasible
            && candidate.label == block.step.label
            && candidate.loadout.attack_stance.as_deref() == Some(STANCE)));
        // The ledger stores an opaque setup key. Compare against the same fight with access already owned.
        let (catalog, mut owned) = fixture(explicit);
        owned.profile.set_shop_purchase(PASS, 1);
        owned.profile.set_shop_purchase(LICENSE, 1);
        let baseline = solve(catalog, &owned).unwrap().fastest.unwrap();
        assert_eq!(baseline.steps.len(), 1);
        assert_eq!(block.step.setup_key, baseline.steps[0].step.setup_key);
        assert_eq!(route.completed, route.trials);
    }
}

#[test]
fn missing_currency_blocks_the_fight() {
    for (id, amount) in [(GP, 49), (SC, 4)] {
        let (catalog, mut req) = fixture(false);
        req.profile.owned_pool.set_currency(id, amount);
        assert!(
            solve(catalog, &req).unwrap().fastest.is_none(),
            "short on {id}"
        );
    }
}

#[test]
fn purchasing_access_does_not_clear_an_unfinished_quest() {
    let (mut catalog, req) = fixture(true);
    catalog
        .combat_areas
        .get_mut(AREA)
        .unwrap()
        .unlock_requirements
        .push(Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "test:Trials".into(),
            },
        });
    match solve(catalog, &req) {
        Ok(report) => {
            assert!(report.fastest.is_none() && !report.combat.iter().any(|c| c.feasible))
        }
        Err(SimError::InvalidTarget(reason)) => assert!(
            reason.contains("Requirements for Training area are unmet"),
            "{reason}"
        ),
        Err(err) => panic!("{err:?}"),
    }
}

#[test]
fn area_pass_is_required_even_when_the_enemy_has_no_gate() {
    for explicit in [true, false] {
        let (mut catalog, mut req) = fixture(explicit);
        catalog.enemies.get_mut(ENEMY).unwrap().requirements.clear();
        req.profile.owned_pool.set_currency(GP, 20);
        let route = solve(catalog, &req).unwrap().fastest.unwrap();
        let [pass, block] = route.steps.as_slice() else {
            panic!("{:?}", route.steps)
        };
        assert_eq!(pass.step.activity_id, format!("shop:{PASS}:1"));
        assert_eq!(
            pass.step.currencies_spent,
            BTreeMap::from([(GP.into(), 20)])
        );
        assert_eq!(block.step.activity_id, ENEMY);
        assert!(block.step.complete && block.step.actions > 0);
    }
}
