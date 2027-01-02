//! Multi-pass Rayon-parallel campaign beam search & causal phase ordering.
//!
//! Takes the baseline `ActivityMatrix` + `LpSolution`, discovers & shadow-price-screens
//! unlocks across all 8 progression families (Shop, Mastery Guild, Astrology, Gear/Sets/
//! Synergy tools, Quests, Farming Plots, Ranching Lands/Enclosures, Combat Kits),
//! evaluates compounding unlock bundles via incremental LP re-solves, and emits both:
//! - Fastest total wall-clock campaign
//! - Fewer-Switches / AFK-friendly comparison campaign

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::time::Instant;

use rayon::iter::{IntoParallelRefIterator, ParallelIterator};

use mi2_data::GameCatalog;
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{Requirement, RequirementKind};

use super::lp::{LpOverlay, LpSolution, solve_macro_lp};
use super::matrix::{ActivityKind, ActivityMatrix, build_activity_matrix_for_skills};
use super::unlocks::{CampaignUnlock, UnlockKind, discover_campaign_unlocks, screen_unlocks};
use super::{GuideProgressEvent, UnlockMilestone};
use crate::runner::{SimError, SimJobToken, SimRunner};

#[derive(Clone)]
pub struct AcceptedUnlock {
    pub unlock: CampaignUnlock,
    /// A candidate tagged as a possible unblock must actually reduce
    /// the deficit before it may bypass the optional limits.
    pub(super) required: bool,
    pub setup_hours: f64,
    pub saved_hours: f64,
    pub net_hours: f64,
}

impl AcceptedUnlock {
    pub(super) fn exempt(&self) -> bool {
        self.required || self.unlock.free_change()
    }

    pub(super) fn paid_milestone(
        &self,
        elapsed: f64,
        remaining: super::access::SetupBudget,
    ) -> Option<UnlockMilestone> {
        let mut m = self.to_milestone();
        // Inputs already produced by the LP have a cost even when the
        // final shop click is instant. A guild rush is entirely replayed.
        m.setup_hours = if self.unlock.kind == UnlockKind::MasteryGuild {
            elapsed
        } else {
            elapsed.max(self.setup_hours)
        };
        // No setup may be hidden behind a zero-hour equipment quote.
        m.budget_exempt = self.required || (self.unlock.free_change() && elapsed == 0.);
        m.net_hours = m.saved_hours - m.setup_hours;
        (m.budget_exempt || remaining.allows(m.setup_hours)).then_some(m)
    }

    pub fn to_milestone(&self) -> UnlockMilestone {
        UnlockMilestone {
            id: self.unlock.id.clone(),
            budget_exempt: self.exempt(),
            kind: self.unlock.kind.as_str().into(),
            label: self.unlock.label.clone(),
            affected_skills: self.unlock.affected_skills.iter().cloned().collect(),
            setup_hours: self.setup_hours,
            saved_hours: self.saved_hours,
            net_hours: self.net_hours,
            prereq_levels: self.unlock.prereq_levels.clone(),
            check_items: self.unlock.check_items(),
        }
    }
}

#[derive(Clone)]
pub struct CampaignState {
    pub(in crate::planner) setup_budget: super::access::SetupBudget,
    /// Prerequisite operations chosen before the LP. Replayed from the original profile.
    pub(in crate::planner) access: Vec<crate::planner::Op>,
    /// A direct, finite training candidate has no LP allocations or free unlocks.
    pub(in crate::planner) training: Vec<crate::planner::Op>,
    pub profile: PlayerProfile,
    pub matrix: ActivityMatrix,
    pub overlay: LpOverlay,
    pub lp: LpSolution,
    pub unlocks: Vec<AcceptedUnlock>,
    pub applied_ids: BTreeSet<String>,
}

pub struct BeamResult {
    pub fastest: CampaignState,
    pub before_training: Vec<CampaignState>,
    pub fewer_switches: Option<CampaignState>,
    pub evaluated_candidates: usize,
    pub time_limited: bool,
}

fn beam_should_replace_column(
    col: &super::matrix::ActivityColumn,
    u: &CampaignUnlock,
    only_skills: Option<&BTreeSet<String>>,
    rebuild_instants: bool,
    new_detour_skills: &BTreeSet<String>,
    base_skills_with_cols: &BTreeSet<String>,
    base_covered_end_by_skill: &BTreeMap<String, u32>,
) -> bool {
    let Some(sid) = &col.primary_skill_id else {
        return only_skills.is_none() || rebuild_instants;
    };
    let affects_sid = u.affected_skills.is_empty() || u.affected_skills.contains(sid);
    let base_covered_end = base_covered_end_by_skill.get(sid).copied().unwrap_or(0);
    if new_detour_skills.contains(sid)
        && (col.min_level_required >= base_covered_end || !affects_sid)
    {
        return true;
    }
    if let Some(&req_lvl) = u.prereq_levels.get(sid)
        && col.min_level_required < req_lvl
        && base_skills_with_cols.contains(sid)
    {
        return false;
    }
    if new_detour_skills.contains(sid) {
        return true;
    }
    if let Some(filter) = only_skills
        && !filter.contains(sid)
    {
        return false;
    }
    u.unblocks_deficit || affects_sid
}

fn splice_beam_columns(
    base: &ActivityMatrix,
    rebuilt: &mut ActivityMatrix,
    u: &CampaignUnlock,
    only_skills: Option<&BTreeSet<String>>,
    rebuild_instants: bool,
    new_detour_skills: &BTreeSet<String>,
) {
    let base_skills_with_cols: BTreeSet<String> = base
        .columns
        .iter()
        .filter_map(|c| c.primary_skill_id.clone())
        .collect();
    let base_covered_end_by_skill: BTreeMap<String, u32> = base
        .skill_epochs
        .iter()
        .filter_map(|(sid, eps)| {
            eps.last().map(|e| {
                let covered_end = if e.end_level <= e.start_level {
                    e.end_level.saturating_add(1)
                } else {
                    e.end_level
                };
                (sid.clone(), covered_end)
            })
        })
        .collect();
    let mut spliced = Vec::with_capacity(base.columns.len() + rebuilt.columns.len());
    let should_replace = |col: &super::matrix::ActivityColumn| -> bool {
        beam_should_replace_column(
            col,
            u,
            only_skills,
            rebuild_instants,
            new_detour_skills,
            &base_skills_with_cols,
            &base_covered_end_by_skill,
        )
    };
    for col in &base.columns {
        if !should_replace(col) {
            let mut kept = col.clone();
            if let Some(sid) = kept.primary_skill_id.as_ref()
                && new_detour_skills.contains(sid)
                && let Some(eps) = rebuilt.skill_epochs.get(sid)
            {
                kept.epoch_idx = eps
                    .iter()
                    .rposition(|e| e.start_level <= kept.min_level_required)
                    .unwrap_or(0);
            }
            spliced.push(kept);
        }
    }
    for col in std::mem::take(&mut rebuilt.columns) {
        if should_replace(&col) {
            spliced.push(col);
        }
    }
    rebuilt.columns = spliced;
}

