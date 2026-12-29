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
    workers: Vec<std::sync::OnceLock<Opening>>,
}

impl<'a> CombatBatch<'a> {
    pub(crate) fn new(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        loadout: &'a SkillLoadout,
        target: &'a CombatTarget,
        cfg: &'a CombatSimConfig,
    ) -> Option<Self> {
        let mut session = initial_session(catalog, profile, loadout, cfg);
        match target {
            CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. } => {
                let area = match target {
                    CombatTarget::Enemy(_) => find_enemy_area(catalog, id),
                    CombatTarget::EnemyInArea { area_id, .. } => Some(area_id.as_str()),
                    _ => unreachable!(),
                };
                let enemy = catalog.enemies.get(id)?;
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
            }
            CombatTarget::Dungeon(dungeon_id) => {
                let dungeon = catalog.dungeons.get(dungeon_id)?;
                let mut seen = rustc_hash::FxHashSet::default();
                for wave in &dungeon.waves {
                    if wave.count == 0 {
                        continue;
                    }
                    for entry in &wave.enemies {
                        if !seen.insert(entry.enemy_id.as_str()) {
                            continue;
                        }
                        let enemy = catalog.enemies.get(&entry.enemy_id)?;
                        for stance in enemy
                            .stances
                            .iter()
                            .map(|s| s.stance_id.as_str())
                            .chain(enemy.stances.is_empty().then_some("MelvorBase:Stab"))
                        {
                            if cfg.cancelled() {
                                return None;
                            }
                            session.get_or_build_snapshot(
                                catalog,
                                enemy,
                                stance,
                                Some(dungeon_id.as_str()),
                                true,
                                cfg,
                            );
                        }
                    }
                }
            }
            _ => return None,
        }
        Some(Self {
            catalog,
            profile,
            loadout,
            target,
            cfg,
            // Long parallel cohorts otherwise contend on the same three Arc
            // counters per spawn. Keep the large multi-wave case shared.
            workers: if session.snapshot_cache.len() <= 8 && rayon::current_num_threads() > 1 {
                (0..rayon::current_num_threads())
                    .map(|_| std::sync::OnceLock::new())
                    .collect()
            } else {
                Vec::new()
            },
            opening: session.snapshot_cache,
        })
    }

    fn opening(&self, stop: &CombatStopCondition) -> &Opening {
        if matches!(stop, CombatStopCondition::DurationHours(hours) if *hours < 0.25)
            || matches!(
                stop,
                CombatStopCondition::Kills(0..=30) | CombatStopCondition::DungeonClears(0..=3)
            )
        {
            return &self.opening;
        }
        let Some(worker) = rayon::current_thread_index().and_then(|i| self.workers.get(i)) else {
            return &self.opening;
        };
        worker.get_or_init(|| {
            let mut local = self.opening.clone();
            for snap in local.values_mut() {
                let shared = std::sync::Arc::make_mut(&mut snap.shared);
                std::sync::Arc::make_mut(&mut shared.base_player_live);
                std::sync::Arc::make_mut(&mut shared.base_enemy_live);
            }
            local
        })
    }

    pub(crate) fn draw(
        &self,
        stop: CombatStopCondition,
        rng: &mut Xoshiro256PlusPlus,
    ) -> CombatTrialOutcome {
        let opening = self.opening(&stop);
        simulate_from_start(
            self.catalog,
            self.profile,
            self.loadout,
            self.target,
            stop,
            None,
            self.cfg,
            rng,
            Some(opening),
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

    #[test]
    fn shared_opening_dungeon_matches_direct_simulation() {
        use mi2_data::{Dungeon, DungeonWave, DungeonWaveEnemy, Enemy, EnemyStanceWeight};
        let mut c = GameCatalog::default();
        for (id, hp) in [("e:One", 30), ("e:Two", 50)] {
            c.enemies.insert(
                id.into(),
                Enemy {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    levels: [("MelvorBase:Hitpoints".into(), hp)].into(),
                    stats: Default::default(),
                    damage_type: None,
                    element: None,
                    stances: ["MelvorBase:Stab", "MelvorBase:Crush"]
                        .into_iter()
                        .map(|s| EnemyStanceWeight {
                            stance_id: s.into(),
                            weight: 1.0,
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
        }
        c.dungeons.insert(
            "d:Crypt".into(),
            Dungeon {
                id: "d:Crypt".into(),
                display_name: "Crypt".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: vec![
                    DungeonWave {
                        enemies: vec![DungeonWaveEnemy {
                            enemy_id: "e:One".into(),
                            weight: 1.0,
                        }],
                        count: 2,
                    },
                    DungeonWave {
                        enemies: vec![DungeonWaveEnemy {
                            enemy_id: "e:Two".into(),
                            weight: 1.0,
                        }],
                        count: 1,
                    },
                ],
                rewards: Default::default(),
                passives: vec![],
                effect: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut p = PlayerProfile::default();
        p.set_skill_level("MelvorBase:Hitpoints", 99);
        let loadout = SkillLoadout::default();
        let cfg = CombatSimConfig::default();
        let target = CombatTarget::Dungeon("d:Crypt".into());
        let batch = CombatBatch::new(&c, &p, &loadout, &target, &cfg).unwrap();
        assert_eq!(batch.opening.len(), 4);
        let stop = CombatStopCondition::DungeonClears(2);
        for seed in 1..=8 {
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
            assert_eq!(direct, repeated);
            assert_eq!(before.next_u64(), after.next_u64());
        }
    }
}
