//! Finite `Deplete`-mode consumable projection for Mastery Rush previews.
//!
//! When a non-Hunting activity uses one or more finite `Deplete` consumables
//! (e.g., a Smithing skip-step potion with 100 charges in stock, or two
//! consumables with staggered stocks of 1 and 100), extrapolating the 1-hour
//! probe's mixed rate indefinitely can project impossible task completions,
//! conceal post-depletion deaths, or apply charged preservation/XP/speed rates
//! across the unbuffed tail.
//!
//! This module models ordered depletion segments across successive exhaustion
//! boundaries, removing ONLY the exhausted consumable(s) at each boundary and
//! ending with the unbuffed tail (`hours = f64::INFINITY`). Safety, goal
//! progress, supply inputs (with exact peak-needed reserves), XP rates,
//! Astrology knowledge, Agility technique XP, and per-item charge debits are
//! all integrated across those segments.

use super::*;
use mi2_data::profile::DepletionMode;

/// Distinguishes "this activity has no finite-consumable projection" from
/// "the projection exists, but the requested horizon/goal is unreachable or unsafe".
#[derive(Debug, Clone)]
pub(super) enum Query<T> {
    NoProjection,
    Unreachable,
    Value(T),
}

#[derive(Debug, Clone)]
pub(super) struct Segment {
    /// Duration of this segment in hours (`f64::INFINITY` for the final unbuffed tail).
    pub(super) hours: f64,
    /// `true` iff this segment had 0 deaths, no lethal one-shot warning, and passed
    /// analytical safety checks (e.g., Thieving / Agility one-shot safety).
    pub(super) is_safe: bool,
    /// Per-item charge burn rates (charges/hr) during this segment (empty on unbuffed tail).
    pub(super) burn_per_hour: Vec<(String, f64)>,
    /// Charges reserved for a subsequent transition segment (e.g., an Agility mid-lap
    /// depletion lap), so earlier full-lap segments do not consume the final lap's charges.
    pub(super) reserved_for_later: Vec<(String, f64)>,
    /// `true` ONLY for the initial fully-charged segment built at `step_idx == 0` whose
    /// rates match `ActivityRate`'s top-level `charged_rate`. Never set on transition laps,
    /// subsequent segments, or unbuffed tails (preventing depleted legs from reusing charged rates).
    pub(super) is_initial_charged: bool,
    /// `true` for a 1-study Astrology armed-timer transition segment that only occurs when
    /// the immediately preceding segment actually ran on this same activity (skipped on a
    /// fresh constellation leg whose preceding buff was already spent on an earlier leg).
    pub(super) requires_prev_active: bool,
    pub(super) inputs: supplies::Inputs,
    pub(super) xp_per_hr: f64,
    pub(super) journal_xp_per_hr: f64,
    pub(super) actions_per_hr: f64,
    pub(super) outputs_per_hr: f64,
    pub(super) cooked_per_hr: Option<f64>,
    pub(super) catches_per_hr: f64,
    pub(super) instant_or_skip_per_hr: f64,
    pub(super) woodcutting_damage_per_hr: f64,
    pub(super) preservation_per_hr: f64,
    pub(super) preserved_per_hr: BTreeMap<String, f64>,
    pub(super) items_per_hr: BTreeMap<String, f64>,
    pub(super) sacrificed_per_hr: Vec<(String, f64)>,
    pub(super) astrology_knowledge_per_hr: f64,
    pub(super) astrology_events_per_hr: BTreeMap<String, f64>,
    pub(super) agility_technique_xp_per_hr: HashMap<String, f64>,
    pub(super) payouts: payout::Payouts,
}

impl Segment {
    /// Builds a 1-study Astrology armed-timer transition segment taking `armed_h` hours (the
    /// pre-depletion study interval already armed by `TickTimer.Tick()` before the previous study
    /// depleted its buff), while awarding 1 study's worth of `self`'s post-depletion XP,
    /// knowledge, events, inputs, and action-triggered charge burns.
    fn scaled_for_armed_study(&self, armed_h: f64, force_same_interval: bool) -> Option<Self> {
        if self.actions_per_hr <= 1e-9 || armed_h <= 1e-12 || !armed_h.is_finite() {
            return None;
        }
        let next_study_h = 1.0 / self.actions_per_hr;
        if !force_same_interval && (armed_h - next_study_h).abs() <= 1e-9 {
            return None;
        }
        let scale = next_study_h / armed_h;
        let mut s = self.clone();
        s.hours = armed_h;
        s.is_initial_charged = false;
        s.requires_prev_active = true;
        s.reserved_for_later.clear();
        for (id, burn) in &mut s.burn_per_hour {
            if id != RARE_BONUS_KEY {
                *burn *= scale;
            }
        }
        for rate in s.inputs.per_hour.values_mut() {
            *rate *= scale;
        }
        s.xp_per_hr *= scale;
        s.journal_xp_per_hr *= scale;
        s.actions_per_hr *= scale;
        s.outputs_per_hr *= scale;
        if let Some(c) = s.cooked_per_hr.as_mut() {
            *c *= scale;
        }
        s.catches_per_hr *= scale;
        s.instant_or_skip_per_hr *= scale;
        s.woodcutting_damage_per_hr *= scale;
        s.preservation_per_hr *= scale;
        for v in s.preserved_per_hr.values_mut() {
            *v *= scale;
        }
        for v in s.items_per_hr.values_mut() {
            *v *= scale;
        }
        for (_, v) in &mut s.sacrificed_per_hr {
            *v *= scale;
        }
        s.astrology_knowledge_per_hr *= scale;
        for v in s.astrology_events_per_hr.values_mut() {
            *v *= scale;
        }
        for v in s.agility_technique_xp_per_hr.values_mut() {
            *v *= scale;
        }
        s.payouts.scale_rates(scale);
        Some(s)
    }

    fn with_overgrowth(
        &self,
        catalog: &GameCatalog,
        goal: &serde_json::Value,
        base: f64,
        rem_prog: f64,
        seg_duration: f64,
    ) -> f64 {
        if self.payouts.overgrowth.is_none() {
            return base;
        }
        let tmp = ActivityRate {
            payouts: self.payouts.clone(),
            ..ActivityRate::default()
        };
        overgrowth::rate(catalog, &tmp, goal, base, rem_prog, seg_duration)
    }

    fn goal_rate(
        &self,
        catalog: &GameCatalog,
        target_id: &str,
        goal: &serde_json::Value,
        fallback_rate: f64,
        rem_prog: f64,
        seg_duration: f64,
    ) -> f64 {
        let use_output_qty = goal_bool(goal, "UseOutputQuantity");
        let item_filter = goal_str(goal, "Item");
        match goal_type(goal) {
            "MelvorBase:WoodcuttingCutTree"
            | "MelvorBase:MiningMineRock"
            | "MelvorBase:FiremakingBurnRecipe"
            | "MelvorBase:ThievingPickpocketTargetType"
            | "MelvorBase:FarmingHarvestRecipe" => self.actions_per_hr,
            "MelvorBase:CookRecipe" if !use_output_qty => {
                self.cooked_per_hr.unwrap_or(self.actions_per_hr)
            }
            "MelvorBase:ArtisanCreateRecipe" if !use_output_qty => self.actions_per_hr,
            "MelvorBase:ArtisanCreateRecipeGoalCategory"
            | "MelvorBase:CookRecipe"
            | "MelvorBase:ArtisanCreateRecipe"
            | "MelvorBase:HerbloreBrewPotionGroup"
            | "MelvorBase:HerbloreBrewPotionCategory" => {
                self.payouts.output_rate(rem_prog, self.outputs_per_hr)
            }
            "MelvorBase:FishingFishRecipe" => self.catches_per_hr,
            "MelvorBase:ArtisanCompleteStep" => {
                let Some(steps) = catalog
                    .artisan_recipes
                    .get(target_id)
                    .map(|r| r.steps.max(1) as f64)
                else {
                    return fallback_rate;
                };
                if rem_prog > 0.0 {
                    self.actions_per_hr * rem_prog / (rem_prog / steps).ceil()
                } else {
                    self.actions_per_hr * steps
                }
            }
            "MelvorBase:WoodcuttingDamageTree" => self.woodcutting_damage_per_hr,
            "MelvorBase:WoodcuttingInstantCut"
            | "MelvorBase:MiningEarlyBreak"
            | "MelvorBase:ArtisanSkipStep" => self.instant_or_skip_per_hr,
            "MelvorBase:ItemStatistic" => {
                let Some(id) = item_filter else {
                    return 0.0;
                };
                let steady = self.items_per_hr.get(id).copied().unwrap_or(0.0);
                let base = self.payouts.item_rate(id, rem_prog, steady);
                self.with_overgrowth(catalog, goal, base, rem_prog, seg_duration)
            }
            "MelvorBase:ActionGainItemValue" => {
                let currency = goal_str(goal, "Currency");
                let base = self
                    .items_per_hr
                    .iter()
                    .chain(self.sacrificed_per_hr.iter().map(|(id, rate)| (id, rate)))
                    .filter(|(id, _)| item_filter.is_none_or(|i| i == *id))
                    .filter_map(|(id, rate)| {
                        catalog.items.get(id).map(|item| (&item.sells_for, rate))
                    })
                    .filter(|(price, _)| currency.is_none_or(|c| c == price.currency_id))
                    .map(|(price, rate)| price.quantity.max(0) as f64 * rate)
                    .sum();
                self.with_overgrowth(catalog, goal, base, rem_prog, seg_duration)
            }
            "MelvorBase:ArtisanPreserveItem"
            | "MelvorBase:PreserveHerbloreItem"
            | "MelvorBase:PreserveCookingItem" => {
                if let Some(iid) = item_filter {
                    self.preserved_per_hr.get(iid).copied().unwrap_or(0.0)
                } else {
                    self.preservation_per_hr
                }
            }
            "MelvorBase:GainExperience" => self.xp_per_hr,
            "MelvorBase:AgilityCourseStatistic" => self.actions_per_hr,
            "MelvorBase:AstrologyEventStatistic" => goal_str(goal, "Event")
                .and_then(|ev| self.astrology_events_per_hr.get(ev).copied())
                .unwrap_or(0.0),
            _ => fallback_rate,
        }
    }
}

/// Exact multi-consumable Agility projection storing precomputed steady-state subset laps
/// and exact 1-lap simulated transition segments for every partial remaining charge vector
/// `(0, 1..=max_per_lap, u8::MAX=infinite)`, so multi-leg training arriving with any remaining
/// charge combination after earlier legs uses exact obstacle-depletion timing.
#[derive(Debug, Clone)]
pub(super) struct AgilityCourseTable {
    consumable_ids: Vec<String>,
    max_lap_burn: Vec<u64>,
    /// Keyed by active consumable subset bitmask (`1..(1 << n)`): `(full_lap_seg, burn_per_lap_vec)`.
    full_laps_by_mask: BTreeMap<u32, (Segment, Vec<f64>)>,
    /// Keyed by per-consumable state (`0` = absent, `1..=max_bpl` = exact charges, `u8::MAX` = infinite).
    partial_laps: BTreeMap<Vec<u8>, Segment>,
    tail_seg: Segment,
}

type BonusFullLap = (Segment, Vec<f64>, f64, f64);
type ExactLap2 = (Segment, Vec<(String, f64)>, f64);

/// Extracts an exact 1-lap [`SkillTrialOutcome`] for Lap 2 by subtracting Lap 1's cumulative
/// outcome from a continuous 2-lap simulation (`two_res - one_res`), preserving exact armed
/// obstacle timing, partial potion consumption, rewards, and safety semantics across an exact
/// lap-boundary rare-bonus expiry.
fn diff_agility_lap2(two: &SkillTrialOutcome, one: &SkillTrialOutcome) -> SkillTrialOutcome {
    let sub_u64_map = |a: &BTreeMap<String, u64>, b: &BTreeMap<String, u64>| {
        a.iter()
            .filter_map(|(k, &v)| {
                let d = v.saturating_sub(b.get(k).copied().unwrap_or(0));
                (d > 0).then(|| (k.clone(), d))
            })
            .collect::<BTreeMap<String, u64>>()
    };
    let sub_f64_map = |a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>| {
        a.iter()
            .filter_map(|(k, &v)| {
                let d = (v - b.get(k).copied().unwrap_or(0.0)).max(0.0);
                (d > 1e-12).then(|| (k.clone(), d))
            })
            .collect::<BTreeMap<String, f64>>()
    };
    let mut out = two.clone();
    out.elapsed_ticks = two.elapsed_ticks.saturating_sub(one.elapsed_ticks);
    out.elapsed_hours = (out.elapsed_ticks as f64) / 216_000.0;
    out.actions_completed = two.actions_completed.saturating_sub(one.actions_completed);
    out.sub_actions_performed = two
        .sub_actions_performed
        .saturating_sub(one.sub_actions_performed);
    out.deaths = two.deaths.saturating_sub(one.deaths);
    out.failures = two.failures.saturating_sub(one.failures);
    out.preservation_procs = two
        .preservation_procs
        .saturating_sub(one.preservation_procs);
    out.doubling_procs = two.doubling_procs.saturating_sub(one.doubling_procs);
    out.total_damage_taken = two
        .total_damage_taken
        .saturating_sub(one.total_damage_taken);
    out.items_produced = sub_u64_map(&two.items_produced, &one.items_produced);
    out.byproducts_produced = sub_u64_map(&two.byproducts_produced, &one.byproducts_produced);
    out.ingredients_consumed = sub_u64_map(&two.ingredients_consumed, &one.ingredients_consumed);
    out.consumables_consumed = sub_u64_map(&two.consumables_consumed, &one.consumables_consumed);
    out.preserved_items = sub_u64_map(&two.preserved_items, &one.preserved_items);
    out.currency_spent = sub_u64_map(&two.currency_spent, &one.currency_spent);
    out.currency_gained = sub_u64_map(&two.currency_gained, &one.currency_gained);
    out.xp_gained = sub_f64_map(&two.xp_gained, &one.xp_gained);
    out.agility_technique_xp_gained = sub_f64_map(
        &two.agility_technique_xp_gained,
        &one.agility_technique_xp_gained,
    );
    out.preserved_cost_peaks = two
        .preserved_cost_peaks
        .iter()
        .filter_map(|(k, &p)| {
            let spent1 = one
                .ingredients_consumed
                .get(k)
                .or_else(|| one.currency_spent.get(k))
                .copied()
                .unwrap_or(0);
            let rem = p.saturating_sub(spent1);
            (rem > 0).then(|| (k.clone(), rem))
        })
        .collect();
    out.preserved_consumable_peaks = two
        .preserved_consumable_peaks
        .iter()
        .filter_map(|(k, &p)| {
            let spent1 = one.consumables_consumed.get(k).copied().unwrap_or(0);
            let rem = p.saturating_sub(spent1);
            (rem > 0).then(|| (k.clone(), rem))
        })
        .collect();
    out
}

type AstrologyReplayKey = (u64, u64, Vec<(String, u64)>);

