use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::{GameCatalog, MasteryGuildRank, MasteryGuildTask, load_catalog_from_str};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget, NodeReport,
    ObjectiveMetric, RateDenominator,
};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::{
    SkillActionTarget, SkillSimConfig, StopCondition, StopReason, simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn rebuild(catalog: &mut GameCatalog) {
    catalog.acquisition_index = AcquisitionIndex::build(catalog);
}

fn nodes(report: &ChainSimulationReport) -> impl Iterator<Item = &NodeReport> {
    let mut stack = vec![&report.root];
    std::iter::from_fn(move || {
        let node = stack.pop()?;
        stack.extend(&node.children);
        Some(node)
    })
}

fn run_chain(catalog: &GameCatalog, mut req: ChainRequest) -> ChainSimulationReport {
    req.stage1_trials = 16;
    req.stage2_trials = 16;
    let runner = SimRunner::new(Arc::new(catalog.clone()), req.profile.clone());
    runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

fn base_catalog(extra: serde_json::Value) -> GameCatalog {
    let mut objects = json!({
        "SkillNavigationOption": [
            {"Id": "Thieving", "Entity": "MelvorBase:Thieving", "DisplayName": "Thieving"},
            {"Id": "Hitpoints", "Entity": "MelvorBase:Hitpoints", "DisplayName": "Hitpoints", "Category": "MelvorBase:Combat"},
            {"Id": "Crafting", "Entity": "MelvorBase:Crafting", "DisplayName": "Crafting"}
        ],
        "Currency": [
            {"Id": "GoldPieces", "DisplayName": "GP"}
        ],
        "ToolbeltSlotType": [
            {"Id": "ThievingTool", "DisplayName": "Thieving Tool"},
            {"Id": "ThievingUtility", "DisplayName": "Thieving Utility"},
            {"Id": "ThievingPassSlot", "DisplayName": "Thieving Pass"},
            {"Id": "ThievingPotionSlot", "DisplayName": "Thieving Potion"}
        ],
        "Item": [
            {
                "Id": "Lockpick",
                "DisplayName": "Lockpick",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 1},
                "Capabilities": {
                    "MelvorBase:Toolbelt": {
                        "FitsInSlot": "MelvorBase:ThievingTool",
                        "CanEquipQuantity": true,
                        "ConsumesOn": [{
                            "Type": "MelvorBase:ThievingActionPerformed",
                            "Data": {
                                "Component": {"Entity": "MelvorBase:Thieving", "Component": "Action"},
                                "RecipeType": "MelvorBase:Chest"
                            }
                        }]
                    }
                }
            },
            {
                "Id": "MasterKey",
                "DisplayName": "Master Key",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 1},
                "Capabilities": {
                    "MelvorBase:Toolbelt": {
                        "FitsInSlot": "MelvorBase:ThievingTool",
                        "CanEquipQuantity": false,
                        "ConsumesOn": []
                    }
                }
            },
            {
                "Id": "Torch",
                "DisplayName": "Torch",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 1},
                "Capabilities": {
                    "MelvorBase:Toolbelt": {
                        "FitsInSlot": "MelvorBase:ThievingUtility",
                        "CanEquipQuantity": true,
                        "ConsumesOn": [{
                            "Type": "MelvorBase:ThievingActionPerformed",
                            "Data": {
                                "Component": {"Entity": "MelvorBase:Thieving", "Component": "Action"},
                                "RecipeType": "MelvorBase:Chest"
                            }
                        }]
                    }
                }
            },
            {
                "Id": "GuildPass",
                "DisplayName": "Guild Pass",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 1},
                "Capabilities": {
                    "MelvorBase:Toolbelt": {
                        "FitsInSlot": "MelvorBase:ThievingPassSlot",
                        "CanEquipQuantity": true,
                        "ConsumesOn": [{
                            "Type": "MelvorBase:ThievingActionPerformed",
                            "Data": {
                                "Component": {"Entity": "MelvorBase:Thieving", "Component": "Action"},
                                "RecipeType": "MelvorBase:Chest"
                            }
                        }]
                    }
                }
            },
            {
                "Id": "ThievingPotion",
                "DisplayName": "Thieving Potion",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 1},
                "Capabilities": {
                    "MelvorBase:Toolbelt": {
                        "FitsInSlot": "MelvorBase:ThievingPotionSlot",
                        "CanEquipQuantity": true,
                        "ConsumesOn": [{
                            "Type": "MelvorBase:ThievingActionPerformed",
                            "Data": {
                                "Component": {"Entity": "MelvorBase:Thieving", "Component": "Action"}
                            }
                        }]
                    }
                }
            },
            {
                "Id": "ThugChestKeyHalfB",
                "DisplayName": "Thug Chest Key Half (b)",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 10}
            },
            {
                "Id": "ThugChestKeyHalfA",
                "DisplayName": "Thug Chest Key Half (a)",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 10}
            },
            {
                "Id": "ThugChestKey",
                "DisplayName": "Thug Chest Key",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 50}
            },
            {
                "Id": "CommonLoot",
                "DisplayName": "Common Loot",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 1}
            },
            {
                "Id": "Apple",
                "DisplayName": "Apple",
                "SellsFor": {"Currency": "MelvorBase:GoldPieces", "Quantity": 1},
                "Capabilities": {
                    "MelvorBase:Food": {"BaseHealing": 100}
                }
            }
        ],
        "ThievingLocation": [
            {"Id": "Town", "DisplayName": "Town"}
        ],
        "Quest": [{
            "Id": "Supplies",
            "DisplayName": "Starter supplies",
            "Rewards": {"Items": [
                {"Item": "MelvorBase:MasterKey", "Quantity": 1},
                {"Item": "MelvorBase:Apple", "Quantity": 1},
                {"Item": "MelvorBase:ThievingPotion", "Quantity": 1}
            ]}
        }],
        "ThievingRecipe": [
            {
                "Id": "Bandit",
                "DisplayName": "Bandit",
                "Category": "MelvorBase:Town",
                "RecipeType": "MelvorBase:Npc",
                "Stages": 1,
                "Damage": 0,
                "Perception": 0,
                "BaseExperience": 5,
                "BaseInterval": 1000,
                "BaseCurrencyLootChance": 0,
                "BaseCommonLootChance": 1,
                "BaseRareLootChance": 0,
                "CommonDropTable": [
                    {"Item": "MelvorBase:Lockpick", "MinQuantity": 2, "MaxQuantity": 2, "Weight": 1}
                ]
            },
            {
                "Id": "LockedThugChest",
                "DisplayName": "Locked Thug Chest",
                "Category": "MelvorBase:Town",
                "RecipeType": "MelvorBase:Chest",
                "Stages": 3,
                "Damage": 0,
                "Perception": 0,
                "BaseExperience": 30,
                "BaseInterval": 1000,
                "BaseCurrencyLootChance": 0,
                "BaseCommonLootChance": 1,
                "BaseRareLootChance": 0.08,
                "CommonDropTable": [
                    {"Item": "MelvorBase:CommonLoot", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 1}
                ],
                "RareDropTable": [
                    {"Item": "MelvorBase:ThugChestKeyHalfB", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 1}
                ],
                "AccessRequirements": [
                    {
                        "Type": "MelvorBase:ToolbeltItemEquipped",
                        "Data": {
                            "Component": {"Entity": "MelvorBase:Thieving"},
                            "Item": "MelvorBase:Lockpick",
                            "Quantity": 1
                        }
                    }
                ]
            }
        ]
    });
    // Both halves must have a real source at catalog construction or Tier 1
    // correctly removes the assembled key as unreachable.
    if extra.get("ItemUpgrade").is_some() {
        let bandit = &mut objects["ThievingRecipe"][0];
        bandit["BaseRareLootChance"] = json!(0.25);
        bandit["RareDropTable"] = json!([
            {"Item": "MelvorBase:ThugChestKeyHalfA", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 1}
        ]);
    }
    if let Some(extra_map) = extra.as_object() {
        let obj_map = objects.as_object_mut().unwrap();
        for (k, v) in extra_map {
            obj_map.insert(k.clone(), v.clone());
        }
    }
    let root = json!({
        "Namespace": "MelvorBase",
        "Objects": objects
    });
    load_catalog_from_str(&root.to_string(), "", Default::default()).unwrap()
}

