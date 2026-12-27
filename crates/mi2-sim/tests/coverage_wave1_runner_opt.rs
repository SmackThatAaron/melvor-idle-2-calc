#![allow(clippy::field_reassign_with_default)]

//! Wave 1B coverage matrix tests for `runner.rs`, `optimizer.rs`, `seeds.rs`, and `schedule.rs`.
//!
//! Uses deterministic synthetic catalogs and synthetic profiles (plus optional real-catalog
//! smoke checks using synthetic profiles only — never personal `.sav` files).

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;
#[path = "support/real_catalog.rs"]
mod real_catalog;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cov_fixtures::{
    GP, SC, add_combat_foundation, combat_area, comp_mod, currency, dungeon, enemy, item,
    req_level, set_all_levels, simple_agility_course, skill, slayer_master,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
    SlayerMasterConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstralOfferingsReward, AstralOfferingsRewardMode, BuryCapability, ChanceItemQty,
    CombatStatsBlock, CostBundle, CurrencyQty, CurrencyRange, DropPool, DropTable, Dungeon,
    DungeonWave, DungeonWaveEnemy, EquipmentCapability, FarmingCategory, FarmingPlot,
    FarmingRecipe, FishingBaitCapability, FishingLocation, FishingRecipe, FoodCapability,
    GameCatalog, Imbuement, ItemCapabilities, ItemQty, ItemRange, MagicSpell, MiningRecipe,
    ModifierBundle, OpenableCapability, Prayer, PrayerSlot, SacrificialAnvilRewardMode,
    ShopProvides, ShopPurchase, SlayerBlockSlot, SpellBook, ToolbeltCapability, ToolbeltSlot,
    TypedData, WeaponCapability, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::optimizer::{
    AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned, auto_equip_best_owned_with_token,
};
use mi2_sim::passive::PassiveTarget;
use mi2_sim::runner::{
    CombatLabRequest, RankingSimOptions, SimError, SimJobToken, SimRunner, UpgradeKind,
    UpgradeRoiRequest,
};
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, list_farming_seeds, plan_seed_finder};
use mi2_sim::skills::SkillActionTarget;

const PRAYER_PTS: &str = "MelvorBase:PrayerPoints";

fn finalize_catalog(mut catalog: GameCatalog) -> GameCatalog {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

fn weapon_item(
    id: &str,
    sell: i64,
    weapon_type: &str,
    occupies_slots: Vec<&str>,
    stats: BTreeMap<String, f64>,
    required_ammo_type: Option<&str>,
    bonuses: Option<ModifierBundle>,
) -> mi2_data::Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats = stats;
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: occupies_slots.into_iter().map(Into::into).collect(),
                requirements: vec![],
                stats: cs,
                bonuses,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: weapon_type.into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec![],
                required_ammo_type: required_ammo_type.map(Into::into),
            }),
            ..Default::default()
        },
    )
}

fn armor_item(
    id: &str,
    sell: i64,
    slot: &str,
    stats: BTreeMap<String, f64>,
    bonuses: Option<ModifierBundle>,
) -> mi2_data::Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats = stats;
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: vec![slot.into()],
                requirements: vec![],
                stats: cs,
                bonuses,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    )
}

fn ammo_item(id: &str, sell: i64, ammo_type: &str, ranged_str: f64) -> mi2_data::Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats
        .insert("MelvorBase:RangedStrengthBonus".into(), ranged_str);
    cs.stats
        .insert("MelvorBase:RangedAttackBonus".into(), ranged_str);
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: vec!["MelvorBase:Ammo".into()],
                requirements: vec![],
                stats: cs,
                bonuses: None,
                can_equip_quantity: true,
                attacks: vec![],
                ammo_type: Some(ammo_type.into()),
                consumes_on: vec![TypedData {
                    kind: "MelvorBase:Attack".into(),
                    data: serde_json::json!({}),
                }],
            }),
            ..Default::default()
        },
    )
}

fn food_item(id: &str, sell: i64, heal: i64) -> mi2_data::Item {
    item(
        id,
        sell,
        ItemCapabilities {
            food: Some(FoodCapability {
                base_healing: heal,
                bonuses: None,
                bonuses_component: None,
            }),
            ..Default::default()
        },
    )
}

fn shop_item_pack(id: &str, item_id: &str, qty: i64, gp_cost: i64) -> ShopPurchase {
    ShopPurchase {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        description: None,
        subcategory: "misc".into(),
        provides: ShopProvides {
            items: vec![ItemQty {
                item_id: item_id.into(),
                quantity: qty,
            }],
            currencies: vec![],
            bonuses: None,
        },
        costs: CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: gp_cost,
            }],
        },
        allow_bulk_purchase: true,
        default_buy_limit: 1_000_000,
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn add_auto_eat_shop(c: &mut GameCatalog, profile: &mut PlayerProfile) {
    let mut ae = cov_fixtures::shop_unlock("shop_auto_eat", 10);
    ae.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![
            comp_mod("MelvorBase:AutoEat", "Threshold", 0.4),
            comp_mod("MelvorBase:AutoEat", "Limit", 0.6),
            comp_mod("MelvorBase:AutoEat", "Efficiency", 1.0),
        ],
        ..Default::default()
    });
    c.shop_purchases.insert(ae.id.clone(), ae);
    profile.set_shop_purchase("shop_auto_eat", 1);
}

