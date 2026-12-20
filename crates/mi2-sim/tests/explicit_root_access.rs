use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::*;
use mi2_sim::chain::{CalcMode, ChainRequest, ChainSimulationReport, ChainTarget};
use mi2_sim::combat::CombatTarget;
use mi2_sim::passive::PassiveTarget;
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use std::sync::Arc;

const SKILL: &str = "MelvorBase:Slayer";
fn gate() -> Vec<Requirement> {
    vec![Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SKILL.into(),
            level: 10,
        },
    }]
}

fn run(runner: &SimRunner, req: &ChainRequest) -> ChainSimulationReport {
    runner
        .run_chain_two_stage(req, &SimJobToken::new(), |_| {})
        .unwrap()
}

fn check(c: GameCatalog, target: ChainTarget) {
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let mut req = ChainRequest::new(PlayerProfile::default(), target);
    for skill in [
        "MelvorBase:Hitpoints",
        "MelvorBase:Attack",
        "MelvorBase:Strength",
    ] {
        req.profile.set_skill_level(skill, 90);
    }
    if matches!(
        req.target,
        ChainTarget::Passive(PassiveTarget::Ranching { .. })
    ) {
        req.profile.ranching.unlocked_lands.insert("A".into());
        req.profile.ranching.enclosures.insert(
            "A".into(),
            mi2_data::profile::RanchingEnclosureAssignment {
                enclosure_id: "Pen".into(),
                ..Default::default()
            },
        );
    }
    req.profile.farming.unlocked_plots.insert("A".into());
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req.mode = CalcMode::TargetQuantity(1);
    let locked = run(&runner, &req);
    assert!(
        !locked.root.requirement_status.is_unlocked(),
        "{:?}",
        req.target
    );
    assert_eq!(locked.root.actions_completed, 0.);
    assert!(locked.warnings.iter().any(|w| w.contains("locked")));
    let schedule = AfkSchedule::Repeating(vec![0.1]);
    assert!(
        matches!(runner.optimize_afk_schedule(&req,&schedule,&SimJobToken::new()),Err(SimError::InvalidTarget(msg)) if msg.contains("locked"))
    );
    req.preview_locked = true;
    let preview = run(&runner, &req);
    assert!(!preview.root.requirement_status.is_unlocked());
    assert!(!preview.warnings.iter().any(|w| w.contains("is locked")));
    req.preview_locked = false;
    req.profile.set_skill_level(SKILL, 10);
    let unlocked = run(&runner, &req);
    assert!(unlocked.root.requirement_status.is_unlocked());
    assert_eq!(
        preview.root.actions_completed,
        unlocked.root.actions_completed
    );
    assert!(
        preview.root.actions_completed > 0.,
        "{:?} {:?}",
        req.target,
        preview.warnings
    );
}

fn mill_catalog() -> (GameCatalog, ChainTarget) {
    let mut c = GameCatalog::default();
    c.grain_mill_recipes.insert(
        "mill".into(),
        GrainMillRecipe {
            id: "mill".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            ingredients: Default::default(),
            requirements: gate(),
            display_requirements: vec![],
        },
    );
    (
        c,
        ChainTarget::Passive(PassiveTarget::GrainMill {
            recipe_id: "mill".into(),
        }),
    )
}

#[test]
fn mill_recipe_without_facility_metadata() {
    let (c, target) = mill_catalog();
    check(c, target);
}

