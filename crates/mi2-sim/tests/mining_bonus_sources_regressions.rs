use std::sync::Arc;

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ChanceItemQty, ComponentModifier, CurrencyQty, GameCatalog, Item, ItemQty, MiningRecipe,
    ModifierBundle, StatKey, ToolbeltCapability,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::runner::{SimJobToken, SimRunner};
use serde_json::json;

const SKILL: &str = "MelvorBase:Mining";
const ROCK: &str = "MelvorBase:TestRock";
const OTHER_ROCK: &str = "MelvorBase:LockedRock";
const ORE: &str = "MelvorBase:TestOre";
const STONE: &str = "MelvorBase:TestStone";
const ESSENCE: &str = "MelvorBase:TestEssence";
const TOOL: &str = "MelvorBase:TestPickaxe";
const SLOT: &str = "MelvorBase:PickaxeSlot";

#[test]
fn mining_indexes_real_routes_and_preserves_unconditional_quantity() {
    let catalog = catalog();
    let profile = PlayerProfile::default();
    let ore = catalog
        .acquisition_index
        .sources_for_item(ORE, &profile, false);
    assert_eq!(ore[0].source_id, format!("gather:{SKILL}:{ROCK}"));
    assert_eq!(ore[0].expected_quantity_per_action, Some(2.25));
    assert_eq!(ore.len(), 2);

    let stone = catalog
        .acquisition_index
        .sources_for_item(STONE, &profile, true);
    let gathering: Vec<_> = stone
        .iter()
        .filter(|source| matches!(source.kind, SourceKind::Gathering { .. }))
        .collect();
    assert_eq!(gathering.len(), 2);
    assert!(
        gathering
            .iter()
            .all(|source| source.expected_quantity_per_action.is_none())
    );
    assert!(gathering.iter().any(|source| {
        source.source_id == format!("gather:{SKILL}:{ROCK}") && source.status.is_unlocked()
    }));
    assert!(gathering.iter().any(|source| {
        source.source_id == format!("gather:{SKILL}:{OTHER_ROCK}") && !source.status.is_unlocked()
    }));
}

#[test]
fn global_mining_bonuses_require_the_equipped_proc_and_feed_real_routes() {
    let catalog = Arc::new(catalog());
    let bare = PlayerProfile::default();
    let equipped = equipped_profile();

    for item in [STONE, ESSENCE] {
        let empty = run(&catalog, &bare, item);
        assert_eq!(empty.output_quantity, 0.0);
        assert_eq!(empty.root.source_id, "bank_stock");

        let stocked = run(&catalog, &equipped, item);
        assert_eq!(stocked.root.source_id, format!("gather:{SKILL}:{ROCK}"));
        assert!(stocked.output_quantity >= 10.0, "{stocked:#?}");
    }
}

#[test]
fn a_stone_bonus_does_not_unlock_essence_routes() {
    let mut catalog = catalog();
    catalog
        .items
        .get_mut(TOOL)
        .unwrap()
        .capabilities
        .toolbelt
        .as_mut()
        .unwrap()
        .bonuses
        .as_mut()
        .unwrap()
        .component
        .retain(|modifier| modifier.stat.name == "StoneItemChance");
    let catalog = Arc::new(catalog);
    let profile = equipped_profile();

    assert!(run(&catalog, &profile, STONE).output_quantity >= 10.0);
    assert_eq!(run(&catalog, &profile, ESSENCE).output_quantity, 0.0);
}

fn equipped_profile() -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    let mut loadout = SkillLoadout::default();
    loadout.toolbelt.insert(SLOT.into(), TOOL.into());
    profile.skill_loadouts.insert(SKILL.into(), loadout);
    profile.owned_pool.set_bank_quantity(TOOL, 1);
    profile
}

fn catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in [ORE, STONE, ESSENCE, TOOL] {
        catalog.items.insert(
            id.into(),
            Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
    }
    catalog.items.get_mut(TOOL).unwrap().capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: SLOT.into(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            component: ["StoneItemChance", "EssenceItemChance"]
                .into_iter()
                .map(|name| ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:MiningAction".into(),
                        name: name.into(),
                    },
                    value: 1.0,
                    local_context: Some(json!({"Component":{"Entity":SKILL,"Component":"Action"}})),
                    from_context: None,
                    condition: None,
                    scaling: None,
                })
                .collect(),
            ..Default::default()
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    catalog
        .mining_stone_items
        .extend([STONE.into(), ORE.into()]);
    catalog.mining_essence_items.push(ESSENCE.into());
    let starter = MiningRecipe {
        id: ROCK.into(),
        display_name: "Test Rock".into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 1.0,
        base_interval: 1000.0,
        base_product_chance: 1.0,
        product: ItemQty {
            item_id: ORE.into(),
            quantity: 2,
        },
        random_products_per_hit: vec![ChanceItemQty {
            item_id: ORE.into(),
            chance: 0.25,
            quantity: 1,
            is_collectable: false,
        }],
        bar_item: None,
        stone_item: Some(STONE.into()),
        essence_item: None,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    };
    let locked = MiningRecipe {
        id: OTHER_ROCK.into(),
        requirements: vec![Requirement {
            kind: RequirementKind::Level {
                skill_id: SKILL.into(),
                level: 50,
            },
            is_or: false,
        }],
        ..starter.clone()
    };
    catalog.mining_recipes.insert(ROCK.into(), starter);
    catalog.mining_recipes.insert(OTHER_ROCK.into(), locked);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

fn run(
    catalog: &Arc<GameCatalog>,
    profile: &PlayerProfile,
    item: &str,
) -> mi2_sim::chain::ChainSimulationReport {
    let mut request = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: item.into(),
        },
    );
    request.mode = CalcMode::TargetQuantity(10);
    request.objective = ObjectiveMetric::FastestTime;
    request.stage1_trials = 4;
    request.stage2_trials = 4;
    let runner = SimRunner::new(Arc::clone(catalog), profile.clone());
    runner
        .run_chain_two_stage(&request, &SimJobToken::new(), |_| {})
        .unwrap()
}