fn add_magic_spell_and_rune(c: &mut GameCatalog) {
    c.items
        .insert("rune_air".into(), item("rune_air", 5, Default::default()));
    c.items
        .insert("rune_fire".into(), item("rune_fire", 8, Default::default()));
    c.spell_books.insert(
        "book_std".into(),
        SpellBook {
            id: "book_std".into(),
            display_name: "Standard".into(),
            icon: String::new(),
            requirements: vec![],
        },
    );
    let mut stats = CombatStatsBlock::default();
    stats.stats.insert("MelvorBase:SpellMaxHit".into(), 120.0);
    stats
        .stats
        .insert("MelvorBase:MagicDamageBonus".into(), 60.0);
    stats
        .stats
        .insert("MelvorBase:MagicAttackBonus".into(), 60.0);
    c.magic_spells.insert(
        "spell_bolt".into(),
        MagicSpell {
            id: "spell_bolt".into(),
            display_name: "Bolt".into(),
            icon: String::new(),
            book: "book_std".into(),
            element: "MelvorBase:Air".into(),
            stats,
            rune_costs: vec![ItemQty {
                item_id: "rune_air".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.imbuements.insert(
        "imbue_fire".into(),
        Imbuement {
            id: "imbue_fire".into(),
            display_name: "Fire Imbuement".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_fire".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            bonuses: Some(ModifierBundle::default()),
        },
    );
}

fn simple_fast_ranking_opts(optimize_owned_gear: bool, preview_locked: bool) -> RankingSimOptions {
    RankingSimOptions {
        schedule_aware: false,
        preview_locked,
        use_bank_stock: true,
        optimize_owned_gear,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 1.0,
        trials: 4,
    }
}

// ============================================================================
// 1. runner.rs: Combat screening, style detection, lethal skips, exact_drop_pool_ev_gp,
//    dungeons, slayer, thrown/normal ammo, kept food, locked preview, cancellation,
//    non-combat best-owned gear, and combat safety guard.
// ============================================================================

#[test]
fn runner_combat_screening_styles_lethal_dungeon_slayer_and_ev_gp() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_magic_spell_and_rune(&mut c);

    // Loot & consumable items
    c.items
        .insert("food_kept".into(), food_item("food_kept", 20, 80));
    c.items.insert(
        "bone_buriable".into(),
        item(
            "bone_buriable",
            120,
            ItemCapabilities {
                bury: Some(BuryCapability {
                    currency_gain: CurrencyQty {
                        currency_id: PRAYER_PTS.into(),
                        quantity: 5,
                    },
                }),
                ..Default::default()
            },
        ),
    );
    c.items
        .insert("loot_gem".into(), item("loot_gem", 500, Default::default()));
    c.items.insert(
        "arrow_steel".into(),
        ammo_item("arrow_steel", 3, "MelvorBase:Arrow", 55.0),
    );

    // Weapons: weak starter + strong melee, ranged, magic, and weapon-type fallbacks
    let sword_weak = weapon_item(
        "sword_weak",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 5.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 5.0),
            ("MelvorBase:AttackInterval".into(), 3000.0),
        ]),
        None,
        None,
    );
    let sword_strong = weapon_item(
        "sword_strong",
        500,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 120.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 120.0),
            ("MelvorBase:AttackInterval".into(), 1800.0),
        ]),
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![
                comp_mod("MelvorBase:CombatLoot", "ItemDoublingChance", 0.2),
                comp_mod("MelvorBase:CombatLoot", "BuriableDoublingChance", 0.5),
                comp_mod("MelvorBase:CombatLoot", "CurrencyDoublingChance", 0.25),
            ],
            ..Default::default()
        }),
    );
    let bow_strong = weapon_item(
        "bow_strong",
        600,
        "MelvorBase:Bow",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:RangedAttackBonus".into(), 140.0),
            ("MelvorBase:RangedStrengthBonus".into(), 110.0),
            ("MelvorBase:AttackInterval".into(), 1600.0),
        ]),
        Some("MelvorBase:Arrow"),
        None,
    );
    let mut staff_strong = weapon_item(
        "staff_strong",
        600,
        "MelvorBase:Staff",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:MagicAttackBonus".into(), 150.0),
            ("MelvorBase:MagicDamageBonus".into(), 120.0),
            ("MelvorBase:AttackInterval".into(), 1700.0),
        ]),
        None,
        None,
    );
    if let Some(w) = staff_strong.capabilities.weapon.as_mut() {
        w.elements.push("MelvorBase:Air".into());
    }
    // Fallback weapons whose weapon_type is NOT in catalog.weapon_types (hits detect_combat_style_label L6126-6140)
    let wand_fallback = weapon_item(
        "wand_fallback",
        650,
        "CustomMagicWand",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 200.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 200.0),
            ("MelvorBase:AttackInterval".into(), 1500.0),
        ]),
        None,
        None,
    );
    let dart_fallback = weapon_item(
        "dart_fallback",
        650,
        "CustomThrowDart",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 200.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 200.0),
            ("MelvorBase:AttackInterval".into(), 1500.0),
        ]),
        None,
        None,
    );
    let club_fallback = weapon_item(
        "club_fallback",
        650,
        "CustomHeavyClub",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 200.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 200.0),
            ("MelvorBase:AttackInterval".into(), 1500.0),
        ]),
        None,
        None,
    );
    for w in [
        sword_weak,
        sword_strong,
        bow_strong,
        staff_strong,
        wand_fallback,
        dart_fallback,
        club_fallback,
    ] {
        c.items.insert(w.id.clone(), w);
    }

    // Rich DropPool exercising fixed_currencies (GP + non-GP), fixed_items (kept + buriable + normal),
    // and item_tables (0-chance, 0-total-weight, 0-weight row, kept row, buriable row, normal row).
    let rich_drops = DropPool {
        fixed_currencies: vec![
            CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 20,
                max_quantity: 40,
            },
            CurrencyRange {
                currency_id: SC.into(),
                min_quantity: 5,
                max_quantity: 5,
            },
        ],
        fixed_items: vec![
            ItemRange {
                item_id: "food_kept".into(),
                min_quantity: 1,
                max_quantity: 1,
            },
            ItemRange {
                item_id: "bone_buriable".into(),
                min_quantity: 1,
                max_quantity: 1,
            },
            ItemRange {
                item_id: "loot_gem".into(),
                min_quantity: 1,
                max_quantity: 1,
            },
        ],
        item_tables: vec![
            DropTable {
                chance: 0.0,
                table: vec![WeightedItemDrop {
                    item_id: "loot_gem".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                }],
            },
            DropTable {
                chance: 1.0,
                table: vec![WeightedItemDrop {
                    item_id: "loot_gem".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 0.0,
                }],
            },
            DropTable {
                chance: 0.8,
                table: vec![
                    WeightedItemDrop {
                        item_id: "loot_gem".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                        weight: 0.0,
                    },
                    WeightedItemDrop {
                        item_id: "food_kept".into(),
                        min_quantity: 1,
                        max_quantity: 2,
                        weight: 1.0,
                    },
                    WeightedItemDrop {
                        item_id: "bone_buriable".into(),
                        min_quantity: 1,
                        max_quantity: 3,
                        weight: 2.0,
                    },
                    WeightedItemDrop {
                        item_id: "loot_gem".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                        weight: 2.0,
                    },
                ],
            },
        ],
    };

    let mut e_normal = enemy("e_normal", 25, 10, 10, 10.0, 2600.0);
    e_normal.drops = rich_drops.clone();
    let e_lethal = enemy("e_lethal", 200, 99, 99, 8000.0, 2000.0);
    let mut e_locked = enemy("e_locked", 30, 10, 10, 10.0, 2600.0);
    e_locked.drops = rich_drops.clone();

    c.enemies.insert(e_normal.id.clone(), e_normal);
    c.enemies.insert(e_lethal.id.clone(), e_lethal);
    c.enemies.insert(e_locked.id.clone(), e_locked);

    c.combat_areas.insert(
        "area_normal".into(),
        combat_area("area_normal", vec!["e_normal", "e_lethal"], 0),
    );
    let mut area_locked = combat_area("area_locked", vec!["e_locked"], 0);
    area_locked.unlock_requirements = vec![req_level("MelvorBase:Attack", 99)];
    c.combat_areas.insert(area_locked.id.clone(), area_locked);

    // Dungeons: normal (with duplicate enemy across waves), lethal, and empty-waves
    c.dungeons.insert(
        "dung_ok".into(),
        dungeon("dung_ok", vec!["e_normal", "e_normal"], 0, rich_drops),
    );
    c.dungeons.insert(
        "dung_lethal".into(),
        dungeon("dung_lethal", vec!["e_lethal"], 0, DropPool::default()),
    );
    c.dungeons.insert(
        "dung_empty".into(),
        dungeon("dung_empty", vec![], 0, DropPool::default()),
    );

    // Slayer master pointing to area_normal (using safe enemy only in separate area for clean slayer trial)
    c.combat_areas.insert(
        "area_slayer_safe".into(),
        combat_area("area_slayer_safe", vec!["e_normal"], 0),
    );
    c.slayer_masters.insert(
        "sm_basic".into(),
        slayer_master("sm_basic", vec!["area_slayer_safe"], vec![]),
    );

    let mut base_profile = PlayerProfile::default();
    set_all_levels(&c, &mut base_profile, 50);
    add_auto_eat_shop(&mut c, &mut base_profile);
    base_profile.keep_items.insert("food_kept".into());
    base_profile.owned_pool.set_bank_quantity("food_kept", 500);
    base_profile.owned_pool.set_bank_quantity("sword_weak", 1);
    base_profile.owned_pool.set_bank_quantity("sword_strong", 1);
    let mut base_lo = SkillLoadout::default();
    base_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "sword_weak".into());
    base_lo.attack_stance = Some("MelvorBase:Stab".into());
    base_lo.food = Some(ConsumableSlotConfig::new(
        "food_kept",
        DepletionMode::Deplete,
    ));
    base_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_lo.clone());

    let catalog = Arc::new(finalize_catalog(c));
    let runner = SimRunner::new(catalog.clone(), base_profile.clone());

    // 1a. Cancelled token returns Err(SimError::Cancelled) immediately
    let cancelled = SimJobToken::new();
    cancelled.cancel();
    assert!(matches!(
        runner.rank_skill_methods_with_config(
            &base_profile,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::TrueNetGpPerHr,
            simple_fast_ranking_opts(true, true),
            &cancelled,
            |_| {},
        ),
        Err(SimError::Cancelled)
    ));

    // 1b. Full Combat ranking (TrueNetGpPerHr, optimize_owned_gear=true, preview_locked=true)
    //     exercises EnemyInArea, Dungeon (ok/lethal/empty), locked contender expansion,
    //     stream_batches callbacks, exact_drop_pool_ev_gp, kept food starting_food_spent,
    //     and Melee Best Owned badge.
    let token = SimJobToken::new();
    let batch_count = AtomicUsize::new(0);
    let rows = runner
        .rank_skill_methods_with_config(
            &base_profile,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::TrueNetGpPerHr,
            simple_fast_ranking_opts(true, true),
            &token,
            |b| {
                if !b.is_empty() {
                    batch_count.fetch_add(1, Ordering::Relaxed);
                }
            },
        )
        .expect("combat GP ranking succeeds");
    assert!(batch_count.load(Ordering::Relaxed) >= 1);

    let row_normal = rows
        .iter()
        .find(|r| r.target_id == "e_normal")
        .expect("e_normal row");
    assert!(row_normal.true_net_gp_per_hr > 0.0);
    assert!(row_normal.kills_per_hr.unwrap_or(0.0) > 0.0);
    assert!(
        row_normal
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.starts_with("Melee") && b.contains("Best Owned")),
        "expected Melee Best Owned badge, got {:?}",
        row_normal.auto_selected_badge
    );

    let row_dung_ok = rows
        .iter()
        .find(|r| r.target_id == "dung_ok")
        .expect("dung_ok row");
    assert!(row_dung_ok.true_net_gp_per_hr > 0.0);
    assert!(row_dung_ok.kills_per_hr.unwrap_or(0.0) > 0.0);

    for lethal_id in ["e_lethal", "dung_lethal", "dung_empty"] {
        let r = rows
            .iter()
            .find(|r| r.target_id == lethal_id)
            .unwrap_or_else(|| panic!("missing {lethal_id}"));
        assert!(
            r.blocked_reason.is_some(),
            "{lethal_id} should have blocked_reason"
        );
        assert_eq!(r.rank_score, -1e12);
        assert!(r.lethal_oneshot_warning);
    }
    assert!(
        rows.iter().any(|r| r.target_id == "e_locked"),
        "preview_locked should include e_locked"
    );

    // 1c. Slayer ranking exercises SlayerMaster path in screen_combat_candidate + EffectiveTargetXpPerHr
    let slayer_rows = runner
        .rank_skill_methods_with_config(
            &base_profile,
            Some("MelvorBase:Slayer"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            simple_fast_ranking_opts(true, false),
            &token,
            |_| {},
        )
        .expect("slayer ranking succeeds");
    let sm_row = slayer_rows
        .iter()
        .find(|r| r.target_id == "sm_basic")
        .expect("sm_basic row");
    assert!(sm_row.kills_per_hr.unwrap_or(0.0) > 0.0);
    assert!(sm_row.blocked_reason.is_none());

    // 1d. detect_combat_style_label coverage: Ranged, Magic, and weapon-type fallbacks (wand/throw/club)
    let mut ranged_prof = base_profile.clone();
    ranged_prof.owned_pool.set_bank_quantity("sword_strong", 0);
    ranged_prof.owned_pool.set_bank_quantity("bow_strong", 1);
    ranged_prof
        .owned_pool
        .set_bank_quantity("arrow_steel", 5000);
    let mut r_lo = base_lo.clone();
    r_lo.attack_stance = Some("MelvorBase:Accurate".into());
    ranged_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), r_lo);
    let ranged_rows = runner
        .rank_skill_methods_with_config(
            &ranged_prof,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            simple_fast_ranking_opts(true, false),
            &token,
            |_| {},
        )
        .expect("ranged ranking");
    let r_norm = ranged_rows
        .iter()
        .find(|r| r.target_id == "e_normal")
        .unwrap();
    assert!(
        r_norm
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.starts_with("Ranged")),
        "expected Ranged badge, got {:?}",
        r_norm.auto_selected_badge
    );

    let mut magic_prof = base_profile.clone();
    magic_prof.owned_pool.set_bank_quantity("sword_strong", 0);
    magic_prof.owned_pool.set_bank_quantity("staff_strong", 1);
    magic_prof.owned_pool.set_bank_quantity("rune_air", 5000);
    let mut m_lo = base_lo.clone();
    m_lo.attack_stance = Some("MelvorBase:MagicStandard".into());
    m_lo.magic_spell = Some("spell_bolt".into());
    magic_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), m_lo);
    let magic_rows = runner
        .rank_skill_methods_with_config(
            &magic_prof,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            simple_fast_ranking_opts(true, false),
            &token,
            |_| {},
        )
        .expect("magic ranking");
    let m_norm = magic_rows
        .iter()
        .find(|r| r.target_id == "e_normal")
        .unwrap();
    assert!(
        m_norm
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.starts_with("Magic")),
        "expected Magic badge, got {:?}",
        m_norm.auto_selected_badge
    );

    // Weapon-type fallbacks (attack_stance = None, weapon_type not in catalog.weapon_types)
    for (weapon_id, expected_prefix) in [
        ("wand_fallback", "Magic"),
        ("dart_fallback", "Ranged"),
        ("club_fallback", "Melee"),
    ] {
        let mut fb_prof = base_profile.clone();
        fb_prof.owned_pool.set_bank_quantity("sword_strong", 0);
        fb_prof.owned_pool.set_bank_quantity(weapon_id, 1);
        let mut fb_lo = base_lo.clone();
        fb_lo.attack_stance = None;
        fb_prof
            .skill_loadouts
            .insert("MelvorBase:Combat".into(), fb_lo);
        let fb_rows = runner
            .rank_skill_methods_with_config(
                &fb_prof,
                Some("MelvorBase:Combat"),
                ObjectiveMetric::EffectiveTargetXpPerHr,
                simple_fast_ranking_opts(true, false),
                &token,
                |_| {},
            )
            .expect("fallback weapon ranking");
        let fb_norm = fb_rows.iter().find(|r| r.target_id == "e_normal").unwrap();
        assert!(
            fb_norm
                .auto_selected_badge
                .as_deref()
                .is_some_and(|b| b.starts_with(expected_prefix)),
            "weapon {weapon_id} expected badge starting with {expected_prefix}, got {:?}",
            fb_norm.auto_selected_badge
        );
    }

    // 1e. Analytical 0-DPS dungeon check: bow equipped with NO ammo -> 0 effective DPS
    let mut no_ammo_prof = base_profile.clone();
    no_ammo_prof.owned_pool.set_bank_quantity("sword_strong", 0);
    no_ammo_prof.owned_pool.set_bank_quantity("sword_weak", 0);
    no_ammo_prof.owned_pool.set_bank_quantity("bow_strong", 1);
    let mut bow_only_lo = SkillLoadout::default();
    bow_only_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow_strong".into());
    bow_only_lo.attack_stance = Some("MelvorBase:Accurate".into());
    bow_only_lo.food = Some(ConsumableSlotConfig::new(
        "food_kept",
        DepletionMode::Deplete,
    ));
    no_ammo_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), bow_only_lo);
    let no_ammo_rows = runner
        .rank_skill_methods_with_config(
            &no_ammo_prof,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::TrueNetGpPerHr,
            simple_fast_ranking_opts(false, false),
            &token,
            |_| {},
        )
        .expect("no-ammo dungeon ranking");
    let no_ammo_dung = no_ammo_rows
        .iter()
        .find(|r| r.target_id == "dung_ok")
        .unwrap();
    assert_eq!(no_ammo_dung.kills_per_hr.unwrap_or(0.0), 0.0);

    // 1f. run_combat_lab on Enemy, Dungeon, and cancelled token
    let lab_err = runner.run_combat_lab(
        &CombatLabRequest {
            profile: base_profile.clone(),
            target: CombatTarget::Enemy("e_normal".into()),
            duration_hours: 0.5,
            trials: 4,
            ..Default::default()
        },
        &cancelled,
    );
    assert!(matches!(lab_err, Err(SimError::Cancelled)));

    let lab_rep = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: base_profile,
                target: CombatTarget::Dungeon("dung_ok".into()),
                duration_hours: 0.5,
                trials: 4,
                ..Default::default()
            },
            &token,
        )
        .expect("combat lab dungeon report");
    assert_eq!(lab_rep.dungeon_waves.len(), 2);
    assert!(lab_rep.kills_per_hr > 0.0);
}