/// On-demand replay context for Astrology multi-constellation training: switching constellations
/// invokes DLL `StartStudying()`, which arms a fresh countdown from the surviving post-`spent`
/// potion/Aurora/AstrologyAurora state rather than inheriting an earlier constellation's armed timer.
#[derive(Debug, Clone)]
pub(super) struct AstrologyReplay {
    sa: SkillActionTarget,
    skill_id: String,
    target_id: String,
    base_profile: PlayerProfile,
    base_loadout: SkillLoadout,
    sim_cfg: SkillSimConfig,
    seed: u64,
    hazardous: bool,
    required_access: Vec<crate::chain::access::RequiredAccessConsumable>,
    /// Memoizes rebuilt projections by exact post-`spent` `(rem_astro_charges, rem_rare_ticks, rem_cons)`
    /// so multi-constellation searches never re-simulate identical remaining-stock states.
    cache:
        std::sync::Arc<std::sync::Mutex<HashMap<AstrologyReplayKey, std::sync::Arc<Vec<Segment>>>>>,
    #[cfg(test)]
    cache_hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

const STOCHASTIC_PARTIAL_LAP_SAMPLES: usize = 32;

struct AgilityPartialLap {
    outcome: SkillTrialOutcome,
    lap_hours: f64,
    deterministic: bool,
    mean_astro_burned: f64,
    astro_expired: bool,
    rare_expired: bool,
}

#[allow(clippy::too_many_arguments)]
fn simulate_agility_partial_lap(
    catalog: &GameCatalog,
    sa: &SkillActionTarget,
    trans_prof: &PlayerProfile,
    trans_lo: &SkillLoadout,
    tail_prof: &PlayerProfile,
    tail_lo: &SkillLoadout,
    tail_lap_h: Option<f64>,
    tail_one_laps: &mut Option<Vec<f64>>,
    one_lap_cfg: &SkillSimConfig,
    seed: u64,
    astro_on: bool,
    rem_astro: Option<f64>,
    rare_on: bool,
    rem_rare: Option<f64>,
) -> Result<Option<AgilityPartialLap>, ()> {
    let deterministic = match sa {
        SkillActionTarget::Agility { course_id, path_id } => {
            crate::skills::agility::is_path_failure_free(
                catalog, trans_prof, trans_lo, course_id, path_id,
            ) && crate::skills::agility::is_path_failure_free(
                catalog, tail_prof, tail_lo, course_id, path_id,
            )
        }
        _ => true,
    };

    if deterministic || tail_lap_h.is_none() {
        let mut trans_rng = Xoshiro256PlusPlus::seed_from_u64(seed);
        let trans_res = simulate_skill_trial(
            catalog,
            trans_prof,
            trans_lo,
            sa,
            one_lap_cfg,
            &mut trans_rng,
        );
        if trans_res.stop_reason == crate::skills::StopReason::Cancelled {
            return Err(());
        }
        if trans_res.actions_completed != 1 || trans_res.elapsed_hours <= 0.0 {
            return Ok(None);
        }
        let lap_hours = trans_res.elapsed_hours;
        let (mean_astro_burned, astro_expired) = if astro_on
            && trans_prof
                .active_astrology_bonus_event
                .as_ref()
                .is_some_and(|a| a.is_activated && a.charges_left > 0)
        {
            let sc = trans_prof
                .active_astrology_bonus_event
                .as_ref()
                .map_or(0, |a| a.charges_left);
            let ec = trans_res
                .final_active_astrology_bonus_event
                .as_ref()
                .map_or(0, |a| a.charges_left.max(0));
            if ec == 0 {
                (rem_astro.unwrap_or((sc - ec).max(0) as f64), true)
            } else {
                ((sc - ec).max(0) as f64, false)
            }
        } else {
            (0.0, false)
        };
        let rare_expired = rare_on
            && trans_prof
                .active_rare_bonus_events
                .get(sa.skill_id())
                .is_some_and(|a| a.is_activated && a.charges_left > 0)
            && trans_res
                .final_active_rare_bonus_event
                .as_ref()
                .map_or(0, |a| a.charges_left.max(0))
                == 0;
        return Ok(Some(AgilityPartialLap {
            outcome: trans_res,
            lap_hours,
            deterministic: true,
            mean_astro_burned,
            astro_expired,
            rare_expired,
        }));
    }

    // Stochastic course: pair `N` Common-Random-Numbers 1-lap trials against `(tail_prof, tail_lo)`
    // using an unbiased control-variate estimator `tail_lap_h + mean(X_k - Y_k)` so a single
    // unlucky obstacle failure never makes a beneficial finite potion look slower than unbuffed.
    let base_tail_lap_h = tail_lap_h.unwrap();
    let sample_seed = |k: usize| seed.wrapping_add((k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    if tail_one_laps.is_none() {
        let mut ys = Vec::with_capacity(STOCHASTIC_PARTIAL_LAP_SAMPLES);
        for k in 0..STOCHASTIC_PARTIAL_LAP_SAMPLES {
            let mut yrng = Xoshiro256PlusPlus::seed_from_u64(sample_seed(k));
            let yres =
                simulate_skill_trial(catalog, tail_prof, tail_lo, sa, one_lap_cfg, &mut yrng);
            if yres.stop_reason == crate::skills::StopReason::Cancelled {
                return Err(());
            }
            if yres.actions_completed == 1 && yres.elapsed_hours > 0.0 {
                ys.push(yres.elapsed_hours);
            } else {
                ys.push(f64::NAN);
            }
        }
        *tail_one_laps = Some(ys);
    }
    let ys = tail_one_laps.as_ref().unwrap();

    let mut agg: Option<SkillTrialOutcome> = None;
    let mut completed = 0usize;
    let mut paired = 0usize;
    let mut sum_x_h = 0.0_f64;
    let mut sum_delta_h = 0.0_f64;
    let mut total_deaths = 0u64;
    let mut any_lethal = false;
    let mut max_food_reserve = 0u64;
    let mut max_cost_reserve: BTreeMap<String, u64> = BTreeMap::new();
    let mut max_cons_reserve: BTreeMap<String, u64> = BTreeMap::new();
    let mut sum_astro_burned = 0.0_f64;
    let mut astro_expired_count = 0usize;
    let mut rare_expired_count = 0usize;

    let astro_start = if astro_on {
        trans_prof
            .active_astrology_bonus_event
            .as_ref()
            .filter(|a| a.is_activated && a.charges_left > 0)
            .map_or(0, |a| a.charges_left)
    } else {
        0
    };
    let rare_start_active = rare_on
        && trans_prof
            .active_rare_bonus_events
            .get(sa.skill_id())
            .is_some_and(|a| a.is_activated && a.charges_left > 0);

    let add_u64 = |dst: &mut BTreeMap<String, u64>, src: &BTreeMap<String, u64>| {
        for (k, &v) in src {
            if v > 0 {
                let e = dst.entry(k.clone()).or_default();
                *e = e.saturating_add(v);
            }
        }
    };
    let add_f64 = |dst: &mut BTreeMap<String, f64>, src: &BTreeMap<String, f64>| {
        for (k, &v) in src {
            if v > 0.0 {
                *dst.entry(k.clone()).or_default() += v;
            }
        }
    };

    for (k, &y_h) in ys.iter().enumerate() {
        let mut xrng = Xoshiro256PlusPlus::seed_from_u64(sample_seed(k));
        let xres = simulate_skill_trial(catalog, trans_prof, trans_lo, sa, one_lap_cfg, &mut xrng);
        if xres.stop_reason == crate::skills::StopReason::Cancelled {
            return Err(());
        }
        total_deaths = total_deaths.saturating_add(xres.deaths);
        any_lethal |= xres.lethal_oneshot_warning;
        if xres.actions_completed != 1 || xres.elapsed_hours <= 0.0 {
            continue;
        }
        completed += 1;
        sum_x_h += xres.elapsed_hours;
        if y_h.is_finite() {
            sum_delta_h += xres.elapsed_hours - y_h;
            paired += 1;
        }
        max_food_reserve =
            max_food_reserve.max(xres.food_required.saturating_sub(xres.food_consumed));
        for (id, &peak) in &xres.preserved_cost_peaks {
            let spent = xres
                .ingredients_consumed
                .get(id)
                .or_else(|| xres.currency_spent.get(id))
                .copied()
                .unwrap_or(0);
            let e = max_cost_reserve.entry(id.clone()).or_default();
            *e = (*e).max(peak.saturating_sub(spent));
        }
        for (id, &peak) in &xres.preserved_consumable_peaks {
            let spent = xres.consumables_consumed.get(id).copied().unwrap_or(0);
            let e = max_cons_reserve.entry(id.clone()).or_default();
            *e = (*e).max(peak.saturating_sub(spent));
        }
        if astro_start > 0 {
            let ec = xres
                .final_active_astrology_bonus_event
                .as_ref()
                .map_or(0, |a| a.charges_left.max(0));
            if ec == 0 {
                astro_expired_count += 1;
                sum_astro_burned += rem_astro.unwrap_or((astro_start - ec).max(0) as f64);
            } else {
                sum_astro_burned += (astro_start - ec).max(0) as f64;
            }
        }
        if rare_start_active
            && xres
                .final_active_rare_bonus_event
                .as_ref()
                .map_or(0, |a| a.charges_left.max(0))
                == 0
        {
            rare_expired_count += 1;
        }
        if let Some(acc) = agg.as_mut() {
            acc.sub_actions_performed = acc
                .sub_actions_performed
                .saturating_add(xres.sub_actions_performed);
            acc.failures = acc.failures.saturating_add(xres.failures);
            acc.preservation_procs = acc
                .preservation_procs
                .saturating_add(xres.preservation_procs);
            acc.doubling_procs = acc.doubling_procs.saturating_add(xres.doubling_procs);
            acc.total_damage_taken = acc
                .total_damage_taken
                .saturating_add(xres.total_damage_taken);
            acc.food_consumed = acc.food_consumed.saturating_add(xres.food_consumed);
            add_u64(&mut acc.items_produced, &xres.items_produced);
            add_u64(&mut acc.byproducts_produced, &xres.byproducts_produced);
            add_u64(&mut acc.ingredients_consumed, &xres.ingredients_consumed);
            add_u64(&mut acc.consumables_consumed, &xres.consumables_consumed);
            add_u64(&mut acc.preserved_items, &xres.preserved_items);
            add_u64(&mut acc.sacrificed_products, &xres.sacrificed_products);
            add_u64(&mut acc.currency_spent, &xres.currency_spent);
            add_u64(&mut acc.currency_gained, &xres.currency_gained);
            add_f64(&mut acc.xp_gained, &xres.xp_gained);
            add_f64(
                &mut acc.agility_technique_xp_gained,
                &xres.agility_technique_xp_gained,
            );
            add_f64(
                &mut acc.hunting_journal_xp_gained,
                &xres.hunting_journal_xp_gained,
            );
            add_f64(
                &mut acc.astrology_knowledge_gained,
                &xres.astrology_knowledge_gained,
            );
        } else {
            agg = Some(xres);
        }
    }

    let Some(mut acc) = agg else {
        return Ok(None);
    };
    let mean_x_h = sum_x_h / (completed as f64);
    let lap_hours = if paired > 0 {
        (base_tail_lap_h + sum_delta_h / (paired as f64))
            .max(mean_x_h * 0.25)
            .max(1.0 / 216_000.0)
    } else {
        mean_x_h
    };
    acc.actions_completed = completed as u64;
    acc.elapsed_hours = (completed as f64) * lap_hours;
    acc.elapsed_ticks = (acc.elapsed_hours * 216_000.0).round().max(1.0) as u64;
    acc.deaths = total_deaths;
    acc.lethal_oneshot_warning = any_lethal;
    acc.food_required = acc.food_consumed.saturating_add(max_food_reserve);
    acc.preserved_cost_peaks = max_cost_reserve
        .into_iter()
        .map(|(id, res)| {
            let spent = acc
                .ingredients_consumed
                .get(&id)
                .or_else(|| acc.currency_spent.get(&id))
                .copied()
                .unwrap_or(0);
            (id, spent.saturating_add(res))
        })
        .collect();
    acc.preserved_consumable_peaks = max_cons_reserve
        .into_iter()
        .map(|(id, res)| {
            let spent = acc.consumables_consumed.get(&id).copied().unwrap_or(0);
            (id, spent.saturating_add(res))
        })
        .collect();

    let mean_astro_burned = sum_astro_burned / (completed as f64);
    let astro_expired = astro_start > 0
        && (rem_astro.is_some_and(|ra| mean_astro_burned >= ra - 1e-6)
            || astro_expired_count * 2 >= completed);
    let rare_expired = rare_start_active
        && (rem_rare.is_some_and(|rr| lap_hours * 60.0 >= rr - 1e-9)
            || rare_expired_count * 2 >= completed);

    Ok(Some(AgilityPartialLap {
        outcome: acc,
        lap_hours,
        deterministic: false,
        mean_astro_burned,
        astro_expired,
        rare_expired,
    }))
}

/// On-demand exact replay context for multi-leg Agility courses when a rare or astrology bonus
/// event survives an earlier leg with reduced remaining ticks/charges alongside remaining finite
/// consumables, recomputing exact full-bonus laps + 1-lap transition against the live remainder.
#[derive(Debug, Clone)]
pub(super) struct AgilityBonusReplay {
    sa: SkillActionTarget,
    skill_id: String,
    target_id: String,
    base_profile: PlayerProfile,
    base_loadout: SkillLoadout,
    tail_profile: PlayerProfile,
    tail_loadout: SkillLoadout,
    tail_lap_h: Option<f64>,
    sim_cfg: SkillSimConfig,
    steady_cfg: SkillSimConfig,
    seed: u64,
    hazardous: bool,
    required_access: Vec<crate::chain::access::RequiredAccessConsumable>,
    consumable_ids: Vec<String>,
    /// Keyed by `(bonus_bits, cons_mask)` where `bonus_bits`: bit 0 = astro, bit 1 = rare.
    /// Stores `(full_lap_seg, cons_bpl_vec, astro_bpl, rare_bpl)`.
    bonus_full_laps: BTreeMap<(u8, u32), BonusFullLap>,
    /// Precomputed analytical safety per consumable subset mask (`0..(1 << n)`).
    safe_by_mask: BTreeMap<u32, bool>,
}

fn append_agility_table_segments(
    ag: &AgilityCourseTable,
    mut rem: Vec<f64>,
    out: &mut Vec<Segment>,
) {
    let n = ag.consumable_ids.len();
    for _ in 0..=n {
        let mut mask = 0u32;
        for (i, &r) in rem.iter().enumerate() {
            if r > 1e-6 {
                mask |= 1u32 << i;
            }
        }
        if mask == 0 {
            break;
        }
        let Some((full_tpl, bpl_vec)) = ag.full_laps_by_mask.get(&mask) else {
            break;
        };
        let mut min_full_laps = u64::MAX;
        for i in 0..n {
            if (mask & (1u32 << i)) != 0 && bpl_vec[i] > 1e-9 {
                let fl = ((rem[i] - 1e-6) / bpl_vec[i]).floor().max(0.0) as u64;
                min_full_laps = min_full_laps.min(fl);
            }
        }
        if min_full_laps == u64::MAX {
            let mut inf_seg = full_tpl.clone();
            inf_seg.hours = f64::INFINITY;
            out.push(inf_seg);
            return;
        }
        let mut rem_after = rem.clone();
        if min_full_laps > 0 {
            for i in 0..n {
                if (mask & (1u32 << i)) != 0 {
                    rem_after[i] = (rem[i] - (min_full_laps as f64) * bpl_vec[i]).max(0.0);
                }
            }
        }
        let mut key: Vec<u8> = Vec::with_capacity(n);
        for (i, &rem_i) in rem_after.iter().enumerate().take(n) {
            if (mask & (1u32 << i)) == 0 || rem_i <= 1e-6 {
                key.push(0);
            } else if rem_i <= (ag.max_lap_burn[i] as f64) + 1e-6 {
                let q = (rem_i.round().max(1.0) as u64).min(ag.max_lap_burn[i]);
                key.push(q as u8);
            } else {
                key.push(u8::MAX);
            }
        }
        if min_full_laps > 0 && full_tpl.actions_per_hr > 1e-9 {
            let mut full = full_tpl.clone();
            full.hours = (min_full_laps as f64) / full.actions_per_hr;
            full.reserved_for_later.clear();
            for (i, &k) in key.iter().enumerate() {
                if k > 0 && k != u8::MAX {
                    full.reserved_for_later
                        .push((ag.consumable_ids[i].clone(), k as f64));
                }
            }
            out.push(full);
            rem = rem_after;
        }
        if let Some(trans) = ag.partial_laps.get(&key) {
            let trans_h = trans.hours;
            out.push(trans.clone());
            let mut progressed = false;
            for (id, burn) in &trans.burn_per_hour {
                if let Some(idx) = ag.consumable_ids.iter().position(|c| c == id) {
                    let before = rem[idx];
                    rem[idx] = (rem[idx] - burn * trans_h).max(0.0);
                    if rem[idx] <= 1e-6 {
                        rem[idx] = 0.0;
                    }
                    if before - rem[idx] > 1e-9 {
                        progressed = true;
                    }
                }
            }
            for (i, &k) in key.iter().enumerate() {
                if k > 0 && k != u8::MAX && rem[i] > 1e-6 {
                    rem[i] = 0.0;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        } else {
            break;
        }
    }
    out.push(ag.tail_seg.clone());
}

#[derive(Debug, Clone, Default)]
pub(super) struct Projection {
    /// Initial available stock of each tracked finite `Deplete` consumable when the
    /// projection was built. Used by multi-leg training to account for charges already
    /// burned on earlier legs.
    pub(super) initial_stock: BTreeMap<String, f64>,
    /// Ordered depletion segments ending with the unbuffed tail (`hours = f64::INFINITY`).
    pub(super) segments: Vec<Segment>,
    /// Optional exact multi-consumable Agility table for arbitrary remaining-stock lookups.
    pub(super) agility_course_table: Option<Box<AgilityCourseTable>>,
    /// Optional exact Agility bonus-event replay context when a bonus survives an earlier leg.
    pub(super) agility_bonus_replay: Option<Box<AgilityBonusReplay>>,
    /// Optional exact Astrology replay context when switching constellations after prior legs.
    pub(super) astrology_replay: Option<Box<AstrologyReplay>>,
}

impl Projection {
    fn remaining_stock(&self, spent: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
        self.initial_stock
            .iter()
            .map(|(id, &init)| {
                let used = spent.get(id).copied().unwrap_or(0.0);
                (id.clone(), (init - used).max(0.0))
            })
            .collect()
    }

    /// Returns the exact segment slice for the remaining stock after `spent`.
    /// - When an Agility course arrives at a later leg with a surviving bonus event (`rem_astro`
    ///   or `rem_rare` > 0) and non-empty `spent`, dynamically replays exact full-bonus laps and
    ///   1-lap partial transitions using the actual remaining bonus timer ticks and consumable
    ///   stock before appending post-bonus segments from `agility_course_table`.
    /// - For Agility courses with `agility_course_table` and no remaining bonus event, uses the
    ///   exact precomputed multi-consumable subset full-laps and partial-lap transitions.
    /// - Filters out `requires_prev_active` Astrology armed-study segments whose preceding segment
    ///   had zero remaining stock.
    fn effective_segments(
        &self,
        catalog: Option<&GameCatalog>,
        spent: &BTreeMap<String, f64>,
    ) -> std::borrow::Cow<'_, [Segment]> {
        let rem_astro = (self
            .initial_stock
            .get(ASTRO_BONUS_KEY)
            .copied()
            .unwrap_or(0.0)
            - spent.get(ASTRO_BONUS_KEY).copied().unwrap_or(0.0))
        .max(0.0);
        let rem_rare = (self
            .initial_stock
            .get(RARE_BONUS_KEY)
            .copied()
            .unwrap_or(0.0)
            - spent.get(RARE_BONUS_KEY).copied().unwrap_or(0.0))
        .max(0.0);
        let bonus_still_active = rem_astro > 1e-6 || rem_rare > 1e-6;

        if bonus_still_active
            && !spent.is_empty()
            && let (Some(cat), Some(replay)) = (catalog, self.agility_bonus_replay.as_deref())
        {
            let n = replay.consumable_ids.len();
            let mut rem_cons: Vec<f64> = replay
                .consumable_ids
                .iter()
                .map(|id| {
                    let init = self.initial_stock.get(id).copied().unwrap_or(0.0);
                    let used = spent.get(id).copied().unwrap_or(0.0);
                    (init - used).max(0.0)
                })
                .collect();
            let mut cur_astro = rem_astro;
            let mut cur_rare = rem_rare;
            let mut out: Vec<Segment> = Vec::with_capacity(2 * n + 4);
            let mut one_lap_cfg = replay.sim_cfg.clone();
            one_lap_cfg.stop_condition = StopCondition::Actions(1);
            one_lap_cfg.max_duration_hours = 2.0;
            let mut replay_tail_one_laps: Option<Vec<f64>> = None;

            for _ in 0..(n + 3) {
                let astro_on = cur_astro > 1e-6;
                let rare_on = cur_rare > 1e-6;
                if !astro_on && !rare_on {
                    break;
                }
                let bonus_bits = u8::from(astro_on) | (u8::from(rare_on) << 1);
                let mut mask = 0u32;
                let mut active_set = BTreeSet::new();
                let mut strip_set = BTreeSet::new();
                for (i, id) in replay.consumable_ids.iter().enumerate() {
                    if rem_cons[i] > 1e-6 {
                        mask |= 1u32 << i;
                        active_set.insert(id.clone());
                    } else {
                        strip_set.insert(id.clone());
                    }
                }
                let cur_base_lo = strip_ids(&replay.base_loadout, &strip_set);
                let cur_safe = replay.safe_by_mask.get(&mask).copied().unwrap_or(true);

                let cached_or_probed: Option<BonusFullLap> =
                    if let Some(entry) = replay.bonus_full_laps.get(&(bonus_bits, mask)) {
                        Some(entry.clone())
                    } else {
                        let mut p_prof = replay.base_profile.clone();
                        if astro_on {
                            if let Some(ev) = p_prof.active_astrology_bonus_event.as_mut() {
                                ev.charges_left = PROBE_INFINITE_BONUS_CHARGES;
                            }
                        } else {
                            p_prof.active_astrology_bonus_event = None;
                        }
                        if rare_on {
                            if let Some(ev) = p_prof
                                .active_rare_bonus_events
                                .get_mut(replay.sa.skill_id())
                            {
                                ev.charges_left = PROBE_INFINITE_BONUS_CHARGES;
                            }
                        } else {
                            p_prof.active_rare_bonus_events.remove(replay.sa.skill_id());
                            p_prof.rare_bonus_timer_ticks.remove(replay.sa.skill_id());
                        }
                        let probe_lo = make_infinite_for_ids(&cur_base_lo, &active_set);
                        let mut prng = Xoshiro256PlusPlus::seed_from_u64(replay.seed);
                        let pres = simulate_skill_trial(
                            cat,
                            &p_prof,
                            &probe_lo,
                            &replay.sa,
                            &replay.steady_cfg,
                            &mut prng,
                        );
                        if pres.actions_completed > 0 && pres.elapsed_hours > 0.0 {
                            let sh = pres.elapsed_hours;
                            let sa_hr = (pres.actions_completed as f64) / sh;
                            let mut sub_burn = Vec::with_capacity(active_set.len() + 2);
                            let mut bpl_vec = vec![0.0; n];
                            for (i, id) in replay.consumable_ids.iter().enumerate() {
                                if (mask & (1u32 << i)) != 0 {
                                    let s = pres.consumables_consumed.get(id).copied().unwrap_or(0);
                                    if s > 0 {
                                        sub_burn.push((id.clone(), (s as f64) / sh));
                                        bpl_vec[i] = (s as f64) / (pres.actions_completed as f64);
                                    }
                                }
                            }
                            let a_bpl = if astro_on {
                                let sc = p_prof
                                    .active_astrology_bonus_event
                                    .as_ref()
                                    .map_or(0, |a| a.charges_left);
                                let ec = pres
                                    .final_active_astrology_bonus_event
                                    .as_ref()
                                    .map_or(0, |a| a.charges_left.max(0));
                                let b = ((sc - ec).max(0) as f64) / (pres.actions_completed as f64);
                                if b > 1e-9 {
                                    sub_burn.push((
                                        ASTRO_BONUS_KEY.to_string(),
                                        ((sc - ec).max(0) as f64) / sh,
                                    ));
                                }
                                b
                            } else {
                                0.0
                            };
                            let r_bpl = if rare_on && sa_hr > 1e-9 {
                                sub_burn.push((RARE_BONUS_KEY.to_string(), 60.0));
                                60.0 / sa_hr
                            } else {
                                0.0
                            };
                            let seg = build_segment(
                                cat,
                                &p_prof,
                                &cur_base_lo,
                                &probe_lo,
                                &replay.sa,
                                &replay.skill_id,
                                &replay.target_id,
                                &pres,
                                1.0 / sa_hr.max(1e-9),
                                sub_burn,
                                replay.hazardous,
                                &replay.required_access,
                                cur_safe,
                            );
                            Some((seg, bpl_vec, a_bpl, r_bpl))
                        } else {
                            None
                        }
                    };

                let Some((full_tpl, bpl_vec, astro_bpl, rare_bpl)) = cached_or_probed else {
                    break;
                };
                let mut min_full_laps = u64::MAX;
                for i in 0..n {
                    if (mask & (1u32 << i)) != 0 && bpl_vec[i] > 1e-9 && rem_cons[i] >= 1.0 - 1e-6 {
                        let fl = ((rem_cons[i] - 1e-6) / bpl_vec[i]).floor().max(0.0) as u64;
                        min_full_laps = min_full_laps.min(fl);
                    }
                }
                if astro_on && astro_bpl > 1e-9 {
                    let fl = ((cur_astro - 1e-6) / astro_bpl).floor().max(0.0) as u64;
                    min_full_laps = min_full_laps.min(fl);
                }
                if rare_on && rare_bpl > 1e-9 {
                    let fl = ((cur_rare - 1e-6) / rare_bpl).floor().max(0.0) as u64;
                    min_full_laps = min_full_laps.min(fl);
                }
                if min_full_laps == u64::MAX {
                    let mut inf_seg = full_tpl;
                    inf_seg.hours = f64::INFINITY;
                    out.push(inf_seg);
                    return std::borrow::Cow::Owned(out);
                }

                let mut rem_cons_after = rem_cons.clone();
                if min_full_laps > 0 {
                    for i in 0..n {
                        if (mask & (1u32 << i)) != 0 {
                            rem_cons_after[i] =
                                (rem_cons[i] - (min_full_laps as f64) * bpl_vec[i]).max(0.0);
                        }
                    }
                }
                let rem_astro_after = if astro_on {
                    (cur_astro - (min_full_laps as f64) * astro_bpl).max(0.0)
                } else {
                    0.0
                };
                let rem_rare_after = if rare_on {
                    (cur_rare - (min_full_laps as f64) * rare_bpl).max(0.0)
                } else {
                    0.0
                };

                let mut exhausting_rems: Vec<(usize, String, u64)> = Vec::new();
                for (i, id) in replay.consumable_ids.iter().enumerate() {
                    if (mask & (1u32 << i)) != 0
                        && bpl_vec[i] > 1e-9
                        && rem_cons_after[i] > 1e-6
                        && rem_cons_after[i] <= bpl_vec[i] + 1e-6
                    {
                        exhausting_rems.push((
                            i,
                            id.clone(),
                            rem_cons_after[i].round().max(1.0) as u64,
                        ));
                    }
                }
                let astro_exhausting =
                    astro_on && astro_bpl > 1e-9 && rem_astro_after <= astro_bpl + 1e-6;
                let rare_exhausting =
                    rare_on && rare_bpl > 1e-9 && rem_rare_after <= rare_bpl + 1e-6;

                if min_full_laps > 0 && full_tpl.actions_per_hr > 1e-9 {
                    let mut full_seg = full_tpl;
                    full_seg.hours = (min_full_laps as f64) / full_seg.actions_per_hr;
                    full_seg.reserved_for_later.clear();
                    for (_, id, q) in &exhausting_rems {
                        full_seg.reserved_for_later.push((id.clone(), *q as f64));
                    }
                    if astro_exhausting && rem_astro_after > 1e-6 {
                        full_seg
                            .reserved_for_later
                            .push((ASTRO_BONUS_KEY.to_string(), rem_astro_after));
                    }
                    if rare_exhausting && rem_rare_after > 1e-6 {
                        full_seg
                            .reserved_for_later
                            .push((RARE_BONUS_KEY.to_string(), rem_rare_after));
                    }
                    out.push(full_seg);
                    rem_cons = rem_cons_after;
                    cur_astro = rem_astro_after;
                    cur_rare = rem_rare_after;
                }

                // Exact 1-lap transition simulation with live remaining consumable stock & bonus ticks.
                // Always pass actual remaining `cur_astro` and `cur_rare` (NEVER infinite charges)
                // because mid-lap potion depletion can extend the lap past a rare timer that
                // steady-state fully-buffed timing predicted would survive!
                let mut trans_lo = make_infinite_for_ids(&cur_base_lo, &active_set);
                let mut post_ex_mask = mask;
                for (i, id, q) in &exhausting_rems {
                    trans_lo = set_quantity_override_for_id(&trans_lo, id, *q);
                    post_ex_mask &= !(1u32 << *i);
                }
                let mut trans_prof = replay.base_profile.clone();
                if astro_on {
                    if let Some(ev) = trans_prof.active_astrology_bonus_event.as_mut() {
                        ev.charges_left = cur_astro.round().max(1.0) as i64;
                    }
                } else {
                    trans_prof.active_astrology_bonus_event = None;
                }
                let rem_rare_ticks_for_trans = if rare_on {
                    if let Some(ev) = trans_prof
                        .active_rare_bonus_events
                        .get_mut(replay.sa.skill_id())
                    {
                        let rt_ticks = crate::stats::RARE_EVENT_TIMER_TICKS;
                        let rem_ticks = (cur_rare * (rt_ticks as f64)).round().max(1.0) as u64;
                        let charges = rem_ticks.div_ceil(rt_ticks) as i64;
                        let elapsed_t = ((charges as u64) * rt_ticks).saturating_sub(rem_ticks);
                        ev.charges_left = charges;
                        trans_prof
                            .rare_bonus_timer_ticks
                            .insert(replay.sa.skill_id().to_string(), elapsed_t as u32);
                        Some(rem_ticks)
                    } else {
                        None
                    }
                } else {
                    trans_prof
                        .active_rare_bonus_events
                        .remove(replay.sa.skill_id());
                    trans_prof
                        .rare_bonus_timer_ticks
                        .remove(replay.sa.skill_id());
                    None
                };
                let partial = match simulate_agility_partial_lap(
                    cat,
                    &replay.sa,
                    &trans_prof,
                    &trans_lo,
                    &replay.tail_profile,
                    &replay.tail_loadout,
                    replay.tail_lap_h,
                    &mut replay_tail_one_laps,
                    &one_lap_cfg,
                    replay.seed,
                    astro_on,
                    astro_on.then_some(cur_astro),
                    rare_on,
                    rare_on.then_some(cur_rare),
                ) {
                    Ok(Some(p)) => p,
                    Ok(None) | Err(()) => break,
                };
                let tres = partial.outcome;
                let trans_h = partial.lap_hours;
                let mut trans_burn = Vec::with_capacity(active_set.len() + 2);
                for id in &active_set {
                    let s = tres.consumables_consumed.get(id).copied().unwrap_or(0);
                    if s > 0 {
                        trans_burn.push((id.clone(), (s as f64) / tres.elapsed_hours));
                    }
                }
                let astro_expired_here = partial.astro_expired;
                if astro_on {
                    if astro_expired_here {
                        if cur_astro > 0.0 {
                            trans_burn.push((ASTRO_BONUS_KEY.to_string(), cur_astro / trans_h));
                        }
                    } else if partial.mean_astro_burned > 1e-9 {
                        trans_burn.push((
                            ASTRO_BONUS_KEY.to_string(),
                            partial.mean_astro_burned / trans_h,
                        ));
                    }
                }
                let rare_expired_here = partial.rare_expired;
                let mut exact_lap2_seg: Option<ExactLap2> = None;
                if rare_on {
                    if rare_expired_here {
                        if cur_rare > 0.0 {
                            trans_burn.push((RARE_BONUS_KEY.to_string(), cur_rare / trans_h));
                        }
                        // If the rare bonus expired on the EXACT completion tick of Lap 1, DLL
                        // `OnPathCompletion -> StartWithInterval` already armed Lap 2's first
                        // obstacle at its buffed interval before `RareEvents.Tick()` ran. Run a
                        // 2-lap probe with ACTUAL remaining consumable quantities and diff Lap 2
                        // (`two_res - tres`) so partial potion burn and rewards match the DLL.
                        if partial.deterministic
                            && rem_rare_ticks_for_trans == Some(tres.elapsed_ticks)
                        {
                            let mut two_lap_lo = make_infinite_for_ids(&cur_base_lo, &active_set);
                            for (i, id) in replay.consumable_ids.iter().enumerate() {
                                if (mask & (1u32 << i)) != 0 {
                                    let q = rem_cons[i].round().max(1.0) as u64;
                                    two_lap_lo = set_quantity_override_for_id(&two_lap_lo, id, q);
                                }
                            }
                            let mut two_lap_cfg = one_lap_cfg.clone();
                            two_lap_cfg.stop_condition = StopCondition::Actions(2);
                            let mut two_rng = Xoshiro256PlusPlus::seed_from_u64(replay.seed);
                            let two_res = simulate_skill_trial(
                                cat,
                                &trans_prof,
                                &two_lap_lo,
                                &replay.sa,
                                &two_lap_cfg,
                                &mut two_rng,
                            );
                            if two_res.actions_completed == 2
                                && two_res.elapsed_ticks > tres.elapsed_ticks
                            {
                                let lap2_res = diff_agility_lap2(&two_res, &tres);
                                let lap2_h = lap2_res.elapsed_hours;
                                let mut lap2_burn = Vec::with_capacity(active_set.len() + 1);
                                let mut lap2_post_mask = post_ex_mask;
                                for (i, id) in replay.consumable_ids.iter().enumerate() {
                                    if (mask & (1u32 << i)) != 0 {
                                        let s2 = lap2_res
                                            .consumables_consumed
                                            .get(id)
                                            .copied()
                                            .unwrap_or(0);
                                        if s2 > 0 {
                                            lap2_burn.push((id.clone(), (s2 as f64) / lap2_h));
                                        }
                                        let s_tot = two_res
                                            .consumables_consumed
                                            .get(id)
                                            .copied()
                                            .unwrap_or(0);
                                        if rem_cons[i] - (s_tot as f64) <= 1e-6 {
                                            lap2_post_mask &= !(1u32 << i);
                                        }
                                    }
                                }
                                if astro_on && !astro_expired_here {
                                    let ec1 = tres
                                        .final_active_astrology_bonus_event
                                        .as_ref()
                                        .map_or(0, |a| a.charges_left.max(0));
                                    let ec2 = two_res
                                        .final_active_astrology_bonus_event
                                        .as_ref()
                                        .map_or(0, |a| a.charges_left.max(0));
                                    if ec1 > ec2 {
                                        lap2_burn.push((
                                            ASTRO_BONUS_KEY.to_string(),
                                            ((ec1 - ec2) as f64) / lap2_h,
                                        ));
                                    }
                                }
                                let lap2_safe_pre = replay
                                    .safe_by_mask
                                    .get(&post_ex_mask)
                                    .copied()
                                    .unwrap_or(cur_safe);
                                let lap2_safe_post = replay
                                    .safe_by_mask
                                    .get(&lap2_post_mask)
                                    .copied()
                                    .unwrap_or(lap2_safe_pre);
                                let mut lap2_prof = trans_prof.clone();
                                lap2_prof
                                    .active_rare_bonus_events
                                    .remove(replay.sa.skill_id());
                                lap2_prof
                                    .rare_bonus_timer_ticks
                                    .remove(replay.sa.skill_id());
                                let mut lap2_seg = build_segment(
                                    cat,
                                    &lap2_prof,
                                    &cur_base_lo,
                                    &two_lap_lo,
                                    &replay.sa,
                                    &replay.skill_id,
                                    &replay.target_id,
                                    &lap2_res,
                                    lap2_h,
                                    lap2_burn.clone(),
                                    replay.hazardous,
                                    &replay.required_access,
                                    lap2_safe_pre && lap2_safe_post,
                                );
                                lap2_seg.requires_prev_active = true;
                                exact_lap2_seg = Some((lap2_seg, lap2_burn, lap2_h));
                            }
                        }
                    } else {
                        trans_burn.push((RARE_BONUS_KEY.to_string(), 60.0));
                    }
                }
                let post_safe = replay
                    .safe_by_mask
                    .get(&post_ex_mask)
                    .copied()
                    .unwrap_or(cur_safe);
                let trans_seg = build_segment(
                    cat,
                    &trans_prof,
                    &cur_base_lo,
                    &trans_lo,
                    &replay.sa,
                    &replay.skill_id,
                    &replay.target_id,
                    &tres,
                    trans_h,
                    trans_burn.clone(),
                    replay.hazardous,
                    &replay.required_access,
                    cur_safe && post_safe,
                );
                out.push(trans_seg);

                let mut progressed = false;
                for (id, burn) in &trans_burn {
                    if id == ASTRO_BONUS_KEY {
                        let before = cur_astro;
                        cur_astro = if astro_expired_here {
                            0.0
                        } else {
                            (cur_astro - burn * trans_h).max(0.0)
                        };
                        if cur_astro <= 1e-6 {
                            cur_astro = 0.0;
                        }
                        if before - cur_astro > 1e-9 {
                            progressed = true;
                        }
                    } else if id == RARE_BONUS_KEY {
                        let before = cur_rare;
                        cur_rare = if rare_expired_here {
                            0.0
                        } else {
                            (cur_rare - burn * trans_h).max(0.0)
                        };
                        if cur_rare <= 1e-6 {
                            cur_rare = 0.0;
                        }
                        if before - cur_rare > 1e-9 {
                            progressed = true;
                        }
                    } else if let Some(idx) = replay.consumable_ids.iter().position(|c| c == id) {
                        let before = rem_cons[idx];
                        rem_cons[idx] = (rem_cons[idx] - burn * trans_h).max(0.0);
                        if rem_cons[idx] <= 1e-6 {
                            rem_cons[idx] = 0.0;
                        }
                        if before - rem_cons[idx] > 1e-9 {
                            progressed = true;
                        }
                    }
                }
                if let Some((lap2_seg, lap2_burn, lap2_h)) = exact_lap2_seg {
                    out.push(lap2_seg);
                    for (id, burn) in &lap2_burn {
                        if id == ASTRO_BONUS_KEY {
                            cur_astro = (cur_astro - burn * lap2_h).max(0.0);
                            if cur_astro <= 1e-6 {
                                cur_astro = 0.0;
                            }
                        } else if let Some(idx) = replay.consumable_ids.iter().position(|c| c == id)
                        {
                            rem_cons[idx] = (rem_cons[idx] - burn * lap2_h).max(0.0);
                            if rem_cons[idx] <= 1e-6 {
                                rem_cons[idx] = 0.0;
                            }
                        }
                    }
                }
                if !progressed {
                    break;
                }
            }

            if let Some(ag) = self.agility_course_table.as_deref() {
                let table_rem: Vec<f64> = ag
                    .consumable_ids
                    .iter()
                    .map(|id| {
                        replay
                            .consumable_ids
                            .iter()
                            .position(|c| c == id)
                            .map_or(0.0, |i| rem_cons[i])
                    })
                    .collect();
                append_agility_table_segments(ag, table_rem, &mut out);
            } else if let Some(tail) = self.segments.last() {
                out.push(tail.clone());
            }
            return std::borrow::Cow::Owned(out);
        }

        if !bonus_still_active && let Some(ag) = self.agility_course_table.as_deref() {
            let rem: Vec<f64> = ag
                .consumable_ids
                .iter()
                .map(|id| {
                    let init = self.initial_stock.get(id).copied().unwrap_or(0.0);
                    let used = spent.get(id).copied().unwrap_or(0.0);
                    (init - used).max(0.0)
                })
                .collect();
            let mut out: Vec<Segment> = Vec::with_capacity(2 * ag.consumable_ids.len() + 1);
            append_agility_table_segments(ag, rem, &mut out);
            return std::borrow::Cow::Owned(out);
        }

        if !spent.is_empty()
            && let (Some(cat), Some(areplay)) = (catalog, self.astrology_replay.as_deref())
        {
            let mut rem_cons: Vec<(String, u64)> = Vec::new();
            let mut strip_set = BTreeSet::new();
            for (id, &init) in &self.initial_stock {
                if id == ASTRO_BONUS_KEY || id == RARE_BONUS_KEY {
                    continue;
                }
                let rem = (init - spent.get(id).copied().unwrap_or(0.0)).max(0.0);
                if rem > 1e-5 {
                    rem_cons.push((id.clone(), (rem - 1e-6).ceil().max(1.0) as u64));
                } else {
                    strip_set.insert(id.clone());
                }
            }
            if rem_astro <= 1e-6 && rem_rare <= 1e-6 && rem_cons.is_empty() {
                if let Some(tail) = self.segments.last() {
                    return std::borrow::Cow::Owned(vec![tail.clone()]);
                }
            } else {
                let rem_astro_charges = if rem_astro > 1e-6 {
                    rem_astro.round().max(1.0) as u64
                } else {
                    0
                };
                let rt_ticks = crate::stats::RARE_EVENT_TIMER_TICKS;
                let rem_rare_ticks = if rem_rare > 1e-6 {
                    (rem_rare * (rt_ticks as f64)).round().max(1.0) as u64
                } else {
                    0
                };
                let cache_key: AstrologyReplayKey =
                    (rem_astro_charges, rem_rare_ticks, rem_cons.clone());
                if let Ok(guard) = areplay.cache.lock()
                    && let Some(cached) = guard.get(&cache_key)
                {
                    #[cfg(test)]
                    areplay
                        .cache_hits
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return std::borrow::Cow::Owned((**cached).clone());
                }
                let mut rem_prof = areplay.base_profile.clone();
                if rem_astro_charges > 0 {
                    if let Some(ev) = rem_prof.active_astrology_bonus_event.as_mut() {
                        ev.charges_left = rem_astro_charges as i64;
                    }
                } else {
                    rem_prof.active_astrology_bonus_event = None;
                }
                if rem_rare_ticks > 0 {
                    if let Some(ev) = rem_prof
                        .active_rare_bonus_events
                        .get_mut(areplay.sa.skill_id())
                    {
                        let charges = rem_rare_ticks.div_ceil(rt_ticks) as i64;
                        let elapsed_t =
                            ((charges as u64) * rt_ticks).saturating_sub(rem_rare_ticks);
                        ev.charges_left = charges;
                        rem_prof
                            .rare_bonus_timer_ticks
                            .insert(areplay.sa.skill_id().to_string(), elapsed_t as u32);
                    }
                } else {
                    rem_prof
                        .active_rare_bonus_events
                        .remove(areplay.sa.skill_id());
                    rem_prof
                        .rare_bonus_timer_ticks
                        .remove(areplay.sa.skill_id());
                }
                let mut rem_lo = strip_ids(&areplay.base_loadout, &strip_set);
                for (id, q) in &rem_cons {
                    rem_lo = set_quantity_override_for_id(&rem_lo, id, *q);
                }
                let mut rrng = Xoshiro256PlusPlus::seed_from_u64(areplay.seed);
                let init_res = simulate_skill_trial(
                    cat,
                    &rem_prof,
                    &rem_lo,
                    &areplay.sa,
                    &areplay.sim_cfg,
                    &mut rrng,
                );
                if let Some((_, sub_proj)) = build_projection(
                    cat,
                    &rem_prof,
                    &rem_lo,
                    &areplay.sa,
                    &areplay.skill_id,
                    &areplay.target_id,
                    &init_res,
                    &areplay.sim_cfg,
                    areplay.seed,
                    areplay.hazardous,
                    &areplay.required_access,
                    |_, _| true,
                ) {
                    let segs = std::sync::Arc::new(sub_proj.segments);
                    if let Ok(mut guard) = areplay.cache.lock() {
                        guard.insert(cache_key, std::sync::Arc::clone(&segs));
                    }
                    return std::borrow::Cow::Owned((*segs).clone());
                }
            }
        }

        if spent.is_empty() || !self.segments.iter().any(|s| s.requires_prev_active) {
            return std::borrow::Cow::Borrowed(&self.segments);
        }
        let mut sim_stock = self.remaining_stock(spent);
        let mut out = Vec::with_capacity(self.segments.len());
        let mut prev_ran = false;
        for seg in &self.segments {
            if seg.requires_prev_active && !prev_ran {
                continue;
            }
            let avail_h = remaining_segment_hours(seg, &sim_stock);
            if avail_h > 1e-12 || !avail_h.is_finite() {
                if avail_h.is_finite() {
                    deduct_segment_burn(seg, avail_h, &mut sim_stock, None);
                }
                out.push(seg.clone());
                prev_ran = true;
            } else {
                prev_ran = false;
            }
        }
        std::borrow::Cow::Owned(out)
    }
}

fn remaining_segment_hours(seg: &Segment, rem_stock: &BTreeMap<String, f64>) -> f64 {
    if !seg.hours.is_finite() {
        return f64::INFINITY;
    }
    if seg.burn_per_hour.is_empty() {
        return seg.hours.max(0.0);
    }
    let mut cap_h = seg.hours.max(0.0);
    for (id, burn) in &seg.burn_per_hour {
        let reserved = seg
            .reserved_for_later
            .iter()
            .find(|(rid, _)| rid == id)
            .map(|(_, r)| *r)
            .unwrap_or(0.0);
        let stock = (rem_stock.get(id).copied().unwrap_or(0.0) - reserved).max(0.0);
        if stock <= 1e-6 {
            return 0.0;
        }
        if *burn > 1e-12 {
            cap_h = cap_h.min(stock / *burn);
        }
    }
    cap_h
}

fn deduct_segment_burn(
    seg: &Segment,
    take_h: f64,
    rem_stock: &mut BTreeMap<String, f64>,
    burned_out: Option<&mut BTreeMap<String, f64>>,
) {
    if take_h <= 0.0 || seg.burn_per_hour.is_empty() {
        return;
    }
    let mut burned_out = burned_out;
    for (id, burn) in &seg.burn_per_hour {
        let used = *burn * take_h;
        if let Some(stock) = rem_stock.get_mut(id) {
            *stock = (*stock - used).max(0.0);
        }
        if let Some(out) = burned_out.as_deref_mut() {
            *out.entry(id.clone()).or_default() += used;
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Blended {
    pub(super) inputs: supplies::Inputs,
    pub(super) xp_per_hr: f64,
    pub(super) journal_xp_per_hr: f64,
}

fn slot_available_stock(profile: &PlayerProfile, loadout: &SkillLoadout, item_id: &str) -> u64 {
    let slot_override = loadout
        .potion
        .iter()
        .chain(&loadout.bait)
        .chain(&loadout.trap)
        .chain(&loadout.food)
        .chain(loadout.extra_consumables.values())
        .filter(|s| s.enabled && s.item_id == item_id && s.depletion_mode == DepletionMode::Deplete)
        .filter_map(|s| s.quantity_override)
        .max();
    if let Some(q) = slot_override {
        return q;
    }
    // Match `skills::resolve_consumable_initial_stock`: respect explicit `consumable_quantities`
    // (including values smaller than `bank_quantities`, falling back to bank only when absent).
    profile.owned_pool.consumable_quantity(item_id)
}

/// Collects finite `Deplete` consumables on `loadout` that actually consumed charges
/// in `res` (excluding `food` on hazardous activities and `required_access` items,
/// which are already tracked by supply bills).
pub(super) fn detect_finite_deplete_ids(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    res: &SkillTrialOutcome,
    hazardous: bool,
    required_access: &[crate::chain::access::RequiredAccessConsumable],
) -> BTreeSet<String> {
    let access_ids: BTreeSet<&str> = required_access.iter().map(|r| r.item_id.as_str()).collect();
    let mut ids = BTreeSet::new();
    for slot in loadout
        .potion
        .iter()
        .chain(&loadout.bait)
        .chain(&loadout.trap)
        .chain(loadout.food.iter().filter(|_| !hazardous))
        .chain(loadout.extra_consumables.values())
    {
        if slot.enabled
            && slot.depletion_mode == DepletionMode::Deplete
            && !access_ids.contains(slot.item_id.as_str())
            && res
                .consumables_consumed
                .get(&slot.item_id)
                .copied()
                .unwrap_or(0)
                > 0
        {
            ids.insert(slot.item_id.clone());
        }
    }
    for (slot_id, item_id) in &loadout.toolbelt {
        if loadout
            .extra_consumables
            .get(slot_id)
            .is_some_and(|s| s.enabled && s.depletion_mode != DepletionMode::Deplete)
        {
            continue;
        }
        if !access_ids.contains(item_id.as_str())
            && catalog
                .items
                .get(item_id)
                .and_then(|i| i.capabilities.toolbelt.as_ref())
                .is_some_and(|tb| !tb.consumes_on.is_empty())
            && res.consumables_consumed.get(item_id).copied().unwrap_or(0) > 0
        {
            ids.insert(item_id.clone());
        }
    }
    ids
}

pub(super) fn make_infinite_for_ids(
    loadout: &SkillLoadout,
    ids: &BTreeSet<String>,
) -> SkillLoadout {
    let mut out = loadout.clone();
    let promote = |slot: &mut Option<mi2_data::profile::ConsumableSlotConfig>| {
        if let Some(s) = slot
            && ids.contains(&s.item_id)
        {
            s.depletion_mode = DepletionMode::Infinite;
            s.quantity_override = None;
        }
    };
    promote(&mut out.potion);
    promote(&mut out.bait);
    promote(&mut out.trap);
    promote(&mut out.food);
    for (slot_id, item_id) in &out.toolbelt {
        if ids.contains(item_id) {
            let entry = out
                .extra_consumables
                .entry(slot_id.clone())
                .or_insert_with(|| {
                    mi2_data::profile::ConsumableSlotConfig::new(
                        item_id.clone(),
                        DepletionMode::Infinite,
                    )
                });
            entry.enabled = true;
            entry.item_id = item_id.clone();
            entry.depletion_mode = DepletionMode::Infinite;
            entry.quantity_override = None;
        }
    }
    for slot in out.extra_consumables.values_mut() {
        if ids.contains(&slot.item_id) {
            slot.depletion_mode = DepletionMode::Infinite;
            slot.quantity_override = None;
        }
    }
    out
}

pub(super) fn set_quantity_override_for_id(
    loadout: &SkillLoadout,
    target_id: &str,
    qty: u64,
) -> SkillLoadout {
    let mut out = loadout.clone();
    let patch = |slot: &mut Option<mi2_data::profile::ConsumableSlotConfig>| {
        if let Some(s) = slot
            && s.enabled
            && s.item_id == target_id
        {
            s.depletion_mode = DepletionMode::Deplete;
            s.quantity_override = Some(qty);
        }
    };
    patch(&mut out.potion);
    patch(&mut out.bait);
    patch(&mut out.trap);
    patch(&mut out.food);
    for (slot_id, item_id) in &out.toolbelt {
        if item_id == target_id {
            let entry = out
                .extra_consumables
                .entry(slot_id.clone())
                .or_insert_with(|| {
                    mi2_data::profile::ConsumableSlotConfig::new(
                        item_id.clone(),
                        DepletionMode::Deplete,
                    )
                });
            entry.enabled = true;
            entry.item_id = item_id.clone();
            entry.depletion_mode = DepletionMode::Deplete;
            entry.quantity_override = Some(qty);
        }
    }
    for slot in out.extra_consumables.values_mut() {
        if slot.enabled && slot.item_id == target_id {
            slot.depletion_mode = DepletionMode::Deplete;
            slot.quantity_override = Some(qty);
        }
    }
    out
}

fn strip_ids(loadout: &SkillLoadout, ids: &BTreeSet<String>) -> SkillLoadout {
    let mut out = loadout.clone();
    if out
        .potion
        .as_ref()
        .is_some_and(|s| ids.contains(&s.item_id))
    {
        out.potion = None;
    }
    if out.bait.as_ref().is_some_and(|s| ids.contains(&s.item_id)) {
        out.bait = None;
    }
    if out.trap.as_ref().is_some_and(|s| ids.contains(&s.item_id)) {
        out.trap = None;
    }
    if out.food.as_ref().is_some_and(|s| ids.contains(&s.item_id)) {
        out.food = None;
    }
    out.toolbelt.retain(|_, item_id| !ids.contains(item_id));
    out.extra_consumables
        .retain(|_, slot| !ids.contains(&slot.item_id));
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_trial_inputs(
    catalog: &GameCatalog,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
    loadout: &SkillLoadout,
    hunting: bool,
    hazardous: bool,
    required_access: &[crate::chain::access::RequiredAccessConsumable],
    h: f64,
) -> supplies::Inputs {
    let mut inputs = supplies::Inputs::from_trial(res, Some(loadout), hunting, hazardous, h);
    inputs.require_potion(Some(loadout));
    // On multi-obstacle Agility paths, `AgilityObstacleAttempted` only fires on
    // non-final obstacles while the final obstacle still reads equipped toolbelt
    // bonuses. Sustaining the full steady-state `SelfSustain` rate through the
    // final obstacle therefore requires 1 spare charge in reserve (returned
    // unconsumed after the final lap).
    if let SkillActionTarget::Agility { path_id, .. } = sa
        && catalog
            .agility_course_paths
            .get(path_id)
            .is_some_and(|p| p.obstacles.len() > 1)
    {
        for slot in loadout
            .potion
            .iter()
            .chain(loadout.extra_consumables.values())
            .filter(|s| s.enabled && s.depletion_mode == DepletionMode::SelfSustain)
        {
            if res
                .consumables_consumed
                .get(&slot.item_id)
                .copied()
                .unwrap_or(0)
                > 0
                && catalog
                    .items
                    .get(&slot.item_id)
                    .and_then(|item| item.capabilities.toolbelt.as_ref())
                    .is_some_and(|tb| {
                        tb.consumes_on
                            .iter()
                            .any(|c| !c.kind.contains("AgilityCourseCompleted"))
                    })
            {
                inputs.per_hour.entry(slot.item_id.clone()).or_default();
                inputs.minimum.entry(slot.item_id.clone()).or_insert(1);
                let res_entry = inputs.reserve.entry(slot.item_id.clone()).or_default();
                *res_entry = (*res_entry).max(1.0);
            }
        }
    }
    if hazardous && let Some(food) = loadout.food.as_ref().filter(|s| s.enabled) {
        let id = &food.item_id;
        *inputs.per_hour.entry(id.clone()).or_default() += res.food_consumed as f64 / h;
        inputs.minimum.insert(id.clone(), 1);
        inputs.reserve.insert(
            id.clone(),
            res.food_required.saturating_sub(res.food_consumed) as f64,
        );
    }
    for req in required_access {
        let spent = res
            .consumables_consumed
            .get(&req.item_id)
            .copied()
            .unwrap_or(0);
        let peak = res
            .preserved_consumable_peaks
            .get(&req.item_id)
            .copied()
            .unwrap_or(0);
        let startup = u64::from(req.min_quantity.max(1));
        if spent > 0 || peak > 0 {
            *inputs.per_hour.entry(req.item_id.clone()).or_default() += spent as f64 / h;
            let min_entry = inputs.minimum.entry(req.item_id.clone()).or_default();
            *min_entry = (*min_entry).max(startup);
            let reserve = peak.saturating_sub(spent).max(startup.saturating_sub(1));
            let res_entry = inputs.reserve.entry(req.item_id.clone()).or_default();
            *res_entry = (*res_entry).max(reserve as f64);
        } else if res.sub_actions_performed > 0 || res.actions_completed > 0 {
            inputs.per_hour.entry(req.item_id.clone()).or_default();
            let min_entry = inputs.minimum.entry(req.item_id.clone()).or_default();
            *min_entry = (*min_entry).max(startup);
        }
    }
    inputs
}

/// For steady-state Astrology probes, every study takes an exact integer tick interval.
/// Normalizing probe rates by the exact completed-study span eliminates 1-hour boundary truncation
/// drift (e.g. 1278 × 169 = 215,982 ticks vs 216,000 ticks) so discrete study durations match
/// wall-clock rare bonus timers to the exact tick.
fn exact_astrology_probe_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    rate_loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
) -> Option<f64> {
    let SkillActionTarget::Astrology { constellation_id } = sa else {
        return None;
    };
    if res.actions_completed == 0 {
        return None;
    }
    let st = crate::skills::astrology::study_interval_ticks(
        catalog,
        profile,
        rate_loadout,
        constellation_id,
    )?;
    if st == 0 {
        return None;
    }
    let active_h = (res.actions_completed.saturating_mul(st)) as f64 / 216_000.0;
    (active_h > 0.0).then_some(active_h)
}

#[allow(clippy::too_many_arguments)]
fn build_segment(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    rate_loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    skill_id: &str,
    target_id: &str,
    res: &SkillTrialOutcome,
    hours: f64,
    burn_per_hour: Vec<(String, f64)>,
    hazardous: bool,
    required_access: &[crate::chain::access::RequiredAccessConsumable],
    analytical_safe: bool,
) -> Segment {
    let h = exact_astrology_probe_hours(catalog, profile, rate_loadout, sa, res)
        .unwrap_or_else(|| res.elapsed_hours.max(1e-6));
    let is_safe = res.deaths == 0 && !res.lethal_oneshot_warning && analytical_safe;
    let inputs = build_trial_inputs(
        catalog,
        sa,
        res,
        loadout,
        false,
        hazardous,
        required_access,
        h,
    );
    let mut payouts = payout::Payouts::default();
    let (items_map, astro_ev, instant_or_skip_per_hr, woodcutting_damage_per_hr) = analytical_rates(
        catalog,
        profile,
        rate_loadout,
        sa,
        res,
        (h, 1.0),
        Some(&mut payouts),
    );
    let cooked_per_hr = if matches!(sa, SkillActionTarget::Cooking { .. }) {
        Some(
            payouts
                .cooked_per_hour
                .unwrap_or(res.actions_completed.saturating_sub(res.failures) as f64 / h),
        )
    } else {
        payouts.cooked_per_hour
    };
    let actions_per_hr = res.actions_completed as f64 / h;
    let outputs_per_hr = res
        .items_produced
        .values()
        .chain(res.sacrificed_products.values())
        .sum::<u64>() as f64
        / h;
    let preserved_per_hr: BTreeMap<String, f64> = res
        .preserved_items
        .iter()
        .map(|(id, &v)| (id.clone(), v as f64 / h))
        .collect();
    let preservation_per_hr = if preserved_per_hr.is_empty() {
        res.preservation_procs as f64 / h
    } else {
        res.preserved_items.values().sum::<u64>() as f64 / h
    };
    let xp_per_hr = res.xp_gained.get(skill_id).copied().unwrap_or_default() / h;
    let journal_xp_per_hr = res
        .hunting_journal_xp_gained
        .get(target_id)
        .copied()
        .unwrap_or_default()
        / h;
    let astrology_knowledge_per_hr = res.astrology_knowledge_gained.values().sum::<f64>() / h;
    let agility_technique_xp_per_hr: HashMap<String, f64> = res
        .agility_technique_xp_gained
        .iter()
        .map(|(k, &v)| (k.clone(), v / h))
        .collect();

    let catches_per_hr = payouts.catches_per_hour;
    let sacrificed_per_hr = payouts.sacrificed_per_hour.clone();
    payouts.finite_consumables = None;
    Segment {
        hours,
        is_safe,
        burn_per_hour,
        reserved_for_later: Vec::new(),
        is_initial_charged: false,
        requires_prev_active: false,
        inputs,
        xp_per_hr,
        journal_xp_per_hr,
        actions_per_hr,
        outputs_per_hr,
        cooked_per_hr,
        catches_per_hr,
        instant_or_skip_per_hr,
        woodcutting_damage_per_hr,
        preservation_per_hr,
        preserved_per_hr,
        items_per_hr: items_map.into_iter().collect(),
        sacrificed_per_hr,
        astrology_knowledge_per_hr,
        astrology_events_per_hr: astro_ev.into_iter().collect(),
        agility_technique_xp_per_hr,
        payouts,
    }
}

const ASTRO_BONUS_KEY: &str = "\0__astro_bonus__";
const RARE_BONUS_KEY: &str = "\0__rare_bonus__";
const PROBE_INFINITE_BONUS_CHARGES: i64 = 1_000_000_000;

/// Returns `(maybe_replaced_charged_outcome_loadout_profile, projection)` when finite `Deplete`
/// consumables or burning active Astrology/Rare bonus events are active on a non-Hunting skill.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn build_projection(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    skill_id: &str,
    target_id: &str,
    initial_res: &SkillTrialOutcome,
    sim_cfg: &SkillSimConfig,
    seed: u64,
    hazardous: bool,
    required_access: &[crate::chain::access::RequiredAccessConsumable],
    analytical_safe_for: impl Fn(&SkillLoadout, bool) -> bool,
) -> Option<(
    Option<(SkillTrialOutcome, SkillLoadout, PlayerProfile)>,
    Box<Projection>,
)> {
    let finite_ids =
        detect_finite_deplete_ids(catalog, loadout, initial_res, hazardous, required_access);
    let astro_initial = profile
        .active_astrology_bonus_event
        .as_ref()
        .filter(|a| a.is_activated && a.charges_left > 0);
    let astro_final_left = initial_res
        .final_active_astrology_bonus_event
        .as_ref()
        .map_or(0, |f| f.charges_left.max(0));
    let astro_burns = astro_initial.is_some_and(|a| astro_final_left < a.charges_left);
    let astro_expired_in_initial = astro_initial.is_some() && astro_final_left == 0;

    let rare_initial = profile
        .active_rare_bonus_events
        .get(sa.skill_id())
        .filter(|a| a.is_activated && a.charges_left > 0);
    let rare_final_left = initial_res
        .final_active_rare_bonus_event
        .as_ref()
        .map_or(0, |f| f.charges_left.max(0));
    let rare_burns = rare_initial
        .is_some_and(|a| rare_final_left < a.charges_left || initial_res.elapsed_ticks > 0);
    let rare_expired_in_initial = rare_initial.is_some() && rare_final_left == 0;

    if finite_ids.is_empty() && !astro_burns && !rare_burns {
        return None;
    }

    let mut initial_stock: BTreeMap<String, f64> = finite_ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                slot_available_stock(profile, loadout, id) as f64,
            )
        })
        .collect();
    if astro_burns && let Some(a) = astro_initial {
        initial_stock.insert(ASTRO_BONUS_KEY.to_string(), a.charges_left as f64);
    }
    if rare_burns && let Some(a) = rare_initial {
        let elapsed_frac = crate::skills::events::timer(profile, sa.skill_id()) as f64
            / crate::stats::RARE_EVENT_TIMER_TICKS as f64;
        let rem_charges = ((a.charges_left as f64) - elapsed_frac).max(1e-6);
        initial_stock.insert(RARE_BONUS_KEY.to_string(), rem_charges);
    }

    let mut remaining_stock = initial_stock.clone();
    let mut active_ids = finite_ids;
    let mut astro_active = astro_burns;
    let mut rare_active = rare_burns;
    let mut cur_loadout = loadout.clone();
    let mut replaced_charged: Option<(SkillTrialOutcome, SkillLoadout, PlayerProfile)> = None;
    let mut segments: Vec<Segment> = Vec::new();

    let mut seg_profile = profile.clone();
    let is_agility = matches!(sa, SkillActionTarget::Agility { .. });
    let is_astrology = matches!(sa, SkillActionTarget::Astrology { .. });
    let eligible_for_agility_table = is_agility && !active_ids.is_empty() && active_ids.len() <= 4;
    let mut agility_course_table: Option<Box<AgilityCourseTable>> = None;
    struct ArmedStudy {
        armed_h: f64,
        requires_prev_active: bool,
        leftover_rare: f64,
    }
    let mut pending_astro_armed: std::collections::VecDeque<ArmedStudy> =
        std::collections::VecDeque::new();
    let make_probe_profile = |base: &PlayerProfile, astro_on: bool, rare_on: bool| {
        let mut p = base.clone();
        if astro_on && let Some(ev) = p.active_astrology_bonus_event.as_mut() {
            ev.charges_left = PROBE_INFINITE_BONUS_CHARGES;
        }
        if rare_on && let Some(ev) = p.active_rare_bonus_events.get_mut(sa.skill_id()) {
            ev.charges_left = PROBE_INFINITE_BONUS_CHARGES;
        }
        p
    };
    // For Agility steady-state charged probes, run an exact whole number of laps matching
    // the 1-hour sample size so mid-lap obstacle triggers cannot skew per-lap charge burn
    // (e.g., 783 charges across 782 completed laps).
    let steady_cfg = if is_agility {
        let mut c = sim_cfg.clone();
        c.stop_condition = StopCondition::Actions(initial_res.actions_completed.max(256));
        c.max_duration_hours = 48.0;
        c
    } else {
        sim_cfg.clone()
    };
    let astrology_replay: Option<Box<AstrologyReplay>> = if is_astrology {
        Some(Box::new(AstrologyReplay {
            sa: sa.clone(),
            skill_id: skill_id.to_string(),
            target_id: target_id.to_string(),
            base_profile: profile.clone(),
            base_loadout: loadout.clone(),
            sim_cfg: sim_cfg.clone(),
            seed,
            hazardous,
            required_access: required_access.to_vec(),
            cache: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
            #[cfg(test)]
            cache_hits: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }))
    } else {
        None
    };
    let mut initial_tail_profile = profile.clone();
    if astro_burns {
        initial_tail_profile.active_astrology_bonus_event = None;
    }
    if rare_burns {
        initial_tail_profile
            .active_rare_bonus_events
            .remove(sa.skill_id());
        initial_tail_profile
            .rare_bonus_timer_ticks
            .remove(sa.skill_id());
    }
    let initial_tail_lo = strip_ids(loadout, &active_ids);
    let mut precomputed_tail_res: Option<SkillTrialOutcome> = None;
    let mut precomputed_tail_one_laps: Option<Vec<f64>> = None;

    let mut agility_bonus_replay: Option<Box<AgilityBonusReplay>> =
        if is_agility && (astro_burns || rare_burns) && active_ids.len() <= 4 {
            let c_ids: Vec<String> = active_ids.iter().cloned().collect();
            let n = c_ids.len();
            let all_mask = (1u32 << n).saturating_sub(1);
            let mut safe_by_mask = BTreeMap::new();
            for mask in 0..(1u32 << n) {
                let mut sub_strip = BTreeSet::new();
                for (i, id) in c_ids.iter().enumerate() {
                    if (mask & (1u32 << i)) == 0 {
                        sub_strip.insert(id.clone());
                    }
                }
                let sub_lo = strip_ids(loadout, &sub_strip);
                safe_by_mask.insert(mask, analytical_safe_for(&sub_lo, mask != all_mask));
            }
            Some(Box::new(AgilityBonusReplay {
                sa: sa.clone(),
                skill_id: skill_id.to_string(),
                target_id: target_id.to_string(),
                base_profile: profile.clone(),
                base_loadout: loadout.clone(),
                tail_profile: initial_tail_profile.clone(),
                tail_loadout: initial_tail_lo.clone(),
                tail_lap_h: None,
                sim_cfg: sim_cfg.clone(),
                steady_cfg: steady_cfg.clone(),
                seed,
                hazardous,
                required_access: required_access.to_vec(),
                consumable_ids: c_ids,
                bonus_full_laps: BTreeMap::new(),
                safe_by_mask,
            }))
        } else {
            None
        };

    // Walk successive depletion boundaries, stripping ONLY the exhausted consumable(s) or
    // bonus event(s) at each step so staggered stocks (e.g., 1 potion + 100 Aurora charges)
    // keep exact steady-state rates per segment and never discard or extrapolate bonus charges.
    let max_steps = active_ids
        .len()
        .saturating_add(usize::from(astro_active))
        .saturating_add(usize::from(rare_active))
        .saturating_add(1);
    for step_idx in 0..max_steps {
        if active_ids.is_empty() && !astro_active && !rare_active {
            break;
        }
        let step_profile = if step_idx == 0 {
            profile.clone()
        } else {
            seg_profile.clone()
        };
        let owned_res;
        let owned_probe_lo;
        let owned_probe_profile;
        let (seg_res, seg_rate_lo, seg_probe_profile): (
            &SkillTrialOutcome,
            &SkillLoadout,
            &PlayerProfile,
        ) = if step_idx == 0 {
            let exhausted_in_probe = active_ids.iter().any(|id| {
                let stock = remaining_stock.get(id).copied().unwrap_or(0.0);
                let spent = initial_res
                    .consumables_consumed
                    .get(id)
                    .copied()
                    .unwrap_or(0) as f64;
                spent >= stock
            });
            if exhausted_in_probe
                || astro_expired_in_initial
                || rare_expired_in_initial
                || is_agility
            {
                let probe_lo = make_infinite_for_ids(&cur_loadout, &active_ids);
                let probe_p = make_probe_profile(&step_profile, astro_active, rare_active);
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                let res =
                    simulate_skill_trial(catalog, &probe_p, &probe_lo, sa, &steady_cfg, &mut rng);
                if res.stop_reason == crate::skills::StopReason::Cancelled {
                    return None;
                }
                replaced_charged = Some((res, probe_lo, probe_p));
                let (r, lo, p) = replaced_charged.as_ref().unwrap();
                (r, lo, p)
            } else {
                (initial_res, &cur_loadout, &step_profile)
            }
        } else {
            let probe_lo = make_infinite_for_ids(&cur_loadout, &active_ids);
            let probe_p = make_probe_profile(&step_profile, astro_active, rare_active);
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
            let res = simulate_skill_trial(catalog, &probe_p, &probe_lo, sa, &steady_cfg, &mut rng);
            if res.stop_reason == crate::skills::StopReason::Cancelled {
                return None;
            }
            owned_res = res;
            owned_probe_lo = probe_lo;
            owned_probe_profile = probe_p;
            (&owned_res, &owned_probe_lo, &owned_probe_profile)
        };

        let seg_h =
            exact_astrology_probe_hours(catalog, seg_probe_profile, seg_rate_lo, sa, seg_res)
                .unwrap_or_else(|| seg_res.elapsed_hours.max(1e-6));
        let mut consumable_seg_dur = f64::INFINITY;
        let mut bonus_seg_dur = f64::INFINITY;
        let mut burn_per_hour = Vec::with_capacity(active_ids.len() + 2);
        for id in &active_ids {
            let spent = seg_res.consumables_consumed.get(id).copied().unwrap_or(0);
            if spent == 0 {
                continue;
            }
            let burn = spent as f64 / seg_h;
            let stock = remaining_stock.get(id).copied().unwrap_or(0.0).max(0.0);
            consumable_seg_dur = consumable_seg_dur.min(stock / burn);
            burn_per_hour.push((id.clone(), burn));
        }
        if astro_active {
            let start_c = seg_probe_profile
                .active_astrology_bonus_event
                .as_ref()
                .map_or(0, |a| a.charges_left);
            let end_c = seg_res
                .final_active_astrology_bonus_event
                .as_ref()
                .map_or(0, |a| a.charges_left.max(0));
            let spent = (start_c - end_c).max(0);
            if spent > 0 {
                let burn = spent as f64 / seg_h;
                let stock = remaining_stock
                    .get(ASTRO_BONUS_KEY)
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0);
                bonus_seg_dur = bonus_seg_dur.min(stock / burn);
                burn_per_hour.push((ASTRO_BONUS_KEY.to_string(), burn));
            }
        }
        if rare_active {
            // `RareEventsComponent.Tick()` drains exactly 1 charge per 60,000 ms (60/hr).
            let burn = 60.0;
            let stock = remaining_stock
                .get(RARE_BONUS_KEY)
                .copied()
                .unwrap_or(0.0)
                .max(0.0);
            bonus_seg_dur = bonus_seg_dur.min(stock / burn);
            burn_per_hour.push((RARE_BONUS_KEY.to_string(), burn));
        }
        let seg_duration = consumable_seg_dur.min(bonus_seg_dur);
        let seg_analytical_safe = analytical_safe_for(&cur_loadout, step_idx > 0);
        if !seg_duration.is_finite() {
            let mut seg = build_segment(
                catalog,
                seg_probe_profile,
                &cur_loadout,
                seg_rate_lo,
                sa,
                skill_id,
                target_id,
                seg_res,
                f64::INFINITY,
                Vec::new(),
                hazardous,
                required_access,
                seg_analytical_safe,
            );
            seg.is_initial_charged = step_idx == 0;
            segments.push(seg);
            return (!segments.is_empty()).then(|| {
                (
                    replaced_charged,
                    Box::new(Projection {
                        initial_stock,
                        segments,
                        agility_course_table: None,
                        agility_bonus_replay: None,
                        astrology_replay: None,
                    }),
                )
            });
        }

        // For Agility courses, obstacle-attempt consumables AND rare/astrology bonus events can
        // expire mid-lap (whether one consumable, several consumables, or a timer-based bonus
        // event expires first). Split into `full_charged_laps` plus an exact 1-lap simulated
        // transition with exact remaining charges & bonus timer ticks so obstacle timing matches
        // the DLL to the single tick.
        if is_agility && seg_res.actions_completed > 0 {
            let actions_hr = (seg_res.actions_completed as f64) / seg_h;
            let mut min_full_laps = u64::MAX;
            let mut burn_per_lap_by_id: BTreeMap<String, f64> = BTreeMap::new();
            for id in &active_ids {
                let spent = seg_res.consumables_consumed.get(id).copied().unwrap_or(0) as f64;
                let bpl = spent / (seg_res.actions_completed as f64);
                let stock = remaining_stock.get(id).copied().unwrap_or(0.0).max(0.0);
                if bpl > 1e-9 && stock >= 1.0 - 1e-6 {
                    let fl = ((stock - 1e-6) / bpl).floor().max(0.0) as u64;
                    min_full_laps = min_full_laps.min(fl);
                    burn_per_lap_by_id.insert(id.clone(), bpl);
                }
            }
            let astro_bpl = if astro_active {
                let sc = seg_probe_profile
                    .active_astrology_bonus_event
                    .as_ref()
                    .map_or(0, |a| a.charges_left);
                let ec = seg_res
                    .final_active_astrology_bonus_event
                    .as_ref()
                    .map_or(0, |a| a.charges_left.max(0));
                let bpl = ((sc - ec).max(0) as f64) / (seg_res.actions_completed as f64);
                if bpl > 1e-9 {
                    let stock = remaining_stock
                        .get(ASTRO_BONUS_KEY)
                        .copied()
                        .unwrap_or(0.0)
                        .max(0.0);
                    let fl = ((stock - 1e-6) / bpl).floor().max(0.0) as u64;
                    min_full_laps = min_full_laps.min(fl);
                }
                bpl
            } else {
                0.0
            };
            let rare_bpl = if rare_active && actions_hr > 1e-9 {
                let bpl = 60.0 / actions_hr;
                let stock = remaining_stock
                    .get(RARE_BONUS_KEY)
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0);
                let fl = ((stock - 1e-6) / bpl).floor().max(0.0) as u64;
                min_full_laps = min_full_laps.min(fl);
                bpl
            } else {
                0.0
            };

            if min_full_laps != u64::MAX
                && (!burn_per_lap_by_id.is_empty() || astro_bpl > 1e-9 || rare_bpl > 1e-9)
            {
                let full_charged_laps = min_full_laps;
                let mut exhausting_rems: Vec<(String, u64)> = Vec::new();
                for (id, &bpl) in &burn_per_lap_by_id {
                    let stock = remaining_stock.get(id).copied().unwrap_or(0.0).max(0.0);
                    let rem_after_full = (stock - (full_charged_laps as f64) * bpl).max(0.0);
                    if rem_after_full <= bpl + 1e-6 {
                        exhausting_rems.push((id.clone(), rem_after_full.round().max(1.0) as u64));
                    }
                }
                let rem_astro_after_full = if astro_bpl > 1e-9 {
                    let stock = remaining_stock
                        .get(ASTRO_BONUS_KEY)
                        .copied()
                        .unwrap_or(0.0)
                        .max(0.0);
                    Some((stock - (full_charged_laps as f64) * astro_bpl).max(0.0))
                } else {
                    None
                };
                let astro_exhausting = rem_astro_after_full.is_some_and(|r| r <= astro_bpl + 1e-6);
                let rem_rare_after_full = if rare_bpl > 1e-9 {
                    let stock = remaining_stock
                        .get(RARE_BONUS_KEY)
                        .copied()
                        .unwrap_or(0.0)
                        .max(0.0);
                    Some((stock - (full_charged_laps as f64) * rare_bpl).max(0.0))
                } else {
                    None
                };
                let rare_exhausting = rem_rare_after_full.is_some_and(|r| r <= rare_bpl + 1e-6);

                if !exhausting_rems.is_empty() || astro_exhausting || rare_exhausting {
                    let mut one_lap_cfg = sim_cfg.clone();
                    one_lap_cfg.stop_condition = StopCondition::Actions(1);
                    one_lap_cfg.max_duration_hours = 2.0;

                    let mut sim_partial_lap =
                        |base_lo: &SkillLoadout,
                         active_set: &BTreeSet<String>,
                         rems: &[(String, u64)],
                         all_rem_stocks: &[(String, u64)],
                         p_prof: &PlayerProfile,
                         rem_astro_override: Option<f64>,
                         rem_rare_override: Option<f64>| {
                            let mut trans_lo = make_infinite_for_ids(base_lo, active_set);
                            let mut ex_set = BTreeSet::new();
                            for (id, q) in rems {
                                trans_lo = set_quantity_override_for_id(&trans_lo, id, *q);
                                ex_set.insert(id.clone());
                            }
                            let mut trans_prof = p_prof.clone();
                            if let Some(ra) = rem_astro_override
                                && let Some(ev) = trans_prof.active_astrology_bonus_event.as_mut()
                            {
                                ev.charges_left = ra.round().max(1.0) as i64;
                            }
                            if let Some(rr) = rem_rare_override
                                && let Some(ev) =
                                    trans_prof.active_rare_bonus_events.get_mut(sa.skill_id())
                            {
                                let rt_ticks = crate::stats::RARE_EVENT_TIMER_TICKS;
                                let rem_ticks = (rr * (rt_ticks as f64)).round().max(1.0) as u64;
                                let charges = rem_ticks.div_ceil(rt_ticks) as i64;
                                let elapsed_t =
                                    ((charges as u64) * rt_ticks).saturating_sub(rem_ticks);
                                ev.charges_left = charges;
                                trans_prof
                                    .rare_bonus_timer_ticks
                                    .insert(sa.skill_id().to_string(), elapsed_t as u32);
                            }
                            let needs_tail_lap_h = match sa {
                                SkillActionTarget::Agility { course_id, path_id } => {
                                    !(crate::skills::agility::is_path_failure_free(
                                        catalog,
                                        &trans_prof,
                                        &trans_lo,
                                        course_id,
                                        path_id,
                                    ) && crate::skills::agility::is_path_failure_free(
                                        catalog,
                                        &initial_tail_profile,
                                        &initial_tail_lo,
                                        course_id,
                                        path_id,
                                    ))
                                }
                                _ => false,
                            };
                            let tail_lap_h = if needs_tail_lap_h {
                                if precomputed_tail_res.is_none() {
                                    let mut trng = Xoshiro256PlusPlus::seed_from_u64(seed);
                                    let tres = simulate_skill_trial(
                                        catalog,
                                        &initial_tail_profile,
                                        &initial_tail_lo,
                                        sa,
                                        sim_cfg,
                                        &mut trng,
                                    );
                                    if tres.stop_reason == crate::skills::StopReason::Cancelled {
                                        return Err(());
                                    }
                                    precomputed_tail_res = Some(tres);
                                }
                                precomputed_tail_res.as_ref().and_then(|tr| {
                                    (tr.actions_completed > 0 && tr.elapsed_hours > 0.0)
                                        .then(|| tr.elapsed_hours / (tr.actions_completed as f64))
                                })
                            } else {
                                None
                            };
                            let Some(partial) = simulate_agility_partial_lap(
                                catalog,
                                sa,
                                &trans_prof,
                                &trans_lo,
                                &initial_tail_profile,
                                &initial_tail_lo,
                                tail_lap_h,
                                &mut precomputed_tail_one_laps,
                                &one_lap_cfg,
                                seed,
                                astro_active,
                                rem_astro_override,
                                rare_active,
                                rem_rare_override,
                            )?
                            else {
                                return Ok(None);
                            };
                            let trans_res = partial.outcome;
                            let trans_h = partial.lap_hours;
                            let mut trans_burn = Vec::with_capacity(active_set.len() + 2);
                            for id in active_set {
                                let s =
                                    trans_res.consumables_consumed.get(id).copied().unwrap_or(0);
                                if s > 0 {
                                    trans_burn
                                        .push((id.clone(), (s as f64) / trans_res.elapsed_hours));
                                }
                            }
                            let astro_expired_here = partial.astro_expired;
                            if astro_active
                                && trans_prof
                                    .active_astrology_bonus_event
                                    .as_ref()
                                    .is_some_and(|a| a.is_activated && a.charges_left > 0)
                            {
                                if astro_expired_here {
                                    let burned =
                                        rem_astro_override.unwrap_or(partial.mean_astro_burned);
                                    if burned > 0.0 {
                                        trans_burn
                                            .push((ASTRO_BONUS_KEY.to_string(), burned / trans_h));
                                    }
                                } else if partial.mean_astro_burned > 1e-9 {
                                    trans_burn.push((
                                        ASTRO_BONUS_KEY.to_string(),
                                        partial.mean_astro_burned / trans_h,
                                    ));
                                }
                            }
                            let rare_expired_here = partial.rare_expired;
                            let mut exact_lap2: Option<ExactLap2> = None;
                            if rare_active
                                && trans_prof
                                    .active_rare_bonus_events
                                    .get(sa.skill_id())
                                    .is_some_and(|a| a.is_activated && a.charges_left > 0)
                            {
                                if rare_expired_here {
                                    let burned = rem_rare_override.unwrap_or(60.0 * trans_h);
                                    if burned > 0.0 {
                                        trans_burn
                                            .push((RARE_BONUS_KEY.to_string(), burned / trans_h));
                                    }
                                    if partial.deterministic
                                        && let Some(rr) = rem_rare_override
                                    {
                                        let rem_ticks = (rr
                                            * (crate::stats::RARE_EVENT_TIMER_TICKS as f64))
                                            .round()
                                            .max(1.0)
                                            as u64;
                                        if trans_res.elapsed_ticks == rem_ticks {
                                            // Pass ACTUAL remaining quantities for all active
                                            // consumables so Lap 2 reflects exact partial potion
                                            // exhaustion and rewards (never infinite stock).
                                            let mut two_lap_lo =
                                                make_infinite_for_ids(base_lo, active_set);
                                            for (id, q) in all_rem_stocks {
                                                if active_set.contains(id) {
                                                    two_lap_lo = set_quantity_override_for_id(
                                                        &two_lap_lo,
                                                        id,
                                                        *q,
                                                    );
                                                }
                                            }
                                            let mut two_lap_cfg = one_lap_cfg.clone();
                                            two_lap_cfg.stop_condition = StopCondition::Actions(2);
                                            let mut two_rng =
                                                Xoshiro256PlusPlus::seed_from_u64(seed);
                                            let two_res = simulate_skill_trial(
                                                catalog,
                                                &trans_prof,
                                                &two_lap_lo,
                                                sa,
                                                &two_lap_cfg,
                                                &mut two_rng,
                                            );
                                            if two_res.stop_reason
                                                == crate::skills::StopReason::Cancelled
                                            {
                                                return Err(());
                                            }
                                            if two_res.actions_completed == 2
                                                && two_res.elapsed_ticks > trans_res.elapsed_ticks
                                            {
                                                let lap2_res =
                                                    diff_agility_lap2(&two_res, &trans_res);
                                                let lap2_h = lap2_res.elapsed_hours;
                                                let mut lap2_burn =
                                                    Vec::with_capacity(active_set.len() + 1);
                                                let mut lap2_ex_set = ex_set.clone();
                                                for id in active_set {
                                                    let s2 = lap2_res
                                                        .consumables_consumed
                                                        .get(id)
                                                        .copied()
                                                        .unwrap_or(0);
                                                    if s2 > 0 {
                                                        lap2_burn.push((
                                                            id.clone(),
                                                            (s2 as f64) / lap2_h,
                                                        ));
                                                    }
                                                    let s_tot = two_res
                                                        .consumables_consumed
                                                        .get(id)
                                                        .copied()
                                                        .unwrap_or(0);
                                                    if let Some((_, q)) = all_rem_stocks
                                                        .iter()
                                                        .find(|(rid, _)| rid == id)
                                                        && s_tot >= *q
                                                    {
                                                        lap2_ex_set.insert(id.clone());
                                                    }
                                                }
                                                if astro_active && !astro_expired_here {
                                                    let ec1 = trans_res
                                                        .final_active_astrology_bonus_event
                                                        .as_ref()
                                                        .map_or(0, |a| a.charges_left.max(0));
                                                    let ec2 = two_res
                                                        .final_active_astrology_bonus_event
                                                        .as_ref()
                                                        .map_or(0, |a| a.charges_left.max(0));
                                                    if ec1 > ec2 {
                                                        lap2_burn.push((
                                                            ASTRO_BONUS_KEY.to_string(),
                                                            ((ec1 - ec2) as f64) / lap2_h,
                                                        ));
                                                    }
                                                }
                                                let post_lap1_lo = strip_ids(base_lo, &ex_set);
                                                let post_lap2_lo = strip_ids(base_lo, &lap2_ex_set);
                                                let lap2_safe =
                                                    analytical_safe_for(&post_lap1_lo, true)
                                                        && analytical_safe_for(&post_lap2_lo, true);
                                                let mut lap2_prof = trans_prof.clone();
                                                lap2_prof
                                                    .active_rare_bonus_events
                                                    .remove(sa.skill_id());
                                                lap2_prof
                                                    .rare_bonus_timer_ticks
                                                    .remove(sa.skill_id());
                                                let mut lap2_seg = build_segment(
                                                    catalog,
                                                    &lap2_prof,
                                                    base_lo,
                                                    &two_lap_lo,
                                                    sa,
                                                    skill_id,
                                                    target_id,
                                                    &lap2_res,
                                                    lap2_h,
                                                    lap2_burn.clone(),
                                                    hazardous,
                                                    required_access,
                                                    lap2_safe,
                                                );
                                                lap2_seg.requires_prev_active = true;
                                                exact_lap2 = Some((lap2_seg, lap2_burn, lap2_h));
                                            }
                                        }
                                    }
                                } else {
                                    trans_burn.push((RARE_BONUS_KEY.to_string(), 60.0));
                                }
                            }
                            let post_ex_lo = strip_ids(base_lo, &ex_set);
                            let trans_safe =
                                seg_analytical_safe && analytical_safe_for(&post_ex_lo, true);
                            let trans_seg = build_segment(
                                catalog,
                                &trans_prof,
                                base_lo,
                                &trans_lo,
                                sa,
                                skill_id,
                                target_id,
                                &trans_res,
                                trans_h,
                                trans_burn.clone(),
                                hazardous,
                                required_access,
                                trans_safe,
                            );
                            Ok(Some((
                                trans_seg,
                                trans_burn,
                                astro_expired_here,
                                rare_expired_here,
                                exact_lap2,
                            )))
                        };

                    let all_rem_after_full: Vec<(String, u64)> = active_ids
                        .iter()
                        .filter_map(|id| {
                            let stock = remaining_stock.get(id).copied().unwrap_or(0.0).max(0.0);
                            let bpl = burn_per_lap_by_id.get(id).copied().unwrap_or(0.0);
                            let rem = (stock - (full_charged_laps as f64) * bpl).max(0.0);
                            (rem > 1e-6).then(|| (id.clone(), rem.round().max(1.0) as u64))
                        })
                        .collect();

                    // Always pass actual remaining bonus stock (`rem_astro_after_full`,
                    // `rem_rare_after_full`) so a potion-extended transition lap detects rare
                    // expiry even when steady-state buffed timing predicted the bonus would survive.
                    let sim_out = match sim_partial_lap(
                        &cur_loadout,
                        &active_ids,
                        &exhausting_rems,
                        &all_rem_after_full,
                        seg_probe_profile,
                        rem_astro_after_full,
                        rem_rare_after_full,
                    ) {
                        Ok(v) => v,
                        Err(()) => return None,
                    };
                    if let Some((
                        trans_seg,
                        trans_burn,
                        astro_expired_here,
                        rare_expired_here,
                        exact_lap2,
                    )) = sim_out
                    {
                        let mut full_seg_template = build_segment(
                            catalog,
                            seg_probe_profile,
                            &cur_loadout,
                            seg_rate_lo,
                            sa,
                            skill_id,
                            target_id,
                            seg_res,
                            1.0 / actions_hr.max(1e-9),
                            burn_per_hour.clone(),
                            hazardous,
                            required_access,
                            seg_analytical_safe,
                        );
                        full_seg_template.is_initial_charged = step_idx == 0;
                        if (astro_active || rare_active)
                            && let Some(replay) = agility_bonus_replay.as_deref_mut()
                        {
                            let bonus_bits = u8::from(astro_active) | (u8::from(rare_active) << 1);
                            let mut cur_mask = 0u32;
                            let mut cur_bpl_vec = vec![0.0; replay.consumable_ids.len()];
                            for (i, id) in replay.consumable_ids.iter().enumerate() {
                                if active_ids.contains(id) {
                                    cur_mask |= 1u32 << i;
                                    cur_bpl_vec[i] =
                                        burn_per_lap_by_id.get(id).copied().unwrap_or(0.0);
                                }
                            }
                            replay.bonus_full_laps.insert(
                                (bonus_bits, cur_mask),
                                (full_seg_template.clone(), cur_bpl_vec, astro_bpl, rare_bpl),
                            );
                        }
                        if full_charged_laps > 0 {
                            let full_h = (full_charged_laps as f64) / actions_hr;
                            let mut full_seg = full_seg_template.clone();
                            full_seg.hours = full_h;
                            for (id, q) in &exhausting_rems {
                                full_seg.reserved_for_later.push((id.clone(), *q as f64));
                            }
                            if astro_exhausting && let Some(ra) = rem_astro_after_full {
                                full_seg
                                    .reserved_for_later
                                    .push((ASTRO_BONUS_KEY.to_string(), ra));
                            }
                            if rare_exhausting && let Some(rr) = rem_rare_after_full {
                                full_seg
                                    .reserved_for_later
                                    .push((RARE_BONUS_KEY.to_string(), rr));
                            }
                            segments.push(full_seg);
                            for (id, burn) in &burn_per_hour {
                                if let Some(stock) = remaining_stock.get_mut(id) {
                                    *stock = (*stock - burn * full_h).max(0.0);
                                }
                            }
                        }

                        // Precompute exact multi-consumable Agility subset full-laps and 1-lap
                        // partial transitions on the post-bonus profile so multi-leg training
                        // arriving with ANY remaining consumable combination (including after
                        // an earlier leg exhausted a rare/astrology bonus event!) uses exact
                        // obstacle-depletion timing.
                        if eligible_for_agility_table
                            && step_idx == 0
                            && !burn_per_lap_by_id.is_empty()
                        {
                            let mut table_profile = seg_probe_profile.clone();
                            let had_bonus = astro_burns || rare_burns;
                            if astro_burns {
                                table_profile.active_astrology_bonus_event = None;
                            }
                            if rare_burns {
                                table_profile.active_rare_bonus_events.remove(sa.skill_id());
                                table_profile.rare_bonus_timer_ticks.remove(sa.skill_id());
                            }
                            let c_ids: Vec<String> = burn_per_lap_by_id.keys().cloned().collect();
                            let n = c_ids.len();
                            let max_lap_burn: Vec<u64> = c_ids
                                .iter()
                                .map(|id| (burn_per_lap_by_id[id].ceil().max(1.0) as u64).min(16))
                                .collect();
                            let total_states: usize = max_lap_burn
                                .iter()
                                .try_fold(1usize, |acc, &m| acc.checked_mul((m as usize) + 2))
                                .unwrap_or(usize::MAX);
                            if total_states <= 128 {
                                let all_mask = (1u32 << n) - 1;
                                let mut full_laps_by_mask: BTreeMap<u32, (Segment, Vec<f64>)> =
                                    BTreeMap::new();
                                if !had_bonus {
                                    let all_bpl: Vec<f64> =
                                        c_ids.iter().map(|id| burn_per_lap_by_id[id]).collect();
                                    full_laps_by_mask
                                        .insert(all_mask, (full_seg_template.clone(), all_bpl));
                                }
                                let mask_end = if had_bonus { all_mask + 1 } else { all_mask };
                                for mask in 1..mask_end {
                                    let mut sub_active = BTreeSet::new();
                                    let mut sub_strip = BTreeSet::new();
                                    for (i, id) in c_ids.iter().enumerate() {
                                        if (mask & (1u32 << i)) != 0 {
                                            sub_active.insert(id.clone());
                                        } else {
                                            sub_strip.insert(id.clone());
                                        }
                                    }
                                    let sub_base_lo = strip_ids(&cur_loadout, &sub_strip);
                                    let sub_probe_lo =
                                        make_infinite_for_ids(&sub_base_lo, &sub_active);
                                    let mut sub_rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                                    let sub_res = simulate_skill_trial(
                                        catalog,
                                        &table_profile,
                                        &sub_probe_lo,
                                        sa,
                                        &steady_cfg,
                                        &mut sub_rng,
                                    );
                                    if sub_res.stop_reason == crate::skills::StopReason::Cancelled {
                                        return None;
                                    }
                                    if sub_res.actions_completed > 0 && sub_res.elapsed_hours > 0.0
                                    {
                                        let sh = sub_res.elapsed_hours;
                                        let sa_hr = (sub_res.actions_completed as f64) / sh;
                                        let mut sub_burn = Vec::with_capacity(sub_active.len());
                                        let mut sub_bpl = vec![0.0; n];
                                        for (i, id) in c_ids.iter().enumerate() {
                                            if (mask & (1u32 << i)) != 0 {
                                                let s = sub_res
                                                    .consumables_consumed
                                                    .get(id)
                                                    .copied()
                                                    .unwrap_or(0);
                                                if s > 0 {
                                                    sub_burn.push((id.clone(), (s as f64) / sh));
                                                    sub_bpl[i] = (s as f64)
                                                        / (sub_res.actions_completed as f64);
                                                }
                                            }
                                        }
                                        let sub_safe = analytical_safe_for(&sub_base_lo, true);
                                        let sub_seg = build_segment(
                                            catalog,
                                            &table_profile,
                                            &sub_base_lo,
                                            &sub_probe_lo,
                                            sa,
                                            skill_id,
                                            target_id,
                                            &sub_res,
                                            1.0 / sa_hr.max(1e-9),
                                            sub_burn,
                                            hazardous,
                                            required_access,
                                            sub_safe,
                                        );
                                        full_laps_by_mask.insert(mask, (sub_seg, sub_bpl));
                                    }
                                }

                                let mut partial_laps: BTreeMap<Vec<u8>, Segment> = BTreeMap::new();
                                if !had_bonus {
                                    let cur_key: Vec<u8> = c_ids
                                        .iter()
                                        .enumerate()
                                        .map(|(i, id)| {
                                            if let Some((_, q)) =
                                                exhausting_rems.iter().find(|(eid, _)| eid == id)
                                            {
                                                (*q).min(max_lap_burn[i]) as u8
                                            } else {
                                                u8::MAX
                                            }
                                        })
                                        .collect();
                                    partial_laps.insert(cur_key, trans_seg.clone());
                                }

                                // Enumerate every partial vector `(0, 1..=max_bpl, u8::MAX)`
                                // containing at least one partial entry (`1..=max_bpl`).
                                let choices: Vec<Vec<u8>> = max_lap_burn
                                    .iter()
                                    .map(|&m| {
                                        let mut v = Vec::with_capacity((m as usize) + 2);
                                        v.push(0);
                                        for q in 1..=m {
                                            v.push(q as u8);
                                        }
                                        v.push(u8::MAX);
                                        v
                                    })
                                    .collect();
                                let mut idx_vec = vec![0usize; n];
                                loop {
                                    let key: Vec<u8> =
                                        (0..n).map(|i| choices[i][idx_vec[i]]).collect();
                                    let has_partial = key.iter().any(|&k| k > 0 && k != u8::MAX);
                                    if has_partial && !partial_laps.contains_key(&key) {
                                        let mut sub_active = BTreeSet::new();
                                        let mut sub_strip = BTreeSet::new();
                                        let mut sub_rems = Vec::new();
                                        for (i, &k) in key.iter().enumerate() {
                                            if k == 0 {
                                                sub_strip.insert(c_ids[i].clone());
                                            } else {
                                                sub_active.insert(c_ids[i].clone());
                                                if k != u8::MAX {
                                                    sub_rems.push((c_ids[i].clone(), k as u64));
                                                }
                                            }
                                        }
                                        let sub_base_lo = strip_ids(&cur_loadout, &sub_strip);
                                        match sim_partial_lap(
                                            &sub_base_lo,
                                            &sub_active,
                                            &sub_rems,
                                            &sub_rems,
                                            &table_profile,
                                            None,
                                            None,
                                        ) {
                                            Ok(Some((pseg, _, _, _, _))) => {
                                                partial_laps.insert(key, pseg);
                                            }
                                            Ok(None) => {}
                                            Err(()) => return None,
                                        }
                                    }
                                    let mut carry = true;
                                    for i in (0..n).rev() {
                                        idx_vec[i] += 1;
                                        if idx_vec[i] < choices[i].len() {
                                            carry = false;
                                            break;
                                        }
                                        idx_vec[i] = 0;
                                    }
                                    if carry {
                                        break;
                                    }
                                }
                                agility_course_table = Some(Box::new(AgilityCourseTable {
                                    consumable_ids: c_ids,
                                    max_lap_burn,
                                    full_laps_by_mask,
                                    partial_laps,
                                    tail_seg: trans_seg.clone(),
                                }));
                            }
                        }

                        let trans_h = trans_seg.hours;
                        segments.push(trans_seg);
                        let mut exhausted: BTreeSet<String> =
                            exhausting_rems.iter().map(|(id, _)| id.clone()).collect();
                        if astro_expired_here {
                            exhausted.insert(ASTRO_BONUS_KEY.to_string());
                        }
                        if rare_expired_here {
                            exhausted.insert(RARE_BONUS_KEY.to_string());
                        }
                        for (id, burn) in &trans_burn {
                            if let Some(stock) = remaining_stock.get_mut(id) {
                                *stock = (*stock - burn * trans_h).max(0.0);
                                if *stock <= 1e-6 || (*burn > 0.0 && *stock / *burn <= 1e-9) {
                                    exhausted.insert(id.clone());
                                }
                            }
                        }
                        if let Some((lap2_seg, lap2_burn, lap2_h)) = exact_lap2 {
                            segments.push(lap2_seg);
                            for (id, burn) in &lap2_burn {
                                if let Some(stock) = remaining_stock.get_mut(id) {
                                    *stock = (*stock - burn * lap2_h).max(0.0);
                                    if *stock <= 1e-6 || (*burn > 0.0 && *stock / *burn <= 1e-9) {
                                        exhausted.insert(id.clone());
                                    }
                                }
                            }
                        }
                        if exhausted.remove(ASTRO_BONUS_KEY) {
                            astro_active = false;
                            seg_profile.active_astrology_bonus_event = None;
                        }
                        if exhausted.remove(RARE_BONUS_KEY) {
                            rare_active = false;
                            seg_profile.active_rare_bonus_events.remove(sa.skill_id());
                            seg_profile.rare_bonus_timer_ticks.remove(sa.skill_id());
                        }
                        for id in &exhausted {
                            active_ids.remove(id);
                        }
                        cur_loadout = strip_ids(&cur_loadout, &exhausted);
                        continue;
                    }
                }
            }
        }

        let mut seg = build_segment(
            catalog,
            seg_probe_profile,
            &cur_loadout,
            seg_rate_lo,
            sa,
            skill_id,
            target_id,
            seg_res,
            seg_duration,
            burn_per_hour.clone(),
            hazardous,
            required_access,
            seg_analytical_safe,
        );
        seg.is_initial_charged = step_idx == 0;

        // Per DLL `TickTimer.Tick()` + `AstrologyActionComponent`:
        // - When an action-triggered buff (potion or `Aurora`) depletes inside
        //   `ActionTimerFiredHandler`, `TickTimer.Start()` already armed 1 next study at the old
        //   interval before `WaitTime` was updated.
        // - When a timer-based rare bonus (`AstrologyAurora`) expires via `RareEvents.Tick()`,
        //   `WaitTime` is NOT updated until the next `ActionTimerFiredHandler`, so BOTH the
        //   already-running/armed study AND the subsequent study run at the old interval (`count=2`).
        let mut eff_seg_duration = seg_duration;
        let mut armed_exhausted = BTreeSet::new();
        while let Some(mut entry) = pending_astro_armed.pop_front() {
            // Check whether a timer-based rare bonus (`RARE_BONUS_KEY`) expires strictly BEFORE
            // or ON the completion tick of this queued armed study:
            // - `rem_rare_ticks < armed_ticks`: rare expires mid-study BEFORE `ActionTimerFiredHandler`,
            //   so this study gets post-rare rewards at `entry.armed_h` (draining `rem_rare_before`)
            //   and the following study runs at the previously written `WaitTime = study_h`.
            // - `rem_rare_ticks == armed_ticks`: `Action.Tick()` completes BEFORE `RareEvents.Tick()`,
            //   so this study gets buffed rewards at `entry.armed_h` AND queues two post-rare armed
            //   studies (`study_h` already armed by `Start()`, plus `second_armed_h` written to `WaitTime`
            //   before rare expiry).
            let cur_study_h = if seg_res.actions_completed > 0 {
                seg_h / (seg_res.actions_completed as f64)
            } else {
                entry.armed_h
            };
            let armed_ticks = (entry.armed_h * 216_000.0).round().max(1.0) as u64;
            let rare_rem_opt = if is_astrology && rare_active {
                let rem_r = remaining_stock
                    .get(RARE_BONUS_KEY)
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0);
                let rem_t = (rem_r * 3_600.0).round().max(0.0) as u64;
                Some((rem_r, rem_t))
            } else {
                None
            };
            if let Some((rem_r, rem_t)) = rare_rem_opt
                && rem_t < armed_ticks
            {
                // Rare expires strictly before this queued study finishes: defer this study to the
                // post-rare segment (with `leftover_rare = rem_r`), and enqueue the already-armed
                // next study (`WaitTime = cur_study_h`) immediately behind it.
                armed_exhausted.insert(RARE_BONUS_KEY.to_string());
                pending_astro_armed.push_front(ArmedStudy {
                    armed_h: cur_study_h,
                    requires_prev_active: true,
                    leftover_rare: 0.0,
                });
                pending_astro_armed.push_front(ArmedStudy {
                    armed_h: entry.armed_h,
                    requires_prev_active: entry.requires_prev_active,
                    leftover_rare: rem_r,
                });
                break;
            }
            let rare_expires_on_completion =
                rare_rem_opt.is_some_and(|(_, rem_t)| rem_t == armed_ticks);

            let force_same = entry.leftover_rare > 1e-9 || rare_expires_on_completion;
            let Some(mut armed_seg) = seg.scaled_for_armed_study(entry.armed_h, force_same) else {
                continue;
            };
            let can_fund = armed_seg.burn_per_hour.iter().all(|(id, burn)| {
                if *burn <= 1e-12 {
                    true
                } else {
                    remaining_stock.get(id).copied().unwrap_or(0.0) > 1e-6
                }
            });
            if !can_fund {
                pending_astro_armed.push_front(entry);
                break;
            }
            armed_seg.requires_prev_active = entry.requires_prev_active;
            if entry.leftover_rare > 1e-9 {
                armed_seg.burn_per_hour.push((
                    RARE_BONUS_KEY.to_string(),
                    entry.leftover_rare / entry.armed_h,
                ));
                entry.leftover_rare = 0.0;
            } else if rare_expires_on_completion && let Some((rem_r, _)) = rare_rem_opt {
                if let Some((_, b)) = armed_seg
                    .burn_per_hour
                    .iter_mut()
                    .find(|(id, _)| id == RARE_BONUS_KEY)
                {
                    *b = rem_r / entry.armed_h;
                } else {
                    armed_seg
                        .burn_per_hour
                        .push((RARE_BONUS_KEY.to_string(), rem_r / entry.armed_h));
                }
            }
            for (id, burn) in &armed_seg.burn_per_hour {
                if let Some(stock) = remaining_stock.get_mut(id) {
                    *stock = (*stock - burn * entry.armed_h).max(0.0);
                    if *stock <= 1e-6 || (*burn > 0.0 && *stock / *burn <= 1e-9) {
                        armed_exhausted.insert(id.clone());
                    }
                }
            }
            segments.push(armed_seg);
            if rare_expires_on_completion {
                armed_exhausted.insert(RARE_BONUS_KEY.to_string());
                let action_only_ex: BTreeSet<String> = armed_exhausted
                    .iter()
                    .filter(|id| id.as_str() != RARE_BONUS_KEY)
                    .cloned()
                    .collect();
                let second_armed_h = if !action_only_ex.is_empty() {
                    let mut mid_prof = seg_probe_profile.clone();
                    if action_only_ex.contains(ASTRO_BONUS_KEY) {
                        mid_prof.active_astrology_bonus_event = None;
                    }
                    let mid_lo = strip_ids(&cur_loadout, &action_only_ex);
                    let mut one_study_cfg = sim_cfg.clone();
                    one_study_cfg.stop_condition = StopCondition::Actions(1);
                    let mut mid_rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let mid_res = simulate_skill_trial(
                        catalog,
                        &mid_prof,
                        &mid_lo,
                        sa,
                        &one_study_cfg,
                        &mut mid_rng,
                    );
                    if mid_res.actions_completed == 1 && mid_res.elapsed_hours > 0.0 {
                        mid_res.elapsed_hours
                    } else {
                        cur_study_h
                    }
                } else {
                    cur_study_h
                };
                pending_astro_armed.push_back(ArmedStudy {
                    armed_h: cur_study_h,
                    requires_prev_active: true,
                    leftover_rare: 0.0,
                });
                pending_astro_armed.push_back(ArmedStudy {
                    armed_h: second_armed_h,
                    requires_prev_active: true,
                    leftover_rare: 0.0,
                });
                break;
            }
            if !armed_exhausted.is_empty() {
                if armed_exhausted.iter().any(|id| id != RARE_BONUS_KEY)
                    && pending_astro_armed.is_empty()
                {
                    pending_astro_armed.push_back(ArmedStudy {
                        armed_h: cur_study_h,
                        requires_prev_active: true,
                        leftover_rare: 0.0,
                    });
                }
                break;
            }
        }
        if !armed_exhausted.is_empty() {
            eff_seg_duration = 0.0;
        } else if !segments.is_empty() {
            eff_seg_duration = f64::INFINITY;
            for (id, burn) in &burn_per_hour {
                if *burn > 1e-12 {
                    let stock = remaining_stock.get(id).copied().unwrap_or(0.0).max(0.0);
                    eff_seg_duration = eff_seg_duration.min(stock / *burn);
                }
            }
            if !eff_seg_duration.is_finite() {
                eff_seg_duration = 0.0;
            }
        }

        let mut exhausted = armed_exhausted;
        let rare_limits_astrology = is_astrology
            && rare_active
            && exhausted.is_empty()
            && seg_res.actions_completed > 0
            && remaining_stock.get(RARE_BONUS_KEY).copied().unwrap_or(0.0) / 60.0
                <= eff_seg_duration + 1e-9;
        if rare_limits_astrology {
            let study_h = seg_h / (seg_res.actions_completed as f64);
            let study_ticks = (study_h * 216_000.0).round().max(1.0) as u64;
            let rem_rare_charges = remaining_stock
                .get(RARE_BONUS_KEY)
                .copied()
                .unwrap_or(0.0)
                .max(0.0);
            let rem_rare_ticks = (rem_rare_charges * 3_600.0).round().max(0.0) as u64;
            let full_buffed_studies = rem_rare_ticks / study_ticks;
            let full_buffed_h = (full_buffed_studies as f64) * study_h;
            if full_buffed_studies > 0 {
                seg.hours = full_buffed_h;
                segments.push(seg);
                for (id, burn) in &burn_per_hour {
                    if let Some(stock) = remaining_stock.get_mut(id) {
                        *stock = (*stock - burn * full_buffed_h).max(0.0);
                        if id != RARE_BONUS_KEY
                            && (*stock <= 1e-6 || (*burn > 0.0 && *stock / *burn <= 1e-9))
                        {
                            exhausted.insert(id.clone());
                        }
                    }
                }
            }
            let leftover_rare = remaining_stock
                .get(RARE_BONUS_KEY)
                .copied()
                .unwrap_or(0.0)
                .max(0.0);
            let action_only_exhausted: BTreeSet<String> = exhausted
                .iter()
                .filter(|id| id.as_str() != RARE_BONUS_KEY)
                .cloned()
                .collect();
            exhausted.insert(RARE_BONUS_KEY.to_string());

            // Study A was already armed by `TickTimer.Start()` at `study_h`.
            // Study B's interval (`WaitTime`) was written by the last `ActionTimerFiredHandler`
            // BEFORE `RareEvents.Tick()` ran: if an action-triggered buff (e.g. potion) ALSO
            // exhausted on that exact tick, `WaitTime` reflects post-potion / pre-rare-expiry
            // stats (e.g. 175t Aurora-only, NOT 169t potion+Aurora)!
            let second_armed_h = if !action_only_exhausted.is_empty() && full_buffed_studies > 0 {
                let mut mid_prof = seg_probe_profile.clone();
                if action_only_exhausted.contains(ASTRO_BONUS_KEY) {
                    mid_prof.active_astrology_bonus_event = None;
                }
                let mid_lo = strip_ids(&cur_loadout, &action_only_exhausted);
                let mut one_study_cfg = sim_cfg.clone();
                one_study_cfg.stop_condition = StopCondition::Actions(1);
                let mut mid_rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                let mid_res = simulate_skill_trial(
                    catalog,
                    &mid_prof,
                    &mid_lo,
                    sa,
                    &one_study_cfg,
                    &mut mid_rng,
                );
                if mid_res.actions_completed == 1 && mid_res.elapsed_hours > 0.0 {
                    mid_res.elapsed_hours
                } else {
                    study_h
                }
            } else {
                study_h
            };

            pending_astro_armed.push_back(ArmedStudy {
                armed_h: study_h,
                requires_prev_active: full_buffed_studies > 0,
                leftover_rare,
            });
            pending_astro_armed.push_back(ArmedStudy {
                armed_h: second_armed_h,
                requires_prev_active: true,
                leftover_rare: 0.0,
            });
        } else {
            if eff_seg_duration > 1e-12 {
                seg.hours = eff_seg_duration;
                if matches!(sa, SkillActionTarget::Woodcutting { .. }) {
                    decrement_woodcutting_overgrowth(&mut seg_profile, target_id, &seg);
                }
                segments.push(seg);
                for (id, burn) in &burn_per_hour {
                    if let Some(stock) = remaining_stock.get_mut(id) {
                        *stock = (*stock - burn * eff_seg_duration).max(0.0);
                        if *stock <= 1e-6 || (*burn > 0.0 && *stock / *burn <= 1e-9) {
                            exhausted.insert(id.clone());
                        }
                    }
                }
            }
            if exhausted.is_empty() {
                break;
            }
            let action_triggered_exhausted = exhausted.iter().any(|id| id != RARE_BONUS_KEY);
            if is_astrology && action_triggered_exhausted && seg_res.actions_completed > 0 {
                let study_h = seg_h / (seg_res.actions_completed as f64);
                if pending_astro_armed.is_empty() {
                    pending_astro_armed.push_back(ArmedStudy {
                        armed_h: study_h,
                        requires_prev_active: true,
                        leftover_rare: 0.0,
                    });
                }
            }
        }
        if exhausted.is_empty() {
            break;
        }
        if exhausted.remove(ASTRO_BONUS_KEY) {
            astro_active = false;
            seg_profile.active_astrology_bonus_event = None;
        }
        if exhausted.remove(RARE_BONUS_KEY) {
            rare_active = false;
            seg_profile.active_rare_bonus_events.remove(sa.skill_id());
            seg_profile.rare_bonus_timer_ticks.remove(sa.skill_id());
        }
        for id in &exhausted {
            active_ids.remove(id);
        }
        cur_loadout = strip_ids(&cur_loadout, &exhausted);
    }

