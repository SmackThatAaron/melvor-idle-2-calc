use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AttackStance, ChanceItemQty, CombatStatsBlock, ComponentModifier, CostBundle,
    Currency, CurrencyQty, DropPool, Enemy, EquipmentCapability, EquipmentSlot, FiremakingRecipe,
    FishingLocation, FishingRecipe, GameCatalog, HuntingAnimal, HuntingLocation, Imbuement, Item,
    ItemCapabilities, ItemQty, MagicSpell, ModifierBundle, Quest, QuestStep, QuestStepTask,
    QuestVisualRequirements, SacrificialAnvilRewardMode, ShopProvides, ShopPurchase, Skill,
    SpellBook, StatKey, ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType,
    WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::optimizer::precompute_owned_combat_presets;
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner};
use mi2_sim::skills::SkillActionTarget;

const GOLD: &str = "MelvorBase:GoldPieces";
const SLAYER_COINS: &str = "MelvorBase:SlayerCoins";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const FISHING: &str = "MelvorBase:Fishing";
const FIREMAKING: &str = "MelvorBase:Firemaking";
const SMITHING: &str = "MelvorBase:Smithing";
const COOKING: &str = "MelvorBase:Cooking";
const HUNTING: &str = "MelvorBase:Hunting";
const MAGIC: &str = "MelvorBase:Magic";

fn mk_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn mk_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GOLD.into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn add_gold(catalog: &mut GameCatalog) {
    catalog.currencies.insert(
        GOLD.into(),
        Currency {
            id: GOLD.into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
}

fn add_magic_wand_and_spell(
    catalog: &mut GameCatalog,
    spell_id: &str,
    rune_id: &str,
    spell_max_hit: f64,
) {
    catalog.skills.insert(MAGIC.into(), mk_skill(MAGIC, "Magic", true));
    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.weapon_types.insert(
        "MelvorBase:Wand".into(),
        WeaponType {
            id: "MelvorBase:Wand".into(),
            display_name: "Wand".into(),
            stances: vec!["MelvorBase:Magic".into()],
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Magic".into(),
        AttackStance {
            id: "MelvorBase:Magic".into(),
            display_name: "Magic".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".into(),
            accuracy_stat: "MelvorBase:MagicAccuracy".into(),
            evasion_stat: "MelvorBase:MagicEvasion".into(),
            experience_gain: vec![],
            bonuses: None,
        },
    );
    let mut wand = mk_item("test:MagicWand", "Magic Wand", 50);
    let mut wstats = CombatStatsBlock::default();
    wstats.stats.insert("MelvorBase:AttackSpeed".into(), 2.4);
    wand.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec![],
        can_equip_quantity: false,
        stats: wstats,
        bonuses: None,
        requirements: vec![],
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    wand.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Wand".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Air".into()],
        required_ammo_type: None,
    });
    catalog.items.insert(wand.id.clone(), wand);
    catalog
        .items
        .entry(rune_id.into())
        .or_insert_with(|| mk_item(rune_id, rune_id, 5));
    catalog
        .spell_books
        .entry("test:Book".into())
        .or_insert_with(|| SpellBook {
            id: "test:Book".into(),
            display_name: "Standard Book".into(),
            icon: String::new(),
            requirements: vec![],
        });
    let mut sp_stats = CombatStatsBlock::default();
    sp_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), spell_max_hit);
    catalog.magic_spells.insert(
        spell_id.into(),
        MagicSpell {
            id: spell_id.into(),
            display_name: spell_id.into(),
            icon: String::new(),
            book: "test:Book".into(),
            element: "MelvorBase:Air".into(),
            stats: sp_stats,
            rune_costs: vec![ItemQty {
                item_id: rune_id.into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
}

fn add_gp_shop_purchase(
    catalog: &mut GameCatalog,
    purchase_id: &str,
    item_id: &str,
    gp_cost: i64,
    requirements: Vec<Requirement>,
) {
    catalog.shop_purchases.insert(
        purchase_id.into(),
        ShopPurchase {
            id: purchase_id.into(),
            display_name: purchase_id.into(),
            icon: String::new(),
            description: None,
            subcategory: "test:General".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: item_id.into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: gp_cost,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements,
            display_requirements: vec![],
        },
    );
}

// =========================================================================
// Bug 1: Non-combat skilling wearing Magic wand must NOT be rune_bounded
// or halted on rune depletion in schedule.rs / schedule/stock.rs.
// =========================================================================
#[test]
fn bug1_non_combat_skilling_wearing_magic_wand_not_rune_bounded_or_halted() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    c.skills
        .insert(WOODCUTTING.into(), mk_skill(WOODCUTTING, "Woodcutting", false));
    c.items
        .insert("test:OakLog".into(), mk_item("test:OakLog", "Oak Log", 10));
    c.woodcutting_recipes.insert(
        "test:OakTree".into(),
        WoodcuttingRecipe {
            id: "test:OakTree".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 0,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    add_magic_wand_and_spell(&mut c, "test:AirStrike", "test:AirRune", 10.0);
    // Also give AirRune a toolbelt consumable capability used in Infinite mode on Woodcutting so
    // `DemandRows::describe` evaluates `kit_uses_rune` for `test:AirRune` on a non-combat target.
    c.toolbelt_slots.insert(
        "test:FocusSlot".into(),
        ToolbeltSlot {
            id: "test:FocusSlot".into(),
            display_name: "Focus Slot".into(),
            skill_id: None,
            fits_type: "test:FocusType".into(),
            unlock_requirements: vec![],
        },
    );
    if let Some(rune) = c.items.get_mut("test:AirRune") {
        rune.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "test:FocusType".into(),
            can_equip_quantity: true,
            bonuses: None,
            requirements: vec![],
            consumes_on: vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: serde_json::json!({}),
            }],
        });
    }
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(WOODCUTTING, 50);
    profile.set_skill_level(MAGIC, 50);
    profile.owned_pool.mark_owned("test:MagicWand");
    // 0 AirRune in bank, Magic wand equipped in Woodcutting loadout with Deplete rune mode!
    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:MagicWand".into());
    wc_lo.attack_stance = Some("MelvorBase:Magic".into());
    wc_lo.magic_spell = Some("test:AirStrike".into());
    wc_lo.rune_depletion_mode = DepletionMode::Deplete;
    wc_lo.extra_consumables.insert(
        "test:FocusSlot".into(),
        mi2_data::profile::ConsumableSlotConfig::new("test:AirRune", DepletionMode::Infinite),
    );
    profile.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:OakTree".into(),
        }),
    );
    req.mode = CalcMode::SteadyState;
    req.steady_state_hours = 1.0;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let sched = AfkSchedule::SingleWindow {
        hours: 1.0,
        offline_cap_hours: None,
    };
    let report = runner
        .optimize_afk_schedule(&req, &sched, &SimJobToken::new())
        .expect("schedule report");

    assert!(
        report.total_active_hours > 0.95,
        "Non-combat Woodcutting wearing a Magic wand with 0 runes must run the full 1h block, not halt (active={:.3}h, idle={:.3}h, warnings={:?})",
        report.total_active_hours,
        report.total_idle_waste_hours,
        report.p90_shortfall_warnings
    );
    assert!(
        report.total_idle_waste_hours < 0.05,
        "Woodcutting must not incur rune-exhaustion idle waste: {:.3}h",
        report.total_idle_waste_hours
    );
    assert!(
        report.p90_shortfall_warnings.is_empty(),
        "Woodcutting must not emit rune P90 shortfall warnings: {:?}",
        report.p90_shortfall_warnings
    );
    for block in &report.blocks {
        assert!(
            !block.warnings.iter().any(|w| w.contains("rune") || w.contains("Rune")),
            "Woodcutting block must not warn about runes: {:?}",
            block.warnings
        );
        assert!(
            !block
                .stock_requirements
                .iter()
                .any(|sr| sr.item_id == "test:AirRune" && (sr.has_p90_shortfall || !sr.assumed_supply)),
            "Woodcutting block must not mark Infinite AirRune toolbelt item as finite/shortfall via kit_uses_rune: {:?}",
            block.stock_requirements
        );
    }
}

