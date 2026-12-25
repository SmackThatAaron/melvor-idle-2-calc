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
    let skip_set: BTreeSet<String> = match master_cfg {
        Some(cfg) => cfg.skipped_enemies.union(global_skips).cloned().collect(),
        None => global_skips.clone(),
    };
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
            && !skip_set.contains(*id)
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
            (keep_skipped || !skip_set.contains(*id))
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
    pub fee_deficits: ScheduleStock,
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
                None,
            )
            .into_inventory();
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
                let net_deficit = fee.saturating_sub(sl.slayer_coins_gross);
                if net_deficit > 0 {
                    draw.fee_deficits
                        .insert(master.reward_currency.clone(), net_deficit);
                }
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
            )
            .into_inventory();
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
        let mut fee_deficits = self.fee_deficits;
        for (id, fee) in self.fees {
            if let std::collections::btree_map::Entry::Vacant(e) = fee_deficits.entry(id) {
                let earned = self
                    .result
                    .currency_looted
                    .get(e.key())
                    .copied()
                    .unwrap_or(0);
                let deficit = fee.saturating_sub(earned);
                if deficit > 0 {
                    e.insert(deficit);
                }
            }
        }
        let runes = self.result.runes_consumed.keys().cloned().collect();
        demand.combat(costs, held, fee_deficits, runes);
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

    #[test]
    fn slayer_fee_demand_tracks_net_deficit_not_gross_fees() {
        let mut funded_draw = Draw::default();
        funded_draw
            .fees
            .insert("MelvorBase:SlayerCoins".into(), 300);
        funded_draw
            .result
            .currency_looted
            .insert("MelvorBase:SlayerCoins".into(), 500);
        let mut funded_rows = DemandRows::default();
        funded_draw.record_demand(&mut funded_rows);
        assert!(
            !funded_rows.rows[0].contains_key("MelvorBase:SlayerCoins"),
            "intra-block earnings covering fees must not create a starting-stock demand"
        );

        let mut deficit_draw = Draw::default();
        deficit_draw
            .fees
            .insert("MelvorBase:SlayerCoins".into(), 500);
        deficit_draw
            .result
            .currency_looted
            .insert("MelvorBase:SlayerCoins".into(), 200);
        let mut deficit_rows = DemandRows::default();
        deficit_draw.record_demand(&mut deficit_rows);
        assert_eq!(
            deficit_rows.rows[0].get("MelvorBase:SlayerCoins").copied(),
            Some(300),
            "only the net intra-block Slayer Coin deficit (500 - 200 = 300) should be demanded"
        );
    }

    fn make_slayer_fixture(reroll_qty: i64) -> (GameCatalog, PlayerProfile) {
        use mi2_data::requirements::{Requirement, RequirementKind};
        use mi2_data::{
            CombatArea, CombatStatsBlock, CurrencyQty, DropPool, Enemy, SlayerBlockSlot,
            SlayerMaster,
        };

        let mut catalog = GameCatalog::default();
        let make_enemy = |id: &str, demo_locked: bool| Enemy {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            levels: BTreeMap::new(),
            stats: CombatStatsBlock::default(),
            damage_type: None,
            element: None,
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![],
            passives: vec![],
            requirements: if demo_locked {
                vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::DemoLocked,
                }]
            } else {
                vec![]
            },
            display_requirements: vec![],
            ignore_completion: false,
        };
        for (id, demo_locked) in [("e_keep", false), ("e_skip", false), ("e_demo", true)] {
            catalog
                .enemies
                .insert(id.into(), make_enemy(id, demo_locked));
        }
        catalog.combat_areas.insert(
            "area".into(),
            CombatArea {
                id: "area".into(),
                display_name: "Area".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["e_keep".into(), "e_skip".into(), "e_demo".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.slayer_masters.insert(
            "master".into(),
            SlayerMaster {
                id: "master".into(),
                display_name: "Master".into(),
                icon: String::new(),
                areas: vec!["area".into()],
                unlock_requirements: vec![],
                base_task_length: 10,
                reroll_cost: CurrencyQty {
                    currency_id: "MelvorBase:SlayerCoins".into(),
                    quantity: reroll_qty,
                },
                block_slots: vec![
                    SlayerBlockSlot {
                        id: "slot0".into(),
                        unlock_requirements: vec![],
                    },
                    SlayerBlockSlot {
                        id: "slot1".into(),
                        unlock_requirements: vec![Requirement {
                            is_or: false,
                            kind: RequirementKind::Level {
                                skill_id: "MelvorBase:Slayer".into(),
                                level: 99,
                            },
                        }],
                    },
                ],
                block_cost: CurrencyQty {
                    currency_id: "MelvorBase:SlayerCoins".into(),
                    quantity: 100,
                },
                reward_currency: "MelvorBase:SlayerCoins".into(),
            },
        );

        let mut profile = PlayerProfile::default();
        for id in ["e_keep", "e_skip", "e_demo"] {
            let mut lo = SkillLoadout::default();
            lo.equipment.insert("MelvorBase:Weapon".into(), id.into());
            profile
                .slayer_preferences
                .enemy_loadouts
                .insert(id.into(), lo);
        }
        (catalog, profile)
    }

    #[test]
    fn enemy_kits_honor_master_skips_reroll_cost_demo_lock_and_block_slots() {
        let weapon_ids = |c: &GameCatalog, p: &PlayerProfile| -> BTreeSet<String> {
            enemy_kits(
                c,
                p,
                &ChainTarget::Combat(CombatTarget::SlayerMaster("master".into())),
                false,
            )
            .filter_map(|lo| lo.equipment.get("MelvorBase:Weapon").cloned())
            .collect()
        };

        // Free-reroll master excludes per-master skipped_enemies (matching combat/slayer.rs).
        let (catalog, mut profile) = make_slayer_fixture(0);
        profile
            .slayer_preferences
            .masters
            .entry("master".into())
            .or_default()
            .skipped_enemies
            .insert("e_skip".into());
        assert_eq!(
            weapon_ids(&catalog, &profile),
            BTreeSet::from(["e_keep".into(), "e_demo".into()])
        );

        // is_demo excludes DemoLocked enemies.
        profile.is_demo = true;
        assert_eq!(
            weapon_ids(&catalog, &profile),
            BTreeSet::from(["e_keep".into()])
        );

        // Paid-reroll master keeps skipped enemies in the pool.
        let (paid_catalog, mut paid_profile) = make_slayer_fixture(10);
        paid_profile
            .slayer_preferences
            .masters
            .entry("master".into())
            .or_default()
            .skipped_enemies
            .insert("e_skip".into());
        assert_eq!(
            weapon_ids(&paid_catalog, &paid_profile),
            BTreeSet::from(["e_keep".into(), "e_skip".into(), "e_demo".into()])
        );

        // If all non-blocked enemies are skipped, free-reroll master falls back to keeping them.
        let (all_skip_cat, mut all_skip_prof) = make_slayer_fixture(0);
        all_skip_prof.is_demo = true;
        let cfg = all_skip_prof
            .slayer_preferences
            .masters
            .entry("master".into())
            .or_default();
        cfg.skipped_enemies.insert("e_keep".into());
        cfg.skipped_enemies.insert("e_skip".into());
        assert_eq!(
            weapon_ids(&all_skip_cat, &all_skip_prof),
            BTreeSet::from(["e_keep".into(), "e_skip".into()])
        );

        // Only 1 block slot is unlocked (Slayer lv 1 < 99), so only the first valid block applies.
        let (blk_cat, mut blk_prof) = make_slayer_fixture(10);
        blk_prof.is_demo = true;
        let cfg = blk_prof
            .slayer_preferences
            .masters
            .entry("master".into())
            .or_default();
        cfg.blocked_enemies.insert("e_keep".into());
        cfg.blocked_enemies.insert("e_skip".into());
        assert_eq!(
            weapon_ids(&blk_cat, &blk_prof),
            BTreeSet::from(["e_skip".into()])
        );
    }
}
