//! Completed noncombat rows, before scan-specific annotations and icon rewriting.
use super::{
    ObjectiveMetric, RankingCandidate, RankingSimOptions, SimError, SimJobToken, SkillRankingRow,
};
use mi2_data::{
    GameCatalog,
    profile::{PlayerProfile, SkillLoadout},
};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock, Weak};

const LIMIT: usize = 1024;

#[derive(PartialEq)]
pub(super) struct Key {
    candidate: RankingCandidate,
    objective: ObjectiveMetric,
    options: RankingSimOptions,
    owned: Option<(SkillLoadout, usize)>,
}

impl Key {
    pub(super) fn new(
        candidate: &RankingCandidate,
        objective: ObjectiveMetric,
        schedule: bool,
        options: RankingSimOptions,
        owned: Option<&(SkillLoadout, usize)>,
    ) -> Self {
        Self {
            candidate: candidate.clone(),
            objective,
            options: RankingSimOptions {
                schedule_aware: schedule,
                preview_locked: options.preview_locked
                    && !candidate.requirement_status.is_unlocked(),
                include_craft_ups: false, // Enumeration and post-scan annotation only.
                steady_state_hours: options.steady_state_hours.max(1.0),
                trials: options.trials.max(4),
                ..options
            },
            owned: owned.cloned(),
        }
    }
}

struct Entry(Key, SkillRankingRow);

#[derive(Default)]
struct Rows {
    // The same craft viewed under another skill can get different gear.
    // Keep both variants within the same global row budget.
    entries: HashMap<String, VecDeque<Entry>>,
    fifo: VecDeque<String>,
}

impl Rows {
    fn insert(&mut self, entry: Entry) {
        let id = entry.0.candidate.target_id.clone();
        if self
            .entries
            .get(&id)
            .is_some_and(|rows| rows.iter().any(|r| r.0 == entry.0))
        {
            return;
        }
        if self.fifo.len() == LIMIT {
            let oldest = self.fifo.pop_front().unwrap();
            let versions = self.entries.get_mut(&oldest).unwrap();
            versions.pop_front();
            if versions.is_empty() {
                self.entries.remove(&oldest);
            }
        }
        self.fifo.push_back(id.clone());
        self.entries.entry(id).or_default().push_back(entry);
    }
}

struct Scope {
    catalog: Weak<GameCatalog>,
    profile: PlayerProfile,
    rows: Arc<RwLock<Rows>>,
}

#[derive(Default)]
pub(crate) struct RankingCache(Mutex<Option<Scope>>);

impl std::fmt::Debug for RankingCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RankingCache").finish_non_exhaustive()
    }
}

impl RankingCache {
    pub(crate) fn clear(&self) {
        // Detach the generation. In-flight scans can only write to their old Arc.
        *self.0.lock().unwrap() = None;
    }

    pub(super) fn scan(&self, catalog: &Arc<GameCatalog>, profile: &PlayerProfile) -> Scan {
        let mut current = self.0.lock().unwrap();
        let catalog = Arc::downgrade(catalog);
        if current
            .as_ref()
            .is_none_or(|s| !s.catalog.ptr_eq(&catalog) || s.profile != *profile)
        {
            *current = Some(Scope {
                catalog,
                profile: profile.clone(),
                rows: Default::default(),
            });
        }
        Scan {
            rows: current.as_ref().unwrap().rows.clone(),
            pending: Mutex::default(),
        }
    }
}

pub(super) struct Scan {
    rows: Arc<RwLock<Rows>>,
    pending: Mutex<VecDeque<Entry>>,
}

impl Scan {
    fn lookup(&self, key: &Key) -> Option<SkillRankingRow> {
        let rows = self.rows.read().unwrap();
        rows.entries
            .get(&key.candidate.target_id)?
            .iter()
            .find(|r| r.0 == *key)
            .map(|r| r.1.clone())
    }