/// Evaluate applying a single `CampaignUnlock` on top of `base` using an exact
/// incremental matrix update + `solve_macro_lp`.
fn evaluate_unlock_step(
    runner: &SimRunner,
    base: &CampaignState,
    u: &CampaignUnlock,
    excluded: &BTreeSet<String>,
    allow_sell_surplus: bool,
    use_bank_stock: bool,
    token: &SimJobToken,
) -> Option<CampaignState> {
    if token.is_cancelled() || base.applied_ids.contains(&u.id) {
        return None;
    }
    // Skip shop purchases already satisfied by an earlier multi-tier chain (e.g. Dragon
    // Pickaxe Head already bought when Dawnsteel Pickaxe Head's chain ran).
    if let super::unlocks::UnlockEffect::ShopPurchase {
        purchase_id,
        target_count,
        shortcut_id,
        ..
    } = &u.effect
    {
        if let Some(sc) = shortcut_id {
            if base.profile.agility_shortcuts.contains(sc) {
                return None;
            }
        } else if !purchase_id.is_empty()
            && base.profile.shop_purchase_count(purchase_id) >= *target_count
        {
            return None;
        }
    }
    let catalog = runner.catalog();
    let mut next_profile = base.profile.clone();
    if !u.apply_preview_to_profile(catalog, &mut next_profile) {
        return None;
    }

    let mut next_overlay = base.overlay.clone();
    for (iid, &qty) in &u.item_costs {
        *next_overlay
            .extra_item_costs
            .entry(iid.clone())
            .or_default() += qty;
    }
    for (cid, &qty) in &u.currency_costs {
        *next_overlay
            .extra_currency_costs
            .entry(cid.clone())
            .or_default() += qty;
    }
    for (sid, &lvl) in &u.prereq_levels {
        let e = next_overlay
            .extra_skill_targets
            .entry(sid.clone())
            .or_default();
        *e = (*e).max(lvl);
    }
    for (&lane, &delta) in &u.extra_passive_slots {
        *next_overlay.extra_passive_slots.entry(lane).or_default() += delta;
    }
    for (bucket, &delta) in &u.extra_passive_bucket_slots {
        *next_overlay
            .extra_passive_bucket_slots
            .entry(bucket.clone())
            .or_default() += delta;
    }
    next_overlay
        .enabled_unlocks
        .extend(u.enables_columns.iter().cloned());
    next_overlay.fixed_setup_hours += u.direct_setup_hours;

    // Pure column/slot unlocks (like enabling an already-probed synergy column such as
    // Essence Pickaxe, or adding a Farming plot when Farming is already probed) can solve
    // directly on the existing matrix in ~10ms! Modifier/unblock unlocks rebuild the
    // matrix against `next_profile` so newly unlocked recipes/plots/enclosures/bonuses
    // are captured with 1:1 exactness.
    // Include all detour prerequisite skills (`extra_skill_targets`, e.g., Herblore for potions,
    // Astrology + Woodcutting for constellations, Thieving/Agility/Beastcrafting for gear,
    // Slayer for locked areas) when probing epochs so the LP prices their FULL leveling cost!
    let mut effective_targets = base.matrix.target_levels.clone();
    let mut new_detour_skills: BTreeSet<String> = BTreeSet::new();
    for (sid, &lvl) in &next_overlay.extra_skill_targets {
        if base.matrix.target_levels.get(sid).copied().unwrap_or(0) < lvl
            && base
                .overlay
                .extra_skill_targets
                .get(sid)
                .copied()
                .unwrap_or(0)
                < lvl
        {
            new_detour_skills.insert(sid.clone());
        }
        let e = effective_targets.entry(sid.clone()).or_default();
        *e = (*e).max(lvl);
    }

    let enables_existing_col = !u.enables_columns.is_empty()
        && base.matrix.columns.iter().any(|c| {
            c.requires_unlock_id
                .as_ref()
                .is_some_and(|uid| u.enables_columns.contains(uid))
        });

    let needs_rebuild = u.unblocks_deficit
        || !new_detour_skills.is_empty()
        || matches!(
            u.kind,
            UnlockKind::Shop
                | UnlockKind::MasteryGuild
                | UnlockKind::Astrology
                | UnlockKind::Quest
                | UnlockKind::Farming
                | UnlockKind::Ranching
                | UnlockKind::Combat
        )
        || !enables_existing_col;

    let next_matrix = if needs_rebuild {
        // Re-probe ONLY the skills affected by this unlock (plus any newly raised detour skills)
        // instead of re-probing all 25 catalog skills on every unlock candidate!
        let mut rebuild_skills: BTreeSet<String> = BTreeSet::new();
        let all_skill_count = catalog.skills.len().max(1);
        if !u.affected_skills.is_empty() && u.affected_skills.len() * 2 < all_skill_count {
            rebuild_skills.extend(u.affected_skills.iter().cloned());
            rebuild_skills.extend(new_detour_skills.iter().cloned());
        }
        let only_skills = (!rebuild_skills.is_empty()).then_some(&rebuild_skills);
        let rebuild_instants = matches!(
            u.kind,
            UnlockKind::Shop | UnlockKind::Quest | UnlockKind::MasteryGuild
        );

        let mut rebuilt = build_activity_matrix_for_skills(
            runner,
            &next_profile,
            &effective_targets,
            excluded,
            allow_sell_surplus,
            use_bank_stock,
            true,
            only_skills,
            only_skills.map(|_| base.matrix.columns.as_slice()),
            rebuild_instants,
            token,
        )
        .ok()?;
        // Preserve original user targets & starting state so costs/targets are never mutated.
        rebuilt.target_levels = base.matrix.target_levels.clone();
        rebuilt.starting_xp = base.matrix.starting_xp.clone();
        rebuilt.starting_levels = base.matrix.starting_levels.clone();
        rebuilt.starting_bank = base.matrix.starting_bank.clone();
        rebuilt.starting_currencies = base.matrix.starting_currencies.clone();
        // Keep quest reward gains if this was a Quest unlock not already completed.
        if matches!(u.kind, UnlockKind::Quest)
            && let super::unlocks::UnlockEffect::Quest { ref quest_id, .. } = u.effect
            && !base.profile.has_completed_quest(quest_id)
            && let Some(q) = catalog.quests.get(quest_id)
        {
            for it in &q.rewards.items {
                if it.quantity > 0 {
                    *rebuilt.starting_bank.entry(it.item_id.clone()).or_default() +=
                        it.quantity as f64;
                }
            }
            for cur in &q.rewards.currencies {
                if cur.quantity > 0 {
                    let key = if crate::chain::is_gp_currency(&cur.currency_id) {
                        "MelvorBase:GoldPieces".to_string()
                    } else {
                        cur.currency_id.clone()
                    };
                    *rebuilt.starting_currencies.entry(key).or_default() += cur.quantity as f64;
                }
            }
        }
        // Prevent retroactive Epoch-0 ROI inflation and cross-unlock un-splicing (F7),
        // AND merge preserved columns from `base.matrix` when `only_skills` was scoped!
        let scope_splice = only_skills.is_some()
            || !u.prereq_levels.is_empty()
            || (!u.unblocks_deficit && !u.affected_skills.is_empty());
        if scope_splice {
            splice_beam_columns(
                &base.matrix,
                &mut rebuilt,
                u,
                only_skills,
                rebuild_instants,
                &new_detour_skills,
            );
        }
        rebuilt
    } else {
        base.matrix.clone()
    };

    // Keep extra passive slots zeroed when rebuilt (since rebuilt already counted `next_profile` slots!).
    if needs_rebuild {
        next_overlay.extra_passive_slots.clear();
        next_overlay.extra_passive_bucket_slots.clear();
    }

    // Reject any unlock whose `item_costs` demand an item that is neither in starting bank
    // nor producible by any enabled column in `next_matrix` (e.g., an un-modeled boss/dungeon core
    // like `CulToragCore`), which would otherwise inject an unsolvable LP supply deficit!
    let unproducible_cost = u.item_costs.iter().any(|(iid, &qty)| {
        if qty <= 1e-6 {
            return false;
        }
        let bank = if next_matrix.use_bank_stock {
            next_matrix.starting_bank.get(iid).copied().unwrap_or(0.0)
        } else {
            0.0
        };
        if bank + 1e-6 >= qty {
            return false;
        }
        !next_matrix.columns.iter().any(|c| {
            c.requires_unlock_id
                .as_ref()
                .is_none_or(|uid| next_overlay.enabled_unlocks.contains(uid))
                && c.outputs_per_unit.get(iid).copied().unwrap_or(0.0) > 0.0
        })
    });
    if unproducible_cost {
        return None;
    }

    let next_lp = solve_macro_lp(&next_matrix, &next_overlay, true).ok()?;

    // Compare deficit count first, then total wall-clock hours!
    // Accept any finite deficit-reducing unlock without capping against slack-zeroed `base.lp.total_hours`.
    let base_deficits = base.lp.deficits.len();
    let next_deficits = next_lp.deficits.len();
    let solved_deficit = next_deficits < base_deficits && next_lp.total_hours.is_finite();
    let net_saved = base.lp.total_hours - next_lp.total_hours;
    if !solved_deficit
        && (next_deficits > base_deficits || next_lp.had_deficit || net_saved <= 0.05)
    {
        return None;
    }

    let setup_hours = u
        .setup_estimate(&base.matrix, &base.lp, &base.overlay)
        .max(u.setup_estimate(&next_matrix, &base.lp, &base.overlay));
    let saved_hours = (net_saved + setup_hours).max(0.0);

    let mut unlocks = base.unlocks.clone();
    unlocks.push(AcceptedUnlock {
        unlock: u.clone(),
        required: u.unblocks_deficit && solved_deficit,
        setup_hours,
        saved_hours,
        net_hours: net_saved,
    });
    let mut applied_ids = base.applied_ids.clone();
    applied_ids.insert(u.id.clone());

    Some(CampaignState {
        setup_budget: Default::default(),
        access: base.access.clone(),
        training: base.training.clone(),
        profile: next_profile,
        matrix: next_matrix,
        overlay: next_overlay,
        lp: next_lp,
        unlocks,
        applied_ids,
    })
}

