use std::collections::BTreeMap;

use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::{
    Attack, AttackChance, AttackStance, CombatArea, CombatStatsBlock, ComponentModifier,
    ComponentRef, CurrencyQty, DropPool, Dungeon, DungeonWave, DungeonWaveEnemy, Enemy,
    EquipmentCapability, EquipmentSlot, FoodCapability, GameCatalog, Imbuement, Item,
    ItemCapabilities, ItemQty, MagicSpell, ModifierBundle, Prayer, PrayerSlot, SlayerMaster,
    StatKey, ToolbeltCapability, TypedData, WeaponCapability, WeaponType,
};
use mi2_sim::combat::cache::MicroBracketCache;
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, CombatTrialOutcome,
    SlayerStopCondition, SlayerTaskOutcome, build_encounter_summary, simulate_combat_trial,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
};
use mi2_sim::stats::TICKS_PER_SECOND;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const PRAYER_POINTS: &str = "MelvorBase:PrayerPoints";
const SLOT_1: &str = "MelvorBase:CombatSlot1";
const SLOT_2: &str = "MelvorBase:CombatSlot2";
const PRAYER_KIND: &str = "MelvorBase:CombatPrayer";

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: Option<serde_json::Value>,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.into(),
            name: name.into(),
        },
        value,
        local_context,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn fixed_attack(id: &str, dmg: i64) -> Attack {
    Attack {
        id: id.into(),
        display_name: id.into(),
        damage_type: Some("MelvorBase:Normal".into()),
        hits: vec![json!({
            "Count": 1,
            "Interval": 1,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": dmg } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    }
}

fn base_item(id: &str, caps: ItemCapabilities) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GP".into(),
            quantity: 1,
        },
        capabilities: caps,
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn base_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();

    for (id, style, acc, eva) in [
        (
            "MelvorBase:Stab",
            "MelvorBase:Melee",
            "MelvorBase:StabAttackBonus",
            "MelvorBase:StabDefenceBonus",
        ),
        (
            "MelvorBase:Accurate",
            "MelvorBase:Ranged",
            "MelvorBase:AccurateAttackBonus",
            "MelvorBase:RangedDefenceBonus",
        ),
        (
            "MelvorBase:Cast",
            "MelvorBase:Magic",
            "MelvorBase:MagicAttackBonus",
            "MelvorBase:MagicDefenceBonus",
        ),
    ] {
        c.attack_stances.insert(
            id.into(),
            AttackStance {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                combat_style: style.into(),
                accuracy_stat: acc.into(),
                evasion_stat: eva.into(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
    }

    for (id, stances) in [
        ("test:BowType", vec!["MelvorBase:Accurate".into()]),
        ("test:ThrownType", vec!["MelvorBase:Accurate".into()]),
        ("test:StaffType", vec!["MelvorBase:Cast".into()]),
        ("test:SwordType", vec!["MelvorBase:Stab".into()]),
    ] {
        c.weapon_types.insert(
            id.into(),
            WeaponType {
                id: id.into(),
                display_name: id.into(),
                stances,
            },
        );
    }

    for (slot_id, fits_type) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
    ] {
        c.equipment_slots.insert(
            slot_id.into(),
            EquipmentSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                fits_type: fits_type.into(),
                unlock_requirements: vec![],
            },
        );
    }

    for slot_id in [SLOT_1, SLOT_2] {
        c.prayer_slots.insert(
            slot_id.into(),
            PrayerSlot {
                id: slot_id.into(),
                fits_type: PRAYER_KIND.into(),
                unlock_requirements: vec![],
            },
        );
    }

    // Attacks: player deterministic 100 dmg; enemy slow 1 dmg or customizable
    c.attacks
        .insert("test:Player100".into(), fixed_attack("test:Player100", 100));
    c.attacks
        .insert("test:Enemy10".into(), fixed_attack("test:Enemy10", 10));

    // Bow + Arrows
    let mut bow_stats = CombatStatsBlock::default();
    bow_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    c.items.insert(
        "test:Bow".into(),
        base_item(
            "test:Bow",
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: bow_stats.clone(),
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![AttackChance {
                        attack_id: "test:Player100".into(),
                        chance: 1.0,
                    }],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "test:BowType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Fire".into()],
                    required_ammo_type: Some("MelvorBase:Arrow".into()),
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:Arrow".into(),
        base_item(
            "test:Arrow",
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Ammo".into(),
                    occupies_slots: vec!["MelvorBase:Ammo".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock {
                        stats: BTreeMap::from([("MelvorBase:RangedStrengthBonus".into(), 10.0)]),
                        ..Default::default()
                    },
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

    // Thrown weapon (self-ammo in Weapon slot)
    c.items.insert(
        "test:Knife".into(),
        base_item(
            "test:Knife",
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: bow_stats.clone(),
                    bonuses: None,
                    can_equip_quantity: true,
                    attacks: vec![AttackChance {
                        attack_id: "test:Player100".into(),
                        chance: 1.0,
                    }],
                    ammo_type: Some("MelvorBase:Thrown".into()),
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "test:ThrownType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Neutral".into()],
                    required_ammo_type: Some("MelvorBase:Thrown".into()),
                }),
                ..Default::default()
            },
        ),
    );

    // Fire Staff + Spell + Imbuement sharing test:FireRune
    c.items.insert(
        "test:Staff".into(),
        base_item(
            "test:Staff",
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: bow_stats.clone(),
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "test:StaffType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Fire".into()],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:Sword".into(),
        base_item(
            "test:Sword",
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: bow_stats,
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![AttackChance {
                        attack_id: "test:Player100".into(),
                        chance: 1.0,
                    }],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "test:SwordType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Fire".into()],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:FireRune".into(),
        base_item("test:FireRune", ItemCapabilities::default()),
    );

    c.magic_spells.insert(
        "test:FireBolt".into(),
        MagicSpell {
            id: "test:FireBolt".into(),
            display_name: "Fire Bolt".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Fire".into(),
            stats: CombatStatsBlock::default(),
            attack_override: Some("test:Player100".into()),
            rune_costs: vec![ItemQty {
                item_id: "test:FireRune".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
        },
    );

    c.imbuements.insert(
        "test:FireImb".into(),
        Imbuement {
            id: "test:FireImb".into(),
            display_name: "Fire Imbuement".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "test:FireRune".into(),
                quantity: 3,
            }],
            unlock_requirements: vec![],
            // Self-discount: base 3 -> modified 2
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:MagicSpell",
                    "FlatRuneCost",
                    -1.0,
                    None,
                )],
                ..Default::default()
            }),
        },
    );

    // Consumable potions & equipment triggers
    c.items.insert(
        "test:AttackPotion".into(),
        base_item(
            "test:AttackPotion",
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:Character",
                            "PercentDamageDealt",
                            0.1,
                            Some(json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}})),
                        )],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:CharacterAttacked".into(),
                        data: json!({"Chance": 1.0}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:StartPotion".into(),
        base_item(
            "test:StartPotion",
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:Character",
                            "PercentDamageDealt",
                            0.1,
                            Some(json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}})),
                        )],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:CharacterFightStarted".into(),
                        data: json!({"Chance": 1.0}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:KillPotion".into(),
        base_item(
            "test:KillPotion",
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:Character",
                            "PercentDamageDealt",
                            0.1,
                            Some(json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}})),
                        )],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:EnemyKilled".into(),
                        data: json!({"Chance": 1.0}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:SlayerKillPotion".into(),
        base_item(
            "test:SlayerKillPotion",
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:Experience",
                            "PercentXPGained",
                            0.2,
                            Some(json!({"Component":{"Entity":"MelvorBase:Slayer","Component":"Experience"}})),
                        )],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:EnemyKilled".into(),
                        data: json!({"Chance": 1.0}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:PlainFood".into(),
        base_item(
            "test:PlainFood",
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 40,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );

    // Consuming offhand equipment (e.g. Lit Lantern consuming on CharacterDefended)
    c.items.insert(
        "test:Lantern".into(),
        base_item(
            "test:Lantern",
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Offhand".into(),
                    occupies_slots: vec![],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:Character",
                            "FlatLight",
                            10.0,
                            Some(json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}})),
                        )],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:CharacterDefended".into(),
                        data: json!({"Chance": 1.0}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    // Prayers: offensive cost 6 (with self-discount 9 -> 6), defensive cost 8 (5 while OffPrayer active)
    c.prayers.insert(
        "test:OffPrayer".into(),
        Prayer {
            id: "test:OffPrayer".into(),
            display_name: "Off Prayer".into(),
            icon: String::new(),
            fits_in_slot: PRAYER_KIND.into(),
            cost: CurrencyQty {
                currency_id: PRAYER_POINTS.into(),
                quantity: 9,
            },
            consumes_on: None,
            unlock_requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:Prayer",
                    "FlatPrayerCost",
                    -3.0,
                    Some(json!({"SlotType": PRAYER_KIND, "Prayer": "test:OffPrayer", "Currency": PRAYER_POINTS})),
                )],
                ..Default::default()
            }),
        },
    );
    c.prayers.insert(
        "test:DefPrayer".into(),
        Prayer {
            id: "test:DefPrayer".into(),
            display_name: "Def Prayer".into(),
            icon: String::new(),
            fits_in_slot: PRAYER_KIND.into(),
            cost: CurrencyQty {
                currency_id: PRAYER_POINTS.into(),
                quantity: 8,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:AttackTurnStarted".into(),
                data: json!({"Character": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}}),
            }),
            unlock_requirements: vec![],
            bonuses: None,
        },
    );

    // Enemies: 1-hit (100 HP) and 2-hit (180 HP), slow attacks (300s) so player hits cleanly
    for (id, hp_lvl) in [("test:OneHit", 10), ("test:TwoHit", 18)] {
        let mut stats = CombatStatsBlock::default();
        stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 300_000.0);
        c.enemies.insert(
            id.into(),
            Enemy {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), hp_lvl)]),
                stats,
                damage_type: Some("MelvorBase:Normal".into()),
                element: Some("MelvorBase:Neutral".into()),
                stances: vec![],
                drops: DropPool::default(),
                attacks: vec![AttackChance {
                    attack_id: "test:Enemy10".into(),
                    chance: 1.0,
                }],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
    }

    c
}