// =========================================================================
// Bug 2: runner.rs baseline fallback comparison when Best Owned picks a
// worse override than baseline for Fishing (Priority unlocked), Artisan
// alt-modes (Sacrificial Anvil), and Hunting.
// =========================================================================
#[test]
fn bug2_runner_baseline_fallback_fishing_priority_artisan_alt_and_hunting() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    for (id, name) in [
        (FISHING, "Fishing"),
        (SMITHING, "Smithing"),
        (HUNTING, "Hunting"),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, false));
    }

    // Costly doubling toolbelt charm: sells for 200 GP/charge, gives +100% DoublingChance across
    // Fishing, Smithing (ArtisanAction), and Hunting, and consumes 1 charge per XP-granting action.
    c.toolbelt_slots.insert(
        "test:CharmSlot".into(),
        ToolbeltSlot {
            id: "test:CharmSlot".into(),
            display_name: "Charm Slot".into(),
            skill_id: None,
            fits_type: "test:CharmType".into(),
            unlock_requirements: vec![],
        },
    );
    let mut charm = mk_item("test:CostlyCharm", "Costly Doubling Charm", 200);
    charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "test:CharmType".into(),
        can_equip_quantity: true,
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FishingAction".into(),
                        name: "DoublingChance".into(),
                    },
                    value: 1.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ArtisanAction".into(),
                        name: "DoublingChance".into(),
                    },
                    value: 1.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:HuntingAction".into(),
                        name: "DoublingChance".into(),
                    },
                    value: 1.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            combat_effect: vec![],
        }),
        requirements: vec![],
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: serde_json::json!({}),
        }],
    });
    c.items.insert(charm.id.clone(), charm);

    // --- 1. Fishing with Priority unlocked ---
    c.fishing_locations.insert(
        "test:Coast".into(),
        FishingLocation {
            id: "test:Coast".into(),
            display_name: "Coast".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![], // unlocked!
        },
    );
    c.items
        .insert("test:RichFish".into(), mk_item("test:RichFish", "Rich Fish", 1000));
    c.items
        .insert("test:CheapFishA".into(), mk_item("test:CheapFishA", "Cheap Fish A", 5));
    c.items
        .insert("test:CheapFishB".into(), mk_item("test:CheapFishB", "Cheap Fish B", 2));
    // Representative recipe (lexicographically first): RichSpot -> CostlyRing is huge profit!
    c.fishing_recipes.insert(
        "test:AFishRich".into(),
        FishingRecipe {
            id: "test:AFishRich".into(),
            display_name: "Rich Spot".into(),
            icon: String::new(),
            location: "test:Coast".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "test:RichFish".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Cheap spot (lexicographically second): CostlyRing loses 195 GP/action!
    c.fishing_recipes.insert(
        "test:BFishCheap".into(),
        FishingRecipe {
            id: "test:BFishCheap".into(),
            display_name: "Cheap Spot".into(),
            icon: String::new(),
            location: "test:Coast".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "test:CheapFishA".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
                WeightedItemDrop {
                    item_id: "test:CheapFishB".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // --- 2. Smithing with unlocked Sacrificial Anvil reward mode ---
    c.items
        .insert("test:RichIngot".into(), mk_item("test:RichIngot", "Rich Ingot", 1000));
    c.items
        .insert("test:CheapNail".into(), mk_item("test:CheapNail", "Cheap Nail", 5));
    c.sacrificial_anvil_reward_modes.insert(
        "test:AnvilMode".into(),
        SacrificialAnvilRewardMode {
            id: "test:AnvilMode".into(),
            display_name: "Sacrificial Anvil".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 1.0,
            bonus_xp_multiplier: 1.25,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 0.0,
            collectable_weight: 0.0,
            collectables: vec![],
            allowed_categories: vec!["test:SmithCat".into()],
            disallowed_categories: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:ASmithRich".into(),
        ArtisanRecipe {
            id: "test:ASmithRich".into(),
            skill_id: SMITHING.into(),
            display_name: "Rich Ingot".into(),
            icon: String::new(),
            category: Some("test:SmithCat".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "test:RichIngot".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:BSmithCheap".into(),
        ArtisanRecipe {
            id: "test:BSmithCheap".into(),
            skill_id: SMITHING.into(),
            display_name: "Cheap Nail".into(),
            icon: String::new(),
            category: Some("test:SmithCat".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "test:CheapNail".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // --- 3. Hunting with Trapless unlocked ---
    c.hunting_locations.insert(
        "test:Woods".into(),
        HuntingLocation {
            id: "test:Woods".into(),
            display_name: "Woods".into(),
            icon: String::new(),
            base_survey_interval: 1_000.0,
            base_surveying_experience: 1.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.items
        .insert("test:RichPelt".into(), mk_item("test:RichPelt", "Rich Pelt", 1000));
    c.items
        .insert("test:CheapPelt".into(), mk_item("test:CheapPelt", "Cheap Pelt", 5));
    let mk_animal = |id: &str, name: &str, prod: &str| HuntingAnimal {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        location: "test:Woods".into(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: vec![],
        trap_type: None,
        base_experience: 10.0,
        log_to_journal: false,
        base_journal_tracking_experience: 0.0,
        base_journal_trapping_experience: 0.0,
        base_min_tracking_steps: 1,
        base_max_tracking_steps: 1,
        base_min_track_interval: 1_000.0,
        base_max_track_interval: 1_000.0,
        base_min_trap_interval: 1_000.0,
        base_max_trap_interval: 1_000.0,
        base_track_success_chance: 1.0,
        base_trap_success_chance: 1.0,
        products: vec![ChanceItemQty {
            item_id: prod.into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        surveying_products: vec![],
        rare_species: vec![],
        base_rare_species_chance: 0.0,
        enable_trapless: true,
        trapless_bonuses: vec![],
        trapless_requirements: vec![],
        requirements: vec![],
        display_requirements: vec![],
    };
    c.hunting_animals.insert(
        "test:AHuntRich".into(),
        mk_animal("test:AHuntRich", "Rich Stag", "test:RichPelt"),
    );
    let mut cheap_trapped = mk_animal("test:BHuntCheap", "Cheap Hare", "test:CheapPelt");
    cheap_trapped.trap_type = Some("test:SnareType".into());
    c.hunting_animals
        .insert("test:BHuntCheap".into(), cheap_trapped);
    let mut snare = mk_item("test:Snare", "Simple Snare", 1);
    snare.capabilities.hunting_trap = Some(mi2_data::HuntingTrapCapability {
        trap_type: "test:SnareType".into(),
        trap_bonuses: vec![],
        fail_bonuses: vec![],
    });
    c.items.insert(snare.id.clone(), snare);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    for s in [FISHING, SMITHING, HUNTING] {
        profile.set_skill_level(s, 50);
    }
    profile
        .owned_pool
        .set_bank_quantity("test:CostlyCharm", 100_000);
    profile.owned_pool.set_bank_quantity("test:Snare", 10_000);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let opts = RankingSimOptions {
        schedule_aware: false,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: true,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 1.0,
        trials: 4,
    };

    for (skill, rich_id, cheap_id) in [
        (FISHING, "test:AFishRich", "test:BFishCheap"),
        (SMITHING, "test:ASmithRich", "test:BSmithCheap"),
        (HUNTING, "test:AHuntRich", "test:BHuntCheap"),
    ] {
        let rows = runner
            .rank_skill_methods_with_config(
                &profile,
                Some(skill),
                ObjectiveMetric::TrueNetGpPerHr,
                opts,
                &SimJobToken::new(),
                |_| {},
            )
            .expect("rankings");
        let rich = rows
            .iter()
            .find(|r| r.target_id == rich_id)
            .unwrap_or_else(|| panic!("missing rich row for {skill}"));
        let cheap = rows
            .iter()
            .find(|r| r.target_id == cheap_id)
            .unwrap_or_else(|| panic!("missing cheap row for {skill}"));

        assert!(
            rich.auto_selected_badge
                .as_deref()
                .is_some_and(|b| b.contains("Best Owned")),
            "{skill} rich representative must trigger Best Owned override; badge={:?}",
            rich.auto_selected_badge
        );
        assert!(
            cheap.true_net_gp_per_hr > 0.0,
            "{skill} cheap recipe must fall back to baseline (+GP/hr) instead of losing GP with costly Best Owned ring (got {:.1} GP/hr, badge={:?})",
            cheap.true_net_gp_per_hr,
            cheap.auto_selected_badge
        );
        assert!(
            !cheap
                .auto_selected_badge
                .as_deref()
                .is_some_and(|b| b.contains("Best Owned")),
            "{skill} cheap recipe must drop Best Owned badge after falling back to baseline; badge={:?}",
            cheap.auto_selected_badge
        );
    }
}

// =========================================================================
// Bug 3: quests.rs eta_hours_with_ingredients_opt propagates None for
// unobtainable upstream ingredients (restoring remaining_bank), treats
// unlocked GP-only shop ingredients as 0.0h, and computes Firemaking `per`
// from r.products quantity/chance when item_filter is Some.
// =========================================================================
#[test]
fn bug3_quests_unobtainable_ingredient_none_bank_restore_gp_shop_and_firemaking_per() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    c.currencies.insert(
        SLAYER_COINS.into(),
        Currency {
            id: SLAYER_COINS.into(),
            display_name: "Slayer Coins".into(),
            display_name_short: "SC".into(),
            icon: String::new(),
            display_priority: 1,
        },
    );
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (COOKING, "Cooking"),
        (FIREMAKING, "Firemaking"),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, false));
    }

    for id in [
        "test:SharedHerb",
        "test:NoSourceGem",
        "test:UnpriceableDish",
        "test:SimpleTea",
        "test:GpShopSalt",
        "test:LockedShopSalt",
        "test:TokenShopSalt",
        "test:GpSaltedDish",
        "test:LockedSaltedDish",
        "test:TokenSaltedDish",
        "test:RichLog",
        "test:Charcoal",
        "test:RareAsh",
    ] {
        c.items.insert(id.into(), mk_item(id, id, 10));
    }

    // SharedHerb can be gathered slowly (6s each) via Woodcutting so any stolen bank stock is visible.
    c.woodcutting_recipes.insert(
        "test:GatherHerb".into(),
        WoodcuttingRecipe {
            id: "test:GatherHerb".into(),
            display_name: "Gather Herb".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 6_000.0,
            product: ItemQty {
                item_id: "test:SharedHerb".into(),
                quantity: 1,
            },
            base_max_health: 0,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.woodcutting_recipes.insert(
        "test:ChopRichLog".into(),
        WoodcuttingRecipe {
            id: "test:ChopRichLog".into(),
            display_name: "Chop Rich Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 6_000.0,
            product: ItemQty {
                item_id: "test:RichLog".into(),
                quantity: 1,
            },
            base_max_health: 0,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mk_cook = |id: &str, ings: Vec<&str>, prod: &str| mi2_data::CookingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: 2_000.0,
        difficulty: 1.0,
        ingredients: CostBundle {
            items: ings
                .into_iter()
                .map(|i| ItemQty {
                    item_id: i.into(),
                    quantity: 1,
                })
                .collect(),
            currencies: vec![],
        },
        products: vec![ChanceItemQty {
            item_id: prod.into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        requirements: vec![],
        display_requirements: vec![],
    };

    c.cooking_recipes.insert(
        "test:CookUnpriceable".into(),
        mk_cook(
            "test:CookUnpriceable",
            vec!["test:SharedHerb", "test:NoSourceGem"],
            "test:UnpriceableDish",
        ),
    );
    c.cooking_recipes.insert(
        "test:CookTea".into(),
        mk_cook("test:CookTea", vec!["test:SharedHerb"], "test:SimpleTea"),
    );
    c.cooking_recipes.insert(
        "test:CookGpSalt".into(),
        mk_cook("test:CookGpSalt", vec!["test:GpShopSalt"], "test:GpSaltedDish"),
    );
    c.cooking_recipes.insert(
        "test:CookLockedSalt".into(),
        mk_cook(
            "test:CookLockedSalt",
            vec!["test:LockedShopSalt"],
            "test:LockedSaltedDish",
        ),
    );
    c.cooking_recipes.insert(
        "test:CookTokenSalt".into(),
        mk_cook(
            "test:CookTokenSalt",
            vec!["test:TokenShopSalt"],
            "test:TokenSaltedDish",
        ),
    );

    // Shop purchases: GP-only unlocked, GP-only locked (Lv99), and non-GP (SlayerCoins).
    add_gp_shop_purchase(&mut c, "shop:GpSalt", "test:GpShopSalt", 5, vec![]);
    add_gp_shop_purchase(
        &mut c,
        "shop:LockedSalt",
        "test:LockedShopSalt",
        5,
        vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: COOKING.into(),
                level: 99,
            },
        }],
    );
    c.shop_purchases.insert(
        "shop:TokenSalt".into(),
        ShopPurchase {
            id: "shop:TokenSalt".into(),
            display_name: "Token Salt".into(),
            icon: String::new(),
            description: None,
            subcategory: "test:General".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:TokenShopSalt".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: SLAYER_COINS.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Firemaking recipe: 1 RichLog -> 4 Charcoal (100% chance) + 1 RareAsh (50% chance)
    c.firemaking_recipes.insert(
        "test:BurnRichLog".into(),
        FiremakingRecipe {
            id: "test:BurnRichLog".into(),
            display_name: "Burn Rich Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 2_000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:RichLog".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![
                ChanceItemQty {
                    item_id: "test:Charcoal".into(),
                    quantity: 4,
                    chance: 1.0,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "test:RareAsh".into(),
                    quantity: 1,
                    chance: 0.5,
                    is_collectable: false,
                },
            ],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mk_provide_quest = |id: &str, steps: Vec<(&str, i64)>| Quest {
        id: id.into(),
        display_name: id.into(),
        description: None,
        category: None,
        step_count: steps.len(),
        ignore_completion: false,
        steps: steps
            .into_iter()
            .enumerate()
            .map(|(i, (item_id, qty))| QuestStep {
                id: format!("s{i}"),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: format!("t{i}"),
                    goals: vec![],
                    condition_goals: vec![],
                    cost_items: vec![ItemQty {
                        item_id: item_id.into(),
                        quantity: qty,
                    }],
                    cost_currencies: vec![],
                }],
            })
            .collect(),
        visual_required: QuestVisualRequirements::default(),
        visual_recommended: QuestVisualRequirements::default(),
        rewards: Default::default(),
        requirements: vec![],
        display_requirements: vec![],
    };

    c.quests.insert(
        "q:UnobtainableRestore".into(),
        mk_provide_quest(
            "q:UnobtainableRestore",
            vec![("test:UnpriceableDish", 5), ("test:SimpleTea", 5)],
        ),
    );
    c.quests.insert(
        "q:GpShop".into(),
        mk_provide_quest("q:GpShop", vec![("test:GpSaltedDish", 5)]),
    );
    c.quests.insert(
        "q:LockedShop".into(),
        mk_provide_quest("q:LockedShop", vec![("test:LockedSaltedDish", 5)]),
    );
    c.quests.insert(
        "q:TokenShop".into(),
        mk_provide_quest("q:TokenShop", vec![("test:TokenSaltedDish", 5)]),
    );
    c.quests.insert(
        "q:FmCharcoal".into(),
        mk_provide_quest("q:FmCharcoal", vec![("test:Charcoal", 20)]),
    );
    c.quests.insert(
        "q:FmRareAsh".into(),
        mk_provide_quest("q:FmRareAsh", vec![("test:RareAsh", 5)]),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut base_profile = PlayerProfile::default();
    for s in [WOODCUTTING, COOKING, FIREMAKING] {
        base_profile.set_skill_level(s, 50);
    }

    // 3a: Unobtainable ingredient -> timing_incomplete & restores remaining_bank for Step 1.
    let mut prof_5_herb = base_profile.clone();
    prof_5_herb
        .owned_pool
        .set_bank_quantity("test:SharedHerb", 5);
    let rep_5 = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: prof_5_herb,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("rep_5");
    let rep_0 = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: base_profile.clone(),
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("rep_0");

    let q_unob_5 = rep_5
        .quests
        .iter()
        .find(|q| q.quest_id == "q:UnobtainableRestore")
        .unwrap();
    let q_unob_0 = rep_0
        .quests
        .iter()
        .find(|q| q.quest_id == "q:UnobtainableRestore")
        .unwrap();
    assert!(
        q_unob_5.timing_incomplete,
        "Unobtainable upstream ingredient must mark quest timing_incomplete"
    );
    assert!(
        q_unob_5.steps[0].estimated_hours == 0.0,
        "Unobtainable Step 0 must return None (0.0h unpriced), got {:.5}h",
        q_unob_5.steps[0].estimated_hours
    );
    assert!(
        q_unob_0.steps[1].estimated_hours > q_unob_5.steps[1].estimated_hours + 0.005,
        "Step 0 returning None must restore SharedHerb to remaining_bank so Step 1 uses all 5 banked herbs (0-herb={:.5}h vs 5-herb={:.5}h)",
        q_unob_0.steps[1].estimated_hours,
        q_unob_5.steps[1].estimated_hours
    );

    // 3b: GP-only unlocked shop ingredient -> 0.0h (not timing_incomplete); locked/token shop -> timing_incomplete.
    let q_gp = rep_0
        .quests
        .iter()
        .find(|q| q.quest_id == "q:GpShop")
        .unwrap();
    let q_locked = rep_0
        .quests
        .iter()
        .find(|q| q.quest_id == "q:LockedShop")
        .unwrap();
    let q_token = rep_0
        .quests
        .iter()
        .find(|q| q.quest_id == "q:TokenShop")
        .unwrap();
    assert!(
        !q_gp.timing_incomplete && q_gp.steps[0].estimated_hours > 0.0,
        "Unlocked GP-only shop ingredient must price cleanly: incomplete={}, h={:.5}",
        q_gp.timing_incomplete,
        q_gp.steps[0].estimated_hours
    );
    assert!(
        q_locked.timing_incomplete,
        "Locked shop ingredient must propagate None -> timing_incomplete"
    );
    assert!(
        q_token.timing_incomplete,
        "Non-GP shop ingredient must propagate None -> timing_incomplete"
    );

    // 3c: Firemaking `per` uses r.products quantity (4) and chance (0.5) when item_filter is Some.
    let mut prof_5_logs = base_profile.clone();
    prof_5_logs.owned_pool.set_bank_quantity("test:RichLog", 5);
    let mut prof_20_logs = base_profile.clone();
    prof_20_logs
        .owned_pool
        .set_bank_quantity("test:RichLog", 20);
    let rep_5l = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: prof_5_logs,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("rep_5l");
    let rep_20l = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: prof_20_logs,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("rep_20l");

    let charcoal_5 = rep_5l
        .quests
        .iter()
        .find(|q| q.quest_id == "q:FmCharcoal")
        .unwrap();
    let charcoal_20 = rep_20l
        .quests
        .iter()
        .find(|q| q.quest_id == "q:FmCharcoal")
        .unwrap();
    assert!(
        (charcoal_5.steps[0].estimated_hours - charcoal_20.steps[0].estimated_hours).abs() < 1e-6,
        "20 Charcoal at 4/action only needs 5 RichLog (no Woodcutting shortfall!): 5-logs={:.5}h vs 20-logs={:.5}h",
        charcoal_5.steps[0].estimated_hours,
        charcoal_20.steps[0].estimated_hours
    );

    let ash_5 = rep_5l
        .quests
        .iter()
        .find(|q| q.quest_id == "q:FmRareAsh")
        .unwrap();
    let ash_20 = rep_20l
        .quests
        .iter()
        .find(|q| q.quest_id == "q:FmRareAsh")
        .unwrap();
    assert!(
        ash_5.steps[0].estimated_hours > ash_20.steps[0].estimated_hours + 0.005,
        "5 RareAsh at 0.5/action needs 10 RichLog, so 5 banked logs must add Woodcutting ETA for the remaining 5 logs (5-logs={:.5}h vs 20-logs={:.5}h)",
        ash_5.steps[0].estimated_hours,
        ash_20.steps[0].estimated_hours
    );
}

// =========================================================================
// Bug 4: quests.rs deficit_skills must include q.display_requirements.
// =========================================================================
#[test]
fn bug4_quests_display_requirements_level_deficit_computed() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    c.skills
        .insert(WOODCUTTING.into(), mk_skill(WOODCUTTING, "Woodcutting", false));
    c.items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 5));
    c.woodcutting_recipes.insert(
        "test:Tree".into(),
        WoodcuttingRecipe {
            id: "test:Tree".into(),
            display_name: "Normal Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 0,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.quests.insert(
        "q:DisplayGated".into(),
        Quest {
            id: "q:DisplayGated".into(),
            display_name: "Display Gated Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: WOODCUTTING.into(),
                    level: 15,
                },
            }],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(WOODCUTTING, 1);

    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("plan");

    let q = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:DisplayGated")
        .unwrap();
    let wc_req = q
        .skill_requirements
        .iter()
        .find(|r| r.skill_id == WOODCUTTING)
        .expect("Woodcutting display requirement");
    assert!(
        wc_req.estimated_hours > 0.0 && wc_req.best_method_name.is_some(),
        "Display-gated Woodcutting level requirement must have best XP method & positive ETA: {:?}",
        wc_req
    );
    assert!(
        q.skill_prep_hours > 0.0 && !q.timing_incomplete,
        "Quest must compute skill_prep_hours ({:.4}h) and not set timing_incomplete={}",
        q.skill_prep_hours,
        q.timing_incomplete
    );
}

// =========================================================================
// Bug 5: quests.rs Fishing target must gate priority_product_id on
// loc.priority_requirements being unlocked for the step profile.
// =========================================================================
#[test]
fn bug5_quests_fishing_priority_product_gated_on_priority_requirements() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    c.skills
        .insert(FISHING.into(), mk_skill(FISHING, "Fishing", false));
    c.items
        .insert("test:FishA".into(), mk_item("test:FishA", "Fish A", 10));
    c.items
        .insert("test:FishB".into(), mk_item("test:FishB", "Fish B", 10));
    c.items
        .insert("test:StepFish".into(), mk_item("test:StepFish", "Step Fish", 10));

    // Location 1: Priority Fishing gated on Fishing level 50.
    c.fishing_locations.insert(
        "test:LockedPrioLoc".into(),
        FishingLocation {
            id: "test:LockedPrioLoc".into(),
            display_name: "Locked Prio Coast".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: FISHING.into(),
                    level: 50,
                },
            }],
        },
    );
    c.fishing_recipes.insert(
        "test:Spot1".into(),
        FishingRecipe {
            id: "test:Spot1".into(),
            display_name: "Spot 1".into(),
            icon: String::new(),
            location: "test:LockedPrioLoc".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "test:FishA".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
                WeightedItemDrop {
                    item_id: "test:FishB".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Location 2: Priority Fishing gated on QuestStepActive (q:StepPrio step 1).
    c.fishing_locations.insert(
        "test:StepPrioLoc".into(),
        FishingLocation {
            id: "test:StepPrioLoc".into(),
            display_name: "Step Prio Coast".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::QuestStepActive {
                    quest_id: "q:StepPrio".into(),
                    step: 1,
                    task: None,
                    goal_id_incomplete: None,
                },
            }],
        },
    );
    c.fishing_recipes.insert(
        "test:SpotStep".into(),
        FishingRecipe {
            id: "test:SpotStep".into(),
            display_name: "Step Spot".into(),
            icon: String::new(),
            location: "test:StepPrioLoc".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "test:StepFish".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
                WeightedItemDrop {
                    item_id: "test:FishB".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.quests.insert(
        "q:FishLv".into(),
        Quest {
            id: "q:FishLv".into(),
            display_name: "Fish Level Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t0".into(),
                    goals: vec![],
                    condition_goals: vec![],
                    cost_items: vec![ItemQty {
                        item_id: "test:FishA".into(),
                        quantity: 10,
                    }],
                    cost_currencies: vec![],
                }],
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.quests.insert(
        "q:StepPrio".into(),
        Quest {
            id: "q:StepPrio".into(),
            display_name: "Step Prio Quest".into(),
            description: None,
            category: None,
            step_count: 2,
            ignore_completion: false,
            steps: vec![
                QuestStep {
                    id: "s0".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t0".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "test:StepFish".into(),
                            quantity: 10,
                        }],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "test:StepFish".into(),
                            quantity: 10,
                        }],
                        cost_currencies: vec![],
                    }],
                },
            ],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p_low = PlayerProfile::default();
    p_low.set_skill_level(FISHING, 1);
    let mut p_high = PlayerProfile::default();
    p_high.set_skill_level(FISHING, 50);

    let rep_low = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: p_low,
            use_bank_stock: false,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("rep_low");
    let rep_high = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: p_high,
            use_bank_stock: false,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("rep_high");

    let low_target = rep_low
        .quests
        .iter()
        .find(|q| q.quest_id == "q:FishLv")
        .unwrap()
        .steps[0]
        .objectives[0]
        .calculator_target
        .clone();
    assert_eq!(
        low_target,
        Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "test:Spot1".into(),
            priority_product_id: None,
        })),
        "Locked priority_requirements must emit priority_product_id: None"
    );

    let high_target = rep_high
        .quests
        .iter()
        .find(|q| q.quest_id == "q:FishLv")
        .unwrap()
        .steps[0]
        .objectives[0]
        .calculator_target
        .clone();
    assert_eq!(
        high_target,
        Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "test:Spot1".into(),
            priority_product_id: Some("test:FishA".into()),
        })),
        "Unlocked priority_requirements must emit priority_product_id: Some(FishA)"
    );

    let step_q = rep_low
        .quests
        .iter()
        .find(|q| q.quest_id == "q:StepPrio")
        .unwrap();
    assert_eq!(
        step_q.steps[0].objectives[0].calculator_target,
        Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "test:SpotStep".into(),
            priority_product_id: None,
        })),
        "Step 0 (priority locked) must emit priority_product_id: None"
    );
    assert_eq!(
        step_q.steps[1].objectives[0].calculator_target,
        Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "test:SpotStep".into(),
            priority_product_id: Some("test:StepFish".into()),
        })),
        "Step 1 (priority unlocked for step profile) must emit priority_product_id: Some(StepFish)"
    );
}

