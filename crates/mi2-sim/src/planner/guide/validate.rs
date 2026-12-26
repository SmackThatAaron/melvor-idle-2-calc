//! Stage 3: Exact two-lane stateful `Ledger` rollout & Monte Carlo validation.
//!
//! Replays winning macro campaign plans (Fastest & Fewer-Switches) through the
//! real `mi2-sim` tick simulators (`simulate_skill_trial`, `combat::plan_combat_block`,
//! `simulate_combat_trial_with_config`, `simulate_slayer_master_trial_with_config`,
//! and `PassiveLaneEngine`), strictly enforcing:
//! - True ingredient & currency solvency (`enforce_ingredient_stock: true`, zero clamping,
//!   zero synthetic LP fallback fabrication)
//! - Strict no-bank-liquidation guard (only newly produced items are ever sold,
//!   credited per passive window rather than cumulative high-water marks)
//! - Full execution of LP-allocated `Instant` conversions (`ShopBuy`, `Openable`,
//!   `Bury`, `ItemUpgrade`) on the `Ledger`
//! - Legal unlock prep & gating (real Astrology study, chain acquisition, zero
//!   `force_all` bypasses, zero premature future-unlock equips)
//! - 0% Combat & Thieving death risk (zero lethal one-shot exposure)
//! - Proactive Active-Lane replenishment for concurrent Farming / Ranching / Grain Mill
//!   honoring `excluded_skills`
//! - Honest `completed` certification (zero failures/deaths, zero LP deficits, and
//!   all target levels actually reached).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;

use super::beam::{CampaignState, order_active_allocations_with_catalog};
use super::matrix::{ActivityKind, ColumnAction};
use super::passive_lane::PassiveLaneEngine;
use super::unlocks::UnlockEffect;
use super::{
    GuidePhase, GuideProgressEvent, GuideStrategy, NextActionCard, PassiveDirective,
    UnlockMilestone,
};
use crate::chain::{
    CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator, item_sell_price_gp,
};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, SlayerStopCondition,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
};
use crate::planner::ledger::{Ledger, PlanStep, Plans, TimedStep};
use crate::planner::upgrades::{self, UpgradePrep};
use crate::planner::{Buffer, Phase, Route, combat};
use crate::runner::{SimError, SimJobToken, SimRunner};
use crate::skills::{
    ProgressionMode, SkillSimConfig, StopCondition, next_inclusive_i64, roll_weighted,
    simulate_skill_trial,
};

const VALIDATE_SEED: u64 = 0x4755_4944_5641_0001;
const GOLD: &str = "MelvorBase:GoldPieces";
const PRAYER: &str = "MelvorBase:Prayer";
const PRAYER_POINTS: &str = "MelvorBase:PrayerPoints";
const RANGED: &str = "MelvorBase:Ranged";
const MAGIC: &str = "MelvorBase:Magic";
const SLAYER: &str = "MelvorBase:Slayer";
const COMBAT: &str = "MelvorBase:Combat";
const THIEVING: &str = "MelvorBase:Thieving";
const AGILITY: &str = "MelvorBase:Agility";
const WEAPON_SLOT: &str = "MelvorBase:Weapon";
const AMMO_SLOT: &str = "MelvorBase:Ammo";

struct TrialOutput {
    total_hours: f64,
    active_hours: f64,
    passive_hours: f64,
    steps: Vec<PlanStep>,
    macro_phases: Vec<GuidePhase>,
    passive_summary: Vec<PassiveDirective>,
    synergy_highlights: Vec<String>,
    buffers: Vec<Buffer>,
    final_levels: BTreeMap<String, u32>,
    final_mastery_ranks: BTreeMap<String, Vec<String>>,
    manual_switches: u64,
    check_ins: u64,
    wait_hours: f64,
    warnings: Vec<String>,
    combat_setups: Vec<combat::CombatBlockCandidate>,
    completed: bool,
}

/// Pick the currently stocked edible food item in `profile.owned_pool` with the
/// **highest total healing pool** (`stock * base_healing`) so combat/thieving never equips
/// a nearly empty stack of Lasagna when 1,200 freshly cooked Shark are sitting in bank!
fn pick_best_stocked_food(catalog: &GameCatalog, profile: &PlayerProfile) -> Option<String> {
    let stock_of = |id: &str| {
        profile
            .owned_pool
            .bank_quantity(id)
            .max(profile.owned_pool.consumable_quantity(id))
    };
    catalog
        .items
        .values()
        .filter_map(|it| {
            let heal = it.capabilities.food.as_ref()?.base_healing;
            if heal <= 0 {
                return None;
            }
            let qty = stock_of(&it.id);
            if qty == 0 {
                return None;
            }
            let total_hp = qty.saturating_mul(heal as u64);
            Some((it.id.clone(), total_hp, heal))
        })
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)))
        .map(|(id, _, _)| id)
}

/// Transactional wrapper around `Ledger::apply_cached_chain` (P0 fix):
/// runs on a private `Ledger` clone and commits `*ledger = trial` ONLY when `Ok(exec)`
/// satisfies `exec.complete && !exec.died && !exec.lethal`. When a candidate hits a lethal
/// or death hazard, `apply_cached_chain` records that source in `opt_plans.hazards` — we
/// roll back `trial` and retry up to 4 times on a clean `ledger` clone so the chain
/// automatically routes around the hazard to a 100% safe source with zero committed failures!
fn try_apply_cached_chain_tx(
    ledger: &mut Ledger,
    opt_plans: &Plans,
    catalog: &GameCatalog,
    req: &ChainRequest,
    cache: Option<&crate::combat::cache::MicroBracketCache>,
    seed: u64,
    token: &SimJobToken,
) -> Option<crate::planner::ledger::ChainExecution> {
    let mut avoided = opt_plans.probes.avoided_sources.clone();
    let mut retry_plans: Option<Plans> = None;
    for attempt in 0..4u64 {
        if token.is_cancelled() {
            return None;
        }
        let active_plans = retry_plans.as_ref().unwrap_or(opt_plans);
        let mut trial = ledger.clone();
        match trial.apply_cached_chain(
            active_plans,
            catalog,
            req,
            cache,
            seed.wrapping_add(attempt * 97),
            token,
        ) {
            Ok(exec) if exec.complete && !exec.died && !exec.lethal => {
                *ledger = trial;
                return Some(exec);
            }
            Ok(exec) if exec.died || exec.lethal => {
                // Drain offending hazard source(s) into a fresh `Plans` with updated
                // `probes.avoided_sources` so the retry genuinely routes around the hazard!
                let new_hazards = active_plans.take_hazards();
                let before = avoided.len();
                avoided.extend(new_hazards);
                if avoided.len() == before {
                    return None;
                }
                retry_plans = Some(opt_plans.with_avoided_sources(avoided.clone()));
                continue;
            }
            _ => return None,
        }
    }
    None
}

