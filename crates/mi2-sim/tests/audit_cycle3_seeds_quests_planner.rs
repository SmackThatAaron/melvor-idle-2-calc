//! Non-vacuous regression tests for Cycle 3 Wave 4C fixes:
//! 1. `C3-SEED-1`: Seed Finder evaluates Hunting across multiple trap families when owned (even unequipped)
//!    and previews locked Hunting animals with compatible catalog traps.
//! 2. `C3-GUIDE-1`: `build_skill_epochs` includes Prayer, PrayerSlot, MagicSpell (+ SpellBook),
//!    SlayerMaster, CombatArea, Dungeon, and parent-category effective requirement breakpoints.
//! 3. `C3-PLAN-1`: `Goal::Next` payback preserves equipped `Lockpick` (`ThievingRecipe.access_requirements`)
//!    and `MeteoriteSightingsLog` (`MiningRecipe.requirements`).
//! 4. `C3-GUIDE-2`: Leveling Guide with `max_upgrades == 0` does not buy paid shop upgrades or
//!    unowned shop gear, while still allowing zero-cost owned gear equips.
//! 5. `C3-GUIDE-3`: Leveling Guide Stage 3 preserves Ranged/Magic loadouts when training
//!    Slayer/Prayer/Hitpoints instead of overwriting them with a Melee weapon.
//! 6. `C3-PLAN-2`: `run_mastery_on_ledger` does not double-award one-time rank items/currencies
//!    when a rank is already in `mastery_guild_ranks` with empty `mastery_guild_bonuses`.
//! 7. `C3-QUEST-1`: Quest Planner `ActionGainItem` with `Component.Entity = MelvorBase:Fishing`
//!    resolves to Fishing (or marks unavailable if locked) rather than recommending a Combat dropper.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, MasteryTaskProgress, PlayerProfile,
    SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    Attack, AttackChance, AttackStance, BuryCapability, ChanceItemQty, CombatArea, CombatLevelDef,
    CombatStatDef, CombatStatsBlock, CombatStyle, ComponentModifier, CostBundle, Currency,
    CurrencyQty, DamageExperienceGain, DropPool, Dungeon, Enemy, EnemyStanceWeight,
    EquipmentCapability, EquipmentSlot, FishingLocation, FishingRecipe, FoodCapability,
    GameCatalog, HuntingAnimal, HuntingLocation, HuntingTrapCapability, Item, ItemCapabilities,
    ItemQty, ItemRange, LevelRatio, MagicSpell, MasteryGuildBonus, MasteryGuildBonusRewards,
    MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, MiningRecipe, ModifierBundle,
    NamedIconEntry, Prayer, PrayerSlot, Quest, QuestStep, QuestStepTask, RecipeCategory,
    ShopProvides, ShopPurchase, Skill, SlayerMaster, SpellBook, StatKey, ThievingLocation,
    ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType,
    WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::ChainTarget;
use mi2_sim::planner::guide::matrix::build_activity_matrix;
use mi2_sim::planner::guide::plan_guide;
use mi2_sim::planner::ledger::Ledger;
use mi2_sim::planner::{Goal, PlannerRequest, plan_route, run_mastery_on_ledger};
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, plan_seed_finder};
use mi2_sim::skills::{SkillActionTarget, standard_xp_for_level};
use serde_json::json;

const GOLD: &str = "MelvorBase:GoldPieces";
const PRAYER_POINTS: &str = "MelvorBase:PrayerPoints";
const SLAYER_COINS: &str = "MelvorBase:SlayerCoins";
const COMBAT: &str = "MelvorBase:Combat";
const ATTACK: &str = "MelvorBase:Attack";
const STRENGTH: &str = "MelvorBase:Strength";
const DEFENCE: &str = "MelvorBase:Defence";
const HITPOINTS: &str = "MelvorBase:Hitpoints";
const RANGED: &str = "MelvorBase:Ranged";
const MAGIC: &str = "MelvorBase:Magic";
const PRAYER: &str = "MelvorBase:Prayer";
const SLAYER: &str = "MelvorBase:Slayer";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const MINING: &str = "MelvorBase:Mining";
const FISHING: &str = "MelvorBase:Fishing";
const THIEVING: &str = "MelvorBase:Thieving";
const HUNTING: &str = "MelvorBase:Hunting";
const FARMING: &str = "MelvorBase:Farming";

fn basic_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn basic_item(id: &str, name: &str, sell_gp: i64) -> Item {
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

fn gold_currency() -> Currency {
    Currency {
        id: GOLD.into(),
        display_name: "Gold Pieces".into(),
        display_name_short: "GP".into(),
        icon: String::new(),
        display_priority: 0,
    }
}

fn level_req(skill_id: &str, level: u32) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: skill_id.into(),
            level,
        },
    }
}

fn interval_mod(stats_type: &str, skill_id: &str, value: f64) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.into(),
            name: "PercentInterval".into(),
        },
        value,
        local_context: Some(json!({
            "Component": { "Entity": skill_id, "Component": "Action" }
        })),
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn normal_attack(id: &str, pct: f64) -> Attack {
    Attack {
        id: id.into(),
        display_name: id.into(),
        damage_type: None,
        hits: vec![json!({
            "Count": 1,
            "Interval": 1,
            "Damage": [{
                "Character": "Attacker",
                "Formula": {
                    "Type": "MelvorBase:NormalDamage",
                    "Data": { "Percent": pct }
                }
            }]
        })],
        is_avoidable: true,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    }
}

