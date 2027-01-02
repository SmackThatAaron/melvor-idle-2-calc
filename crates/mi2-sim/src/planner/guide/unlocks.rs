//! Unified discovery & shadow-priced ROI screening across all Melvor Idle 2
//! progression systems for full-account and multi-skill Leveling Guides:
//!
//! 1. Shop purchases & Agility shortcuts (Auto-Eat, skill boosts, toolbelt slots,
//!    Farming automation, recipe/skill access unlocks)
//! 2. Mastery Guild ranks & bonuses (with incidental task-completion credit from
//!    planned leveling + residual Mastery Rush cost)
//! 3. Astrology constellations & minor/major node trees
//! 4. Equipment, Toolbelt, Synergy/Byproduct tools (e.g. Essence Pickaxe), and
//!    Equipment Set Bonuses
//! 5. Quests (both claimable and completable quests via `mi2-sim::quests`)
//! 6. Farming plots (expanding concurrent Farming lane capacity)
//! 7. Ranching lands, enclosures, and barn upgrades (via `planner::ranch`)
//! 8. Combat & Safe-Skilling kits (food for Thieving/Agility/Combat, weapons/spells/ammo)

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::acquisition::SourceKind;
use mi2_data::availability::{DISABLED_EQUIPMENT_SLOTS, DISABLED_SHOP_PURCHASES};
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile};
use mi2_data::requirements::{MAX_LIVE_SKILL_LEVEL, RequirementKind, evaluate_requirements};
use mi2_data::{CostBundle, GameCatalog};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;

use super::lp::LpSolution;
use super::matrix::{ActivityKind, ActivityMatrix, ColumnAction, PassiveLane, PassiveSlotBucket};
use crate::chain::ChainTarget;
use crate::optimizer::{equip_item_safely, equip_toolbelt_safely};
use crate::planner::upgrades::{UpgradeCandidate, UpgradePrep, UpgradeSetup};
use crate::planner::{purchases, ranch, upgrades};
use crate::quests::{QuestProgressionRequest, QuestStatus, plan_quest_progression};
use crate::runner::{SimError, SimJobToken, SimRunner};
use crate::skills::{
    ProgressionMode, SkillSimConfig, StopCondition, simulate_skill_trial, standard_xp_for_level,
};

pub(in crate::planner) mod guild;

const SCREEN_SEED: u64 = 0x4755_4944_554E_0001;
const SCREEN_ACTIONS: u64 = 16;
const COMBAT: &str = "MelvorBase:Combat";
const FARMING: &str = "MelvorBase:Farming";
const RANCHING: &str = "MelvorBase:Ranching";
const THIEVING: &str = "MelvorBase:Thieving";
const AGILITY: &str = "MelvorBase:Agility";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnlockKind {
    Shop,
    MasteryGuild,
    Astrology,
    Gear,
    Quest,
    Farming,
    Ranching,
    Combat,
}

impl UnlockKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shop => "Shop",
            Self::MasteryGuild => "MasteryGuild",
            Self::Astrology => "Astrology",
            Self::Gear => "Gear",
            Self::Quest => "Quest",
            Self::Farming => "Farming",
            Self::Ranching => "Ranching",
            Self::Combat => "Combat",
        }
    }
}

/// Concrete, replayable state mutation for a `CampaignUnlock`.
#[derive(Clone)]
pub(crate) enum UnlockEffect {
    ShopPurchase {
        purchase_id: String,
        target_count: u32,
        chain_steps: Vec<(String, u32)>,
        shortcut_id: Option<String>,
    },
    MasteryGuild {
        skill_id: String,
        rank_id: String,
        bonus_ids: Vec<String>,
        points_needed: i64,
        opens_access: bool,
    },
    Upgrade(Box<UpgradeCandidate>),
    GearEquip {
        skill_id: String,
        item_id: String,
        slot_id: String,
        is_toolbelt: bool,
        is_food: bool,
    },
    GearSet {
        skill_ids: Vec<String>,
        pieces: Vec<(String, String, bool)>, // (item_id, slot_id, is_toolbelt)
    },
    Quest {
        quest_id: String,
        required_kills: Vec<(String, u64)>,
        claimable_only: bool,
        non_kill_hours: f64,
    },
    FarmingPlot {
        plot_id: String,
    },
    Ranching(Box<ranch::Investment>),
}

/// Unified unlock/upgrade candidate across all Melvor Idle 2 progression systems.
#[derive(Clone)]
pub(crate) struct CampaignUnlock {
    pub id: String,
    pub kind: UnlockKind,
    pub label: String,
    pub affected_skills: BTreeSet<String>,
    /// One-time item costs paid to acquire/build this unlock.
    pub item_costs: BTreeMap<String, f64>,
    /// One-time currency costs (GP, Slayer Coins, etc.).
    pub currency_costs: BTreeMap<String, f64>,
    /// Level prerequisites required before this unlock can be obtained.
    pub prereq_levels: BTreeMap<String, u32>,
    /// Direct active setup hours (Astrology study, Mastery Guild rush, Quest work, item farm).
    pub direct_setup_hours: f64,
    /// Extra passive lane capacity added when unlocked.
    pub extra_passive_slots: BTreeMap<PassiveLane, f64>,
    /// Extra passive slot capacity per concrete Farming category / Ranching family / Grain Mill.
    pub extra_passive_bucket_slots: BTreeMap<PassiveSlotBucket, f64>,
    /// LP column unlock IDs enabled by this unlock (e.g., Essence Pickaxe column).
    pub enables_columns: BTreeSet<String>,
    /// Whether this unlock removes a hard deficit (blocked skill / zero slots / missing food).
    pub unblocks_deficit: bool,
    /// Concrete state mutation.
    pub effect: UnlockEffect,
}

impl CampaignUnlock {
    pub(super) fn free_change(&self) -> bool {
        self.direct_setup_hours <= 0.
            && self.item_costs.is_empty()
            && self.currency_costs.is_empty()
            && self.prereq_levels.is_empty()
            && match &self.effect {
                UnlockEffect::MasteryGuild { points_needed, .. } => *points_needed == 0,
                UnlockEffect::GearEquip { .. } | UnlockEffect::GearSet { .. } => true,
                UnlockEffect::Upgrade(u) => u.prep.is_empty(),
                UnlockEffect::Quest { claimable_only, .. } => *claimable_only,
                _ => false,
            }
    }

    /// Price only *additional* materials and XP. The LP also schedules
    /// this work, so this amount is for the setup limit and payback, not
    /// another fixed delay in the elapsed-time objective.
    pub(super) fn setup_estimate(
        &self,
        matrix: &ActivityMatrix,
        sol: &LpSolution,
        overlay: &super::lp::LpOverlay,
    ) -> f64 {
        let mut cost = self.direct_setup_hours;
        for (id, &qty) in &self.item_costs {
            let stock = if matrix.use_bank_stock {
                matrix.starting_bank.get(id).copied().unwrap_or(0.)
            } else {
                0.
            };
            let available =
                (stock - overlay.extra_item_costs.get(id).copied().unwrap_or(0.)).max(0.);
            cost += (qty - available).max(0.)
                * sol
                    .item_shadow_hours
                    .get(id)
                    .copied()
                    .unwrap_or(0.005)
                    .max(0.);
        }
        for (id, &qty) in &self.currency_costs {
            let cid = canonical_currency_id(id);
            let stock = matrix.starting_currencies.get(&cid).copied().unwrap_or(0.);
            let available = (stock
                - overlay
                    .extra_currency_costs
                    .get(&cid)
                    .copied()
                    .unwrap_or(0.))
            .max(0.);
            cost += (qty - available).max(0.)
                * sol
                    .currency_shadow_hours
                    .get(&cid)
                    .copied()
                    .unwrap_or(1e-5)
                    .max(0.);
        }
        for (sid, &level) in &self.prereq_levels {
            let floor = matrix
                .target_levels
                .get(sid)
                .copied()
                .unwrap_or(1)
                .max(matrix.starting_levels.get(sid).copied().unwrap_or(1))
                .max(overlay.extra_skill_targets.get(sid).copied().unwrap_or(1));
            if level > floor {
                let covered = standard_xp_for_level(floor)
                    .max(matrix.starting_xp.get(sid).copied().unwrap_or(0.));
                cost += (standard_xp_for_level(level) - covered).max(0.)
                    * sol
                        .xp_shadow_for_target_extension(sid)
                        .unwrap_or_else(|| {
                            // A side skill can have no shadow price before it
                            // joins the LP. Use a real available training rate
                            // and recheck the expanded matrix before accepting.
                            let xp_h = matrix
                                .columns
                                .iter()
                                .filter(|col| {
                                    col.primary_skill_id.as_deref() == Some(sid)
                                        && col.min_level_required <= floor
                                        && col
                                            .requires_unlock_id
                                            .as_ref()
                                            .is_none_or(|id| overlay.enabled_unlocks.contains(id))
                                        && col.kind == ActivityKind::Active
                                })
                                .filter_map(|col| col.xp_per_unit.get(sid).copied())
                                .fold(0.0, f64::max);
                            if xp_h > 0. { xp_h.recip() } else { 0. }
                        })
                        .max(0.);
            }
        }
        cost
    }

    /// Item IDs that prove ownership/completion of this unlock in a live `.sav`.
    pub fn check_items(&self) -> Vec<String> {
        match &self.effect {
            UnlockEffect::GearEquip { item_id, .. } => vec![item_id.clone()],
            UnlockEffect::GearSet { pieces, .. } => {
                pieces.iter().map(|(id, _, _)| id.clone()).collect()
            }
            UnlockEffect::Upgrade(cand) => match &cand.setup {
                UpgradeSetup::Gear { item_id, .. } => vec![item_id.clone()],
                UpgradeSetup::Hunting {
                    trap_item_id: Some(id),
                    ..
                } => vec![id.clone()],
                _ => vec![],
            },
            _ => vec![],
        }
    }

    /// Apply this unlock to a throwaway preview profile for Stage 2 LP projection.
    /// Never used to fabricate stock during Stage 3 `Ledger` validation (see
    /// `apply_verified_to_profile`).
    pub fn apply_preview_to_profile(
        &self,
        catalog: &GameCatalog,
        profile: &mut PlayerProfile,
    ) -> bool {
        // Temporarily raise throwaway Stage 2 projection levels to `self.prereq_levels` ONLY
        // for `cand.apply` requirement checks, then restore `profile.skills` immediately so
        // `build_activity_matrix` always builds epochs from the character's TRUE starting levels!
        let saved_skills = profile.skills.clone();
        for (sid, &lvl) in &self.prereq_levels {
            if profile.skill_level(sid) < lvl {
                profile.set_skill_progress(sid, lvl, crate::skills::standard_xp_for_level(lvl));
            }
        }
        let ok = match &self.effect {
            UnlockEffect::Upgrade(cand) => {
                let is_potion = matches!(
                    &cand.setup,
                    UpgradeSetup::Gear {
                        slot: upgrades::UpgradeSlot::Potion(_),
                        ..
                    }
                );
                for prep in &cand.prep {
                    match prep {
                        UpgradePrep::Chain {
                            target: ChainTarget::Item { item_id },
                            ..
                        } => {
                            let min_qty = if is_potion { 1_000 } else { 1 };
                            let cur = profile.owned_pool.bank_quantity(item_id).max(min_qty);
                            profile.owned_pool.set_bank_quantity(item_id, cur);
                            profile.owned_pool.set_consumable_quantity(item_id, cur);
                        }
                        UpgradePrep::Study {
                            constellation_id,
                            target_knowledge,
                        } => {
                            let entry = profile
                                .astrology_constellations
                                .entry(constellation_id.clone())
                                .or_default();
                            entry.knowledge = entry.knowledge.max(*target_knowledge);
                        }
                        _ => {}
                    }
                }
                if cand.apply(catalog, profile).is_err() {
                    false
                } else {
                    // For Potion preview probes, ensure `SelfSustain` mode so `matrix.rs` probes
                    // the full potion-boosted rates AND records true `potions_consumed_per_hr`
                    // into `col.inputs_per_unit` for the LP to price Herblore + herb supply!
                    if let UpgradeSetup::Gear {
                        skill_id,
                        item_id,
                        slot: upgrades::UpgradeSlot::Potion(slot_id),
                    } = &cand.setup
                    {
                        let mut lo = profile.loadout_for_skill(skill_id);
                        if let Some(p) = &mut lo.potion
                            && p.item_id == *item_id
                        {
                            p.depletion_mode = DepletionMode::SelfSustain;
                        }
                        if let Some(p) = lo.extra_consumables.get_mut(slot_id)
                            && p.item_id == *item_id
                        {
                            p.depletion_mode = DepletionMode::SelfSustain;
                        }
                        profile.skill_loadouts.insert(skill_id.clone(), lo);
                    }
                    true
                }
            }
            UnlockEffect::Quest { quest_id, .. } => {
                if !profile.has_completed_quest(quest_id) {
                    if let Some(q) = catalog.quests.get(quest_id) {
                        for it in &q.rewards.items {
                            if it.quantity > 0 {
                                let qty = it.quantity as u64;
                                let bank_next = profile
                                    .owned_pool
                                    .bank_quantity(&it.item_id)
                                    .saturating_add(qty);
                                let cons_next = profile
                                    .owned_pool
                                    .consumable_quantity(&it.item_id)
                                    .saturating_add(qty);
                                profile.owned_pool.set_bank_quantity(&it.item_id, bank_next);
                                profile
                                    .owned_pool
                                    .set_consumable_quantity(&it.item_id, cons_next);
                            }
                        }
                        for cur in &q.rewards.currencies {
                            if cur.quantity > 0 {
                                let have = profile.owned_pool.currency(&cur.currency_id);
                                profile.owned_pool.set_currency(
                                    &cur.currency_id,
                                    have.saturating_add(cur.quantity),
                                );
                            }
                        }
                    }
                    profile.complete_quest(quest_id);
                }
                true
            }
            UnlockEffect::MasteryGuild {
                skill_id,
                rank_id,
                bonus_ids,
                ..
            } => 'guild: {
                let Some(target) = catalog.mastery_guild_ranks.get(rank_id) else {
                    break 'guild false;
                };
                for rank in catalog.mastery_guild_ranks.values().filter(|rank| {
                    rank.skill_id.as_ref() == Some(skill_id)
                        && rank.point_percent_required <= target.point_percent_required
                }) {
                    profile.unlock_mastery_guild_rank(skill_id, &rank.id);
                }
                for bid in bonus_ids {
                    if let Some(b) = catalog.mastery_guild_bonuses.get(bid)
                        && evaluate_requirements(&b.requirements, profile, catalog).is_unlocked()
                    {
                        profile.mastery_guild_bonuses.insert(bid.clone());
                    }
                }
                true
            }
            UnlockEffect::GearEquip {
                skill_id,
                item_id,
                slot_id,
                is_toolbelt,
                is_food,
            } => 'gear: {
                let Some(item) = catalog.items.get(item_id) else {
                    break 'gear false;
                };
                if !profile.owned_pool.is_owned(item_id) {
                    profile.owned_pool.set_bank_quantity(item_id, 1);
                    profile.owned_pool.set_consumable_quantity(item_id, 1);
                }
                let slot = if *is_food {
                    upgrades::UpgradeSlot::Food
                } else if *is_toolbelt {
                    upgrades::UpgradeSlot::Toolbelt(slot_id.clone())
                } else {
                    upgrades::UpgradeSlot::Equipment(slot_id.clone())
                };
                if !upgrades::gear_requirements_met(catalog, profile, skill_id, item, &slot) {
                    break 'gear false;
                }
                let base = profile.loadout_for_skill(skill_id);
                let mut lo = base.clone();
                if *is_food {
                    lo.food = Some(ConsumableSlotConfig::new(item_id, DepletionMode::Deplete));
                } else if *is_toolbelt {
                    equip_toolbelt_safely(catalog, &mut lo, slot_id, item_id, &base);
                } else {
                    equip_item_safely(catalog, &mut lo, slot_id, item_id, &base);
                }
                profile.skill_loadouts.insert(skill_id.clone(), lo);
                true
            }
            UnlockEffect::GearSet { skill_ids, pieces } => 'set: {
                if skill_ids.is_empty() || pieces.is_empty() {
                    break 'set false;
                }
                for (item_id, _, _) in pieces {
                    if !catalog.items.contains_key(item_id) {
                        break 'set false;
                    }
                    if !profile.owned_pool.is_owned(item_id) {
                        profile.owned_pool.set_bank_quantity(item_id, 1);
                        profile.owned_pool.set_consumable_quantity(item_id, 1);
                    }
                }
                let mut next_loadouts = Vec::with_capacity(skill_ids.len());
                for skill_id in skill_ids {
                    let base = profile.loadout_for_skill(skill_id);
                    let mut lo = base.clone();
                    for (item_id, slot_id, is_toolbelt) in pieces {
                        let item = &catalog.items[item_id];
                        let slot = if *is_toolbelt {
                            upgrades::UpgradeSlot::Toolbelt(slot_id.clone())
                        } else {
                            upgrades::UpgradeSlot::Equipment(slot_id.clone())
                        };
                        if !upgrades::gear_requirements_met(catalog, profile, skill_id, item, &slot)
                        {
                            break 'set false;
                        }
                        if *is_toolbelt {
                            equip_toolbelt_safely(catalog, &mut lo, slot_id, item_id, &base);
                        } else {
                            equip_item_safely(catalog, &mut lo, slot_id, item_id, &base);
                        }
                    }
                    next_loadouts.push((skill_id.clone(), lo));
                }
                for (skill_id, lo) in next_loadouts {
                    profile.skill_loadouts.insert(skill_id, lo);
                }
                true
            }
            _ => self.apply_verified_to_profile(catalog, profile),
        };
        profile.skills = saved_skills;
        ok
    }

    /// Legally apply this unlock to a live `Ledger` profile during Stage 3 validation.
    /// NEVER mints unowned items or bypasses equipment/astrology/ranching/shop/mastery requirements (F2).
    pub fn apply_verified_to_profile(
        &self,
        catalog: &GameCatalog,
        profile: &mut PlayerProfile,
    ) -> bool {
        match &self.effect {
            UnlockEffect::ShopPurchase {
                purchase_id,
                target_count,
                chain_steps,
                shortcut_id,
            } => {
                let mut trial = profile.clone();
                let credit_shop_provides =
                    |p: &mut PlayerProfile, shop: &mi2_data::ShopPurchase, delta: u32| {
                        if delta == 0 {
                            return;
                        }
                        for it in &shop.provides.items {
                            if it.quantity > 0 {
                                let add = (it.quantity as u64).saturating_mul(u64::from(delta));
                                let cur_b = p.owned_pool.bank_quantity(&it.item_id);
                                let next_b = cur_b.saturating_add(add);
                                p.owned_pool.set_bank_quantity(&it.item_id, next_b);
                                if p.owned_pool.consumable_quantities.contains_key(&it.item_id) {
                                    let cur_c = p.owned_pool.consumable_quantity(&it.item_id);
                                    p.owned_pool.set_consumable_quantity(
                                        &it.item_id,
                                        cur_c.saturating_add(add).max(next_b),
                                    );
                                }
                            }
                        }
                        for cur in &shop.provides.currencies {
                            if cur.quantity > 0 {
                                let add = cur.quantity.saturating_mul(i64::from(delta));
                                let have = p.owned_pool.currency(&cur.currency_id);
                                p.owned_pool
                                    .set_currency(&cur.currency_id, have.saturating_add(add));
                            }
                        }
                    };
                for (pid, cnt) in chain_steps {
                    let cur = trial.shop_purchase_count(pid);
                    if cur < *cnt {
                        let Some(shop) = catalog.shop_purchases.get(pid) else {
                            return false;
                        };
                        if !evaluate_requirements(
                            &catalog.effective_shop_purchase_requirements(shop),
                            &trial,
                            catalog,
                        )
                        .is_unlocked()
                        {
                            return false;
                        }
                        trial.set_shop_purchase(pid, *cnt);
                        credit_shop_provides(&mut trial, shop, *cnt - cur);
                    }
                }
                if !purchase_id.is_empty() {
                    let cur = trial.shop_purchase_count(purchase_id);
                    if cur + 1 != *target_count {
                        return false;
                    }
                    let Some(shop) = catalog.shop_purchases.get(purchase_id) else {
                        return false;
                    };
                    if !evaluate_requirements(
                        &catalog.effective_shop_purchase_requirements(shop),
                        &trial,
                        catalog,
                    )
                    .is_unlocked()
                    {
                        return false;
                    }
                    trial.set_shop_purchase(purchase_id, *target_count);
                    credit_shop_provides(&mut trial, shop, 1);
                }
                if let Some(sc) = shortcut_id {
                    if trial.agility_shortcuts.contains(sc) {
                        return false;
                    }
                    let Some(obs) = catalog.agility_obstacles.get(sc) else {
                        return false;
                    };
                    if !evaluate_requirements(&obs.shortcut_requirements, &trial, catalog)
                        .is_unlocked()
                    {
                        return false;
                    }
                    trial.agility_shortcuts.insert(sc.clone());
                }
                *profile = trial;
                true
            }
            UnlockEffect::MasteryGuild {
                skill_id,
                rank_id,
                bonus_ids,
                ..
            } => {
                if !crate::mastery::owns_rank(catalog, profile, skill_id, rank_id) {
                    return false;
                }
                for bid in bonus_ids {
                    if let Some(bonus) = catalog.mastery_guild_bonuses.get(bid)
                        && evaluate_requirements(&bonus.requirements, profile, catalog)
                            .is_unlocked()
                    {
                        profile.mastery_guild_bonuses.insert(bid.clone());
                    }
                }
                true
            }
            UnlockEffect::Upgrade(cand) => cand.apply(catalog, profile).is_ok(),
            UnlockEffect::GearEquip {
                skill_id,
                item_id,
                slot_id,
                is_toolbelt,
                is_food,
            } => {
                let owned = if *is_food {
                    profile.owned_pool.consumable_quantity(item_id) > 0
                        || profile.owned_pool.bank_quantity(item_id) > 0
                } else {
                    upgrades::profile_owns(profile, item_id)
                };
                if !owned {
                    return false;
                }
                let Some(item) = catalog.items.get(item_id) else {
                    return false;
                };
                let slot = if *is_food {
                    upgrades::UpgradeSlot::Food
                } else if *is_toolbelt {
                    upgrades::UpgradeSlot::Toolbelt(slot_id.clone())
                } else {
                    upgrades::UpgradeSlot::Equipment(slot_id.clone())
                };
                if !upgrades::gear_requirements_met(catalog, profile, skill_id, item, &slot) {
                    return false;
                }
                let base = profile.loadout_for_skill(skill_id);
                let mut lo = base.clone();
                if *is_food {
                    lo.food = Some(ConsumableSlotConfig::new(item_id, DepletionMode::Deplete));
                } else if *is_toolbelt {
                    equip_toolbelt_safely(catalog, &mut lo, slot_id, item_id, &base);
                } else {
                    equip_item_safely(catalog, &mut lo, slot_id, item_id, &base);
                }
                profile.skill_loadouts.insert(skill_id.clone(), lo);
                true
            }
            UnlockEffect::GearSet { skill_ids, pieces } => {
                if skill_ids.is_empty() || pieces.is_empty() {
                    return false;
                }
                let mut next_loadouts = Vec::with_capacity(skill_ids.len());
                for skill_id in skill_ids {
                    let base = profile.loadout_for_skill(skill_id);
                    let mut lo = base.clone();
                    for (item_id, slot_id, is_toolbelt) in pieces {
                        if !upgrades::profile_owns(profile, item_id) {
                            return false;
                        }
                        let Some(item) = catalog.items.get(item_id) else {
                            return false;
                        };
                        let slot = if *is_toolbelt {
                            upgrades::UpgradeSlot::Toolbelt(slot_id.clone())
                        } else {
                            upgrades::UpgradeSlot::Equipment(slot_id.clone())
                        };
                        if !upgrades::gear_requirements_met(catalog, profile, skill_id, item, &slot)
                        {
                            return false;
                        }
                        if *is_toolbelt {
                            equip_toolbelt_safely(catalog, &mut lo, slot_id, item_id, &base);
                        } else {
                            equip_item_safely(catalog, &mut lo, slot_id, item_id, &base);
                        }
                    }
                    next_loadouts.push((skill_id.clone(), lo));
                }
                for (skill_id, lo) in next_loadouts {
                    profile.skill_loadouts.insert(skill_id, lo);
                }
                true
            }
            UnlockEffect::Quest { quest_id, .. } => {
                if profile.has_completed_quest(quest_id) {
                    return true;
                }
                if !profile.claimable_quests.contains(quest_id) {
                    return false;
                }
                if let Some(q) = catalog.quests.get(quest_id) {
                    for it in &q.rewards.items {
                        if it.quantity > 0 {
                            let qty = it.quantity as u64;
                            let bank_next = profile
                                .owned_pool
                                .bank_quantity(&it.item_id)
                                .saturating_add(qty);
                            let cons_next = profile
                                .owned_pool
                                .consumable_quantity(&it.item_id)
                                .saturating_add(qty);
                            profile.owned_pool.set_bank_quantity(&it.item_id, bank_next);
                            profile
                                .owned_pool
                                .set_consumable_quantity(&it.item_id, cons_next);
                        }
                    }
                    for cur in &q.rewards.currencies {
                        if cur.quantity > 0 {
                            let have = profile.owned_pool.currency(&cur.currency_id);
                            profile
                                .owned_pool
                                .set_currency(&cur.currency_id, have.saturating_add(cur.quantity));
                        }
                    }
                }
                profile.complete_quest(quest_id);
                true
            }
            UnlockEffect::FarmingPlot { plot_id } => {
                let Some(plot) = catalog.farming_plots.get(plot_id) else {
                    return false;
                };
                if profile.is_farming_plot_unlocked(plot_id)
                    || !evaluate_requirements(
                        &catalog.effective_farming_plot_requirements(plot),
                        profile,
                        catalog,
                    )
                    .is_unlocked()
                {
                    return false;
                }
                if profile.farming.unlocked_plots.is_empty()
                    && !profile.unlocked_farming_plots.is_empty()
                {
                    profile.farming.unlocked_plots = profile.unlocked_farming_plots.clone();
                }
                profile.farming.unlocked_plots.insert(plot_id.clone());
                profile.unlocked_farming_plots = profile.farming.unlocked_plots.clone();
                true
            }
            UnlockEffect::Ranching(inv) => inv.apply(catalog, profile).is_ok(),
        }
    }
}