/// Run multi-pass global unlock & synergy beam search within the deep crunch budget.
#[allow(clippy::too_many_arguments)]
pub fn run_campaign_beam<FP>(
    runner: &SimRunner,
    profile: &PlayerProfile,
    base_matrix: ActivityMatrix,
    base_lp: LpSolution,
    excluded: &BTreeSet<String>,
    allow_sell_surplus: bool,
    use_bank_stock: bool,
    max_upgrades: usize,
    setup_hours_budget: f64,
    deep: bool,
    started: Instant,
    token: &SimJobToken,
    on_progress: &mut FP,
) -> Result<BeamResult, SimError>
where
    FP: FnMut(GuideProgressEvent),
{
    let mut current = CampaignState {
        setup_budget: Default::default(),
        access: vec![],
        training: vec![],
        profile: profile.clone(),
        matrix: base_matrix,
        overlay: LpOverlay::default(),
        lp: base_lp,
        unlocks: vec![],
        applied_ids: BTreeSet::new(),
    };
    let mut before_training = Vec::new();
    let mut evaluated_candidates = 0usize;
    let mut time_limited = false;

    let max_rounds = if max_upgrades == 0 {
        // Still allow mandatory unblocks (deficit fixes) + zero-cost owned gear equips!
        if current.lp.had_deficit { 4 } else { 1 }
    } else if deep {
        max_upgrades.min(10)
    } else {
        max_upgrades.min(3)
    };
    let time_cap_secs = if deep { 55.0 } else { 8.0 };
    let hard_cap_secs = if deep { 95.0 } else { 15.0 };
    let mut cached_candidates: Option<Vec<CampaignUnlock>> = None;

    for round in 0..max_rounds {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let elapsed = started.elapsed().as_secs_f64();
        if elapsed > hard_cap_secs || (elapsed > time_cap_secs && !current.lp.had_deficit) {
            time_limited = true;
            break;
        }
        let frac = 0.28 + 0.37 * ((round as f64) / (max_rounds as f64));
        on_progress(GuideProgressEvent {
            stage: "Optimizing shop, masteries, astrology, gear & quests".into(),
            stage_index: 2,
            stage_total: 4,
            fraction: frac,
            detail: format!(
                "Pass {}/{} — {:.1}h current ({} unlocks) · discovering upgrades",
                round + 1,
                max_rounds,
                current.lp.total_hours,
                current.unlocks.len()
            ),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });

        let mut candidates = if let Some(prev) = cached_candidates.as_ref() {
            prev.iter()
                .filter(|u| !current.applied_ids.contains(&u.id))
                .cloned()
                .collect()
        } else {
            let fresh = discover_campaign_unlocks(
                runner,
                &current.profile,
                &current.matrix,
                &current.lp,
                excluded,
                &current.applied_ids,
                token,
                |sub| {
                    on_progress(GuideProgressEvent {
                        stage: "Optimizing shop, masteries, astrology, gear & quests".into(),
                        stage_index: 2,
                        stage_total: 4,
                        fraction: frac,
                        detail: format!("Pass {}/{} — discovering {sub}", round + 1, max_rounds),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    });
                },
            )?;
            cached_candidates = Some(fresh.clone());
            fresh
        };
        // Each guild path already includes every lower rank. Repricing a
        // second path from that preview would reuse its starting stock.
        let mut remaining = super::access::SetupBudget {
            count: max_upgrades,
            hours: setup_hours_budget,
        };
        for accepted in &current.unlocks {
            remaining.charge(&accepted.to_milestone());
        }
        candidates.retain(|candidate| {
            if let super::unlocks::UnlockEffect::MasteryGuild {skill_id,points_needed,..}=&candidate.effect
                && ((*points_needed>0 && !remaining.active()) ||
                    current.unlocks.iter().any(|u|matches!(&u.unlock.effect,
                        super::unlocks::UnlockEffect::MasteryGuild{skill_id:prior,..} if prior==skill_id))) {
                return false;
            }
            candidate.unblocks_deficit || candidate.free_change()
                || remaining.allows(candidate.setup_estimate(&current.matrix,&current.lp,&current.overlay))
        });
        if candidates.is_empty() {
            break;
        }

        let shortlist_cap = if deep {
            if current.matrix.target_levels.len() > 10 {
                12
            } else {
                20
            }
        } else {
            10
        };
        on_progress(GuideProgressEvent {
            stage: "Optimizing shop, masteries, astrology, gear & quests".into(),
            stage_index: 2,
            stage_total: 4,
            fraction: frac + 0.01,
            detail: format!(
                "Pass {}/{} — screening {} candidate upgrades",
                round + 1,
                max_rounds,
                candidates.len()
            ),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
        let screened = screen_unlocks(
            runner.catalog(),
            &current.profile,
            &current.matrix,
            &current.lp,
            &current.overlay,
            candidates,
            shortlist_cap,
            token,
        );
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        if screened.is_empty() {
            break;
        }

        // Evaluate candidates in bounded parallel chunks while preserving exact candidate-order
        // tie-breaking and capping concurrent `microlp` tableaux / `ActivityMatrix` clones.
        let chunk_sz = if current.matrix.target_levels.len() > 10 {
            3
        } else {
            4
        };
        let mut best: Option<CampaignState> = None;
        for (chunk_idx, batch) in screened.chunks(chunk_sz).enumerate() {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let elapsed = started.elapsed().as_secs_f64();
            if elapsed > hard_cap_secs
                || (elapsed > time_cap_secs && !current.lp.had_deficit && best.is_some())
            {
                time_limited = true;
                break;
            }
            let idx_start = chunk_idx * chunk_sz;
            on_progress(GuideProgressEvent {
                stage: "Optimizing shop, masteries, astrology, gear & quests".into(),
                stage_index: 2,
                stage_total: 4,
                fraction: frac
                    + 0.02
                    + 0.03 * ((idx_start as f64) / (screened.len().max(1) as f64)),
                detail: format!(
                    "Pass {}/{} — evaluating {}/{} ({} parallel)",
                    round + 1,
                    max_rounds,
                    idx_start + 1,
                    screened.len(),
                    batch.len()
                ),
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
            let results: Vec<Option<CampaignState>> = batch
                .par_iter()
                .map(|s| {
                    // Guild training adds a fixed, nonnegative duration to
                    // the LP. First test the optimistic, free rank. A rank
                    // that loses even then cannot improve by pricing its tasks.
                    let mut next = evaluate_unlock_step(
                        runner,
                        &current,
                        &s.unlock,
                        excluded,
                        allow_sell_surplus,
                        use_bank_stock,
                        token,
                    )?;
                    if s.unlock.kind == UnlockKind::MasteryGuild {
                        let accepted = next.unlocks.last_mut()?;
                        let prior = accepted.unlock.direct_setup_hours;
                        let mut limit = remaining.hours;
                        if next.lp.deficits.len() >= current.lp.deficits.len() {
                            limit = limit.min(accepted.net_hours + prior);
                        }
                        let bank_spent = super::unlocks::guild::price(
                            runner,
                            &current.profile,
                            &mut accepted.unlock,
                            excluded,
                            use_bank_stock,
                            token,
                            limit,
                        )?;
                        let extra = accepted.unlock.direct_setup_hours - prior;
                        next.overlay.fixed_setup_hours += extra;
                        accepted.setup_hours += extra;
                        if use_bank_stock && !bank_spent.is_empty() {
                            let catalog = runner.catalog();
                            let pool = &mut next.profile.owned_pool;
                            for (id, qty) in bank_spent {
                                if qty == 0 {
                                    continue;
                                }
                                if catalog.currencies.contains_key(&id)
                                    || crate::chain::is_gp_currency(&id)
                                {
                                    let left =
                                        (pool.currency(&id).max(0) as u64).saturating_sub(qty);
                                    pool.set_currency(&id, left.min(i64::MAX as u64) as i64);
                                    let mat_key = if crate::chain::is_gp_currency(&id) {
                                        "MelvorBase:GoldPieces".to_string()
                                    } else {
                                        id
                                    };
                                    if let Some(cur) =
                                        next.matrix.starting_currencies.get_mut(&mat_key)
                                    {
                                        *cur = (*cur - qty as f64).max(0.0);
                                    }
                                } else {
                                    let left = pool.consumable_quantity(&id).saturating_sub(qty);
                                    if pool.consumable_quantities.contains_key(&id) {
                                        pool.set_consumable_quantity(&id, left);
                                    }
                                    if left > 0 || pool.bank_quantities.contains_key(&id) {
                                        pool.set_bank_quantity(&id, left);
                                    }
                                    if let Some(cur) = next.matrix.starting_bank.get_mut(&id) {
                                        *cur = (*cur - qty as f64).max(0.0);
                                    }
                                }
                            }
                            next.lp = solve_macro_lp(&next.matrix, &next.overlay, true).ok()?;
                            accepted.net_hours = current.lp.total_hours - next.lp.total_hours;
                            accepted.saved_hours =
                                (accepted.net_hours + accepted.setup_hours).max(0.0);
                        } else {
                            next.lp.total_hours += extra;
                            accepted.net_hours -= extra;
                        }
                        if !next.lp.total_hours.is_finite()
                            || next.lp.deficits.len() > current.lp.deficits.len()
                            || (next.lp.deficits.len() == current.lp.deficits.len()
                                && (next.lp.had_deficit || accepted.net_hours <= 0.05))
                        {
                            return None;
                        }
                    }
                    let accepted = next.unlocks.last()?;
                    (accepted.exempt() || remaining.allows(accepted.setup_hours)).then_some(next)
                })
                .collect();
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            for cand_state in results {
                evaluated_candidates += 1;
                if let Some(cand_state) = cand_state {
                    let is_better = best.as_ref().is_none_or(|cur_best| {
                        cand_state.lp.deficits.len() < cur_best.lp.deficits.len()
                            || (cand_state.lp.deficits.len() == cur_best.lp.deficits.len()
                                && cand_state.lp.total_hours < cur_best.lp.total_hours)
                    });
                    if is_better {
                        best = Some(cand_state);
                    }
                }
            }
        }

        match best {
            Some(improved) => {
                // Re-discover whenever an unlock can open follow-up tiers, enclosures,
                // plots, constellations, shop chains, or quests.
                if let Some(last) = improved.unlocks.last()
                    && matches!(
                        last.unlock.kind,
                        UnlockKind::Quest
                            | UnlockKind::MasteryGuild
                            | UnlockKind::Shop
                            | UnlockKind::Ranching
                            | UnlockKind::Farming
                            | UnlockKind::Astrology
                    )
                {
                    cached_candidates = None;
                }
                // If an extra skill proves too costly on the paid timeline,
                // keep the last campaign without that optional training.
                if let Some(added) = improved.unlocks.last()
                    && !added.exempt()
                    && added.unlock.prereq_levels.iter().any(|(sid, &level)| {
                        level
                            > current
                                .profile
                                .skill_level(sid)
                                .max(current.matrix.target_levels.get(sid).copied().unwrap_or(1))
                                .max(
                                    current
                                        .overlay
                                        .extra_skill_targets
                                        .get(sid)
                                        .copied()
                                        .unwrap_or(1),
                                )
                    })
                {
                    before_training.push(current);
                }
                current = improved;
            }
            None => break,
        }
    }

    // Build Fewer-Switches / AFK-friendly comparison strategy from the winning campaign state.
    let fewer_switches = build_fewer_switches_variant(&current);

    Ok(BeamResult {
        fastest: current,
        before_training,
        fewer_switches,
        evaluated_candidates,
        time_limited,
    })
}

fn build_fewer_switches_variant(fastest: &CampaignState) -> Option<CampaignState> {
    // Re-solve with higher active-hour regularization and prune tiny micro-allocations (< 0.25h)
    // to yield a lower-switch, AFK-friendly alternative within 10% of the fastest time.
    let mut alt_overlay = fastest.overlay.clone();
    alt_overlay.active_hour_penalty = 0.03;

    // Filter out tiny <0.25h non-essential active columns when building a smoother variant.
    let active_counts = fastest
        .lp
        .column_allocations
        .iter()
        .filter(|&&(idx, h)| {
            matches!(fastest.matrix.columns[idx].kind, ActivityKind::Active) && h > 0.01
        })
        .count();
    if active_counts <= 3 {
        return None;
    }

    let mut alt_lp = solve_macro_lp(&fastest.matrix, &alt_overlay, true).ok()?;
    let dropped = merge_short_active_columns(&fastest.matrix, &mut alt_lp);
    if dropped == 0 {
        return None;
    }
    alt_lp.total_hours = alt_lp.total_hours.max(
        alt_lp.active_hours / fastest.matrix.active_schedule_efficiency.max(0.05)
            + fastest.overlay.fixed_setup_hours,
    );

    if alt_lp.total_hours <= fastest.lp.total_hours * super::super::SWITCH_TIME_FACTOR {
        Some(CampaignState {
            setup_budget: Default::default(),
            access: fastest.access.clone(),
            training: fastest.training.clone(),
            profile: fastest.profile.clone(),
            matrix: fastest.matrix.clone(),
            overlay: alt_overlay,
            lp: alt_lp,
            unlocks: fastest.unlocks.clone(),
            applied_ids: fastest.applied_ids.clone(),
        })
    } else {
        None
    }
}

/// Legal short-column merge (F6 / R10-F11): fold tiny `<0.20h` active columns into a surviving
/// same-skill column with `epoch_idx <= col.epoch_idx`, `min_level_required <= col.min_level_required`,
/// compatible outputs, and full preservation of all primary and incidental cross-skill XP sums.
/// Prevents mutual cross-merging between two `<0.20h` columns via deterministic target ordering
/// plus `merged_away` / `absorbed_targets` tracking.
pub(crate) fn merge_short_active_columns(
    matrix: &ActivityMatrix,
    alt_lp: &mut LpSolution,
) -> usize {
    let active_cols: Vec<(usize, f64)> = alt_lp
        .column_allocations
        .iter()
        .copied()
        .filter(|&(idx, _)| matches!(matrix.columns[idx].kind, ActivityKind::Active))
        .collect();

    let mut merged: BTreeMap<usize, f64> = BTreeMap::new();
    let mut merged_away: BTreeSet<usize> = BTreeSet::new();
    let mut absorbed_targets: BTreeSet<usize> = BTreeSet::new();
    let mut dropped = 0usize;
    for &(idx, h) in &alt_lp.column_allocations {
        let col = &matrix.columns[idx];
        if matches!(col.kind, ActivityKind::Active)
            && h < 0.20
            && !absorbed_targets.contains(&idx)
            && col.inputs_per_unit.is_empty()
            && let Some(sid) = &col.primary_skill_id
            && let Some((target_idx, _)) = active_cols
                .iter()
                .copied()
                .filter(|&(tidx, th)| {
                    if tidx == idx || merged_away.contains(&tidx) {
                        return false;
                    }
                    // Prevent mutual cross-merging of two <0.20h columns: only target a column
                    // that is >=0.20h, or strictly higher in deterministic order
                    // (longer duration, or lower column index on exact tie).
                    if th < 0.20 && (th < h || (th == h && tidx > idx)) {
                        return false;
                    }
                    let target = &matrix.columns[tidx];
                    target.primary_skill_id.as_deref() == Some(sid.as_str())
                        && target.inputs_per_unit.is_empty()
                        && target.epoch_idx <= col.epoch_idx
                        && target.min_level_required <= col.min_level_required
                        && col.xp_per_unit.iter().all(|(xp_sid, &r)| {
                            r <= 0.0 || target.xp_per_unit.get(xp_sid).copied().unwrap_or(0.0) > 0.0
                        })
                        && col.outputs_per_unit.iter().all(|(iid, &r)| {
                            r <= 0.0
                                || alt_lp.consumed_items.get(iid).copied().unwrap_or(0.0) <= 1e-3
                                || target.outputs_per_unit.get(iid).copied().unwrap_or(0.0)
                                    >= r * 0.9
                        })
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        {
            let target = &matrix.columns[target_idx];
            let target_primary_xp = target.xp_per_unit.get(sid).copied().unwrap_or(0.0);
            if target_primary_xp > 0.0 {
                let mut ratio = 1.0_f64;
                for (xp_sid, &col_xp) in &col.xp_per_unit {
                    if col_xp > 0.0 {
                        let tgt_xp = target.xp_per_unit.get(xp_sid).copied().unwrap_or(0.0);
                        if tgt_xp > 0.0 {
                            ratio = ratio.max(col_xp / tgt_xp);
                        }
                    }
                }
                if ratio.is_finite() {
                    *merged.entry(target_idx).or_default() += h * ratio;
                    merged_away.insert(idx);
                    absorbed_targets.insert(target_idx);
                    dropped += 1;
                    continue;
                }
            }
        }
        *merged.entry(idx).or_default() += h;
    }
    if dropped == 0 {
        return 0;
    }
    alt_lp.column_allocations = merged.into_iter().collect();
    alt_lp.active_hours = alt_lp
        .column_allocations
        .iter()
        .filter(|&&(idx, _)| matches!(matrix.columns[idx].kind, ActivityKind::Active))
        .map(|&(_, h)| h)
        .sum();
    alt_lp.total_xp_by_skill.clear();
    for &(idx, h) in &alt_lp.column_allocations {
        for (sid, &rate) in &matrix.columns[idx].xp_per_unit {
            if rate > 0.0 {
                *alt_lp.total_xp_by_skill.entry(sid.clone()).or_default() += rate * h;
            }
        }
    }
    dropped
}

/// Causally order active allocations using topological dependency sorting:
/// producers (including Herblore potion supply) before consumers, cross-skill
/// level unlock gates before dependent skills, and lower epochs before higher epochs.
#[cfg(test)]
pub fn order_active_allocations(matrix: &ActivityMatrix, sol: &LpSolution) -> Vec<(usize, f64)> {
    order_active_allocations_inner(None, matrix, sol)
}

/// Catalog-aware causal ordering of active allocations that inspects live cross-skill
/// level unlock gates on skills, recipes, courses, constellations, and combat targets.
pub(crate) fn order_active_allocations_with_catalog(
    catalog: &GameCatalog,
    matrix: &ActivityMatrix,
    sol: &LpSolution,
) -> Vec<(usize, f64)> {
    order_active_allocations_inner(Some(catalog), matrix, sol)
}

fn collect_column_cross_skill_prereqs(
    catalog: Option<&GameCatalog>,
    col: &super::matrix::ActivityColumn,
) -> BTreeMap<String, u32> {
    let mut prereqs: BTreeMap<String, u32> = BTreeMap::new();
    let own_sid = col.primary_skill_id.as_deref().unwrap_or("");
    let mut record = |reqs: &[Requirement]| {
        for r in reqs {
            if let RequirementKind::Level { skill_id, level } = &r.kind
                && skill_id != own_sid
            {
                let e = prereqs.entry(skill_id.clone()).or_default();
                *e = (*e).max(*level);
            }
        }
    };

    if let Some(cat) = catalog {
        if let Some(sk) = cat.skills.get(own_sid) {
            record(&sk.requirements);
        }
        match &col.action {
            super::matrix::ColumnAction::Skill { target, .. } => {
                use crate::skills::SkillActionTarget;
                if let Some(sk) = cat.skills.get(target.skill_id()) {
                    record(&sk.requirements);
                }
                match target {
                    SkillActionTarget::Woodcutting { recipe_id } => {
                        if let Some(r) = cat.woodcutting_recipes.get(recipe_id) {
                            record(&cat.effective_woodcutting_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Mining { recipe_id } => {
                        if let Some(r) = cat.mining_recipes.get(recipe_id) {
                            record(&cat.effective_mining_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Fishing { recipe_id, .. } => {
                        if let Some(r) = cat.fishing_recipes.get(recipe_id) {
                            record(&cat.effective_fishing_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Artisan { recipe_id, .. } => {
                        if let Some(r) = cat.artisan_recipes.get(recipe_id) {
                            record(&cat.effective_artisan_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Cooking { recipe_id } => {
                        if let Some(r) = cat.cooking_recipes.get(recipe_id) {
                            record(&cat.effective_cooking_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Herblore { recipe_id } => {
                        if let Some(r) = cat.herblore_recipes.get(recipe_id) {
                            record(&cat.effective_herblore_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Firemaking { recipe_id } => {
                        if let Some(r) = cat.firemaking_recipes.get(recipe_id) {
                            record(&cat.effective_firemaking_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Hunting { animal_id } => {
                        if let Some(a) = cat.hunting_animals.get(animal_id) {
                            record(&cat.effective_hunting_animal_requirements(a));
                        }
                    }
                    SkillActionTarget::Agility { course_id, .. } => {
                        if let Some(c) = cat.agility_courses.get(course_id) {
                            record(&cat.effective_agility_course_requirements(c));
                        }
                    }
                    SkillActionTarget::Thieving { recipe_id } => {
                        if let Some(r) = cat.thieving_recipes.get(recipe_id) {
                            record(&cat.effective_thieving_recipe_requirements(r));
                        }
                    }
                    SkillActionTarget::Astrology { constellation_id } => {
                        if let Some(c) = cat.astrology_constellations.get(constellation_id) {
                            record(&cat.effective_astrology_constellation_requirements(c));
                        }
                    }
                }
            }
            super::matrix::ColumnAction::Combat { target, .. } => {
                use crate::combat::CombatTarget;
                match target {
                    CombatTarget::Enemy(eid) => {
                        if let Some(en) = cat.enemies.get(eid) {
                            record(&cat.effective_enemy_requirements(en));
                        }
                    }
                    CombatTarget::EnemyInArea { enemy_id, area_id } => {
                        if let Some(en) = cat.enemies.get(enemy_id) {
                            record(&cat.effective_enemy_requirements(en));
                        }
                        if let Some(area) = cat.combat_areas.get(area_id) {
                            record(&cat.effective_combat_area_requirements(area));
                        }
                    }
                    CombatTarget::Dungeon(did) => {
                        if let Some(d) = cat.dungeons.get(did) {
                            record(&cat.effective_dungeon_requirements(d));
                        }
                    }
                    CombatTarget::SlayerMaster(mid) => {
                        if let Some(m) = cat.slayer_masters.get(mid) {
                            record(&cat.effective_slayer_master_requirements(m));
                        }
                    }
                }
            }
            _ => {}
        }
    } else {
        // Built-in fallback for Melvor Base skill-level unlock gates when called without a catalog.
        match own_sid {
            "MelvorBase:Thieving" => {
                prereqs.insert("MelvorBase:Cooking".into(), 10);
            }
            "MelvorBase:Agility" => {
                prereqs.insert("MelvorBase:Cooking".into(), 15);
            }
            "MelvorBase:Astrology" => {
                prereqs.insert("MelvorBase:Woodcutting".into(), 8);
                prereqs.insert("MelvorBase:Farming".into(), 5);
            }
            _ => {}
        }
    }

    prereqs
}

fn order_active_allocations_inner(
    catalog: Option<&GameCatalog>,
    matrix: &ActivityMatrix,
    sol: &LpSolution,
) -> Vec<(usize, f64)> {
    let items: Vec<(usize, f64)> = sol
        .column_allocations
        .iter()
        .copied()
        .filter(|&(idx, h)| matches!(matrix.columns[idx].kind, ActivityKind::Active) && h > 1e-4)
        .collect();
    if items.len() <= 1 {
        return items;
    }

    // Track items produced and consumed among active allocations so supply producers
    // (including Herblore potion brewing!) are ordered before their downstream consumers.
    let mut active_produced: BTreeSet<String> = BTreeSet::new();
    let mut active_consumed: BTreeSet<String> = BTreeSet::new();
    for &(idx, _) in &items {
        let col = &matrix.columns[idx];
        for (iid, &r) in &col.outputs_per_unit {
            if r > 0.0 {
                active_produced.insert(iid.clone());
            }
        }
        for (iid, &r) in &col.inputs_per_unit {
            if r > 0.0 {
                active_consumed.insert(iid.clone());
            }
        }
    }

    // Causal 5-tier macro priority key (used as Kahn tie-breaker and cycle-breaker):
    // Tier 0: Pure gatherers (Mining, Woodcutting, Fishing, Astrology, Agility — no active inputs).
    // Tier 1: Core supply producers & refiners (Cooking food, Smithing bars, Crafting traps,
    //         Fletching ammo, Runecrafting runes, Herblore potions consumed by other steps).
    // Tier 2: Thieving & Hunting (consume food/traps from Tier 1, produce hides/seeds/bones).
    // Tier 3: Combat & Slayer (consume food/ammo/runes/potions/bones from Tiers 1-2).
    // Tier 4: Pure end-consumers (Firemaking, Beastcrafting/Herblore when not feeding consumers).
    let tier_of = |idx: usize| -> (u8, u8) {
        let col = &matrix.columns[idx];
        let sid = col.primary_skill_id.as_deref().unwrap_or("");
        let is_combat = matches!(col.action, super::matrix::ColumnAction::Combat { .. })
            || matches!(
                sid,
                "MelvorBase:Attack"
                    | "MelvorBase:Strength"
                    | "MelvorBase:Defence"
                    | "MelvorBase:Hitpoints"
                    | "MelvorBase:Ranged"
                    | "MelvorBase:Magic"
                    | "MelvorBase:Prayer"
                    | "MelvorBase:Slayer"
            );
        if is_combat {
            let sub = if sid == "MelvorBase:Prayer" { 1 } else { 0 };
            return (3, sub);
        }
        if sid == "MelvorBase:Thieving" || sid == "MelvorBase:Hunting" {
            return (2, if sid == "MelvorBase:Thieving" { 0 } else { 1 });
        }
        let consumes_active = col
            .inputs_per_unit
            .keys()
            .any(|k| active_produced.contains(k));
        let produces_consumed = col.outputs_per_unit.iter().any(|(k, &r)| {
            r > 0.0
                && (active_consumed.contains(k)
                    || sol.consumed_items.get(k).copied().unwrap_or(0.0) > 1.0)
        });
        if !consumes_active {
            (0, if produces_consumed { 0 } else { 1 })
        } else if produces_consumed {
            (1, 0)
        } else {
            (4, 1)
        }
    };

    let n = items.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut edge_set: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut in_deg: Vec<usize> = vec![0; n];
    let mut add_edge = |u: usize, v: usize| {
        if u != v && edge_set.insert((u, v)) {
            adj[u].push(v);
            in_deg[v] += 1;
        }
    };

    // 1. Same-skill epoch / level progression edges.
    for a in 0..n {
        let ca = &matrix.columns[items[a].0];
        let Some(sa) = ca.primary_skill_id.as_deref() else {
            continue;
        };
        for (b, item_b) in items.iter().enumerate().take(n) {
            if a == b {
                continue;
            }
            let cb = &matrix.columns[item_b.0];
            if cb.primary_skill_id.as_deref() == Some(sa)
                && (ca.epoch_idx, ca.min_level_required) < (cb.epoch_idx, cb.min_level_required)
            {
                add_edge(a, b);
            }
        }
    }

    // 2. Item producer -> consumer causal supply edges (e.g., Herblore potions -> Combat/Skilling,
    //    Fishing -> Cooking -> Thieving/Combat, Mining -> Smithing -> Fletching).
    for v in 0..n {
        let cv = &matrix.columns[items[v].0];
        for (iid, &in_rate) in &cv.inputs_per_unit {
            if in_rate <= 0.0 {
                continue;
            }
            for (u, item_u) in items.iter().enumerate().take(n) {
                if u == v {
                    continue;
                }
                let cu = &matrix.columns[item_u.0];
                if cu.outputs_per_unit.get(iid).copied().unwrap_or(0.0) > 0.0
                    && (cu.primary_skill_id != cv.primary_skill_id || cu.epoch_idx <= cv.epoch_idx)
                {
                    add_edge(u, v);
                }
            }
        }
    }

    // 3. Cross-skill level unlock gate edges (e.g., Cooking Lv 15 -> Agility,
    //    Woodcutting Lv 8 -> Astrology, Cooking Lv 10 -> Thieving).
    for v in 0..n {
        let cv = &matrix.columns[items[v].0];
        let prereqs = collect_column_cross_skill_prereqs(catalog, cv);
        for (req_sid, req_lvl) in prereqs {
            if matrix.starting_levels.get(&req_sid).copied().unwrap_or(0) >= req_lvl {
                continue;
            }
            let mut matched_below_gate = false;
            for (u, item_u) in items.iter().enumerate().take(n) {
                let cu = &matrix.columns[item_u.0];
                if cu.primary_skill_id.as_deref() == Some(req_sid.as_str())
                    && cu.min_level_required < req_lvl
                {
                    add_edge(u, v);
                    matched_below_gate = true;
                }
            }
            if !matched_below_gate {
                for (u, item_u) in items.iter().enumerate().take(n) {
                    let cu = &matrix.columns[item_u.0];
                    if cu.primary_skill_id.as_deref() == Some(req_sid.as_str()) {
                        add_edge(u, v);
                    }
                }
            }
        }
    }

    // Priority key for deterministic Kahn scheduling and cycle-breaking.
    let key_of = |i: usize| {
        let col = &matrix.columns[items[i].0];
        let (g, s) = tier_of(items[i].0);
        (
            g,
            col.epoch_idx,
            col.min_level_required,
            s,
            col.primary_skill_id.as_deref().unwrap_or(""),
            col.id.as_str(),
            i,
        )
    };

    let mut ready = BinaryHeap::new();
    for (i, &deg) in in_deg.iter().enumerate().take(n) {
        if deg == 0 {
            ready.push(Reverse((key_of(i), i)));
        }
    }
    let mut visited = vec![false; n];
    let mut ordered = Vec::with_capacity(n);
    while ordered.len() < n {
        let next = if let Some(Reverse((_, u))) = ready.pop() {
            if visited[u] {
                continue;
            }
            u
        } else {
            // Break any mutual dependency cycle deterministically by lowest macro priority key.
            let Some(u) = (0..n).filter(|&i| !visited[i]).min_by_key(|&i| key_of(i)) else {
                break;
            };
            u
        };
        visited[next] = true;
        ordered.push(items[next]);
        for &w in &adj[next] {
            if !visited[w] {
                in_deg[w] = in_deg[w].saturating_sub(1);
                if in_deg[w] == 0 {
                    ready.push(Reverse((key_of(w), w)));
                }
            }
        }
    }

    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::guide::matrix::{ActivityColumn, ColumnAction};
    use crate::skills::SkillActionTarget;
    use mi2_data::Skill;

    #[test]
    fn setup_budget_prices_shared_inputs_extension_and_paid_replay() {
        use super::super::{GuidePhase, access::SetupBudget, unlocks::UnlockEffect};
        let mut candidate = AcceptedUnlock {
            required: false,
            setup_hours: 0.,
            net_hours: 2.,
            saved_hours: 2.,
            unlock: CampaignUnlock {
                id: "axe".into(),
                label: "Owned axe".into(),
                kind: UnlockKind::Gear,
                effect: UnlockEffect::GearEquip {
                    skill_id: "wc".into(),
                    item_id: "axe".into(),
                    slot_id: "hand".into(),
                    is_toolbelt: false,
                    is_food: false,
                },
                affected_skills: Default::default(),
                prereq_levels: Default::default(),
                item_costs: Default::default(),
                currency_costs: Default::default(),
                extra_passive_slots: Default::default(),
                extra_passive_bucket_slots: Default::default(),
                enables_columns: Default::default(),
                direct_setup_hours: 0.,
                unblocks_deficit: false,
            },
        };
        let zero = SetupBudget::default();
        let gear = candidate.paid_milestone(0., zero).unwrap();
        assert!(gear.budget_exempt);
        assert!(candidate.paid_milestone(0.1, zero).is_none());
        candidate.unlock.item_costs.insert("bar".into(), 5.);
        candidate.unlock.currency_costs.insert("gold".into(), 10.);
        candidate.unlock.prereq_levels.insert("wc".into(), 3);
        candidate.unlock.direct_setup_hours = 0.01;
        let matrix = ActivityMatrix {
            target_levels: BTreeMap::from([("wc".into(), 2)]),
            starting_bank: BTreeMap::from([("bar".into(), 4.)]),
            use_bank_stock: true,
            ..Default::default()
        };
        let lp = LpSolution {
            item_shadow_hours: BTreeMap::from([("bar".into(), 0.2)]),
            currency_shadow_hours: BTreeMap::from([("gold".into(), 0.01)]),
            skill_xp_shadow_hours: BTreeMap::from([("wc".into(), 0.001)]),
            ..Default::default()
        };
        let mut overlay = LpOverlay::default();
        let quote = candidate.unlock.setup_estimate(&matrix, &lp, &overlay);
        assert!(
            (quote
                - (0.31
                    + (crate::skills::standard_xp_for_level(3)
                        - crate::skills::standard_xp_for_level(2))
                        * 0.001))
                .abs()
                < 1e-9
        );
        overlay.extra_skill_targets.insert("wc".into(), 3);
        overlay.extra_item_costs.insert("bar".into(), 1.);
        assert!((candidate.unlock.setup_estimate(&matrix, &lp, &overlay) - 0.51).abs() < 1e-9);
        let budget = SetupBudget {
            count: 2,
            hours: 0.25,
        };
        candidate.setup_hours = quote;
        assert!(candidate.paid_milestone(0.01, budget).is_none());
        candidate.setup_hours = 0.01;
        assert!(candidate.paid_milestone(0.26, budget).is_none());
        let paid = candidate.paid_milestone(0.2, budget).unwrap();
        assert_eq!(paid.setup_hours, 0.2);
        let remaining = budget.after(&[GuidePhase {
            kind: "Unlock".into(),
            unlocks_gained: vec![gear, paid],
            ..Default::default()
        }]);
        assert_eq!(remaining.count, 1);
        assert!(candidate.paid_milestone(0.05, remaining).is_some());
        assert!(candidate.paid_milestone(0.051, remaining).is_none());
        candidate.unlock.kind = UnlockKind::MasteryGuild;
        assert!(candidate.paid_milestone(1.8, budget).is_none());
        candidate.required = true;
        assert!(candidate.paid_milestone(1.8, zero).unwrap().budget_exempt);
    }

    #[test]
    fn order_active_allocations_respects_cross_skill_gates_and_herblore_supply() {
        let mut matrix = ActivityMatrix::default();
        matrix
            .starting_levels
            .insert("MelvorBase:Cooking".into(), 1);
        matrix
            .starting_levels
            .insert("MelvorBase:Woodcutting".into(), 1);
        matrix
            .starting_levels
            .insert("MelvorBase:Agility".into(), 1);
        matrix
            .starting_levels
            .insert("MelvorBase:Astrology".into(), 1);
        matrix
            .starting_levels
            .insert("MelvorBase:Herblore".into(), 1);
        matrix.starting_levels.insert("MelvorBase:Attack".into(), 1);

        // 0: Agility (requires Cooking Lv 15, consumes no items)
        matrix.columns.push(ActivityColumn {
            id: "agil".into(),
            label: "Agility".into(),
            primary_skill_id: Some("MelvorBase:Agility".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            ..Default::default()
        });
        // 1: Astrology (requires Woodcutting Lv 8, alphabetically before Woodcutting!)
        matrix.columns.push(ActivityColumn {
            id: "astro".into(),
            label: "Astrology".into(),
            primary_skill_id: Some("MelvorBase:Astrology".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            ..Default::default()
        });
        // 2: Woodcutting (produces logs)
        matrix.columns.push(ActivityColumn {
            id: "wc".into(),
            label: "Woodcutting".into(),
            primary_skill_id: Some("MelvorBase:Woodcutting".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            outputs_per_unit: BTreeMap::from([("MelvorBase:NormalLogs".into(), 100.0)]),
            ..Default::default()
        });
        // 3: Fishing (produces raw fish)
        matrix.columns.push(ActivityColumn {
            id: "fish".into(),
            label: "Fishing".into(),
            primary_skill_id: Some("MelvorBase:Fishing".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            outputs_per_unit: BTreeMap::from([("MelvorBase:RawShrimp".into(), 100.0)]),
            ..Default::default()
        });
        // 4: Cooking (consumes raw fish, unlocks Agility Lv 15)
        matrix.columns.push(ActivityColumn {
            id: "cook".into(),
            label: "Cooking".into(),
            primary_skill_id: Some("MelvorBase:Cooking".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            inputs_per_unit: BTreeMap::from([("MelvorBase:RawShrimp".into(), 80.0)]),
            outputs_per_unit: BTreeMap::from([("MelvorBase:Shrimp".into(), 80.0)]),
            ..Default::default()
        });
        // 5: Herblore (brews MeleePotion consumed by Combat)
        matrix.columns.push(ActivityColumn {
            id: "herb".into(),
            label: "Herblore".into(),
            primary_skill_id: Some("MelvorBase:Herblore".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            inputs_per_unit: BTreeMap::from([("MelvorBase:NormalLogs".into(), 10.0)]),
            outputs_per_unit: BTreeMap::from([("MelvorBase:MeleePotion".into(), 50.0)]),
            ..Default::default()
        });
        // 6: Combat (consumes Shrimp and MeleePotion)
        matrix.columns.push(ActivityColumn {
            id: "combat".into(),
            label: "Attack".into(),
            primary_skill_id: Some("MelvorBase:Attack".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            inputs_per_unit: BTreeMap::from([
                ("MelvorBase:Shrimp".into(), 20.0),
                ("MelvorBase:MeleePotion".into(), 10.0),
            ]),
            ..Default::default()
        });

        let mut sol = LpSolution::default();
        for idx in 0..matrix.columns.len() {
            sol.column_allocations.push((idx, 2.0));
        }
        sol.consumed_items
            .insert("MelvorBase:RawShrimp".into(), 160.0);
        sol.consumed_items.insert("MelvorBase:Shrimp".into(), 40.0);
        sol.consumed_items
            .insert("MelvorBase:MeleePotion".into(), 20.0);
        sol.consumed_items
            .insert("MelvorBase:NormalLogs".into(), 20.0);

        let ordered = order_active_allocations(&matrix, &sol);
        let pos = |id: &str| {
            ordered
                .iter()
                .position(|&(idx, _)| matrix.columns[idx].id == id)
                .expect("column present")
        };

        assert!(pos("fish") < pos("cook"), "Fishing must precede Cooking");
        assert!(
            pos("cook") < pos("agil"),
            "Cooking (gate) must precede Agility"
        );
        assert!(
            pos("wc") < pos("astro"),
            "Woodcutting (gate) must precede Astrology"
        );
        assert!(
            pos("wc") < pos("herb"),
            "Herblore ingredient producer must precede Herblore"
        );
        assert!(
            pos("herb") < pos("combat"),
            "Herblore potion supply must precede Combat consumer"
        );

        // Catalog-driven custom cross-skill gate (e.g., Smithing Lv 20 unlocks Mining column).
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Mining".into(),
            Skill {
                id: "MelvorBase:Mining".into(),
                display_name: "Mining".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Smithing".into(),
                        level: 20,
                    },
                }],
            },
        );
        let mut custom_matrix = ActivityMatrix::default();
        custom_matrix
            .starting_levels
            .insert("MelvorBase:Smithing".into(), 1);
        custom_matrix.columns.push(ActivityColumn {
            id: "mine".into(),
            label: "Mine".into(),
            primary_skill_id: Some("MelvorBase:Mining".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            action: ColumnAction::Skill {
                target: SkillActionTarget::Mining {
                    recipe_id: "r".into(),
                },
                loadout: Default::default(),
                variant_label: String::new(),
            },
            ..Default::default()
        });
        custom_matrix.columns.push(ActivityColumn {
            id: "smith".into(),
            label: "Smith".into(),
            primary_skill_id: Some("MelvorBase:Smithing".into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            ..Default::default()
        });
        let custom_sol = LpSolution {
            column_allocations: vec![(0, 1.0), (1, 1.0)],
            ..Default::default()
        };
        let ordered_cat =
            order_active_allocations_with_catalog(&catalog, &custom_matrix, &custom_sol);
        assert_eq!(custom_matrix.columns[ordered_cat[0].0].id, "smith");
        assert_eq!(custom_matrix.columns[ordered_cat[1].0].id, "mine");
    }

    #[test]
    fn c3_beam_splice_preserves_new_detour_epochs_and_blocks_retroactive_inflation() {
        use super::super::unlocks::UnlockEffect;

        let mut u = CampaignUnlock {
            id: "test:HerbloreUnlock".into(),
            label: "Test Herblore Unlock".into(),
            kind: UnlockKind::Shop,
            effect: UnlockEffect::ShopPurchase {
                purchase_id: "sp:Test".into(),
                target_count: 1,
                chain_steps: Vec::new(),
                shortcut_id: None,
            },
            affected_skills: BTreeSet::from(["MelvorBase:Mining".into()]),
            prereq_levels: BTreeMap::from([("MelvorBase:Herblore".into(), 50)]),
            item_costs: BTreeMap::new(),
            currency_costs: BTreeMap::new(),
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            direct_setup_hours: 0.0,
            unblocks_deficit: false,
        };
        let new_detour = BTreeSet::from(["MelvorBase:Herblore".into()]);
        let base_skills =
            BTreeSet::from(["MelvorBase:Herblore".into(), "MelvorBase:Mining".into()]);
        let base_max_end = BTreeMap::from([
            ("MelvorBase:Herblore".into(), 1u32),
            ("MelvorBase:Mining".into(), 99u32),
        ]);
        let mk_col = |sid: &str, min_lvl: u32| ActivityColumn {
            primary_skill_id: Some(sid.into()),
            min_level_required: min_lvl,
            ..Default::default()
        };

        assert!(beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 1),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &base_max_end,
        ));
        assert!(beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 30),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &base_max_end,
        ));

        u.affected_skills.insert("MelvorBase:Herblore".into());
        let partial_max_end = BTreeMap::from([("MelvorBase:Herblore".into(), 20u32)]);
        assert!(!beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 10),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &partial_max_end,
        ));
        assert!(beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 20),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &partial_max_end,
        ));
        assert!(beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 35),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &partial_max_end,
        ));

        // Degenerate Epoch-0 (1..1 -> covered_end == 2): affected skill keeps lvl 1 unbuffed.
        let deg_covered_end = BTreeMap::from([("MelvorBase:Herblore".into(), 2u32)]);
        assert!(!beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 1),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &deg_covered_end,
        ));
        assert!(beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 2),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &deg_covered_end,
        ));
        assert!(beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 30),
            &u,
            None,
            true,
            &new_detour,
            &base_skills,
            &deg_covered_end,
        ));

        // Global unlock (affected_skills empty) respects retroactive-inflation guard.
        let mut global_u = u.clone();
        global_u.affected_skills.clear();
        assert!(!beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 1),
            &global_u,
            None,
            true,
            &new_detour,
            &base_skills,
            &deg_covered_end,
        ));
        assert!(!beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 1),
            &global_u,
            None,
            true,
            &new_detour,
            &base_skills,
            &partial_max_end,
        ));
        assert!(!beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 10),
            &global_u,
            None,
            true,
            &new_detour,
            &base_skills,
            &partial_max_end,
        ));
        assert!(beam_should_replace_column(
            &mk_col("MelvorBase:Herblore", 20),
            &global_u,
            None,
            true,
            &new_detour,
            &base_skills,
            &partial_max_end,
        ));

        // splice_beam_columns remaps kept base columns onto re-compacted rebuilt.skill_epochs.
        let mk_epoch =
            |idx: usize, start_level: u32, end_level: u32| super::super::matrix::EpochSpec {
                skill_id: "MelvorBase:Herblore".into(),
                idx,
                start_level,
                end_level,
                start_xp: 0.0,
                end_xp: 0.0,
                delta_xp: 0.0,
            };
        let mk_ep_col = |id: &str, min_lvl: u32, epoch_idx: usize| ActivityColumn {
            id: id.into(),
            primary_skill_id: Some("MelvorBase:Herblore".into()),
            min_level_required: min_lvl,
            epoch_idx,
            ..Default::default()
        };
        let mut base_mat = ActivityMatrix::default();
        base_mat.skill_epochs.insert(
            "MelvorBase:Herblore".into(),
            vec![mk_epoch(0, 1, 10), mk_epoch(1, 10, 20)],
        );
        base_mat.columns = vec![mk_ep_col("base_1", 1, 0), mk_ep_col("base_10", 10, 1)];
        let mut rebuilt_mat = ActivityMatrix::default();
        rebuilt_mat.skill_epochs.insert(
            "MelvorBase:Herblore".into(),
            vec![mk_epoch(0, 1, 25), mk_epoch(1, 25, 50)],
        );
        rebuilt_mat.columns = vec![mk_ep_col("rebuilt_1", 1, 0), mk_ep_col("rebuilt_25", 25, 1)];
        splice_beam_columns(&base_mat, &mut rebuilt_mat, &u, None, true, &new_detour);
        let mapped: Vec<(&str, usize)> = rebuilt_mat
            .columns
            .iter()
            .map(|c| (c.id.as_str(), c.epoch_idx))
            .collect();
        assert_eq!(
            mapped,
            vec![("base_1", 0), ("base_10", 0), ("rebuilt_25", 1)]
        );
    }

    #[test]
    fn w5_beam_rejects_mastery_guild_bank_debit_when_reintroducing_deficit() {
        use mi2_data::acquisition::AcquisitionIndex;
        use mi2_data::{
            ChanceItemQty, CookingRecipe, CostBundle, Currency, CurrencyQty, GameCatalog, Item,
            ItemCapabilities, ItemQty, MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask,
            Skill, WoodcuttingRecipe,
        };
        use serde_json::json;

        const GOLD: &str = "MelvorBase:GoldPieces";
        const COOKING: &str = "MelvorBase:Cooking";
        const WOODCUTTING: &str = "MelvorBase:Woodcutting";

        let mut catalog = GameCatalog::default();
        for (id, name) in [(COOKING, "Cooking"), (WOODCUTTING, "Woodcutting")] {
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
        for id in ["test:Log", "test:RawFood", "test:CookedFood"] {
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
        catalog.woodcutting_recipes.insert(
            "test:Tree".into(),
            WoodcuttingRecipe {
                id: "test:Tree".into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 3_000.0,
                product: ItemQty {
                    item_id: "test:Log".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.cooking_recipes.insert(
            "test:Cook".into(),
            CookingRecipe {
                id: "test:Cook".into(),
                display_name: "Cook".into(),
                icon: String::new(),
                category: Some("MelvorBase:BasicRecipes".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                difficulty: 0.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:RawFood".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:CookedFood".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.mastery_guild_categories.insert(
            "test:Cat".into(),
            MasteryGuildCategory {
                id: "test:Cat".into(),
                display_name: "Cat".into(),
                icon: String::new(),
                base_points: 100,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.mastery_guild_tasks.insert(
            "test:CookTask".into(),
            MasteryGuildTask {
                id: "test:CookTask".into(),
                skill_id: Some(COOKING.into()),
                category: "test:Cat".into(),
                custom_description: Some("Cook 10".into()),
                goal: Some(json!({
                    "Type": "MelvorBase:CookRecipe",
                    "Data": {
                        "Component": {"Entity": COOKING, "Component": "Action"},
                        "Recipe": "test:Cook",
                        "MaxProgress": 10,
                        "UseOutputQuantity": true
                    }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.mastery_guild_ranks.insert(
            "test:CookRank".into(),
            MasteryGuildRank {
                id: "test:CookRank".into(),
                display_name: "Cook Rank".into(),
                skill_id: Some(COOKING.into()),
                point_percent_required: 1.0,
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(WOODCUTTING, 1);
        profile.set_skill_level(COOKING, 1);
        profile.owned_pool.set_bank_quantity("test:RawFood", 10);

        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let token = SimJobToken::new();
        let mut base_matrix = super::super::matrix::build_activity_matrix(
            &runner,
            &profile,
            &BTreeMap::from([(WOODCUTTING.into(), 5)]),
            &BTreeSet::new(),
            true,
            true,
            false,
            &token,
        )
        .expect("matrix builds");
        base_matrix
            .target_levels
            .insert("test:Impossible".into(), 5);
        base_matrix.skill_epochs.insert(
            "test:Impossible".into(),
            vec![super::super::matrix::EpochSpec {
                skill_id: "test:Impossible".into(),
                idx: 0,
                start_level: 1,
                end_level: 5,
                start_xp: 0.0,
                end_xp: 500.0,
                delta_xp: 500.0,
            }],
        );
        let base_lp = solve_macro_lp(&base_matrix, &LpOverlay::default(), true).expect("lp solves");
        assert!(
            base_lp.had_deficit,
            "precondition: base LP must have deficit"
        );

        let beam = run_campaign_beam(
            &runner,
            &profile,
            base_matrix,
            base_lp,
            &BTreeSet::new(),
            true,
            true,
            2,
            1.0,
            true,
            Instant::now(),
            &token,
            &mut |_| {},
        )
        .expect("beam succeeds");
        assert!(
            beam.fastest.unlocks.is_empty(),
            "Beam must reject unlocks that keep had_deficit == true without reducing deficit count"
        );
    }
}
