//! A Slayer task can change kits between enemies. Retain per-item use and
//! actual debits separately from the totals used in a combat rate report.
use super::*;
use crate::combat::{
    CombatTrialOutcome, SlayerStopCondition, project_slayer_outcome, slayer::run_slayer_with_debits,
};

pub(super) fn enemy_kits<'a>(
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    target: &ChainTarget,
    ignore_unlock_requirements: bool,
) -> impl Iterator<Item = &'a SkillLoadout> {
    let master = match target {
        ChainTarget::Combat(CombatTarget::SlayerMaster(id)) => catalog.slayer_masters.get(id),
        _ => None,
    };
    let global_skips = &profile.slayer_preferences.global_skip_enemies;
    let master_cfg = master.and_then(|m| profile.slayer_preferences.masters.get(&m.id));
    let master_area_enemies: BTreeSet<&str> = master
        .into_iter()
        .flat_map(|m| &m.areas)
        .filter_map(|id| catalog.combat_areas.get(id))
        .flat_map(|area| area.enemies.iter().map(String::as_str))
        .collect();
    let max_blocks = match master {
        Some(m) if !m.block_slots.is_empty() => {
            if ignore_unlock_requirements {
                m.block_slots.len()
            } else {
                m.block_slots
                    .iter()
                    .filter(|slot| {
                        slot.unlock_requirements.is_empty()
                            || mi2_data::requirements::evaluate_requirements(
                                &slot.unlock_requirements,
                                profile,
                                catalog,
                            )
                            .is_unlocked()
                    })
                    .count()
            }
        }
        _ => master_cfg.map_or(0, |c| c.blocked_enemies.len()),
    };
    let mut blocked_effective: BTreeSet<String> = BTreeSet::new();
    if let Some(cfg) = master_cfg {
        for eid in &cfg.blocked_enemies {
            if !master_area_enemies.contains(eid.as_str()) {
                continue;
            }
            if blocked_effective.len() < max_blocks {
                blocked_effective.insert(eid.clone());
            }
        }
    }
    let is_demo = profile.is_demo;
    let has_non_skipped = master_area_enemies.iter().any(|id| {
        !blocked_effective.contains(*id)
            && !global_skips.contains(*id)
            && !(is_demo
                && catalog.enemies.get(*id).is_some_and(|e| {
                    e.requirements.iter().any(|r| {
                        matches!(r.kind, mi2_data::requirements::RequirementKind::DemoLocked)
                    })
                }))
    });
    let keep_skipped = !has_non_skipped || master.is_some_and(|m| m.reroll_cost.quantity > 0);
    master
        .into_iter()
        .flat_map(|m| &m.areas)
        .filter_map(|id| catalog.combat_areas.get(id))
        .flat_map(|area| &area.enemies)
        .filter(move |id| {
            (keep_skipped || !global_skips.contains(*id))
                && !blocked_effective.contains(*id)
                && !(is_demo
                    && catalog.enemies.get(*id).is_some_and(|e| {
                        e.requirements.iter().any(|r| {
                            matches!(r.kind, mi2_data::requirements::RequirementKind::DemoLocked)
                        })
                    }))
        })
        .filter_map(|id| profile.slayer_preferences.enemy_loadouts.get(id))
}

#[derive(Default)]
pub(crate) struct Draw {
    pub result: CombatTrialOutcome,
    pub paid: ScheduleStock,
    pub food: BTreeMap<String, (u64, u64)>,
    pub debits: ScheduleStock,
    pub fees: ScheduleStock,
}