/// Screened unlock candidate with fast estimated cost/savings.
#[derive(Clone)]
pub(crate) struct ScreenedUnlock {
    pub unlock: CampaignUnlock,
    pub priority_score: f64,
}

fn canonical_currency_id(id: &str) -> String {
    if crate::chain::is_gp_currency(id) {
        "MelvorBase:GoldPieces".to_string()
    } else {
        id.to_string()
    }
}

fn add_cost_bundle(
    costs: &CostBundle,
    items: &mut BTreeMap<String, f64>,
    currencies: &mut BTreeMap<String, f64>,
) {
    for it in &costs.items {
        if it.quantity > 0 {
            *items.entry(it.item_id.clone()).or_default() += it.quantity as f64;
        }
    }
    for cur in &costs.currencies {
        if cur.quantity > 0 {
            *currencies
                .entry(canonical_currency_id(&cur.currency_id))
                .or_default() += cur.quantity as f64;
        }
    }
}

pub(crate) fn extract_level_prereqs(
    reqs: &[mi2_data::requirements::Requirement],
    profile: &PlayerProfile,
    out: &mut BTreeMap<String, u32>,
) -> bool {
    let (and_entries, or_groups) = mi2_data::requirements::partition_condition_group(reqs);
    for r in and_entries {
        if let RequirementKind::Level { skill_id, level } = &r.kind {
            if *level > MAX_LIVE_SKILL_LEVEL {
                return false;
            }
            if profile.skill_level(skill_id) < *level {
                let entry = out.entry(skill_id.clone()).or_default();
                *entry = (*entry).max(*level);
            }
        }
    }
    for group in or_groups {
        // If any branch of the OR-group is already satisfied on `profile`, no extra level
        // prerequisite is required for this group.
        let already_met = group.iter().any(|r| match &r.kind {
            RequirementKind::Level { skill_id, level } => profile.skill_level(skill_id) >= *level,
            RequirementKind::QuestComplete { quest_id } => profile.has_completed_quest(quest_id),
            RequirementKind::ShopPurchase {
                purchase_id,
                amount,
            } => profile.shop_purchase_count(purchase_id) >= *amount,
            RequirementKind::MasteryGuildRank { skill_id, rank_id } => {
                profile.has_mastery_guild_rank(skill_id, rank_id)
            }
            _ => false,
        });
        if already_met {
            continue;
        }
        let level_branches: Vec<(&str, u32)> = group
            .iter()
            .filter_map(|r| match &r.kind {
                RequirementKind::Level { skill_id, level } => Some((skill_id.as_str(), *level)),
                _ => None,
            })
            .collect();
        if level_branches.is_empty() {
            continue;
        }
        let all_are_level = level_branches.len() == group.len();
        let feasible: Vec<(&str, u32)> = level_branches
            .into_iter()
            .filter(|&(_, lvl)| lvl <= MAX_LIVE_SKILL_LEVEL)
            .collect();
        if feasible.is_empty() {
            if all_are_level {
                return false;
            }
            continue;
        }
        // Pick the single closest feasible Level branch (smallest level gap, tie-broken
        // deterministically by target level then skill ID) instead of demanding every branch.
        if let Some((sid, lvl)) = feasible.into_iter().min_by(|a, b| {
            let gap_a = a.1.saturating_sub(profile.skill_level(a.0));
            let gap_b = b.1.saturating_sub(profile.skill_level(b.0));
            gap_a
                .cmp(&gap_b)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.0.cmp(b.0))
        }) {
            let entry = out.entry(sid.to_string()).or_default();
            *entry = (*entry).max(lvl);
        }
    }
    true
}

type AcquisitionEstimate = (
    f64,
    BTreeMap<String, f64>,
    BTreeMap<String, f64>,
    BTreeMap<String, u32>,
);

fn add_scaled_cost_bundle(
    costs: &CostBundle,
    qty: f64,
    items: &mut BTreeMap<String, f64>,
    currencies: &mut BTreeMap<String, f64>,
) {
    for it in &costs.items {
        if it.quantity > 0 {
            *items.entry(it.item_id.clone()).or_default() += it.quantity as f64 * qty;
        }
    }
    for cur in &costs.currencies {
        if cur.quantity > 0 {
            *currencies
                .entry(canonical_currency_id(&cur.currency_id))
                .or_default() += cur.quantity as f64 * qty;
        }
    }
}

fn add_supply_requirements(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    sol: &LpSolution,
    excluded: &BTreeSet<String>,
    items: &BTreeMap<String, f64>,
    levels: &mut BTreeMap<String, u32>,
) -> bool {
    for (id, &qty) in items {
        if profile.owned_pool.bank_quantity(id) as f64 >= qty {
            continue;
        }
        let Some((_, _, _, prereqs)) =
            estimate_item_acquisition_hours(catalog, profile, id, qty, sol, excluded)
        else {
            return false;
        };
        for (sid, level) in prereqs {
            if upgrades::excludes_training(catalog, excluded, &sid)
                && profile.skill_level(&sid) < level
            {
                return false;
            }
            let need = levels.entry(sid).or_default();
            *need = (*need).max(level);
        }
    }
    true
}

fn estimate_item_acquisition_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    item_id: &str,
    qty: f64,
    sol: &LpSolution,
    excluded: &BTreeSet<String>,
) -> Option<AcquisitionEstimate> {
    estimate_item_acquisition_hours_inner(catalog, profile, item_id, qty, sol, excluded, 0)
}