// =========================================================================
// Bug 6: optimizer.rs CombatPresetInventory::build must allow Magic spells
// when rune_depletion_mode == Infinite or (SelfSustain && has_refill) even
// with 0 banked runes.
// =========================================================================
#[test]
fn bug6_optimizer_combat_presets_magic_spells_infinite_and_self_sustain() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    add_magic_wand_and_spell(&mut c, "test:RefillSpell", "test:AirRune", 10.0);
    add_magic_wand_and_spell(&mut c, "test:NoRefillSpell", "test:VoidRune", 20.0);
    add_gp_shop_purchase(&mut c, "shop:AirRune", "test:AirRune", 5, vec![]);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mk_profile = |mode: DepletionMode| {
        let mut p = PlayerProfile::default();
        p.set_skill_level(MAGIC, 50);
        p.owned_pool.mark_owned("test:MagicWand");
        // 0 AirRune and 0 VoidRune in bank!
        let combat_lo = SkillLoadout {
            rune_depletion_mode: mode,
            ..Default::default()
        };
        p.skill_loadouts.insert("MelvorBase:Combat".into(), combat_lo);
        p
    };

    // 1. Deplete + 0 banked runes -> 0 Magic presets.
    let deplete_presets = precompute_owned_combat_presets(&c, &mk_profile(DepletionMode::Deplete));
    assert!(
        !deplete_presets.iter().any(|p| p.style_label == "Magic"),
        "Deplete mode with 0 banked runes must emit 0 Magic presets: {:?}",
        deplete_presets
    );

    // 2. Infinite + 0 banked runes -> Magic preset emitted (picks highest max-hit spell: NoRefillSpell).
    let inf_presets = precompute_owned_combat_presets(&c, &mk_profile(DepletionMode::Infinite));
    let inf_magic: Vec<_> = inf_presets
        .iter()
        .filter(|p| p.style_label == "Magic")
        .collect();
    assert!(
        !inf_magic.is_empty(),
        "Infinite rune mode with 0 banked runes must emit Magic presets"
    );
    assert_eq!(
        inf_magic[0].loadout.magic_spell.as_deref(),
        Some("test:NoRefillSpell"),
        "Infinite mode should allow all unlocked spells even without refill sources"
    );

    // 3. SelfSustain + 0 banked runes -> Magic preset emitted using RefillSpell (has_refill == true),
    //    NOT NoRefillSpell (has_refill == false).
    let sustain_presets =
        precompute_owned_combat_presets(&c, &mk_profile(DepletionMode::SelfSustain));
    let sustain_magic: Vec<_> = sustain_presets
        .iter()
        .filter(|p| p.style_label == "Magic")
        .collect();
    assert!(
        !sustain_magic.is_empty(),
        "SelfSustain rune mode with refillable runes and 0 banked runes must emit Magic presets"
    );
    assert!(
        sustain_magic
            .iter()
            .all(|p| p.loadout.magic_spell.as_deref() == Some("test:RefillSpell")),
        "SelfSustain mode must only allow spells whose runes have an unlocked refill source: {:?}",
        sustain_magic
    );

    // 4. SelfSustain when NO spell has refillable runes -> 0 Magic presets.
    let mut c_no_refill = c.clone();
    c_no_refill.magic_spells.remove("test:RefillSpell");
    c_no_refill.acquisition_index = AcquisitionIndex::build(&c_no_refill);
    let sustain_empty = precompute_owned_combat_presets(
        &c_no_refill,
        &mk_profile(DepletionMode::SelfSustain),
    );
    assert!(
        !sustain_empty.iter().any(|p| p.style_label == "Magic"),
        "SelfSustain mode with 0 banked runes and no refill source must emit 0 Magic presets"
    );
}

