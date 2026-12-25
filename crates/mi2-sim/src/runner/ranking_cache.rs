//! Completed noncombat rows, before scan-specific annotations and icon rewriting.
use super::{
    ObjectiveMetric, OwnedCombatPreset, RankingCandidate, RankingSimOptions, SimError, SimJobToken,
    SkillRankingRow,
};
use crate::combat::CombatTarget;
use crate::optimizer::{AutoEquipGoal, AutoEquipResult};
use mi2_data::{
    GameCatalog,
    profile::{PlayerProfile, SkillLoadout},
};
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, RwLock, Weak};

const LIMIT: usize = 4096;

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

struct Entry {
    key: Key,
    row: SkillRankingRow,
    bank_independent: bool,
}

#[derive(Default)]
struct Rows {
    // The same craft viewed under another skill can get different gear.
    // Keep both variants within the same global row budget.
    entries: FxHashMap<String, VecDeque<Entry>>,
    fifo: VecDeque<String>,
}

impl Rows {
    fn insert(&mut self, entry: Entry) {
        let id = entry.key.candidate.target_id.clone();
        if self
            .entries
            .get(&id)
            .is_some_and(|rows| rows.iter().any(|r| r.key == entry.key))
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

#[derive(Clone, PartialEq, Eq, Hash)]
struct SkillLoadoutKey {
    use_bank_stock: bool,
    objective: ObjectiveMetric,
    skill_id: String,
    rep_target_id: String,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct CombatScreenKey {
    skill_id: String,
    target_id: String,
    optimize_owned_gear: bool,
    use_bank_stock: bool,
    preview_locked: bool,
}

struct CombatScreenEntry {
    candidate: RankingCandidate,
    row: SkillRankingRow,
}

#[derive(Default)]
struct AuxCaches {
    owned_skill_loadouts: FxHashMap<SkillLoadoutKey, Option<(SkillLoadout, usize)>>,
    combat_presets: FxHashMap<bool, Arc<Vec<OwnedCombatPreset>>>,
    combat_screens: FxHashMap<CombatScreenKey, Vec<CombatScreenEntry>>,
    auto_equip_combat: FxHashMap<(CombatTarget, AutoEquipGoal, bool), Option<AutoEquipResult>>,
}

struct Scope {
    catalog: Weak<()>,
    profile: PlayerProfile,
    rows: Arc<RwLock<Rows>>,
    aux: Arc<RwLock<AuxCaches>>,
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
        let mut current = match self.0.lock() {
            Ok(g) => g,
            Err(e) => {
                self.0.clear_poison();
                e.into_inner()
            }
        };
        *current = None;
    }

    pub(super) fn scan(&self, catalog: &Arc<GameCatalog>, profile: &PlayerProfile) -> Scan {
        let mut current = match self.0.lock() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                *g = None;
                self.0.clear_poison();
                g
            }
        };
        let catalog = catalog.identity.downgrade();
        if current
            .as_ref()
            .is_none_or(|s| !s.catalog.ptr_eq(&catalog) || s.profile != *profile)
        {
            *current = Some(Scope {
                catalog: catalog.clone(),
                profile: profile.clone(),
                rows: Default::default(),
                aux: Default::default(),
            });
        }
        let scope = current.get_or_insert_with(|| Scope {
            catalog,
            profile: profile.clone(),
            rows: Default::default(),
            aux: Default::default(),
        });
        Scan {
            rows: Arc::clone(&scope.rows),
            aux: Arc::clone(&scope.aux),
            pending: Mutex::default(),
            pending_aux: Mutex::default(),
        }
    }
}

pub(super) struct Scan {
    rows: Arc<RwLock<Rows>>,
    aux: Arc<RwLock<AuxCaches>>,
    pending: Mutex<VecDeque<Entry>>,
    pending_aux: Mutex<AuxCaches>,
}

impl Scan {
    fn lookup(&self, key: &Key) -> Option<SkillRankingRow> {
        let rows = self.rows.read().ok()?;
        let bucket = rows.entries.get(&key.candidate.target_id)?;
        if let Some(hit) = bucket.iter().find(|r| r.key == *key) {
            return Some(hit.row.clone());
        }
        // Reuse a bank-independent non-combat row across Use Bank / No Bank scans,
        // rewriting `calculator_settings.no_bank_consumables` for the caller's mode.
        if !matches!(key.candidate.target, crate::chain::ChainTarget::Combat(_)) {
            let hit = bucket.iter().find(|r| {
                r.bank_independent
                    && r.key.candidate == key.candidate
                    && r.key.objective == key.objective
                    && r.key.owned == key.owned
                    && r.key.options.schedule_aware == key.options.schedule_aware
                    && r.key.options.preview_locked == key.options.preview_locked
                    && r.key.options.dynamic_leveling == key.options.dynamic_leveling
                    && r.key.options.optimize_owned_gear == key.options.optimize_owned_gear
                    && r.key.options.steady_state_hours == key.options.steady_state_hours
                    && r.key.options.trials == key.options.trials
            })?;
            let mut row = hit.row.clone();
            if let Some(cs) = &mut row.calculator_settings {
                cs.no_bank_consumables = !key.options.use_bank_stock;
            }
            return Some(row);
        }
        None
    }

