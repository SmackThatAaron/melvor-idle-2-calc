#![allow(clippy::field_reassign_with_default)]

//! Wave 1 coverage matrix for `combat/effects.rs`, `skills/agility.rs`,
//! `skills/mod.rs`, `chain/access.rs`, and `stats.rs`.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::BTreeMap;
use std::sync::Arc;

use cov_fixtures::{GP, add_rank, comp_mod, easy_cat, item, req_level, shop_unlock, skill};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, ConsumableSlotConfig, DepletionMode,
    PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique, ArtisanRecipe,
    AstralOfferingsReward, AstralOfferingsRewardMode, AstrologyBonusesEvent,
    AstrologyConstellation, AstrologyObservationEvent, ChanceItemQty, CombatEffectDef,
    ComponentModifier, ComponentRef, CookingRecipe, CostBundle, CurrencyQty, CurrencyRange,
    FarmingRecipe, FiremakingRecipe, FishingRecipe, GameCatalog, GrainMillRecipe, HerbloreRecipe,
    HuntingAnimal, ItemCapabilities, ItemQty, MasteryGuildTask, MiningRecipe, ModifierBundle,
    RareBonusesEvent, SacrificialAnvilRewardMode, SchemaWarningKind, ShopProvides, ThievingRecipe,
    TimedCompletionReward, ToolbeltCapability, TypedData, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget, NodeReport,
    ObjectiveMetric, RateDenominator,
};
use mi2_sim::combat::effects::{
    CombatEffectModifierBinding, CombatEffectTriggerKind, CombatEffectsStore, CombatSide,
    ConfiguredEffectSpec, EffectKind, EffectTickEvent, FormulaRollInput, FormulaSubject,
    OnAttackSubTrigger, ParsedDamageEntry, ParsedDamageFormula, RelativeTarget,
    WhenAttackedSubTrigger, compute_dynamic_char_mods, max_damage_entry, roll_damage_entry,
};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial,
};
use mi2_sim::stats::{ModifierContext, Xoshiro256StarStar, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn empty_effect_def(id: &str, is_positive: bool) -> CombatEffectDef {
    CombatEffectDef {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        is_positive,
        modifiers: Vec::new().into(),
        default_turns: None,
        default_attacks: None,
        removal_effect: None,
        proc_interval: None,
        proc_count: None,
        damage_per_proc: None,
        percent_damage_dealt_per_proc: None,
        damage_per_turn: None,
        healing_per_turn: None,
        max_stacks: None,
        default_stacks_to_add: None,
        stacks_required: None,
        remove_on_miss: None,
        should_interrupt_turn: None,
        default_min_stacks: None,
        default_max_stacks: None,
    }
}

fn comp_mod_ctx(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: serde_json::Value,
) -> ComponentModifier {
    let mut m = comp_mod(stats_type, name, value);
    m.local_context = Some(local_context);
    m
}

fn toolbelt_consumable(
    id: &str,
    slot: &str,
    consumes_on: Vec<TypedData>,
    bonuses: Option<ModifierBundle>,
) -> mi2_data::Item {
    item(
        id,
        1,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: slot.into(),
                can_equip_quantity: true,
                requirements: vec![],
                bonuses,
                consumes_on,
            }),
            ..Default::default()
        },
    )
}

fn shop_selling(id: &str, item_id: &str, gp_cost: i64) -> mi2_data::ShopPurchase {
    let mut sp = shop_unlock(id, gp_cost);
    sp.default_buy_limit = -1;
    sp.allow_bulk_purchase = true;
    sp.provides = ShopProvides {
        items: vec![ItemQty {
            item_id: item_id.into(),
            quantity: 1,
        }],
        currencies: vec![],
        bonuses: None,
    };
    sp
}

fn rebuild_index(c: &mut GameCatalog) {
    c.acquisition_index = AcquisitionIndex::build(c);
}

fn collect_nodes(report: &ChainSimulationReport) -> Vec<&NodeReport> {
    let mut out = Vec::new();
    let mut stack = vec![&report.root];
    while let Some(node) = stack.pop() {
        out.push(node);
        stack.extend(&node.children);
    }
    out
}

// ============================================================================
// 1. combat/effects.rs
// ============================================================================

#[test]
fn combat_effects_side_and_damage_formulas() {
    assert_eq!(CombatSide::Player.component_name(), "Player");
    assert_eq!(CombatSide::Enemy.component_name(), "Enemy");
    assert_eq!(CombatSide::Player.opposite(), CombatSide::Enemy);
    assert_eq!(CombatSide::Enemy.opposite(), CombatSide::Player);

    let source = FormulaRollInput {
        min_hit: 10,
        max_hit: 40,
        current_hp: 75,
        max_hp: 100,
        last_attack_damage_dealt: 60,
    };
    let target = FormulaRollInput {
        min_hit: 5,
        max_hit: 20,
        current_hp: 120,
        max_hp: 200,
        last_attack_damage_dealt: 30,
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);

    // MaxHitpoints (Target -> 200 * 0.25 = 50)
    let max_hp_entry = ParsedDamageEntry::from_json(&json!({
        "Character": "Target",
        "Formula": { "Type": "MelvorBase:MaxHitpoints", "Data": { "Percent": 0.25 } }
    }))
    .expect("parse MaxHitpoints");
    assert_eq!(max_hp_entry.subject, FormulaSubject::Target);
    assert_eq!(
        max_hp_entry.formula,
        ParsedDamageFormula::MaxHitpoints { percent: 0.25 }
    );
    assert_eq!(
        roll_damage_entry(&max_hp_entry, source, target, &mut rng),
        50
    );
    assert_eq!(max_damage_entry(&max_hp_entry, source, target), 50);

    // FixedRange with min < max
    let range_entry = ParsedDamageEntry::from_json(&json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:FixedRange", "Data": { "Minimum": 12, "Maximum": 18 } }
    }))
    .expect("parse FixedRange");
    assert_eq!(
        range_entry.formula,
        ParsedDamageFormula::FixedRange { min: 12, max: 18 }
    );
    for _ in 0..16 {
        let rolled = roll_damage_entry(&range_entry, source, target, &mut rng);
        assert!((12..=18).contains(&rolled), "rolled={rolled}");
    }
    assert_eq!(max_damage_entry(&range_entry, source, target), 18);

    // FixedRange degenerate max <= min
    let flat_range = ParsedDamageEntry::from_json(&json!({
        "Character": "Attacker",
        "Formula": { "Type": "MelvorBase:FixedRange", "Data": { "Minimum": 15, "Maximum": 10 } }
    }))
    .expect("parse flat FixedRange");
    assert_eq!(roll_damage_entry(&flat_range, source, target, &mut rng), 15);
    assert_eq!(max_damage_entry(&flat_range, source, target), 10);

    // DamageDealt (Source -> 60 * 0.5 = 30)
    let dealt_entry = ParsedDamageEntry::from_json(&json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:DamageDealt", "Data": { "Percent": 0.5 } }
    }))
    .expect("parse DamageDealt");
    assert_eq!(
        dealt_entry.formula,
        ParsedDamageFormula::DamageDealt { percent: 0.5 }
    );
    assert_eq!(
        roll_damage_entry(&dealt_entry, source, target, &mut rng),
        30
    );
    assert_eq!(max_damage_entry(&dealt_entry, source, target), 30);

    // Invalid Character / Formula return None
    assert!(
        ParsedDamageEntry::from_json(&json!({
            "Character": "Nobody",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 5 } }
        }))
        .is_none()
    );
    assert!(
        ParsedDamageEntry::from_json(&json!({
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:UnknownFormula", "Data": {} }
        }))
        .is_none()
    );
}