// ============================================================================
// 2. runner.rs: Non-combat Best Owned gear, Fishing priority variants,
//    Artisan Sacrificial Anvil & Astral Offerings modes, and Agility Upgrade ROI.
// ============================================================================

#[test]
fn runner_fishing_priority_artisan_alt_modes_noncombat_gear_and_agility_roi() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), currency(GP));
    for (sid, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Beastcrafting", "Beastcrafting"),
        ("MelvorBase:Agility", "Agility"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }

    // Toolbelt slot + Woodcutting axe for non-combat optimize_owned_gear (L4111-4117)
    c.toolbelt_slots.insert(
        "slot_axe".into(),
        ToolbeltSlot {
            id: "slot_axe".into(),
            display_name: "Axe".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "MelvorBase:Axe".into(),
            unlock_requirements: vec![],
        },
    );
    c.items
        .insert("log_oak".into(), item("log_oak", 25, Default::default()));
    c.items.insert(
        "axe_fast".into(),
        item(
            "axe_fast",
            100,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "slot_axe".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod(
                            "MelvorBase:WoodcuttingAction",
                            "PercentInterval",
                            -0.30,
                        )],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "wc_oak".into(),
        WoodcuttingRecipe {
            id: "wc_oak".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "log_oak".into(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Fishing locations: one with unlocked priority_requirements, one with locked
    c.items.insert(
        "fish_cheap".into(),
        item("fish_cheap", 10, Default::default()),
    );
    c.items.insert(
        "fish_gold".into(),
        item("fish_gold", 400, Default::default()),
    );
    c.fishing_locations.insert(
        "loc_unlocked".into(),
        FishingLocation {
            id: "loc_unlocked".into(),
            display_name: "Unlocked Bay".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![req_level("MelvorBase:Fishing", 20)],
        },
    );
    c.fishing_locations.insert(
        "loc_locked".into(),
        FishingLocation {
            id: "loc_locked".into(),
            display_name: "Locked Bay".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![req_level("MelvorBase:Fishing", 99)],
        },
    );
    // Include duplicate fish_cheap to exercise `!seen_fish.insert(...)`
    let make_fish_recipe = |id: &str, loc: &str| FishingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        location: loc.into(),
        subcategory: None,
        base_experience: 30.0,
        base_min_interval: 2000.0,
        base_max_interval: 2000.0,
        fish_chance: 1.0,
        junk_item: None,
        random_products: vec![
            WeightedItemDrop {
                item_id: "fish_cheap".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 5.0,
            },
            WeightedItemDrop {
                item_id: "fish_cheap".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            },
            WeightedItemDrop {
                item_id: "fish_gold".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            },
        ],
        special_products: vec![],
        requirements: vec![],
        display_requirements: vec![],
    };
    c.fishing_recipes.insert(
        "spot_unlocked".into(),
        make_fish_recipe("spot_unlocked", "loc_unlocked"),
    );
    c.fishing_recipes.insert(
        "spot_locked".into(),
        make_fish_recipe("spot_locked", "loc_locked"),
    );

    // Artisan alternative reward modes: Smithing Sacrificial Anvil & Beastcrafting Astral Offerings
    c.items.insert(
        "smith_prod".into(),
        item("smith_prod", 10, Default::default()),
    );
    c.items.insert(
        "anvil_relic".into(),
        item("anvil_relic", 500, Default::default()),
    );
    c.items.insert(
        "beast_prod".into(),
        item("beast_prod", 10, Default::default()),
    );
    c.items.insert(
        "astral_shard".into(),
        item("astral_shard", 5000, Default::default()),
    );
    c.artisan_recipes.insert(
        "smith_bar".into(),
        ArtisanRecipe {
            id: "smith_bar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Smith Bar".into(),
            icon: String::new(),
            category: Some("cat_smith".into()),
            subcategory: None,
            base_experience: 25.0,
            base_interval: 1500.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "smith_prod".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.sacrificial_anvil_reward_modes.insert(
        "anvil_allowed".into(),
        SacrificialAnvilRewardMode {
            id: "anvil_allowed".into(),
            display_name: "Sacrificial Anvil".into(),
            unlock_requirements: vec![req_level("MelvorBase:Smithing", 20)],
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 1.0,
            collectables: vec![WeightedItemDrop {
                item_id: "anvil_relic".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            allowed_categories: vec!["cat_smith".into()],
            disallowed_categories: vec![],
        },
    );
    c.sacrificial_anvil_reward_modes.insert(
        "anvil_disallowed".into(),
        SacrificialAnvilRewardMode {
            id: "anvil_disallowed".into(),
            display_name: "Disallowed Anvil".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 1.0,
            bonus_xp_multiplier: 5.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 0.0,
            collectables: vec![],
            allowed_categories: vec![],
            disallowed_categories: vec!["cat_smith".into()],
        },
    );
    c.artisan_recipes.insert(
        "beast_totem".into(),
        ArtisanRecipe {
            id: "beast_totem".into(),
            skill_id: "MelvorBase:Beastcrafting".into(),
            display_name: "Beast Totem".into(),
            icon: String::new(),
            category: Some("cat_beast".into()),
            subcategory: None,
            base_experience: 25.0,
            base_interval: 1500.0,
            steps: 5,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "beast_prod".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![req_level("MelvorBase:Beastcrafting", 10)],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.astral_offerings_reward_modes.insert(
        "astral_allowed".into(),
        AstralOfferingsRewardMode {
            id: "astral_allowed".into(),
            display_name: "Astral Offerings".into(),
            unlock_requirements: vec![req_level("MelvorBase:Beastcrafting", 20)],
            rewards: vec![AstralOfferingsReward {
                item_id: "astral_shard".into(),
                quantity: 2,
                min_level: 1,
                max_level: 120,
            }],
            allowed_categories: vec!["cat_beast".into()],
            disallowed_categories: vec![],
        },
    );

    // Agility course with shortcut + technique for Upgrade ROI (L2068-2095)
    simple_agility_course(&mut c, "course1", "obs1", "tech1", 15.0);
    if let Some(obs) = c.agility_obstacles.get_mut("obs1") {
        obs.difficulty = 5.0;
        obs.shortcut_costs = Some(CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: 2500,
            }],
        });
    }

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 50);
    profile.owned_pool.set_bank_quantity("axe_fast", 1);
    profile.owned_pool.set_currency(GP, 10_000);

    let catalog = Arc::new(finalize_catalog(c));
    let runner = SimRunner::new(catalog, profile.clone());
    let token = SimJobToken::new();

    // 2a. Non-combat optimize_owned_gear equips axe_fast and sets "Best Owned" badge
    let wc_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Woodcutting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            simple_fast_ranking_opts(true, false),
            &token,
            |_| {},
        )
        .expect("wc ranking");
    let wc = wc_rows.iter().find(|r| r.target_id == "wc_oak").unwrap();
    assert!(
        wc.auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.contains("Best Owned")),
        "expected non-combat Best Owned badge, got {:?}",
        wc.auto_selected_badge
    );

    // 2b. Fishing unlocked priority variant beats locked location on GP/hr
    let fish_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Fishing"),
            ObjectiveMetric::TrueNetGpPerHr,
            simple_fast_ranking_opts(false, false),
            &token,
            |_| {},
        )
        .expect("fishing ranking");
    let unlocked = fish_rows
        .iter()
        .find(|r| r.target_id == "spot_unlocked")
        .unwrap();
    let locked = fish_rows
        .iter()
        .find(|r| r.target_id == "spot_locked")
        .unwrap();
    assert_eq!(
        unlocked.auto_selected_badge.as_deref(),
        Some("Priority: fish_gold")
    );
    assert!(locked.auto_selected_badge.is_none());
    assert!(
        unlocked.true_net_gp_per_hr > locked.true_net_gp_per_hr,
        "priority fish should yield higher GP/hr ({} vs {})",
        unlocked.true_net_gp_per_hr,
        locked.true_net_gp_per_hr
    );

    // 2c. Smithing Sacrificial Anvil & Beastcrafting Astral Offerings modes
    let smith_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Smithing"),
            ObjectiveMetric::TrueNetGpPerHr,
            simple_fast_ranking_opts(false, false),
            &token,
            |_| {},
        )
        .expect("smithing ranking");
    let smith = smith_rows
        .iter()
        .find(|r| r.target_id == "smith_bar")
        .unwrap();
    assert_eq!(
        smith.auto_selected_badge.as_deref(),
        Some("Sacrificial Anvil")
    );
    assert!(smith.true_net_gp_per_hr > 50_000.0);

    let beast_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Beastcrafting"),
            ObjectiveMetric::TrueNetGpPerHr,
            simple_fast_ranking_opts(false, false),
            &token,
            |_| {},
        )
        .expect("beastcrafting ranking");
    let beast = beast_rows
        .iter()
        .find(|r| r.target_id == "beast_totem")
        .unwrap();
    assert_eq!(
        beast.auto_selected_badge.as_deref(),
        Some("Astral Offerings")
    );
    assert!(beast.true_net_gp_per_hr > 5_000.0);

    // 2d. Agility Upgrade ROI generates both AgilityShortcut & AgilityTechnique candidates
    let roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile,
                target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                    course_id: "course1".into(),
                    path_id: "course1_path".into(),
                }),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 10,
                seed: 42,
            },
            &token,
        )
        .expect("agility upgrade ROI");
    assert!(
        roi.candidates_evaluated >= 2,
        "expected shortcut + technique candidates, got {}",
        roi.candidates_evaluated
    );
    assert!(
        roi.entries
            .iter()
            .any(|e| e.kind == UpgradeKind::AgilityShortcut && (e.cost_gp - 2500.0).abs() < 1e-6)
    );
    assert!(
        roi.entries
            .iter()
            .any(|e| e.kind == UpgradeKind::AgilityTechnique && e.display_name.contains("Lv.5"))
    );
}

