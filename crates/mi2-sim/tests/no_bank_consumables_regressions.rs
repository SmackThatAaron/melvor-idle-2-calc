use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, ArtisanRecipe, AstrologyConstellation,
    AstrologyItemEvent, ChanceItemQty, CombatArea, CombatStatsBlock, ComponentModifier, CostBundle,
    Currency, CurrencyQty, DropPool, Enemy, EquipmentCapability, EquipmentSlot, FoodCapability,
    GameCatalog, Item, ItemCapabilities, ItemQty, MiningRecipe, ModifierBundle, Skill, StatKey,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial, standard_xp_for_level,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const GP: &str = "MelvorBase:GoldPieces";
const MINING: &str = "MelvorBase:Mining";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const SMITHING: &str = "MelvorBase:Smithing";
const ASTROLOGY: &str = "MelvorBase:Astrology";
const COMBAT: &str = "MelvorBase:Combat";
const METEORITE_ORE: &str = "MelvorBase:MeteoriteOre";
const METEORITE_LOG: &str = "MelvorBase:MeteoriteSightingsLog";
const METEORITE_BAR: &str = "MelvorBase:MeteoriteBar";
const COPPER_ORE: &str = "MelvorBase:CopperOre";
const WARPED_CACTI: &str = "MelvorBase:WarpedCacti";
const FILTERED_VIAL: &str = "MelvorBase:FilteredVial";
const MINING_POT: &str = "MelvorBase:MiningPotionTest";
const STRONG_MINING_POT: &str = "MelvorBase:StrongMiningPotionTest";
const MINING_LOG_SLOT: &str = "MelvorBase:MiningSightingsLog";
const MINING_POT_SLOT: &str = "MelvorBase:MiningPotion";
const WC_UTIL_SLOT: &str = "MelvorBase:WoodcuttingUtility1";

