//! Deterministic account payback, with no external catalog or save.
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::{
    ArtisanRecipe, AstrologyConstellation, AstrologyNode, ComponentModifier, CurrencyQty,
    GameCatalog, Item, ItemCapabilities, ModifierBundle, Skill, StatKey, ToolbeltCapability,
    ToolbeltSlot,
};
use mi2_sim::planner::{Goal, NextAdvice, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::standard_xp_for_level;
use serde_json::json;
use std::sync::Arc;

const SMITHING: &str = "MelvorBase:Smithing";
const CRAFTING: &str = "MelvorBase:Crafting";
const TOOL: &str = "test:Hammer";
const CONSTELLATION: &str = "test:Constellation";
const FULL_GAP: f64 = 36_000.;

fn double_xp(skills: &[&str]) -> ModifierBundle {
    ModifierBundle {
        component: skills
            .iter()
            .map(|skill| ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Experience".into(),
                    name: "PercentXPGained".into(),
                },
                value: 1.,
                local_context: Some(json!({"Component":{"Entity":skill,"Component":"Experience"}})),
                from_context: None,
                condition: None,
                scaling: None,
            })
            .collect(),
        ..Default::default()
    }
}

fn fixture(skills: &[&str], gap: f64) -> (GameCatalog, PlannerRequest) {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    for &id in skills {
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
        profile.set_skill_progress(id, 98, standard_xp_for_level(99) - gap);
        // One hour per full gap at 100 XP every ten seconds.
        let recipe = ArtisanRecipe {
            id: format!("{id}Practice"),
            skill_id: id.into(),
            display_name: format!("Practice {id}"),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.,
            base_interval: 10_000.,
            steps: 1,
            ingredients: Default::default(),
            products: vec![],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        };
        catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
    }
    (
        catalog,
        PlannerRequest {
            profile,
            goal: Goal::Next {},
            max_upgrades: 1,
            setup_hours: 1.,
            deep: true,
            excluded_skills: Default::default(),
        },
    )
}

fn advice(mut catalog: GameCatalog, req: &PlannerRequest) -> NextAdvice {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    let report = plan_route(&runner, req, &SimJobToken::new()).unwrap();
    assert!(report.fastest.is_some(), "{:?}", report.rejected);
    let result = report.next.unwrap();
    assert!(!result.useful_xp.is_empty());
    result
}

