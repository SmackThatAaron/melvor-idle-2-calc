//! Multi-pass Rayon-parallel campaign beam search & causal phase ordering.
//!
//! Takes the baseline `ActivityMatrix` + `LpSolution`, discovers & shadow-price-screens
//! unlocks across all 8 progression families (Shop, Mastery Guild, Astrology, Gear/Sets/
//! Synergy tools, Quests, Farming Plots, Ranching Lands/Enclosures, Combat Kits),
//! evaluates compounding unlock bundles via incremental LP re-solves, and emits both:
//! - Fastest total wall-clock campaign
//! - Fewer-Switches / AFK-friendly comparison campaign

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use mi2_data::profile::PlayerProfile;

use super::lp::{LpOverlay, LpSolution, solve_macro_lp};
use super::matrix::{ActivityKind, ActivityMatrix, build_activity_matrix_for_skills};
use super::unlocks::{CampaignUnlock, UnlockKind, discover_campaign_unlocks, screen_unlocks};
use super::{GuideProgressEvent, UnlockMilestone};
use crate::runner::{SimError, SimJobToken, SimRunner};

#[derive(Clone)]
pub struct AcceptedUnlock {
    pub unlock: CampaignUnlock,
    pub setup_hours: f64,
    pub saved_hours: f64,
    pub net_hours: f64,
}