    // Final unbuffed tail (all burning finite consumables and bonus events exhausted and stripped).
    if astro_burns {
        seg_profile.active_astrology_bonus_event = None;
    }
    if rare_burns {
        seg_profile.active_rare_bonus_events.remove(sa.skill_id());
        seg_profile.rare_bonus_timer_ticks.remove(sa.skill_id());
    }
    let tail_profile = &seg_profile;
    let tail_lo = strip_ids(&cur_loadout, &active_ids);
    let tail_res = if let Some(pre) = precomputed_tail_res {
        pre
    } else {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
        let res = simulate_skill_trial(catalog, tail_profile, &tail_lo, sa, sim_cfg, &mut rng);
        if res.stop_reason == crate::skills::StopReason::Cancelled {
            return None;
        }
        res
    };
    if let Some(replay) = agility_bonus_replay.as_deref_mut()
        && tail_res.actions_completed > 0
        && tail_res.elapsed_hours > 0.0
    {
        replay.tail_lap_h = Some(tail_res.elapsed_hours / (tail_res.actions_completed as f64));
    }
    let tail_analytical_safe = analytical_safe_for(&tail_lo, true);
    let tail_seg = build_segment(
        catalog,
        tail_profile,
        &tail_lo,
        &tail_lo,
        sa,
        skill_id,
        target_id,
        &tail_res,
        f64::INFINITY,
        Vec::new(),
        hazardous,
        required_access,
        tail_analytical_safe,
    );
    while let Some(entry) = pending_astro_armed.pop_front() {
        let force_same = entry.leftover_rare > 1e-9;
        let Some(mut armed_tail) = tail_seg.scaled_for_armed_study(entry.armed_h, force_same)
        else {
            continue;
        };
        armed_tail.requires_prev_active = entry.requires_prev_active;
        if entry.leftover_rare > 1e-9 {
            armed_tail.burn_per_hour.push((
                RARE_BONUS_KEY.to_string(),
                entry.leftover_rare / entry.armed_h,
            ));
        }
        segments.push(armed_tail);
    }
    if let Some(ag) = agility_course_table.as_deref_mut() {
        ag.tail_seg = tail_seg.clone();
    }
    segments.push(tail_seg);

