use super::*;

/// A single finite or stocked cohort has identical opening stats. Bind
/// them to its exact inputs so a new order or a different kit cannot
/// inherit them. Each draw still rolls its own stance and keeps its own
/// mutable session, including prayer buffers and level invalidations.
pub(crate) struct CombatBatch<'a> {
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    loadout: &'a SkillLoadout,
    target: &'a CombatTarget,
    cfg: &'a CombatSimConfig,
    opening: Opening,
}

impl<'a> CombatBatch<'a> {
    pub(crate) fn new(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        loadout: &'a SkillLoadout,
        target: &'a CombatTarget,
        cfg: &'a CombatSimConfig,
    ) -> Option<Self> {
        let (id, area) = match target {
            CombatTarget::Enemy(id) => (id, find_enemy_area(catalog, id)),
            CombatTarget::EnemyInArea { enemy_id, area_id } => (enemy_id, Some(area_id.as_str())),
            _ => return None,
        };
        let enemy = catalog.enemies.get(id)?;
        let mut session = initial_session(catalog, profile, loadout, cfg);
        for stance in enemy
            .stances
            .iter()
            .map(|s| s.stance_id.as_str())
            .chain(enemy.stances.is_empty().then_some("MelvorBase:Stab"))
        {
            if cfg.cancelled() {
                return None;
            }
            session.get_or_build_snapshot(catalog, enemy, stance, area, false, cfg);
        }
        Some(Self {
            catalog,
            profile,
            loadout,
            target,
            cfg,
            opening: session.snapshot_cache,
        })
    }

    pub(crate) fn draw(
        &self,
        stop: CombatStopCondition,
        rng: &mut Xoshiro256PlusPlus,
    ) -> CombatTrialOutcome {
        simulate_from_start(
            self.catalog,
            self.profile,
            self.loadout,
            self.target,
            stop,
            None,
            self.cfg,
            rng,
            Some(&self.opening),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{CurrencyQty, Enemy, EnemyStanceWeight, Prayer, PrayerSlot};
    use rand_core::{Rng, SeedableRng};

    #[test]
    fn shared_opening_preserves_stance_rolls_and_per_trial_prayer_depletion() {
        let mut c = GameCatalog::default();
        let id = "test:Dummy";
        c.enemies.insert(
            id.into(),
            Enemy {
                id: id.into(),
                display_name: "Dummy".into(),
                icon: String::new(),
                levels: [("MelvorBase:Hitpoints".into(), 200)].into(),
                stats: Default::default(),
                damage_type: None,
                element: None,
                stances: ["MelvorBase:Stab", "MelvorBase:Crush"]
                    .into_iter()
                    .map(|s| EnemyStanceWeight {
                        stance_id: s.into(),
                        weight: 1.,
                    })
                    .collect(),
                drops: Default::default(),
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        c.prayer_slots.insert(
            "slot".into(),
            PrayerSlot {
                id: "slot".into(),
                fits_type: "combat".into(),
                unlock_requirements: vec![],
            },
        );
        c.prayers.insert(
            "pray".into(),
            Prayer {
                id: "pray".into(),
                display_name: "Prayer".into(),
                icon: String::new(),
                fits_in_slot: "combat".into(),
                bonuses: None,
                cost: CurrencyQty {
                    currency_id: "MelvorBase:PrayerPoints".into(),
                    quantity: 2,
                },
                consumes_on: None,
                unlock_requirements: vec![],
            },
        );
        let loadout = SkillLoadout {
            prayers: [("slot".into(), "pray".into())].into(),
            prayer_depletion_mode: mi2_data::profile::DepletionMode::Deplete,
            ..Default::default()
        };
        let cfg = CombatSimConfig::default();
        let target = CombatTarget::Enemy(id.into());
        let stop = CombatStopCondition::DurationHours(25. / 3600.);
        for points in [2, 0, 100] {
            let mut p = PlayerProfile::default();
            p.set_skill_level("MelvorBase:Hitpoints", 99);
            p.owned_pool.set_currency("MelvorBase:PrayerPoints", points);
            let batch = CombatBatch::new(&c, &p, &loadout, &target, &cfg).unwrap();
            assert_eq!(batch.opening.len(), 2);
            for seed in 1..=10 {
                let mut before = Xoshiro256PlusPlus::seed_from_u64(seed);
                let mut after = before.clone();
                let direct = simulate_combat_trial_with_config(
                    &c,
                    &p,
                    &loadout,
                    &target,
                    stop.clone(),
                    None,
                    &cfg,
                    &mut before,
                );
                let repeated = batch.draw(stop.clone(), &mut after);
                assert!(repeated.player_attacks_performed > 1);
                if points <= 2 {
                    assert_eq!(repeated.prayer_points_consumed, points as u64);
                } else {
                    assert!(repeated.prayer_points_consumed > 2);
                }
                assert_eq!(direct, repeated);
                assert_eq!(before.next_u64(), after.next_u64());
            }
        }
    }
}