fn profile_with_lockpick(stock: u64) -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 30);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Crafting", 30);
    if stock > 0 {
        profile
            .owned_pool
            .set_consumable_quantity("MelvorBase:Lockpick", stock);
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Lockpick", stock);
    }
    let mut loadout = SkillLoadout::default();
    loadout.toolbelt.insert(
        "MelvorBase:ThievingTool".into(),
        "MelvorBase:Lockpick".into(),
    );
    loadout.extra_consumables.insert(
        "MelvorBase:ThievingTool".into(),
        ConsumableSlotConfig::new("MelvorBase:Lockpick", DepletionMode::Deplete),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), loadout);
    profile
}

#[test]
fn preview_keeps_the_funded_source_when_the_tool_must_be_farmed_first() {
    let p = profile_with_lockpick(0);
    let r = SimRunner::new(Arc::new(base_catalog(json!({}))), p.clone());
    let t = SimJobToken::new();
    let mut q = ChainRequest::new(
        p,
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    q.mode = CalcMode::TargetQuantity(1);
    q.objective = ObjectiveMetric::FastestTime;
    q.stage1_trials = 16;
    q.stage2_trials = 16;
    let a = r.run_chain_two_stage(&q, &t, |_| {}).unwrap();
    assert_eq!(a.goal_completed_trials, Some(16));
    let rows = r
        .preview_node_alternatives(&q, &a.root.node_path, &t)
        .unwrap();
    assert!(rows.iter().any(|v| v.is_current_selection
        && v.source_id == a.root.source_id
        && v.blocked_reason.is_none()));
}

#[test]
fn rare_key_tail_promotes_configured_lockpick_and_passes_planner_validation() {
    let catalog = base_catalog(json!({}));
    let profile = profile_with_lockpick(3);

    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    req.denominator = RateDenominator::WallClockMax;

    let report = run_chain(&catalog, req);
    assert_eq!(report.goal_completed_trials, Some(report.trials_completed));
    assert_eq!(
        report.root.source_id,
        "gather:MelvorBase:Thieving:MelvorBase:LockedThugChest"
    );
    let lockpick_node = nodes(&report)
        .find(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable)
        .expect("lockpick self-sustain child node");
    assert_eq!(
        lockpick_node.source_id,
        "gather:MelvorBase:Thieving:MelvorBase:Bandit"
    );
    assert!(
        lockpick_node.qty_from_bank > 0.0 && lockpick_node.qty_from_bank <= 3.0,
        "current bank stock must be drawn first"
    );
    assert!(lockpick_node.qty_farmed > 0.0);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let plan_req = PlannerRequest {
        profile,
        goal: Goal::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
            quantity: 1,
            final_bank: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: Default::default(),
        deep: false,
    };
    let plan_report = plan_route(&runner, &plan_req, &SimJobToken::new()).unwrap();
    let route = plan_report
        .fastest
        .expect("safe replenishable lockpicks must pass 5/5 validation");
    assert!(plan_report.validated >= 1);
    assert!(
        route.hours > 0.0,
        "route time must include chest + lockpick procurement"
    );
}

#[test]
fn zero_stock_eligibility_unlocks_when_sources_exist_and_respects_locks() {
    let mut catalog = base_catalog(json!({}));
    let profile = profile_with_lockpick(0);

    // 1. Zero stock + unlocked Bandit -> eligible & completes for both Item and SkillAction goals.
    let mut item_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    item_req.mode = CalcMode::TargetQuantity(1);
    item_req.objective = ObjectiveMetric::FastestTime;
    let item_rep = run_chain(&catalog, item_req.clone());
    assert_eq!(
        item_rep.root.source_id,
        "gather:MelvorBase:Thieving:MelvorBase:LockedThugChest"
    );
    assert!(item_rep.root.requirement_status.is_unlocked());
    assert_eq!(
        item_rep.goal_completed_trials,
        Some(item_rep.trials_completed)
    );

    let mut action_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "MelvorBase:LockedThugChest".into(),
        }),
    );
    action_req.mode = CalcMode::TargetQuantity(2);
    let action_rep = run_chain(&catalog, action_req.clone());
    assert!(action_rep.root.requirement_status.is_unlocked());
    assert_eq!(
        action_rep.goal_completed_trials,
        Some(action_rep.trials_completed)
    );

    // 2. Zero stock + Lockpick unequipped -> stays locked!
    let mut unequipped = profile.clone();
    unequipped
        .skill_loadouts
        .get_mut("MelvorBase:Thieving")
        .unwrap()
        .toolbelt
        .clear();
    unequipped
        .skill_loadouts
        .get_mut("MelvorBase:Thieving")
        .unwrap()
        .extra_consumables
        .clear();
    let mut un_req = item_req.clone();
    un_req.profile = unequipped;
    let un_rep = run_chain(&catalog, un_req);
    assert_eq!(un_rep.root.source_id, "bank_stock");
    assert_eq!(un_rep.goal_completed_trials, Some(0));

    // 3. Zero stock + disabled slot -> stays locked!
    let mut disabled = profile.clone();
    disabled
        .skill_loadouts
        .get_mut("MelvorBase:Thieving")
        .unwrap()
        .extra_consumables
        .get_mut("MelvorBase:ThievingTool")
        .unwrap()
        .enabled = false;
    let mut dis_req = item_req.clone();
    dis_req.profile = disabled;
    let dis_rep = run_chain(&catalog, dis_req);
    assert_eq!(dis_rep.root.source_id, "bank_stock");
    assert_eq!(dis_rep.goal_completed_trials, Some(0));

    // 4. Zero stock + non-consumable level gate unmet -> stays locked!
    let mut lvl_catalog = catalog.clone();
    lvl_catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap()
        .requirements
        .push(mi2_data::requirements::Requirement {
            is_or: false,
            kind: mi2_data::requirements::RequirementKind::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 80,
            },
        });
    rebuild(&mut lvl_catalog);
    let lvl_rep = run_chain(&lvl_catalog, item_req.clone());
    assert_eq!(lvl_rep.root.source_id, "bank_stock");
    assert_eq!(lvl_rep.goal_completed_trials, Some(0));

    // 5. Zero stock + NO unlocked Lockpick source -> stays locked!
    catalog
        .thieving_recipes
        .get_mut("MelvorBase:Bandit")
        .unwrap()
        .requirements
        .push(mi2_data::requirements::Requirement {
            is_or: false,
            kind: mi2_data::requirements::RequirementKind::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 95,
            },
        });
    rebuild(&mut catalog);
    let no_src_rep = run_chain(&catalog, item_req);
    assert_eq!(no_src_rep.root.source_id, "bank_stock");
    let no_src_action = run_chain(&catalog, action_req);
    assert!(!no_src_action.root.requirement_status.is_unlocked());
    assert_eq!(no_src_action.goal_completed_trials, Some(0));
}