    Some((
        replaced_charged,
        Box::new(Projection {
            initial_stock,
            segments,
            agility_course_table,
            agility_bonus_replay,
            astrology_replay,
        }),
    ))
}

pub(super) fn rate(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    goal: &serde_json::Value,
    charged_rate: f64,
    remaining: f64,
    duration: f64,
) -> f64 {
    rate_with_spent(
        catalog,
        activity,
        goal,
        charged_rate,
        remaining,
        duration,
        None,
    )
}

/// Integrates the 1-drop miss probability for `item_id` across all finite-consumable
/// depletion segments covered by `active_hours` (starting from `prior_spent`).
/// Returns `None` if no segment has a matching rare-drop payout model.
pub(super) fn miss_probability_with_spent(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    item_id: &str,
    base_rate: f64,
    active_hours: f64,
    prior_spent: Option<&BTreeMap<String, f64>>,
) -> Option<f64> {
    let p = activity.payouts.finite_consumables.as_deref()?;
    if p.segments.is_empty() || active_hours <= 0.0 {
        return None;
    }
    let empty_spent = BTreeMap::new();
    let eff_spent = prior_spent.unwrap_or(&empty_spent);
    let eff_segs = p.effective_segments(Some(catalog), eff_spent);
    let mut rem_stock = p.remaining_stock(eff_spent);
    let mut rem_h = active_hours;
    let mut total_miss = 1.0_f64;
    let mut used_model = false;

    for seg in eff_segs.iter() {
        if rem_h <= 1e-12 {
            break;
        }
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        let take_h = if seg_h.is_finite() {
            rem_h.min(seg_h)
        } else {
            rem_h
        };
        if take_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return None;
        }
        deduct_segment_burn(seg, take_h, &mut rem_stock, None);
        let seg_actions = seg.actions_per_hr * take_h;
        let seg_steady = seg.items_per_hr.get(item_id).copied().unwrap_or(0.0);
        if seg_steady > 0.0 && seg_actions > 0.0 {
            let seg_miss = if let Some(m) = overgrowth::miss_probability_for_payouts(
                &seg.payouts,
                seg.actions_per_hr,
                item_id,
                seg_steady,
                take_h,
                seg_actions,
            ) {
                m
            } else if seg.is_initial_charged
                && let Some(m) = overgrowth::miss_probability_for_payouts(
                    &activity.payouts,
                    activity.actions_per_hr,
                    item_id,
                    base_rate,
                    take_h,
                    seg_actions,
                )
            {
                m
            } else {
                activity.payouts.miss_probability_scaled(
                    item_id,
                    base_rate,
                    seg_steady,
                    seg.actions_per_hr,
                    seg_actions,
                )?
            };
            total_miss *= seg_miss;
            used_model = true;
        }
        rem_h -= take_h;
    }
    used_model.then_some(total_miss.clamp(0.0, 1.0))
}