impl Draw {
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        setup: &SkillLoadout,
        target: &CombatTarget,
        hours: f64,
        cache: Option<&MicroBracketCache>,
        cfg: &CombatSimConfig,
        rng: &mut Xoshiro256PlusPlus,
        unlimited: bool,
    ) -> Self {
        let mut draw = Self::default();
        let slayer = matches!(target, CombatTarget::SlayerMaster(_));
        let result = if let CombatTarget::SlayerMaster(id) = target {
            let mut prepared = profile.clone();
            prepared
                .skill_loadouts
                .insert("MelvorBase:Combat".into(), setup.clone());
            if unlimited {
                for kit in prepared.slayer_preferences.enemy_loadouts.values_mut() {
                    *kit = make_infinite_consumables_loadout(catalog, kit);
                }
            }
            let sl = run_slayer_with_debits(
                catalog,
                &prepared,
                id,
                SlayerStopCondition::DurationHours(hours),
                cache,
                cfg,
                rng,
                (!unlimited).then_some(&mut draw.debits),
            ).into_inventory();
            for (item, &peak) in &sl.food_required_by_item {
                let spent = sl.food_consumed_by_item.get(item).copied().unwrap_or(0);
                draw.food.insert(item.clone(), (spent, peak));
            }
            crate::stock::add(&mut draw.paid, &sl.ammo_consumed_by_item);
            let fee = sl
                .slayer_coins_spent_rerolls
                .saturating_add(sl.slayer_coins_spent_extensions);
            if fee > 0
                && let Some(master) = catalog.slayer_masters.get(id)
            {
                draw.fees.insert(master.reward_currency.clone(), fee);
            }
            project_slayer_outcome(sl)
        } else {
            let r = simulate_combat_trial_with_config(
                catalog,
                profile,
                setup,
                target,
                CombatStopCondition::DurationHours(hours),
                cache,
                cfg,
                rng,
            ).into_inventory();
            if let Some(f) = &setup.food
                && (r.food_consumed > 0 || r.food_required > 0)
            {
                draw.food
                    .insert(f.item_id.clone(), (r.food_consumed, r.food_required));
            }
            if !r.ammo_consumed_by_item.is_empty() {
                crate::stock::add(&mut draw.paid, &r.ammo_consumed_by_item);
            } else if r.ammo_consumed > 0
                && let Some(ammo) = resolved_ammo_item_id(catalog, setup)
            {
                draw.paid.insert(ammo, r.ammo_consumed);
            }
            r
        };
        for (id, &(spent, _)) in &draw.food {
            if spent > 0 {
                *draw.paid.entry(id.clone()).or_default() += spent;
            }
        }
        crate::stock::add(&mut draw.paid, &result.runes_consumed);
        crate::stock::add(&mut draw.paid, &result.consumables_consumed);
        if !unlimited && !slayer {
            for (id, &spent) in &draw.paid {
                if is_step_deplete_item_for_profile(catalog, Some(profile), setup, id)
                    || (result.runes_consumed.contains_key(id)
                        && setup.rune_depletion_mode == DepletionMode::Deplete)
                {
                    draw.debits.insert(id.clone(), spent);
                }
            }
            if setup.prayer_depletion_mode == DepletionMode::Deplete
                && result.prayer_points_consumed > 0
            {
                draw.debits
                    .insert(PRAYER_POINTS_CURRENCY.into(), result.prayer_points_consumed);
            }
        }
        draw.result = result;
        draw
    }
    // Held stock is available to the next block. Only actual costs
    // belong on the debit ledger, even on a fully preserved activation.
    pub(crate) fn held_stock(&self) -> ScheduleStock {
        let mut held = ScheduleStock::new();
        let mut require = |id: &str, peak: u64, paid: u64| {
            if peak > paid {
                let n = held.entry(id.to_owned()).or_default();
                *n = (*n).max(peak - paid);
            }
        };
        for (id, &peak) in &self.result.required_items {
            require(id, peak, self.paid.get(id).copied().unwrap_or(0));
        }
        for (id, &(paid, peak)) in &self.food {
            require(id, peak, paid);
        }
        require(
            PRAYER_POINTS_CURRENCY,
            self.result.required_prayer_points,
            self.result.prayer_points_consumed,
        );
        held
    }

    pub(super) fn record_demand(self, demand: &mut DemandRows) {
        let held = self.held_stock();
        let mut costs = self.paid;
        if self.result.prayer_points_consumed > 0 {
            *costs.entry(PRAYER_POINTS_CURRENCY.into()).or_default() +=
                self.result.prayer_points_consumed;
        }
        let runes = self.result.runes_consumed.keys().cloned().collect();
        demand.combat(costs, held, runes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_peaks_do_not_spend_the_preserved_part() {
        let mut draw = Draw::default();
        draw.result.required_items = BTreeMap::from([("food".into(), 7), ("rune".into(), 4)]);
        draw.result.required_prayer_points = 9;
        draw.result.prayer_points_consumed = 8;
        draw.paid.insert("food".into(), 5);
        draw.food.insert("food".into(), (5, 7));
        assert_eq!(
            draw.held_stock(),
            BTreeMap::from([
                ("food".into(), 2),
                ("rune".into(), 4),
                (PRAYER_POINTS_CURRENCY.into(), 1)
            ])
        );
        let mut rows = DemandRows::default();
        draw.record_demand(&mut rows);
        assert_eq!(
            rows.rows[0],
            BTreeMap::from([
                ("food".into(), 7),
                ("rune".into(), 4),
                (PRAYER_POINTS_CURRENCY.into(), 9)
            ])
        );
    }
}