fn combat() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.enemies.insert(
        "rat".into(),
        Enemy {
            id: "rat".into(),
            display_name: "Rat".into(),
            icon: String::new(),
            levels: [("MelvorBase:Hitpoints".into(), 1)].into(),
            stats: CombatStatsBlock {
                stats: [("MelvorBase:AttackInterval".into(), 60000.)].into(),
                ..Default::default()
            },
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
    c.combat_areas.insert(
        "A".into(),
        CombatArea {
            id: "A".into(),
            display_name: "A".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["rat".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: gate(),
        },
    );
    c
}

#[test]
fn enemy_requires_own_gate_and_any_host_but_pins_respect_the_selected_area() {
    let enemy = ChainTarget::Combat(CombatTarget::Enemy("rat".into()));
    let mut c = combat();
    check(c.clone(), enemy.clone());
    let mut open = c.combat_areas["A"].clone();
    open.id = "B".into();
    open.display_requirements.clear();
    c.combat_areas.insert(open.id.clone(), open);
    check(
        c.clone(),
        ChainTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "rat".into(),
            area_id: "A".into(),
        }),
    );
    let runner = SimRunner::new(Arc::new(c.clone()), PlayerProfile::default());
    let mut req = ChainRequest::new(PlayerProfile::default(), enemy.clone());
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req.mode = CalcMode::TargetQuantity(1);
    let report = run(&runner, &req);
    assert!(report.root.requirement_status.is_unlocked());
    assert!(
        matches!(report.root.source_kind,mi2_data::acquisition::SourceKind::CombatDrop{area_ids,..} if area_ids==["B"])
    );
    c.combat_areas.clear();
    c.enemies.get_mut("rat").unwrap().requirements = gate();
    check(c, enemy);
}

#[test]
fn dungeon_and_dungeon_only_enemy() {
    let mut c = combat();
    c.combat_areas.clear();
    c.dungeons.insert(
        "D".into(),
        Dungeon {
            id: "D".into(),
            display_name: "D".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "rat".into(),
                    weight: 1.,
                }],
                count: 1,
            }],
            rewards: Default::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: gate(),
        },
    );
    check(
        c.clone(),
        ChainTarget::Combat(CombatTarget::Dungeon("D".into())),
    );
    check(c, ChainTarget::Combat(CombatTarget::Enemy("rat".into())));
}