fn decrement_woodcutting_overgrowth(profile: &mut PlayerProfile, target_id: &str, seg: &Segment) {
    if !seg.hours.is_finite() || seg.hours <= 0.0 || seg.actions_per_hr <= 0.0 {
        return;
    }
    let cuts = (seg.actions_per_hr * seg.hours - 1e-8).ceil().max(0.0) as u32;
    if cuts == 0 {
        return;
    }
    if let Some(effects) = profile.woodcutting_overgrowth.get_mut(target_id) {
        effects.retain(|_, n| {
            *n = n.saturating_sub(cuts);
            *n > 0
        });
        if effects.is_empty() {
            profile.woodcutting_overgrowth.remove(target_id);
        }
    }
}

pub(super) fn rate_with_spent(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    goal: &serde_json::Value,
    charged_rate: f64,
    remaining: f64,
    duration: f64,
    spent: Option<&BTreeMap<String, f64>>,
) -> f64 {
    let Some(p) = &activity.payouts.finite_consumables else {
        return charged_rate;
    };
    if p.segments.is_empty() {
        return charged_rate;
    }
    let empty_spent = BTreeMap::new();
    let eff_spent = spent.unwrap_or(&empty_spent);
    let eff_segs = p.effective_segments(Some(catalog), eff_spent);
    let mut rem_stock = p.remaining_stock(eff_spent);
    let use_seg_overgrowth = activity.payouts.overgrowth.is_some()
        && matches!(
            goal_type(goal),
            "MelvorBase:ItemStatistic" | "MelvorBase:ActionGainItemValue"
        );

    if duration > 0.0 {
        let mut rem_h = duration;
        let mut total_prog = 0.0;
        for seg in eff_segs.iter() {
            if rem_h <= 1e-12 {
                break;
            }
            let seg_h = remaining_segment_hours(seg, &rem_stock);
            let take_h = if seg_h.is_finite() {
                rem_h.min(seg_h)
            } else {
                rem_h
            };
            if take_h <= 1e-12 {
                continue;
            }
            if !seg.is_safe {
                return 0.0;
            }
            deduct_segment_burn(seg, take_h, &mut rem_stock, None);
            let r = if seg.is_initial_charged && !use_seg_overgrowth {
                charged_rate
            } else {
                seg.goal_rate(
                    catalog,
                    &activity.target_id,
                    goal,
                    charged_rate,
                    0.0,
                    take_h,
                )
            };
            total_prog += r.max(0.0) * take_h;
            rem_h -= take_h;
        }
        return total_prog / duration;
    }

    if remaining <= 0.0 {
        for seg in eff_segs.iter() {
            let seg_h = remaining_segment_hours(seg, &rem_stock);
            if seg_h > 1e-12 || !seg_h.is_finite() {
                if !seg.is_safe {
                    return 0.0;
                }
                return if seg.is_initial_charged && !use_seg_overgrowth {
                    charged_rate
                } else {
                    seg.goal_rate(catalog, &activity.target_id, goal, charged_rate, 0.0, 0.0)
                };
            }
        }
        return charged_rate;
    }

    let mut rem_prog = remaining;
    let mut total_h = 0.0;
    for seg in eff_segs.iter() {
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        if seg_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            // Extending into an unsafe post-depletion segment is forbidden.
            return 0.0;
        }
        if seg_h.is_finite() {
            let cap_r = if use_seg_overgrowth {
                seg.goal_rate(catalog, &activity.target_id, goal, charged_rate, 0.0, seg_h)
            } else if seg.is_initial_charged {
                charged_rate
            } else {
                seg.goal_rate(
                    catalog,
                    &activity.target_id,
                    goal,
                    charged_rate,
                    rem_prog,
                    0.0,
                )
            };
            let cap = seg_h * cap_r.max(0.0);
            if rem_prog <= cap + 1e-12 {
                let mut r = if use_seg_overgrowth {
                    seg.goal_rate(
                        catalog,
                        &activity.target_id,
                        goal,
                        charged_rate,
                        rem_prog,
                        0.0,
                    )
                } else {
                    cap_r
                };
                if r <= 1e-9 && use_seg_overgrowth && cap > 1e-9 {
                    r = seg.goal_rate(
                        catalog,
                        &activity.target_id,
                        goal,
                        charged_rate,
                        rem_prog.min(cap * (1.0 - 1e-12)),
                        0.0,
                    );
                }
                if r > 1e-9 {
                    total_h += rem_prog / r;
                    rem_prog = 0.0;
                    break;
                }
            }
            deduct_segment_burn(seg, seg_h, &mut rem_stock, None);
            rem_prog -= cap;
            total_h += seg_h;
        } else {
            let r = if seg.is_initial_charged && !use_seg_overgrowth {
                charged_rate
            } else {
                seg.goal_rate(
                    catalog,
                    &activity.target_id,
                    goal,
                    charged_rate,
                    rem_prog,
                    0.0,
                )
            };
            if r > 1e-9 {
                total_h += rem_prog / r;
                rem_prog = 0.0;
                break;
            } else {
                // Finite segments cannot finish the goal and the unbuffed tail rate is zero -> unreachable.
                return 0.0;
            }
        }
    }

    if rem_prog > 1e-9 || total_h <= 0.0 {
        0.0
    } else {
        remaining / total_h
    }
}

