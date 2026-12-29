//! Synthetic controls for the order of effects within a single trap attempt.
use super::*;
use mi2_data::{ComponentModifier, StatKey, profile::SkillLoadout};
use mi2_sim::skills::{
    SkillSimConfig, SkillTrialOutcome, StopCondition, hunting_journal_xp_for_level,
    simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

const ANIMAL: &str = "MelvorBase:Boar";
const TRAP: &str = "MelvorBase:Trap";
const SPARE: &str = "MelvorBase:Spare";
const BAIT: &str = "MelvorBase:BoarBait";

fn bonus(name: &str, value: f64) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: "MelvorBase:HuntingAction".into(),
            name: name.into(),
        },
        value,
        local_context: None,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn setup() -> (GameCatalog, PlayerProfile) {
    let (mut c, mut p) = fixture();
    let mut second = c.items[TRAP].clone();
    second.id = SPARE.into();
    c.items.insert(SPARE.into(), second);
    c.hunting_trap_order = vec![TRAP.into(), SPARE.into()];
    p.skill_loadouts
        .insert("MelvorBase:Hunting".into(), SkillLoadout::default());
    p.hunting_journal
        .entry(ANIMAL.into())
        .or_default()
        .discovered = true;
    p.owned_pool.set_bank_quantity(TRAP, 1);
    (c, p)
}

fn trap<'a>(c: &'a mut GameCatalog, id: &str) -> &'a mut HuntingTrapCapability {
    c.items
        .get_mut(id)
        .unwrap()
        .capabilities
        .hunting_trap
        .as_mut()
        .unwrap()
}

fn hunt(c: &GameCatalog, p: &PlayerProfile, actions: u64) -> SkillTrialOutcome {
    simulate_skill_trial(
        c,
        p,
        &SkillLoadout {
            trap: Some(ConsumableSlotConfig::new(TRAP, DepletionMode::Deplete)),
            bait: (p.owned_pool.consumable_quantity(BAIT) > 0)
                .then(|| ConsumableSlotConfig::new(BAIT, DepletionMode::Deplete)),
            ..Default::default()
        },
        &SkillActionTarget::Hunting {
            animal_id: ANIMAL.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(actions),
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    )
}

#[test]
fn a_last_trap_keeps_its_bonus_through_the_journal_level_reward() {
    let (mut c, mut p) = setup();
    let animal = c.hunting_animals.get_mut(ANIMAL).unwrap();
    animal.log_to_journal = true;
    animal.base_journal_trapping_experience = 1.;
    let journal = p.hunting_journal.get_mut(ANIMAL).unwrap();
    journal.journal_level = 1;
    journal.journal_xp = hunting_journal_xp_for_level(2) - 1.;
    trap(&mut c, TRAP)
        .trap_bonuses
        .push(bonus("FlatProductQuantity", 100.));
    let last = hunt(&c, &p, 1);
    p.owned_pool.set_bank_quantity(TRAP, 2);
    let more = hunt(&c, &p, 1);
    assert_eq!(last.final_hunting_journal_levels[ANIMAL], 2);
    assert!(more.items_produced["pelt"] > 40);
    assert_eq!(last.items_produced, more.items_produced);
}

#[test]
fn bait_inventory_update_precedes_success_but_the_catch_still_counts_as_baited() {
    let (mut c, mut p) = setup();
    with_renewable_bait(&mut c, &mut p);
    let animal = c.hunting_animals.get_mut(ANIMAL).unwrap();
    animal
        .bait_modifier_template
        .push(bonus("FlatProductQuantity", 100.));
    p.owned_pool.set_bank_quantity(BAIT, 1);
    let last = hunt(&c, &p, 1);
    assert_eq!(last.hunting_traps_with_bait, 1);
    assert_eq!(last.consumables_consumed[BAIT], 1);
    assert_eq!(last.items_produced["pelt"], 1);
    p.owned_pool.set_bank_quantity(BAIT, 2);
    assert!(hunt(&c, &p, 1).items_produced["pelt"] > 40);
    c.hunting_animals
        .get_mut(ANIMAL)
        .unwrap()
        .base_trap_success_chance = 0.;
    c.hunting_animals
        .get_mut(ANIMAL)
        .unwrap()
        .bait_modifier_template
        .push(bonus("FlatTrappingSuccessChance", 1.));
    assert_eq!(hunt(&c, &p, 1).actions_completed, 1);
    p.owned_pool.set_bank_quantity(BAIT, 1);
    assert_eq!(hunt(&c, &p, 1).actions_completed, 0);
}

#[test]
fn tracking_resets_with_the_old_trap_before_swapping() {
    let (mut c, mut p) = setup();
    p.hunting_auto_swap = true;
    p.owned_pool.set_bank_quantity(SPARE, 5);
    trap(&mut c, TRAP)
        .trap_bonuses
        .push(bonus("FlatTrackingSteps", 2.));
    trap(&mut c, SPARE)
        .trap_bonuses
        .push(bonus("FlatTrackingSteps", 5.));
    let result = hunt(&c, &p, 3);
    assert_eq!(result.consumables_consumed[SPARE], 2);
    // Each catch has a survey and a trap attempt. The tracking steps are
    // rolled at the start and after each catch, before selecting a new trap.
    assert_eq!(result.sub_actions_performed, 3 * 2 + 3 + 3 + 6);
}

#[test]
fn swapping_clears_the_active_failure_bonus_and_preserves_the_failure_count() {
    let (mut c, mut p) = setup();
    p.hunting_auto_swap = true;
    p.owned_pool.set_bank_quantity(SPARE, 3);
    c.hunting_animals
        .get_mut(ANIMAL)
        .unwrap()
        .base_trap_success_chance = 0.;
    trap(&mut c, SPARE)
        .fail_bonuses
        .push(bonus("FlatTrappingSuccessChance", 1.));
    let result = hunt(&c, &p, 1);
    assert_eq!(result.actions_completed, 1);
    assert_eq!(result.failures, 2);
    assert_eq!(result.consumables_consumed[SPARE], 2);
    assert_eq!(result.hunting_traps_without_fail, 0);
}

#[test]
fn the_failure_bonus_can_skip_tracking_on_the_immediate_reattempt() {
    let (mut c, mut p) = setup();
    p.owned_pool.set_bank_quantity(TRAP, 2);
    c.hunting_animals
        .get_mut(ANIMAL)
        .unwrap()
        .base_trap_success_chance = 0.;
    trap(&mut c, TRAP).fail_bonuses.extend([
        bonus("FlatTrappingSuccessChance", 1.),
        bonus("TrappingReattemptChance", 1.),
    ]);
    let result = hunt(&c, &p, 1);
    assert_eq!(result.failures, 1);
    assert_eq!(result.actions_completed, 1);
    assert_eq!(result.sub_actions_performed, 4);
}