    pub(super) fn evaluate(
        &self,
        key: Key,
        token: &SimJobToken,
        simulate: impl FnOnce() -> Result<SkillRankingRow, SimError>,
    ) -> Result<SkillRankingRow, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        if let Some(row) = self.lookup(&key) {
            return Ok(row);
        }
        let row = simulate()?;
        // Schedule evaluation can return a partial row after a failed projection.
        if !key.options.schedule_aware || row.afk_xp_per_day.is_some() {
            let entry = Entry(key, row.clone());
            let mut pending = self.pending.lock().unwrap();
            if pending.len() == LIMIT {
                pending.pop_front();
            }
            pending.push_back(entry);
        }
        Ok(row)
    }

    pub(super) fn publish(self, token: &SimJobToken) -> Result<(), SimError> {
        let mut rows = self.rows.write().unwrap();
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        for entry in self.pending.into_inner().unwrap() {
            rows.insert(entry);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::SimRunner;
    use mi2_data::{ItemQty, MiningRecipe};
    const MINING: &str = "MelvorBase:Mining";
    const XP: ObjectiveMetric = ObjectiveMetric::EffectiveTargetXpPerHr;

    fn fixture() -> SimRunner {
        let mut catalog = GameCatalog::default();
        let id = "MelvorBase:Ore";
        catalog.mining_recipes.insert(
            id.into(),
            MiningRecipe {
                id: id.into(),
                display_name: "Mine ore".into(),
                icon: "ore.png".into(),
                category: None,
                subcategory: None,
                base_experience: 1.0,
                base_interval: 360_000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: id.into(),
                    quantity: 1,
                },
                random_products_per_hit: Vec::new(),
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        SimRunner::new(Arc::new(catalog), PlayerProfile::default())
    }

    fn options() -> RankingSimOptions {
        RankingSimOptions {
            trials: 4,
            steady_state_hours: 1.0,
            ..Default::default()
        }
    }

    fn rank(
        runner: &SimRunner,
        profile: &PlayerProfile,
        skill: Option<&str>,
        options: RankingSimOptions,
    ) -> Vec<SkillRankingRow> {
        runner
            .rank_skill_methods_with_progress(
                profile,
                skill,
                XP,
                options,
                skill.is_some(),
                &SimJobToken::new(),
                |_| {},
                |_, _, _| {},
            )
            .unwrap()
    }

    #[test]
    fn cross_filter_reuse_matches_fresh_serialized_scans() {
        let prewarm = fixture();
        let mut profile = PlayerProfile::default();
        let foreground = SimRunner::with_shared_cache(
            prewarm.catalog.clone(),
            prewarm.cache.clone(),
            profile.clone(),
        );
        let all = rank(&prewarm, &profile, None, options());
        assert_eq!(all.len(), 1);
        let candidate = prewarm
            .enumerate_ranking_candidates(&profile, Some(MINING), false, false)
            .remove(0);
        let scan = foreground
            .cache
            .rankings
            .scan(&foreground.catalog, &profile);
        let key = |options: RankingSimOptions| {
            Key::new(&candidate, XP, options.schedule_aware, options, None)
        };
        assert!(
            scan.lookup(&key(RankingSimOptions {
                trials: 1,
                steady_state_hours: 0.5,
                preview_locked: true,
                include_craft_ups: false,
                ..options()
            }))
            .is_some()
        );
        let compare = |profile: &PlayerProfile, opts| {
            let warm = rank(&foreground, profile, Some(MINING), opts);
            let cold = rank(&fixture(), profile, Some(MINING), opts);
            assert_eq!(
                serde_json::to_vec(&warm).unwrap(),
                serde_json::to_vec(&cold).unwrap()
            );
        };
        compare(&profile, options());
        for opts in [
            RankingSimOptions {
                trials: 5,
                ..options()
            },
            RankingSimOptions {
                steady_state_hours: 2.0,
                ..options()
            },
            RankingSimOptions {
                dynamic_leveling: false,
                ..options()
            },
            RankingSimOptions {
                use_bank_stock: false,
                ..options()
            },
            RankingSimOptions {
                optimize_owned_gear: false,
                ..options()
            },
            RankingSimOptions {
                schedule_aware: true,
                ..options()
            },
        ] {
            compare(&profile, options());
            assert!(scan.lookup(&key(options())).is_some());
            assert!(scan.lookup(&key(opts)).is_none());
            compare(&profile, opts);
        }
        profile.owned_pool.set_bank_quantity("Ore", 10);
        assert!(
            foreground
                .cache
                .rankings
                .scan(&foreground.catalog, &profile)
                .lookup(&key(RankingSimOptions {
                    schedule_aware: true,
                    ..options()
                }))
                .is_none()
        );
        compare(&profile, options());
        profile
            .skill_loadouts
            .entry(MINING.into())
            .or_default()
            .toolbelt
            .insert("Tool".into(), "Pick".into());
        assert!(
            foreground
                .cache
                .rankings
                .scan(&foreground.catalog, &profile)
                .lookup(&key(options()))
                .is_none()
        );
        compare(&profile, options());
    }

    #[test]
    fn exact_owned_gear_and_candidate_even_for_identical_ids() {
        let runner = fixture();
        let profile = PlayerProfile::default();
        let cand = runner
            .enumerate_ranking_candidates(&profile, Some(MINING), false, false)
            .remove(0);
        let key = |gear| Key::new(&cand, XP, false, options(), Some(&gear));
        let gear = SkillLoadout::default();
        let original = key((gear.clone(), 1));
        assert!(original != key((gear.clone(), 2)));
        let mut changed = gear.clone();
        changed.equipment.insert("Head".into(), "Hat".into());
        assert!(original != key((changed, 1)));
        let mut renamed = key((gear.clone(), 1));
        renamed.candidate.display_name.push('!');
        assert!(original != renamed);
        assert!(
            original
                != Key::new(
                    &cand,
                    ObjectiveMetric::TrueNetGpPerHr,
                    false,
                    options(),
                    Some(&(gear, 1))
                )
        );
    }

    #[test]
    fn cancelled_or_detached_scans_do_not_publish_and_fifo_is_bounded() {
        let runner = fixture();
        let profile = PlayerProfile::default();
        let cache = &runner.cache.rankings;
        let scan = || cache.scan(&runner.catalog, &profile);
        let cand = runner
            .enumerate_ranking_candidates(&profile, Some(MINING), false, false)
            .remove(0);
        let key = || Key::new(&cand, XP, false, options(), None);
        let row = rank(&runner, &profile, Some(MINING), options()).remove(0);
        assert!(scan().lookup(&key()).is_some());
        let cancelled = SimJobToken::new();
        cancelled.cancel();
        assert!(matches!(
            scan().evaluate(key(), &cancelled, || unreachable!()),
            Err(SimError::Cancelled)
        ));
        let other = fixture();
        assert!(
            cache
                .scan(&other.catalog, &profile)
                .lookup(&key())
                .is_none()
        );
        // Interrupt after the real row was streamed but before the final result.
        for cancel in [true, false] {
            let token = SimJobToken::new();
            let result = runner.rank_skill_methods_with_config(
                &profile,
                Some(MINING),
                XP,
                options(),
                &token,
                |_| {
                    if cancel {
                        token.cancel();
                    } else {
                        runner.cache.clear();
                    }
                },
            );
            assert_eq!(matches!(result, Err(SimError::Cancelled)), cancel);
            assert!(scan().lookup(&key()).is_none());
        }
        let mut rows = Rows::default();
        rows.insert(Entry(key(), row.clone()));
        rows.insert(Entry(key(), row.clone()));
        assert_eq!(rows.fifo.len(), 1);
        let mut other = key();
        other.owned = Some((SkillLoadout::default(), 1));
        rows.insert(Entry(other, row.clone()));
        assert_eq!(rows.entries[&cand.target_id].len(), 2);
        for i in 0..LIMIT - 1 {
            let mut next = key();
            next.candidate.target_id = i.to_string();
            rows.insert(Entry(next, row.clone()));
        }
        assert_eq!(rows.entries[&cand.target_id].len(), 1);
        assert!(rows.entries[&cand.target_id][0].0.owned.is_some());
        let mut next = key();
        next.candidate.target_id = "New".into();
        rows.insert(Entry(next, row.clone()));
        assert_eq!(rows.entries.len(), LIMIT);
        assert!(!rows.entries.contains_key(&cand.target_id));
    }
}