/// Integrates supply inputs (with exact peak-starting-stock reserves) and XP rates
/// across all depletion segments covered by `hours`. Returns `Query::Unreachable` if
/// the horizon enters an unsafe post-depletion segment.
pub(super) fn blended(activity: &ActivityRate, hours: f64) -> Query<Blended> {
    let mut empty = BTreeMap::new();
    blended_with_spent_opt(None, activity, hours, &mut empty)
}

/// Like [`blended`], but accounts for finite-consumable charges already burned on prior
/// legs in `spent` and adds charges burned on this leg into `spent`.
pub(super) fn blended_with_spent(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    hours: f64,
    spent: &mut BTreeMap<String, f64>,
) -> Query<Blended> {
    blended_with_spent_opt(Some(catalog), activity, hours, spent)
}

fn blended_with_spent_opt(
    catalog: Option<&GameCatalog>,
    activity: &ActivityRate,
    hours: f64,
    spent: &mut BTreeMap<String, f64>,
) -> Query<Blended> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || !hours.is_finite() || hours <= 0.0 {
        return Query::NoProjection;
    }
    let eff_segs = p.effective_segments(catalog, spent);
    let mut rem_stock = p.remaining_stock(spent);
    let mut rem_h = hours;
    let mut total_h = 0.0;
    let mut consumed_total: BTreeMap<String, f64> = BTreeMap::new();
    let mut peak_needed: BTreeMap<String, f64> = BTreeMap::new();
    let mut minimum: BTreeMap<String, u64> = BTreeMap::new();
    let mut xp_sum = 0.0;
    let mut journal_sum = 0.0;

    for seg in eff_segs.iter() {
        if rem_h <= 1e-12 {
            break;
        }
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        let take_h = if seg_h.is_finite() {
            rem_h.min(seg_h)
        } else {
            rem_h
        };
        if take_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        deduct_segment_burn(seg, take_h, &mut rem_stock, Some(spent));
        for (id, &min_q) in &seg.inputs.minimum {
            let prev_spent = consumed_total.get(id).copied().unwrap_or(0.0);
            consumed_total.entry(id.clone()).or_default();
            let peak = peak_needed.entry(id.clone()).or_default();
            *peak = (*peak).max(prev_spent + min_q as f64);
            let start_min = ((prev_spent - 1e-8).ceil().max(0.0) as u64).saturating_add(min_q);
            let e = minimum.entry(id.clone()).or_default();
            *e = (*e).max(start_min);
        }
        for (id, &rate) in &seg.inputs.per_hour {
            let cum = consumed_total.entry(id.clone()).or_default();
            *cum += rate * take_h;
            let res_q = seg.inputs.reserve.get(id).copied().unwrap_or(0.0);
            let peak = peak_needed.entry(id.clone()).or_default();
            *peak = (*peak).max(*cum + res_q);
        }
        for (id, &res_q) in &seg.inputs.reserve {
            if !seg.inputs.per_hour.contains_key(id) {
                let cum = consumed_total.get(id).copied().unwrap_or(0.0);
                consumed_total.entry(id.clone()).or_default();
                let peak = peak_needed.entry(id.clone()).or_default();
                *peak = (*peak).max(cum + res_q);
            }
        }
        xp_sum += seg.xp_per_hr * take_h;
        journal_sum += seg.journal_xp_per_hr * take_h;
        total_h += take_h;
        rem_h -= take_h;
    }

    if total_h <= 1e-12 {
        return Query::NoProjection;
    }
    let mut reserve: BTreeMap<String, f64> = BTreeMap::new();
    for (id, peak) in peak_needed {
        let total = consumed_total.get(&id).copied().unwrap_or(0.0);
        let eff_reserve = (peak - total).max(0.0);
        if eff_reserve > 1e-12 {
            reserve.insert(id, eff_reserve);
        }
    }
    let per_hour = consumed_total
        .into_iter()
        .map(|(id, total)| (id, total / total_h))
        .collect();
    Query::Value(Blended {
        inputs: supplies::Inputs {
            per_hour,
            minimum,
            reserve,
            ..supplies::Inputs::default()
        },
        xp_per_hr: xp_sum / total_h,
        journal_xp_per_hr: journal_sum / total_h,
    })
}