fn estimate_item_acquisition_hours_inner(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    item_id: &str,
    qty: f64,
    sol: &LpSolution,
    excluded: &BTreeSet<String>,
    depth: u8,
) -> Option<AcquisitionEstimate> {
    if depth > 2 {
        return None;
    }
    if profile.owned_pool.bank_quantity(item_id) as f64 >= qty
        || (upgrades::profile_owns(profile, item_id) && qty <= 1.0)
    {
        return Some((0.0, BTreeMap::new(), BTreeMap::new(), BTreeMap::new()));
    }
    if sol.item_shadow_hours.contains_key(item_id)
        && (excluded.is_empty() || sol.produced_items.get(item_id).is_some_and(|q| *q > 0.))
    {
        return Some((
            0.0,
            BTreeMap::from([(item_id.to_string(), qty)]),
            BTreeMap::new(),
            BTreeMap::new(),
        ));
    }
    let sources = catalog
        .acquisition_index
        .sources_for_item(item_id, profile, true);
    let mut best: Option<(f64, AcquisitionEstimate)> = None;
    for s in sources {
        if crate::chain::probes::source_uses_excluded_skill(
            catalog,
            profile,
            excluded,
            &s.source_id,
        ) || s
            .skill_id
            .as_deref()
            .is_some_and(|sid| upgrades::excludes_training(catalog, excluded, sid))
        {
            continue;
        }
        let mut prereqs: BTreeMap<String, u32> = BTreeMap::new();
        let mut blocked_hard = false;
        for unmet in s.status.unmet() {
            if unmet.kind == "Level" {
                if let (Some(sid), Some(req_lvl)) = (&unmet.target_id, unmet.required) {
                    let lvl = req_lvl.ceil() as u32;
                    if lvl <= MAX_LIVE_SKILL_LEVEL {
                        let e = prereqs.entry(sid.clone()).or_default();
                        *e = (*e).max(lvl);
                    } else {
                        blocked_hard = true;
                    }
                }
            } else if matches!(unmet.kind.as_str(), "OrGroup" | "AreaUnlock") {
                // Handled by parent skill / area unlock extraction below.
            } else {
                blocked_hard = true;
            }
        }
        if blocked_hard {
            continue;
        }
        // Propagate parent skill unlock gates (e.g. Thieving -> Cooking 10, Agility -> Cooking 15,
        // Astrology -> Woodcutting 8 / Farming 5).
        if let Some(sid) = &s.skill_id
            && let Some(sk) = catalog.skills.get(sid)
            && !extract_level_prereqs(&sk.requirements, profile, &mut prereqs)
        {
            continue;
        }

        let mut item_costs = BTreeMap::new();
        let mut curr_costs = BTreeMap::new();
        let expected_per_action = s.expected_quantity_per_action.unwrap_or(0.0);

        let direct_h = match &s.kind {
            SourceKind::ShopPurchase { purchase_id } => {
                let Some(shop) = catalog.shop_purchases.get(purchase_id) else {
                    continue;
                };
                if shop.default_buy_limit > 0 && (shop.default_buy_limit as f64) < qty {
                    continue;
                }
                add_scaled_cost_bundle(&shop.costs, qty, &mut item_costs, &mut curr_costs);
                0.0
            }
            SourceKind::Recipe { recipe_id, .. } => {
                if let Some(rec) = catalog.artisan_recipes.get(recipe_id) {
                    let out_qty = rec
                        .products
                        .iter()
                        .find(|p| p.item_id == item_id)
                        .map_or(expected_per_action.max(0.01), |p| {
                            (p.quantity.max(1) as f64) * p.chance.clamp(0.01, 1.0)
                        });
                    let crafts = (qty / out_qty).ceil();
                    add_scaled_cost_bundle(
                        &rec.ingredients,
                        crafts,
                        &mut item_costs,
                        &mut curr_costs,
                    );
                    (rec.base_interval * (rec.steps.max(1) as f64) / 3_600_000.0) * crafts
                } else if let Some(cook) = catalog.cooking_recipes.get(recipe_id) {
                    let crafts = qty.ceil();
                    add_scaled_cost_bundle(
                        &cook.ingredients,
                        crafts,
                        &mut item_costs,
                        &mut curr_costs,
                    );
                    (cook.base_interval / 3_600_000.0) * crafts
                } else if let Some(upg) = catalog.item_upgrades.get(recipe_id) {
                    let crafts = (qty / upg.quantity_per_upgrade.max(1) as f64).ceil();
                    add_scaled_cost_bundle(&upg.costs, crafts, &mut item_costs, &mut curr_costs);
                    0.0
                } else {
                    continue;
                }
            }
            SourceKind::Gathering { recipe_id, .. } => {
                let rate_per_act = expected_per_action.max(1e-5);
                if let Some(m) = catalog.mining_recipes.get(recipe_id) {
                    (m.base_interval / 3_600_000.0) * (qty / rate_per_act)
                } else if let Some(w) = catalog.woodcutting_recipes.get(recipe_id) {
                    (w.base_interval / 3_600_000.0) * (qty / rate_per_act)
                } else if let Some(f) = catalog.fishing_recipes.get(recipe_id) {
                    (0.5 * (f.base_min_interval + f.base_max_interval) / 3_600_000.0)
                        * (qty / rate_per_act)
                } else if let Some(t) = catalog.thieving_recipes.get(recipe_id) {
                    if expected_per_action <= 0.0 {
                        continue;
                    }
                    let stage_h = (t.base_interval * (t.stages.max(1) as f64)) / 3_600_000.0;
                    stage_h * (qty / expected_per_action) * 1.25
                } else if let Some(course) = catalog.agility_courses.get(recipe_id) {
                    if expected_per_action <= 0.0 {
                        continue;
                    }
                    let lap_ms = course
                        .paths
                        .iter()
                        .filter_map(|pid| catalog.agility_course_paths.get(pid))
                        .map(|path| {
                            path.obstacles
                                .iter()
                                .filter_map(|oid| catalog.agility_obstacles.get(oid))
                                .map(|o| o.base_interval)
                                .sum::<f64>()
                        })
                        .filter(|&ms| ms > 0.0)
                        .fold(f64::INFINITY, f64::min);
                    let lap_h = if lap_ms.is_finite() {
                        lap_ms / 3_600_000.0
                    } else {
                        15.0 / 3600.0
                    };
                    let laps = (qty / expected_per_action).ceil();
                    if let Some(entry) = &course.entry_cost {
                        add_scaled_cost_bundle(entry, laps, &mut item_costs, &mut curr_costs);
                    }
                    lap_h * laps
                } else if let Some(animal) = catalog.hunting_animals.get(recipe_id) {
                    if expected_per_action <= 0.0 {
                        continue;
                    }
                    let avg_steps = 0.5
                        * (animal.base_min_tracking_steps + animal.base_max_tracking_steps).max(2)
                            as f64;
                    let avg_int =
                        0.5 * (animal.base_min_track_interval + animal.base_max_track_interval);
                    let hunt_h = (avg_steps * avg_int / 3_600_000.0).max(5.0 / 3600.0);
                    hunt_h * (qty / expected_per_action)
                } else if let Some(c) = catalog.astrology_constellations.get(recipe_id) {
                    if expected_per_action <= 0.0 {
                        continue;
                    }
                    (c.base_interval / 3_600_000.0) * (qty / expected_per_action)
                } else {
                    continue;
                }
            }
            SourceKind::Passive { recipe_id, .. } => {
                if expected_per_action <= 0.0 {
                    continue;
                }
                if let Some(f) = catalog.farming_recipes.get(recipe_id) {
                    let harvests = (qty / expected_per_action).ceil();
                    add_scaled_cost_bundle(
                        &f.ingredients,
                        harvests,
                        &mut item_costs,
                        &mut curr_costs,
                    );
                    0.02 * harvests
                } else if let Some(m) = catalog.grain_mill_recipes.get(recipe_id) {
                    let runs = (qty / expected_per_action).ceil();
                    add_scaled_cost_bundle(&m.ingredients, runs, &mut item_costs, &mut curr_costs);
                    0.02 * runs
                } else {
                    0.05 * (qty / expected_per_action).ceil()
                }
            }
            SourceKind::CombatDrop { enemy_id, area_ids } => {
                if expected_per_action <= 0.0 {
                    continue;
                }
                let Some(enemy) = catalog.enemies.get(enemy_id) else {
                    continue;
                };
                let mut best_area_prereqs: Option<BTreeMap<String, u32>> = None;
                for aid in area_ids {
                    if let Some(area) = catalog.combat_areas.get(aid) {
                        let mut ap = BTreeMap::new();
                        if extract_level_prereqs(
                            &catalog.effective_combat_area_requirements(area),
                            profile,
                            &mut ap,
                        ) {
                            let score: u32 = ap.values().sum();
                            if best_area_prereqs
                                .as_ref()
                                .is_none_or(|cur| score < cur.values().sum::<u32>())
                            {
                                best_area_prereqs = Some(ap);
                            }
                        }
                    }
                }
                if !area_ids.is_empty() && best_area_prereqs.is_none() {
                    continue;
                }
                if let Some(ap) = best_area_prereqs {
                    for (sid, lvl) in ap {
                        let e = prereqs.entry(sid).or_default();
                        *e = (*e).max(lvl);
                    }
                }
                let enemy_lvl = enemy.levels.values().copied().max().unwrap_or(1);
                let hp_lvl = enemy
                    .levels
                    .get("MelvorBase:Hitpoints")
                    .copied()
                    .unwrap_or(enemy_lvl.max(2));
                let enemy_hp = (hp_lvl as f64 * 10.0).max(20.0);
                let est_dps = (4.0 + (enemy_lvl as f64) * 0.45).max(5.0);
                let kill_h = ((enemy_hp / est_dps) + 3.0) / 3600.0;
                kill_h * (qty / expected_per_action)
            }
            SourceKind::DungeonReward { dungeon_id } => {
                if expected_per_action <= 0.0 {
                    continue;
                }
                let Some(dungeon) = catalog.dungeons.get(dungeon_id) else {
                    continue;
                };
                if !extract_level_prereqs(
                    &catalog.effective_dungeon_requirements(dungeon),
                    profile,
                    &mut prereqs,
                ) {
                    continue;
                }
                let total_hp: f64 = dungeon
                    .waves
                    .iter()
                    .map(|w| {
                        w.enemies
                            .first()
                            .and_then(|e| catalog.enemies.get(&e.enemy_id))
                            .map_or(50.0, |en| {
                                let hl =
                                    en.levels.get("MelvorBase:Hitpoints").copied().unwrap_or(10);
                                (hl as f64 * 10.0).max(20.0)
                            })
                    })
                    .sum();
                let clear_h = ((total_hp / 15.0) + (dungeon.waves.len() as f64 * 3.0)) / 3600.0;
                clear_h * (qty / expected_per_action)
            }
            SourceKind::CombatAreaReward { area_id } => {
                if expected_per_action <= 0.0 {
                    continue;
                }
                let Some(area) = catalog.combat_areas.get(area_id) else {
                    continue;
                };
                if !extract_level_prereqs(
                    &catalog.effective_combat_area_requirements(area),
                    profile,
                    &mut prereqs,
                ) {
                    continue;
                }
                let clear_h = ((area.enemies.len().max(1) as f64) * 15.0) / 3600.0;
                clear_h * (qty / expected_per_action)
            }
            SourceKind::Openable { container_item_id } => {
                if expected_per_action <= 0.0 || container_item_id == item_id {
                    continue;
                }
                let need_containers = (qty / expected_per_action).ceil();
                let Some((sub_h, sub_ic, sub_cc, sub_pl)) = estimate_item_acquisition_hours_inner(
                    catalog,
                    profile,
                    container_item_id,
                    need_containers,
                    sol,
                    excluded,
                    depth + 1,
                ) else {
                    continue;
                };
                for (k, v) in sub_ic {
                    *item_costs.entry(k).or_default() += v;
                }
                for (k, v) in sub_cc {
                    *curr_costs.entry(k).or_default() += v;
                }
                for (k, v) in sub_pl {
                    let e = prereqs.entry(k).or_default();
                    *e = (*e).max(v);
                }
                sub_h
            }
            SourceKind::AgilityReward { course_id, path_id } => {
                if expected_per_action <= 0.0 {
                    continue;
                }
                let Some(course) = catalog.agility_courses.get(course_id) else {
                    continue;
                };
                if !extract_level_prereqs(
                    &catalog.effective_agility_course_requirements(course),
                    profile,
                    &mut prereqs,
                ) {
                    continue;
                }
                let lap_ms = path_id
                    .as_ref()
                    .and_then(|pid| catalog.agility_course_paths.get(pid))
                    .map(|p| {
                        p.obstacles
                            .iter()
                            .filter_map(|oid| catalog.agility_obstacles.get(oid))
                            .map(|o| o.base_interval)
                            .sum::<f64>()
                    })
                    .filter(|&ms| ms > 0.0)
                    .unwrap_or_else(|| {
                        course
                            .paths
                            .iter()
                            .filter_map(|pid| catalog.agility_course_paths.get(pid))
                            .map(|p| {
                                p.obstacles
                                    .iter()
                                    .filter_map(|oid| catalog.agility_obstacles.get(oid))
                                    .map(|o| o.base_interval)
                                    .sum::<f64>()
                            })
                            .filter(|&ms| ms > 0.0)
                            .fold(f64::INFINITY, f64::min)
                    });
                let lap_h = if lap_ms.is_finite() {
                    lap_ms / 3_600_000.0
                } else {
                    15.0 / 3600.0
                };
                let laps = (qty / expected_per_action).ceil();
                if let Some(entry) = &course.entry_cost {
                    add_scaled_cost_bundle(entry, laps, &mut item_costs, &mut curr_costs);
                }
                lap_h * laps
            }
            SourceKind::QuestReward { quest_id } => {
                // One-time quest rewards are handled as dedicated Quest unlocks unless already
                // claimable; skip infinite-qty scaling here.
                if qty > 1.0 && !profile.claimable_quests.contains(quest_id) {
                    continue;
                }
                if profile.claimable_quests.contains(quest_id) {
                    0.0
                } else {
                    continue;
                }
            }
            SourceKind::MasteryGuildReward { .. } => {
                // Mastery Guild rewards are discovered as dedicated MasteryGuild unlocks.
                continue;
            }
            SourceKind::SlayerMaster { .. } => {
                if expected_per_action <= 0.0 {
                    continue;
                }
                (15.0 / 3600.0) * (qty / expected_per_action)
            }
            SourceKind::BuryItem { item_id: bone_id } => {
                if expected_per_action <= 0.0 || bone_id == item_id {
                    continue;
                }
                let need_bones = (qty / expected_per_action).ceil();
                let Some((sub_h, sub_ic, sub_cc, sub_pl)) = estimate_item_acquisition_hours_inner(
                    catalog,
                    profile,
                    bone_id,
                    need_bones,
                    sol,
                    excluded,
                    depth + 1,
                ) else {
                    continue;
                };
                for (k, v) in sub_ic {
                    *item_costs.entry(k).or_default() += v;
                }
                for (k, v) in sub_cc {
                    *curr_costs.entry(k).or_default() += v;
                }
                for (k, v) in sub_pl {
                    let e = prereqs.entry(k).or_default();
                    *e = (*e).max(v);
                }
                sub_h
            }
            SourceKind::SellItem { .. }
            | SourceKind::RewardMode { .. }
            | SourceKind::UseBankStock => continue,
        };
        if !direct_h.is_finite() || direct_h > 400.0 {
            continue;
        }
        let mut total_score = direct_h;
        for (iid, &q) in &item_costs {
            total_score += sol.item_shadow_hours.get(iid).copied().unwrap_or(0.01) * q;
        }
        for (cid, &q) in &curr_costs {
            total_score += sol.currency_shadow_hours.get(cid).copied().unwrap_or(1e-5) * q;
        }
        // Account for cross-skill detour leveling cost when ranking acquisition sources.
        for (sid, &req_lvl) in &prereqs {
            let cur_lvl = profile.skill_level(sid);
            if req_lvl > cur_lvl && !sol.total_xp_by_skill.contains_key(sid) {
                let xp_gap = (crate::skills::standard_xp_for_level(req_lvl)
                    - crate::skills::standard_xp_for_level(cur_lvl))
                .max(0.0);
                total_score += (xp_gap / 15_000.0).min(80.0);
            }
        }
        if best.as_ref().is_none_or(|(score, _)| total_score < *score) {
            best = Some((total_score, (direct_h, item_costs, curr_costs, prereqs)));
        }
    }
    best.map(|(_, est)| est)
}

fn is_excluded(
    catalog: &GameCatalog,
    excluded: &BTreeSet<String>,
    prereq_levels: &BTreeMap<String, u32>,
    affected: &BTreeSet<String>,
) -> bool {
    if excluded.is_empty() {
        return false;
    }
    for sid in prereq_levels.keys() {
        if upgrades::excludes_training(catalog, excluded, sid) {
            return true;
        }
    }
    if affected.len() == 1
        && let Some(only) = affected.iter().next()
        && upgrades::excludes_training(catalog, excluded, only)
    {
        return true;
    }
    false
}