#[test]
fn slayer_master() {
    let mut c = combat();
    c.combat_areas
        .get_mut("A")
        .unwrap()
        .display_requirements
        .clear();
    let cost = CurrencyQty {
        currency_id: "coin".into(),
        quantity: 1,
    };
    c.slayer_masters.insert(
        "M".into(),
        SlayerMaster {
            id: "M".into(),
            display_name: "M".into(),
            icon: String::new(),
            areas: vec!["A".into()],
            unlock_requirements: gate(),
            base_task_length: 1,
            reroll_cost: cost.clone(),
            block_slots: vec![],
            block_cost: cost,
            reward_currency: "coin".into(),
        },
    );
    check(
        c,
        ChainTarget::Combat(CombatTarget::SlayerMaster("M".into())),
    );
}
fn garden_catalog() -> (GameCatalog, ChainTarget) {
    let mut catalog = GameCatalog::default();
    catalog.farming_categories.insert(
        "garden".into(),
        FarmingCategory {
            id: "garden".into(),
            display_name: "Garden".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: true,
            can_compost: true,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: gate(),
        },
    );
    for id in ["A", "B"] {
        catalog.farming_plots.insert(
            id.into(),
            FarmingPlot {
                id: id.into(),
                display_name: id.into(),
                category: "garden".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.farming_recipes.insert(
        "tree".into(),
        FarmingRecipe {
            id: "tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: "garden".into(),
            base_experience: 5.0,
            base_interval: 5_400_000.0, // 1.5h
            product: ItemQty {
                item_id: "fruit".into(),
                quantity: 10,
            },
            ingredients: Default::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 1,
            regrow_interval: 5_400_000.0, // 1.5h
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
    (
        catalog,
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "tree".into(),
        }),
    )
}

#[test]
fn crop_category() {
    let (c, target) = garden_catalog();
    check(c, target);
}
fn pig_catalog() -> (GameCatalog, ChainTarget) {
    let mut catalog = GameCatalog::default();
    catalog.ranching_animals.insert(
        "Pig".into(),
        RanchingAnimal {
            id: "Pig".into(),
            display_name: "Pig".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                }],
            },
            base_variant_interval: 0.0,
            lifespan_interval: 10.0 * 3_600_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "Meat".into(),
                quantity: 10,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: gate(),
            display_requirements: vec![],
        },
    );
    catalog.ranching_enclosures.insert(
        "Pen".into(),
        RanchingEnclosure {
            id: "Pen".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["Pig".into()],
            animal_limit: 1,
            costs: Default::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    (
        catalog,
        ChainTarget::Passive(PassiveTarget::Ranching {
            animal_id: "Pig".into(),
            target_item_id: None,
        }),
    )
}

#[test]
fn ranch_animal() {
    let (c, target) = pig_catalog();
    check(c, target);
}

fn passive_rate((c, target): (GameCatalog, ChainTarget)) -> (SimRunner, ChainRequest) {
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SKILL, 10);
    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(profile, target);
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    (runner, req)
}

#[test]
fn ranch_rate_names_missing_pen_and_preserves_occupant() {
    use mi2_data::profile::{RanchingAnimalSlot, RanchingEnclosureAssignment};
    let (runner, mut req) = passive_rate(pig_catalog());
    req.profile.ranching.unlocked_lands.insert("A".into());
    let empty = run(&runner, &req);
    let reason = empty.blocked_reason.as_deref().unwrap_or("");
    assert!(
        reason.contains("Build Pen") && reason.contains("Pig"),
        "{reason} {:?}",
        empty.warnings
    );
    assert!(empty.warnings.iter().any(|w| w == reason));

    req.profile
        .unlocked_ranching_enclosures
        .insert("A".into(), "Pen".into());
    assert!(run(&runner, &req).blocked_reason.is_none());
    req.profile.ranching.enclosures.insert(
        "A".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "Pen".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "Sheep".into(),
                variant_id: None,
                count: 2,
            }],
            ..Default::default()
        },
    );
    req.profile.ranching.displace_global_buffs = true;
    req.displace_global_buffs = Some(false);
    let blocked = run(&runner, &req);
    assert!(
        blocked
            .blocked_reason
            .as_deref()
            .is_some_and(|r| r.contains("already houses Sheep")),
        "{:?}",
        blocked.warnings
    );
    req.displace_global_buffs = Some(true);
    let ok = run(&runner, &req);
    assert!(ok.blocked_reason.is_none() && ok.output_quantity > 0.);
    assert!(!ok.warnings.iter().any(|w| w.contains("passive slot")));
}

#[test]
fn crop_rate_distinguishes_missing_plot_from_manual_zero() {
    let (runner, mut req) = passive_rate(garden_catalog());
    let missing = run(&runner, &req);
    assert!(
        missing
            .blocked_reason
            .as_deref()
            .is_some_and(|r| r.contains("plot in Garden")),
        "{:?}",
        missing.warnings
    );
    req.profile.unlocked_farming_plots.insert("A".into());
    let ok = run(&runner, &req);
    assert!(ok.blocked_reason.is_none() && ok.output_quantity > 0.);
    req.node_overrides
        .entry(ok.root.node_path_key)
        .or_default()
        .passive_slots = Some(0);
    let disabled = run(&runner, &req);
    assert!(
        disabled
            .blocked_reason
            .as_deref()
            .is_some_and(|r| r.contains("zero slots")),
        "{:?}",
        disabled.warnings
    );
}

#[test]
fn mill_gate_is_checked_separately_from_the_recipe() {
    let (mut c, target) = mill_catalog();
    c.grain_mills.insert(
        "facility".into(),
        GrainMill {
            id: "facility".into(),
            display_name: "Grain Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: SKILL.into(),
                    level: 20,
                },
            }],
        },
    );
    let (runner, mut req) = passive_rate((c, target));
    let locked = run(&runner, &req);
    assert!(
        locked
            .blocked_reason
            .as_deref()
            .is_some_and(|r| r.contains("20")),
        "{:?} {:?}",
        locked.blocked_reason,
        locked.warnings
    );
    req.profile.set_skill_level(SKILL, 20);
    assert!(run(&runner, &req).blocked_reason.is_none());
}