/// Computes active hours required to complete `actions` (e.g., Agility course laps) across
/// finite-consumable depletion segments.
pub(super) fn hours_for_actions(activity: &ActivityRate, actions: f64) -> Query<f64> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || !actions.is_finite() || actions <= 0.0 {
        return Query::NoProjection;
    }
    let empty = BTreeMap::new();
    let eff_segs = p.effective_segments(None, &empty);
    let mut rem_stock = p.remaining_stock(&empty);
    let mut rem = actions;
    let mut total_h = 0.0;
    for seg in eff_segs.iter() {
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        if seg_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        let r = seg.actions_per_hr;
        if seg_h.is_finite() {
            let cap = seg_h * r.max(0.0);
            if rem <= cap + 1e-12 && r > 1e-9 {
                total_h += rem / r;
                return Query::Value(total_h);
            }
            deduct_segment_burn(seg, seg_h, &mut rem_stock, None);
            rem -= cap;
            total_h += seg_h;
        } else if r > 1e-9 {
            total_h += rem / r;
            return Query::Value(total_h);
        } else {
            return Query::Unreachable;
        }
    }
    Query::Unreachable
}

/// Computes active hours required to observe `count` occurrences of Astrology event `event_id`
/// across finite-consumable depletion segments.
pub(super) fn hours_for_astrology_event(
    activity: &ActivityRate,
    event_id: &str,
    count: f64,
) -> Query<f64> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || !count.is_finite() || count <= 0.0 {
        return Query::NoProjection;
    }
    let empty = BTreeMap::new();
    let eff_segs = p.effective_segments(None, &empty);
    let mut rem_stock = p.remaining_stock(&empty);
    let mut rem = count;
    let mut total_h = 0.0;
    for seg in eff_segs.iter() {
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        if seg_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        let r = seg
            .astrology_events_per_hr
            .get(event_id)
            .copied()
            .unwrap_or(0.0);
        if seg_h.is_finite() {
            let cap = seg_h * r.max(0.0);
            if rem <= cap + 1e-12 && r > 1e-9 {
                total_h += rem / r;
                return Query::Value(total_h);
            }
            deduct_segment_burn(seg, seg_h, &mut rem_stock, None);
            rem -= cap;
            total_h += seg_h;
        } else if r > 1e-9 {
            total_h += rem / r;
            return Query::Value(total_h);
        } else {
            return Query::Unreachable;
        }
    }
    Query::Unreachable
}

/// Computes active hours required to earn `xp` across finite-consumable depletion segments,
/// distinguishing absent projection from unreachable/unsafe completion.
pub(super) fn hours_for_xp(activity: &ActivityRate, xp: f64) -> Query<f64> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || !xp.is_finite() || xp <= 0.0 {
        return Query::NoProjection;
    }
    let empty = BTreeMap::new();
    let eff_segs = p.effective_segments(None, &empty);
    let mut rem_stock = p.remaining_stock(&empty);
    let mut rem = xp;
    let mut total_h = 0.0;
    for seg in eff_segs.iter() {
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        if seg_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        let r = seg.xp_per_hr;
        if seg_h.is_finite() {
            let cap = seg_h * r.max(0.0);
            if rem <= cap + 1e-12 && r > 1e-9 {
                total_h += rem / r;
                return Query::Value(total_h);
            }
            deduct_segment_burn(seg, seg_h, &mut rem_stock, None);
            rem -= cap;
            total_h += seg_h;
        } else if r > 1e-9 {
            total_h += rem / r;
            return Query::Value(total_h);
        } else {
            return Query::Unreachable;
        }
    }
    Query::Unreachable
}

/// Integrates total actions performed across `hours` over finite-consumable segments.
pub(super) fn actions_in_hours(activity: &ActivityRate, hours: f64) -> Query<f64> {
    actions_in_hours_with_spent_opt(None, activity, hours, None)
}

/// Like [`actions_in_hours`], respecting charges already burned in `spent` on earlier legs.
pub(super) fn actions_in_hours_with_spent(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    hours: f64,
    spent: Option<&BTreeMap<String, f64>>,
) -> Query<f64> {
    actions_in_hours_with_spent_opt(Some(catalog), activity, hours, spent)
}

fn actions_in_hours_with_spent_opt(
    catalog: Option<&GameCatalog>,
    activity: &ActivityRate,
    hours: f64,
    spent: Option<&BTreeMap<String, f64>>,
) -> Query<f64> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || !hours.is_finite() || hours <= 0.0 {
        return Query::NoProjection;
    }
    let empty_spent = BTreeMap::new();
    let eff_spent = spent.unwrap_or(&empty_spent);
    let eff_segs = p.effective_segments(catalog, eff_spent);
    let mut rem_stock = p.remaining_stock(eff_spent);
    let mut rem_h = hours;
    let mut actions = 0.0;
    for seg in eff_segs.iter() {
        if rem_h <= 1e-12 {
            break;
        }
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        let take_h = if seg_h.is_finite() {
            rem_h.min(seg_h)
        } else {
            rem_h
        };
        if take_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        deduct_segment_burn(seg, take_h, &mut rem_stock, None);
        actions += seg.actions_per_hr * take_h;
        rem_h -= take_h;
    }
    Query::Value(actions)
}

/// Integrates expected Astrology event counts across `hours` over finite-consumable segments,
/// respecting charges already burned in `spent` on earlier legs.
pub(super) fn astrology_events_in_hours_with_spent(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    hours: f64,
    spent: Option<&BTreeMap<String, f64>>,
) -> Query<BTreeMap<String, f64>> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || !hours.is_finite() || hours <= 0.0 {
        return Query::NoProjection;
    }
    let empty_spent = BTreeMap::new();
    let eff_spent = spent.unwrap_or(&empty_spent);
    let eff_segs = p.effective_segments(Some(catalog), eff_spent);
    let mut rem_stock = p.remaining_stock(eff_spent);
    let mut rem_h = hours;
    let mut totals: BTreeMap<String, f64> = BTreeMap::new();
    for seg in eff_segs.iter() {
        if rem_h <= 1e-12 {
            break;
        }
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        let take_h = if seg_h.is_finite() {
            rem_h.min(seg_h)
        } else {
            rem_h
        };
        if take_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        deduct_segment_burn(seg, take_h, &mut rem_stock, None);
        for (ev, &ev_hr) in &seg.astrology_events_per_hr {
            if ev_hr > 1e-6 {
                *totals.entry(ev.clone()).or_default() += ev_hr * take_h;
            }
        }
        rem_h -= take_h;
    }
    Query::Value(totals)
}

/// Integrates `(laps, hours, knowledge_gained, step_spent)` for an Astrology node-unlock leg
/// across finite-consumable depletion segments, awarding knowledge only on discrete completed
/// observations so reported laps, duration, and knowledge remain strictly consistent.
pub(super) fn astrology_leg_with_spent(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    missing_knowledge: f64,
    spent: &BTreeMap<String, f64>,
) -> Query<(u64, f64, f64, BTreeMap<String, f64>)> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || missing_knowledge <= 0.0 {
        return Query::NoProjection;
    }
    let eff_segs = p.effective_segments(Some(catalog), spent);
    let mut rem_stock = p.remaining_stock(spent);
    let mut step_spent = BTreeMap::new();
    let mut total_laps: u64 = 0;
    let mut total_h = 0.0;
    let mut total_k = 0.0;
    let mut frac_lap_done = 0.0_f64;

    for seg in eff_segs.iter() {
        let mut avail_h = remaining_segment_hours(seg, &rem_stock);
        if avail_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        if seg.actions_per_hr <= 1e-9 || seg.astrology_knowledge_per_hr <= 1e-9 {
            if !avail_h.is_finite() {
                return Query::Unreachable;
            }
            deduct_segment_burn(seg, avail_h, &mut rem_stock, Some(&mut step_spent));
            total_h += avail_h;
            continue;
        }
        let lap_h = 1.0 / seg.actions_per_hr;
        let gain_per_lap = seg.astrology_knowledge_per_hr * lap_h;

        if frac_lap_done > 1e-12 {
            let need_frac = (1.0 - frac_lap_done).max(0.0);
            let finish_h = need_frac * lap_h;
            if avail_h.is_finite() && avail_h + 1e-12 < finish_h {
                deduct_segment_burn(seg, avail_h, &mut rem_stock, Some(&mut step_spent));
                frac_lap_done = (frac_lap_done + avail_h * seg.actions_per_hr).min(1.0 - 1e-9);
                total_h += avail_h;
                continue;
            }
            deduct_segment_burn(seg, finish_h, &mut rem_stock, Some(&mut step_spent));
            total_laps += 1;
            total_h += finish_h;
            total_k += gain_per_lap;
            frac_lap_done = 0.0;
            if total_k + 1e-10 >= missing_knowledge {
                return Query::Value((total_laps, total_h, total_k, step_spent));
            }
            if avail_h.is_finite() {
                avail_h = (avail_h - finish_h).max(0.0);
            }
        }

        let rem_k = (missing_knowledge - total_k).max(0.0);
        let need_laps = (rem_k / gain_per_lap - 1e-10).ceil().max(1.0) as u64;
        if avail_h.is_finite() {
            let full_laps = (avail_h * seg.actions_per_hr + 1e-12).floor().max(0.0) as u64;
            let take_laps = need_laps.min(full_laps);
            if take_laps > 0 {
                let take_h = take_laps as f64 * lap_h;
                deduct_segment_burn(seg, take_h, &mut rem_stock, Some(&mut step_spent));
                total_laps += take_laps;
                total_h += take_h;
                total_k += take_laps as f64 * gain_per_lap;
                if total_k + 1e-10 >= missing_knowledge {
                    return Query::Value((total_laps, total_h, total_k, step_spent));
                }
                avail_h = (avail_h - take_h).max(0.0);
            }
            if avail_h > 1e-12 {
                deduct_segment_burn(seg, avail_h, &mut rem_stock, Some(&mut step_spent));
                frac_lap_done = (avail_h * seg.actions_per_hr).min(1.0 - 1e-9);
                total_h += avail_h;
            }
        } else {
            let take_h = need_laps as f64 * lap_h;
            total_laps += need_laps;
            total_h += take_h;
            total_k += need_laps as f64 * gain_per_lap;
            return Query::Value((total_laps, total_h, total_k, step_spent));
        }
    }
    Query::Unreachable
}

/// Integrates `(laps, hours, per_technique_xp_gains, step_spent)` for an Agility technique-training
/// leg targeting `deficit` XP in `target_tech` across finite-consumable depletion segments,
/// awarding technique XP only on discrete completed laps so laps, duration, and XP match the DLL.
#[allow(clippy::type_complexity)]
pub(super) fn agility_leg_for_tech_with_spent(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    target_tech: &str,
    deficit: f64,
    spent: &BTreeMap<String, f64>,
) -> Query<(u64, f64, BTreeMap<String, f64>, BTreeMap<String, f64>)> {
    let Some(p) = activity.payouts.finite_consumables.as_deref() else {
        return Query::NoProjection;
    };
    if p.segments.is_empty() || deficit <= 0.0 {
        return Query::NoProjection;
    }
    let eff_segs = p.effective_segments(Some(catalog), spent);
    let mut rem_stock = p.remaining_stock(spent);
    let mut step_spent = BTreeMap::new();
    let mut total_laps: u64 = 0;
    let mut total_h = 0.0;
    let mut gains: BTreeMap<String, f64> = BTreeMap::new();
    let mut frac_lap_done = 0.0_f64;

    let credit_laps = |seg: &Segment, count: u64, gains: &mut BTreeMap<String, f64>| {
        let lap_h = 1.0 / seg.actions_per_hr;
        let factor = count as f64 * lap_h;
        for (k, &v) in &seg.agility_technique_xp_per_hr {
            *gains.entry(k.clone()).or_default() += v * factor;
        }
    };

    for seg in eff_segs.iter() {
        let mut avail_h = remaining_segment_hours(seg, &rem_stock);
        if avail_h <= 1e-12 {
            continue;
        }
        if !seg.is_safe {
            return Query::Unreachable;
        }
        let tech_xp_hr = seg
            .agility_technique_xp_per_hr
            .get(target_tech)
            .copied()
            .unwrap_or(0.0);
        if seg.actions_per_hr <= 1e-9 || tech_xp_hr <= 1e-9 {
            if !avail_h.is_finite() {
                return Query::Unreachable;
            }
            deduct_segment_burn(seg, avail_h, &mut rem_stock, Some(&mut step_spent));
            total_h += avail_h;
            continue;
        }
        let lap_h = 1.0 / seg.actions_per_hr;
        let gain_per_lap = tech_xp_hr * lap_h;

        if frac_lap_done > 1e-12 {
            let need_frac = (1.0 - frac_lap_done).max(0.0);
            let finish_h = need_frac * lap_h;
            if avail_h.is_finite() && avail_h + 1e-12 < finish_h {
                deduct_segment_burn(seg, avail_h, &mut rem_stock, Some(&mut step_spent));
                frac_lap_done = (frac_lap_done + avail_h * seg.actions_per_hr).min(1.0 - 1e-9);
                total_h += avail_h;
                continue;
            }
            deduct_segment_burn(seg, finish_h, &mut rem_stock, Some(&mut step_spent));
            total_laps += 1;
            total_h += finish_h;
            credit_laps(seg, 1, &mut gains);
            frac_lap_done = 0.0;
            if gains.get(target_tech).copied().unwrap_or(0.0) + 1e-9 >= deficit {
                return Query::Value((total_laps, total_h, gains, step_spent));
            }
            if avail_h.is_finite() {
                avail_h = (avail_h - finish_h).max(0.0);
            }
        }

        let got = gains.get(target_tech).copied().unwrap_or(0.0);
        let rem_xp = (deficit - got).max(0.0);
        let need_laps = (rem_xp / gain_per_lap - 1e-9).ceil().max(1.0) as u64;
        if avail_h.is_finite() {
            let full_laps = (avail_h * seg.actions_per_hr + 1e-12).floor().max(0.0) as u64;
            let take_laps = need_laps.min(full_laps);
            if take_laps > 0 {
                let take_h = take_laps as f64 * lap_h;
                deduct_segment_burn(seg, take_h, &mut rem_stock, Some(&mut step_spent));
                total_laps += take_laps;
                total_h += take_h;
                credit_laps(seg, take_laps, &mut gains);
                if gains.get(target_tech).copied().unwrap_or(0.0) + 1e-9 >= deficit {
                    return Query::Value((total_laps, total_h, gains, step_spent));
                }
                avail_h = (avail_h - take_h).max(0.0);
            }
            if avail_h > 1e-12 {
                deduct_segment_burn(seg, avail_h, &mut rem_stock, Some(&mut step_spent));
                frac_lap_done = (avail_h * seg.actions_per_hr).min(1.0 - 1e-9);
                total_h += avail_h;
            }
        } else {
            let take_h = need_laps as f64 * lap_h;
            total_laps += need_laps;
            total_h += take_h;
            credit_laps(seg, need_laps, &mut gains);
            return Query::Value((total_laps, total_h, gains, step_spent));
        }
    }
    Query::Unreachable
}

/// Debits finite `Deplete` consumable charges burned during a committed planned step
/// across all visited depletion segments from `profile` so subsequent planned mastery
/// tasks reflect the exact reduced stocks. Returns `(changed, per_item_pool_debits)`.
pub(super) fn advance(
    profile: &mut PlayerProfile,
    skill_id: &str,
    activity: &ActivityRate,
    hours: f64,
) -> (bool, BTreeMap<String, u64>) {
    let mut empty = BTreeMap::new();
    advance_with_spent_opt(None, profile, skill_id, activity, hours, &mut empty)
}

/// Like [`advance`], tracking cumulative `spent` charges across multi-leg training steps
/// whose projections were all built from the same pre-task profile snapshot.
pub(super) fn advance_with_spent(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    skill_id: &str,
    activity: &ActivityRate,
    hours: f64,
    spent: &mut BTreeMap<String, f64>,
) -> (bool, BTreeMap<String, u64>) {
    advance_with_spent_opt(Some(catalog), profile, skill_id, activity, hours, spent)
}