fn base_profile(prayer_points: i64, items: &[(&str, u64)]) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 20);
    p.owned_pool.set_currency(PRAYER_POINTS, prayer_points);
    for &(id, qty) in items {
        p.owned_pool.set_bank_quantity(id, qty);
        p.owned_pool.set_consumable_quantity(id, qty);
    }
    p
}

#[test]
fn default_window_does_not_shrink_the_fight_to_win_on_finish_time() {
    use mi2_data::profile::AfkSchedule;
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    const ARROW: &str = "test:Arrow";
    let mut catalog = base_catalog();
    catalog.mining_recipes.insert(
        "MakeArrows".into(),
        mi2_data::MiningRecipe {
            id: "MakeArrows".into(),
            display_name: "Make Arrows".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.,
            base_interval: 1_000.,
            base_product_chance: 1.,
            product: ItemQty {
                item_id: ARROW.into(),
                quantity: 10,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    let mut kit = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        ammo: Some(ConsumableSlotConfig::new(ARROW, DepletionMode::Deplete)),
        ..Default::default()
    };
    kit.equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    kit.equipment.insert("MelvorBase:Ammo".into(), ARROW.into());
    let runner = SimRunner::new(std::sync::Arc::new(catalog), PlayerProfile::default());
    // If even a short fight needs arrows, preparation genuinely lands on
    // the short window. If only the long fight needs them, repricing the
    // short fight removes the prep that moved us there in the first place.
    for (arrows, expected) in [(0, 0.01), (15, 0.08), (200, 0.08)] {
        let mut profile = base_profile(0, &[(ARROW, arrows), ("test:Bow", 1)]);
        profile.afk_schedule = AfkSchedule::Repeating(vec![0.08, 0.01]);
        let req = PlannerRequest {
            profile,
            goal: Goal::Combat {
                target: CombatTarget::Enemy("test:OneHit".into()),
                duration_hours: None,
                loadout_override: Some(Box::new(kit.clone())),
                fighting_slayer_task: false,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            deep: false,
            excluded_skills: Default::default(),
        };
        let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        let route = report
            .fastest
            .unwrap_or_else(|| panic!("{arrows} arrows: {:?}", report.rejected));
        let last = route.steps.last().unwrap();
        assert_eq!(
            last.step.active_hours, expected,
            "{arrows} arrows, {:?}",
            route.warnings
        );
    }
}

#[test]
fn last_payment_on_terminal_kill_does_not_add_extra_unit() {
    let catalog = base_catalog();
    let mut loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        potion: Some(ConsumableSlotConfig::new(
            "test:AttackPotion",
            DepletionMode::Deplete,
        )),
        ammo: Some(ConsumableSlotConfig::new(
            "test:Arrow",
            DepletionMode::Deplete,
        )),
        prayer_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    loadout
        .equipment
        .insert("MelvorBase:Ammo".into(), "test:Arrow".into());
    loadout
        .prayers
        .insert(SLOT_1.into(), "test:OffPrayer".into());

    let stocked = base_profile(
        10_000,
        &[("test:Arrow", 10_000), ("test:AttackPotion", 10_000)],
    );
    let cal = simulate_combat_trial(
        &catalog,
        &stocked,
        &loadout,
        &CombatTarget::Enemy("test:OneHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(cal.stop_reason, CombatStopReason::KillsReached);
    assert_eq!(cal.player_attacks_performed, 1);
    assert_eq!(cal.ammo_consumed, 1);
    assert_eq!(cal.consumables_consumed["test:AttackPotion"], 1);
    assert_eq!(cal.prayer_points_consumed, 6);
    // Exact terminal-payment peaks: per DLL `ActivePrayerSlot.ActivatedConsumesOnBufferStartedHandler`,
    // `Wallet.RemoveQuantity(6)` checks `remaining >= 6` synchronously BEFORE `buffered = true`,
    // so keeping the 6-point prayer active during its terminal hit requires 6 + 6 = 12 points.
    assert_eq!(cal.required_items["test:Arrow"], 1);
    assert_eq!(cal.required_items["test:AttackPotion"], 1);
    assert_eq!(cal.required_prayer_points, 12);

    // Replaying with the exact required stock completes identically with no shortfall.
    let exact = base_profile(12, &[("test:Arrow", 1), ("test:AttackPotion", 1)]);
    let replay = simulate_combat_trial(
        &catalog,
        &exact,
        &loadout,
        &CombatTarget::Enemy("test:OneHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(replay.stop_reason, CombatStopReason::KillsReached);
    assert_eq!(replay.elapsed_ticks, cal.elapsed_ticks);
    assert_eq!(
        replay.total_damage_dealt_to_enemy,
        cal.total_damage_dealt_to_enemy
    );
    assert_eq!(replay.required_items, cal.required_items);
    assert_eq!(replay.required_prayer_points, cal.required_prayer_points);
}

#[test]
fn preserved_payments_record_pre_preservation_peaks_and_distinguish_order() {
    let mut catalog = base_catalog();
    // 100% preservation on ammo, toolbelt, runes, prayer
    let bow = catalog
        .items
        .get_mut("test:Bow")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    bow.bonuses = Some(ModifierBundle {
        component: vec![
            comp_mod(
                "MelvorBase:AmmoConsumption",
                "AmmoPreservationChance",
                1.0,
                None,
            ),
            comp_mod("MelvorBase:Toolbelt", "PreservationChance", 1.0, None),
            comp_mod("MelvorBase:Prayer", "CostPreservationChance", 1.0, None),
        ],
        ..Default::default()
    });
    let mut loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        potion: Some(ConsumableSlotConfig::new(
            "test:AttackPotion",
            DepletionMode::Deplete,
        )),
        ammo: Some(ConsumableSlotConfig::new(
            "test:Arrow",
            DepletionMode::Deplete,
        )),
        prayer_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    loadout
        .equipment
        .insert("MelvorBase:Ammo".into(), "test:Arrow".into());
    loadout
        .prayers
        .insert(SLOT_1.into(), "test:OffPrayer".into());

    let profile = base_profile(100, &[("test:Arrow", 100), ("test:AttackPotion", 100)]);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:TwoHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(7),
    );
    assert_eq!(out.player_attacks_performed, 2);
    assert_eq!(out.ammo_consumed, 0);
    assert!(out.consumables_consumed.is_empty());
    assert_eq!(out.prayer_points_consumed, 0);
    assert_eq!(out.required_items["test:Arrow"], 1);
    assert_eq!(out.required_items["test:AttackPotion"], 1);
    assert_eq!(out.required_prayer_points, 6);

    // 50% preservation on a 2-hit kill: find one seed where hit 1 pays & hit 2 preserves (req=2, consumed=1)
    // and one seed where hit 1 preserves & hit 2 pays (req=1, consumed=1).
    let bow = catalog
        .items
        .get_mut("test:Bow")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    bow.bonuses = Some(ModifierBundle {
        component: vec![comp_mod(
            "MelvorBase:AmmoConsumption",
            "AmmoPreservationChance",
            0.5,
            None,
        )],
        ..Default::default()
    });
    loadout.potion = None;
    loadout.prayers.clear();

    let mut saw_paid_then_preserved = false;
    let mut saw_preserved_then_paid = false;
    for seed in 1..200u64 {
        let r = simulate_combat_trial(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("test:TwoHit".into()),
            CombatStopCondition::Kills(1),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        assert_eq!(r.player_attacks_performed, 2);
        if r.ammo_consumed == 1 && r.required_items["test:Arrow"] == 2 {
            // Replaying with only 1 arrow MUST stall on attack 2 and still require 2.
            let short_prof = base_profile(0, &[("test:Arrow", 1)]);
            let short = simulate_combat_trial(
                &catalog,
                &short_prof,
                &loadout,
                &CombatTarget::Enemy("test:TwoHit".into()),
                CombatStopCondition::Kills(1),
                None,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            assert_eq!(short.stop_reason, CombatStopReason::CannotAttackDepleted);
            assert_eq!(short.required_items["test:Arrow"], 2);
            saw_paid_then_preserved = true;
        } else if r.ammo_consumed == 1 && r.required_items["test:Arrow"] == 1 {
            // Replaying with 1 arrow MUST succeed on attack 2 without stalling!
            let exact_prof = base_profile(0, &[("test:Arrow", 1)]);
            let exact = simulate_combat_trial(
                &catalog,
                &exact_prof,
                &loadout,
                &CombatTarget::Enemy("test:TwoHit".into()),
                CombatStopCondition::Kills(1),
                None,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            assert_eq!(exact.stop_reason, CombatStopReason::KillsReached);
            assert_eq!(exact.required_items["test:Arrow"], 1);
            saw_preserved_then_paid = true;
        }
        if saw_paid_then_preserved && saw_preserved_then_paid {
            break;
        }
    }
    assert!(saw_paid_then_preserved, "expected paid-then-preserved seed");
    assert!(saw_preserved_then_paid, "expected preserved-then-paid seed");
}

#[test]
fn subsequent_event_retention_and_missing_slots_cannot_silently_get_cheaper() {
    let catalog = base_catalog();

    // 1. CharacterFightStarted potion spent before attack 1 needs 2 to stay active during attack 1;
    //    stock=1 and stock=0 must still report required > stock.
    let mut start_loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        potion: Some(ConsumableSlotConfig::new(
            "test:StartPotion",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    start_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    for (stock, expected_consumed, expected_req) in [(100, 1, 2), (1, 1, 2), (0, 0, 1)] {
        let prof = base_profile(0, &[("test:StartPotion", stock)]);
        let r = simulate_combat_trial(
            &catalog,
            &prof,
            &start_loadout,
            &CombatTarget::Enemy("test:OneHit".into()),
            CombatStopCondition::Kills(1),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
        );
        assert_eq!(
            r.consumables_consumed
                .get("test:StartPotion")
                .copied()
                .unwrap_or(0),
            expected_consumed
        );
        assert_eq!(r.required_items["test:StartPotion"], expected_req);
    }

    // 2. Offensive (9 - 3 = 6) + Defensive (8 - 3 = 5 while OffPrayer active):
    //    Per DLL `ActivePrayerSlot.ActivatedConsumesOnBufferStartedHandler`, keeping OffPrayer
    //    active through attack 1 requires `remaining >= 6` after paying 6 (6 + 6 = 12).
    //    Missing/short stocks (0, 5, 6, 10, 11) all report required > stock, and exact 12 replays cleanly.
    let mut dual_prayer = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        prayer_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    dual_prayer
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    dual_prayer
        .prayers
        .insert(SLOT_1.into(), "test:OffPrayer".into());
    dual_prayer
        .prayers
        .insert(SLOT_2.into(), "test:DefPrayer".into());
    for (pts, expected_req) in [
        (100, 12),
        (12, 12),
        (11, 12),
        (10, 12),
        (6, 12),
        (5, 8),
        (0, 6),
    ] {
        let prof = base_profile(pts, &[]);
        let r = simulate_combat_trial(
            &catalog,
            &prof,
            &dual_prayer,
            &CombatTarget::Enemy("test:OneHit".into()),
            CombatStopCondition::Kills(1),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
        );
        assert_eq!(
            r.required_prayer_points, expected_req,
            "starting prayer points = {pts}"
        );
        if pts < 12 {
            assert!(r.required_prayer_points > pts as u64);
        }
    }

    // 3. Thrown weapon depleting on hit 1 falls back to unarmed on hit 2, yet must still require 2 knives.
    let mut knife_loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        ..Default::default()
    };
    knife_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Knife".into());
    let short_knife = simulate_combat_trial(
        &catalog,
        &base_profile(0, &[("test:Knife", 1)]),
        &knife_loadout,
        &CombatTarget::Enemy("test:TwoHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert_eq!(short_knife.ammo_consumed, 1);
    assert_eq!(short_knife.required_items["test:Knife"], 2);
    let exact_one_hit_knife = simulate_combat_trial(
        &catalog,
        &base_profile(0, &[("test:Knife", 1)]),
        &knife_loadout,
        &CombatTarget::Enemy("test:OneHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert_eq!(exact_one_hit_knife.required_items["test:Knife"], 1);

    // 4. Shared FireRune across Attack Spell (2) + Imbuement (unmodified initial 3, modified turn 2)
    let mut magic_loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Cast".into()),
        magic_spell: Some("test:FireBolt".into()),
        magic_imbuement: Some("test:FireImb".into()),
        rune_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    magic_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    let magic_full = simulate_combat_trial(
        &catalog,
        &base_profile(0, &[("test:FireRune", 100)]),
        &magic_loadout,
        &CombatTarget::Enemy("test:OneHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    // Spell pays 2 (with FlatRuneCost -1 from imbuement -> 1), then imbuement pays 2 -> total 3!
    // Unmodified initial activation also checks 3 -> exact peak is 3.
    assert_eq!(magic_full.runes_consumed["test:FireRune"], 3);
    assert_eq!(magic_full.required_items["test:FireRune"], 3);

    // Missing imbuement activation (stock = 2 < unmodified 3): must still require >= 3 > 2.
    let magic_short = simulate_combat_trial(
        &catalog,
        &base_profile(0, &[("test:FireRune", 2)]),
        &magic_loadout,
        &CombatTarget::Enemy("test:OneHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert!(magic_short.required_items["test:FireRune"] >= 3);

    // 5. Consuming equipment (Lit Lantern consuming on CharacterDefended):
    //    Enemy attacks before player's second attack; defending consumes 1 lantern, then
    //    subsequent player attack needs lantern still active -> peak 2; stock=0 still demands >= 1.
    let mut lantern_cat = catalog.clone();
    lantern_cat
        .enemies
        .get_mut("test:TwoHit")
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1500.0);
    let mut lantern_loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        ..Default::default()
    };
    lantern_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    lantern_loadout
        .equipment
        .insert("MelvorBase:Offhand".into(), "test:Lantern".into());
    let lantern_full = simulate_combat_trial(
        &lantern_cat,
        &base_profile(0, &[("test:Lantern", 10)]),
        &lantern_loadout,
        &CombatTarget::Enemy("test:TwoHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert_eq!(lantern_full.consumables_consumed["test:Lantern"], 1);
    assert_eq!(lantern_full.required_items["test:Lantern"], 2);
    let lantern_missing = simulate_combat_trial(
        &lantern_cat,
        &base_profile(0, &[("test:Lantern", 0)]),
        &lantern_loadout,
        &CombatTarget::Enemy("test:TwoHit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert_eq!(lantern_missing.required_items["test:Lantern"], 1);
}

#[test]
fn post_stop_food_depletion_avoids_false_lethal_warning_and_keeps_food_required_exact() {
    let mut catalog = base_catalog();
    // Enemy hits for 210 raw damage every 1s; player has 200 base HP.
    // DefenseFood adds +200 FlatMaxHitpoints (total 400 HP; threshold 25% = 100, safe max hit ~100..200)
    // and +60% FlatResistance -> incoming hit is 210 * 0.4 = 84 HP (SAFE with food, LETHAL 210 >= 200 without food!).
    catalog
        .attacks
        .insert("test:Boss210".into(), fixed_attack("test:Boss210", 210));
    let mut enemy_stats = CombatStatsBlock::default();
    enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    catalog.enemies.insert(
        "test:GuardCheck".into(),
        Enemy {
            id: "test:GuardCheck".into(),
            display_name: "Guard Check".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 500)]),
            stats: enemy_stats,
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:Neutral".into()),
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Boss210".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        "test:DefenseFood".into(),
        base_item(
            "test:DefenseFood",
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 300,
                    bonuses: Some(ModifierBundle {
                        component: vec![
                            comp_mod(
                                "MelvorBase:Character",
                                "FlatMaxHitpoints",
                                200.0,
                                Some(json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}})),
                            ),
                            comp_mod(
                                "MelvorBase:Target",
                                "FlatResistance",
                                0.60,
                                Some(json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}})),
                            ),
                        ],
                        ..Default::default()
                    }),
                    bonuses_component: Some(ComponentRef {
                        entity: "MelvorBase:Combat".into(),
                        component: "Food".into(),
                    }),
                }),
                ..Default::default()
            },
        ),
    );

    let mut loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "test:DefenseFood",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    // Slow down player attacks so only enemy hits drive the timeline
    catalog
        .items
        .get_mut("test:Sword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 5000.0);

    let dry_profile = base_profile(0, &[("test:DefenseFood", 0)]);
    let one_food_profile = base_profile(0, &[("test:DefenseFood", 1)]);
    assert!(
        !build_encounter_summary(
            &catalog,
            &one_food_profile,
            &loadout,
            "test:GuardCheck",
            None,
            false
        )
        .unwrap()
        .lethal_oneshot_warning
    );
    assert!(
        build_encounter_summary(
            &catalog,
            &dry_profile,
            &loadout,
            "test:GuardCheck",
            None,
            false
        )
        .unwrap()
        .lethal_oneshot_warning
    );

    let cfg = CombatSimConfig::default();
    let target = CombatTarget::Enemy("test:GuardCheck".into());
    let run_ticks = |profile: &PlayerProfile, ticks: u64| {
        simulate_combat_trial_with_config(
            &catalog,
            profile,
            &loadout,
            &target,
            CombatStopCondition::DurationHours(ticks as f64 / (TICKS_PER_SECOND * 3600.0)),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        )
    };

    // Binary search for the exact tick `eat_tick` on which the single serving is consumed.
    let mut lo = 1u64;
    let mut hi = 2_000u64;
    assert_eq!(run_ticks(&one_food_profile, hi).food_consumed, 1);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if run_ticks(&one_food_profile, mid).food_consumed == 0 {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let eat_tick = lo;

    // On the exact tick the final food is eaten (and during idle ticks before the next attack):
    // final_stats reflect dry state, food_required == 1, and NO false lethal warning!
    for t in [eat_tick, eat_tick + 5] {
        let out = run_ticks(&one_food_profile, t);
        assert_eq!(out.food_consumed, 1);
        assert_eq!(out.food_required, 1);
        assert_eq!(out.required_items["test:DefenseFood"], 1);
        assert!(out.food_exhausted);
        assert!(
            !out.lethal_oneshot_warning,
            "tick {t} must not trigger post-stop false lethal warning"
        );
        assert_eq!(
            out.final_stats
                .component_value("MelvorBase:Character", "FlatMaxHitpoints"),
            0.0
        );
    }

    // Once the next enemy attack executes (+60 ticks = 1000ms) while food is depleted:
    // both lethal_oneshot_warning and required_items reflect real unprotected exposure.
    let after_next = run_ticks(&one_food_profile, eat_tick + 60);
    assert!(after_next.lethal_oneshot_warning);
    assert_eq!(after_next.food_required, 2);
    assert_eq!(after_next.required_items["test:DefenseFood"], 2);

    // Plain healing food missing an Auto-Eat trigger without dying must still demand consumed + 1,
    // and food-exhaustion death must also demand consumed + 1.
    let mut plain_cat = base_catalog();
    plain_cat
        .attacks
        .insert("test:Hit160".into(), fixed_attack("test:Hit160", 160));
    let mut fast_enemy_stats = CombatStatsBlock::default();
    fast_enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    plain_cat.enemies.insert(
        "test:Bruiser".into(),
        Enemy {
            id: "test:Bruiser".into(),
            display_name: "Bruiser".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 500)]),
            stats: fast_enemy_stats,
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:Neutral".into()),
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Hit160".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    let mut plain_loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "test:PlainFood",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    plain_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    // Player has 200 HP (auto-eat threshold 25% = 50 HP). First hit deals 160 -> 40 HP <= 50 (survives, missed eat!).
    // Second hit deals 160 -> dies (food_exhaustion_death).
    let no_food = base_profile(0, &[("test:PlainFood", 0)]);
    let missed_eat_survived = simulate_combat_trial_with_config(
        &plain_cat,
        &no_food,
        &plain_loadout,
        &CombatTarget::Enemy("test:Bruiser".into()),
        // Spawn (3s = 180 ticks) + 1 enemy hit (1s = 60 ticks) + small buffer (< 2nd hit at +120)
        CombatStopCondition::DurationHours(250.0 / (TICKS_PER_SECOND * 3600.0)),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(5),
    );
    assert_eq!(missed_eat_survived.deaths, 0);
    assert_eq!(missed_eat_survived.food_consumed, 0);
    assert_eq!(missed_eat_survived.food_required, 1);
    assert_eq!(missed_eat_survived.required_items["test:PlainFood"], 1);

    // Plain food with stock=1 and 40 base healing: Auto-Eat needs 4 servings to reach limit on hit 1.
    let short_batch_death = simulate_combat_trial_with_config(
        &plain_cat,
        &base_profile(0, &[("test:PlainFood", 1)]),
        &plain_loadout,
        &CombatTarget::Enemy("test:Bruiser".into()),
        CombatStopCondition::DurationHours(1.0),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(5),
    );
    assert_eq!(short_batch_death.deaths, 1);
    assert_eq!(short_batch_death.food_consumed, 1);
    assert_eq!(short_batch_death.food_required, 4);
    assert_eq!(short_batch_death.required_items["test:PlainFood"], 4);

    // High-healing plain food: 1 serving fully covers hit 1 (food_required == 1), then hit 2 dies
    // of food exhaustion with 0 left -> food_exhaustion_death bumps food_required to consumed + 1 = 2.
    plain_cat.items.insert(
        "test:BigPlainFood".into(),
        base_item(
            "test:BigPlainFood",
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 300,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    let mut big_plain_loadout = plain_loadout;
    big_plain_loadout.food = Some(ConsumableSlotConfig::new(
        "test:BigPlainFood",
        DepletionMode::Deplete,
    ));
    let food_death = simulate_combat_trial_with_config(
        &plain_cat,
        &base_profile(0, &[("test:BigPlainFood", 1)]),
        &big_plain_loadout,
        &CombatTarget::Enemy("test:Bruiser".into()),
        CombatStopCondition::DurationHours(1.0),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(5),
    );
    assert_eq!(food_death.deaths, 1);
    assert_eq!(food_death.food_consumed, 1);
    assert_eq!(food_death.food_required, 2);
    assert_eq!(food_death.required_items["test:BigPlainFood"], 2);
}

#[test]
fn multicombat_dungeon_cache_and_slayer_shared_budget_peaks() {
    let mut catalog = base_catalog();
    // 2-wave Dungeon: Wave 1 = OneHit, Wave 2 = TwoHit
    catalog.dungeons.insert(
        "test:Dung".into(),
        Dungeon {
            id: "test:Dung".into(),
            display_name: "Test Dungeon".into(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "test:OneHit".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "test:TwoHit".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
            ],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        food: Some(ConsumableSlotConfig::new(
            "test:PlainFood",
            DepletionMode::Deplete,
        )),
        ammo: Some(ConsumableSlotConfig::new(
            "test:Arrow",
            DepletionMode::Deplete,
        )),
        potion: Some(ConsumableSlotConfig::new(
            "test:KillPotion",
            DepletionMode::Deplete,
        )),
        prayer_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    loadout
        .equipment
        .insert("MelvorBase:Ammo".into(), "test:Arrow".into());
    loadout
        .prayers
        .insert(SLOT_1.into(), "test:OffPrayer".into());

    let stocked = base_profile(
        10_000,
        &[
            ("test:PlainFood", 10_000),
            ("test:Arrow", 10_000),
            ("test:KillPotion", 10_000),
        ],
    );
    // 2 clears = 6 arrows (3 per clear), 4 KillPotions (2 per clear), 36 prayer points (18 per clear)
    let dung_direct = simulate_combat_trial(
        &catalog,
        &stocked,
        &loadout,
        &CombatTarget::Dungeon("test:Dung".into()),
        CombatStopCondition::DungeonClears(2),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(99),
    );
    assert_eq!(dung_direct.dungeon_clears, 2);
    assert_eq!(dung_direct.ammo_consumed, 6);
    assert_eq!(dung_direct.consumables_consumed["test:KillPotion"], 4);
    assert_eq!(dung_direct.prayer_points_consumed, 36);
    assert_eq!(dung_direct.required_items["test:Arrow"], 6);
    assert_eq!(dung_direct.required_items["test:KillPotion"], 4);
    // Per DLL `ActivePrayerSlot.ActivatedConsumesOnBufferStartedHandler`, retaining the 6-point
    // offensive prayer on the final attack requires `consumed + 6 = 42` prayer points.
    assert_eq!(dung_direct.required_prayer_points, 42);

    // Cached Dungeon clears must preserve identical required peaks.
    let cache = MicroBracketCache::with_sample_count(8);
    let dung_cached = simulate_combat_trial(
        &catalog,
        &stocked,
        &loadout,
        &CombatTarget::Dungeon("test:Dung".into()),
        CombatStopCondition::DungeonClears(2),
        Some(&cache),
        &mut Xoshiro256PlusPlus::seed_from_u64(99),
    );
    assert!(dung_cached.used_cache);
    assert_eq!(dung_cached.required_items, dung_direct.required_items);
    assert_eq!(
        dung_cached.required_prayer_points,
        dung_direct.required_prayer_points
    );

    // Missing KillPotion must bypass cache and still demand required_items["test:KillPotion"] >= 1.
    let no_pot = base_profile(
        10_000,
        &[("test:PlainFood", 10_000), ("test:Arrow", 10_000)],
    );
    let dung_missing = simulate_combat_trial(
        &catalog,
        &no_pot,
        &loadout,
        &CombatTarget::Dungeon("test:Dung".into()),
        CombatStopCondition::DungeonClears(1),
        Some(&cache),
        &mut Xoshiro256PlusPlus::seed_from_u64(99),
    );
    assert!(!dung_missing.used_cache);
    assert!(dung_missing.required_items["test:KillPotion"] >= 1);

    // Slayer Master with 2 enemies using DIFFERENT loadouts sharing FireRune & PrayerPoints!
    catalog.combat_areas.insert(
        "test:SlayerArea".into(),
        CombatArea {
            id: "test:SlayerArea".into(),
            display_name: "Slayer Area".into(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:OneHit".into(), "test:TwoHit".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let fee = CurrencyQty {
        currency_id: "MelvorBase:SlayerCoins".into(),
        quantity: 10,
    };
    catalog.slayer_masters.insert(
        "test:Master".into(),
        SlayerMaster {
            id: "test:Master".into(),
            display_name: "Test Master".into(),
            icon: String::new(),
            areas: vec!["test:SlayerArea".into()],
            unlock_requirements: vec![],
            base_task_length: 1,
            block_slots: vec![],
            reroll_cost: fee.clone(),
            block_cost: fee,
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    // Enemy 1 kit: FireBolt spell (2 FireRune/cast) + OffPrayer (6 pts/attack)
    let mut kit_spell = SkillLoadout {
        attack_stance: Some("MelvorBase:Cast".into()),
        magic_spell: Some("test:FireBolt".into()),
        rune_depletion_mode: DepletionMode::Deplete,
        prayer_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    kit_spell
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    kit_spell
        .prayers
        .insert(SLOT_1.into(), "test:OffPrayer".into());

    // Enemy 2 kit: Sword + FireImb (unmodified initial 3 FireRune, modified turn 2) + OffPrayer + SlayerKillPotion
    let mut kit_imb = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        magic_imbuement: Some("test:FireImb".into()),
        potion: Some(ConsumableSlotConfig::new(
            "test:SlayerKillPotion",
            DepletionMode::Deplete,
        )),
        rune_depletion_mode: DepletionMode::Deplete,
        prayer_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    kit_imb
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    kit_imb
        .prayers
        .insert(SLOT_1.into(), "test:OffPrayer".into());

    let mut sl_prof = base_profile(
        10_000,
        &[("test:FireRune", 10_000), ("test:SlayerKillPotion", 10_000)],
    );
    sl_prof.set_skill_level("MelvorBase:Slayer", 1);
    sl_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), kit_spell.clone());
    sl_prof
        .slayer_preferences
        .enemy_loadouts
        .insert("test:OneHit".into(), kit_spell.clone());
    sl_prof
        .slayer_preferences
        .enemy_loadouts
        .insert("test:TwoHit".into(), kit_imb.clone());

    let cfg = CombatSimConfig::default();
    let sl = simulate_slayer_master_trial_with_config(
        &catalog,
        &sl_prof,
        "test:Master",
        SlayerStopCondition::Tasks(6),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1234),
    );
    assert_eq!(sl.stop_reason, CombatStopReason::TasksReached);
    assert!(sl.per_enemy.contains_key("test:OneHit") && sl.per_enemy.contains_key("test:TwoHit"));
    assert!(sl.required_items["test:FireRune"] >= sl.runes_consumed["test:FireRune"]);
    // Per DLL `ActivePrayerSlot.ActivatedConsumesOnBufferStartedHandler`, retaining the 6-point
    // offensive prayer during its final attack requires `consumed + 6` points.
    assert_eq!(sl.required_prayer_points, sl.prayer_points_consumed + 6);
    // SlayerKillPotion boosts Slayer XP evaluated after EnemyKilled, so it needs consumed + 1
    assert_eq!(
        sl.required_items["test:SlayerKillPotion"],
        sl.consumables_consumed["test:SlayerKillPotion"] + 1
    );

    // Replaying Slayer with exact required_items & required_prayer_points produces identical XP, kills, and ticks!
    let mut exact_sl_prof = base_profile(
        sl.required_prayer_points as i64,
        &[
            ("test:FireRune", sl.required_items["test:FireRune"]),
            (
                "test:SlayerKillPotion",
                sl.required_items["test:SlayerKillPotion"],
            ),
        ],
    );
    exact_sl_prof.set_skill_level("MelvorBase:Slayer", 1);
    exact_sl_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), kit_spell.clone());
    exact_sl_prof
        .slayer_preferences
        .enemy_loadouts
        .insert("test:OneHit".into(), kit_spell.clone());
    exact_sl_prof
        .slayer_preferences
        .enemy_loadouts
        .insert("test:TwoHit".into(), kit_imb);

    let sl_replay = simulate_slayer_master_trial_with_config(
        &catalog,
        &exact_sl_prof,
        "test:Master",
        SlayerStopCondition::Tasks(6),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1234),
    );
    assert_eq!(sl_replay.stop_reason, CombatStopReason::TasksReached);
    assert_eq!(sl_replay.elapsed_ticks, sl.elapsed_ticks);
    assert_eq!(sl_replay.total_kills, sl.total_kills);
    assert!((sl_replay.slayer_xp_gained - sl.slayer_xp_gained).abs() < 1e-9);
    assert_eq!(sl_replay.required_items, sl.required_items);
    assert_eq!(sl_replay.required_prayer_points, sl.required_prayer_points);

    // Projection via CombatTarget::SlayerMaster exposes required_items & required_prayer_points.
    let projected = simulate_combat_trial_with_config(
        &catalog,
        &sl_prof,
        &kit_spell,
        &CombatTarget::SlayerMaster("test:Master".into()),
        CombatStopCondition::DungeonClears(6),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1234),
    );
    assert_eq!(projected.required_items, sl.required_items);
    assert_eq!(projected.required_prayer_points, sl.required_prayer_points);

    // Serde defaults: omitting new fields from legacy JSON deserializes cleanly.
    let mut trial_val = serde_json::to_value(&dung_direct).unwrap();
    let obj = trial_val.as_object_mut().unwrap();
    obj.remove("required_items");
    obj.remove("required_prayer_points");
    let decoded_trial: CombatTrialOutcome = serde_json::from_value(trial_val).unwrap();
    assert!(decoded_trial.required_items.is_empty());
    assert_eq!(decoded_trial.required_prayer_points, 0);

    let mut sl_val = serde_json::to_value(&sl).unwrap();
    let sl_obj = sl_val.as_object_mut().unwrap();
    sl_obj.remove("required_items");
    sl_obj.remove("required_prayer_points");
    let decoded_sl: SlayerTaskOutcome = serde_json::from_value(sl_val).unwrap();
    assert!(decoded_sl.required_items.is_empty());
    assert_eq!(decoded_sl.required_prayer_points, 0);
}

#[test]
fn repeating_fighter_reserves_supplies_and_pays_for_each_window_once() {
    use mi2_data::{CostBundle, ShopProvides, ShopPurchase, profile::AfkSchedule};
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
    use mi2_sim::runner::{SimJobToken, SimRunner};

    const GP: &str = "MelvorBase:GoldPieces";
    const AMMO: &str = "test:Arrow";
    const POT: &str = "test:AttackPotion";
    let mut c = base_catalog();
    for id in [AMMO, POT] {
        c.shop_purchases.insert(
            id.into(),
            ShopPurchase {
                id: id.into(),
                display_name: id.into(),
                description: None,
                icon: String::new(),
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: id.into(),
                        quantity: 1,
                    }],
                    ..Default::default()
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 1,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
    let mut setup = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        potion: Some(ConsumableSlotConfig::new(POT, DepletionMode::Deplete)),
        ammo: Some(ConsumableSlotConfig::new(AMMO, DepletionMode::Deplete)),
        ..Default::default()
    };
    setup
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    setup
        .equipment
        .insert("MelvorBase:Ammo".into(), AMMO.into());
    let catalog = std::sync::Arc::new(c);
    let run = |gp, ammo, potions| {
        let mut p = base_profile(0, &[(POT, potions), (AMMO, ammo)]);
        p.owned_pool.set_currency(GP, gp);
        p.skill_loadouts
            .insert("MelvorBase:Combat".into(), setup.clone());
        let runner = SimRunner::new(catalog.clone(), p.clone());
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Combat(CombatTarget::Enemy("test:OneHit".into())),
        );
        req.mode = CalcMode::AfkSchedule;
        req.fund_gp = true;
        runner
            .optimize_afk_schedule(
                &req,
                &AfkSchedule::Repeating(vec![0.02; 2]),
                &SimJobToken::new(),
            )
            .unwrap()
    };
    // Each deterministic fight window uses 18 arrows and 18 potions.
    let report = run(70, 0, 2);
    assert_eq!(report.blocks.len(), 2);
    for (block, held) in report.blocks.iter().zip([2, 0]) {
        let s = block.supplies.as_ref().unwrap();
        assert!(s.meets_target && s.covered == s.trials, "{s:?}");
        assert_eq!((s.recommended[AMMO], s.recommended[POT]), (18, 18));
        assert_eq!(s.available[POT], held, "{s:?}");
        assert_eq!(s.prep_spent[GP], 36 - held);
        assert_eq!(s.stocked_starts, 0);
        assert_eq!(block.xp_by_skill.values().sum::<f64>(), 0.);
    }
    assert!(report.shop_orders.is_empty());

    let short = run(69, 0, 2);
    let second = short.blocks[1].supplies.as_ref().unwrap();
    assert!(
        second.prep_hours.is_none() && second.prep_spent.is_empty(),
        "{second:?}"
    );

    let stocked = run(0, 36, 36);
    for (block, held) in stocked.blocks.iter().zip([36, 18]) {
        let s = block.supplies.as_ref().unwrap();
        assert_eq!((s.available[AMMO], s.available[POT]), (held, held));
        assert_eq!(s.stocked_starts, s.replay_trials);
        assert_eq!(s.prep_hours, Some(0.));
        assert!(s.prep_spent.is_empty());
    }
}

#[test]
fn thrown_weapon_is_priced_in_chain_and_debited_in_afk_schedule() {
    use mi2_data::profile::AfkSchedule;
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    let mut c = base_catalog();
    c.items.get_mut("test:Knife").unwrap().sells_for.quantity = 100;
    let catalog = Arc::new(c);
    let mut knife_loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        ..Default::default()
    };
    knife_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Knife".into());
    let mut p = base_profile(0, &[("test:Knife", 100)]);
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), knife_loadout.clone());
    let runner = SimRunner::new(catalog.clone(), p.clone());

    let mut req = ChainRequest::new(
        p.clone(),
        ChainTarget::Combat(CombatTarget::Enemy("test:OneHit".into())),
    );
    req.mode = CalcMode::TargetQuantity(5);
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.denominator = RateDenominator::WallClockMax;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    let chain_rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        chain_rep.gp_non_self_farmed_consumables > 0.0,
        "thrown weapon must incur non-self-farmed consumable GP cost"
    );
    let knife_usage = chain_rep
        .root
        .consumables
        .iter()
        .find(|u| u.item_id == "test:Knife")
        .expect("thrown weapon must be recorded in root.consumables");
    assert!(knife_usage.total_consumed > 0.0);

    req.mode = CalcMode::AfkSchedule;
    let sched = runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![0.02; 2]),
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(sched.blocks.len(), 2);
    let b1 = sched.blocks[0].supplies.as_ref().unwrap();
    let b2 = sched.blocks[1].supplies.as_ref().unwrap();
    assert!(b1.mean.get("test:Knife").copied().unwrap_or(0) > 0);
    assert!(
        b2.available.get("test:Knife").copied().unwrap_or(100) < 100,
        "Block 1 must debit thrown knives so Block 2 starts with fewer than 100"
    );
}

#[test]
fn fallback_spell_runes_are_finite_in_afk_demand() {
    use mi2_data::profile::AfkSchedule;
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    let catalog = Arc::new(base_catalog());
    let mut magic_loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Cast".into()),
        magic_spell: None, // Force weapon-element fallback to test:FireBolt
        rune_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    magic_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    let mut p = base_profile(0, &[]);
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), magic_loadout);
    let runner = SimRunner::new(catalog, p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::Combat(CombatTarget::Enemy("test:OneHit".into())),
    );
    req.mode = CalcMode::AfkSchedule;
    let sched = runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![0.02]),
            &SimJobToken::new(),
        )
        .unwrap();
    let rune = sched.blocks[0]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "test:FireRune")
        .expect("fallback Fire Bolt must report test:FireRune demand");
    assert_eq!(rune.kind, "Rune");
    assert!(
        !rune.assumed_supply,
        "fallback spell runes must be classified as finite supplies"
    );
    assert!(rune.has_p90_shortfall && rune.p90_shortfall > 0.0);
}

#[test]
fn self_sustain_combat_preserves_zero_stock_demands_starting_runes() {
    use mi2_data::{CostBundle, ShopProvides, ShopPurchase};
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    const GP: &str = "MelvorBase:GoldPieces";
    let mut c = base_catalog();
    c.items
        .get_mut("test:Staff")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .bonuses = Some(ModifierBundle {
        component: vec![comp_mod(
            "MelvorBase:MagicSpell",
            "RunePreservationChance",
            1.0,
            None,
        )],
        ..Default::default()
    });
    c.shop_purchases.insert(
        "test:BuyFireRune".into(),
        ShopPurchase {
            id: "test:BuyFireRune".into(),
            display_name: "Buy Fire Rune".into(),
            description: None,
            icon: String::new(),
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:FireRune".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
    let catalog = Arc::new(c);

    let mut loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Cast".into()),
        magic_spell: Some("test:FireBolt".into()),
        rune_depletion_mode: DepletionMode::SelfSustain,
        ..Default::default()
    };
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    let mut p = base_profile(0, &[]);
    p.owned_pool.set_currency(GP, 100);
    p.skill_loadouts.insert("MelvorBase:Combat".into(), loadout);

    let runner = SimRunner::new(catalog, p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::Combat(CombatTarget::Enemy("test:OneHit".into())),
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    req.denominator = RateDenominator::WallClockMax;
    req.fund_gp = true;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    let rune_child = rep
        .root
        .children
        .iter()
        .find(|ch| ch.item_id == "test:FireRune")
        .expect("SelfSustain preserved combat must still request starting FireRunes");
    assert!(
        rune_child.qty_demanded >= 2.0,
        "expected >= 2 preserved FireRunes demanded from 0 starting stock, got {}",
        rune_child.qty_demanded
    );
}

#[test]
fn fallback_spell_runes_halt_schedule_expand_self_sustain_and_ignore_melee_override() {
    use mi2_data::profile::AfkSchedule;
    use mi2_data::{CombatArea, CostBundle, CurrencyQty, ShopProvides, ShopPurchase, SlayerMaster};
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    const GP: &str = "MelvorBase:GoldPieces";
    let mut c = base_catalog();
    c.shop_purchases.insert(
        "test:BuyFireRune".into(),
        ShopPurchase {
            id: "test:BuyFireRune".into(),
            display_name: "Buy Fire Rune".into(),
            description: None,
            icon: String::new(),
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:FireRune".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.combat_areas.insert(
        "test:MeleeOnlyArea".into(),
        CombatArea {
            id: "test:MeleeOnlyArea".into(),
            display_name: "Melee Only Area".into(),
            icon: String::new(),
            category: "MelvorBase:SlayerAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:OneHit".into()],
            rewards: None,
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let fee = CurrencyQty {
        currency_id: "MelvorBase:SlayerCoins".into(),
        quantity: 10,
    };
    c.slayer_masters.insert(
        "test:MeleeOverrideMaster".into(),
        SlayerMaster {
            id: "test:MeleeOverrideMaster".into(),
            display_name: "Melee Override Master".into(),
            icon: String::new(),
            areas: vec!["test:MeleeOnlyArea".into()],
            unlock_requirements: vec![],
            base_task_length: 1,
            block_slots: vec![],
            reroll_cost: fee.clone(),
            block_cost: fee,
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
    let catalog = Arc::new(c);

    // (a) Fallback spell + Deplete + 0 runes halts schedule optimization.
    let mut dep_magic = SkillLoadout {
        attack_stance: Some("MelvorBase:Cast".into()),
        magic_spell: None,
        rune_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    dep_magic
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    let mut p_dep = base_profile(0, &[]);
    p_dep
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), dep_magic);
    let runner_dep = SimRunner::new(catalog.clone(), p_dep.clone());
    let mut req_dep = ChainRequest::new(
        p_dep,
        ChainTarget::Combat(CombatTarget::Enemy("test:OneHit".into())),
    );
    req_dep.mode = CalcMode::AfkSchedule;
    let sched_dep = runner_dep
        .optimize_afk_schedule(
            &req_dep,
            &AfkSchedule::Repeating(vec![0.02]),
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(
        sched_dep.blocks[0].completed_actions, 0.0,
        "fallback spell with 0 FireRunes must halt combat in schedule optimization"
    );

    // (b) Fallback spell + SelfSustain expands a FireRune supplier child.
    let mut ss_magic = SkillLoadout {
        attack_stance: Some("MelvorBase:Cast".into()),
        magic_spell: None,
        rune_depletion_mode: DepletionMode::SelfSustain,
        ..Default::default()
    };
    ss_magic
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    let mut p_ss = base_profile(0, &[]);
    p_ss.owned_pool.set_currency(GP, 100);
    p_ss.skill_loadouts
        .insert("MelvorBase:Combat".into(), ss_magic);
    let runner_ss = SimRunner::new(catalog.clone(), p_ss.clone());
    let mut req_ss = ChainRequest::new(
        p_ss,
        ChainTarget::Combat(CombatTarget::Enemy("test:OneHit".into())),
    );
    req_ss.mode = CalcMode::TargetQuantity(1);
    req_ss.objective = ObjectiveMetric::FastestTime;
    req_ss.denominator = RateDenominator::WallClockMax;
    req_ss.fund_gp = true;
    req_ss.stage1_trials = 1;
    req_ss.stage2_trials = 1;
    let rep_ss = runner_ss
        .run_chain_two_stage(&req_ss, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        rep_ss
            .root
            .children
            .iter()
            .any(|ch| ch.item_id == "test:FireRune" && ch.qty_demanded > 0.0),
        "SelfSustain fallback spell must expand a FireRune supplier child"
    );

    // (c) Infinite Magic default kit + Melee Slayer override must not report finite FireRune shortfall.
    let mut inf_magic = SkillLoadout {
        attack_stance: Some("MelvorBase:Cast".into()),
        magic_spell: Some("test:FireBolt".into()),
        rune_depletion_mode: DepletionMode::Infinite,
        ..Default::default()
    };
    inf_magic
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    let mut melee_override = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        ..Default::default()
    };
    melee_override
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    let mut p_sl = base_profile(0, &[]);
    p_sl.set_skill_level("MelvorBase:Slayer", 1);
    p_sl.skill_loadouts
        .insert("MelvorBase:Combat".into(), inf_magic);
    p_sl.slayer_preferences
        .enemy_loadouts
        .insert("test:OneHit".into(), melee_override);
    let runner_sl = SimRunner::new(catalog, p_sl.clone());
    let mut req_sl = ChainRequest::new(
        p_sl,
        ChainTarget::Combat(CombatTarget::SlayerMaster(
            "test:MeleeOverrideMaster".into(),
        )),
    );
    req_sl.mode = CalcMode::AfkSchedule;
    let sched_sl = runner_sl
        .optimize_afk_schedule(
            &req_sl,
            &AfkSchedule::Repeating(vec![0.02]),
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(
        !sched_sl.blocks[0]
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "test:FireRune" && !r.assumed_supply && r.has_p90_shortfall),
        "Melee Slayer override with Infinite Magic default must not emit finite FireRune shortfall: {:?}",
        sched_sl.blocks[0].stock_requirements
    );
}