/// Discover all candidate `CampaignUnlock`s across Shop, Mastery Guild, Astrology,
/// Gear/Synergy Tools/Set Bonuses, Quests, Farming Plots, Ranching Lands/Enclosures,
/// and Combat/Safe-Skilling Kits.
#[allow(clippy::too_many_arguments)]
pub(crate) fn discover_campaign_unlocks(
    runner: &SimRunner,
    profile: &PlayerProfile,
    matrix: &ActivityMatrix,
    sol: &LpSolution,
    excluded: &BTreeSet<String>,
    already_applied: &BTreeSet<String>,
    token: &SimJobToken,
    mut on_stage: impl FnMut(&str),
) -> Result<Vec<CampaignUnlock>, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    let catalog = runner.catalog();
    let target_skills: BTreeSet<String> = matrix.target_levels.keys().cloned().collect();
    let all_relevant_skills: BTreeSet<String> = {
        let mut s = target_skills.clone();
        for &(col_idx, _) in &sol.column_allocations {
            if let Some(sid) = &matrix.columns[col_idx].primary_skill_id {
                s.insert(sid.clone());
            }
        }
        s
    };
    let deficit_text = sol.deficits.join(" | ");
    let mut out: Vec<CampaignUnlock> = Vec::new();
    let mut seen_ids: BTreeSet<String> = already_applied.clone();

    let mut push_unique = |u: CampaignUnlock| {
        if !seen_ids.contains(&u.id)
            && !is_excluded(catalog, excluded, &u.prereq_levels, &u.affected_skills)
        {
            seen_ids.insert(u.id.clone());
            out.push(u);
        }
    };

    // ==================== 1. Shop Purchases & Agility Shortcuts ====================
    on_stage("Shop purchases & Agility shortcuts");
    // Collect shop purchase IDs that unlock skills/recipes/automation/Auto-Eat/toolbelt slots/
    // Slayer & Combat areas/Dungeons, mapped to the skills they unlock!
    let mut special_shop_skills: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let combat_and_slayer: BTreeSet<String> = catalog
        .skills
        .values()
        .filter(|s| s.is_combat || s.id == "MelvorBase:Slayer")
        .map(|s| s.id.clone())
        .collect();
    let mut record_shop_reqs = |reqs: &[mi2_data::requirements::Requirement],
                                skills: &BTreeSet<String>| {
        for req in reqs {
            if let RequirementKind::ShopPurchase { purchase_id, .. } = &req.kind {
                special_shop_skills
                    .entry(purchase_id.clone())
                    .or_default()
                    .extend(skills.iter().cloned());
            }
        }
    };
    let farm_set = BTreeSet::from([FARMING.to_string()]);
    for r in catalog.farming_recipes.values() {
        record_shop_reqs(&r.automation_requirements, &farm_set);
        record_shop_reqs(&r.free_auto_watering_requirements, &farm_set);
    }
    for s in catalog.skills.values() {
        record_shop_reqs(&s.requirements, &BTreeSet::from([s.id.clone()]));
    }
    let astro_set = BTreeSet::from(["MelvorBase:Astrology".to_string()]);
    for c in catalog.astrology_constellations.values() {
        record_shop_reqs(
            &catalog.effective_astrology_constellation_requirements(c),
            &astro_set,
        );
    }
    let agil_set = BTreeSet::from([AGILITY.to_string()]);
    for c in catalog.agility_courses.values() {
        record_shop_reqs(&catalog.effective_agility_course_requirements(c), &agil_set);
    }
    for slot in catalog.toolbelt_slots.values() {
        let sks = slot
            .skill_id
            .as_ref()
            .map(|id| BTreeSet::from([id.clone()]))
            .unwrap_or_else(|| all_relevant_skills.clone());
        record_shop_reqs(&slot.unlock_requirements, &sks);
    }
    for area in catalog.combat_areas.values() {
        record_shop_reqs(
            &catalog.effective_combat_area_requirements(area),
            &combat_and_slayer,
        );
    }
    for dungeon in catalog.dungeons.values() {
        record_shop_reqs(
            &catalog.effective_dungeon_requirements(dungeon),
            &combat_and_slayer,
        );
    }
    for rec in catalog.artisan_recipes.values() {
        record_shop_reqs(
            &catalog.effective_artisan_recipe_requirements(rec),
            &BTreeSet::from([rec.skill_id.clone()]),
        );
    }
    let thiev_set = BTreeSet::from([THIEVING.to_string()]);
    for rec in catalog.thieving_recipes.values() {
        record_shop_reqs(
            &catalog.effective_thieving_recipe_requirements(rec),
            &thiev_set,
        );
    }
    for shop in catalog.shop_purchases.values() {
        if DISABLED_SHOP_PURCHASES.contains(&shop.id.as_str()) {
            continue;
        }
        let cur = profile.shop_purchase_count(&shop.id);
        let max_buy = if shop.default_buy_limit > 0 {
            shop.default_buy_limit as u32
        } else {
            continue; // Repeatable item buys are already instant LP columns!
        };
        if cur >= max_buy {
            continue;
        }
        let has_bonuses = shop.provides.bonuses.is_some();
        let is_auto_eat = shop.id.contains("AutoEat")
            || shop.display_name.contains("Auto Eat")
            || shop.display_name.contains("Auto-Eat");
        let is_special = special_shop_skills.contains_key(&shop.id) || is_auto_eat;
        if !has_bonuses && !is_special {
            continue;
        }
        let mut prereq_levels = BTreeMap::new();
        let reqs = catalog.effective_shop_purchase_requirements(shop);
        if !extract_level_prereqs(&reqs, profile, &mut prereq_levels) {
            continue;
        }
        // Recursively expand prerequisite ShopPurchase DAG so multi-tier & diamond
        // chains (e.g. D -> [C, B], C -> [B], B -> [A]) purchase every transitive
        // prerequisite before its dependents and carry the maximum required count.
        let mut max_req: BTreeMap<String, u32> = BTreeMap::new();
        let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut visited_shop = BTreeSet::from([shop.id.clone()]);
        let mut queue: Vec<String> = vec![shop.id.clone()];
        let mut impossible = false;
        while let Some(cur_pid) = queue.pop() {
            let Some(cur_shop) = catalog.shop_purchases.get(&cur_pid) else {
                impossible = true;
                break;
            };
            let cur_reqs = catalog.effective_shop_purchase_requirements(cur_shop);
            if !extract_level_prereqs(&cur_reqs, profile, &mut prereq_levels) {
                impossible = true;
                break;
            }
            let status = evaluate_requirements(&cur_reqs, profile, catalog);
            for unmet in status.unmet() {
                match unmet.kind.as_str() {
                    "Level" => {}
                    "ShopPurchase" => {
                        if let (Some(pid), Some(req_cnt)) = (&unmet.target_id, unmet.required) {
                            let req_u32 = req_cnt.ceil() as u32;
                            if profile.shop_purchase_count(pid) < req_u32 {
                                if pid == &cur_pid {
                                    impossible = true;
                                    break;
                                }
                                let entry = max_req.entry(pid.clone()).or_default();
                                *entry = (*entry).max(req_u32);
                                deps.entry(cur_pid.clone()).or_default().push(pid.clone());
                                if visited_shop.insert(pid.clone()) {
                                    queue.push(pid.clone());
                                }
                            }
                        } else {
                            impossible = true;
                        }
                    }
                    _ => impossible = true,
                }
            }
            if impossible {
                break;
            }
        }
        if impossible {
            continue;
        }
        // Emit prerequisites in strict topological order (post-order DFS with cycle guard).
        let mut chain_steps: Vec<(String, u32)> = Vec::new();
        let mut emitted = BTreeSet::new();
        let mut visiting = BTreeSet::new();
        fn topo_visit(
            pid: &str,
            deps: &BTreeMap<String, Vec<String>>,
            max_req: &BTreeMap<String, u32>,
            visiting: &mut BTreeSet<String>,
            emitted: &mut BTreeSet<String>,
            out: &mut Vec<(String, u32)>,
        ) -> bool {
            if emitted.contains(pid) {
                return true;
            }
            if !visiting.insert(pid.to_string()) {
                return false;
            }
            if let Some(children) = deps.get(pid) {
                for child in children {
                    if !topo_visit(child, deps, max_req, visiting, emitted, out) {
                        return false;
                    }
                }
            }
            visiting.remove(pid);
            emitted.insert(pid.to_string());
            if let Some(&cnt) = max_req.get(pid) {
                out.push((pid.to_string(), cnt));
            }
            true
        }
        if let Some(root_deps) = deps.get(&shop.id) {
            for child in root_deps {
                if !topo_visit(
                    child,
                    &deps,
                    &max_req,
                    &mut visiting,
                    &mut emitted,
                    &mut chain_steps,
                ) {
                    impossible = true;
                    break;
                }
            }
        }
        if impossible {
            continue;
        }

        let mut item_costs = BTreeMap::new();
        let mut currency_costs = BTreeMap::new();
        add_cost_bundle(&shop.costs, &mut item_costs, &mut currency_costs);
        for (pid, req_cnt) in &chain_steps {
            if let Some(prev_shop) = catalog.shop_purchases.get(pid) {
                let missing = req_cnt.saturating_sub(profile.shop_purchase_count(pid));
                for _ in 0..missing {
                    add_cost_bundle(&prev_shop.costs, &mut item_costs, &mut currency_costs);
                }
            }
        }
        // Also propagate skill-level prerequisites from acquiring required shop item costs
        // (e.g., Dragonite Bars require Mining/Smithing ~80+) so F7 never projects late-tier
        // upgrades onto Epoch 0!
        if !add_supply_requirements(
            catalog,
            profile,
            sol,
            excluded,
            &item_costs,
            &mut prereq_levels,
        ) {
            continue;
        }
        let target_count = cur + 1;
        let id = format!("shop:{}:{target_count}", shop.id);
        let mut affected = infer_modifier_skills(
            catalog,
            shop.provides.bonuses.as_ref(),
            &all_relevant_skills,
        );
        if let Some(unlocked_skills) = special_shop_skills.get(&shop.id) {
            for sid in unlocked_skills {
                if all_relevant_skills.contains(sid) {
                    affected.insert(sid.clone());
                }
            }
        }
        if is_auto_eat {
            for sid in combat_and_slayer
                .iter()
                .chain([THIEVING.to_string(), AGILITY.to_string()].iter())
            {
                if all_relevant_skills.contains(sid) {
                    affected.insert(sid.clone());
                }
            }
        }
        // Only mark `unblocks_deficit` when the LP actually has a deficit AND this pass addresses it.
        let unblocks = sol.had_deficit && is_special && !affected.is_empty();
        if affected.is_empty() && !unblocks {
            continue;
        }
        push_unique(CampaignUnlock {
            id,
            kind: UnlockKind::Shop,
            label: format!("Buy {}", shop.display_name),
            affected_skills: affected,
            item_costs,
            currency_costs,
            prereq_levels,
            direct_setup_hours: 0.01,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            unblocks_deficit: unblocks,
            effect: UnlockEffect::ShopPurchase {
                purchase_id: shop.id.clone(),
                target_count,
                chain_steps,
                shortcut_id: None,
            },
        });
    }
    // Also discover Agility shortcuts from existing purchases module, with real costs & requirements.
    for p in purchases::discover(catalog, profile, 3) {
        if let Some(rest) = p.id.strip_prefix("shortcut:") {
            let obstacle_id = rest.split('|').next().unwrap_or(rest).to_string();
            let Some(obs) = catalog.agility_obstacles.get(&obstacle_id) else {
                continue;
            };
            let Some(sc_costs) = obs.shortcut_costs.as_ref() else {
                continue;
            };
            let mut prereq_levels = p.levels.clone();
            if !extract_level_prereqs(&obs.shortcut_requirements, profile, &mut prereq_levels) {
                continue;
            }
            if evaluate_requirements(&obs.shortcut_requirements, profile, catalog)
                .unmet()
                .iter()
                .any(|u| u.kind != "Level")
            {
                continue;
            }
            let mut item_costs = BTreeMap::new();
            let mut currency_costs = BTreeMap::new();
            add_cost_bundle(sc_costs, &mut item_costs, &mut currency_costs);
            push_unique(CampaignUnlock {
                id: format!("shortcut:{obstacle_id}"),
                kind: UnlockKind::Shop,
                label: p.label.clone(),
                affected_skills: BTreeSet::from([AGILITY.into()]),
                item_costs,
                currency_costs,
                prereq_levels,
                direct_setup_hours: 0.05,
                extra_passive_slots: BTreeMap::new(),
                extra_passive_bucket_slots: BTreeMap::new(),
                enables_columns: BTreeSet::new(),
                unblocks_deficit: false,
                effect: UnlockEffect::ShopPurchase {
                    purchase_id: String::new(),
                    target_count: 0,
                    chain_steps: vec![],
                    shortcut_id: Some(obstacle_id),
                },
            });
        }
    }

    // ==================== 2. Mastery Guild Ranks & Bonuses ====================
    on_stage("Mastery Guild ranks & bonuses");
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    for candidate in guild::candidates(catalog, profile, &all_relevant_skills) {
        push_unique(candidate);
    }

    // ==================== 3. Astrology & Account Gear Upgrades ====================
    on_stage("Astrology, Potions & Account Gear");
    for (cand, levels) in
        upgrades::account_upgrades(catalog, profile, &all_relevant_skills, excluded)
    {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let is_astro = matches!(cand.setup, UpgradeSetup::AstrologyNodes { .. });
        let is_potion = matches!(
            &cand.setup,
            UpgradeSetup::Gear {
                slot: upgrades::UpgradeSlot::Potion(_),
                ..
            }
        );
        let mut item_costs = BTreeMap::new();
        let mut currency_costs = BTreeMap::new();
        let mut prereq_levels = levels;
        let mut direct_hours = 0.0;

        let mut unobtainable = false;
        for prep in &cand.prep {
            match prep {
                UpgradePrep::Study {
                    constellation_id,
                    target_knowledge,
                } => {
                    let cur_k = profile
                        .astrology_constellations
                        .get(constellation_id)
                        .map_or(0.0, |s| s.knowledge);
                    let need_k = (target_knowledge - cur_k).max(0.0);
                    if need_k > 0.0 {
                        let k_per_hr = catalog
                            .astrology_constellations
                            .get(constellation_id)
                            .map(|c| {
                                (c.base_knowledge / (c.base_interval / 3_600_000.0).max(1e-6))
                                    .max(1.0)
                            })
                            .unwrap_or(100.0);
                        direct_hours += need_k / k_per_hr;
                    }
                }
                UpgradePrep::Chain {
                    target: ChainTarget::Item { item_id },
                    ..
                } => {
                    let Some((dh, ic, cc, pl)) = estimate_item_acquisition_hours(
                        catalog, profile, item_id, 1.0, sol, excluded,
                    ) else {
                        unobtainable = true;
                        break;
                    };
                    // For consumable Potions, the LP's `inputs_per_unit[potion_id]` automatically
                    // schedules Herblore brewing + herb/secondary gathering for the exact full
                    // potion stack — so we keep `prereq_levels` (Herblore + ingredients) and do
                    // NOT double-charge a 1-potion `item_costs` in `overlay`!
                    if !is_potion {
                        direct_hours += dh;
                        for (k, v) in ic {
                            *item_costs.entry(k).or_default() += v;
                        }
                        for (k, v) in cc {
                            *currency_costs.entry(k).or_default() += v;
                        }
                    }
                    for (k, v) in pl {
                        let e = prereq_levels.entry(k).or_default();
                        *e = (*e).max(v);
                    }
                }
                _ => {}
            }
        }
        if unobtainable {
            continue;
        }

        let mut enables_columns = BTreeSet::new();
        if let UpgradeSetup::Gear {
            skill_id,
            item_id,
            slot,
        } = &cand.setup
        {
            let slot_id = match slot {
                upgrades::UpgradeSlot::Equipment(s)
                | upgrades::UpgradeSlot::Toolbelt(s)
                | upgrades::UpgradeSlot::Potion(s) => s.as_str(),
                upgrades::UpgradeSlot::Food => "food",
            };
            enables_columns.insert(format!("gear|{skill_id}|{slot_id}|{item_id}"));
        }

        push_unique(CampaignUnlock {
            id: cand.id.clone(),
            kind: if is_astro {
                UnlockKind::Astrology
            } else {
                UnlockKind::Gear
            },
            label: cand.label.clone(),
            affected_skills: cand.target_skill_ids.clone(),
            item_costs,
            currency_costs,
            prereq_levels,
            direct_setup_hours: direct_hours,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns,
            unblocks_deficit: false,
            effect: UnlockEffect::Upgrade(Box::new(cand)),
        });
    }

    // ==================== 4. Synergy Columns (e.g. Essence Imbued Pickaxe!) ====================
    on_stage("Synergy tools & Equipment Sets");
    // Guarantee every unowned synergy gear column in `matrix.columns` has a first-class
    // `CampaignUnlock` so the beam search explicitly tests acquiring it!
    let mut synergy_ids: BTreeSet<String> = BTreeSet::new();
    for col in &matrix.columns {
        if let Some(uid) = &col.requires_unlock_id
            && uid.starts_with("gear|")
        {
            synergy_ids.insert(uid.clone());
        }
    }
    for uid in synergy_ids {
        // Format: gear|<skill_id>|<slot_id>|<item_id>
        let parts: Vec<&str> = uid.split('|').collect();
        if parts.len() != 4 {
            continue;
        }
        let skill_id = parts[1].to_string();
        let slot_id = parts[2].to_string();
        let item_id = parts[3].to_string();
        let Some(item) = catalog.items.get(&item_id) else {
            continue;
        };
        let is_toolbelt = catalog.toolbelt_slots.contains_key(&slot_id);
        let Some((direct_h, item_costs, currency_costs, mut prereq_levels)) =
            estimate_item_acquisition_hours(catalog, profile, &item_id, 1.0, sol, excluded)
        else {
            continue;
        };
        if let Some(tb) = &item.capabilities.toolbelt {
            extract_level_prereqs(&tb.requirements, profile, &mut prereq_levels);
        }
        if let Some(eq) = &item.capabilities.equipment {
            extract_level_prereqs(&eq.requirements, profile, &mut prereq_levels);
        }
        let skill_name = catalog
            .skills
            .get(&skill_id)
            .map_or(skill_id.as_str(), |s| s.display_name.as_str());
        push_unique(CampaignUnlock {
            id: uid.clone(),
            kind: UnlockKind::Gear,
            label: format!("Acquire & equip {} for {}", item.display_name, skill_name),
            affected_skills: all_relevant_skills.clone(),
            item_costs,
            currency_costs,
            prereq_levels,
            direct_setup_hours: direct_h,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::from([uid]),
            unblocks_deficit: false,
            effect: UnlockEffect::GearEquip {
                skill_id,
                item_id,
                slot_id,
                is_toolbelt,
                is_food: false,
            },
        });
    }

    // ==================== 4b. Equipment Set Bonuses ====================
    for set in catalog.equipment_set_bonuses.values() {
        if set.bonuses.is_empty() || set.items.len() < 2 {
            continue;
        }
        let tier = &set.bonuses[0];
        let need_n = (tier.item_count as usize).clamp(2, set.items.len());
        let affected = infer_modifier_skills(catalog, Some(&tier.modifiers), &all_relevant_skills);
        if affected.is_empty() {
            continue;
        }
        let skill_ids: Vec<String> = affected
            .iter()
            .map(|sid| {
                if catalog.skills.get(sid).is_some_and(|s| s.is_combat) {
                    COMBAT.to_string()
                } else {
                    sid.clone()
                }
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if skill_ids.is_empty() {
            continue;
        }
        let mut pieces = Vec::new();
        let mut total_h = 0.0;
        let mut item_costs = BTreeMap::new();
        let mut currency_costs = BTreeMap::new();
        let mut prereq_levels = BTreeMap::new();
        for item_id in set.items.iter().take(need_n) {
            let Some(item) = catalog.items.get(item_id) else {
                continue;
            };
            let slot_info = item.capabilities.equipment.as_ref().and_then(|eq| {
                catalog
                    .equipment_slots
                    .values()
                    .find(|s| {
                        !DISABLED_EQUIPMENT_SLOTS.contains(&s.id.as_str())
                            && s.fits_type == eq.equipment_type
                    })
                    .map(|s| (s.id.clone(), false))
            });
            let Some((slot_id, is_toolbelt)) = slot_info else {
                continue;
            };
            if let Some(eq) = &item.capabilities.equipment {
                extract_level_prereqs(&eq.requirements, profile, &mut prereq_levels);
            }
            let Some((dh, ic, cc, pl)) =
                estimate_item_acquisition_hours(catalog, profile, item_id, 1.0, sol, excluded)
            else {
                pieces.clear();
                break;
            };
            total_h += dh;
            for (k, v) in ic {
                *item_costs.entry(k).or_default() += v;
            }
            for (k, v) in cc {
                *currency_costs.entry(k).or_default() += v;
            }
            for (k, v) in pl {
                let e = prereq_levels.entry(k).or_default();
                *e = (*e).max(v);
            }
            pieces.push((item_id.clone(), slot_id, is_toolbelt));
        }
        if pieces.len() >= need_n {
            push_unique(CampaignUnlock {
                id: format!("set:{}", set.id),
                kind: UnlockKind::Gear,
                label: format!("Equip {} ({need_n}-piece set)", set.display_name),
                affected_skills: affected,
                item_costs,
                currency_costs,
                prereq_levels,
                direct_setup_hours: total_h,
                extra_passive_slots: BTreeMap::new(),
                extra_passive_bucket_slots: BTreeMap::new(),
                enables_columns: BTreeSet::new(),
                unblocks_deficit: false,
                effect: UnlockEffect::GearSet { skill_ids, pieces },
            });
        }
    }

    // ==================== 5. Quests (Claimable + Content-Unlocking Quests) ====================
    on_stage("Quests & Slayer area unlocks");
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    {
        let mut quests_unlocking_content: BTreeSet<String> = BTreeSet::new();
        let collect_quest_reqs = |reqs: &[mi2_data::requirements::Requirement],
                                  set: &mut BTreeSet<String>| {
            for r in reqs {
                if let RequirementKind::QuestComplete { quest_id } = &r.kind {
                    set.insert(quest_id.clone());
                }
            }
        };
        for sp in catalog.shop_purchases.values() {
            collect_quest_reqs(
                &catalog.effective_shop_purchase_requirements(sp),
                &mut quests_unlocking_content,
            );
        }
        for area in catalog.combat_areas.values() {
            collect_quest_reqs(
                &catalog.effective_combat_area_requirements(area),
                &mut quests_unlocking_content,
            );
        }
        for dungeon in catalog.dungeons.values() {
            collect_quest_reqs(
                &catalog.effective_dungeon_requirements(dungeon),
                &mut quests_unlocking_content,
            );
        }
        for rec in catalog.artisan_recipes.values() {
            collect_quest_reqs(
                &catalog.effective_artisan_recipe_requirements(rec),
                &mut quests_unlocking_content,
            );
        }
        for sk in catalog.skills.values() {
            collect_quest_reqs(&sk.requirements, &mut quests_unlocking_content);
        }
        for slot in catalog.toolbelt_slots.values() {
            collect_quest_reqs(&slot.unlock_requirements, &mut quests_unlocking_content);
        }

        let qreq = QuestProgressionRequest {
            profile: profile.clone(),
            use_bank_stock: matrix.use_bank_stock,
            min_thieving_success_chance: None,
        };
        let qreport = match plan_quest_progression(catalog, &qreq, token) {
            Ok(report) => Some(report),
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(_) => None,
        };
        if let Some(qreport) = qreport {
            for q in qreport.quests {
                if matches!(q.status, QuestStatus::Completed) {
                    continue;
                }
                let is_claimable = matches!(q.status, QuestStatus::Claimable);
                let unlocks_content =
                    quests_unlocking_content.contains(&q.quest_id) || q.custom_rewards.is_some();
                let rewards_deficit = q
                    .reward_items
                    .iter()
                    .any(|it| deficit_text.contains(&it.item_id))
                    || q.reward_currencies
                        .iter()
                        .any(|c| deficit_text.contains(&canonical_currency_id(&c.currency_id)));
                if !is_claimable {
                    if !q.unmet_prerequisites.is_empty()
                        || !q.custom_requirements.is_empty()
                        || !q.thieving_advisories.is_empty()
                        || q.combat_advisories.iter().any(|c| c.lethal_oneshot_warning)
                        || (!q.combat_advisories.is_empty()
                            && upgrades::excludes_training(catalog, excluded, COMBAT))
                    {
                        continue;
                    }
                    let has_rewards = !q.reward_items.is_empty() || !q.reward_currencies.is_empty();
                    if !unlocks_content && !has_rewards {
                        continue;
                    }
                }

                let mut prereq_levels: BTreeMap<String, u32> = BTreeMap::new();
                let mut item_costs = BTreeMap::new();
                let mut currency_costs = BTreeMap::new();
                let mut required_kills = Vec::new();
                let mut verifiable_tasks = true;
                if !is_claimable {
                    for sr in &q.skill_requirements {
                        if sr.is_required && sr.required_level > sr.current_level {
                            let e = prereq_levels.entry(sr.skill_id.clone()).or_default();
                            *e = (*e).max(sr.required_level);
                        }
                    }
                    let Some(raw_q) = catalog.quests.get(&q.quest_id) else {
                        continue;
                    };
                    for step in raw_q.steps.iter().skip(q.current_step_index) {
                        for task in &step.tasks {
                            if !task.condition_goals.is_empty() {
                                verifiable_tasks = false;
                                break;
                            }
                            for g in &task.goals {
                                let gt = g.get("Type").and_then(|v| v.as_str()).unwrap_or("");
                                let data = g.get("Data");
                                let enemy =
                                    data.and_then(|d| d.get("Enemy")).and_then(|v| v.as_str());
                                let req_style = data
                                    .and_then(|d| d.get("PlayerCombatStyle"))
                                    .and_then(|v| v.as_str());
                                let kills = data
                                    .and_then(|d| d.get("MaxProgress"))
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(1)
                                    .max(1);
                                if gt == "MelvorBase:CombatKillEnemy"
                                    && let Some(eid) = enemy
                                    && req_style.is_none()
                                {
                                    required_kills.push((eid.to_string(), kills));
                                } else {
                                    verifiable_tasks = false;
                                    break;
                                }
                            }
                            if !verifiable_tasks {
                                break;
                            }
                            for it in &task.cost_items {
                                if it.quantity > 0 {
                                    *item_costs.entry(it.item_id.clone()).or_default() +=
                                        it.quantity as f64;
                                }
                            }
                            for cur in &task.cost_currencies {
                                if cur.quantity > 0 {
                                    *currency_costs
                                        .entry(canonical_currency_id(&cur.currency_id))
                                        .or_default() += cur.quantity as f64;
                                }
                            }
                        }
                        if !verifiable_tasks {
                            break;
                        }
                    }
                    if !verifiable_tasks {
                        continue;
                    }
                    if (!required_kills.is_empty()
                        && (upgrades::excludes_training(catalog, excluded, COMBAT)
                            || upgrades::excludes_training(
                                catalog,
                                excluded,
                                "MelvorBase:Hitpoints",
                            )))
                        || !add_supply_requirements(
                            catalog,
                            profile,
                            sol,
                            excluded,
                            &item_costs,
                            &mut prereq_levels,
                        )
                    {
                        continue;
                    }
                }
                let exec_h = if is_claimable {
                    0.0
                } else {
                    q.execution_hours.clamp(0.02, 25.0)
                };
                let kill_est_h: f64 = if is_claimable {
                    0.0
                } else {
                    q.combat_advisories
                        .iter()
                        .map(|a| a.estimated_total_hours.max(0.0))
                        .sum()
                };
                let non_kill_hours = if is_claimable {
                    0.0
                } else {
                    (exec_h - kill_est_h).max(0.0)
                };
                push_unique(CampaignUnlock {
                    id: format!("quest:{}", q.quest_id),
                    kind: UnlockKind::Quest,
                    label: if is_claimable {
                        format!("Claim quest · {}", q.display_name)
                    } else {
                        format!("Complete quest · {}", q.display_name)
                    },
                    affected_skills: all_relevant_skills.clone(),
                    item_costs,
                    currency_costs,
                    prereq_levels,
                    direct_setup_hours: exec_h,
                    extra_passive_slots: BTreeMap::new(),
                    extra_passive_bucket_slots: BTreeMap::new(),
                    enables_columns: BTreeSet::new(),
                    unblocks_deficit: sol.had_deficit && (unlocks_content || rewards_deficit),
                    effect: UnlockEffect::Quest {
                        quest_id: q.quest_id,
                        required_kills,
                        claimable_only: is_claimable,
                        non_kill_hours,
                    },
                });
            }
        }
    }

    // ==================== 5b. Slayer Area & Combat Area Unlock Gear ====================
    let combat_relevant = all_relevant_skills
        .iter()
        .any(|s| catalog.skills.get(s).is_some_and(|sk| sk.is_combat))
        || all_relevant_skills.contains("MelvorBase:Slayer");
    if combat_relevant {
        let combat_skills: BTreeSet<String> = catalog
            .skills
            .values()
            .filter(|s| s.is_combat || s.id == "MelvorBase:Slayer")
            .map(|s| s.id.clone())
            .collect();
        for area in catalog.combat_areas.values() {
            let area_reqs = catalog.effective_combat_area_requirements(area);
            if evaluate_requirements(&area_reqs, profile, catalog).is_unlocked() {
                continue;
            }
            for req in &area_reqs {
                let (item_id, is_toolbelt, slot_hint) = match &req.kind {
                    RequirementKind::EquipmentItemEquipped { item_id, .. } => {
                        (item_id.as_str(), false, None)
                    }
                    RequirementKind::ToolbeltItemEquipped {
                        item_id, skill_id, ..
                    } => (item_id.as_str(), true, Some(skill_id.as_str())),
                    _ => continue,
                };
                let Some(item) = catalog.items.get(item_id) else {
                    continue;
                };
                let slot_id = if is_toolbelt {
                    item.capabilities
                        .toolbelt
                        .as_ref()
                        .map(|tb| tb.fits_in_slot.clone())
                } else {
                    item.capabilities.equipment.as_ref().and_then(|eq| {
                        catalog
                            .equipment_slots
                            .values()
                            .find(|s| {
                                !DISABLED_EQUIPMENT_SLOTS.contains(&s.id.as_str())
                                    && s.fits_type == eq.equipment_type
                            })
                            .map(|s| s.id.clone())
                    })
                };
                let Some(slot_id) = slot_id else {
                    continue;
                };
                let Some((dh, ic, cc, mut pl)) =
                    estimate_item_acquisition_hours(catalog, profile, item_id, 1.0, sol, excluded)
                else {
                    continue;
                };
                if let Some(eq) = &item.capabilities.equipment {
                    extract_level_prereqs(&eq.requirements, profile, &mut pl);
                }
                if let Some(tb) = &item.capabilities.toolbelt {
                    extract_level_prereqs(&tb.requirements, profile, &mut pl);
                }
                let target_skill = slot_hint.unwrap_or(COMBAT).to_string();
                push_unique(CampaignUnlock {
                    id: format!("gear|{target_skill}|{slot_id}|{item_id}"),
                    kind: UnlockKind::Combat,
                    label: format!(
                        "Acquire & equip {} (unlocks {})",
                        item.display_name, area.display_name
                    ),
                    affected_skills: combat_skills.clone(),
                    item_costs: ic,
                    currency_costs: cc,
                    prereq_levels: pl,
                    direct_setup_hours: dh,
                    extra_passive_slots: BTreeMap::new(),
                    extra_passive_bucket_slots: BTreeMap::new(),
                    enables_columns: BTreeSet::new(),
                    unblocks_deficit: sol.had_deficit
                        && (combat_skills.iter().any(|s| deficit_text.contains(s))
                            || deficit_text.contains("Missing supply")),
                    effect: UnlockEffect::GearEquip {
                        skill_id: target_skill,
                        item_id: item_id.to_string(),
                        slot_id,
                        is_toolbelt,
                        is_food: false,
                    },
                });
            }
        }
    }

    // ==================== 6. Farming Plots ====================
    on_stage("Farming plots, Ranching & Combat kits");
    if !upgrades::excludes_training(catalog, excluded, FARMING)
        && (all_relevant_skills.contains(FARMING)
            || all_relevant_skills.contains("MelvorBase:Herblore")
            || all_relevant_skills.contains("MelvorBase:Cooking"))
    {
        let mut plots: Vec<_> = catalog
            .farming_plots
            .values()
            .filter(|plot| {
                plot.category != "MelvorBase:Distillery"
                    && !profile.is_farming_plot_unlocked(&plot.id)
            })
            .collect();
        plots.sort_by_key(|p| {
            p.costs
                .currencies
                .iter()
                .map(|c| c.quantity.max(0) as u64)
                .sum::<u64>()
        });
        for plot in plots.into_iter().take(6) {
            let mut prereq_levels = BTreeMap::new();
            let requirements = catalog.effective_farming_plot_requirements(plot);
            if evaluate_requirements(&requirements, profile, catalog)
                .unmet()
                .iter()
                .any(|r| r.kind != "Level")
                || !extract_level_prereqs(&requirements, profile, &mut prereq_levels)
            {
                continue;
            }
            let mut item_costs = BTreeMap::new();
            let mut currency_costs = BTreeMap::new();
            add_cost_bundle(&plot.costs, &mut item_costs, &mut currency_costs);
            let bucket = PassiveSlotBucket::FarmingCategory(plot.category.clone());
            let farming_unblocks = sol.had_deficit
                && (deficit_text.contains(FARMING)
                    || catalog.farming_recipes.values().any(|r| {
                        r.category == plot.category && deficit_text.contains(&r.product.item_id)
                    }));
            push_unique(CampaignUnlock {
                id: format!("farming_plot:{}", plot.id),
                kind: UnlockKind::Farming,
                label: format!("Unlock Farming Plot · {}", plot.display_name),
                affected_skills: BTreeSet::from([
                    FARMING.into(),
                    "MelvorBase:Herblore".into(),
                    "MelvorBase:Cooking".into(),
                ]),
                item_costs,
                currency_costs,
                prereq_levels,
                direct_setup_hours: 0.01,
                extra_passive_slots: BTreeMap::from([(PassiveLane::Farming, 1.0)]),
                extra_passive_bucket_slots: BTreeMap::from([(bucket, 1.0)]),
                enables_columns: BTreeSet::new(),
                unblocks_deficit: farming_unblocks,
                effect: UnlockEffect::FarmingPlot {
                    plot_id: plot.id.clone(),
                },
            });
        }
    }

    // ==================== 7. Ranching Lands, Enclosures & Barn Upgrades ====================
    if !upgrades::excludes_training(catalog, excluded, RANCHING)
        && (all_relevant_skills.contains(RANCHING)
            || all_relevant_skills.contains("MelvorBase:Cooking")
            || all_relevant_skills.contains("MelvorBase:Crafting"))
    {
        // Note: `ranch::options`'s 3rd parameter is `animals: &BTreeSet<String>` (empty = any
        // eligible species), NOT `excluded_skills`. Enforce `excluded` on item supply costs below.
        let mut emitted_ranch = 0usize;
        for inv in ranch::options(catalog, profile, &BTreeSet::new()) {
            if emitted_ranch >= 8 {
                break;
            }
            let mut item_costs = BTreeMap::new();
            let mut currency_costs = BTreeMap::new();
            add_cost_bundle(&inv.costs, &mut item_costs, &mut currency_costs);
            let mut prereq_levels = BTreeMap::new();
            if !excluded.is_empty()
                && !add_supply_requirements(
                    catalog,
                    profile,
                    sol,
                    excluded,
                    &item_costs,
                    &mut prereq_levels,
                )
            {
                continue;
            }
            let adds_pen = !inv.keeps_animals();
            let mut extra_slots = BTreeMap::new();
            let mut extra_bucket_slots = BTreeMap::new();
            let enc_opt = inv.enclosure(catalog, profile);
            if adds_pen {
                extra_slots.insert(PassiveLane::Ranching, 1.0);
                if let Some(enc) = enc_opt {
                    let fam = ranch::enclosure_family_id(catalog, &enc.id);
                    extra_bucket_slots.insert(PassiveSlotBucket::RanchingFamily(fam), 1.0);
                }
            }
            let ranch_unblocks = sol.had_deficit
                && adds_pen
                && (deficit_text.contains(RANCHING)
                    || enc_opt.is_some_and(|enc| {
                        enc.animals.iter().any(|aid| {
                            catalog.ranching_animals.get(aid).is_some_and(|a| {
                                a.products.iter().any(|p| deficit_text.contains(&p.item_id))
                            })
                        })
                    }));
            push_unique(CampaignUnlock {
                id: if inv.id.starts_with("ranch:") {
                    inv.id.clone()
                } else {
                    format!("ranch:{}", inv.id)
                },
                kind: UnlockKind::Ranching,
                label: inv.label.clone(),
                affected_skills: BTreeSet::from([
                    RANCHING.into(),
                    "MelvorBase:Cooking".into(),
                    "MelvorBase:Crafting".into(),
                ]),
                item_costs,
                currency_costs,
                prereq_levels,
                direct_setup_hours: 0.01,
                extra_passive_slots: extra_slots,
                extra_passive_bucket_slots: extra_bucket_slots,
                enables_columns: BTreeSet::new(),
                unblocks_deficit: ranch_unblocks,
                effect: UnlockEffect::Ranching(Box::new(inv)),
            });
            emitted_ranch += 1;
        }
    }

    // ==================== 8. Combat & Safe-Skilling Kits (Food + Starter Weapons) ====================
    // Equip safe food for Combat, Thieving, and Agility if none is equipped (critical for fresh saves!).
    let needs_food_skills: Vec<&str> = [COMBAT, THIEVING, AGILITY]
        .into_iter()
        .filter(|&sid| {
            let relevant = sid == COMBAT
                && all_relevant_skills
                    .iter()
                    .any(|s| catalog.skills.get(s).is_some_and(|sk| sk.is_combat))
                || all_relevant_skills.contains(sid);
            relevant && profile.loadout_for_skill(sid).food.is_none()
        })
        .collect();
    if !needs_food_skills.is_empty() {
        // Prefer the highest-healing owned food; otherwise find the highest-healing
        // currently obtainable food (with zero extra level prerequisites), falling back
        // to the lowest-detour obtainable food if every food requires leveling.
        let mut foods: Vec<(&mi2_data::Item, i64, bool)> = catalog
            .items
            .values()
            .filter_map(|it| {
                let f = it.capabilities.food.as_ref()?;
                (f.base_healing > 0).then(|| {
                    let owned = profile.owned_pool.consumable_quantity(&it.id) > 0;
                    (it, f.base_healing, owned)
                })
            })
            .collect();
        foods.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.0.id.cmp(&b.0.id))
        });
        let mut chosen = None;
        let mut fallback = None;
        for (food_item, heal, owned) in foods {
            if owned {
                chosen = Some((
                    food_item,
                    0.0,
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                ));
                break;
            }
            let Some((dh, ic, cc, mut pl)) = estimate_item_acquisition_hours(
                catalog,
                profile,
                &food_item.id,
                50.0,
                sol,
                excluded,
            ) else {
                continue;
            };
            if !add_supply_requirements(catalog, profile, sol, excluded, &ic, &mut pl) {
                continue;
            }
            if pl.is_empty() {
                chosen = Some((food_item, dh, ic, cc, pl));
                break;
            }
            let max_prereq = pl.values().copied().max().unwrap_or(0);
            let replace =
                fallback
                    .as_ref()
                    .is_none_or(|(best_req, best_heal, _): &(u32, i64, _)| {
                        max_prereq < *best_req || (max_prereq == *best_req && heal > *best_heal)
                    });
            if replace {
                fallback = Some((max_prereq, heal, (food_item, dh, ic, cc, pl)));
            }
        }
        let chosen = chosen.or_else(|| fallback.map(|(_, _, pick)| pick));
        if let Some((food_item, dh, ic, cc, pl)) = chosen {
            for sid in needs_food_skills {
                let skill_name = catalog
                    .skills
                    .get(sid)
                    .map_or(sid, |s| s.display_name.as_str());
                let affected: BTreeSet<String> = if sid == COMBAT {
                    catalog
                        .skills
                        .values()
                        .filter(|s| s.is_combat)
                        .map(|s| s.id.clone())
                        .collect()
                } else {
                    BTreeSet::from([sid.to_string()])
                };
                let food_unblocks =
                    sol.had_deficit && affected.iter().any(|s| deficit_text.contains(s));
                push_unique(CampaignUnlock {
                    id: format!("food:{sid}:{}", food_item.id),
                    kind: UnlockKind::Combat,
                    label: format!("Equip {} for {}", food_item.display_name, skill_name),
                    affected_skills: affected,
                    item_costs: ic.clone(),
                    currency_costs: cc.clone(),
                    prereq_levels: pl.clone(),
                    direct_setup_hours: dh,
                    extra_passive_slots: BTreeMap::new(),
                    extra_passive_bucket_slots: BTreeMap::new(),
                    enables_columns: BTreeSet::new(),
                    unblocks_deficit: food_unblocks,
                    effect: UnlockEffect::GearEquip {
                        skill_id: sid.to_string(),
                        item_id: food_item.id.clone(),
                        slot_id: "food".into(),
                        is_toolbelt: false,
                        is_food: true,
                    },
                });
            }
        }
    }

    Ok(out)
}