#[test]
fn no_safe_source_negative_and_dangerous_source_rejected() {
    // Case A: Only 2 lockpicks in bank, Bandit locked -> unfundable, planner must fail.
    let mut no_source_catalog = base_catalog(json!({}));
    no_source_catalog
        .thieving_recipes
        .get_mut("MelvorBase:Bandit")
        .unwrap()
        .requirements
        .push(mi2_data::requirements::Requirement {
            is_or: false,
            kind: mi2_data::requirements::RequirementKind::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 95,
            },
        });
    rebuild(&mut no_source_catalog);
    let profile = profile_with_lockpick(2);

    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(3);
    req.objective = ObjectiveMetric::FastestTime;
    let rep = run_chain(&no_source_catalog, req.clone());
    assert_eq!(
        rep.goal_completed_trials,
        Some(0),
        "unfundable lockpick tail must not complete"
    );

    let runner = SimRunner::new(Arc::new(no_source_catalog), profile.clone());
    let plan_req = PlannerRequest {
        profile: profile.clone(),
        goal: Goal::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
            quantity: 3,
            final_bank: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: Default::default(),
        deep: false,
    };
    let plan_rep = plan_route(&runner, &plan_req, &SimJobToken::new()).unwrap();
    assert!(
        plan_rep.fastest.is_none(),
        "genuinely unfundable lockpicks must fail planner validation"
    );

    // Case B: Only Lockpick source is lethal (kills player) -> planner rejects unsafe route.
    let mut lethal_catalog = base_catalog(json!({}));
    {
        let bandit = lethal_catalog
            .thieving_recipes
            .get_mut("MelvorBase:Bandit")
            .unwrap();
        bandit.damage = 50_000;
        bandit.perception = 100_000.0;
    }
    rebuild(&mut lethal_catalog);
    let lethal_runner = SimRunner::new(Arc::new(lethal_catalog.clone()), profile.clone());
    let lethal_report = plan_route(&lethal_runner, &plan_req, &SimJobToken::new()).unwrap();
    assert!(
        lethal_report.fastest.is_none(),
        "dangerous lockpick source must not pass validation"
    );

    // Case C: Safe slower Lockpick source + lethal faster Lockpick source -> optimizer chooses safe one!
    let mut mixed_catalog = lethal_catalog;
    let mut safe_thug = mixed_catalog.thieving_recipes["MelvorBase:Bandit"].clone();
    safe_thug.id = "MelvorBase:SafeThug".into();
    safe_thug.display_name = "Safe Thug".into();
    safe_thug.damage = 0;
    safe_thug.perception = 0.0;
    safe_thug.base_interval = 4000.0;
    mixed_catalog
        .thieving_recipes
        .insert(safe_thug.id.clone(), safe_thug);
    rebuild(&mut mixed_catalog);
    let mixed_rep = run_chain(&mixed_catalog, req);
    let lp_node = nodes(&mixed_rep)
        .find(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable)
        .expect("lockpick child");
    assert_eq!(
        lp_node.source_id,
        "gather:MelvorBase:Thieving:MelvorBase:SafeThug"
    );
    assert_eq!(
        mixed_rep.goal_completed_trials,
        Some(mixed_rep.trials_completed)
    );
}