/// Verify BOTH parent-skill unlock requirements and the full effective recipe / course /
/// constellation / animal requirements against the live `profile` so Stage 3 never executes
/// a quest-, shop-, category-, or cross-skill-locked active skill target!
fn skill_target_unlocked(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &crate::skills::SkillActionTarget,
) -> bool {
    use crate::skills::SkillActionTarget;
    let sid = target.skill_id();
    if let Some(sk) = catalog.skills.get(sid)
        && !evaluate_requirements(&sk.requirements, profile, catalog).is_unlocked()
    {
        return false;
    }
    match target {
        SkillActionTarget::Woodcutting { recipe_id } => {
            catalog.woodcutting_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_woodcutting_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Mining { recipe_id } => {
            catalog.mining_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_mining_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Fishing { recipe_id, .. } => {
            catalog.fishing_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_fishing_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Artisan { recipe_id, .. } => {
            catalog.artisan_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_artisan_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Cooking { recipe_id } => {
            catalog.cooking_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_cooking_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Herblore { recipe_id } => {
            catalog.herblore_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_herblore_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Firemaking { recipe_id } => {
            catalog.firemaking_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_firemaking_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Hunting { animal_id } => {
            catalog.hunting_animals.get(animal_id).is_some_and(|a| {
                evaluate_requirements(
                    &catalog.effective_hunting_animal_requirements(a),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Agility { course_id, .. } => {
            catalog.agility_courses.get(course_id).is_some_and(|c| {
                evaluate_requirements(
                    &catalog.effective_agility_course_requirements(c),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Thieving { recipe_id } => {
            catalog.thieving_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_thieving_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        SkillActionTarget::Astrology { constellation_id } => catalog
            .astrology_constellations
            .get(constellation_id)
            .is_some_and(|c| {
                evaluate_requirements(
                    &catalog.effective_astrology_constellation_requirements(c),
                    profile,
                    catalog,
                )
                .is_unlocked()
            }),
    }
}

/// Verify full combat target unlock requirements (`effective_combat_area_requirements`,
/// `effective_enemy_requirements`, `effective_dungeon_requirements`, `master.unlock_requirements`)
/// against the live `profile` so Stage 3 never fights or preps for a locked combat target!
fn combat_target_unlocked(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &CombatTarget,
) -> bool {
    match target {
        CombatTarget::EnemyInArea { enemy_id, area_id } => {
            let Some(area) = catalog.combat_areas.get(area_id) else {
                return false;
            };
            if !area.enemies.iter().any(|e| e == enemy_id)
                || !evaluate_requirements(
                    &catalog.effective_combat_area_requirements(area),
                    profile,
                    catalog,
                )
                .is_unlocked()
            {
                return false;
            }
            catalog.enemies.get(enemy_id).is_some_and(|en| {
                evaluate_requirements(&catalog.effective_enemy_requirements(en), profile, catalog)
                    .is_unlocked()
            })
        }
        CombatTarget::Enemy(enemy_id) => {
            let Some(en) = catalog.enemies.get(enemy_id) else {
                return false;
            };
            if !evaluate_requirements(&catalog.effective_enemy_requirements(en), profile, catalog)
                .is_unlocked()
            {
                return false;
            }
            let mut has_containing_area = false;
            let mut any_area_unlocked = false;
            for area in catalog.combat_areas.values() {
                if area.enemies.iter().any(|e| e == enemy_id) {
                    has_containing_area = true;
                    if evaluate_requirements(
                        &catalog.effective_combat_area_requirements(area),
                        profile,
                        catalog,
                    )
                    .is_unlocked()
                    {
                        any_area_unlocked = true;
                        break;
                    }
                }
            }
            !has_containing_area || any_area_unlocked
        }
        CombatTarget::Dungeon(dungeon_id) => catalog.dungeons.get(dungeon_id).is_some_and(|d| {
            evaluate_requirements(&catalog.effective_dungeon_requirements(d), profile, catalog)
                .is_unlocked()
        }),
        CombatTarget::SlayerMaster(mid) => catalog.slayer_masters.get(mid).is_some_and(|m| {
            evaluate_requirements(&m.unlock_requirements, profile, catalog).is_unlocked()
        }),
    }
}

/// Returns `true` iff a column's `requires_unlock_id` (if any) is both enabled in
/// `overlay.enabled_unlocks` and — for `gear|...|item_id` unlocks — actually owned on `profile`.
pub(crate) fn column_synergy_unlocked(
    catalog: &GameCatalog,
    col: &super::matrix::ActivityColumn,
    overlay: &super::lp::LpOverlay,
    profile: &PlayerProfile,
) -> bool {
    let Some(uid) = col.requires_unlock_id.as_deref() else {
        return true;
    };
    if !overlay.enabled_unlocks.contains(uid) {
        return false;
    }
    if let Some(rest) = uid.strip_prefix("gear|")
        && let Some(item_id) = rest.rsplit('|').next()
        && catalog.items.contains_key(item_id)
    {
        return upgrades::profile_owns(profile, item_id);
    }
    true
}

/// Build a legally verified `SkillLoadout` against the current `ledger.profile` (F2):
/// starts from the profile's own loadout, enforces finite `DepletionMode::Deplete` with
/// `quantity_override = None` on all consumables, clears prayers if Prayer is excluded,
/// and only overlays items from a Stage 2 candidate loadout that are BOTH currently
/// owned/stocked on `ledger.profile` AND pass `upgrades::gear_requirements_met` at the
/// character's current live skill levels/unlocks.
fn sanitize_loadout_for_ledger(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    excluded_skills: &BTreeSet<String>,
    candidate: Option<&SkillLoadout>,
) -> SkillLoadout {
    let mut lo = profile.loadout_for_skill(skill_id);
    // Strip any unrelated save-equipped combat potions/consumable toolbelt items (e.g.
    // MagicPotionP1A in `lo.toolbelt`) while protecting required Combat `ToolbeltItemEquipped`
    // access consumables!
    if skill_id == COMBAT {
        super::matrix::strip_consumable_toolbelt_items_for_skill(catalog, Some(COMBAT), &mut lo);
    }
    let prayer_excluded = upgrades::excludes_training(catalog, excluded_skills, PRAYER);
    if prayer_excluded {
        lo.prayers.clear();
    }
    if let Some(cand) = candidate {
        if let Some(pot) = &cand.potion
            && (profile.owned_pool.consumable_quantity(&pot.item_id) > 0
                || profile.owned_pool.bank_quantity(&pot.item_id) > 0)
            && let Some(item) = catalog.items.get(&pot.item_id)
            && let Some(tb) = &item.capabilities.toolbelt
            && catalog.toolbelt_slots.values().any(|s| {
                (s.fits_type == tb.fits_in_slot || s.id == tb.fits_in_slot)
                    && upgrades::gear_requirements_met(
                        catalog,
                        profile,
                        skill_id,
                        item,
                        &upgrades::UpgradeSlot::Potion(s.id.clone()),
                    )
            })
        {
            lo.potion = Some(mi2_data::profile::ConsumableSlotConfig::new(
                &pot.item_id,
                mi2_data::profile::DepletionMode::Deplete,
            ));
        }
        let combat_access_items = (skill_id == COMBAT)
            .then(|| super::matrix::required_toolbelt_access_items(catalog, Some(COMBAT)));
        for (slot, item_id) in &cand.toolbelt {
            let is_optional_consumable_potion = skill_id == COMBAT
                && !combat_access_items
                    .as_ref()
                    .is_some_and(|req| req.contains(item_id))
                && catalog
                    .items
                    .get(item_id)
                    .and_then(|it| it.capabilities.toolbelt.as_ref())
                    .is_some_and(|tb| !tb.consumes_on.is_empty());
            if is_optional_consumable_potion {
                continue;
            }
            if upgrades::profile_owns(profile, item_id)
                && let Some(item) = catalog.items.get(item_id)
                && upgrades::gear_requirements_met(
                    catalog,
                    profile,
                    skill_id,
                    item,
                    &upgrades::UpgradeSlot::Toolbelt(slot.clone()),
                )
            {
                lo.toolbelt.insert(slot.clone(), item_id.clone());
            }
        }
        for (slot, item_id) in &cand.equipment {
            if upgrades::profile_owns(profile, item_id)
                && let Some(item) = catalog.items.get(item_id)
                && upgrades::gear_requirements_met(
                    catalog,
                    profile,
                    skill_id,
                    item,
                    &upgrades::UpgradeSlot::Equipment(slot.clone()),
                )
            {
                let base_snapshot = lo.clone();
                crate::optimizer::equip_item_safely(
                    catalog,
                    &mut lo,
                    slot,
                    item_id,
                    &base_snapshot,
                );
            }
        }
        if let Some(food) = &cand.food
            && (profile.owned_pool.consumable_quantity(&food.item_id) > 0
                || profile.owned_pool.bank_quantity(&food.item_id) > 0)
        {
            lo.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
                &food.item_id,
                mi2_data::profile::DepletionMode::Deplete,
            ));
        }
        if let Some(ammo) = &cand.ammo
            && (profile.owned_pool.consumable_quantity(&ammo.item_id) > 0
                || profile.owned_pool.bank_quantity(&ammo.item_id) > 0)
            && let Some(item) = catalog.items.get(&ammo.item_id)
            && upgrades::gear_requirements_met(
                catalog,
                profile,
                skill_id,
                item,
                &upgrades::UpgradeSlot::Equipment(AMMO_SLOT.into()),
            )
        {
            lo.ammo = Some(mi2_data::profile::ConsumableSlotConfig::new(
                &ammo.item_id,
                mi2_data::profile::DepletionMode::Deplete,
            ));
        }
        if let Some(trap) = &cand.trap
            && (profile.owned_pool.consumable_quantity(&trap.item_id) > 0
                || profile.owned_pool.bank_quantity(&trap.item_id) > 0)
        {
            lo.trap = Some(mi2_data::profile::ConsumableSlotConfig::new(
                &trap.item_id,
                mi2_data::profile::DepletionMode::Deplete,
            ));
        }
        if cand.trapless_enabled {
            lo.trapless_enabled = true;
        }
        if let Some(bait) = &cand.bait
            && (profile.owned_pool.consumable_quantity(&bait.item_id) > 0
                || profile.owned_pool.bank_quantity(&bait.item_id) > 0)
        {
            lo.bait = Some(mi2_data::profile::ConsumableSlotConfig::new(
                &bait.item_id,
                mi2_data::profile::DepletionMode::Deplete,
            ));
        }
        if let Some(stance) = &cand.attack_stance {
            lo.attack_stance = Some(stance.clone());
        }
        if let Some(spell_id) = &cand.magic_spell
            && let Some(spell) = catalog.magic_spells.get(spell_id)
            && evaluate_requirements(
                &catalog.effective_magic_spell_requirements(spell),
                profile,
                catalog,
            )
            .is_unlocked()
        {
            lo.magic_spell = Some(spell_id.clone());
            lo.rune_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
        }
        if let Some(imb_id) = &cand.magic_imbuement
            && let Some(imb) = catalog.imbuements.get(imb_id)
            && evaluate_requirements(&imb.unlock_requirements, profile, catalog).is_unlocked()
        {
            lo.magic_imbuement = Some(imb_id.clone());
        }
        if !prayer_excluded {
            for (slot_id, prayer_id) in &cand.prayers {
                if let Some(slot) = catalog.prayer_slots.get(slot_id)
                    && evaluate_requirements(&slot.unlock_requirements, profile, catalog)
                        .is_unlocked()
                    && let Some(prayer) = catalog.prayers.get(prayer_id)
                    && (prayer.fits_in_slot == slot.fits_type || prayer.fits_in_slot == slot.id)
                    && evaluate_requirements(&prayer.unlock_requirements, profile, catalog)
                        .is_unlocked()
                {
                    lo.prayers.insert(slot_id.clone(), prayer_id.clone());
                    lo.prayer_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
                }
            }
        }
    }

    // Enforce strictly finite depletion modes and clear any `quantity_override` on every
    // consumable slot so Stage 3 NEVER simulates unbounded/overridden stock!
    for slot_cfg in [
        &mut lo.food,
        &mut lo.ammo,
        &mut lo.potion,
        &mut lo.trap,
        &mut lo.bait,
    ]
    .into_iter()
    .flatten()
    {
        slot_cfg.depletion_mode = mi2_data::profile::DepletionMode::Deplete;
        slot_cfg.quantity_override = None;
    }
    for slot_cfg in lo.extra_consumables.values_mut() {
        slot_cfg.depletion_mode = mi2_data::profile::DepletionMode::Deplete;
        slot_cfg.quantity_override = None;
    }
    lo.rune_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
    lo.prayer_depletion_mode = mi2_data::profile::DepletionMode::Deplete;

    // Never fight/thieve with an empty or nearly depleted food slot when the player has a larger
    // edible food pool sitting in bank (e.g. 1,200 freshly cooked Shark vs 50 leftover Lasagna)!
    let cur_food_hp: u64 = lo
        .food
        .as_ref()
        .map(|f| {
            let qty = profile
                .owned_pool
                .bank_quantity(&f.item_id)
                .max(profile.owned_pool.consumable_quantity(&f.item_id));
            let heal = catalog
                .items
                .get(&f.item_id)
                .and_then(|it| it.capabilities.food.as_ref())
                .map_or(0, |fc| fc.base_healing.max(0) as u64);
            qty.saturating_mul(heal)
        })
        .unwrap_or(0);
    if let Some(best_food) = pick_best_stocked_food(catalog, profile) {
        let best_qty = profile
            .owned_pool
            .bank_quantity(&best_food)
            .max(profile.owned_pool.consumable_quantity(&best_food));
        let best_heal = catalog
            .items
            .get(&best_food)
            .and_then(|it| it.capabilities.food.as_ref())
            .map_or(0, |fc| fc.base_healing.max(0) as u64);
        let best_hp = best_qty.saturating_mul(best_heal);
        if cur_food_hp == 0 || best_hp > cur_food_hp.saturating_mul(2) {
            lo.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
                &best_food,
                mi2_data::profile::DepletionMode::Deplete,
            ));
        }
    }
    lo
}

/// Sanitize every per-enemy Slayer loadout override on `profile.slayer_preferences.enemy_loadouts`
/// through `sanitize_loadout_for_ledger` + `ensure_legal_combat_stance` (dropping any override
/// whose weapon has no legal non-excluded stance) so Slayer Master trials never use Infinite/
/// SelfSustain/quantity_override consumables, excluded prayers, or excluded stances!
fn sanitize_slayer_enemy_loadouts(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    excluded_skills: &BTreeSet<String>,
    preferred_style: &str,
) {
    let snapshot = profile.clone();
    let keys: Vec<String> = profile
        .slayer_preferences
        .enemy_loadouts
        .keys()
        .cloned()
        .collect();
    for enemy_id in keys {
        if let Some(raw_ov) = snapshot.slayer_preferences.enemy_loadouts.get(&enemy_id) {
            let mut clean = sanitize_loadout_for_ledger(
                catalog,
                &snapshot,
                COMBAT,
                excluded_skills,
                Some(raw_ov),
            );
            if super::matrix::ensure_legal_combat_stance(
                catalog,
                excluded_skills,
                preferred_style,
                &mut clean,
            ) {
                profile
                    .slayer_preferences
                    .enemy_loadouts
                    .insert(enemy_id, clean);
            } else {
                profile.slayer_preferences.enemy_loadouts.remove(&enemy_id);
            }
        }
    }
}

/// Ensure the player has at least `min_qty` of an edible food stocked in bank (legally cooking or
/// acquiring food via `apply_cached_chain` honoring `excluded_skills` & `use_bank_stock` if low)
/// and equip the best stocked food on `lo` (and `ledger.profile`'s Combat/skill loadout).
#[allow(clippy::too_many_arguments)]
fn ensure_stocked_food(
    runner: &SimRunner,
    plans: &Plans,
    excluded_skills: &BTreeSet<String>,
    use_bank_stock: bool,
    ledger: &mut Ledger,
    newly_produced: &mut BTreeMap<String, u64>,
    skill_id: &str,
    lo: &mut SkillLoadout,
    min_qty: u64,
    seed: u64,
    token: &SimJobToken,
) {
    let catalog = runner.catalog();
    let best_stocked_qty = pick_best_stocked_food(catalog, &ledger.profile)
        .map(|fid| {
            ledger
                .profile
                .owned_pool
                .bank_quantity(&fid)
                .max(ledger.profile.owned_pool.consumable_quantity(&fid))
        })
        .unwrap_or(0);
    if best_stocked_qty < min_qty && !token.is_cancelled() {
        // Pick the highest HP-per-catch **simple 1-ingredient** unlocked cooked food
        // (e.g., Shark 590@0.90, Glowing Squid 588@0.80, Tuna 472@0.80 — never 0.10/action Whale!).
        let mut candidates: Vec<(String, f64, bool)> = catalog
            .items
            .values()
            .filter_map(|it| {
                let heal = it.capabilities.food.as_ref()?.base_healing;
                if heal <= 0 {
                    return None;
                }
                if let Some(score) =
                    super::matrix::simple_fast_food_score(catalog, &ledger.profile, &it.id)
                {
                    return Some((it.id.clone(), score, true));
                }
                let best_rate = catalog
                    .acquisition_index
                    .sources_for_item(&it.id, &ledger.profile, false)
                    .iter()
                    .filter(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                    .map(|s| s.expected_quantity_per_action.unwrap_or(1.0))
                    .fold(0.0_f64, f64::max);
                (best_rate >= 0.25)
                    .then(|| (it.id.clone(), (heal as f64) * best_rate.min(1.0), false))
            })
            .collect();
        candidates.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        let opt_plans = plans.optional(excluded_skills);
        let want = (min_qty.saturating_sub(best_stocked_qty)).max(250);
        for (i, (food_id, _, _)) in candidates.into_iter().take(10).enumerate() {
            let mut req = ChainRequest::new(
                ledger.profile.clone(),
                ChainTarget::Item {
                    item_id: food_id.clone(),
                },
            );
            req.objective = ObjectiveMetric::FastestTime;
            req.denominator = RateDenominator::WallClockMax;
            req.use_bank_for_submaterials = use_bank_stock;
            req.fund_gp = true;
            req.mode = CalcMode::TargetQuantity(want);
            req.progression_mode = Some(ProgressionMode::Dynamic);
            if let Some(exec) = try_apply_cached_chain_tx(
                ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add(i as u64 * 13 + 5),
                token,
            ) && exec.output_quantity > 0
            {
                *newly_produced.entry(food_id).or_default() += exec.output_quantity;
                break;
            }
        }
    }
    if let Some(best_food) = pick_best_stocked_food(catalog, &ledger.profile) {
        let cfg = mi2_data::profile::ConsumableSlotConfig::new(
            &best_food,
            mi2_data::profile::DepletionMode::Deplete,
        );
        lo.food = Some(cfg.clone());
        // Keep ALL damage-taking loadouts (`Combat`, `Thieving`, `Agility`, and `skill_id`)
        // equipped with the best stocked food so nested `apply_cached_chain` sub-steps (e.g.
        // Thieving Herbalist/Craftsman for EmptyVial & Herb Seeds) NEVER die on depleted food!
        for dst in [skill_id, COMBAT, THIEVING, AGILITY] {
            let mut prof_lo = ledger.profile.loadout_for_skill(dst);
            prof_lo.food = Some(cfg.clone());
            ledger.profile.skill_loadouts.insert(dst.into(), prof_lo);
        }
    }
}

/// Ensure at least `min_pts` Prayer Points are available on `ledger.profile` by burying owned bones
/// first, and if still short, legally acquiring & burying the best obtainable bones via
/// `apply_cached_chain` + real `Ledger::apply_timed` (zero minting!).
#[allow(clippy::too_many_arguments)]
fn ensure_prayer_points(
    runner: &SimRunner,
    plans: &Plans,
    excluded_skills: &BTreeSet<String>,
    use_bank_stock: bool,
    ledger: &mut Ledger,
    newly_produced: &mut BTreeMap<String, u64>,
    min_pts: u64,
    seed: u64,
    token: &SimJobToken,
) {
    let catalog = runner.catalog();
    if upgrades::excludes_training(catalog, excluded_skills, PRAYER) {
        return;
    }
    let cur_pts = ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64;
    if cur_pts >= min_pts || token.is_cancelled() {
        return;
    }

    // 1. Bury any owned buryable bones already in bank!
    let mut owned_bones: Vec<(String, u64, u64)> = catalog
        .items
        .values()
        .filter_map(|it| {
            let bury = it.capabilities.bury.as_ref()?;
            if bury.currency_gain.currency_id != PRAYER_POINTS {
                return None;
            }
            let per_bone = crate::chain::bury_reward_per_item(catalog, &ledger.profile, &it.id);
            if per_bone == 0 {
                return None;
            }
            let qty = ledger.profile.owned_pool.bank_quantity(&it.id);
            (qty > 0).then_some((it.id.clone(), qty, per_bone))
        })
        .collect();
    owned_bones.sort_by_key(|a| std::cmp::Reverse(a.2));
    for (bone_id, avail, per_bone) in owned_bones {
        let have_pts = ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64;
        if have_pts >= min_pts {
            return;
        }
        let need_pts = min_pts - have_pts;
        let bury_cnt = need_pts.div_ceil(per_bone).min(avail);
        if bury_cnt == 0 {
            continue;
        }
        let name = catalog
            .items
            .get(&bone_id)
            .map_or(bone_id.as_str(), |i| i.display_name.as_str());
        let step = TimedStep {
            activity_id: format!("bury:{bone_id}"),
            skill_id: PRAYER.into(),
            label: format!("Bury {name}"),
            actions: bury_cnt,
            inputs: BTreeMap::from([(bone_id, bury_cnt)]),
            currencies_gained: BTreeMap::from([(PRAYER_POINTS.into(), bury_cnt * per_bone)]),
            complete: true,
            ..Default::default()
        };
        let _ = ledger.apply_timed(catalog, step);
    }

    let have_pts = ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64;
    if have_pts >= min_pts || token.is_cancelled() {
        return;
    }

    // 2. Ask the Acquisition DAG directly for the fastest safe `MelvorBase:PrayerPoints` source
    // with progressive batch fallbacks so transactional rollback on an oversized batch never
    // starves Prayer of points!
    let opt_plans = plans.optional(excluded_skills);
    let need_pts = min_pts - have_pts;
    for (attempt, batch_pts) in [need_pts.clamp(5_000, 150_000), 30_000, 10_000]
        .into_iter()
        .enumerate()
    {
        if attempt > 0 && batch_pts >= need_pts {
            continue;
        }
        let mut req = ChainRequest::new(
            ledger.profile.clone(),
            ChainTarget::Currency {
                currency_id: PRAYER_POINTS.into(),
            },
        );
        req.objective = ObjectiveMetric::FastestTime;
        req.denominator = RateDenominator::WallClockMax;
        req.use_bank_for_submaterials = use_bank_stock;
        req.fund_gp = true;
        req.mode = CalcMode::TargetQuantity(batch_pts);
        req.progression_mode = Some(ProgressionMode::Dynamic);
        if try_apply_cached_chain_tx(
            ledger,
            opt_plans,
            catalog,
            &req,
            Some(runner.cache()),
            seed.wrapping_add(19 + attempt as u64 * 7),
            token,
        )
        .is_some()
            && ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64
                >= (min_pts / 3).max(5_000)
        {
            return;
        }
    }

    let have_pts = ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64;
    if have_pts >= min_pts || token.is_cancelled() {
        return;
    }

    // 3. Fallback: legally source accessible obtainable bones via `apply_cached_chain` and bury them!
    // Prefer bones with high-frequency non-lethal sources (ascending per-bone / common bones first
    // after high-yield accessible bones so boss-only Dragon Bones never block safe Big/Large Bones!).
    let mut bone_sources: Vec<(String, u64, f64)> = catalog
        .items
        .values()
        .filter_map(|it| {
            let bury = it.capabilities.bury.as_ref()?;
            if bury.currency_gain.currency_id != PRAYER_POINTS {
                return None;
            }
            let per_bone = crate::chain::bury_reward_per_item(catalog, &ledger.profile, &it.id);
            if per_bone == 0 {
                return None;
            }
            let best_rate = catalog
                .acquisition_index
                .sources_for_item(&it.id, &ledger.profile, false)
                .iter()
                .filter(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                .map(|s| s.expected_quantity_per_action.unwrap_or(0.5))
                .fold(0.0_f64, f64::max);
            (best_rate > 0.0).then_some((it.id.clone(), per_bone, best_rate))
        })
        .collect();
    bone_sources.sort_by(|a, b| {
        // Prefer common accessible bones (`best_rate >= 0.5`) first, then lower-tier safe bones!
        let common_a = a.2 >= 0.5;
        let common_b = b.2 >= 0.5;
        common_b
            .cmp(&common_a)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    let need_pts = min_pts - have_pts;
    'bone_loop: for (i, (bone_id, per_bone, _)) in bone_sources.into_iter().take(6).enumerate() {
        let base_want = need_pts.div_ceil(per_bone).clamp(25, 1_500);
        for (b_idx, want_bones) in [base_want, 150].into_iter().enumerate() {
            if b_idx > 0 && want_bones >= base_want {
                continue;
            }
            let mut req = ChainRequest::new(
                ledger.profile.clone(),
                ChainTarget::Item {
                    item_id: bone_id.clone(),
                },
            );
            req.objective = ObjectiveMetric::FastestTime;
            req.denominator = RateDenominator::WallClockMax;
            req.use_bank_for_submaterials = use_bank_stock;
            req.fund_gp = true;
            req.mode = CalcMode::TargetQuantity(want_bones);
            req.progression_mode = Some(ProgressionMode::Dynamic);
            if let Some(exec) = try_apply_cached_chain_tx(
                ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add((i * 29 + b_idx * 13 + 17) as u64),
                token,
            ) && exec.output_quantity > 0
            {
                *newly_produced.entry(bone_id.clone()).or_default() += exec.output_quantity;
                let avail = ledger.profile.owned_pool.bank_quantity(&bone_id);
                let bury_cnt = avail.min(exec.output_quantity);
                if bury_cnt > 0 {
                    let name = catalog
                        .items
                        .get(&bone_id)
                        .map_or(bone_id.as_str(), |i| i.display_name.as_str());
                    let step = TimedStep {
                        activity_id: format!("bury:{bone_id}"),
                        skill_id: PRAYER.into(),
                        label: format!("Bury {name}"),
                        actions: bury_cnt,
                        inputs: BTreeMap::from([(bone_id.clone(), bury_cnt)]),
                        currencies_gained: BTreeMap::from([(
                            PRAYER_POINTS.into(),
                            bury_cnt * per_bone,
                        )]),
                        complete: true,
                        ..Default::default()
                    };
                    if ledger.apply_timed(catalog, step).unwrap_or(false) {
                        break 'bone_loop;
                    }
                }
            }
        }
    }

    // 4. Direct safe Combat Bone Farming fallback (zero Prayer Point burn while farming!):
    // If bank bones and `apply_cached_chain` bone chains could not meet the floor, directly
    // dry-probe safe unlocked bone-dropping enemies with `prayers.clear()`, farm the highest
    // PP/hr strictly-safe enemy (`deaths == 0`, `!lethal_oneshot_warning`, zero excluded-skill XP),
    // commit via `apply_verified_combat`, and bury the looted bones via `apply_timed`.
    let have_pts = ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64;
    if have_pts >= (min_pts / 3).max(5_000) || token.is_cancelled() {
        return;
    }
    let bone_pp: BTreeMap<String, u64> = catalog
        .items
        .values()
        .filter_map(|it| {
            let bury = it.capabilities.bury.as_ref()?;
            if bury.currency_gain.currency_id != PRAYER_POINTS {
                return None;
            }
            let per_bone = crate::chain::bury_reward_per_item(catalog, &ledger.profile, &it.id);
            (per_bone > 0).then(|| (it.id.clone(), per_bone))
        })
        .collect();
    if bone_pp.is_empty() {
        return;
    }

    let mut prep_lo =
        sanitize_loadout_for_ledger(catalog, &ledger.profile, COMBAT, excluded_skills, None);
    let farm_style = super::matrix::infer_general_combat_style(
        catalog,
        &ledger.profile,
        &prep_lo,
        excluded_skills,
    );
    if farm_style.is_empty() {
        return;
    }
    prep_lo.prayers.clear();
    if farm_style != MAGIC {
        prep_lo.magic_spell = None;
    }
    if farm_style != RANGED {
        prep_lo.ammo = None;
    }
    ensure_stocked_food(
        runner,
        plans,
        excluded_skills,
        use_bank_stock,
        ledger,
        newly_produced,
        COMBAT,
        &mut prep_lo,
        1_000,
        seed.wrapping_add(701),
        token,
    );
    ensure_combat_style_supplies(
        runner,
        plans,
        excluded_skills,
        use_bank_stock,
        ledger,
        newly_produced,
        farm_style,
        &mut prep_lo,
        15_000,
        seed.wrapping_add(709),
        token,
    );
    prep_lo = sanitize_loadout_for_ledger(
        catalog,
        &ledger.profile,
        COMBAT,
        excluded_skills,
        Some(&prep_lo),
    );
    prep_lo.prayers.clear();
    if !super::matrix::ensure_legal_combat_stance(
        catalog,
        excluded_skills,
        farm_style,
        &mut prep_lo,
    ) {
        return;
    }

    // Enumerate ALL unlocked combat-area enemies that drop buryable bones directly from
    // `catalog` (do NOT go through `combat_training_options`, which samples only 6–8 enemies
    // for combat XP and can omit every bone-dropping enemy!).
    let player_hp_level = ledger.profile.skill_level("MelvorBase:Hitpoints");
    let mut bone_enemies: Vec<(CombatTarget, String, u32, u64, u64)> = Vec::new();
    let mut seen_enemies: BTreeSet<String> = BTreeSet::new();
    for area in catalog.combat_areas.values() {
        if !evaluate_requirements(
            &catalog.effective_combat_area_requirements(area),
            &ledger.profile,
            catalog,
        )
        .is_unlocked()
        {
            continue;
        }
        for enemy_id in &area.enemies {
            if !seen_enemies.insert(enemy_id.clone()) {
                continue;
            }
            let Some(en) = catalog.enemies.get(enemy_id) else {
                continue;
            };
            if !evaluate_requirements(
                &catalog.effective_enemy_requirements(en),
                &ledger.profile,
                catalog,
            )
            .is_unlocked()
            {
                continue;
            }
            let fixed_pp = en
                .drops
                .fixed_items
                .iter()
                .filter_map(|i| bone_pp.get(&i.item_id).copied())
                .max()
                .unwrap_or(0);
            let any_pp = en
                .drops
                .all_item_ids()
                .iter()
                .filter_map(|id| bone_pp.get(id).copied())
                .max()
                .unwrap_or(0);
            if any_pp == 0 {
                continue;
            }
            let challenge = en
                .levels
                .iter()
                .filter(|(id, _)| !id.ends_with(":Hitpoints"))
                .map(|(_, lvl)| *lvl)
                .max()
                .unwrap_or(1);
            bone_enemies.push((
                CombatTarget::EnemyInArea {
                    enemy_id: enemy_id.clone(),
                    area_id: area.id.clone(),
                },
                en.display_name.clone(),
                challenge,
                fixed_pp,
                any_pp,
            ));
        }
    }
    // Prioritize enemies within our survivability bracket (`challenge <= player_hp_level + 15`)
    // with guaranteed (`fixed_items`) high-value bones first, keeping easy safe enemies in range.
    bone_enemies.sort_by(|a, b| {
        let safe_a = a.2 <= player_hp_level.saturating_add(15);
        let safe_b = b.2 <= player_hp_level.saturating_add(15);
        safe_b
            .cmp(&safe_a)
            .then_with(|| (b.3 > 0).cmp(&(a.3 > 0)))
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| b.4.cmp(&a.4))
    });

    let mut farm_rng = Xoshiro256PlusPlus::seed_from_u64(seed.wrapping_add(0xB04E_5AFE));
    let dry_cfg = CombatSimConfig {
        cancel_token: Some(token.clone()),
        progression_mode: ProgressionMode::FrozenSnapshot,
        stop_on_death: true,
        max_duration_hours: 0.15,
        time_weather: Some(ledger.profile.time_weather.clone()),
        populate_bracket_cache: false,
        collect_stat_provenance: false,
        ..CombatSimConfig::default()
    };
    let mut safe_bone_farms: Vec<(CombatTarget, SkillLoadout, String, f64)> = Vec::new();
    for (target, label, _, _, _) in bone_enemies.into_iter().take(20) {
        if token.is_cancelled() {
            return;
        }
        let dry = simulate_combat_trial_with_config(
            catalog,
            &ledger.profile,
            &prep_lo,
            &target,
            CombatStopCondition::DurationHours(0.12),
            None,
            &dry_cfg,
            &mut farm_rng,
        );
        if dry.deaths > 0
            || dry.lethal_oneshot_warning
            || dry.elapsed_hours <= 1e-9
            || super::matrix::xp_map_trains_excluded(catalog, excluded_skills, &dry.xp_gained)
        {
            continue;
        }
        let pp_gained: u64 = dry
            .items_looted
            .iter()
            .filter_map(|(iid, &q)| bone_pp.get(iid).map(|&pp| q.saturating_mul(pp)))
            .sum();
        let pp_h = pp_gained as f64 / dry.elapsed_hours;
        if pp_h > 0.0 {
            safe_bone_farms.push((target, prep_lo.clone(), label, pp_h));
        }
    }
    safe_bone_farms.sort_by(|a, b| b.3.total_cmp(&a.3));

    let need_pts = min_pts.saturating_sub(have_pts).max(15_000);
    'farm_try: for (target, lo, label, pp_h) in safe_bone_farms.into_iter().take(6) {
        let est_h = (need_pts as f64 / pp_h * 1.15).clamp(2.0, 20.0);
        for dur_h in [est_h, 3.0_f64.min(est_h)] {
            if token.is_cancelled() {
                return;
            }
            let run_cfg = CombatSimConfig {
                cancel_token: Some(token.clone()),
                progression_mode: ProgressionMode::Dynamic,
                stop_on_death: true,
                max_duration_hours: dur_h,
                time_weather: Some(ledger.profile.time_weather.clone()),
                populate_bracket_cache: false,
                collect_stat_provenance: false,
                ..CombatSimConfig::default()
            };
            let out = simulate_combat_trial_with_config(
                catalog,
                &ledger.profile,
                &lo,
                &target,
                CombatStopCondition::DurationHours(dur_h),
                None,
                &run_cfg,
                &mut farm_rng,
            );
            if out.deaths > 0
                || out.lethal_oneshot_warning
                || out.elapsed_hours <= 1e-9
                || super::matrix::xp_map_trains_excluded(catalog, excluded_skills, &out.xp_gained)
            {
                continue;
            }
            let looted_bones: Vec<(String, u64, u64)> = out
                .items_looted
                .iter()
                .filter_map(|(iid, &q)| {
                    (q > 0)
                        .then(|| bone_pp.get(iid).map(|&pp| (iid.clone(), q, pp)))
                        .flatten()
                })
                .collect();
            if looted_bones.is_empty() {
                continue;
            }
            let mut inputs: BTreeMap<String, u64> = BTreeMap::new();
            for (k, &v) in out
                .food_consumed_by_item
                .iter()
                .chain(&out.ammo_consumed_by_item)
                .chain(&out.runes_consumed)
                .chain(&out.consumables_consumed)
            {
                if v > 0 {
                    *inputs.entry(k.clone()).or_default() += v;
                }
            }
            let loot = out.items_looted.clone();
            let step = TimedStep {
                activity_id: format!("bone_farm:{seed}"),
                skill_id: COMBAT.into(),
                label: format!("{label} (Bones for Prayer)"),
                active_hours: out.elapsed_hours,
                actions: out.kills,
                inputs,
                outputs: out.items_looted,
                currencies_gained: out.currency_looted,
                xp_by_skill: out.xp_gained,
                complete: true,
                ..Default::default()
            };
            if ledger
                .apply_verified_combat(catalog, &target, step)
                .unwrap_or(false)
            {
                for (iid, qty) in loot {
                    *newly_produced.entry(iid).or_default() += qty;
                }
                for (bone_id, qty, per_bone) in looted_bones {
                    let avail = ledger.profile.owned_pool.bank_quantity(&bone_id);
                    let bury_cnt = avail.min(qty);
                    if bury_cnt == 0 {
                        continue;
                    }
                    let name = catalog
                        .items
                        .get(&bone_id)
                        .map_or(bone_id.as_str(), |i| i.display_name.as_str());
                    let bstep = TimedStep {
                        activity_id: format!("bury:{bone_id}"),
                        skill_id: PRAYER.into(),
                        label: format!("Bury {name}"),
                        actions: bury_cnt,
                        inputs: BTreeMap::from([(bone_id, bury_cnt)]),
                        currencies_gained: BTreeMap::from([(
                            PRAYER_POINTS.into(),
                            bury_cnt * per_bone,
                        )]),
                        complete: true,
                        ..Default::default()
                    };
                    let _ = ledger.apply_timed(catalog, bstep);
                }
                break 'farm_try;
            }
        }
    }
}

/// Ensure Ranged ammo / Magic spell runes (and a starter unlocked weapon if the player owns none)
/// are legally acquired via `apply_cached_chain` before executing Ranged/Magic combat.
#[allow(clippy::too_many_arguments)]
fn ensure_combat_style_supplies(
    runner: &SimRunner,
    plans: &Plans,
    excluded_skills: &BTreeSet<String>,
    use_bank_stock: bool,
    ledger: &mut Ledger,
    newly_produced: &mut BTreeMap<String, u64>,
    skill_id: &str,
    lo: &mut SkillLoadout,
    min_consumables: u64,
    seed: u64,
    token: &SimJobToken,
) {
    let catalog = runner.catalog();
    let opt_plans = plans.optional(excluded_skills);
    let weapon_slot = upgrades::UpgradeSlot::Equipment(WEAPON_SLOT.into());

    // 1. If training Melee/Ranged/Magic and player owns NO unlocked weapon with a stance training
    // `skill_id`, legally acquire a simple unlocked obtainable weapon (and equip the best owned
    // matching weapon onto `lo`).
    if matches!(
        skill_id,
        "MelvorBase:Attack" | "MelvorBase:Strength" | "MelvorBase:Defence" | RANGED | MAGIC
    ) && !token.is_cancelled()
    {
        let trainable = |stance_id: &str| {
            catalog.attack_stances.get(stance_id).is_some_and(|st| {
                st.experience_gain
                    .iter()
                    .any(|g| g.skill_id == skill_id && g.experience_per_damage > 0.0)
            })
        };
        let owned_matching = catalog
            .items
            .values()
            .filter(|it| {
                upgrades::profile_owns(&ledger.profile, &it.id)
                    && upgrades::gear_requirements_met(
                        catalog,
                        &ledger.profile,
                        COMBAT,
                        it,
                        &weapon_slot,
                    )
                    && it
                        .capabilities
                        .weapon
                        .as_ref()
                        .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                        .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
            })
            .max_by(|a, b| {
                let pa: f64 = a
                    .capabilities
                    .equipment
                    .as_ref()
                    .map_or(0.0, |e| e.stats.power_ratings.values().sum());
                let pb: f64 = b
                    .capabilities
                    .equipment
                    .as_ref()
                    .map_or(0.0, |e| e.stats.power_ratings.values().sum());
                pa.total_cmp(&pb)
            });
        if let Some(best_owned) = owned_matching {
            // Ensure `lo` equips a weapon that actually supports `skill_id`!
            let cur_trains = lo
                .equipment
                .get(WEAPON_SLOT)
                .and_then(|id| catalog.items.get(id))
                .and_then(|it| it.capabilities.weapon.as_ref())
                .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)));
            if !cur_trains {
                let base_snapshot = lo.clone();
                crate::optimizer::equip_item_safely(
                    catalog,
                    lo,
                    WEAPON_SLOT,
                    &best_owned.id,
                    &base_snapshot,
                );
            }
        } else {
            let mut starters: Vec<(usize, String)> = catalog
                .items
                .values()
                .filter(|it| {
                    upgrades::gear_requirements_met(
                        catalog,
                        &ledger.profile,
                        COMBAT,
                        it,
                        &weapon_slot,
                    ) && it
                        .capabilities
                        .weapon
                        .as_ref()
                        .and_then(|w| catalog.weapon_types.get(&w.weapon_type))
                        .is_some_and(|wt| wt.stances.iter().any(|s| trainable(s)))
                        && catalog
                            .acquisition_index
                            .sources_for_item(&it.id, &ledger.profile, false)
                            .iter()
                            .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                })
                .map(|it| {
                    let req_n = it
                        .capabilities
                        .equipment
                        .as_ref()
                        .map_or(0, |e| e.requirements.len());
                    (req_n, it.id.clone())
                })
                .collect();
            starters.sort();
            for (i, (_, wid)) in starters.into_iter().take(10).enumerate() {
                let mut req = ChainRequest::new(
                    ledger.profile.clone(),
                    ChainTarget::Item {
                        item_id: wid.clone(),
                    },
                );
                req.objective = ObjectiveMetric::FastestTime;
                req.denominator = RateDenominator::WallClockMax;
                req.use_bank_for_submaterials = use_bank_stock;
                req.fund_gp = true;
                req.mode = CalcMode::TargetQuantity(1);
                req.progression_mode = Some(ProgressionMode::Dynamic);
                if let Some(exec) = try_apply_cached_chain_tx(
                    ledger,
                    opt_plans,
                    catalog,
                    &req,
                    Some(runner.cache()),
                    seed.wrapping_add(i as u64 * 19 + 3),
                    token,
                ) && exec.output_quantity >= 1
                {
                    *newly_produced.entry(wid.clone()).or_default() += exec.output_quantity;
                    let base_snapshot = lo.clone();
                    crate::optimizer::equip_item_safely(
                        catalog,
                        lo,
                        WEAPON_SLOT,
                        &wid,
                        &base_snapshot,
                    );
                    break;
                }
            }
        }
    }

    // 2. If weapon needs ammo (Ranged) — or is a thrown weapon whose weapon stack IS the ammo —
    // ensure matching unlocked ammo is stocked & equipped (preferring Bow/Crossbow + replenishable
    // Arrows/Bolts when a thrown weapon stack runs low).
    let weapon_item = lo
        .equipment
        .get(WEAPON_SLOT)
        .and_then(|id| catalog.items.get(id));
    let is_thrown_weapon = weapon_item.is_some_and(|w| {
        let req = w
            .capabilities
            .weapon
            .as_ref()
            .and_then(|wc| wc.required_ammo_type.as_ref());
        let eq = w
            .capabilities
            .equipment
            .as_ref()
            .and_then(|ec| ec.ammo_type.as_ref());
        req.is_some() && req == eq
    });
    if is_thrown_weapon
        && let Some(w) = weapon_item
        && !token.is_cancelled()
    {
        let have = ledger
            .profile
            .owned_pool
            .bank_quantity(&w.id)
            .max(ledger.profile.owned_pool.consumable_quantity(&w.id));
        if have < min_consumables
            && catalog
                .acquisition_index
                .sources_for_item(&w.id, &ledger.profile, false)
                .iter()
                .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
        {
            let mut req = ChainRequest::new(
                ledger.profile.clone(),
                ChainTarget::Item {
                    item_id: w.id.clone(),
                },
            );
            req.objective = ObjectiveMetric::FastestTime;
            req.denominator = RateDenominator::WallClockMax;
            req.use_bank_for_submaterials = use_bank_stock;
            req.fund_gp = true;
            req.mode = CalcMode::TargetQuantity((min_consumables - have).clamp(500, 10_000));
            req.progression_mode = Some(ProgressionMode::Dynamic);
            if let Some(exec) = try_apply_cached_chain_tx(
                ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add(55),
                token,
            ) && exec.output_quantity > 0
            {
                *newly_produced.entry(w.id.clone()).or_default() += exec.output_quantity;
            }
        }
    }
    let req_ammo_type = lo
        .equipment
        .get(WEAPON_SLOT)
        .and_then(|id| catalog.items.get(id))
        .and_then(|it| it.capabilities.weapon.as_ref())
        .and_then(|w| w.required_ammo_type.clone())
        .or_else(|| {
            if skill_id != RANGED {
                return None;
            }
            catalog
                .items
                .values()
                .filter(|it| {
                    upgrades::profile_owns(&ledger.profile, &it.id)
                        && upgrades::gear_requirements_met(
                            catalog,
                            &ledger.profile,
                            COMBAT,
                            it,
                            &weapon_slot,
                        )
                })
                .find_map(|it| {
                    it.capabilities
                        .weapon
                        .as_ref()
                        .and_then(|w| w.required_ammo_type.clone())
                })
        });
    if let Some(req_type) = req_ammo_type {
        let ammo_slot = upgrades::UpgradeSlot::Equipment(AMMO_SLOT.into());
        let mut ammo_cands: Vec<(String, u64, usize)> = catalog
            .items
            .values()
            .filter(|it| {
                upgrades::gear_requirements_met(catalog, &ledger.profile, COMBAT, it, &ammo_slot)
                    && it
                        .capabilities
                        .equipment
                        .as_ref()
                        .is_some_and(|eq| eq.ammo_type.as_deref() == Some(req_type.as_str()))
            })
            .map(|it| {
                let qty = ledger
                    .profile
                    .owned_pool
                    .bank_quantity(&it.id)
                    .max(ledger.profile.owned_pool.consumable_quantity(&it.id));
                let req_n = it
                    .capabilities
                    .equipment
                    .as_ref()
                    .map_or(0, |e| e.requirements.len());
                (it.id.clone(), qty, req_n)
            })
            .collect();
        ammo_cands.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        if let Some((aid, qty, _)) = ammo_cands.first().cloned() {
            let mut refilled = false;
            if qty < min_consumables && !token.is_cancelled() {
                for (i, (cand_id, cur_q, _)) in ammo_cands.iter().take(8).enumerate() {
                    if !catalog
                        .acquisition_index
                        .sources_for_item(cand_id, &ledger.profile, false)
                        .iter()
                        .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                    {
                        continue;
                    }
                    let want = min_consumables.saturating_sub(*cur_q).max(300);
                    let mut req = ChainRequest::new(
                        ledger.profile.clone(),
                        ChainTarget::Item {
                            item_id: cand_id.clone(),
                        },
                    );
                    req.objective = ObjectiveMetric::FastestTime;
                    req.denominator = RateDenominator::WallClockMax;
                    req.use_bank_for_submaterials = use_bank_stock;
                    req.fund_gp = true;
                    req.mode = CalcMode::TargetQuantity(want);
                    req.progression_mode = Some(ProgressionMode::Dynamic);
                    if let Some(exec) = try_apply_cached_chain_tx(
                        ledger,
                        opt_plans,
                        catalog,
                        &req,
                        Some(runner.cache()),
                        seed.wrapping_add(i as u64 * 37 + 9),
                        token,
                    ) && exec.output_quantity > 0
                    {
                        *newly_produced.entry(cand_id.clone()).or_default() += exec.output_quantity;
                        lo.ammo = Some(mi2_data::profile::ConsumableSlotConfig::new(
                            cand_id,
                            mi2_data::profile::DepletionMode::Deplete,
                        ));
                        lo.equipment.insert(AMMO_SLOT.into(), cand_id.clone());
                        refilled = true;
                        break;
                    }
                }
            }
            if !refilled {
                let keep_existing = lo.ammo.as_ref().and_then(|existing| {
                    ammo_cands
                        .iter()
                        .find(|(id, q, _)| id == &existing.item_id && *q > 0)
                        .map(|(id, _, _)| id.clone())
                });
                if qty < min_consumables
                    && let Some(existing_id) = keep_existing
                {
                    lo.ammo = Some(mi2_data::profile::ConsumableSlotConfig::new(
                        &existing_id,
                        mi2_data::profile::DepletionMode::Deplete,
                    ));
                    lo.equipment.insert(AMMO_SLOT.into(), existing_id);
                } else if qty > 0 {
                    lo.ammo = Some(mi2_data::profile::ConsumableSlotConfig::new(
                        &aid,
                        mi2_data::profile::DepletionMode::Deplete,
                    ));
                    lo.equipment.insert(AMMO_SLOT.into(), aid);
                }
            }
        }
    }

    // 3. If Magic spell is active (or training Magic), ensure best unlocked spell + runes are stocked.
    // If the highest-power newly unlocked spell (e.g., Lv 90) uses runes that fail to acquire,
    // gracefully fall back to the highest-power unlocked spell whose runes CAN be crafted/stocked!
    if skill_id == MAGIC || lo.magic_spell.is_some() {
        let weapon_elements: Vec<String> = lo
            .equipment
            .get(WEAPON_SLOT)
            .and_then(|id| catalog.items.get(id))
            .and_then(|it| it.capabilities.weapon.as_ref())
            .map(|w| w.elements.clone())
            .unwrap_or_default();
        let mut spells: Vec<&mi2_data::MagicSpell> = catalog
            .magic_spells
            .values()
            .filter(|sp| {
                let el_ok = weapon_elements.is_empty()
                    || weapon_elements.iter().any(|el| el == &sp.element);
                el_ok
                    && evaluate_requirements(
                        &catalog.effective_magic_spell_requirements(sp),
                        &ledger.profile,
                        catalog,
                    )
                    .is_unlocked()
            })
            .collect();
        spells.sort_by(|a, b| {
            super::matrix::spell_strength_key(b)
                .cmp(&super::matrix::spell_strength_key(a))
                .then_with(|| a.id.cmp(&b.id))
        });

        for (sp_idx, sp) in spells.into_iter().take(8).enumerate() {
            if token.is_cancelled() {
                break;
            }
            let runes: Vec<String> = sp
                .rune_costs
                .iter()
                .filter(|r| r.quantity > 0)
                .map(|r| r.item_id.clone())
                .collect();
            let mut all_ok = true;
            for (i, rid) in runes.iter().enumerate() {
                let have = ledger
                    .profile
                    .owned_pool
                    .bank_quantity(rid)
                    .max(ledger.profile.owned_pool.consumable_quantity(rid));
                if have < min_consumables {
                    let mut req = ChainRequest::new(
                        ledger.profile.clone(),
                        ChainTarget::Item {
                            item_id: rid.clone(),
                        },
                    );
                    req.objective = ObjectiveMetric::FastestTime;
                    req.denominator = RateDenominator::WallClockMax;
                    req.use_bank_for_submaterials = use_bank_stock;
                    req.fund_gp = true;
                    req.mode = CalcMode::TargetQuantity((min_consumables - have).max(400));
                    req.progression_mode = Some(ProgressionMode::Dynamic);
                    if let Some(exec) = try_apply_cached_chain_tx(
                        ledger,
                        opt_plans,
                        catalog,
                        &req,
                        Some(runner.cache()),
                        seed.wrapping_add((sp_idx * 97 + i * 41 + 13) as u64),
                        token,
                    ) && exec.output_quantity > 0
                    {
                        *newly_produced.entry(rid.clone()).or_default() += exec.output_quantity;
                    }
                }
                let final_have = ledger
                    .profile
                    .owned_pool
                    .bank_quantity(rid)
                    .max(ledger.profile.owned_pool.consumable_quantity(rid));
                if final_have < 200 {
                    all_ok = false;
                    break;
                }
            }
            if all_ok {
                lo.magic_spell = Some(sp.id.clone());
                lo.rune_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
                break;
            }
        }
    }
}

/// Decrement `newly_produced` whenever items are consumed so starting bank stock
/// is never miscounted as newly produced surplus.
fn debit_newly_produced(
    newly_produced: &mut BTreeMap<String, u64>,
    consumed: &BTreeMap<String, u64>,
) {
    for (iid, &qty) in consumed {
        if qty > 0
            && let Some(np) = newly_produced.get_mut(iid)
        {
            *np = np.saturating_sub(qty);
        }
    }
}

/// Apply consumed/produced deltas from all newly committed `Ledger` steps in `from_idx..`.
fn sync_newly_produced_steps(
    steps: &[PlanStep],
    from_idx: usize,
    newly_produced: &mut BTreeMap<String, u64>,
) {
    for ps in &steps[from_idx..] {
        debit_newly_produced(newly_produced, &ps.step.inputs);
        for (iid, &qty) in &ps.step.outputs {
            if qty > 0 {
                *newly_produced.entry(iid.clone()).or_default() += qty;
            }
        }
    }
}

/// Emit a standalone `"PassiveSupport"` phase whenever prep/instant/skipped-chunk steps
/// were appended to `ledger.steps` since `start_step` so `macro_phases` never orphans steps.
fn emit_support_phase_if_needed(
    macro_phases: &mut Vec<GuidePhase>,
    ledger: &Ledger,
    start_step: usize,
    start_h: f64,
    title: impl Into<String>,
) {
    let end_step = ledger.steps.len();
    if end_step <= start_step {
        return;
    }
    let count = end_step - start_step;
    let finish_h = ledger.elapsed_hours;
    let dur_h = (finish_h - start_h).max(0.0);
    macro_phases.push(GuidePhase {
        id: format!("phase-{}", macro_phases.len()),
        title: title.into(),
        summary: format!(
            "{dur_h:.1}h · {count} step{}",
            if count == 1 { "" } else { "s" }
        ),
        kind: "PassiveSupport".into(),
        start_hours: start_h,
        finish_hours: finish_h,
        duration_hours: dur_h,
        active_step_start: start_step,
        active_step_end: end_step,
        skills_advanced: BTreeMap::new(),
        target_checkpoints: BTreeMap::new(),
        synergies: vec![],
        unlocks_gained: vec![],
        passive_directives: vec![],
    });
}

/// Honestly grow a Farming-produced item (e.g., Herblore herbs like `PenrilHerb`, `SourweedHerb`,
/// `MantalymeHerb`) using the real `simulate_passive_goal_at` simulator when `apply_cached_chain`
/// cannot source it directly, debiting real seeds/compost/GP and advancing `ledger.elapsed_hours`!
#[allow(clippy::too_many_arguments)]
fn grow_farming_item_honestly(
    runner: &SimRunner,
    plans: &Plans,
    excluded_skills: &BTreeSet<String>,
    use_bank_stock: bool,
    ledger: &mut Ledger,
    ranching: &mut crate::passive::RanchContinuation,
    newly_produced: &mut BTreeMap<String, u64>,
    passive_summary: &mut Vec<PassiveDirective>,
    item_id: &str,
    want_qty: u64,
    seed: u64,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> bool {
    const ALIVE: &str = "MelvorBase:RanchingAnimalTimeSpentAliveStatistic";
    let catalog = runner.catalog();
    if upgrades::excludes_training(catalog, excluded_skills, "MelvorBase:Farming") {
        return false;
    }
    let Some(recipe) = catalog.farming_recipes.values().find(|r| {
        r.product.item_id == item_id
            && super::passive_lane::passive_target_unlocked(
                catalog,
                &ledger.profile,
                &crate::passive::PassiveTarget::Farming {
                    recipe_id: r.id.clone(),
                },
            )
    }) else {
        return false;
    };

    let opt_plans = plans.optional(excluded_skills);
    let target = crate::passive::PassiveTarget::Farming {
        recipe_id: recipe.id.clone(),
    };
    let mut gained_total = 0u64;
    let max_rounds = if want_qty >= 2_000 { 4usize } else { 2usize };
    let cap_hours = if want_qty >= 2_000 { 720.0 } else { 240.0 };
    for round in 0..max_rounds {
        if token.is_cancelled() || gained_total >= want_qty {
            break;
        }
        // Legally acquire required seeds/ingredients scaled to `want_qty` so a single harvest
        // yields thousands of herbs instead of stalling at 400 herbs!
        for (i, ing) in recipe.ingredients.items.iter().enumerate() {
            if ing.quantity <= 0 {
                continue;
            }
            let need_seed = ((ing.quantity as u64) * (want_qty / 10).clamp(40, 600)).max(40);
            let have = ledger
                .profile
                .owned_pool
                .bank_quantity(&ing.item_id)
                .max(ledger.profile.owned_pool.consumable_quantity(&ing.item_id));
            if have < need_seed {
                let mut seed_req = ChainRequest::new(
                    ledger.profile.clone(),
                    ChainTarget::Item {
                        item_id: ing.item_id.clone(),
                    },
                );
                seed_req.objective = ObjectiveMetric::FastestTime;
                seed_req.denominator = RateDenominator::WallClockMax;
                seed_req.use_bank_for_submaterials = use_bank_stock;
                seed_req.fund_gp = true;
                seed_req.progression_mode = Some(ProgressionMode::Dynamic);
                for seed_qty in [(need_seed - have).min(400), 100, 25, 10] {
                    if seed_qty == 0 {
                        continue;
                    }
                    seed_req.mode = CalcMode::TargetQuantity(seed_qty);
                    let before_steps = ledger.steps.len();
                    if let Some(exec) = try_apply_cached_chain_tx(
                        ledger,
                        opt_plans,
                        catalog,
                        &seed_req,
                        Some(runner.cache()),
                        seed.wrapping_add((round * 37 + i * 11 + seed_qty as usize) as u64),
                        token,
                    ) && exec.output_quantity > 0
                    {
                        sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                        break;
                    }
                }
            }
        }
        let demand = crate::passive::PassiveDemand {
            target: target.clone(),
            duration_hours_cap: Some(cap_hours),
            assume_infinite_inputs: false,
            ..crate::passive::PassiveDemand::farming("", 0)
        };
        let mut plan = crate::passive::training_slots(catalog, &ledger.profile, demand);
        plan.ranching = ranching.clone();
        let Some(al) = plan.allocations.first() else {
            break;
        };
        if al.assigned_slots.is_empty() {
            break;
        }
        let slot_count = al.assigned_slots.len();
        let Some(t) = crate::passive::simulate_passive_goal_at(
            catalog,
            &ledger.profile,
            &plan,
            rng,
            token,
            None,
            ledger.elapsed_hours,
        ) else {
            break;
        };
        let got = t.products.get(item_id).copied().unwrap_or(0)
            + t.byproducts.get(item_id).copied().unwrap_or(0);
        if got == 0 {
            break;
        }
        let increments = crate::mastery::passive_goal_increments(
            catalog,
            target.skill_id(),
            target.target_id(),
            &t,
        );
        crate::mastery::register_pen_updates(catalog, &mut ledger.profile, &t);
        crate::planner::ledger::credit_tasks(catalog, &mut ledger.profile, &increments);
        for (animal, minutes) in &t.ranching_animal_minutes_alive {
            *ledger
                .profile
                .ranching_animal_statistics
                .entry(ALIVE.into())
                .or_default()
                .entry(animal.clone())
                .or_default() += *minutes as f64 / 60.0;
        }
        // Debit consumed seeds/compost/GP honestly.
        let mut consumed = BTreeMap::new();
        for (iid, &q) in t
            .ingredients_consumed
            .iter()
            .chain(&t.automation_items_consumed)
            .chain(&t.compost_consumed)
            .chain(&t.consumables_consumed)
        {
            if q > 0 {
                let hb = ledger.profile.owned_pool.bank_quantity(iid);
                let hc = ledger.profile.owned_pool.consumable_quantity(iid);
                let take = q.min(hb.max(hc));
                if take > 0 {
                    ledger
                        .profile
                        .owned_pool
                        .set_bank_quantity(iid, hb.saturating_sub(take));
                    ledger
                        .profile
                        .owned_pool
                        .set_consumable_quantity(iid, hc.saturating_sub(take));
                    *consumed.entry(iid.clone()).or_default() += take;
                }
            }
        }
        debit_newly_produced(newly_produced, &consumed);
        for (cid, &q) in &t.currencies_consumed {
            if q > 0 {
                let h = ledger.profile.owned_pool.currency(cid).max(0) as u64;
                ledger
                    .profile
                    .owned_pool
                    .set_currency(cid, h.saturating_sub(q) as i64);
            }
        }
        if t.direct_gp_cost > 0
            && !t
                .currencies_consumed
                .keys()
                .any(|k| crate::chain::is_gp_currency(k))
        {
            let h = ledger.profile.owned_pool.currency(GOLD).max(0) as u64;
            ledger
                .profile
                .owned_pool
                .set_currency(GOLD, h.saturating_sub(t.direct_gp_cost) as i64);
        }
        // Credit real harvested products, item statistics & Farming XP.
        let gained_stat = format!("{}ItemGained", target.skill_id());
        let mut produced = BTreeMap::new();
        for (iid, &q) in t.products.iter().chain(&t.byproducts) {
            if q > 0 {
                let cb = ledger.profile.owned_pool.bank_quantity(iid);
                let next_b = cb.saturating_add(q);
                ledger.profile.owned_pool.set_bank_quantity(iid, next_b);
                if ledger
                    .profile
                    .owned_pool
                    .consumable_quantities
                    .contains_key(iid)
                {
                    let cc = ledger.profile.owned_pool.consumable_quantity(iid);
                    ledger
                        .profile
                        .owned_pool
                        .set_consumable_quantity(iid, cc.saturating_add(q).max(next_b));
                }
                let prev_gained = ledger.profile.item_statistic(&gained_stat, iid);
                ledger
                    .profile
                    .set_item_statistic(&gained_stat, iid, prev_gained + q as f64);
                let prev_found = ledger
                    .profile
                    .item_statistic("MelvorBase:BankItemFound", iid);
                ledger.profile.set_item_statistic(
                    "MelvorBase:BankItemFound",
                    iid,
                    prev_found + q as f64,
                );
                ledger.profile.discovered_items.insert(iid.clone());
                *newly_produced.entry(iid.clone()).or_default() += q;
                *produced.entry(iid.clone()).or_default() += q;
            }
        }
        let mut total_xp = 0.0;
        for (sid, gain) in t.xp_by_skill {
            if gain > 0.0 {
                let cur_xp = ledger.profile.skills.get(&sid).map_or(0.0, |s| {
                    s.xp.max(crate::skills::standard_xp_for_level(s.level))
                });
                let new_xp = cur_xp + gain;
                let new_lvl = crate::skills::standard_level_from_xp(
                    new_xp,
                    mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
                );
                ledger.profile.set_skill_progress(&sid, new_lvl, new_xp);
                total_xp += gain;
            }
        }
        ledger
            .profile
            .farming
            .plot_assignments
            .extend(t.successor_plots);
        ranching.apply(t.successor_ranching, &mut ledger.profile);
        let wall_h = t.passive_wall_hours.max(0.0);
        ledger.elapsed_hours += wall_h;
        passive_summary.push(PassiveDirective {
            lane: "Farming".into(),
            activity_id: format!("farming:{}", recipe.id),
            label: recipe.display_name.clone(),
            slots: slot_count,
            duration_hours: wall_h,
            supplies_needed: consumed,
            expected_outputs: produced,
            expected_xp: total_xp,
            note: format!("Dedicated Farming harvest for {}", recipe.display_name),
        });
        gained_total = gained_total.saturating_add(got);
    }
    gained_total > 0
}

/// Replay any executable LP-allocated `ActivityKind::Instant` conversions
/// (`ShopBuy`, `Openable`, `Bury`, `ItemUpgrade`) that currently have their
/// required inputs/currencies available on the `Ledger` (F4).
fn execute_ready_instants(
    catalog: &GameCatalog,
    campaign: &CampaignState,
    excluded_skills: &BTreeSet<String>,
    ledger: &mut Ledger,
    remaining_instants: &mut BTreeMap<usize, u64>,
    newly_produced: &mut BTreeMap<String, u64>,
    rng: &mut Xoshiro256PlusPlus,
) {
    let keys: Vec<usize> = remaining_instants.keys().copied().collect();
    for col_idx in keys {
        let Some(&rem) = remaining_instants.get(&col_idx) else {
            continue;
        };
        if rem == 0 {
            continue;
        }
        let col = &campaign.matrix.columns[col_idx];
        match &col.action {
            ColumnAction::ShopBuy { purchase_id } => {
                let Some(shop) = catalog.shop_purchases.get(purchase_id) else {
                    remaining_instants.insert(col_idx, 0);
                    continue;
                };
                if !evaluate_requirements(
                    &catalog.effective_shop_purchase_requirements(shop),
                    &ledger.profile,
                    catalog,
                )
                .is_unlocked()
                {
                    continue;
                }
                let mut affordable = rem;
                for it in &shop.costs.items {
                    if it.quantity > 0 {
                        let have = ledger.profile.owned_pool.bank_quantity(&it.item_id);
                        affordable = affordable.min(have / (it.quantity as u64));
                    }
                }
                for cur in &shop.costs.currencies {
                    if cur.quantity > 0 {
                        let have =
                            ledger.profile.owned_pool.currency(&cur.currency_id).max(0) as u64;
                        affordable = affordable.min(have / (cur.quantity as u64));
                    }
                }
                if affordable == 0 {
                    continue;
                }
                let inputs: BTreeMap<String, u64> = shop
                    .costs
                    .items
                    .iter()
                    .filter(|it| it.quantity > 0)
                    .map(|it| (it.item_id.clone(), (it.quantity as u64) * affordable))
                    .collect();
                let currencies_spent: BTreeMap<String, u64> = shop
                    .costs
                    .currencies
                    .iter()
                    .filter(|c| c.quantity > 0)
                    .map(|c| (c.currency_id.clone(), (c.quantity as u64) * affordable))
                    .collect();
                let outputs: BTreeMap<String, u64> = shop
                    .provides
                    .items
                    .iter()
                    .filter(|it| it.quantity > 0)
                    .map(|it| (it.item_id.clone(), (it.quantity as u64) * affordable))
                    .collect();
                let currencies_gained: BTreeMap<String, u64> = shop
                    .provides
                    .currencies
                    .iter()
                    .filter(|c| c.quantity > 0)
                    .map(|c| (c.currency_id.clone(), (c.quantity as u64) * affordable))
                    .collect();
                let step = TimedStep {
                    activity_id: format!("shop_buy:{purchase_id}"),
                    skill_id: "MelvorBase:Shop".into(),
                    label: col.label.clone(),
                    actions: affordable,
                    inputs: inputs.clone(),
                    outputs: outputs.clone(),
                    currencies_spent,
                    currencies_gained,
                    complete: true,
                    ..Default::default()
                };
                if ledger.apply_timed(catalog, step).unwrap_or(false) {
                    debit_newly_produced(newly_produced, &inputs);
                    for (iid, qty) in outputs {
                        *newly_produced.entry(iid).or_default() += qty;
                    }
                    remaining_instants.insert(col_idx, rem.saturating_sub(affordable));
                }
            }
            ColumnAction::Openable { item_id } => {
                let Some(openable) = catalog
                    .items
                    .get(item_id)
                    .and_then(|i| i.capabilities.openable.as_ref())
                else {
                    remaining_instants.insert(col_idx, 0);
                    continue;
                };
                if !evaluate_requirements(&openable.requirements, &ledger.profile, catalog)
                    .is_unlocked()
                {
                    continue;
                }
                let avail = ledger.profile.owned_pool.bank_quantity(item_id);
                let count = rem.min(avail);
                if count == 0 {
                    continue;
                }
                let mut outputs: BTreeMap<String, u64> = BTreeMap::new();
                for fixed in &openable.always_drops {
                    if fixed.quantity > 0 {
                        *outputs.entry(fixed.item_id.clone()).or_default() +=
                            (fixed.quantity as u64) * count;
                    }
                }
                if !openable.drop_table.is_empty() {
                    let weights: Vec<f64> = openable
                        .drop_table
                        .iter()
                        .map(|d| d.weight.max(0.0))
                        .collect();
                    let total_w: f64 = weights.iter().sum();
                    if total_w > 0.0 {
                        for _ in 0..count {
                            if let Some(entry) =
                                roll_weighted(rng, &openable.drop_table, |d| d.weight.max(0.0))
                            {
                                let q = next_inclusive_i64(
                                    rng,
                                    entry.min_quantity.max(0),
                                    entry.max_quantity.max(entry.min_quantity.max(0)),
                                );
                                if q > 0 {
                                    *outputs.entry(entry.item_id.clone()).or_default() += q as u64;
                                }
                            }
                        }
                    }
                }
                let inputs = BTreeMap::from([(item_id.clone(), count)]);
                let step = TimedStep {
                    activity_id: format!("open:{item_id}"),
                    skill_id: String::new(),
                    label: col.label.clone(),
                    actions: count,
                    inputs: inputs.clone(),
                    outputs: outputs.clone(),
                    complete: true,
                    ..Default::default()
                };
                if ledger.apply_timed(catalog, step).unwrap_or(false) {
                    debit_newly_produced(newly_produced, &inputs);
                    for (iid, qty) in outputs {
                        *newly_produced.entry(iid).or_default() += qty;
                    }
                    remaining_instants.insert(col_idx, rem.saturating_sub(count));
                }
            }
            ColumnAction::Bury { item_id } => {
                if upgrades::excludes_training(catalog, excluded_skills, PRAYER) {
                    remaining_instants.insert(col_idx, 0);
                    continue;
                }
                let Some(bury) = catalog
                    .items
                    .get(item_id)
                    .and_then(|i| i.capabilities.bury.as_ref())
                else {
                    remaining_instants.insert(col_idx, 0);
                    continue;
                };
                let avail = ledger.profile.owned_pool.bank_quantity(item_id);
                let per_bone =
                    crate::chain::bury_reward_per_item(catalog, &ledger.profile, item_id);
                let count = rem.min(avail);
                if count == 0 || per_bone == 0 {
                    continue;
                }
                let gained = per_bone * count;
                let inputs = BTreeMap::from([(item_id.clone(), count)]);
                let step = TimedStep {
                    activity_id: format!("bury:{item_id}"),
                    skill_id: "MelvorBase:Prayer".into(),
                    label: col.label.clone(),
                    actions: count,
                    inputs: inputs.clone(),
                    currencies_gained: BTreeMap::from([(
                        bury.currency_gain.currency_id.clone(),
                        gained,
                    )]),
                    complete: true,
                    ..Default::default()
                };
                if ledger.apply_timed(catalog, step).unwrap_or(false) {
                    debit_newly_produced(newly_produced, &inputs);
                    remaining_instants.insert(col_idx, rem.saturating_sub(count));
                }
            }
            ColumnAction::ItemUpgrade { upgrade_id } => {
                let Some(upg) = catalog.item_upgrades.get(upgrade_id) else {
                    remaining_instants.insert(col_idx, 0);
                    continue;
                };
                if !evaluate_requirements(
                    &catalog.effective_item_upgrade_requirements(upg),
                    &ledger.profile,
                    catalog,
                )
                .is_unlocked()
                {
                    continue;
                }
                let mut affordable = rem;
                for it in &upg.costs.items {
                    if it.quantity > 0 {
                        let have = ledger.profile.owned_pool.bank_quantity(&it.item_id);
                        affordable = affordable.min(have / (it.quantity as u64));
                    }
                }
                for cur in &upg.costs.currencies {
                    if cur.quantity > 0 {
                        let have =
                            ledger.profile.owned_pool.currency(&cur.currency_id).max(0) as u64;
                        affordable = affordable.min(have / (cur.quantity as u64));
                    }
                }
                if affordable == 0 || upg.quantity_per_upgrade <= 0 {
                    continue;
                }
                let inputs: BTreeMap<String, u64> = upg
                    .costs
                    .items
                    .iter()
                    .filter(|it| it.quantity > 0)
                    .map(|it| (it.item_id.clone(), (it.quantity as u64) * affordable))
                    .collect();
                let currencies_spent: BTreeMap<String, u64> = upg
                    .costs
                    .currencies
                    .iter()
                    .filter(|c| c.quantity > 0)
                    .map(|c| (c.currency_id.clone(), (c.quantity as u64) * affordable))
                    .collect();
                let out_qty = (upg.quantity_per_upgrade as u64) * affordable;
                let outputs = BTreeMap::from([(upg.upgraded_item.clone(), out_qty)]);
                let step = TimedStep {
                    activity_id: format!("upgrade_item:{upgrade_id}"),
                    skill_id: String::new(),
                    label: col.label.clone(),
                    actions: affordable,
                    inputs: inputs.clone(),
                    outputs: outputs.clone(),
                    currencies_spent,
                    complete: true,
                    ..Default::default()
                };
                if ledger.apply_timed(catalog, step).unwrap_or(false) {
                    debit_newly_produced(newly_produced, &inputs);
                    *newly_produced.entry(upg.upgraded_item.clone()).or_default() += out_qty;
                    remaining_instants.insert(col_idx, rem.saturating_sub(affordable));
                }
            }
            _ => {}
        }
    }
}

/// Replay real unlock preparation steps on `Ledger` (Astrology Knowledge study,
/// item chain acquisition, Mastery Guild completion, verified quest kills) without
/// ever minting phantom stock or synthetic ranks (F2).
#[allow(clippy::too_many_arguments)]
fn replay_unlock_prep(
    runner: &SimRunner,
    step0_profile: &PlayerProfile,
    plans: &Plans,
    excluded_skills: &BTreeSet<String>,
    use_bank_stock: bool,
    unlock: &super::unlocks::CampaignUnlock,
    ledger: &mut Ledger,
    newly_produced: &mut BTreeMap<String, u64>,
    seed: u64,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> bool {
    let catalog = runner.catalog();
    let opt_plans = plans.optional(excluded_skills);

    let acquire_item = |item_id: &str,
                        ledger: &mut Ledger,
                        newly_produced: &mut BTreeMap<String, u64>,
                        sub_seed: u64|
     -> bool {
        if upgrades::profile_owns(&ledger.profile, item_id)
            || ledger.profile.owned_pool.bank_quantity(item_id) > 0
            || ledger.profile.owned_pool.consumable_quantity(item_id) > 0
        {
            return true;
        }
        let mut req = ChainRequest::new(
            ledger.profile.clone(),
            ChainTarget::Item {
                item_id: item_id.to_string(),
            },
        );
        req.objective = ObjectiveMetric::FastestTime;
        req.denominator = RateDenominator::WallClockMax;
        req.use_bank_for_submaterials = use_bank_stock;
        req.fund_gp = true;
        req.mode = CalcMode::TargetQuantity(1);
        req.progression_mode = Some(ProgressionMode::Dynamic);
        let before_steps = ledger.steps.len();
        match try_apply_cached_chain_tx(
            ledger,
            opt_plans,
            catalog,
            &req,
            Some(runner.cache()),
            sub_seed,
            token,
        ) {
            Some(exec) if exec.output_quantity >= 1 => {
                sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                true
            }
            _ => false,
        }
    };

    match &unlock.effect {
        UnlockEffect::MasteryGuild {
            skill_id, rank_id, ..
        } => {
            if ledger.profile.has_mastery_guild_rank(skill_id, rank_id) {
                return true;
            }
            let before_steps = ledger.steps.len();
            match crate::planner::run_mastery_on_ledger(
                runner,
                step0_profile,
                ledger,
                skill_id,
                rank_id,
                excluded_skills,
                token,
            ) {
                Ok(updated) if updated.profile.has_mastery_guild_rank(skill_id, rank_id) => {
                    sync_newly_produced_steps(&updated.steps, before_steps, newly_produced);
                    *ledger = updated;
                    true
                }
                _ => false,
            }
        }
        UnlockEffect::Upgrade(cand) => {
            for (i, prep) in cand.prep.iter().enumerate() {
                match prep {
                    UpgradePrep::Study {
                        constellation_id,
                        target_knowledge,
                    } => {
                        let out = upgrades::simulate_study_to_knowledge_with_token(
                            catalog,
                            &ledger.profile,
                            constellation_id,
                            *target_knowledge,
                            (unlock.direct_setup_hours * 2.0).max(2.0),
                            rng,
                            Some(token),
                        );
                        if out.stop_reason == crate::skills::StopReason::Cancelled
                            || token.is_cancelled()
                        {
                            return false;
                        }
                        let Ok(step) = crate::planner::supplies::from_skill(
                            out.clone(),
                            &unlock.label,
                            String::new(),
                        ) else {
                            return false;
                        };
                        let before_steps = ledger.steps.len();
                        if !ledger.apply_timed(catalog, step).unwrap_or(false) {
                            return false;
                        }
                        sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                        crate::planner::supplies::carry_progress(&mut ledger.profile, &out);
                        crate::planner::ledger::credit_tasks(
                            catalog,
                            &mut ledger.profile,
                            &out.mastery_increments,
                        );
                    }
                    UpgradePrep::Chain {
                        target: ChainTarget::Item { item_id },
                        ..
                    } if !acquire_item(
                        item_id,
                        ledger,
                        newly_produced,
                        seed.wrapping_add(i as u64),
                    ) =>
                    {
                        return false;
                    }
                    _ => {}
                }
            }
            true
        }
        UnlockEffect::GearEquip { item_id, .. } => {
            acquire_item(item_id, ledger, newly_produced, seed)
        }
        UnlockEffect::GearSet { pieces, .. } => {
            pieces.iter().enumerate().all(|(i, (item_id, _, _))| {
                acquire_item(item_id, ledger, newly_produced, seed.wrapping_add(i as u64))
            })
        }
        UnlockEffect::Quest {
            quest_id,
            required_kills,
            claimable_only,
            ..
        } => {
            if *claimable_only
                || ledger.profile.claimable_quests.contains(quest_id)
                || ledger.profile.has_completed_quest(quest_id)
            {
                return true;
            }
            // Only complete non-claimable quests whose remaining tasks are strictly cost+kill-only
            // and genuinely verifiable on `Ledger`!
            let Some(raw_q) = catalog.quests.get(quest_id) else {
                return false;
            };
            let start_step_idx = ledger
                .profile
                .active_quest_steps
                .get(quest_id)
                .copied()
                .unwrap_or(0) as usize;
            for qstep in raw_q.steps.iter().skip(start_step_idx) {
                for task in &qstep.tasks {
                    if !task.condition_goals.is_empty() {
                        return false;
                    }
                    for g in &task.goals {
                        let gt = g.get("Type").and_then(|v| v.as_str()).unwrap_or("");
                        let data = g.get("Data");
                        let enemy = data.and_then(|d| d.get("Enemy")).and_then(|v| v.as_str());
                        let req_style = data
                            .and_then(|d| d.get("PlayerCombatStyle"))
                            .and_then(|v| v.as_str());
                        if gt != "MelvorBase:CombatKillEnemy"
                            || enemy.is_none()
                            || req_style.is_some()
                        {
                            return false;
                        }
                    }
                }
            }
            // Replay every required combat kill safely (unlocked target, stocked food, 0% death).
            for (i, (enemy_id, kills)) in required_kills.iter().enumerate() {
                if *kills == 0 {
                    continue;
                }
                let ctarget = CombatTarget::Enemy(enemy_id.clone());
                if !combat_target_unlocked(catalog, &ledger.profile, &ctarget) {
                    return false;
                }
                let mut loadout = sanitize_loadout_for_ledger(
                    catalog,
                    &ledger.profile,
                    COMBAT,
                    excluded_skills,
                    None,
                );
                let food_before_steps = ledger.steps.len();
                ensure_stocked_food(
                    runner,
                    plans,
                    excluded_skills,
                    use_bank_stock,
                    ledger,
                    newly_produced,
                    COMBAT,
                    &mut loadout,
                    200,
                    seed.wrapping_add(i as u64 * 17 + 7),
                    token,
                );
                if ledger.steps.len() > food_before_steps {
                    for ps in &ledger.steps[food_before_steps..] {
                        debit_newly_produced(newly_produced, &ps.step.inputs);
                    }
                }
                loadout = sanitize_loadout_for_ledger(
                    catalog,
                    &ledger.profile,
                    COMBAT,
                    excluded_skills,
                    Some(&loadout),
                );
                let general_style = super::matrix::infer_general_combat_style(
                    catalog,
                    &ledger.profile,
                    &loadout,
                    excluded_skills,
                );
                if !super::matrix::ensure_legal_combat_stance(
                    catalog,
                    excluded_skills,
                    general_style,
                    &mut loadout,
                ) {
                    return false;
                }
                let cfg = CombatSimConfig {
                    progression_mode: ProgressionMode::Dynamic,
                    stop_on_death: true,
                    time_weather: Some(ledger.profile.time_weather.clone()),
                    cancel_token: Some(token.clone()),
                    collect_stat_provenance: false,
                    ..Default::default()
                };
                let out = simulate_combat_trial_with_config(
                    catalog,
                    &ledger.profile,
                    &loadout,
                    &ctarget,
                    CombatStopCondition::Kills(*kills),
                    Some(runner.cache()),
                    &cfg,
                    rng,
                );
                if out.deaths > 0
                    || out.lethal_oneshot_warning
                    || out.kills < *kills
                    || super::matrix::xp_map_trains_excluded(
                        catalog,
                        excluded_skills,
                        &out.xp_gained,
                    )
                {
                    return false;
                }
                let mut inputs = out.food_consumed_by_item.clone();
                for (k, &v) in out
                    .ammo_consumed_by_item
                    .iter()
                    .chain(&out.runes_consumed)
                    .chain(&out.consumables_consumed)
                {
                    *inputs.entry(k.clone()).or_default() += v;
                }
                let mut currencies_spent = BTreeMap::new();
                if out.prayer_points_consumed > 0 {
                    currencies_spent.insert(PRAYER_POINTS.into(), out.prayer_points_consumed);
                }
                let step = TimedStep {
                    activity_id: format!("quest_kill:{quest_id}:{enemy_id}:{i}"),
                    skill_id: "MelvorBase:Combat".into(),
                    label: format!("{} · Defeat {enemy_id} ×{kills}", unlock.label),
                    active_hours: out.elapsed_hours,
                    actions: out.kills,
                    inputs: inputs.clone(),
                    outputs: out.items_looted.clone(),
                    currencies_spent,
                    currencies_gained: out.currency_looted.clone(),
                    xp_by_skill: out.xp_gained.clone(),
                    complete: true,
                    ..Default::default()
                };
                if !ledger
                    .apply_verified_combat(catalog, &ctarget, step)
                    .unwrap_or(false)
                {
                    return false;
                }
                debit_newly_produced(newly_produced, &inputs);
                for (k, v) in out.items_looted {
                    *newly_produced.entry(k).or_default() += v;
                }
            }
            ledger.profile.claimable_quests.insert(quest_id.clone());
            true
        }
        _ => true,
    }
}

fn is_permanent_owned_item(catalog: &GameCatalog, item_id: &str) -> bool {
    let Some(item) = catalog.items.get(item_id) else {
        return true;
    };
    !item
        .capabilities
        .toolbelt
        .as_ref()
        .is_some_and(|tb| !tb.consumes_on.is_empty())
        && !item
            .capabilities
            .equipment
            .as_ref()
            .is_some_and(|eq| !eq.consumes_on.is_empty())
        && item.capabilities.food.is_none()
        && item.capabilities.fishing_bait.is_none()
        && item.capabilities.hunting_trap.is_none()
        && item
            .capabilities
            .equipment
            .as_ref()
            .is_none_or(|eq| eq.ammo_type.is_none())
}

/// Replay one seeded full-campaign trial on the real `Ledger` + `PassiveLaneEngine`.
#[allow(clippy::too_many_arguments)]
fn run_campaign_trial(
    runner: &SimRunner,
    starting_profile: &PlayerProfile,
    campaign: &CampaignState,
    excluded_skills: &BTreeSet<String>,
    mastery_targets: &BTreeMap<String, String>,
    seed: u64,
    collect_combat_details: bool,
    token: &SimJobToken,
) -> Result<TrialOutput, SimError> {
    let catalog = runner.catalog();
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
    let mut start_snapshot = starting_profile.clone();
    // Honor `use_bank_stock: false` consistently in Stage 3 as well as LP, while
    // preserving ownership of permanent bank-held and equipped gear.
    if !campaign.matrix.use_bank_stock {
        for (item_id, &qty) in starting_profile
            .owned_pool
            .bank_quantities
            .iter()
            .chain(&starting_profile.owned_pool.consumable_quantities)
        {
            if qty > 0 && is_permanent_owned_item(catalog, item_id) {
                start_snapshot.owned_pool.mark_owned(item_id.clone());
            }
        }
        for lo in starting_profile
            .skill_loadouts
            .values()
            .chain(starting_profile.slayer_preferences.enemy_loadouts.values())
        {
            for item_id in lo.equipment.values().chain(lo.toolbelt.values()) {
                if is_permanent_owned_item(catalog, item_id) {
                    start_snapshot.owned_pool.mark_owned(item_id.clone());
                }
            }
        }
        for (item_id, &qty) in starting_profile
            .equipped_items
            .iter()
            .chain(&starting_profile.equipped_toolbelt_items)
        {
            if qty > 0 && is_permanent_owned_item(catalog, item_id) {
                start_snapshot.owned_pool.mark_owned(item_id.clone());
            }
        }
        start_snapshot.owned_pool.bank_quantities.clear();
        start_snapshot.owned_pool.consumable_quantities.clear();
    }
    let mut ledger = Ledger::new(
        start_snapshot.clone(),
        starting_profile.afk_schedule.clone(),
    );
    let guide_goal = crate::planner::Goal::Guide {
        targets: campaign.matrix.target_levels.clone(),
        mastery_targets: mastery_targets.clone(),
        max_all_masteries: false,
        allow_sell_surplus: campaign.matrix.allow_sell_surplus,
        use_bank_stock: campaign.matrix.use_bank_stock,
    };
    let plans = Plans::for_job(&guide_goal, token);
    let mut passive_lane = PassiveLaneEngine::from_lp(catalog, &campaign.matrix, &campaign.lp);

    // Protect starting bank quantities from ever being liquidated by surplus sales.
    let starting_bank_protected: BTreeMap<String, u64> = ledger
        .profile
        .owned_pool
        .bank_quantities
        .iter()
        .filter(|&(_, &q)| q > 0)
        .map(|(k, &q)| (k.clone(), q))
        .collect();

    // Track LP-allocated `Instant` conversions (`ShopBuy`, `Openable`, `Bury`, `ItemUpgrade`) (F4).
    let mut remaining_instants: BTreeMap<usize, u64> = campaign
        .lp
        .column_allocations
        .iter()
        .filter_map(|&(col_idx, amt)| {
            let col = &campaign.matrix.columns[col_idx];
            if matches!(col.kind, ActivityKind::Instant) && amt > 1e-4 {
                Some((col_idx, amt.ceil() as u64))
            } else {
                None
            }
        })
        .collect();

    // Track newly produced quantities strictly separately from starting bank so
    // surplus sales NEVER liquidate starting bank items (F3), and decrement per-item
    // cumulative surplus allowance across multiple sales when an item is also consumed.
    let mut newly_produced: BTreeMap<String, u64> = BTreeMap::new();
    let mut remaining_surplus_allowance: BTreeMap<String, u64> = campaign
        .lp
        .surplus_sales
        .iter()
        .filter_map(|(k, &v)| (v > 0.5).then_some((k.clone(), v.floor() as u64)))
        .collect();
    let mut macro_phases: Vec<GuidePhase> = Vec::new();
    let mut passive_summary: Vec<PassiveDirective> = Vec::new();
    let mut synergy_highlights: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut buffers: Vec<Buffer> = Vec::new();
    let mut combat_setups: Vec<combat::CombatBlockCandidate> = Vec::new();

    // Helper: sell strictly surplus newly produced items if allowed and GP is needed.
    // Never liquidate starting bank items AND never sell items reserved for downstream
    // crafting/training steps (`campaign.lp.consumed_items`)!
    let sell_surplus_for_gp = |ledger: &mut Ledger,
                               newly_produced: &mut BTreeMap<String, u64>,
                               surplus_allowance: &mut BTreeMap<String, u64>,
                               need_gp: u64| {
        if !campaign.matrix.allow_sell_surplus || need_gp == 0 {
            return;
        }
        let have_gp = ledger.profile.owned_pool.currency(GOLD).max(0) as u64;
        if have_gp >= need_gp {
            return;
        }
        let mut missing = need_gp - have_gp;
        let mut sold_items = BTreeMap::new();
        let mut earned = 0u64;
        let mut sale_candidates: Vec<(String, u64, f64)> = newly_produced
            .iter()
            .filter_map(|(iid, &qty)| {
                if qty == 0
                    || ledger.profile.locked_bank_items.contains(iid)
                    || ledger.profile.keep_items.contains(iid)
                {
                    return None;
                }
                let price = item_sell_price_gp(catalog, iid);
                if price <= 0.0 {
                    return None;
                }
                let rem_surplus = surplus_allowance.get(iid).copied().unwrap_or(0);
                let lp_consumed = campaign.lp.consumed_items.get(iid).copied().unwrap_or(0.0);
                let sellable_qty = if lp_consumed > 0.5 {
                    qty.min(rem_surplus)
                } else {
                    qty
                };
                (sellable_qty > 0).then_some((
                    iid.clone(),
                    sellable_qty,
                    if rem_surplus > 0 {
                        price * 100.0
                    } else {
                        price
                    },
                ))
            })
            .collect();
        sale_candidates.sort_by(|a, b| b.2.total_cmp(&a.2));
        for (iid, avail, _) in sale_candidates {
            if missing == 0 {
                break;
            }
            let price = item_sell_price_gp(catalog, &iid).max(1.0);
            let max_bank = ledger.profile.owned_pool.bank_quantity(&iid);
            let protected = starting_bank_protected.get(&iid).copied().unwrap_or(0);
            let sellable = avail.min(max_bank.saturating_sub(protected));
            if sellable == 0 {
                continue;
            }
            let take = ((missing as f64) / price).ceil().min(sellable as f64) as u64;
            if take == 0 {
                continue;
            }
            let gp_gain = (take as f64 * price).floor() as u64;
            sold_items.insert(iid, take);
            earned = earned.saturating_add(gp_gain);
            missing = missing.saturating_sub(gp_gain);
        }
        if earned > 0 {
            let sold_copy = sold_items.clone();
            if ledger
                .apply_timed(
                    catalog,
                    TimedStep {
                        activity_id: "sell:surplus".into(),
                        skill_id: "MelvorBase:Shop".into(),
                        label: "Sell newly produced surplus for GP".into(),
                        inputs: sold_items,
                        currencies_gained: BTreeMap::from([(GOLD.into(), earned)]),
                        actions: 1,
                        complete: true,
                        ..Default::default()
                    },
                )
                .unwrap_or(false)
            {
                for (iid, taken) in sold_copy {
                    if let Some(np) = newly_produced.get_mut(&iid) {
                        *np = np.saturating_sub(taken);
                    }
                    if let Some(sa) = surplus_allowance.get_mut(&iid) {
                        *sa = sa.saturating_sub(taken);
                    }
                }
            }
        }
    };

    // Ordered unlock milestones: free claims & zero-cost equips first, then remaining
    // unlocks sorted by payback ratio (`net_hours / setup_hours`).
    let mut pending_unlocks: Vec<usize> = (0..campaign.unlocks.len()).collect();
    pending_unlocks.sort_by(|&a, &b| {
        let ua = &campaign.unlocks[a];
        let ub = &campaign.unlocks[b];
        let a_free = ua.setup_hours <= 0.01 && ua.unlock.prereq_levels.is_empty();
        let b_free = ub.setup_hours <= 0.01 && ub.unlock.prereq_levels.is_empty();
        b_free.cmp(&a_free).then_with(|| {
            let ra = ua.net_hours / ua.setup_hours.max(0.05);
            let rb = ub.net_hours / ub.setup_hours.max(0.05);
            rb.total_cmp(&ra)
        })
    });

    // Legally apply any unlocks whose prerequisites, costs, and prep succeed on `Ledger` (F2: zero force_all!).
    let mut applied_unlock_indices = BTreeSet::new();
    let apply_ready_unlocks = |ledger: &mut Ledger,
                               newly_produced: &mut BTreeMap<String, u64>,
                               surplus_allowance: &mut BTreeMap<String, u64>,
                               macro_phases: &mut Vec<GuidePhase>,
                               applied: &mut BTreeSet<usize>,
                               rng: &mut Xoshiro256PlusPlus| {
        let start_step = ledger.steps.len();
        let start_h = ledger.elapsed_hours;
        let mut gained_milestones = Vec::new();
        for &u_idx in &pending_unlocks {
            if applied.contains(&u_idx) {
                continue;
            }
            let au = &campaign.unlocks[u_idx];
            if let UnlockEffect::Quest { ref quest_id, .. } = au.unlock.effect
                && ledger.profile.has_completed_quest(quest_id)
            {
                applied.insert(u_idx);
                continue;
            }
            let prereqs_met = au
                .unlock
                .prereq_levels
                .iter()
                .all(|(sid, &lvl)| ledger.profile.skill_level(sid) >= lvl);
            if !prereqs_met {
                continue;
            }
            let has_direct_costs = matches!(
                au.unlock.effect,
                UnlockEffect::ShopPurchase { .. }
                    | UnlockEffect::FarmingPlot { .. }
                    | UnlockEffect::Ranching(_)
                    | UnlockEffect::Quest { .. }
            );
            if has_direct_costs {
                let items_ok = au.unlock.item_costs.iter().all(|(iid, &q)| {
                    ledger.profile.owned_pool.bank_quantity(iid) as f64 + 1e-6 >= q
                });
                let non_gp_curr_ok = au.unlock.currency_costs.iter().all(|(cid, &q)| {
                    cid == GOLD || ledger.profile.owned_pool.currency(cid).max(0) as f64 + 1e-6 >= q
                });
                if !items_ok || !non_gp_curr_ok {
                    continue;
                }
            }

            // Work on a private copy so a failed prep/sale/apply never mutates the live ledger!
            let mut trial_ledger = ledger.clone();
            let mut trial_np = newly_produced.clone();
            let mut trial_sa = surplus_allowance.clone();
            if has_direct_costs {
                let need_gp = au
                    .unlock
                    .currency_costs
                    .get(GOLD)
                    .copied()
                    .unwrap_or(0.0)
                    .ceil() as u64;
                if need_gp > 0 {
                    sell_surplus_for_gp(&mut trial_ledger, &mut trial_np, &mut trial_sa, need_gp);
                }
                let curr_ok = au.unlock.currency_costs.iter().all(|(cid, &q)| {
                    trial_ledger.profile.owned_pool.currency(cid).max(0) as f64 + 1e-6 >= q
                });
                let items_ok = au.unlock.item_costs.iter().all(|(iid, &q)| {
                    trial_ledger.profile.owned_pool.bank_quantity(iid) as f64 + 1e-6 >= q
                });
                if !curr_ok || !items_ok {
                    continue;
                }
            }

            let prep_ok = replay_unlock_prep(
                runner,
                &start_snapshot,
                &plans,
                excluded_skills,
                campaign.matrix.use_bank_stock,
                &au.unlock,
                &mut trial_ledger,
                &mut trial_np,
                seed.wrapping_add(u_idx as u64 * 31),
                rng,
                token,
            );
            if !prep_ok {
                continue;
            }
            let spent_items: BTreeMap<String, u64> = if has_direct_costs {
                au.unlock
                    .item_costs
                    .iter()
                    .filter_map(|(iid, &q)| {
                        let need = q.ceil() as u64;
                        (need > 0).then(|| (iid.clone(), need))
                    })
                    .collect()
            } else {
                BTreeMap::new()
            };
            let spent_curr: BTreeMap<String, u64> = if has_direct_costs {
                au.unlock
                    .currency_costs
                    .iter()
                    .filter_map(|(cid, &q)| {
                        let need = q.ceil() as u64;
                        (need > 0).then(|| (cid.clone(), need))
                    })
                    .collect()
            } else {
                BTreeMap::new()
            };
            // Only charge direct_setup_hours if prep didn't already replay active time,
            // while preserving non-kill quest hours when quest kill steps ran.
            let extra_hours = if trial_ledger.steps.len() > ledger.steps.len() {
                if let UnlockEffect::Quest { non_kill_hours, .. } = &au.unlock.effect {
                    *non_kill_hours
                } else {
                    0.0
                }
            } else {
                au.unlock.direct_setup_hours
            };
            let step = TimedStep {
                activity_id: au.unlock.id.clone(),
                skill_id: au
                    .unlock
                    .affected_skills
                    .iter()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| "MelvorBase:Shop".into()),
                label: au.unlock.label.clone(),
                active_hours: extra_hours,
                actions: 1,
                inputs: spent_items.clone(),
                currencies_spent: spent_curr,
                complete: true,
                ..Default::default()
            };
            if !trial_ledger.apply_timed(catalog, step).unwrap_or(false) {
                continue;
            }
            debit_newly_produced(&mut trial_np, &spent_items);
            if !au
                .unlock
                .apply_verified_to_profile(catalog, &mut trial_ledger.profile)
            {
                continue;
            }
            *ledger = trial_ledger;
            *newly_produced = trial_np;
            *surplus_allowance = trial_sa;
            applied.insert(u_idx);
            gained_milestones.push(au.to_milestone());
        }
        if !gained_milestones.is_empty() {
            let end_step = ledger.steps.len();
            let finish_h = ledger.elapsed_hours;
            let titles: Vec<&str> = gained_milestones
                .iter()
                .take(3)
                .map(|m| m.label.as_str())
                .collect();
            let more = gained_milestones.len().saturating_sub(3);
            let title = if more > 0 {
                format!("Unlocks: {} (+{more} more)", titles.join(" · "))
            } else {
                format!("Unlocks: {}", titles.join(" · "))
            };
            macro_phases.push(GuidePhase {
                id: format!("phase-{}", macro_phases.len()),
                title,
                summary: format!(
                    "{} unlock{} ({:.1}h setup)",
                    gained_milestones.len(),
                    if gained_milestones.len() == 1 {
                        ""
                    } else {
                        "s"
                    },
                    (finish_h - start_h).max(0.0)
                ),
                kind: "Unlock".into(),
                start_hours: start_h,
                finish_hours: finish_h,
                duration_hours: (finish_h - start_h).max(0.0),
                active_step_start: start_step,
                active_step_end: end_step,
                skills_advanced: BTreeMap::new(),
                target_checkpoints: BTreeMap::new(),
                synergies: vec![],
                unlocks_gained: gained_milestones,
                passive_directives: vec![],
            });
        }
    };

    // 1. Apply immediately eligible unlocks & instant conversions.
    {
        let inst_start = ledger.steps.len();
        let inst_h = ledger.elapsed_hours;
        execute_ready_instants(
            catalog,
            campaign,
            excluded_skills,
            &mut ledger,
            &mut remaining_instants,
            &mut newly_produced,
            &mut rng,
        );
        emit_support_phase_if_needed(
            &mut macro_phases,
            &ledger,
            inst_start,
            inst_h,
            "Instant Conversions & Purchases",
        );
    }
    apply_ready_unlocks(
        &mut ledger,
        &mut newly_produced,
        &mut remaining_surplus_allowance,
        &mut macro_phases,
        &mut applied_unlock_indices,
        &mut rng,
    );

    // 2. Execute causally ordered active steps interleaved with instant conversions & passive support!
    let ordered_allocs =
        order_active_allocations_with_catalog(catalog, &campaign.matrix, &campaign.lp);
    // For each active step, compute the level its primary skill must reach before the next
    // step of that skill (so intermediate epoch transitions and final targets never stall
    // slightly short due to discrete intervals, RNG variance, or unpurchased future boosts).
    let mut required_level_after: Vec<Option<u32>> = vec![None; ordered_allocs.len()];
    let mut next_skill_req: BTreeMap<String, u32> = campaign.matrix.target_levels.clone();
    for (sid, &lvl) in &campaign.overlay.extra_skill_targets {
        let e = next_skill_req.entry(sid.clone()).or_default();
        *e = (*e).max(lvl);
    }
    for i in (0..ordered_allocs.len()).rev() {
        let (col_idx, h) = ordered_allocs[i];
        if h < 0.01 {
            continue;
        }
        let col = &campaign.matrix.columns[col_idx];
        if let Some(sid) = &col.primary_skill_id {
            if let Some(&need_lvl) = next_skill_req.get(sid)
                && need_lvl > col.min_level_required
            {
                required_level_after[i] = Some(need_lvl);
            }
            if col.min_level_required > 1 {
                next_skill_req.insert(sid.clone(), col.min_level_required);
            }
        }
    }

    for (alloc_idx, (col_idx, planned_hours)) in ordered_allocs.into_iter().enumerate() {
        if planned_hours < 0.01 {
            continue;
        }
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        {
            let inst_start = ledger.steps.len();
            let inst_h = ledger.elapsed_hours;
            execute_ready_instants(
                catalog,
                campaign,
                excluded_skills,
                &mut ledger,
                &mut remaining_instants,
                &mut newly_produced,
                &mut rng,
            );
            emit_support_phase_if_needed(
                &mut macro_phases,
                &ledger,
                inst_start,
                inst_h,
                "Instant Conversions & Purchases",
            );
        }
        apply_ready_unlocks(
            &mut ledger,
            &mut newly_produced,
            &mut remaining_surplus_allowance,
            &mut macro_phases,
            &mut applied_unlock_indices,
            &mut rng,
        );

        let col = &campaign.matrix.columns[col_idx];
        let phase_start_step = ledger.steps.len();
        let phase_start_h = ledger.elapsed_hours;
        let levels_before: BTreeMap<String, u32> = catalog
            .skills
            .keys()
            .map(|sid| (sid.clone(), ledger.profile.skill_level(sid)))
            .collect();

        // Proactive passive-lane replenishment honoring `excluded_skills` (F8) and `use_bank_stock`.
        let passive_shortfall =
            passive_lane.required_replenishments(catalog, &ledger.profile, planned_hours.min(12.0));
        let opt_plans = plans.optional(excluded_skills);
        for (supply_id, missing_qty) in passive_shortfall.into_iter().take(3) {
            if missing_qty == 0 || token.is_cancelled() {
                continue;
            }
            let mut req = ChainRequest::new(
                ledger.profile.clone(),
                ChainTarget::Item {
                    item_id: supply_id.clone(),
                },
            );
            req.objective = ObjectiveMetric::FastestTime;
            req.denominator = RateDenominator::WallClockMax;
            req.use_bank_for_submaterials = campaign.matrix.use_bank_stock;
            req.fund_gp = true;
            req.mode = CalcMode::TargetQuantity(missing_qty);
            req.progression_mode = Some(ProgressionMode::Dynamic);
            if let Some(exec) = try_apply_cached_chain_tx(
                &mut ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add(alloc_idx as u64 * 17 + 3),
                token,
            ) {
                *newly_produced.entry(supply_id).or_default() += exec.output_quantity;
            }
        }

        let step_before_h = ledger.elapsed_hours;
        let mut step_outputs: BTreeMap<String, u64> = BTreeMap::new();
        let mut step_ok = false;

        match &col.action {
            ColumnAction::Skill {
                target,
                loadout,
                variant_label,
            } => {
                let skill_id = target.skill_id();
                if !skill_target_unlocked(catalog, &ledger.profile, target) {
                    emit_support_phase_if_needed(
                        &mut macro_phases,
                        &ledger,
                        phase_start_step,
                        phase_start_h,
                        format!("Prepare Supplies ({})", col.label),
                    );
                    continue;
                }
                // Only equip items ACTUALLY owned AND legally meet requirements on `ledger.profile` (F2)!
                let mut effective_lo = sanitize_loadout_for_ledger(
                    catalog,
                    &ledger.profile,
                    skill_id,
                    excluded_skills,
                    Some(loadout),
                );
                // Thieving & Agility take fail/obstacle damage: ensure real stocked food before running!
                if matches!(skill_id, THIEVING | AGILITY) {
                    ensure_stocked_food(
                        runner,
                        &plans,
                        excluded_skills,
                        campaign.matrix.use_bank_stock,
                        &mut ledger,
                        &mut newly_produced,
                        skill_id,
                        &mut effective_lo,
                        200,
                        seed.wrapping_add(alloc_idx as u64 * 19 + 5),
                        token,
                    );
                }

                // Thieving lethal one-shot safety gate on the sanitized, food-equipped live loadout!
                let thieving_lethal =
                    if let crate::skills::SkillActionTarget::Thieving { recipe_id } = target
                        && let Some(recipe) = catalog.thieving_recipes.get(recipe_id)
                    {
                        crate::thieving_advisor::evaluate_thieving_advisory(
                            catalog,
                            &ledger.profile,
                            &effective_lo,
                            recipe,
                            0.0,
                        )
                        .lethal_oneshot_warning
                    } else {
                        false
                    };
                if thieving_lethal {
                    emit_support_phase_if_needed(
                        &mut macro_phases,
                        &ledger,
                        phase_start_step,
                        phase_start_h,
                        format!("Prepare Supplies ({})", col.label),
                    );
                    continue;
                }

                let next_req_lvl = required_level_after[alloc_idx];
                let (stop_condition, max_dur) = (
                    StopCondition::DurationHours(planned_hours),
                    planned_hours.max(1.0) * 1.25,
                );

                // Enforce real ingredient stock — NEVER fabricate crafts with 0 inputs (F1)!
                let cfg = SkillSimConfig {
                    cancel_token: Some(token.clone()),
                    stop_condition,
                    progression_mode: ProgressionMode::Dynamic,
                    enforce_ingredient_stock: true,
                    time_weather: Some(ledger.profile.time_weather.clone()),
                    max_duration_hours: max_dur,
                    ..Default::default()
                };
                let mut out = simulate_skill_trial(
                    catalog,
                    &ledger.profile,
                    &effective_lo,
                    target,
                    &cfg,
                    &mut rng,
                );
                // If an artisan/Hunting/consumer step ran dry (IngredientsDepleted or MissingRequiredInput
                // for Hunting traps/bait!), legally acquire the missing inputs via `apply_cached_chain`,
                // RE-SANITIZE `effective_lo` so newly crafted traps/bait/consumables are equipped, and retry!
                if out.deaths == 0
                    && out.actions_completed == 0
                    && !col.inputs_per_unit.is_empty()
                    && !token.is_cancelled()
                {
                    let mut refilled_any = false;
                    for (iid, &rate) in &col.inputs_per_unit {
                        if rate <= 0.0 || token.is_cancelled() {
                            continue;
                        }
                        let want = (rate * planned_hours).ceil().max(1.0) as u64;
                        let have = ledger
                            .profile
                            .owned_pool
                            .bank_quantity(iid)
                            .max(ledger.profile.owned_pool.consumable_quantity(iid));
                        if have < want {
                            let mut req = ChainRequest::new(
                                ledger.profile.clone(),
                                ChainTarget::Item {
                                    item_id: iid.clone(),
                                },
                            );
                            req.objective = ObjectiveMetric::FastestTime;
                            req.denominator = RateDenominator::WallClockMax;
                            req.use_bank_for_submaterials = campaign.matrix.use_bank_stock;
                            req.fund_gp = true;
                            req.mode = CalcMode::TargetQuantity(want - have);
                            req.progression_mode = Some(ProgressionMode::Dynamic);
                            if let Some(exec) = try_apply_cached_chain_tx(
                                &mut ledger,
                                opt_plans,
                                catalog,
                                &req,
                                Some(runner.cache()),
                                seed.wrapping_add(alloc_idx as u64 * 31 + 7),
                                token,
                            ) {
                                *newly_produced.entry(iid.clone()).or_default() +=
                                    exec.output_quantity;
                                refilled_any = true;
                            }
                        }
                    }
                    if refilled_any {
                        effective_lo = sanitize_loadout_for_ledger(
                            catalog,
                            &ledger.profile,
                            skill_id,
                            excluded_skills,
                            Some(loadout),
                        );
                        out = simulate_skill_trial(
                            catalog,
                            &ledger.profile,
                            &effective_lo,
                            target,
                            &cfg,
                            &mut rng,
                        );
                    }
                }
                // If Thieving/Agility died because food ran out mid-block, stock a larger food
                // buffer once and re-simulate cleanly (never committing a death!).
                if out.deaths > 0 && matches!(skill_id, THIEVING | AGILITY) && !token.is_cancelled()
                {
                    ensure_stocked_food(
                        runner,
                        &plans,
                        excluded_skills,
                        campaign.matrix.use_bank_stock,
                        &mut ledger,
                        &mut newly_produced,
                        skill_id,
                        &mut effective_lo,
                        500,
                        seed.wrapping_add(alloc_idx as u64 * 53 + 11),
                        token,
                    );
                    out = simulate_skill_trial(
                        catalog,
                        &ledger.profile,
                        &effective_lo,
                        target,
                        &cfg,
                        &mut rng,
                    );
                }
                // Build any needed supply buffer directly into the initial single step (instead
                // of emitting a separate "(supply buffer)" follow-up step!). Compute the exact
                // technical downstream requirement (`technical_req`) and 4% buffered target so
                // UI can display `Item ×10,400 (req 10,000)` on one continuous step!
                let mut technical_req: BTreeMap<String, u64> = BTreeMap::new();
                if out.deaths == 0 && out.elapsed_hours > 1e-6 && out.actions_completed > 0 {
                    let mut initial_outputs: BTreeMap<String, u64> = out.items_produced.clone();
                    for (k, &v) in &out.byproducts_produced {
                        *initial_outputs.entry(k.clone()).or_default() += v;
                    }
                    let mut max_output_ratio = 0.0_f64;
                    for (iid, &rate) in &col.outputs_per_unit {
                        let lp_consumed =
                            campaign.lp.consumed_items.get(iid).copied().unwrap_or(0.0);
                        if rate <= 0.0 || lp_consumed <= 0.5 {
                            continue;
                        }
                        let tech_base = (rate * planned_hours).min(lp_consumed);
                        let req_qty = tech_base.ceil().max(1.0) as u64;
                        technical_req.insert(iid.clone(), req_qty);
                        let buffered_target = (tech_base * 1.04).ceil().max(1.0);
                        let got_qty = initial_outputs.get(iid).copied().unwrap_or(0) as f64;
                        if got_qty > 0.0 && got_qty < buffered_target {
                            max_output_ratio =
                                max_output_ratio.max((buffered_target - got_qty) / got_qty);
                        }
                    }
                    if max_output_ratio > 0.02 && !token.is_cancelled() {
                        let extra_h = (out.elapsed_hours * max_output_ratio)
                            .min((planned_hours * 2.5).max(5.0));
                        let buffered_hours = out.elapsed_hours + extra_h;
                        let buf_cfg = SkillSimConfig {
                            cancel_token: Some(token.clone()),
                            stop_condition: StopCondition::DurationHours(buffered_hours),
                            progression_mode: ProgressionMode::Dynamic,
                            enforce_ingredient_stock: true,
                            time_weather: Some(ledger.profile.time_weather.clone()),
                            max_duration_hours: buffered_hours * 1.25 + 0.5,
                            ..Default::default()
                        };
                        let buffered_out = simulate_skill_trial(
                            catalog,
                            &ledger.profile,
                            &effective_lo,
                            target,
                            &buf_cfg,
                            &mut rng,
                        );
                        if buffered_out.deaths == 0
                            && buffered_out.elapsed_hours > 1e-9
                            && buffered_out.actions_completed > out.actions_completed
                        {
                            out = buffered_out;
                        } else if buffered_out.deaths > 0
                            && matches!(skill_id, THIEVING | AGILITY)
                            && !token.is_cancelled()
                        {
                            let mut trial_ledger = ledger.clone();
                            let mut trial_produced = newly_produced.clone();
                            let mut trial_lo = effective_lo.clone();
                            ensure_stocked_food(
                                runner,
                                &plans,
                                excluded_skills,
                                campaign.matrix.use_bank_stock,
                                &mut trial_ledger,
                                &mut trial_produced,
                                skill_id,
                                &mut trial_lo,
                                1_000,
                                seed.wrapping_add(alloc_idx as u64 * 59 + 13),
                                token,
                            );
                            let retry_out = simulate_skill_trial(
                                catalog,
                                &trial_ledger.profile,
                                &trial_lo,
                                target,
                                &buf_cfg,
                                &mut rng,
                            );
                            if retry_out.deaths == 0
                                && retry_out.elapsed_hours > 1e-9
                                && retry_out.actions_completed > out.actions_completed
                            {
                                ledger = trial_ledger;
                                newly_produced = trial_produced;
                                effective_lo = trial_lo;
                                out = retry_out;
                            }
                        }
                    }
                }

                if out.deaths > 0 {
                    // Never commit a death; skip cleanly so `complete_unfinished_targets`
                    // trains this skill safely with 0 deaths from live stats.
                } else if out.elapsed_hours > 1e-9 && out.actions_completed > 0 {
                    let mut inputs = out.ingredients_consumed.clone();
                    for (k, &v) in &out.consumables_consumed {
                        *inputs.entry(k.clone()).or_default() += v;
                    }
                    let mut outputs = out.items_produced.clone();
                    for (k, &v) in &out.byproducts_produced {
                        *outputs.entry(k.clone()).or_default() += v;
                    }
                    // Record technical requirements whenever the combined buffered output exceeds
                    // the raw LP requirement so UI can render `Item ×10,400 (req 10,000)`.
                    let step_required_outputs: BTreeMap<String, u64> = technical_req
                        .into_iter()
                        .filter(|(iid, req_qty)| {
                            *req_qty > 0 && outputs.get(iid).copied().unwrap_or(0) > *req_qty
                        })
                        .collect();
                    let step = TimedStep {
                        activity_id: target.target_id().to_string(),
                        skill_id: out.skill_id.clone(),
                        label: col.label.clone(),
                        setup_key: if variant_label.is_empty() {
                            col.synergy_tag.clone().unwrap_or_default()
                        } else {
                            variant_label.clone()
                        },
                        active_hours: out.elapsed_hours,
                        passive_hours: 0.0,
                        actions: out.actions_completed,
                        sub_actions: out.sub_actions_performed,
                        inputs,
                        outputs: outputs.clone(),
                        currencies_spent: out.currency_spent.clone(),
                        currencies_gained: out.currency_gained.clone(),
                        xp_by_skill: out.xp_gained.clone(),
                        complete: true,
                    };
                    if ledger.apply_timed(catalog, step).unwrap_or(false) {
                        if let Some(last) = ledger.steps.last_mut() {
                            debit_newly_produced(&mut newly_produced, &last.step.inputs);
                            last.required_outputs = step_required_outputs;
                        }
                        for (k, &v) in &outputs {
                            *newly_produced.entry(k.clone()).or_default() += v;
                            *step_outputs.entry(k.clone()).or_default() += v;
                        }
                        crate::planner::supplies::carry_progress(&mut ledger.profile, &out);
                        crate::planner::ledger::credit_tasks(
                            catalog,
                            &mut ledger.profile,
                            &out.mastery_increments,
                        );
                        step_ok = true;

                        // If this step sits at an epoch boundary and is ALREADY within a small
                        // existing-stock top-up (`<= 2.0h` and `<= 35%` of `planned_hours`), run
                        // one bounded continuation with existing stock ONLY. NEVER force a low-XP
                        // supply step (e.g., Cooking: Meat Bait at 13k XP/h) to bridge 30+ levels
                        // by farming 500k raw ingredients via `apply_cached_chain`!
                        if let Some(req_lvl) = next_req_lvl
                            && ledger.profile.skill_level(skill_id) < req_lvl
                            && out.xp_gained.get(skill_id).copied().unwrap_or(0.0) > 0.0
                        {
                            let xp_per_h = col.xp_per_unit.get(skill_id).copied().unwrap_or(0.0);
                            let cur_xp = ledger.profile.skills.get(skill_id).map_or(0.0, |s| {
                                s.xp.max(crate::skills::standard_xp_for_level(s.level))
                            });
                            let rem_xp =
                                (crate::skills::standard_xp_for_level(req_lvl) - cur_xp).max(0.0);
                            let est_top_h = if xp_per_h > 0.0 {
                                rem_xp / xp_per_h
                            } else {
                                f64::INFINITY
                            };
                            let max_topup_h = (planned_hours * 0.35).min(2.0);
                            if est_top_h <= max_topup_h && max_topup_h > 1e-4 {
                                let topup_cfg = SkillSimConfig {
                                    cancel_token: Some(token.clone()),
                                    stop_condition: StopCondition::TargetLevel {
                                        skill_id: Some(skill_id.to_string()),
                                        target_level: req_lvl,
                                    },
                                    progression_mode: ProgressionMode::Dynamic,
                                    enforce_ingredient_stock: true,
                                    time_weather: Some(ledger.profile.time_weather.clone()),
                                    max_duration_hours: (max_topup_h * 1.25).max(0.25),
                                    ..Default::default()
                                };
                                let top = simulate_skill_trial(
                                    catalog,
                                    &ledger.profile,
                                    &effective_lo,
                                    target,
                                    &topup_cfg,
                                    &mut rng,
                                );
                                if top.deaths == 0
                                    && top.elapsed_hours > 1e-9
                                    && top.actions_completed > 0
                                {
                                    let mut t_in = top.ingredients_consumed.clone();
                                    for (k, &v) in &top.consumables_consumed {
                                        *t_in.entry(k.clone()).or_default() += v;
                                    }
                                    let mut t_out = top.items_produced.clone();
                                    for (k, &v) in &top.byproducts_produced {
                                        *t_out.entry(k.clone()).or_default() += v;
                                    }
                                    let t_step = TimedStep {
                                        activity_id: target.target_id().to_string(),
                                        skill_id: top.skill_id.clone(),
                                        label: format!("{} (reach level {req_lvl})", col.label),
                                        setup_key: col.synergy_tag.clone().unwrap_or_default(),
                                        active_hours: top.elapsed_hours,
                                        actions: top.actions_completed,
                                        sub_actions: top.sub_actions_performed,
                                        inputs: t_in,
                                        outputs: t_out.clone(),
                                        currencies_spent: top.currency_spent.clone(),
                                        currencies_gained: top.currency_gained.clone(),
                                        xp_by_skill: top.xp_gained.clone(),
                                        complete: true,
                                        ..Default::default()
                                    };
                                    if ledger.apply_timed(catalog, t_step).unwrap_or(false) {
                                        if let Some(last) = ledger.steps.last_mut() {
                                            debit_newly_produced(
                                                &mut newly_produced,
                                                &last.step.inputs,
                                            );
                                        }
                                        for (k, &v) in &t_out {
                                            *newly_produced.entry(k.clone()).or_default() += v;
                                            *step_outputs.entry(k.clone()).or_default() += v;
                                        }
                                        crate::planner::supplies::carry_progress(
                                            &mut ledger.profile,
                                            &top,
                                        );
                                        crate::planner::ledger::credit_tasks(
                                            catalog,
                                            &mut ledger.profile,
                                            &top.mastery_increments,
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        // Ledger rejected an under-supplied commit; leave uncommitted so
                        // `complete_unfinished_targets` finishes the skill honestly.
                    }
                } else {
                    // Recoverable early-epoch/supply miss: leave uncommitted and let
                    // `complete_unfinished_targets` finish the skill honestly on `Ledger`.
                }
            }
            ColumnAction::Combat {
                target,
                loadout,
                stance_skill,
            } => {
                if !combat_target_unlocked(catalog, &ledger.profile, target) {
                    emit_support_phase_if_needed(
                        &mut macro_phases,
                        &ledger,
                        phase_start_step,
                        phase_start_h,
                        format!("Prepare Supplies ({})", col.label),
                    );
                    continue;
                }
                // Sanitize Stage 2 combat loadout against live `ledger.profile` ownership &
                // requirements so Stage 3 NEVER fights with unowned/future-unlock gear (F2)!
                let mut effective_combat_lo = sanitize_loadout_for_ledger(
                    catalog,
                    &ledger.profile,
                    COMBAT,
                    excluded_skills,
                    loadout.as_ref(),
                );
                if effective_combat_lo
                    .attack_stance
                    .as_deref()
                    .is_some_and(|st| {
                        super::matrix::stance_trains_excluded_skill(catalog, excluded_skills, st)
                    })
                {
                    emit_support_phase_if_needed(
                        &mut macro_phases,
                        &ledger,
                        phase_start_step,
                        phase_start_h,
                        format!("Prepare Supplies ({})", col.label),
                    );
                    continue;
                }
                // Ensure real food, Ranged ammo / Magic spell runes, and Prayer Points are stocked!
                ensure_stocked_food(
                    runner,
                    &plans,
                    excluded_skills,
                    campaign.matrix.use_bank_stock,
                    &mut ledger,
                    &mut newly_produced,
                    COMBAT,
                    &mut effective_combat_lo,
                    250,
                    seed.wrapping_add(alloc_idx as u64 * 23 + 3),
                    token,
                );
                let main_supply_style = if matches!(
                    stance_skill.as_str(),
                    SLAYER | PRAYER | "MelvorBase:Hitpoints"
                ) {
                    super::matrix::infer_general_combat_style(
                        catalog,
                        &ledger.profile,
                        &effective_combat_lo,
                        excluded_skills,
                    )
                } else {
                    stance_skill.as_str()
                };
                if !main_supply_style.is_empty() {
                    ensure_combat_style_supplies(
                        runner,
                        &plans,
                        excluded_skills,
                        campaign.matrix.use_bank_stock,
                        &mut ledger,
                        &mut newly_produced,
                        main_supply_style,
                        &mut effective_combat_lo,
                        300,
                        seed.wrapping_add(alloc_idx as u64 * 29 + 5),
                        token,
                    );
                }
                let prayer_excluded = upgrades::excludes_training(catalog, excluded_skills, PRAYER);
                if !prayer_excluded
                    && (stance_skill == PRAYER || !effective_combat_lo.prayers.is_empty())
                {
                    if effective_combat_lo.prayers.is_empty() {
                        super::matrix::equip_best_unlocked_prayers(
                            catalog,
                            &ledger.profile,
                            &mut effective_combat_lo,
                        );
                    }
                    if !effective_combat_lo.prayers.is_empty() {
                        ensure_prayer_points(
                            runner,
                            &plans,
                            excluded_skills,
                            campaign.matrix.use_bank_stock,
                            &mut ledger,
                            &mut newly_produced,
                            30_000,
                            seed.wrapping_add(alloc_idx as u64 * 37 + 7),
                            token,
                        );
                    }
                }
                effective_combat_lo = sanitize_loadout_for_ledger(
                    catalog,
                    &ledger.profile,
                    COMBAT,
                    excluded_skills,
                    Some(&effective_combat_lo),
                );
                if !super::matrix::ensure_legal_combat_stance(
                    catalog,
                    excluded_skills,
                    main_supply_style,
                    &mut effective_combat_lo,
                ) {
                    emit_support_phase_if_needed(
                        &mut macro_phases,
                        &ledger,
                        phase_start_step,
                        phase_start_h,
                        format!("Prepare Supplies ({})", col.label),
                    );
                    continue;
                }
                // Sync sanitized combat loadout & per-enemy Slayer overrides onto `ledger.profile`
                // so Slayer Master trials also use legal finite gear, stocked food & non-excluded stances!
                ledger
                    .profile
                    .skill_loadouts
                    .insert(COMBAT.into(), effective_combat_lo.clone());
                if matches!(target, CombatTarget::SlayerMaster(_)) {
                    sanitize_slayer_enemy_loadouts(
                        catalog,
                        &mut ledger.profile,
                        excluded_skills,
                        main_supply_style,
                    );
                }

                let cfg = CombatSimConfig {
                    cancel_token: Some(token.clone()),
                    progression_mode: ProgressionMode::Dynamic,
                    stop_on_death: true,
                    max_duration_hours: planned_hours.max(1.0) * 1.1,
                    time_weather: Some(ledger.profile.time_weather.clone()),
                    populate_bracket_cache: false,
                    collect_stat_provenance: false,
                    ..CombatSimConfig::default()
                };
                match target {
                    CombatTarget::SlayerMaster(mid) => {
                        let out = simulate_slayer_master_trial_with_config(
                            catalog,
                            &ledger.profile,
                            mid,
                            SlayerStopCondition::DurationHours(planned_hours),
                            None,
                            &cfg,
                            &mut rng,
                        );
                        if out.deaths > 0
                            || out.lethal_oneshot_warning
                            || super::matrix::xp_map_trains_excluded(
                                catalog,
                                excluded_skills,
                                &out.xp_gained,
                            )
                        {
                            // Unsafe or trains excluded skill: never commit!
                        } else if out.stop_reason != CombatStopReason::Cancelled
                            && out.elapsed_hours > 1e-9
                        {
                            let mut inputs: BTreeMap<String, u64> = BTreeMap::new();
                            for (k, &v) in out
                                .food_consumed_by_item
                                .iter()
                                .chain(&out.ammo_consumed_by_item)
                                .chain(&out.runes_consumed)
                                .chain(&out.consumables_consumed)
                            {
                                if v > 0 {
                                    *inputs.entry(k.clone()).or_default() += v;
                                }
                            }
                            let mut currencies_spent: BTreeMap<String, u64> = BTreeMap::new();
                            if out.prayer_points_consumed > 0 {
                                currencies_spent
                                    .insert(PRAYER_POINTS.into(), out.prayer_points_consumed);
                            }
                            let fees =
                                out.slayer_coins_spent_rerolls + out.slayer_coins_spent_extensions;
                            if fees > 0
                                && let Some(master) = catalog.slayer_masters.get(mid)
                                && !master.reward_currency.is_empty()
                            {
                                *currencies_spent
                                    .entry(master.reward_currency.clone())
                                    .or_default() += fees;
                            }
                            let loot = out.items_looted.clone();
                            let step = TimedStep {
                                activity_id: mid.clone(),
                                skill_id: COMBAT.into(),
                                label: col.label.clone(),
                                active_hours: out.elapsed_hours,
                                actions: out.total_kills,
                                inputs,
                                outputs: out.items_looted,
                                currencies_spent,
                                currencies_gained: out.currency_looted,
                                xp_by_skill: out.xp_gained,
                                complete: true,
                                ..Default::default()
                            };
                            if ledger
                                .apply_verified_combat(catalog, target, step)
                                .unwrap_or(false)
                            {
                                if let Some(last) = ledger.steps.last() {
                                    debit_newly_produced(&mut newly_produced, &last.step.inputs);
                                }
                                for (iid, &qty) in &loot {
                                    *newly_produced.entry(iid.clone()).or_default() += qty;
                                    *step_outputs.entry(iid.clone()).or_default() += qty;
                                }
                                step_ok = true;
                            }
                        }
                    }
                    _ => {
                        let out = simulate_combat_trial_with_config(
                            catalog,
                            &ledger.profile,
                            &effective_combat_lo,
                            target,
                            CombatStopCondition::DurationHours(planned_hours),
                            None,
                            &cfg,
                            &mut rng,
                        );
                        if out.deaths > 0
                            || out.lethal_oneshot_warning
                            || super::matrix::xp_map_trains_excluded(
                                catalog,
                                excluded_skills,
                                &out.xp_gained,
                            )
                        {
                            // Unsafe or trains excluded skill: never commit!
                        } else if out.stop_reason != CombatStopReason::Cancelled
                            && out.elapsed_hours > 1e-9
                        {
                            if collect_combat_details {
                                let block_req = combat::CombatBlockRequest {
                                    target: target.clone(),
                                    duration_hours: Some(planned_hours.clamp(0.5, 8.0)),
                                    loadout_override: Some(effective_combat_lo.clone()),
                                    trials: 16,
                                    seed,
                                    include_owned_alternatives: false,
                                    ..Default::default()
                                };
                                if let Ok(plan) = combat::plan_combat_block(
                                    catalog,
                                    &ledger.profile,
                                    &block_req,
                                    token,
                                ) && let Some(cand) = plan.candidates.into_iter().next()
                                {
                                    if !cand.recommended_stock.items.is_empty() {
                                        buffers.push(Buffer {
                                            label: col.label.clone(),
                                            mean: cand.mean_stock.items.clone(),
                                            recommended: cand.recommended_stock.items.clone(),
                                            covered: cand.validation.covered,
                                            trials: cand.validation.trials,
                                            extra_hours: 0.0,
                                            mean_hours: 0.0,
                                            prepared_hours: 0.0,
                                        });
                                    }
                                    combat_setups.push(cand);
                                }
                            }
                            let mut inputs: BTreeMap<String, u64> = BTreeMap::new();
                            for (k, &v) in out
                                .food_consumed_by_item
                                .iter()
                                .chain(&out.ammo_consumed_by_item)
                                .chain(&out.runes_consumed)
                                .chain(&out.consumables_consumed)
                            {
                                if v > 0 {
                                    *inputs.entry(k.clone()).or_default() += v;
                                }
                            }
                            let mut currencies_spent: BTreeMap<String, u64> = BTreeMap::new();
                            if out.prayer_points_consumed > 0 {
                                currencies_spent
                                    .insert(PRAYER_POINTS.into(), out.prayer_points_consumed);
                            }
                            let loot = out.items_looted.clone();
                            let step = TimedStep {
                                activity_id: col.id.clone(),
                                skill_id: COMBAT.into(),
                                label: col.label.clone(),
                                active_hours: out.elapsed_hours,
                                actions: out.kills,
                                inputs,
                                outputs: out.items_looted,
                                currencies_spent,
                                currencies_gained: out.currency_looted,
                                xp_by_skill: out.xp_gained,
                                complete: true,
                                ..Default::default()
                            };
                            if ledger
                                .apply_verified_combat(catalog, target, step)
                                .unwrap_or(false)
                            {
                                if let Some(last) = ledger.steps.last() {
                                    debit_newly_produced(&mut newly_produced, &last.step.inputs);
                                }
                                for (iid, &qty) in &loot {
                                    *newly_produced.entry(iid.clone()).or_default() += qty;
                                    *step_outputs.entry(iid.clone()).or_default() += qty;
                                }
                                step_ok = true;
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        // Zero synthetic fallback fabrication (F1): if `step_ok` is false, do NOT mint XP/items,
        // but wrap any prep steps already appended to `ledger` so `macro_phases` stays contiguous.
        if !step_ok {
            emit_support_phase_if_needed(
                &mut macro_phases,
                &ledger,
                phase_start_step,
                phase_start_h,
                format!("Prepare Supplies ({})", col.label),
            );
            continue;
        }

        // Advance concurrent passive lane over `[step_before_h, step_after_h]` and credit
        // ONLY per-window passive outputs into `newly_produced` (F3)!
        let step_after_h = ledger.elapsed_hours;
        let phase_passives = passive_lane.advance_window(
            catalog,
            &mut ledger,
            step_before_h,
            step_after_h,
            &mut rng,
            token,
        );
        for d in &phase_passives {
            debit_newly_produced(&mut newly_produced, &d.supplies_needed);
            for (iid, &qty) in &d.expected_outputs {
                if qty > 0 {
                    *newly_produced.entry(iid.clone()).or_default() += qty;
                }
            }
        }
        passive_summary.extend(phase_passives.clone());

        let phase_end_step = ledger.steps.len();
        let phase_finish_h = ledger.elapsed_hours;

        let mut skills_advanced = BTreeMap::new();
        for (sid, &before_lvl) in &levels_before {
            let after_lvl = ledger.profile.skill_level(sid);
            if after_lvl > before_lvl {
                skills_advanced.insert(sid.clone(), (before_lvl, after_lvl));
            }
        }

        let mut phase_synergies = Vec::new();
        let fed_outputs: Vec<String> = step_outputs
            .iter()
            .filter(|&(iid, &q)| {
                q > 0 && campaign.lp.consumed_items.get(iid).copied().unwrap_or(0.0) > 1.0
            })
            .take(4)
            .map(|(iid, &q)| {
                let name = catalog
                    .items
                    .get(iid)
                    .map_or(iid.as_str(), |i| i.display_name.as_str());
                format!("~{q} {name}")
            })
            .collect();
        if let Some(tag) = &col.synergy_tag
            && (fed_outputs.len() >= 2 || (tag.contains("Essence") && !fed_outputs.is_empty()))
        {
            let msg = format!("{}: {} yields {}", col.label, tag, fed_outputs.join(" + "));
            phase_synergies.push(msg.clone());
            if !synergy_highlights.contains(&msg) && synergy_highlights.len() < 10 {
                synergy_highlights.push(msg);
            }
        }

        let target_checkpoints: BTreeMap<String, u32> = skills_advanced
            .iter()
            .filter(|(sid, _)| campaign.matrix.target_levels.contains_key(*sid))
            .map(|(sid, &(_, to_lvl))| (sid.clone(), to_lvl))
            .collect();

        let kind = if matches!(col.action, ColumnAction::Combat { .. }) {
            "Combat"
        } else if !phase_synergies.is_empty() {
            "Synergy"
        } else {
            "Training"
        };

        macro_phases.push(GuidePhase {
            id: format!("phase-{}", macro_phases.len()),
            title: col.label.clone(),
            summary: format!(
                "{:.1}h active{}",
                (phase_finish_h - phase_start_h).max(0.0),
                if phase_passives.is_empty() {
                    String::new()
                } else {
                    format!(" · {} concurrent passive", phase_passives.len())
                }
            ),
            kind: kind.into(),
            start_hours: phase_start_h,
            finish_hours: phase_finish_h,
            duration_hours: (phase_finish_h - phase_start_h).max(0.0),
            active_step_start: phase_start_step,
            active_step_end: phase_end_step,
            skills_advanced,
            target_checkpoints,
            synergies: phase_synergies,
            unlocks_gained: vec![],
            passive_directives: phase_passives,
        });
    }

    // Final legal pass for any ready instant conversions or newly affordable unlocks (no force_all!).
    {
        let inst_start = ledger.steps.len();
        let inst_h = ledger.elapsed_hours;
        execute_ready_instants(
            catalog,
            campaign,
            excluded_skills,
            &mut ledger,
            &mut remaining_instants,
            &mut newly_produced,
            &mut rng,
        );
        emit_support_phase_if_needed(
            &mut macro_phases,
            &ledger,
            inst_start,
            inst_h,
            "Instant Conversions & Purchases",
        );
    }
    apply_ready_unlocks(
        &mut ledger,
        &mut newly_produced,
        &mut remaining_surplus_allowance,
        &mut macro_phases,
        &mut applied_unlock_indices,
        &mut rng,
    );

    // 3. Honest end-of-trial skill completion guarantee:
    // If ANY targeted skill is still below its target level after replaying the LP schedule
    // (due to discrete rounding, skipped unsafe combat/thieving steps, or passive epoch gaps),
    // finish each remaining skill honestly on `Ledger` with 100% genuine ingredient/food/ammo/
    // rune/bone/seed sourcing (`apply_cached_chain`), `enforce_ingredient_stock: true`, 0 deaths,
    // and zero synthetic fabrication! Genuinely impossible goals (e.g. Unobtanium) make zero
    // progress and still report `completed = false`.
    complete_unfinished_targets(
        runner,
        &start_snapshot,
        campaign,
        &plans,
        excluded_skills,
        mastery_targets,
        &mut ledger,
        &mut passive_lane,
        &mut newly_produced,
        &mut macro_phases,
        &mut passive_summary,
        seed,
        &mut rng,
        token,
    )?;

    // Re-apply any unlocks unlocked during completion.
    {
        let inst_start = ledger.steps.len();
        let inst_h = ledger.elapsed_hours;
        execute_ready_instants(
            catalog,
            campaign,
            excluded_skills,
            &mut ledger,
            &mut remaining_instants,
            &mut newly_produced,
            &mut rng,
        );
        emit_support_phase_if_needed(
            &mut macro_phases,
            &ledger,
            inst_start,
            inst_h,
            "Instant Conversions & Purchases",
        );
    }
    apply_ready_unlocks(
        &mut ledger,
        &mut newly_produced,
        &mut remaining_surplus_allowance,
        &mut macro_phases,
        &mut applied_unlock_indices,
        &mut rng,
    );

    let normalized_phases = normalize_contiguous_phases(&ledger.steps, macro_phases);
    let compacted_phases = compact_macro_phases(catalog, normalized_phases);
    let merged_passive_summary = aggregate_passive_summary(passive_summary);

    let active_hours: f64 = ledger.steps.iter().map(|s| s.step.active_hours).sum();
    let passive_hours: f64 = merged_passive_summary
        .iter()
        .map(|p| p.duration_hours)
        .fold(0.0_f64, f64::max);
    let total_hours = ledger.elapsed_hours.max(passive_hours);
    let wait_hours = (total_hours - active_hours).max(0.0);

    let final_levels: BTreeMap<String, u32> = catalog
        .skills
        .keys()
        .map(|sid| (sid.clone(), ledger.profile.skill_level(sid)))
        .collect();
    let final_mastery_ranks: BTreeMap<String, Vec<String>> = ledger
        .profile
        .mastery_guild_ranks
        .iter()
        .filter(|(_, ranks)| !ranks.is_empty())
        .map(|(sid, ranks)| (sid.clone(), ranks.iter().cloned().collect()))
        .collect();

    if campaign.lp.had_deficit {
        warnings.extend(campaign.lp.deficits.iter().cloned());
    }

    for (sid, &tgt) in &campaign.matrix.target_levels {
        let got = ledger.profile.skill_level(sid);
        if got < tgt {
            let name = catalog
                .skills
                .get(sid)
                .map_or(sid.as_str(), |s| s.display_name.as_str());
            warnings.push(format!("{name} finished at Lv {got}/{tgt}"));
        }
    }
    for (sid, rank_id) in mastery_targets {
        if !ledger.profile.has_mastery_guild_rank(sid, rank_id) {
            let skill_name = catalog
                .skills
                .get(sid)
                .map_or(sid.as_str(), |s| s.display_name.as_str());
            let rank_name = catalog
                .mastery_guild_ranks
                .get(rank_id)
                .map_or(rank_id.as_str(), |r| r.display_name.as_str());
            warnings.push(format!("{skill_name} Mastery finished below {rank_name}"));
        }
    }

    // Honest `completed` certification (F1): zero incomplete/failed steps, zero LP deficits,
    // and every requested target level & Mastery Guild rank actually reached on `Ledger`!
    let all_targets_met = campaign
        .matrix
        .target_levels
        .iter()
        .all(|(sid, &lvl)| ledger.profile.skill_level(sid) >= lvl);
    let all_masteries_met = mastery_targets
        .iter()
        .all(|(sid, rid)| ledger.profile.has_mastery_guild_rank(sid, rid));
    let all_steps_complete = ledger.steps.iter().all(|s| s.step.complete);
    let completed =
        !campaign.lp.had_deficit && all_targets_met && all_masteries_met && all_steps_complete;

    Ok(TrialOutput {
        total_hours,
        active_hours,
        passive_hours,
        steps: ledger.steps,
        macro_phases: compacted_phases,
        passive_summary: merged_passive_summary,
        synergy_highlights,
        buffers,
        final_levels,
        final_mastery_ranks,
        manual_switches: ledger.manual_switches,
        check_ins: ledger.check_ins,
        wait_hours,
        warnings,
        combat_setups,
        completed,
    })
}

/// Honestly finish any targeted skill still below its target level (and any targeted Mastery
/// Guild ranks) using 100% genuine `Ledger`-verified steps (zero minting, zero clamping,
/// zero deaths, honoring `excluded_skills`).
#[allow(clippy::too_many_arguments)]
fn complete_unfinished_targets(
    runner: &SimRunner,
    step0_profile: &PlayerProfile,
    campaign: &CampaignState,
    plans: &Plans,
    excluded_skills: &BTreeSet<String>,
    mastery_targets: &BTreeMap<String, String>,
    ledger: &mut Ledger,
    passive_lane: &mut PassiveLaneEngine,
    newly_produced: &mut BTreeMap<String, u64>,
    macro_phases: &mut Vec<GuidePhase>,
    passive_summary: &mut Vec<PassiveDirective>,
    seed: u64,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> Result<(), SimError> {
    let catalog = runner.catalog();
    let opt_plans = plans.optional(excluded_skills);
    let use_bank = campaign.matrix.use_bank_stock;

    // Strip any depleted save-equipped consumable potions/gloves from all profile loadouts
    // before running completion chains so nested `apply_cached_chain` sub-steps (e.g.
    // Thieving Herbalist for EmptyVial/Herb Seeds, Cooking Shark, Crafting Pack of Vials)
    // never stall or die on depleted save consumables!
    let loadout_keys: Vec<String> = ledger.profile.skill_loadouts.keys().cloned().collect();
    for k in loadout_keys {
        if let Some(lo) = ledger.profile.skill_loadouts.get_mut(&k) {
            super::matrix::strip_consumable_toolbelt_items_for_skill(catalog, Some(&k), lo);
        }
    }

    // Partition unfinished targeted skills into Active Non-Combat, Combat/Slayer/Prayer,
    // Passive (`Farming`/`Ranching`), and Post-Passive (`Herblore`, which benefits from Lv 99
    // Farming unlocking all herbs and Combat stocking herb seeds & bones!).
    let mut active_skills: Vec<(String, u32)> = Vec::new();
    let mut combat_skills: Vec<(String, u32)> = Vec::new();
    let mut passive_skills: Vec<(String, u32)> = Vec::new();
    let mut post_passive_skills: Vec<(String, u32)> = Vec::new();

    for (sid, &tgt) in &campaign.matrix.target_levels {
        if ledger.profile.skill_level(sid) >= tgt {
            continue;
        }
        if matches!(sid.as_str(), "MelvorBase:Farming" | "MelvorBase:Ranching") {
            passive_skills.push((sid.clone(), tgt));
        } else if sid == "MelvorBase:Herblore" {
            post_passive_skills.push((sid.clone(), tgt));
        } else if catalog.skills.get(sid).is_some_and(|s| s.is_combat) {
            combat_skills.push((sid.clone(), tgt));
        } else {
            active_skills.push((sid.clone(), tgt));
        }
    }

    // Order Combat skills so survivability & general combat come before Slayer & Prayer.
    let combat_priority = |sid: &str| -> u8 {
        match sid {
            "MelvorBase:Hitpoints" => 0,
            "MelvorBase:Defence" => 1,
            "MelvorBase:Attack" => 2,
            "MelvorBase:Strength" => 3,
            "MelvorBase:Ranged" => 4,
            "MelvorBase:Magic" => 5,
            "MelvorBase:Slayer" => 6,
            "MelvorBase:Prayer" => 7,
            _ => 8,
        }
    };
    combat_skills.sort_by_key(|(sid, _)| combat_priority(sid));

    // ---- Phase A: Active Non-Combat Skills ----
    let finish_active_list = |skills: Vec<(String, u32)>,
                              ledger: &mut Ledger,
                              passive_lane: &mut PassiveLaneEngine,
                              newly_produced: &mut BTreeMap<String, u64>,
                              macro_phases: &mut Vec<GuidePhase>,
                              passive_summary: &mut Vec<PassiveDirective>,
                              rng: &mut Xoshiro256PlusPlus|
     -> Result<(), SimError> {
        for (skill_idx, (sid, target_lvl)) in skills.into_iter().enumerate() {
            let mut failed_items_at_lvl: BTreeSet<String> = BTreeSet::new();
            let mut last_failed_lvl: u32 = 0;
            for iter in 0..1_200usize {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let cur_lvl = ledger.profile.skill_level(&sid);
                if cur_lvl >= target_lvl {
                    break;
                }
                if cur_lvl != last_failed_lvl {
                    failed_items_at_lvl.clear();
                    last_failed_lvl = cur_lvl;
                }
                let next_milestone = campaign
                    .matrix
                    .columns
                    .iter()
                    .filter(|c| {
                        c.primary_skill_id.as_deref() == Some(sid.as_str())
                            && c.min_level_required > cur_lvl
                            && c.min_level_required <= target_lvl
                            && column_synergy_unlocked(
                                catalog,
                                c,
                                &campaign.overlay,
                                &ledger.profile,
                            )
                    })
                    .map(|c| c.min_level_required)
                    .min()
                    .unwrap_or(target_lvl);

                // Candidate columns for `sid` unlocked at `cur_lvl`, ranked by effective XP per TOTAL
                // hour (accounting for LP shadow prices of required inputs so we never pick a recipe
                // requiring 100h of rare-seed farming for 1h of artisan XP!).
                let effective_xp_per_total_h = |c: &super::matrix::ActivityColumn| -> f64 {
                    let raw_xp = c.xp_per_unit.get(&sid).copied().unwrap_or(0.0);
                    let input_h: f64 = c
                        .inputs_per_unit
                        .iter()
                        .map(|(iid, &rate)| {
                            if rate <= 0.0 {
                                return 0.0;
                            }
                            let have = ledger
                                .profile
                                .owned_pool
                                .bank_quantity(iid)
                                .max(ledger.profile.owned_pool.consumable_quantity(iid));
                            if have as f64 >= rate * 2.0 {
                                0.0
                            } else {
                                let sh = campaign
                                    .lp
                                    .item_shadow_hours
                                    .get(iid)
                                    .copied()
                                    .unwrap_or(0.02);
                                rate * sh
                            }
                        })
                        .sum();
                    raw_xp / (1.0 + input_h)
                };
                let mut cands: Vec<usize> = campaign
                    .matrix
                    .columns
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| {
                        if !matches!(c.kind, ActivityKind::Active)
                            || c.primary_skill_id.as_deref() != Some(sid.as_str())
                            || c.min_level_required > cur_lvl
                            || !column_synergy_unlocked(
                                catalog,
                                c,
                                &campaign.overlay,
                                &ledger.profile,
                            )
                        {
                            return None;
                        }
                        let ColumnAction::Skill { ref target, .. } = c.action else {
                            return None;
                        };
                        if !skill_target_unlocked(catalog, &ledger.profile, target) {
                            return None;
                        }
                        let xp = c.xp_per_unit.get(&sid).copied().unwrap_or(0.0);
                        (xp > 0.0).then_some(i)
                    })
                    .collect();
                cands.sort_by(|&a, &b| {
                    effective_xp_per_total_h(&campaign.matrix.columns[b])
                        .total_cmp(&effective_xp_per_total_h(&campaign.matrix.columns[a]))
                });
                // Deduplicate by (recipe/target ID, non-potion input set) so multi-epoch/multi-tool
                // duplicates with identical required inputs collapse cleanly while distinct Hunting
                // kits (`Trapless`, `Trapless · Bait`, `Trap`, `Trap · Bait`) all remain available!
                let mut seen_targets: BTreeSet<(String, Vec<String>)> = BTreeSet::new();
                cands.retain(|&idx| {
                    let col = &campaign.matrix.columns[idx];
                    let ColumnAction::Skill { ref target, .. } = col.action else {
                        return false;
                    };
                    let input_key: Vec<String> = col
                        .inputs_per_unit
                        .iter()
                        .filter(|(iid, rate)| {
                            **rate > 0.0
                                && !super::matrix::is_stripped_optional_toolbelt_input(
                                    catalog, target, iid,
                                )
                        })
                        .map(|(iid, _)| iid.clone())
                        .collect();
                    seen_targets.insert((target.target_id().to_string(), input_key))
                });

                let cur_xp = ledger.profile.skills.get(&sid).map_or(0.0, |s| {
                    s.xp.max(crate::skills::standard_xp_for_level(s.level))
                });
                let rem_xp =
                    (crate::skills::standard_xp_for_level(next_milestone) - cur_xp).max(1.0);

                let mut made_progress = false;
                let iter_start_step = ledger.steps.len();
                let iter_start_h = ledger.elapsed_hours;
                let cand_cap = if sid == "MelvorBase:Herblore" { 80 } else { 40 };
                for (c_pos, col_idx) in cands.into_iter().take(cand_cap).enumerate() {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let col = &campaign.matrix.columns[col_idx];
                    let ColumnAction::Skill {
                        target,
                        loadout,
                        variant_label,
                    } = &col.action
                    else {
                        continue;
                    };

                    let xp_h = col.xp_per_unit.get(&sid).copied().unwrap_or(1.0).max(1.0);
                    // Keep input-consuming artisan chunks <= 16h so `apply_cached_chain` never hits
                    // its internal action cap trying to source 80,000 items in a single batch!
                    let max_chunk = if col.inputs_per_unit.is_empty() {
                        65.0
                    } else {
                        16.0
                    };
                    let chunk_h = (rem_xp / xp_h * 1.15).clamp(0.5, max_chunk);

                    // Ensure food for Thieving / Agility, and strip optional save-equipped
                    // consumable potions while preserving required `ToolbeltItemEquipped` access items!
                    let mut effective_lo = sanitize_loadout_for_ledger(
                        catalog,
                        &ledger.profile,
                        &sid,
                        excluded_skills,
                        Some(loadout),
                    );
                    super::matrix::strip_consumable_toolbelt_items_for_target(
                        catalog,
                        target,
                        &mut effective_lo,
                    );
                    if matches!(sid.as_str(), THIEVING | AGILITY) {
                        ensure_stocked_food(
                            runner,
                            plans,
                            excluded_skills,
                            use_bank,
                            ledger,
                            newly_produced,
                            &sid,
                            &mut effective_lo,
                            350,
                            seed.wrapping_add((skill_idx * 101 + iter * 17 + c_pos) as u64),
                            token,
                        );
                    }

                    // Pre-check blacklisted inputs BEFORE sourcing any other ingredient so we
                    // never waste hours gathering ingredient A when ingredient B is already
                    // blacklisted with 0 stock!
                    let has_blacklisted_empty_input =
                        col.inputs_per_unit.iter().any(|(iid, &rate)| {
                            if rate <= 0.0 {
                                return false;
                            }
                            if super::matrix::is_stripped_optional_toolbelt_input(
                                catalog, target, iid,
                            ) {
                                return false;
                            }
                            failed_items_at_lvl.contains(iid)
                                && ledger
                                    .profile
                                    .owned_pool
                                    .bank_quantity(iid)
                                    .max(ledger.profile.owned_pool.consumable_quantity(iid))
                                    == 0
                        });
                    if has_blacklisted_empty_input {
                        continue;
                    }

                    // Legally source any required inputs (logs, herbs, hides, traps, essence, bait,
                    // recipe ingredients that happen to have `toolbelt.consumes_on`, and required
                    // `ToolbeltItemEquipped` access consumables), skipping only optional stripped
                    // consumable toolbelt potions!
                    let mut inputs_ready = true;
                    for (iid, &rate) in &col.inputs_per_unit {
                        if rate <= 0.0 || token.is_cancelled() {
                            continue;
                        }
                        if super::matrix::is_stripped_optional_toolbelt_input(catalog, target, iid)
                        {
                            continue;
                        }
                        let want = (rate * chunk_h).ceil().max(1.0) as u64;
                        let have = ledger
                            .profile
                            .owned_pool
                            .bank_quantity(iid)
                            .max(ledger.profile.owned_pool.consumable_quantity(iid));
                        if have < want {
                            if failed_items_at_lvl.contains(iid) {
                                if have == 0 {
                                    inputs_ready = false;
                                    break;
                                }
                                continue;
                            }
                            let mut req = ChainRequest::new(
                                ledger.profile.clone(),
                                ChainTarget::Item {
                                    item_id: iid.clone(),
                                },
                            );
                            req.objective = ObjectiveMetric::FastestTime;
                            req.denominator = RateDenominator::WallClockMax;
                            req.use_bank_for_submaterials = use_bank;
                            req.fund_gp = true;
                            req.mode = CalcMode::TargetQuantity(want - have);
                            req.progression_mode = Some(ProgressionMode::Dynamic);
                            match try_apply_cached_chain_tx(
                                ledger,
                                opt_plans,
                                catalog,
                                &req,
                                Some(runner.cache()),
                                seed.wrapping_add((skill_idx * 131 + iter * 23 + c_pos * 7) as u64),
                                token,
                            ) {
                                Some(exec) if exec.output_quantity > 0 => {
                                    *newly_produced.entry(iid.clone()).or_default() +=
                                        exec.output_quantity;
                                }
                                _ => {
                                    // Retry with progressively smaller batches (1,500 -> 250 -> 50) so
                                    // high-rate artisan & Farming-fed herb chains succeed cleanly!
                                    let mut small_ok = false;
                                    for cap in [1_500u64, 250u64, 50u64] {
                                        let small_want = (want - have).min(cap);
                                        if small_want >= want - have && cap == 1_500 {
                                            continue;
                                        }
                                        if small_want == 0 {
                                            continue;
                                        }
                                        req.mode = CalcMode::TargetQuantity(small_want);
                                        if let Some(exec) = try_apply_cached_chain_tx(
                                            ledger,
                                            opt_plans,
                                            catalog,
                                            &req,
                                            Some(runner.cache()),
                                            seed.wrapping_add(
                                                (skill_idx * 137
                                                    + iter * 29
                                                    + c_pos * 11
                                                    + cap as usize)
                                                    as u64,
                                            ),
                                            token,
                                        ) && exec.output_quantity > 0
                                        {
                                            *newly_produced.entry(iid.clone()).or_default() +=
                                                exec.output_quantity;
                                            small_ok = true;
                                            break;
                                        }
                                    }
                                    // If `apply_cached_chain` failed for a Farming-produced item
                                    // (e.g. Herblore herbs!), grow a real Farming harvest honestly!
                                    // Already memoized per level by `failed_items_at_lvl` so safe for all `c_pos`.
                                    if !small_ok
                                        && grow_farming_item_honestly(
                                            runner,
                                            plans,
                                            excluded_skills,
                                            use_bank,
                                            ledger,
                                            &mut passive_lane.ranching,
                                            newly_produced,
                                            passive_summary,
                                            iid,
                                            (want - have).min(5_000),
                                            seed.wrapping_add(
                                                (skill_idx * 149 + iter * 37 + c_pos) as u64,
                                            ),
                                            rng,
                                            token,
                                        )
                                    {
                                        small_ok = true;
                                    }
                                    if !small_ok && !token.is_cancelled() {
                                        // Keep nested `Thieving` (Craftsman -> EmptyVial, Herbalist ->
                                        // Herb Seeds) & `Combat` chains fed and solvent so they never
                                        // die on depleted food mid-phase before blacklisting `iid`!
                                        let mut refreshed_support = false;
                                        for (supp_idx, supp_skill) in
                                            [THIEVING, COMBAT].into_iter().enumerate()
                                        {
                                            let mut slo = sanitize_loadout_for_ledger(
                                                catalog,
                                                &ledger.profile,
                                                supp_skill,
                                                excluded_skills,
                                                None,
                                            );
                                            let cur_food = slo.food.as_ref().map_or(0, |f| {
                                                ledger
                                                    .profile
                                                    .owned_pool
                                                    .bank_quantity(&f.item_id)
                                                    .max(
                                                        ledger
                                                            .profile
                                                            .owned_pool
                                                            .consumable_quantity(&f.item_id),
                                                    )
                                            });
                                            if cur_food < 200 {
                                                ensure_stocked_food(
                                                    runner,
                                                    plans,
                                                    excluded_skills,
                                                    use_bank,
                                                    ledger,
                                                    newly_produced,
                                                    supp_skill,
                                                    &mut slo,
                                                    1_000,
                                                    seed.wrapping_add(
                                                        (skill_idx * 173
                                                            + iter * 47
                                                            + c_pos * 19
                                                            + supp_idx)
                                                            as u64,
                                                    ),
                                                    token,
                                                );
                                                if slo.food.is_some() {
                                                    ledger
                                                        .profile
                                                        .skill_loadouts
                                                        .insert(supp_skill.into(), slo);
                                                    refreshed_support = true;
                                                }
                                            }
                                        }
                                        if refreshed_support {
                                            let retry_want = (want - have).min(500);
                                            if retry_want > 0 {
                                                req.profile = ledger.profile.clone();
                                                req.mode = CalcMode::TargetQuantity(retry_want);
                                                if let Some(exec) = try_apply_cached_chain_tx(
                                                    ledger,
                                                    opt_plans,
                                                    catalog,
                                                    &req,
                                                    Some(runner.cache()),
                                                    seed.wrapping_add(
                                                        (skill_idx * 179 + iter * 53 + c_pos * 23)
                                                            as u64,
                                                    ),
                                                    token,
                                                ) && exec.output_quantity > 0
                                                {
                                                    *newly_produced
                                                        .entry(iid.clone())
                                                        .or_default() += exec.output_quantity;
                                                    small_ok = true;
                                                }
                                            }
                                        }
                                    }
                                    if !small_ok
                                        && (ledger.profile.owned_pool.currency(GOLD).max(0) as u64)
                                            < 350_000
                                        && !token.is_cancelled()
                                    {
                                        // Shop-heavy artisan loops (e.g., Herblore `EmptyVial` /
                                        // `Buy Wine` / `Pack of Vials`) can exhaust GP mid-phase;
                                        // honestly replenish GP before blacklisting the ingredient!
                                        let gp_before =
                                            ledger.profile.owned_pool.currency(GOLD).max(0) as u64;
                                        for (gi, gp_amt) in
                                            [1_000_000u64, 250_000u64].into_iter().enumerate()
                                        {
                                            let mut gp_req = ChainRequest::new(
                                                ledger.profile.clone(),
                                                ChainTarget::Currency {
                                                    currency_id: GOLD.into(),
                                                },
                                            );
                                            gp_req.objective = ObjectiveMetric::FastestTime;
                                            gp_req.denominator = RateDenominator::WallClockMax;
                                            gp_req.use_bank_for_submaterials = use_bank;
                                            gp_req.fund_gp = true;
                                            gp_req.mode = CalcMode::TargetQuantity(gp_amt);
                                            gp_req.progression_mode =
                                                Some(ProgressionMode::Dynamic);
                                            if try_apply_cached_chain_tx(
                                                ledger,
                                                opt_plans,
                                                catalog,
                                                &gp_req,
                                                Some(runner.cache()),
                                                seed.wrapping_add(
                                                    (skill_idx * 157 + iter * 41 + c_pos * 13 + gi)
                                                        as u64,
                                                ),
                                                token,
                                            )
                                            .is_some()
                                                && (ledger.profile.owned_pool.currency(GOLD).max(0)
                                                    as u64)
                                                    > gp_before
                                            {
                                                break;
                                            }
                                        }
                                        if (ledger.profile.owned_pool.currency(GOLD).max(0) as u64)
                                            > gp_before
                                        {
                                            let retry_want = (want - have).min(500);
                                            if retry_want > 0 {
                                                req.profile = ledger.profile.clone();
                                                req.mode = CalcMode::TargetQuantity(retry_want);
                                                if let Some(exec) = try_apply_cached_chain_tx(
                                                    ledger,
                                                    opt_plans,
                                                    catalog,
                                                    &req,
                                                    Some(runner.cache()),
                                                    seed.wrapping_add(
                                                        (skill_idx * 163 + iter * 43 + c_pos * 17)
                                                            as u64,
                                                    ),
                                                    token,
                                                ) && exec.output_quantity > 0
                                                {
                                                    *newly_produced
                                                        .entry(iid.clone())
                                                        .or_default() += exec.output_quantity;
                                                    small_ok = true;
                                                }
                                            }
                                        }
                                    }
                                    // Direct safe matrix-column producer fallback (e.g., `Thieving:
                                    // Craftsman` for `EmptyVial` or `Crafting: Pack of Vials` from
                                    // stocked `MoltenGlass`): 100% honest `simulate_skill_trial`
                                    // on `&ledger.profile` honoring `excluded_skills`, finite stock,
                                    // 0 deaths, and Thieving lethal one-shot safety!
                                    if !small_ok && !token.is_cancelled() {
                                        let mut direct_prods: Vec<(usize, f64)> = campaign
                                            .matrix
                                            .columns
                                            .iter()
                                            .enumerate()
                                            .filter_map(|(pi, pc)| {
                                                if !matches!(pc.kind, ActivityKind::Active)
                                                    || !column_synergy_unlocked(
                                                        catalog,
                                                        pc,
                                                        &campaign.overlay,
                                                        &ledger.profile,
                                                    )
                                                {
                                                    return None;
                                                }
                                                let ColumnAction::Skill { ref target, .. } =
                                                    pc.action
                                                else {
                                                    return None;
                                                };
                                                let psid = target.skill_id();
                                                if upgrades::excludes_training(
                                                    catalog,
                                                    excluded_skills,
                                                    psid,
                                                ) {
                                                    return None;
                                                }
                                                if ledger.profile.skill_level(psid)
                                                    < pc.min_level_required
                                                    || !skill_target_unlocked(
                                                        catalog,
                                                        &ledger.profile,
                                                        target,
                                                    )
                                                {
                                                    return None;
                                                }
                                                let out_rate = pc
                                                    .outputs_per_unit
                                                    .get(iid)
                                                    .copied()
                                                    .unwrap_or(0.0);
                                                if out_rate <= 0.0 {
                                                    return None;
                                                }
                                                // Require all non-stripped inputs (if any) to already be stocked!
                                                let stocked = pc.inputs_per_unit.iter().all(
                                                    |(req_id, &r)| {
                                                        r <= 0.0
                                                            || super::matrix::is_stripped_optional_toolbelt_input(
                                                                catalog, target, req_id,
                                                            )
                                                            || ledger
                                                                .profile
                                                                .owned_pool
                                                                .bank_quantity(req_id)
                                                                .max(
                                                                    ledger
                                                                        .profile
                                                                        .owned_pool
                                                                        .consumable_quantity(
                                                                            req_id,
                                                                        ),
                                                                )
                                                                > 0
                                                    },
                                                );
                                                stocked.then_some((pi, out_rate))
                                            })
                                            .collect();
                                        direct_prods.sort_by(|a, b| b.1.total_cmp(&a.1));
                                        let mut seen_prod_targets: BTreeSet<String> =
                                            BTreeSet::new();
                                        for (pi, out_rate) in direct_prods {
                                            if token.is_cancelled() || seen_prod_targets.len() >= 4
                                            {
                                                break;
                                            }
                                            let pc = &campaign.matrix.columns[pi];
                                            let ColumnAction::Skill {
                                                target: ptarget,
                                                loadout: ploadout,
                                                variant_label: pvar,
                                            } = &pc.action
                                            else {
                                                continue;
                                            };
                                            if !seen_prod_targets
                                                .insert(ptarget.target_id().to_string())
                                            {
                                                continue;
                                            }
                                            let psid = ptarget.skill_id();
                                            let mut plo = sanitize_loadout_for_ledger(
                                                catalog,
                                                &ledger.profile,
                                                psid,
                                                excluded_skills,
                                                Some(ploadout),
                                            );
                                            super::matrix::strip_consumable_toolbelt_items_for_target(
                                                catalog, ptarget, &mut plo,
                                            );
                                            if matches!(psid, THIEVING | AGILITY)
                                                && plo.food.is_none()
                                            {
                                                continue;
                                            }
                                            if let crate::skills::SkillActionTarget::Thieving {
                                                recipe_id,
                                            } = ptarget
                                                && let Some(recipe) =
                                                    catalog.thieving_recipes.get(recipe_id)
                                            {
                                                let adv = crate::thieving_advisor::evaluate_thieving_advisory(
                                                    catalog,
                                                    &ledger.profile,
                                                    &plo,
                                                    recipe,
                                                    0.0,
                                                );
                                                if adv.lethal_oneshot_warning {
                                                    continue;
                                                }
                                            }
                                            let run_h = ((want - have) as f64 / out_rate * 1.15)
                                                .clamp(0.5, 16.0);
                                            let pcfg = SkillSimConfig {
                                                cancel_token: Some(token.clone()),
                                                stop_condition: StopCondition::DurationHours(run_h),
                                                progression_mode: ProgressionMode::Dynamic,
                                                enforce_ingredient_stock: true,
                                                time_weather: Some(
                                                    ledger.profile.time_weather.clone(),
                                                ),
                                                max_duration_hours: run_h + 1.0,
                                                ..Default::default()
                                            };
                                            let pout = simulate_skill_trial(
                                                catalog,
                                                &ledger.profile,
                                                &plo,
                                                ptarget,
                                                &pcfg,
                                                rng,
                                            );
                                            let got_qty = pout
                                                .items_produced
                                                .get(iid)
                                                .copied()
                                                .unwrap_or(0)
                                                .saturating_add(
                                                    pout.byproducts_produced
                                                        .get(iid)
                                                        .copied()
                                                        .unwrap_or(0),
                                                );
                                            if pout.deaths > 0
                                                || pout.elapsed_hours <= 1e-9
                                                || got_qty == 0
                                            {
                                                continue;
                                            }
                                            let mut pinputs = pout.ingredients_consumed.clone();
                                            for (k, &v) in &pout.consumables_consumed {
                                                *pinputs.entry(k.clone()).or_default() += v;
                                            }
                                            let mut poutputs = pout.items_produced.clone();
                                            for (k, &v) in &pout.byproducts_produced {
                                                *poutputs.entry(k.clone()).or_default() += v;
                                            }
                                            let pstart_h = ledger.elapsed_hours;
                                            let pstep = TimedStep {
                                                activity_id: ptarget.target_id().to_string(),
                                                skill_id: pout.skill_id.clone(),
                                                label: pc.label.clone(),
                                                setup_key: pvar.clone(),
                                                active_hours: pout.elapsed_hours,
                                                actions: pout.actions_completed,
                                                sub_actions: pout.sub_actions_performed,
                                                inputs: pinputs,
                                                outputs: poutputs.clone(),
                                                currencies_spent: pout.currency_spent.clone(),
                                                currencies_gained: pout.currency_gained.clone(),
                                                xp_by_skill: pout.xp_gained.clone(),
                                                complete: true,
                                                ..Default::default()
                                            };
                                            if ledger.apply_timed(catalog, pstep).unwrap_or(false) {
                                                for (k, v) in poutputs {
                                                    *newly_produced.entry(k).or_default() += v;
                                                }
                                                crate::planner::supplies::carry_progress(
                                                    &mut ledger.profile,
                                                    &pout,
                                                );
                                                crate::planner::ledger::credit_tasks(
                                                    catalog,
                                                    &mut ledger.profile,
                                                    &pout.mastery_increments,
                                                );
                                                let phase_passives = passive_lane.advance_window(
                                                    catalog,
                                                    ledger,
                                                    pstart_h,
                                                    ledger.elapsed_hours,
                                                    rng,
                                                    token,
                                                );
                                                for d in &phase_passives {
                                                    for (oi, &q) in &d.expected_outputs {
                                                        if q > 0 {
                                                            *newly_produced
                                                                .entry(oi.clone())
                                                                .or_default() += q;
                                                        }
                                                    }
                                                }
                                                passive_summary.extend(phase_passives);
                                                small_ok = true;
                                                break;
                                            }
                                        }
                                    }
                                    if !small_ok {
                                        failed_items_at_lvl.insert(iid.clone());
                                        if have == 0 {
                                            inputs_ready = false;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !inputs_ready {
                        continue;
                    }

                    // Re-sanitize loadout AFTER sourcing traps/bait/food, keeping optional potions stripped
                    // while preserving required `ToolbeltItemEquipped` access consumables!
                    effective_lo = sanitize_loadout_for_ledger(
                        catalog,
                        &ledger.profile,
                        &sid,
                        excluded_skills,
                        Some(loadout),
                    );
                    super::matrix::strip_consumable_toolbelt_items_for_target(
                        catalog,
                        target,
                        &mut effective_lo,
                    );
                    if matches!(sid.as_str(), THIEVING | AGILITY) && effective_lo.food.is_none() {
                        continue;
                    }
                    // Thieving safety gate evaluated on the sanitized, food-equipped live loadout!
                    if let crate::skills::SkillActionTarget::Thieving { recipe_id } = target
                        && let Some(recipe) = catalog.thieving_recipes.get(recipe_id)
                    {
                        let adv = crate::thieving_advisor::evaluate_thieving_advisory(
                            catalog,
                            &ledger.profile,
                            &effective_lo,
                            recipe,
                            0.0,
                        );
                        if adv.lethal_oneshot_warning {
                            continue;
                        }
                    }

                    let phase_start_step = iter_start_step;
                    let phase_start_h = iter_start_h;
                    let active_step_start_h = ledger.elapsed_hours;
                    let lvl_before = ledger.profile.skill_level(&sid);

                    let cfg = SkillSimConfig {
                        cancel_token: Some(token.clone()),
                        stop_condition: StopCondition::TargetLevel {
                            skill_id: Some(sid.clone()),
                            target_level: next_milestone,
                        },
                        progression_mode: ProgressionMode::Dynamic,
                        enforce_ingredient_stock: true,
                        time_weather: Some(ledger.profile.time_weather.clone()),
                        max_duration_hours: (chunk_h * 1.5).max(50.0),
                        ..Default::default()
                    };
                    let out = simulate_skill_trial(
                        catalog,
                        &ledger.profile,
                        &effective_lo,
                        target,
                        &cfg,
                        rng,
                    );
                    if out.deaths > 0
                        || out.elapsed_hours <= 1e-9
                        || out.actions_completed == 0
                        || out.xp_gained.get(&sid).copied().unwrap_or(0.0) <= 0.0
                    {
                        continue;
                    }

                    let mut inputs = out.ingredients_consumed.clone();
                    for (k, &v) in &out.consumables_consumed {
                        *inputs.entry(k.clone()).or_default() += v;
                    }
                    let mut outputs = out.items_produced.clone();
                    for (k, &v) in &out.byproducts_produced {
                        *outputs.entry(k.clone()).or_default() += v;
                    }
                    let step = TimedStep {
                        activity_id: target.target_id().to_string(),
                        skill_id: out.skill_id.clone(),
                        label: col.label.clone(),
                        setup_key: variant_label.clone(),
                        active_hours: out.elapsed_hours,
                        actions: out.actions_completed,
                        sub_actions: out.sub_actions_performed,
                        inputs,
                        outputs: outputs.clone(),
                        currencies_spent: out.currency_spent.clone(),
                        currencies_gained: out.currency_gained.clone(),
                        xp_by_skill: out.xp_gained.clone(),
                        complete: true,
                        ..Default::default()
                    };
                    if ledger.apply_timed(catalog, step).unwrap_or(false) {
                        if let Some(last) = ledger.steps.last() {
                            debit_newly_produced(newly_produced, &last.step.inputs);
                        }
                        for (k, v) in outputs {
                            *newly_produced.entry(k).or_default() += v;
                        }
                        crate::planner::supplies::carry_progress(&mut ledger.profile, &out);
                        crate::planner::ledger::credit_tasks(
                            catalog,
                            &mut ledger.profile,
                            &out.mastery_increments,
                        );
                        let phase_passives = passive_lane.advance_window(
                            catalog,
                            ledger,
                            active_step_start_h,
                            ledger.elapsed_hours,
                            rng,
                            token,
                        );
                        for d in &phase_passives {
                            debit_newly_produced(newly_produced, &d.supplies_needed);
                            for (iid, &qty) in &d.expected_outputs {
                                if qty > 0 {
                                    *newly_produced.entry(iid.clone()).or_default() += qty;
                                }
                            }
                        }
                        passive_summary.extend(phase_passives.clone());
                        let lvl_after = ledger.profile.skill_level(&sid);
                        let mut skills_advanced = BTreeMap::new();
                        if lvl_after > lvl_before {
                            skills_advanced.insert(sid.clone(), (lvl_before, lvl_after));
                        }
                        let mut target_checkpoints = BTreeMap::new();
                        if lvl_after > lvl_before {
                            target_checkpoints.insert(sid.clone(), lvl_after);
                        }
                        macro_phases.push(GuidePhase {
                            id: format!("phase-{}", macro_phases.len()),
                            title: col.label.clone(),
                            summary: format!("{:.1}h active", ledger.elapsed_hours - phase_start_h),
                            kind: "Training".into(),
                            start_hours: phase_start_h,
                            finish_hours: ledger.elapsed_hours,
                            duration_hours: (ledger.elapsed_hours - phase_start_h).max(0.0),
                            active_step_start: phase_start_step,
                            active_step_end: ledger.steps.len(),
                            skills_advanced,
                            target_checkpoints,
                            synergies: vec![],
                            unlocks_gained: vec![],
                            passive_directives: phase_passives,
                        });
                        made_progress = true;
                        break;
                    }
                }
                if !made_progress {
                    emit_support_phase_if_needed(
                        macro_phases,
                        ledger,
                        iter_start_step,
                        iter_start_h,
                        format!("Prepare Supplies ({sid})"),
                    );
                    break;
                }
            }
        }
        Ok(())
    };
    // Run Phase A in a bounded fixed-point loop so skills unlocked mid-Phase A (e.g., Agility
    // after Cooking 15 or Astrology after Woodcutting 8) are retried automatically!
    for _pass in 0..3usize {
        let remaining: Vec<(String, u32)> = active_skills
            .iter()
            .filter(|(sid, tgt)| ledger.profile.skill_level(sid) < *tgt)
            .cloned()
            .collect();
        if remaining.is_empty() {
            break;
        }
        let levels_before: Vec<u32> = remaining
            .iter()
            .map(|(sid, _)| ledger.profile.skill_level(sid))
            .collect();
        finish_active_list(
            remaining.clone(),
            ledger,
            passive_lane,
            newly_produced,
            macro_phases,
            passive_summary,
            rng,
        )?;
        let progressed = remaining
            .iter()
            .zip(levels_before)
            .any(|((sid, _), before)| ledger.profile.skill_level(sid) > before);
        if !progressed {
            break;
        }
    }

    // ---- Phase B: Combat, Slayer & Prayer Skills ----
    let prayer_excluded = upgrades::excludes_training(catalog, excluded_skills, PRAYER);
    let prayer_target = if prayer_excluded {
        0
    } else {
        campaign
            .matrix
            .target_levels
            .get(PRAYER)
            .copied()
            .unwrap_or(0)
    };
    let general_styles = super::matrix::allowed_general_combat_styles(catalog, excluded_skills);
    for (skill_idx, (sid, target_lvl)) in combat_skills.into_iter().enumerate() {
        for iter in 0..600usize {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let cur_lvl = ledger.profile.skill_level(&sid);
            if cur_lvl >= target_lvl {
                break;
            }
            let next_milestone = (cur_lvl + 15).min(target_lvl);
            let want_prayer = !prayer_excluded
                && (sid == PRAYER
                    || (prayer_target > 0 && ledger.profile.skill_level(PRAYER) < prayer_target));

            let phase_start_step = ledger.steps.len();
            let phase_start_h = ledger.elapsed_hours;
            let lvl_before = ledger.profile.skill_level(&sid);

            let mut base_lo = sanitize_loadout_for_ledger(
                catalog,
                &ledger.profile,
                COMBAT,
                excluded_skills,
                None,
            );
            // For Hitpoints, Slayer, and Prayer, infer the combat style from the sanitized
            // combat loadout's weapon/stance first (provided it is not excluded), falling back
            // to the highest-level non-excluded general combat style.
            let supply_style = if matches!(sid.as_str(), SLAYER | PRAYER | "MelvorBase:Hitpoints") {
                super::matrix::infer_general_combat_style(
                    catalog,
                    &ledger.profile,
                    &base_lo,
                    excluded_skills,
                )
            } else {
                sid.as_str()
            };
            // Reset cross-style fields so Slayer/Melee/Prayer never stall from leftover Magic
            // spells or Ranged ammo from an earlier combat skill phase, while keeping ammo/spell
            // intact when `supply_style` is Ranged/Magic!
            if supply_style != MAGIC {
                base_lo.magic_spell = None;
            }
            if supply_style != RANGED {
                base_lo.ammo = None;
            }
            ensure_stocked_food(
                runner,
                plans,
                excluded_skills,
                use_bank,
                ledger,
                newly_produced,
                COMBAT,
                &mut base_lo,
                if cur_lvl >= 75 { 3_000 } else { 1_500 },
                seed.wrapping_add((skill_idx * 151 + iter * 19 + 3) as u64),
                token,
            );
            if !supply_style.is_empty() {
                ensure_combat_style_supplies(
                    runner,
                    plans,
                    excluded_skills,
                    use_bank,
                    ledger,
                    newly_produced,
                    supply_style,
                    &mut base_lo,
                    25_000,
                    seed.wrapping_add((skill_idx * 157 + iter * 23 + 5) as u64),
                    token,
                );
            }
            if want_prayer
                && super::matrix::equip_efficient_unlocked_prayers(
                    catalog,
                    &ledger.profile,
                    &mut base_lo,
                )
            {
                ensure_prayer_points(
                    runner,
                    plans,
                    excluded_skills,
                    use_bank,
                    ledger,
                    newly_produced,
                    if sid == PRAYER { 60_000 } else { 40_000 },
                    seed.wrapping_add((skill_idx * 163 + iter * 29 + 7) as u64),
                    token,
                );
            }
            base_lo = sanitize_loadout_for_ledger(
                catalog,
                &ledger.profile,
                COMBAT,
                excluded_skills,
                Some(&base_lo),
            );
            let base_stance_ok = super::matrix::ensure_legal_combat_stance(
                catalog,
                excluded_skills,
                supply_style,
                &mut base_lo,
            );
            ledger
                .profile
                .skill_loadouts
                .insert(COMBAT.into(), base_lo.clone());
            if sid == SLAYER {
                sanitize_slayer_enemy_loadouts(
                    catalog,
                    &mut ledger.profile,
                    excluded_skills,
                    supply_style,
                );
            }

            let mut made_progress = false;
            if sid == SLAYER && base_stance_ok {
                // Screen all unlocked Slayer Masters for strictly safe (0 deaths, !lethal) Slayer XP/hr,
                // ranked descending so if #1 hits an unlucky death/supply snag we cleanly try #2!
                let dry_cfg = CombatSimConfig {
                    cancel_token: Some(token.clone()),
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    stop_on_death: true,
                    max_duration_hours: 0.35,
                    time_weather: Some(ledger.profile.time_weather.clone()),
                    populate_bracket_cache: false,
                    collect_stat_provenance: false,
                    ..CombatSimConfig::default()
                };
                let mut masters: Vec<(String, String, f64)> = Vec::new();
                for master in catalog.slayer_masters.values() {
                    if !evaluate_requirements(&master.unlock_requirements, &ledger.profile, catalog)
                        .is_unlocked()
                    {
                        continue;
                    }
                    let dry = simulate_slayer_master_trial_with_config(
                        catalog,
                        &ledger.profile,
                        &master.id,
                        SlayerStopCondition::DurationHours(0.25),
                        None,
                        &dry_cfg,
                        rng,
                    );
                    if dry.deaths > 0
                        || dry.lethal_oneshot_warning
                        || dry.elapsed_hours <= 1e-9
                        || super::matrix::xp_map_trains_excluded(
                            catalog,
                            excluded_skills,
                            &dry.xp_gained,
                        )
                    {
                        continue;
                    }
                    let xp_h =
                        dry.xp_gained.get(SLAYER).copied().unwrap_or(0.0) / dry.elapsed_hours;
                    if xp_h > 0.0 {
                        masters.push((
                            master.id.clone(),
                            format!("Slayer · {}", master.display_name),
                            xp_h,
                        ));
                    }
                }
                masters.sort_by(|a, b| b.2.total_cmp(&a.2));
                'slayer_try: for (mid, label, _) in masters.into_iter().take(4) {
                    for dur_cap in [20.0, 5.0] {
                        let run_cfg = CombatSimConfig {
                            cancel_token: Some(token.clone()),
                            progression_mode: ProgressionMode::Dynamic,
                            stop_on_death: true,
                            max_duration_hours: dur_cap,
                            time_weather: Some(ledger.profile.time_weather.clone()),
                            populate_bracket_cache: false,
                            collect_stat_provenance: false,
                            ..CombatSimConfig::default()
                        };
                        let out = simulate_slayer_master_trial_with_config(
                            catalog,
                            &ledger.profile,
                            &mid,
                            SlayerStopCondition::TargetSlayerLevel(next_milestone),
                            None,
                            &run_cfg,
                            rng,
                        );
                        if out.deaths == 0
                            && !out.lethal_oneshot_warning
                            && !super::matrix::xp_map_trains_excluded(
                                catalog,
                                excluded_skills,
                                &out.xp_gained,
                            )
                            && out.elapsed_hours > 1e-9
                            && out.xp_gained.get(SLAYER).copied().unwrap_or(0.0) > 0.0
                        {
                            let mut inputs: BTreeMap<String, u64> = BTreeMap::new();
                            for (k, &v) in out
                                .food_consumed_by_item
                                .iter()
                                .chain(&out.ammo_consumed_by_item)
                                .chain(&out.runes_consumed)
                                .chain(&out.consumables_consumed)
                            {
                                if v > 0 {
                                    *inputs.entry(k.clone()).or_default() += v;
                                }
                            }
                            let mut currencies_spent: BTreeMap<String, u64> = BTreeMap::new();
                            if out.prayer_points_consumed > 0 {
                                currencies_spent
                                    .insert(PRAYER_POINTS.into(), out.prayer_points_consumed);
                            }
                            let fees =
                                out.slayer_coins_spent_rerolls + out.slayer_coins_spent_extensions;
                            if fees > 0
                                && let Some(master) = catalog.slayer_masters.get(&mid)
                                && !master.reward_currency.is_empty()
                            {
                                *currencies_spent
                                    .entry(master.reward_currency.clone())
                                    .or_default() += fees;
                            }
                            let loot = out.items_looted.clone();
                            let target = CombatTarget::SlayerMaster(mid.clone());
                            let step = TimedStep {
                                activity_id: mid.clone(),
                                skill_id: COMBAT.into(),
                                label: label.clone(),
                                active_hours: out.elapsed_hours,
                                actions: out.total_kills,
                                inputs,
                                outputs: out.items_looted,
                                currencies_spent,
                                currencies_gained: out.currency_looted,
                                xp_by_skill: out.xp_gained,
                                complete: true,
                                ..Default::default()
                            };
                            if ledger
                                .apply_verified_combat(catalog, &target, step)
                                .unwrap_or(false)
                            {
                                if let Some(last) = ledger.steps.last() {
                                    debit_newly_produced(newly_produced, &last.step.inputs);
                                }
                                for (iid, qty) in loot {
                                    *newly_produced.entry(iid).or_default() += qty;
                                }
                                made_progress = true;
                                break 'slayer_try;
                            }
                        }
                    }
                }
            } else if sid != SLAYER {
                // Hitpoints & Prayer XP come from combat damage on ANY non-excluded combat stance
                // (Attack/Strength/Defence/Ranged/Magic), strictly honoring `excluded_skills`!
                let mut chosen_style = supply_style;
                let mut raw_opts = if matches!(sid.as_str(), PRAYER | "MelvorBase:Hitpoints") {
                    let mut v = if !supply_style.is_empty() {
                        upgrades::combat_training_options(catalog, &ledger.profile, supply_style)
                    } else {
                        Vec::new()
                    };
                    if v.is_empty() {
                        for &cand_style in &general_styles {
                            if cand_style == supply_style {
                                continue;
                            }
                            v = upgrades::combat_training_options(
                                catalog,
                                &ledger.profile,
                                cand_style,
                            );
                            if !v.is_empty() {
                                chosen_style = cand_style;
                                break;
                            }
                        }
                    }
                    v
                } else {
                    upgrades::combat_training_options(catalog, &ledger.profile, sid.as_str())
                };
                raw_opts.retain(|opt| {
                    opt.loadout.attack_stance.as_deref().is_none_or(|st| {
                        !super::matrix::stance_trains_excluded_skill(catalog, excluded_skills, st)
                    })
                });
                let dry_cfg = CombatSimConfig {
                    cancel_token: Some(token.clone()),
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    stop_on_death: true,
                    max_duration_hours: 0.25,
                    time_weather: Some(ledger.profile.time_weather.clone()),
                    populate_bracket_cache: false,
                    collect_stat_provenance: false,
                    ..CombatSimConfig::default()
                };
                let mut ranked_opts: Vec<(CombatTarget, SkillLoadout, String, f64)> = Vec::new();
                for mut opt in raw_opts {
                    if sid == MAGIC || chosen_style == MAGIC {
                        // Prefer the spell whose runes `ensure_combat_style_supplies` already stocked!
                        if let Some(ref sp_id) = base_lo.magic_spell {
                            opt.loadout.magic_spell = Some(sp_id.clone());
                            opt.loadout.rune_depletion_mode =
                                mi2_data::profile::DepletionMode::Deplete;
                        } else if let Some((spell_id, _)) = super::matrix::pick_best_unlocked_spell(
                            catalog,
                            &ledger.profile,
                            &opt.loadout,
                        ) {
                            opt.loadout.magic_spell = Some(spell_id);
                            opt.loadout.rune_depletion_mode =
                                mi2_data::profile::DepletionMode::Deplete;
                        }
                    }
                    if want_prayer {
                        super::matrix::equip_efficient_unlocked_prayers(
                            catalog,
                            &ledger.profile,
                            &mut opt.loadout,
                        );
                    }
                    let mut lo = sanitize_loadout_for_ledger(
                        catalog,
                        &ledger.profile,
                        COMBAT,
                        excluded_skills,
                        Some(&opt.loadout),
                    );
                    if !super::matrix::ensure_legal_combat_stance(
                        catalog,
                        excluded_skills,
                        chosen_style,
                        &mut lo,
                    ) {
                        continue;
                    }
                    let dry = simulate_combat_trial_with_config(
                        catalog,
                        &ledger.profile,
                        &lo,
                        &opt.target,
                        CombatStopCondition::DurationHours(0.15),
                        None,
                        &dry_cfg,
                        rng,
                    );
                    if dry.deaths > 0
                        || dry.lethal_oneshot_warning
                        || dry.elapsed_hours <= 1e-9
                        || super::matrix::xp_map_trains_excluded(
                            catalog,
                            excluded_skills,
                            &dry.xp_gained,
                        )
                    {
                        continue;
                    }
                    let xp_h = dry.xp_gained.get(&sid).copied().unwrap_or(0.0) / dry.elapsed_hours;
                    if xp_h > 0.0 {
                        let lbl = if want_prayer && !lo.prayers.is_empty() {
                            format!("{} · Active Prayer", opt.label)
                        } else {
                            opt.label
                        };
                        ranked_opts.push((opt.target, lo, lbl, xp_h));
                    }
                }
                ranked_opts.sort_by(|a, b| b.3.total_cmp(&a.3));
                // Include top high-XP options AND safest lower-damage options so high-food-burn
                // late-game enemies never block Strength/Melee from finishing cleanly to 99!
                'combat_try: for (target, lo, label, _) in ranked_opts.into_iter().take(16) {
                    for dur_cap in [20.0, 5.0, 1.0] {
                        let run_cfg = CombatSimConfig {
                            cancel_token: Some(token.clone()),
                            progression_mode: ProgressionMode::Dynamic,
                            stop_on_death: true,
                            max_duration_hours: dur_cap,
                            time_weather: Some(ledger.profile.time_weather.clone()),
                            populate_bracket_cache: false,
                            collect_stat_provenance: false,
                            ..CombatSimConfig::default()
                        };
                        let out = simulate_combat_trial_with_config(
                            catalog,
                            &ledger.profile,
                            &lo,
                            &target,
                            CombatStopCondition::TargetLevel {
                                skill_id: sid.clone(),
                                target_level: next_milestone,
                            },
                            None,
                            &run_cfg,
                            rng,
                        );
                        if out.deaths == 0
                            && !out.lethal_oneshot_warning
                            && !super::matrix::xp_map_trains_excluded(
                                catalog,
                                excluded_skills,
                                &out.xp_gained,
                            )
                            && out.elapsed_hours > 1e-9
                            && out.xp_gained.get(&sid).copied().unwrap_or(0.0) > 0.0
                        {
                            let mut inputs: BTreeMap<String, u64> = BTreeMap::new();
                            for (k, &v) in out
                                .food_consumed_by_item
                                .iter()
                                .chain(&out.ammo_consumed_by_item)
                                .chain(&out.runes_consumed)
                                .chain(&out.consumables_consumed)
                            {
                                if v > 0 {
                                    *inputs.entry(k.clone()).or_default() += v;
                                }
                            }
                            let mut currencies_spent: BTreeMap<String, u64> = BTreeMap::new();
                            if out.prayer_points_consumed > 0 {
                                currencies_spent
                                    .insert(PRAYER_POINTS.into(), out.prayer_points_consumed);
                            }
                            let loot = out.items_looted.clone();
                            let step = TimedStep {
                                activity_id: format!("combat:{sid}:{iter}"),
                                skill_id: COMBAT.into(),
                                label: label.clone(),
                                active_hours: out.elapsed_hours,
                                actions: out.kills,
                                inputs,
                                outputs: out.items_looted,
                                currencies_spent,
                                currencies_gained: out.currency_looted,
                                xp_by_skill: out.xp_gained,
                                complete: true,
                                ..Default::default()
                            };
                            if ledger
                                .apply_verified_combat(catalog, &target, step)
                                .unwrap_or(false)
                            {
                                if let Some(last) = ledger.steps.last() {
                                    debit_newly_produced(newly_produced, &last.step.inputs);
                                }
                                for (iid, qty) in loot {
                                    *newly_produced.entry(iid).or_default() += qty;
                                }
                                made_progress = true;
                                break 'combat_try;
                            }
                        }
                    }
                }
            }

            if made_progress {
                let phase_passives = passive_lane.advance_window(
                    catalog,
                    ledger,
                    phase_start_h,
                    ledger.elapsed_hours,
                    rng,
                    token,
                );
                for d in &phase_passives {
                    debit_newly_produced(newly_produced, &d.supplies_needed);
                    for (iid, &qty) in &d.expected_outputs {
                        if qty > 0 {
                            *newly_produced.entry(iid.clone()).or_default() += qty;
                        }
                    }
                }
                passive_summary.extend(phase_passives.clone());
                let lvl_after = ledger.profile.skill_level(&sid);
                let mut skills_advanced = BTreeMap::new();
                if lvl_after > lvl_before {
                    skills_advanced.insert(sid.clone(), (lvl_before, lvl_after));
                }
                let mut target_checkpoints = BTreeMap::new();
                if lvl_after > lvl_before {
                    target_checkpoints.insert(sid.clone(), lvl_after);
                }
                let skill_name = catalog
                    .skills
                    .get(&sid)
                    .map_or(sid.as_str(), |s| s.display_name.as_str());
                macro_phases.push(GuidePhase {
                    id: format!("phase-{}", macro_phases.len()),
                    title: format!("{skill_name} Combat ({lvl_before} → {lvl_after})"),
                    summary: format!("{:.1}h combat", ledger.elapsed_hours - phase_start_h),
                    kind: "Combat".into(),
                    start_hours: phase_start_h,
                    finish_hours: ledger.elapsed_hours,
                    duration_hours: (ledger.elapsed_hours - phase_start_h).max(0.0),
                    active_step_start: phase_start_step,
                    active_step_end: ledger.steps.len(),
                    skills_advanced,
                    target_checkpoints,
                    synergies: vec![],
                    unlocks_gained: vec![],
                    passive_directives: phase_passives,
                });
            } else {
                emit_support_phase_if_needed(
                    macro_phases,
                    ledger,
                    phase_start_step,
                    phase_start_h,
                    format!("Prepare Combat Supplies ({sid})"),
                );
                break;
            }
        }
    }

    // ---- Phase C: Passive Skills (Farming & Ranching) ----
    if !passive_skills.is_empty() {
        let mut stale_chunks = 0usize;
        let mut failed_passive_supplies: BTreeSet<String> = BTreeSet::new();
        let mut gp_fund_failed = false;
        for chunk in 0..450usize {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let max_rem_xp = passive_skills
                .iter()
                .map(|(sid, tgt)| {
                    let cur_xp = ledger.profile.skills.get(sid).map_or(0.0, |s| {
                        s.xp.max(crate::skills::standard_xp_for_level(s.level))
                    });
                    (crate::skills::standard_xp_for_level(*tgt) - cur_xp).max(0.0)
                })
                .fold(0.0_f64, f64::max);
            if max_rem_xp <= 1e-6 {
                break;
            }
            let chunk_start_step = ledger.steps.len();
            let chunk_start_h = ledger.elapsed_hours;
            let chunk_h = if max_rem_xp > 1_000_000.0 {
                240.0
            } else if max_rem_xp > 250_000.0 {
                72.0
            } else {
                24.0
            };
            // Proactively replenish supplies for EACH unfinished passive lane independently
            // (so Farming seeds never crowd out Ranching feed/animals!), and ensure GP solvency
            // for Ranching auto-buy / Farming automation fees!
            for lane in [
                super::matrix::PassiveLane::Farming,
                super::matrix::PassiveLane::Ranching,
            ] {
                let shortfall = passive_lane.required_replenishments_for_lane(
                    catalog,
                    &ledger.profile,
                    lane,
                    chunk_h,
                    token,
                );
                for (i, (supply_id, missing_qty)) in shortfall.into_iter().take(8).enumerate() {
                    if missing_qty == 0
                        || token.is_cancelled()
                        || failed_passive_supplies.contains(&supply_id)
                    {
                        continue;
                    }
                    let mut req = ChainRequest::new(
                        ledger.profile.clone(),
                        ChainTarget::Item {
                            item_id: supply_id.clone(),
                        },
                    );
                    req.objective = ObjectiveMetric::FastestTime;
                    req.denominator = RateDenominator::WallClockMax;
                    req.use_bank_for_submaterials = use_bank;
                    req.fund_gp = true;
                    req.mode = CalcMode::TargetQuantity(missing_qty);
                    req.progression_mode = Some(ProgressionMode::Dynamic);
                    match try_apply_cached_chain_tx(
                        ledger,
                        opt_plans,
                        catalog,
                        &req,
                        Some(runner.cache()),
                        seed.wrapping_add((chunk * 31 + i * 7 + 99) as u64),
                        token,
                    ) {
                        Some(exec) if exec.output_quantity > 0 => {
                            *newly_produced.entry(supply_id).or_default() += exec.output_quantity;
                        }
                        _ => {
                            // If a Ranching feed crop (e.g., Pumpkin/SnapeGrass for Cow, Apple
                            // for Sheep) cannot be sourced via active chain, grow it honestly
                            // in Farming so Ranching trains high-XP animals instead of falling
                            // back to Lv 5 Chicken for 60,000+ hours!
                            let farmed = grow_farming_item_honestly(
                                runner,
                                plans,
                                excluded_skills,
                                use_bank,
                                ledger,
                                &mut passive_lane.ranching,
                                newly_produced,
                                passive_summary,
                                &supply_id,
                                missing_qty.min(2_500),
                                seed.wrapping_add((chunk * 37 + i * 11 + 101) as u64),
                                rng,
                                token,
                            );
                            if !farmed {
                                failed_passive_supplies.insert(supply_id);
                            }
                        }
                    }
                }
            }
            // Ensure GP is funded for Ranching auto-buy / Farming automation costs.
            let cur_gp = ledger.profile.owned_pool.currency(GOLD).max(0) as u64;
            if cur_gp < 100_000 && !gp_fund_failed && !token.is_cancelled() {
                let mut gp_req = ChainRequest::new(
                    ledger.profile.clone(),
                    ChainTarget::Currency {
                        currency_id: GOLD.into(),
                    },
                );
                gp_req.objective = ObjectiveMetric::FastestTime;
                gp_req.denominator = RateDenominator::WallClockMax;
                gp_req.use_bank_for_submaterials = use_bank;
                gp_req.fund_gp = true;
                gp_req.mode = CalcMode::TargetQuantity(500_000);
                gp_req.progression_mode = Some(ProgressionMode::Dynamic);
                if try_apply_cached_chain_tx(
                    ledger,
                    opt_plans,
                    catalog,
                    &gp_req,
                    Some(runner.cache()),
                    seed.wrapping_add((chunk * 43 + 17) as u64),
                    token,
                )
                .is_none()
                {
                    gp_fund_failed = true;
                }
            }

            let start_h = ledger.elapsed_hours;
            let levels_before: BTreeMap<String, u32> = passive_skills
                .iter()
                .map(|(sid, _)| (sid.clone(), ledger.profile.skill_level(sid)))
                .collect();
            let dirs =
                passive_lane.finish_passive_chunk(catalog, ledger, start_h, chunk_h, rng, token);
            let gained_xp: f64 = dirs.iter().map(|d| d.expected_xp).sum();
            let max_wall = dirs
                .iter()
                .map(|d| d.duration_hours)
                .fold(0.0_f64, f64::max);
            if gained_xp <= 0.0 && max_wall <= 1e-6 {
                emit_support_phase_if_needed(
                    macro_phases,
                    ledger,
                    chunk_start_step,
                    chunk_start_h,
                    "Prepare Passive Supplies",
                );
                stale_chunks += 1;
                if stale_chunks >= 2 {
                    break;
                }
                continue;
            }
            stale_chunks = 0;
            for d in &dirs {
                debit_newly_produced(newly_produced, &d.supplies_needed);
                for (iid, &qty) in &d.expected_outputs {
                    if qty > 0 {
                        *newly_produced.entry(iid.clone()).or_default() += qty;
                    }
                }
            }
            passive_summary.extend(dirs.clone());
            let adv_h = max_wall.max(chunk_h);
            ledger.elapsed_hours += adv_h;
            let mut skills_advanced = BTreeMap::new();
            let mut target_checkpoints = BTreeMap::new();
            for (sid, &before_lvl) in &levels_before {
                let after_lvl = ledger.profile.skill_level(sid);
                if after_lvl > before_lvl {
                    skills_advanced.insert(sid.clone(), (before_lvl, after_lvl));
                    target_checkpoints.insert(sid.clone(), after_lvl);
                }
            }
            if !skills_advanced.is_empty() {
                failed_passive_supplies.clear();
                gp_fund_failed = false;
            }
            if ledger.steps.len() > chunk_start_step || !skills_advanced.is_empty() || chunk == 0 {
                macro_phases.push(GuidePhase {
                    id: format!("phase-{}", macro_phases.len()),
                    title: "Passive Growth (Farming & Ranching)".into(),
                    summary: format!("{adv_h:.1}h passive growth"),
                    kind: "PassiveSupport".into(),
                    start_hours: chunk_start_h,
                    finish_hours: ledger.elapsed_hours,
                    duration_hours: (ledger.elapsed_hours - chunk_start_h).max(0.0),
                    active_step_start: chunk_start_step,
                    active_step_end: ledger.steps.len(),
                    skills_advanced,
                    target_checkpoints,
                    synergies: vec![],
                    unlocks_gained: vec![],
                    passive_directives: dirs,
                });
            }
        }
    }

    // ---- Phase D: Post-Passive Herblore (now with Lv 99 Farming herbs + Combat seeds/bones!) ----
    if !post_passive_skills.is_empty() {
        let prep_start_step = ledger.steps.len();
        let prep_start_h = ledger.elapsed_hours;
        // Ensure Thieving/Combat have stocked food & GP persisted onto `skill_loadouts` so
        // nested `apply_cached_chain` calls (Craftsman -> EmptyVial, Herbalist -> Seeds, Combat
        // drops) always equip fresh stocked food and never die!
        for (si, supp_skill) in [THIEVING, COMBAT].into_iter().enumerate() {
            let mut slo = sanitize_loadout_for_ledger(
                catalog,
                &ledger.profile,
                supp_skill,
                excluded_skills,
                None,
            );
            ensure_stocked_food(
                runner,
                plans,
                excluded_skills,
                use_bank,
                ledger,
                newly_produced,
                supp_skill,
                &mut slo,
                1_200,
                seed.wrapping_add(909 + si as u64 * 17),
                token,
            );
            ledger.profile.skill_loadouts.insert(supp_skill.into(), slo);
        }
        if (ledger.profile.owned_pool.currency(GOLD).max(0) as u64) < 500_000
            && !token.is_cancelled()
        {
            let mut gp_req = ChainRequest::new(
                ledger.profile.clone(),
                ChainTarget::Currency {
                    currency_id: GOLD.into(),
                },
            );
            gp_req.objective = ObjectiveMetric::FastestTime;
            gp_req.denominator = RateDenominator::WallClockMax;
            gp_req.use_bank_for_submaterials = use_bank;
            gp_req.fund_gp = true;
            gp_req.mode = CalcMode::TargetQuantity(1_000_000);
            gp_req.progression_mode = Some(ProgressionMode::Dynamic);
            let _ = try_apply_cached_chain_tx(
                ledger,
                opt_plans,
                catalog,
                &gp_req,
                Some(runner.cache()),
                seed.wrapping_add(919),
                token,
            );
        }
        emit_support_phase_if_needed(
            macro_phases,
            ledger,
            prep_start_step,
            prep_start_h,
            "Prepare Supplies for Herblore",
        );
        finish_active_list(
            post_passive_skills,
            ledger,
            passive_lane,
            newly_produced,
            macro_phases,
            passive_summary,
            rng,
        )?;
    }

    // ---- Phase E: Mastery Guild Rank Completion (leveraging Lv 99 stats + incidental progress!) ----
    if !mastery_targets.is_empty() && !token.is_cancelled() {
        // Order Masteries: non-combat active -> combat -> passive so gathering/artisan
        // masteries feed combat & passive supplies naturally.
        let mut ordered_masteries: Vec<(String, String)> = mastery_targets
            .iter()
            .filter(|(sid, rid)| {
                !ledger.profile.has_mastery_guild_rank(sid, rid)
                    && !upgrades::excludes_training(catalog, excluded_skills, sid)
            })
            .map(|(sid, rid)| (sid.clone(), rid.clone()))
            .collect();
        ordered_masteries.sort_by_key(|(sid, _)| {
            let bucket = if matches!(sid.as_str(), "MelvorBase:Farming" | "MelvorBase:Ranching") {
                2u8
            } else if catalog.skills.get(sid).is_some_and(|s| s.is_combat) {
                1u8
            } else {
                0u8
            };
            (bucket, sid.clone())
        });

        // Only stock food for Phase E if a pending Mastery Guild skill actually involves Combat,
        // Thieving, Agility, or Herblore/Hunting/Ranching (which can fight/thieve for tasks or
        // sub-materials), and wrap any prep steps in a tracked `GuidePhase` (zero orphaned steps!).
        let needs_food_prep = ordered_masteries.iter().any(|(sid, _)| {
            catalog.skills.get(sid).is_some_and(|s| s.is_combat)
                || matches!(
                    sid.as_str(),
                    THIEVING
                        | AGILITY
                        | "MelvorBase:Herblore"
                        | "MelvorBase:Hunting"
                        | "MelvorBase:Ranching"
                        | "MelvorBase:Beastcrafting"
                )
        });
        if needs_food_prep {
            let prep_start_step = ledger.steps.len();
            let prep_start_h = ledger.elapsed_hours;
            for (si, supp_skill) in [THIEVING, COMBAT].into_iter().enumerate() {
                if upgrades::excludes_training(catalog, excluded_skills, supp_skill) {
                    continue;
                }
                let mut slo = sanitize_loadout_for_ledger(
                    catalog,
                    &ledger.profile,
                    supp_skill,
                    excluded_skills,
                    None,
                );
                let cur_food = slo.food.as_ref().map_or(0, |f| {
                    ledger
                        .profile
                        .owned_pool
                        .bank_quantity(&f.item_id)
                        .max(ledger.profile.owned_pool.consumable_quantity(&f.item_id))
                });
                if cur_food < 300 {
                    ensure_stocked_food(
                        runner,
                        plans,
                        excluded_skills,
                        use_bank,
                        ledger,
                        newly_produced,
                        supp_skill,
                        &mut slo,
                        1_200,
                        seed.wrapping_add(1_103 + si as u64 * 23),
                        token,
                    );
                    if slo.food.is_some() {
                        ledger.profile.skill_loadouts.insert(supp_skill.into(), slo);
                    }
                }
            }
            if ledger.steps.len() > prep_start_step {
                let dur_h = (ledger.elapsed_hours - prep_start_h).max(0.0);
                let phase_passives = passive_lane.advance_window(
                    catalog,
                    ledger,
                    prep_start_h,
                    ledger.elapsed_hours,
                    rng,
                    token,
                );
                for d in &phase_passives {
                    for (iid, &qty) in &d.expected_outputs {
                        if qty > 0 {
                            *newly_produced.entry(iid.clone()).or_default() += qty;
                        }
                    }
                }
                passive_summary.extend(phase_passives.clone());
                macro_phases.push(GuidePhase {
                    id: format!("phase-{}", macro_phases.len()),
                    title: "Stock Food for Mastery Guilds".into(),
                    summary: format!(
                        "{dur_h:.1}h · {} step{}",
                        ledger.steps.len() - prep_start_step,
                        if ledger.steps.len() - prep_start_step == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ),
                    kind: "PassiveSupport".into(),
                    start_hours: prep_start_h,
                    finish_hours: ledger.elapsed_hours,
                    duration_hours: dur_h,
                    active_step_start: prep_start_step,
                    active_step_end: ledger.steps.len(),
                    skills_advanced: BTreeMap::new(),
                    target_checkpoints: BTreeMap::new(),
                    synergies: vec![],
                    unlocks_gained: vec![],
                    passive_directives: phase_passives,
                });
            }
        }

        for (sid, target_rank_id) in ordered_masteries {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            if ledger.profile.has_mastery_guild_rank(&sid, &target_rank_id)
                || upgrades::excludes_training(catalog, excluded_skills, &sid)
            {
                continue;
            }
            let Some(target_rank) = catalog.mastery_guild_ranks.get(&target_rank_id) else {
                continue;
            };
            let phase_start_step = ledger.steps.len();
            let phase_start_h = ledger.elapsed_hours;
            let ranks_before: BTreeSet<String> = ledger
                .profile
                .mastery_guild_ranks
                .get(&sid)
                .cloned()
                .unwrap_or_default();
            let lvls_before: BTreeMap<String, u32> = catalog
                .skills
                .keys()
                .map(|k| (k.clone(), ledger.profile.skill_level(k)))
                .collect();

            match crate::planner::run_mastery_on_ledger(
                runner,
                step0_profile,
                ledger,
                &sid,
                &target_rank_id,
                excluded_skills,
                token,
            ) {
                Ok(updated) => {
                    *ledger = updated;
                }
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => {
                    // If the target rank itself couldn't be completed (e.g. a manual RNG task
                    // blocks 100%), step honestly through intermediate unowned ranks up to it!
                    let mut intermediate: Vec<(&String, f64)> = catalog
                        .mastery_guild_ranks
                        .values()
                        .filter(|r| {
                            r.skill_id.as_deref() == Some(sid.as_str())
                                && r.point_percent_required <= target_rank.point_percent_required
                                && !ledger.profile.has_mastery_guild_rank(&sid, &r.id)
                        })
                        .map(|r| (&r.id, r.point_percent_required))
                        .collect();
                    intermediate.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(b.0)));
                    for (rank_id, _) in intermediate {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        if ledger.profile.has_mastery_guild_rank(&sid, rank_id) {
                            continue;
                        }
                        match crate::planner::run_mastery_on_ledger(
                            runner,
                            step0_profile,
                            ledger,
                            &sid,
                            rank_id,
                            excluded_skills,
                            token,
                        ) {
                            Ok(updated) => *ledger = updated,
                            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                            Err(_) => break,
                        }
                    }
                }
            }

            let ranks_after: BTreeSet<String> = ledger
                .profile
                .mastery_guild_ranks
                .get(&sid)
                .cloned()
                .unwrap_or_default();
            let newly_unlocked: Vec<String> =
                ranks_after.difference(&ranks_before).cloned().collect();
            if ledger.steps.len() > phase_start_step || !newly_unlocked.is_empty() {
                // Record consumed & newly produced items from Mastery steps so downstream phases see them.
                sync_newly_produced_steps(&ledger.steps, phase_start_step, newly_produced);
                let phase_passives = passive_lane.advance_window(
                    catalog,
                    ledger,
                    phase_start_h,
                    ledger.elapsed_hours,
                    rng,
                    token,
                );
                for d in &phase_passives {
                    debit_newly_produced(newly_produced, &d.supplies_needed);
                    for (iid, &qty) in &d.expected_outputs {
                        if qty > 0 {
                            *newly_produced.entry(iid.clone()).or_default() += qty;
                        }
                    }
                }
                passive_summary.extend(phase_passives.clone());

                let skill_name = catalog
                    .skills
                    .get(&sid)
                    .map_or(sid.as_str(), |s| s.display_name.as_str());
                let dur_h = (ledger.elapsed_hours - phase_start_h).max(0.0);
                let mut unlocks_gained: Vec<UnlockMilestone> = Vec::new();
                let mut highest_label = target_rank.display_name.clone();
                let mut highest_pct = -1.0_f64;
                for rid in &newly_unlocked {
                    if let Some(r) = catalog.mastery_guild_ranks.get(rid) {
                        if r.point_percent_required >= highest_pct {
                            highest_pct = r.point_percent_required;
                            highest_label = r.display_name.clone();
                        }
                        unlocks_gained.push(UnlockMilestone {
                            id: format!("guild:{rid}"),
                            kind: "MasteryGuild".into(),
                            label: format!("{skill_name} · {}", r.display_name),
                            affected_skills: vec![sid.clone()],
                            setup_hours: dur_h,
                            saved_hours: 0.0,
                            net_hours: 0.0,
                            prereq_levels: BTreeMap::new(),
                            check_items: vec![],
                        });
                    }
                }
                let mut skills_advanced = BTreeMap::new();
                for (k, before_lvl) in lvls_before {
                    let after_lvl = ledger.profile.skill_level(&k);
                    if after_lvl > before_lvl {
                        skills_advanced.insert(k, (before_lvl, after_lvl));
                    }
                }
                macro_phases.push(GuidePhase {
                    id: format!("phase-{}", macro_phases.len()),
                    title: format!("{skill_name} Mastery · {highest_label}"),
                    summary: format!(
                        "{dur_h:.1}h · {} step{}",
                        ledger.steps.len() - phase_start_step,
                        if ledger.steps.len() - phase_start_step == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ),
                    kind: "Mastery".into(),
                    start_hours: phase_start_h,
                    finish_hours: ledger.elapsed_hours,
                    duration_hours: dur_h,
                    active_step_start: phase_start_step,
                    active_step_end: ledger.steps.len(),
                    skills_advanced,
                    target_checkpoints: BTreeMap::new(),
                    synergies: vec![],
                    unlocks_gained,
                    passive_directives: phase_passives,
                });
            }
        }
    }

    Ok(())
}

/// Ensure `macro_phases` partitions `0..steps.len()` contiguously with zero orphaned
/// or overlapping step indices.
fn normalize_contiguous_phases(steps: &[PlanStep], phases: Vec<GuidePhase>) -> Vec<GuidePhase> {
    let total = steps.len();
    let mut out: Vec<GuidePhase> = Vec::with_capacity(phases.len() + 2);
    let mut cursor = 0usize;
    let make_gap = |lo: usize, hi: usize, idx: usize| -> GuidePhase {
        let start_h = steps.get(lo).map_or(0.0, |s| s.start_hours);
        let finish_h = steps
            .get(hi.saturating_sub(1))
            .map_or(start_h, |s| s.finish_hours);
        let dur_h = (finish_h - start_h).max(0.0);
        let count = hi - lo;
        GuidePhase {
            id: format!("phase-{idx}"),
            title: "Preparation & Support".into(),
            summary: format!(
                "{dur_h:.1}h · {count} step{}",
                if count == 1 { "" } else { "s" }
            ),
            kind: "PassiveSupport".into(),
            start_hours: start_h,
            finish_hours: finish_h,
            duration_hours: dur_h,
            active_step_start: lo,
            active_step_end: hi,
            skills_advanced: BTreeMap::new(),
            target_checkpoints: BTreeMap::new(),
            synergies: vec![],
            unlocks_gained: vec![],
            passive_directives: vec![],
        }
    };
    for mut ph in phases {
        let start = ph.active_step_start.min(total);
        let end = ph.active_step_end.clamp(start, total);
        if start > cursor {
            out.push(make_gap(cursor, start, out.len()));
            cursor = start;
        }
        let clamped_start = start.max(cursor);
        let clamped_end = end.max(clamped_start);
        ph.active_step_start = clamped_start;
        ph.active_step_end = clamped_end;
        cursor = clamped_end;
        out.push(ph);
    }
    if cursor < total {
        out.push(make_gap(cursor, total, out.len()));
    }
    out
}

fn compact_macro_phases(catalog: &GameCatalog, phases: Vec<GuidePhase>) -> Vec<GuidePhase> {
    let mut out: Vec<GuidePhase> = Vec::new();
    for ph in phases {
        let can_merge = out.last().is_some_and(|prev| {
            prev.kind == ph.kind
                && prev.kind != "Unlock"
                && prev.kind != "Mastery"
                && prev.active_step_end == ph.active_step_start
                && !prev.skills_advanced.is_empty()
                && prev.skills_advanced.keys().next() == ph.skills_advanced.keys().next()
                && (prev.duration_hours + ph.duration_hours) <= 250.0
        });
        if can_merge {
            let prev = out.last_mut().unwrap();
            prev.finish_hours = ph.finish_hours;
            prev.duration_hours = (prev.finish_hours - prev.start_hours).max(0.0);
            prev.active_step_end = ph.active_step_end;
            for (sid, (lo, hi)) in ph.skills_advanced {
                prev.skills_advanced
                    .entry(sid)
                    .and_modify(|e| {
                        e.0 = e.0.min(lo);
                        e.1 = e.1.max(hi);
                    })
                    .or_insert((lo, hi));
            }
            for (sid, lvl) in ph.target_checkpoints {
                let e = prev.target_checkpoints.entry(sid).or_default();
                *e = (*e).max(lvl);
            }
            for s in ph.synergies {
                if !prev.synergies.contains(&s) {
                    prev.synergies.push(s);
                }
            }
            prev.passive_directives.extend(ph.passive_directives);
            if let Some((sid, (lo, hi))) = prev.skills_advanced.iter().next() {
                let skill_name = catalog
                    .skills
                    .get(sid)
                    .map_or(sid.as_str(), |s| s.display_name.as_str());
                prev.title = format!("{skill_name} {lo} → {hi}");
                prev.summary = format!(
                    "{:.1}h · {} steps",
                    prev.duration_hours,
                    prev.active_step_end - prev.active_step_start
                );
            }
        } else {
            out.push(ph);
        }
    }
    for (i, ph) in out.iter_mut().enumerate() {
        ph.id = format!("phase-{i}");
        ph.passive_directives =
            aggregate_passive_summary(std::mem::take(&mut ph.passive_directives));
    }
    out
}

fn aggregate_passive_summary(items: Vec<PassiveDirective>) -> Vec<PassiveDirective> {
    let mut merged: BTreeMap<(String, String), PassiveDirective> = BTreeMap::new();
    for d in items {
        let key = (d.lane.clone(), d.label.clone());
        merged
            .entry(key)
            .and_modify(|e| {
                e.duration_hours += d.duration_hours;
                e.expected_xp += d.expected_xp;
                e.slots = e.slots.max(d.slots);
                for (k, v) in &d.supplies_needed {
                    *e.supplies_needed.entry(k.clone()).or_default() += *v;
                }
                for (k, v) in &d.expected_outputs {
                    *e.expected_outputs.entry(k.clone()).or_default() += *v;
                }
            })
            .or_insert(d);
    }
    merged.into_values().collect()
}

/// Run Monte Carlo validation across `num_trials` independent seeds and return the
/// certified `GuideStrategy` + combat block setups.
#[allow(clippy::too_many_arguments)]
pub fn validate_campaign<FP>(
    runner: &SimRunner,
    starting_profile: &PlayerProfile,
    campaign: &CampaignState,
    excluded_skills: &BTreeSet<String>,
    mastery_targets: &BTreeMap<String, String>,
    label: String,
    deep: bool,
    started: Instant,
    token: &SimJobToken,
    on_progress: &mut FP,
) -> Result<(GuideStrategy, Vec<combat::CombatBlockCandidate>), SimError>
where
    FP: FnMut(GuideProgressEvent),
{
    let num_trials = if !deep {
        1
    } else if mastery_targets.len() >= 10 {
        2
    } else if campaign.matrix.target_levels.len() <= 4 && mastery_targets.len() <= 4 {
        16
    } else if campaign.matrix.target_levels.len() >= 15 || mastery_targets.len() >= 5 {
        4
    } else {
        8
    };

    on_progress(GuideProgressEvent {
        stage: "Validating guide with Monte Carlo replays".into(),
        stage_index: 4,
        stage_total: 4,
        fraction: 0.72,
        detail: format!("Running {num_trials} independent two-lane Ledger trials for {label}"),
        elapsed_ms: started.elapsed().as_millis() as u64,
    });

    let results: Vec<Result<TrialOutput, SimError>> = (0..num_trials)
        .into_par_iter()
        .map(|i| {
            run_campaign_trial(
                runner,
                starting_profile,
                campaign,
                excluded_skills,
                mastery_targets,
                VALIDATE_SEED.wrapping_add(i as u64 * 997),
                i == 0,
                token,
            )
        })
        .collect();

    let mut trials = Vec::with_capacity(num_trials);
    for res in results {
        match res {
            Ok(t) => trials.push(t),
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(_) => {}
        }
    }
    if trials.is_empty() {
        return Err(SimError::InvalidTarget(
            "Validation failed to complete any valid rollout".into(),
        ));
    }

    trials.sort_by(|a, b| a.total_hours.total_cmp(&b.total_hours));
    let completed = trials.iter().filter(|t| t.completed).count();
    let n = trials.len();

    let mut combat_setups = Vec::new();
    for t in &mut trials {
        if !t.combat_setups.is_empty() {
            combat_setups = std::mem::take(&mut t.combat_setups);
            break;
        }
    }

    // Prefer completed trials for summary statistics (`mean_hours`, `p10`, `p90`) and
    // representative median timeline whenever any trial completed!
    let completed_indices: Vec<usize> = trials
        .iter()
        .enumerate()
        .filter(|(_, t)| t.completed)
        .map(|(i, _)| i)
        .collect();
    let (mean_hours, p10, p90, pick_idx) = if !completed_indices.is_empty() {
        let c = completed_indices.len();
        let mean = completed_indices
            .iter()
            .map(|&i| trials[i].total_hours)
            .sum::<f64>()
            / c as f64;
        let p10_idx = completed_indices[(c as f64 * 0.10).floor() as usize];
        let p90_idx = completed_indices[((c as f64 * 0.90).floor() as usize).min(c - 1)];
        let med_idx = completed_indices[c / 2];
        (
            mean,
            trials[p10_idx].total_hours,
            trials[p90_idx].total_hours,
            med_idx,
        )
    } else {
        let mean = trials.iter().map(|t| t.total_hours).sum::<f64>() / n as f64;
        let p10_val = trials[(n as f64 * 0.10).floor() as usize].total_hours;
        let p90_val = trials[((n as f64 * 0.90).floor() as usize).min(n - 1)].total_hours;
        (mean, p10_val, p90_val, n / 2)
    };
    let median = trials.swap_remove(pick_idx);

    let unlock_summary: Vec<UnlockMilestone> =
        campaign.unlocks.iter().map(|u| u.to_milestone()).collect();

    let phases: Vec<Phase> = median
        .macro_phases
        .iter()
        .map(|p| Phase {
            kind: match p.kind.as_str() {
                "Unlock" => "Upgrade",
                "PassiveSupport" => "Prepare",
                "Mastery" => "Milestone",
                _ => "Execute",
            },
            label: p.title.clone(),
            start: p.active_step_start,
            end: p.active_step_end,
        })
        .collect();

    let first_timed_idx = median
        .steps
        .iter()
        .position(|s| s.step.active_hours > 0.0)
        .unwrap_or(0);
    let what_to_do_next = median.steps.get(first_timed_idx).map(|first| {
        let phase_id = median
            .macro_phases
            .iter()
            .find(|p| first_timed_idx >= p.active_step_start && first_timed_idx < p.active_step_end)
            .map_or_else(|| "phase-0".into(), |p| p.id.clone());
        let collect_targets: BTreeMap<String, u64> = first
            .step
            .outputs
            .iter()
            .filter(|(id, _)| {
                campaign
                    .lp
                    .consumed_items
                    .get(*id)
                    .copied()
                    .unwrap_or(0.0)
                    > 1.0
            })
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        let collect_required: BTreeMap<String, u64> = first
            .required_outputs
            .iter()
            .filter(|(id, _)| collect_targets.contains_key(*id))
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        NextActionCard {
            phase_id,
            step_index: first_timed_idx,
            active_label: first.step.label.clone(),
            active_skill_id: first.step.skill_id.clone(),
            active_actions: first.step.actions,
            active_hours: first.step.active_hours,
            next_interaction_hours: first.next_interaction_hours,
            collect_targets,
            collect_required,
            passive_directives: median.passive_summary.iter().take(4).cloned().collect(),
            upcoming_unlock: unlock_summary.first().map(|u| u.label.clone()),
            reason: "Optimal next step validated across your selected skills, upgrades, and concurrent passives.".into(),
        }
    });

    let route = Route {
        label: label.clone(),
        hours: mean_hours,
        next_interaction_hours: mean_hours,
        wait_hours: median.wait_hours,
        manual_switches: median.manual_switches,
        check_ins: median.check_ins,
        setup_hours: unlock_summary.iter().map(|u| u.setup_hours).sum(),
        upgrade_count: unlock_summary.len(),
        upgrades: unlock_summary.iter().map(|u| u.label.clone()).collect(),
        phases,
        steps: median.steps,
        crafts: vec![],
        warnings: median.warnings,
        buffers: median.buffers,
        bulk_prep: None,
        completed,
        trials: n,
        p10,
        p90,
        final_levels: median.final_levels,
    };

    let strategy = GuideStrategy {
        label,
        route,
        macro_phases: median.macro_phases,
        what_to_do_next,
        unlock_summary,
        synergy_highlights: median.synergy_highlights,
        passive_summary: median.passive_summary,
        total_hours: mean_hours,
        active_hours: median.active_hours,
        passive_hours: median.passive_hours,
        is_preview: false,
        final_mastery_ranks: median.final_mastery_ranks,
    };

    Ok((strategy, combat_setups))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::profile::{AfkSchedule, ConsumableSlotConfig, DepletionMode};
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        AttackStance, CombatStatsBlock, CurrencyQty, DamageExperienceGain, EquipmentCapability,
        EquipmentSlot, Item, ItemCapabilities, MagicSpell, SpellBook, WeaponCapability, WeaponType,
    };
    use std::sync::Arc;

    #[test]
    fn guide_16_column_synergy_unlocked_rejects_locked_and_unowned_synergy_columns() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "MelvorBase:LostRing".into(),
            Item {
                id: "MelvorBase:LostRing".into(),
                display_name: "Lost Ring".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let unlock_id = "gear|MelvorBase:Woodcutting|MelvorBase:Ring|MelvorBase:LostRing";
        let locked_col = super::super::matrix::ActivityColumn {
            id: "wc_synergy".into(),
            requires_unlock_id: Some(unlock_id.into()),
            ..Default::default()
        };
        let base_col = super::super::matrix::ActivityColumn {
            id: "wc_base".into(),
            requires_unlock_id: None,
            ..Default::default()
        };
        let mut overlay = super::super::lp::LpOverlay::default();
        let mut profile = PlayerProfile::default();

        assert!(column_synergy_unlocked(
            &catalog, &base_col, &overlay, &profile
        ));
        assert!(
            !column_synergy_unlocked(&catalog, &locked_col, &overlay, &profile),
            "Synergy column not in overlay.enabled_unlocks must be rejected"
        );

        // Even if enabled in overlay, reject if the gear item isn't owned on ledger.profile yet!
        overlay.enabled_unlocks.insert(unlock_id.into());
        assert!(
            !column_synergy_unlocked(&catalog, &locked_col, &overlay, &profile),
            "Enabled gear synergy column must still be rejected until owned on profile"
        );

        // Once owned on profile, allow!
        profile.owned_pool.mark_owned("MelvorBase:LostRing");
        assert!(column_synergy_unlocked(
            &catalog,
            &locked_col,
            &overlay,
            &profile
        ));
    }

    #[test]
    fn guide_17_ensure_combat_style_supplies_preserves_existing_ammo_when_refill_fails() {
        let mut catalog = GameCatalog::default();
        catalog.equipment_slots.insert(
            WEAPON_SLOT.into(),
            EquipmentSlot {
                id: WEAPON_SLOT.into(),
                display_name: "Weapon".into(),
                fits_type: "MelvorBase:Weapon".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.equipment_slots.insert(
            AMMO_SLOT.into(),
            EquipmentSlot {
                id: AMMO_SLOT.into(),
                display_name: "Ammo".into(),
                fits_type: "MelvorBase:Ammo".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Rapid".into(),
            AttackStance {
                id: "MelvorBase:Rapid".into(),
                display_name: "Rapid".into(),
                icon: String::new(),
                combat_style: RANGED.into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![DamageExperienceGain {
                    skill_id: RANGED.into(),
                    experience_per_damage: 1.0,
                }],
                bonuses: None,
            },
        );
        catalog.weapon_types.insert(
            "MelvorBase:Bow".into(),
            WeaponType {
                id: "MelvorBase:Bow".into(),
                display_name: "Bow".into(),
                stances: vec!["MelvorBase:Rapid".into()],
            },
        );
        catalog.items.insert(
            "MelvorBase:Shortbow".into(),
            Item {
                id: "MelvorBase:Shortbow".into(),
                display_name: "Shortbow".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 10,
                },
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Weapon".into(),
                        occupies_slots: vec![WEAPON_SLOT.into()],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    weapon: Some(WeaponCapability {
                        weapon_type: "MelvorBase:Bow".into(),
                        damage_type: String::new(),
                        elements: vec![],
                        required_ammo_type: Some("MelvorBase:Arrow".into()),
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.items.insert(
            "MelvorBase:IronArrow".into(),
            Item {
                id: "MelvorBase:IronArrow".into(),
                display_name: "Iron Arrow".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 2,
                },
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Ammo".into(),
                        occupies_slots: vec![AMMO_SLOT.into()],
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
        // Intentionally NO non-bank source for IronArrow so refill fails!
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Shortbow", 1);
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:IronArrow", 80);

        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let token = SimJobToken::new();
        let goal = crate::planner::Goal::Guide {
            targets: BTreeMap::from([(RANGED.into(), 10)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        };
        let plans = Plans::for_job(&goal, &token);
        let excluded = BTreeSet::new();
        let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
        let mut newly_produced = BTreeMap::new();

        // Case 1: lo.ammo starts as None with 80 IronArrows (< min_consumables = 500), refill fails
        let mut lo_empty = SkillLoadout::default();
        lo_empty
            .equipment
            .insert(WEAPON_SLOT.into(), "MelvorBase:Shortbow".into());
        ensure_combat_style_supplies(
            &runner,
            &plans,
            &excluded,
            true,
            &mut ledger,
            &mut newly_produced,
            RANGED,
            &mut lo_empty,
            500,
            1,
            &token,
        );
        assert_eq!(
            lo_empty.ammo.as_ref().map(|a| a.item_id.as_str()),
            Some("MelvorBase:IronArrow"),
            "Existing stocked ammo (< min_consumables) must be equipped when refill fails"
        );
        assert_eq!(
            lo_empty.equipment.get(AMMO_SLOT).map(String::as_str),
            Some("MelvorBase:IronArrow")
        );

        // Case 2: lo.ammo already had IronArrow (< min_consumables = 500), refill fails -> preserved
        let mut lo_existing = SkillLoadout {
            ammo: Some(ConsumableSlotConfig::new(
                "MelvorBase:IronArrow",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        lo_existing
            .equipment
            .insert(WEAPON_SLOT.into(), "MelvorBase:Shortbow".into());
        ensure_combat_style_supplies(
            &runner,
            &plans,
            &excluded,
            true,
            &mut ledger,
            &mut newly_produced,
            RANGED,
            &mut lo_existing,
            500,
            2,
            &token,
        );
        assert_eq!(
            lo_existing.ammo.as_ref().map(|a| a.item_id.as_str()),
            Some("MelvorBase:IronArrow"),
            "Existing lo.ammo must be preserved when refill fails"
        );
    }

    #[test]
    fn raw_requirements_sanitize_loadout_uses_effective_magic_spell_requirements() {
        let mut catalog = GameCatalog::default();
        catalog.spell_books.insert(
            "MelvorBase:LockedBook".into(),
            SpellBook {
                id: "MelvorBase:LockedBook".into(),
                display_name: "Locked".into(),
                icon: String::new(),
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::QuestComplete {
                        quest_id: "MelvorBase:BookQuest".into(),
                    },
                }],
            },
        );
        catalog.magic_spells.insert(
            "MelvorBase:BookSpell".into(),
            MagicSpell {
                id: "MelvorBase:BookSpell".into(),
                display_name: "Book Spell".into(),
                icon: String::new(),
                book: "MelvorBase:LockedBook".into(),
                element: "MelvorBase:Air".into(),
                stats: CombatStatsBlock::default(),
                rune_costs: vec![],
                unlock_requirements: vec![],
                attack_override: None,
            },
        );

        let mut profile = PlayerProfile::default();
        let cand = SkillLoadout {
            magic_spell: Some("MelvorBase:BookSpell".into()),
            ..Default::default()
        };
        let excluded = BTreeSet::new();

        let lo_locked =
            sanitize_loadout_for_ledger(&catalog, &profile, COMBAT, &excluded, Some(&cand));
        assert!(
            lo_locked.magic_spell.is_none(),
            "Spell whose book requirement is unmet must not be equipped"
        );

        profile
            .completed_quests
            .insert("MelvorBase:BookQuest".into());
        let lo_unlocked =
            sanitize_loadout_for_ledger(&catalog, &profile, COMBAT, &excluded, Some(&cand));
        assert_eq!(
            lo_unlocked.magic_spell.as_deref(),
            Some("MelvorBase:BookSpell"),
            "Spell must be equipped once effective_magic_spell_requirements are satisfied"
        );
    }

    #[test]
    fn c4_validate_bury_uses_item_burying_modifiers() {
        use mi2_data::{
            BuryCapability, ComponentModifier, Currency, MasteryGuildBonus,
            MasteryGuildBonusRewards, ModifierBundle, StatKey,
        };

        let mut catalog = GameCatalog::default();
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
        catalog.items.insert(
            "test:Bones".into(),
            Item {
                id: "test:Bones".into(),
                display_name: "Bones".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    bury: Some(BuryCapability {
                        currency_gain: CurrencyQty {
                            currency_id: PRAYER_POINTS.into(),
                            quantity: 20,
                        },
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.mastery_guild_bonuses.insert(
            "test:PrayerBuryBonus".into(),
            MasteryGuildBonus {
                id: "test:PrayerBuryBonus".into(),
                skill_id: Some(PRAYER.into()),
                display_name: "Bury +25%".into(),
                requirements: vec![],
                custom_description: None,
                rewards: MasteryGuildBonusRewards {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ItemBurying".into(),
                                name: "PercentReward".into(),
                            },
                            value: 0.25,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                },
            },
        );

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(PRAYER, 1);
        profile
            .mastery_guild_bonuses
            .insert("test:PrayerBuryBonus".into());
        profile.owned_pool.set_bank_quantity("test:Bones", 4);

        let campaign = CampaignState {
            profile: profile.clone(),
            matrix: super::super::matrix::ActivityMatrix {
                columns: vec![super::super::matrix::ActivityColumn {
                    id: "bury:test:Bones".into(),
                    label: "Bury Bones".into(),
                    action: ColumnAction::Bury {
                        item_id: "test:Bones".into(),
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
            overlay: super::super::lp::LpOverlay::default(),
            lp: super::super::lp::LpSolution::default(),
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };
        let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
        let mut remaining_instants = BTreeMap::from([(0usize, 4u64)]);
        let mut newly_produced = BTreeMap::new();
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
        execute_ready_instants(
            &catalog,
            &campaign,
            &BTreeSet::new(),
            &mut ledger,
            &mut remaining_instants,
            &mut newly_produced,
            &mut rng,
        );
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Bones"), 0);
        assert_eq!(
            ledger.profile.owned_pool.currency(PRAYER_POINTS),
            100,
            "4 bones at 20 * 1.25 = 25 PP each must grant 100 PP"
        );
    }
}