#[test]
fn runner_real_catalog_fishing_and_artisan_alt_modes_synthetic_profile() {
    let Some(cat) = real_catalog::real_catalog() else {
        return;
    };
    let mut profile = PlayerProfile::default();
    set_all_levels(cat, &mut profile, 99);
    // Unlock all shop purchases & quests synthetically so Priority Fishing / Sacrificial Anvil /
    // Astral Offerings unlock gates (e.g. IridanMajor1) are met without touching any .sav file.
    for sp_id in cat.shop_purchases.keys() {
        profile.set_shop_purchase(sp_id, 1);
    }
    for q_id in cat.quests.keys() {
        profile.completed_quests.insert(q_id.clone());
    }
    profile.unlock_mastery_guild_rank("MelvorBase:Fishing", "MelvorBase:SkilledAngler");
    profile.unlock_astrology_major_node("MelvorBase:Iridan", "MelvorBase:IridanMajor1");
    profile.unlock_astrology_major_node("MelvorBase:Ceedyr", "MelvorBase:CeedyrMajor4");
    let runner = SimRunner::new(Arc::new(cat.clone()), profile.clone());
    let token = SimJobToken::new();
    let opts = RankingSimOptions {
        schedule_aware: false,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: false,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 0.5,
        trials: 2,
    };

    let fish_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Fishing"),
            ObjectiveMetric::TrueNetGpPerHr,
            opts,
            &token,
            |_| {},
        )
        .expect("real catalog fishing");
    assert!(
        fish_rows.iter().any(|r| r
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.starts_with("Priority:"))),
        "high-level synthetic profile should unlock Priority Fishing on live catalog"
    );

    let smith_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Smithing"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            &token,
            |_| {},
        )
        .expect("real catalog smithing");
    assert!(!smith_rows.is_empty());

    // Levels and purchases alone cannot replace the first Bushland Rabbit.
    assert!(
        runner
            .rank_skill_methods_with_config(
                &profile,
                Some("MelvorBase:Beastcrafting"),
                ObjectiveMetric::TrueNetGpPerHr,
                opts,
                &token,
                |_| {},
            )
            .unwrap()
            .is_empty()
    );
    profile
        .hunting_animal_statistics
        .entry("MelvorBase:HuntingAnimalTrapped".into())
        .or_default()
        .insert("MelvorBase:BushlandRabbit".into(), 1.);
    let beast_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Beastcrafting"),
            ObjectiveMetric::TrueNetGpPerHr,
            opts,
            &token,
            |_| {},
        )
        .expect("real catalog beastcrafting");
    assert!(!beast_rows.is_empty());
}

// ============================================================================
// 3. optimizer.rs: EnemyInArea, Dungeon (weighted + 0-weight + missing enemy),
//    SlayerMaster (block_slots, blocked_enemies, demo-locked, enemy_loadouts),
//    Chain target with overrides, 2H vs 1H+Offhand defense seeds, coupled moves
//    (Ranged weapon + ammo, Offhand while wearing 2H), and weapon_style_label fallbacks.
// ============================================================================