#[test]
fn explicit_depletion_override_prevents_promotion() {
    let catalog = base_catalog(json!({}));
    let profile = profile_with_lockpick(2);

    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    req.node_overrides.insert(
        "MelvorBase:ThugChestKeyHalfB".into(),
        ChainNodeOverride {
            consumable_modes: [("MelvorBase:Lockpick".into(), DepletionMode::Deplete)].into(),
            ..Default::default()
        },
    );

    // A rare item can drop at either stage before the chest completes.
    // With at most one per stage, two picks can never pay for three.
    let early = run_chain(&catalog, req.clone());
    let lucky = early.goal_completed_trials.unwrap();
    assert!(lucky > 0 && lucky < early.trials_completed);
    req.mode = CalcMode::TargetQuantity(3);
    let rep = run_chain(&catalog, req.clone());
    assert!(
        !nodes(&rep).any(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable),
        "explicit Deplete must not attach a SelfSustain Lockpick child"
    );
    assert_eq!(
        rep.goal_completed_trials,
        Some(0),
        "explicit Deplete with only 2 lockpicks must deplete before completing rare key tail"
    );

    // Zero stock + explicit Deplete -> stays locked!
    let mut zero_req = req;
    zero_req.profile = profile_with_lockpick(0);
    let zero_rep = run_chain(&catalog, zero_req);
    assert_eq!(zero_rep.root.source_id, "bank_stock");
    assert_eq!(zero_rep.goal_completed_trials, Some(0));
}

#[test]
fn skill_and_area_requirements_or_groups_and_optional_potions() {
    // 1. Area/location + skill ToolbeltItemEquipped conditions, plus optional potion.
    let mut catalog = base_catalog(json!({
        "SkillNavigationOption": [
            {
                "Id": "Thieving", "Entity": "MelvorBase:Thieving",
                "DisplayName": "Thieving",
                "Requirements": [{
                    "Type": "MelvorBase:ToolbeltItemEquipped",
                    "Data": {
                        "Component": {"Entity": "MelvorBase:Thieving"},
                        "Item": "MelvorBase:GuildPass",
                        "Quantity": 1
                    }
                }]
            },
            {"Id": "Hitpoints", "Entity": "MelvorBase:Hitpoints", "DisplayName": "Hitpoints", "Category": "MelvorBase:Combat"}
        ],
        "ThievingLocation": [
            {"Id": "Town", "DisplayName": "Town"},
            {
                "Id": "DarkAlley",
                "DisplayName": "Dark Alley",
                "Requirements": [{
                    "Type": "MelvorBase:ToolbeltItemEquipped",
                    "Data": {
                        "Component": {"Entity": "MelvorBase:Thieving"},
                        "Item": "MelvorBase:Torch",
                        "Quantity": 1
                    }
                }]
            }
        ],
        "ShopPurchase": [
            {
                "Subcategory": "MelvorBase:Tools",
                "Id": "BuyTorch",
                "DisplayName": "Torch",
                "Costs": {"Currencies": [{"Currency": "MelvorBase:GoldPieces", "Quantity": 1}]},
                "Provides": {"Items": [{"Item": "MelvorBase:Torch", "Quantity": 1}]}
            },
            {
                "Subcategory": "MelvorBase:Tools",
                "Id": "BuyPass",
                "DisplayName": "Guild Pass",
                "Costs": {"Currencies": [{"Currency": "MelvorBase:GoldPieces", "Quantity": 1}]},
                "Provides": {"Items": [{"Item": "MelvorBase:GuildPass", "Quantity": 1}]}
            },
            {
                "Subcategory": "MelvorBase:Tools",
                "Id": "BuyPotion",
                "DisplayName": "Thieving Potion",
                "Costs": {"Currencies": [{"Currency": "MelvorBase:GoldPieces", "Quantity": 1}]},
                "Provides": {"Items": [{"Item": "MelvorBase:ThievingPotion", "Quantity": 1}]}
            }
        ]
    }));
    catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap()
        .category = "MelvorBase:DarkAlley".into();
    rebuild(&mut catalog);

    let mut profile = profile_with_lockpick(0);
    profile
        .owned_pool
        .set_currency("MelvorBase:GoldPieces", 100_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:ThievingPotion", 2);
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Thieving")
        .unwrap();
    kit.toolbelt.insert(
        "MelvorBase:ThievingUtility".into(),
        "MelvorBase:Torch".into(),
    );
    kit.extra_consumables.insert(
        "MelvorBase:ThievingUtility".into(),
        ConsumableSlotConfig::new("MelvorBase:Torch", DepletionMode::Deplete),
    );
    kit.toolbelt.insert(
        "MelvorBase:ThievingPassSlot".into(),
        "MelvorBase:GuildPass".into(),
    );
    kit.extra_consumables.insert(
        "MelvorBase:ThievingPassSlot".into(),
        ConsumableSlotConfig::new("MelvorBase:GuildPass", DepletionMode::Deplete),
    );
    kit.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:ThievingPotion",
        DepletionMode::Deplete,
    ));

    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    let rep = run_chain(&catalog, req);
    assert_eq!(
        rep.root.source_id,
        "gather:MelvorBase:Thieving:MelvorBase:LockedThugChest"
    );
    assert_eq!(rep.goal_completed_trials, Some(rep.trials_completed));
    let ss_items: Vec<&str> = nodes(&rep)
        .filter(|n| n.is_self_sustain_consumable)
        .map(|n| n.item_id.as_str())
        .collect();
    assert!(ss_items.contains(&"MelvorBase:Lockpick"));
    assert!(ss_items.contains(&"MelvorBase:Torch"));
    assert!(ss_items.contains(&"MelvorBase:GuildPass"));
    assert!(
        !ss_items.contains(&"MelvorBase:ThievingPotion"),
        "optional potions must NEVER be promoted"
    );

    // 2. Alternate OR requirement group: MasterKey (non-consumable) already satisfies OR group.
    let mut or_catalog = base_catalog(json!({}));
    or_catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap()
        .access_requirements
        .push(mi2_data::requirements::Requirement {
            is_or: true,
            kind: mi2_data::requirements::RequirementKind::ToolbeltItemEquipped {
                skill_id: "MelvorBase:Thieving".into(),
                item_id: "MelvorBase:MasterKey".into(),
                quantity: 1,
            },
        });
    rebuild(&mut or_catalog);

    let mut key_profile = profile_with_lockpick(2);
    let key_kit = key_profile
        .skill_loadouts
        .get_mut("MelvorBase:Thieving")
        .unwrap();
    key_kit.toolbelt.insert(
        "MelvorBase:ThievingUtility".into(),
        "MelvorBase:MasterKey".into(),
    );
    let mut key_req = ChainRequest::new(
        key_profile,
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    key_req.mode = CalcMode::TargetQuantity(1);
    let key_rep = run_chain(&or_catalog, key_req);
    assert!(
        !nodes(&key_rep)
            .any(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable),
        "satisfied non-consumable OR branch must prevent promoting Lockpick"
    );
    assert_eq!(
        key_rep.goal_completed_trials,
        Some(key_rep.trials_completed)
    );
}