fn advance_with_spent_opt(
    catalog: Option<&GameCatalog>,
    profile: &mut PlayerProfile,
    skill_id: &str,
    activity: &ActivityRate,
    hours: f64,
    spent: &mut BTreeMap<String, f64>,
) -> (bool, BTreeMap<String, u64>) {
    let Some(p) = &activity.payouts.finite_consumables else {
        return (false, BTreeMap::new());
    };
    if hours <= 0.0 || p.segments.is_empty() {
        return (false, BTreeMap::new());
    }

    let eff_segs = p.effective_segments(catalog, spent);
    let mut rem_stock = p.remaining_stock(spent);
    let mut rem_h = hours;
    let mut burned: BTreeMap<String, f64> = BTreeMap::new();
    for seg in eff_segs.iter() {
        if rem_h <= 1e-12 {
            break;
        }
        let seg_h = remaining_segment_hours(seg, &rem_stock);
        let take_h = if seg_h.is_finite() {
            rem_h.min(seg_h)
        } else {
            rem_h
        };
        if take_h > 0.0 {
            deduct_segment_burn(seg, take_h, &mut rem_stock, Some(&mut burned));
            rem_h -= take_h;
        }
    }
    for (id, &qty) in &burned {
        *spent.entry(id.clone()).or_default() += qty;
    }

    let mut changed = false;
    let mut debits: BTreeMap<String, u64> = BTreeMap::new();
    for (id, total_burned) in burned {
        if id == ASTRO_BONUS_KEY {
            let used = (total_burned - 1e-8).ceil().max(0.0) as i64;
            if used > 0
                && let Some(active) = profile.active_astrology_bonus_event.as_mut()
                && active.is_activated
            {
                active.charges_left = active.charges_left.saturating_sub(used);
                if active.charges_left <= 0 {
                    profile.active_astrology_bonus_event = None;
                }
                changed = true;
            }
            continue;
        }
        if id == RARE_BONUS_KEY {
            let ticks = (total_burned * crate::stats::RARE_EVENT_TIMER_TICKS as f64).round() as u64;
            if ticks > 0 && profile.active_rare_bonus_events.contains_key(skill_id) {
                crate::skills::events::BonusUpdate::RareTicks(skill_id.to_owned(), ticks)
                    .apply(profile);
                changed = true;
            }
            continue;
        }
        let used = (total_burned - 1e-8).ceil().max(0.0) as u64;
        if used == 0 {
            continue;
        }
        let prev_cons = profile.owned_pool.consumable_quantity(&id);
        let prev_bank = profile.owned_pool.bank_quantity(&id);
        if prev_cons > 0 {
            profile
                .owned_pool
                .set_consumable_quantity(&id, prev_cons.saturating_sub(used));
            changed = true;
        }
        if prev_bank > 0 {
            profile
                .owned_pool
                .set_bank_quantity(&id, prev_bank.saturating_sub(used));
            changed = true;
        }
        let pool_debit = used.min(prev_cons.max(prev_bank));
        if pool_debit > 0 {
            let entry = debits.entry(id.clone()).or_default();
            *entry = entry.saturating_add(pool_debit);
        }
        for lo in profile.skill_loadouts.values_mut() {
            let mut dec = |slot: &mut Option<mi2_data::profile::ConsumableSlotConfig>| {
                if let Some(s) = slot
                    && s.enabled
                    && s.item_id == id
                    && s.depletion_mode == DepletionMode::Deplete
                    && let Some(q) = s.quantity_override.as_mut()
                {
                    *q = q.saturating_sub(used);
                    changed = true;
                }
            };
            dec(&mut lo.potion);
            dec(&mut lo.bait);
            dec(&mut lo.trap);
            dec(&mut lo.food);
            dec(&mut lo.ammo);
            for slot in lo.extra_consumables.values_mut() {
                if slot.enabled
                    && slot.item_id == id
                    && slot.depletion_mode == DepletionMode::Deplete
                    && let Some(q) = slot.quantity_override.as_mut()
                {
                    *q = q.saturating_sub(used);
                    changed = true;
                }
            }
        }
    }
    (changed, debits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_seg(hours: f64, is_safe: bool, rate: f64, reserve: f64, xp_per_hr: f64) -> Segment {
        let mut inputs = supplies::Inputs::default();
        inputs.per_hour.insert("ore".into(), rate);
        if reserve > 0.0 {
            inputs.reserve.insert("ore".into(), reserve);
        }
        Segment {
            hours,
            is_safe,
            burn_per_hour: Vec::new(),
            reserved_for_later: Vec::new(),
            is_initial_charged: false,
            requires_prev_active: false,
            inputs,
            xp_per_hr,
            journal_xp_per_hr: 0.0,
            actions_per_hr: 100.0,
            outputs_per_hr: 100.0,
            cooked_per_hr: None,
            catches_per_hr: 0.0,
            instant_or_skip_per_hr: 0.0,
            woodcutting_damage_per_hr: 0.0,
            preservation_per_hr: 0.0,
            preserved_per_hr: BTreeMap::new(),
            items_per_hr: BTreeMap::new(),
            sacrificed_per_hr: Vec::new(),
            astrology_knowledge_per_hr: 0.0,
            astrology_events_per_hr: BTreeMap::new(),
            agility_technique_xp_per_hr: HashMap::new(),
            payouts: payout::Payouts::default(),
        }
    }

    #[test]
    fn r09_f2_set_quantity_override_patches_bare_toolbelt_consumable() {
        let mut lo = SkillLoadout::default();
        lo.toolbelt
            .insert("MelvorBase:AstrologySlot".into(), "test:BareCharm".into());
        let patched = set_quantity_override_for_id(&lo, "test:BareCharm", 4);
        let slot = patched
            .extra_consumables
            .get("MelvorBase:AstrologySlot")
            .expect("bare toolbelt entry must materialize into extra_consumables");
        assert!(slot.enabled);
        assert_eq!(slot.item_id, "test:BareCharm");
        assert_eq!(slot.depletion_mode, DepletionMode::Deplete);
        assert_eq!(slot.quantity_override, Some(4));
    }

    #[test]
    fn blended_reserve_does_not_overstate_peak_stock_across_segments() {
        // Segment 0 (0.01h, 1 action preserved): consumes 0 ore, needs reserve 1.
        // Segment 1 (unbuffed tail, 0.99h = 99 actions): consumes 100 ore/hr = 99 ore, reserve 0.
        // Peak starting stock across the 1.0h run is max(0+1, 99+0) = 99, so effective reserve = 0.
        let mut act = ActivityRate::default();
        act.payouts.finite_consumables = Some(Box::new(Projection {
            initial_stock: BTreeMap::new(),
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
            segments: vec![
                mk_seg(0.01, true, 0.0, 1.0, 1000.0),
                mk_seg(f64::INFINITY, true, 100.0, 0.0, 1000.0),
            ],
        }));
        let Query::Value(bl) = blended(&act, 1.0) else {
            panic!("expected blended value");
        };
        let total = bl.inputs.per_hour["ore"] * 1.0;
        let res = bl.inputs.reserve.get("ore").copied().unwrap_or(0.0);
        assert!(
            (total - 99.0).abs() < 1e-9,
            "expected 99 consumed, got {total}"
        );
        assert!(
            res.abs() < 1e-9,
            "expected 0 effective reserve (peak=99, not 100), got {res}"
        );

        // Over only the 0.01h preserved prefix, reserve must stay 1.0.
        let Query::Value(prefix) = blended(&act, 0.01) else {
            panic!("expected prefix value");
        };
        assert!((prefix.inputs.reserve.get("ore").copied().unwrap_or(0.0) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn unsafe_post_depletion_segment_rejects_horizons_crossing_depletion() {
        let mut act = ActivityRate::default();
        act.payouts.finite_consumables = Some(Box::new(Projection {
            initial_stock: BTreeMap::new(),
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
            segments: vec![
                mk_seg(0.5, true, 10.0, 0.0, 1000.0),
                mk_seg(f64::INFINITY, false, 10.0, 0.0, 1000.0),
            ],
        }));
        assert!(matches!(blended(&act, 0.4), Query::Value(_)));
        assert!(matches!(blended(&act, 0.6), Query::Unreachable));
        assert!(matches!(hours_for_xp(&act, 400.0), Query::Value(_)));
        assert!(matches!(hours_for_xp(&act, 600.0), Query::Unreachable));
    }

    #[test]
    fn agility_leg_awards_discrete_whole_laps_across_fractional_depletion_boundary() {
        // Segment 0 runs 0.306 of a lap at 420 laps/hr (19 tech XP/lap), then depletes.
        // Segment 1 (tail) runs at 385 laps/hr (19 tech XP/lap).
        // For deficit 705 XP (38 whole laps = 722 XP), reported laps must be 38,
        // technique XP must equal 38 * 19 = 722.0 (NOT 37.306 * 19 = 708.82),
        // and hours must equal (0.306 / 420) + (0.694 + 37.0) / 385.
        let mut s0 = mk_seg(0.306 / 420.0, true, 0.0, 0.0, 1000.0);
        s0.actions_per_hr = 420.0;
        s0.burn_per_hour = vec![("pot".into(), 1.0 / s0.hours)];
        s0.agility_technique_xp_per_hr
            .insert("MelvorBase:Climbing".into(), 420.0 * 19.0);
        let mut s1 = mk_seg(f64::INFINITY, true, 0.0, 0.0, 900.0);
        s1.actions_per_hr = 385.0;
        s1.agility_technique_xp_per_hr
            .insert("MelvorBase:Climbing".into(), 385.0 * 19.0);
        let mut act = ActivityRate::default();
        act.payouts.finite_consumables = Some(Box::new(Projection {
            initial_stock: BTreeMap::from([("pot".into(), 1.0)]),
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
            segments: vec![s0, s1],
        }));
        let cat = GameCatalog::default();
        let Query::Value((laps, hours, gains, spent)) = agility_leg_for_tech_with_spent(
            &cat,
            &act,
            "MelvorBase:Climbing",
            705.0,
            &BTreeMap::new(),
        ) else {
            panic!("expected discrete lap value");
        };
        assert_eq!(laps, 38, "must complete exactly 38 whole laps");
        let got_xp = gains["MelvorBase:Climbing"];
        assert!(
            (got_xp - 38.0 * 19.0).abs() < 1e-9,
            "38 laps at 19 XP/lap must credit exactly 722.0 XP (got {got_xp})"
        );
        let expected_h = (0.306 / 420.0) + ((1.0 - 0.306) + 37.0) / 385.0;
        assert!(
            (hours - expected_h).abs() < 1e-9,
            "hours must match 0.306 charged lap + 37.694 unbuffed laps (got {hours}, expected {expected_h})"
        );
        assert!(
            (spent.get("pot").copied().unwrap_or(0.0) - 1.0).abs() < 1e-9,
            "must record 1.0 burned potion charge"
        );
    }

    #[test]
    fn incidental_helpers_with_spent_do_not_replay_exhausted_charged_prefix() {
        let mut s0 = mk_seg(1.0, true, 0.0, 0.0, 1000.0);
        s0.actions_per_hr = 200.0;
        s0.burn_per_hour = vec![("astro_pot".into(), 1.0)];
        s0.astrology_events_per_hr
            .insert("MelvorBase:Starfall".into(), 10.0);
        let mut s1 = mk_seg(f64::INFINITY, true, 0.0, 0.0, 800.0);
        s1.actions_per_hr = 100.0;
        s1.astrology_events_per_hr
            .insert("MelvorBase:Starfall".into(), 4.0);
        let mut act = ActivityRate {
            actions_per_hr: 200.0,
            ..ActivityRate::default()
        };
        act.payouts.finite_consumables = Some(Box::new(Projection {
            initial_stock: BTreeMap::from([("astro_pot".into(), 1.0)]),
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
            segments: vec![s0, s1],
        }));

        // After Leg 1 burns 1.0 charge, Leg 2 must use ONLY the unbuffed tail rates.
        let spent = BTreeMap::from([("astro_pot".into(), 1.0)]);
        let cat = GameCatalog::default();
        let Query::Value(laps) = actions_in_hours_with_spent(&cat, &act, 1.0, Some(&spent)) else {
            panic!("expected laps value");
        };
        assert!(
            (laps - 100.0).abs() < 1e-9,
            "exhausted leg 2 must credit 100 unbuffed laps, not 200 charged laps (got {laps})"
        );
        let Query::Value(events) =
            astrology_events_in_hours_with_spent(&cat, &act, 1.0, Some(&spent))
        else {
            panic!("expected astrology events value");
        };
        let sf = events.get("MelvorBase:Starfall").copied().unwrap_or(0.0);
        assert!(
            (sf - 4.0).abs() < 1e-9,
            "exhausted leg 2 must credit 4 unbuffed Starfall events, not 10 charged events (got {sf})"
        );
        let goal = serde_json::json!({
            "Type": "MelvorBase:AstrologyEventStatistic",
            "Data": { "Event": "MelvorBase:Starfall", "Value": 20 }
        });
        let r = rate_with_spent(
            &GameCatalog::default(),
            &act,
            &goal,
            10.0,
            0.0,
            1.0,
            Some(&spent),
        );
        assert!(
            (r - 4.0).abs() < 1e-9,
            "rate_with_spent on exhausted leg 2 must return 4.0, not 10.0 (got {r})"
        );
    }

    #[test]
    fn agility_course_table_selects_exact_partial_laps_and_exhausted_tail_rate() {
        // Multi-consumable 3-obstacle course (2 consumables, each burning 3 charges/lap):
        // - full (inf, inf): 310t
        // - partial (2, 2): 331t (burns 2, 2)
        // - partial (1, 1): 350t (burns 1, 1)
        // - unbuffed tail (0, 0): 360t
        // Starting with 2 of each, after Leg 1 spends 1 of each (rem=[1,1]),
        // Leg 2 must use exact 350t (NOT 0.5*331 + 0.5*360 = 345.5t!).
        // And after Leg 2 spends the last charge (rem=[0,0]), Leg 3 must use the unbuffed
        // tail's incidental rate (NOT charged_rate at segment index 0!).
        let mk_agil = |ticks: f64, b_pot: f64, b_sheet: f64, is_init: bool, finite: bool| {
            let h = ticks / 216_000.0;
            let mut s = mk_seg(
                if finite { h } else { f64::INFINITY },
                true,
                0.0,
                0.0,
                1000.0,
            );
            s.actions_per_hr = 1.0 / h;
            s.is_initial_charged = is_init;
            if b_pot > 0.0 {
                s.burn_per_hour.push(("pot".into(), b_pot / h));
            }
            if b_sheet > 0.0 {
                s.burn_per_hour.push(("sheet".into(), b_sheet / h));
            }
            s.agility_technique_xp_per_hr
                .insert("MelvorBase:Climbing".into(), 20.0 / h);
            s
        };
        let full = mk_agil(310.0, 3.0, 3.0, true, false);
        let p22 = mk_agil(331.0, 2.0, 2.0, false, true);
        let p11 = mk_agil(350.0, 1.0, 1.0, false, true);
        let tail = mk_agil(360.0, 0.0, 0.0, false, false);
        let mut act = ActivityRate::default();
        act.payouts.finite_consumables = Some(Box::new(Projection {
            initial_stock: BTreeMap::from([("pot".into(), 2.0), ("sheet".into(), 2.0)]),
            segments: vec![p22.clone(), tail.clone()],
            agility_course_table: Some(Box::new(AgilityCourseTable {
                consumable_ids: vec!["pot".into(), "sheet".into()],
                max_lap_burn: vec![3, 3],
                full_laps_by_mask: BTreeMap::from([(0b11, (full, vec![3.0, 3.0]))]),
                partial_laps: BTreeMap::from([(vec![1, 1], p11), (vec![2, 2], p22)]),
                tail_seg: tail,
            })),
            agility_bonus_replay: None,
            astrology_replay: None,
        }));
        let cat = GameCatalog::default();
        let spent_1 = BTreeMap::from([("pot".into(), 1.0), ("sheet".into(), 1.0)]);
        let Query::Value((laps, hours, _, _)) =
            agility_leg_for_tech_with_spent(&cat, &act, "MelvorBase:Climbing", 20.0, &spent_1)
        else {
            panic!("expected value");
        };
        assert_eq!(laps, 1);
        let got_ticks = hours * 216_000.0;
        assert!(
            (got_ticks - 350.0).abs() < 1e-6,
            "1 remaining of each on multi-consumable course must take exact 350 ticks (got {got_ticks:.3})"
        );

        // Fully depleted leg (rem=[0,0]): rate_with_spent must return tail's unbuffed
        // actions_per_hr (216000/360 = 600), NEVER charged_rate (216000/310 = 696.77).
        let spent_all = BTreeMap::from([("pot".into(), 2.0), ("sheet".into(), 2.0)]);
        let goal = serde_json::json!({
            "Type": "MelvorBase:AgilityCourseStatistic",
            "Data": { "Course": "MelvorBase:Climb2", "Value": 10 }
        });
        let charged_rate = 216_000.0 / 310.0;
        let tail_rate = 216_000.0 / 360.0;
        let got_rate = rate_with_spent(
            &GameCatalog::default(),
            &act,
            &goal,
            charged_rate,
            0.0,
            360.0 / 216_000.0,
            Some(&spent_all),
        );
        assert!(
            (got_rate - tail_rate).abs() < 1e-6,
            "depleted Agility leg must use unbuffed tail rate {tail_rate:.3}, not charged_rate {charged_rate:.3} (got {got_rate:.3})"
        );

        // v8 P1 #1: When an earlier leg exhausted a rare bonus event (`RARE_BONUS_KEY`) while
        // leaving 1 potion charge, Climb2 must use `agility_course_table`'s post-bonus exact
        // partial lap (350t) instead of falling through to the 360t unbuffed tail!
        let mut act_rare = act.clone();
        if let Some(p) = act_rare.payouts.finite_consumables.as_deref_mut() {
            p.initial_stock
                .insert(RARE_BONUS_KEY.to_string(), 1.0 / 3_600.0);
            // Simulate a static segment 0 that required BOTH pot and RARE_BONUS_KEY.
            if let Some(s0) = p.segments.first_mut() {
                s0.burn_per_hour.push((RARE_BONUS_KEY.to_string(), 60.0));
            }
        }
        let spent_after_jump1 = BTreeMap::from([
            ("pot".into(), 1.0),
            ("sheet".into(), 1.0),
            (RARE_BONUS_KEY.to_string(), 1.0 / 3_600.0),
        ]);
        let Query::Value((laps_r, hours_r, _, step_spent_r)) = agility_leg_for_tech_with_spent(
            &cat,
            &act_rare,
            "MelvorBase:Climbing",
            20.0,
            &spent_after_jump1,
        ) else {
            panic!("expected post-rare-bonus exact partial lap");
        };
        assert_eq!(laps_r, 1);
        let ticks_r = hours_r * 216_000.0;
        assert!(
            (ticks_r - 350.0).abs() < 1e-6,
            "v8 P1 #1: after earlier leg exhausts AgilityAurora and 1 potion, Climb2 must use remaining potion (350t), not 360t tail (got {ticks_r:.3}t)"
        );
        assert!(
            (step_spent_r.get("pot").copied().unwrap_or(0.0) - 1.0).abs() < 1e-6,
            "v8 P1 #1: Climb2 must spend the final potion charge"
        );
    }

    #[test]
    fn v11_agility_replay_records_exact_unrounded_potion_debit_when_potion_extends_lap() {
        let path = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".cache/melvor-idle-2-calc/MelvorBase.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(catalog) = mi2_data::load_catalog_from_str(&raw, "MelvorBase.json", HashMap::new())
        else {
            return;
        };
        let mut p = PlayerProfile::default();
        for (skill, lv) in [
            ("MelvorBase:Agility", 50u32),
            ("MelvorBase:Cooking", 15),
            ("MelvorBase:Hitpoints", 99),
        ] {
            p.skills.insert(
                skill.into(),
                mi2_data::profile::SkillProgress {
                    level: lv,
                    xp: crate::skills::standard_xp_for_level(lv),
                },
            );
        }
        p.owned_pool.set_bank_quantity("MelvorBase:Shrimp", 10_000);
        p.owned_pool
            .set_consumable_quantity("MelvorBase:Shrimp", 10_000);
        p.owned_pool
            .set_consumable_quantity("MelvorBase:SuperAgilityPotionP2B", 2);
        p.agility_techniques.insert(
            "MelvorBase:Jumping".into(),
            mi2_data::profile::AgilityTechniqueProgress {
                level: 6,
                xp: crate::skills::agility_technique_xp_for_level(6),
            },
        );
        p.agility_techniques.insert(
            "MelvorBase:Climbing".into(),
            mi2_data::profile::AgilityTechniqueProgress {
                level: 6,
                xp: crate::skills::agility_technique_xp_for_level(6),
            },
        );
        p.agility_techniques.insert(
            "MelvorBase:Evading".into(),
            mi2_data::profile::AgilityTechniqueProgress {
                level: 3,
                xp: crate::skills::agility_technique_xp_for_level(3),
            },
        );
        p.active_rare_bonus_events.insert(
            "MelvorBase:Agility".into(),
            mi2_data::profile::ActiveRareBonusEvent {
                event_id: "MelvorBase:AgilityAurora".into(),
                charges_left: 1,
                is_activated: true,
            },
        );
        // Jump1 takes 311t -> set initial Aurora to 311 + 322 = 633 ticks remaining so after
        // Jump1 spends 1 potion + 311 ticks, Climb2 arrives with 1 potion + 322 ticks!
        p.rare_bonus_timer_ticks
            .insert("MelvorBase:Agility".into(), 3_600 - (311 + 322));
        let lo = SkillLoadout {
            potion: Some(mi2_data::profile::ConsumableSlotConfig::new(
                "MelvorBase:SuperAgilityPotionP2B",
                mi2_data::profile::DepletionMode::Deplete,
            )),
            food: Some(mi2_data::profile::ConsumableSlotConfig::new(
                "MelvorBase:Shrimp",
                mi2_data::profile::DepletionMode::Infinite,
            )),
            ..Default::default()
        };
        let sa = SkillActionTarget::Agility {
            course_id: "MelvorBase:Climb2".into(),
            path_id: "MelvorBase:Climb2SimplePath".into(),
        };
        let sim_cfg = SkillSimConfig {
            stop_condition: StopCondition::DurationHours(1.0),
            progression_mode: crate::skills::ProgressionMode::FrozenSnapshot,
            ..Default::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
        let init_res = simulate_skill_trial(&catalog, &p, &lo, &sa, &sim_cfg, &mut rng);
        let (_, proj) = build_projection(
            &catalog,
            &p,
            &lo,
            &sa,
            "MelvorBase:Agility",
            "MelvorBase:Climb2",
            &init_res,
            &sim_cfg,
            1,
            true,
            &[],
            |_, _| true,
        )
        .expect("projection");
        let mut act = ActivityRate::default();
        act.payouts.finite_consumables = Some(proj);

        let spent_after_jump1 = BTreeMap::from([
            ("MelvorBase:SuperAgilityPotionP2B".to_string(), 1.0),
            (RARE_BONUS_KEY.to_string(), 311.0 / 3_600.0),
        ]);
        let Query::Value((laps, hours, _, step_spent)) = agility_leg_for_tech_with_spent(
            &catalog,
            &act,
            "MelvorBase:Climbing",
            1.0,
            &spent_after_jump1,
        ) else {
            panic!("expected Climb2 replay value");
        };
        assert_eq!(laps, 1);
        let got_ticks = hours * 216_000.0;
        assert!(
            (got_ticks - 339.0).abs() < 1e-6,
            "Climb2 with 1 potion + 322 Aurora ticks must take exact 339t (got {got_ticks:.4}t)"
        );
        let pot_spent = step_spent
            .get("MelvorBase:SuperAgilityPotionP2B")
            .copied()
            .unwrap_or(0.0);
        assert!(
            (pot_spent - 1.0).abs() < 1e-6,
            "v11 unrounded step_spent must debit exact 1.0 potion, NOT 0.94985 (got {pot_spent:.6})"
        );
        let rare_spent_ticks = step_spent.get(RARE_BONUS_KEY).copied().unwrap_or(0.0) * 3_600.0;
        assert!(
            (rare_spent_ticks - 322.0).abs() < 1e-5,
            "v11 unrounded step_spent must drain exact 322 Aurora ticks (got {rare_spent_ticks:.4})"
        );
    }

    /// v15 verification: `AstrologyReplay` memoization cache must serve identical
    /// `(constellation, remaining_stock)` replay queries from cache without re-simulating.
    #[test]
    fn v15_astrology_replay_cache_records_hits_on_identical_remaining_stock() {
        let Some(raw) =
            std::fs::read_to_string("/home/aaron/.cache/melvor-idle-2-calc/MelvorBase.json").ok()
        else {
            return;
        };
        let catalog = mi2_data::load_catalog_from_str(&raw, "MelvorBase.json", HashMap::new())
            .expect("live catalog");
        let mut profile = PlayerProfile::default();
        for sid in catalog.skills.keys() {
            profile.skills.insert(
                sid.clone(),
                mi2_data::profile::SkillProgress {
                    level: 99,
                    xp: crate::skills::standard_xp_for_level(99),
                },
            );
        }
        profile
            .owned_pool
            .set_consumable_quantity("MelvorBase:SuperAstrologyPotionP2B", 500);
        let loadout = mi2_data::profile::SkillLoadout {
            potion: Some(mi2_data::ConsumableSlotConfig::new(
                "MelvorBase:SuperAstrologyPotionP2B",
                mi2_data::DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        profile
            .skill_loadouts
            .insert("MelvorBase:Astrology".into(), loadout.clone());
        let terra = SkillActionTarget::Astrology {
            constellation_id: "MelvorBase:Terra".into(),
        };
        let sim_cfg = SkillSimConfig {
            progression_mode: crate::skills::ProgressionMode::FrozenSnapshot,
            ..Default::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let init_res =
            simulate_skill_trial(&catalog, &profile, &loadout, &terra, &sim_cfg, &mut rng);
        let (_, proj) = build_projection(
            &catalog,
            &profile,
            &loadout,
            &terra,
            "MelvorBase:Astrology",
            "MelvorBase:Terra",
            &init_res,
            &sim_cfg,
            42,
            false,
            &[],
            |_, _| true,
        )
        .expect("Terra finite projection");

        let spent_100 = BTreeMap::from([("MelvorBase:SuperAstrologyPotionP2B".to_string(), 100.0)]);
        let segs_first = proj.effective_segments(Some(&catalog), &spent_100);
        let segs_second = proj.effective_segments(Some(&catalog), &spent_100);
        assert_eq!(segs_first.len(), segs_second.len());
        let replay = proj.astrology_replay.as_deref().expect("astrology_replay");
        assert_eq!(
            replay.cache.lock().unwrap().len(),
            1,
            "expected exactly 1 cached remaining-stock entry"
        );
        assert_eq!(
            replay.cache_hits.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "second identical remaining-stock replay must hit AstrologyReplay.cache"
        );
    }

    #[test]
    fn w6_p2_1_slot_available_stock_includes_food_override() {
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("test:BonusPie", 100);
        let mut slot =
            mi2_data::profile::ConsumableSlotConfig::new("test:BonusPie", DepletionMode::Deplete);
        slot.quantity_override = Some(3);
        let loadout = SkillLoadout {
            food: Some(slot),
            ..Default::default()
        };
        assert_eq!(
            slot_available_stock(&profile, &loadout, "test:BonusPie"),
            3,
            "slot_available_stock must honor food slot quantity_override"
        );
    }

    #[test]
    fn w6_p2_2_blended_minimum_accounts_for_prior_segment_spend() {
        let mut seg0 = mk_seg(0.5, true, 20.0, 0.0, 1000.0);
        seg0.inputs.minimum.clear();
        let mut seg1 = mk_seg(0.5, true, 0.0, 0.0, 1000.0);
        seg1.inputs.per_hour.clear();
        seg1.inputs.reserve.clear();
        seg1.inputs.minimum.insert("ore".into(), 2);

        let mut act = ActivityRate::default();
        act.payouts.finite_consumables = Some(Box::new(Projection {
            initial_stock: BTreeMap::new(),
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
            segments: vec![seg0, seg1],
        }));

        let Query::Value(bl) = blended(&act, 1.0) else {
            panic!("expected blended value");
        };
        let spent = bl.inputs.per_hour["ore"] * 1.0;
        let res = bl.inputs.reserve.get("ore").copied().unwrap_or(0.0);
        let min = bl.inputs.minimum.get("ore").copied().unwrap_or(0);
        assert!(
            (spent - 10.0).abs() < 1e-9,
            "expected 10 spent, got {spent}"
        );
        assert!(
            (spent + res - 12.0).abs() < 1e-9,
            "expected startup stock 12 (10 prior spend + 2 gate), got spent={spent}, res={res}"
        );
        assert_eq!(min, 12, "expected combined minimum 12, got {min}");
    }

    #[test]
    fn w6_p2_4_advance_decrements_quantity_override_across_all_skill_loadouts() {
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("test:SharedPot", 20);
        let mut pot =
            mi2_data::profile::ConsumableSlotConfig::new("test:SharedPot", DepletionMode::Deplete);
        pot.quantity_override = Some(5);
        profile.skill_loadouts.insert(
            "MelvorBase:Smithing".into(),
            SkillLoadout {
                potion: Some(pot.clone()),
                ..Default::default()
            },
        );
        profile.skill_loadouts.insert(
            "MelvorBase:Woodcutting".into(),
            SkillLoadout {
                potion: Some(pot),
                ..Default::default()
            },
        );

        let mut seg = mk_seg(1.0, true, 0.0, 0.0, 1000.0);
        seg.burn_per_hour.push(("test:SharedPot".into(), 3.0));
        let mut act = ActivityRate::default();
        act.payouts.finite_consumables = Some(Box::new(Projection {
            initial_stock: BTreeMap::from([("test:SharedPot".into(), 5.0)]),
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
            segments: vec![seg],
        }));

        let (changed, debits) = advance(&mut profile, "MelvorBase:Smithing", &act, 1.0);
        assert!(changed);
        assert_eq!(debits.get("test:SharedPot").copied(), Some(3));
        assert_eq!(
            profile.skill_loadouts["MelvorBase:Smithing"]
                .potion
                .as_ref()
                .and_then(|p| p.quantity_override),
            Some(2),
            "active skill loadout quantity_override must decrement"
        );
        assert_eq!(
            profile.skill_loadouts["MelvorBase:Woodcutting"]
                .potion
                .as_ref()
                .and_then(|p| p.quantity_override),
            Some(2),
            "other skill loadouts sharing the same Deplete item must also decrement quantity_override"
        );
    }
}