impl AcceptedUnlock {
    pub fn to_milestone(&self) -> UnlockMilestone {
        UnlockMilestone {
            id: self.unlock.id.clone(),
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
    pub profile: PlayerProfile,
    pub matrix: ActivityMatrix,
    pub overlay: LpOverlay,
    pub lp: LpSolution,
    pub unlocks: Vec<AcceptedUnlock>,
    pub applied_ids: BTreeSet<String>,
}

pub struct BeamResult {
    pub fastest: CampaignState,
    pub fewer_switches: Option<CampaignState>,
    pub evaluated_candidates: usize,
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
        let rebuild_instants = matches!(u.kind, UnlockKind::Shop | UnlockKind::Quest);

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
        // Keep quest reward gains if this was a Quest unlock.
        if matches!(u.kind, UnlockKind::Quest)
            && let super::unlocks::UnlockEffect::Quest { ref quest_id, .. } = u.effect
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
                    *rebuilt
                        .starting_currencies
                        .entry(cur.currency_id.clone())
                        .or_default() += cur.quantity as f64;
                }
            }
        }
        // Prevent retroactive Epoch-0 ROI inflation and cross-unlock un-splicing (F7),
        // AND merge preserved columns from `base.matrix` when `only_skills` was scoped!
        let scope_splice = only_skills.is_some()
            || !u.prereq_levels.is_empty()
            || (!u.unblocks_deficit && !u.affected_skills.is_empty());
        if scope_splice {
            let base_skills_with_cols: BTreeSet<String> = base
                .matrix
                .columns
                .iter()
                .filter_map(|c| c.primary_skill_id.clone())
                .collect();
            let mut spliced = Vec::with_capacity(base.matrix.columns.len() + rebuilt.columns.len());
            let should_replace = |col: &super::matrix::ActivityColumn| -> bool {
                let Some(sid) = &col.primary_skill_id else {
                    return only_skills.is_none() || rebuild_instants;
                };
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
                u.unblocks_deficit
                    || u.affected_skills.is_empty()
                    || u.affected_skills.contains(sid)
            };
            for col in &base.matrix.columns {
                if !should_replace(col) {
                    spliced.push(col.clone());
                }
            }
            for col in rebuilt.columns {
                if should_replace(&col) {
                    spliced.push(col);
                }
            }
            rebuilt.columns = spliced;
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

    let setup_hours = u.direct_setup_hours
        + u.item_costs
            .iter()
            .map(|(k, &q)| q * base.lp.item_shadow_hours.get(k).copied().unwrap_or(0.0))
            .sum::<f64>()
        + u.currency_costs
            .iter()
            .map(|(k, &q)| q * base.lp.currency_shadow_hours.get(k).copied().unwrap_or(0.0))
            .sum::<f64>();
    let saved_hours = (net_saved + setup_hours).max(0.0);

    let mut unlocks = base.unlocks.clone();
    unlocks.push(AcceptedUnlock {
        unlock: u.clone(),
        setup_hours,
        saved_hours,
        net_hours: net_saved,
    });
    let mut applied_ids = base.applied_ids.clone();
    applied_ids.insert(u.id.clone());

    Some(CampaignState {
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
        profile: profile.clone(),
        matrix: base_matrix,
        overlay: LpOverlay::default(),
        lp: base_lp,
        unlocks: vec![],
        applied_ids: BTreeSet::new(),
    };
    let mut evaluated_candidates = 0usize;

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
            );
            cached_candidates = Some(fresh.clone());
            fresh
        };
        if max_upgrades == 0 {
            candidates.retain(|u| u.unblocks_deficit || u.direct_setup_hours <= 0.0);
        }
        if setup_hours_budget.is_finite() {
            let spent = current.overlay.fixed_setup_hours;
            candidates.retain(|u| {
                u.unblocks_deficit || spent + u.direct_setup_hours <= setup_hours_budget + 1e-6
            });
        }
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
            candidates,
            shortlist_cap,
            token,
        );
        if screened.is_empty() {
            break;
        }

        // Evaluate candidates sequentially while keeping full Rayon parallelism INSIDE
        // `build_activity_matrix_for_skills` — prevents N× simultaneous `microlp` tableaux and
        // `ActivityMatrix` clones from spiking RAM on 25-skill full-account crunches!
        let mut best: Option<CampaignState> = None;
        for (idx, s) in screened.iter().enumerate() {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let elapsed = started.elapsed().as_secs_f64();
            if elapsed > hard_cap_secs
                || (elapsed > time_cap_secs && !current.lp.had_deficit && best.is_some())
            {
                break;
            }
            on_progress(GuideProgressEvent {
                stage: "Optimizing shop, masteries, astrology, gear & quests".into(),
                stage_index: 2,
                stage_total: 4,
                fraction: frac + 0.02 + 0.03 * ((idx as f64) / (screened.len().max(1) as f64)),
                detail: format!(
                    "Pass {}/{} — evaluating {}/{}: {}",
                    round + 1,
                    max_rounds,
                    idx + 1,
                    screened.len(),
                    s.unlock.label
                ),
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
            evaluated_candidates += 1;
            if let Some(cand_state) = evaluate_unlock_step(
                runner,
                &current,
                &s.unlock,
                excluded,
                allow_sell_surplus,
                use_bank_stock,
                token,
            ) {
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
                current = improved;
            }
            None => break,
        }
    }

    // Build Fewer-Switches / AFK-friendly comparison strategy from the winning campaign state.
    let fewer_switches = build_fewer_switches_variant(&current);

    Ok(BeamResult {
        fastest: current,
        fewer_switches,
        evaluated_candidates,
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
    // Legal merge only (F6): only fold a tiny <0.20h column into another column of the
    // SAME skill whose `epoch_idx <= col.epoch_idx` AND `min_level_required <= col.min_level_required`,
    // and only if the dropped column produces no consumed item missing from the target!
    let active_cols: Vec<(usize, f64)> = alt_lp
        .column_allocations
        .iter()
        .copied()
        .filter(|&(idx, _)| matches!(fastest.matrix.columns[idx].kind, ActivityKind::Active))
        .collect();

    let mut merged: BTreeMap<usize, f64> = BTreeMap::new();
    let mut dropped = 0usize;
    for &(idx, h) in &alt_lp.column_allocations {
        let col = &fastest.matrix.columns[idx];
        if matches!(col.kind, ActivityKind::Active)
            && h < 0.20
            && col.inputs_per_unit.is_empty()
            && let Some(sid) = &col.primary_skill_id
            && let Some((target_idx, _)) = active_cols
                .iter()
                .copied()
                .filter(|&(tidx, _)| {
                    if tidx == idx {
                        return false;
                    }
                    let target = &fastest.matrix.columns[tidx];
                    target.primary_skill_id.as_deref() == Some(sid.as_str())
                        && target.inputs_per_unit.is_empty()
                        && target.epoch_idx <= col.epoch_idx
                        && target.min_level_required <= col.min_level_required
                        && col.outputs_per_unit.iter().all(|(iid, &r)| {
                            r <= 0.0
                                || alt_lp.consumed_items.get(iid).copied().unwrap_or(0.0) <= 1e-3
                                || target.outputs_per_unit.get(iid).copied().unwrap_or(0.0)
                                    >= r * 0.9
                        })
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
        {
            let col_xp = col.xp_per_unit.get(sid).copied().unwrap_or(0.0);
            let target_xp = fastest.matrix.columns[target_idx]
                .xp_per_unit
                .get(sid)
                .copied()
                .unwrap_or(0.0);
            if target_xp > 0.0 {
                let ratio = (col_xp / target_xp).max(1.0);
                *merged.entry(target_idx).or_default() += h * ratio;
                dropped += 1;
                continue;
            }
        }
        *merged.entry(idx).or_default() += h;
    }
    if dropped == 0 {
        return None;
    }
    alt_lp.column_allocations = merged.into_iter().collect();
    alt_lp.active_hours = alt_lp
        .column_allocations
        .iter()
        .filter(|&&(idx, _)| matches!(fastest.matrix.columns[idx].kind, ActivityKind::Active))
        .map(|&(_, h)| h)
        .sum();
    alt_lp.total_hours = alt_lp.total_hours.max(
        alt_lp.active_hours / fastest.matrix.active_schedule_efficiency.max(0.05)
            + fastest.overlay.fixed_setup_hours,
    );

    if alt_lp.total_hours <= fastest.lp.total_hours * 1.12 {
        Some(CampaignState {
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

/// Causally order active allocations using topological dependency sorting:
/// producers (gathering/mining/woodcutting/fishing/thieving) before consumers
/// (smithing/runecrafting/cooking/fletching/herblore/crafting/combat),
/// and lower epochs before higher epochs.
pub fn order_active_allocations(matrix: &ActivityMatrix, sol: &LpSolution) -> Vec<(usize, f64)> {
    let mut items: Vec<(usize, f64)> = sol
        .column_allocations
        .iter()
        .copied()
        .filter(|&(idx, h)| matches!(matrix.columns[idx].kind, ActivityKind::Active) && h > 1e-4)
        .collect();

    // Compute which items are produced by active columns so producers come before consumers.
    let mut active_produced: BTreeSet<String> = BTreeSet::new();
    for &(idx, _) in &items {
        for (iid, &r) in &matrix.columns[idx].outputs_per_unit {
            if r > 0.0 {
                active_produced.insert(iid.clone());
            }
        }
    }

    // Causal 5-tier macro ordering:
    // Tier 0: Pure gatherers (Mining, Woodcutting, Fishing, Astrology, Agility — no active inputs).
    // Tier 1: Core supply producers & refiners (Cooking food, Smithing bars, Crafting traps,
    //         Fletching ammo, Runecrafting runes) that feed downstream steps.
    // Tier 2: Thieving & Hunting (consume food/traps from Tier 1, produce hides/seeds/bones).
    // Tier 3: Combat & Slayer (consume food/ammo/runes/bones from Tiers 1-2, loot drops/bones).
    // Tier 4: Pure end-consumers (Firemaking, Beastcrafting, Herblore, remaining Artisan XP).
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
            // Put non-Prayer melee/ranged/magic/slayer before dedicated Prayer if both exist,
            // so bone drops and combat levels build up naturally.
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
        let produces_consumed = col
            .outputs_per_unit
            .keys()
            .any(|k| sol.consumed_items.get(k).copied().unwrap_or(0.0) > 1.0);
        if !consumes_active {
            (0, if produces_consumed { 0 } else { 1 })
        } else if produces_consumed
            && !matches!(sid, "MelvorBase:Beastcrafting" | "MelvorBase:Herblore")
        {
            (1, 0)
        } else {
            (4, if produces_consumed { 0 } else { 1 })
        }
    };

    items.sort_by(|&(a, _), &(b, _)| {
        let ca = &matrix.columns[a];
        let cb = &matrix.columns[b];
        let (ga, sa) = tier_of(a);
        let (gb, sb) = tier_of(b);
        ga.cmp(&gb)
            .then_with(|| ca.epoch_idx.cmp(&cb.epoch_idx))
            .then_with(|| ca.min_level_required.cmp(&cb.min_level_required))
            .then_with(|| sa.cmp(&sb))
            .then_with(|| ca.primary_skill_id.cmp(&cb.primary_skill_id))
            .then_with(|| ca.id.cmp(&cb.id))
    });

    items
}