#[test]
fn cycle_detection_blocks_self_sourcing_chest() {
    // Vault requires Lockpick and is the ONLY source of Lockpick.
    let mut catalog = base_catalog(json!({}));
    catalog.thieving_recipes.remove("MelvorBase:Bandit");
    catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap()
        .common_drop_table
        .push(mi2_data::WeightedItemDrop {
            item_id: "MelvorBase:Lockpick".into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        });
    rebuild(&mut catalog);

    // Zero stock -> cannot bootstrap cycle -> stays locked!
    let mut zero_req = ChainRequest::new(
        profile_with_lockpick(0),
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    zero_req.mode = CalcMode::TargetQuantity(3);
    let zero_rep = run_chain(&catalog, zero_req.clone());
    assert_eq!(zero_rep.root.source_id, "bank_stock");
    assert_eq!(zero_rep.goal_completed_trials, Some(0));

    // Small stock -> cycle breaks to UseBankStock and fails when bank runs out!
    let mut small_req = zero_req;
    small_req.profile = profile_with_lockpick(2);
    let small_rep = run_chain(&catalog, small_req);
    let lp_node = nodes(&small_rep)
        .find(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable)
        .expect("lockpick child");
    assert_eq!(lp_node.source_id, "bank_stock");
    assert_eq!(small_rep.goal_completed_trials, Some(0));
}

#[test]
fn finite_startup_preserved_peak_and_multi_quantity_requirements() {
    // ToolbeltItemEquipped requires Quantity: 3, starting at 0 bank stock.
    let mut catalog = base_catalog(json!({}));
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.stages = 1;
    chest.base_rare_loot_chance = 1.0;
    chest.access_requirements[0].kind =
        mi2_data::requirements::RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Thieving".into(),
            item_id: "MelvorBase:Lockpick".into(),
            quantity: 3,
        };
    rebuild(&mut catalog);

    let profile = profile_with_lockpick(0);
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;

    let rep = run_chain(&catalog, req);
    assert_eq!(
        rep.goal_completed_trials,
        Some(rep.trials_completed),
        "{:?} {} {} {:?}",
        rep.warnings,
        rep.root.source_id,
        rep.root.actions_completed,
        rep.root.requirement_status
    );
    let lp_node = nodes(&rep)
        .find(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable)
        .expect("lockpick child");
    assert!(
        lp_node.qty_demanded >= 3.0,
        "multi-quantity startup must demand at least 3 lockpicks even for 1 consumption, got {}",
        lp_node.qty_demanded
    );

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let plan_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Item {
                item_id: "MelvorBase:ThugChestKeyHalfB".into(),
                quantity: 1,
                final_bank: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: Default::default(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(plan_rep.fastest.is_some());
}

#[test]
fn actual_child_drops_count_toward_required_consumable() {
    let mut catalog = base_catalog(json!({
        "ItemUpgrade": [
            {
                "Id": "AssembleThugKey",
                "DisplayName": "Assemble Thug Key",
                "Costs": {
                    "Items": [
                        {"Item": "MelvorBase:ThugChestKeyHalfA", "Quantity": 1},
                        {"Item": "MelvorBase:ThugChestKeyHalfB", "Quantity": 1}
                    ]
                },
                "UpgradedItem": "MelvorBase:ThugChestKey",
                "QuantityPerUpgrade": 1
            }
        ]
    }));
    // Bandit drops KeyHalfA (rare) AND Lockpick (common) -> farming KeyHalfA generates Lockpicks!
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.stages = 1;
    chest.base_rare_loot_chance = 1.0;
    rebuild(&mut catalog);

    let profile = profile_with_lockpick(0);
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKey".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;

    let rep = run_chain(&catalog, req);
    assert_eq!(
        rep.goal_completed_trials,
        Some(rep.trials_completed),
        "{:?} {} {} {:?}",
        rep.warnings,
        rep.root.source_id,
        rep.root.actions_completed,
        rep.root.requirement_status
    );
    let lp_node = nodes(&rep)
        .find(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable)
        .expect("lockpick child");
    assert!(
        lp_node.qty_from_side_drops >= 1.0,
        "actual lockpick drops from sibling Bandit must credit the chest's Lockpick child, got {}",
        lp_node.qty_from_side_drops
    );
}

#[test]
fn root_max_from_stock_and_target_duration_keep_finite_behavior() {
    let mut catalog = base_catalog(json!({}));
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.stages = 1;
    chest.base_rare_loot_chance = 1.0;
    rebuild(&mut catalog);

    let profile = profile_with_lockpick(3);

    for mode in [CalcMode::MaxFromStock, CalcMode::TargetDuration(1.0)] {
        let mut req = ChainRequest::new(
            profile.clone(),
            ChainTarget::SkillAction(SkillActionTarget::Thieving {
                recipe_id: "MelvorBase:LockedThugChest".into(),
            }),
        );
        req.mode = mode.clone();
        let rep = run_chain(&catalog, req);
        assert!(
            !nodes(&rep)
                .any(|n| n.item_id == "MelvorBase:Lockpick" && n.is_self_sustain_consumable),
            "{mode:?} must keep root finite"
        );
        assert!(
            rep.root.actions_completed <= 3.01,
            "{mode:?} must stop at 3 banked lockpicks, got {}",
            rep.root.actions_completed
        );
    }
}

#[test]
fn mastery_frozen_probe_and_funded_batch_probe_required_toolbelt_like_food() {
    let mut catalog = base_catalog(json!({}));
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.damage = 10;
    chest.perception = 30.0;
    chest.base_experience = 80.0;
    // Add a Thieving Mastery Guild task requiring chest completion / key gain.
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:ChestTask".into(),
        MasteryGuildTask {
            id: "MelvorBase:ChestTask".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            category: "Novice".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ThievingPickpocketTargetType",
                "Data": {"TargetType": "MelvorBase:Chest", "MaxProgress": 10}
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:ThievingRank1".into(),
        MasteryGuildRank {
            id: "MelvorBase:ThievingRank1".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            display_name: "Novice".into(),
            point_percent_required: 1.0,
        },
    );
    rebuild(&mut catalog);

    let mut profile = profile_with_lockpick(0);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Apple", 500);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Apple", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:ThievingPotion", 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:ThievingPotion", 1);
    profile.set_shop_purchase("MelvorBase:AutoEat1", 1);
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Thieving")
        .unwrap();
    kit.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Apple",
        DepletionMode::Deplete,
    ));
    kit.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:ThievingPotion",
        DepletionMode::Deplete,
    ));

    // 1. mastery.rs frozen Thieving probe with 0 banked lockpicks + unlocked Bandit.
    let rush = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Thieving".into(),
            target_rank_id: Some("MelvorBase:ThievingRank1".into()),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        !rush.recommended_steps.is_empty(),
        "frozen Thieving probe must unlock and price chest task at 0 lockpick stock"
    );
    let step = &rush.recommended_steps[0];
    assert!(
        step.estimated_hours > 0.0,
        "frozen Thieving probe must produce positive duration including lockpick prep"
    );
    assert!(
        step.detail.contains("Lockpick") || step.detail.contains("prep"),
        "frozen Thieving probe must price Lockpick input, got detail: {}",
        step.detail
    );
    assert!(
        !step.detail.contains("Thieving Potion"),
        "optional potion must not be forced into required mastery inputs: {}",
        step.detail
    );

    // 2. planner/supplies.rs funded skill batch (Goal::Level pinned to LockedThugChest at 0 stock).
    let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
    let plan_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 31,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Thieving {
                    recipe_id: "MelvorBase:LockedThugChest".into(),
                })),
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: Default::default(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        plan_rep.fastest.is_some(),
        "funded Thieving level batch must calibrate & procure lockpicks from 0 stock: {:?}",
        plan_rep.rejected
    );

    // 3. Same Goal::Level pinned when Bandit is locked -> must fail!
    let mut locked_catalog = catalog;
    locked_catalog
        .thieving_recipes
        .get_mut("MelvorBase:Bandit")
        .unwrap()
        .requirements
        .push(mi2_data::requirements::Requirement {
            is_or: false,
            kind: mi2_data::requirements::RequirementKind::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 95,
            },
        });
    rebuild(&mut locked_catalog);
    let locked_runner = SimRunner::new(Arc::new(locked_catalog), profile.clone());
    let locked_report = plan_route(
        &locked_runner,
        &PlannerRequest {
            profile,
            goal: Goal::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 31,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Thieving {
                    recipe_id: "MelvorBase:LockedThugChest".into(),
                })),
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: Default::default(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        locked_report.fastest.is_none(),
        "unfundable zero-stock pinned chest must fail"
    );
}

