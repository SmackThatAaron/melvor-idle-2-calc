use std::collections::{BTreeMap, BTreeSet};

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{DepletionMode, PlayerProfile};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AstrologyConstellation, AstrologyNode, AttackStance, ChanceItemQty, CombatArea,
    ComponentModifier, CostBundle, CurrencyQty, DamageExperienceGain, Enemy, GameCatalog,
    HerbloreRecipe, HuntingAnimal, Item, ItemCapabilities, ModifierBundle, StatKey,
    ToolbeltCapability, ToolbeltSlot, WeaponType,
};
use mi2_sim::chain::{CalcMode, ChainTarget};
use mi2_sim::planner::upgrades::{
    UpgradePrep, UpgradeSetup, discover_upgrades, simulate_study_to_knowledge,
};
use mi2_sim::skills::{SkillActionTarget, StopReason};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const HUNTING: &str = "MelvorBase:Hunting";
const HERBLORE: &str = "MelvorBase:Herblore";
const STRENGTH: &str = "MelvorBase:Strength";
const BOAR: &str = "test:Boar";
const CONSTELLATION: &str = "test:Constellation";
const POTION: &str = "test:Potion";

fn level_requirement(skill_id: &str, level: u32) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: skill_id.into(),
            level,
        },
    }
}

fn hunting_goal() -> ChainTarget {
    ChainTarget::SkillAction(SkillActionTarget::Hunting {
        animal_id: BOAR.into(),
    })
}