#[test]
fn optimizer_combat_targets_slayer_2h_vs_1h_and_coupled_moves() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Food & arrows
    c.items
        .insert("food_basic".into(), food_item("food_basic", 10, 80));
    c.items.insert(
        "arrow_best".into(),
        ammo_item("arrow_best", 5, "MelvorBase:Arrow", 90.0),
    );
    c.items.insert(
        "arrow_weak".into(),
        ammo_item("arrow_weak", 1, "MelvorBase:Arrow", 10.0),
    );

    // 1H weapons, 2H weapons (offensive + defensive), Shield (offhand), Ranged bow, fallback weapons
    let dagger_1h = weapon_item(
        "dagger_1h",
        50,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 60.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 60.0),
            ("MelvorBase:AttackInterval".into(), 2000.0),
            ("MelvorBase:Armour".into(), 5.0),
        ]),
        None,
        None,
    );
    let greatsword_2h_offense = weapon_item(
        "greatsword_2h_offense",
        100,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 40.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 40.0),
            ("MelvorBase:AttackInterval".into(), 2600.0),
            ("MelvorBase:Armour".into(), 2.0),
        ]),
        None,
        None,
    );
    let maul_2h_fortress = weapon_item(
        "maul_2h_fortress",
        200,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 80.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 80.0),
            ("MelvorBase:AttackInterval".into(), 2200.0),
            ("MelvorBase:Armour".into(), 500.0),
        ]),
        None,
        None,
    );
    let shield_strong = armor_item(
        "shield_strong",
        200,
        "MelvorBase:Offhand",
        BTreeMap::from([
            ("MelvorBase:Armour".into(), 200.0),
            ("MelvorBase:StabDefenceBonus".into(), 100.0),
        ]),
        None,
    );
    let bow_2h = weapon_item(
        "bow_2h",
        300,
        "MelvorBase:Bow",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:RangedAttackBonus".into(), 160.0),
            ("MelvorBase:RangedStrengthBonus".into(), 140.0),
            ("MelvorBase:AttackInterval".into(), 1600.0),
        ]),
        Some("MelvorBase:Arrow"),
        None,
    );
    let fallback_wand = weapon_item(
        "fallback_wand",
        20,
        "UnknownMagicWandType",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 15.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 15.0),
            ("MelvorBase:AttackInterval".into(), 2400.0),
        ]),
        None,
        None,
    );
    let fallback_bow = weapon_item(
        "fallback_bow",
        20,
        "UnknownBowType",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 15.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 15.0),
            ("MelvorBase:AttackInterval".into(), 2400.0),
        ]),
        None,
        None,
    );
    for it in [
        dagger_1h,
        greatsword_2h_offense,
        maul_2h_fortress,
        shield_strong,
        bow_2h,
        fallback_wand,
        fallback_bow,
    ] {
        c.items.insert(it.id.clone(), it);
    }

    // Enemies: safe, hard-hitting (needs armour/shield to avoid lethal), demo-locked, blocked
    let e_safe = enemy("e_safe", 40, 15, 15, 15.0, 2400.0);
    let e_bruiser = enemy("e_bruiser", 60, 40, 45, 220.0, 2400.0);
    let mut e_demo_locked = enemy("e_demo_locked", 500, 99, 99, 9000.0, 2000.0);
    e_demo_locked.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::DemoLocked,
    });
    let e_blocked = enemy("e_blocked", 500, 99, 99, 9000.0, 2000.0);
    for e in [e_safe, e_bruiser, e_demo_locked, e_blocked] {
        c.enemies.insert(e.id.clone(), e);
    }

    c.combat_areas.insert(
        "area_1".into(),
        combat_area(
            "area_1",
            vec!["e_safe", "e_blocked", "e_demo_locked", "e_missing_enemy"],
            0,
        ),
    );
    c.combat_areas.insert(
        "area_bruiser".into(),
        combat_area("area_bruiser", vec!["e_bruiser"], 0),
    );

    // Weighted dungeon with a 0-weight enemy entry + valid enemy
    c.dungeons.insert(
        "dung_weighted".into(),
        Dungeon {
            id: "dung_weighted".into(),
            display_name: "Weighted Dungeon".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                count: 2,
                enemies: vec![
                    DungeonWaveEnemy {
                        enemy_id: "e_blocked".into(),
                        weight: 0.0,
                    },
                    DungeonWaveEnemy {
                        enemy_id: "e_safe".into(),
                        weight: 2.0,
                    },
                ],
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Dungeon referencing a missing enemy to hit L3119-3127
    c.dungeons.insert(
        "dung_missing".into(),
        dungeon(
            "dung_missing",
            vec!["e_nonexistent"],
            0,
            DropPool::default(),
        ),
    );

    // SlayerMaster with 2 block_slots (1 unlocked, 1 locked) + SlayerMaster with 0 block_slots
    let mut sm_slots = slayer_master("sm_slots", vec!["area_1"], vec![]);
    sm_slots.block_slots = vec![
        SlayerBlockSlot {
            id: "bs_open".into(),
            unlock_requirements: vec![],
        },
        SlayerBlockSlot {
            id: "bs_locked".into(),
            unlock_requirements: vec![req_level("MelvorBase:Slayer", 99)],
        },
    ];
    c.slayer_masters.insert(sm_slots.id.clone(), sm_slots);
    c.slayer_masters.insert(
        "sm_no_slots".into(),
        slayer_master("sm_no_slots", vec!["area_1"], vec![]),
    );

    let mut base_profile = PlayerProfile::default();
    set_all_levels(&c, &mut base_profile, 50);
    add_auto_eat_shop(&mut c, &mut base_profile);
    base_profile.is_demo = true;
    base_profile.owned_pool.set_bank_quantity("food_basic", 500);
    base_profile
        .owned_pool
        .set_bank_quantity("greatsword_2h_offense", 1);
    base_profile.owned_pool.set_bank_quantity("dagger_1h", 1);
    base_profile
        .owned_pool
        .set_bank_quantity("shield_strong", 1);
    base_profile
        .owned_pool
        .set_bank_quantity("fallback_wand", 1);
    base_profile.owned_pool.set_bank_quantity("fallback_bow", 1);

    let mut start_lo = SkillLoadout::default();
    start_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "greatsword_2h_offense".into());
    start_lo.attack_stance = Some("MelvorBase:Stab".into());
    start_lo.food = Some(ConsumableSlotConfig::new(
        "food_basic",
        DepletionMode::Deplete,
    ));
    base_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), start_lo.clone());

    let catalog = finalize_catalog(c);

    // 3a. EnemyInArea + coupled move 3 (currently wearing 2H, swaps to 1H + Offhand shield for safety)
    //     Also exercises def_seed 1H+Offhand beating 2H (L1568-1594) & coupled move 3 (L1861-1885).
    let res_eia = auto_equip_best_owned(
        &catalog,
        &base_profile,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "e_bruiser".into(),
            area_id: "area_bruiser".into(),
        }),
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
        None,
    );
    assert_eq!(
        res_eia
            .recommended_loadout
            .equipment
            .get("MelvorBase:Offhand")
            .map(String::as_str),
        Some("shield_strong"),
        "expected optimizer to switch off 2H to equip shield_strong, diffs={:?}",
        res_eia.slot_diffs
    );
    assert_eq!(
        res_eia
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("dagger_1h")
    );
    assert!(res_eia.candidates_evaluated > 0);

    // 3b. def_seed 2H weapon beats 1H+Offhand (L1554-1562) when owning maul_2h_fortress (Armour 500)
    let mut prof_2h = base_profile.clone();
    prof_2h.owned_pool.set_bank_quantity("maul_2h_fortress", 1);
    let res_2h = auto_equip_best_owned(
        &catalog,
        &prof_2h,
        &AutoEquipTarget::Combat(CombatTarget::Enemy("e_bruiser".into())),
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
        None,
    );
    assert_eq!(
        res_2h
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("maul_2h_fortress"),
        "fortress 2H should beat 1H+shield"
    );

    // 3c. Coupled move 2 (L1827-1851): Ranged weapon paired with best owned compatible ammo
    let mut prof_ranged = base_profile.clone();
    prof_ranged.owned_pool.set_bank_quantity("bow_2h", 1);
    prof_ranged.owned_pool.set_bank_quantity("arrow_best", 1000);
    prof_ranged.owned_pool.set_bank_quantity("arrow_weak", 1000);
    let res_ranged = auto_equip_best_owned(
        &catalog,
        &prof_ranged,
        &AutoEquipTarget::Combat(CombatTarget::Enemy("e_safe".into())),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    assert_eq!(
        res_ranged
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("bow_2h"),
        "expected coupled Bow+Arrow upgrade, diffs={:?}",
        res_ranged.slot_diffs
    );
    assert_eq!(
        res_ranged
            .recommended_loadout
            .equipment
            .get("MelvorBase:Ammo")
            .map(String::as_str),
        Some("arrow_best")
    );
    assert!(res_ranged.delta_xp_per_hr > 0.0);

    // 3d. Dungeon (weighted + 0-weight skip) AND missing-enemy dungeon (L823-838, L3113-3129)
    let res_dung = auto_equip_best_owned(
        &catalog,
        &prof_ranged,
        &AutoEquipTarget::Combat(CombatTarget::Dungeon("dung_weighted".into())),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    assert!(res_dung.recommended_xp_per_hr > 0.0);

    let res_dung_missing = auto_equip_best_owned(
        &catalog,
        &base_profile,
        &AutoEquipTarget::Combat(CombatTarget::Dungeon("dung_missing".into())),
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
        None,
    );
    assert_eq!(res_dung_missing.recommended_actions_per_hr, 0.0);

    // 3e. SlayerMaster (L844-924): block_slots, blocked_enemies (including non-area enemy),
    //     demo-locked enemy skip, and per-enemy loadout override; plus empty block_slots master.
    let mut prof_slayer = prof_ranged.clone();
    let mut sm_cfg = SlayerMasterConfig::default();
    sm_cfg.blocked_enemies.insert("e_not_in_area".into());
    sm_cfg.blocked_enemies.insert("e_blocked".into());
    sm_cfg.blocked_enemies.insert("e_safe".into()); // exceeds max_blocks=1 on sm_slots
    prof_slayer
        .slayer_preferences
        .masters
        .insert("sm_slots".into(), sm_cfg.clone());
    prof_slayer
        .slayer_preferences
        .masters
        .insert("sm_no_slots".into(), sm_cfg);
    prof_slayer
        .slayer_preferences
        .enemy_loadouts
        .insert("e_safe".into(), start_lo.clone());

    let res_sm = auto_equip_best_owned(
        &catalog,
        &prof_slayer,
        &AutoEquipTarget::Combat(CombatTarget::SlayerMaster("sm_slots".into())),
        AutoEquipGoal::BestCombatSafeAutoEat,
        true,
        None,
    );
    // e_blocked is blocked and e_demo_locked is demo-skipped, so only e_safe remains (non-lethal!)
    assert!(!res_sm.recommended_lethal_oneshot_warning);
    assert!(res_sm.candidates_evaluated > 0);

    let res_sm_empty = auto_equip_best_owned(
        &catalog,
        &prof_slayer,
        &AutoEquipTarget::Combat(CombatTarget::SlayerMaster("sm_no_slots".into())),
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
        None,
    );
    assert!(res_sm_empty.candidates_evaluated > 0);

    // 3f. AutoEquipTarget::Chain with enemy_loadouts + node_overrides (L1141-1151) & cancellation
    let mut creq = ChainRequest::new(
        prof_slayer.clone(),
        ChainTarget::Combat(CombatTarget::Enemy("e_safe".into())),
    );
    creq.stage1_trials = 4;
    creq.stage2_trials = 4;
    creq.steady_state_hours = 0.5;
    creq.node_overrides.insert(
        "root".into(),
        ChainNodeOverride {
            loadout: Some(start_lo.clone()),
            ..Default::default()
        },
    );
    creq.node_overrides.insert(
        "e_safe".into(),
        ChainNodeOverride {
            loadout: Some(start_lo),
            ..Default::default()
        },
    );
    let res_chain = auto_equip_best_owned(
        &catalog,
        &prof_slayer,
        &AutoEquipTarget::Chain(Box::new(creq.clone())),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    assert!(res_chain.recommended_xp_per_hr > 0.0);

    let tok = SimJobToken::new();
    tok.cancel();
    assert!(matches!(
        auto_equip_best_owned_with_token(
            &catalog,
            &prof_slayer,
            &AutoEquipTarget::Chain(Box::new(creq)),
            AutoEquipGoal::MaxXpPerHr,
            true,
            None,
            Some(&tok),
        ),
        Err(SimError::Cancelled)
    ));
}

// ============================================================================
// 4. seeds.rs: serde defaults, openable cycle/0-qty guards, drop_pool_expected_items
//    chance/weight edges, shop GP cost (direct + openable + non-GP/item skip),
//    duplicate recipe lower-level dedup, Fishing/Mining/Dungeon seed sources,
//    0-needed/empty report, and lethal dungeon fallback filter.
// ============================================================================

#[test]
fn seeds_catalog_planner_drop_edges_shop_openables_and_lethal_fallback() {
    // 4a. Serde defaults (L33-35)
    let deser: SeedFinderRequest = serde_json::from_value(serde_json::json!({
        "profile": PlayerProfile::default(),
        "targets": []
    }))
    .expect("deserialize SeedFinderRequest with defaults");
    assert!(deser.use_bank_stock);
    assert!(!deser.allow_shop_purchases);
    assert!(!deser.include_locked);
    assert!(deser.min_thieving_success_chance.is_none());

    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (sid, name) in [
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Mining", "Mining"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }

    for iid in [
        "seed_a", "seed_b", "seed_c", "crop_a", "crop_b", "crop_c", "ore_x",
    ] {
        c.items
            .insert(iid.into(), item(iid, 10, Default::default()));
    }
    // Openable pack with 0-qty always_drop, valid always_drop, 0-weight drop_table row,
    // valid drop_table row, and self-referential cycle to exercise expand_openable_items_rec (L186-187)
    c.items.insert(
        "pack_seeds".into(),
        item(
            "pack_seeds",
            50,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![
                        ItemQty {
                            item_id: "seed_a".into(),
                            quantity: 0,
                        },
                        ItemQty {
                            item_id: "seed_a".into(),
                            quantity: 1,
                        },
                    ],
                    drop_table: vec![
                        WeightedItemDrop {
                            item_id: "seed_b".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 0.0,
                        },
                        WeightedItemDrop {
                            item_id: "seed_b".into(),
                            min_quantity: 2,
                            max_quantity: 4,
                            weight: 3.0,
                        },
                        WeightedItemDrop {
                            item_id: "pack_seeds".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 1.0,
                        },
                    ],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    // Farming categories & recipes (including two recipes for seed_a at Lv 10 and Lv 3 to hit L382-386,
    // plus a CompostBins recipe that must be skipped).
    c.farming_categories.insert(
        "cat_allotment".into(),
        FarmingCategory {
            id: "cat_allotment".into(),
            display_name: "Allotment".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let make_farm = |id: &str, cat: &str, seed: &str, crop: &str, lv: u32| FarmingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: cat.into(),
        base_experience: 10.0,
        base_interval: 60_000.0,
        product: ItemQty {
            item_id: crop.into(),
            quantity: 2,
        },
        ingredients: CostBundle {
            items: vec![ItemQty {
                item_id: seed.into(),
                quantity: 1,
            }],
            currencies: vec![],
        },
        disease_value_adjuster: 0.0,
        pest_value_adjuster: 0.0,
        automation_costs: CostBundle::default(),
        automation_requirements: vec![],
        free_auto_watering_requirements: vec![],
        regrows: 0,
        regrow_interval: 0.0,
        grown_interval: 0.0,
        bonuses_when_grown: None,
        can_water: Some(false),
        can_compost: Some(false),
        attracts_disease: Some(false),
        attracts_pests: Some(false),
        requirements: vec![req_level("MelvorBase:Farming", lv)],
        display_requirements: vec![],
    };
    c.farming_recipes.insert(
        "farm_a_high".into(),
        make_farm("farm_a_high", "cat_allotment", "seed_a", "crop_a", 10),
    );
    c.farming_recipes.insert(
        "farm_a_low".into(),
        make_farm("farm_a_low", "cat_allotment", "seed_a", "crop_a", 3),
    );
    c.farming_recipes.insert(
        "farm_b".into(),
        make_farm("farm_b", "cat_allotment", "seed_b", "crop_b", 5),
    );
    c.farming_recipes.insert(
        "farm_c".into(),
        make_farm("farm_c", "cat_allotment", "seed_c", "crop_c", 8),
    );
    c.farming_recipes.insert(
        "farm_compost".into(),
        make_farm(
            "farm_compost",
            "MelvorBase:CompostBins",
            "crop_a",
            "crop_b",
            1,
        ),
    );

    // Shop purchases: direct GP seed, openable pack GP, non-GP currency (skip), item-cost (skip)
    c.shop_purchases.insert(
        "shop_seed_a".into(),
        shop_item_pack("shop_seed_a", "seed_a", 2, 100), // 50 GP/seed
    );
    c.shop_purchases.insert(
        "shop_pack".into(),
        shop_item_pack("shop_pack", "pack_seeds", 1, 300), // pack EV for seed_b = (3/4)*3 = 2.25 => 133.33 GP/seed
    );
    let mut shop_non_gp = shop_item_pack("shop_non_gp", "seed_c", 1, 0);
    shop_non_gp.costs.currencies = vec![CurrencyQty {
        currency_id: SC.into(),
        quantity: 10,
    }];
    c.shop_purchases.insert(shop_non_gp.id.clone(), shop_non_gp);
    let mut shop_item_cost = shop_item_pack("shop_item_cost", "seed_c", 1, 50);
    shop_item_cost.costs.items = vec![ItemQty {
        item_id: "ore_x".into(),
        quantity: 1,
    }];
    c.shop_purchases
        .insert(shop_item_cost.id.clone(), shop_item_cost);

    // Fishing source producing BOTH direct seed_a and openable pack_seeds (hits L434-437 & L933-944)
    c.fishing_locations.insert(
        "loc_seed".into(),
        FishingLocation {
            id: "loc_seed".into(),
            display_name: "Seed Pond".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "fish_seed".into(),
        FishingRecipe {
            id: "fish_seed".into(),
            display_name: "Seed Fish".into(),
            icon: String::new(),
            location: "loc_seed".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 2000.0,
            base_max_interval: 2000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "seed_a".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            special_products: vec![ChanceItemQty {
                item_id: "pack_seeds".into(),
                quantity: 1,
                chance: 0.25,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Mining source producing seed_b via random_products_per_hit (hits L953-963)
    c.mining_recipes.insert(
        "mine_seed".into(),
        MiningRecipe {
            id: "mine_seed".into(),
            display_name: "Seed Rock".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "ore_x".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![ChanceItemQty {
                item_id: "seed_b".into(),
                quantity: 1,
                chance: 0.5,
                is_collectable: false,
            }],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Lethal Dungeon source for seed_c (and seed_a which is already safely covered!)
    // Also exercises drop_pool_expected_items edges (0-chance, 0-total-weight, 0-weight row, valid rows)
    let boss = enemy("e_boss_lethal", 40, 99, 99, 9000.0, 2000.0);
    c.enemies.insert(boss.id.clone(), boss);
    let dung_rewards = DropPool {
        fixed_currencies: vec![],
        fixed_items: vec![ItemRange {
            item_id: "seed_c".into(),
            min_quantity: 1,
            max_quantity: 1,
        }],
        item_tables: vec![
            DropTable {
                chance: 0.0,
                table: vec![WeightedItemDrop {
                    item_id: "seed_c".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                }],
            },
            DropTable {
                chance: 1.0,
                table: vec![WeightedItemDrop {
                    item_id: "seed_c".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 0.0,
                }],
            },
            DropTable {
                chance: 1.0,
                table: vec![
                    WeightedItemDrop {
                        item_id: "seed_a".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                        weight: 0.0,
                    },
                    WeightedItemDrop {
                        item_id: "seed_a".into(),
                        min_quantity: 2,
                        max_quantity: 2,
                        weight: 1.0,
                    },
                    WeightedItemDrop {
                        item_id: "seed_c".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                        weight: 1.0,
                    },
                ],
            },
        ],
    };
    c.dungeons.insert(
        "dung_seed_lethal".into(),
        dungeon("dung_seed_lethal", vec!["e_boss_lethal"], 0, dung_rewards),
    );

    let sword = weapon_item(
        "seed_sword",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 90.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 90.0),
            ("MelvorBase:AttackInterval".into(), 2000.0),
        ]),
        None,
        None,
    );
    c.items.insert(sword.id.clone(), sword);

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 50);
    profile.owned_pool.set_bank_quantity("seed_sword", 1);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "seed_sword".into());
    lo.attack_stance = Some("MelvorBase:Stab".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);

    let catalog = finalize_catalog(c);

    // 4b. list_farming_seeds checks lower-level dedup + exact shop GP costs + CompostBins exclusion
    let entries = list_farming_seeds(&catalog, &profile);
    assert_eq!(entries.len(), 3);
    let ea = entries.iter().find(|e| e.item_id == "seed_a").unwrap();
    let eb = entries.iter().find(|e| e.item_id == "seed_b").unwrap();
    let ec = entries.iter().find(|e| e.item_id == "seed_c").unwrap();
    assert_eq!(ea.farming_level, 3, "should keep lower farming level");
    assert_eq!(ea.shop_gp_per_seed, Some(50.0));
    assert!(
        eb.shop_gp_per_seed
            .is_some_and(|p| (p - (300.0 / 2.25)).abs() < 1e-6),
        "expected pack GP/seed ~133.33, got {:?}",
        eb.shop_gp_per_seed
    );
    assert!(ec.shop_gp_per_seed.is_none());

    // 4c. Empty / 0-qty / unknown targets return empty SeedFinderReport (L631-639)
    let token = SimJobToken::new();
    let empty_rep = plan_seed_finder(
        &catalog,
        &SeedFinderRequest {
            profile: profile.clone(),
            targets: vec![
                SeedTargetQty {
                    item_id: "seed_a".into(),
                    quantity: 0,
                },
                SeedTargetQty {
                    item_id: "unknown_seed".into(),
                    quantity: 10,
                },
            ],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &token,
    )
    .expect("empty seed report");
    assert_eq!(empty_rep.total_hours, 0.0);
    assert!(empty_rep.steps.is_empty());
    assert!(empty_rep.seed_summaries.is_empty());

    // 4d. Multi-seed plan uses Fishing (safe), Mining (safe), and Lethal Dungeon ONLY as fallback for seed_c
    let rep = plan_seed_finder(
        &catalog,
        &SeedFinderRequest {
            profile,
            targets: vec![
                SeedTargetQty {
                    item_id: "seed_a".into(),
                    quantity: 10,
                },
                SeedTargetQty {
                    item_id: "seed_b".into(),
                    quantity: 10,
                },
                SeedTargetQty {
                    item_id: "seed_c".into(),
                    quantity: 2,
                },
            ],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &token,
    )
    .expect("multi-seed plan");
    assert!(rep.total_hours > 0.0);
    let dung_step = rep
        .steps
        .iter()
        .find(|s| s.activity_id == "dungeon:dung_seed_lethal")
        .expect("lethal dungeon fallback step for seed_c");
    assert!(
        dung_step
            .safety_warning
            .as_deref()
            .is_some_and(|w| w.contains("Lethal dungeon")),
        "expected lethal dungeon warning, got {:?}",
        dung_step.safety_warning
    );
    // Safe-covered seed_a must still be satisfied by Fishing (and NOT relied on solely from lethal dungeon)
    assert!(rep.steps.iter().any(|s| s.activity_id == "fish:fish_seed"));
    for sid in ["seed_a", "seed_b", "seed_c"] {
        let sum = rep
            .seed_summaries
            .iter()
            .find(|s| s.item_id == sid)
            .unwrap();
        assert!(sum.expected_obtained + 1e-6 >= sum.needed_quantity as f64);
    }

    // 4e. Cancelled token returns Err(SimError::Cancelled)
    let cancelled = SimJobToken::new();
    cancelled.cancel();
    assert!(matches!(
        plan_seed_finder(&catalog, &deser, None, &cancelled),
        Err(SimError::Cancelled)
    ));
}

// ============================================================================
// 5. schedule.rs: InvalidSchedule validation, imbuement depletion check,
//    prayer points run_h, SkillAction & Combat (Enemy/Dungeon/SlayerMaster)
//    buy_for_actions binary search, Slayer enemy_kits finite filter,
//    Continuous halting vs optional consumables, and SingleWindow passive delivery.
// ============================================================================

#[test]
fn schedule_validation_imbuement_prayer_shop_buy_and_halting_consumables() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_magic_spell_and_rune(&mut c);
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));
    for (sid, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Farming", "Farming"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }

    // Weapons, ammo, food, prayer, potion, bait, logs, bars, seeds
    c.items
        .insert("food_shop".into(), food_item("food_shop", 10, 60));
    c.items.insert(
        "arrow_shop".into(),
        ammo_item("arrow_shop", 5, "MelvorBase:Arrow", 50.0),
    );
    c.items.insert(
        "bait_shop".into(),
        item(
            "bait_shop",
            5,
            ItemCapabilities {
                fishing_bait: Some(FishingBaitCapability { bonuses: None }),
                ..Default::default()
            },
        ),
    );
    c.items
        .insert("fish_out".into(), item("fish_out", 25, Default::default()));
    c.items
        .insert("log_a".into(), item("log_a", 10, Default::default()));
    c.items
        .insert("bar_a".into(), item("bar_a", 50, Default::default()));
    c.items.insert(
        "seed_farm".into(),
        item("seed_farm", 10, Default::default()),
    );
    c.items.insert(
        "crop_farm".into(),
        item("crop_farm", 80, Default::default()),
    );
    c.items.insert(
        "pot_opt".into(),
        item(
            "pot_opt",
            15,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "slot_potion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Smithing", "IntervalModifier", -0.1)],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:SkillAction".into(),
                        data: serde_json::json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.toolbelt_slots.insert(
        "slot_potion".into(),
        ToolbeltSlot {
            id: "slot_potion".into(),
            display_name: "Potion".into(),
            skill_id: None,
            fits_type: "MelvorBase:Potion".into(),
            unlock_requirements: vec![],
        },
    );

    let bow = weapon_item(
        "sched_bow",
        50,
        "MelvorBase:Bow",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:RangedAttackBonus".into(), 90.0),
            ("MelvorBase:RangedStrengthBonus".into(), 80.0),
            ("MelvorBase:AttackInterval".into(), 2000.0),
        ]),
        Some("MelvorBase:Arrow"),
        None,
    );
    let staff = weapon_item(
        "sched_staff",
        50,
        "MelvorBase:Staff",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:MagicAttackBonus".into(), 90.0),
            ("MelvorBase:MagicStrengthBonus".into(), 80.0),
            ("MelvorBase:AttackInterval".into(), 2000.0),
        ]),
        None,
        None,
    );
    c.items.insert(bow.id.clone(), bow);
    c.items.insert(staff.id.clone(), staff);

    // Prayer slot + prayer consuming PrayerPoints per attack
    c.prayer_slots.insert(
        "ps_1".into(),
        PrayerSlot {
            id: "ps_1".into(),
            fits_type: "MelvorBase:Combat".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "prayer_str".into(),
        Prayer {
            id: "prayer_str".into(),
            display_name: "Strength Prayer".into(),
            icon: String::new(),
            fits_in_slot: "ps_1".into(),
            bonuses: Some(ModifierBundle::default()),
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 5,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:Attack".into(),
                data: serde_json::json!({}),
            }),
            unlock_requirements: vec![],
        },
    );

    // Shop packs for buy_for_actions
    c.shop_purchases.insert(
        "buy_arrow".into(),
        shop_item_pack("buy_arrow", "arrow_shop", 10, 100),
    );
    c.shop_purchases.insert(
        "buy_bait".into(),
        shop_item_pack("buy_bait", "bait_shop", 10, 100),
    );
    c.shop_purchases.insert(
        "buy_food".into(),
        shop_item_pack("buy_food", "food_shop", 5, 100),
    );

    // Combat enemies, area, dungeon, slayer master
    let e_sched = enemy("e_sched", 30, 15, 15, 25.0, 2400.0);
    c.enemies.insert(e_sched.id.clone(), e_sched);
    c.combat_areas.insert(
        "area_sched".into(),
        combat_area("area_sched", vec!["e_sched"], 0),
    );
    c.dungeons.insert(
        "dung_sched".into(),
        dungeon("dung_sched", vec!["e_sched"], 0, DropPool::default()),
    );
    c.slayer_masters.insert(
        "sm_sched".into(),
        slayer_master("sm_sched", vec!["area_sched"], vec![]),
    );

    // Fishing recipe consuming bait_shop
    c.fishing_locations.insert(
        "loc_sched".into(),
        FishingLocation {
            id: "loc_sched".into(),
            display_name: "Sched Pond".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "fish_sched".into(),
        FishingRecipe {
            id: "fish_sched".into(),
            display_name: "Sched Fish".into(),
            icon: String::new(),
            location: "loc_sched".into(),
            subcategory: None,
            base_experience: 20.0,
            base_min_interval: 2000.0,
            base_max_interval: 2000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "fish_out".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Woodcutting -> Smithing chain (for Continuous halting vs optional consumables, L2267-2308)
    // and Woodcutting -> Farming chain (for SingleWindow passive delivery, L2607-2616 & L2677-2682)
    c.woodcutting_recipes.insert(
        "wc_log_a".into(),
        WoodcuttingRecipe {
            id: "wc_log_a".into(),
            display_name: "Cut Log A".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "log_a".into(),
                quantity: 2,
            },
            base_max_health: 2,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![ChanceItemQty {
                item_id: "seed_farm".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "smith_bar_a".into(),
        ArtisanRecipe {
            id: "smith_bar_a".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Smelt Bar A".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "log_a".into(),
                    quantity: 2,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "bar_a".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // Farming plot + recipe consuming seed_farm
    c.farming_categories.insert(
        "cat_farm".into(),
        FarmingCategory {
            id: "cat_farm".into(),
            display_name: "Crops".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_plots.insert(
        "plot_1".into(),
        FarmingPlot {
            id: "plot_1".into(),
            display_name: "Plot 1".into(),
            category: "cat_farm".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "farm_crop".into(),
        FarmingRecipe {
            id: "farm_crop".into(),
            display_name: "Farm Crop".into(),
            icon: String::new(),
            category: "cat_farm".into(),
            base_experience: 50.0,
            base_interval: 3_600_000.0, // 1 hour growth
            product: ItemQty {
                item_id: "crop_farm".into(),
                quantity: 4,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "seed_farm".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut base_profile = PlayerProfile::default();
    set_all_levels(&c, &mut base_profile, 50);
    add_auto_eat_shop(&mut c, &mut base_profile);
    base_profile.unlocked_farming_plots.insert("plot_1".into());
    base_profile.owned_pool.set_bank_quantity("sched_bow", 1);
    base_profile.owned_pool.set_bank_quantity("sched_staff", 1);
    base_profile.owned_pool.set_bank_quantity("food_shop", 500);
    base_profile.owned_pool.set_bank_quantity("rune_air", 5000);
    base_profile.owned_pool.set_bank_quantity("rune_fire", 4); // tiny imbuement stock -> exhausts!
    base_profile.owned_pool.set_currency(PRAYER_PTS, 50); // small prayer stock -> shortfall!

    let catalog = Arc::new(finalize_catalog(c));
    let runner = SimRunner::new(catalog.clone(), base_profile.clone());
    let token = SimJobToken::new();

    // 5a. InvalidSchedule validation (L721-725): block count mismatch
    let custom_2blk = AfkSchedule::Repeating(vec![2.0, 2.0]);
    let mut magic_lo = SkillLoadout::default();
    magic_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "sched_staff".into());
    magic_lo.attack_stance = Some("MelvorBase:MagicStandard".into());
    magic_lo.magic_spell = Some("spell_bolt".into());
    magic_lo.magic_imbuement = Some("imbue_fire".into());
    magic_lo.rune_depletion_mode = DepletionMode::Deplete;
    magic_lo.prayers.insert("ps_1".into(), "prayer_str".into());
    magic_lo.prayer_depletion_mode = DepletionMode::Deplete;
    magic_lo.food = Some(ConsumableSlotConfig::new(
        "food_shop",
        DepletionMode::Deplete,
    ));

    let magic_step = ScheduleStepCandidate {
        node_path_key: "root".into(),
        item_id: "e_sched".into(),
        activity_label: "Magic Enemy".into(),
        target: ChainTarget::Combat(CombatTarget::Enemy("e_sched".into())),
        loadout: magic_lo.clone(),
        is_input_bounded: true,
    };
    let err = evaluate_afk_schedule_plan(
        &catalog,
        &base_profile,
        &custom_2blk,
        std::slice::from_ref(&magic_step),
        Some("MelvorBase:Magic"),
        4,
        123,
        None,
        &token,
    );
    assert!(
        matches!(err, Err(SimError::InvalidSchedule(ref msg)) if msg.contains("expected 2 block assignments")),
        "expected InvalidSchedule mismatch error, got {err:?}"
    );

    // 5b. Imbuement rune exhaustion (L658-665) via evaluate_afk_schedule_plan
    let eval_imbue = evaluate_afk_schedule_plan(
        &catalog,
        &base_profile,
        &AfkSchedule::SingleWindow {
            hours: 1.0,
            offline_cap_hours: None,
        },
        &[magic_step],
        Some("MelvorBase:Magic"),
        4,
        123,
        None,
        &token,
    )
    .expect("imbuement schedule eval");
    assert!(
        eval_imbue.blocks[0]
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "rune_fire" && r.has_p90_shortfall),
        "expected rune_fire P90 shortfall from imbuement, got {:?}",
        eval_imbue.blocks[0].stock_requirements
    );

    // 5c. Prayer points currency run_h (L2073-2077) via optimize_afk_schedule
    let mut prayer_prof = base_profile.clone();
    prayer_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), magic_lo);
    let mut prayer_req = ChainRequest::new(
        prayer_prof,
        ChainTarget::Combat(CombatTarget::Enemy("e_sched".into())),
    );
    prayer_req.stage1_trials = 8;
    let prayer_rep = runner
        .optimize_afk_schedule(&prayer_req, &custom_2blk, &token)
        .expect("prayer schedule optimize");
    assert!(prayer_rep.true_total_xp_per_day > 0.0);

    // 5d. SkillAction finite consumable buy_for_actions (L933-942):
    //     Fishing with SelfSustain bait bought from shop + limited GP (fund_gp=true) so try_buy_exact fails
    //     and binary search runs with limit=Some(actions).
    let mut fish_prof = base_profile.clone();
    fish_prof.owned_pool.set_currency(GP, 500); // enough for 5 packs (50 bait), NOT full 4h window!
    fish_prof.owned_pool.set_bank_quantity("bait_shop", 0);
    let mut fish_lo = SkillLoadout::default();
    fish_lo.bait = Some(ConsumableSlotConfig::new(
        "bait_shop",
        DepletionMode::SelfSustain,
    ));
    fish_prof
        .skill_loadouts
        .insert("MelvorBase:Fishing".into(), fish_lo);
    let mut fish_req = ChainRequest::new(
        fish_prof,
        ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "fish_sched".into(),
            priority_product_id: None,
        }),
    );
    fish_req.mode = CalcMode::SteadyState;
    fish_req.fund_gp = true;
    fish_req.stage1_trials = 8;
    let fish_rep = runner
        .optimize_afk_schedule(
            &fish_req,
            &AfkSchedule::SingleWindow {
                hours: 4.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("fishing shop buy_for_actions");
    assert!(
        fish_rep
            .shop_orders
            .iter()
            .any(|o| o.purchase_id == "buy_bait" && o.count > 0),
        "expected partial buy_bait order, got {:?}",
        fish_rep.shop_orders
    );

    // 5e. Combat buy_for_actions (L972-1004) across Enemy, Dungeon, and SlayerMaster
    //     + Slayer enemy_kits finite filter (L1038-1048, L1869-1874)
    let mut ranged_lo = SkillLoadout::default();
    ranged_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "sched_bow".into());
    ranged_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "arrow_shop".into());
    ranged_lo.attack_stance = Some("MelvorBase:Accurate".into());
    ranged_lo.ammo = Some(ConsumableSlotConfig::new(
        "arrow_shop",
        DepletionMode::SelfSustain,
    ));
    ranged_lo.food = Some(ConsumableSlotConfig::new(
        "food_shop",
        DepletionMode::Deplete,
    ));

    let mut combat_shop_prof = base_profile.clone();
    combat_shop_prof.owned_pool.set_currency(GP, 400); // 4 packs (40 arrows) -> forces binary search
    combat_shop_prof
        .owned_pool
        .set_bank_quantity("arrow_shop", 0);
    combat_shop_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), ranged_lo.clone());
    combat_shop_prof
        .slayer_preferences
        .enemy_loadouts
        .insert("e_sched".into(), ranged_lo);

    for ct in [
        CombatTarget::Enemy("e_sched".into()),
        CombatTarget::Dungeon("dung_sched".into()),
        CombatTarget::SlayerMaster("sm_sched".into()),
    ] {
        let mut creq = ChainRequest::new(combat_shop_prof.clone(), ChainTarget::Combat(ct.clone()));
        creq.mode = CalcMode::SteadyState;
        creq.fund_gp = true;
        creq.stage1_trials = 8;
        let rep = runner
            .optimize_afk_schedule(
                &creq,
                &AfkSchedule::SingleWindow {
                    hours: 3.0,
                    offline_cap_hours: None,
                },
                &token,
            )
            .unwrap_or_else(|e| panic!("combat buy_for_actions failed for {ct:?}: {e:?}"));
        assert!(
            rep.shop_orders
                .iter()
                .any(|o| o.purchase_id == "buy_arrow" && o.count > 0),
            "expected partial buy_arrow order for {ct:?}, got {:?}",
            rep.shop_orders
        );
    }

    // 5f. Continuous balanced blocks (L2267-2308): halting ingredient (log_a from woodcutting) +
    //     optional Deplete potion (pot_opt with small stock and no producer)
    let mut cont_prof = base_profile.clone();
    cont_prof.owned_pool.set_bank_quantity("log_a", 0);
    cont_prof.owned_pool.set_bank_quantity("pot_opt", 5);
    let mut smith_lo = SkillLoadout::default();
    smith_lo.potion = Some(ConsumableSlotConfig::new("pot_opt", DepletionMode::Deplete));
    cont_prof
        .skill_loadouts
        .insert("MelvorBase:Smithing".into(), smith_lo);
    let mut cont_req = ChainRequest::new(
        cont_prof,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "smith_bar_a".into(),
            alternative_reward_mode_id: None,
        }),
    );
    cont_req.stage1_trials = 8;
    let cont_rep = runner
        .optimize_afk_schedule(&cont_req, &AfkSchedule::Continuous, &token)
        .expect("continuous balanced blocks");
    assert!(
        cont_rep.blocks.len() >= 2,
        "expected multi-block split (WC + Smithing), got {}",
        cont_rep.blocks.len()
    );
    assert!(cont_rep.true_xp_per_day > 0.0);

    // 5g. SingleWindow passive root delivery expansion (L2607-2616) & passive arrival crediting (L2677-2682)
    let mut farm_empty_prof = base_profile.clone();
    farm_empty_prof.owned_pool.set_bank_quantity("seed_farm", 0);
    let mut farm_req_empty = ChainRequest::new(
        farm_empty_prof,
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "farm_crop".into(),
        }),
    );
    farm_req_empty.stage1_trials = 8;
    let farm_rep_empty = runner
        .optimize_afk_schedule(
            &farm_req_empty,
            &AfkSchedule::SingleWindow {
                hours: 4.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("passive root needs_delivery schedule");
    assert_eq!(
        farm_rep_empty.blocks.len(),
        2,
        "SingleWindow with 0 starting seeds should expand to 2 alternating blocks"
    );

    let mut farm_stocked_prof = base_profile;
    farm_stocked_prof
        .owned_pool
        .set_bank_quantity("seed_farm", 20);
    let mut farm_req_stocked = ChainRequest::new(
        farm_stocked_prof,
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "farm_crop".into(),
        }),
    );
    farm_req_stocked.stage1_trials = 8;
    let farm_rep_stocked = runner
        .optimize_afk_schedule(
            &farm_req_stocked,
            &AfkSchedule::Repeating(vec![2.0, 2.0]),
            &token,
        )
        .expect("stocked passive schedule with mid-cycle harvest arrivals");
    assert!(farm_rep_stocked.true_xp_per_day > 0.0);
}

#[test]
fn runner_upgrade_roi_bow_swap_reconciles_stance() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    // Base loadout: Bow (Accurate, Ranged lv 1) with high Melee stats (Attack/Strength lv 50).
    // Upgrade: unregistered weapon_type ("CustomClub") with strong Melee bonuses.
    // With runner.rs `reconcile_attack_stance`: stance clears to None -> tick.rs falls back to Melee "Stab"
    // (Attack/Strength lv 50 + 200 Melee bonuses), massively out-DPSing the Ranged lv 1 Bow.
    // Without it: stale "MelvorBase:Accurate" survives -> tick.rs keeps Ranged lv 1 with 0 Ranged bonuses!
    c.equipment_slots
        .get_mut("MelvorBase:Weapon")
        .unwrap()
        .fits_type = "MelvorBase:Weapon".into();
    let mut bow_base = weapon_item(
        "test:bow_base",
        10,
        "MelvorBase:Bow",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:RangedAttackBonus".into(), 5.0),
            ("MelvorBase:RangedStrengthBonus".into(), 5.0),
            ("MelvorBase:AttackInterval".into(), 3000.0),
        ]),
        Some("MelvorBase:Arrow"),
        None,
    );
    bow_base
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Weapon".into();
    c.items.insert("test:bow_base".into(), bow_base);
    let mut club_custom = weapon_item(
        "test:club_custom",
        200,
        "CustomClub",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:StabAttackBonus".into(), 200.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 200.0),
            ("MelvorBase:AttackInterval".into(), 3000.0),
        ]),
        None,
        None,
    );
    club_custom
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Weapon".into();
    c.items.insert("test:club_custom".into(), club_custom);
    c.items.insert(
        "test:arrow_up".into(),
        item(
            "test:arrow_up",
            1,
            ItemCapabilities {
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
        ),
    );
    c.shop_purchases.insert(
        "buy_club_custom".into(),
        shop_item_pack("buy_club_custom", "test:club_custom", 1, 500),
    );
    c.enemies.insert(
        "test:target_mob".into(),
        enemy("test:target_mob", 30, 5, 5, 1.0, 2400.0),
    );
    let c = finalize_catalog(c);

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 50);
    prof.set_skill_level("MelvorBase:Ranged", 1);
    prof.owned_pool.set_currency(GP, 10_000);
    prof.owned_pool.mark_owned("test:bow_base");
    prof.owned_pool.set_bank_quantity("test:arrow_up", 10_000);
    prof.owned_pool
        .set_consumable_quantity("test:arrow_up", 10_000);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "test:bow_base".into());
    lo.equipment
        .insert("MelvorBase:Ammo".into(), "test:arrow_up".into());
    lo.ammo = Some(ConsumableSlotConfig::new(
        "test:arrow_up",
        DepletionMode::Infinite,
    ));
    lo.attack_stance = Some("MelvorBase:Accurate".into());
    prof.skill_loadouts.insert("MelvorBase:Combat".into(), lo);

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let rep = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: prof,
                target: ChainTarget::Combat(CombatTarget::Enemy("test:target_mob".into())),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 10,
                seed: 7,
            },
            &SimJobToken::new(),
        )
        .expect("upgrade ROI succeeds");
    assert!(rep.candidates_evaluated >= 1);
    let club_entry = rep
        .entries
        .iter()
        .find(|e| e.upgrade_id.contains("club_custom"))
        .expect("expected club_custom candidate in Upgrade ROI entries");
    assert!(
        club_entry.upgraded_xp_per_hr > rep.baseline_xp_per_hr * 5.0,
        "expected reconciled Melee stance on club_custom to vastly beat Ranged lv1 bow_base: base={} up={}",
        rep.baseline_xp_per_hr,
        club_entry.upgraded_xp_per_hr
    );
}