#[test]
fn min_gt_1_finite_stack_stops_on_crossing_min_minus_one() {
    let mut catalog = base_catalog(json!({}));
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.stages = 1;
    chest.base_rare_loot_chance = 1.0;
    chest.access_requirements[0].kind =
        mi2_data::requirements::RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Thieving".into(),
            item_id: "MelvorBase:Lockpick".into(),
            quantity: 3,
        };
    rebuild(&mut catalog);

    let target = SkillActionTarget::Thieving {
        recipe_id: "MelvorBase:LockedThugChest".into(),
    };
    let sim_cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(10),
        enforce_ingredient_stock: true,
        ..Default::default()
    };

    // Stock = 5, min = 3 -> runs 3 actions (5->4->3->2 < 3) then stops!
    let profile_5 = profile_with_lockpick(5);
    let loadout_5 = profile_5.loadout_for_skill("MelvorBase:Thieving");
    let out_5 = simulate_skill_trial(
        &catalog,
        &profile_5,
        &loadout_5,
        &target,
        &sim_cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(out_5.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(out_5.actions_completed, 3);
    assert_eq!(out_5.consumables_consumed["MelvorBase:Lockpick"], 3);

    // Explicit quantity_override = Some(5) with 100 banked -> same 3 actions!
    let profile_100 = profile_with_lockpick(100);
    let mut override_loadout = profile_100.loadout_for_skill("MelvorBase:Thieving");
    override_loadout
        .extra_consumables
        .get_mut("MelvorBase:ThievingTool")
        .unwrap()
        .quantity_override = Some(5);
    let out_ov = simulate_skill_trial(
        &catalog,
        &profile_100,
        &override_loadout,
        &target,
        &sim_cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(out_ov.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(out_ov.actions_completed, 3);
    assert_eq!(out_ov.consumables_consumed["MelvorBase:Lockpick"], 3);

    // Stock = 3, min = 3 -> runs 1 action (3->2 < 3) then stops!
    let profile_3 = profile_with_lockpick(3);
    let loadout_3 = profile_3.loadout_for_skill("MelvorBase:Thieving");
    let out_3 = simulate_skill_trial(
        &catalog,
        &profile_3,
        &loadout_3,
        &target,
        &sim_cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(out_3.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(out_3.actions_completed, 1);
    assert_eq!(out_3.consumables_consumed["MelvorBase:Lockpick"], 1);

    // Stock = 2, min = 3 -> cannot start at all!
    let profile_2 = profile_with_lockpick(2);
    let loadout_2 = profile_2.loadout_for_skill("MelvorBase:Thieving");
    let out_2 = simulate_skill_trial(
        &catalog,
        &profile_2,
        &loadout_2,
        &target,
        &sim_cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(out_2.stop_reason, StopReason::InvalidTarget);
    assert_eq!(out_2.actions_completed, 0);

    // Real chain MaxFromStock with stock = 5, min = 3 -> caps at 3 actions, never 5.
    let mut chain_req = ChainRequest::new(profile_5, ChainTarget::SkillAction(target));
    chain_req.mode = CalcMode::MaxFromStock;
    let rep = run_chain(&catalog, chain_req);
    assert!(
        (rep.root.actions_completed - 3.0).abs() < 1e-6,
        "MaxFromStock with 5 lockpicks and min=3 must stop at 3 actions, got {}",
        rep.root.actions_completed
    );
}

#[test]
fn min_gt_1_preserved_last_use_after_prior_spend_passes_chain_and_planner() {
    let mut catalog = base_catalog(json!({}));
    // Grant 50% toolbelt preservation chance while Lockpick is equipped so trials
    // regularly spend on earlier actions and preserve on the final action.
    catalog
        .items
        .get_mut("MelvorBase:Lockpick")
        .unwrap()
        .capabilities
        .toolbelt
        .as_mut()
        .unwrap()
        .bonuses = Some(mi2_data::ModifierBundle {
        component: vec![mi2_data::ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:Toolbelt".into(),
                name: "PreservationChance".into(),
            },
            value: 0.5,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    });
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.stages = 1;
    chest.base_rare_loot_chance = 1.0;
    chest.access_requirements[0].kind =
        mi2_data::requirements::RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Thieving".into(),
            item_id: "MelvorBase:Lockpick".into(),
            quantity: 3,
        };
    rebuild(&mut catalog);

    // 1. Direct trial: find a seed where prior action(s) spend AND the last action preserves.
    let profile = profile_with_lockpick(0);
    let mut inf_loadout = profile.loadout_for_skill("MelvorBase:Thieving");
    {
        let cfg = inf_loadout
            .extra_consumables
            .get_mut("MelvorBase:ThievingTool")
            .unwrap();
        cfg.depletion_mode = DepletionMode::Infinite;
        cfg.quantity_override = Some(3);
    }
    let target = SkillActionTarget::Thieving {
        recipe_id: "MelvorBase:LockedThugChest".into(),
    };
    let sim_cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(4),
        ..Default::default()
    };
    let mut found_last_preserved = false;
    for seed in 0..64 {
        let out = simulate_skill_trial(
            &catalog,
            &profile,
            &inf_loadout,
            &target,
            &sim_cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        let spent = out
            .consumables_consumed
            .get("MelvorBase:Lockpick")
            .copied()
            .unwrap_or(0);
        let peak = out
            .preserved_consumable_peaks
            .get("MelvorBase:Lockpick")
            .copied()
            .unwrap_or(0);
        assert!(
            peak >= spent + 2,
            "seed {seed}: peak {peak} must be at least spent ({spent}) + min - 1"
        );
        if spent > 0 && peak == spent + 3 {
            found_last_preserved = true;
            // Finite replay with exact `peak` MUST complete all 4 actions, while `peak - 1`
            // (the old `spent + startup - 1` bug) MUST stop short before the last preserved action!
            let mut finite_ok_profile = profile_with_lockpick(peak);
            let finite_ok_kit = finite_ok_profile.loadout_for_skill("MelvorBase:Thieving");
            let replay_ok = simulate_skill_trial(
                &catalog,
                &finite_ok_profile,
                &finite_ok_kit,
                &target,
                &SkillSimConfig {
                    stop_condition: StopCondition::Actions(4),
                    enforce_ingredient_stock: true,
                    ..Default::default()
                },
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            assert_eq!(replay_ok.actions_completed, 4);

            finite_ok_profile = profile_with_lockpick(peak - 1);
            let finite_short_kit = finite_ok_profile.loadout_for_skill("MelvorBase:Thieving");
            let replay_short = simulate_skill_trial(
                &catalog,
                &finite_ok_profile,
                &finite_short_kit,
                &target,
                &SkillSimConfig {
                    stop_condition: StopCondition::Actions(4),
                    enforce_ingredient_stock: true,
                    ..Default::default()
                },
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            assert_eq!(
                replay_short.stop_reason,
                StopReason::RequiredConsumableDepleted
            );
            assert!(replay_short.actions_completed < 4);
            break;
        }
    }
    assert!(
        found_last_preserved,
        "expected a seed where prior spend is followed by a preserved final use"
    );

    // 2. Real chain + planner validation from 0 lockpicks must fund the preserved last use and pass!
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:ThugChestKeyHalfB".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(4);
    req.objective = ObjectiveMetric::FastestTime;
    let rep = run_chain(&catalog, req);
    assert_eq!(rep.goal_completed_trials, Some(rep.trials_completed));

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let plan_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Item {
                item_id: "MelvorBase:ThugChestKeyHalfB".into(),
                quantity: 4,
                final_bank: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: Default::default(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        plan_rep.fastest.is_some(),
        "planner validation must succeed with min>1 preservation peak funded: {:?}",
        plan_rep.rejected
    );
}

#[test]
fn mastery_order_probe_scales_thieving_stage_loot_before_full_completion() {
    // 3-stage chest with slow interval (1000s/stage) so mastery SupplyPricer's
    // order_probe chooses probe=1 (< stages=3) for a 10-item CommonLoot supply
    // order -> sample stops with actions_completed == 0 and positive stage loot.
    let mut catalog = base_catalog(json!({}));
    catalog.artisan_recipes.insert(
        "MelvorBase:CraftWidget".into(),
        mi2_data::ArtisanRecipe {
            id: "MelvorBase:CraftWidget".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Craft Widget".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: mi2_data::CostBundle {
                items: vec![mi2_data::ItemQty {
                    item_id: "MelvorBase:CommonLoot".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![mi2_data::ChanceItemQty {
                item_id: "MelvorBase:ThugChestKey".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.stages = 3;
    chest.base_interval = 1_000_000.0;
    chest.base_common_loot_chance = 1.0;
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:WidgetTask".into(),
        MasteryGuildTask {
            id: "MelvorBase:WidgetTask".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            category: "Novice".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": {"Recipe": "MelvorBase:CraftWidget", "MaxProgress": 10}
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:CraftingRank1".into(),
        MasteryGuildRank {
            id: "MelvorBase:CraftingRank1".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            display_name: "Novice".into(),
            point_percent_required: 1.0,
        },
    );
    rebuild(&mut catalog);

    let profile = profile_with_lockpick(0);
    let rush = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Crafting".into(),
            target_rank_id: Some("MelvorBase:CraftingRank1".into()),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        !rush.recommended_steps.is_empty(),
        "order_probe must scale 0-completion Thieving stage loot to fund 10 CommonLoot"
    );
    let step = &rush.recommended_steps[0];
    // 10 stages * 1000s = 10000s (~2.778h) + 5 Bandit actions + 10 crafts
    assert!(
        step.estimated_hours > 2.5,
        "scaled stage loot must price all 10 stages (~2.78h), not 1 unscaled stage, got {} ({})",
        step.estimated_hours,
        step.detail
    );
}

#[test]
fn afk_order_keeps_the_multi_unit_access_hold() {
    let mut catalog = base_catalog(json!({}));
    let chest = catalog
        .thieving_recipes
        .get_mut("MelvorBase:LockedThugChest")
        .unwrap();
    chest.stages = 1;
    chest.access_requirements[0].kind =
        mi2_data::requirements::RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Thieving".into(),
            item_id: "MelvorBase:Lockpick".into(),
            quantity: 3,
        };
    // Display gates are included by the access planner, but the runtime
    // only records per-action access peaks for direct requirements.
    chest.display_requirements = std::mem::take(&mut chest.access_requirements);
    rebuild(&mut catalog);
    let mut profile = profile_with_lockpick(3);
    // A bare optional tool without stock must not be activated by calibration.
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Thieving")
        .unwrap()
        .toolbelt
        .insert(
            "MelvorBase:ThievingUtility".into(),
            "MelvorBase:Torch".into(),
        );
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "MelvorBase:LockedThugChest".into(),
        }),
    );
    req.mode = CalcMode::AfkSchedule;
    let report = runner
        .optimize_afk_schedule(
            &req,
            &mi2_data::profile::AfkSchedule::Repeating(vec![10. / 3600.]),
            &SimJobToken::new(),
        )
        .unwrap();
    let order = report.blocks[0].supplies.as_ref().unwrap();
    assert!(order.meets_target, "{order:?}");
    assert_eq!(order.recommended["MelvorBase:Lockpick"], 12, "{order:?}");
    assert!(!order.recommended.contains_key("MelvorBase:Torch"));
    assert_eq!(order.stocked_starts, 0);
}