fn add_tool(catalog: &mut GameCatalog) {
    let slot = "test:HammerSlot";
    catalog.toolbelt_slots.insert(
        slot.into(),
        ToolbeltSlot {
            id: slot.into(),
            display_name: "Hammer".into(),
            skill_id: Some(SMITHING.into()),
            fits_type: slot.into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        TOOL.into(),
        Item {
            id: TOOL.into(),
            display_name: "Practice Hammer".into(),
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
                    bonuses: Some(double_xp(&[SMITHING])),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
}

fn add_study(catalog: &mut GameCatalog) {
    let minor = "test:Practice";
    catalog.astrology_nodes.insert(
        minor.into(),
        AstrologyNode {
            id: minor.into(),
            display_name: "Practice".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(double_xp(&[SMITHING, CRAFTING])),
            unlock_requirements: vec![],
        },
    );
    catalog.astrology_constellations.insert(
        CONSTELLATION.into(),
        AstrologyConstellation {
            id: CONSTELLATION.into(),
            display_name: "Constellation".into(),
            icon: String::new(),
            category: None,
            base_experience: 2.0,
            base_interval: 10_000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![30],
            minor_nodes: vec![minor.into()],
            minor_nodes_per_major_node: 2,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
}

#[test]
fn owned_hammer_pays_back_even_without_a_detour_budget() {
    let (mut catalog, mut req) = fixture(&[SMITHING], FULL_GAP);
    add_tool(&mut catalog);
    req.max_upgrades = 0;
    req.setup_hours = 0.;
    req.profile.owned_pool.set_bank_quantity(TOOL, 1);
    let result = advice(catalog, &req);
    assert!(result.upgrades_checked > 0);
    let upgrade = result.upgrade.expect("equip the banked hammer");
    assert!(
        upgrade
            .labels
            .iter()
            .any(|label| label.contains("Practice Hammer"))
    );
    assert_eq!(upgrade.affected_skills, [SMITHING]);
    assert_eq!(upgrade.setup_hours, 0.);
    assert!((upgrade.saved_hours - 0.5).abs() < 1e-6);
    assert_eq!(upgrade.net_hours, upgrade.saved_hours);
}

#[test]
fn shared_study_saves_half_an_hour_per_skill_and_costs_one_minute_once() {
    let (mut catalog, req) = fixture(&[SMITHING, CRAFTING], FULL_GAP);
    add_study(&mut catalog);
    let result = advice(catalog, &req);
    assert!(result.upgrades_checked > 0);
    let mut upgrade = result.upgrade.expect("study for both remaining skills");
    assert!(
        upgrade
            .labels
            .iter()
            .any(|label| label.contains("Practice"))
    );
    upgrade.affected_skills.sort();
    assert_eq!(upgrade.affected_skills, [CRAFTING, SMITHING]);
    // Six ten-second actions unlock the node at 30 Knowledge.
    assert!((upgrade.setup_hours - 1. / 60.).abs() < 1e-6);
    assert!((upgrade.saved_hours - 1.).abs() < 1e-6);
    assert!((upgrade.net_hours - 59. / 60.).abs() < 1e-6);
}

#[test]
fn study_is_declined_when_only_twenty_seconds_can_be_saved() {
    let (mut catalog, req) = fixture(&[SMITHING], 400.);
    add_study(&mut catalog);
    let result = advice(catalog, &req);
    assert!(result.upgrade.is_none());
    assert_eq!(result.useful_xp[SMITHING], 400.);
}

#[test]
fn worthwhile_study_still_requires_both_budgets() {
    for (count, hours) in [(0, 1.), (1, 0.)] {
        let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING], FULL_GAP);
        add_study(&mut catalog);
        req.max_upgrades = count;
        req.setup_hours = hours;
        assert!(
            advice(catalog, &req).upgrade.is_none(),
            "count={count}, hours={hours}"
        );
    }
}

fn add_shop(catalog: &mut GameCatalog, bonus: ModifierBundle) {
    use mi2_data::{CostBundle, Currency, ShopProvides, ShopPurchase};
    let gp = "MelvorBase:GoldPieces";
    catalog.currencies.insert(
        gp.into(),
        Currency {
            id: gp.into(),
            display_name: "Gold".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.shop_purchases.insert(
        "test:Scope".into(),
        ShopPurchase {
            id: "test:Scope".into(),
            display_name: "Practice Telescope".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: gp.into(),
                    quantity: 20,
                }],
            },
            provides: ShopProvides {
                bonuses: Some(bonus),
                ..Default::default()
            },
        },
    );
}

fn knowledge_bonus() -> ModifierBundle {
    ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:AstrologyAction".into(),
                name: "PercentKnowledge".into(),
            },
            value: 1.,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    }
}

#[test]
fn taking_each_minor_when_ready_speeds_up_the_major_unlock() {
    let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING], FULL_GAP);
    add_study(&mut catalog);
    let mut first = catalog.astrology_nodes["test:Practice"].clone();
    let mut major = first.clone();
    major.id = "test:Major".into();
    major.node_type = "Major".into();
    major.display_name = "Major reward".into();
    major.bonuses = Some(double_xp(&[SMITHING]));
    first.bonuses = Some(double_xp(&[CRAFTING]));
    let mut second = first.clone();
    second.bonuses = None;
    second.id = "test:Second".into();
    second.display_name = "Second".into();
    let constellation = catalog
        .astrology_constellations
        .get_mut(CONSTELLATION)
        .unwrap();
    constellation.minor_node_unlock_knowledge = vec![10, 30];
    constellation.minor_nodes.push(second.id.clone());
    constellation.major_nodes = vec![major.id.clone()];
    constellation.per_minor_node_bonuses = Some(knowledge_bonus());
    for node in [first, second, major] {
        catalog.astrology_nodes.insert(node.id.clone(), node);
    }

    // The first two actions earn 5 each. Claiming the first minor at 10
    // doubles the next two, reaching 30 in 40s instead of 60s.
    req.max_upgrades = 3;
    req.setup_hours = 45. / 3600.;
    let upgrade = advice(catalog, &req).upgrade.unwrap();
    assert_eq!(upgrade.labels.len(), 2);
    assert!(upgrade.labels[0].contains("10 Knowledge"));
    assert!(upgrade.labels[1].contains("30 Knowledge"));
    assert!(upgrade.labels[1].contains("Major reward"));
    assert_eq!(upgrade.affected_skills, [CRAFTING, SMITHING]);
    assert!((upgrade.saved_hours - 1.).abs() < 1e-8);
    assert!((upgrade.setup_hours - 40. / 3600.).abs() < 1e-8);
}

