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
//! - Honest `completed` certification (zero failures/deaths, fully funded replay, and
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
use super::passive_lane::{CropOrder, PassiveLaneEngine, PassiveWindow};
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

pub(in crate::planner) mod combat_training;
mod mastery;
mod training_cost;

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
    applied_unlocks: Vec<UnlockMilestone>,
    manual_switches: u64,
    check_ins: u64,
    wait_hours: f64,
    warnings: Vec<String>,
    combat_quotes: Vec<(PlayerProfile, combat::CombatBlockRequest, String)>,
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

/// Source safety is screened in Plans before this trial. Make one
/// transactional attempt on the paid seed, with no retry after death.
fn try_apply_cached_chain_tx(
    ledger: &mut Ledger,
    opt_plans: &Plans,
    catalog: &GameCatalog,
    req: &ChainRequest,
    cache: Option<&crate::combat::cache::MicroBracketCache>,
    seed: u64,
    token: &SimJobToken,
) -> Option<crate::planner::ledger::ChainExecution> {
    let mut trial = ledger.clone();
    let exec = trial
        .apply_cached_chain(opt_plans, catalog, req, cache, seed, token)
        .ok()?;
    if !exec.complete || exec.died || exec.lethal {
        return None;
    }
    *ledger = trial;
    Some(exec)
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
        SkillActionTarget::Fishing {
            recipe_id,
            priority_product_id,
        } => catalog.fishing_recipes.get(recipe_id).is_some_and(|r| {
            priority_product_id.as_ref().is_none_or(|id| {
                r.random_products.iter().any(|p| p.item_id == *id)
                    && catalog
                        .fishing_locations
                        .get(&r.location)
                        .is_some_and(|loc| {
                            evaluate_requirements(&loc.priority_requirements, profile, catalog)
                                .is_unlocked()
                        })
            }) && evaluate_requirements(
                &catalog.effective_fishing_recipe_requirements(r),
                profile,
                catalog,
            )
            .is_unlocked()
        }),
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
/// `effective_enemy_requirements`, `effective_dungeon_requirements`, `effective_slayer_master_requirements`)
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
            evaluate_requirements(
                &catalog.effective_slayer_master_requirements(m),
                profile,
                catalog,
            )
            .is_unlocked()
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
pub(in crate::planner) fn sanitize_loadout_for_ledger(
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
        // Each Hunting column specifies a complete kit. An unbaited or
        // trapped order must not inherit the previous kit's other mode.
        if skill_id == "MelvorBase:Hunting" && (cand.trapless_enabled || cand.trap.is_some()) {
            lo.trap = None;
            lo.bait = None;
            lo.trapless_enabled = cand.trapless_enabled;
        }
        if let Some(trap) = &cand.trap
            && trap.enabled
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
            && bait.enabled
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
    want_prayer: bool,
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
            if !want_prayer {
                clean.prayers.clear();
            }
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
#[derive(Clone, Copy)]
enum FoodOrder {
    Units(u64),
    Healing(u64),
}
impl FoodOrder {
    fn quantity(self, catalog: &GameCatalog, food: &str) -> u64 {
        match self {
            Self::Units(n) => n,
            Self::Healing(hp) => {
                let heal = catalog
                    .items
                    .get(food)
                    .and_then(|it| it.capabilities.food.as_ref())
                    .map_or(1, |f| f.base_healing.max(1) as u64);
                hp.div_ceil(heal).max(1)
            }
        }
    }
}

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
    order: FoodOrder,
    seed: u64,
    token: &SimJobToken,
) {
    let catalog = runner.catalog();
    let stocked = pick_best_stocked_food(catalog, &ledger.profile).is_some_and(|fid| {
        ledger
            .profile
            .owned_pool
            .bank_quantity(&fid)
            .max(ledger.profile.owned_pool.consumable_quantity(&fid))
            >= order.quantity(catalog, &fid)
    });
    if !stocked && !token.is_cancelled() {
        // Compare renewable meals by the combined time to catch and cook them.
        let mut candidates: Vec<(String, f64, bool)> = catalog
            .items
            .values()
            .filter_map(|it| {
                let heal = it.capabilities.food.as_ref()?.base_healing;
                if heal <= 0 {
                    return None;
                }
                if let Some(score) = super::matrix::simple_fast_food_score(
                    catalog,
                    &ledger.profile,
                    &it.id,
                    excluded_skills,
                ) {
                    return Some((it.id.clone(), score, true));
                }
                let best_rate = catalog
                    .acquisition_index
                    .sources_for_item(&it.id, &ledger.profile, false)
                    .iter()
                    .filter(|s| {
                        s.kind != mi2_data::acquisition::SourceKind::UseBankStock
                            && !crate::chain::probes::source_uses_excluded_skill(
                                catalog,
                                &ledger.profile,
                                excluded_skills,
                                &s.source_id,
                            )
                    })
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
        for (i, (food_id, _, _)) in candidates.into_iter().take(10).enumerate() {
            // Different foods are not interchangeable in an equipped stack.
            let have = ledger
                .profile
                .owned_pool
                .consumable_quantity(&food_id)
                .max(ledger.profile.owned_pool.bank_quantity(&food_id));
            let want = order.quantity(catalog, &food_id).saturating_sub(have);
            if want == 0 {
                break;
            }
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
            let before_steps = ledger.steps.len();
            if let Some(exec) = try_apply_cached_chain_tx(
                ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add(i as u64 * 13 + 5),
                token,
            ) {
                sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                if exec.output_quantity > 0 {
                    break;
                }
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
    for top_up in 0..3 {
        let before = ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64;
        if before >= min_pts || token.is_cancelled() {
            break;
        }
        gather_prayer_points(
            runner,
            plans,
            excluded_skills,
            use_bank_stock,
            ledger,
            newly_produced,
            min_pts,
            seed.wrapping_add(0x7070 * top_up),
            token,
        );
        // A paid partial order can leave a small stochastic shortfall. Do
        // not re-roll a failed fight or retry a method that made no progress.
        if ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64 <= before {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn gather_prayer_points(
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
            inputs: BTreeMap::from([(bone_id.clone(), bury_cnt)]),
            currencies_gained: BTreeMap::from([(PRAYER_POINTS.into(), bury_cnt * per_bone)]),
            complete: true,
            ..Default::default()
        };
        if ledger.apply_timed(catalog, step).unwrap_or(false) {
            debit_newly_produced(
                newly_produced,
                &BTreeMap::from([(bone_id.clone(), bury_cnt)]),
            );
        }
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
    req.mode = CalcMode::TargetQuantity(need_pts);
    req.progression_mode = Some(ProgressionMode::Dynamic);
    let before = ledger.steps.len();
    if try_apply_cached_chain_tx(
        ledger,
        opt_plans,
        catalog,
        &req,
        Some(runner.cache()),
        seed.wrapping_add(19),
        token,
    )
    .is_some()
    {
        sync_newly_produced_steps(&ledger.steps, before, newly_produced);
    }
    let have_pts = ledger.profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64;
    if have_pts >= min_pts || token.is_cancelled() {
        return;
    }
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
        let base_want = need_pts.div_ceil(per_bone).min(1_500);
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
            let before_steps = ledger.steps.len();
            if let Some(exec) = try_apply_cached_chain_tx(
                ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add((i * 29 + b_idx * 13 + 17) as u64),
                token,
            ) {
                sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                if exec.output_quantity > 0 {
                    let avail = ledger.profile.owned_pool.bank_quantity(&bone_id);
                    let bury_cnt = avail
                        .min(exec.output_quantity)
                        .min(need_pts.div_ceil(per_bone));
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
                            debit_newly_produced(
                                newly_produced,
                                &BTreeMap::from([(bone_id.clone(), bury_cnt)]),
                            );
                            break 'bone_loop;
                        }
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
    if have_pts >= min_pts || token.is_cancelled() {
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
        FoodOrder::Units(min_pts.saturating_sub(have_pts).clamp(1, 1000)),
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
        min_pts
            .saturating_sub(have_pts)
            .saturating_mul(4)
            .clamp(1, 15_000),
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

    let mut farm_rng = Xoshiro256PlusPlus::seed_from_u64(0xB04E_5AFE);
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

    let need_pts = min_pts.saturating_sub(have_pts);
    if let Some((target, lo, label, pp_h)) = safe_bone_farms.into_iter().next() {
        let est_h = (need_pts as f64 / pp_h * 1.10).clamp(0.01, 20.0);
        let dur_h = est_h;
        {
            if token.is_cancelled() {
                return;
            }
            let run_cfg = CombatSimConfig {
                observe_all_combat_guilds: true,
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
                &mut Xoshiro256PlusPlus::seed_from_u64(seed.wrapping_add(0x617463)),
            )
            .into_inventory();
            if out.deaths > 0
                || out.lethal_oneshot_warning
                || out.elapsed_hours <= 1e-9
                || super::matrix::xp_map_trains_excluded(catalog, excluded_skills, &out.xp_gained)
            {
                return;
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
                return;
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
            let completions = out.completions();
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
                .apply_observed_combat(catalog, &target, step, completions, &out.mastery_increments)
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
        let trainable =
            |id: &str| super::matrix::training_stance(catalog, excluded_skills, id, skill_id);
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
                let before_steps = ledger.steps.len();
                if let Some(exec) = try_apply_cached_chain_tx(
                    ledger,
                    opt_plans,
                    catalog,
                    &req,
                    Some(runner.cache()),
                    seed.wrapping_add(i as u64 * 19 + 3),
                    token,
                ) {
                    sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                    if exec.output_quantity >= 1 {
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
            req.mode = CalcMode::TargetQuantity(min_consumables - have);
            req.progression_mode = Some(ProgressionMode::Dynamic);
            let before_steps = ledger.steps.len();
            if try_apply_cached_chain_tx(
                ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add(55),
                token,
            )
            .is_some()
            {
                sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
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
    if !is_thrown_weapon && let Some(req_type) = req_ammo_type {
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
                    let want = min_consumables.saturating_sub(*cur_q);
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
                    let before_steps = ledger.steps.len();
                    if let Some(exec) = try_apply_cached_chain_tx(
                        ledger,
                        opt_plans,
                        catalog,
                        &req,
                        Some(runner.cache()),
                        seed.wrapping_add(i as u64 * 37 + 9),
                        token,
                    ) {
                        sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                        if exec.output_quantity > 0 {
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
    if skill_id == MAGIC && weapon_item.is_some() {
        let elements = weapon_item
            .and_then(|it| it.capabilities.weapon.as_ref())
            .map(|w| w.elements.as_slice())
            .unwrap_or_default();
        let mut spells = Vec::new();
        for spell in catalog.magic_spells.values() {
            if !elements.is_empty() && !elements.contains(&spell.element)
                || !evaluate_requirements(
                    &catalog.effective_magic_spell_requirements(spell),
                    &ledger.profile,
                    catalog,
                )
                .is_unlocked()
            {
                continue;
            }
            // A stronger spell can require runes available only as rare combat
            // drops. Prefer a self-sustaining recipe or a fully stocked cast.
            let craftable = spell
                .rune_costs
                .iter()
                .filter(|c| c.quantity > 0)
                .all(|cost| {
                    let id = &cost.item_id;
                    ledger
                        .profile
                        .owned_pool
                        .bank_quantity(id)
                        .max(ledger.profile.owned_pool.consumable_quantity(id))
                        >= min_consumables.saturating_mul(cost.quantity as u64)
                        || catalog
                            .acquisition_index
                            .sources_for_item(id, &ledger.profile, false)
                            .iter()
                            .any(|s| {
                                matches!(s.kind, mi2_data::acquisition::SourceKind::Recipe { .. })
                                    && s.skill_id.as_deref().is_none_or(|skill| {
                                        !upgrades::excludes_training(
                                            catalog,
                                            excluded_skills,
                                            skill,
                                        )
                                    })
                            })
                });
            spells.push((
                !craftable,
                std::cmp::Reverse(super::matrix::spell_strength_key(spell)),
                &spell.id,
                spell,
            ));
        }
        spells.sort_by_key(|(rare, power, id, _)| (*rare, *power, *id));
        'spells: for (i, (_, _, _, spell)) in spells.into_iter().take(8).enumerate() {
            if token.is_cancelled() {
                return;
            }
            let mut trial = ledger.clone();
            for (j, cost) in spell
                .rune_costs
                .iter()
                .enumerate()
                .filter(|(_, c)| c.quantity > 0)
            {
                let id = &cost.item_id;
                let have = trial
                    .profile
                    .owned_pool
                    .bank_quantity(id)
                    .max(trial.profile.owned_pool.consumable_quantity(id));
                let missing = min_consumables
                    .saturating_mul(cost.quantity as u64)
                    .saturating_sub(have);
                if missing == 0 {
                    continue;
                }
                let mut req = ChainRequest::new(
                    trial.profile.clone(),
                    ChainTarget::Item {
                        item_id: id.clone(),
                    },
                );
                req.objective = ObjectiveMetric::FastestTime;
                req.denominator = RateDenominator::WallClockMax;
                req.use_bank_for_submaterials = use_bank_stock;
                req.fund_gp = true;
                req.mode = CalcMode::TargetQuantity(missing);
                req.progression_mode = Some(ProgressionMode::Dynamic);
                if !try_apply_cached_chain_tx(
                    &mut trial,
                    opt_plans,
                    catalog,
                    &req,
                    Some(runner.cache()),
                    seed.wrapping_add((i * 97 + j * 41 + 13) as u64),
                    token,
                )
                .is_some_and(|e| e.output_quantity >= missing)
                {
                    continue 'spells;
                }
            }
            sync_newly_produced_steps(&trial.steps, ledger.steps.len(), newly_produced);
            *ledger = trial;
            lo.magic_spell = Some(spell.id.clone());
            lo.rune_depletion_mode = mi2_data::profile::DepletionMode::Deplete;
            break;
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

/// Fund a dedicated harvest when the normal supply chain has no usable
/// source. Quote core inputs independently and commit the actual draw only
/// when the requested crop produced something. A failed attempt costs nothing.
#[allow(clippy::too_many_arguments)]
fn grow_farming_item_honestly(
    runner: &SimRunner,
    plans: &Plans,
    excluded_skills: &BTreeSet<String>,
    use_bank_stock: bool,
    ledger: &mut Ledger,
    newly_produced: &mut BTreeMap<String, u64>,
    passive_summary: &mut Vec<PassiveDirective>,
    item_id: &str,
    want_qty: u64,
    seed: u64,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> bool {
    let catalog = runner.catalog();
    if want_qty == 0
        || token.is_cancelled()
        || upgrades::excludes_training(catalog, excluded_skills, "MelvorBase:Farming")
    {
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
    let mut lane = PassiveLaneEngine::default();
    let mut quote = Ledger::new(ledger.profile.clone(), ledger.profile.afk_schedule.clone());
    quote.elapsed_hours = ledger.elapsed_hours;
    // Reserve only the crop's required inputs in the quote. Preserve the
    // real amounts of optional compost, automation items and consumables.
    for ing in &recipe.ingredients.items {
        quote
            .profile
            .owned_pool
            .set_bank_quantity(&ing.item_id, u64::MAX / 4);
        quote
            .profile
            .owned_pool
            .set_consumable_quantity(&ing.item_id, u64::MAX / 4);
    }
    let budget = i64::MAX / 4;
    let gold_key = crate::planner::ledger::currency_balance_key(&ledger.profile, GOLD);
    quote.profile.owned_pool.set_currency(gold_key, budget);
    let order = CropOrder {
        recipe,
        quantity: want_qty,
        hours: 720.,
    };
    let Some(bill) = lane.clone().grow_item(
        catalog,
        &mut quote,
        order,
        &mut Xoshiro256PlusPlus::seed_from_u64(0x63726f70),
        token,
    ) else {
        return false;
    };
    if bill.expected_outputs.get(item_id).copied().unwrap_or(0) == 0 {
        return false;
    }
    let mut trial = ledger.clone();
    let before = trial.steps.len();
    let opt_plans = plans.optional(excluded_skills);
    let mut needs = Vec::new();
    for ing in &recipe.ingredients.items {
        let needed = bill.supplies_needed.get(&ing.item_id).copied().unwrap_or(0);
        let pool = &trial.profile.owned_pool;
        let have = pool
            .bank_quantity(&ing.item_id)
            .max(pool.consumable_quantity(&ing.item_id));
        if needed > have {
            needs.push((
                ChainTarget::Item {
                    item_id: ing.item_id.clone(),
                },
                needed - have,
            ));
        }
    }
    let fees = budget.saturating_sub(quote.profile.owned_pool.currency(gold_key));
    let shortfall = fees.saturating_sub(trial.profile.owned_pool.currency(gold_key).max(0));
    if shortfall > 0 {
        needs.push((
            ChainTarget::Currency {
                currency_id: GOLD.into(),
            },
            shortfall as u64,
        ));
    }
    for (i, (target, n)) in needs.into_iter().enumerate() {
        let mut req = ChainRequest::new(trial.profile.clone(), target);
        req.mode = CalcMode::TargetQuantity(n);
        req.objective = ObjectiveMetric::FastestTime;
        req.denominator = RateDenominator::WallClockMax;
        req.use_bank_for_submaterials = use_bank_stock;
        req.fund_gp = true;
        req.progression_mode = Some(ProgressionMode::Dynamic);
        if try_apply_cached_chain_tx(
            &mut trial,
            opt_plans,
            catalog,
            &req,
            Some(runner.cache()),
            seed.wrapping_add(i as u64),
            token,
        )
        .is_none()
        {
            return false;
        }
    }
    let profile_before = trial.profile.clone();
    let Some(dir) = lane.grow_item(catalog, &mut trial, order, rng, token) else {
        return false;
    };
    if dir.expected_outputs.get(item_id).copied().unwrap_or(0) == 0 {
        return false;
    }
    sync_newly_produced_steps(&trial.steps, before, newly_produced);
    debit_newly_produced(newly_produced, &dir.supplies_needed);
    for (id, n) in &dir.expected_outputs {
        *newly_produced.entry(id.clone()).or_default() += n;
    }
    let end_h = (dir.start_hours + dir.duration_hours).max(trial.elapsed_hours);
    let written_plots = lane.take_written_farming_plots();
    advance_elapsed_after_passives_with_written(
        catalog,
        &mut trial,
        &profile_before,
        std::slice::from_ref(&dir),
        Some(&written_plots),
        end_h,
    );
    *ledger = trial;
    passive_summary.push(dir);
    true
}

fn farming_recipe_id_from_activity<'a>(
    catalog: &GameCatalog,
    activity_id: &'a str,
) -> Option<&'a str> {
    if let Some(id) = activity_id.strip_prefix("farming:")
        && catalog.farming_recipes.contains_key(id)
    {
        return Some(id);
    }
    if catalog.farming_recipes.contains_key(activity_id) {
        return Some(activity_id);
    }
    if let Some(rest) = activity_id.strip_prefix("passive:") {
        if catalog.farming_recipes.contains_key(rest) {
            return Some(rest);
        }
        for (idx, ch) in rest.char_indices() {
            if ch == ':' {
                let candidate = &rest[idx + 1..];
                if catalog.farming_recipes.contains_key(candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Advance `ledger.elapsed_hours` to `end_h` after `grow_item`/`finish_passive_chunk`
/// without double-aging Farming plots that were already simulated and written by `dirs`.
/// Untouched plots age across `[ledger.elapsed_hours, end_h]`, while any newly written
/// plot finishing at `t_f < end_h` ages only across `[t_f, end_h]`.
#[cfg_attr(not(test), allow(dead_code))]
fn advance_elapsed_after_passives(
    catalog: &GameCatalog,
    ledger: &mut Ledger,
    profile_before: &PlayerProfile,
    dirs: &[PassiveDirective],
    end_h: f64,
) {
    advance_elapsed_after_passives_with_written(catalog, ledger, profile_before, dirs, None, end_h);
}

fn advance_elapsed_after_passives_with_written(
    catalog: &GameCatalog,
    ledger: &mut Ledger,
    profile_before: &PlayerProfile,
    dirs: &[PassiveDirective],
    explicit_written: Option<&BTreeMap<String, f64>>,
    end_h: f64,
) {
    let mut written_finish: BTreeMap<String, f64> = explicit_written.cloned().unwrap_or_default();
    if explicit_written.is_none() {
        for d in dirs {
            if d.lane == "Farming"
                && let Some(recipe_id) = farming_recipe_id_from_activity(catalog, &d.activity_id)
            {
                let plan = crate::passive::training_slots(
                    catalog,
                    profile_before,
                    crate::passive::PassiveDemand::farming(recipe_id, 0),
                );
                let finish = d.start_hours + d.duration_hours;
                for alloc in &plan.allocations {
                    for slot in &alloc.assigned_slots {
                        if let crate::passive::PassiveSlotRef::FarmingPlot { plot_id, .. } =
                            &slot.slot
                        {
                            let entry = written_finish.entry(plot_id.clone()).or_insert(finish);
                            *entry = entry.max(finish);
                        }
                    }
                }
            }
        }
    }
    let mut saved_written = BTreeMap::new();
    for plot_id in written_finish.keys() {
        if let Some(a) = ledger.profile.farming.plot_assignments.remove(plot_id) {
            saved_written.insert(plot_id.clone(), a);
        }
    }
    ledger.advance_elapsed(catalog, end_h);
    if !saved_written.is_empty() {
        let mut untouched = std::mem::take(&mut ledger.profile.farming.plot_assignments);
        for (plot_id, assignment) in saved_written {
            let t_f = written_finish[&plot_id];
            ledger
                .profile
                .farming
                .plot_assignments
                .insert(plot_id.clone(), assignment);
            if end_h > t_f {
                crate::passive::age_farming_bonuses(catalog, &mut ledger.profile, t_f, end_h);
            }
            if let Some(aged) = ledger.profile.farming.plot_assignments.remove(&plot_id) {
                untouched.insert(plot_id, aged);
            }
        }
        ledger.profile.farming.plot_assignments = untouched;
    }
}

fn max_surplus_gp(
    catalog: &GameCatalog,
    campaign: &CampaignState,
    applied: &BTreeSet<usize>,
    purchase_inputs: &BTreeMap<String, u64>,
    profile: &PlayerProfile,
    newly_produced: &BTreeMap<String, u64>,
    surplus_allowance: &BTreeMap<String, u64>,
) -> u64 {
    if !campaign.matrix.allow_sell_surplus {
        return 0;
    }
    let mut total = 0u64;
    for (iid, &qty) in newly_produced {
        if qty == 0 || profile.locked_bank_items.contains(iid) || profile.keep_items.contains(iid) {
            continue;
        }
        let price = item_sell_price_gp(catalog, iid);
        if !price.is_finite() || price <= 0.0 {
            continue;
        }
        let rem_surplus = surplus_allowance.get(iid).copied().unwrap_or(0);
        let lp_consumed = campaign.lp.consumed_items.get(iid).copied().unwrap_or(0.0);
        let avail = if lp_consumed > 0.5 {
            qty.min(rem_surplus)
        } else {
            qty
        };
        if avail == 0 {
            continue;
        }
        let max_bank = profile.owned_pool.bank_quantity(iid);
        let protected = campaign
            .unlocks
            .iter()
            .enumerate()
            .filter(|(i, _)| !applied.contains(i))
            .filter_map(|(_, u)| u.unlock.item_costs.get(iid))
            .fold(purchase_inputs.get(iid).copied().unwrap_or(0), |n, cost| {
                n.saturating_add(cost.ceil() as u64)
            });
        let sellable = avail.min(max_bank.saturating_sub(protected));
        if sellable == 0 {
            continue;
        }
        let gp_gain = (sellable as f64 * price).floor() as u64;
        total = total.saturating_add(gp_gain);
    }
    total
}

// Only sell the tracked balance of new production. Spending a starting
// stack must not permanently reserve the same quantity from a later harvest.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sell_surplus_for_gp(
    catalog: &GameCatalog,
    campaign: &CampaignState,
    applied: &BTreeSet<usize>,
    purchase_inputs: &BTreeMap<String, u64>,
    ledger: &mut Ledger,
    newly_produced: &mut BTreeMap<String, u64>,
    surplus_allowance: &mut BTreeMap<String, u64>,
    need_gp: u64,
) {
    if !campaign.matrix.allow_sell_surplus || need_gp == 0 {
        return;
    }
    let gold_key = crate::planner::ledger::currency_balance_key(&ledger.profile, GOLD).to_owned();
    let have_gp = ledger.profile.owned_pool.currency(&gold_key).max(0) as u64;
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
        let price = item_sell_price_gp(catalog, &iid);
        if !price.is_finite() || price <= 0.0 {
            continue;
        }
        let max_bank = ledger.profile.owned_pool.bank_quantity(&iid);
        // The LP also pays fixed upgrade costs outside activity columns.
        let protected = campaign
            .unlocks
            .iter()
            .enumerate()
            .filter(|(i, _)| !applied.contains(i))
            .filter_map(|(_, u)| u.unlock.item_costs.get(&iid))
            .fold(
                purchase_inputs.get(&iid).copied().unwrap_or(0),
                |n, cost| n.saturating_add(cost.ceil() as u64),
            );
        let sellable = avail.min(max_bank.saturating_sub(protected));
        if sellable == 0 {
            continue;
        }
        let take = ((missing as f64) / price).ceil().min(sellable as f64) as u64;
        if take == 0 {
            continue;
        }
        let gp_gain = (take as f64 * price).floor() as u64;
        if gp_gain == 0 {
            continue;
        }
        sold_items.insert(iid, take);
        earned = earned.saturating_add(gp_gain);
        missing = missing.saturating_sub(gp_gain);
    }
    if earned > 0 && missing == 0 {
        let sold_copy = sold_items.clone();
        if ledger
            .apply_timed(
                catalog,
                TimedStep {
                    activity_id: "sell:surplus".into(),
                    skill_id: "MelvorBase:Shop".into(),
                    label: "Sell newly produced surplus for GP".into(),
                    inputs: sold_items,
                    currencies_gained: BTreeMap::from([(gold_key, earned)]),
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
}

/// Procurement can equip different food and leave a prayer-enabled combat
/// preset on the ledger. Respect the decision for this fight when merging.
fn refresh_combat_order(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
    order: &mut SkillLoadout,
) {
    let prayers_off = order.prayers.is_empty();
    *order = sanitize_loadout_for_ledger(catalog, profile, COMBAT, excluded, Some(order));
    if prayers_off {
        order.prayers.clear();
    }
}

fn prayer_orders_finished(campaign: &CampaignState, profile: &PlayerProfile) -> bool {
    let Some(&target) = campaign.matrix.target_levels.get(PRAYER) else {
        return false;
    };
    profile.skill_level(PRAYER)
        >= target.max(
            campaign
                .overlay
                .extra_skill_targets
                .get(PRAYER)
                .copied()
                .unwrap_or(0),
        )
        && !campaign
            .overlay
            .extra_currency_costs
            .contains_key(PRAYER_POINTS)
        && campaign.lp.column_allocations.iter().all(|&(idx, _)| {
            let col = &campaign.matrix.columns[idx];
            matches!(col.action, ColumnAction::Combat { .. })
                || !col
                    .currency_net_per_unit
                    .get(PRAYER_POINTS)
                    .is_some_and(|n| *n < 0.)
        })
}

/// The LP can allocate a second fight to replace bones converted into
/// points. Procurement already paid for the first fight's actual order.
/// Drop the replacement only if no level, sale, other item or currency
/// order still needs it. Count even earlier orders conservatively.
fn redundant_bone_fight(
    campaign: &CampaignState,
    profile: &PlayerProfile,
    fight: &super::matrix::ActivityColumn,
) -> bool {
    if !prayer_orders_finished(campaign, profile)
        || campaign
            .matrix
            .target_levels
            .iter()
            .chain(&campaign.overlay.extra_skill_targets)
            .any(|(skill, &level)| {
                profile.skill_level(skill) < level
                    && fight.xp_per_unit.get(skill).is_some_and(|v| *v > 0.)
            })
    {
        return false;
    }
    let mut replaces_burial = false;
    let mut items = campaign.overlay.extra_item_costs.clone();
    let mut currency = campaign.overlay.extra_currency_costs.clone();
    for (id, &sold) in &campaign.lp.surplus_sales {
        *items.entry(id.clone()).or_default() += sold.ceil();
    }
    for &(idx, amount) in &campaign.lp.column_allocations {
        let other = &campaign.matrix.columns[idx];
        if let ColumnAction::Bury { item_id } = &other.action
            && other
                .currency_net_per_unit
                .get(PRAYER_POINTS)
                .is_some_and(|n| *n > 0.)
        {
            replaces_burial |= fight.outputs_per_unit.get(item_id).is_some_and(|n| *n > 0.);
            continue;
        }
        for (id, rate) in &other.inputs_per_unit {
            *items.entry(id.clone()).or_default() += (rate * amount).max(0.).ceil();
        }
        for (id, rate) in &other.currency_net_per_unit {
            if *rate < 0. {
                *currency.entry(id.clone()).or_default() += (-rate * amount).ceil();
            }
        }
    }
    replaces_burial
        && fight.outputs_per_unit.keys().all(|id| {
            items
                .get(id)
                .is_none_or(|&n| n <= profile.owned_pool.bank_quantity(id) as f64)
        })
        && fight.currency_net_per_unit.iter().all(|(id, &rate)| {
            rate <= 0.
                || currency
                    .get(id)
                    .is_none_or(|&n| n <= profile.owned_pool.currency(id) as f64)
        })
}

/// Replay any executable LP-allocated `ActivityKind::Instant` conversions
/// (`ShopBuy`, `Openable`, `Bury`, `ItemUpgrade`) that currently have their
/// required inputs/currencies available on the `Ledger` (F4).
#[allow(clippy::too_many_arguments)]
fn execute_ready_instants(
    catalog: &GameCatalog,
    campaign: &CampaignState,
    excluded_skills: &BTreeSet<String>,
    ledger: &mut Ledger,
    remaining_instants: &mut BTreeMap<usize, u64>,
    applied: &BTreeSet<usize>,
    allowance: &mut BTreeMap<String, u64>,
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
                let mut gp = 0u64;
                for cur in &shop.costs.currencies {
                    if cur.quantity <= 0 {
                        continue;
                    }
                    if crate::chain::is_gp_currency(&cur.currency_id) {
                        gp = gp.saturating_add(cur.quantity as u64);
                    } else {
                        affordable = affordable.min(
                            ledger.profile.owned_pool.currency(&cur.currency_id).max(0) as u64
                                / cur.quantity as u64,
                        );
                    }
                }
                if affordable == 0 {
                    continue;
                }
                // Stage the sale until we know the shop transaction succeeded.
                let mut funded = None;
                if gp > 0 {
                    let gold_key =
                        crate::planner::ledger::currency_balance_key(&ledger.profile, GOLD)
                            .to_owned();
                    let cash = ledger.profile.owned_pool.currency(&gold_key).max(0) as u64;
                    let copies_for = |gp_avail: u64| gp_avail.checked_div(gp).unwrap_or(0);
                    let cash_qty = affordable.min(copies_for(cash));
                    let need = gp.saturating_mul(affordable);
                    if need > cash
                        && campaign.matrix.allow_sell_surplus
                        && !newly_produced.is_empty()
                    {
                        let reserve_for = |qty: u64| -> BTreeMap<String, u64> {
                            shop.costs
                                .items
                                .iter()
                                .filter(|it| it.quantity > 0)
                                .map(|it| {
                                    (it.item_id.clone(), qty.saturating_mul(it.quantity as u64))
                                })
                                .collect()
                        };
                        let target_qty = if shop.costs.items.is_empty() {
                            let avail_gp = max_surplus_gp(
                                catalog,
                                campaign,
                                applied,
                                &BTreeMap::new(),
                                &ledger.profile,
                                newly_produced,
                                allowance,
                            );
                            affordable.min(copies_for(cash.saturating_add(avail_gp)))
                        } else {
                            let mut lo = cash_qty.saturating_add(1);
                            let mut hi = affordable;
                            let mut best = cash_qty;
                            while lo <= hi {
                                let mid = lo + (hi - lo) / 2;
                                let avail_gp = max_surplus_gp(
                                    catalog,
                                    campaign,
                                    applied,
                                    &reserve_for(mid),
                                    &ledger.profile,
                                    newly_produced,
                                    allowance,
                                );
                                if gp
                                    .checked_mul(mid)
                                    .is_some_and(|req_gp| cash.saturating_add(avail_gp) >= req_gp)
                                {
                                    best = mid;
                                    if mid == u64::MAX {
                                        break;
                                    }
                                    lo = mid + 1;
                                } else if mid == 0 {
                                    break;
                                } else {
                                    hi = mid - 1;
                                }
                            }
                            best
                        };
                        if target_qty > cash_qty {
                            let target_need = gp.saturating_mul(target_qty);
                            let reserved = reserve_for(target_qty);
                            let mut trial =
                                (ledger.clone(), newly_produced.clone(), allowance.clone());
                            sell_surplus_for_gp(
                                catalog,
                                campaign,
                                applied,
                                &reserved,
                                &mut trial.0,
                                &mut trial.1,
                                &mut trial.2,
                                target_need,
                            );
                            let trial_cash =
                                trial.0.profile.owned_pool.currency(&gold_key).max(0) as u64;
                            if trial_cash >= target_need {
                                affordable = target_qty;
                                funded = Some(trial);
                            } else if target_qty.saturating_sub(1) > cash_qty {
                                let fallback_qty = target_qty - 1;
                                let fallback_need = gp.saturating_mul(fallback_qty);
                                let fallback_reserved = reserve_for(fallback_qty);
                                let mut fallback_trial =
                                    (ledger.clone(), newly_produced.clone(), allowance.clone());
                                sell_surplus_for_gp(
                                    catalog,
                                    campaign,
                                    applied,
                                    &fallback_reserved,
                                    &mut fallback_trial.0,
                                    &mut fallback_trial.1,
                                    &mut fallback_trial.2,
                                    fallback_need,
                                );
                                if fallback_trial
                                    .0
                                    .profile
                                    .owned_pool
                                    .currency(&gold_key)
                                    .max(0) as u64
                                    >= fallback_need
                                {
                                    affordable = fallback_qty;
                                    funded = Some(fallback_trial);
                                }
                            }
                        }
                    }
                    if funded.is_none() {
                        affordable = cash_qty;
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
                let buyer = funded.as_mut().map_or(&mut *ledger, |trial| &mut trial.0);
                if buyer.apply_timed(catalog, step).unwrap_or(false) {
                    if let Some(trial) = funded {
                        (*ledger, *newly_produced, *allowance) = trial;
                    }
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
                if bury.currency_gain.currency_id == PRAYER_POINTS
                    && prayer_orders_finished(campaign, &ledger.profile)
                {
                    // The live fight can already have paid for its own
                    // points. Keep later drops available for recipes.
                    remaining_instants.insert(col_idx, 0);
                    continue;
                }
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
            if crate::mastery::owns_rank(catalog, &ledger.profile, skill_id, rank_id) {
                return true;
            }
            let before_steps = ledger.steps.len();
            match crate::planner::run_mastery_on_ledger_seeded(
                runner,
                step0_profile,
                ledger,
                skill_id,
                rank_id,
                excluded_skills,
                token,
                Some(seed),
                None,
            ) {
                Ok(updated)
                    if crate::mastery::owns_rank(catalog, &updated.profile, skill_id, rank_id) =>
                {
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
                        let before_steps = ledger.steps.len();
                        if crate::planner::supplies::apply_skill(
                            ledger,
                            catalog,
                            out,
                            &unlock.label,
                            String::new(),
                            false,
                        )
                        .is_err()
                        {
                            return false;
                        }
                        sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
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
                ensure_stocked_food(
                    runner,
                    plans,
                    excluded_skills,
                    use_bank_stock,
                    ledger,
                    newly_produced,
                    COMBAT,
                    &mut loadout,
                    FoodOrder::Units(200),
                    seed.wrapping_add(i as u64 * 17 + 7),
                    token,
                );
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
                    observe_all_combat_guilds: true,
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
                )
                .into_inventory();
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
                let inputs = out.charges(catalog, &loadout);
                let mut currencies_spent = BTreeMap::new();
                if out.prayer_points_consumed > 0 {
                    currencies_spent.insert(PRAYER_POINTS.into(), out.prayer_points_consumed);
                }
                let completions = out.completions();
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
                    .apply_observed_combat(
                        catalog,
                        &ctarget,
                        step,
                        completions,
                        &out.mastery_increments,
                    )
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

pub(super) fn opening_profile(
    catalog: &GameCatalog,
    starting_profile: &PlayerProfile,
    use_bank_stock: bool,
    excluded: &BTreeSet<String>,
) -> PlayerProfile {
    let mut start_snapshot = starting_profile.clone();
    // Honor `use_bank_stock: false` consistently in Stage 3 as well as LP, while
    // preserving ownership of permanent bank-held and equipped gear.
    if !use_bank_stock {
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
    // Supply probes execute the stored stance. Resolve it here so a
    // permitted unarmed stance remains available to a fresh guide and a
    // stale imported stance cannot silently train an excluded skill.
    if !excluded.is_empty() && !upgrades::excludes_training(catalog, excluded, COMBAT) {
        let mut kit = sanitize_loadout_for_ledger(catalog, &start_snapshot, COMBAT, excluded, None);
        if super::matrix::ensure_legal_combat_stance(catalog, excluded, "", &mut kit) {
            start_snapshot.skill_loadouts.insert(COMBAT.into(), kit);
        }
        sanitize_slayer_enemy_loadouts(
            catalog,
            &mut start_snapshot,
            excluded,
            "",
            !upgrades::excludes_training(catalog, excluded, PRAYER),
        );
    }
    start_snapshot
}

pub(super) fn access_phase(
    catalog: &GameCatalog,
    before: &PlayerProfile,
    ledger: &Ledger,
) -> GuidePhase {
    let changes = catalog
        .skills
        .keys()
        .filter_map(|id| {
            let from = before.skill_level(id);
            let to = ledger.profile.skill_level(id);
            (to > from).then(|| (id.clone(), (from, to)))
        })
        .collect();
    GuidePhase {
        id: "prerequisites".into(),
        title: "Unlock required skills".into(),
        summary: format!(
            "{:.2}h · {} steps",
            ledger.elapsed_hours,
            ledger.steps.len()
        ),
        kind: "Training".into(),
        start_hours: 0.,
        finish_hours: ledger.elapsed_hours,
        duration_hours: ledger.elapsed_hours,
        active_step_start: 0,
        active_step_end: ledger.steps.len(),
        skills_advanced: changes,
        target_checkpoints: BTreeMap::new(),
        synergies: vec![],
        unlocks_gained: vec![],
        passive_directives: vec![],
    }
}

// A bait supplier can be unavailable even when the trap itself is in
// stock. Report the funded setup that actually started the hunt.
fn funded_hunt_label(
    catalog: &GameCatalog,
    target: &crate::skills::SkillActionTarget,
    kit: &SkillLoadout,
) -> Option<(String, String)> {
    let crate::skills::SkillActionTarget::Hunting { animal_id } = target else {
        return None;
    };
    let animal = catalog.hunting_animals.get(animal_id)?;
    let name = crate::mastery::supplies::hunting_kit_name(catalog, kit);
    Some((format!("{} · {name}", animal.display_name), name))
}

/// Long LP allocations must be executable as finite combat orders. Equal
/// windows avoid a tiny last order getting rounded away, and let the next
/// restock use the preceding fight's actual drops and skill progress.
fn combat_order_windows(
    columns: &[super::matrix::ActivityColumn],
    allocations: Vec<(usize, f64)>,
) -> Vec<(usize, f64)> {
    allocations
        .into_iter()
        .flat_map(|(idx, hours)| {
            let count = if matches!(columns[idx].action, ColumnAction::Combat { .. })
                && hours.is_finite()
            {
                (hours / combat::MAX_DURATION_HOURS).ceil().max(1.) as usize
            } else {
                1
            };
            std::iter::repeat_n((idx, hours / count as f64), count)
        })
        .collect()
}

/// Replay one seeded full-campaign trial on the real `Ledger` + `PassiveLaneEngine`.
#[allow(clippy::too_many_arguments)]
fn run_campaign_trial(
    runner: &SimRunner,
    starting_profile: &PlayerProfile,
    campaign: &CampaignState,
    excluded_skills: &BTreeSet<String>,
    mastery_targets: &BTreeMap<String, String>,
    policy: &mastery::Policy,
    seed: u64,
    collect_combat_details: bool,
    token: &SimJobToken,
) -> Result<TrialOutput, SimError> {
    let catalog = runner.catalog();
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
    let start_snapshot = opening_profile(
        catalog,
        starting_profile,
        campaign.matrix.use_bank_stock,
        excluded_skills,
    );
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
    let use_earned_stock = true; // Starting inventory was filtered by opening_profile.
    let mut trial_probes = crate::chain::probes::ProbeBook::for_job(token)
        .with_excluded_skills(excluded_skills.clone());
    trial_probes.guild = policy.guild.clone();
    let plans = Plans::for_job_with_probes(&guide_goal, trial_probes);
    let mut passive_lane = PassiveLaneEngine::from_lp(catalog, &campaign.matrix, &campaign.lp);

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
    let mut combat_quotes = Vec::new();

    let plans = if campaign.access.is_empty() && campaign.training.is_empty() {
        plans
    } else {
        let req = crate::planner::PlannerRequest {
            profile: start_snapshot.clone(),
            goal: guide_goal,
            max_upgrades: 0,
            setup_hours: 0.,
            deep: false,
            excluded_skills: excluded_skills.clone(),
        };
        let ctx = crate::planner::Context {
            runner,
            req: &req,
            plans,
            token,
        };
        let mut paid =
            super::access::replay(&ctx, &campaign.access, seed.wrapping_add(0x414343455353))?;
        if !paid.ledger.steps.is_empty() {
            let mut phase = access_phase(catalog, &start_snapshot, &paid.ledger);
            phase.unlocks_gained = super::access::milestones(&paid);
            macro_phases.push(phase);
        }
        if !campaign.training.is_empty() {
            let before = &paid.ledger;
            let window = PassiveWindow::start(before);
            let mut trained = crate::planner::search::run_ops(
                &ctx,
                &paid,
                &campaign.training,
                seed.wrapping_add(0x414343455353),
            )?;
            let mut phase = access_phase(catalog, &before.profile, &trained.ledger);
            phase.id = "direct-training".into();
            phase.start_hours = before.elapsed_hours;
            phase.duration_hours = phase.finish_hours - phase.start_hours;
            phase.active_step_start = before.steps.len();
            phase.target_checkpoints = campaign
                .matrix
                .target_levels
                .iter()
                .filter(|(id, level)| {
                    before.profile.skill_level(id) < **level
                        && trained.ledger.profile.skill_level(id) >= **level
                })
                .map(|(id, &level)| (id.clone(), level))
                .collect();
            phase.passive_directives =
                passive_lane.advance_window(catalog, &mut trained.ledger, &window, &mut rng, token);
            if policy.overlap && phase.passive_directives.is_empty() {
                phase.passive_directives = passive_lane.overlap_mastery(
                    runner,
                    &mut trained.ledger,
                    &window,
                    mastery_targets,
                    excluded_skills,
                    &policy.order,
                    &mut rng,
                    token,
                )?;
            }
            passive_summary.extend(phase.passive_directives.clone());
            phase.title = phase
                .target_checkpoints
                .iter()
                .map(|(id, level)| format!("{} to level {level}", catalog.skills[id].display_name))
                .collect::<Vec<_>>()
                .join(", ");
            if phase.title.is_empty() {
                phase.title = "Train selected skills".into();
            }
            phase.summary = format!(
                "{:.2}h · {} steps",
                phase.duration_hours,
                phase.active_step_end - phase.active_step_start
            );
            if phase.active_step_end > phase.active_step_start {
                macro_phases.push(phase);
            }
            paid = trained;
        }
        ledger = paid.ledger;
        buffers.extend(paid.buffers);
        warnings.extend(paid.warnings);
        sync_newly_produced_steps(&ledger.steps, 0, &mut newly_produced);
        for dir in &passive_summary {
            debit_newly_produced(&mut newly_produced, &dir.supplies_needed);
            crate::stock::add(&mut newly_produced, &dir.expected_outputs);
        }
        ctx.plans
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
    // Keep ascending `target_count` order for identical `purchase_id`s so
    // earlier multi-buy tiers are always attempted before later copies.
    let mut shop_positions: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (pos, &u_idx) in pending_unlocks.iter().enumerate() {
        if let UnlockEffect::ShopPurchase {
            ref purchase_id, ..
        } = campaign.unlocks[u_idx].unlock.effect
            && !purchase_id.is_empty()
        {
            shop_positions
                .entry(purchase_id.as_str())
                .or_default()
                .push(pos);
        }
    }
    for positions in shop_positions.values() {
        if positions.len() > 1 {
            let mut indices: Vec<usize> = positions.iter().map(|&p| pending_unlocks[p]).collect();
            indices.sort_by_key(|&u_idx| match &campaign.unlocks[u_idx].unlock.effect {
                UnlockEffect::ShopPurchase { target_count, .. } => *target_count,
                _ => 0,
            });
            for (&pos, u_idx) in positions.iter().zip(indices) {
                pending_unlocks[pos] = u_idx;
            }
        }
    }

    // Legally apply any unlocks whose prerequisites, costs, and prep succeed on `Ledger` (F2: zero force_all!).
    let mut applied_unlock_indices = BTreeSet::new();
    let needs_sales = |applied: &BTreeSet<usize>, instants: &BTreeMap<usize, u64>| {
        campaign.matrix.allow_sell_surplus
            && (applied.len() < campaign.unlocks.len()
                || instants.iter().any(|(&idx, &n)| {
                    n > 0
                        && matches!(
                            campaign.matrix.columns[idx].action,
                            ColumnAction::ShopBuy { .. }
                        )
                }))
    };
    let mut training_cost = training_cost::TrainingCost::new(campaign);
    let apply_ready_unlocks = |training: &mut training_cost::TrainingCost,
                               ledger: &mut Ledger,
                               newly_produced: &mut BTreeMap<String, u64>,
                               surplus_allowance: &mut BTreeMap<String, u64>,
                               macro_phases: &mut Vec<GuidePhase>,
                               applied: &mut BTreeSet<usize>,
                               rng: &mut Xoshiro256PlusPlus| {
        let start_step = ledger.steps.len();
        let start_h = ledger.elapsed_hours;
        let mut gained_milestones = Vec::new();
        // Rebuild the balance on each pass. The last pass runs after
        // mastery, which can also buy equipment, sources and plots.
        let mut remaining = campaign.setup_budget.after(macro_phases);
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
            if let UnlockEffect::ShopPurchase {
                ref purchase_id,
                target_count,
                ref chain_steps,
                ref shortcut_id,
            } = au.unlock.effect
            {
                let chain_done = chain_steps
                    .iter()
                    .all(|(pid, cnt)| ledger.profile.shop_purchase_count(pid) >= *cnt);
                let purchase_done = purchase_id.is_empty()
                    || ledger.profile.shop_purchase_count(purchase_id) >= target_count;
                let shortcut_done = shortcut_id
                    .as_ref()
                    .is_none_or(|sc| ledger.profile.agility_shortcuts.contains(sc));
                if chain_done && purchase_done && shortcut_done {
                    applied.insert(u_idx);
                    continue;
                }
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
                    crate::chain::is_gp_currency(cid)
                        || ledger.profile.owned_pool.currency(cid).max(0) as f64 + 1e-6 >= q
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
                    .iter()
                    .filter(|(cid, _)| crate::chain::is_gp_currency(cid))
                    .map(|(_, &q)| q)
                    .sum::<f64>()
                    .ceil() as u64;
                if need_gp > 0 {
                    sell_surplus_for_gp(
                        catalog,
                        campaign,
                        applied,
                        &BTreeMap::new(),
                        &mut trial_ledger,
                        &mut trial_np,
                        &mut trial_sa,
                        need_gp,
                    );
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
                use_earned_stock,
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
            // MasteryGuild, GearEquip, GearSet, and Upgrade replay all real work in
            // `replay_unlock_prep` and verify ownership in `apply_verified_to_profile`,
            // so incidentally earned unlocks charge zero phantom setup hours.
            let extra_hours = match &au.unlock.effect {
                UnlockEffect::MasteryGuild { .. }
                | UnlockEffect::GearEquip { .. }
                | UnlockEffect::GearSet { .. }
                | UnlockEffect::Upgrade(_) => 0.0,
                UnlockEffect::Quest {
                    quest_id,
                    claimable_only,
                    non_kill_hours,
                    ..
                } => {
                    if *claimable_only
                        || trial_ledger.profile.has_completed_quest(quest_id)
                        || (trial_ledger.steps.len() == ledger.steps.len()
                            && ledger.profile.claimable_quests.contains(quest_id))
                    {
                        0.0
                    } else {
                        *non_kill_hours
                    }
                }
                _ => {
                    if trial_ledger.steps.len() > ledger.steps.len() {
                        0.0
                    } else {
                        au.unlock.direct_setup_hours
                    }
                }
            };
            let step = TimedStep {
                activity_id: au.unlock.id.clone(),
                // Beneficiaries are sorted alphabetically. Cooking may
                // benefit from a pen even when the route excludes Cooking.
                skill_id: match &au.unlock.effect {
                    UnlockEffect::Ranching(_) => "MelvorBase:Ranching".into(),
                    UnlockEffect::FarmingPlot { .. } => "MelvorBase:Farming".into(),
                    UnlockEffect::MasteryGuild { skill_id, .. }
                    | UnlockEffect::GearEquip { skill_id, .. } => skill_id.clone(),
                    _ => au
                        .unlock
                        .affected_skills
                        .iter()
                        .find(|sid| !upgrades::excludes_training(catalog, excluded_skills, sid))
                        .cloned()
                        .unwrap_or_else(|| "MelvorBase:Shop".into()),
                },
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
            if let UnlockEffect::Ranching(inv) = &au.unlock.effect
                && inv.keeps_animals()
                && let Some(assignment) = trial_ledger.profile.ranching.enclosures.get(&inv.land)
            {
                trial_ledger
                    .ranching
                    .upgrade_pen(&inv.land, &assignment.enclosure_id);
            }
            // Commit the setup, sales, and unlock as one transaction.
            // The replay may span additional batches or scheduled check-ins.
            let elapsed = crate::planner::setup_span(&trial_ledger.steps[ledger.steps.len()..]);
            let side_training = training.unpaid(&au.unlock.prereq_levels);
            let Some(milestone) = au.paid_milestone(elapsed + side_training, remaining) else {
                continue;
            };
            training.cover(&milestone.prereq_levels);
            remaining.charge(&milestone);
            *ledger = trial_ledger;
            *newly_produced = trial_np;
            *surplus_allowance = trial_sa;
            applied.insert(u_idx);
            gained_milestones.push(milestone);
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
            &applied_unlock_indices,
            &mut remaining_surplus_allowance,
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
        &mut training_cost,
        &mut ledger,
        &mut newly_produced,
        &mut remaining_surplus_allowance,
        &mut macro_phases,
        &mut applied_unlock_indices,
        &mut rng,
    );
    if !needs_sales(&applied_unlock_indices, &remaining_instants) {
        passive_lane.retire_sales();
    }

    // 2. Execute causally ordered active steps interleaved with instant conversions & passive support!
    let ordered_allocs = combat_order_windows(
        &campaign.matrix.columns,
        order_active_allocations_with_catalog(catalog, &campaign.matrix, &campaign.lp),
    );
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
                &applied_unlock_indices,
                &mut remaining_surplus_allowance,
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
            &mut training_cost,
            &mut ledger,
            &mut newly_produced,
            &mut remaining_surplus_allowance,
            &mut macro_phases,
            &mut applied_unlock_indices,
            &mut rng,
        );
        if !needs_sales(&applied_unlock_indices, &remaining_instants) {
            passive_lane.retire_sales();
        }

        let col = &campaign.matrix.columns[col_idx];
        if !column_synergy_unlocked(catalog, col, &campaign.overlay, &ledger.profile) {
            continue;
        }
        if matches!(col.action, ColumnAction::Combat { .. })
            && redundant_bone_fight(campaign, &ledger.profile, col)
        {
            continue;
        }
        let phase_start_step = ledger.steps.len();
        let phase_start_h = ledger.elapsed_hours;
        let levels_before: BTreeMap<String, u32> = catalog
            .skills
            .keys()
            .map(|sid| (sid.clone(), ledger.profile.skill_level(sid)))
            .collect();

        // Proactive passive-lane replenishment honoring `excluded_skills` (F8 / R10-F10) and `use_bank_stock`.
        let passive_shortfall = passive_lane.required_replenishments(
            catalog,
            &ledger,
            planned_hours.min(12.0),
            excluded_skills,
            token,
        );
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
            req.use_bank_for_submaterials = use_earned_stock;
            req.fund_gp = true;
            req.mode = CalcMode::TargetQuantity(missing_qty);
            req.progression_mode = Some(ProgressionMode::Dynamic);
            let before_steps = ledger.steps.len();
            if try_apply_cached_chain_tx(
                &mut ledger,
                opt_plans,
                catalog,
                &req,
                Some(runner.cache()),
                seed.wrapping_add(alloc_idx as u64 * 17 + 3),
                token,
            )
            .is_some()
            {
                sync_newly_produced_steps(&ledger.steps, before_steps, &mut newly_produced);
            }
        }

        let opening = PassiveWindow::start(&ledger);
        let mut step_outputs: BTreeMap<String, u64> = BTreeMap::new();
        let mut step_ok = false;
        let mut phase_label = col.label.clone();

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
                        use_earned_stock,
                        &mut ledger,
                        &mut newly_produced,
                        skill_id,
                        &mut effective_lo,
                        FoodOrder::Units(200),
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
                            req.use_bank_for_submaterials = use_earned_stock;
                            req.fund_gp = true;
                            req.mode = CalcMode::TargetQuantity(want - have);
                            req.progression_mode = Some(ProgressionMode::Dynamic);
                            let before_steps = ledger.steps.len();
                            if try_apply_cached_chain_tx(
                                &mut ledger,
                                opt_plans,
                                catalog,
                                &req,
                                Some(runner.cache()),
                                seed.wrapping_add(alloc_idx as u64 * 31 + 7),
                                token,
                            )
                            .is_some()
                            {
                                sync_newly_produced_steps(
                                    &ledger.steps,
                                    before_steps,
                                    &mut newly_produced,
                                );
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
                        use_earned_stock,
                        &mut ledger,
                        &mut newly_produced,
                        skill_id,
                        &mut effective_lo,
                        FoodOrder::Units(500),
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
                                use_earned_stock,
                                &mut trial_ledger,
                                &mut trial_produced,
                                skill_id,
                                &mut trial_lo,
                                FoodOrder::Units(1_000),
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
                    let hunt = funded_hunt_label(catalog, target, &effective_lo);
                    if let Some((name, _)) = &hunt {
                        phase_label.clone_from(name);
                    }
                    let step = TimedStep {
                        activity_id: target.target_id().to_string(),
                        skill_id: out.skill_id.clone(),
                        label: phase_label.clone(),
                        setup_key: if let Some((_, kit)) = &hunt {
                            kit.clone()
                        } else if variant_label.is_empty() {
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
                                        label: format!("{phase_label} (reach level {req_lvl})"),
                                        setup_key: hunt
                                            .as_ref()
                                            .map(|(_, kit)| kit.clone())
                                            .or_else(|| col.synergy_tag.clone())
                                            .unwrap_or_default(),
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
                let prayer_excluded = upgrades::excludes_training(catalog, excluded_skills, PRAYER);
                let prayer_goal = campaign
                    .matrix
                    .target_levels
                    .get(PRAYER)
                    .copied()
                    .unwrap_or(0)
                    .max(
                        campaign
                            .overlay
                            .extra_skill_targets
                            .get(PRAYER)
                            .copied()
                            .unwrap_or(0),
                    );
                let want_prayer =
                    !prayer_excluded && ledger.profile.skill_level(PRAYER) < prayer_goal;
                if !want_prayer {
                    effective_combat_lo.prayers.clear();
                }
                if want_prayer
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
                            use_earned_stock,
                            &mut ledger,
                            &mut newly_produced,
                            combat_training::column_prayer(col, planned_hours),
                            seed.wrapping_add(alloc_idx as u64 * 37 + 7),
                            token,
                        );
                    }
                }
                ensure_stocked_food(
                    runner,
                    &plans,
                    excluded_skills,
                    use_earned_stock,
                    &mut ledger,
                    &mut newly_produced,
                    COMBAT,
                    &mut effective_combat_lo,
                    combat_training::column_food(catalog, col, planned_hours),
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
                        use_earned_stock,
                        &mut ledger,
                        &mut newly_produced,
                        main_supply_style,
                        &mut effective_combat_lo,
                        combat_training::column_attacks(catalog, col, planned_hours),
                        seed.wrapping_add(alloc_idx as u64 * 29 + 5),
                        token,
                    );
                }
                refresh_combat_order(
                    catalog,
                    &ledger.profile,
                    excluded_skills,
                    &mut effective_combat_lo,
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
                        want_prayer,
                    );
                }

                let cfg = CombatSimConfig {
                    observe_all_combat_guilds: true,
                    cancel_token: Some(token.clone()),
                    progression_mode: ProgressionMode::Dynamic,
                    stop_on_death: true,
                    max_duration_hours: planned_hours.max(1.0) * 1.1,
                    time_weather: Some(ledger.profile.time_weather.clone()),
                    populate_bracket_cache: false,
                    collect_stat_provenance: false,
                    ..CombatSimConfig::default()
                };
                const FOOD_CALIB_SEED: u64 = 0x51A7_E2CA_11B0_9001;
                let equipped_food_hp = |prof: &PlayerProfile, lo: &SkillLoadout| -> u64 {
                    lo.food.as_ref().filter(|f| f.enabled).map_or(0, |f| {
                        let qty = prof
                            .owned_pool
                            .bank_quantity(&f.item_id)
                            .max(prof.owned_pool.consumable_quantity(&f.item_id));
                        let heal = catalog
                            .items
                            .get(&f.item_id)
                            .and_then(|it| it.capabilities.food.as_ref())
                            .map_or(0, |fc| fc.base_healing.max(0) as u64);
                        qty.saturating_mul(heal)
                    })
                };
                let consumed_food_hp = |consumed: &BTreeMap<String, u64>| -> u64 {
                    consumed
                        .iter()
                        .map(|(fid, &qty)| {
                            let h = catalog
                                .items
                                .get(fid)
                                .and_then(|it| it.capabilities.food.as_ref())
                                .map_or(100, |f| f.base_healing.max(1) as u64);
                            qty.saturating_mul(h)
                        })
                        .sum()
                };
                // Build a cloned calibration profile with `DepletionMode::Infinite` food so
                // independent calibration seeds measure true HP/hr food burn without altering
                // `ledger.profile` or touching the holdout validation trial's RNG.
                let make_food_calib_profile = |prof: &PlayerProfile,
                                               lo: &SkillLoadout|
                 -> (PlayerProfile, SkillLoadout) {
                    let fallback_food_id = lo
                        .food
                        .as_ref()
                        .filter(|f| f.enabled)
                        .map(|f| f.item_id.clone())
                        .or_else(|| pick_best_stocked_food(catalog, prof))
                        .or_else(|| {
                            catalog
                                .items
                                .values()
                                .filter(|it| {
                                    it.capabilities
                                        .food
                                        .as_ref()
                                        .is_some_and(|f| f.base_healing > 0)
                                })
                                .min_by(|a, b| a.id.cmp(&b.id))
                                .map(|it| it.id.clone())
                        });
                    let mut cal_prof = prof.clone();
                    let mut cal_lo = lo.clone();
                    let set_inf = |slot: &mut Option<mi2_data::profile::ConsumableSlotConfig>| {
                        if let Some(f) = slot.as_mut().filter(|f| f.enabled) {
                            f.depletion_mode = mi2_data::profile::DepletionMode::Infinite;
                        } else if let Some(fid) = &fallback_food_id {
                            *slot = Some(mi2_data::profile::ConsumableSlotConfig::new(
                                fid,
                                mi2_data::profile::DepletionMode::Infinite,
                            ));
                        }
                    };
                    set_inf(&mut cal_lo.food);
                    cal_prof
                        .skill_loadouts
                        .insert(COMBAT.into(), cal_lo.clone());
                    for elo in cal_prof.slayer_preferences.enemy_loadouts.values_mut() {
                        set_inf(&mut elo.food);
                    }
                    (cal_prof, cal_lo)
                };
                match target {
                    CombatTarget::SlayerMaster(mid) => {
                        if !catalog.slayer_masters.get(mid).is_some_and(|m| {
                            super::matrix::safe_slayer_pool(catalog, &ledger.profile, m)
                        }) {
                            emit_support_phase_if_needed(
                                &mut macro_phases,
                                &ledger,
                                phase_start_step,
                                phase_start_h,
                                format!("Prepare Supplies ({})", col.label),
                            );
                            continue;
                        }
                        // Independent food calibration (fixed seeds disjoint from holdout `seed`)
                        // so every validation trial stocks identical food before its untouched run.
                        let (cal_prof, _) =
                            make_food_calib_profile(&ledger.profile, &effective_combat_lo);
                        let cal_hours = planned_hours.min(12.0);
                        let cal_cfg = CombatSimConfig {
                            observe_all_combat_guilds: false,
                            cancel_token: Some(token.clone()),
                            progression_mode: ProgressionMode::Dynamic,
                            stop_on_death: true,
                            max_duration_hours: cal_hours.max(1.0) * 1.1,
                            time_weather: Some(cal_prof.time_weather.clone()),
                            populate_bracket_cache: false,
                            collect_stat_provenance: false,
                            ..CombatSimConfig::default()
                        };
                        let mut peak_burn_hp_per_hr = 0.0_f64;
                        for k in 0..3u64 {
                            let mut cal_rng = Xoshiro256PlusPlus::seed_from_u64(
                                FOOD_CALIB_SEED
                                    .wrapping_add(alloc_idx as u64 * 0x9E37_79B9)
                                    .wrapping_add(k.wrapping_mul(0xBF58_476D_1CE4_E5B9)),
                            );
                            let cal_out = simulate_slayer_master_trial_with_config(
                                catalog,
                                &cal_prof,
                                mid,
                                SlayerStopCondition::DurationHours(cal_hours),
                                None,
                                &cal_cfg,
                                &mut cal_rng,
                            )
                            .into_inventory();
                            if cal_out.stop_reason == CombatStopReason::Cancelled {
                                return Err(SimError::Cancelled);
                            }
                            if cal_out.elapsed_hours > 1e-4 {
                                let hp = consumed_food_hp(&cal_out.food_consumed_by_item);
                                peak_burn_hp_per_hr =
                                    peak_burn_hp_per_hr.max((hp as f64) / cal_out.elapsed_hours);
                            }
                        }
                        let calib_hp = (peak_burn_hp_per_hr * planned_hours * 1.5).ceil() as u64;
                        if calib_hp > equipped_food_hp(&ledger.profile, &effective_combat_lo) {
                            ensure_stocked_food(
                                runner,
                                &plans,
                                excluded_skills,
                                use_earned_stock,
                                &mut ledger,
                                &mut newly_produced,
                                COMBAT,
                                &mut effective_combat_lo,
                                FoodOrder::Healing(calib_hp),
                                seed.wrapping_add(alloc_idx as u64 * 23 + 19),
                                token,
                            );
                            refresh_combat_order(
                                catalog,
                                &ledger.profile,
                                excluded_skills,
                                &mut effective_combat_lo,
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
                            ledger
                                .profile
                                .skill_loadouts
                                .insert(COMBAT.into(), effective_combat_lo.clone());
                            sanitize_slayer_enemy_loadouts(
                                catalog,
                                &mut ledger.profile,
                                excluded_skills,
                                main_supply_style,
                                want_prayer,
                            );
                            if !catalog.slayer_masters.get(mid).is_some_and(|m| {
                                super::matrix::safe_slayer_pool(catalog, &ledger.profile, m)
                            }) {
                                emit_support_phase_if_needed(
                                    &mut macro_phases,
                                    &ledger,
                                    phase_start_step,
                                    phase_start_h,
                                    format!("Prepare Supplies ({})", col.label),
                                );
                                continue;
                            }
                        }
                        // Single untouched holdout validation trial (zero retries, zero RNG rewind).
                        let out = simulate_slayer_master_trial_with_config(
                            catalog,
                            &ledger.profile,
                            mid,
                            SlayerStopCondition::DurationHours(planned_hours),
                            None,
                            &cfg,
                            &mut rng,
                        )
                        .into_inventory();
                        if out.stop_reason == CombatStopReason::Cancelled {
                            return Err(SimError::Cancelled);
                        }
                        if out.deaths > 0 || out.lethal_oneshot_warning {
                            return Err(SimError::UnsafeRoute(format!(
                                "{} failed the combat safety check on a paid replay",
                                col.label
                            )));
                        }
                        if super::matrix::xp_map_trains_excluded(
                            catalog,
                            excluded_skills,
                            &out.xp_gained,
                        ) {
                            // Unsafe or trains excluded skill: never commit!
                        } else if out.stop_reason != CombatStopReason::Cancelled
                            && out.elapsed_hours > 1e-9
                            && (out.stop_reason != CombatStopReason::CannotAttackDepleted
                                || out.total_kills > 0
                                || out.xp_gained.values().any(|&x| x > 0.0))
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
                            let completions = out.completions();
                            let step = TimedStep {
                                activity_id: mid.clone(),
                                skill_id: COMBAT.into(),
                                label: col.label.clone(),
                                active_hours: out.elapsed_hours,
                                actions: out.total_kills,
                                sub_actions: out.player_attacks_performed,
                                inputs,
                                outputs: out.items_looted,
                                currencies_spent,
                                currencies_gained: out.currency_looted,
                                xp_by_skill: out.xp_gained,
                                setup_key: serde_json::to_string(&effective_combat_lo)
                                    .unwrap_or_default(),
                                complete: true,
                                ..Default::default()
                            };
                            if ledger
                                .apply_observed_combat(
                                    catalog,
                                    target,
                                    step,
                                    completions,
                                    &out.mastery_increments,
                                )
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
                        let enemy_safe_at_current =
                            |prof: &PlayerProfile, lo: &SkillLoadout| -> bool {
                                let (eid, area) = match target {
                                    CombatTarget::Enemy(id) => (id.as_str(), None),
                                    CombatTarget::EnemyInArea { enemy_id, area_id } => {
                                        (enemy_id.as_str(), Some(area_id.as_str()))
                                    }
                                    _ => return true,
                                };
                                let safe_cfg = CombatSimConfig {
                                    time_weather: Some(prof.time_weather.clone()),
                                    collect_stat_provenance: false,
                                    ..Default::default()
                                };
                                crate::combat::build_worst_snapshot_and_summary_with_cfg(
                                    catalog, prof, lo, eid, area, &safe_cfg,
                                )
                                .is_some_and(|(_, summary)| !summary.lethal_oneshot_warning)
                            };
                        if !enemy_safe_at_current(&ledger.profile, &effective_combat_lo) {
                            emit_support_phase_if_needed(
                                &mut macro_phases,
                                &ledger,
                                phase_start_step,
                                phase_start_h,
                                format!("Prepare Supplies ({})", col.label),
                            );
                            continue;
                        }
                        // Independent food calibration (fixed seed disjoint from holdout `seed`)
                        // before the single untouched validation trial.
                        let (cal_prof, cal_lo) =
                            make_food_calib_profile(&ledger.profile, &effective_combat_lo);
                        // A short pilot can stay above auto-eat for its entire
                        // duration. Use the same window as Slayer for long
                        // orders so one initial HP bar cannot hide hours of burn.
                        let cal_hours = planned_hours.min(12.0);
                        let cal_cfg = CombatSimConfig {
                            observe_all_combat_guilds: false,
                            cancel_token: Some(token.clone()),
                            progression_mode: ProgressionMode::Dynamic,
                            stop_on_death: true,
                            max_duration_hours: cal_hours.max(1.0) * 1.1,
                            time_weather: Some(cal_prof.time_weather.clone()),
                            populate_bracket_cache: false,
                            collect_stat_provenance: false,
                            ..CombatSimConfig::default()
                        };
                        let mut cal_rng = Xoshiro256PlusPlus::seed_from_u64(
                            FOOD_CALIB_SEED.wrapping_add(alloc_idx as u64 * 0x9E37_79B9),
                        );
                        let cal_out = simulate_combat_trial_with_config(
                            catalog,
                            &cal_prof,
                            &cal_lo,
                            target,
                            CombatStopCondition::DurationHours(cal_hours),
                            None,
                            &cal_cfg,
                            &mut cal_rng,
                        )
                        .into_inventory();
                        if cal_out.stop_reason == CombatStopReason::Cancelled {
                            return Err(SimError::Cancelled);
                        }
                        let calib_hp = if cal_out.elapsed_hours > 1e-4 {
                            let hp = consumed_food_hp(&cal_out.food_consumed_by_item);
                            let burn_hp_per_hr = (hp as f64) / cal_out.elapsed_hours;
                            (burn_hp_per_hr * planned_hours * 1.4).ceil() as u64
                        } else {
                            0
                        };
                        if calib_hp > equipped_food_hp(&ledger.profile, &effective_combat_lo) {
                            ensure_stocked_food(
                                runner,
                                &plans,
                                excluded_skills,
                                use_earned_stock,
                                &mut ledger,
                                &mut newly_produced,
                                COMBAT,
                                &mut effective_combat_lo,
                                FoodOrder::Healing(calib_hp),
                                seed.wrapping_add(alloc_idx as u64 * 23 + 19),
                                token,
                            );
                            refresh_combat_order(
                                catalog,
                                &ledger.profile,
                                excluded_skills,
                                &mut effective_combat_lo,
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
                            ledger
                                .profile
                                .skill_loadouts
                                .insert(COMBAT.into(), effective_combat_lo.clone());
                            if !enemy_safe_at_current(&ledger.profile, &effective_combat_lo) {
                                emit_support_phase_if_needed(
                                    &mut macro_phases,
                                    &ledger,
                                    phase_start_step,
                                    phase_start_h,
                                    format!("Prepare Supplies ({})", col.label),
                                );
                                continue;
                            }
                        }
                        // Single untouched holdout validation trial (zero retries, zero RNG rewind).
                        let out = simulate_combat_trial_with_config(
                            catalog,
                            &ledger.profile,
                            &effective_combat_lo,
                            target,
                            CombatStopCondition::DurationHours(planned_hours),
                            None,
                            &cfg,
                            &mut rng,
                        )
                        .into_inventory();
                        if out.stop_reason == CombatStopReason::Cancelled {
                            return Err(SimError::Cancelled);
                        }
                        if out.deaths > 0 || out.lethal_oneshot_warning {
                            return Err(SimError::UnsafeRoute(format!(
                                "{} failed the combat safety check on a paid replay",
                                col.label
                            )));
                        }
                        if super::matrix::xp_map_trains_excluded(
                            catalog,
                            excluded_skills,
                            &out.xp_gained,
                        ) {
                            // Unsafe or trains excluded skill: never commit!
                        } else if out.stop_reason != CombatStopReason::Cancelled
                            && out.elapsed_hours > 1e-9
                            && (out.stop_reason != CombatStopReason::CannotAttackDepleted
                                || out.kills > 0
                                || out.xp_gained.values().any(|&x| x > 0.0))
                        {
                            if collect_combat_details {
                                let block_req = combat::CombatBlockRequest {
                                    target: target.clone(),
                                    duration_hours: Some(planned_hours),
                                    loadout_override: Some(effective_combat_lo.clone()),
                                    trials: 16,
                                    seed,
                                    include_owned_alternatives: false,
                                    ..Default::default()
                                };
                                combat_quotes.push((
                                    ledger.profile.clone(),
                                    block_req,
                                    col.label.clone(),
                                ));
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
                            let completions = out.completions();
                            let step = TimedStep {
                                activity_id: col.id.clone(),
                                skill_id: COMBAT.into(),
                                label: col.label.clone(),
                                active_hours: out.elapsed_hours,
                                actions: out.kills,
                                sub_actions: out.player_attacks_performed,
                                inputs,
                                outputs: out.items_looted,
                                currencies_spent,
                                currencies_gained: out.currency_looted,
                                xp_by_skill: out.xp_gained,
                                setup_key: serde_json::to_string(&effective_combat_lo)
                                    .unwrap_or_default(),
                                complete: true,
                                ..Default::default()
                            };
                            if ledger
                                .apply_observed_combat(
                                    catalog,
                                    target,
                                    step,
                                    completions,
                                    &out.mastery_increments,
                                )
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

        // Concurrent work can draw only on inventory held at launch.
        training_cost.record(
            &opening.before,
            &ledger.profile,
            crate::planner::setup_span(&ledger.steps[opening.first_step..]),
        );
        let phase_passives =
            passive_lane.advance_window(catalog, &mut ledger, &opening, &mut rng, token);
        training_cost.record_passives(&ledger.profile, &phase_passives);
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
            title: phase_label,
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
            &applied_unlock_indices,
            &mut remaining_surplus_allowance,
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
        &mut training_cost,
        &mut ledger,
        &mut newly_produced,
        &mut remaining_surplus_allowance,
        &mut macro_phases,
        &mut applied_unlock_indices,
        &mut rng,
    );
    if !needs_sales(&applied_unlock_indices, &remaining_instants) {
        passive_lane.retire_sales();
    }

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
        policy,
        &mut ledger,
        &mut passive_lane,
        &mut newly_produced,
        &mut macro_phases,
        &mut passive_summary,
        &mut training_cost,
        &mut warnings,
        seed,
        &mut rng,
        token,
    )?;

    // Only execute trailing optional instant conversions and setup unlocks if at least one
    // requested level or mastery goal still remains unfinished; never spend player resources
    // on optional upgrades after all requested goals are already satisfied.
    let all_levels_satisfied = campaign
        .matrix
        .target_levels
        .iter()
        .all(|(sid, &tgt)| ledger.profile.skill_level(sid) >= tgt);
    let all_masteries_satisfied = mastery_targets
        .iter()
        .all(|(sid, rank_id)| crate::mastery::owns_rank(catalog, &ledger.profile, sid, rank_id));
    if !(all_levels_satisfied && all_masteries_satisfied) {
        let inst_start = ledger.steps.len();
        let inst_h = ledger.elapsed_hours;
        execute_ready_instants(
            catalog,
            campaign,
            excluded_skills,
            &mut ledger,
            &mut remaining_instants,
            &applied_unlock_indices,
            &mut remaining_surplus_allowance,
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
        apply_ready_unlocks(
            &mut training_cost,
            &mut ledger,
            &mut newly_produced,
            &mut remaining_surplus_allowance,
            &mut macro_phases,
            &mut applied_unlock_indices,
            &mut rng,
        );
    }
    if !needs_sales(&applied_unlock_indices, &remaining_instants) {
        passive_lane.retire_sales();
    }

    // Keep rejected proposals and explicit mastery goals out of the list of
    // optional upgrades. Capture paid milestones before contiguous phases merge.
    if training_cost.unpaid(&campaign.overlay.extra_skill_targets) > 1e-9 {
        return Err(unfunded_training());
    }
    let applied_unlocks: Vec<_> = super::setup_milestones(&macro_phases).cloned().collect();
    let charged = super::optional_upgrades(&applied_unlocks);
    if super::optional_upgrades(&applied_unlocks).count() > campaign.setup_budget.count
        || charged.map(|m| m.setup_hours).sum::<f64>() > campaign.setup_budget.hours + 1e-9
    {
        return Err(SimError::InvalidTarget(
            "Guide exceeded the optional setup budget".into(),
        ));
    }
    let normalized_phases = normalize_contiguous_phases(&ledger.steps, macro_phases);
    let compacted_phases = compact_macro_phases(catalog, normalized_phases);
    // Include prerequisite chains and dedicated jobs. Merge actual windows
    // before aggregating by recipe so concurrent plots only count once.
    let passive_hours = elapsed_union(
        ledger
            .steps
            .iter()
            .map(|s| (s.start_hours, s.step.passive_hours))
            .chain(
                passive_summary
                    .iter()
                    .map(|d| (d.start_hours, d.duration_hours)),
            ),
    );
    // Prerequisite and ingredient harvests also ran on the passive clock.
    // Keep them in the schedule without exposing them as an immediate action.
    passive_summary.extend(super::access::harvests(&ledger.steps));
    let merged_passive_summary = aggregate_passive_summary(passive_summary);

    let active_hours: f64 = ledger.steps.iter().map(|s| s.step.active_hours).sum();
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
        if !crate::mastery::owns_rank(catalog, &ledger.profile, sid, rank_id) {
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

    // The LP is a proposal. A finite fallback can earn all missing supplies
    // and levels. Only paid, finished steps and actual targets certify a trial.
    let all_targets_met = campaign
        .matrix
        .target_levels
        .iter()
        .all(|(sid, &lvl)| ledger.profile.skill_level(sid) >= lvl);
    let all_masteries_met = mastery_targets
        .iter()
        .all(|(sid, rid)| crate::mastery::owns_rank(catalog, &ledger.profile, sid, rid));
    let all_steps_complete = ledger.steps.iter().all(|s| s.step.complete);
    let completed = all_targets_met && all_masteries_met && all_steps_complete;
    if !completed && campaign.lp.had_deficit {
        // The per-epoch XP constraints are useful inside the search. The
        // actual level shortfalls above already describe them to the player.
        warnings.extend(
            campaign
                .lp
                .deficits
                .iter()
                .filter(|s| !s.starts_with("Missing XP path for "))
                .cloned(),
        );
    }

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
        applied_unlocks,
        manual_switches: ledger.manual_switches,
        check_ins: ledger.check_ins,
        wait_hours,
        warnings,
        combat_quotes,
        completed,
    })
}

fn active_chunk_hours(col: &super::matrix::ActivityColumn, skill: &str, remaining_xp: f64) -> f64 {
    let xp_h = col.xp_per_unit.get(skill).copied().unwrap_or(1.).max(1.);
    // Keep large orders within the acquisition simulator's action limit.
    let limit = if col.inputs_per_unit.is_empty() {
        65.
    } else {
        16.
    };
    (remaining_xp / xp_h * 1.15).clamp(1. / 3600., limit)
}

/// Shadow prices can be absent for traps and bait the LP never used. Price
/// the entire next order before trying to unlock a distant supplier. Keep
/// the previous order among ties and among kits needing a new unlock.
fn rank_hunting_kits(
    catalog: &GameCatalog,
    columns: &[super::matrix::ActivityColumn],
    candidates: &mut [usize],
    remaining_xp: f64,
    mut price: impl FnMut(BTreeMap<String, u64>) -> Option<f64>,
) {
    const HUNTING: &str = "MelvorBase:Hunting";
    let mut rates = Vec::with_capacity(candidates.len());
    for &idx in candidates.iter() {
        let col = &columns[idx];
        let ColumnAction::Skill { target, .. } = &col.action else {
            return;
        };
        let hours = active_chunk_hours(col, HUNTING, remaining_xp);
        let order = col
            .inputs_per_unit
            .iter()
            .filter(|(id, rate)| {
                **rate > 0.
                    && !super::matrix::is_stripped_optional_toolbelt_input(catalog, target, id)
            })
            .map(|(id, rate)| (id.clone(), (rate * hours).ceil().max(1.) as u64))
            .collect();
        let rate = price(order).map_or(0., |supply| {
            col.xp_per_unit[HUNTING] * hours / (hours + supply)
        });
        rates.push((idx, rate));
    }
    rates.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (slot, (idx, _)) in candidates.iter_mut().zip(rates) {
        *slot = idx;
    }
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
    policy: &mastery::Policy,
    ledger: &mut Ledger,
    passive_lane: &mut PassiveLaneEngine,
    newly_produced: &mut BTreeMap<String, u64>,
    macro_phases: &mut Vec<GuidePhase>,
    passive_summary: &mut Vec<PassiveDirective>,
    training_cost: &mut training_cost::TrainingCost,
    warnings: &mut Vec<String>,
    seed: u64,
    rng: &mut Xoshiro256PlusPlus,
    token: &SimJobToken,
) -> Result<(), SimError> {
    let catalog = runner.catalog();
    let opt_plans = plans.optional(excluded_skills);
    // The opening snapshot already removed disabled starting inventory.
    // New supplies earned on this timeline are available to later steps.
    let use_bank = true;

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
    // Stop prayer consumption at its own milestone. Its kills still train
    // the chosen style and Hitpoints for the remaining goals.
    combat_skills.sort_by_key(|(sid, _)| (sid != PRAYER, combat_priority(sid)));

    // ---- Phase A: Active Non-Combat Skills ----
    let finish_active_list = |skills: Vec<(String, u32)>,
                              ledger: &mut Ledger,
                              passive_lane: &mut PassiveLaneEngine,
                              newly_produced: &mut BTreeMap<String, u64>,
                              macro_phases: &mut Vec<GuidePhase>,
                              passive_summary: &mut Vec<PassiveDirective>,
                              training_cost: &mut training_cost::TrainingCost,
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

                if sid == "MelvorBase:Hunting" && cands.len() > 1 {
                    rank_hunting_kits(
                        catalog,
                        &campaign.matrix.columns,
                        &mut cands,
                        rem_xp,
                        crate::mastery::supplies::price_guide_orders(
                            catalog,
                            &ledger.profile,
                            runner.cache(),
                            &opt_plans.probes,
                            token,
                        ),
                    );
                }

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

                    let chunk_h = active_chunk_hours(col, &sid, rem_xp);
                    // A failed candidate must not bank an ingredient, spend GP,
                    // consume a crop timer or leave an orphan preparation step.
                    let live_ledger = &mut *ledger;
                    let live_stock = &mut *newly_produced;
                    let live_lane = &mut *passive_lane;
                    let live_summary = &mut *passive_summary;
                    let live_cost = &mut *training_cost;
                    let mut trial = live_ledger.clone();
                    let mut stock = live_stock.clone();
                    let mut lane = live_lane.clone();
                    let mut directives = Vec::new();
                    let mut cost = live_cost.clone();
                    let ledger = &mut trial;
                    let newly_produced = &mut stock;
                    let passive_lane = &mut lane;
                    let passive_summary = &mut directives;
                    let training_cost = &mut cost;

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
                            FoodOrder::Units(350),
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
                            let before_steps = ledger.steps.len();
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
                                    sync_newly_produced_steps(
                                        &ledger.steps,
                                        before_steps,
                                        newly_produced,
                                    );
                                }
                                other => {
                                    if other.is_some() {
                                        sync_newly_produced_steps(
                                            &ledger.steps,
                                            before_steps,
                                            newly_produced,
                                        );
                                    }
                                    // Retry with progressively smaller batches (1,500 -> 250 -> 50) so
                                    // high-rate artisan & Farming-fed herb chains succeed cleanly!
                                    let mut small_ok = false;
                                    for cap in [1_500u64, 250u64, 50u64] {
                                        let small_want = (want - have).min(cap);
                                        if cap >= want - have {
                                            continue;
                                        }
                                        if small_want == 0 {
                                            continue;
                                        }
                                        req.mode = CalcMode::TargetQuantity(small_want);
                                        let before_small = ledger.steps.len();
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
                                        ) {
                                            sync_newly_produced_steps(
                                                &ledger.steps,
                                                before_small,
                                                newly_produced,
                                            );
                                            if exec.output_quantity > 0 {
                                                small_ok = true;
                                                break;
                                            }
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
                                        // A legal recipe can need a locked supplier (for example
                                        // Empty Vials require Smithing 2 for Molten Glass). Use the
                                        // normal supply search, paying only the actual order.
                                        let req = crate::planner::PlannerRequest {
                                            profile: ledger.profile.clone(),
                                            goal: crate::planner::Goal::Guide {
                                                targets: campaign.matrix.target_levels.clone(),
                                                mastery_targets: mastery_targets.clone(),
                                                max_all_masteries: false,
                                                use_bank_stock: true,
                                                allow_sell_surplus: campaign
                                                    .matrix
                                                    .allow_sell_surplus,
                                            },
                                            max_upgrades: 0,
                                            setup_hours: 0.,
                                            deep: false,
                                            excluded_skills: excluded_skills.clone(),
                                        };
                                        let ctx = crate::planner::Context {
                                            runner,
                                            req: &req,
                                            token,
                                            // Reuse the trial's frozen supplier estimates. The
                                            // paid path and its inventory remain independent.
                                            plans: Plans::for_job_with_probes(
                                                &req.goal,
                                                opt_plans.probes.clone(),
                                            ),
                                        };
                                        let mut path = crate::planner::Path::new(&req);
                                        path.ledger = ledger.clone();
                                        let order = BTreeMap::from([(iid.clone(), want)]);
                                        match ctx.procure(
                                            &mut path,
                                            &order,
                                            seed.wrapping_add(
                                                (skill_idx * 173 + iter * 47 + c_pos * 19) as u64,
                                            ),
                                        ) {
                                            Ok(()) => {
                                                sync_newly_produced_steps(
                                                    &path.ledger.steps,
                                                    ledger.steps.len(),
                                                    newly_produced,
                                                );
                                                *ledger = path.ledger;
                                                small_ok = true;
                                            }
                                            Err(SimError::Cancelled) => {
                                                return Err(SimError::Cancelled);
                                            }
                                            Err(_) => {}
                                        }
                                    }
                                    // Each acquisition above already has fund_gp enabled.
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
                                                .clamp(1. / 3600., 16.0);
                                            let pcfg = SkillSimConfig {
                                                cancel_token: Some(token.clone()),
                                                stop_condition: StopCondition::TargetItemQty {
                                                    item_id: iid.clone(),
                                                    quantity: want - have,
                                                },
                                                progression_mode: ProgressionMode::Dynamic,
                                                enforce_ingredient_stock: true,
                                                time_weather: Some(
                                                    ledger.profile.time_weather.clone(),
                                                ),
                                                max_duration_hours: run_h,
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
                                            let producer_window = PassiveWindow::start(ledger);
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
                                                if let Some(last) = ledger.steps.last() {
                                                    debit_newly_produced(
                                                        newly_produced,
                                                        &last.step.inputs,
                                                    );
                                                }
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
                                                    &producer_window,
                                                    rng,
                                                    token,
                                                );
                                                training_cost.record_passives(
                                                    &ledger.profile,
                                                    &phase_passives,
                                                );
                                                for d in &phase_passives {
                                                    debit_newly_produced(
                                                        newly_produced,
                                                        &d.supplies_needed,
                                                    );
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
                    let active_window = PassiveWindow::start(ledger);
                    let lvl_before = ledger.profile.skill_level(&sid);

                    let max_duration_hours =
                        if matches!(sid.as_str(), THIEVING | AGILITY) {
                            let food_rate = effective_lo
                                .food
                                .as_ref()
                                .and_then(|f| col.inputs_per_unit.get(&f.item_id).copied())
                                .filter(|r| *r > 0.0);
                            let food_stock =
                                effective_lo.food.as_ref().map_or(0, |f| {
                                    ledger.profile.owned_pool.bank_quantity(&f.item_id).max(
                                        ledger.profile.owned_pool.consumable_quantity(&f.item_id),
                                    )
                                });
                            match food_rate {
                                Some(rate) => ((food_stock as f64) / (rate * 1.5))
                                    .clamp(0.25, chunk_h.min(16.0)),
                                None => chunk_h.clamp(0.25, 6.0),
                            }
                        } else {
                            (chunk_h * 1.5).max(50.0)
                        };
                    let cfg = SkillSimConfig {
                        cancel_token: Some(token.clone()),
                        stop_condition: StopCondition::TargetLevel {
                            skill_id: Some(sid.clone()),
                            target_level: next_milestone,
                        },
                        progression_mode: ProgressionMode::Dynamic,
                        enforce_ingredient_stock: true,
                        time_weather: Some(ledger.profile.time_weather.clone()),
                        max_duration_hours,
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
                    let (phase_label, setup_key) =
                        funded_hunt_label(catalog, target, &effective_lo)
                            .unwrap_or_else(|| (col.label.clone(), variant_label.clone()));
                    let step = TimedStep {
                        activity_id: target.target_id().to_string(),
                        skill_id: out.skill_id.clone(),
                        label: phase_label.clone(),
                        setup_key,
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
                            &active_window,
                            rng,
                            token,
                        );
                        training_cost.record_passives(&ledger.profile, &phase_passives);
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
                            title: phase_label,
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
                        *live_ledger = trial;
                        *live_stock = stock;
                        *live_lane = lane;
                        *live_cost = cost;
                        live_summary.extend(directives);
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
            training_cost,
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
            let want_prayer = !prayer_excluded && sid == PRAYER;

            let phase_start_step = ledger.steps.len();
            let phase_start_h = ledger.elapsed_hours;
            let phase_window = PassiveWindow::start(ledger);
            let prior_levels: BTreeMap<_, _> = catalog
                .skills
                .keys()
                .map(|id| (id, ledger.profile.skill_level(id)))
                .collect();
            let made_progress = combat_training::train(
                runner,
                plans,
                combat_training::TrainingGoals {
                    levels: &campaign.matrix.target_levels,
                    ranks: mastery_targets,
                    allow_sell_surplus: campaign.matrix.allow_sell_surplus,
                },
                excluded_skills,
                ledger,
                newly_produced,
                &sid,
                next_milestone,
                want_prayer,
                seed.wrapping_add((skill_idx * 600 + iter) as u64),
                rng,
                token,
            )?;
            if made_progress {
                let phase_passives =
                    passive_lane.advance_window(catalog, ledger, &phase_window, rng, token);
                training_cost.record_passives(&ledger.profile, &phase_passives);
                for d in &phase_passives {
                    debit_newly_produced(newly_produced, &d.supplies_needed);
                    for (iid, &qty) in &d.expected_outputs {
                        if qty > 0 {
                            *newly_produced.entry(iid.clone()).or_default() += qty;
                        }
                    }
                }
                passive_summary.extend(phase_passives.clone());
                let skills_advanced: BTreeMap<_, _> = prior_levels
                    .iter()
                    .filter_map(|(&id, &before)| {
                        let after = ledger.profile.skill_level(id);
                        (after > before).then(|| (id.clone(), (before, after)))
                    })
                    .collect();
                let target_checkpoints = skills_advanced
                    .iter()
                    .filter_map(|(id, &(_, after))| {
                        campaign
                            .matrix
                            .target_levels
                            .get(id)
                            .map(|&target| (id.clone(), after.min(target)))
                    })
                    .collect();
                let title = if let Some((before, after)) = skills_advanced.get(&sid) {
                    let name = catalog
                        .skills
                        .get(&sid)
                        .map_or(sid.as_str(), |s| s.display_name.as_str());
                    format!("{name} Combat ({before} → {after})")
                } else if sid == SLAYER
                    && let Some((before, after)) = skills_advanced.get("MelvorBase:Hitpoints")
                {
                    format!("Prepare for Slayer · Hitpoints {before} → {after}")
                } else {
                    ledger
                        .steps
                        .last()
                        .map_or_else(|| "Combat training".into(), |s| s.step.label.clone())
                };
                let combat_h: f64 = ledger.steps[phase_start_step..]
                    .iter()
                    .filter(|s| s.step.skill_id == COMBAT)
                    .map(|s| s.step.active_hours)
                    .sum();
                macro_phases.push(GuidePhase {
                    id: format!("phase-{}", macro_phases.len()),
                    title,
                    summary: format!(
                        "{combat_h:.1}h combat, {:.1}h preparation",
                        (ledger.elapsed_hours - phase_start_h - combat_h).max(0.)
                    ),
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
        let mut sustained_window = 0.0_f64;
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
            let initial_window: f64 = if max_rem_xp > 1_000_000.0 {
                240.0
            } else if max_rem_xp > 250_000.0 {
                72.0
            } else {
                24.0
            };
            // A small herd may still be productive after hundreds of
            // ten-day windows. Increase only the funding horizon. The
            // passive engine continues to stop at the XP goal and pay
            // every tick, animal, feed item and replacement.
            let chunk_h = initial_window.max(sustained_window);
            // Proactively replenish supplies for EACH unfinished passive lane independently
            // (so Farming seeds never crowd out Ranching feed/animals!), and ensure GP solvency
            // for Ranching auto-buy / Farming automation fees!
            for lane in [
                super::matrix::PassiveLane::Farming,
                super::matrix::PassiveLane::Ranching,
            ] {
                let shortfall = passive_lane.required_replenishments_for_lane(
                    catalog,
                    ledger,
                    lane,
                    chunk_h,
                    &failed_passive_supplies,
                    excluded_skills,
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
                    let before_steps = ledger.steps.len();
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
                            sync_newly_produced_steps(&ledger.steps, before_steps, newly_produced);
                        }
                        other => {
                            if other.is_some() {
                                sync_newly_produced_steps(
                                    &ledger.steps,
                                    before_steps,
                                    newly_produced,
                                );
                            }
                            // A required crop missing from the active supply
                            // chain can still be paid for through Farming.
                            let farmed = grow_farming_item_honestly(
                                runner,
                                plans,
                                excluded_skills,
                                use_bank,
                                ledger,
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
            let deficit = if gp_fund_failed || token.is_cancelled() {
                0
            } else {
                passive_lane.fee_shortfall(catalog, ledger, chunk_h, token)
            };
            if deficit > 0 && !token.is_cancelled() {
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
                gp_req.mode = CalcMode::TargetQuantity(deficit);
                gp_req.progression_mode = Some(ProgressionMode::Dynamic);
                let before_gp = ledger.steps.len();
                if try_apply_cached_chain_tx(
                    ledger,
                    opt_plans,
                    catalog,
                    &gp_req,
                    Some(runner.cache()),
                    seed.wrapping_add((chunk * 43 + 17) as u64),
                    token,
                )
                .is_some()
                {
                    sync_newly_produced_steps(&ledger.steps, before_gp, newly_produced);
                } else {
                    gp_fund_failed = true;
                }
            }

            let profile_before = ledger.profile.clone();
            let start_h = ledger.elapsed_hours;
            let levels_before: BTreeMap<String, u32> = passive_skills
                .iter()
                .map(|(sid, _)| (sid.clone(), ledger.profile.skill_level(sid)))
                .collect();
            let dirs =
                passive_lane.finish_passive_chunk(catalog, ledger, start_h, chunk_h, rng, token);
            training_cost.record_passives(&ledger.profile, &dirs);
            let gained_xp: f64 = dirs.iter().map(|d| d.expected_xp).sum();
            let max_wall = dirs
                .iter()
                .map(|d| d.duration_hours)
                .fold(0.0_f64, f64::max);
            let only_ranching_left = passive_skills
                .iter()
                .filter(|(sid, level)| levels_before[sid] < *level)
                .map(|(sid, _)| sid.as_str())
                .eq(std::iter::once("MelvorBase:Ranching"));
            sustained_window = if only_ranching_left
                && ledger.profile.afk_schedule.is_continuous()
                && gained_xp > 0.
                && max_wall >= 0.99 * chunk_h
            {
                (max_wall * (max_rem_xp / gained_xp - 1.).max(0.))
                    .min(2. * chunk_h)
                    .min(2400.)
            } else {
                0.
            };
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
            let end_h = dirs
                .iter()
                .map(|d| d.start_hours + d.duration_hours)
                .fold(ledger.elapsed_hours, f64::max);
            let adv_h = (end_h - start_h).max(0.0);
            let written_plots = passive_lane.take_written_farming_plots();
            advance_elapsed_after_passives_with_written(
                catalog,
                ledger,
                &profile_before,
                &dirs,
                Some(&written_plots),
                end_h,
            );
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
        // Ingredient chains fund their own GP and consumables. A blocked
        // recipe cannot justify a speculative cash or food reserve.
        finish_active_list(
            post_passive_skills,
            ledger,
            passive_lane,
            newly_produced,
            macro_phases,
            passive_summary,
            training_cost,
            rng,
        )?;
    }

    // ---- Phase E: Mastery Guild Rank Completion (leveraging Lv 99 stats + incidental progress!) ----
    if !mastery_targets.is_empty() && !token.is_cancelled() {
        let mut purchases = super::access::RankPurchases {
            deep: policy.deep,
            ingredient_policy: policy.ingredient_policy.clone(),
            pilot_cap: policy.pilot_cap,
            remaining: if policy.skip_rank_setup {
                Default::default()
            } else {
                campaign.setup_budget.after(macro_phases)
            },
            guild: policy.guild.clone(),
            ..Default::default()
        };
        let ordered_masteries: Vec<_> = policy
            .order
            .iter()
            .filter_map(|sid| {
                let rid = mastery_targets.get(sid)?;
                (!crate::mastery::owns_rank(catalog, &ledger.profile, sid, rid))
                    .then(|| (sid.clone(), rid.clone()))
            })
            .collect();

        // The selected mastery batches already price and procure food. A
        // task can be complete, harmless, or blocked before a single action.
        for (sid, target_rank_id) in ordered_masteries {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            if crate::mastery::owns_rank(catalog, &ledger.profile, &sid, &target_rank_id)
                || upgrades::excludes_training(catalog, excluded_skills, &sid)
            {
                continue;
            }
            let Some(target_rank) = catalog.mastery_guild_ranks.get(&target_rank_id) else {
                continue;
            };
            let phase_start_step = ledger.steps.len();
            let phase_start_h = ledger.elapsed_hours;
            let phase_window = PassiveWindow::start(ledger);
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

            // Stable per skill, independent of candidate order. Independent
            // validation trials must not replay one identical RNG stream.
            let skill_seed = seed.wrapping_add(
                1_000_003
                    * (1 + mastery_targets
                        .keys()
                        .position(|s| s == &sid)
                        .unwrap_or_default() as u64),
            );
            match crate::planner::run_mastery_on_ledger_seeded(
                runner,
                step0_profile,
                ledger,
                &sid,
                &target_rank_id,
                excluded_skills,
                token,
                Some(skill_seed),
                Some(&mut purchases),
            ) {
                Ok(updated) => {
                    *ledger = updated;
                }
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(err @ SimError::UnsafeRoute(_)) => return Err(err),
                Err(err) => {
                    // If the target rank itself couldn't be completed (e.g. a manual RNG task
                    // blocks 100%), step honestly through intermediate unowned ranks up to it!
                    let mut intermediate: Vec<(&String, f64)> = catalog
                        .mastery_guild_ranks
                        .values()
                        .filter(|r| {
                            r.skill_id.as_deref() == Some(sid.as_str())
                                && r.point_percent_required <= target_rank.point_percent_required
                                && !crate::mastery::owns_rank(catalog, &ledger.profile, &sid, &r.id)
                        })
                        .map(|r| (&r.id, r.point_percent_required))
                        .collect();
                    intermediate.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(b.0)));
                    for (rank_id, _) in intermediate {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        // Don't retry the failed goal from an unchanged
                        // ledger. An earlier promotion can enable a new route.
                        if crate::mastery::owns_rank(catalog, &ledger.profile, &sid, rank_id)
                            || (rank_id == &target_rank_id
                                && ledger.steps.len() == phase_start_step
                                && ledger
                                    .profile
                                    .mastery_guild_ranks
                                    .get(&sid)
                                    .is_none_or(|ranks| ranks == &ranks_before))
                        {
                            continue;
                        }
                        match crate::planner::run_mastery_on_ledger_seeded(
                            runner,
                            step0_profile,
                            ledger,
                            &sid,
                            rank_id,
                            excluded_skills,
                            token,
                            Some(skill_seed.wrapping_add(ledger.steps.len() as u64)),
                            Some(&mut purchases),
                        ) {
                            Ok(updated) => *ledger = updated,
                            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                            Err(e @ SimError::UnsafeRoute(_)) => return Err(e),
                            Err(_) => break,
                        }
                    }
                    if !crate::mastery::owns_rank(catalog, &ledger.profile, &sid, &target_rank_id) {
                        warnings.push(format!("{} · {err}", target_rank.display_name));
                    }
                }
            }

            let ranks_after: BTreeSet<String> = ledger
                .profile
                .mastery_guild_ranks
                .get(&sid)
                .cloned()
                .unwrap_or_default();
            let newly_unlocked: Vec<String> = ranks_after
                .difference(&ranks_before)
                .filter(|rid| !crate::mastery::owns_rank(catalog, &phase_window.before, &sid, rid))
                .cloned()
                .collect();
            if ledger.steps.len() > phase_start_step || !newly_unlocked.is_empty() {
                // Record consumed & newly produced items from Mastery steps so downstream phases see them.
                sync_newly_produced_steps(&ledger.steps, phase_start_step, newly_produced);
                let mut phase_passives =
                    passive_lane.advance_window(catalog, ledger, &phase_window, rng, token);
                if policy.overlap && !mastery::passive(&sid) && phase_passives.is_empty() {
                    phase_passives = passive_lane.overlap_mastery(
                        runner,
                        ledger,
                        &phase_window,
                        mastery_targets,
                        excluded_skills,
                        &policy.order,
                        rng,
                        token,
                    )?;
                }
                training_cost.record_passives(&ledger.profile, &phase_passives);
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
                let mut unlocks_gained = std::mem::take(&mut purchases.milestones);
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
                            budget_exempt: true,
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

fn main_phase_skill<'a>(catalog: &GameCatalog, phase: &'a GuidePhase) -> Option<&'a String> {
    let combat = phase.kind == "Combat";
    let eligible = |id: &&String| !combat || catalog.skills.get(*id).is_some_and(|s| s.is_combat);
    let advanced = &phase.skills_advanced;
    phase
        .target_checkpoints
        .keys()
        .filter(eligible)
        .find(|id| advanced.contains_key(*id))
        .or_else(|| {
            combat
                .then(|| {
                    advanced
                        .get_key_value("MelvorBase:Hitpoints")
                        .map(|(k, _)| k)
                })
                .flatten()
        })
        .or_else(|| advanced.keys().find(eligible))
}

fn compact_macro_phases(catalog: &GameCatalog, phases: Vec<GuidePhase>) -> Vec<GuidePhase> {
    let mut out: Vec<GuidePhase> = Vec::new();
    for ph in phases {
        let can_merge = out.last().is_some_and(|prev| {
            prev.kind == ph.kind
                && prev.kind != "Unlock"
                && prev.kind != "Mastery"
                && prev.active_step_end == ph.active_step_start
                && main_phase_skill(catalog, prev)
                    .is_some_and(|sid| Some(sid) == main_phase_skill(catalog, &ph))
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
            if let Some(sid) = main_phase_skill(catalog, prev) {
                let (lo, hi) = prev.skills_advanced[sid];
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

fn elapsed_union(windows: impl Iterator<Item = (f64, f64)>) -> f64 {
    let mut windows: Vec<_> = windows.filter(|(_, duration)| *duration > 0.).collect();
    windows.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut end = 0_f64;
    let mut elapsed = 0.;
    for (start, duration) in windows {
        let finish = start + duration;
        elapsed += (finish - start.max(end)).max(0.);
        end = end.max(finish);
    }
    elapsed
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

fn unfunded_training() -> SimError {
    SimError::InvalidTarget(
        "Optional prerequisite training did not lead to a funded upgrade".into(),
    )
}

/// Discard the entire trial set on a budget violation. Keep the same
/// validation seeds and policy, stepping back only the unaffordable setup.
/// Never mix successes from different campaigns or retry unrelated failures.
type TrialResults<T> = Vec<Result<T, SimError>>;

fn replay_funded<P, T>(
    mut plan: P,
    mut cheaper: impl Iterator<Item = P>,
    run: impl Fn(&P) -> TrialResults<T>,
) -> Result<(P, TrialResults<T>), SimError> {
    loop {
        let results = run(&plan);
        if results
            .iter()
            .any(|r| matches!(r, Err(SimError::Cancelled)))
        {
            return Err(SimError::Cancelled);
        }
        if results
            .iter()
            .any(|r| matches!(r, Err(e) if *e == unfunded_training()))
            && let Some(previous) = cheaper.next()
        {
            plan = previous;
            continue;
        }
        return Ok((plan, results));
    }
}

/// Include the selected campaign's shadow prices, even when a finite
/// training plan with no LP wins the paid comparison.
type ValidatedGuide = (
    GuideStrategy,
    Vec<combat::CombatBlockCandidate>,
    Vec<(String, f64)>,
    usize,
    usize,
);

#[allow(clippy::too_many_arguments)]
pub fn validate_campaign<FP>(
    runner: &SimRunner,
    starting_profile: &PlayerProfile,
    campaign: &CampaignState,
    before_training: &[CampaignState],
    excluded_skills: &BTreeSet<String>,
    mastery_targets: &BTreeMap<String, String>,
    label: String,
    deep: bool,
    compare_direct: bool,
    started: Instant,
    token: &SimJobToken,
    on_progress: &mut FP,
) -> Result<ValidatedGuide, SimError>
where
    FP: FnMut(GuideProgressEvent) + Send,
{
    let num_trials = if !deep {
        1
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
        detail: format!("Preparing route comparisons for {label}"),
        elapsed_ms: started.elapsed().as_millis() as u64,
    });

    // Compare the no-detour baseline and the latest cheaper setup.
    // Intermediate prefixes are retained for affordability failures.
    let mut alternatives: Vec<_> = before_training
        .iter()
        .enumerate()
        .filter(|(i, _)| *i == 0 || *i + 1 == before_training.len())
        .map(|(_, state)| state.clone())
        .collect();
    if compare_direct
        && let Some(direct) = mastery::direct_candidate(
            runner,
            starting_profile,
            campaign,
            excluded_skills,
            mastery_targets,
            token,
        )?
    {
        // A finite combat route can benefit from the same paid upgrades
        // as the LP. Keep the plain route as well, and let paired trials
        // decide whether the purchases are worth their actual setup time.
        if !campaign.unlocks.is_empty()
            && direct.unlocks.is_empty()
            && direct.training.is_empty()
            && !campaign.lp.column_allocations.is_empty()
            && campaign
                .matrix
                .target_levels
                .keys()
                .any(|id| runner.catalog().skills.get(id).is_some_and(|s| s.is_combat))
        {
            let mut upgraded = campaign.clone();
            upgraded.lp = Default::default();
            alternatives.push(upgraded);
        }
        alternatives.push(direct);
    }
    let progress = std::sync::Mutex::new((on_progress, 0usize, 0usize, 0usize, 0.72_f64));
    let notify = |pilot: bool, done: usize, total: usize| {
        let mut state = progress.lock().unwrap_or_else(|e| e.into_inner());
        let done = if pilot {
            if done < state.1 {
                return;
            }
            state.1 = done;
            done
        } else {
            // Workers can arrive out of order. Count under the callback
            // lock and restart the local counter only for a cheaper fallback.
            if done == 0 {
                state.3 = 0;
            } else {
                state.2 += 1;
                state.3 += 1;
            }
            state.3
        };
        let (stage, frac) = if pilot {
            ("Comparing routes", 0.72 + 0.12 * done as f64 / total as f64)
        } else {
            (
                "Validating selected route",
                0.84 + 0.14 * done as f64 / total as f64,
            )
        };
        let frac = state.4.max(frac);
        state.4 = frac;
        (state.0)(GuideProgressEvent {
            stage: stage.into(),
            stage_index: 4,
            stage_total: 4,
            fraction: frac,
            detail: format!(
                "{label} · {done}/{total} {} finished",
                if pilot {
                    "comparison runs"
                } else {
                    "validation runs"
                }
            ),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    };
    let (campaign, policy) = mastery::choose(
        runner,
        starting_profile,
        campaign,
        &alternatives,
        excluded_skills,
        mastery_targets,
        token,
        deep,
        |done, total| notify(true, done, total),
    )?;
    let selected = campaign;
    let cheaper = before_training
        .iter()
        .rev()
        .filter(|p| p.unlocks.len() < selected.unlocks.len());
    let (campaign, results) = replay_funded(campaign, cheaper, |plan| {
        notify(false, 0, num_trials);
        (0..num_trials)
            .into_par_iter()
            .map(|i| {
                let result = run_campaign_trial(
                    runner,
                    starting_profile,
                    plan,
                    excluded_skills,
                    mastery_targets,
                    &policy,
                    VALIDATE_SEED.wrapping_add(i as u64 * 997),
                    true,
                    token,
                );
                notify(false, 1, num_trials);
                result
            })
            .collect()
    })?;
    let (_, pilots, attempts, ..) = progress.into_inner().unwrap_or_else(|e| e.into_inner());

    let mut trials = Vec::with_capacity(num_trials);
    let mut failures = BTreeMap::<String, usize>::new();
    for res in results {
        match res {
            Ok(t) => {
                if !t.completed {
                    let reason = t
                        .warnings
                        .iter()
                        .find(|w| w.contains("finished "))
                        .cloned()
                        .unwrap_or_else(|| "Incomplete activity or goal".into());
                    *failures.entry(reason).or_default() += 1;
                }
                trials.push(t);
            }
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(e) => *failures.entry(e.to_string()).or_default() += 1,
        }
    }
    let mut reasons = failures.into_iter().collect::<Vec<_>>();
    reasons.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    if trials.is_empty() {
        return Err(SimError::InvalidTarget(format!(
            "No valid guide replay. {}",
            reasons.first().map_or("", |(why, _)| why.as_str())
        )));
    }

    trials.sort_by(|a, b| a.total_hours.total_cmp(&b.total_hours));
    let completed = trials.iter().filter(|t| t.completed).count();
    // An errored holdout is still an attempted trial.
    let n = num_trials;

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
        let n = trials.len();
        let mean = trials.iter().map(|t| t.total_hours).sum::<f64>() / n as f64;
        let p10_val = trials[(n as f64 * 0.10).floor() as usize].total_hours;
        let p90_val = trials[((n as f64 * 0.90).floor() as usize).min(n - 1)].total_hours;
        (mean, p10_val, p90_val, n / 2)
    };
    // Keep the headline active/passive/wait measurements on the same
    // population as the ETA. The timeline itself is a real median replay.
    let mean = |measure: fn(&TrialOutput) -> f64| {
        trials
            .iter()
            .filter(|t| completed == 0 || t.completed)
            .map(measure)
            .sum::<f64>()
            / if completed == 0 {
                trials.len()
            } else {
                completed
            } as f64
    };
    let active_hours = mean(|t| t.active_hours);
    let passive_hours = mean(|t| t.passive_hours);
    let wait_hours = mean(|t| t.wait_hours);
    let mut median = trials.swap_remove(pick_idx);
    // The displayed kit and buffers belong to the same replay as the
    // timeline. Price only the median's snapshots, never a different seed.
    let mut combat_setups = Vec::new();
    for (profile, req, label) in median.combat_quotes {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        match combat::plan_combat_block(runner.catalog(), &profile, &req, token) {
            Ok(plan) => {
                if let Some(cand) = plan.candidates.into_iter().next() {
                    if !cand.recommended_stock.items.is_empty() {
                        median.buffers.push(Buffer {
                            label,
                            mean: cand.mean_stock.items.clone(),
                            recommended: cand.recommended_stock.items.clone(),
                            covered: cand.validation.covered,
                            trials: cand.validation.trials,
                            extra_hours: 0.,
                            mean_hours: 0.,
                            prepared_hours: 0.,
                        });
                    }
                    combat_setups.push(cand);
                }
            }
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(e) => median
                .warnings
                .push(format!("No combat supply estimate for {label} ({e})")),
        }
    }
    if completed == 0 {
        median
            .warnings
            .push("No replay completed all goals. Times describe partial progress only.".into());
    } else if completed * 100 < n * 95 {
        median.warnings.push(format!("Only {completed}/{n} replays completed. The ETA averages those finishes and falls below the 95% completion target."));
    }
    if campaign.unlocks.len() < selected.unlocks.len() {
        median.warnings.push("An optional upgrade could not be funded reliably. All trials were rerun with the earlier setup.".into());
    }
    if completed < n {
        for (why, count) in reasons.into_iter().take(3) {
            median
                .warnings
                .push(format!("{count}/{n} replays fell short · {why}"));
        }
    }
    let mut seen = BTreeSet::new();
    median.warnings.retain(|w| seen.insert(w.clone()));

    let unlock_summary = median.applied_unlocks;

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
        let phase = median
            .macro_phases
            .iter()
            .find(|p| first_timed_idx >= p.active_step_start && first_timed_idx < p.active_step_end);
        let phase_id = phase.map_or_else(|| "phase-0".into(), |p| p.id.clone());
        // Match live guide sync. Prerequisite and direct routes can have
        // no LP allocations, and a single required item still matters.
        let consumed: BTreeSet<_> = median.steps[first_timed_idx+1..].iter()
            .flat_map(|s| &s.step.inputs)
            .chain(median.passive_summary.iter().flat_map(|d| &d.supplies_needed))
            .filter_map(|(id,&n)| (n>0).then_some(id))
            .collect();
        let collect_targets: BTreeMap<String, u64> = first
            .step
            .outputs
            .iter()
            .filter(|(id, n)| **n > 0 && consumed.contains(*id))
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
            passive_directives: phase.into_iter().flat_map(|p| &p.passive_directives).take(4).cloned().collect(),
            upcoming_unlock: unlock_summary.first().map(|u| u.label.clone()),
            reason: "First step of the selected route, including the passive work available in this phase.".into(),
        }
    });

    let route = Route {
        label: label.clone(),
        hours: mean_hours,
        next_interaction_hours: what_to_do_next
            .as_ref()
            .map_or(0., |card| card.next_interaction_hours),
        wait_hours,
        manual_switches: median.manual_switches,
        check_ins: median.check_ins,
        setup_hours: super::optional_upgrades(&unlock_summary)
            .map(|u| u.setup_hours)
            .sum(),
        upgrade_count: super::optional_upgrades(&unlock_summary).count(),
        upgrades: super::optional_upgrades(&unlock_summary)
            .map(|u| u.label.clone())
            .collect(),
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
        active_hours,
        passive_hours,
        is_preview: false,
        final_mastery_ranks: median.final_mastery_ranks,
    };

    Ok((
        strategy,
        combat_setups,
        super::top_shadow_items(runner.catalog(), &campaign.lp),
        pilots,
        attempts,
    ))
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
    fn combat_windows_preserve_total_time_column_order_and_short_fights() {
        let cols = [
            super::super::matrix::ActivityColumn {
                action: ColumnAction::Combat {
                    target: CombatTarget::Enemy("test:enemy".into()),
                    loadout: None,
                    stance_skill: "Defence".into(),
                },
                ..Default::default()
            },
            Default::default(),
        ];
        let cap = combat::MAX_DURATION_HOURS;
        let hours = 2. * cap + 0.001;
        let windows = combat_order_windows(&cols, vec![(1, hours), (0, hours), (0, cap)]);
        assert_eq!(windows[0], (1, hours));
        assert_eq!(windows.len(), 5);
        assert_eq!(windows[4], (0, cap));
        assert!(
            windows[1..4]
                .iter()
                .all(|&(i, h)| i == 0 && h > 0.01 && h <= cap)
        );
        assert!((windows[1..4].iter().map(|x| x.1).sum::<f64>() - hours).abs() < 1e-8);
    }

    #[test]
    fn hunting_kit_order_includes_whole_traps_bait_and_unlock_fallbacks() {
        const HUNT: &str = "MelvorBase:Hunting";
        let kit = |xp, inputs: &[(&str, f64)]| super::super::matrix::ActivityColumn {
            xp_per_unit: BTreeMap::from([(HUNT.to_owned(), xp)]),
            inputs_per_unit: inputs.iter().map(|&(k, n)| (k.to_owned(), n)).collect(),
            action: ColumnAction::Skill {
                target: crate::skills::SkillActionTarget::Hunting {
                    animal_id: "animal".into(),
                },
                loadout: SkillLoadout::default(),
                variant_label: String::new(),
            },
            ..Default::default()
        };
        let columns = [
            kit(500., &[("locked", 1.)]),
            kit(200., &[("trap", 1.1), ("bait", 2.1)]),
            kit(100., &[("trap", 1.1)]),
            kit(80., &[]),
            kit(75., &[("also_locked", 1.)]),
        ];
        let mut picks = [0, 1, 2, 3, 4];
        rank_hunting_kits(
            &GameCatalog::default(),
            &columns,
            &mut picks,
            200.,
            |order| {
                if order.contains_key("bait") {
                    assert_eq!(order["trap"], 2);
                    assert_eq!(order["bait"], 3);
                    Some(2.)
                } else if order.contains_key("trap") {
                    assert_eq!(order["trap"], 3);
                    Some(0.1)
                } else {
                    order.is_empty().then_some(0.)
                }
            },
        );
        assert_eq!(picks, [2, 3, 1, 0, 4]);
    }

    #[test]
    fn funding_a_trap_clears_stale_bait_and_trapless_mode() {
        let catalog = GameCatalog::default();
        let mut p = PlayerProfile::default();
        let skill = "MelvorBase:Hunting";
        let slot = |id| ConsumableSlotConfig::new(id, DepletionMode::SelfSustain);
        let previous = SkillLoadout {
            trapless_enabled: true,
            bait: Some(slot("test:OldBait")),
            ..Default::default()
        };
        p.skill_loadouts.insert(skill.into(), previous);
        p.owned_pool.set_bank_quantity("test:OldBait", 3);
        p.owned_pool.set_bank_quantity("test:Snare", 3);
        let order = SkillLoadout {
            trap: Some(slot("test:Snare")),
            bait: Some(slot("test:Bait")),
            ..Default::default()
        };
        let funded = |p: &PlayerProfile| {
            sanitize_loadout_for_ledger(&catalog, p, skill, &BTreeSet::new(), Some(&order))
        };
        let bare = funded(&p);
        assert!(!bare.trapless_enabled);
        assert!(bare.bait.is_none());
        assert_eq!(
            crate::mastery::supplies::hunting_kit_name(&catalog, &bare),
            "Snare"
        );
        p.owned_pool.set_bank_quantity("test:Bait", 1);
        let stocked = funded(&p);
        assert_eq!(
            crate::mastery::supplies::hunting_kit_name(&catalog, &stocked),
            "Snare · Bait"
        );
        assert_eq!(stocked.bait.unwrap().depletion_mode, DepletionMode::Deplete);
    }

    #[test]
    fn funding_food_does_not_reenable_the_previous_fights_prayers() {
        let mut p = PlayerProfile::default();
        p.skill_loadouts
            .entry(COMBAT.into())
            .or_default()
            .prayers
            .insert("slot".into(), "old".into());
        let mut order = SkillLoadout::default();
        refresh_combat_order(&GameCatalog::default(), &p, &BTreeSet::new(), &mut order);
        assert!(order.prayers.is_empty());
    }

    #[test]
    fn unfunded_upgrade_replays_all_seeds_on_the_last_viable_setup() {
        let (selected, results) = replay_funded(3, [2, 1, 0].into_iter(), |&plan| {
            vec![
                Ok(plan),
                if plan > 1 {
                    Err(unfunded_training())
                } else {
                    Ok(plan)
                },
            ]
        })
        .unwrap();
        assert_eq!(selected, 1);
        assert_eq!(results, [Ok(1), Ok(1)]);

        let (selected, results) = replay_funded(3, [2].into_iter(), |&plan| {
            vec![Ok(plan), Err(SimError::UnsafeRoute("unsafe".into()))]
        })
        .unwrap();
        assert_eq!(selected, 3);
        assert!(matches!(results[1], Err(SimError::UnsafeRoute(_))));
        let cancelled = replay_funded(3, [2].into_iter(), |&plan| {
            vec![Ok(plan), Err(unfunded_training()), Err(SimError::Cancelled)]
        });
        assert_eq!(cancelled, Err(SimError::Cancelled));
    }

    #[test]
    fn combat_chapters_follow_the_goal_even_when_cooking_levels_first() {
        let mut catalog = GameCatalog::default();
        let mut chapter = GuidePhase {
            kind: "Combat".into(),
            ..Default::default()
        };
        for name in ["Cooking", "Defence", "Hitpoints", "Slayer"] {
            let id = format!("MelvorBase:{name}");
            catalog.skills.insert(
                id.clone(),
                mi2_data::Skill {
                    id: id.clone(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: name != "Cooking",
                    requirements: vec![],
                },
            );
            chapter.skills_advanced.insert(id, (1, 2));
        }
        chapter
            .target_checkpoints
            .insert("MelvorBase:Slayer".into(), 2);
        assert_eq!(
            main_phase_skill(&catalog, &chapter).unwrap(),
            "MelvorBase:Slayer"
        );
        chapter.target_checkpoints.clear();
        assert_eq!(
            main_phase_skill(&catalog, &chapter).unwrap(),
            "MelvorBase:Hitpoints"
        );
    }

    #[test]
    fn passive_time_counts_disjoint_jobs_and_overlaps_once() {
        let windows = [(10., 3.), (2., 4.), (4., 4.), (3., 1.), (8., 0.)];
        assert_eq!(elapsed_union(windows.into_iter()), 9.);
    }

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
    fn repeatable_shop_funds_only_from_free_new_surplus() {
        let Some(catalog) = super::super::game::real_catalog() else {
            return;
        };
        let water = "MelvorBase:BucketofWater";
        let bar = "MelvorBase:IronBar";
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity(bar, 100);
        let mut campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix: super::super::matrix::ActivityMatrix {
                allow_sell_surplus: true,
                columns: vec![super::super::matrix::ActivityColumn {
                    action: ColumnAction::ShopBuy {
                        purchase_id: water.into(),
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
            overlay: Default::default(),
            lp: Default::default(),
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };
        // The original 100 bars were spent before a new batch was made.
        profile.owned_pool.set_bank_quantity(bar, 2);
        let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
        let mut produced = BTreeMap::from([(bar.into(), 2)]);
        let mut allowance = produced.clone();
        let applied = BTreeSet::new();
        sell_surplus_for_gp(
            catalog,
            &campaign,
            &applied,
            &produced.clone(),
            &mut ledger,
            &mut produced,
            &mut allowance,
            5,
        );
        assert!(
            ledger.steps.is_empty(),
            "do not sell the inputs of the purchase"
        );
        let mut remaining = BTreeMap::from([(0usize, 1u64)]);
        for enabled in [false, true] {
            campaign.matrix.allow_sell_surplus = enabled;
            execute_ready_instants(
                catalog,
                &campaign,
                &BTreeSet::new(),
                &mut ledger,
                &mut remaining,
                &applied,
                &mut allowance,
                &mut produced,
                &mut Xoshiro256PlusPlus::seed_from_u64(1),
            );
            assert_eq!(
                ledger.profile.owned_pool.bank_quantity(water),
                u64::from(enabled)
            );
            assert_eq!(remaining[&0], u64::from(!enabled));
        }
        assert_eq!(ledger.steps.len(), 2);
        assert_eq!(ledger.profile.owned_pool.bank_quantity(bar), 1);
        assert_eq!(produced[bar], 1);
        assert_eq!(allowance[bar], 1);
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
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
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
            &BTreeSet::new(),
            &mut BTreeMap::new(),
            &mut newly_produced,
            &mut rng,
        );
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Bones"), 0);
        assert_eq!(
            ledger.profile.owned_pool.currency(PRAYER_POINTS),
            100,
            "4 bones at 20 * 1.25 = 25 PP each must grant 100 PP"
        );

        // An earlier paid fight met the Prayer target and supplied the
        // bones for a separate recipe. Neither bury nor replace them.
        let mut campaign = campaign;
        campaign.matrix.target_levels.insert(PRAYER.into(), 2);
        campaign.matrix.columns[0]
            .currency_net_per_unit
            .insert(PRAYER_POINTS.into(), 25.);
        campaign
            .matrix
            .columns
            .push(super::super::matrix::ActivityColumn {
                inputs_per_unit: BTreeMap::from([("test:Bones".into(), 2.)]),
                ..Default::default()
            });
        campaign.lp.column_allocations = vec![(0, 4.), (1, 2.)];
        let fight = super::super::matrix::ActivityColumn {
            xp_per_unit: BTreeMap::from([("Defence".into(), 10.)]),
            outputs_per_unit: BTreeMap::from([("test:Bones".into(), 1.)]),
            currency_net_per_unit: BTreeMap::from([(GOLD.into(), 42.)]),
            ..Default::default()
        };
        ledger.profile.owned_pool.set_bank_quantity("test:Bones", 4);
        assert!(!redundant_bone_fight(&campaign, &ledger.profile, &fight));
        ledger.profile.set_skill_level(PRAYER, 2);
        remaining_instants.insert(0, 4);
        execute_ready_instants(
            &catalog,
            &campaign,
            &BTreeSet::new(),
            &mut ledger,
            &mut remaining_instants,
            &BTreeSet::new(),
            &mut BTreeMap::new(),
            &mut newly_produced,
            &mut rng,
        );
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Bones"), 4);
        assert_eq!(ledger.profile.owned_pool.currency(PRAYER_POINTS), 100);
        assert_eq!(remaining_instants[&0], 0);
        assert!(redundant_bone_fight(&campaign, &ledger.profile, &fight));
        ledger.profile.owned_pool.set_bank_quantity("test:Bones", 3);
        assert!(!redundant_bone_fight(&campaign, &ledger.profile, &fight));
        ledger.profile.owned_pool.set_bank_quantity("test:Bones", 4);
        campaign
            .overlay
            .extra_currency_costs
            .insert(GOLD.into(), 1.);
        assert!(!redundant_bone_fight(&campaign, &ledger.profile, &fight));
        campaign.overlay.extra_currency_costs.clear();
        campaign.matrix.target_levels.insert("Defence".into(), 2);
        assert!(!redundant_bone_fight(&campaign, &ledger.profile, &fight));
    }

    #[test]
    fn combat_chunk_food_restock_survives_underestimated_probe_while_oneshot_rejects() {
        use mi2_data::{
            Attack, AttackChance, ComponentModifier, DropPool, Enemy, FishingLocation,
            FishingRecipe, FoodCapability, MasteryGuildBonus, MasteryGuildBonusRewards,
            ModifierBundle, StatKey, WeightedItemDrop,
        };
        use serde_json::json;

        const HP: &str = "MelvorBase:Hitpoints";
        const ATK: &str = "MelvorBase:Attack";
        const STR: &str = "MelvorBase:Strength";
        const DEF: &str = "MelvorBase:Defence";
        const FISH: &str = "MelvorBase:Fishing";

        let mut catalog = GameCatalog::default();
        for (id, name, is_combat) in [
            (COMBAT, "Combat", true),
            (HP, "Hitpoints", true),
            (ATK, "Attack", true),
            (STR, "Strength", true),
            (DEF, "Defence", true),
            (FISH, "Fishing", false),
        ] {
            catalog.skills.insert(
                id.into(),
                mi2_data::Skill {
                    id: id.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat,
                    requirements: vec![],
                },
            );
        }
        catalog.attack_stances.insert(
            "test:Slash".into(),
            AttackStance {
                id: "test:Slash".into(),
                display_name: "Slash".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![
                    DamageExperienceGain {
                        skill_id: ATK.into(),
                        experience_per_damage: 0.4,
                    },
                    DamageExperienceGain {
                        skill_id: HP.into(),
                        experience_per_damage: 0.133,
                    },
                ],
                bonuses: None,
            },
        );
        catalog.items.insert(
            "test:FastFish".into(),
            Item {
                id: "test:FastFish".into(),
                display_name: "Fast Fish".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 5,
                },
                capabilities: ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: 50,
                        bonuses_component: None,
                        bonuses: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.fishing_locations.insert(
            "test:Pond".into(),
            FishingLocation {
                id: "test:Pond".into(),
                display_name: "Pond".into(),
                icon: String::new(),
                requirements: vec![],
                display_requirements: vec![],
                priority_requirements: vec![],
            },
        );
        catalog.fishing_recipes.insert(
            "test:FastFishRecipe".into(),
            FishingRecipe {
                id: "test:FastFishRecipe".into(),
                display_name: "Fast Fish".into(),
                icon: String::new(),
                location: "test:Pond".into(),
                subcategory: None,
                base_experience: 10.0,
                base_min_interval: 1_500.0,
                base_max_interval: 2_000.0,
                fish_chance: 1.0,
                junk_item: None,
                random_products: vec![WeightedItemDrop {
                    item_id: "test:FastFish".into(),
                    min_quantity: 5,
                    max_quantity: 5,
                    weight: 100.0,
                }],
                special_products: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mk_attack = |id: &str, dmg: u64| Attack {
            id: id.into(),
            display_name: id.into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 100,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": dmg } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        };
        catalog
            .attacks
            .insert("test:SafeHit".into(), mk_attack("test:SafeHit", 40));
        catalog
            .attacks
            .insert("test:OneshotHit".into(), mk_attack("test:OneshotHit", 900));

        let mk_enemy = |id: &str, attack_id: &str| Enemy {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            levels: BTreeMap::from([
                (HP.into(), 30),
                (ATK.into(), 10),
                (STR.into(), 10),
                (DEF.into(), 1),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2_400.0)]),
                ..Default::default()
            },
            damage_type: None,
            element: None,
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: attack_id.into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        };
        catalog.enemies.insert(
            "test:SustainedDummy".into(),
            mk_enemy("test:SustainedDummy", "test:SafeHit"),
        );
        catalog.enemies.insert(
            "test:OneshotBoss".into(),
            mk_enemy("test:OneshotBoss", "test:OneshotHit"),
        );
        catalog.mastery_guild_bonuses.insert(
            "test:AutoEat".into(),
            MasteryGuildBonus {
                id: "test:AutoEat".into(),
                skill_id: Some(COMBAT.into()),
                display_name: "Auto Eat".into(),
                requirements: vec![],
                custom_description: None,
                rewards: MasteryGuildBonusRewards {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:CombatFood".into(),
                                    name: "AutoEatThreshold".into(),
                                },
                                value: 0.4,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:CombatFood".into(),
                                    name: "AutoEatLimit".into(),
                                },
                                value: 0.8,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:CombatFood".into(),
                                    name: "AutoEatEfficiency".into(),
                                },
                                value: 1.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        ..Default::default()
                    }),
                },
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.mastery_guild_bonuses.insert("test:AutoEat".into());
        profile.set_skill_level(HP, 50); // 500 max HP, auto-eat threshold = 200 HP (> 40, < 900)
        profile.set_skill_level(ATK, 50);
        profile.set_skill_level(STR, 50);
        profile.set_skill_level(DEF, 50);
        profile.set_skill_level(FISH, 50);
        profile.owned_pool.set_bank_quantity("test:FastFish", 2); // tiny initial stock!
        let lo = SkillLoadout {
            attack_stance: Some("test:Slash".into()),
            food: Some(ConsumableSlotConfig::new(
                "test:FastFish",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        profile.skill_loadouts.insert(COMBAT.into(), lo.clone());

        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let token = SimJobToken::new();

        // 1. Safe sustained enemy with a severely underestimated LP food burn over 12h:
        //    chunked refill + food-exhaustion retry must legally fish more FastFish and finish
        //    with zero deaths across ~12h of combat.
        let safe_col = super::super::matrix::ActivityColumn {
            id: "combat:test:SustainedDummy".into(),
            label: "Sustained Dummy".into(),
            primary_skill_id: Some(COMBAT.into()),
            action: ColumnAction::Combat {
                target: CombatTarget::Enemy("test:SustainedDummy".into()),
                stance_skill: ATK.into(),
                loadout: Some(lo.clone()),
            },
            inputs_per_unit: BTreeMap::from([("test:FastFish".into(), 0.05)]), // 100x underestimate!
            ..Default::default()
        };
        let safe_campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix: super::super::matrix::ActivityMatrix {
                columns: vec![safe_col],
                use_bank_stock: true,
                target_levels: BTreeMap::from([(ATK.into(), 50)]),
                ..Default::default()
            },
            overlay: super::super::lp::LpOverlay::default(),
            lp: super::super::lp::LpSolution {
                column_allocations: vec![(0, 12.0)],
                ..Default::default()
            },
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };
        let res = run_campaign_trial(
            &runner,
            &profile,
            &safe_campaign,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &mastery::Policy::default(),
            7,
            false,
            &token,
        )
        .expect("safe multi-hour combat must stock food before fighting");
        let combat_steps: Vec<_> = res
            .steps
            .iter()
            .filter(|s| s.step.activity_id == "combat:test:SustainedDummy")
            .collect();
        assert_eq!(
            combat_steps.len(),
            1,
            "safe 12h combat must execute as ONE continuous session (no artificial chunk splits)"
        );
        assert!(
            !combat_steps[0].step.setup_key.is_empty(),
            "combat step must record serialized loadout setup_key for AFK switch accounting"
        );
        assert!(
            combat_steps[0].step.sub_actions > 0,
            "the sustained combat step must report the player's attacks"
        );
        let combat_hours: f64 = combat_steps.iter().map(|s| s.step.active_hours).sum();
        assert!(
            combat_hours >= 11.9,
            "expected ~12h of continuous safe combat, got {combat_hours:.3}h"
        );
        assert!(
            res.steps.iter().any(|s| s.step.skill_id == FISH),
            "expected legal Fishing restock step(s) to supply food before continuous combat"
        );

        // 2. Multi-hit attrition without Auto-Eat (no healing, 40 dmg/hit vs 100 HP):
        //    pre-fight safety blocks it so zero combat steps are committed.
        let mut no_autoeat_profile = profile.clone();
        no_autoeat_profile.mastery_guild_bonuses.clear();
        no_autoeat_profile.set_skill_level(HP, 10); // 100 max HP
        no_autoeat_profile
            .owned_pool
            .set_bank_quantity("test:FastFish", 0);
        let no_autoeat_lo = SkillLoadout {
            attack_stance: Some("test:Slash".into()),
            ..Default::default()
        };
        no_autoeat_profile
            .skill_loadouts
            .insert(COMBAT.into(), no_autoeat_lo.clone());
        let attrition_col = super::super::matrix::ActivityColumn {
            id: "combat:test:SustainedDummy".into(),
            label: "Sustained Dummy".into(),
            primary_skill_id: Some(COMBAT.into()),
            action: ColumnAction::Combat {
                target: CombatTarget::Enemy("test:SustainedDummy".into()),
                stance_skill: ATK.into(),
                loadout: Some(no_autoeat_lo),
            },
            ..Default::default()
        };
        let attrition_campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: no_autoeat_profile.clone(),
            matrix: super::super::matrix::ActivityMatrix {
                columns: vec![attrition_col],
                use_bank_stock: false,
                target_levels: BTreeMap::from([(ATK.into(), 50)]),
                ..Default::default()
            },
            overlay: super::super::lp::LpOverlay::default(),
            lp: super::super::lp::LpSolution {
                column_allocations: vec![(0, 12.0)],
                ..Default::default()
            },
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };
        let no_autoeat_res = run_campaign_trial(
            &runner,
            &no_autoeat_profile,
            &attrition_campaign,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &mastery::Policy::default(),
            7,
            false,
            &token,
        )
        .expect("unsafe no-Auto-Eat column must skip cleanly without committing lethal combat");
        assert!(
            !no_autoeat_res
                .steps
                .iter()
                .any(|s| s.step.activity_id == "combat:test:SustainedDummy"),
            "no-Auto-Eat attrition fight must never commit combat"
        );

        // 3. Auto-Eat enabled (passes pre-fight one-shot check) with finite food that cannot be
        //    replenished (Fishing excluded): continuous replay runs out of food, retry observes
        //    after_hp <= before_hp, and returns Err(SimError::UnsafeRoute) with zero free healing.
        let excluded_fish = BTreeSet::from([FISH.to_string()]);
        let starved_res = run_campaign_trial(
            &runner,
            &profile,
            &safe_campaign,
            &excluded_fish,
            &BTreeMap::new(),
            &mastery::Policy::default(),
            7,
            false,
            &token,
        );
        assert!(
            matches!(starved_res, Err(SimError::UnsafeRoute(_))),
            "unreplenishable food exhaustion must fail with UnsafeRoute, got {:?}",
            starved_res.err()
        );

        // 4. Genuinely one-shot lethal enemy (900 dmg vs 500 HP): pre-fight worst-case safety
        //    check must block any combat step from executing against OneshotBoss.
        let unsafe_col = super::super::matrix::ActivityColumn {
            id: "combat:test:OneshotBoss".into(),
            label: "Oneshot Boss".into(),
            primary_skill_id: Some(COMBAT.into()),
            action: ColumnAction::Combat {
                target: CombatTarget::Enemy("test:OneshotBoss".into()),
                stance_skill: ATK.into(),
                loadout: Some(lo),
            },
            inputs_per_unit: BTreeMap::from([("test:FastFish".into(), 10.0)]),
            ..Default::default()
        };
        let unsafe_campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix: super::super::matrix::ActivityMatrix {
                columns: vec![unsafe_col],
                use_bank_stock: true,
                target_levels: BTreeMap::from([(ATK.into(), 50)]),
                ..Default::default()
            },
            overlay: super::super::lp::LpOverlay::default(),
            lp: super::super::lp::LpSolution {
                column_allocations: vec![(0, 4.0)],
                ..Default::default()
            },
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };
        let unsafe_res = run_campaign_trial(
            &runner,
            &profile,
            &unsafe_campaign,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &mastery::Policy::default(),
            7,
            false,
            &token,
        )
        .expect("unsafe future-epoch column should skip cleanly without committing lethal combat");
        assert!(
            !unsafe_res
                .steps
                .iter()
                .any(|s| s.step.activity_id == "combat:test:OneshotBoss"),
            "oneshot-lethal enemy must never be fought or committed"
        );
    }

    #[test]
    fn subsumed_higher_mastery_rank_satisfies_guide_trial_without_extra_work() {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Fishing".into(),
            mi2_data::Skill {
                id: "MelvorBase:Fishing".into(),
                display_name: "Fishing".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.mastery_guild_ranks.insert(
            "MelvorBase:ApprenticeAngler".into(),
            mi2_data::MasteryGuildRank {
                id: "MelvorBase:ApprenticeAngler".into(),
                display_name: "Apprentice Angler".into(),
                skill_id: Some("MelvorBase:Fishing".into()),
                point_percent_required: 0.05,
            },
        );
        catalog.mastery_guild_ranks.insert(
            "MelvorBase:SkilledAngler".into(),
            mi2_data::MasteryGuildRank {
                id: "MelvorBase:SkilledAngler".into(),
                display_name: "Skilled Angler".into(),
                skill_id: Some("MelvorBase:Fishing".into()),
                point_percent_required: 0.20,
            },
        );
        let mut profile = PlayerProfile::default();
        profile.unlock_mastery_guild_rank("MelvorBase:Fishing", "MelvorBase:SkilledAngler");

        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix: super::super::matrix::ActivityMatrix {
                use_bank_stock: true,
                ..Default::default()
            },
            overlay: super::super::lp::LpOverlay::default(),
            lp: super::super::lp::LpSolution::default(),
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };
        let mastery_targets = BTreeMap::from([(
            "MelvorBase:Fishing".into(),
            "MelvorBase:ApprenticeAngler".into(),
        )]);
        let policy = mastery::Policy {
            order: vec!["MelvorBase:Fishing".into()],
            ..Default::default()
        };
        let out = run_campaign_trial(
            &runner,
            &profile,
            &campaign,
            &BTreeSet::new(),
            &mastery_targets,
            &policy,
            11,
            false,
            &SimJobToken::new(),
        )
        .expect("subsumed mastery rank trial succeeds");
        assert!(
            out.completed,
            "higher owned rank must satisfy lower target rank, warnings={:?}",
            out.warnings
        );
        assert!(out.steps.is_empty(), "must not run extra mastery steps");
        assert!(out.warnings.is_empty());
    }

    #[test]
    fn sync_newly_produced_steps_debits_consumed_inputs_before_surplus_sale() {
        let mut newly_produced = BTreeMap::from([("test:Ore".into(), 100u64)]);
        let steps = vec![PlanStep {
            mastery: None,
            step: TimedStep {
                inputs: BTreeMap::from([("test:Ore".into(), 100u64)]),
                outputs: BTreeMap::from([("test:Bar".into(), 50u64)]),
                complete: true,
                ..Default::default()
            },
            start_hours: 0.0,
            finish_hours: 1.0,
            wait_hours: 0.0,
            next_interaction_hours: 0.0,
            bank_withdrawals: BTreeMap::new(),
            passive_slots: 0,
            leftovers: BTreeMap::new(),
            required_outputs: BTreeMap::new(),
        }];
        sync_newly_produced_steps(&steps, 0, &mut newly_produced);
        assert_eq!(
            newly_produced.get("test:Ore").copied().unwrap_or(0),
            0,
            "consumed inputs must be debited so starting bank stock cannot be sold"
        );
        assert_eq!(newly_produced.get("test:Bar").copied().unwrap_or(0), 50);
    }

    #[test]
    fn main_lp_loop_skips_unowned_synergy_column_and_gear_unlock_charges_zero_phantom_hours() {
        use super::super::beam::AcceptedUnlock;
        use super::super::unlocks::{CampaignUnlock, UnlockKind};
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Mining".into(),
            mi2_data::Skill {
                id: "MelvorBase:Mining".into(),
                display_name: "Mining".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.toolbelt_slots.insert(
            "MelvorBase:Pickaxe".into(),
            mi2_data::ToolbeltSlot {
                id: "MelvorBase:Pickaxe".into(),
                display_name: "Pickaxe".into(),
                skill_id: Some("MelvorBase:Mining".into()),
                fits_type: "MelvorBase:Pickaxe".into(),
                unlock_requirements: vec![],
            },
        );
        let mk_item = |id: &str, name: &str| mi2_data::Item {
            id: id.into(),
            display_name: name.into(),
            display_name_plural: None,
            icon: String::new(),
            description: None,
            sells_for: mi2_data::CurrencyQty {
                currency_id: GOLD.into(),
                quantity: 0,
            },
            bank_tags: vec![],
            capabilities: mi2_data::ItemCapabilities {
                toolbelt: Some(mi2_data::ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Pickaxe".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            ignore_completion: false,
        };
        catalog.items.insert(
            "test:SynergyPick".into(),
            mk_item("test:SynergyPick", "Synergy Pick"),
        );
        catalog.items.insert(
            "test:OwnedPick".into(),
            mk_item("test:OwnedPick", "Owned Pick"),
        );
        catalog.mining_recipes.insert(
            "test:Copper".into(),
            mi2_data::MiningRecipe {
                id: "test:Copper".into(),
                display_name: "Copper".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                base_product_chance: 1.0,
                product: mi2_data::ItemQty {
                    item_id: "test:CopperOre".into(),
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
        let mut profile = PlayerProfile::default();
        // Owns OwnedPick (for GearEquip test), does NOT own SynergyPick!
        profile.owned_pool.set_bank_quantity("test:OwnedPick", 1);

        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let syn_uid = "gear|MelvorBase:Mining|MelvorBase:Pickaxe|test:SynergyPick".to_string();
        let syn_col = super::super::matrix::ActivityColumn {
            id: "mine:copper:synergy".into(),
            label: "Mine Copper · Synergy Pick".into(),
            primary_skill_id: Some("MelvorBase:Mining".into()),
            requires_unlock_id: Some(syn_uid.clone()),
            synergy_tag: Some("Synergy Pick".into()),
            action: ColumnAction::Skill {
                target: crate::skills::SkillActionTarget::Mining {
                    recipe_id: "test:Copper".into(),
                },
                loadout: SkillLoadout::default(),
                variant_label: "Synergy Pick".into(),
            },
            ..Default::default()
        };
        let gear_unlock = AcceptedUnlock {
            unlock: CampaignUnlock {
                id: "gear:owned_pick".into(),
                kind: UnlockKind::Gear,
                label: "Equip Owned Pick".into(),
                affected_skills: BTreeSet::from(["MelvorBase:Mining".into()]),
                item_costs: BTreeMap::new(),
                currency_costs: BTreeMap::new(),
                prereq_levels: BTreeMap::new(),
                // Stage 2 heuristic setup estimate that must NOT be charged when already owned!
                direct_setup_hours: 10.0,
                extra_passive_slots: BTreeMap::new(),
                extra_passive_bucket_slots: BTreeMap::new(),
                enables_columns: BTreeSet::new(),
                unblocks_deficit: false,
                effect: UnlockEffect::GearEquip {
                    skill_id: "MelvorBase:Mining".into(),
                    item_id: "test:OwnedPick".into(),
                    slot_id: "MelvorBase:Pickaxe".into(),
                    is_toolbelt: true,
                    is_food: false,
                },
            },
            required: false,
            setup_hours: 0.0,
            saved_hours: 20.0,
            net_hours: 20.0,
        };
        let mut overlay = super::super::lp::LpOverlay::default();
        overlay.enabled_unlocks.insert(syn_uid);
        let campaign = CampaignState {
            setup_budget: super::super::access::SetupBudget {
                count: 1,
                hours: 1.0,
            },
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix: super::super::matrix::ActivityMatrix {
                columns: vec![syn_col],
                use_bank_stock: true,
                target_levels: BTreeMap::from([("MelvorBase:Mining".into(), 1)]),
                ..Default::default()
            },
            overlay,
            lp: super::super::lp::LpSolution {
                column_allocations: vec![(0, 1.0)],
                ..Default::default()
            },
            unlocks: vec![gear_unlock],
            applied_ids: BTreeSet::from(["gear:owned_pick".into()]),
        };
        let out = run_campaign_trial(
            &runner,
            &profile,
            &campaign,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &mastery::Policy::default(),
            17,
            false,
            &SimJobToken::new(),
        )
        .expect("trial succeeds");
        assert!(
            !out.steps
                .iter()
                .any(|s| s.step.label.contains("Synergy Pick")),
            "main LP loop must skip unowned synergy column instead of mislabeling steps: {:?}",
            out.steps.iter().map(|s| &s.step.label).collect::<Vec<_>>()
        );
        assert!(out.synergy_highlights.is_empty());
        assert!(
            out.active_hours < 0.01,
            "owned GearEquip unlock must charge 0.0 phantom hours (not direct_setup_hours=10.0), got {}h",
            out.active_hours
        );
    }

    #[test]
    fn w5_advance_elapsed_after_passives_ages_untouched_and_early_finishing_written_plots_once() {
        let mut catalog = GameCatalog::default();
        for cat in ["cat:Allot", "cat:Flower"] {
            catalog.farming_categories.insert(
                cat.into(),
                mi2_data::FarmingCategory {
                    id: cat.into(),
                    display_name: cat.into(),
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
        }
        catalog.farming_plots.insert(
            "plot:written".into(),
            mi2_data::FarmingPlot {
                id: "plot:written".into(),
                display_name: "Written".into(),
                category: "cat:Allot".into(),
                costs: mi2_data::CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_plots.insert(
            "plot:untouched".into(),
            mi2_data::FarmingPlot {
                id: "plot:untouched".into(),
                display_name: "Untouched".into(),
                category: "cat:Flower".into(),
                costs: mi2_data::CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "test:WrittenFlower".into(),
            mi2_data::FarmingRecipe {
                id: "test:WrittenFlower".into(),
                display_name: "WrittenFlower".into(),
                icon: String::new(),
                category: "cat:Allot".into(),
                base_experience: 10.0,
                base_interval: 3_600_000.0,
                product: mi2_data::ItemQty {
                    item_id: "test:P".into(),
                    quantity: 1,
                },
                ingredients: mi2_data::CostBundle::default(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: mi2_data::CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 18_000_000.0, // 5h = 5 * 216_000 ticks
                bonuses_when_grown: Some(mi2_data::ModifierBundle::default()),
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile::default();
        profile.afk_schedule = mi2_data::profile::AfkSchedule::Continuous;
        profile.farming.unlocked_plots.insert("plot:written".into());
        profile
            .farming
            .unlocked_plots
            .insert("plot:untouched".into());
        // Pre-existing untouched bonus plot with 5h ticks at t=0.
        profile.farming.plot_assignments.insert(
            "plot:untouched".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:WrittenFlower".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        profile
            .farming
            .bonus_ticks_left
            .insert("plot:untouched".into(), 5 * 216_000);
        let profile_before = profile.clone();
        // Simulate that `finish_passive_chunk` wrote `plot:written` finishing at t_f=2.0h
        // with 4h remaining bonus ticks, while another lane ran until end_h=3.0h.
        let mut ledger = Ledger::new(profile, mi2_data::profile::AfkSchedule::Continuous);
        let mut res = crate::passive::PassiveTrialOutcome::default();
        res.successor_plots.insert(
            "plot:written".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:WrittenFlower".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        res.successor_bonus_ticks_left
            .insert("plot:written".into(), 4 * 216_000);
        ledger.credit_passive(&catalog, res);
        let dirs = vec![PassiveDirective {
            lane: "Farming".into(),
            activity_id: "farming:test:WrittenFlower".into(),
            label: "WrittenFlower".into(),
            slots: 1,
            start_hours: 0.0,
            duration_hours: 2.0,
            supplies_needed: BTreeMap::new(),
            expected_outputs: BTreeMap::new(),
            expected_xp: 10.0,
            note: String::new(),
        }];
        advance_elapsed_after_passives(&catalog, &mut ledger, &profile_before, &dirs, 3.0);

        assert!((ledger.elapsed_hours - 3.0).abs() < 1e-9);
        // Untouched plot aged across [0.0, 3.0] -> 5h - 3h = 2h ticks left.
        assert_eq!(
            ledger
                .profile
                .farming
                .bonus_ticks_left
                .get("plot:untouched"),
            Some(&(2 * 216_000))
        );
        // Written plot finished at t_f=2.0 and aged ONLY across [2.0, 3.0] (1h), NOT [0.0, 3.0] (3h)!
        assert_eq!(
            ledger.profile.farming.bonus_ticks_left.get("plot:written"),
            Some(&(3 * 216_000))
        );
    }

    #[test]
    fn w5_stage3_combat_keeps_prayers_when_prayer_is_only_extra_skill_target() {
        use mi2_data::acquisition::AcquisitionIndex;
        use mi2_data::{
            AttackStance, CombatArea, Currency, CurrencyQty, DamageExperienceGain, Enemy, Prayer,
            PrayerSlot, Skill, WeaponType,
        };

        let mut catalog = GameCatalog::default();
        for (id, name) in [
            ("MelvorBase:Attack", "Attack"),
            ("MelvorBase:Hitpoints", "Hitpoints"),
            (PRAYER, "Prayer"),
        ] {
            catalog.skills.insert(
                id.into(),
                Skill {
                    id: id.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: true,
                    requirements: vec![],
                },
            );
        }
        for (id, name) in [(GOLD, "GP"), (PRAYER_POINTS, "Prayer Points")] {
            catalog.currencies.insert(
                id.into(),
                Currency {
                    id: id.into(),
                    display_name: name.into(),
                    display_name_short: name.into(),
                    icon: String::new(),
                    display_priority: 0,
                },
            );
        }
        catalog.attack_stances.insert(
            "MelvorBase:Attack".into(),
            AttackStance {
                id: "MelvorBase:Attack".into(),
                display_name: "Attack".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: "MelvorBase:CrushDefenceBonus".into(),
                accuracy_stat: "MelvorBase:CrushAttackBonus".into(),
                bonuses: None,
                experience_gain: vec![DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 0.4,
                }],
            },
        );
        catalog.weapon_types.insert(
            "MelvorBase:Melee".into(),
            WeaponType {
                id: "MelvorBase:Melee".into(),
                display_name: "Unarmed".into(),
                stances: vec!["MelvorBase:Attack".into()],
            },
        );
        catalog.prayer_slots.insert(
            "MelvorBase:PrayerSlot1".into(),
            PrayerSlot {
                id: "MelvorBase:PrayerSlot1".into(),
                fits_type: "MelvorBase:Prayer".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.prayers.insert(
            "test:Burst".into(),
            Prayer {
                id: "test:Burst".into(),
                display_name: "Burst".into(),
                icon: String::new(),
                fits_in_slot: "MelvorBase:Prayer".into(),
                bonuses: None,
                cost: CurrencyQty {
                    currency_id: PRAYER_POINTS.into(),
                    quantity: 5,
                },
                consumes_on: None,
                unlock_requirements: vec![],
            },
        );
        catalog.enemies.insert(
            "test:Slime".into(),
            Enemy {
                id: "test:Slime".into(),
                display_name: "Slime".into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 2)]),
                stats: Default::default(),
                damage_type: None,
                element: None,
                stances: vec![],
                drops: Default::default(),
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.combat_areas.insert(
            "area:Meadow".into(),
            CombatArea {
                id: "area:Meadow".into(),
                display_name: "Meadow".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["test:Slime".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.items.insert(
            "test:Food".into(),
            mi2_data::Item {
                id: "test:Food".into(),
                display_name: "Food".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    food: Some(mi2_data::FoodCapability {
                        base_healing: 50,
                        bonuses: None,
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.shop_purchases.insert(
            "shop:PrayerGate".into(),
            mi2_data::ShopPurchase {
                id: "shop:PrayerGate".into(),
                display_name: "Prayer Gate".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: mi2_data::ShopProvides {
                    items: vec![],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: mi2_data::CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![mi2_data::requirements::Requirement {
                    is_or: false,
                    kind: mi2_data::requirements::RequirementKind::Level {
                        skill_id: PRAYER.into(),
                        level: 2,
                    },
                }],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Attack", 30);
        profile.set_skill_level("MelvorBase:Hitpoints", 30);
        profile.set_skill_level(PRAYER, 1);
        profile.owned_pool.set_currency(PRAYER_POINTS, 5_000);
        profile.owned_pool.set_bank_quantity("test:Food", 500);
        let mut combat_lo = SkillLoadout {
            attack_stance: Some("MelvorBase:Attack".into()),
            food: Some(mi2_data::profile::ConsumableSlotConfig::new(
                "test:Food",
                mi2_data::profile::DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        combat_lo
            .prayers
            .insert("MelvorBase:PrayerSlot1".into(), "test:Burst".into());
        profile
            .skill_loadouts
            .insert(COMBAT.into(), combat_lo.clone());

        let mut matrix = super::super::matrix::ActivityMatrix {
            target_levels: BTreeMap::from([("MelvorBase:Attack".into(), 31)]),
            starting_levels: BTreeMap::from([
                ("MelvorBase:Attack".into(), 30),
                ("MelvorBase:Hitpoints".into(), 30),
                (PRAYER.into(), 1),
            ]),
            use_bank_stock: true,
            allow_sell_surplus: false,
            ..Default::default()
        };
        matrix.skill_epochs.insert(
            "MelvorBase:Attack".into(),
            vec![super::super::matrix::EpochSpec {
                skill_id: "MelvorBase:Attack".into(),
                idx: 0,
                start_level: 30,
                end_level: 31,
                start_xp: 13_363.0,
                end_xp: 14_833.0,
                delta_xp: 1_470.0,
            }],
        );
        matrix.columns.push(super::super::matrix::ActivityColumn {
            id: "combat:slime".into(),
            label: "Fight Slime".into(),
            primary_skill_id: Some("MelvorBase:Attack".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: super::super::matrix::ActivityKind::Active,
            xp_per_unit: BTreeMap::from([
                ("MelvorBase:Attack".into(), 1_000.0),
                (PRAYER.into(), 500.0),
            ]),
            action: ColumnAction::Combat {
                target: CombatTarget::Enemy("test:Slime".into()),
                stance_skill: "MelvorBase:Attack".into(),
                loadout: Some(combat_lo),
            },
            ..Default::default()
        });
        let mut overlay = super::super::lp::LpOverlay::default();
        overlay.extra_skill_targets.insert(PRAYER.into(), 2);
        let lp = super::super::lp::LpSolution {
            column_allocations: vec![(0, 1.0)],
            total_hours: 1.0,
            ..Default::default()
        };
        let prayer_unlock = super::super::beam::AcceptedUnlock {
            unlock: super::super::unlocks::CampaignUnlock {
                id: "shop:shop:PrayerGate:1".into(),
                label: "Prayer Gate".into(),
                kind: super::super::unlocks::UnlockKind::Shop,
                effect: UnlockEffect::ShopPurchase {
                    purchase_id: "shop:PrayerGate".into(),
                    target_count: 1,
                    chain_steps: vec![],
                    shortcut_id: None,
                },
                affected_skills: BTreeSet::from(["MelvorBase:Attack".into()]),
                prereq_levels: BTreeMap::from([(PRAYER.into(), 2)]),
                item_costs: BTreeMap::new(),
                currency_costs: BTreeMap::new(),
                extra_passive_slots: BTreeMap::new(),
                extra_passive_bucket_slots: BTreeMap::new(),
                enables_columns: BTreeSet::new(),
                direct_setup_hours: 0.0,
                unblocks_deficit: false,
            },
            required: false,
            setup_hours: 0.0,
            saved_hours: 1.0,
            net_hours: 1.0,
        };
        let campaign = CampaignState {
            setup_budget: super::super::access::SetupBudget {
                count: 2,
                hours: 10.0,
            },
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix,
            overlay,
            lp,
            unlocks: vec![prayer_unlock],
            applied_ids: BTreeSet::from(["shop:shop:PrayerGate:1".into()]),
        };
        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let out = run_campaign_trial(
            &runner,
            &profile,
            &campaign,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &mastery::Policy::default(),
            42,
            false,
            &SimJobToken::new(),
        )
        .expect("trial succeeds");

        let prayer_spent: u64 = out
            .steps
            .iter()
            .filter_map(|s| s.step.currencies_spent.get(PRAYER_POINTS).copied())
            .sum();
        let prayer_xp: f64 = out
            .steps
            .iter()
            .filter_map(|s| s.step.xp_by_skill.get(PRAYER).copied())
            .sum();
        assert!(
            prayer_spent > 0 && prayer_xp > 0.0,
            "Stage 3 LP Combat replay must keep prayers enabled when Prayer is in overlay.extra_skill_targets: spent={prayer_spent}, xp={prayer_xp}"
        );
    }

    #[test]
    fn w5_quest_kill_replay_uses_into_inventory_and_does_not_double_debit_newly_produced() {
        use mi2_data::acquisition::AcquisitionIndex;
        use mi2_data::{
            AttackStance, ChanceItemQty, CombatArea, CookingRecipe, CostBundle, Currency,
            CurrencyQty, DamageExperienceGain, DropPool, Enemy, FoodCapability, Item,
            ItemCapabilities, ItemQty, Quest, QuestRewards, QuestStep, QuestStepTask,
            QuestVisualRequirements, Skill, WeaponType,
        };
        use rand_core::SeedableRng;
        use serde_json::json;

        let mut catalog = GameCatalog::default();
        for (id, name, combat) in [
            ("MelvorBase:Attack", "Attack", true),
            ("MelvorBase:Hitpoints", "Hitpoints", true),
            ("MelvorBase:Cooking", "Cooking", false),
        ] {
            catalog.skills.insert(
                id.into(),
                Skill {
                    id: id.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: combat,
                    requirements: vec![],
                },
            );
        }
        catalog.currencies.insert(
            GOLD.into(),
            Currency {
                id: GOLD.into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Attack".into(),
            AttackStance {
                id: "MelvorBase:Attack".into(),
                display_name: "Attack".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: "MelvorBase:CrushDefenceBonus".into(),
                accuracy_stat: "MelvorBase:CrushAttackBonus".into(),
                bonuses: None,
                experience_gain: vec![DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 0.4,
                }],
            },
        );
        catalog.weapon_types.insert(
            "MelvorBase:Melee".into(),
            WeaponType {
                id: "MelvorBase:Melee".into(),
                display_name: "Unarmed".into(),
                stances: vec!["MelvorBase:Attack".into()],
            },
        );
        catalog.items.insert(
            "test:RawMeat".into(),
            Item {
                id: "test:RawMeat".into(),
                display_name: "Raw Meat".into(),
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
        catalog.items.insert(
            "test:Steak".into(),
            Item {
                id: "test:Steak".into(),
                display_name: "Steak".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: 30,
                        bonuses: None,
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.cooking_recipes.insert(
            "test:CookSteak".into(),
            CookingRecipe {
                id: "test:CookSteak".into(),
                display_name: "Cook Steak".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 5.0,
                base_interval: 1_000.0,
                difficulty: 0.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:RawMeat".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:Steak".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.enemies.insert(
            "test:Goblin".into(),
            Enemy {
                id: "test:Goblin".into(),
                display_name: "Goblin".into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 2)]),
                stats: Default::default(),
                damage_type: None,
                element: None,
                stances: vec![],
                drops: DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: "test:Steak".into(),
                        min_quantity: 2,
                        max_quantity: 2,
                    }],
                    ..Default::default()
                },
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.combat_areas.insert(
            "area:Camp".into(),
            CombatArea {
                id: "area:Camp".into(),
                display_name: "Camp".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["test:Goblin".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.quests.insert(
            "quest:Hunt".into(),
            Quest {
                id: "quest:Hunt".into(),
                display_name: "Hunt".into(),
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
                        goals: vec![json!({
                            "Type": "MelvorBase:CombatKillEnemy",
                            "Data": {
                                "Enemy": "test:Goblin",
                                "MaxProgress": 3
                            }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                }],
                visual_required: QuestVisualRequirements::default(),
                visual_recommended: QuestVisualRequirements::default(),
                requirements: vec![],
                display_requirements: vec![],
                rewards: QuestRewards::default(),
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Attack", 15);
        profile.set_skill_level("MelvorBase:Hitpoints", 15);
        profile.set_skill_level("MelvorBase:Cooking", 1);
        // 500 RawMeat in bank, and pretend all 500 were newly produced!
        // ensure_stocked_food cooks 200 Steaks (consuming 200 RawMeat).
        // Previously the duplicate debit loop debited 200 RawMeat TWICE (leaving 100 instead of 300)!
        profile.owned_pool.set_bank_quantity("test:RawMeat", 500);
        let mut newly_produced = BTreeMap::from([("test:RawMeat".into(), 500u64)]);
        let mut ledger = Ledger::new(profile.clone(), mi2_data::profile::AfkSchedule::Continuous);
        let unlock = super::super::unlocks::CampaignUnlock {
            id: "quest:quest:Hunt".into(),
            label: "Hunt".into(),
            kind: super::super::unlocks::UnlockKind::Quest,
            effect: UnlockEffect::Quest {
                quest_id: "quest:Hunt".into(),
                claimable_only: false,
                required_kills: vec![("test:Goblin".into(), 3)],
                non_kill_hours: 0.0,
            },
            affected_skills: BTreeSet::new(),
            prereq_levels: BTreeMap::new(),
            item_costs: BTreeMap::new(),
            currency_costs: BTreeMap::new(),
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            direct_setup_hours: 0.0,
            unblocks_deficit: false,
        };
        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let plans = Plans::default();
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(510);
        let ok = replay_unlock_prep(
            &runner,
            &profile,
            &plans,
            &BTreeSet::new(),
            true,
            &unlock,
            &mut ledger,
            &mut newly_produced,
            510,
            &mut rng,
            &SimJobToken::new(),
        );
        assert!(ok, "quest kill prep must succeed");
        assert_eq!(
            newly_produced.get("test:RawMeat").copied().unwrap_or(0),
            300,
            "RawMeat must be debited once (500 - 200 = 300), not double-debited to 100!"
        );
    }

    #[test]
    fn w6_08_execute_ready_instants_shop_buy_funds_partial_batch_without_overselling() {
        use mi2_data::{
            CostBundle, Currency, CurrencyQty, Item, ItemCapabilities, ItemQty, ShopProvides,
            ShopPurchase,
        };
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            GOLD.into(),
            Currency {
                id: GOLD.into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        for (id, price) in [("test:Loot", 1i64), ("test:Pack", 1)] {
            catalog.items.insert(
                id.into(),
                Item {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: GOLD.into(),
                        quantity: price,
                    },
                    capabilities: ItemCapabilities::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        catalog.shop_purchases.insert(
            "shop:Pack".into(),
            ShopPurchase {
                id: "shop:Pack".into(),
                display_name: "Pack".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: "test:Pack".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GOLD.into(),
                        quantity: 100,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mut matrix = super::super::matrix::ActivityMatrix {
            allow_sell_surplus: true,
            ..Default::default()
        };
        matrix.columns.push(super::super::matrix::ActivityColumn {
            id: "shop_buy:shop:Pack".into(),
            label: "Buy Pack".into(),
            kind: ActivityKind::Instant,
            action: ColumnAction::ShopBuy {
                purchase_id: "shop:Pack".into(),
            },
            ..Default::default()
        });
        let campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: PlayerProfile::default(),
            matrix,
            overlay: super::super::lp::LpOverlay::default(),
            lp: super::super::lp::LpSolution::default(),
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };

        // Case A: 0 GP cash, 350 newly-produced 1-GP items, rem = 10 copies @ 100 GP each (1000 GP total).
        // Must fund a partial batch of 3 copies (selling exactly 300 items, keeping 50 unsold).
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency(GOLD, 0);
        profile.owned_pool.set_bank_quantity("test:Loot", 350);
        let mut ledger = Ledger::new(profile, mi2_data::profile::AfkSchedule::Continuous);
        let mut remaining = BTreeMap::from([(0usize, 10u64)]);
        let mut newly_produced = BTreeMap::from([("test:Loot".into(), 350u64)]);
        let mut allowance = BTreeMap::from([("test:Loot".into(), 350u64)]);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(608);

        execute_ready_instants(
            &catalog,
            &campaign,
            &BTreeSet::new(),
            &mut ledger,
            &mut remaining,
            &BTreeSet::new(),
            &mut allowance,
            &mut newly_produced,
            &mut rng,
        );

        assert_eq!(
            ledger.profile.owned_pool.bank_quantity("test:Pack"),
            3,
            "must buy 3 partial copies funded by surplus GP"
        );
        assert_eq!(
            remaining.get(&0).copied(),
            Some(7),
            "remaining_instants must decrement from 10 to 7"
        );
        assert_eq!(
            ledger.profile.owned_pool.bank_quantity("test:Loot"),
            50,
            "must sell only 300 GP worth of surplus for 3 copies, keeping 50 unsold"
        );

        // Case B: 250 GP cash (already buys 2 copies), plus only 30 GP surplus (280 GP total -> still 2 copies).
        // Must buy 2 copies with cash and sell 0 surplus items!
        let mut profile_b = PlayerProfile::default();
        profile_b.owned_pool.set_currency(GOLD, 250);
        profile_b.owned_pool.set_bank_quantity("test:Loot", 30);
        let mut ledger_b = Ledger::new(profile_b, mi2_data::profile::AfkSchedule::Continuous);
        let mut remaining_b = BTreeMap::from([(0usize, 10u64)]);
        let mut newly_produced_b = BTreeMap::from([("test:Loot".into(), 30u64)]);
        let mut allowance_b = BTreeMap::from([("test:Loot".into(), 30u64)]);

        execute_ready_instants(
            &catalog,
            &campaign,
            &BTreeSet::new(),
            &mut ledger_b,
            &mut remaining_b,
            &BTreeSet::new(),
            &mut allowance_b,
            &mut newly_produced_b,
            &mut rng,
        );

        assert_eq!(ledger_b.profile.owned_pool.bank_quantity("test:Pack"), 2);
        assert_eq!(remaining_b.get(&0).copied(), Some(8));
        assert_eq!(
            ledger_b.profile.owned_pool.bank_quantity("test:Loot"),
            30,
            "must not sell surplus when it cannot buy an additional copy beyond cash"
        );
    }

    #[test]
    fn w6_03_training_cost_excludes_proactive_passive_replenishment_before_opening() {
        use super::super::matrix::PassiveLane;
        use mi2_data::{
            CostBundle, Currency, CurrencyQty, FarmingCategory, FarmingPlot, FarmingRecipe, Item,
            ItemCapabilities, ItemQty, MiningRecipe, ShopProvides, ShopPurchase, Skill,
            WoodcuttingRecipe,
        };
        const MINING: &str = "MelvorBase:Mining";
        const WOODCUTTING: &str = "MelvorBase:Woodcutting";
        const FARMING: &str = "MelvorBase:Farming";

        let mut catalog = GameCatalog::default();
        for (id, name) in [
            (MINING, "Mining"),
            (WOODCUTTING, "Woodcutting"),
            (FARMING, "Farming"),
        ] {
            catalog.skills.insert(
                id.into(),
                Skill {
                    id: id.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: false,
                    requirements: vec![],
                },
            );
        }
        catalog.currencies.insert(
            GOLD.into(),
            Currency {
                id: GOLD.into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        for id in ["test:Ore", "test:Seed", "test:Crop"] {
            catalog.items.insert(
                id.into(),
                Item {
                    id: id.into(),
                    display_name: id.into(),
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
        }
        // Slow Woodcutting source of `test:Seed` (1 seed per 3600s = 1.0h/seed) ->
        // proactive replenishment of 5 seeds before `opening.before` takes 5.0h!
        catalog.woodcutting_recipes.insert(
            "wc:SeedTree".into(),
            WoodcuttingRecipe {
                id: "wc:SeedTree".into(),
                display_name: "Seed Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        // Fast Mining rock (10 XP per 18s -> 2000 XP/hr -> 0.5h gives 1000 XP, easily reaching Lv 5 = 388 XP).
        catalog.mining_recipes.insert(
            "mine:FastRock".into(),
            MiningRecipe {
                id: "mine:FastRock".into(),
                display_name: "Fast Rock".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 18_000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: "test:Ore".into(),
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
        catalog.farming_categories.insert(
            "cat:Allot".into(),
            FarmingCategory {
                id: "cat:Allot".into(),
                display_name: "Allot".into(),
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
        catalog.farming_plots.insert(
            "plot:1".into(),
            FarmingPlot {
                id: "plot:1".into(),
                display_name: "Plot 1".into(),
                category: "cat:Allot".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "farm:SeedHungry".into(),
            FarmingRecipe {
                id: "farm:SeedHungry".into(),
                display_name: "Seed Hungry".into(),
                icon: String::new(),
                category: "cat:Allot".into(),
                base_experience: 10.0,
                base_interval: 1_800_000.0,
                product: ItemQty {
                    item_id: "test:Crop".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:Seed".into(),
                        quantity: 5,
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
        catalog.shop_purchases.insert(
            "shop:MiningGate".into(),
            ShopPurchase {
                id: "shop:MiningGate".into(),
                display_name: "Mining Gate".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides::default(),
                costs: CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![mi2_data::requirements::Requirement {
                    is_or: false,
                    kind: mi2_data::requirements::RequirementKind::Level {
                        skill_id: MINING.into(),
                        level: 5,
                    },
                }],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(MINING, 1);
        profile.set_skill_level(WOODCUTTING, 1);
        profile.set_skill_level(FARMING, 1);
        profile.farming.unlocked_plots.insert("plot:1".into());
        profile.unlocked_farming_plots.insert("plot:1".into());

        let mut matrix = super::super::matrix::ActivityMatrix {
            target_levels: BTreeMap::from([(FARMING.into(), 2)]),
            starting_levels: BTreeMap::from([
                (MINING.into(), 1),
                (WOODCUTTING.into(), 1),
                (FARMING.into(), 1),
            ]),
            use_bank_stock: true,
            allow_sell_surplus: false,
            ..Default::default()
        };
        matrix.passive_lane_slots.insert(PassiveLane::Farming, 1.0);
        // Col 0: Active Mining column (0.5h -> reaches Mining Lv 5 = 388 XP in ~0.2h).
        matrix.columns.push(super::super::matrix::ActivityColumn {
            id: "mine:FastRock".into(),
            label: "Mine Fast Rock".into(),
            primary_skill_id: Some(MINING.into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([(MINING.into(), 2_000.0)]),
            outputs_per_unit: BTreeMap::from([("test:Ore".into(), 200.0)]),
            action: ColumnAction::Skill {
                target: crate::skills::SkillActionTarget::Mining {
                    recipe_id: "mine:FastRock".into(),
                },
                loadout: SkillLoadout::default(),
                variant_label: "Base".into(),
            },
            ..Default::default()
        });
        // Col 1: Passive Farming column needing 10 seeds/slot-hr (so 0.5h window needs 5 seeds -> 5.0h Woodcutting replenishment!).
        matrix.columns.push(super::super::matrix::ActivityColumn {
            id: "farming:farm:SeedHungry".into(),
            label: "Grow Seed Hungry".into(),
            primary_skill_id: Some(FARMING.into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Passive(super::super::matrix::PassiveLane::Farming),
            xp_per_unit: BTreeMap::from([(FARMING.into(), 20.0)]),
            inputs_per_unit: BTreeMap::from([("test:Seed".into(), 10.0)]),
            action: ColumnAction::Passive {
                target: crate::passive::PassiveTarget::Farming {
                    recipe_id: "farm:SeedHungry".into(),
                },
                loadout: SkillLoadout::default(),
            },
            ..Default::default()
        });

        let mut overlay = super::super::lp::LpOverlay::default();
        overlay.extra_skill_targets.insert(MINING.into(), 5);
        let lp = super::super::lp::LpSolution {
            column_allocations: vec![(0, 0.5), (1, 0.5)],
            total_hours: 0.5,
            ..Default::default()
        };
        let mining_unlock = super::super::beam::AcceptedUnlock {
            unlock: super::super::unlocks::CampaignUnlock {
                id: "shop:shop:MiningGate:1".into(),
                label: "Mining Gate".into(),
                kind: super::super::unlocks::UnlockKind::Shop,
                effect: UnlockEffect::ShopPurchase {
                    purchase_id: "shop:MiningGate".into(),
                    target_count: 1,
                    chain_steps: vec![],
                    shortcut_id: None,
                },
                affected_skills: BTreeSet::from([FARMING.into()]),
                prereq_levels: BTreeMap::from([(MINING.into(), 5)]),
                item_costs: BTreeMap::new(),
                currency_costs: BTreeMap::new(),
                extra_passive_slots: BTreeMap::new(),
                extra_passive_bucket_slots: BTreeMap::new(),
                enables_columns: BTreeSet::new(),
                direct_setup_hours: 0.0,
                unblocks_deficit: false,
            },
            required: false,
            setup_hours: 0.2,
            saved_hours: 2.0,
            net_hours: 1.8,
        };
        // Setup budget is 1.0h: proactive seed replenishment before `opening.before` takes 5.0h,
        // while the Mining step itself takes 0.5h. If proactive replenishment is wrongly charged
        // onto `training_cost`, MiningGate exceeds 1.0h and is rejected!
        let campaign = CampaignState {
            setup_budget: super::super::access::SetupBudget {
                count: 1,
                hours: 1.0,
            },
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix,
            overlay,
            lp,
            unlocks: vec![mining_unlock],
            applied_ids: BTreeSet::from(["shop:shop:MiningGate:1".into()]),
        };
        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let out = run_campaign_trial(
            &runner,
            &profile,
            &campaign,
            &BTreeSet::new(),
            &BTreeMap::new(),
            &mastery::Policy::default(),
            603,
            false,
            &SimJobToken::new(),
        )
        .expect("campaign trial succeeds");

        assert!(
            out.steps.iter().any(|s| s.step.skill_id == WOODCUTTING),
            "test precondition: proactive passive replenishment must have run Woodcutting for seeds"
        );
        let gate_milestone = out
            .applied_unlocks
            .iter()
            .find(|m| m.id == "shop:shop:MiningGate:1")
            .expect(
                "MiningGate must be accepted within 1.0h setup budget (proactive replenishment before opening.before must not be charged onto side-training)",
            );
        assert!(
            gate_milestone.setup_hours <= 0.6,
            "MiningGate setup_hours must reflect only Mining (~0.2-0.5h), not 5h proactive replenishment, got {:.2}h",
            gate_milestone.setup_hours
        );
    }

    #[test]
    fn w6_v2_01_advance_elapsed_after_passives_handles_passive_farming_activity_id_and_written_plots()
     {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Farming".into(),
            mi2_data::Skill {
                id: "MelvorBase:Farming".into(),
                display_name: "Farming".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        for id in ["test:Seed", "test:Flower"] {
            catalog.items.insert(
                id.into(),
                mi2_data::Item {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: mi2_data::CurrencyQty {
                        currency_id: GOLD.into(),
                        quantity: 1,
                    },
                    capabilities: mi2_data::ItemCapabilities::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        for cat in ["cat:Written", "cat:Untouched"] {
            catalog.farming_categories.insert(
                cat.into(),
                mi2_data::FarmingCategory {
                    id: cat.into(),
                    display_name: cat.into(),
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
        }
        for (pid, cat) in [
            ("plot:written", "cat:Written"),
            ("plot:untouched", "cat:Untouched"),
        ] {
            catalog.farming_plots.insert(
                pid.into(),
                mi2_data::FarmingPlot {
                    id: pid.into(),
                    display_name: pid.into(),
                    category: cat.into(),
                    costs: mi2_data::CostBundle::default(),
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        let mk_flower =
            |id: &str, cat: &str, interval_ms: f64, grown_ms: f64| mi2_data::FarmingRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: cat.into(),
                base_experience: 100.0,
                base_interval: interval_ms,
                product: mi2_data::ItemQty {
                    item_id: "test:Flower".into(),
                    quantity: 1,
                },
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: "test:Seed".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: mi2_data::CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: grown_ms,
                bonuses_when_grown: Some(mi2_data::ModifierBundle::default()),
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            };
        catalog.farming_recipes.insert(
            "test:WrittenFlower".into(),
            mk_flower(
                "test:WrittenFlower",
                "cat:Written",
                3_600_000.0,
                14_400_000.0,
            ),
        );
        catalog.farming_recipes.insert(
            "test:UntouchedFlower".into(),
            mk_flower(
                "test:UntouchedFlower",
                "cat:Untouched",
                3_600_000.0,
                18_000_000.0,
            ),
        );

        let mut base_profile = PlayerProfile {
            afk_schedule: mi2_data::profile::AfkSchedule::Continuous,
            ..Default::default()
        };
        base_profile.set_skill_level("MelvorBase:Farming", 1);
        base_profile.owned_pool.set_bank_quantity("test:Seed", 5);
        for pid in ["plot:written", "plot:untouched"] {
            base_profile.farming.unlocked_plots.insert(pid.into());
            base_profile.unlocked_farming_plots.insert(pid.into());
        }
        base_profile.farming.plot_assignments.insert(
            "plot:untouched".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:UntouchedFlower".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        base_profile
            .farming
            .bonus_ticks_left
            .insert("plot:untouched".into(), 5 * 216_000);

        // Case A: Fallback resolution handles `passive:MelvorBase:Farming:e0:{recipe_id}` and bare `{recipe_id}`.
        for act_id in [
            "passive:MelvorBase:Farming:e0:test:WrittenFlower",
            "test:WrittenFlower",
        ] {
            let profile_before = base_profile.clone();
            let mut ledger = Ledger::new(
                base_profile.clone(),
                mi2_data::profile::AfkSchedule::Continuous,
            );
            let mut res = crate::passive::PassiveTrialOutcome::default();
            res.successor_plots.insert(
                "plot:written".into(),
                mi2_data::profile::FarmingPlotAssignment {
                    recipe_id: Some("test:WrittenFlower".into()),
                    providing_bonuses: true,
                    is_growing: Some(false),
                    ..Default::default()
                },
            );
            res.successor_bonus_ticks_left
                .insert("plot:written".into(), 4 * 216_000);
            ledger.credit_passive(&catalog, res);
            let dirs = vec![PassiveDirective {
                lane: "Farming".into(),
                activity_id: act_id.into(),
                label: "WrittenFlower".into(),
                slots: 1,
                start_hours: 0.0,
                duration_hours: 2.0,
                supplies_needed: BTreeMap::new(),
                expected_outputs: BTreeMap::new(),
                expected_xp: 100.0,
                note: String::new(),
            }];
            advance_elapsed_after_passives(&catalog, &mut ledger, &profile_before, &dirs, 3.0);
            assert_eq!(
                ledger
                    .profile
                    .farming
                    .bonus_ticks_left
                    .get("plot:untouched"),
                Some(&(2 * 216_000)),
                "untouched plot must age 3h for {act_id}"
            );
            assert_eq!(
                ledger.profile.farming.bonus_ticks_left.get("plot:written"),
                Some(&(3 * 216_000)),
                "written plot finishing at t=2h must age only 1h across [2, 3], not 3h, for {act_id}"
            );
        }

        // Case B: End-to-end `PassiveLaneEngine::finish_passive_chunk` -> `take_written_farming_plots`
        // with `matrix.rs` activity_id `"passive:MelvorBase:Farming:e0:test:WrittenFlower"`.
        // Two plots in `cat:Written`: `plot:written` has pre-applied `test:FastCompost` (`FlatInterval = -1.8M ms`
        // -> matures at 0.5h with 4h bonus ticks), while `plot:written_slow` has no compost (1.0h growth -> still
        // growing at t=0.75h, keeping the passive chunk continuing and completing at finish = 0.75h).
        catalog.items.insert(
            "test:FastCompost".into(),
            mi2_data::Item {
                id: "test:FastCompost".into(),
                display_name: "Fast Compost".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    compost: Some(mi2_data::CompostCapability {
                        compost_modifier_template: vec![mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:FarmingAction".into(),
                                name: "FlatInterval".into(),
                            },
                            value: -1_800_000.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        if let Some(cat) = catalog.farming_categories.get_mut("cat:Written") {
            cat.can_compost = true;
        }
        if let Some(r) = catalog.farming_recipes.get_mut("test:WrittenFlower") {
            r.can_compost = Some(true);
        }
        catalog.farming_plots.insert(
            "plot:written_slow".into(),
            mi2_data::FarmingPlot {
                id: "plot:written_slow".into(),
                display_name: "plot:written_slow".into(),
                category: "cat:Written".into(),
                costs: mi2_data::CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        base_profile
            .farming
            .unlocked_plots
            .insert("plot:written_slow".into());
        base_profile
            .unlocked_farming_plots
            .insert("plot:written_slow".into());
        base_profile
            .owned_pool
            .set_bank_quantity("test:FastCompost", 1);
        base_profile.farming.plot_assignments.insert(
            "plot:written".into(),
            mi2_data::profile::FarmingPlotAssignment {
                compost_item_id: Some("test:FastCompost".into()),
                ..Default::default()
            },
        );
        let mut matrix = super::super::matrix::ActivityMatrix {
            target_levels: BTreeMap::from([("MelvorBase:Farming".into(), 2)]),
            starting_levels: BTreeMap::from([("MelvorBase:Farming".into(), 1)]),
            ..Default::default()
        };
        matrix.columns.push(super::super::matrix::ActivityColumn {
            id: "passive:MelvorBase:Farming:e0:test:WrittenFlower".into(),
            label: "WrittenFlower".into(),
            primary_skill_id: Some("MelvorBase:Farming".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Passive(super::super::matrix::PassiveLane::Farming),
            passive_bucket: Some(super::super::matrix::PassiveSlotBucket::FarmingCategory(
                "cat:Written".into(),
            )),
            xp_per_unit: BTreeMap::from([("MelvorBase:Farming".into(), 100.0)]),
            inputs_per_unit: BTreeMap::from([("test:Seed".into(), 1.0)]),
            action: ColumnAction::Passive {
                target: crate::passive::PassiveTarget::Farming {
                    recipe_id: "test:WrittenFlower".into(),
                },
                loadout: SkillLoadout::default(),
            },
            ..Default::default()
        });
        let mut lane =
            PassiveLaneEngine::from_lp(&catalog, &matrix, &super::super::lp::LpSolution::default());
        let profile_before = base_profile.clone();
        let mut ledger = Ledger::new(base_profile, mi2_data::profile::AfkSchedule::Continuous);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(601);
        let dirs = lane.finish_passive_chunk(
            &catalog,
            &mut ledger,
            0.0,
            0.75,
            &mut rng,
            &SimJobToken::new(),
        );
        assert_eq!(dirs.len(), 1);
        assert_eq!(
            dirs[0].activity_id,
            "passive:MelvorBase:Farming:e0:test:WrittenFlower"
        );
        let written_finish = dirs[0].start_hours + dirs[0].duration_hours;
        assert!(
            (written_finish - 0.75).abs() < 1e-6,
            "expected flower chunk to finish at 0.75h, got {written_finish}h"
        );
        let written_plots = lane.take_written_farming_plots();
        assert!(
            written_plots.contains_key("plot:written"),
            "take_written_farming_plots must record exact plot:written from t.successor_plots: {written_plots:?}"
        );
        let bonus_before_advance = ledger
            .profile
            .farming
            .bonus_ticks_left
            .get("plot:written")
            .copied()
            .expect("watered plot:written must be providing bonuses at finish=0.75h");
        advance_elapsed_after_passives_with_written(
            &catalog,
            &mut ledger,
            &profile_before,
            &dirs,
            Some(&written_plots),
            3.0,
        );
        let expected_aged_ticks = ((3.0 - written_finish) * 216_000.0).round() as u32;
        assert_eq!(
            ledger
                .profile
                .farming
                .bonus_ticks_left
                .get("plot:untouched"),
            Some(&(2 * 216_000)),
            "untouched plot must age full 3h"
        );
        assert_eq!(
            ledger.profile.farming.bonus_ticks_left.get("plot:written"),
            Some(&(bonus_before_advance - expected_aged_ticks)),
            "written plot must age ONLY across [written_finish, 3.0], never double-aged across [0, written_finish]"
        );
    }

    #[test]
    fn w6_v2_06_shop_buy_hybrid_item_gp_binary_searches_exact_max_batch() {
        use mi2_data::{
            CostBundle, Currency, CurrencyQty, Item, ItemCapabilities, ItemQty, ShopProvides,
            ShopPurchase,
        };
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            GOLD.into(),
            Currency {
                id: GOLD.into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        for (id, price) in [("test:Gem", 10i64), ("test:Junk", 10), ("test:Relic", 1)] {
            catalog.items.insert(
                id.into(),
                Item {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: GOLD.into(),
                        quantity: price,
                    },
                    capabilities: ItemCapabilities::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        // Hybrid shop: 1 Gem + 10 GP per Relic.
        catalog.shop_purchases.insert(
            "shop:HybridRelic".into(),
            ShopPurchase {
                id: "shop:HybridRelic".into(),
                display_name: "Hybrid Relic".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: "test:Relic".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:Gem".into(),
                        quantity: 1,
                    }],
                    currencies: vec![CurrencyQty {
                        currency_id: GOLD.into(),
                        quantity: 10,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mut matrix = super::super::matrix::ActivityMatrix {
            allow_sell_surplus: true,
            ..Default::default()
        };
        matrix.columns.push(super::super::matrix::ActivityColumn {
            id: "shop_buy:shop:HybridRelic".into(),
            label: "Buy Hybrid Relic".into(),
            kind: ActivityKind::Instant,
            action: ColumnAction::ShopBuy {
                purchase_id: "shop:HybridRelic".into(),
            },
            ..Default::default()
        });
        let campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: PlayerProfile::default(),
            matrix,
            overlay: super::super::lp::LpOverlay::default(),
            lp: super::super::lp::LpSolution::default(),
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };

        // Case A: 0 GP cash, 10 newly produced Gems (10 GP each), rem = 10 -> exact max is 5 copies!
        let mut profile_a = PlayerProfile::default();
        profile_a.owned_pool.set_currency(GOLD, 0);
        profile_a.owned_pool.set_bank_quantity("test:Gem", 10);
        let mut ledger_a = Ledger::new(profile_a, mi2_data::profile::AfkSchedule::Continuous);
        let mut remaining_a = BTreeMap::from([(0usize, 10u64)]);
        let mut newly_a = BTreeMap::from([("test:Gem".into(), 10u64)]);
        let mut allowance_a = BTreeMap::from([("test:Gem".into(), 10u64)]);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(606);
        execute_ready_instants(
            &catalog,
            &campaign,
            &BTreeSet::new(),
            &mut ledger_a,
            &mut remaining_a,
            &BTreeSet::new(),
            &mut allowance_a,
            &mut newly_a,
            &mut rng,
        );
        assert_eq!(
            ledger_a.profile.owned_pool.bank_quantity("test:Relic"),
            5,
            "10 Gems (10 GP each) for (1 Gem + 10 GP) must buy exact max 5 copies, not 1"
        );
        assert_eq!(ledger_a.profile.owned_pool.bank_quantity("test:Gem"), 0);
        assert_eq!(remaining_a.get(&0).copied(), Some(5));

        // Case B: 0 GP cash, 10 Gems + 1 unrelated Junk (10 GP) -> exact max is still 5 copies
        // (even though unrelated Junk alone covers qty=1, binary search must still find 5!).
        let mut profile_b = PlayerProfile::default();
        profile_b.owned_pool.set_currency(GOLD, 0);
        profile_b.owned_pool.set_bank_quantity("test:Gem", 10);
        profile_b.owned_pool.set_bank_quantity("test:Junk", 1);
        let mut ledger_b = Ledger::new(profile_b, mi2_data::profile::AfkSchedule::Continuous);
        let mut remaining_b = BTreeMap::from([(0usize, 10u64)]);
        let mut newly_b = BTreeMap::from([("test:Gem".into(), 10u64), ("test:Junk".into(), 1u64)]);
        let mut allowance_b = newly_b.clone();
        execute_ready_instants(
            &catalog,
            &campaign,
            &BTreeSet::new(),
            &mut ledger_b,
            &mut remaining_b,
            &BTreeSet::new(),
            &mut allowance_b,
            &mut newly_b,
            &mut rng,
        );
        assert_eq!(
            ledger_b.profile.owned_pool.bank_quantity("test:Relic"),
            5,
            "10 Gems + 1 unrelated Junk must still binary-search exact max 5 copies"
        );
        assert_eq!(remaining_b.get(&0).copied(), Some(5));

        // Case C: 0 GP cash, 10 Gems + 2 unrelated Junk (20 GP) -> exact max is 6 copies
        // (6 Gems reserved + 4 Gems sold for 40 GP + 2 Junk sold for 20 GP = 60 GP).
        let mut profile_c = PlayerProfile::default();
        profile_c.owned_pool.set_currency(GOLD, 0);
        profile_c.owned_pool.set_bank_quantity("test:Gem", 10);
        profile_c.owned_pool.set_bank_quantity("test:Junk", 2);
        let mut ledger_c = Ledger::new(profile_c, mi2_data::profile::AfkSchedule::Continuous);
        let mut remaining_c = BTreeMap::from([(0usize, 10u64)]);
        let mut newly_c = BTreeMap::from([("test:Gem".into(), 10u64), ("test:Junk".into(), 2u64)]);
        let mut allowance_c = newly_c.clone();
        execute_ready_instants(
            &catalog,
            &campaign,
            &BTreeSet::new(),
            &mut ledger_c,
            &mut remaining_c,
            &BTreeSet::new(),
            &mut allowance_c,
            &mut newly_c,
            &mut rng,
        );
        assert_eq!(
            ledger_c.profile.owned_pool.bank_quantity("test:Relic"),
            6,
            "10 Gems + 2 Junk must binary-search exact max 6 copies"
        );
        assert_eq!(remaining_c.get(&0).copied(), Some(4));
    }
}