#[test]
fn combat_effects_triggers_dot_pct_dealt_and_apply_edges() {
    let mut catalog = GameCatalog::default();

    // DoT driven by percent_damage_dealt_per_proc (no damage_per_proc formula)
    let mut pct_dot = empty_effect_def("eff:pct_dot", false);
    pct_dot.proc_interval = Some(100.0); // 6 ticks
    pct_dot.proc_count = Some(3);
    pct_dot.max_stacks = Some(3);
    pct_dot.default_stacks_to_add = Some(1);
    pct_dot.percent_damage_dealt_per_proc = Some(0.25);
    catalog
        .damage_over_time_effects
        .insert(pct_dot.id.clone(), pct_dot);

    // DoT with neither damage_per_proc nor percent_damage_dealt_per_proc -> 1/stack fallback
    let mut bare_dot = empty_effect_def("eff:bare_dot", false);
    bare_dot.proc_interval = Some(100.0);
    bare_dot.proc_count = Some(2);
    bare_dot.max_stacks = Some(3);
    bare_dot.default_stacks_to_add = Some(1);
    catalog
        .damage_over_time_effects
        .insert(bare_dot.id.clone(), bare_dot);

    // EndOfTurnDamage missing damage_per_turn vs valid
    catalog.end_of_turn_damage_effects.insert(
        "eff:bad_eot_dmg".into(),
        empty_effect_def("eff:bad_eot_dmg", false),
    );
    let mut good_eot_dmg = empty_effect_def("eff:good_eot_dmg", false);
    good_eot_dmg.damage_per_turn = Some(json!({
        "Character": "Target",
        "Formula": { "Type": "MelvorBase:MaxHitpoints", "Data": { "Percent": 0.1 } }
    }));
    catalog
        .end_of_turn_damage_effects
        .insert(good_eot_dmg.id.clone(), good_eot_dmg);

    // EndOfTurnHealing missing healing_per_turn vs valid
    catalog.end_of_turn_healing_effects.insert(
        "eff:bad_eot_heal".into(),
        empty_effect_def("eff:bad_eot_heal", true),
    );
    let mut good_eot_heal = empty_effect_def("eff:good_eot_heal", true);
    good_eot_heal.healing_per_turn = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 12 } }
    }));
    catalog
        .end_of_turn_healing_effects
        .insert(good_eot_heal.id.clone(), good_eot_heal);

    // Parse OnMiss / OnFirstMiss / OnFirstAttackHit / OnFirstAttackMiss / WhenAttackEvaded triggers
    for (sub_str, expected) in [
        ("OnMiss", OnAttackSubTrigger::OnMiss),
        ("OnFirstMiss", OnAttackSubTrigger::OnFirstMiss),
        ("OnFirstAttackHit", OnAttackSubTrigger::OnFirstAttackHit),
        ("OnFirstAttackMiss", OnAttackSubTrigger::OnFirstAttackMiss),
    ] {
        let binding = CombatEffectModifierBinding::from_json(
            &json!({
                "Character": { "Component": "Player" },
                "Chance": 0.75,
                "Modifier": {
                    "AppliesTo": "Target",
                    "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "eff:pct_dot" } },
                    "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": sub_str } }
                }
            }),
            &catalog,
        )
        .unwrap_or_else(|| panic!("parse {sub_str}"));
        assert_eq!(binding.owner, CombatSide::Player);
        assert_eq!(binding.applies_to, RelativeTarget::TargetChar);
        assert_eq!(binding.trigger, CombatEffectTriggerKind::OnAttack(expected));
        assert!((binding.chance - 0.75).abs() < 1e-12);
    }

    let evaded = CombatEffectModifierBinding::from_json(
        &json!({
            "Character": { "Component": "Enemy" },
            "Modifier": {
                "AppliesTo": "Self",
                "Effect": { "Type": "MelvorBase:EndOfTurnHealing", "Data": { "Effect": "eff:good_eot_heal" } },
                "Trigger": { "Type": "MelvorBase:WhenAttacked", "Data": { "Type": "WhenAttackEvaded" } }
            }
        }),
        &catalog,
    )
    .expect("parse WhenAttackEvaded");
    assert_eq!(
        evaded.trigger,
        CombatEffectTriggerKind::WhenAttacked(WhenAttackedSubTrigger::WhenAttackEvaded)
    );

    let src_roll = FormulaRollInput {
        min_hit: 10,
        max_hit: 40,
        current_hp: 100,
        max_hp: 100,
        last_attack_damage_dealt: 100,
    };
    let tgt_roll = FormulaRollInput {
        min_hit: 5,
        max_hit: 20,
        current_hp: 200,
        max_hp: 200,
        last_attack_damage_dealt: 40,
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);
    let mut store = CombatEffectsStore::default();

    let pct_spec = ConfiguredEffectSpec {
        kind: EffectKind::DamageOverTime,
        effect_id: "eff:pct_dot".into(),
        turns: None,
        attacks: None,
        stacks_to_add: None,
        min_stacks: None,
        max_stacks: None,
    };

    // Negative effect blocked by target ward, target immunity, 100% avoidance, and unknown effect ID
    for (ward, immune, avoid, eff_id) in [
        (10, false, 0.0, "eff:pct_dot"),
        (0, true, 0.0, "eff:pct_dot"),
        (0, false, 1.0, "eff:pct_dot"),
        (0, false, 0.0, "eff:does_not_exist"),
    ] {
        let mut s = pct_spec.clone();
        s.effect_id = eff_id.into();
        let outcome = store.apply_effect(
            &catalog,
            &s,
            CombatSide::Player,
            CombatSide::Enemy,
            ward,
            immune,
            avoid,
            src_roll,
            tgt_roll,
            "MelvorBase:Normal",
            false,
            false,
            false,
            &mut rng,
        );
        assert!(!outcome.applied_or_reapplied);
    }

    // Fresh application with percent_damage_dealt_per_proc = 0.25 on 100 damage -> 25/proc
    let fresh = store.apply_effect(
        &catalog,
        &pct_spec,
        CombatSide::Player,
        CombatSide::Enemy,
        0,
        false,
        0.0,
        src_roll,
        tgt_roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng,
    );
    assert!(fresh.applied_or_reapplied);

    // Tick 6 times (100ms = 6 ticks) -> first proc deals exact 25 damage
    let mut procs = Vec::new();
    for _ in 0..6 {
        procs.extend(store.tick_all());
    }
    assert_eq!(procs.len(), 1);
    assert!(matches!(
        &procs[0],
        EffectTickEvent::DealEffectDamage { raw_damage: 25, .. }
    ));

    // Reapply with last_attack_damage_dealt = 120 -> adds 120 * 0.25 = 30 => 55/proc
    let src_roll2 = FormulaRollInput {
        last_attack_damage_dealt: 120,
        ..src_roll
    };
    let reapplied = store.apply_effect(
        &catalog,
        &pct_spec,
        CombatSide::Player,
        CombatSide::Enemy,
        0,
        false,
        0.0,
        src_roll2,
        tgt_roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng,
    );
    assert!(reapplied.applied_or_reapplied);
    let mut procs2 = Vec::new();
    for _ in 0..6 {
        procs2.extend(store.tick_all());
    }
    assert_eq!(procs2.len(), 1);
    assert!(matches!(
        &procs2[0],
        EffectTickEvent::DealEffectDamage { raw_damage: 55, .. }
    ));

    // Bare DoT fallback: fresh = 1, reapply = 2
    let bare_spec = ConfiguredEffectSpec {
        kind: EffectKind::DamageOverTime,
        effect_id: "eff:bare_dot".into(),
        turns: None,
        attacks: None,
        stacks_to_add: None,
        min_stacks: None,
        max_stacks: None,
    };
    assert!(
        store
            .apply_effect(
                &catalog,
                &bare_spec,
                CombatSide::Player,
                CombatSide::Enemy,
                0,
                false,
                0.0,
                src_roll,
                tgt_roll,
                "MelvorBase:Normal",
                false,
                false,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );
    assert!(
        store
            .apply_effect(
                &catalog,
                &bare_spec,
                CombatSide::Player,
                CombatSide::Enemy,
                0,
                false,
                0.0,
                src_roll,
                tgt_roll,
                "MelvorBase:Normal",
                false,
                false,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );

    // EndOfTurnDamage & EndOfTurnHealing missing formulas -> applied_or_reapplied == false
    let bad_eot_dmg_spec = ConfiguredEffectSpec {
        kind: EffectKind::EndOfTurnDamage,
        effect_id: "eff:bad_eot_dmg".into(),
        turns: None,
        attacks: None,
        stacks_to_add: None,
        min_stacks: None,
        max_stacks: None,
    };
    assert!(
        !store
            .apply_effect(
                &catalog,
                &bad_eot_dmg_spec,
                CombatSide::Player,
                CombatSide::Enemy,
                0,
                false,
                0.0,
                src_roll,
                tgt_roll,
                "MelvorBase:Normal",
                false,
                false,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );

    let bad_eot_heal_spec = ConfiguredEffectSpec {
        kind: EffectKind::EndOfTurnHealing,
        effect_id: "eff:bad_eot_heal".into(),
        turns: None,
        attacks: None,
        stacks_to_add: None,
        min_stacks: None,
        max_stacks: None,
    };
    assert!(
        !store
            .apply_effect(
                &catalog,
                &bad_eot_heal_spec,
                CombatSide::Player,
                CombatSide::Player,
                0,
                false,
                0.0,
                src_roll,
                tgt_roll,
                "MelvorBase:Normal",
                false,
                false,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );

    // Valid EndOfTurnDamage (200 * 0.1 = 20) & EndOfTurnHealing (12)
    let good_dmg_spec = ConfiguredEffectSpec {
        kind: EffectKind::EndOfTurnDamage,
        effect_id: "eff:good_eot_dmg".into(),
        turns: None,
        attacks: None,
        stacks_to_add: None,
        min_stacks: None,
        max_stacks: None,
    };
    let good_heal_spec = ConfiguredEffectSpec {
        kind: EffectKind::EndOfTurnHealing,
        effect_id: "eff:good_eot_heal".into(),
        turns: None,
        attacks: None,
        stacks_to_add: None,
        min_stacks: None,
        max_stacks: None,
    };
    assert!(
        store
            .apply_effect(
                &catalog,
                &good_dmg_spec,
                CombatSide::Player,
                CombatSide::Enemy,
                0,
                false,
                0.0,
                src_roll,
                tgt_roll,
                "MelvorBase:Normal",
                false,
                false,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );
    assert!(
        store
            .apply_effect(
                &catalog,
                &good_heal_spec,
                CombatSide::Player,
                CombatSide::Player,
                0,
                false,
                0.0,
                src_roll,
                tgt_roll,
                "MelvorBase:Normal",
                false,
                false,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );
    let enemy_eot = store.on_turn_ended(CombatSide::Enemy, src_roll, tgt_roll, &mut rng);
    assert!(
        enemy_eot
            .iter()
            .any(|e| matches!(e, EffectTickEvent::DealEffectDamage { raw_damage: 20, .. }))
    );
    let player_eot = store.on_turn_ended(CombatSide::Player, src_roll, tgt_roll, &mut rng);
    assert!(
        player_eot
            .iter()
            .any(|e| matches!(e, EffectTickEvent::HealTarget { amount: 12, .. }))
    );
}

#[test]
fn combat_effects_dynamic_char_mods_full_matrix() {
    let mut catalog = GameCatalog::default();
    let mut stack_eff = empty_effect_def("eff:all_mods", true);
    stack_eff.max_stacks = Some(5);
    stack_eff.default_stacks_to_add = Some(2);
    stack_eff.modifiers = vec![
        // MelvorBase:Character
        comp_mod("MelvorBase:Character", "FlatEvasionRating", 10.0),
        comp_mod("MelvorBase:Character", "PercentEvasionRating", 0.10),
        comp_mod_ctx(
            "MelvorBase:Character",
            "FlatPowerRating",
            5.0,
            json!({ "DamageType": "MelvorBase:Fire" }),
        ),
        comp_mod_ctx(
            "MelvorBase:Character",
            "PercentPowerRating",
            0.12,
            json!({ "DamageType": "MelvorBase:Fire" }),
        ),
        comp_mod_ctx(
            "MelvorBase:Character",
            "FlatProtectionRating",
            7.0,
            json!({ "DamageType": "MelvorBase:Fire" }),
        ),
        comp_mod_ctx(
            "MelvorBase:Character",
            "PercentProtectionRating",
            0.08,
            json!({ "DamageType": "MelvorBase:Fire" }),
        ),
        comp_mod("MelvorBase:Character", "FlatMaxHit", 4.0),
        comp_mod("MelvorBase:Character", "PercentMaxHit", 0.05),
        comp_mod("MelvorBase:Character", "FlatMinHit", 3.0),
        comp_mod("MelvorBase:Character", "MinHitBasedOnMaxHit", 0.15),
        comp_mod("MelvorBase:Character", "PercentAccuracyRating", 0.20),
        comp_mod("MelvorBase:Character", "FlatAttackInterval", -100.0),
        comp_mod("MelvorBase:Character", "PercentAttackInterval", -0.05),
        comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 25.0),
        comp_mod("MelvorBase:Character", "PercentMaxHitpoints", 0.10),
        comp_mod("MelvorBase:Character", "DisableLifesteal", 1.0),
        comp_mod("MelvorBase:Character", "PercentDamageTaken", -0.04),
        comp_mod("MelvorBase:Character", "PercentDamageDealt", 0.09),
        comp_mod("MelvorBase:Character", "AttackDamageNegationChance", 0.06),
        comp_mod("MelvorBase:Character", "DoubleWardDamageChance", 0.11),
        comp_mod("MelvorBase:Character", "FlatCriticalHitChance", 0.07),
        comp_mod("MelvorBase:Character", "FlatCriticalHitMultiplier", 0.25),
        comp_mod("MelvorBase:Character", "PercentAttackReflect", 0.13),
        comp_mod_ctx(
            "MelvorBase:Character",
            "FlatCombatStatValue",
            9.0,
            json!({ "CombatStat": "MelvorBase:MeleeStrengthBonus" }),
        ),
        comp_mod_ctx(
            "MelvorBase:Character",
            "PercentCombatStatValue",
            0.14,
            json!({ "CombatStat": "MelvorBase:MeleeStrengthBonus" }),
        ),
        comp_mod_ctx(
            "MelvorBase:Character",
            "FlatCombatLevel",
            2.0,
            json!({ "CombatLevel": "MelvorBase:Strength" }),
        ),
        // Mismatched CombatStyle must be ignored
        comp_mod_ctx(
            "MelvorBase:Character",
            "FlatMaxHit",
            999.0,
            json!({ "CombatStyle": "MelvorBase:Ranged" }),
        ),
        // MelvorBase:Target
        comp_mod("MelvorBase:Target", "FlatHitChance", 0.03),
        comp_mod_ctx(
            "MelvorBase:Target",
            "FlatResistance",
            0.04,
            json!({ "DamageType": "MelvorBase:Fire" }),
        ),
        comp_mod_ctx(
            "MelvorBase:Target",
            "PercentResistance",
            0.06,
            json!({ "DamageType": "MelvorBase:Fire" }),
        ),
        comp_mod("MelvorBase:Target", "PercentDamageTakenFrom", 0.16),
        comp_mod("MelvorBase:Target", "PercentDamageTakenFromAttacks", 0.18),
        comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0),
    ]
    .into();
    catalog
        .stacking_effects
        .insert(stack_eff.id.clone(), stack_eff);

    // Uncharged AttackCharging (stacks=1 < required=3 -> modifier_multiplier == 0.0, skipped)
    let mut charge_eff = empty_effect_def("eff:uncharged", true);
    charge_eff.stacks_required = Some(3);
    charge_eff.default_stacks_to_add = Some(1);
    charge_eff
        .modifiers
        .push(comp_mod("MelvorBase:Character", "FlatMaxHit", 500.0));
    catalog
        .attack_charging_effects
        .insert(charge_eff.id.clone(), charge_eff);

    let mut store = CombatEffectsStore::default();
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(11);
    let roll = FormulaRollInput {
        min_hit: 1,
        max_hit: 10,
        current_hp: 100,
        max_hp: 100,
        last_attack_damage_dealt: 10,
    };
    for (kind, id) in [
        (EffectKind::Stacking, "eff:all_mods"),
        (EffectKind::AttackCharging, "eff:uncharged"),
    ] {
        let spec = ConfiguredEffectSpec {
            kind,
            effect_id: id.into(),
            turns: None,
            attacks: None,
            stacks_to_add: None,
            min_stacks: None,
            max_stacks: None,
        };
        assert!(
            store
                .apply_effect(
                    &catalog,
                    &spec,
                    CombatSide::Player,
                    CombatSide::Player,
                    0,
                    false,
                    0.0,
                    roll,
                    roll,
                    "MelvorBase:Fire",
                    false,
                    false,
                    false,
                    &mut rng,
                )
                .applied_or_reapplied
        );
    }

    let dts = vec![
        "MelvorBase:Fire".to_string(),
        "MelvorBase:Normal".to_string(),
    ];
    let mods = compute_dynamic_char_mods(
        &store,
        CombatSide::Player,
        "MelvorBase:Melee",
        "MelvorBase:Stab",
        "MelvorBase:Fire",
        &dts,
        "MelvorBase:Magic",
        "MelvorBase:MagicStandard",
        "MelvorBase:Water",
    );

    // Every modifier is multiplied by 2 stacks!
    let approx = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "got {a}, expected {b}");
    approx(mods.flat_evasion_rating, 20.0);
    approx(mods.percent_evasion_rating, 0.20);
    approx(
        *mods.flat_power_ratings.get("MelvorBase:Fire").unwrap(),
        10.0,
    );
    approx(
        *mods.percent_power_ratings.get("MelvorBase:Fire").unwrap(),
        0.24,
    );
    approx(
        *mods.flat_protection_ratings.get("MelvorBase:Fire").unwrap(),
        14.0,
    );
    approx(
        *mods
            .percent_protection_ratings
            .get("MelvorBase:Fire")
            .unwrap(),
        0.16,
    );
    assert!(!mods.percent_power_ratings.contains_key("MelvorBase:Normal"));
    approx(mods.flat_max_hit, 8.0); // excludes mismatched Ranged (999) and uncharged (500)
    approx(mods.percent_max_hit, 0.10);
    approx(mods.flat_min_hit, 6.0);
    approx(mods.min_hit_based_on_max_hit, 0.30);
    approx(mods.percent_accuracy_rating, 0.40);
    approx(mods.flat_attack_interval, -200.0);
    approx(mods.percent_attack_interval, -0.10);
    approx(mods.flat_max_hitpoints, 50.0);
    approx(mods.percent_max_hitpoints, 0.20);
    approx(mods.disable_lifesteal, 2.0);
    approx(mods.percent_damage_taken, -0.08);
    approx(mods.percent_damage_dealt, 0.18);
    approx(mods.attack_damage_negation_chance, 0.12);
    approx(mods.double_ward_damage_chance, 0.22);
    approx(mods.flat_crit_chance, 0.14);
    approx(mods.flat_crit_multiplier, 0.50);
    approx(mods.percent_attack_reflect, 0.26);
    approx(
        *mods
            .flat_combat_stats
            .get("MelvorBase:MeleeStrengthBonus")
            .unwrap(),
        18.0,
    );
    approx(
        *mods
            .percent_combat_stats
            .get("MelvorBase:MeleeStrengthBonus")
            .unwrap(),
        0.28,
    );
    approx(
        *mods.flat_combat_levels.get("MelvorBase:Strength").unwrap(),
        4.0,
    );
    approx(mods.flat_hit_chance, 0.06);
    approx(*mods.flat_resistances.get("MelvorBase:Fire").unwrap(), 0.08);
    approx(
        *mods.percent_resistances.get("MelvorBase:Fire").unwrap(),
        0.12,
    );
    approx(mods.percent_damage_taken_from, 0.32);
    approx(mods.percent_damage_taken_from_attacks, 0.36);
    approx(mods.immunity_from, 2.0);

    // Reapply AttackCharging +2 stacks -> reaches stacks_required (3) while attacking, activating +500 FlatMaxHit!
    let charge_reapply = ConfiguredEffectSpec {
        kind: EffectKind::AttackCharging,
        effect_id: "eff:uncharged".into(),
        turns: None,
        attacks: None,
        stacks_to_add: Some(2),
        min_stacks: None,
        max_stacks: None,
    };
    assert!(
        store
            .apply_effect(
                &catalog,
                &charge_reapply,
                CombatSide::Player,
                CombatSide::Player,
                0,
                false,
                0.0,
                roll,
                roll,
                "MelvorBase:Fire",
                false,
                true,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );
    // Further reapply once already at stacks_required returns false
    assert!(
        !store
            .apply_effect(
                &catalog,
                &charge_reapply,
                CombatSide::Player,
                CombatSide::Player,
                0,
                false,
                0.0,
                roll,
                roll,
                "MelvorBase:Fire",
                false,
                true,
                false,
                &mut rng,
            )
            .applied_or_reapplied
    );
    let mods_charged = compute_dynamic_char_mods(
        &store,
        CombatSide::Player,
        "MelvorBase:Melee",
        "MelvorBase:Stab",
        "MelvorBase:Fire",
        &dts,
        "MelvorBase:Magic",
        "MelvorBase:MagicStandard",
        "MelvorBase:Water",
    );
    approx(mods_charged.flat_max_hit, 508.0);
}

// ============================================================================
// 2. skills/agility.rs
// ============================================================================

#[test]
fn agility_invalid_targets_entry_preservation_and_timed_bounds() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items.insert(
        "timed_trophy".into(),
        item("timed_trophy", 50, Default::default()),
    );
    c.items.insert(
        "entry_ticket".into(),
        item("entry_ticket", 1, Default::default()),
    );

    // Technique with difficulty_met_bonuses that speeds up obstacles by 75% once level >= difficulty
    c.agility_techniques.insert(
        "tech_speed".into(),
        AgilityTechnique {
            id: "tech_speed".into(),
            display_name: "Speed".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![comp_mod("MelvorBase:Agility", "PercentInterval", -0.75)],
            training_location: None,
        },
    );
    c.agility_obstacles.insert(
        "obs_slow".into(),
        AgilityObstacle {
            id: "obs_slow".into(),
            display_name: "Slow Obs".into(),
            icon: String::new(),
            base_interval: 2000.0,
            technique: Some("tech_speed".into()),
            difficulty: 2.0,
            damage: 1.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_obstacles.insert(
        "obs_trap".into(),
        AgilityObstacle {
            id: "obs_trap".into(),
            display_name: "Trap Obs".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some("tech_speed".into()),
            difficulty: 5.0,
            damage: 1.0,
            is_trap: true,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path_main".into(),
        AgilityCoursePath {
            id: "path_main".into(),
            display_name: "Main Path".into(),
            obstacles: vec!["obs_slow".into()],
            base_experience: 10.0,
            base_technique_experience: 500.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path_trap".into(),
        AgilityCoursePath {
            id: "path_trap".into(),
            display_name: "Trap Path".into(),
            obstacles: vec!["obs_trap".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path_empty".into(),
        AgilityCoursePath {
            id: "path_empty".into(),
            display_name: "Empty".into(),
            obstacles: vec![],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        "course_timed".into(),
        AgilityCourse {
            id: "course_timed".into(),
            display_name: "Timed Course".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["path_main".into(), "path_trap".into(), "path_empty".into()],
            entry_cost: Some(CostBundle {
                items: vec![ItemQty {
                    item_id: "entry_ticket".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            }),
            completion_rewards: None,
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 800.0,
                chance: 1.0,
                items: vec![ItemQty {
                    item_id: "timed_trophy".into(),
                    quantity: 1,
                }],
            }],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Shop bonus granting 100% EntryCostPreservationChance and 50% RepeatFailedObstacleChance
    let mut sp = shop_unlock("agil_perk", 0);
    sp.provides.bonuses = Some(ModifierBundle {
        component: vec![
            comp_mod("MelvorBase:Agility", "EntryCostPreservationChance", 1.0),
            comp_mod("MelvorBase:Agility", "RepeatFailedObstacleChance", 0.5),
        ],
        ..Default::default()
    });
    c.shop_purchases.insert(sp.id.clone(), sp);
    rebuild_index(&mut c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 10);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile
        .owned_pool
        .bank_quantities
        .insert("entry_ticket".into(), 1);
    profile.shop_purchases.insert("agil_perk".into(), 1);

    let lo = SkillLoadout::default();
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(101);

    // 1. Invalid path_id & empty obstacles -> StopReason::InvalidTarget
    for bad_path in ["nonexistent_path", "path_empty"] {
        let out = simulate_skill_trial(
            &c,
            &profile,
            &lo,
            &SkillActionTarget::Agility {
                course_id: "course_timed".into(),
                path_id: bad_path.into(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(1),
                ..Default::default()
            },
            &mut rng,
        );
        assert_eq!(out.stop_reason, StopReason::InvalidTarget);
    }

    // 2. EntryCostPreservationChance = 1.0 preserves entry_ticket across 4 laps
    let pres_out = simulate_skill_trial(
        &c,
        &profile,
        &lo,
        &SkillActionTarget::Agility {
            course_id: "course_timed".into(),
            path_id: "path_main".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(4),
            enforce_ingredient_stock: true,
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(pres_out.stop_reason, StopReason::ActionsReached);
    assert_eq!(pres_out.actions_completed, 4);
    assert_eq!(pres_out.preservation_procs, 4);
    assert!(pres_out.ingredients_consumed.is_empty());

    // 3. FrozenSnapshot impossible timed_only target -> immediate InvalidTarget
    // Also runs `timed_yield` with RepeatFailedObstacleChance > 0 on `path_trap` (obs_trap 1000ms > 800ms)
    let imp_trap = simulate_skill_trial(
        &c,
        &profile,
        &lo,
        &SkillActionTarget::Agility {
            course_id: "course_timed".into(),
            path_id: "path_trap".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::TargetItemQty {
                item_id: "timed_trophy".into(),
                quantity: 1,
            },
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(imp_trap.stop_reason, StopReason::InvalidTarget);
    assert_eq!(imp_trap.actions_completed, 0);

    // 4. Dynamic mode with skill_level >= skill_level_cap AND technique level (1) < difficulty (2.0) <= cap (10):
    // `timing_can_change` returns true so it runs, levels tech_speed -> 2, triggers -75% interval (2000ms -> 500ms <= 800ms),
    // and wins `timed_trophy`!
    let dyn_out = simulate_skill_trial(
        &c,
        &profile,
        &lo,
        &SkillActionTarget::Agility {
            course_id: "course_timed".into(),
            path_id: "path_main".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::TargetItemQty {
                item_id: "timed_trophy".into(),
                quantity: 1,
            },
            progression_mode: ProgressionMode::Dynamic,
            skill_level_cap: 10, // agility is already at cap (10) so timing_can_change is evaluated!
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(dyn_out.stop_reason, StopReason::TargetItemReached);
    assert_eq!(
        dyn_out.byproducts_produced.get("timed_trophy").copied(),
        Some(1)
    );
    assert!(
        dyn_out
            .final_agility_technique_levels
            .get("tech_speed")
            .copied()
            .unwrap_or(0)
            >= 2
    );
}

#[test]
fn agility_expected_mastery_rewards_multiple_timed_tiers() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items.insert(
        "fast_medal".into(),
        item("fast_medal", 100, Default::default()),
    );
    c.items.insert(
        "slow_medal".into(),
        item("slow_medal", 20, Default::default()),
    );
    cov_fixtures::simple_agility_course(&mut c, "course_m", "obs_m", "tech_m", 10.0);
    {
        let obs = c.agility_obstacles.get_mut("obs_m").unwrap();
        obs.base_interval = 500.0;
        obs.is_trap = true;
        obs.difficulty = 0.0;
    }
    // Shop perk giving 50% RepeatFailedObstacleChance and 100% AvoidDamageChance so `timed_yield`
    // iterates the `probability *= repeat` branch (500ms <= 1500ms) while staying 100% safe!
    let mut sp_m = shop_unlock("mastery_repeat_perk", 0);
    sp_m.provides.bonuses = Some(ModifierBundle {
        component: vec![
            comp_mod("MelvorBase:Agility", "RepeatFailedObstacleChance", 0.5),
            comp_mod("MelvorBase:Agility", "AvoidDamageChance", 1.0),
        ],
        ..Default::default()
    });
    c.shop_purchases.insert(sp_m.id.clone(), sp_m);
    // Add two timed completion reward tiers (unsorted order exercises sort + multi-tier aggregation)
    c.agility_courses
        .get_mut("course_m")
        .unwrap()
        .timed_completion_rewards = vec![
        TimedCompletionReward {
            time_in_ms: 5000.0,
            chance: 1.0,
            items: vec![ItemQty {
                item_id: "slow_medal".into(),
                quantity: 2,
            }],
        },
        TimedCompletionReward {
            time_in_ms: 1500.0,
            chance: 0.5,
            items: vec![ItemQty {
                item_id: "fast_medal".into(),
                quantity: 1,
            }],
        },
    ];
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Agility", "rank_1", 1.0);
    c.mastery_guild_tasks.insert(
        "task_fast_medal".into(),
        MasteryGuildTask {
            id: "task_fast_medal".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: Some("Earn 200 GP of fast medals".into()),
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItemValue",
                "Data": { "Item": "fast_medal", "Currency": GP, "MaxProgress": 200 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    rebuild_index(&mut c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 20);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile
        .shop_purchases
        .insert("mastery_repeat_perk".into(), 1);

    let req = MasteryRushRequest {
        profile,
        skill_id: "MelvorBase:Agility".into(),
        target_rank_id: Some("rank_1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let report = plan_mastery_rush(&c, &req, None, &SimJobToken::new()).expect("mastery rush");
    assert!(report.can_reach_target);
    assert!(report.total_rush_hours > 0.0 && report.total_rush_hours.is_finite());
    assert!(
        report
            .all_tasks
            .iter()
            .any(|t| t.task_id == "task_fast_medal" && t.estimated_hours > 0.0)
    );
}

#[test]
fn agility_shortcuts_skips_dirty_rebuilds_and_zero_tick_guard() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items
        .insert("obs_gem".into(), item("obs_gem", 10, Default::default()));

    // Consumables that deplete on obs0 and obs1 AgilityObstacleAttempted -> sets stats_dirty mid-path!
    let make_attempt_trigger = |obs_id: &str| {
        vec![TypedData {
            kind: "MelvorBase:AgilityObstacleAttempted".into(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Agility", "Component": "Action" },
                "Obstacle": obs_id,
                "MustBeSuccessful": true
            }),
        }]
    };
    c.items.insert(
        "pot_obs0".into(),
        toolbelt_consumable("pot_obs0", "slot0", make_attempt_trigger("obs0"), None),
    );
    c.items.insert(
        "pot_obs1".into(),
        toolbelt_consumable("pot_obs1", "slot1", make_attempt_trigger("obs1"), None),
    );

    c.agility_techniques.insert(
        "tech_a".into(),
        AgilityTechnique {
            id: "tech_a".into(),
            display_name: "Tech A".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![],
            training_location: None,
        },
    );
    for oid in ["obs0", "obs1", "obs2"] {
        c.agility_obstacles.insert(
            oid.into(),
            AgilityObstacle {
                id: oid.into(),
                display_name: oid.into(),
                icon: String::new(),
                base_interval: 1000.0,
                technique: Some("tech_a".into()),
                difficulty: 0.0,
                damage: 0.0,
                is_trap: false,
                shortcut_costs: None,
                shortcut_requirements: vec![],
            },
        );
    }
    let reward_prod = vec![ChanceItemQty {
        item_id: "obs_gem".into(),
        chance: 1.0,
        quantity: 1,
        is_collectable: false,
    }];
    c.agility_course_paths.insert(
        "path3".into(),
        AgilityCoursePath {
            id: "path3".into(),
            display_name: "Path 3".into(),
            obstacles: vec!["obs0".into(), "obs1".into(), "obs2".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: reward_prod.clone(),
        },
    );
    c.agility_course_paths.insert(
        "path2".into(),
        AgilityCoursePath {
            id: "path2".into(),
            display_name: "Path 2".into(),
            obstacles: vec!["obs0".into(), "obs1".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: reward_prod,
        },
    );
    c.agility_courses.insert(
        "course_s".into(),
        AgilityCourse {
            id: "course_s".into(),
            display_name: "Shortcut Course".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["path3".into(), "path2".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Shop perk: 100% DoublingChance, 100% SkipObstacleChance on obs1 only
    let mut sp = shop_unlock("skip_perk", 0);
    sp.provides.bonuses = Some(ModifierBundle {
        component: vec![
            comp_mod("MelvorBase:Agility", "DoublingChance", 1.0),
            comp_mod_ctx(
                "MelvorBase:Agility",
                "SkipObstacleChance",
                1.0,
                json!({ "Obstacle": "obs1" }),
            ),
        ],
        ..Default::default()
    });
    c.shop_purchases.insert(sp.id.clone(), sp);
    rebuild_index(&mut c);

    let mut base_profile = PlayerProfile::default();
    base_profile.set_skill_level("MelvorBase:Agility", 10);
    base_profile.set_skill_level("MelvorBase:Hitpoints", 50);
    base_profile.shop_purchases.insert("skip_perk".into(), 1);
    base_profile
        .owned_pool
        .bank_quantities
        .insert("pot_obs0".into(), 1);
    base_profile
        .owned_pool
        .bank_quantities
        .insert("pot_obs1".into(), 1);

    let mut loadout = SkillLoadout::default();
    loadout.potion = Some(ConsumableSlotConfig::new(
        "pot_obs0",
        DepletionMode::Deplete,
    ));
    loadout.extra_consumables.insert(
        "slot1".into(),
        ConsumableSlotConfig::new("pot_obs1", DepletionMode::Deplete),
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(55);

    // Case A: obs0 shortcutted + obs1 skipped + obs2 runs; stats_dirty rebuild on both obs0 and obs1;
    // 25 laps guarantees current_obstacle_reward lands on obs0, obs1, and obs2 and gets doubled!
    let mut p_shortcut = base_profile.clone();
    p_shortcut.agility_shortcuts.insert("obs0".into());
    let out_a = simulate_skill_trial(
        &c,
        &p_shortcut,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "course_s".into(),
            path_id: "path3".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(25),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out_a.actions_completed, 25);
    assert_eq!(out_a.sub_actions_performed, 25); // only obs2 executed
    assert_eq!(out_a.consumables_consumed.get("pot_obs0").copied(), Some(1));
    assert_eq!(out_a.consumables_consumed.get("pot_obs1").copied(), Some(1));
    assert!(out_a.doubling_procs >= 20);
    assert!(
        out_a
            .byproducts_produced
            .get("obs_gem")
            .copied()
            .unwrap_or(0)
            >= 40
    );

    // Case B: 2-obstacle path where obs0 is shortcutted and obs1 is skipped (last obstacle) ->
    // completed_via_shortcut with course_ticks == 0 hits the 1-tick guard!
    let out_b = simulate_skill_trial(
        &c,
        &p_shortcut,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "course_s".into(),
            path_id: "path2".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(5),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out_b.actions_completed, 5);
    assert_eq!(out_b.sub_actions_performed, 0);
    assert_eq!(out_b.elapsed_ticks, 5);

    // Case C: obs0 NOT shortcutted, obs1 skipped, obs2 runs; stats_dirty rebuild on skipped obs1
    let out_c = simulate_skill_trial(
        &c,
        &base_profile,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "course_s".into(),
            path_id: "path3".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(10),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out_c.actions_completed, 10);
    assert_eq!(out_c.sub_actions_performed, 20); // obs0 + obs2 per lap
    assert_eq!(out_c.consumables_consumed.get("pot_obs0").copied(), Some(1));
    assert_eq!(out_c.consumables_consumed.get("pot_obs1").copied(), Some(1));
}

// ============================================================================
// 3. skills/mod.rs
// ============================================================================

#[test]
fn skills_serde_defaults_target_xp_and_active_bonus_max_hp() {
    // Serde defaults (default_max_duration_hours, default_skill_level_cap, default_true)
    let cfg: SkillSimConfig =
        serde_json::from_str(r#"{"stop_condition":{"Actions":1},"progression_mode":"Dynamic"}"#)
            .expect("deserialize default config");
    assert_eq!(cfg.max_duration_hours, 10_000.0);
    assert_eq!(
        cfg.skill_level_cap,
        mi2_data::requirements::MAX_LIVE_SKILL_LEVEL
    );
    assert!(cfg.stop_on_death);

    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items
        .insert("log1".into(), item("log1", 1, Default::default()));
    c.woodcutting_recipes.insert(
        "tree1".into(),
        WoodcuttingRecipe {
            id: "tree1".into(),
            display_name: "Tree 1".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "log1".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Active astrology & rare bonus events granting FlatMaxHitpoints for compute_max_hp
    c.astrology_bonuses_events.insert(
        "astro_hp".into(),
        AstrologyBonusesEvent {
            id: "astro_hp".into(),
            display_name: "Star Vitality".into(),
            icon: String::new(),
            event_type: "Bonuses".into(),
            chance: 0.1,
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 200.0)],
                ..Default::default()
            }),
            charges: 5,
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    c.rare_bonuses_events.insert(
        "rare_hp".into(),
        RareBonusesEvent {
            id: "rare_hp".into(),
            display_name: "Aurora Vitality".into(),
            icon: String::new(),
            event_type: "Bonuses".into(),
            chance: 0.1,
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 200.0)],
                ..Default::default()
            }),
            charges: 5,
            skill_id: Some("MelvorBase:Agility".into()),
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    cov_fixtures::simple_agility_course(&mut c, "c_hp", "o_hp", "t_hp", 10.0);
    c.agility_obstacles.get_mut("o_hp").unwrap().is_trap = true;
    c.agility_obstacles.get_mut("o_hp").unwrap().damage = 150.0;
    rebuild_index(&mut c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 1);
    profile.set_skill_level("MelvorBase:Agility", 1);
    profile.set_skill_level("MelvorBase:Hitpoints", 10); // base 100 HP < 150 trap damage

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(19);

    // StopCondition::TargetSkillXp (skill_id: None & skill_id: Some)
    let xp_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Woodcutting {
            recipe_id: "tree1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::TargetSkillXp {
                skill_id: None,
                target_xp: 25.0,
            },
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(xp_out.stop_reason, StopReason::TargetXpReached);
    assert!(
        xp_out
            .xp_gained
            .get("MelvorBase:Woodcutting")
            .copied()
            .unwrap_or(0.0)
            >= 25.0
    );

    // Agility with BOTH active_astrology_bonus_event and active_rare_bonus_event -> compute_max_hp gets +400 HP!
    profile.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "astro_hp".into(),
        charges_left: 5,
        is_activated: true,
    });
    profile.active_rare_bonus_events.insert(
        "MelvorBase:Agility".into(),
        ActiveRareBonusEvent {
            event_id: "rare_hp".into(),
            charges_left: 5,
            is_activated: true,
        },
    );
    let hp_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "c_hp".into(),
            path_id: "c_hp_path".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(5),
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(hp_out.stop_reason, StopReason::ActionsReached);
    assert_eq!(hp_out.deaths, 0);
}

#[test]
fn skills_mastery_goals_conditions_and_trigger_filters() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
    ] {
        c.skills
            .insert(id.into(), skill(id, name, id == "MelvorBase:Hitpoints"));
    }
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    for iid in ["log1", "ore1", "bar1", "pelt1", "loot1", "bait1", "trap1"] {
        c.items.insert(iid.into(), item(iid, 5, Default::default()));
    }

    // Woodcutting recipe (100 XP -> levels 1 -> 2 on 1st cut!)
    c.woodcutting_recipes.insert(
        "wc_tree".into(),
        WoodcuttingRecipe {
            id: "wc_tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "log1".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Smithing recipe consuming ore1 (2 steps)
    c.artisan_recipes.insert(
        "sm_bar".into(),
        ArtisanRecipe {
            id: "sm_bar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Bar".into(),
            icon: String::new(),
            category: Some("bars".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 500.0,
            steps: 2,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "ore1".into(),
                    quantity: 2,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "bar1".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // Agility course with GP entry cost (tests ActionSpendCurrency)
    cov_fixtures::simple_agility_course(&mut c, "ag_fee", "ag_obs", "ag_tech", 5.0);
    c.agility_courses.get_mut("ag_fee").unwrap().entry_cost = Some(CostBundle {
        items: vec![],
        currencies: vec![CurrencyQty {
            currency_id: GP.into(),
            quantity: 5,
        }],
    });

    // Thieving recipe with TargetType + GP reward
    c.thieving_recipes.insert(
        "th_npc".into(),
        ThievingRecipe {
            id: "th_npc".into(),
            display_name: "Townie".into(),
            icon: String::new(),
            category: "loc_market".into(),
            recipe_type: Some("MelvorBase:NPC".into()),
            base_experience: 12.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 1,
            perception: 0.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 10,
                max_quantity: 10,
            }),
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "loot1".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Astrology constellation + guaranteed observation event
    c.astrology_observation_events.insert(
        "ev_comet".into(),
        AstrologyObservationEvent {
            id: "ev_comet".into(),
            display_name: "Comet".into(),
            icon: String::new(),
            event_type: "Observation".into(),
            chance: 1.0,
            requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "const_1".into(),
        AstrologyConstellation {
            id: "const_1".into(),
            display_name: "Const 1".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![5],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec!["ev_comet".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Hunting animal (trapless, 100% success)
    c.hunting_animals.insert(
        "hunt_rabbit".into(),
        HuntingAnimal {
            id: "hunt_rabbit".into(),
            display_name: "Rabbit".into(),
            icon: String::new(),
            location: "forest".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 10.0,
            log_to_journal: true,
            base_journal_tracking_experience: 1.0,
            base_journal_trapping_experience: 1.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 500.0,
            base_max_track_interval: 500.0,
            base_min_trap_interval: 500.0,
            base_max_trap_interval: 500.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "pelt1".into(),
                chance: 1.0,
                quantity: 1,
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
        },
    );

    // Mastery guild tasks exercising every targeted goal & condition_goal branch
    let add_task = |c: &mut GameCatalog,
                    id: &str,
                    sid: &str,
                    goal: Option<serde_json::Value>,
                    condition_goal: Option<serde_json::Value>| {
        c.mastery_guild_tasks.insert(
            id.into(),
            MasteryGuildTask {
                id: id.into(),
                skill_id: Some(sid.into()),
                category: "easy".into(),
                custom_description: None,
                goal,
                condition_goal,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    };

    // ActionSpendItem, ActionGainCurrency, ActionSpendCurrency, ExperienceGoal (with float MaxProgress)
    add_task(
        &mut c,
        "t_spend_item",
        "MelvorBase:Smithing",
        Some(
            json!({ "Type": "MelvorBase:ActionSpendItem", "Data": { "Item": "ore1", "MaxProgress": 4 } }),
        ),
        None,
    );
    add_task(
        &mut c,
        "t_gain_gp",
        "MelvorBase:Thieving",
        Some(
            json!({ "Type": "MelvorBase:ActionGainCurrency", "Data": { "Currency": GP, "MaxProgress": 20 } }),
        ),
        None,
    );
    add_task(
        &mut c,
        "t_spend_gp",
        "MelvorBase:Agility",
        Some(
            json!({ "Type": "MelvorBase:ActionSpendCurrency", "Data": { "Currency": GP, "MaxProgress": 10 } }),
        ),
        None,
    );
    add_task(
        &mut c,
        "t_th_type_match",
        "MelvorBase:Thieving",
        Some(
            json!({ "Type": "MelvorBase:ThievingPickpocketTargetType", "Data": { "TargetType": "MelvorBase:NPC", "Location": "loc_market", "MaxProgress": 2 } }),
        ),
        None,
    );
    add_task(
        &mut c,
        "t_th_type_miss",
        "MelvorBase:Thieving",
        Some(
            json!({ "Type": "MelvorBase:ThievingPickpocketTargetType", "Data": { "TargetType": "MelvorBase:Chest", "MaxProgress": 1 } }),
        ),
        None,
    );
    add_task(
        &mut c,
        "t_astro_ev_named",
        "MelvorBase:Astrology",
        Some(
            json!({ "Type": "MelvorBase:AstrologyObserveEvent", "Data": { "Event": "ev_comet", "MaxProgress": 2 } }),
        ),
        None,
    );
    add_task(
        &mut c,
        "t_astro_ev_any",
        "MelvorBase:Astrology",
        Some(json!({ "Type": "MelvorBase:AstrologyObserveEvent", "Data": { "MaxProgress": 2 } })),
        None,
    );
    add_task(
        &mut c,
        "t_astro_ev_wrong_skill",
        "MelvorBase:Woodcutting",
        Some(json!({ "Type": "MelvorBase:AstrologyObserveEvent", "Data": { "MaxProgress": 1 } })),
        None,
    );
    add_task(
        &mut c,
        "t_xp_goal_float",
        "MelvorBase:Woodcutting",
        Some(json!({ "Type": "MelvorBase:ExperienceGoal", "Data": { "MaxProgress": 50.9 } })),
        None,
    );
    // Condition goals: HuntingAnimalStatistic (float Value, 0 Value, bad Value), AstrologyEventStatistic, Level (Experience & Skill)
    add_task(
        &mut c,
        "t_hunt_stat_float",
        "MelvorBase:Hunting",
        None,
        Some(
            json!({ "Type": "MelvorBase:HuntingAnimalStatistic", "Data": { "Animal": "hunt_rabbit", "Statistic": "MelvorBase:AnimalsTrapped", "Value": 2.5 } }),
        ),
    );
    add_task(
        &mut c,
        "t_hunt_stat_zero",
        "MelvorBase:Hunting",
        None,
        Some(
            json!({ "Type": "MelvorBase:HuntingAnimalStatistic", "Data": { "Animal": "hunt_rabbit", "Statistic": "MelvorBase:AnimalsTrapped", "Value": -1.0 } }),
        ),
    );
    add_task(
        &mut c,
        "t_hunt_stat_bad",
        "MelvorBase:Hunting",
        None,
        Some(
            json!({ "Type": "MelvorBase:HuntingAnimalStatistic", "Data": { "Animal": "hunt_rabbit", "Statistic": "MelvorBase:AnimalsTrapped", "Value": "not_a_number" } }),
        ),
    );
    add_task(
        &mut c,
        "t_astro_stat",
        "MelvorBase:Astrology",
        None,
        Some(
            json!({ "Type": "MelvorBase:AstrologyEventStatistic", "Data": { "Event": "ev_comet", "Statistic": "MelvorBase:AstrologyTimesEventObserved", "Value": 2 } }),
        ),
    );
    add_task(
        &mut c,
        "t_level_exp",
        "MelvorBase:Woodcutting",
        None,
        Some(
            json!({ "Type": "MelvorBase:Level", "Data": { "Experience": { "Entity": "MelvorBase:Woodcutting" }, "Level": 2 } }),
        ),
    );
    add_task(
        &mut c,
        "t_level_skill",
        "MelvorBase:Woodcutting",
        None,
        Some(
            json!({ "Type": "MelvorBase:Level", "Data": { "Skill": "MelvorBase:Woodcutting", "Level": 2 } }),
        ),
    );

    // Consumables exercising `trigger_matches` MinQuantity / MaxQuantity / MinRecipeSteps filters
    c.items.insert(
        "pot_max_qty_fail".into(),
        toolbelt_consumable(
            "pot_max_qty_fail",
            "s_maxf",
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Experience" },
                    "MinQuantity": 50.0,
                    "MaxQuantity": 80.0
                }),
            }],
            None,
        ),
    );
    c.items.insert(
        "pot_max_qty_ok".into(),
        toolbelt_consumable(
            "pot_max_qty_ok",
            "s_maxo",
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Experience" },
                    "MinQuantity": 50.0,
                    "MaxQuantity": 150.0
                }),
            }],
            None,
        ),
    );
    c.items.insert(
        "pot_min_steps_fail".into(),
        toolbelt_consumable(
            "pot_min_steps_fail",
            "s_step",
            vec![TypedData {
                kind: "MelvorBase:ArtisanActionPerformed".into(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Smithing", "Component": "Action" },
                    "MinRecipeSteps": 5
                }),
            }],
            None,
        ),
    );
    rebuild_index(&mut c);

    let mut profile = PlayerProfile::default();
    for sid in c.skills.keys() {
        profile.set_skill_level(sid, 1);
    }
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile
        .owned_pool
        .bank_quantities
        .insert("ore1".into(), 100);
    profile
        .owned_pool
        .bank_quantities
        .insert("pot_max_qty_fail".into(), 5);
    profile
        .owned_pool
        .bank_quantities
        .insert("pot_max_qty_ok".into(), 5);
    profile
        .owned_pool
        .bank_quantities
        .insert("pot_min_steps_fail".into(), 5);
    profile.owned_pool.currencies.insert(GP.into(), 1000);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(33);

    // 1. Woodcutting: Level condition goals, ExperienceGoal (float), MinQuantity/MaxQuantity triggers
    let mut wc_lo = SkillLoadout::default();
    wc_lo.extra_consumables.insert(
        "s_maxf".into(),
        ConsumableSlotConfig::new("pot_max_qty_fail", DepletionMode::Deplete),
    );
    wc_lo.extra_consumables.insert(
        "s_maxo".into(),
        ConsumableSlotConfig::new("pot_max_qty_ok", DepletionMode::Deplete),
    );
    let wc_out = simulate_skill_trial(
        &c,
        &profile,
        &wc_lo,
        &SkillActionTarget::Woodcutting {
            recipe_id: "wc_tree".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            progression_mode: ProgressionMode::Dynamic,
            ..Default::default()
        },
        &mut rng,
    );
    fn hint_ids(out: &mi2_sim::skills::SkillTrialOutcome) -> Vec<&str> {
        out.mastery_guild_hints
            .iter()
            .map(|h| h.task_id.as_str())
            .collect()
    }
    assert!(hint_ids(&wc_out).contains(&"t_xp_goal_float"));
    assert!(hint_ids(&wc_out).contains(&"t_level_exp"));
    assert!(hint_ids(&wc_out).contains(&"t_level_skill"));
    assert!(!hint_ids(&wc_out).contains(&"t_astro_ev_wrong_skill"));
    // XP per cut is 100: pot_max_qty_fail (MaxQuantity=80) must NOT consume; pot_max_qty_ok (MaxQuantity=150) MUST consume 2!
    assert_eq!(
        wc_out.consumables_consumed.get("pot_max_qty_fail").copied(),
        None
    );
    assert_eq!(
        wc_out.consumables_consumed.get("pot_max_qty_ok").copied(),
        Some(2)
    );

    // 2. Smithing: ActionSpendItem + MinRecipeSteps filter mismatch (2 < 5)
    let mut sm_lo = SkillLoadout::default();
    sm_lo.extra_consumables.insert(
        "s_step".into(),
        ConsumableSlotConfig::new("pot_min_steps_fail", DepletionMode::Deplete),
    );
    let sm_out = simulate_skill_trial(
        &c,
        &profile,
        &sm_lo,
        &SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "sm_bar".into(),
            alternative_reward_mode_id: None,
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng,
    );
    assert!(hint_ids(&sm_out).contains(&"t_spend_item"));
    assert_eq!(
        sm_out
            .consumables_consumed
            .get("pot_min_steps_fail")
            .copied(),
        None
    );

    // 3. Agility: ActionSpendCurrency
    let ag_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "ag_fee".into(),
            path_id: "ag_fee_path".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng,
    );
    assert!(hint_ids(&ag_out).contains(&"t_spend_gp"));

    // 4. Thieving: ActionGainCurrency + ThievingPickpocketTargetType (match vs miss)
    let th_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Thieving {
            recipe_id: "th_npc".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng,
    );
    assert!(hint_ids(&th_out).contains(&"t_gain_gp"));
    assert!(hint_ids(&th_out).contains(&"t_th_type_match"));
    assert!(!hint_ids(&th_out).contains(&"t_th_type_miss"));

    // 5. Astrology: AstrologyObserveEvent (named & any) + AstrologyEventStatistic
    let ast_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "const_1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng,
    );
    assert!(hint_ids(&ast_out).contains(&"t_astro_ev_named"));
    assert!(hint_ids(&ast_out).contains(&"t_astro_ev_any"));
    assert!(hint_ids(&ast_out).contains(&"t_astro_stat"));

    // 6. Hunting: HuntingAnimalStatistic with float Value (2.5 -> 2), zero/bad ignored
    let hunt_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Hunting {
            animal_id: "hunt_rabbit".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng,
    );
    assert!(hint_ids(&hunt_out).contains(&"t_hunt_stat_float"));
    assert!(!hint_ids(&hunt_out).contains(&"t_hunt_stat_zero"));
    assert!(!hint_ids(&hunt_out).contains(&"t_hunt_stat_bad"));
}

// ============================================================================
// 4. chain/access.rs
// ============================================================================

#[test]
fn chain_access_thieving_potion_toolbelt_and_or_precedence() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        skill("MelvorBase:Thieving", "Thieving", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    for gid in ["gem_potion_2", "gem_toolbelt", "gem_or_perm", "gem_or_keys"] {
        c.items
            .insert(gid.into(), item(gid, 50, Default::default()));
    }

    let th_trigger = vec![TypedData {
        kind: "MelvorBase:ThievingActionPerformed".into(),
        data: json!({ "Component": { "Entity": "MelvorBase:Thieving", "Component": "Action" } }),
    }];
    for (id, slot) in [
        ("thief_elixir", "slot_pot"),
        ("key_a", "slot_a"),
        ("key_b", "slot_b"),
    ] {
        c.items.insert(
            id.into(),
            toolbelt_consumable(id, slot, th_trigger.clone(), None),
        );
        c.shop_purchases.insert(
            format!("buy_{id}"),
            shop_selling(&format!("buy_{id}"), id, 1),
        );
    }

    let make_th_recipe =
        |id: &str, drop_id: &str, access_requirements: Vec<Requirement>| ThievingRecipe {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            category: "loc1".into(),
            recipe_type: Some("MelvorBase:Chest".into()),
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: drop_id.into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements,
            display_requirements: vec![],
        };

    let req_tb = |item_id: &str, quantity: u32, is_or: bool| Requirement {
        is_or,
        kind: RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Thieving".into(),
            item_id: item_id.into(),
            quantity,
        },
    };

    // 1. Potion-slot AND requirement with quantity = 2
    c.thieving_recipes.insert(
        "r_potion_2".into(),
        make_th_recipe(
            "r_potion_2",
            "gem_potion_2",
            vec![req_tb("thief_elixir", 2, false)],
        ),
    );
    // 2. Bare toolbelt AND requirement
    c.thieving_recipes.insert(
        "r_toolbelt".into(),
        make_th_recipe(
            "r_toolbelt",
            "gem_toolbelt",
            vec![req_tb("key_a", 1, false)],
        ),
    );
    // 3. OR requirement: thief_elixir OR Level(Thieving, 1) -> permanently_met!
    c.thieving_recipes.insert(
        "r_or_perm".into(),
        make_th_recipe(
            "r_or_perm",
            "gem_or_perm",
            vec![
                req_tb("thief_elixir", 1, true),
                Requirement {
                    is_or: true,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Thieving".into(),
                        level: 1,
                    },
                },
            ],
        ),
    );
    // 4. OR requirement: key_a OR key_b (used for SelfSustain preference, explicit_modes preference, & fallback)
    c.thieving_recipes.insert(
        "r_or_keys".into(),
        make_th_recipe(
            "r_or_keys",
            "gem_or_keys",
            vec![req_tb("key_a", 1, true), req_tb("key_b", 1, true)],
        ),
    );
    rebuild_index(&mut c);

    let run =
        |profile: PlayerProfile, item_id: &str, overrides: BTreeMap<String, ChainNodeOverride>| {
            let mut req = ChainRequest::new(
                profile.clone(),
                ChainTarget::Item {
                    item_id: item_id.into(),
                },
            );
            req.mode = CalcMode::TargetQuantity(5);
            req.objective = ObjectiveMetric::FastestTime;
            req.denominator = RateDenominator::WallClockMax;
            req.node_overrides = overrides;
            req.stage1_trials = 8;
            req.stage2_trials = 8;
            let runner = SimRunner::new(Arc::new(c.clone()), profile);
            runner
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .expect("chain run")
        };

    let base_profile = || {
        let mut p = PlayerProfile::default();
        p.set_skill_level("MelvorBase:Thieving", 10);
        p.set_skill_level("MelvorBase:Hitpoints", 50);
        p.owned_pool.currencies.insert(GP.into(), 10_000);
        p
    };

    // Case 1: Potion slot access consumable with quantity=2 -> promoted to SelfSustain & procured!
    // Hits configured_consumable_slot(Potion), set_slot_mode(Potion), thieving_self_sustain_access_consumables(Potion), apply_self_sustain_min_qty.
    {
        let mut p = base_profile();
        let mut lo = SkillLoadout::default();
        lo.potion = Some(ConsumableSlotConfig::new(
            "thief_elixir",
            DepletionMode::Deplete,
        ));
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let rep = run(p, "gem_potion_2", BTreeMap::new());
        assert!(
            collect_nodes(&rep)
                .iter()
                .any(|n| n.item_id == "thief_elixir"),
            "expected thief_elixir child procurement node"
        );
    }

    // Case 1b: Potion with quantity_override is NOT auto-promoted (hits configured_consumable_slot early None)
    {
        let mut p = base_profile();
        p.owned_pool
            .bank_quantities
            .insert("thief_elixir".into(), 20);
        let mut lo = SkillLoadout::default();
        let mut pot = ConsumableSlotConfig::new("thief_elixir", DepletionMode::Deplete);
        pot.quantity_override = Some(10);
        lo.potion = Some(pot);
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let rep = run(p, "gem_potion_2", BTreeMap::new());
        assert!(
            !collect_nodes(&rep)
                .iter()
                .any(|n| n.item_id == "thief_elixir"),
            "quantity_override potion must not be auto-promoted"
        );
    }

    // Case 2: Bare toolbelt slot -> hits set_slot_mode(Toolbelt)
    {
        let mut p = base_profile();
        let mut lo = SkillLoadout::default();
        lo.toolbelt.insert("slot_a".into(), "key_a".into());
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let rep = run(p, "gem_toolbelt", BTreeMap::new());
        assert!(collect_nodes(&rep).iter().any(|n| n.item_id == "key_a"));
    }

    // Case 2b: Extra consumable slot -> hits set_slot_mode(Extra)
    {
        let mut p = base_profile();
        let mut lo = SkillLoadout::default();
        lo.extra_consumables.insert(
            "slot_a".into(),
            ConsumableSlotConfig::new("key_a", DepletionMode::Deplete),
        );
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let rep = run(p, "gem_toolbelt", BTreeMap::new());
        assert!(collect_nodes(&rep).iter().any(|n| n.item_id == "key_a"));
    }

    // Case 3: OR requirement permanently met by Level(1) -> hits is_depletable_consumable_on_loadout(Potion) & permanently_met
    {
        let mut p = base_profile();
        let mut lo = SkillLoadout::default();
        lo.potion = Some(ConsumableSlotConfig::new(
            "thief_elixir",
            DepletionMode::Deplete,
        ));
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let rep = run(p, "gem_or_perm", BTreeMap::new());
        assert!(
            !collect_nodes(&rep)
                .iter()
                .any(|n| n.item_id == "thief_elixir"),
            "permanently met OR branch should not procure thief_elixir"
        );
    }

    // Case 4: OR requirement with key_a in SelfSustain (Potion) and key_b in Deplete (Extra) -> prefers SelfSustain only
    {
        let mut p = base_profile();
        let mut lo = SkillLoadout::default();
        lo.potion = Some(ConsumableSlotConfig::new(
            "key_a",
            DepletionMode::SelfSustain,
        ));
        lo.extra_consumables.insert(
            "slot_b".into(),
            ConsumableSlotConfig::new("key_b", DepletionMode::Deplete),
        );
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let rep = run(p, "gem_or_keys", BTreeMap::new());
        let items: Vec<&str> = collect_nodes(&rep)
            .into_iter()
            .map(|n| n.item_id.as_str())
            .collect();
        assert!(items.contains(&"key_a"));
        assert!(!items.contains(&"key_b"));
    }

    // Case 5: OR requirement with explicit consumable_modes override on key_a -> promotes non-overridden key_b
    {
        let mut p = base_profile();
        let mut lo = SkillLoadout::default();
        lo.toolbelt.insert("slot_a".into(), "key_a".into());
        lo.toolbelt.insert("slot_b".into(), "key_b".into());
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let mut ov = ChainNodeOverride::default();
        ov.consumable_modes
            .insert("key_a".into(), DepletionMode::Deplete);
        let mut overrides = BTreeMap::new();
        overrides.insert("gem_or_keys".into(), ov);
        let rep = run(p, "gem_or_keys", overrides);
        let items: Vec<&str> = collect_nodes(&rep)
            .into_iter()
            .map(|n| n.item_id.as_str())
            .collect();
        assert!(items.contains(&"key_b"));
        assert!(!items.contains(&"key_a"));
    }

    // Case 6: OR requirement with NO overrides and NO SelfSustain -> records & promotes all candidates
    {
        let mut p = base_profile();
        let mut lo = SkillLoadout::default();
        lo.toolbelt.insert("slot_a".into(), "key_a".into());
        lo.toolbelt.insert("slot_b".into(), "key_b".into());
        p.skill_loadouts.insert("MelvorBase:Thieving".into(), lo);
        let rep = run(p, "gem_or_keys", BTreeMap::new());
        let items: Vec<&str> = collect_nodes(&rep)
            .into_iter()
            .map(|n| n.item_id.as_str())
            .collect();
        assert!(items.contains(&"key_a"));
        assert!(items.contains(&"key_b"));
    }
}

#[test]
fn chain_access_skill_requirement_groups_and_finite_probe_normalization() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Beastcrafting", "Beastcrafting"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
    ] {
        c.skills
            .insert(id.into(), skill(id, name, id == "MelvorBase:Hitpoints"));
    }
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    for iid in [
        "log_wc",
        "bar_sm",
        "hide_bc",
        "astral_shard",
        "food_ck",
        "pot_hb",
        "ash_fm",
        "pelt_hu",
        "ing_raw",
    ] {
        c.items.insert(iid.into(), item(iid, 5, Default::default()));
    }

    // One consumable toolbelt item per skill so `loadout_has_consumable_slots` is true and
    // Woodcutting requires ToolbeltItemEquipped(quantity = 2) in bare toolbelt -> hits normalize_skill_for_finite_probe!
    let wc_oil_trigger = vec![TypedData {
        kind: "MelvorBase:WoodcuttingActionPerformed".into(),
        data: json!({ "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Action" } }),
    }];
    c.items.insert(
        "axe_oil".into(),
        toolbelt_consumable("axe_oil", "slot_wc", wc_oil_trigger, None),
    );
    c.shop_purchases.insert(
        "buy_axe_oil".into(),
        shop_selling("buy_axe_oil", "axe_oil", 1),
    );
    c.items.insert(
        "skill_charm".into(),
        toolbelt_consumable("skill_charm", "slot_gen", vec![], None),
    );

    c.woodcutting_recipes.insert(
        "r_wc".into(),
        WoodcuttingRecipe {
            id: "r_wc".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "log_wc".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    item_id: "axe_oil".into(),
                    quantity: 2,
                },
            }],
            display_requirements: vec![],
        },
    );

    // Smithing + Sacrificial Anvil reward mode with unlock requirement
    c.sacrificial_anvil_reward_modes.insert(
        "anvil_xp".into(),
        SacrificialAnvilRewardMode {
            id: "anvil_xp".into(),
            display_name: "Anvil XP".into(),
            unlock_requirements: vec![req_level("MelvorBase:Smithing", 1)],
            bonus_xp_weight: 1.0,
            bonus_xp_multiplier: 3.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 0.0,
            collectable_weight: 0.0,
            collectables: vec![],
            allowed_categories: vec![],
            disallowed_categories: vec![],
        },
    );
    c.artisan_recipes.insert(
        "r_sm".into(),
        ArtisanRecipe {
            id: "r_sm".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Smelt".into(),
            icon: String::new(),
            category: Some("bars".into()),
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "bar_sm".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // Beastcrafting + Astral Offerings reward mode with unlock requirement
    c.astral_offerings_reward_modes.insert(
        "astral_xp".into(),
        AstralOfferingsRewardMode {
            id: "astral_xp".into(),
            display_name: "Astral".into(),
            unlock_requirements: vec![req_level("MelvorBase:Beastcrafting", 1)],
            rewards: vec![AstralOfferingsReward {
                item_id: "astral_shard".into(),
                quantity: 1,
                min_level: 1,
                max_level: 99,
            }],
            allowed_categories: vec![],
            disallowed_categories: vec![],
        },
    );
    c.artisan_recipes.insert(
        "r_bc".into(),
        ArtisanRecipe {
            id: "r_bc".into(),
            skill_id: "MelvorBase:Beastcrafting".into(),
            display_name: "Craft Hide".into(),
            icon: String::new(),
            category: Some("hides".into()),
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "hide_bc".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    c.cooking_recipes.insert(
        "r_ck".into(),
        CookingRecipe {
            id: "r_ck".into(),
            display_name: "Cook".into(),
            icon: String::new(),
            category: Some("meals".into()),
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            difficulty: 0.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "food_ck".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "r_hb".into(),
        HerbloreRecipe {
            id: "r_hb".into(),
            display_name: "Brew".into(),
            icon: String::new(),
            category: Some("potions".into()),
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 100.0,
            base_preparing_interval: 250.0,
            base_heating_interval: 250.0,
            base_stirring_interval: 250.0,
            base_bottling_interval: 250.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "pot_hb".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.firemaking_recipes.insert(
        "r_fm".into(),
        FiremakingRecipe {
            id: "r_fm".into(),
            display_name: "Burn".into(),
            icon: String::new(),
            category: Some("logs".into()),
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "ash_fm".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.hunting_animals.insert(
        "r_hu".into(),
        HuntingAnimal {
            id: "r_hu".into(),
            display_name: "Hare".into(),
            icon: String::new(),
            location: "forest".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 100.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 500.0,
            base_max_track_interval: 500.0,
            base_min_trap_interval: 500.0,
            base_max_trap_interval: 500.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "pelt_hu".into(),
                chance: 1.0,
                quantity: 1,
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
        },
    );
    cov_fixtures::simple_agility_course(&mut c, "r_ag", "o_ag", "t_ag", 10.0);
    c.agility_course_paths
        .get_mut("r_ag_path")
        .unwrap()
        .base_experience = 100.0;
    c.astrology_constellations.insert(
        "r_as".into(),
        AstrologyConstellation {
            id: "r_as".into(),
            display_name: "Star".into(),
            icon: String::new(),
            category: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 1,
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
    rebuild_index(&mut c);

    let mut profile = PlayerProfile::default();
    for sid in c.skills.keys() {
        profile.set_skill_level(sid, 1);
    }
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile
        .owned_pool
        .bank_quantities
        .insert("axe_oil".into(), 20);
    profile
        .owned_pool
        .bank_quantities
        .insert("skill_charm".into(), 5);
    profile.owned_pool.currencies.insert(GP.into(), 10_000);

    // Bare toolbelt on Woodcutting (2 slots so initial gate passes while remaining bare toolbelt;
    // triggers normalize_skill_for_finite_probe quantity > 1!)
    let mut wc_lo = SkillLoadout::default();
    wc_lo.toolbelt.insert("slot_wc_1".into(), "axe_oil".into());
    wc_lo.toolbelt.insert("slot_wc_2".into(), "axe_oil".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Woodcutting".into(), wc_lo);

    // Toolbelt consumable slot populated on every other skill so skill_target_requirement_groups runs!
    for sid in [
        "MelvorBase:Smithing",
        "MelvorBase:Beastcrafting",
        "MelvorBase:Cooking",
        "MelvorBase:Herblore",
        "MelvorBase:Firemaking",
        "MelvorBase:Hunting",
        "MelvorBase:Agility",
        "MelvorBase:Astrology",
    ] {
        let mut lo = SkillLoadout::default();
        lo.toolbelt.insert("slot_gen".into(), "skill_charm".into());
        profile.skill_loadouts.insert(sid.into(), lo);
    }

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let goals: Vec<(&str, SkillActionTarget)> = vec![
        (
            "MelvorBase:Woodcutting",
            SkillActionTarget::Woodcutting {
                recipe_id: "r_wc".into(),
            },
        ),
        (
            "MelvorBase:Smithing",
            SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Smithing".into(),
                recipe_id: "r_sm".into(),
                alternative_reward_mode_id: Some("anvil_xp".into()),
            },
        ),
        (
            "MelvorBase:Beastcrafting",
            SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Beastcrafting".into(),
                recipe_id: "r_bc".into(),
                alternative_reward_mode_id: Some("astral_xp".into()),
            },
        ),
        (
            "MelvorBase:Cooking",
            SkillActionTarget::Cooking {
                recipe_id: "r_ck".into(),
            },
        ),
        (
            "MelvorBase:Herblore",
            SkillActionTarget::Herblore {
                recipe_id: "r_hb".into(),
            },
        ),
        (
            "MelvorBase:Firemaking",
            SkillActionTarget::Firemaking {
                recipe_id: "r_fm".into(),
            },
        ),
        (
            "MelvorBase:Hunting",
            SkillActionTarget::Hunting {
                animal_id: "r_hu".into(),
            },
        ),
        (
            "MelvorBase:Agility",
            SkillActionTarget::Agility {
                course_id: "r_ag".into(),
                path_id: "r_ag_path".into(),
            },
        ),
        (
            "MelvorBase:Astrology",
            SkillActionTarget::Astrology {
                constellation_id: "r_as".into(),
            },
        ),
    ];

    for (skill_id, target) in goals {
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: skill_id.into(),
                level: 2,
                pin: Some(ChainTarget::SkillAction(target)),
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: Default::default(),
            deep: false,
        };
        let rep = plan_route(&runner, &req, &SimJobToken::new())
            .unwrap_or_else(|e| panic!("plan_route failed for {skill_id}: {e:?}"));
        let fastest = rep
            .fastest
            .unwrap_or_else(|| panic!("no fastest route for {skill_id}"));
        assert!(fastest.hours > 0.0 && fastest.hours.is_finite());
        let final_lvl = fastest.final_levels.get(skill_id).copied().unwrap_or(0);
        assert!(
            final_lvl >= 2,
            "expected {skill_id} final level >= 2, got {final_lvl}"
        );
        if skill_id == "MelvorBase:Smithing" {
            // SacrificialAnvilRewardMode 3x bonus XP multiplier jumps past level 2 on first craft
            assert!(
                final_lvl >= 3,
                "expected anvil bonus XP jump, got {final_lvl}"
            );
        }
    }
}

// ============================================================================
// 5. stats.rs
// ============================================================================

#[test]
fn stats_rng_builders_group_c_and_context_fallbacks() {
    // 1. Xoshiro256StarStar deterministic sequence & roll_chance bounds
    let mut r1 = Xoshiro256StarStar::from_seed(12345);
    let mut r2 = Xoshiro256StarStar::from_seed(12345);
    let seq1: Vec<u64> = (0..5).map(|_| r1.next_u64()).collect();
    let seq2: Vec<u64> = (0..5).map(|_| r2.next_u64()).collect();
    assert_eq!(seq1, seq2);
    assert_ne!(seq1[0], seq1[1]);
    for _ in 0..8 {
        let d = r1.next_double();
        assert!((0.0..1.0).contains(&d));
    }
    assert!(!r1.roll_chance(0.0));
    assert!(!r1.roll_chance(-0.5));
    assert!(r1.roll_chance(1.0));
    assert!(r1.roll_chance(1.5));

    // 2. ModifierContext fluent builders (with_spell, with_rune, with_element, etc.)
    let built = ModifierContext::for_combat()
        .with_combat_style("MelvorBase:Magic")
        .with_attack_stance("MelvorBase:MagicStandard")
        .with_spell("spell_fire")
        .with_rune("rune_fire")
        .with_element("MelvorBase:Fire")
        .with_combat_area("area_volcano")
        .with_fighting_slayer_task(true)
        .with_hunting_animal("animal_elk")
        .with_displace_global_buffs(true);
    assert_eq!(built.spell_id.as_deref(), Some("spell_fire"));
    assert_eq!(built.rune_id.as_deref(), Some("rune_fire"));
    assert_eq!(built.element.as_deref(), Some("MelvorBase:Fire"));
    assert_eq!(built.combat_area_id.as_deref(), Some("area_volcano"));
    assert!(built.fighting_slayer_task);
    assert_eq!(built.hunting_animal_id.as_deref(), Some("animal_elk"));
    assert_eq!(built.displace_global_buffs, Some(true));

    // 3. Synthetic catalog with all 10 recipe tables + shop bonuses testing:
    // - compute_group_c (normal, clamped > 1.0, clamped < 0.0)
    // - Farming/GrainMill cross-fallbacks
    // - skill_id: None + recipe_id: Some(...) across all 10 tables
    // - MelvorBase:RanchingAction Animal context (ranching_animal_id vs recipe_id fallback)
    // - extra_context custom key matching (match, mismatch, non-string)
    // - CharacterUsingStance condition (Player, Enemy, unspecified)
    // - SchemaWarning (UnknownCondition, UnknownScaling) + Level scaling (Skill & missing entity)
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Farming".into(),
        skill("MelvorBase:Farming", "Farming", false),
    );
    c.skills.insert(
        "MelvorBase:Attack".into(),
        skill("MelvorBase:Attack", "Attack", true),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items
        .insert("dummy".into(), item("dummy", 1, Default::default()));

    c.woodcutting_recipes.insert(
        "rec_wc".into(),
        WoodcuttingRecipe {
            id: "rec_wc".into(),
            display_name: "WC".into(),
            icon: String::new(),
            category: Some("cat_wc".into()),
            subcategory: Some("sub_wc".into()),
            base_experience: 1.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "dummy".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mining_recipes.insert(
        "rec_mn".into(),
        MiningRecipe {
            id: "rec_mn".into(),
            display_name: "MN".into(),
            icon: String::new(),
            category: Some("cat_mn".into()),
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "dummy".into(),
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
    c.fishing_recipes.insert(
        "rec_fs".into(),
        FishingRecipe {
            id: "rec_fs".into(),
            display_name: "FS".into(),
            icon: String::new(),
            location: "loc_fs".into(),
            subcategory: Some("sub_fs".into()),
            base_experience: 1.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "rec_ar".into(),
        ArtisanRecipe {
            id: "rec_ar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "AR".into(),
            icon: String::new(),
            category: Some("cat_ar".into()),
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.cooking_recipes.insert(
        "rec_ck".into(),
        CookingRecipe {
            id: "rec_ck".into(),
            display_name: "CK".into(),
            icon: String::new(),
            category: Some("cat_ck".into()),
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1000.0,
            difficulty: 0.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "rec_hb".into(),
        HerbloreRecipe {
            id: "rec_hb".into(),
            display_name: "HB".into(),
            icon: String::new(),
            category: Some("cat_hb".into()),
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 1.0,
            base_preparing_interval: 250.0,
            base_heating_interval: 250.0,
            base_stirring_interval: 250.0,
            base_bottling_interval: 250.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.firemaking_recipes.insert(
        "rec_fm".into(),
        FiremakingRecipe {
            id: "rec_fm".into(),
            display_name: "FM".into(),
            icon: String::new(),
            category: Some("cat_fm".into()),
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "rec_th".into(),
        ThievingRecipe {
            id: "rec_th".into(),
            display_name: "TH".into(),
            icon: String::new(),
            category: "cat_th".into(),
            recipe_type: Some("type_th".into()),
            base_experience: 1.0,
            base_interval: 1000.0,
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
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "rec_fa".into(),
        FarmingRecipe {
            id: "rec_fa".into(),
            display_name: "FA".into(),
            icon: String::new(),
            category: "cat_fa".into(),
            base_experience: 1.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "dummy".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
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
    c.grain_mill_recipes.insert(
        "rec_gm".into(),
        GrainMillRecipe {
            id: "rec_gm".into(),
            display_name: "GM".into(),
            icon: String::new(),
            category: Some("cat_gm".into()),
            base_experience: 1.0,
            product: ItemQty {
                item_id: "dummy".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Build modifiers that match each inferred category/location/recipe_type + ranching + extra_context + stance + warnings
    let mut mods: Vec<ComponentModifier> = vec![
        // Group C test stats
        comp_mod("Test:Chance", "Flat", 0.10),
        comp_mod("Test:Chance", "Increased", 0.50),
        comp_mod("Test:Chance", "BigFlat", 2.0),
        comp_mod("Test:Chance", "NegFlat", -2.0),
        // Inferred category/location/recipe_type probes
        comp_mod_ctx(
            "Test:Probe",
            "Hit",
            1.0,
            json!({ "Category": "cat_wc", "Subcategory": "sub_wc" }),
        ),
        comp_mod_ctx("Test:Probe", "Hit", 2.0, json!({ "Category": "cat_mn" })),
        comp_mod_ctx(
            "Test:Probe",
            "Hit",
            3.0,
            json!({ "Location": "loc_fs", "Subcategory": "sub_fs" }),
        ),
        comp_mod_ctx("Test:Probe", "Hit", 4.0, json!({ "Category": "cat_ar" })),
        comp_mod_ctx("Test:Probe", "Hit", 5.0, json!({ "Category": "cat_ck" })),
        comp_mod_ctx("Test:Probe", "Hit", 6.0, json!({ "Category": "cat_hb" })),
        comp_mod_ctx("Test:Probe", "Hit", 7.0, json!({ "Category": "cat_fm" })),
        comp_mod_ctx(
            "Test:Probe",
            "Hit",
            8.0,
            json!({ "Category": "cat_th", "Location": "cat_th", "RecipeType": "type_th" }),
        ),
        comp_mod_ctx("Test:Probe", "Hit", 9.0, json!({ "Category": "cat_fa" })),
        comp_mod_ctx("Test:Probe", "Hit", 10.0, json!({ "Category": "cat_gm" })),
        // RanchingAction Animal filter
        comp_mod_ctx(
            "MelvorBase:RanchingAction",
            "Speed",
            0.25,
            json!({ "Animal": "cow" }),
        ),
        // extra_context custom key (string match vs non-string reject)
        comp_mod_ctx("Test:Extra", "Match", 7.0, json!({ "CustomTag": "alpha" })),
        comp_mod_ctx("Test:Extra", "BadVal", 99.0, json!({ "CustomTag": 123 })),
    ];

    // CharacterUsingStance conditions: Player, Enemy, and unspecified
    let mut m_stance_p = comp_mod("Test:Stance", "PlayerHit", 11.0);
    m_stance_p.condition = Some(TypedData {
        kind: "MelvorBase:CharacterUsingStance".into(),
        data: json!({
            "Stance": "MelvorBase:Stab",
            "Component": { "Component": "Player" }
        }),
    });
    let mut m_stance_e = comp_mod("Test:Stance", "EnemyHit", 13.0);
    m_stance_e.condition = Some(TypedData {
        kind: "MelvorBase:CharacterUsingStance".into(),
        data: json!({
            "Stance": "MelvorBase:Crush",
            "Component": { "Component": "Enemy" }
        }),
    });
    let mut m_stance_any = comp_mod("Test:Stance", "AnyHit", 17.0);
    m_stance_any.condition = Some(TypedData {
        kind: "MelvorBase:CharacterUsingStance".into(),
        data: json!({ "Stance": "MelvorBase:Stab" }),
    });
    // UnknownCondition -> SchemaWarningKind::UnknownCondition (value 0)
    let mut m_bad_cond = comp_mod("Test:Warn", "BadCond", 50.0);
    m_bad_cond.condition = Some(TypedData {
        kind: "MelvorBase:FutureMysteryCondition".into(),
        data: json!({}),
    });
    // Level scaling via `Skill` key (Attack lv 5 -> 2.0 * 5 = 10.0) & missing entity (0.0)
    let mut m_scale_skill = comp_mod("Test:Scale", "BySkill", 2.0);
    m_scale_skill.scaling = Some(TypedData {
        kind: "MelvorBase:Level".into(),
        data: json!({ "Skill": "MelvorBase:Attack" }),
    });
    let mut m_scale_none = comp_mod("Test:Scale", "NoEntity", 5.0);
    m_scale_none.scaling = Some(TypedData {
        kind: "MelvorBase:Level".into(),
        data: json!({}),
    });
    // UnknownScaling -> SchemaWarningKind::UnknownScaling (defaults to 1.0 -> 3.0)
    let mut m_bad_scale = comp_mod("Test:Scale", "BadScale", 3.0);
    m_bad_scale.scaling = Some(TypedData {
        kind: "MelvorBase:FutureMysteryScaling".into(),
        data: json!({}),
    });
    mods.extend([
        m_stance_p,
        m_stance_e,
        m_stance_any,
        m_bad_cond,
        m_scale_skill,
        m_scale_none,
        m_bad_scale,
    ]);

    let mut sp = shop_unlock("stats_probe_shop", 0);
    sp.provides.bonuses = Some(ModifierBundle {
        component: mods,
        ..Default::default()
    });
    c.shop_purchases.insert(sp.id.clone(), sp);
    rebuild_index(&mut c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Attack", 5);
    profile.shop_purchases.insert("stats_probe_shop".into(), 1);
    let lo = SkillLoadout::default();

    // Test all 10 recipe_id inferences when skill_id is None!
    for (rid, expected) in [
        ("rec_wc", 1.0),
        ("rec_mn", 2.0),
        ("rec_fs", 3.0),
        ("rec_ar", 4.0),
        ("rec_ck", 5.0),
        ("rec_hb", 6.0),
        ("rec_fm", 7.0),
        ("rec_th", 8.0),
        ("rec_fa", 9.0),
        ("rec_gm", 10.0),
    ] {
        let mut ctx = ModifierContext::default();
        ctx.recipe_id = Some(rid.into());
        let st = aggregate_stats(&c, &profile, &lo, &ctx);
        assert!(
            (st.component_value("Test:Probe", "Hit") - expected).abs() < 1e-9,
            "rid={rid} got={} expected={expected}",
            st.component_value("Test:Probe", "Hit")
        );
    }

    // Test Farming <-> GrainMill cross-fallback when skill_id == Some("MelvorBase:Farming")
    let mut gm_via_farming = ModifierContext::for_skill("MelvorBase:Farming");
    gm_via_farming.recipe_id = Some("rec_gm".into());
    let st_gm = aggregate_stats(&c, &profile, &lo, &gm_via_farming);
    assert!((st_gm.component_value("Test:Probe", "Hit") - 10.0).abs() < 1e-9);

    let mut fa_via_gm = ModifierContext::for_skill("MelvorBase:Farming");
    fa_via_gm.component_ref = Some(ComponentRef {
        entity: "MelvorBase:Farming".into(),
        component: "GrainMill".into(),
    });
    fa_via_gm.recipe_id = Some("rec_fa".into());
    let st_fa = aggregate_stats(&c, &profile, &lo, &fa_via_gm);
    assert!((st_fa.component_value("Test:Probe", "Hit") - 9.0).abs() < 1e-9);

    // Test compute_group_c (0.2 + 0.1 + 0.2 * 0.5 = 0.4, plus clamps to 1.0 and 0.0)
    let normal_c = st_gm.compute_group_c(
        "Test:Chance::Combined",
        0.20,
        ("Test:Chance", "Flat"),
        ("Test:Chance", "Increased"),
    );
    assert!((normal_c.final_value - 0.40).abs() < 1e-9);
    assert!(normal_c.clamped_from.is_none());
    assert_eq!(normal_c.contributions.len(), 2);

    let hi_c = st_gm.compute_group_c(
        "Test:Chance::Hi",
        0.20,
        ("Test:Chance", "BigFlat"),
        ("Test:Chance", "Increased"),
    );
    assert!((hi_c.final_value - 1.0).abs() < 1e-9);
    assert!(hi_c.clamped_from.is_some());

    let lo_c = st_gm.compute_group_c(
        "Test:Chance::Lo",
        0.20,
        ("Test:Chance", "NegFlat"),
        ("Test:Chance", "Increased"),
    );
    assert!((lo_c.final_value - 0.0).abs() < 1e-9);
    assert!(lo_c.clamped_from.is_some());

    // Test RanchingAction Animal matching (via ranching_animal_id and via recipe_id fallback)
    let mut ranch_direct = ModifierContext::default();
    ranch_direct.ranching_animal_id = Some("cow".into());
    let st_r1 = aggregate_stats(&c, &profile, &lo, &ranch_direct);
    assert!((st_r1.component_value("MelvorBase:RanchingAction", "Speed") - 0.25).abs() < 1e-9);

    let mut ranch_fallback = ModifierContext::default();
    ranch_fallback.recipe_id = Some("cow".into());
    let st_r2 = aggregate_stats(&c, &profile, &lo, &ranch_fallback);
    assert!((st_r2.component_value("MelvorBase:RanchingAction", "Speed") - 0.25).abs() < 1e-9);

    let mut ranch_miss = ModifierContext::default();
    ranch_miss.ranching_animal_id = Some("sheep".into());
    let st_r3 = aggregate_stats(&c, &profile, &lo, &ranch_miss);
    assert_eq!(
        st_r3.component_value("MelvorBase:RanchingAction", "Speed"),
        0.0
    );

    // Test extra_context, CharacterUsingStance (Player & Enemy), scaling, and SchemaWarnings
    let mut combat_ctx = ModifierContext::for_combat().with_attack_stance("MelvorBase:Stab");
    combat_ctx.player_attack_stance = Some("MelvorBase:Stab".into());
    combat_ctx.enemy_attack_stance = Some("MelvorBase:Crush".into());
    combat_ctx
        .extra_context
        .insert("CustomTag".into(), "alpha".into());
    let st_cb = aggregate_stats(&c, &profile, &lo, &combat_ctx);
    assert!((st_cb.component_value("Test:Extra", "Match") - 7.0).abs() < 1e-9);
    assert_eq!(st_cb.component_value("Test:Extra", "BadVal"), 0.0);
    assert!((st_cb.component_value("Test:Stance", "PlayerHit") - 11.0).abs() < 1e-9);
    assert!((st_cb.component_value("Test:Stance", "EnemyHit") - 13.0).abs() < 1e-9);
    assert!((st_cb.component_value("Test:Stance", "AnyHit") - 17.0).abs() < 1e-9);
    assert_eq!(st_cb.component_value("Test:Warn", "BadCond"), 0.0);
    assert!((st_cb.component_value("Test:Scale", "BySkill") - 10.0).abs() < 1e-9);
    assert_eq!(st_cb.component_value("Test:Scale", "NoEntity"), 0.0);
    assert!((st_cb.component_value("Test:Scale", "BadScale") - 3.0).abs() < 1e-9);
    assert!(
        st_cb
            .unmodeled_modifiers
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownCondition
                && w.key == "MelvorBase:FutureMysteryCondition")
    );
    assert!(
        st_cb
            .unmodeled_modifiers
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownScaling
                && w.key == "MelvorBase:FutureMysteryScaling")
    );

    // Enemy-side combat context fallback for CharacterUsingStance when enemy_attack_stance is None
    let mut enemy_ctx = ModifierContext::for_combat().with_attack_stance("MelvorBase:Crush");
    enemy_ctx.is_enemy = true;
    let st_en = aggregate_stats(&c, &profile, &lo, &enemy_ctx);
    assert!((st_en.component_value("Test:Stance", "EnemyHit") - 13.0).abs() < 1e-9);
    assert_eq!(st_en.component_value("Test:Stance", "PlayerHit"), 0.0);
}