    pub(super) fn get_owned_skill_loadout(
        &self,
        use_bank_stock: bool,
        objective: ObjectiveMetric,
        skill_id: &str,
        rep_target_id: &str,
    ) -> Option<Option<(SkillLoadout, usize)>> {
        let k = SkillLoadoutKey {
            use_bank_stock,
            objective,
            skill_id: skill_id.to_owned(),
            rep_target_id: rep_target_id.to_owned(),
        };
        self.aux.read().ok()?.owned_skill_loadouts.get(&k).cloned()
    }

    pub(super) fn put_owned_skill_loadout(
        &self,
        use_bank_stock: bool,
        objective: ObjectiveMetric,
        skill_id: String,
        rep_target_id: String,
        val: Option<(SkillLoadout, usize)>,
    ) {
        let k = SkillLoadoutKey {
            use_bank_stock,
            objective,
            skill_id,
            rep_target_id,
        };
        let mut pending = match self.pending_aux.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_aux.clear_poison();
                e.into_inner()
            }
        };
        pending.owned_skill_loadouts.insert(k, val);
    }

    pub(super) fn get_combat_presets(
        &self,
        use_bank_stock: bool,
    ) -> Option<Arc<Vec<OwnedCombatPreset>>> {
        self.aux
            .read()
            .ok()?
            .combat_presets
            .get(&use_bank_stock)
            .cloned()
    }

    pub(super) fn put_combat_presets(
        &self,
        use_bank_stock: bool,
        presets: Arc<Vec<OwnedCombatPreset>>,
    ) {
        let mut pending = match self.pending_aux.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_aux.clear_poison();
                e.into_inner()
            }
        };
        pending.combat_presets.insert(use_bank_stock, presets);
    }

    pub(super) fn get_combat_screen(
        &self,
        cand: &RankingCandidate,
        optimize_owned_gear: bool,
        use_bank_stock: bool,
        preview_locked: bool,
    ) -> Option<SkillRankingRow> {
        let k = CombatScreenKey {
            skill_id: cand.skill_id.clone(),
            target_id: cand.target_id.clone(),
            optimize_owned_gear,
            use_bank_stock,
            preview_locked: preview_locked && !cand.requirement_status.is_unlocked(),
        };
        self.aux
            .read()
            .ok()?
            .combat_screens
            .get(&k)
            .and_then(|bucket| {
                bucket
                    .iter()
                    .find(|e| e.candidate == *cand)
                    .map(|e| e.row.clone())
            })
    }

    pub(super) fn put_combat_screen(
        &self,
        cand: &RankingCandidate,
        optimize_owned_gear: bool,
        use_bank_stock: bool,
        preview_locked: bool,
        row: SkillRankingRow,
    ) {
        let k = CombatScreenKey {
            skill_id: cand.skill_id.clone(),
            target_id: cand.target_id.clone(),
            optimize_owned_gear,
            use_bank_stock,
            preview_locked: preview_locked && !cand.requirement_status.is_unlocked(),
        };
        let mut pending = match self.pending_aux.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_aux.clear_poison();
                e.into_inner()
            }
        };
        let bucket = pending.combat_screens.entry(k).or_default();
        if !bucket.iter().any(|e| e.candidate == *cand) {
            bucket.push(CombatScreenEntry {
                candidate: cand.clone(),
                row,
            });
        }
    }

    pub(super) fn get_auto_equip_combat(
        &self,
        target: &CombatTarget,
        goal: AutoEquipGoal,
        use_bank_stock: bool,
    ) -> Option<Option<AutoEquipResult>> {
        self.aux
            .read()
            .ok()?
            .auto_equip_combat
            .get(&(target.clone(), goal, use_bank_stock))
            .cloned()
    }

    pub(super) fn put_auto_equip_combat(
        &self,
        target: CombatTarget,
        goal: AutoEquipGoal,
        use_bank_stock: bool,
        res: Option<AutoEquipResult>,
    ) {
        let mut pending = match self.pending_aux.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_aux.clear_poison();
                e.into_inner()
            }
        };
        pending
            .auto_equip_combat
            .insert((target, goal, use_bank_stock), res);
    }

    pub(super) fn evaluate(
        &self,
        key: Key,
        token: &SimJobToken,
        simulate: impl FnOnce() -> Result<(SkillRankingRow, bool), SimError>,
    ) -> Result<SkillRankingRow, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        if let Some(row) = self.lookup(&key) {
            return Ok(row);
        }
        let (row, bank_independent) = simulate()?;
        // Schedule evaluation can return a partial row after a failed projection.
        if !key.options.schedule_aware || row.afk_xp_per_day.is_some() {
            let entry = Entry {
                key,
                row: row.clone(),
                bank_independent,
            };
            let mut pending = match self.pending.lock() {
                Ok(g) => g,
                Err(e) => {
                    self.pending.clear_poison();
                    e.into_inner()
                }
            };
            if pending.len() == LIMIT {
                pending.pop_front();
            }
            pending.push_back(entry);
        }
        Ok(row)
    }

    pub(super) fn publish(self, token: &SimJobToken) -> Result<(), SimError> {
        let mut rows = match self.rows.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                *g = Rows::default();
                self.rows.clear_poison();
                g
            }
        };
        let mut aux = match self.aux.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                *g = AuxCaches::default();
                self.aux.clear_poison();
                g
            }
        };
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        for entry in self.pending.into_inner().unwrap_or_else(|e| e.into_inner()) {
            rows.insert(entry);
        }
        let pending_aux = self
            .pending_aux
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        for (k, v) in pending_aux.owned_skill_loadouts {
            aux.owned_skill_loadouts.entry(k).or_insert(v);
        }
        for (k, v) in pending_aux.combat_presets {
            aux.combat_presets.entry(k).or_insert(v);
        }
        for (k, bucket) in pending_aux.combat_screens {
            let dst = aux.combat_screens.entry(k).or_default();
            for entry in bucket {
                if !dst.iter().any(|e| e.candidate == entry.candidate) {
                    dst.push(entry);
                }
            }
        }
        for (k, v) in pending_aux.auto_equip_combat {
            aux.auto_equip_combat.entry(k).or_insert(v);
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
        // Bank-independent Mining row matches serialized output identically across use_bank_stock.
        compare(
            &profile,
            RankingSimOptions {
                use_bank_stock: false,
                ..options()
            },
        );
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
        rows.insert(Entry {
            key: key(),
            row: row.clone(),
            bank_independent: false,
        });
        rows.insert(Entry {
            key: key(),
            row: row.clone(),
            bank_independent: false,
        });
        assert_eq!(rows.fifo.len(), 1);
        let mut other = key();
        other.owned = Some((SkillLoadout::default(), 1));
        rows.insert(Entry {
            key: other,
            row: row.clone(),
            bank_independent: false,
        });
        assert_eq!(rows.entries[&cand.target_id].len(), 2);
        for i in 0..LIMIT - 1 {
            let mut next = key();
            next.candidate.target_id = i.to_string();
            rows.insert(Entry {
                key: next,
                row: row.clone(),
                bank_independent: false,
            });
        }
        assert_eq!(rows.entries[&cand.target_id].len(), 1);
        assert!(rows.entries[&cand.target_id][0].key.owned.is_some());
        let mut next = key();
        next.candidate.target_id = "New".into();
        rows.insert(Entry {
            key: next,
            row: row.clone(),
            bank_independent: false,
        });
        assert_eq!(rows.entries.len(), LIMIT);
        assert!(!rows.entries.contains_key(&cand.target_id));
    }

    #[test]
    fn ranking_cache_recovers_from_poisoned_locks_on_clear_and_scan() {
        let cache = RankingCache::default();
        let catalog = Arc::new(GameCatalog::default());
        let profile = PlayerProfile::default();

        // Poison outer mutex, inner rows RwLock, and aux RwLock intentionally.
        let initial_scan = cache.scan(&catalog, &profile);
        let rows_ref = Arc::clone(&initial_scan.rows);
        let aux_ref = Arc::clone(&initial_scan.aux);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = rows_ref.write().unwrap();
            panic!("poison rows");
        }));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = aux_ref.write().unwrap();
            panic!("poison aux");
        }));
        assert!(initial_scan.publish(&SimJobToken::new()).is_ok());

        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = cache.0.lock().unwrap();
            panic!("poison root");
        }));
        cache.clear();
        let fresh_scan = cache.scan(&catalog, &profile);
        assert!(fresh_scan.publish(&SimJobToken::new()).is_ok());
    }
}