fn infer_modifier_skills(
    catalog: &GameCatalog,
    bundle: Option<&mi2_data::ModifierBundle>,
    relevant: &BTreeSet<String>,
) -> BTreeSet<String> {
    let Some(bundle) = bundle else {
        return BTreeSet::new();
    };
    let has_skill_global = bundle.global.iter().any(|g| {
        let s = g.stat_group.as_str();
        !s.contains("Bank")
            && !s.contains("Offline")
            && !s.contains("Inventory")
            && !s.contains("Loadout")
    });
    if has_skill_global {
        return relevant.clone();
    }
    let insert_combat = |out: &mut BTreeSet<String>| {
        for sid in relevant {
            if catalog.skills.get(sid).is_some_and(|s| s.is_combat) {
                out.insert(sid.clone());
            }
        }
    };
    let insert_if_relevant = |out: &mut BTreeSet<String>, sid: &str| {
        if relevant.contains(sid) {
            out.insert(sid.to_string());
        }
    };
    let mut out = BTreeSet::new();
    for m in &bundle.component {
        let ty = m.stat.stats_type.as_str();
        let name = m.stat.name.as_str();
        if ty.contains("Bank") || name.contains("Bank") || name.contains("Offline") {
            continue;
        }
        let scoped_entity = m
            .local_context
            .as_ref()
            .and_then(|c| c.get("Component"))
            .and_then(|c| c.get("Entity"))
            .and_then(serde_json::Value::as_str)
            .filter(|ent| *ent != "Placeholder:Placeholder");
        if let Some(ent) = scoped_entity {
            if ent == COMBAT {
                insert_combat(&mut out);
                continue;
            }
            if catalog.skills.contains_key(ent) || relevant.contains(ent) {
                insert_if_relevant(&mut out, ent);
                continue;
            }
        }
        if ty == "MelvorBase:ArtisanAction" {
            for r in catalog.artisan_recipes.values() {
                if relevant.contains(&r.skill_id) {
                    out.insert(r.skill_id.clone());
                }
            }
        } else if ty == "MelvorBase:SkillAction"
            || ty == "MelvorBase:GatheringAction"
            || (ty == "MelvorBase:Experience" && scoped_entity.is_none())
        {
            return relevant.clone();
        } else {
            match ty {
                "MelvorBase:Character"
                | "MelvorBase:MagicSpell"
                | "MelvorBase:AmmoConsumption"
                | "MelvorBase:Prayer"
                | "MelvorBase:Target" => {
                    insert_combat(&mut out);
                }
                "MelvorBase:FishingBait" => {
                    insert_if_relevant(&mut out, "MelvorBase:Fishing");
                }
                "MelvorBase:GrainMill" | "MelvorBase:GrainMillInventory" => {
                    insert_if_relevant(&mut out, FARMING);
                }
                "MelvorBase:FiremakingBonfire" => {
                    insert_if_relevant(&mut out, "MelvorBase:Firemaking");
                }
                "MelvorBase:ItemBurying" => {
                    insert_if_relevant(&mut out, "MelvorBase:Prayer");
                }
                _ => {}
            }
            for sid in relevant {
                if ty == sid || ty.strip_prefix(sid.as_str()) == Some("Action") {
                    out.insert(sid.clone());
                }
            }
            if ty.contains("Combat") || ty.contains("Attack") || ty.contains("Slayer") {
                insert_combat(&mut out);
            }
        }
    }
    out
}