fn combat_base_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog.currencies.insert(
        PRAYER_POINTS.into(),
        Currency {
            id: PRAYER_POINTS.into(),
            display_name: "Prayer Points".into(),
            display_name_short: "PP".into(),
            icon: String::new(),
            display_priority: 1,
        },
    );
    catalog.currencies.insert(
        SLAYER_COINS.into(),
        Currency {
            id: SLAYER_COINS.into(),
            display_name: "Slayer Coins".into(),
            display_name_short: "SC".into(),
            icon: String::new(),
            display_priority: 2,
        },
    );

    for (id, name, is_combat) in [
        (COMBAT, "Combat", true),
        (ATTACK, "Attack", true),
        (STRENGTH, "Strength", true),
        (DEFENCE, "Defence", true),
        (HITPOINTS, "Hitpoints", true),
        (RANGED, "Ranged", true),
        (MAGIC, "Magic", true),
        (PRAYER, "Prayer", true),
        (SLAYER, "Slayer", true),
    ] {
        catalog
            .skills
            .insert(id.into(), basic_skill(id, name, is_combat));
    }

    for (id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
    ] {
        catalog.equipment_slots.insert(
            id.into(),
            EquipmentSlot {
                id: id.into(),
                display_name: id.into(),
                fits_type: fits.into(),
                unlock_requirements: vec![],
            },
        );
    }

    for (i, skill) in [ATTACK, STRENGTH, DEFENCE, HITPOINTS, RANGED, MAGIC]
        .iter()
        .enumerate()
    {
        catalog.combat_levels.insert(
            (*skill).into(),
            CombatLevelDef {
                id: (*skill).into(),
                skill_id: (*skill).into(),
                display_priority: i as i64,
            },
        );
    }

    for (id, is_pct, allow_neg) in [
        ("MelvorBase:AttackInterval", false, false),
        ("MelvorBase:StabAttackBonus", false, true),
        ("MelvorBase:StabDefenceBonus", false, true),
        ("MelvorBase:AccurateAttackBonus", false, true),
        ("MelvorBase:AccurateDefenceBonus", false, true),
        ("MelvorBase:OffensiveAttackBonus", false, true),
        ("MelvorBase:OffensiveDefenceBonus", false, true),
        ("MelvorBase:MeleeStrengthBonus", false, true),
        ("MelvorBase:RangedStrengthBonus", false, true),
        ("MelvorBase:SpellMaxHit", false, false),
        ("MelvorBase:MagicDamageBonus", true, true),
        ("MelvorBase:MaximumWard", false, false),
        ("MelvorBase:Armour", false, false),
        ("MelvorBase:Lifesteal", true, false),
    ] {
        catalog.combat_stats.insert(
            id.into(),
            CombatStatDef {
                id: id.into(),
                display_name: id.into(),
                display_name_short: None,
                icon: String::new(),
                is_percent: is_pct,
                allow_negative: allow_neg,
                display_priority: 0,
                category: None,
            },
        );
    }

    for el in ["MelvorBase:Neutral", "MelvorBase:Air"] {
        catalog.elements.insert(
            el.into(),
            NamedIconEntry {
                id: el.into(),
                display_name: el.into(),
                icon: String::new(),
            },
        );
    }

    catalog.combat_styles.insert(
        "MelvorBase:Melee".into(),
        CombatStyle {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            icon: String::new(),
            max_hitpoints_level: HITPOINTS.into(),
            max_ward_stat: "MelvorBase:MaximumWard".into(),
            armour_stat: "MelvorBase:Armour".into(),
            lifesteal_stat: "MelvorBase:Lifesteal".into(),
            attack_interval_stat: "MelvorBase:AttackInterval".into(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: ATTACK.into(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: DEFENCE.into(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".into(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:MeleeStrengthBonus",
                    "Levels": [{ "Level": STRENGTH, "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: ATTACK.into(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: STRENGTH.into(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: DEFENCE.into(),
                    ratio: 0.25,
                },
            ],
            uses_spells: false,
        },
    );
    catalog.combat_styles.insert(
        RANGED.into(),
        CombatStyle {
            id: RANGED.into(),
            display_name: "Ranged".into(),
            icon: String::new(),
            max_hitpoints_level: HITPOINTS.into(),
            max_ward_stat: "MelvorBase:MaximumWard".into(),
            armour_stat: "MelvorBase:Armour".into(),
            lifesteal_stat: "MelvorBase:Lifesteal".into(),
            attack_interval_stat: "MelvorBase:AttackInterval".into(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: RANGED.into(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: DEFENCE.into(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".into(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:RangedStrengthBonus",
                    "Levels": [{ "Level": RANGED, "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: RANGED.into(),
                    ratio: 0.4875,
                },
                LevelRatio {
                    level_id: DEFENCE.into(),
                    ratio: 0.25,
                },
            ],
            uses_spells: false,
        },
    );
    catalog.combat_styles.insert(
        MAGIC.into(),
        CombatStyle {
            id: MAGIC.into(),
            display_name: "Magic".into(),
            icon: String::new(),
            max_hitpoints_level: HITPOINTS.into(),
            max_ward_stat: "MelvorBase:MaximumWard".into(),
            armour_stat: "MelvorBase:Armour".into(),
            lifesteal_stat: "MelvorBase:Lifesteal".into(),
            attack_interval_stat: "MelvorBase:AttackInterval".into(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: MAGIC.into(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: DEFENCE.into(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:DamageBonus".into(),
                data: json!({
                    "MaxHitStat": "MelvorBase:SpellMaxHit",
                    "DamageBonusStat": "MelvorBase:MagicDamageBonus",
                    "Levels": [{ "Level": MAGIC, "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: MAGIC.into(),
                    ratio: 0.4875,
                },
                LevelRatio {
                    level_id: DEFENCE.into(),
                    ratio: 0.25,
                },
            ],
            uses_spells: true,
        },
    );

    for (id, style, acc, eva, xp) in [
        (
            "MelvorBase:Stab",
            "MelvorBase:Melee",
            "MelvorBase:StabAttackBonus",
            "MelvorBase:StabDefenceBonus",
            vec![(HITPOINTS, 0.133), (ATTACK, 0.4)],
        ),
        (
            "MelvorBase:Accurate",
            RANGED,
            "MelvorBase:AccurateAttackBonus",
            "MelvorBase:AccurateDefenceBonus",
            vec![(HITPOINTS, 0.133), (RANGED, 0.4)],
        ),
        (
            "MelvorBase:Offensive",
            MAGIC,
            "MelvorBase:OffensiveAttackBonus",
            "MelvorBase:OffensiveDefenceBonus",
            vec![(HITPOINTS, 0.133), (MAGIC, 0.4)],
        ),
    ] {
        catalog.attack_stances.insert(
            id.into(),
            AttackStance {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                combat_style: style.into(),
                evasion_stat: eva.into(),
                accuracy_stat: acc.into(),
                experience_gain: xp
                    .into_iter()
                    .map(|(skill_id, experience_per_damage)| DamageExperienceGain {
                        skill_id: skill_id.into(),
                        experience_per_damage,
                    })
                    .collect(),
                bonuses: None,
            },
        );
    }

    for (id, stance) in [
        ("MelvorBase:Sword", "MelvorBase:Stab"),
        ("MelvorBase:Bow", "MelvorBase:Accurate"),
        ("MelvorBase:Staff", "MelvorBase:Offensive"),
    ] {
        catalog.weapon_types.insert(
            id.into(),
            WeaponType {
                id: id.into(),
                display_name: id.into(),
                stances: vec![stance.into()],
            },
        );
    }

    catalog.attacks.insert(
        "MelvorBase:Normal".into(),
        normal_attack("MelvorBase:Normal", 1.0),
    );
    catalog
}

#[test]
fn c3_seed_1_hunting_finds_multiple_owned_trap_families_without_equipped_trap() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(HUNTING.into(), basic_skill(HUNTING, "Hunting", false));
    catalog
        .skills
        .insert(FARMING.into(), basic_skill(FARMING, "Farming", false));

    for (trap_id, trap_type) in [
        ("MelvorBase:SnareTrap", "MelvorBase:Snare"),
        ("MelvorBase:BoxTrap", "MelvorBase:Box"),
        ("MelvorBase:PitfallTrap", "MelvorBase:Pitfall"),
    ] {
        let mut item = basic_item(trap_id, trap_id, 5);
        item.capabilities.hunting_trap = Some(HuntingTrapCapability {
            trap_type: trap_type.into(),
            trap_bonuses: vec![],
            fail_bonuses: vec![],
        });
        catalog.items.insert(trap_id.into(), item);
    }
    for seed_id in [
        "MelvorBase:SnareSeed",
        "MelvorBase:BoxSeed",
        "MelvorBase:PitfallSeed",
    ] {
        catalog
            .items
            .insert(seed_id.into(), basic_item(seed_id, seed_id, 1));
    }

    catalog.hunting_locations.insert(
        "MelvorBase:Meadow".into(),
        HuntingLocation {
            id: "MelvorBase:Meadow".into(),
            display_name: "Meadow".into(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 10.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let make_animal =
        |id: &str, trap_type: &str, seed_id: &str, reqs: Vec<Requirement>| HuntingAnimal {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            location: "MelvorBase:Meadow".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some(trap_type.into()),
            base_experience: 25.0,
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
            products: vec![ChanceItemQty {
                item_id: seed_id.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: reqs,
            display_requirements: vec![],
        };

    catalog.hunting_animals.insert(
        "MelvorBase:Rabbit".into(),
        make_animal(
            "MelvorBase:Rabbit",
            "MelvorBase:Snare",
            "MelvorBase:SnareSeed",
            vec![],
        ),
    );
    catalog.hunting_animals.insert(
        "MelvorBase:Fox".into(),
        make_animal(
            "MelvorBase:Fox",
            "MelvorBase:Box",
            "MelvorBase:BoxSeed",
            vec![],
        ),
    );
    catalog.hunting_animals.insert(
        "MelvorBase:Stag".into(),
        make_animal(
            "MelvorBase:Stag",
            "MelvorBase:Pitfall",
            "MelvorBase:PitfallSeed",
            vec![level_req(HUNTING, 50)],
        ),
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    // Player owns SnareTrap + BoxTrap in bank, does NOT own PitfallTrap, and has NO trap equipped.
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(HUNTING, 10, standard_xp_for_level(10));
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:SnareTrap", 25);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BoxTrap", 25);

    let report = plan_seed_finder(
        &catalog,
        &SeedFinderRequest {
            profile: profile.clone(),
            targets: vec![
                SeedTargetQty {
                    item_id: "MelvorBase:SnareSeed".into(),
                    quantity: 5,
                },
                SeedTargetQty {
                    item_id: "MelvorBase:BoxSeed".into(),
                    quantity: 5,
                },
            ],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed finder succeeds");

    assert!(
        report.total_hours > 0.0 && report.total_hours.is_finite(),
        "expected finite positive schedule hours across both trap families: {report:?}"
    );
    let ids: BTreeSet<&str> = report
        .steps
        .iter()
        .map(|s| s.activity_id.as_str())
        .collect();
    assert!(
        ids.contains("hunt:MelvorBase:Rabbit") && ids.contains("hunt:MelvorBase:Fox"),
        "expected both Snare (Rabbit) and Box (Fox) hunting sources, got {ids:?}"
    );
    assert!(
        report
            .seed_summaries
            .iter()
            .all(|s| s.unobtainable_reason.is_none()),
        "both seeds must be obtainable: {:?}",
        report.seed_summaries
    );

    // Without owning a PitfallTrap, an unlocked Pitfall animal must NOT be returned when include_locked = false.
    let mut high_hunting = profile.clone();
    high_hunting.set_skill_progress(HUNTING, 50, standard_xp_for_level(50));
    let missing_trap = plan_seed_finder(
        &catalog,
        &SeedFinderRequest {
            profile: high_hunting,
            targets: vec![SeedTargetQty {
                item_id: "MelvorBase:PitfallSeed".into(),
                quantity: 5,
            }],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed finder succeeds without pitfall trap");
    assert!(
        missing_trap.steps.is_empty(),
        "must not recommend Pitfall hunting animal when player owns no Pitfall trap: {:?}",
        missing_trap.steps
    );

    // When include_locked = true on locked Stag (Hunting Lv 10 < 50), preview uses catalog PitfallTrap.
    let preview = plan_seed_finder(
        &catalog,
        &SeedFinderRequest {
            profile,
            targets: vec![SeedTargetQty {
                item_id: "MelvorBase:PitfallSeed".into(),
                quantity: 5,
            }],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed finder preview succeeds");
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.activity_id == "hunt:MelvorBase:Stag" && !s.is_unlocked),
        "locked preview must evaluate Stag with compatible catalog trap: {:?}",
        preview.steps
    );
    assert!(preview.total_hours > 0.0);
}

#[test]
fn c3_guide_1_build_skill_epochs_includes_effective_and_combat_breakpoints() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    for (id, name, is_combat) in [
        (WOODCUTTING, "Woodcutting", false),
        (ATTACK, "Attack", true),
        (DEFENCE, "Defence", true),
        (MAGIC, "Magic", true),
        (PRAYER, "Prayer", true),
        (SLAYER, "Slayer", true),
    ] {
        catalog
            .skills
            .insert(id.into(), basic_skill(id, name, is_combat));
    }
    catalog.items.insert(
        "MelvorBase:OakLog".into(),
        basic_item("MelvorBase:OakLog", "Oak Log", 10),
    );

    // 1. Parent-category effective requirement (recipe itself has empty requirements!)
    catalog.woodcutting_recipe_categories.insert(
        "MelvorBase:Hardwoods".into(),
        RecipeCategory {
            id: "MelvorBase:Hardwoods".into(),
            display_name: "Hardwoods".into(),
            icon: String::new(),
            requirements: vec![level_req(WOODCUTTING, 50)],
            display_requirements: vec![],
        },
    );
    catalog.woodcutting_recipes.insert(
        "MelvorBase:OakTree".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:OakTree".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: Some("MelvorBase:Hardwoods".into()),
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "MelvorBase:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 2. Prayer + PrayerSlot unlock_requirements
    catalog.prayers.insert(
        "MelvorBase:Piety".into(),
        Prayer {
            id: "MelvorBase:Piety".into(),
            display_name: "Piety".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: PRAYER_POINTS.into(),
                quantity: 1,
            },
            consumes_on: None,
            unlock_requirements: vec![level_req(PRAYER, 15)],
        },
    );
    catalog.prayer_slots.insert(
        "MelvorBase:PrayerSlot2".into(),
        PrayerSlot {
            id: "MelvorBase:PrayerSlot2".into(),
            fits_type: "MelvorBase:CombatPrayer".into(),
            unlock_requirements: vec![level_req(PRAYER, 35)],
        },
    );

    // 3. MagicSpell + parent SpellBook requirements
    catalog.spell_books.insert(
        "MelvorBase:AncientBook".into(),
        SpellBook {
            id: "MelvorBase:AncientBook".into(),
            display_name: "Ancient".into(),
            icon: String::new(),
            requirements: vec![level_req(MAGIC, 45)],
        },
    );
    catalog.magic_spells.insert(
        "MelvorBase:ArcaneBolt".into(),
        MagicSpell {
            id: "MelvorBase:ArcaneBolt".into(),
            display_name: "Arcane Bolt".into(),
            icon: String::new(),
            book: "MelvorBase:AncientBook".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock::default(),
            rune_costs: vec![],
            unlock_requirements: vec![level_req(MAGIC, 20)],
            attack_override: None,
        },
    );

    // 4. SlayerMaster unlock_requirements
    catalog.slayer_masters.insert(
        "MelvorBase:MasterA".into(),
        SlayerMaster {
            id: "MelvorBase:MasterA".into(),
            display_name: "Master A".into(),
            icon: String::new(),
            areas: vec![],
            unlock_requirements: vec![level_req(SLAYER, 25)],
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: SLAYER_COINS.into(),
                quantity: 10,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: SLAYER_COINS.into(),
                quantity: 10,
            },
            reward_currency: SLAYER_COINS.into(),
        },
    );

    // 5. CombatArea effective_combat_area_requirements (unlock + display)
    catalog.combat_areas.insert(
        "MelvorBase:AreaA".into(),
        CombatArea {
            id: "MelvorBase:AreaA".into(),
            display_name: "Area A".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec![],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![level_req(ATTACK, 30)],
            display_requirements: vec![level_req(ATTACK, 55)],
        },
    );

    // 6. Dungeon effective_dungeon_requirements (unlock + display)
    catalog.dungeons.insert(
        "MelvorBase:DungeonA".into(),
        Dungeon {
            id: "MelvorBase:DungeonA".into(),
            display_name: "Dungeon A".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![level_req(DEFENCE, 40)],
            display_requirements: vec![level_req(DEFENCE, 65)],
        },
    );

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let profile = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let targets = BTreeMap::from([
        (WOODCUTTING.to_string(), 99),
        (PRAYER.to_string(), 99),
        (MAGIC.to_string(), 99),
        (SLAYER.to_string(), 99),
        (ATTACK.to_string(), 99),
        (DEFENCE.to_string(), 99),
    ]);
    let matrix = build_activity_matrix(
        &runner,
        &profile,
        &targets,
        &BTreeSet::new(),
        false,
        true,
        false,
        &SimJobToken::new(),
    )
    .expect("build_activity_matrix succeeds");

    let epoch_starts = |skill_id: &str| -> BTreeSet<u32> {
        matrix
            .skill_epochs
            .get(skill_id)
            .into_iter()
            .flatten()
            .map(|e| e.start_level)
            .collect()
    };

    assert!(
        epoch_starts(WOODCUTTING).contains(&50),
        "parent category Woodcutting Lv 50 breakpoint missing: {:?}",
        epoch_starts(WOODCUTTING)
    );
    assert!(
        epoch_starts(PRAYER).contains(&15) && epoch_starts(PRAYER).contains(&35),
        "Prayer (15) & PrayerSlot (35) breakpoints missing: {:?}",
        epoch_starts(PRAYER)
    );
    assert!(
        epoch_starts(MAGIC).contains(&20) && epoch_starts(MAGIC).contains(&45),
        "MagicSpell (20) & SpellBook (45) breakpoints missing: {:?}",
        epoch_starts(MAGIC)
    );
    assert!(
        epoch_starts(SLAYER).contains(&25),
        "SlayerMaster (25) breakpoint missing: {:?}",
        epoch_starts(SLAYER)
    );
    assert!(
        epoch_starts(ATTACK).contains(&30) && epoch_starts(ATTACK).contains(&55),
        "CombatArea unlock (30) & display (55) breakpoints missing: {:?}",
        epoch_starts(ATTACK)
    );
    assert!(
        epoch_starts(DEFENCE).contains(&40) && epoch_starts(DEFENCE).contains(&65),
        "Dungeon unlock (40) & display (65) breakpoints missing: {:?}",
        epoch_starts(DEFENCE)
    );
}

#[test]
fn c3_plan_1_goal_next_payback_preserves_lockpick_and_meteorite_sightings_log() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(THIEVING.into(), basic_skill(THIEVING, "Thieving", false));
    catalog
        .skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    catalog
        .skills
        .insert(HITPOINTS.into(), basic_skill(HITPOINTS, "Hitpoints", true));

    for (slot_id, skill_id, fits_type) in [
        (
            "MelvorBase:ThievingTool",
            THIEVING,
            "MelvorBase:ThievingTool",
        ),
        ("MelvorBase:MiningTool", MINING, "MelvorBase:MiningTool"),
    ] {
        catalog.toolbelt_slots.insert(
            slot_id.into(),
            ToolbeltSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                skill_id: Some(skill_id.into()),
                fits_type: fits_type.into(),
                unlock_requirements: vec![],
            },
        );
    }

    let mut lockpick = basic_item("MelvorBase:Lockpick", "Lockpick", 1);
    lockpick.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:ThievingTool".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ThievingActionPerformed".into(),
            data: json!({
                "Component": { "Entity": THIEVING, "Component": "Action" }
            }),
        }],
    });
    catalog.items.insert(lockpick.id.clone(), lockpick);

    let mut sightings_log = basic_item(
        "MelvorBase:MeteoriteSightingsLog",
        "Meteorite Sightings Log",
        1,
    );
    sightings_log.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningTool".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:MiningAction".into(),
            data: serde_json::Value::Null,
        }],
    });
    catalog
        .items
        .insert(sightings_log.id.clone(), sightings_log);

    catalog.items.insert(
        "MelvorBase:MeteoriteOre".into(),
        basic_item("MelvorBase:MeteoriteOre", "Meteorite Ore", 10),
    );
    catalog.thieving_locations.insert(
        "MelvorBase:Vault".into(),
        ThievingLocation {
            id: "MelvorBase:Vault".into(),
            display_name: "Vault".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Lockpick is ONLY in `access_requirements`, NOT `requirements`!
    catalog.thieving_recipes.insert(
        "MelvorBase:LockedChest".into(),
        ThievingRecipe {
            id: "MelvorBase:LockedChest".into(),
            display_name: "Locked Chest".into(),
            icon: String::new(),
            category: "MelvorBase:Vault".into(),
            recipe_type: Some("MelvorBase:Chest".into()),
            base_experience: 120.0,
            base_interval: 3000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: THIEVING.into(),
                    item_id: "MelvorBase:Lockpick".into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );
    // MeteoriteSightingsLog is in `MiningRecipe.requirements`!
    catalog.mining_recipes.insert(
        "MelvorBase:MeteoriteVein".into(),
        MiningRecipe {
            id: "MelvorBase:MeteoriteVein".into(),
            display_name: "Meteorite Vein".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 120.0,
            base_interval: 3000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:MeteoriteOre".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: MINING.into(),
                    item_id: "MelvorBase:MeteoriteSightingsLog".into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );

    // Cheap paid shop upgrade that speeds up BOTH Thieving and Mining by 50%!
    catalog.shop_purchases.insert(
        "MelvorBase:GuildAccelerator".into(),
        ShopPurchase {
            id: "MelvorBase:GuildAccelerator".into(),
            display_name: "Guild Accelerator".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        interval_mod("MelvorBase:ThievingAction", THIEVING, -0.5),
                        interval_mod("MelvorBase:MiningAction", MINING, -0.5),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(THIEVING, 95, standard_xp_for_level(95));
    profile.set_skill_progress(MINING, 95, standard_xp_for_level(95));
    profile.set_skill_progress(HITPOINTS, 99, standard_xp_for_level(99));
    profile.owned_pool.set_currency(GOLD, 10_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Lockpick", 50_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:MeteoriteSightingsLog", 50_000);

    let mut thiev_lo = SkillLoadout::default();
    thiev_lo.toolbelt.insert(
        "MelvorBase:ThievingTool".into(),
        "MelvorBase:Lockpick".into(),
    );
    thiev_lo.extra_consumables.insert(
        "MelvorBase:ThievingTool".into(),
        ConsumableSlotConfig::new("MelvorBase:Lockpick", DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(THIEVING.into(), thiev_lo);

    let mut mining_lo = SkillLoadout::default();
    mining_lo.toolbelt.insert(
        "MelvorBase:MiningTool".into(),
        "MelvorBase:MeteoriteSightingsLog".into(),
    );
    mining_lo.extra_consumables.insert(
        "MelvorBase:MiningTool".into(),
        ConsumableSlotConfig::new("MelvorBase:MeteoriteSightingsLog", DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(MINING.into(), mining_lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Next {},
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("Goal::Next succeeds");

    let advice = report.next.expect("NextAdvice present");
    let payback = advice.upgrade.expect(
        "Payback must value GuildAccelerator across Lockpick Thieving + SightingsLog Mining",
    );
    assert!(
        payback.saved_hours > 0.0,
        "expected positive payback saved_hours, got {payback:?}"
    );
    assert!(
        payback.affected_skills.iter().any(|s| s == THIEVING),
        "Lockpick (ThievingRecipe.access_requirements) must be preserved so Thieving stays in payback.affected_skills: {payback:?}"
    );
    assert!(
        payback.affected_skills.iter().any(|s| s == MINING),
        "MeteoriteSightingsLog (MiningRecipe.requirements) must be preserved so Mining stays in payback.affected_skills: {payback:?}"
    );
}

#[test]
fn c3_guide_2_max_upgrades_zero_blocks_paid_shop_and_unowned_gear_but_allows_owned_equip() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    catalog.equipment_slots.insert(
        "MelvorBase:RingSlot1".into(),
        EquipmentSlot {
            id: "MelvorBase:RingSlot1".into(),
            display_name: "Ring Slot 1".into(),
            fits_type: "MelvorBase:Ring".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        "MelvorBase:Coal".into(),
        basic_item("MelvorBase:Coal", "Coal", 10),
    );
    catalog.mining_recipes.insert(
        "MelvorBase:Coal".into(),
        MiningRecipe {
            id: "MelvorBase:Coal".into(),
            display_name: "Coal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 3000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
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

    // Zero-cost owned ring in bank (unequipped): -25% Mining interval.
    let mut owned_ring = basic_item("MelvorBase:OwnedMiningRing", "Owned Mining Ring", 10);
    owned_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![interval_mod("MelvorBase:MiningAction", MINING, -0.25)],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    catalog.items.insert(owned_ring.id.clone(), owned_ring);

    // Paid unowned ring sold in shop (better: -50% interval, costs 50 GP, direct_setup_hours = 0.0).
    let mut shop_ring = basic_item("MelvorBase:PaidShopRing", "Paid Shop Ring", 10);
    shop_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![interval_mod("MelvorBase:MiningAction", MINING, -0.50)],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    catalog.items.insert(shop_ring.id.clone(), shop_ring);
    catalog.shop_purchases.insert(
        "MelvorBase:BuyPaidShopRing".into(),
        ShopPurchase {
            id: "MelvorBase:BuyPaidShopRing".into(),
            display_name: "Buy Paid Shop Ring".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:PaidShopRing".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 50,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Paid shop passive upgrade (direct_setup_hours = 0.0, currency_costs = 100 GP, -40% interval).
    catalog.shop_purchases.insert(
        "MelvorBase:PaidMiningCharm".into(),
        ShopPurchase {
            id: "MelvorBase:PaidMiningCharm".into(),
            display_name: "Paid Mining Charm".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![interval_mod("MelvorBase:MiningAction", MINING, -0.40)],
                    ..Default::default()
                }),
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 100,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_currency(GOLD, 10_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:OwnedMiningRing", 1);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    // Lv 40 (~0.78h base) ensures OwnedMiningRing's 25% interval cut (~0.19h) clears beam's 0.05h gain floor.
    let targets = BTreeMap::from([(MINING.to_string(), 40)]);

    // With max_upgrades == 0: MUST NOT buy PaidMiningCharm or PaidShopRing,
    // while zero-cost OwnedMiningRing remains permitted.
    let report_zero = plan_guide(
        &runner,
        &PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Guide {
                targets: targets.clone(),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("plan_guide(max_upgrades=0) succeeds");
    let fastest_zero = report_zero
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert_eq!(fastest_zero.route.completed, fastest_zero.route.trials);
    for u in &fastest_zero.unlock_summary {
        assert!(
            u.kind != "Shop"
                && !u.label.contains("Paid Mining Charm")
                && !u.label.contains("Paid Shop Ring"),
            "max_upgrades == 0 must not select paid shop/unowned upgrades: {u:?}"
        );
    }
    for ps in &fastest_zero.route.steps {
        assert!(
            !ps.step.label.contains("Paid Mining Charm")
                && !ps.step.label.contains("Paid Shop Ring")
                && !ps.step.currencies_spent.contains_key(GOLD),
            "max_upgrades == 0 must not spend GP on paid upgrades: {:?}",
            ps.step
        );
    }

    // Also verify zero-cost owned gear equip IS still allowed when max_upgrades == 0:
    // the profile owning OwnedMiningRing finishes strictly faster than one without it!
    let mut no_ring_profile = profile.clone();
    no_ring_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:OwnedMiningRing", 0);
    let report_no_ring = plan_guide(
        &runner,
        &PlannerRequest {
            profile: no_ring_profile,
            goal: Goal::Guide {
                targets: targets.clone(),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("plan_guide(max_upgrades=0, no ring) succeeds");
    let fastest_no_ring = report_no_ring
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert!(
        fastest_zero.total_hours < fastest_no_ring.total_hours - 1e-4,
        "max_upgrades == 0 must still allow zero-cost owned gear equip (with_ring={:.4}h vs no_ring={:.4}h)",
        fastest_zero.total_hours,
        fastest_no_ring.total_hours
    );

    // Sanity check (non-vacuous): with max_upgrades == 2, PaidMiningCharm IS chosen!
    let report_paid = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets,
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 2,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("plan_guide(max_upgrades=2) succeeds");
    let fastest_paid = report_paid
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert!(
        fastest_paid
            .unlock_summary
            .iter()
            .any(|u| u.label.contains("Paid Mining Charm") || u.label.contains("Paid Shop Ring")),
        "Fixture precondition: max_upgrades=2 must pick paid upgrades: {:?}",
        fastest_paid.unlock_summary
    );
}

#[test]
fn c3_guide_3_stage3_preserves_ranged_and_magic_loadouts_for_slayer_and_hitpoints() {
    let mut catalog = combat_base_catalog();

    // Melee weapon owned in bank (bait that old code would overwrite Ranged/Magic with!)
    let mut sword = basic_item("MelvorBase:BronzeSword", "Bronze Sword", 5);
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".into(), 2400.0),
                ("MelvorBase:StabAttackBonus".into(), 20.0),
                ("MelvorBase:MeleeStrengthBonus".into(), 20.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Melee".into(), 10.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:Normal".into(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: vec![],
    });
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Sword".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Neutral".into()],
        required_ammo_type: None,
    });
    catalog.items.insert(sword.id.clone(), sword);

    // Ranged bow + arrows
    let mut bow = basic_item("MelvorBase:Shortbow", "Shortbow", 10);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".into(), 2000.0),
                ("MelvorBase:AccurateAttackBonus".into(), 30.0),
                ("MelvorBase:RangedStrengthBonus".into(), 30.0),
            ]),
            power_ratings: BTreeMap::from([(RANGED.into(), 20.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:Normal".into(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: vec![],
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Neutral".into()],
        required_ammo_type: Some("MelvorBase:Arrow".into()),
    });
    catalog.items.insert(bow.id.clone(), bow);

    let mut arrow = basic_item("MelvorBase:IronArrow", "Iron Arrow", 2);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".into(),
        occupies_slots: vec!["MelvorBase:Ammo".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:RangedStrengthBonus".into(), 10.0)]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Arrow".into()),
        consumes_on: vec![],
    });
    catalog.items.insert(arrow.id.clone(), arrow);

    // Magic staff + Air Rune + Wind Strike spell
    let mut staff = basic_item("MelvorBase:AirStaff", "Air Staff", 10);
    staff.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".into(), 2000.0),
                ("MelvorBase:OffensiveAttackBonus".into(), 30.0),
            ]),
            power_ratings: BTreeMap::from([(MAGIC.into(), 20.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:Normal".into(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: vec![],
    });
    staff.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Staff".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Air".into()],
        required_ammo_type: None,
    });
    catalog.items.insert(staff.id.clone(), staff);
    catalog.items.insert(
        "MelvorBase:AirRune".into(),
        basic_item("MelvorBase:AirRune", "Air Rune", 1),
    );
    catalog.spell_books.insert(
        "MelvorBase:Standard".into(),
        SpellBook {
            id: "MelvorBase:Standard".into(),
            display_name: "Standard".into(),
            icon: String::new(),
            requirements: vec![],
        },
    );
    catalog.magic_spells.insert(
        "MelvorBase:WindStrike".into(),
        MagicSpell {
            id: "MelvorBase:WindStrike".into(),
            display_name: "Wind Strike".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:SpellMaxHit".into(), 35.0)]),
                power_ratings: BTreeMap::new(),
                protection_ratings: BTreeMap::new(),
            },
            rune_costs: vec![ItemQty {
                item_id: "MelvorBase:AirRune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );

    let mut food = basic_item("MelvorBase:CookedFish", "Cooked Fish", 5);
    food.capabilities.food = Some(FoodCapability {
        base_healing: 250,
        bonuses: None,
        bonuses_component: None,
    });
    catalog.items.insert(food.id.clone(), food);

    catalog.enemies.insert(
        "MelvorBase:Goblin".into(),
        Enemy {
            id: "MelvorBase:Goblin".into(),
            display_name: "Goblin".into(),
            icon: String::new(),
            levels: BTreeMap::from([
                (HITPOINTS.into(), 5),
                (ATTACK.into(), 1),
                (STRENGTH.into(), 1),
                (DEFENCE.into(), 1),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 3000.0)]),
                power_ratings: BTreeMap::new(),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:Neutral".into()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:Normal".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:GoblinVillage".into(),
        CombatArea {
            id: "MelvorBase:GoblinVillage".into(),
            display_name: "Goblin Village".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:Goblin".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:EasySlayer".into(),
        SlayerMaster {
            id: "MelvorBase:EasySlayer".into(),
            display_name: "Easy Slayer".into(),
            icon: String::new(),
            areas: vec!["MelvorBase:GoblinVillage".into()],
            unlock_requirements: vec![],
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: SLAYER_COINS.into(),
                quantity: 100,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: SLAYER_COINS.into(),
                quantity: 100,
            },
            reward_currency: SLAYER_COINS.into(),
        },
    );
    catalog.shop_purchases.insert(
        "MelvorBase:AutoEat".into(),
        ShopPurchase {
            id: "MelvorBase:AutoEat".into(),
            display_name: "Auto Eat".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatFood".into(),
                            name: "FlatAutoEatThreshold".into(),
                        },
                        value: 0.25,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let catalog = Arc::new(catalog);

    // Case 1: Ranged loadout equipped (even with BronzeSword owned in bank) -> Slayer + Hitpoints
    // must train with Ranged and gain zero Attack XP!
    let mut ranged_profile = PlayerProfile::default();
    ranged_profile
        .shop_purchases
        .insert("MelvorBase:AutoEat".into(), 1);
    ranged_profile.set_skill_progress(HITPOINTS, 20, standard_xp_for_level(20));
    ranged_profile.set_skill_progress(RANGED, 20, standard_xp_for_level(20));
    ranged_profile.set_skill_progress(ATTACK, 1, standard_xp_for_level(1));
    ranged_profile.set_skill_progress(STRENGTH, 1, standard_xp_for_level(1));
    ranged_profile.set_skill_progress(DEFENCE, 1, standard_xp_for_level(1));
    ranged_profile.set_skill_progress(SLAYER, 1, standard_xp_for_level(1));
    ranged_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BronzeSword", 1);
    ranged_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Shortbow", 1);
    ranged_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:IronArrow", 20_000);
    ranged_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CookedFish", 5_000);
    let mut ranged_lo = SkillLoadout::default();
    ranged_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Shortbow".into());
    ranged_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:IronArrow".into());
    ranged_lo.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:IronArrow",
        DepletionMode::Deplete,
    ));
    ranged_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:CookedFish",
        DepletionMode::Deplete,
    ));
    ranged_lo.attack_stance = Some("MelvorBase:Accurate".into());
    ranged_profile
        .skill_loadouts
        .insert(COMBAT.into(), ranged_lo);

    let runner_r = SimRunner::new(Arc::clone(&catalog), ranged_profile.clone());
    let report_r = plan_guide(
        &runner_r,
        &PlannerRequest {
            profile: ranged_profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(SLAYER.to_string(), 2), (HITPOINTS.to_string(), 21)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("Ranged Slayer/HP guide succeeds");
    let fastest_r = report_r
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert_eq!(fastest_r.route.completed, fastest_r.route.trials);
    let ranged_xp: f64 = fastest_r
        .route
        .steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(RANGED).copied().unwrap_or(0.0))
        .sum();
    let attack_xp_r: f64 = fastest_r
        .route
        .steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(ATTACK).copied().unwrap_or(0.0))
        .sum();
    assert!(
        ranged_xp > 0.0 && attack_xp_r == 0.0,
        "Ranged loadout must be preserved during Slayer/Hitpoints (ranged_xp={ranged_xp}, attack_xp={attack_xp_r})"
    );

    // Case 2: Magic loadout equipped (even with BronzeSword owned in bank) -> Slayer + Hitpoints
    // must train with Magic + Wind Strike and gain zero Attack XP!
    let mut magic_profile = PlayerProfile::default();
    magic_profile
        .shop_purchases
        .insert("MelvorBase:AutoEat".into(), 1);
    magic_profile.set_skill_progress(HITPOINTS, 20, standard_xp_for_level(20));
    magic_profile.set_skill_progress(MAGIC, 20, standard_xp_for_level(20));
    magic_profile.set_skill_progress(ATTACK, 1, standard_xp_for_level(1));
    magic_profile.set_skill_progress(STRENGTH, 1, standard_xp_for_level(1));
    magic_profile.set_skill_progress(DEFENCE, 1, standard_xp_for_level(1));
    magic_profile.set_skill_progress(SLAYER, 1, standard_xp_for_level(1));
    magic_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BronzeSword", 1);
    magic_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:AirStaff", 1);
    magic_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:AirRune", 20_000);
    magic_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CookedFish", 5_000);
    let mut magic_lo = SkillLoadout::default();
    magic_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:AirStaff".into());
    magic_lo.magic_spell = Some("MelvorBase:WindStrike".into());
    magic_lo.rune_depletion_mode = DepletionMode::Deplete;
    magic_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:CookedFish",
        DepletionMode::Deplete,
    ));
    magic_lo.attack_stance = Some("MelvorBase:Offensive".into());
    magic_profile.skill_loadouts.insert(COMBAT.into(), magic_lo);

    let runner_m = SimRunner::new(Arc::clone(&catalog), magic_profile.clone());
    let report_m = plan_guide(
        &runner_m,
        &PlannerRequest {
            profile: magic_profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(SLAYER.to_string(), 2), (HITPOINTS.to_string(), 21)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("Magic Slayer/HP guide succeeds");
    let fastest_m = report_m
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert_eq!(fastest_m.route.completed, fastest_m.route.trials);
    let magic_xp: f64 = fastest_m
        .route
        .steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(MAGIC).copied().unwrap_or(0.0))
        .sum();
    let attack_xp_m: f64 = fastest_m
        .route
        .steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(ATTACK).copied().unwrap_or(0.0))
        .sum();
    assert!(
        magic_xp > 0.0 && attack_xp_m == 0.0,
        "Magic loadout must be preserved during Slayer/Hitpoints (magic_xp={magic_xp}, attack_xp={attack_xp_m})"
    );

    // Case 3 (R1-B-P1-1): Prayer training with 0 starting Prayer Points triggers `ensure_prayer_points`
    // bone farming; the Ranged loadout MUST be preserved (zero Attack XP despite owned BronzeSword).
    let mut prayer_cat = (*catalog).clone();
    let mut bones = basic_item("MelvorBase:Bones", "Bones", 1);
    bones.capabilities.bury = Some(BuryCapability {
        currency_gain: CurrencyQty {
            currency_id: PRAYER_POINTS.into(),
            quantity: 5,
        },
    });
    prayer_cat.items.insert(bones.id.clone(), bones);
    prayer_cat
        .enemies
        .get_mut("MelvorBase:Goblin")
        .unwrap()
        .drops
        .fixed_items
        .push(ItemRange {
            item_id: "MelvorBase:Bones".into(),
            min_quantity: 1,
            max_quantity: 1,
        });
    prayer_cat.prayer_slots.insert(
        "MelvorBase:CombatSlot1".into(),
        PrayerSlot {
            id: "MelvorBase:CombatSlot1".into(),
            fits_type: "MelvorBase:CombatPrayer".into(),
            unlock_requirements: vec![],
        },
    );
    prayer_cat.prayers.insert(
        "MelvorBase:BasicPrayer".into(),
        Prayer {
            id: "MelvorBase:BasicPrayer".into(),
            display_name: "Basic Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: PRAYER_POINTS.into(),
                quantity: 1,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );
    // Leave `MelvorBase:Bones` / `PRAYER_POINTS` out of `prayer_cat.acquisition_index` so
    // `ensure_prayer_points` Steps 2–3 (`try_apply_cached_chain_tx`) cannot supply points and
    // `plan_guide` deterministically exercises Step 4 (`bone_farm:` direct combat bone farming).
    let mut prayer_profile = PlayerProfile::default();
    prayer_profile
        .shop_purchases
        .insert("MelvorBase:AutoEat".into(), 1);
    prayer_profile.set_skill_progress(HITPOINTS, 20, standard_xp_for_level(20));
    prayer_profile.set_skill_progress(RANGED, 20, standard_xp_for_level(20));
    prayer_profile.set_skill_progress(PRAYER, 1, standard_xp_for_level(1));
    prayer_profile.set_skill_progress(ATTACK, 1, standard_xp_for_level(1));
    prayer_profile.set_skill_progress(STRENGTH, 1, standard_xp_for_level(1));
    prayer_profile.set_skill_progress(DEFENCE, 1, standard_xp_for_level(1));
    prayer_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BronzeSword", 1);
    prayer_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Shortbow", 1);
    prayer_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:IronArrow", 50_000);
    prayer_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CookedFish", 10_000);
    let mut prayer_lo = SkillLoadout::default();
    prayer_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:Shortbow".into());
    prayer_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:IronArrow".into());
    prayer_lo.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:IronArrow",
        DepletionMode::Deplete,
    ));
    prayer_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:CookedFish",
        DepletionMode::Deplete,
    ));
    prayer_lo.attack_stance = Some("MelvorBase:Accurate".into());
    prayer_profile
        .skill_loadouts
        .insert(COMBAT.into(), prayer_lo);

    let runner_p = SimRunner::new(Arc::new(prayer_cat), prayer_profile.clone());
    let report_p = plan_guide(
        &runner_p,
        &PlannerRequest {
            profile: prayer_profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(PRAYER.to_string(), 2)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("Prayer bone-farming Ranged guide succeeds");
    let fastest_p = report_p
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert_eq!(fastest_p.route.completed, fastest_p.route.trials);
    let bone_farm_steps: Vec<_> = fastest_p
        .route
        .steps
        .iter()
        .filter(|s| s.step.activity_id.starts_with("bone_farm:"))
        .collect();
    assert!(
        !bone_farm_steps.is_empty(),
        "R2-B-P2-1: Case 3 must execute ensure_prayer_points Step 4 (`bone_farm:`): {:?}",
        fastest_p
            .route
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, &s.step.label))
            .collect::<Vec<_>>()
    );
    let bone_farm_ranged_xp: f64 = bone_farm_steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(RANGED).copied().unwrap_or(0.0))
        .sum();
    let bone_farm_attack_xp: f64 = bone_farm_steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(ATTACK).copied().unwrap_or(0.0))
        .sum();
    assert!(
        bone_farm_ranged_xp > 0.0 && bone_farm_attack_xp == 0.0,
        "R1-B-P1-1: ensure_prayer_points Step 4 bone_farm must preserve Ranged loadout (ranged_xp={bone_farm_ranged_xp}, attack_xp={bone_farm_attack_xp})"
    );
    let ranged_xp_p: f64 = fastest_p
        .route
        .steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(RANGED).copied().unwrap_or(0.0))
        .sum();
    let attack_xp_p: f64 = fastest_p
        .route
        .steps
        .iter()
        .map(|s| s.step.xp_by_skill.get(ATTACK).copied().unwrap_or(0.0))
        .sum();
    assert!(
        ranged_xp_p > 0.0 && attack_xp_p == 0.0,
        "R1-B-P1-1: ensure_prayer_points bone farming must preserve Ranged loadout (ranged_xp={ranged_xp_p}, attack_xp={attack_xp_p})"
    );
}

#[test]
fn c3_plan_2_run_mastery_on_ledger_does_not_double_award_already_unlocked_rank_rewards() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    for id in [
        "MelvorBase:Coal",
        "MelvorBase:Rank1Trophy",
        "MelvorBase:Rank2Trophy",
    ] {
        catalog.items.insert(id.into(), basic_item(id, id, 10));
    }
    catalog.mining_recipes.insert(
        "MelvorBase:Coal".into(),
        MiningRecipe {
            id: "MelvorBase:Coal".into(),
            display_name: "Coal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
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
    catalog.mastery_guild_categories.insert(
        "MelvorBase:Novice".into(),
        MasteryGuildCategory {
            id: "MelvorBase:Novice".into(),
            display_name: "Novice".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (task_id, qty) in [("MelvorBase:MineTask1", 5), ("MelvorBase:MineTask2", 10)] {
        catalog.mastery_guild_tasks.insert(
            task_id.into(),
            MasteryGuildTask {
                id: task_id.into(),
                skill_id: Some(MINING.into()),
                category: "MelvorBase:Novice".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:MiningMineRock",
                    "Data": { "Recipe": "MelvorBase:Coal", "MaxProgress": qty }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:MiningRank1".into(),
        MasteryGuildRank {
            id: "MelvorBase:MiningRank1".into(),
            skill_id: Some(MINING.into()),
            display_name: "Apprentice".into(),
            point_percent_required: 0.5,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:MiningRank2".into(),
        MasteryGuildRank {
            id: "MelvorBase:MiningRank2".into(),
            skill_id: Some(MINING.into()),
            display_name: "Journeyman".into(),
            point_percent_required: 1.0,
        },
    );
    catalog.mastery_guild_bonuses.insert(
        "MelvorBase:MiningBonus1".into(),
        MasteryGuildBonus {
            id: "MelvorBase:MiningBonus1".into(),
            skill_id: Some(MINING.into()),
            display_name: "Rank 1 Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: MINING.into(),
                    rank_id: "MelvorBase:MiningRank1".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Rank1Trophy".into(),
                    quantity: 5,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1_000,
                }],
                bonuses: None,
            },
        },
    );
    catalog.mastery_guild_bonuses.insert(
        "MelvorBase:MiningBonus2".into(),
        MasteryGuildBonus {
            id: "MelvorBase:MiningBonus2".into(),
            skill_id: Some(MINING.into()),
            display_name: "Rank 2 Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: MINING.into(),
                    rank_id: "MelvorBase:MiningRank2".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Rank2Trophy".into(),
                    quantity: 3,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 500,
                }],
                bonuses: None,
            },
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    // Legacy profile: Rank1 ALREADY unlocked in `mastery_guild_ranks`, `mastery_guild_bonuses` EMPTY,
    // both tasks already completed so points already satisfy Rank2 (`points_needed == 0`).
    let mut profile = PlayerProfile::default();
    profile.unlock_mastery_guild_rank(MINING, "MelvorBase:MiningRank1");
    assert!(profile.mastery_guild_bonuses.is_empty());
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Rank1Trophy", 5);
    profile.owned_pool.set_currency(GOLD, 1_000);
    for (task_id, prog) in [
        ("MelvorBase:MineTask1", 5.0),
        ("MelvorBase:MineTask2", 10.0),
    ] {
        profile
            .mastery_guild_task_progress
            .entry(MINING.into())
            .or_default()
            .insert(
                task_id.into(),
                MasteryTaskProgress {
                    progress: prog,
                    completed: true,
                    trigger_met: true,
                },
            );
    }

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
    let out = run_mastery_on_ledger(
        &runner,
        &profile,
        &ledger,
        MINING,
        "MelvorBase:MiningRank2",
        &BTreeSet::new(),
        &SimJobToken::new(),
    )
    .expect("run_mastery_on_ledger succeeds");

    assert!(
        out.profile
            .has_mastery_guild_rank(MINING, "MelvorBase:MiningRank2")
    );
    assert_eq!(
        out.profile
            .owned_pool
            .bank_quantity("MelvorBase:Rank1Trophy"),
        5,
        "Rank 1 already-unlocked one-time item reward must NOT be double-awarded"
    );
    assert_eq!(
        out.profile
            .owned_pool
            .bank_quantity("MelvorBase:Rank2Trophy"),
        3,
        "Rank 2 newly unlocked item reward MUST be awarded once"
    );
    assert_eq!(
        out.profile.owned_pool.currency(GOLD),
        1_500,
        "Only Rank 2 GP (+500) should be awarded; Rank 1 GP (+1000) must NOT be double-awarded"
    );
    assert!(
        out.profile
            .mastery_guild_bonuses
            .contains("MelvorBase:MiningBonus1")
            && out
                .profile
                .mastery_guild_bonuses
                .contains("MelvorBase:MiningBonus2"),
        "Both bonus IDs should be recorded on the profile"
    );
}

#[test]
fn c3_quest_1_action_gain_item_respects_component_entity_skill_filter() {
    let mut catalog = combat_base_catalog();
    catalog
        .skills
        .insert(FISHING.into(), basic_skill(FISHING, "Fishing", false));
    catalog.items.insert(
        "MelvorBase:RawShrimp".into(),
        basic_item("MelvorBase:RawShrimp", "Raw Shrimp", 5),
    );
    catalog.items.insert(
        "MelvorBase:GoldenPearl".into(),
        basic_item("MelvorBase:GoldenPearl", "Golden Pearl", 50),
    );

    // Unlocked Pass-1 Combat enemy dropping BOTH RawShrimp and GoldenPearl as fixed drops!
    catalog.enemies.insert(
        "MelvorBase:ShrimpCrab".into(),
        Enemy {
            id: "MelvorBase:ShrimpCrab".into(),
            display_name: "Shrimp Crab".into(),
            icon: String::new(),
            levels: BTreeMap::from([
                (HITPOINTS.into(), 5),
                (ATTACK.into(), 1),
                (STRENGTH.into(), 1),
                (DEFENCE.into(), 1),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 3000.0)]),
                power_ratings: BTreeMap::new(),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:Neutral".into()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool {
                fixed_items: vec![
                    ItemRange {
                        item_id: "MelvorBase:RawShrimp".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    },
                    ItemRange {
                        item_id: "MelvorBase:GoldenPearl".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    },
                ],
                item_tables: vec![],
                fixed_currencies: vec![],
            },
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:Normal".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:Beach".into(),
        CombatArea {
            id: "MelvorBase:Beach".into(),
            display_name: "Beach".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:ShrimpCrab".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Fishing spot locked behind Fishing Lv 20, producing RawShrimp (Pass 1) and GoldenPearl (Pass 2 special)!
    catalog.fishing_locations.insert(
        "MelvorBase:ShallowShore".into(),
        FishingLocation {
            id: "MelvorBase:ShallowShore".into(),
            display_name: "Shallow Shore".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
            priority_requirements: vec![],
        },
    );
    catalog.fishing_recipes.insert(
        "MelvorBase:ShrimpSpot".into(),
        FishingRecipe {
            id: "MelvorBase:ShrimpSpot".into(),
            display_name: "Shrimp Spot".into(),
            icon: String::new(),
            location: "MelvorBase:ShallowShore".into(),
            subcategory: None,
            base_experience: 15.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "MelvorBase:RawShrimp".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            special_products: vec![ChanceItemQty {
                item_id: "MelvorBase:GoldenPearl".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![level_req(FISHING, 20)],
            display_requirements: vec![],
        },
    );

    catalog.quests.insert(
        "MelvorBase:FishingQuest".into(),
        Quest {
            id: "MelvorBase:FishingQuest".into(),
            display_name: "Fishing Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                tasks: vec![QuestStepTask {
                    goals: vec![
                        json!({
                            "Type": "MelvorBase:ActionGainItem",
                            "Data": {
                                "Component": { "Entity": FISHING, "Component": "Action" },
                                "Item": "MelvorBase:RawShrimp",
                                "MaxProgress": 5
                            }
                        }),
                        json!({
                            "Type": "MelvorBase:ActionGainItem",
                            "Data": {
                                "Component": { "Entity": FISHING, "Component": "Action" },
                                "Item": "MelvorBase:GoldenPearl",
                                "MaxProgress": 2
                            }
                        }),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    // Subcase A: Fishing Lv 1 (Fishing locked, Combat unlocked) -> MUST NOT recommend Combat!
    let mut locked_profile = PlayerProfile::default();
    locked_profile.set_skill_progress(FISHING, 1, standard_xp_for_level(1));
    locked_profile.set_skill_progress(HITPOINTS, 20, standard_xp_for_level(20));
    locked_profile.set_skill_progress(ATTACK, 20, standard_xp_for_level(20));
    locked_profile.set_skill_progress(STRENGTH, 20, standard_xp_for_level(20));
    let locked_report = plan_quest_progression(
        &catalog,
        &QuestProgressionRequest {
            profile: locked_profile.clone(),
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("locked quest progression succeeds");
    let locked_q = &locked_report.quests[0];
    assert!(
        !locked_q.ready_to_start,
        "Fishing-only ActionGainItem must not be ready when Fishing is locked: {locked_q:?}"
    );
    for obj in &locked_q.steps[0].objectives {
        assert!(
            !matches!(obj.calculator_target, Some(ChainTarget::Combat(_))),
            "Must never recommend a Combat dropper for MelvorBase:Fishing ActionGainItem: {obj:?}"
        );
        assert!(
            obj.detail.contains("ETA unavailable"),
            "Locked Fishing objective must report unavailable ETA: {obj:?}"
        );
    }

    // Subcase B: Fishing Lv 20 (both Fishing and Combat unlocked; GoldenPearl is Combat Pass-1 vs Fishing Pass-2)
    // -> BOTH objectives MUST resolve to Fishing!
    let mut unlocked_profile = locked_profile.clone();
    unlocked_profile.set_skill_progress(FISHING, 20, standard_xp_for_level(20));
    let unlocked_report = plan_quest_progression(
        &catalog,
        &QuestProgressionRequest {
            profile: unlocked_profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("unlocked quest progression succeeds");
    let unlocked_q = &unlocked_report.quests[0];
    assert!(
        unlocked_q.ready_to_start && unlocked_q.execution_hours > 0.0,
        "Unlocked Fishing quest must be ready with positive ETA: {unlocked_q:?}"
    );
    for obj in &unlocked_q.steps[0].objectives {
        assert!(
            matches!(
                obj.calculator_target,
                Some(ChainTarget::SkillAction(SkillActionTarget::Fishing { .. }))
            ),
            "Expected Fishing target for MelvorBase:Fishing ActionGainItem, got {:?}",
            obj.calculator_target
        );
    }

    // Subcase C (R1-B-P2-5): wildcard/sentinel Component.Entity ("MelvorBase:Bank" /
    // "Placeholder:Placeholder") must be treated as unconstrained (None) rather than failing skill filter.
    let mut wildcard_cat = catalog;
    wildcard_cat
        .quests
        .get_mut("MelvorBase:FishingQuest")
        .unwrap()
        .steps[0]
        .tasks[0]
        .goals = vec![
        json!({
            "Type": "MelvorBase:ActionGainItem",
            "Data": {
                "Component": { "Entity": "MelvorBase:Bank", "Component": "Action" },
                "Item": "MelvorBase:GoldenPearl",
                "MaxProgress": 2
            }
        }),
        json!({
            "Type": "MelvorBase:ActionGainItem",
            "Data": {
                "Component": { "Entity": "Placeholder:Placeholder", "Component": "Action" },
                "Item": "MelvorBase:RawShrimp",
                "MaxProgress": 5
            }
        }),
    ];
    let wildcard_report = plan_quest_progression(
        &wildcard_cat,
        &QuestProgressionRequest {
            profile: locked_profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("wildcard quest progression succeeds");
    let wildcard_q = &wildcard_report.quests[0];
    assert!(
        matches!(
            wildcard_q.steps[0].objectives[0].calculator_target,
            Some(ChainTarget::Combat(_))
        ),
        "R1-B-P2-5: wildcard MelvorBase:Bank must allow unlocked Combat source: {:?}",
        wildcard_q.steps[0].objectives[0]
    );
    assert!(
        matches!(
            wildcard_q.steps[0].objectives[1].calculator_target,
            Some(ChainTarget::Combat(_))
        ),
        "R1-B-P2-5: wildcard Placeholder:Placeholder must allow unlocked Combat source: {:?}",
        wildcard_q.steps[0].objectives[1]
    );
}