fn hunting_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.hunting_animals.insert(
        BOAR.into(),
        HuntingAnimal {
            id: BOAR.into(),
            display_name: "Boar".into(),
            icon: String::new(),
            location: String::new(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("test:Snare".into()),
            base_experience: 1.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![level_requirement(STRENGTH, 3)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog
}

fn add_combat_training(catalog: &mut GameCatalog) {
    let stance = "test:StrengthStance";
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
    let enemy_id = "test:TrainingEnemy";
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
    let area_id = "test:TrainingArea";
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

fn hunting_bonus() -> ModifierBundle {
    ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:HuntingAction".into(),
                name: "FlatTrappingSuccessChance".into(),
            },
            value: 0.12,
            local_context: Some(json!({"Component": {"Entity": HUNTING, "Component": "Action"}})),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    }
}

#[test]
fn hunt_unlock_uses_legal_training_and_rechecks_strength_after_progress() {
    let mut catalog = hunting_catalog();
    add_combat_training(&mut catalog);
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 60);
    let exclude = BTreeSet::new();
    let upgrades = discover_upgrades(&catalog, &profile, &hunting_goal(), &exclude);
    let candidate = upgrades
        .iter()
        .find(|c| {
            matches!(
                c.setup,
                UpgradeSetup::Hunting {
                    trap_item_id: None,
                    ..
                }
            )
        })
        .unwrap();
    assert_eq!(
        &upgrades,
        &discover_upgrades(&catalog, &profile, &hunting_goal(), &exclude)
    );
    let [
        UpgradePrep::Chain {
            target: ChainTarget::Combat(_),
            mode:
                CalcMode::TargetLevel {
                    skill_id: Some(skill),
                    target_level: 3,
                },
            loadout: Some(loadout),
            ..
        },
    ] = &candidate.prep[..]
    else {
        panic!("expected executable Strength training");
    };
    assert_eq!(skill, STRENGTH);
    assert_eq!(
        loadout.attack_stance.as_deref(),
        Some("test:StrengthStance")
    );
    assert!(candidate.apply(&catalog, &mut profile).is_err());
    assert!(
        discover_upgrades(
            &catalog,
            &profile,
            &hunting_goal(),
            &BTreeSet::from([STRENGTH.into()])
        )
        .is_empty()
    );
    profile.set_skill_level(STRENGTH, 3);
    let rediscovered = discover_upgrades(&catalog, &profile, &hunting_goal(), &exclude);
    let free = rediscovered
        .iter()
        .find(|c| {
            matches!(
                c.setup,
                UpgradeSetup::Hunting {
                    trap_item_id: None,
                    ..
                }
            )
        })
        .unwrap();
    assert!(free.prep.is_empty());
    free.apply(&catalog, &mut profile).unwrap();
    assert!(profile.loadout_for_skill(HUNTING).trapless_enabled);
    assert!(discover_upgrades(&catalog, &profile, &hunting_goal(), &exclude).is_empty());
}

#[test]
fn astrology_study_stops_at_knowledge_and_claim_rechecks_available_slots() {
    let mut catalog = hunting_catalog();
    let minor = "test:Minor";
    let extra_minor = "test:ExtraMinor";
    let major = "test:Major";
    for (id, kind) in [(minor, "Minor"), (extra_minor, "Minor"), (major, "Major")] {
        catalog.astrology_nodes.insert(
            id.into(),
            AstrologyNode {
                id: id.into(),
                display_name: id.into(),
                node_type: kind.into(),
                description: None,
                bonuses: Some(hunting_bonus()),
                unlock_requirements: vec![],
            },
        );
    }
    catalog.astrology_constellations.insert(
        CONSTELLATION.into(),
        AstrologyConstellation {
            id: CONSTELLATION.into(),
            display_name: "Constellation".into(),
            icon: String::new(),
            category: None,
            base_experience: 2.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![12, 36],
            minor_nodes: vec![minor.into(), extra_minor.into()],
            minor_nodes_per_major_node: 2,
            major_nodes: vec![major.into()],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    let upgrades = discover_upgrades(&catalog, &profile, &hunting_goal(), &BTreeSet::new());
    let candidate = upgrades.iter().find(|c| matches!(&c.setup, UpgradeSetup::AstrologyNodes { minor_nodes, major_node: None, .. } if minor_nodes == &[minor])).unwrap();
    assert_eq!(candidate.target_skill_ids, BTreeSet::from([HUNTING.into()]));
    let [
        UpgradePrep::Study {
            constellation_id,
            target_knowledge,
        },
    ] = &candidate.prep[..]
    else {
        panic!("expected a Knowledge detour");
    };
    assert_eq!(*target_knowledge, 12.0);
    assert!(candidate.apply(&catalog, &mut profile).is_err());
    assert!(!profile.astrology_constellations.contains_key(CONSTELLATION));
    let report = simulate_study_to_knowledge(
        &catalog,
        &profile,
        constellation_id,
        *target_knowledge,
        1.0,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(report.stop_reason, StopReason::ActionsReached);
    assert_eq!(report.actions_completed, 3);
    assert_eq!(report.final_astrology_knowledge[CONSTELLATION], 15.0);
    assert_eq!(report.xp_gained["MelvorBase:Astrology"], 6.0);
    profile
        .astrology_constellations
        .entry(CONSTELLATION.into())
        .or_default()
        .knowledge = 15.0;
    candidate.apply(&catalog, &mut profile).unwrap();
    let next = discover_upgrades(&catalog, &profile, &hunting_goal(), &BTreeSet::new());
    assert!(next.iter().all(|upgrade| upgrade.id != candidate.id));
    let major_upgrade = next.iter().find(|upgrade| matches!(&upgrade.setup,
        UpgradeSetup::AstrologyNodes { major_node: Some(id), minor_nodes, .. } if id == major && minor_nodes == &[extra_minor])).unwrap();
    assert!(matches!(
        &major_upgrade.prep[..],
        [UpgradePrep::Study {
            target_knowledge: 36.0,
            ..
        }]
    ));
    assert!(major_upgrade.apply(&catalog, &mut profile).is_err());
    let state = &profile.astrology_constellations[CONSTELLATION];
    assert_eq!(state.unlocked_minor_nodes, BTreeSet::from([minor.into()]));
    assert!(state.unlocked_major_nodes.is_empty());
}

fn add_hunting_potion(catalog: &mut GameCatalog) {
    let slot = "test:HuntingPotion";
    catalog.toolbelt_slots.insert(
        slot.into(),
        ToolbeltSlot {
            id: slot.into(),
            display_name: "Potion".into(),
            skill_id: Some(HUNTING.into()),
            fits_type: slot.into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        POTION.into(),
        Item {
            id: POTION.into(),
            display_name: "Hunting Potion".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: slot.into(),
                    requirements: vec![],
                    bonuses: Some(hunting_bonus()),
                    can_equip_quantity: true,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    let recipe_id = "test:MixPotion";
    catalog.herblore_recipes.insert(
        recipe_id.into(),
        HerbloreRecipe {
            id: recipe_id.into(),
            display_name: "Mix Hunting Potion".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 1.0,
            base_preparing_interval: 1000.0,
            base_heating_interval: 1000.0,
            base_stirring_interval: 1000.0,
            base_bottling_interval: 1000.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: POTION.into(),
                quantity: 3,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![level_requirement(HERBLORE, 3)],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(catalog);
}

#[test]
fn recipe_unlock_is_rediscovered_and_potion_spends_only_replayed_stock() {
    let mut catalog = hunting_catalog();
    add_hunting_potion(&mut catalog);
    let mut profile = PlayerProfile::default();
    assert!(discover_upgrades(&catalog, &profile, &hunting_goal(), &BTreeSet::new()).is_empty());
    profile.set_skill_level(HERBLORE, 3);
    let upgrades = discover_upgrades(&catalog, &profile, &hunting_goal(), &BTreeSet::new());
    let candidate = upgrades
        .iter()
        .find(|c| matches!(&c.setup, UpgradeSetup::Gear { item_id, .. } if item_id == POTION))
        .unwrap();
    assert!(
        matches!(&candidate.prep[..], [UpgradePrep::Chain { target: ChainTarget::Item { item_id }, mode: CalcMode::TargetQuantity(1), source_id: Some(_), .. }] if item_id == POTION)
    );
    assert!(candidate.apply(&catalog, &mut profile).is_err());
    let excluded = BTreeSet::from([HERBLORE.into()]);
    assert!(discover_upgrades(&catalog, &profile, &hunting_goal(), &excluded).is_empty());
    profile.owned_pool.set_bank_quantity(POTION, 3);
    let free = discover_upgrades(&catalog, &profile, &hunting_goal(), &excluded);
    let free = free
        .iter()
        .find(|c| matches!(&c.setup, UpgradeSetup::Gear { item_id, .. } if item_id == POTION))
        .unwrap();
    assert!(free.prep.is_empty());
    free.apply(&catalog, &mut profile).unwrap();
    let loadout = profile.loadout_for_skill(HUNTING);
    assert_eq!(
        loadout.potion.unwrap().depletion_mode,
        DepletionMode::Deplete
    );
    assert_eq!(profile.owned_pool.consumable_quantity(POTION), 3);
}

#[test]
fn trapless_can_require_both_hunting_and_strength() {
    let mut catalog = hunting_catalog();
    add_combat_training(&mut catalog);
    catalog
        .hunting_animals
        .get_mut(BOAR)
        .unwrap()
        .trapless_requirements
        .insert(0, level_requirement(HUNTING, 2));
    catalog.items.insert(
        "test:SnareItem".into(),
        Item {
            id: "test:SnareItem".into(),
            display_name: "Snare".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                hunting_trap: Some(mi2_data::HuntingTrapCapability {
                    trap_type: "test:Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 60);
    profile.owned_pool.set_bank_quantity("test:SnareItem", 40);
    let upgrades = discover_upgrades(&catalog, &profile, &hunting_goal(), &BTreeSet::new());
    let candidate = upgrades
        .iter()
        .find(|c| {
            matches!(
                c.setup,
                UpgradeSetup::Hunting {
                    trap_item_id: None,
                    ..
                }
            )
        })
        .unwrap();
    let [
        UpgradePrep::Chain {
            target: ChainTarget::SkillAction(SkillActionTarget::Hunting { animal_id }),
            mode:
                CalcMode::TargetLevel {
                    skill_id: Some(hunting),
                    target_level: 2,
                },
            loadout: Some(loadout),
            ..
        },
        UpgradePrep::Chain {
            target: ChainTarget::Combat(_),
            mode:
                CalcMode::TargetLevel {
                    skill_id: Some(strength),
                    target_level: 3,
                },
            ..
        },
    ] = &candidate.prep[..]
    else {
        panic!("expected both training actions");
    };
    assert_eq!(
        (animal_id.as_str(), hunting.as_str(), strength.as_str()),
        (BOAR, HUNTING, STRENGTH)
    );
    assert_eq!(loadout.trap.as_ref().unwrap().item_id, "test:SnareItem");
    assert_eq!(
        loadout.trap.as_ref().unwrap().depletion_mode,
        DepletionMode::Deplete
    );
    assert!(!loadout.trapless_enabled);
    profile.set_skill_level(STRENGTH, 3);
    assert!(candidate.apply(&catalog, &mut profile).is_err());
    profile.set_skill_level(HUNTING, 2);
    candidate.apply(&catalog, &mut profile).unwrap();
    assert!(profile.loadout_for_skill(HUNTING).trapless_enabled);
}

#[test]
fn depleted_equipped_potion_can_be_reacquired_after_recipe_unlock() {
    let mut catalog = hunting_catalog();
    add_hunting_potion(&mut catalog);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(POTION, 1);
    let discover =
        |p: &PlayerProfile| discover_upgrades(&catalog, p, &hunting_goal(), &BTreeSet::new());
    discover(&profile)[0].apply(&catalog, &mut profile).unwrap();
    assert!(discover(&profile).is_empty());
    profile.owned_pool.set_bank_quantity(POTION, 0);
    assert!(discover(&profile).is_empty());
    profile.set_skill_level(HERBLORE, 3);
    assert!(
        discover_upgrades(
            &catalog,
            &profile,
            &hunting_goal(),
            &BTreeSet::from(["Herblore".into()])
        )
        .is_empty()
    );
    let options = discover(&profile);
    assert_eq!(options.len(), 1);
    assert!(matches!(
        &options[0].prep[..],
        [UpgradePrep::Chain {
            mode: CalcMode::TargetQuantity(1),
            source_id: Some(_),
            ..
        }]
    ));
    assert!(options[0].apply(&catalog, &mut profile).is_err());
    profile.owned_pool.set_bank_quantity(POTION, 3);
    options[0].apply(&catalog, &mut profile).unwrap();
    assert!(discover(&profile).is_empty());
}

#[test]
fn hunting_level_prices_refill_wait_and_only_boosts_funded_actions() {
    use mi2_data::profile::{AfkSchedule, ConsumableSlotConfig};
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use mi2_sim::skills::standard_xp_for_level;
    let mut catalog = hunting_catalog();
    add_hunting_potion(&mut catalog);
    for id in [HUNTING, HERBLORE] {
        catalog.skills.insert(
            id.into(),
            mi2_data::Skill {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
    }
    let animal = catalog.hunting_animals.get_mut(BOAR).unwrap();
    animal.trapless_requirements.clear();
    animal.base_min_track_interval = 9000.;
    animal.base_max_track_interval = 9000.;
    let tool = catalog
        .items
        .get_mut(POTION)
        .unwrap()
        .capabilities
        .toolbelt
        .as_mut()
        .unwrap();
    let bonus = &mut tool.bonuses.as_mut().unwrap().component[0];
    bonus.stat.name = "FlatTrackingInterval".into();
    bonus.value = -8000.;
    tool.consumes_on.push(mi2_data::TypedData {
        kind: "MelvorBase:GainExperience".into(),
        data: json!({"Component":{"Entity":HUNTING,"Component":"Experience"}}),
    });
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(HERBLORE, 3);
    profile.set_skill_progress(HUNTING, 1, standard_xp_for_level(2) - 10.);
    let setup = profile.skill_loadouts.entry(HUNTING.into()).or_default();
    setup.trapless_enabled = true;
    setup.potion = Some(ConsumableSlotConfig::new(POTION, DepletionMode::Deplete));
    let mut req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: HUNTING.into(),
            level: 2,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        excluded_skills: Default::default(),
        deep: true,
    };
    let best = |q: &PlannerRequest| {
        let report = plan_route(&runner, q, &SimJobToken::new()).unwrap();
        report
            .fastest
            .unwrap_or_else(|| panic!("{:?}", report.rejected))
    };
    req.profile.owned_pool.set_bank_quantity(POTION, 3);
    let finite = best(&req);
    // Animal size varies XP. Each hunt takes 2s surveying, 9s tracking and 1s trapping.
    // Three charges shorten only the first three tracking intervals by 8s each.
    let hunt = &finite.steps.last().unwrap().step;
    assert!(hunt.actions > 3);
    assert!(
        (hunt.active_hours * 3600. - (hunt.actions * 12 - 24) as f64).abs() < 1e-8,
        "{finite:?}"
    );
    assert_eq!(hunt.inputs[POTION], 3);
    req.profile.owned_pool.set_bank_quantity(POTION, 0);
    let checkin = 20. / 3600.;
    req.profile.afk_schedule = AfkSchedule::Repeating(vec![checkin]);
    req.setup_hours = checkin;
    assert_eq!(best(&req).steps[0].step.skill_id, HUNTING);
    req.max_upgrades = 1;
    req.setup_hours = checkin - 1. / 3600.;
    assert_eq!(best(&req).steps[0].step.skill_id, HUNTING);
    req.setup_hours = checkin;
    req.excluded_skills.insert(HERBLORE.into());
    assert_eq!(best(&req).steps[0].step.skill_id, HUNTING);
    req.excluded_skills.clear();
    let funded = best(&req);
    assert_eq!(funded.steps[0].step.skill_id, HERBLORE, "{funded:?}");
    assert!((funded.setup_hours - checkin).abs() < 1e-9);
    assert_eq!(funded.upgrades.len(), 1);
}

fn weapon_fixture() -> (GameCatalog, PlayerProfile) {
    use mi2_data::{EquipmentCapability, EquipmentSlot, WeaponCapability};
    const SLOT: &str = "MelvorBase:Weapon";
    let mut catalog = hunting_catalog();
    add_combat_training(&mut catalog);
    catalog.equipment_slots.insert(
        SLOT.into(),
        EquipmentSlot {
            id: SLOT.into(),
            display_name: "Weapon".into(),
            fits_type: SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 60);
    for i in 0..5 {
        let id = format!("test:Weapon{i}");
        let item = Item {
            id: id.clone(),
            display_name: id,
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            bank_tags: vec![],
            ignore_completion: false,
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: SLOT.into(),
                    occupies_slots: vec![],
                    requirements: vec![level_requirement(STRENGTH, 2)],
                    stats: Default::default(),
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "MelvorBase:Melee".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec![],
                    required_ammo_type: (i < 4).then(|| "test:MissingAmmo".into()),
                }),
                ..Default::default()
            },
        };
        profile.owned_pool.mark_owned(&item.id);
        catalog.items.insert(item.id.clone(), item);
    }
    (catalog, profile)
}

#[test]
fn unusable_weapons_do_not_hide_the_newly_unlocked_training_weapon() {
    use mi2_sim::planner::upgrades::combat_training_options;
    const SLOT: &str = "MelvorBase:Weapon";
    let (catalog, mut profile) = weapon_fixture();
    let weapons = |p: &PlayerProfile| {
        combat_training_options(&catalog, p, STRENGTH)
            .into_iter()
            .filter_map(|o| o.loadout.equipment.get(SLOT).cloned())
            .collect::<Vec<_>>()
    };
    assert!(weapons(&profile).is_empty());
    profile.set_skill_level(STRENGTH, 2);
    assert_eq!(weapons(&profile), ["test:Weapon4"]);
}

#[test]
fn stocked_ammo_must_be_unlocked_at_discovery_and_application() {
    use mi2_data::EquipmentSlot;
    let (mut catalog, mut profile) = weapon_fixture();
    profile.set_skill_level(STRENGTH, 2);
    const AMMO: &str = "MelvorBase:Ammo";
    catalog.equipment_slots.insert(
        AMMO.into(),
        EquipmentSlot {
            id: AMMO.into(),
            display_name: "Ammo".into(),
            fits_type: AMMO.into(),
            unlock_requirements: vec![],
        },
    );
    let mut ammo = catalog.items["test:Weapon0"].clone();
    ammo.id = "test:Ammo".into();
    ammo.capabilities.weapon = None;
    let eq = ammo.capabilities.equipment.as_mut().unwrap();
    eq.equipment_type = AMMO.into();
    eq.ammo_type = Some("test:MissingAmmo".into());
    eq.requirements = vec![level_requirement(STRENGTH, 3)];
    profile.owned_pool.set_bank_quantity(&ammo.id, 1000);
    profile
        .skill_loadouts
        .entry("MelvorBase:Combat".into())
        .or_default()
        .equipment
        .insert(AMMO.into(), ammo.id.clone());
    catalog.items.insert(ammo.id.clone(), ammo);
    let goal = ChainTarget::Combat(mi2_sim::combat::CombatTarget::Enemy(
        "test:TrainingEnemy".into(),
    ));
    let discover = |p: &PlayerProfile| {
        discover_upgrades(&catalog, p, &goal, &BTreeSet::new())
            .into_iter()
            .find(|c| matches!(&c.setup, UpgradeSetup::Gear { item_id, .. } if item_id == "test:Weapon0"))
    };
    assert!(discover(&profile).is_none());
    profile.set_skill_level(STRENGTH, 3);
    let candidate = discover(&profile).unwrap();
    profile.set_skill_level(STRENGTH, 2);
    assert!(candidate.apply(&catalog, &mut profile).is_err());
}

#[test]
fn thrown_weapon_is_its_own_finite_ammunition() {
    const ID: &str = "test:Weapon0";
    let (mut catalog, mut profile) = weapon_fixture();
    let eq = catalog
        .items
        .get_mut(ID)
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    eq.ammo_type = Some("test:MissingAmmo".into());
    eq.can_equip_quantity = true;
    profile.set_skill_level(STRENGTH, 2);
    let goal = ChainTarget::Combat(mi2_sim::combat::CombatTarget::Enemy(
        "test:TrainingEnemy".into(),
    ));
    let discover = |p: &PlayerProfile| {
        discover_upgrades(&catalog, p, &goal, &BTreeSet::new())
            .into_iter()
            .find(|c| matches!(&c.setup, UpgradeSetup::Gear { item_id, .. } if item_id == ID))
    };
    assert!(discover(&profile).is_none());
    profile.owned_pool.set_bank_quantity(ID, 1000);
    let candidate =
        discover(&profile).expect("stocked throwing weapon needs no separate ammo slot");
    assert!(candidate.prep.is_empty());
    candidate.apply(&catalog, &mut profile).unwrap();
    profile.owned_pool.set_bank_quantity(ID, 0);
    assert!(candidate.apply(&catalog, &mut profile).is_err());
}

#[test]
fn level_training_revisits_a_tool_unlock_without_a_new_action() {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use mi2_sim::skills::standard_xp_for_level;

    let mut catalog = hunting_catalog();
    add_hunting_potion(&mut catalog);
    for id in [HUNTING, HERBLORE] {
        catalog.skills.insert(
            id.into(),
            mi2_data::Skill {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
    }
    let animal = catalog.hunting_animals.get_mut(BOAR).unwrap();
    animal.trapless_requirements.clear();
    animal.base_min_track_interval = 9000.;
    animal.base_max_track_interval = 9000.;
    // Reuse the four-second recipe, but produce a permanent tracking tool.
    let mut slot = catalog.toolbelt_slots.remove("test:HuntingPotion").unwrap();
    slot.id = "test:Tracker".into();
    slot.fits_type = slot.id.clone();
    let item = catalog.items.get_mut(POTION).unwrap();
    let tool = item.capabilities.toolbelt.as_mut().unwrap();
    tool.fits_in_slot = slot.id.clone();
    tool.can_equip_quantity = false;
    tool.requirements = vec![level_requirement(HUNTING, 2)];
    let bonus = &mut tool.bonuses.as_mut().unwrap().component[0];
    bonus.stat.name = "FlatTrackingInterval".into();
    bonus.value = -8000.;
    catalog.toolbelt_slots.insert(slot.id.clone(), slot);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(HERBLORE, 3);
    profile.set_skill_progress(HUNTING, 1, standard_xp_for_level(2) - 1.);
    profile
        .skill_loadouts
        .entry(HUNTING.into())
        .or_default()
        .trapless_enabled = true;
    let best = |profile: &PlayerProfile, seconds: f64, exclude: bool, max_upgrades| {
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: HUNTING.into(),
                level: 3,
                pin: None,
            },
            max_upgrades,
            setup_hours: seconds / 3600.,
            excluded_skills: if exclude {
                BTreeSet::from([HERBLORE.into()])
            } else {
                BTreeSet::new()
            },
            deep: true,
        };
        let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        report
            .fastest
            .unwrap_or_else(|| panic!("{:?}", report.rejected))
    };
    for direct in [
        best(&profile, 0., false, 1),
        best(&profile, 3., false, 1),
        best(&profile, 4., true, 1),
        best(&profile, 4., false, 0),
    ] {
        assert_eq!(direct.steps.len(), 1);
        assert_eq!(direct.setup_hours, 0.);
        assert!(direct.upgrades.is_empty());
    }
    let mut owned = profile.clone();
    owned.owned_pool.mark_owned(POTION);
    let free = best(&owned, 0., true, 0);
    assert_eq!(free.steps.len(), 2);
    assert_eq!(free.setup_hours, 0.);
    assert_eq!(free.upgrades.len(), 1);
    assert!(free.upgrades[0].starts_with("Equip "));

    let funded = best(&profile, 4., false, 1);
    assert_eq!(funded.steps.len(), 3, "{funded:?}");
    assert_eq!(funded.steps[0].step.skill_id, HUNTING);
    assert_eq!(funded.steps[1].step.skill_id, HERBLORE);
    assert_eq!(funded.steps[2].step.skill_id, HUNTING);
    assert_eq!(funded.upgrades.len(), 1);
    assert!((funded.setup_hours * 3600. - 4.).abs() < 1e-8);
    for (index, seconds) in [(0, 12.), (2, 4.)] {
        let step = &funded.steps[index].step;
        assert!((step.active_hours * 3600. - step.actions as f64 * seconds).abs() < 1e-8);
    }
}

fn cooking_mastery_potion_catalog(
    recipe_category: &str,
    potion_category: &str,
    potion_qty_per_craft: u64,
    cook_interval_ms: f64,
    potion_interval_delta_ms: f64,
    difficulty: f64,
) -> GameCatalog {
    use mi2_data::{
        CookingRecipe, ItemQty, MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, Skill,
    };

    const COOKING: &str = "MelvorBase:Cooking";
    const SLOT: &str = "MelvorBase:CookingPotion";
    const COOK_POT: &str = "MelvorBase:TestCookingPotion";

    let mut catalog = GameCatalog::default();
    for id in [COOKING, HERBLORE] {
        catalog.skills.insert(
            id.into(),
            Skill {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
    }
    catalog.toolbelt_slots.insert(
        SLOT.into(),
        ToolbeltSlot {
            id: SLOT.into(),
            display_name: "Cooking Potion".into(),
            skill_id: Some(COOKING.into()),
            fits_type: SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    let make_item = |id: &str, name: &str| Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    };
    for (id, name) in [
        ("test:RawChicken", "Raw Chicken"),
        ("test:Chicken", "Chicken"),
        ("test:RawBeef", "Raw Beef"),
        ("test:Beef", "Beef"),
    ] {
        catalog.items.insert(id.into(), make_item(id, name));
    }
    let mut potion_item = make_item(COOK_POT, "Test Cooking Potion");
    potion_item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: SLOT.into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:CookingAction".into(),
                    name: "FlatInterval".into(),
                },
                value: potion_interval_delta_ms,
                local_context: Some(json!({
                    "Component": {"Entity": COOKING, "Component": "Action"},
                    "Category": potion_category
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
        can_equip_quantity: true,
        consumes_on: vec![mi2_data::TypedData {
            kind: "MelvorBase:CookRecipe".into(),
            data: json!({
                "Component": {"Entity": COOKING, "Component": "Action"},
                "Category": potion_category
            }),
        }],
    });
    catalog.items.insert(COOK_POT.into(), potion_item);
    catalog.herblore_recipes.insert(
        "test:BrewCookPotion".into(),
        HerbloreRecipe {
            id: "test:BrewCookPotion".into(),
            display_name: "Test Cooking Potion".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 1.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: COOK_POT.into(),
                quantity: potion_qty_per_craft as i64,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![level_requirement(HERBLORE, 3)],
            display_requirements: vec![],
        },
    );
    for (rid, raw, out_id, name) in [
        (
            "test:CookChicken",
            "test:RawChicken",
            "test:Chicken",
            "Chicken",
        ),
        ("test:CookBeef", "test:RawBeef", "test:Beef", "Beef"),
    ] {
        catalog.cooking_recipes.insert(
            rid.into(),
            CookingRecipe {
                id: rid.into(),
                display_name: name.into(),
                icon: String::new(),
                category: Some(recipe_category.into()),
                subcategory: None,
                base_experience: 1.0,
                base_interval: cook_interval_ms,
                difficulty,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: raw.into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: out_id.into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.mastery_guild_categories.insert(
        "test:Novice".into(),
        MasteryGuildCategory {
            id: "test:Novice".into(),
            display_name: "Novice".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (tid, rid, label, qty) in [
        (
            "test:CookChickenTask",
            "test:CookChicken",
            "Cook 25 Chicken",
            25,
        ),
        ("test:CookBeefTask", "test:CookBeef", "Cook 25 Beef", 25),
    ] {
        catalog.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some(COOKING.into()),
                category: "test:Novice".into(),
                custom_description: Some(label.into()),
                goal: Some(json!({
                    "Type": "MelvorBase:CookRecipe",
                    "Data": {
                        "Component": {"Entity": COOKING, "Component": "Action"},
                        "Recipe": rid,
                        "MaxProgress": qty,
                        "UseOutputQuantity": true
                    }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    catalog.mastery_guild_ranks.insert(
        "test:ChefRank".into(),
        MasteryGuildRank {
            id: "test:ChefRank".into(),
            display_name: "Test Chef".into(),
            skill_id: Some(COOKING.into()),
            point_percent_required: 1.0,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn mastery_deplete_potion_never_brews_spurious_refill_across_multiple_tasks() {
    use mi2_data::profile::ConsumableSlotConfig;
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};

    const COOKING: &str = "MelvorBase:Cooking";
    const COOK_POT: &str = "MelvorBase:TestCookingPotion";
    // Difficulty 30 at Cooking 1 gives ~70% success so Chicken uses a stochastic
    // ~30–40 actions, exhausting an initial 40-potion stock right around the task
    // boundary and exposing any Deplete-mode buffer leak into Beef.
    let catalog = cooking_mastery_potion_catalog(
        "MelvorBase:BasicRecipes",
        "MelvorBase:BasicRecipes",
        12,
        3000.0,
        -1000.0,
        30.0,
    );
    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(HERBLORE, 3);
    profile.owned_pool.set_bank_quantity("test:RawChicken", 200);
    profile.owned_pool.set_bank_quantity("test:RawBeef", 200);
    profile.owned_pool.set_bank_quantity(COOK_POT, 40);
    profile.owned_pool.set_consumable_quantity(COOK_POT, 40);
    profile
        .skill_loadouts
        .entry(COOKING.into())
        .or_default()
        .potion = Some(ConsumableSlotConfig::new(COOK_POT, DepletionMode::Deplete));

    for deep in [false, true] {
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Mastery {
                skill_id: COOKING.into(),
                rank_id: Some("test:ChefRank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep,
        };
        let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        for route in [report.fastest.as_ref(), report.fewer_switches.as_ref()]
            .into_iter()
            .flatten()
        {
            assert!(
                route.steps.iter().all(|s| s.step.skill_id != HERBLORE),
                "Deplete potion must never trigger Herblore refills (deep={deep}): {:?}",
                route
                    .steps
                    .iter()
                    .map(|s| &s.step.label)
                    .collect::<Vec<_>>()
            );
            let used: u64 = route
                .steps
                .iter()
                .filter_map(|s| s.step.inputs.get(COOK_POT).copied())
                .sum();
            assert!(
                used <= 40,
                "Deplete potion must consume at most initial stock (40), got {used}"
            );
        }
    }

    // Switching the same loadout to SelfSustain must brew enough potions to cover
    // every Cooking action across both tasks.
    let mut sustained = profile.clone();
    sustained
        .skill_loadouts
        .get_mut(COOKING)
        .unwrap()
        .potion
        .as_mut()
        .unwrap()
        .depletion_mode = DepletionMode::SelfSustain;
    let req = PlannerRequest {
        profile: sustained,
        goal: Goal::Mastery {
            skill_id: COOKING.into(),
            rank_id: Some("test:ChefRank".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("rejected: {:?}", report.rejected));
    let cooking_actions: u64 = route
        .steps
        .iter()
        .filter(|s| s.step.skill_id == COOKING)
        .map(|s| s.step.actions)
        .sum();
    let potions_used: u64 = route
        .steps
        .iter()
        .filter_map(|s| s.step.inputs.get(COOK_POT).copied())
        .sum();
    let potions_brewed: u64 = route
        .steps
        .iter()
        .filter(|s| s.step.skill_id == HERBLORE)
        .filter_map(|s| s.step.outputs.get(COOK_POT).copied())
        .sum();
    assert!(
        potions_brewed > 0,
        "SelfSustain must brew additional potions"
    );
    assert_eq!(
        potions_used, cooking_actions,
        "SelfSustain must cover all Cooking actions"
    );
}

#[test]
fn mastery_paid_potion_upgrade_prices_full_stack_and_rejects_one_craft_stub() {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};

    const COOKING: &str = "MelvorBase:Cooking";
    const COOK_POT: &str = "MelvorBase:TestCookingPotion";
    // 50 deterministic Cooking actions (10s each = 500s without potion; 3s each = 150s with potion).
    // Brewing 3 potions takes 2s -> full 50-potion stack needs 17 crafts = 34s (saves 316s net!).
    let catalog = cooking_mastery_potion_catalog(
        "MelvorBase:BasicRecipes",
        "MelvorBase:BasicRecipes",
        3,
        10_000.0,
        -7_000.0,
        0.0,
    );
    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(HERBLORE, 3);
    profile.owned_pool.set_bank_quantity("test:RawChicken", 100);
    profile.owned_pool.set_bank_quantity("test:RawBeef", 100);

    // Generous setup budget: must choose the potion AND brew the full 50-potion stack.
    let full_req = PlannerRequest {
        profile: profile.clone(),
        goal: Goal::Mastery {
            skill_id: COOKING.into(),
            rank_id: Some("test:ChefRank".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 1,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let full_report = plan_route(&runner, &full_req, &SimJobToken::new()).unwrap();
    let full = full_report
        .fastest
        .unwrap_or_else(|| panic!("full rejected: {:?}", full_report.rejected));
    let brewed: u64 = full
        .steps
        .iter()
        .filter(|s| s.step.skill_id == HERBLORE)
        .filter_map(|s| s.step.outputs.get(COOK_POT).copied())
        .sum();
    let used: u64 = full
        .steps
        .iter()
        .filter_map(|s| s.step.inputs.get(COOK_POT).copied())
        .sum();
    assert!(
        brewed >= 50 && used == 50,
        "Expected full 50-potion stack across both tasks, got brewed={brewed}, used={used}, upgrades={:?}",
        full.upgrades
    );

    // Tight setup budget (4s): enough for 1 craft (2s, 3 potions) but NOT for the full stack (34s).
    // Must NOT recommend a 1-craft stub!
    let tight_req = PlannerRequest {
        setup_hours: 4.0 / 3600.0,
        ..full_req
    };
    let tight_report = plan_route(&runner, &tight_req, &SimJobToken::new()).unwrap();
    let tight = tight_report
        .fastest
        .unwrap_or_else(|| panic!("tight rejected: {:?}", tight_report.rejected));
    assert!(
        tight.steps.iter().all(|s| s.step.skill_id != HERBLORE),
        "Must not recommend a 1-craft potion stub when full stack exceeds setup budget: {:?}",
        tight.upgrades
    );
    assert!(tight.upgrades.is_empty());
}

#[test]
fn mastery_unused_category_potion_upgrade_is_rejected() {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};

    const COOKING: &str = "MelvorBase:Cooking";
    // Tasks are IntermediateRecipes, while the potion only boosts/consumes on BasicRecipes.
    let catalog = cooking_mastery_potion_catalog(
        "MelvorBase:IntermediateRecipes",
        "MelvorBase:BasicRecipes",
        3,
        10_000.0,
        -7_000.0,
        0.0,
    );
    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(HERBLORE, 3);
    profile.owned_pool.set_bank_quantity("test:RawChicken", 100);
    profile.owned_pool.set_bank_quantity("test:RawBeef", 100);

    let req = PlannerRequest {
        profile,
        goal: Goal::Mastery {
            skill_id: COOKING.into(),
            rank_id: Some("test:ChefRank".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 1,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("rejected: {:?}", report.rejected));
    assert!(
        route.steps.iter().all(|s| s.step.skill_id != HERBLORE),
        "Unused-category potion must never be brewed: {:?}",
        route.upgrades
    );
    assert!(route.upgrades.is_empty());
}

#[test]
fn mastery_without_upgrade_budget_does_not_distort_task_choice_for_unbudgeted_potion() {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};

    const COOKING: &str = "MelvorBase:Cooking";
    const COOK_POT: &str = "MelvorBase:TestCookingPotion";
    // Rank needs only 1 of 2 tasks (50% points):
    // - Chicken (BasicRecipes): 25 * 10s = 250s unboosted, 25 * 3s + 18s brew = 93s with potion.
    // - Beef (IntermediateRecipes): 25 * 6s = 150s unboosted, potion does not apply.
    let mut catalog = cooking_mastery_potion_catalog(
        "MelvorBase:BasicRecipes",
        "MelvorBase:BasicRecipes",
        3,
        10_000.0,
        -7_000.0,
        0.0,
    );
    let beef = catalog.cooking_recipes.get_mut("test:CookBeef").unwrap();
    beef.category = Some("MelvorBase:IntermediateRecipes".into());
    beef.base_interval = 6_000.0;
    catalog
        .mastery_guild_ranks
        .get_mut("test:ChefRank")
        .unwrap()
        .point_percent_required = 0.5;
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(HERBLORE, 3);
    profile.owned_pool.set_bank_quantity("test:RawChicken", 100);
    profile.owned_pool.set_bank_quantity("test:RawBeef", 100);

    // Zero upgrade budget: must NOT price Chicken with an unbudgeted SelfSustain potion
    // (which would pick Chicken and then run it unboosted in 250s instead of Beef in 150s).
    let baseline_req = PlannerRequest {
        profile: profile.clone(),
        goal: Goal::Mastery {
            skill_id: COOKING.into(),
            rank_id: Some("test:ChefRank".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let baseline = plan_route(&runner, &baseline_req, &SimJobToken::new())
        .unwrap()
        .fastest
        .expect("baseline route");
    assert!(baseline.steps.iter().all(|s| s.step.skill_id != HERBLORE));
    assert!(
        baseline
            .steps
            .iter()
            .any(|s| s.step.activity_id == "test:CookBeef"),
        "Without potion budget, planner must choose faster unboosted Beef (150s), got {:?}",
        baseline
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, &s.step.label))
            .collect::<Vec<_>>()
    );
    assert!(
        baseline
            .steps
            .iter()
            .all(|s| !s.step.label.contains("Test Cooking Potion")),
        "Unboosted baseline must not leak synthetic potion tag in step labels: {:?}",
        baseline
            .steps
            .iter()
            .map(|s| &s.step.label)
            .collect::<Vec<_>>()
    );

    // Generous deep upgrade budget: must select the paid full-stack potion + Chicken (~93s < 150s).
    let funded_req = PlannerRequest {
        max_upgrades: 1,
        setup_hours: 1.0,
        deep: true,
        ..baseline_req.clone()
    };
    let funded = plan_route(&runner, &funded_req, &SimJobToken::new())
        .unwrap()
        .fastest
        .expect("funded route");
    let brewed: u64 = funded
        .steps
        .iter()
        .filter(|s| s.step.skill_id == HERBLORE)
        .filter_map(|s| s.step.outputs.get(COOK_POT).copied())
        .sum();
    let used: u64 = funded
        .steps
        .iter()
        .filter_map(|s| s.step.inputs.get(COOK_POT).copied())
        .sum();
    assert!(
        brewed >= 25 && used == 25,
        "Funded deep route should brew and use full 25-potion stack for Chicken, got brewed={brewed}, used={used}"
    );
    assert!(
        !funded.upgrades.is_empty(),
        "Funded potion must be recorded as an upgrade"
    );
    assert!(
        funded.hours < baseline.hours,
        "Funded potion route ({:.4}h) must beat unboosted Beef ({:.4}h)",
        funded.hours,
        baseline.hours
    );

    // Tight setup budget (4s): must reject the 18s potion stack and pick unboosted Beef (150s).
    let tight_req = PlannerRequest {
        setup_hours: 4.0 / 3600.0,
        ..funded_req
    };
    let tight = plan_route(&runner, &tight_req, &SimJobToken::new())
        .unwrap()
        .fastest
        .expect("tight route");
    assert!(tight.steps.iter().all(|s| s.step.skill_id != HERBLORE));
    assert!(tight.upgrades.is_empty());
    assert!(
        tight
            .steps
            .iter()
            .any(|s| s.step.activity_id == "test:CookBeef")
    );
}

#[test]
fn level_paid_potion_upgrade_sizes_full_stack_across_multi_tier_batches() {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};

    const COOKING: &str = "MelvorBase:Cooking";
    const COOK_POT: &str = "MelvorBase:TestCookingPotion";
    // Multi-tier Level goal (Cooking 1 -> 5):
    // - Tier 1: CookChicken (req Cooking 1, 10 XP/action, 10s -> 3s with potion) trains Lv 1 -> 3.
    // - Tier 2: CookBeef (req Cooking 3, 25 XP/action, 10s -> 3s with potion) trains Lv 3 -> 5.
    // Previously `plan_potion_stock` simulated ONLY the final batch (CookBeef, req Lv 3) from the
    // starting Lv 1 profile, failing requirements (0 actions -> PotionPlan::Unused) and silently
    // dropping the valid paid potion upgrade.
    let mut catalog = cooking_mastery_potion_catalog(
        "MelvorBase:BasicRecipes",
        "MelvorBase:BasicRecipes",
        3,
        10_000.0,
        -7_000.0,
        0.0,
    );
    let chicken = catalog.cooking_recipes.get_mut("test:CookChicken").unwrap();
    chicken.base_experience = 10.0;
    let beef = catalog.cooking_recipes.get_mut("test:CookBeef").unwrap();
    beef.base_experience = 25.0;
    beef.requirements = vec![level_requirement(COOKING, 3)];
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(HERBLORE, 3);
    profile.owned_pool.set_bank_quantity("test:RawChicken", 500);
    profile.owned_pool.set_bank_quantity("test:RawBeef", 500);

    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: COOKING.into(),
            level: 5,
            pin: None,
        },
        max_upgrades: 1,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let fastest = report
        .fastest
        .unwrap_or_else(|| panic!("rejected: {:?}", report.rejected));
    let cooking_actions: u64 = fastest
        .steps
        .iter()
        .filter(|s| s.step.skill_id == COOKING)
        .map(|s| s.step.actions)
        .sum();
    let brewed: u64 = fastest
        .steps
        .iter()
        .filter(|s| s.step.skill_id == HERBLORE)
        .filter_map(|s| s.step.outputs.get(COOK_POT).copied())
        .sum();
    let used: u64 = fastest
        .steps
        .iter()
        .filter_map(|s| s.step.inputs.get(COOK_POT).copied())
        .sum();
    assert!(
        fastest
            .steps
            .iter()
            .any(|s| s.step.activity_id == "test:CookChicken")
            && fastest
                .steps
                .iter()
                .any(|s| s.step.activity_id == "test:CookBeef"),
        "Expected multi-tier Cooking route across both Chicken and Beef: {:?}",
        fastest
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, s.step.actions))
            .collect::<Vec<_>>()
    );
    assert!(
        brewed >= cooking_actions && used == cooking_actions && cooking_actions > 10,
        "Expected full-stack potion covering both Level tiers: actions={cooking_actions}, brewed={brewed}, used={used}, upgrades={:?}",
        fastest.upgrades
    );
    assert!(!fastest.upgrades.is_empty());

    // Tight budget (4s) allows 1 craft (2s) but NOT the full multi-tier stack -> must reject stub!
    let tight = plan_route(
        &runner,
        &PlannerRequest {
            setup_hours: 4.0 / 3600.0,
            ..req
        },
        &SimJobToken::new(),
    )
    .unwrap()
    .fastest
    .expect("tight route");
    assert!(tight.steps.iter().all(|s| s.step.skill_id != HERBLORE));
    assert!(tight.upgrades.is_empty());
}