fn skill(id: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn plain_item(id: &str, sell: i64) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GP.into(),
            quantity: sell,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn consumable_tool(
    id: &str,
    slot_type: &str,
    sell: i64,
    event_kind: &str,
    recipe_filter: Option<&str>,
    bonuses: Option<ModifierBundle>,
) -> Item {
    let mut data = serde_json::Map::new();
    if let Some(rid) = recipe_filter {
        data.insert("Recipe".into(), json!(rid));
    }
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GP.into(),
            quantity: sell,
        },
        capabilities: ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: slot_type.into(),
                requirements: vec![],
                bonuses,
                can_equip_quantity: true,
                consumes_on: vec![TypedData {
                    kind: event_kind.into(),
                    data: serde_json::Value::Object(data),
                }],
            }),
            ..Default::default()
        },
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn mining_meteorite_fixture(include_astro_source: bool) -> (GameCatalog, PlayerProfile) {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "GP".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.skills.insert(MINING.into(), skill(MINING, false));
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, false));
    catalog
        .skills
        .insert(SMITHING.into(), skill(SMITHING, false));
    catalog
        .skills
        .insert(ASTROLOGY.into(), skill(ASTROLOGY, false));

    catalog.toolbelt_slots.insert(
        MINING_LOG_SLOT.into(),
        ToolbeltSlot {
            id: MINING_LOG_SLOT.into(),
            display_name: "Sightings Log".into(),
            skill_id: Some(MINING.into()),
            fits_type: MINING_LOG_SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    catalog.toolbelt_slots.insert(
        MINING_POT_SLOT.into(),
        ToolbeltSlot {
            id: MINING_POT_SLOT.into(),
            display_name: "Mining Potion".into(),
            skill_id: Some(MINING.into()),
            fits_type: MINING_POT_SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    catalog.toolbelt_slots.insert(
        WC_UTIL_SLOT.into(),
        ToolbeltSlot {
            id: WC_UTIL_SLOT.into(),
            display_name: "Woodcutting Utility".into(),
            skill_id: Some(WOODCUTTING.into()),
            fits_type: WC_UTIL_SLOT.into(),
            unlock_requirements: vec![],
        },
    );

    catalog
        .items
        .insert(METEORITE_ORE.into(), plain_item(METEORITE_ORE, 100));
    catalog
        .items
        .insert(COPPER_ORE.into(), plain_item(COPPER_ORE, 10));
    catalog
        .items
        .insert(METEORITE_BAR.into(), plain_item(METEORITE_BAR, 500));
    catalog.items.insert(
        "MelvorBase:WarpedCactiWater".into(),
        plain_item("MelvorBase:WarpedCactiWater", 50),
    );

    catalog.items.insert(
        METEORITE_LOG.into(),
        consumable_tool(
            METEORITE_LOG,
            MINING_LOG_SLOT,
            0,
            "MelvorBase:MiningMineRock",
            Some(METEORITE_ORE),
            None,
        ),
    );
    catalog.items.insert(
        FILTERED_VIAL.into(),
        consumable_tool(
            FILTERED_VIAL,
            WC_UTIL_SLOT,
            0,
            "MelvorBase:WoodcuttingCutTree",
            Some(WARPED_CACTI),
            None,
        ),
    );
    let pot_bonus = |mult: f64| ModifierBundle {
        global: vec![],
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:MiningAction".into(),
                name: "ProductQuantity".into(),
            },
            value: mult,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        combat_effect: vec![],
    };
    catalog.items.insert(
        MINING_POT.into(),
        consumable_tool(
            MINING_POT,
            MINING_POT_SLOT,
            1,
            "MelvorBase:MiningMineRock",
            None,
            Some(pot_bonus(5.0)),
        ),
    );
    catalog.items.insert(
        STRONG_MINING_POT.into(),
        consumable_tool(
            STRONG_MINING_POT,
            MINING_POT_SLOT,
            1,
            "MelvorBase:MiningMineRock",
            None,
            Some(pot_bonus(20.0)),
        ),
    );

    catalog.mining_recipes.insert(
        METEORITE_ORE.into(),
        MiningRecipe {
            id: METEORITE_ORE.into(),
            display_name: "Meteorite Ore".into(),
            icon: String::new(),
            category: Some("MelvorBase:Ore".into()),
            subcategory: None,
            base_experience: 64.0,
            base_interval: 1_500.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: METEORITE_ORE.into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![
                Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: MINING.into(),
                        level: 75,
                    },
                },
                Requirement {
                    is_or: false,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: MINING.into(),
                        item_id: METEORITE_LOG.into(),
                        quantity: 1,
                    },
                },
            ],
            display_requirements: vec![],
        },
    );
    catalog.mining_recipes.insert(
        COPPER_ORE.into(),
        MiningRecipe {
            id: COPPER_ORE.into(),
            display_name: "Copper Ore".into(),
            icon: String::new(),
            category: Some("MelvorBase:Ore".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_500.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: COPPER_ORE.into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.artisan_recipes.insert(
        METEORITE_BAR.into(),
        ArtisanRecipe {
            id: METEORITE_BAR.into(),
            skill_id: SMITHING.into(),
            display_name: "Meteorite Bar".into(),
            icon: String::new(),
            category: Some("MelvorBase:Smelting".into()),
            subcategory: None,
            base_experience: 54.0,
            base_interval: 2_500.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: METEORITE_ORE.into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: METEORITE_BAR.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    catalog.woodcutting_recipes.insert(
        WARPED_CACTI.into(),
        WoodcuttingRecipe {
            id: WARPED_CACTI.into(),
            display_name: "Warped Cacti".into(),
            icon: String::new(),
            category: Some("MelvorBase:Quests".into()),
            subcategory: None,
            base_experience: 59.0,
            base_interval: 1_000.0,
            product: ItemQty {
                item_id: "MelvorBase:WarpedCactiWater".into(),
                quantity: 1,
            },
            base_max_health: 2,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: WOODCUTTING.into(),
                    item_id: FILTERED_VIAL.into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );

    if include_astro_source {
        // Intentionally insert Ameria (Lv 25, alphabetically FIRST) and Deedree (Lv 1)
        // so the bug where `.values().next()` picks locked Ameria is deterministically caught!
        catalog.astrology_constellations.insert(
            "MelvorBase:Ameria".into(),
            AstrologyConstellation {
                id: "MelvorBase:Ameria".into(),
                display_name: "Ameria".into(),
                icon: String::new(),
                category: None,
                base_experience: 20.0,
                base_interval: 3_000.0,
                base_knowledge: 1.0,
                minor_node_unlock_knowledge: vec![],
                minor_nodes: vec![],
                minor_nodes_per_major_node: 0,
                major_nodes: vec![],
                star_nodes: vec![],
                events: vec![],
                entities: vec![],
                per_minor_node_bonuses: None,
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: ASTROLOGY.into(),
                        level: 25,
                    },
                }],
                secondary_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.astrology_constellations.insert(
            "MelvorBase:Deedree".into(),
            AstrologyConstellation {
                id: "MelvorBase:Deedree".into(),
                display_name: "Deedree".into(),
                icon: String::new(),
                category: None,
                base_experience: 10.0,
                base_interval: 3_000.0,
                base_knowledge: 1.0,
                minor_node_unlock_knowledge: vec![],
                minor_nodes: vec![],
                minor_nodes_per_major_node: 0,
                major_nodes: vec![],
                star_nodes: vec![],
                events: vec![],
                entities: vec![],
                per_minor_node_bonuses: None,
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: ASTROLOGY.into(),
                        level: 1,
                    },
                }],
                secondary_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog
            .astrology_global_events
            .push("MelvorBase:MeteorShower".into());
        catalog.astrology_item_events.insert(
            "MelvorBase:MeteorShower".into(),
            AstrologyItemEvent {
                id: "MelvorBase:MeteorShower".into(),
                display_name: "Meteor Shower".into(),
                icon: String::new(),
                event_type: "MelvorBase:Sighting".into(),
                chance: 0.05,
                item_id: METEORITE_LOG.into(),
                base_quantity: 5,
                level_scaling_quantity: 0.0,
                requirements: vec![],
            },
        );
    }

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MINING, 75, standard_xp_for_level(75));
    profile.set_skill_progress(ASTROLOGY, 1, 0.0);
    profile
        .owned_pool
        .set_consumable_quantity(METEORITE_LOG, 30);
    profile.owned_pool.set_consumable_quantity(FILTERED_VIAL, 5);
    profile.owned_pool.set_consumable_quantity(MINING_POT, 50);
    profile
        .owned_pool
        .set_consumable_quantity(STRONG_MINING_POT, 50);
    profile.owned_pool.mark_owned(METEORITE_LOG);
    profile.owned_pool.mark_owned(FILTERED_VIAL);
    profile.owned_pool.mark_owned(MINING_POT);
    profile.owned_pool.mark_owned(STRONG_MINING_POT);

    let mut mining_lo = SkillLoadout::default();
    mining_lo
        .toolbelt
        .insert(MINING_LOG_SLOT.into(), METEORITE_LOG.into());
    mining_lo
        .toolbelt
        .insert(MINING_POT_SLOT.into(), MINING_POT.into());
    mining_lo.extra_consumables.insert(
        MINING_LOG_SLOT.into(),
        ConsumableSlotConfig::new(METEORITE_LOG, DepletionMode::Deplete),
    );
    mining_lo.potion = Some(ConsumableSlotConfig::new(
        MINING_POT,
        DepletionMode::Deplete,
    ));
    profile.skill_loadouts.insert(MINING.into(), mining_lo);

    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("MelvorBase:WoodcuttingPotion".into(), FILTERED_VIAL.into());
    wc_lo.extra_consumables.insert(
        "MelvorBase:WoodcuttingPotion".into(),
        ConsumableSlotConfig::new(FILTERED_VIAL, DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);

    (catalog, profile)
}

#[test]
fn mining_and_woodcutting_stop_when_required_toolbelt_consumable_depletes() {
    let (catalog, mut profile) = mining_meteorite_fixture(true);
    profile
        .owned_pool
        .set_consumable_quantity(METEORITE_LOG, 10);
    profile.skill_loadouts.get_mut(MINING).unwrap().potion = None;
    profile
        .skill_loadouts
        .get_mut(MINING)
        .unwrap()
        .toolbelt
        .remove(MINING_POT_SLOT);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let mining_out = simulate_skill_trial(
        &catalog,
        &profile,
        &profile.loadout_for_skill(MINING),
        &SkillActionTarget::Mining {
            recipe_id: METEORITE_ORE.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(24.0),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 24.0,
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(
        mining_out.stop_reason,
        StopReason::RequiredConsumableDepleted,
        "mining MeteoriteOre must stop once MeteoriteSightingsLog hits 0 (got {:?}, sub_actions={})",
        mining_out.stop_reason,
        mining_out.sub_actions_performed
    );
    assert_eq!(mining_out.sub_actions_performed, 10);
    assert_eq!(
        mining_out
            .consumables_consumed
            .get(METEORITE_LOG)
            .copied()
            .unwrap_or(0),
        10
    );
    assert!(mining_out.elapsed_hours < 0.01);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(43);
    let wc_out = simulate_skill_trial(
        &catalog,
        &profile,
        &profile.loadout_for_skill(WOODCUTTING),
        &SkillActionTarget::Woodcutting {
            recipe_id: WARPED_CACTI.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(24.0),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 24.0,
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(
        wc_out.stop_reason,
        StopReason::RequiredConsumableDepleted,
        "woodcutting WarpedCacti must stop once FilteredVial hits 0 (got {:?}, actions={})",
        wc_out.stop_reason,
        wc_out.actions_completed
    );
    assert_eq!(wc_out.actions_completed, 5);
    assert_eq!(
        wc_out
            .consumables_consumed
            .get(FILTERED_VIAL)
            .copied()
            .unwrap_or(0),
        5
    );
}

#[test]
fn money_guide_no_bank_self_sustains_meteorite_sightings_log_and_rejects_unfarmable() {
    let (catalog, profile) = mining_meteorite_fixture(true);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. Use Bank = true: MeteoriteOre is bank-limited by 30 MeteoriteSightingsLog hits!
    let bank_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(MINING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let met_bank = bank_rows
        .iter()
        .find(|r| r.target_id == METEORITE_ORE)
        .unwrap();
    assert!(
        met_bank.uses_bank_stock && !met_bank.is_endless,
        "Use Bank MeteoriteOre must be bank-limited: {met_bank:?}"
    );
    assert!(
        met_bank
            .sustainable_hours
            .is_some_and(|h| h > 0.0 && h < 0.1),
        "Use Bank MeteoriteOre should last ~30 hits (<0.1h), got {:?}",
        met_bank.sustainable_hours
    );
    assert!(
        !met_bank
            .calculator_settings
            .as_ref()
            .expect("bank calculator_settings")
            .no_bank_consumables,
        "Use Bank row must have no_bank_consumables=false"
    );

    // 2. Use Bank = false (No Bank):
    //    - MeteoriteOre self-sustains MeteoriteSightingsLog via unlocked Deedree (Lv 1), NOT locked Ameria (Lv 25)
    //    - Optional Deplete MiningPotion is stripped
    //    - CopperOre has NO Astrology dependency and strips MiningPotion
    //    - Smithing: MeteoriteBar also self-sustains MeteoriteOre -> MeteoriteSightingsLog -> Deedree
    let nobank_mining = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(MINING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: true,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let met_nb = nobank_mining
        .iter()
        .find(|r| r.target_id == METEORITE_ORE)
        .unwrap();
    assert!(
        !met_nb.uses_bank_stock
            && !met_nb.is_endless
            && met_nb.sustainable_hours.is_none()
            && met_nb.blocked_reason.is_none(),
        "No Bank MeteoriteOre requires self-sustained Astrology logs so it is not a core-producer Endless method: uses_bank={}, endless={}, sustainable={:?}, blocked={:?}",
        met_nb.uses_bank_stock,
        met_nb.is_endless,
        met_nb.sustainable_hours,
        met_nb.blocked_reason
    );
    assert!(
        met_nb.chain_steps.iter().any(|s| {
            s.skill_id == ASTROLOGY
                && s.target_id == "MelvorBase:MeteorShower"
                && s.display_name == "Deedree"
        }),
        "No Bank MeteoriteOre must show Deedree Astrology in chain_steps, got {:?}",
        met_nb.chain_steps
    );
    assert!(
        met_nb.true_net_gp_per_hr < met_bank.true_net_gp_per_hr * 0.5,
        "No Bank MeteoriteOre GP/hr ({}) must include Astrology farming time (vs bank {})",
        met_nb.true_net_gp_per_hr,
        met_bank.true_net_gp_per_hr
    );
    if let Some(lo) = &met_nb.recommended_loadout {
        assert!(
            lo.potion.is_none(),
            "No Bank must not keep/equip Deplete MiningPotion: {:?}",
            lo.potion
        );
    }
    let nb_settings = met_nb
        .calculator_settings
        .as_ref()
        .expect("No Bank calculator_settings");
    assert!(
        nb_settings.no_bank_consumables,
        "No Bank row must set calculator_settings.no_bank_consumables=true"
    );

    // Reopen No Bank row directly in Calculator using the RAW profile (with banked logs & Deplete potion)
    let mut reopen_req = ChainRequest::new(profile.clone(), met_nb.target.clone());
    reopen_req.mode = nb_settings.mode.clone();
    reopen_req.objective = nb_settings.objective;
    reopen_req.denominator = nb_settings.denominator;
    reopen_req.progression_mode = Some(nb_settings.progression_mode);
    reopen_req.afk_schedule = Some(nb_settings.afk_schedule.clone());
    reopen_req.steady_state_hours = nb_settings.steady_state_hours;
    reopen_req.preview_locked = nb_settings.preview_locked;
    reopen_req.use_bank_for_submaterials = nb_settings.use_bank_for_submaterials;
    reopen_req.fund_gp = nb_settings.fund_gp;
    reopen_req.no_bank_consumables = nb_settings.no_bank_consumables;
    reopen_req.target_skill_id = Some(met_nb.skill_id.clone());
    reopen_req.stage1_trials = 8;
    reopen_req.stage2_trials = 8;
    let reopen_rep = runner
        .run_chain_two_stage(&reopen_req, &token, |_| {})
        .expect("reopen No Bank chain sim");
    assert!(
        reopen_rep.blocked_reason.is_none(),
        "reopened No Bank chain must not be blocked: {:?}",
        reopen_rep.blocked_reason
    );
    assert!(
        !reopen_rep
            .root
            .consumables
            .iter()
            .any(|c| c.depletion_mode == DepletionMode::Deplete),
        "reopened No Bank root must have zero Deplete consumables: {:?}",
        reopen_rep.root.consumables
    );
    let has_astro_child = reopen_rep.root.children.iter().any(|c| {
        c.item_id == METEORITE_LOG
            && c.children
                .iter()
                .any(|g| g.skill_id.as_deref() == Some(ASTROLOGY))
            || c.skill_id.as_deref() == Some(ASTROLOGY)
    });
    assert!(
        has_astro_child,
        "reopened No Bank chain must route MeteoriteSightingsLog through Astrology: {:?}",
        reopen_rep.root.children
    );
    let denom = met_nb.true_net_gp_per_hr.abs().max(1.0);
    assert!(
        (reopen_rep.true_net_gp_per_hr - met_nb.true_net_gp_per_hr).abs() / denom < 0.05,
        "reopen GP/hr ({}) must match ranking row GP/hr ({})",
        reopen_rep.true_net_gp_per_hr,
        met_nb.true_net_gp_per_hr
    );

    let copper_nb = nobank_mining
        .iter()
        .find(|r| r.target_id == COPPER_ORE)
        .unwrap();
    assert!(
        !copper_nb.uses_bank_stock && copper_nb.is_endless,
        "No Bank CopperOre must be endless without bank stock: {copper_nb:?}"
    );
    assert!(
        !copper_nb
            .chain_steps
            .iter()
            .any(|s| s.skill_id == ASTROLOGY),
        "No Bank CopperOre must NOT inherit MeteoriteSightingsLog/Astrology: {:?}",
        copper_nb.chain_steps
    );
    // CopperOre base: 10 GP every 1.5s = 24,000 GP/hr. If MiningPotion (5x) or StrongMiningPotion (20x)
    // leaked from bank/equipped stock, GP/hr would be >= 120,000 GP/hr!
    assert!(
        copper_nb.true_net_gp_per_hr < 40_000.0,
        "No Bank CopperOre must NOT get free banked MiningPotion boost (got {} GP/hr)",
        copper_nb.true_net_gp_per_hr
    );

    let nobank_smith = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(SMITHING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let bar_nb = nobank_smith
        .iter()
        .find(|r| r.target_id == METEORITE_BAR)
        .unwrap();
    assert!(
        !bar_nb.uses_bank_stock
            && !bar_nb.is_endless
            && bar_nb.sustainable_hours.is_none()
            && bar_nb.blocked_reason.is_none(),
        "No Bank MeteoriteBar requires MeteoriteOre + logs so it is not a core-producer Endless method: {bar_nb:?}"
    );
    assert!(
        bar_nb.chain_steps.iter().any(|s| {
            s.skill_id == ASTROLOGY
                && s.target_id == "MelvorBase:MeteorShower"
                && s.display_name == "Deedree"
        }),
        "No Bank MeteoriteBar must include Deedree Astrology for MeteoriteSightingsLog: {:?}",
        bar_nb.chain_steps
    );

    // 3. Negative control: NO unlocked repeatable source of MeteoriteSightingsLog
    let (no_src_cat, no_src_profile) = mining_meteorite_fixture(false);
    let no_src_runner = SimRunner::new(Arc::new(no_src_cat), no_src_profile.clone());
    let no_src_rows = no_src_runner
        .rank_skill_methods_with_config(
            &no_src_profile,
            Some(MINING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let met_unfarmable = no_src_rows
        .iter()
        .find(|r| r.target_id == METEORITE_ORE)
        .unwrap();
    assert!(
        !met_unfarmable.uses_bank_stock
            && !met_unfarmable.is_endless
            && met_unfarmable.true_net_gp_per_hr == 0.0
            && met_unfarmable.blocked_reason.is_some(),
        "No Bank MeteoriteOre with no unlocked log source must be unobtainable (got {met_unfarmable:?})"
    );
}

#[test]
fn money_guide_no_bank_strips_optional_combat_potions_and_self_sustains_food() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "GP".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.skills.insert(COMBAT.into(), skill(COMBAT, true));
    catalog.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", true),
    );
    catalog
        .skills
        .insert("MelvorBase:Attack".into(), skill("MelvorBase:Attack", true));
    catalog.skills.insert(
        "MelvorBase:Strength".into(),
        skill("MelvorBase:Strength", true),
    );
    catalog.skills.insert(
        "MelvorBase:Defence".into(),
        skill("MelvorBase:Defence", true),
    );
    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:CombatPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:CombatPotion".into(),
            display_name: "Combat Potion".into(),
            skill_id: Some(COMBAT.into()),
            fits_type: "MelvorBase:CombatPotion".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Stab".into(),
        mi2_data::AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:MeleeEvasion".into(),
            accuracy_stat: "MelvorBase:MeleeAccuracy".into(),
            experience_gain: vec![],
            bonuses: None,
        },
    );
    catalog.items.insert(
        "MelvorBase:BronzeSword".into(),
        Item {
            id: "MelvorBase:BronzeSword".into(),
            display_name: "Bronze Sword".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GP.into(),
                quantity: 10,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "MelvorBase:Melee".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    required_ammo_type: None,
                    elements: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    let mut food_item = plain_item("MelvorBase:TestFish", 1);
    food_item.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    catalog
        .items
        .insert("MelvorBase:TestFish".into(), food_item);
    catalog.items.insert(
        "MelvorBase:CombatPot".into(),
        consumable_tool(
            "MelvorBase:CombatPot",
            "MelvorBase:CombatPotion",
            1,
            "MelvorBase:PlayerAttack",
            None,
            None,
        ),
    );
    let mut enemy_stats = CombatStatsBlock::default();
    enemy_stats
        .power_ratings
        .insert("MelvorBase:Normal".into(), 20.0);
    enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2_000.0);
    catalog.enemies.insert(
        "MelvorBase:Dummy".into(),
        Enemy {
            id: "MelvorBase:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: {
                let mut m = std::collections::BTreeMap::new();
                m.insert("MelvorBase:Hitpoints".into(), 100);
                m.insert("MelvorBase:Attack".into(), 10);
                m.insert("MelvorBase:Strength".into(), 10);
                m.insert("MelvorBase:Defence".into(), 1);
                m
            },
            stats: enemy_stats,
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            ignore_completion: false,
            stances: vec![],
            drops: DropPool {
                fixed_currencies: vec![mi2_data::CurrencyRange {
                    currency_id: GP.into(),
                    min_quantity: 50,
                    max_quantity: 50,
                }],
                ..Default::default()
            },
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:Area1".into(),
        CombatArea {
            id: "MelvorBase:Area1".into(),
            display_name: "Area 1".into(),
            icon: String::new(),
            category: "MelvorBase:Normal".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:Dummy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, standard_xp_for_level(20));
    profile.set_skill_progress("MelvorBase:Attack", 30, standard_xp_for_level(30));
    profile.set_skill_progress("MelvorBase:Strength", 30, standard_xp_for_level(30));
    profile.owned_pool.mark_owned("MelvorBase:BronzeSword");
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TestFish", 100);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:CombatPot", 100);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:BronzeSword".into());
    lo.attack_stance = Some("MelvorBase:Stab".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFish",
        DepletionMode::Deplete,
    ));
    lo.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:CombatPot",
        DepletionMode::Deplete,
    ));
    lo.toolbelt.insert(
        "MelvorBase:CombatPotion".into(),
        "MelvorBase:CombatPot".into(),
    );
    profile.skill_loadouts.insert(COMBAT.into(), lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(COMBAT),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: true,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let dummy = rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Dummy")
        .unwrap();
    assert!(
        !dummy.uses_bank_stock
            && !dummy.is_endless
            && dummy.true_net_gp_per_hr == 0.0
            && dummy.blocked_reason.is_some(),
        "No Bank combat with unfarmable Deplete food must be unobtainable without bank stock (got {dummy:?})"
    );

    // Explicitly verify optional Deplete CombatPot is stripped on the Combat loadout in No Bank mode
    let mut c_req = ChainRequest::new(profile.clone(), dummy.target.clone());
    c_req.mode = CalcMode::SteadyState;
    c_req.objective = ObjectiveMetric::TrueNetGpPerHr;
    c_req.steady_state_hours = 2.0;
    c_req.stage1_trials = 4;
    c_req.stage2_trials = 4;
    c_req.no_bank_consumables = true;
    c_req.target_skill_id = Some(COMBAT.into());
    let c_rep = runner
        .run_chain_two_stage(&c_req, &SimJobToken::new(), |_| {})
        .expect("No Bank combat chain");
    let c_lo = c_rep
        .root
        .loadout_used
        .as_ref()
        .expect("combat loadout_used");
    assert!(
        c_lo.potion.is_none() && !c_lo.toolbelt.contains_key("MelvorBase:CombatPotion"),
        "No Bank combat must strip optional Deplete CombatPot: {c_lo:?}"
    );
}

#[test]
fn live_catalog_meteorite_ore_no_bank_regression() {
    let cache_path = std::env::var_os("MI2_BASE_JSON")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| Path::new(&h).join(".cache/melvor-idle-2-calc/MelvorBase.json"))
        });
    let Some(cache_path) = cache_path.filter(|p| p.exists()) else {
        return;
    };
    let raw = std::fs::read_to_string(&cache_path).expect("read cached MelvorBase.json");
    let catalog = Arc::new(
        mi2_data::load_catalog_from_str(&raw, "MelvorBase", HashMap::new())
            .expect("load live catalog"),
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MINING, 75, standard_xp_for_level(75));
    profile.set_skill_progress(WOODCUTTING, 90, standard_xp_for_level(90));
    profile.set_skill_progress(ASTROLOGY, 1, 0.0);
    profile
        .active_quest_steps
        .insert("MelvorBase:MQ10".into(), 0);
    profile
        .owned_pool
        .set_consumable_quantity(METEORITE_LOG, 30);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:StarfallSightingsLog", 30);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:GoldenStarfallSightingsLog", 30);
    profile
        .owned_pool
        .set_consumable_quantity(FILTERED_VIAL, 10);

    let mut mining_lo = SkillLoadout::default();
    mining_lo
        .toolbelt
        .insert(MINING_LOG_SLOT.into(), METEORITE_LOG.into());
    mining_lo.extra_consumables.insert(
        MINING_LOG_SLOT.into(),
        ConsumableSlotConfig::new(METEORITE_LOG, DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(MINING.into(), mining_lo);

    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("MelvorBase:WoodcuttingPotion".into(), FILTERED_VIAL.into());
    wc_lo.extra_consumables.insert(
        "MelvorBase:WoodcuttingPotion".into(),
        ConsumableSlotConfig::new(FILTERED_VIAL, DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);

    // 1. Direct Mining skill simulation stops on MeteoriteSightingsLog depletion
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(77);
    let m_out = simulate_skill_trial(
        &catalog,
        &profile,
        &profile.loadout_for_skill(MINING),
        &SkillActionTarget::Mining {
            recipe_id: METEORITE_ORE.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(24.0),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 24.0,
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(
        m_out.stop_reason,
        StopReason::RequiredConsumableDepleted,
        "live MeteoriteOre must stop when logs deplete (got {:?}, sub_actions={})",
        m_out.stop_reason,
        m_out.sub_actions_performed
    );
    assert!(m_out.sub_actions_performed <= 30 || m_out.preservation_procs > 0);

    // 2. Rankings Use Bank vs No Bank on real MeteoriteOre
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();
    let bank_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(MINING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let nb_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(MINING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let bank_met = bank_rows
        .iter()
        .find(|r| r.target_id == METEORITE_ORE)
        .unwrap();
    let nb_met = nb_rows
        .iter()
        .find(|r| r.target_id == METEORITE_ORE)
        .unwrap();
    assert!(
        bank_met.uses_bank_stock && !bank_met.is_endless,
        "live bank_met={bank_met:?}"
    );
    assert!(
        !nb_met.uses_bank_stock
            && !nb_met.is_endless
            && nb_met.sustainable_hours.is_none()
            && nb_met.blocked_reason.is_none(),
        "live nb_met must self-sustain logs via Astrology (Deedree) and not be tagged Endless: {nb_met:?}"
    );
    assert!(
        nb_met.chain_steps.iter().any(|s| {
            s.skill_id == ASTROLOGY
                && s.target_id == "MelvorBase:MeteorShower"
                && s.display_name == "Deedree"
        }),
        "live nb_met must route logs through Deedree Astrology: {:?}",
        nb_met.chain_steps
    );
    assert!(
        nb_met.true_net_gp_per_hr < bank_met.true_net_gp_per_hr,
        "live nb_met GP/hr ({}) must be strictly below bank_met GP/hr ({})",
        nb_met.true_net_gp_per_hr,
        bank_met.true_net_gp_per_hr
    );

    // 3. Live siblings: FallenStar, GoldenFallenStar, Woodcutting: WarpedCacti
    for (rock_id, log_id, qty) in [
        (
            "MelvorBase:FallenStar",
            "MelvorBase:StarfallSightingsLog",
            30u64,
        ),
        (
            "MelvorBase:GoldenFallenStar",
            "MelvorBase:GoldenStarfallSightingsLog",
            30u64,
        ),
    ] {
        let mut p = profile.clone();
        let mut lo = SkillLoadout::default();
        lo.toolbelt.insert(MINING_LOG_SLOT.into(), log_id.into());
        lo.extra_consumables.insert(
            MINING_LOG_SLOT.into(),
            ConsumableSlotConfig::new(log_id, DepletionMode::Deplete),
        );
        p.skill_loadouts.insert(MINING.into(), lo);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(79);
        let out = simulate_skill_trial(
            &catalog,
            &p,
            &p.loadout_for_skill(MINING),
            &SkillActionTarget::Mining {
                recipe_id: rock_id.into(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::DurationHours(24.0),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: 24.0,
                enforce_ingredient_stock: true,
                ..Default::default()
            },
            &mut rng,
        );
        assert_eq!(
            out.stop_reason,
            StopReason::RequiredConsumableDepleted,
            "live {rock_id} must stop when {log_id} depletes (got {:?}, sub={})",
            out.stop_reason,
            out.sub_actions_performed
        );
        assert!(out.sub_actions_performed <= qty || out.preservation_procs > 0);
        let sib_runner = SimRunner::new(Arc::clone(&catalog), p.clone());
        let sib_rows = sib_runner
            .rank_skill_methods_with_config(
                &p,
                Some(MINING),
                ObjectiveMetric::TrueNetGpPerHr,
                RankingSimOptions {
                    use_bank_stock: false,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 24.0,
                    trials: 4,
                    ..Default::default()
                },
                &token,
                |_| {},
            )
            .unwrap();
        let sib_nb = sib_rows.iter().find(|r| r.target_id == rock_id).unwrap();
        assert!(
            !sib_nb.uses_bank_stock
                && !sib_nb.is_endless
                && sib_nb.sustainable_hours.is_none()
                && sib_nb.blocked_reason.is_none(),
            "live No Bank {rock_id} must self-sustain via Astrology and not be tagged Endless: {sib_nb:?}"
        );
        let expected_ev = if rock_id == "MelvorBase:FallenStar" {
            "MelvorBase:Starfall"
        } else {
            "MelvorBase:GoldenStarfall"
        };
        assert!(
            sib_nb.chain_steps.iter().any(|s| s.skill_id == ASTROLOGY
                && s.target_id == expected_ev
                && s.display_name == "Deedree"),
            "live No Bank {rock_id} must route logs through Deedree Astrology: {:?}",
            sib_nb.chain_steps
        );
    }

    let mut wc_rng = Xoshiro256PlusPlus::seed_from_u64(83);
    let wc_out = simulate_skill_trial(
        &catalog,
        &profile,
        &profile.loadout_for_skill(WOODCUTTING),
        &SkillActionTarget::Woodcutting {
            recipe_id: WARPED_CACTI.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(24.0),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 24.0,
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut wc_rng,
    );
    assert_eq!(
        wc_out.stop_reason,
        StopReason::RequiredConsumableDepleted,
        "live WarpedCacti must stop when FilteredVial depletes (got {:?}, acts={})",
        wc_out.stop_reason,
        wc_out.actions_completed
    );
    assert!(wc_out.actions_completed <= 10 || wc_out.preservation_procs > 0);
}

#[test]
fn no_bank_preserves_explicit_self_sustain_potion_and_permanent_tool() {
    let (mut catalog, mut profile) = mining_meteorite_fixture(true);
    // Add a permanent non-consumable tool required by a dedicated slot (consumes_on: [])
    const PERM_SLOT: &str = "MelvorBase:MiningPermToolSlot";
    const PERM_TOOL: &str = "MelvorBase:PermanentPickaxeTest";
    catalog.toolbelt_slots.insert(
        PERM_SLOT.into(),
        ToolbeltSlot {
            id: PERM_SLOT.into(),
            display_name: "Permanent Tool".into(),
            skill_id: Some(MINING.into()),
            fits_type: PERM_SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        PERM_TOOL.into(),
        Item {
            id: PERM_TOOL.into(),
            display_name: "Permanent Pickaxe".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GP.into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: PERM_SLOT.into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:MiningAction".into(),
                                name: "ChanceToDoubleItems".into(),
                            },
                            from_context: None,
                            value: 1.0,
                            condition: None,
                            local_context: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    // Give MiningPotionTest a renewable zero-cost Artisan source and mark it explicit SelfSustain
    catalog.artisan_recipes.insert(
        "MelvorBase:BrewMiningPot".into(),
        ArtisanRecipe {
            id: "MelvorBase:BrewMiningPot".into(),
            skill_id: SMITHING.into(),
            display_name: "Brew Mining Pot".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: MINING_POT.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let lo = profile.skill_loadouts.get_mut(MINING).unwrap();
    lo.toolbelt.insert(PERM_SLOT.into(), PERM_TOOL.into());
    lo.potion = Some(ConsumableSlotConfig::new(
        MINING_POT,
        DepletionMode::SelfSustain,
    ));

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: COPPER_ORE.into(),
        }),
    );
    req.mode = CalcMode::SteadyState;
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.steady_state_hours = 2.0;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    req.no_bank_consumables = true;
    req.target_skill_id = Some(MINING.into());

    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("explicit SelfSustain potion + permanent tool chain");
    assert!(
        rep.blocked_reason.is_none(),
        "blocked={:?}",
        rep.blocked_reason
    );
    let root_lo = rep.root.loadout_used.as_ref().expect("root loadout_used");
    assert_eq!(
        root_lo.toolbelt.get(PERM_SLOT).map(String::as_str),
        Some(PERM_TOOL),
        "permanent non-consumable tool must stay equipped in No Bank mode"
    );
    assert_eq!(
        root_lo
            .potion
            .as_ref()
            .map(|p| (&p.item_id[..], p.depletion_mode)),
        Some((MINING_POT, DepletionMode::SelfSustain)),
        "user-explicit SelfSustain potion must stay enabled in No Bank mode"
    );
    assert!(
        rep.root.children.iter().any(|c| c.item_id == MINING_POT),
        "explicit SelfSustain potion must route its supply child node: {:?}",
        rep.root.children
    );
    assert!(
        !rep.root.children.iter().any(|c| c.item_id == METEORITE_LOG),
        "CopperOre must still strip unrelated MeteoriteSightingsLog: {:?}",
        rep.root.children
    );
}

#[test]
fn agility_stops_when_required_consumable_depletes_inside_shortcut_loop() {
    const AGILITY: &str = "MelvorBase:Agility";
    const SLOT: &str = "MelvorBase:AgilityPassSlot";
    const PASS: &str = "MelvorBase:AgilityPass";
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "GP".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.skills.insert(AGILITY.into(), skill(AGILITY, false));
    catalog.toolbelt_slots.insert(
        SLOT.into(),
        ToolbeltSlot {
            id: SLOT.into(),
            display_name: "Pass".into(),
            skill_id: Some(AGILITY.into()),
            fits_type: SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        PASS.into(),
        consumable_tool(
            PASS,
            SLOT,
            0,
            "MelvorBase:AgilityObstacleAttempted",
            None,
            None,
        ),
    );
    for oid in ["Obs0", "Obs1", "Obs2"] {
        catalog.agility_obstacles.insert(
            oid.into(),
            AgilityObstacle {
                id: oid.into(),
                display_name: oid.into(),
                icon: String::new(),
                base_interval: 1_000.0,
                technique: None,
                difficulty: 0.0,
                damage: 0.0,
                is_trap: false,
                shortcut_costs: None,
                shortcut_requirements: vec![],
            },
        );
    }
    catalog.agility_course_paths.insert(
        "Path0".into(),
        AgilityCoursePath {
            id: "Path0".into(),
            display_name: "Path0".into(),
            obstacles: vec!["Obs0".into(), "Obs1".into(), "Obs2".into()],
            base_experience: 10.0,
            base_technique_experience: 0.0,
            random_obstacle_products: vec![],
        },
    );
    catalog.agility_courses.insert(
        "Course0".into(),
        AgilityCourse {
            id: "Course0".into(),
            display_name: "Course0".into(),
            icon: String::new(),
            location: "Loc0".into(),
            paths: vec!["Path0".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: false,
            requirements: vec![Requirement {
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: AGILITY.into(),
                    item_id: PASS.into(),
                    quantity: 1,
                },
                is_or: false,
            }],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(AGILITY, 10, standard_xp_for_level(10));
    profile.agility_shortcuts.insert("Obs0".into());
    profile.owned_pool.set_consumable_quantity(PASS, 1);
    let mut lo = SkillLoadout::default();
    lo.toolbelt.insert(SLOT.into(), PASS.into());
    lo.extra_consumables.insert(
        SLOT.into(),
        ConsumableSlotConfig::new(PASS, DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(AGILITY.into(), lo);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(19);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &profile.loadout_for_skill(AGILITY),
        &SkillActionTarget::Agility {
            course_id: "Course0".into(),
            path_id: "Path0".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(1.0),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 1.0,
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(
        out.stop_reason,
        StopReason::RequiredConsumableDepleted,
        "agility must stop immediately when consumable depletes inside shortcut loop (got {:?}, sub={})",
        out.stop_reason,
        out.sub_actions_performed
    );
    assert_eq!(
        out.sub_actions_performed, 0,
        "must break outer 'course loop without falling through to Obs1/Obs2"
    );
}

#[test]
fn no_bank_preserves_explicit_infinite_access_item_and_normal_deplete_potion_unblocked() {
    let (catalog, mut profile) = mining_meteorite_fixture(true);
    let m_lo = profile.skill_loadouts.get_mut(MINING).unwrap();
    m_lo.extra_consumables.insert(
        MINING_LOG_SLOT.into(),
        ConsumableSlotConfig::new(METEORITE_LOG, DepletionMode::Infinite),
    );
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();

    let target = ChainTarget::SkillAction(SkillActionTarget::Mining {
        recipe_id: METEORITE_ORE.into(),
    });
    let mut base_req = ChainRequest::new(profile.clone(), target.clone());
    base_req.mode = CalcMode::SteadyState;
    base_req.objective = ObjectiveMetric::TrueNetGpPerHr;
    base_req.steady_state_hours = 2.0;
    base_req.stage1_trials = 4;
    base_req.stage2_trials = 4;
    base_req.target_skill_id = Some(MINING.into());

    // Normal Calculator SteadyState with Deplete potion MUST NOT be falsely blocked.
    let base_rep = runner
        .run_chain_two_stage(&base_req, &token, |_| {})
        .expect("normal Calculator SteadyState");
    assert!(
        base_rep.blocked_reason.is_none(),
        "normal SteadyState with Deplete potion must not block: {:?}",
        base_rep.blocked_reason
    );

    // No Bank mode MUST preserve explicit Infinite access item (and still strip Deplete potion).
    let mut nb_req = base_req.clone();
    nb_req.no_bank_consumables = true;
    let nb_rep = runner
        .run_chain_two_stage(&nb_req, &token, |_| {})
        .expect("No Bank with Infinite access item");
    assert!(
        nb_rep.blocked_reason.is_none(),
        "No Bank must preserve Infinite MeteoriteSightingsLog: {:?}",
        nb_rep.blocked_reason
    );
    let nb_lo = nb_rep.root.loadout_used.as_ref().expect("root loadout");
    assert_eq!(
        nb_lo
            .extra_consumables
            .get(MINING_LOG_SLOT)
            .map(|c| c.depletion_mode),
        Some(DepletionMode::Infinite),
        "explicit Infinite access slot must survive No Bank sanitization: {nb_lo:?}"
    );
    assert!(
        nb_lo.toolbelt.get(MINING_LOG_SLOT).map(String::as_str) == Some(METEORITE_LOG),
        "explicit Infinite access toolbelt entry must survive: {nb_lo:?}"
    );
    assert!(
        nb_lo.potion.is_none(),
        "optional Deplete MiningPotion must still be stripped: {nb_lo:?}"
    );
    assert!(
        !nb_rep
            .root
            .children
            .iter()
            .any(|c| c.skill_id.as_deref() == Some(ASTROLOGY) || c.item_id == METEORITE_LOG),
        "Infinite access item must not route Astrology: {:?}",
        nb_rep.root.children
    );

    let nb_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some(MINING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 2.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let met_nb = nb_rows
        .iter()
        .find(|r| r.target_id == METEORITE_ORE)
        .unwrap();
    assert!(
        met_nb.is_endless && !met_nb.uses_bank_stock && met_nb.blocked_reason.is_none(),
        "No Bank ranking row with Infinite access item must be endless and unblocked: {met_nb:?}"
    );
    assert!(
        !met_nb.chain_steps.iter().any(|s| s.skill_id == ASTROLOGY),
        "No Bank ranking row with Infinite access item must not include Astrology: {:?}",
        met_nb.chain_steps
    );
}

#[test]
fn legacy_flat_equipped_toolbelt_items_remains_unlocked() {
    let (catalog, mut profile) = mining_meteorite_fixture(true);
    profile.skill_loadouts.clear();
    profile
        .equipped_toolbelt_items
        .insert(METEORITE_LOG.into(), 30);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(23);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &profile.loadout_for_skill(MINING),
        &SkillActionTarget::Mining {
            recipe_id: METEORITE_ORE.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(3),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 1.0,
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut rng,
    );
    assert_ne!(
        out.stop_reason,
        StopReason::InvalidTarget,
        "legacy profile using equipped_toolbelt_items must remain unlocked"
    );
    assert!(
        out.sub_actions_performed > 0,
        "expected Mining actions on legacy flat toolbelt profile, got {out:?}"
    );
}

#[test]
fn combat_area_access_consumable_and_bare_ammo_no_bank_rules() {
    use mi2_sim::combat::CombatTarget;

    const WATER: &str = "MelvorBase:WarpedCactiWater";
    const CACTUS: &str = "MelvorBase:DancingCactus";
    const GOBLIN: &str = "MelvorBase:Goblin";
    const BOW: &str = "MelvorBase:TestBow";
    const ARROW: &str = "MelvorBase:TestArrow";

    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "GP".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.skills.insert(COMBAT.into(), skill(COMBAT, true));
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, false));
    for sid in [
        "MelvorBase:Hitpoints",
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Ranged",
    ] {
        catalog.skills.insert(sid.into(), skill(sid, true));
    }
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
    ] {
        catalog.equipment_slots.insert(
            slot_id.into(),
            EquipmentSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                fits_type: fits.into(),
                unlock_requirements: vec![],
            },
        );
    }
    catalog.toolbelt_slots.insert(
        "MelvorBase:CombatPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:CombatPotion".into(),
            display_name: "Combat Potion".into(),
            skill_id: Some(COMBAT.into()),
            fits_type: "MelvorBase:CombatPotion".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.weapon_types.insert(
        "MelvorBase:Bow".into(),
        WeaponType {
            id: "MelvorBase:Bow".into(),
            display_name: "Bow".into(),
            stances: vec!["MelvorBase:Accurate".into()],
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Accurate".into(),
        mi2_data::AttackStance {
            id: "MelvorBase:Accurate".into(),
            display_name: "Accurate".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".into(),
            evasion_stat: "MelvorBase:RangedEvasion".into(),
            accuracy_stat: "MelvorBase:RangedAccuracy".into(),
            experience_gain: vec![],
            bonuses: None,
        },
    );
    let mut bow_stats = CombatStatsBlock::default();
    bow_stats
        .power_ratings
        .insert("MelvorBase:Normal".into(), 20.0);
    bow_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2_000.0);
    catalog.items.insert(
        BOW.into(),
        Item {
            id: BOW.into(),
            display_name: "Test Bow".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GP.into(),
                quantity: 10,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: bow_stats,
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "MelvorBase:Bow".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    required_ammo_type: Some("MelvorBase:Arrow".into()),
                    elements: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        ARROW.into(),
        Item {
            id: ARROW.into(),
            display_name: "Test Arrow".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GP.into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Ammo".into(),
                    occupies_slots: vec!["MelvorBase:Ammo".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: true,
                    attacks: vec![],
                    ammo_type: Some("MelvorBase:Arrow".into()),
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        WATER.into(),
        consumable_tool(
            WATER,
            "MelvorBase:CombatPotion",
            0,
            "MelvorBase:EnemyKilled",
            None,
            None,
        ),
    );
    catalog.woodcutting_recipes.insert(
        "MelvorBase:GatherWater".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:GatherWater".into(),
            display_name: "Gather Water".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: WATER.into(),
                quantity: 1,
            },
            random_products_per_cut: vec![],
            random_products_per_hit: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let make_enemy = |id: &str| {
        let mut stats = CombatStatsBlock::default();
        stats.power_ratings.insert("MelvorBase:Normal".into(), 1.0);
        stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 4_000.0);
        Enemy {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            levels: {
                let mut m = std::collections::BTreeMap::new();
                m.insert("MelvorBase:Hitpoints".into(), 10);
                m.insert("MelvorBase:Attack".into(), 1);
                m.insert("MelvorBase:Strength".into(), 1);
                m.insert("MelvorBase:Defence".into(), 1);
                m
            },
            stats,
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            ignore_completion: false,
            stances: vec![],
            drops: DropPool {
                fixed_currencies: vec![mi2_data::CurrencyRange {
                    currency_id: GP.into(),
                    min_quantity: 50,
                    max_quantity: 50,
                }],
                ..Default::default()
            },
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
        }
    };
    catalog.enemies.insert(CACTUS.into(), make_enemy(CACTUS));
    catalog.enemies.insert(GOBLIN.into(), make_enemy(GOBLIN));
    catalog.combat_areas.insert(
        "MelvorBase:QuestPathToMelvor".into(),
        CombatArea {
            id: "MelvorBase:QuestPathToMelvor".into(),
            display_name: "Path to Melvor".into(),
            icon: String::new(),
            category: "MelvorBase:Normal".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec![CACTUS.into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![Requirement {
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: COMBAT.into(),
                    item_id: WATER.into(),
                    quantity: 1,
                },
                is_or: false,
            }],
            display_requirements: vec![],
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:Meadow".into(),
        CombatArea {
            id: "MelvorBase:Meadow".into(),
            display_name: "Meadow".into(),
            icon: String::new(),
            category: "MelvorBase:Normal".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec![GOBLIN.into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 30, standard_xp_for_level(30));
    profile.set_skill_progress("MelvorBase:Ranged", 30, standard_xp_for_level(30));
    profile.owned_pool.mark_owned(BOW);
    profile.owned_pool.set_consumable_quantity(ARROW, 100);
    profile.owned_pool.set_consumable_quantity(WATER, 10);
    let mut lo = SkillLoadout::default();
    lo.equipment.insert("MelvorBase:Weapon".into(), BOW.into());
    lo.equipment.insert("MelvorBase:Ammo".into(), ARROW.into());
    lo.attack_stance = Some("MelvorBase:Accurate".into());
    lo.potion = Some(ConsumableSlotConfig::new(WATER, DepletionMode::Deplete));
    lo.toolbelt
        .insert("MelvorBase:CombatPotion".into(), WATER.into());
    profile.skill_loadouts.insert(COMBAT.into(), lo);

    let token = SimJobToken::new();
    // 1. Unfarmable bare ammo in No Bank mode must already be rejected in Stage-1 preview
    //    (before Stage-2 deep refinement), exercising `screen_combat_candidate::check_unobtainable`.
    let unfarmable_runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
    let streamed_batches = std::sync::Mutex::new(Vec::new());
    let nb_unfarm = unfarmable_runner
        .rank_skill_methods_with_progress(
            &profile,
            Some(COMBAT),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 2.0,
                trials: 4,
                ..Default::default()
            },
            true,
            &token,
            |batch| {
                streamed_batches.lock().unwrap().push(batch);
            },
            |_, _, _| {},
        )
        .unwrap();
    let stage1_batches = streamed_batches.into_inner().unwrap();
    assert!(
        !stage1_batches.is_empty(),
        "expected Stage-1 streamed Combat preview batch"
    );
    let stage1_gob = stage1_batches[0]
        .iter()
        .find(|r| r.target_id == GOBLIN)
        .expect("Goblin in Stage-1 preview batch");
    assert!(
        !stage1_gob.uses_bank_stock
            && !stage1_gob.is_endless
            && stage1_gob.true_net_gp_per_hr == 0.0
            && stage1_gob.blocked_reason.is_some(),
        "Stage-1 Combat screen must reject unfarmable bare arrow before deep refine: {stage1_gob:?}"
    );
    let gob_unfarm = nb_unfarm.iter().find(|r| r.target_id == GOBLIN).unwrap();
    assert!(
        !gob_unfarm.uses_bank_stock
            && !gob_unfarm.is_endless
            && gob_unfarm.true_net_gp_per_hr == 0.0
            && gob_unfarm.blocked_reason.is_some(),
        "No Bank with unfarmable bare arrow must be unobtainable: {gob_unfarm:?}"
    );

    // 2. Make arrows renewable -> DancingCactus keeps/self-sustains WarpedCactiWater; Goblin strips it!
    catalog.woodcutting_recipes.insert(
        "MelvorBase:GatherArrows".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:GatherArrows".into(),
            display_name: "Gather Arrows".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: ARROW.into(),
                quantity: 5,
            },
            random_products_per_cut: vec![],
            random_products_per_hit: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    let mut cactus_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Combat(CombatTarget::Enemy(CACTUS.into())),
    );
    cactus_req.mode = CalcMode::SteadyState;
    cactus_req.steady_state_hours = 2.0;
    cactus_req.stage1_trials = 4;
    cactus_req.stage2_trials = 4;
    cactus_req.no_bank_consumables = true;
    cactus_req.target_skill_id = Some(COMBAT.into());
    let cactus_rep = runner
        .run_chain_two_stage(&cactus_req, &token, |_| {})
        .expect("DancingCactus No Bank");
    assert!(
        cactus_rep.blocked_reason.is_none(),
        "blocked={:?}",
        cactus_rep.blocked_reason
    );
    let cactus_lo = cactus_rep
        .root
        .loadout_used
        .as_ref()
        .expect("cactus loadout");
    assert_eq!(
        cactus_lo
            .potion
            .as_ref()
            .map(|p| (p.item_id.as_str(), p.depletion_mode)),
        Some((WATER, DepletionMode::SelfSustain)),
        "DancingCactus must keep WarpedCactiWater as SelfSustain: {cactus_lo:?}"
    );
    assert_eq!(
        cactus_lo
            .ammo
            .as_ref()
            .map(|a| (a.item_id.as_str(), a.depletion_mode)),
        Some((ARROW, DepletionMode::SelfSustain)),
        "bare ammo must promote to SelfSustain in No Bank: {cactus_lo:?}"
    );
    assert!(
        cactus_rep.root.children.iter().any(|c| c.item_id == WATER),
        "DancingCactus must route WarpedCactiWater child: {:?}",
        cactus_rep.root.children
    );
    assert!(
        cactus_rep.root.children.iter().any(|c| c.item_id == ARROW),
        "DancingCactus must route bare arrow child: {:?}",
        cactus_rep.root.children
    );

    let mut goblin_req = ChainRequest::new(
        profile,
        ChainTarget::Combat(CombatTarget::Enemy(GOBLIN.into())),
    );
    goblin_req.mode = CalcMode::SteadyState;
    goblin_req.steady_state_hours = 2.0;
    goblin_req.stage1_trials = 4;
    goblin_req.stage2_trials = 4;
    goblin_req.no_bank_consumables = true;
    goblin_req.target_skill_id = Some(COMBAT.into());
    let goblin_rep = runner
        .run_chain_two_stage(&goblin_req, &token, |_| {})
        .expect("Goblin No Bank");
    assert!(
        goblin_rep.blocked_reason.is_none(),
        "blocked={:?}",
        goblin_rep.blocked_reason
    );
    let goblin_lo = goblin_rep
        .root
        .loadout_used
        .as_ref()
        .expect("goblin loadout");
    assert!(
        goblin_lo.potion.is_none() && !goblin_lo.toolbelt.contains_key("MelvorBase:CombatPotion"),
        "Goblin must strip unrelated WarpedCactiWater: {goblin_lo:?}"
    );
    assert!(
        !goblin_rep.root.children.iter().any(|c| c.item_id == WATER),
        "Goblin must not route WarpedCactiWater: {:?}",
        goblin_rep.root.children
    );
    assert!(
        goblin_rep.root.children.iter().any(|c| c.item_id == ARROW),
        "Goblin must route bare arrow child: {:?}",
        goblin_rep.root.children
    );
}