// =========================================================================
// Wave 6 Finding 1 [P1]: DirectSkillDep must track baseline skill loadout,
// baseline consumable stocks, and validate baseline against all closure
// guards whenever `owned` is `Some(...)`.
// =========================================================================
#[test]
fn w6_finding1_direct_skill_dep_tracks_baseline_loadout_stocks_and_closure_guards() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    for (id, name) in [
        (FISHING, "Fishing"),
        (WOODCUTTING, "Woodcutting"),
        (SMITHING, "Smithing"),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, false));
    }

    c.toolbelt_slots.insert(
        "test:CharmSlot".into(),
        ToolbeltSlot {
            id: "test:CharmSlot".into(),
            display_name: "Charm Slot".into(),
            skill_id: None,
            fits_type: "test:CharmType".into(),
            unlock_requirements: vec![],
        },
    );

    let mk_charm = |id: &str, name: &str, sell_gp: i64, dbl: f64, consumes: bool| {
        let mut item = mk_item(id, name, sell_gp);
        item.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "test:CharmType".into(),
            can_equip_quantity: consumes,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FishingAction".into(),
                        name: "DoublingChance".into(),
                    },
                    value: dbl,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: vec![],
            }),
            requirements: vec![],
            consumes_on: if consumes {
                vec![TypedData {
                    kind: "MelvorBase:GainExperience".into(),
                    data: serde_json::json!({}),
                }]
            } else {
                vec![]
            },
        });
        item
    };

    // CostlyCharm: huge doubling (+1.0) on RichFish (1000 GP), loses GP on CheapFish (5 GP).
    c.items.insert(
        "test:CostlyCharm".into(),
        mk_charm("test:CostlyCharm", "Costly Charm", 200, 1.0, true),
    );
    // CheapCharmA: non-consumable +10% doubling (0 GP cost).
    c.items.insert(
        "test:CheapCharmA".into(),
        mk_charm("test:CheapCharmA", "Cheap Charm A", 1, 0.10, false),
    );
    // CheapCharmB: consumable +50% doubling, 0 GP sell value, craftable from CharmDust.
    // On RichFish (1000 GP), CostlyCharm (+100% - 200 GP = +800 GP/act) clearly beats CheapCharmB (+500 GP/act),
    // while on CheapFish (5 GP), CheapCharmB (+2.5 GP/act) clearly beats CostlyCharm (-195 GP/act).
    c.items.insert(
        "test:CheapCharmB".into(),
        mk_charm("test:CheapCharmB", "Cheap Charm B", 0, 0.50, true),
    );
    c.items.insert(
        "test:CharmDust".into(),
        mk_item("test:CharmDust", "Charm Dust", 0),
    );
    // Woodcutting charm (+100% WoodcuttingAction DoublingChance) used in `skill_loadouts[WOODCUTTING]`
    // to prove that a baseline Fishing `SelfSustain` loadout falls out of `DirectSkillDep` (which
    // ignores Woodcutting loadouts) into `EffectiveProfileState`.
    let mut wc_charm = mk_item("test:WcDustCharm", "WC Dust Charm", 1);
    wc_charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "test:CharmType".into(),
        can_equip_quantity: false,
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".into(),
                    name: "DoublingChance".into(),
                },
                value: 1.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
        requirements: vec![],
        consumes_on: vec![],
    });
    c.items.insert(wc_charm.id.clone(), wc_charm);
    // Slow Woodcutting source for CharmDust so SelfSustain gathering is visibly slower than bank stock.
    c.woodcutting_recipes.insert(
        "test:GatherDust".into(),
        WoodcuttingRecipe {
            id: "test:GatherDust".into(),
            display_name: "Gather Dust".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 10_000.0,
            product: ItemQty {
                item_id: "test:CharmDust".into(),
                quantity: 1,
            },
            base_max_health: 0,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:CraftCharmB".into(),
        ArtisanRecipe {
            id: "test:CraftCharmB".into(),
            skill_id: SMITHING.into(),
            display_name: "Craft Charm B".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:CharmDust".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:CheapCharmB".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    c.fishing_locations.insert(
        "test:Coast".into(),
        FishingLocation {
            id: "test:Coast".into(),
            display_name: "Coast".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![],
        },
    );
    c.items
        .insert("test:RichFish".into(), mk_item("test:RichFish", "Rich Fish", 1000));
    c.items
        .insert("test:CheapFish".into(), mk_item("test:CheapFish", "Cheap Fish", 5));
    c.fishing_recipes.insert(
        "test:AFishRich".into(),
        FishingRecipe {
            id: "test:AFishRich".into(),
            display_name: "Rich Spot".into(),
            icon: String::new(),
            location: "test:Coast".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "test:RichFish".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "test:BFishCheap".into(),
        FishingRecipe {
            id: "test:BFishCheap".into(),
            display_name: "Cheap Spot".into(),
            icon: String::new(),
            location: "test:Coast".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "test:CheapFish".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut base_profile = PlayerProfile::default();
    for s in [FISHING, WOODCUTTING, SMITHING] {
        base_profile.set_skill_level(s, 50);
    }
    base_profile
        .owned_pool
        .set_bank_quantity("test:CostlyCharm", 100_000);
    base_profile.owned_pool.mark_owned("test:CheapCharmA");
    base_profile
        .owned_pool
        .set_bank_quantity("test:CheapCharmB", 50_000);
    base_profile.owned_pool.mark_owned("test:WcDustCharm");

    let opts = RankingSimOptions {
        schedule_aware: false,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: true,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 1.0,
        trials: 4,
    };

    // Keep ONE shared SimRunner so the incremental ranking cache is warm across all scans.
    let runner = SimRunner::new(Arc::new(c), base_profile.clone());

    let rank_cheap = |prof: &PlayerProfile| {
        let rows = runner
            .rank_skill_methods_with_config(
                prof,
                Some(FISHING),
                ObjectiveMetric::TrueNetGpPerHr,
                opts,
                &SimJobToken::new(),
                |_| {},
            )
            .expect("rankings");
        let rich = rows.iter().find(|r| r.target_id == "test:AFishRich").unwrap();
        assert!(
            rich.auto_selected_badge
                .as_deref()
                .is_some_and(|b| b.contains("Best Owned")),
            "expected Best Owned override on representative rich spot, got {:?}",
            rich.auto_selected_badge
        );
        rows.into_iter()
            .find(|r| r.target_id == "test:BFishCheap")
            .unwrap()
    };

    // (a) Baseline loadout edit on the same slot that `owned_lo` overwrites (swaps stays 1):
    // CheapCharmA (+10% doubling) -> CheapCharmB (+80% doubling, Deplete with 50k stock).
    let mut p_a = base_profile.clone();
    let mut lo_a = SkillLoadout::default();
    lo_a.toolbelt
        .insert("test:CharmSlot".into(), "test:CheapCharmA".into());
    p_a.skill_loadouts.insert(FISHING.into(), lo_a);
    let row_a = rank_cheap(&p_a);

    let mut p_b = base_profile.clone();
    let mut lo_b = SkillLoadout::default();
    lo_b.toolbelt
        .insert("test:CharmSlot".into(), "test:CheapCharmB".into());
    lo_b.extra_consumables.insert(
        "test:CharmSlot".into(),
        ConsumableSlotConfig::new("test:CheapCharmB", DepletionMode::Deplete),
    );
    p_b.skill_loadouts.insert(FISHING.into(), lo_b);
    let row_b = rank_cheap(&p_b);

    assert!(
        row_b.true_net_gp_per_hr > row_a.true_net_gp_per_hr + 3_000.0,
        "Mutating baseline loadout on slot overwritten by owned_lo must miss cache and reflect +50% vs +10% doubling (A={:.1}, B={:.1})",
        row_a.true_net_gp_per_hr,
        row_b.true_net_gp_per_hr
    );

    // (b) Baseline-only consumable stock mutation: drain CheapCharmB from 50,000 -> 0 while
    // `owned_items` still contains CheapCharmB and `owned_lo` still uses CostlyCharm.
    let mut p_b_empty = p_b.clone();
    p_b_empty
        .owned_pool
        .set_bank_quantity("test:CheapCharmB", 0);
    p_b_empty.owned_pool.mark_owned("test:CheapCharmB");
    let row_b_empty = rank_cheap(&p_b_empty);

    assert!(
        row_b_empty.true_net_gp_per_hr + 3_000.0 < row_b.true_net_gp_per_hr,
        "Draining baseline-only consumable stock must miss DirectSkillDep cache (with_stock={:.1}, empty={:.1})",
        row_b.true_net_gp_per_hr,
        row_b_empty.true_net_gp_per_hr
    );

    // (c) Baseline closure guard (`non_combat_loadout_has_self_sustain`):
    // With baseline CheapCharmB in SelfSustain mode and 0 CheapCharmB in bank, equipping an
    // already-owned Woodcutting charm in `skill_loadouts[WOODCUTTING]` speeds up upstream
    // CharmDust gathering. `DirectSkillDep` for Fishing does NOT track Woodcutting loadouts, so
    // it must reject baseline SelfSustain and fall back to `EffectiveProfileState`.
    let mut p_ss_slow = p_b_empty.clone();
    p_ss_slow
        .skill_loadouts
        .get_mut(FISHING)
        .unwrap()
        .extra_consumables
        .insert(
            "test:CharmSlot".into(),
            ConsumableSlotConfig::new("test:CheapCharmB", DepletionMode::SelfSustain),
        );
    let row_ss_slow = rank_cheap(&p_ss_slow);

    let mut p_ss_fast = p_ss_slow.clone();
    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("test:CharmSlot".into(), "test:WcDustCharm".into());
    p_ss_fast.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);
    let row_ss_fast = rank_cheap(&p_ss_fast);

    assert!(
        row_ss_fast.true_net_gp_per_hr > row_ss_slow.true_net_gp_per_hr + 800.0,
        "Baseline SelfSustain must fall out of DirectSkillDep so upstream Woodcutting loadout change invalidates cache (slow={:.1}, fast={:.1})",
        row_ss_slow.true_net_gp_per_hr,
        row_ss_fast.true_net_gp_per_hr
    );
}

// =========================================================================
// Wave 6 Finding 2 [P2]: consumable_kind_label must gate rune/imbuement/ammo
// checks on `is_combat` so non-combat skilling wearing Magic wand + spell /
// imbuement labels an Infinite rune toolbelt item as "Consumable", not "Rune".
// =========================================================================
#[test]
fn w6_finding2_consumable_kind_label_gated_on_combat() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    c.skills
        .insert(WOODCUTTING.into(), mk_skill(WOODCUTTING, "Woodcutting", false));
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        mk_skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.items
        .insert("test:OakLog".into(), mk_item("test:OakLog", "Oak Log", 10));
    c.woodcutting_recipes.insert(
        "test:OakTree".into(),
        WoodcuttingRecipe {
            id: "test:OakTree".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 0,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    add_magic_wand_and_spell(&mut c, "test:AirStrike", "test:AirRune", 10.0);
    c.imbuements.insert(
        "test:AirImbue".into(),
        Imbuement {
            id: "test:AirImbue".into(),
            display_name: "Air Imbuement".into(),
            icon: String::new(),
            element: "MelvorBase:Air".into(),
            rune_costs: vec![ItemQty {
                item_id: "test:AirRune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            bonuses: None,
        },
    );
    c.toolbelt_slots.insert(
        "test:FocusSlot".into(),
        ToolbeltSlot {
            id: "test:FocusSlot".into(),
            display_name: "Focus Slot".into(),
            skill_id: None,
            fits_type: "test:FocusType".into(),
            unlock_requirements: vec![],
        },
    );
    if let Some(rune) = c.items.get_mut("test:AirRune") {
        rune.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "test:FocusType".into(),
            can_equip_quantity: true,
            bonuses: None,
            requirements: vec![],
            consumes_on: vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: serde_json::json!({}),
            }],
        });
    }
    let mut enemy_stats = CombatStatsBlock::default();
    enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 3_000.0);
    let mut enemy_levels = std::collections::BTreeMap::new();
    enemy_levels.insert("MelvorBase:Hitpoints".into(), 20);
    c.enemies.insert(
        "test:Dummy".into(),
        Enemy {
            id: "test:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: enemy_levels,
            stats: enemy_stats,
            damage_type: None,
            element: None,
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(WOODCUTTING, 50);
    profile.set_skill_level(MAGIC, 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.owned_pool.mark_owned("test:MagicWand");
    profile.owned_pool.set_bank_quantity("test:AirRune", 10_000);

    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:MagicWand".into());
    wc_lo.attack_stance = Some("MelvorBase:Magic".into());
    wc_lo.magic_spell = Some("test:AirStrike".into());
    wc_lo.magic_imbuement = Some("test:AirImbue".into());
    wc_lo.rune_depletion_mode = DepletionMode::Deplete;
    wc_lo
        .toolbelt
        .insert("test:FocusSlot".into(), "test:AirRune".into());
    wc_lo.extra_consumables.insert(
        "test:FocusSlot".into(),
        ConsumableSlotConfig::new("test:AirRune", DepletionMode::Infinite),
    );
    profile.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);

    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:MagicWand".into());
    combat_lo.attack_stance = Some("MelvorBase:Magic".into());
    combat_lo.magic_spell = Some("test:AirStrike".into());
    combat_lo.rune_depletion_mode = DepletionMode::Deplete;
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let sched = AfkSchedule::SingleWindow {
        hours: 1.0,
        offline_cap_hours: None,
    };

    // 1. Non-combat Woodcutting: AirRune is a toolbelt consumable, NOT a Combat Rune!
    let mut wc_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:OakTree".into(),
        }),
    );
    wc_req.mode = CalcMode::SteadyState;
    wc_req.steady_state_hours = 1.0;
    wc_req.stage1_trials = 4;
    wc_req.stage2_trials = 4;
    let wc_report = runner
        .optimize_afk_schedule(&wc_req, &sched, &SimJobToken::new())
        .expect("wc schedule report");
    let wc_air_req = wc_report
        .blocks
        .iter()
        .flat_map(|b| &b.stock_requirements)
        .find(|sr| sr.item_id == "test:AirRune")
        .expect("expected AirRune toolbelt requirement on Woodcutting block");
    assert_eq!(
        wc_air_req.kind, "Consumable",
        "Non-combat block must label Infinite AirRune toolbelt item as Consumable, not Rune: {:?}",
        wc_air_req
    );

    // 2. Combat: AirRune IS cast by AirStrike and must remain labeled "Rune".
    let mut cbt_req = ChainRequest::new(
        profile,
        ChainTarget::Combat(CombatTarget::Enemy("test:Dummy".into())),
    );
    cbt_req.mode = CalcMode::SteadyState;
    cbt_req.steady_state_hours = 1.0;
    cbt_req.stage1_trials = 4;
    cbt_req.stage2_trials = 4;
    let cbt_report = runner
        .optimize_afk_schedule(&cbt_req, &sched, &SimJobToken::new())
        .expect("combat schedule report");
    let cbt_air_req = cbt_report
        .blocks
        .iter()
        .flat_map(|b| &b.stock_requirements)
        .find(|sr| sr.item_id == "test:AirRune")
        .expect("expected AirRune requirement on Combat block");
    assert_eq!(
        cbt_air_req.kind, "Rune",
        "Combat block casting AirStrike must still label AirRune as Rune: {:?}",
        cbt_air_req
    );
}

// =========================================================================
// Wave 6 Finding 3 [P2]: `rune_bounded` in `extract_schedule_candidates`
// must require `!sp.rune_costs.is_empty()` so Combat spells with zero
// `rune_costs` are not marked `is_input_bounded`.
// =========================================================================
#[test]
fn w6_finding3_combat_zero_rune_cost_spell_not_rune_bounded() {
    let mut c = GameCatalog::default();
    add_gold(&mut c);
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        mk_skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    add_magic_wand_and_spell(&mut c, "test:CostlySpell", "test:AirRune", 10.0);
    // Add a zero-rune-cost spell alongside the paid spell.
    let mut free_stats = CombatStatsBlock::default();
    free_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 10.0);
    c.magic_spells.insert(
        "test:FreeSpell".into(),
        MagicSpell {
            id: "test:FreeSpell".into(),
            display_name: "Free Spell".into(),
            icon: String::new(),
            book: "test:Book".into(),
            element: "MelvorBase:Air".into(),
            stats: free_stats,
            rune_costs: vec![],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    let mut enemy_stats = CombatStatsBlock::default();
    enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 3_000.0);
    let mut enemy_levels = std::collections::BTreeMap::new();
    enemy_levels.insert("MelvorBase:Hitpoints".into(), 20);
    c.enemies.insert(
        "test:Dummy".into(),
        Enemy {
            id: "test:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: enemy_levels,
            stats: enemy_stats,
            damage_type: None,
            element: None,
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let run_with_spell = |spell_id: &str| {
        let mut profile = PlayerProfile::default();
        profile.set_skill_level(MAGIC, 50);
        profile.set_skill_level("MelvorBase:Hitpoints", 50);
        profile.owned_pool.mark_owned("test:MagicWand");
        profile.owned_pool.set_bank_quantity("test:AirRune", 10_000);
        let mut combat_lo = SkillLoadout::default();
        combat_lo
            .equipment
            .insert("MelvorBase:Weapon".into(), "test:MagicWand".into());
        combat_lo.attack_stance = Some("MelvorBase:Magic".into());
        combat_lo.magic_spell = Some(spell_id.into());
        combat_lo.rune_depletion_mode = DepletionMode::Deplete;
        profile
            .skill_loadouts
            .insert("MelvorBase:Combat".into(), combat_lo);

        let runner = SimRunner::new(Arc::new(c.clone()), profile.clone());
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Combat(CombatTarget::Enemy("test:Dummy".into())),
        );
        req.mode = CalcMode::SteadyState;
        req.steady_state_hours = 1.0;
        req.stage1_trials = 4;
        req.stage2_trials = 4;
        let sched = AfkSchedule::SingleWindow {
            hours: 1.0,
            offline_cap_hours: None,
        };
        runner
            .optimize_afk_schedule(&req, &sched, &SimJobToken::new())
            .expect("combat schedule report")
    };

    let free_report = run_with_spell("test:FreeSpell");
    assert!(
        !free_report.blocks.is_empty(),
        "expected at least one block for FreeSpell"
    );
    assert!(
        !free_report.blocks[0].is_input_bounded,
        "Combat spell with zero rune_costs must NOT be marked rune_bounded / is_input_bounded: {:?}",
        free_report.blocks[0]
    );

    let costly_report = run_with_spell("test:CostlySpell");
    assert!(
        !costly_report.blocks.is_empty(),
        "expected at least one block for CostlySpell"
    );
    assert!(
        costly_report.blocks[0].is_input_bounded,
        "Combat spell with non-empty rune_costs in Deplete mode must be marked is_input_bounded: {:?}",
        costly_report.blocks[0]
    );
}