#[test]
fn knowledge_only_tool_can_make_a_second_upgrade_worthwhile() {
    let (mut catalog, mut req) = fixture(&[SMITHING, "MelvorBase:Astrology"], FULL_GAP);
    req.profile.set_skill_level("MelvorBase:Astrology", 99);
    add_study(&mut catalog);
    add_shop(&mut catalog, knowledge_bonus());
    // Study normally needs 60s. A Knowledge bonus cuts this to 30s and
    // warrants buying the telescope even with Astrology already maxed.
    req.max_upgrades = 2;
    req.setup_hours = 45. / 3600.;
    let gp = "MelvorBase:GoldPieces";
    req.profile.owned_pool.set_currency(gp, 19);
    assert!(advice(catalog.clone(), &req).upgrade.is_none());
    req.profile.owned_pool.set_currency(gp, 20);
    let result = advice(catalog.clone(), &req);
    let upgrade = result.upgrade.expect("buy the telescope before studying");
    assert_eq!(upgrade.labels.len(), 2);
    assert!(upgrade.labels[0].contains("Practice Telescope"));
    assert!(upgrade.labels[1].contains("Study"));
    assert!((upgrade.setup_hours - 30. / 3600.).abs() < 1e-8);
    assert_eq!(upgrade.affected_skills, [SMITHING]);
    assert_eq!(req.profile.owned_pool.currency(gp), 20);
    req.excluded_skills.insert("MelvorBase:Astrology".into());
    assert!(advice(catalog, &req).upgrade.is_none());
}

#[test]
fn overlapping_boosts_are_measured_together_and_quick_is_provisional() {
    let (mut catalog, mut req) = fixture(&[SMITHING], FULL_GAP);
    add_tool(&mut catalog);
    add_study(&mut catalog);
    req.profile.owned_pool.set_bank_quantity(TOOL, 1);
    req.deep = false;
    let fast = advice(catalog.clone(), &req);
    assert!(fast.upgrade.is_none());
    req.deep = true;
    let result = advice(catalog, &req).upgrade.unwrap();
    assert_eq!(result.labels.len(), 2);
    // Two additive 100% boosts give 3x XP. Adding two standalone
    // half-hour savings would claim that no training is left.
    assert!((result.saved_hours - 2. / 3.).abs() < 1e-8);
    assert!((result.setup_hours - 1. / 60.).abs() < 1e-8);
}

#[test]
fn future_recipe_reduces_the_remaining_payoff() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    let (mut catalog, mut req) = fixture(&[SMITHING], FULL_GAP);
    add_tool(&mut catalog);
    req.profile.owned_pool.set_bank_quantity(TOOL, 1);
    req.profile
        .set_skill_progress(SMITHING, 97, standard_xp_for_level(98) - 1_000.);
    let mut better = catalog.artisan_recipes.values().next().unwrap().clone();
    better.id = "test:Fast".into();
    better.base_experience = 1000.;
    better.requirements = vec![Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SMITHING.into(),
            level: 98,
        },
    }];
    catalog.artisan_recipes.insert(better.id.clone(), better);
    let result = advice(catalog, &req).upgrade.unwrap();
    let gap = standard_xp_for_level(99) - standard_xp_for_level(98);
    let saved = 5. + (gap / 1000.).ceil() - (gap / 2000.).ceil();
    assert!((result.saved_hours - saved * 10. / 3600.).abs() < 1e-8);
}

#[test]
fn actual_prerequisite_training_is_charged_and_can_be_excluded() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING], FULL_GAP);
    add_tool(&mut catalog);
    req.profile.owned_pool.set_bank_quantity(TOOL, 1);
    req.profile
        .set_skill_progress(CRAFTING, 97, standard_xp_for_level(98) - 1_000.);
    catalog
        .toolbelt_slots
        .values_mut()
        .next()
        .unwrap()
        .unlock_requirements = vec![Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: CRAFTING.into(),
            level: 98,
        },
    }];
    let result = advice(catalog.clone(), &req);
    let upgrade = result.upgrade.expect("The hammer is worth 100s of prep");
    assert!((upgrade.setup_hours - 100. / 3600.).abs() < 1e-9);
    assert_eq!(result.useful_xp[CRAFTING], 1_000.);
    assert_eq!(result.useful_xp[SMITHING], FULL_GAP);
    req.excluded_skills.insert(CRAFTING.into());
    assert!(advice(catalog, &req).upgrade.is_none());
}