/// Fast shadow-priced screening of all discovered `CampaignUnlock`s in parallel.
/// Reserve guild candidates for a real rush quote before comparing net hours.
#[allow(clippy::too_many_arguments)]
pub(crate) fn screen_unlocks(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    matrix: &ActivityMatrix,
    sol: &LpSolution,
    overlay: &super::lp::LpOverlay,
    candidates: Vec<CampaignUnlock>,
    max_total: usize,
    token: &SimJobToken,
) -> Vec<ScreenedUnlock> {
    // Active columns chosen in the current LP, sorted DESCENDING by hours per skill
    // so delta screening ALWAYS probes the biggest time bottlenecks (e.g. Coal / Pure Essence)
    // instead of tiny 0.2h starter rocks!
    let mut chosen_by_skill: BTreeMap<String, Vec<(usize, f64)>> = BTreeMap::new();
    let mut chosen_passive_by_skill: BTreeMap<String, BTreeMap<PassiveLane, Vec<(usize, f64)>>> =
        BTreeMap::new();
    for &(col_idx, hours) in &sol.column_allocations {
        let col = &matrix.columns[col_idx];
        if let Some(sid) = &col.primary_skill_id {
            if matches!(col.kind, ActivityKind::Active) {
                chosen_by_skill
                    .entry(sid.clone())
                    .or_default()
                    .push((col_idx, hours));
            } else if let ActivityKind::Passive(lane) = col.kind {
                chosen_passive_by_skill
                    .entry(sid.clone())
                    .or_default()
                    .entry(lane)
                    .or_default()
                    .push((col_idx, hours));
            }
        }
    }
    for list in chosen_by_skill.values_mut() {
        list.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    for lanes in chosen_passive_by_skill.values_mut() {
        for list in lanes.values_mut() {
            list.sort_by(|a, b| b.1.total_cmp(&a.1));
        }
    }

    let screened: Vec<ScreenedUnlock> = candidates
        .into_par_iter()
        .filter_map(|u| {
            if token.is_cancelled() {
                return None;
            }
            let cost_h = u.setup_estimate(matrix, sol, overlay);

            // Estimate gross hours saved across affected active columns & synergies.
            let mut saved_h = 0.0;
            if u.unblocks_deficit {
                saved_h += 5_000.0;
            }
            if !u.extra_passive_bucket_slots.is_empty() {
                for (bucket, &delta) in &u.extra_passive_bucket_slots {
                    let used: f64 = sol
                        .column_allocations
                        .iter()
                        .filter(|&&(idx, _)| {
                            matrix.columns[idx].passive_bucket.as_ref() == Some(bucket)
                        })
                        .map(|&(_, h)| h)
                        .sum();
                    let cur = matrix
                        .passive_bucket_slots
                        .get(bucket)
                        .copied()
                        .unwrap_or(0.0);
                    if cur <= 0.0 {
                        saved_h += 1_000.0;
                    } else if used > 0.0 {
                        saved_h += (used / cur) - (used / (cur + delta));
                    }
                }
            } else if !u.extra_passive_slots.is_empty() {
                // Value expanding passive slots by current passive utilization.
                for (lane, &delta) in &u.extra_passive_slots {
                    let used = sol.passive_slot_hours.get(lane).copied().unwrap_or(0.0);
                    let cur = matrix.passive_lane_slots.get(lane).copied().unwrap_or(0.0);
                    if cur <= 0.0 {
                        saved_h += 1_000.0;
                    } else if used > 0.0 {
                        saved_h += (used / cur) - (used / (cur + delta));
                    }
                }
            }
            if !u.enables_columns.is_empty() {
                // Value synergy columns directly via LP shadow prices of their outputs & XP,
                // PLUS check how much time they save on the longest active steps of the skill!
                let mut best_syn_rate = 0.0_f64;
                for col in &matrix.columns {
                    if col
                        .requires_unlock_id
                        .as_ref()
                        .is_some_and(|id| u.enables_columns.contains(id))
                    {
                        let mut val_per_hr = 0.0;
                        for (sid, &xp) in &col.xp_per_unit {
                            val_per_hr += xp
                                * sol.xp_shadow_for_column(
                                    sid,
                                    col.primary_skill_id.as_deref(),
                                    col.epoch_idx,
                                );
                        }
                        for (iid, &qty) in &col.outputs_per_unit {
                            val_per_hr +=
                                qty * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                        }
                        for (iid, &qty) in &col.inputs_per_unit {
                            val_per_hr -=
                                qty * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                        }
                        if val_per_hr > 1.0 {
                            best_syn_rate = best_syn_rate.max(val_per_hr - 1.0);
                        }
                    }
                }
                if best_syn_rate > 0.0 {
                    saved_h += best_syn_rate * (sol.active_hours * 0.25).clamp(10.0, 400.0);
                } else {
                    // Always give byproduct/synergy tools (like Essence Imbued Pickaxe) a chance
                    // to enter true LP evaluation when their byproducts are consumed in this guide!
                    let feeds_consumed = matrix.columns.iter().any(|col| {
                        col.requires_unlock_id
                            .as_ref()
                            .is_some_and(|id| u.enables_columns.contains(id))
                            && col.outputs_per_unit.keys().any(|iid| {
                                sol.consumed_items.get(iid).copied().unwrap_or(0.0) > 10.0
                            })
                    });
                    if feeds_consumed {
                        saved_h += (sol.active_hours * 0.05).clamp(5.0, 50.0);
                    }
                }
            }

            // Existing enclosure upgrades can increase herd capacity or
            // production without adding a pen. Measure that rate change
            // here. New pens have already been valued by their slot count.
            if matches!(
                u.kind,
                UnlockKind::Shop
                    | UnlockKind::MasteryGuild
                    | UnlockKind::Astrology
                    | UnlockKind::Gear
            ) || matches!(&u.effect, UnlockEffect::Ranching(inv) if inv.keeps_animals())
            {
                let mut upgraded = profile.clone();
                if u.apply_preview_to_profile(catalog, &mut upgraded) {
                    // Restore `u.prereq_levels` on the throwaway screening profile so
                    // Astrology (Woodcutting 8 / Farming 5), Herblore Potions, and
                    // level-gated Thieving/Agility/Beastcrafting gear activate cleanly!
                    for (sid, &lvl) in &u.prereq_levels {
                        if upgraded.skill_level(sid) < lvl {
                            upgraded.set_skill_progress(sid, lvl, standard_xp_for_level(lvl));
                        }
                    }
                    // On large multi-skill guides (e.g. All 25 skills), probe the top 6
                    // highest-hour affected skills (top 2 cols each) instead of 25×3=75 probes.
                    let mut ranked_skills: Vec<(&String, f64)> = u
                        .affected_skills
                        .iter()
                        .filter_map(|sid| {
                            let list = chosen_by_skill.get(sid)?;
                            let total_h: f64 = list.iter().map(|&(_, h)| h).sum();
                            (total_h > 0.01).then_some((sid, total_h))
                        })
                        .collect();
                    ranked_skills.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let max_skills_to_probe = if ranked_skills.len() > 6 {
                        6
                    } else {
                        ranked_skills.len()
                    };
                    let cols_per_skill = if ranked_skills.len() > 6 { 2 } else { 3 };
                    for (sid, _) in ranked_skills.into_iter().take(max_skills_to_probe) {
                        let Some(active_list) = chosen_by_skill.get(sid) else {
                            continue;
                        };
                        for &(col_idx, hours) in active_list.iter().take(cols_per_skill) {
                            let col = &matrix.columns[col_idx];
                            if let ColumnAction::Skill { target, .. } = &col.action {
                                let base_xp_hr = col.xp_per_unit.get(sid).copied().unwrap_or(0.0);
                                let xp_shadow = sol.xp_shadow_for_column(
                                    sid,
                                    col.primary_skill_id.as_deref(),
                                    col.epoch_idx,
                                );
                                let mut base_val_hr = base_xp_hr * xp_shadow;
                                for (iid, &r) in &col.outputs_per_unit {
                                    base_val_hr +=
                                        r * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                                }
                                for (iid, &r) in &col.inputs_per_unit {
                                    base_val_hr -=
                                        r * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                                }
                                if base_xp_hr <= 0.0 && base_val_hr <= 0.0 {
                                    continue;
                                }
                                let mut proj = upgraded.clone();
                                if proj.skill_level(sid) < col.min_level_required {
                                    proj.set_skill_progress(
                                        sid,
                                        col.min_level_required,
                                        standard_xp_for_level(col.min_level_required),
                                    );
                                }
                                let mut lo = proj.loadout_for_skill(sid);
                                crate::chain::access::promote_skill_for_probe(
                                    catalog, &proj, &mut lo, target, false,
                                );
                                let cfg = SkillSimConfig {
                                    cancel_token: Some(token.clone()),
                                    stop_condition: StopCondition::Actions(SCREEN_ACTIONS),
                                    progression_mode: ProgressionMode::FrozenSnapshot,
                                    time_weather: Some(proj.time_weather.clone()),
                                    max_duration_hours: 2.0,
                                    evaluate_mastery_hints: false,
                                    collect_stat_provenance: false,
                                    ..Default::default()
                                };
                                let out = simulate_skill_trial(
                                    catalog,
                                    &proj,
                                    &lo,
                                    target,
                                    &cfg,
                                    &mut Xoshiro256PlusPlus::seed_from_u64(SCREEN_SEED),
                                );
                                if out.deaths == 0 && out.elapsed_hours > 1e-9 {
                                    let new_xp_hr = out.xp_gained.get(sid).copied().unwrap_or(0.0)
                                        / out.elapsed_hours;
                                    let mut new_val_hr = new_xp_hr * xp_shadow;
                                    for (iid, &q) in
                                        out.items_produced.iter().chain(&out.byproducts_produced)
                                    {
                                        new_val_hr += (q as f64 / out.elapsed_hours)
                                            * sol
                                                .item_shadow_hours
                                                .get(iid)
                                                .copied()
                                                .unwrap_or(0.0);
                                    }
                                    for (iid, &q) in out
                                        .ingredients_consumed
                                        .iter()
                                        .chain(&out.consumables_consumed)
                                    {
                                        new_val_hr -= (q as f64 / out.elapsed_hours)
                                            * sol
                                                .item_shadow_hours
                                                .get(iid)
                                                .copied()
                                                .unwrap_or(0.0);
                                    }
                                    let xp_gain =
                                        if base_xp_hr > 0.0 && new_xp_hr > base_xp_hr * 1.001 {
                                            hours * (1.0 - base_xp_hr / new_xp_hr)
                                        } else {
                                            0.0
                                        };
                                    let val_gain =
                                        if base_val_hr > 0.0 && new_val_hr > base_val_hr * 1.001 {
                                            hours * (1.0 - base_val_hr / new_val_hr)
                                        } else {
                                            0.0
                                        };
                                    saved_h += xp_gain.max(val_gain);
                                }
                            }
                        }
                    }
                    // Also probe allocated passive columns grouped by lane (Farming, GrainMill,
                    // Ranching) so modifier-only GrainMill upgrades are never crowded out behind
                    // multiple Farming crop columns.
                    for sid in &u.affected_skills {
                        let Some(passive_by_lane) = chosen_passive_by_skill.get(sid) else {
                            continue;
                        };
                        for (&lane, passive_list) in passive_by_lane {
                            let limit = if lane == PassiveLane::GrainMill { 1 } else { 2 };
                            for &(col_idx, slot_hours) in passive_list.iter().take(limit) {
                                if slot_hours <= 0.01 {
                                    continue;
                                }
                                let col = &matrix.columns[col_idx];
                                let ColumnAction::Passive { target, .. } = &col.action else {
                                    continue;
                                };
                                let slots_avail = col
                                    .passive_bucket
                                    .as_ref()
                                    .and_then(|b| matrix.passive_bucket_slots.get(b).copied())
                                    .or_else(|| {
                                        if let ActivityKind::Passive(lane) = col.kind {
                                            matrix.passive_lane_slots.get(&lane).copied()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(1.0)
                                    .max(1.0);
                                let wall_hours = slot_hours / slots_avail;
                                let base_xp_hr = col.xp_per_unit.get(sid).copied().unwrap_or(0.0);
                                let xp_shadow = sol.xp_shadow_for_column(
                                    sid,
                                    col.primary_skill_id.as_deref(),
                                    col.epoch_idx,
                                );
                                let mut base_val_hr = base_xp_hr * xp_shadow;
                                for (iid, &r) in &col.outputs_per_unit {
                                    base_val_hr +=
                                        r * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                                }
                                for (iid, &r) in &col.inputs_per_unit {
                                    base_val_hr -=
                                        r * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                                }
                                if base_xp_hr <= 0.0 && base_val_hr <= 0.0 {
                                    continue;
                                }
                                let mut proj = upgraded.clone();
                                if proj.skill_level(sid) < col.min_level_required {
                                    proj.set_skill_progress(
                                        sid,
                                        col.min_level_required,
                                        standard_xp_for_level(col.min_level_required),
                                    );
                                }
                                let demand = super::matrix::passive_rate_demand(target.clone());
                                let mut plan =
                                    crate::passive::training_slots(catalog, &proj, demand);
                                let Some(allocation) = plan.allocations.first() else {
                                    continue;
                                };
                                if allocation.assigned_slots.is_empty() {
                                    continue;
                                }
                                let slots_used = allocation.assigned_slots.len().max(1) as f64;
                                let hours = crate::passive::passive_rate_horizon(
                                    catalog, &proj, &plan, allocation, 1.0,
                                );
                                plan.allocations[0].demand.duration_hours_cap = Some(hours);
                                let Some(trial) = crate::passive::simulate_passive_goal_at(
                                    catalog,
                                    &proj,
                                    &plan,
                                    &mut Xoshiro256PlusPlus::seed_from_u64(SCREEN_SEED),
                                    token,
                                    None,
                                    0.0,
                                ) else {
                                    continue;
                                };
                                let denom = trial.passive_wall_hours * slots_used;
                                if denom <= 1e-9 {
                                    continue;
                                }
                                let new_xp_hr =
                                    trial.xp_by_skill.get(sid).copied().unwrap_or(0.0) / denom;
                                let mut new_val_hr = new_xp_hr * xp_shadow;
                                for (iid, &q) in trial.products.iter().chain(&trial.byproducts) {
                                    new_val_hr += (q as f64 / denom)
                                        * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                                }
                                for (iid, &q) in trial
                                    .ingredients_consumed
                                    .iter()
                                    .chain(&trial.automation_items_consumed)
                                    .chain(&trial.compost_consumed)
                                    .chain(&trial.consumables_consumed)
                                {
                                    new_val_hr -= (q as f64 / denom)
                                        * sol.item_shadow_hours.get(iid).copied().unwrap_or(0.0);
                                }
                                let xp_gain = if base_xp_hr > 0.0 && new_xp_hr > base_xp_hr * 1.001
                                {
                                    wall_hours * (1.0 - base_xp_hr / new_xp_hr)
                                } else {
                                    0.0
                                };
                                let val_gain =
                                    if base_val_hr > 0.0 && new_val_hr > base_val_hr * 1.001 {
                                        wall_hours * (1.0 - base_val_hr / new_val_hr)
                                    } else {
                                        0.0
                                    };
                                saved_h += xp_gain.max(val_gain);
                            }
                        }
                    }
                }
            }

            if matches!(u.kind, UnlockKind::Quest)
                && let UnlockEffect::Quest { ref quest_id, .. } = u.effect
                && let Some(q) = catalog.quests.get(quest_id)
            {
                for it in &q.rewards.items {
                    saved_h += sol
                        .item_shadow_hours
                        .get(&it.item_id)
                        .copied()
                        .unwrap_or(0.002)
                        * it.quantity.max(0) as f64;
                }
                for cur in &q.rewards.currencies {
                    saved_h += sol
                        .currency_shadow_hours
                        .get(&canonical_currency_id(&cur.currency_id))
                        .copied()
                        .unwrap_or(1e-5)
                        * cur.quantity.max(0) as f64;
                }
            }

            // New access has no existing column to reprice. Time spent on
            // affected activities orders access ranks only, never estimated savings.
            let exposure = || {
                u.affected_skills
                    .iter()
                    .filter_map(|s| chosen_by_skill.get(s))
                    .flatten()
                    .map(|(_, h)| *h)
                    .sum::<f64>()
            };
            let score = screen_score(&u, saved_h, cost_h, exposure)?;
            Some(ScreenedUnlock {
                unlock: u,
                priority_score: score,
            })
        })
        .collect();
    shortlist(screened, max_total)
}

fn screen_score(
    u: &CampaignUnlock,
    saved: f64,
    cost: f64,
    exposure: impl FnOnce() -> f64,
) -> Option<f64> {
    let net = saved - cost;
    match &u.effect {
        UnlockEffect::MasteryGuild {
            points_needed,
            opens_access,
            ..
        } => {
            // The threshold is in total hours. The points denominator is
            // only a ranking heuristic within one group of unpriced ranks.
            if net <= 0.01 && !u.unblocks_deficit && !opens_access {
                return None;
            }
            let benefit = if *opens_access {
                net.max(exposure())
            } else {
                net
            };
            Some(benefit / (*points_needed).max(1) as f64)
        }
        _ => (net > 0.01 || u.unblocks_deficit).then_some(net),
    }
}

fn shortlist(screened: Vec<ScreenedUnlock>, max_total: usize) -> Vec<ScreenedUnlock> {
    let mut ordinary = Vec::new();
    let mut access = Vec::new();
    let mut modifiers = Vec::new();
    for item in screened {
        match &item.unlock.effect {
            UnlockEffect::MasteryGuild {
                opens_access: true, ..
            } => access.push(item),
            UnlockEffect::MasteryGuild { .. } => modifiers.push(item),
            _ => ordinary.push(item),
        }
    }
    for group in [&mut ordinary, &mut access, &mut modifiers] {
        group.sort_by(|a, b| {
            b.unlock
                .unblocks_deficit
                .cmp(&a.unlock.unblocks_deficit)
                .then_with(|| b.priority_score.total_cmp(&a.priority_score))
                .then_with(|| a.unlock.id.cmp(&b.unlock.id))
        });
    }

    let mut per_family: BTreeMap<UnlockKind, usize> = BTreeMap::new();
    let mut kept = Vec::new();
    let mut overflow = Vec::new();
    for item in ordinary {
        let cap = match item.unlock.kind {
            UnlockKind::Shop | UnlockKind::Gear | UnlockKind::Astrology => 6,
            _ => 4,
        };
        let count = per_family.entry(item.unlock.kind).or_default();
        if *count < cap || item.unlock.unblocks_deficit {
            *count += 1;
            kept.push(item);
        } else {
            overflow.push(item);
        }
    }
    kept.extend(overflow);
    kept.truncate(max_total);

    // Keep deficit fixes first. Interleave at most four guild proposals
    // with ordinary upgrades, so early time limits cannot systematically
    // skip guilds. Both access and modifier ranks get a chance at pricing.
    let urgent = kept
        .iter()
        .take_while(|s| s.unlock.unblocks_deficit)
        .count();
    let mut modifiers = modifiers.into_iter();
    let mut access = access.into_iter();
    for i in 0..4 {
        let next = if i % 2 == 0 {
            modifiers.next().or_else(|| access.next())
        } else {
            access.next().or_else(|| modifiers.next())
        };
        let Some(item) = next else { break };
        let at = (2 * i + 1).max(urgent + i).min(kept.len());
        if at >= max_total {
            break;
        }
        kept.insert(at, item);
        kept.truncate(max_total);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::requirements::Requirement;
    use mi2_data::{
        CombatArea, CombatStatsBlock, Currency, CurrencyQty, EquipmentCapability, EquipmentSlot,
        Item, ItemCapabilities, ItemQty, MasteryGuildBonus, MasteryGuildBonusRewards,
        MasteryGuildRank, ShopProvides, ShopPurchase, Skill,
    };
    use std::sync::Arc;

    #[test]
    fn guild_screen_keeps_total_hour_wins_and_shares_slots_with_access() {
        let candidate = |id: &str, saved: f64, rank: Option<(i64, bool)>| {
            let (kind, effect) = match rank {
                None => (
                    UnlockKind::Shop,
                    UnlockEffect::ShopPurchase {
                        purchase_id: id.into(),
                        target_count: 1,
                        chain_steps: vec![],
                        shortcut_id: None,
                    },
                ),
                Some((points_needed, opens_access)) => (
                    UnlockKind::MasteryGuild,
                    UnlockEffect::MasteryGuild {
                        skill_id: "skill".into(),
                        rank_id: id.into(),
                        bonus_ids: vec![],
                        points_needed,
                        opens_access,
                    },
                ),
            };
            let unlock = CampaignUnlock {
                id: id.into(),
                kind,
                label: id.into(),
                affected_skills: Default::default(),
                item_costs: Default::default(),
                currency_costs: Default::default(),
                prereq_levels: Default::default(),
                direct_setup_hours: 0.,
                extra_passive_slots: Default::default(),
                extra_passive_bucket_slots: Default::default(),
                enables_columns: Default::default(),
                unblocks_deficit: false,
                effect,
            };
            let priority_score = screen_score(&unlock, saved, 0., || 1000.)?;
            Some(ScreenedUnlock {
                unlock,
                priority_score,
            })
        };
        assert!(candidate("negligible", 0.005, Some((1, false))).is_none());
        let mut candidates: Vec<_> = (0..10)
            .map(|i| candidate(&format!("shop{i}"), 0.5, None).unwrap())
            .collect();
        candidates.push(candidate("apprentice", 5., Some((19, false))).unwrap());
        candidates.push(candidate("skilled", 0.95, Some((100, false))).unwrap());
        for i in 0..7 {
            candidates.push(candidate(&format!("access{i}"), 0., Some((200, true))).unwrap());
        }
        let selected = shortlist(candidates, 10);
        assert_eq!(selected.len(), 10);
        assert_eq!(selected[0].unlock.kind, UnlockKind::Shop);
        assert_eq!(selected[1].unlock.id, "apprentice");
        assert!(selected.iter().any(|s| s.unlock.id == "skilled"));
        assert_eq!(
            selected
                .iter()
                .filter(|s| s.unlock.id.starts_with("access"))
                .count(),
            2
        );
    }

    #[test]
    fn cancel_swallow_discover_campaign_unlocks_propagates_cancelled() {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Mining".into(),
            Skill {
                id: "MelvorBase:Mining".into(),
                display_name: "Mining".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.mastery_guild_ranks.insert(
            "MelvorBase:MiningRank1".into(),
            MasteryGuildRank {
                id: "MelvorBase:MiningRank1".into(),
                skill_id: Some("MelvorBase:Mining".into()),
                display_name: "Novice".into(),
                point_percent_required: 0.25,
            },
        );
        catalog.mastery_guild_bonuses.insert(
            "MelvorBase:MiningBonus1".into(),
            MasteryGuildBonus {
                id: "MelvorBase:MiningBonus1".into(),
                skill_id: Some("MelvorBase:Mining".into()),
                display_name: "Bonus".into(),
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::MasteryGuildRank {
                        skill_id: "MelvorBase:Mining".into(),
                        rank_id: "MelvorBase:MiningRank1".into(),
                    },
                }],
                custom_description: None,
                rewards: MasteryGuildBonusRewards {
                    bonuses: Some(mi2_data::ModifierBundle::default()),
                    ..Default::default()
                },
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let profile = PlayerProfile::default();
        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let mut matrix = ActivityMatrix::default();
        matrix.target_levels.insert("MelvorBase:Mining".into(), 10);
        let sol = LpSolution::default();

        // Cancel before the first guild is screened.
        let token = SimJobToken::new();
        let token_cb = token.clone();
        let res = discover_campaign_unlocks(
            &runner,
            &profile,
            &matrix,
            &sol,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &token,
            move |stage| {
                if stage.contains("Mastery") {
                    token_cb.cancel();
                }
            },
        );
        assert!(
            matches!(res, Err(SimError::Cancelled)),
            "discover_campaign_unlocks must propagate SimError::Cancelled from Mastery Guild rush discovery"
        );
    }

    #[test]
    fn raw_requirements_combat_area_gear_unlock_uses_effective_combat_area_requirements() {
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "Gold Pieces".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.skills.insert(
            "MelvorBase:Attack".into(),
            Skill {
                id: "MelvorBase:Attack".into(),
                display_name: "Attack".into(),
                icon: String::new(),
                category: None,
                is_combat: true,
                requirements: vec![],
            },
        );
        catalog.equipment_slots.insert(
            "MelvorBase:Cape".into(),
            EquipmentSlot {
                id: "MelvorBase:Cape".into(),
                display_name: "Cape".into(),
                fits_type: "MelvorBase:Cape".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.items.insert(
            "MelvorBase:DesertCloak".into(),
            Item {
                id: "MelvorBase:DesertCloak".into(),
                display_name: "Desert Cloak".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10,
                },
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Cape".into(),
                        occupies_slots: vec!["MelvorBase:Cape".into()],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.shop_purchases.insert(
            "MelvorBase:BuyDesertCloak".into(),
            ShopPurchase {
                id: "MelvorBase:BuyDesertCloak".into(),
                display_name: "Desert Cloak".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:DesertCloak".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 100,
                    }],
                },
                allow_bulk_purchase: false,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        // Area puts its gear gate in `display_requirements` while `unlock_requirements` is empty!
        catalog.combat_areas.insert(
            "MelvorBase:HiddenDesert".into(),
            CombatArea {
                id: "MelvorBase:HiddenDesert".into(),
                display_name: "Hidden Desert".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec![],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::EquipmentItemEquipped {
                        item_id: "MelvorBase:DesertCloak".into(),
                        quantity: 1,
                    },
                }],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let profile = PlayerProfile::default();
        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let mut matrix = ActivityMatrix::default();
        matrix.target_levels.insert("MelvorBase:Attack".into(), 10);
        let sol = LpSolution::default();
        let token = SimJobToken::new();

        let unlocks = discover_campaign_unlocks(
            &runner,
            &profile,
            &matrix,
            &sol,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &token,
            |_| {},
        )
        .expect("discovery succeeds");

        assert!(
            unlocks.iter().any(|u| {
                u.id == "gear|MelvorBase:Combat|MelvorBase:Cape|MelvorBase:DesertCloak"
                    && u.label.contains("Hidden Desert")
            }),
            "Combat area gear unlock in display_requirements must be discovered via effective_combat_area_requirements; got {:?}",
            unlocks
                .iter()
                .map(|u| (&u.id, &u.label))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn infer_modifier_skills_maps_live_stats_and_ignores_placeholder_entity() {
        let mut catalog = GameCatalog::default();
        for (id, is_combat) in [
            ("MelvorBase:Attack", true),
            ("MelvorBase:Magic", true),
            ("MelvorBase:Fishing", false),
            ("MelvorBase:Farming", false),
            ("MelvorBase:Firemaking", false),
            ("MelvorBase:Prayer", false),
            ("MelvorBase:Woodcutting", false),
        ] {
            catalog.skills.insert(
                id.into(),
                Skill {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    category: None,
                    is_combat,
                    requirements: vec![],
                },
            );
        }
        let relevant: BTreeSet<String> = catalog.skills.keys().cloned().collect();
        let make_bundle = |stats_type: &str, name: &str, ctx: Option<serde_json::Value>| {
            mi2_data::ModifierBundle {
                global: vec![],
                component: vec![mi2_data::ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: stats_type.into(),
                        name: name.into(),
                    },
                    value: 0.1,
                    local_context: ctx,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: vec![],
            }
        };

        let combat_expected = BTreeSet::from([
            "MelvorBase:Attack".to_string(),
            "MelvorBase:Magic".to_string(),
        ]);
        for ty in [
            "MelvorBase:Character",
            "MelvorBase:MagicSpell",
            "MelvorBase:AmmoConsumption",
            "MelvorBase:Prayer",
            "MelvorBase:Target",
        ] {
            let got = infer_modifier_skills(
                &catalog,
                Some(&make_bundle(ty, "FlatDamage", None)),
                &relevant,
            );
            let mut expected = combat_expected.clone();
            if ty == "MelvorBase:Prayer" {
                expected.insert("MelvorBase:Prayer".to_string());
            }
            assert_eq!(got, expected, "unexpected mapping for {ty}");
        }
        assert_eq!(
            infer_modifier_skills(
                &catalog,
                Some(&make_bundle(
                    "MelvorBase:FishingBait",
                    "PreservationChance",
                    None
                )),
                &relevant,
            ),
            BTreeSet::from(["MelvorBase:Fishing".to_string()])
        );
        for ty in ["MelvorBase:GrainMill", "MelvorBase:GrainMillInventory"] {
            assert_eq!(
                infer_modifier_skills(
                    &catalog,
                    Some(&make_bundle(ty, "ProductionSpeed", None)),
                    &relevant,
                ),
                BTreeSet::from(["MelvorBase:Farming".to_string()])
            );
        }
        assert_eq!(
            infer_modifier_skills(
                &catalog,
                Some(&make_bundle(
                    "MelvorBase:FiremakingBonfire",
                    "PercentExperience",
                    None,
                )),
                &relevant,
            ),
            BTreeSet::from(["MelvorBase:Firemaking".to_string()])
        );
        assert_eq!(
            infer_modifier_skills(
                &catalog,
                Some(&make_bundle("MelvorBase:ItemBurying", "FlatCurrency", None)),
                &relevant,
            ),
            BTreeSet::from(["MelvorBase:Prayer".to_string()])
        );
        assert_eq!(
            infer_modifier_skills(
                &catalog,
                Some(&make_bundle(
                    "MelvorBase:Experience",
                    "PercentExperience",
                    None
                )),
                &relevant,
            ),
            relevant
        );
        let placeholder = infer_modifier_skills(
            &catalog,
            Some(&make_bundle(
                "MelvorBase:Experience",
                "PercentExperience",
                Some(serde_json::json!({
                    "Component": { "Entity": "Placeholder:Placeholder" }
                })),
            )),
            &relevant,
        );
        assert!(!placeholder.contains("Placeholder:Placeholder"));
        assert_eq!(placeholder, relevant);
    }

    #[test]
    fn c3_completed_quest_unlock_does_not_double_grant_rewards() {
        let mut catalog = GameCatalog::default();
        catalog.quests.insert(
            "test:Q".into(),
            mi2_data::Quest {
                id: "test:Q".into(),
                display_name: "Test Quest".into(),
                description: None,
                category: None,
                step_count: 1,
                ignore_completion: false,
                steps: Vec::new(),
                visual_required: Default::default(),
                visual_recommended: Default::default(),
                rewards: mi2_data::QuestRewards {
                    items: vec![mi2_data::ItemQty {
                        item_id: "test:Gem".into(),
                        quantity: 5,
                    }],
                    currencies: vec![mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 100,
                    }],
                    custom_rewards: None,
                },
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        let unlock = CampaignUnlock {
            id: "quest:test:Q".into(),
            kind: UnlockKind::Quest,
            label: "Test Quest".into(),
            affected_skills: BTreeSet::new(),
            item_costs: BTreeMap::new(),
            currency_costs: BTreeMap::new(),
            prereq_levels: BTreeMap::new(),
            direct_setup_hours: 0.0,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            unblocks_deficit: false,
            effect: UnlockEffect::Quest {
                quest_id: "test:Q".into(),
                required_kills: Vec::new(),
                claimable_only: true,
                non_kill_hours: 0.0,
            },
        };

        // Verified: uncompleted & not claimable -> rejected
        let mut unclaimable = PlayerProfile::default();
        assert!(!unlock.apply_verified_to_profile(&catalog, &mut unclaimable));
        assert_eq!(unclaimable.owned_pool.bank_quantity("test:Gem"), 0);

        // Verified: claimable -> grants once; second call on completed -> no-op (no double grant)
        let mut profile = PlayerProfile::default();
        profile.claimable_quests.insert("test:Q".into());
        assert!(unlock.apply_verified_to_profile(&catalog, &mut profile));
        assert_eq!(profile.owned_pool.bank_quantity("test:Gem"), 5);
        assert_eq!(profile.owned_pool.currency("MelvorBase:GoldPieces"), 100);
        assert!(profile.has_completed_quest("test:Q"));

        assert!(unlock.apply_verified_to_profile(&catalog, &mut profile));
        assert_eq!(profile.owned_pool.bank_quantity("test:Gem"), 5);
        assert_eq!(profile.owned_pool.currency("MelvorBase:GoldPieces"), 100);

        // Preview on already-completed quest -> no-op (no double grant) AND must restore saved_skills!
        let mut unlock_with_prereq = unlock.clone();
        unlock_with_prereq
            .prereq_levels
            .insert("MelvorBase:Attack".into(), 60);
        profile.set_skill_level("MelvorBase:Attack", 1);
        assert!(unlock_with_prereq.apply_preview_to_profile(&catalog, &mut profile));
        assert_eq!(profile.owned_pool.bank_quantity("test:Gem"), 5);
        assert_eq!(profile.owned_pool.currency("MelvorBase:GoldPieces"), 100);
        assert_eq!(
            profile.skill_level("MelvorBase:Attack"),
            1,
            "already-completed Quest preview must restore profile.skills instead of leaking prereq_levels"
        );
    }

    #[test]
    fn mastery_guild_preview_restores_skills_when_rank_missing() {
        let catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Mining", 10);
        let unlock = CampaignUnlock {
            id: "guild:missing".into(),
            kind: UnlockKind::MasteryGuild,
            label: "Missing Rank".into(),
            affected_skills: BTreeSet::new(),
            item_costs: BTreeMap::new(),
            currency_costs: BTreeMap::new(),
            prereq_levels: BTreeMap::from([("MelvorBase:Mining".into(), 75)]),
            direct_setup_hours: 0.0,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            unblocks_deficit: false,
            effect: UnlockEffect::MasteryGuild {
                skill_id: "MelvorBase:Mining".into(),
                rank_id: "test:NonexistentRank".into(),
                bonus_ids: Vec::new(),
                points_needed: 100,
                opens_access: false,
            },
        };
        assert!(!unlock.apply_preview_to_profile(&catalog, &mut profile));
        assert_eq!(
            profile.skill_level("MelvorBase:Mining"),
            10,
            "failed MasteryGuild preview must restore profile.skills"
        );
    }

    #[test]
    fn mastery_guild_verified_unlock_accepts_subsumed_higher_rank() {
        let mut catalog = GameCatalog::default();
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
        // Save contains ONLY the higher rank ID (20%) without the lower rank ID (5%).
        let mut profile = PlayerProfile::default();
        profile.unlock_mastery_guild_rank("MelvorBase:Fishing", "MelvorBase:SkilledAngler");
        assert!(
            !profile.has_mastery_guild_rank("MelvorBase:Fishing", "MelvorBase:ApprenticeAngler")
        );
        assert!(crate::mastery::owns_rank(
            &catalog,
            &profile,
            "MelvorBase:Fishing",
            "MelvorBase:ApprenticeAngler"
        ));

        let unlock = CampaignUnlock {
            id: "guild:MelvorBase:Fishing:MelvorBase:ApprenticeAngler".into(),
            kind: UnlockKind::MasteryGuild,
            label: "Apprentice Angler".into(),
            affected_skills: BTreeSet::from(["MelvorBase:Fishing".into()]),
            item_costs: BTreeMap::new(),
            currency_costs: BTreeMap::new(),
            prereq_levels: BTreeMap::new(),
            direct_setup_hours: 0.0,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            unblocks_deficit: false,
            effect: UnlockEffect::MasteryGuild {
                skill_id: "MelvorBase:Fishing".into(),
                rank_id: "MelvorBase:ApprenticeAngler".into(),
                bonus_ids: Vec::new(),
                points_needed: 0,
                opens_access: false,
            },
        };
        assert!(
            unlock.apply_verified_to_profile(&catalog, &mut profile),
            "subsumed lower MasteryGuild rank must be accepted by apply_verified_to_profile"
        );
    }

    #[test]
    fn add_cost_bundle_canonicalizes_gp_alias_and_shop_diamond_dag_orders_topologically() {
        // 1. GP alias canonicalization in add_cost_bundle & add_scaled_cost_bundle.
        let bundle = CostBundle {
            items: vec![],
            currencies: vec![
                mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 250,
                },
                mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 100,
                },
            ],
        };
        let mut items = BTreeMap::new();
        let mut currs = BTreeMap::new();
        add_cost_bundle(&bundle, &mut items, &mut currs);
        assert_eq!(currs.get("MelvorBase:GoldPieces").copied(), Some(350.0));
        assert!(!currs.contains_key("MelvorBase:GP"));
        currs.clear();
        add_scaled_cost_bundle(&bundle, 2.0, &mut items, &mut currs);
        assert_eq!(currs.get("MelvorBase:GoldPieces").copied(), Some(700.0));
        assert!(!currs.contains_key("MelvorBase:GP"));

        // 2. Diamond DAG + multi-count shop prerequisites:
        //    D -> [(C, 1), (B, 1), (A, 2)], C -> [(B, 1), (A, 1)], B -> [(A, 1)].
        let mut catalog = GameCatalog::default();
        let mk_shop = |id: &str,
                       buy_limit: i64,
                       reqs: Vec<(&str, u32)>,
                       bonus: bool|
         -> mi2_data::ShopPurchase {
            mi2_data::ShopPurchase {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GP".into(),
                        quantity: 10,
                    }],
                },
                provides: mi2_data::ShopProvides {
                    bonuses: bonus.then(|| mi2_data::ModifierBundle {
                        global: vec![mi2_data::GlobalModifier {
                            stat_group: "GlobalPercentXpGained".into(),
                            value: 0.1,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                allow_bulk_purchase: false,
                default_buy_limit: buy_limit,
                requirements: reqs
                    .into_iter()
                    .map(|(pid, amount)| mi2_data::requirements::Requirement {
                        is_or: false,
                        kind: RequirementKind::ShopPurchase {
                            purchase_id: pid.into(),
                            amount,
                        },
                    })
                    .collect(),
                display_requirements: vec![],
            }
        };
        catalog
            .shop_purchases
            .insert("test:A".into(), mk_shop("test:A", 2, vec![], false));
        catalog.shop_purchases.insert(
            "test:B".into(),
            mk_shop("test:B", 1, vec![("test:A", 1)], false),
        );
        catalog.shop_purchases.insert(
            "test:C".into(),
            mk_shop("test:C", 1, vec![("test:B", 1), ("test:A", 1)], false),
        );
        catalog.shop_purchases.insert(
            "test:D".into(),
            mk_shop(
                "test:D",
                1,
                vec![("test:C", 1), ("test:B", 1), ("test:A", 2)],
                true,
            ),
        );

        let profile = PlayerProfile::default();
        let runner = SimRunner::new(std::sync::Arc::new(catalog.clone()), profile.clone());
        let matrix = ActivityMatrix {
            target_levels: BTreeMap::from([("MelvorBase:Woodcutting".into(), 10)]),
            ..Default::default()
        };
        let sol = LpSolution::default();
        let found = discover_campaign_unlocks(
            &runner,
            &profile,
            &matrix,
            &sol,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &SimJobToken::new(),
            |_| {},
        )
        .expect("unlock discovery succeeds");
        let d_unlock = found
            .iter()
            .find(|u| u.id == "shop:test:D:1")
            .expect("must discover D");
        let UnlockEffect::ShopPurchase { chain_steps, .. } = &d_unlock.effect else {
            panic!("expected ShopPurchase");
        };
        let pos = |id: &str| {
            chain_steps
                .iter()
                .position(|(p, _)| p == id)
                .unwrap_or_else(|| panic!("missing {id} in {chain_steps:?}"))
        };
        assert!(
            pos("test:A") < pos("test:B") && pos("test:B") < pos("test:C"),
            "diamond DAG must be topologically ordered A < B < C, got {chain_steps:?}"
        );
        let a_count = chain_steps
            .iter()
            .find(|(p, _)| p == "test:A")
            .map(|(_, c)| *c);
        assert_eq!(
            a_count,
            Some(2),
            "must preserve maximum required count (2) for test:A, got {chain_steps:?}"
        );
        assert_eq!(
            d_unlock
                .currency_costs
                .get("MelvorBase:GoldPieces")
                .copied(),
            Some(50.0),
            "D(10) + 2*A(20) + B(10) + C(10) = 50 GP canonicalized"
        );
        // Verify apply_verified_to_profile succeeds sequentially on the topological chain.
        let mut p = profile;
        assert!(d_unlock.apply_verified_to_profile(&catalog, &mut p));
        assert_eq!(p.shop_purchase_count("test:A"), 2);
        assert_eq!(p.shop_purchase_count("test:B"), 1);
        assert_eq!(p.shop_purchase_count("test:C"), 1);
        assert_eq!(p.shop_purchase_count("test:D"), 1);
    }

    #[test]
    fn w5_apply_verified_rejects_out_of_order_multibuy_and_duplicate_shortcut() {
        let mut catalog = GameCatalog::default();
        catalog.shop_purchases.insert(
            "test:Multi".into(),
            mi2_data::ShopPurchase {
                id: "test:Multi".into(),
                display_name: "Multi".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: mi2_data::ShopProvides {
                    items: vec![mi2_data::ItemQty {
                        item_id: "test:Token".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: mi2_data::CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 2,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.agility_obstacles.insert(
            "test:Obs".into(),
            mi2_data::AgilityObstacle {
                id: "test:Obs".into(),
                display_name: "Obs".into(),
                icon: String::new(),
                base_interval: 1000.0,
                technique: None,
                difficulty: 0.0,
                damage: 0.0,
                is_trap: false,
                shortcut_costs: Some(mi2_data::CostBundle::default()),
                shortcut_requirements: vec![],
            },
        );
        let mk_shop = |target_count: u32| CampaignUnlock {
            id: format!("shop:test:Multi:{target_count}"),
            label: format!("Multi {target_count}"),
            kind: UnlockKind::Shop,
            effect: UnlockEffect::ShopPurchase {
                purchase_id: "test:Multi".into(),
                target_count,
                chain_steps: vec![],
                shortcut_id: None,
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
        let u1 = mk_shop(1);
        let u2 = mk_shop(2);
        let mut p = PlayerProfile::default();
        // Out-of-order copy 2 (cur=0 != target_count-1) must be rejected.
        assert!(!u2.apply_verified_to_profile(&catalog, &mut p));
        assert_eq!(p.shop_purchase_count("test:Multi"), 0);
        assert_eq!(p.owned_pool.bank_quantity("test:Token"), 0);
        // Sequential copy 1 then copy 2 succeeds and grants 1 token each.
        assert!(u1.apply_verified_to_profile(&catalog, &mut p));
        assert_eq!(p.shop_purchase_count("test:Multi"), 1);
        assert_eq!(p.owned_pool.bank_quantity("test:Token"), 1);
        // Re-applying already-owned copy 1 must be rejected.
        assert!(!u1.apply_verified_to_profile(&catalog, &mut p));
        assert!(u2.apply_verified_to_profile(&catalog, &mut p));
        assert_eq!(p.shop_purchase_count("test:Multi"), 2);
        assert_eq!(p.owned_pool.bank_quantity("test:Token"), 2);

        let sc = CampaignUnlock {
            id: "shortcut:test:Obs".into(),
            label: "Obs Shortcut".into(),
            kind: UnlockKind::Shop,
            effect: UnlockEffect::ShopPurchase {
                purchase_id: String::new(),
                target_count: 0,
                chain_steps: vec![],
                shortcut_id: Some("test:Obs".into()),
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
        assert!(sc.apply_verified_to_profile(&catalog, &mut p));
        assert!(p.agility_shortcuts.contains("test:Obs"));
        assert!(!sc.apply_verified_to_profile(&catalog, &mut p));
    }

    #[test]
    fn w6_05_quest_cost_and_reward_canonicalize_gp_alias_in_discovery_and_screening() {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Woodcutting".into(),
            mi2_data::Skill {
                id: "MelvorBase:Woodcutting".into(),
                display_name: "Woodcutting".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            mi2_data::Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "Gold Pieces".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        // Quest with legacy `"MelvorBase:GP"` alias in BOTH task.cost_currencies and rewards.currencies.
        catalog.quests.insert(
            "quest:AliasGP".into(),
            mi2_data::Quest {
                id: "quest:AliasGP".into(),
                display_name: "Alias GP Quest".into(),
                description: None,
                category: None,
                step_count: 1,
                ignore_completion: false,
                steps: vec![mi2_data::QuestStep {
                    id: "s0".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![mi2_data::QuestStepTask {
                        id: "t0".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![mi2_data::CurrencyQty {
                            currency_id: "MelvorBase:GP".into(),
                            quantity: 100,
                        }],
                    }],
                }],
                visual_required: mi2_data::QuestVisualRequirements::default(),
                visual_recommended: mi2_data::QuestVisualRequirements::default(),
                requirements: vec![],
                display_requirements: vec![],
                rewards: mi2_data::QuestRewards {
                    items: vec![],
                    currencies: vec![mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GP".into(),
                        quantity: 500,
                    }],
                    custom_rewards: None,
                },
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Woodcutting", 1);
        profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 100);
        let runner = SimRunner::new(std::sync::Arc::new(catalog.clone()), profile.clone());
        let matrix = ActivityMatrix {
            target_levels: BTreeMap::from([("MelvorBase:Woodcutting".into(), 10)]),
            starting_currencies: BTreeMap::from([("MelvorBase:GoldPieces".into(), 100.0)]),
            ..Default::default()
        };
        let mut sol = LpSolution::default();
        // High shadow price on canonical GoldPieces (0.01 h/GP -> 500 GP reward saves 5.0h).
        sol.currency_shadow_hours
            .insert("MelvorBase:GoldPieces".into(), 0.01);

        let found = discover_campaign_unlocks(
            &runner,
            &profile,
            &matrix,
            &sol,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &SimJobToken::new(),
            |_| {},
        )
        .expect("discovery succeeds");
        let quest = found
            .iter()
            .find(|u| u.id == "quest:quest:AliasGP")
            .expect("must discover quest:AliasGP");
        assert_eq!(
            quest.currency_costs.get("MelvorBase:GoldPieces").copied(),
            Some(100.0),
            "task.cost_currencies GP alias must be canonicalized to GoldPieces: {:?}",
            quest.currency_costs
        );
        assert!(
            !quest.currency_costs.contains_key("MelvorBase:GP"),
            "raw GP alias must not remain in currency_costs"
        );
        // Because starting_currencies already has 100 GoldPieces, currency cost estimate is 0 (only direct_setup_hours).
        let overlay = super::super::lp::LpOverlay::default();
        let est = quest.setup_estimate(&matrix, &sol, &overlay);
        assert!(
            (est - quest.direct_setup_hours).abs() < 1e-6,
            "100 GP cost covered by 100 GoldPieces bank should add 0 currency cost, got est={est}, direct={}",
            quest.direct_setup_hours
        );

        // Screening must value the 500 "MelvorBase:GP" reward using canonical GoldPieces shadow (5.0h),
        // not fallback 1e-5 (0.005h which would fail net > 0.01 threshold!).
        let screened = screen_unlocks(
            &catalog,
            &profile,
            &matrix,
            &sol,
            &overlay,
            vec![quest.clone()],
            8,
            &SimJobToken::new(),
        );
        assert_eq!(
            screened.len(),
            1,
            "quest rewarding 500 MelvorBase:GP must pass screening via GoldPieces shadow price"
        );
        assert!(
            screened[0].priority_score > 4.0,
            "expected ~5.0h saved from canonical GoldPieces shadow, got {}",
            screened[0].priority_score
        );
    }

    #[test]
    fn w6_06_food_unlock_discovery_picks_highest_healing_and_skips_unobtainable() {
        let mk_food = |id: &str, name: &str, heal: i64| mi2_data::Item {
            id: id.into(),
            display_name: name.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities {
                food: Some(mi2_data::FoodCapability {
                    base_healing: heal,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        };

        let mut catalog = GameCatalog::default();
        for (id, name, combat) in [
            ("MelvorBase:Attack", "Attack", true),
            ("MelvorBase:Cooking", "Cooking", false),
        ] {
            catalog.skills.insert(
                id.into(),
                mi2_data::Skill {
                    id: id.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat: combat,
                    requirements: vec![],
                },
            );
        }
        // Unobtainable low-healing & high-healing foods, plus two obtainable foods.
        catalog.items.insert(
            "test:DeadBerry".into(),
            mk_food("test:DeadBerry", "Dead Berry", 5),
        );
        catalog.items.insert(
            "test:GodFruit".into(),
            mk_food("test:GodFruit", "God Fruit", 999),
        );
        catalog
            .items
            .insert("test:Shrimp".into(), mk_food("test:Shrimp", "Shrimp", 30));
        catalog.items.insert(
            "test:Lobster".into(),
            mk_food("test:Lobster", "Lobster", 200),
        );
        for (rid, prod) in [
            ("cook:Shrimp", "test:Shrimp"),
            ("cook:Lobster", "test:Lobster"),
        ] {
            catalog.cooking_recipes.insert(
                rid.into(),
                mi2_data::CookingRecipe {
                    id: rid.into(),
                    display_name: rid.into(),
                    icon: String::new(),
                    category: Some("MelvorBase:BasicRecipes".into()),
                    subcategory: None,
                    base_experience: 10.0,
                    base_interval: 2000.0,
                    difficulty: 0.0,
                    ingredients: mi2_data::CostBundle::default(),
                    products: vec![mi2_data::ChanceItemQty {
                        item_id: prod.into(),
                        quantity: 1,
                        chance: 1.0,
                        is_collectable: false,
                    }],
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let matrix = ActivityMatrix {
            target_levels: BTreeMap::from([("MelvorBase:Attack".into(), 10)]),
            ..Default::default()
        };
        let sol = LpSolution::default();

        // Case A: Player owns BOTH Shrimp (30) and Lobster (200) -> must pick Lobster (highest healing).
        let mut owned_prof = PlayerProfile::default();
        owned_prof.set_skill_level("MelvorBase:Attack", 1);
        owned_prof.set_skill_level("MelvorBase:Cooking", 1);
        owned_prof.owned_pool.set_bank_quantity("test:Shrimp", 50);
        owned_prof.owned_pool.set_bank_quantity("test:Lobster", 50);
        let runner_a = SimRunner::new(std::sync::Arc::new(catalog.clone()), owned_prof.clone());
        let found_a = discover_campaign_unlocks(
            &runner_a,
            &owned_prof,
            &matrix,
            &sol,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &SimJobToken::new(),
            |_| {},
        )
        .expect("owned food discovery succeeds");
        assert!(
            found_a
                .iter()
                .any(|u| u.id == "food:MelvorBase:Combat:test:Lobster"),
            "must pick highest-healing owned food (Lobster), got: {:?}",
            found_a.iter().map(|u| &u.id).collect::<Vec<_>>()
        );

        // Case B: Player owns NO food -> must skip unobtainable DeadBerry(5) & GodFruit(999) and pick Lobster(200).
        let mut empty_prof = PlayerProfile::default();
        empty_prof.set_skill_level("MelvorBase:Attack", 1);
        empty_prof.set_skill_level("MelvorBase:Cooking", 1);
        let runner_b = SimRunner::new(std::sync::Arc::new(catalog), empty_prof.clone());
        let found_b = discover_campaign_unlocks(
            &runner_b,
            &empty_prof,
            &matrix,
            &sol,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &SimJobToken::new(),
            |_| {},
        )
        .expect("unowned food discovery succeeds");
        assert!(
            found_b
                .iter()
                .any(|u| u.id == "food:MelvorBase:Combat:test:Lobster"),
            "must skip unobtainable foods and pick highest-healing obtainable food (Lobster), got: {:?}",
            found_b.iter().map(|u| &u.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn w6_v2_04_food_discovery_validates_ingredient_supply_requirements() {
        let mut catalog = GameCatalog::default();
        for (sid, name, is_combat) in [
            ("MelvorBase:Attack", "Attack", true),
            ("MelvorBase:Cooking", "Cooking", false),
            ("MelvorBase:Fishing", "Fishing", false),
            ("MelvorBase:Mining", "Mining", false),
        ] {
            catalog.skills.insert(
                sid.into(),
                mi2_data::Skill {
                    id: sid.into(),
                    display_name: name.into(),
                    icon: String::new(),
                    category: None,
                    is_combat,
                    requirements: vec![],
                },
            );
        }
        let mk_item = |id: &str, name: &str, heal: Option<i64>| mi2_data::Item {
            id: id.into(),
            display_name: name.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities {
                food: heal.map(|h| mi2_data::FoodCapability {
                    base_healing: h,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        };
        for (id, name, heal) in [
            ("test:UnobtainableSpice", "Unobtainable Spice", None),
            ("test:ExcludedOre", "Excluded Ore", None),
            ("test:HighFish", "High Fish", None),
            ("test:RawShrimp", "Raw Shrimp", None),
            ("test:MegaFeast", "Mega Feast", Some(500)),
            ("test:ExcludedStew", "Excluded Stew", Some(400)),
            ("test:HighLevelCake", "High Level Cake", Some(300)),
            ("test:Shrimp", "Shrimp", Some(30)),
        ] {
            catalog.items.insert(id.into(), mk_item(id, name, heal));
        }
        // RawShrimp: Lv 1 Fishing. HighFish: Lv 50 Fishing. ExcludedOre: Lv 1 Mining (excluded).
        catalog.fishing_recipes.insert(
            "fish:Shrimp".into(),
            mi2_data::FishingRecipe {
                id: "fish:Shrimp".into(),
                display_name: "Shrimp Spot".into(),
                icon: String::new(),
                location: "loc:Pond".into(),
                subcategory: None,
                base_experience: 10.0,
                base_min_interval: 1000.0,
                base_max_interval: 1000.0,
                fish_chance: 1.0,
                junk_item: None,
                random_products: vec![mi2_data::WeightedItemDrop {
                    item_id: "test:RawShrimp".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 100.0,
                }],
                special_products: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.fishing_recipes.insert(
            "fish:HighFish".into(),
            mi2_data::FishingRecipe {
                id: "fish:HighFish".into(),
                display_name: "High Fish Spot".into(),
                icon: String::new(),
                location: "loc:Deep".into(),
                subcategory: None,
                base_experience: 50.0,
                base_min_interval: 2000.0,
                base_max_interval: 2000.0,
                fish_chance: 1.0,
                junk_item: None,
                random_products: vec![mi2_data::WeightedItemDrop {
                    item_id: "test:HighFish".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 100.0,
                }],
                special_products: vec![],
                requirements: vec![mi2_data::requirements::Requirement {
                    is_or: false,
                    kind: mi2_data::requirements::RequirementKind::Level {
                        skill_id: "MelvorBase:Fishing".into(),
                        level: 50,
                    },
                }],
                display_requirements: vec![],
            },
        );
        catalog.mining_recipes.insert(
            "mine:ExcludedOre".into(),
            mi2_data::MiningRecipe {
                id: "mine:ExcludedOre".into(),
                display_name: "Excluded Ore".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                base_product_chance: 1.0,
                product: mi2_data::ItemQty {
                    item_id: "test:ExcludedOre".into(),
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
        // All 4 foods are Lv 1 Cooking recipes differing ONLY in ingredient obtainability/prereqs!
        for (rid, ing, prod) in [
            ("cook:MegaFeast", "test:UnobtainableSpice", "test:MegaFeast"),
            ("cook:ExcludedStew", "test:ExcludedOre", "test:ExcludedStew"),
            ("cook:HighLevelCake", "test:HighFish", "test:HighLevelCake"),
            ("cook:Shrimp", "test:RawShrimp", "test:Shrimp"),
        ] {
            catalog.cooking_recipes.insert(
                rid.into(),
                mi2_data::CookingRecipe {
                    id: rid.into(),
                    display_name: rid.into(),
                    icon: String::new(),
                    category: Some("MelvorBase:BasicRecipes".into()),
                    subcategory: None,
                    base_experience: 10.0,
                    base_interval: 2000.0,
                    difficulty: 0.0,
                    ingredients: mi2_data::CostBundle {
                        items: vec![mi2_data::ItemQty {
                            item_id: ing.into(),
                            quantity: 1,
                        }],
                        currencies: vec![],
                    },
                    products: vec![mi2_data::ChanceItemQty {
                        item_id: prod.into(),
                        quantity: 1,
                        chance: 1.0,
                        is_collectable: false,
                    }],
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Attack", 1);
        profile.set_skill_level("MelvorBase:Cooking", 1);
        profile.set_skill_level("MelvorBase:Fishing", 1);
        profile.set_skill_level("MelvorBase:Mining", 1);
        let matrix = ActivityMatrix {
            target_levels: BTreeMap::from([("MelvorBase:Attack".into(), 10)]),
            ..Default::default()
        };
        let excluded = BTreeSet::from(["MelvorBase:Mining".to_string()]);
        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let found = discover_campaign_unlocks(
            &runner,
            &profile,
            &matrix,
            &LpSolution::default(),
            &excluded,
            &BTreeSet::new(),
            &SimJobToken::new(),
            |_| {},
        )
        .expect("food discovery with ingredient validation succeeds");

        let food_ids: Vec<&str> = found
            .iter()
            .filter(|u| u.id.starts_with("food:"))
            .map(|u| u.id.as_str())
            .collect();
        assert_eq!(
            food_ids,
            vec!["food:MelvorBase:Combat:test:Shrimp"],
            "high-heal foods with unobtainable/excluded/high-level ingredients must not shadow obtainable Lv 1 Shrimp"
        );
    }

    #[test]
    fn w6_v2_05_farming_plot_unlock_effect_preserves_legacy_unlocked_plots() {
        let mut catalog = GameCatalog::default();
        for pid in ["plot:Legacy1", "plot:New2"] {
            catalog.farming_plots.insert(
                pid.into(),
                mi2_data::FarmingPlot {
                    id: pid.into(),
                    display_name: pid.into(),
                    category: "cat:Allot".into(),
                    costs: mi2_data::CostBundle::default(),
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        let mut profile = PlayerProfile::default();
        profile.unlocked_farming_plots.insert("plot:Legacy1".into());
        assert!(profile.farming.unlocked_plots.is_empty());

        let unlock = CampaignUnlock {
            id: "farming_plot:plot:New2".into(),
            kind: UnlockKind::Farming,
            label: "Unlock plot:New2".into(),
            affected_skills: BTreeSet::from(["MelvorBase:Farming".into()]),
            item_costs: BTreeMap::new(),
            currency_costs: BTreeMap::new(),
            prereq_levels: BTreeMap::new(),
            direct_setup_hours: 0.0,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            unblocks_deficit: false,
            effect: UnlockEffect::FarmingPlot {
                plot_id: "plot:New2".into(),
            },
        };
        assert!(unlock.apply_verified_to_profile(&catalog, &mut profile));
        assert!(
            profile.farming.unlocked_plots.contains("plot:Legacy1")
                && profile.farming.unlocked_plots.contains("plot:New2"),
            "canonical farming.unlocked_plots must retain pre-existing legacy plot alongside New2: {:?}",
            profile.farming.unlocked_plots
        );
        assert_eq!(
            profile.unlocked_farming_plots, profile.farming.unlocked_plots,
            "legacy mirror must stay synced with canonical unlocked_plots"
        );
        profile.sync_unlock_mirrors();
        assert!(
            profile.is_farming_plot_unlocked("plot:Legacy1")
                && profile.is_farming_plot_unlocked("plot:New2"),
            "sync_unlock_mirrors must preserve both legacy and newly unlocked plots"
        );
    }
}
