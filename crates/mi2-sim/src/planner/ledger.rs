use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use mi2_data::GameCatalog;
use mi2_data::acquisition::SourceKind;
use mi2_data::profile::{AfkSchedule, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;
use serde::Serialize;

use crate::chain::{
    CalcMode, ChainRequest, ChainSkillProgress, ChainTrialSample, PassiveStartSchedule,
    ResolvedDagNode, ResolvedDagPlan, is_gp_currency, probes::ProbeBook,
    resolve_dag_plan_with_probes, simulate_chain_trial_at,
};
use crate::combat::{CombatCompletion, MicroBracketCache};
use crate::runner::{SimError, SimJobToken};
use crate::schedule::effective_offline_cap_hours;
use crate::skills::{
    agility_technique_level_from_xp, agility_technique_xp_for_level, standard_level_from_xp,
    standard_xp_for_level,
};

mod elapsed;
pub(crate) use elapsed::elapsed;

type Stock = BTreeMap<String, u64>;
const TIME_EPSILON: f64 = 1e-9;
const GOLD: &str = "MelvorBase:GoldPieces";

#[derive(Clone, Debug, Default, Serialize)]
pub struct TimedStep {
    pub activity_id: String,
    pub skill_id: String,
    pub label: String,
    pub setup_key: String,
    /// Time spent actively executing this batch.
    pub active_hours: f64,
    /// Elapsed passive duration from the time this batch is started.
    pub passive_hours: f64,
    pub actions: u64,
    /// Hits, attempts or stages. An on-hit drop can complete a goal
    /// before the first whole tree, recipe or kill.
    pub sub_actions: u64,
    pub inputs: Stock,
    pub outputs: Stock,
    pub currencies_spent: Stock,
    pub currencies_gained: Stock,
    pub xp_by_skill: BTreeMap<String, f64>,
    /// Whether execution reached its stated stopping condition.
    pub complete: bool,
}

/// Explicit task stops for live guide sync. A skill or an activity alone
/// cannot identify which tier of a guild task the player was working on.
#[derive(Clone, Debug, Serialize)]
pub struct MasteryStep {
    pub skill_id: String,
    pub task_ids: Vec<String>,
    /// Titles in task order for steps with more than one goal.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bundle_titles: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlanStep {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mastery: Option<MasteryStep>,
    #[serde(flatten)]
    pub step: TimedStep,
    pub start_hours: f64,
    pub finish_hours: f64,
    pub wait_hours: f64,
    pub next_interaction_hours: f64,
    pub bank_withdrawals: Stock,
    #[serde(skip)]
    pub(crate) passive_slots: usize,
    /// Balances of items handled by this step at the time it finishes.
    pub leftovers: Stock,
    /// Technical downstream material requirement before any built-in supply buffer,
    /// so UI displays e.g. `Coal ×10,400 (req 10,000)` on a single combined step.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub required_outputs: Stock,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ChainExecution {
    pub output_quantity: u64,
    pub complete: bool,
    pub died: bool,
    pub lethal: bool,
    #[serde(skip)]
    pub(super) danger: Option<String>,
    pub warnings: Vec<String>,
}

/// Each candidate owns a snapshot. Running or rejecting another candidate cannot alter its bank.
#[derive(Clone, Debug)]
pub struct Ledger {
    pub profile: PlayerProfile,
    /// Paid pen clocks belong to the same transaction as their food and XP.
    pub(super) ranching: crate::passive::RanchContinuation,
    pub steps: Vec<PlanStep>,
    pub elapsed_hours: f64,
    pub next_interaction_hours: f64,
    pub manual_switches: u64,
    pub check_ins: u64,
    schedule: AfkSchedule,
    check_in_indices: CheckIns,
    last_setup: Option<(String, String, f64)>,
    last_switch_time: Option<f64>,
    harvest: HarvestCapture,
}

// An access gate or ingredient order can leave the active lane free.
// At capture, all inputs have been spent and no harvest has been credited.
#[derive(Clone, Debug, Default)]
enum HarvestCapture {
    #[default]
    Off,
    Armed,
    Planted(Box<(Ledger, QueuedStep)>),
}

pub(super) struct PendingHarvest {
    entry: QueuedStep,
    report: usize,
}

#[derive(Clone, Debug, Default)]
struct QueuedStep {
    step: Option<TimedStep>,
    dependencies: BTreeSet<usize>,
    slots: BTreeSet<String>,
    manual_harvest: bool,
    continuing: bool,
    passive_wave: usize,
    progress: Option<Box<ChainSkillProgress>>,
    purchase_id: Option<String>,
    quest_claim: Option<String>,
    minimum_inputs: Stock,
    bank_withdrawals: Stock,
    /// Currencies whose chronological intra-step availability was already
    /// verified by the combat simulator (e.g. Slayer task coins paying later
    /// reroll/extension fees within the same block).
    intra_block_currencies: BTreeSet<String>,
    /// Portion of same-step currency fees covered by intra-step inflows,
    /// settled against `currencies_gained` at finish so balances never dip negative.
    deferred_currency_fees: Stock,
}

#[derive(Clone, Debug, Default)]
struct ReplayResult {
    completed: BTreeSet<usize>,
    blocked: Vec<String>,
    started_at: BTreeMap<usize, f64>,
}

struct Clock {
    blocks: Vec<f64>,
    cycle: f64,
    cap: Option<f64>,
}

#[derive(Clone, Debug, Default)]
struct CheckIns(BTreeMap<u64, u64>);

impl CheckIns {
    fn insert(&mut self, index: u64) {
        self.insert_range(index, index);
    }

    fn insert_range(&mut self, mut start: u64, mut end: u64) {
        if let Some((&previous, &previous_end)) = self.0.range(..=start).next_back()
            && previous_end.saturating_add(1) >= start
        {
            self.0.remove(&previous);
            start = previous;
            end = end.max(previous_end);
        }
        while let Some((&next, &next_end)) = self.0.range(start..=end.saturating_add(1)).next() {
            self.0.remove(&next);
            end = end.max(next_end);
        }
        self.0.insert(start, end);
    }

    fn count(&self) -> u64 {
        self.0.iter().fold(0u64, |count, (&start, &end)| {
            count.saturating_add(end.saturating_sub(start).saturating_add(1))
        })
    }
}

impl Clock {
    fn new(schedule: &AfkSchedule, profile: &PlayerProfile) -> Result<Self, SimError> {
        schedule
            .validate()
            .map_err(|err| SimError::InvalidSchedule(err.to_string()))?;
        let blocks = schedule.block_hours();
        let cycle = blocks.iter().sum::<f64>();
        if !cycle.is_finite() || blocks.iter().any(|&hours| hours <= TIME_EPSILON) {
            return Err(SimError::InvalidSchedule(
                "AFK blocks must have a representable duration".into(),
            ));
        }
        let cap = effective_offline_cap_hours(schedule, profile);
        if cap.is_some_and(|c| !c.is_finite() || c <= TIME_EPSILON) {
            return Err(SimError::InvalidSchedule(
                "Offline cap must have a representable duration".into(),
            ));
        }
        Ok(Self { blocks, cycle, cap })
    }

    /// Index and bounds of the check-in interval containing the given time.
    fn interval(&self, time: f64) -> (u64, f64, f64) {
        let cycles = (time / self.cycle).floor();
        let mut start = cycles * self.cycle;
        let base_index = (cycles as u64).saturating_mul(self.blocks.len() as u64);
        for (index, &hours) in self.blocks.iter().enumerate() {
            let end = start + hours;
            if time < end - TIME_EPSILON {
                return (base_index.saturating_add(index as u64), start, end);
            }
            start = end;
        }
        (
            base_index.saturating_add(self.blocks.len() as u64),
            start,
            start + self.blocks[0],
        )
    }

    fn interaction(&self, time: f64) -> (f64, Option<u64>) {
        if self.blocks.is_empty() {
            return (time, None);
        }
        let (index, start, end) = self.interval(time);
        if time <= start + TIME_EPSILON {
            (time.max(start), Some(index))
        } else {
            (end, Some(index.saturating_add(1)))
        }
    }

    fn work(&self, mut time: f64, mut remaining: f64, check_ins: &mut CheckIns) -> f64 {
        let Some(cap) = self.cap else {
            return time + remaining;
        };
        if self.blocks.is_empty() || self.blocks.iter().all(|&hours| hours <= cap) {
            return time + remaining;
        }
        let work_per_cycle = self.blocks.iter().map(|&hours| hours.min(cap)).sum::<f64>();
        let mut no_progress_windows: usize = 0;
        while remaining > TIME_EPSILON {
            let (index, start, end) = self.interval(time);
            if time <= start + TIME_EPSILON && remaining > work_per_cycle + TIME_EPSILON {
                // Leave the last cycle to the per-window path so completion precedes any final idle wait.
                let cycles = ((remaining - TIME_EPSILON) / work_per_cycle).floor();
                if cycles >= 1.0 {
                    let windows = (cycles as u64).saturating_mul(self.blocks.len() as u64);
                    let Some(last_index) = index.checked_add(windows) else {
                        return f64::INFINITY;
                    };
                    let next_time = time + cycles * self.cycle;
                    if windows == u64::MAX || !next_time.is_finite() || next_time <= time {
                        return f64::INFINITY;
                    }
                    check_ins.insert_range(index + 1, last_index);
                    remaining -= cycles * work_per_cycle;
                    time = next_time;
                    no_progress_windows = 0;
                    continue;
                }
            }
            let window_len = (end - start).max(0.0);
            let window_cap = window_len.min(cap);
            let spent_in_window = (time - start).max(0.0);
            let available = (window_cap - spent_in_window).max(0.0);
            if remaining <= available + TIME_EPSILON {
                return time + remaining;
            }
            if available <= 0.0 && time <= start + TIME_EPSILON {
                return f64::INFINITY;
            }
            if available > 0.0 {
                no_progress_windows = 0;
            } else {
                no_progress_windows = no_progress_windows.saturating_add(1);
                if no_progress_windows > self.blocks.len() {
                    return f64::INFINITY;
                }
            }
            remaining -= available;
            let next_index = index.saturating_add(1);
            if end <= time {
                return f64::INFINITY;
            }
            check_ins.insert(next_index);
            time = end;
        }
        time
    }
}

type PlanCell = Arc<OnceLock<Result<Arc<ResolvedDagPlan>, String>>>;

const PLANS_LIMIT: usize = 256;

#[derive(Default)]
struct PlanStore {
    next_seq: u64,
    buckets: rustc_hash::FxHashMap<u64, Vec<(u64, ChainRequest, PlanCell)>>,
    fifo: std::collections::VecDeque<(u64, u64)>,
}

fn hash_chain_request_bucket(req: &ChainRequest) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    crate::chain::probes::hash_chain_target(&req.target, &mut h);
    crate::chain::probes::hash_calc_mode(&req.mode, &mut h);
    req.denominator.hash(&mut h);
    req.objective.hash(&mut h);
    req.preview_locked.hash(&mut h);
    req.seed.hash(&mut h);
    req.use_bank_for_submaterials.hash(&mut h);
    req.no_bank_consumables.hash(&mut h);
    req.fund_gp.hash(&mut h);
    crate::chain::probes::hash_profile_bucket(&req.profile, &mut h);
    h.finish()
}

fn canon_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0f64.to_bits()
    } else {
        v.to_bits()
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::planner) struct LedgerSupportState {
    pub(in crate::planner) profile: PlayerProfile,
    pub(in crate::planner) ranching: crate::passive::RanchContinuation,
    pub(in crate::planner) elapsed_hours_bits: u64,
    pub(in crate::planner) next_interaction_hours_bits: u64,
    pub(in crate::planner) manual_switches: u64,
    pub(in crate::planner) check_ins: u64,
    pub(in crate::planner) schedule: AfkSchedule,
    pub(in crate::planner) check_in_indices: BTreeMap<u64, u64>,
    pub(in crate::planner) last_setup: Option<(String, String, u64)>,
    pub(in crate::planner) last_switch_time_bits: Option<u64>,
}

impl Ledger {
    pub(in crate::planner) fn support_cache_state(&self) -> Option<LedgerSupportState> {
        if !matches!(self.harvest, HarvestCapture::Off) {
            return None;
        }
        Some(LedgerSupportState {
            profile: self.profile.clone(),
            ranching: self.ranching.clone(),
            elapsed_hours_bits: canon_bits(self.elapsed_hours),
            next_interaction_hours_bits: canon_bits(self.next_interaction_hours),
            manual_switches: self.manual_switches,
            check_ins: self.check_ins,
            schedule: self.schedule.clone(),
            check_in_indices: self.check_in_indices.0.clone(),
            last_setup: self
                .last_setup
                .as_ref()
                .map(|(a, b, t)| (a.clone(), b.clone(), canon_bits(*t))),
            last_switch_time_bits: self.last_switch_time.map(canon_bits),
        })
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::planner) struct SupportChoiceKey {
    pub(in crate::planner) ledger: LedgerSupportState,
    pub(in crate::planner) ready_bits: u64,
    pub(in crate::planner) rank_budget_count: usize,
    pub(in crate::planner) rank_budget_hours_bits: u64,
    pub(in crate::planner) upgrade_count: usize,
    pub(in crate::planner) current_setup_hours_bits: u64,
    pub(in crate::planner) upgrades: BTreeSet<String>,
    pub(in crate::planner) reserved_upgrades: BTreeSet<String>,
    pub(in crate::planner) acquiring: BTreeSet<String>,
    pub(in crate::planner) optional_depth: usize,
    pub(in crate::planner) optional_start_bits: Option<u64>,
    pub(in crate::planner) rank_setup_window: Option<(usize, u64)>,
    pub(in crate::planner) plot_ids: Vec<String>,
    pub(in crate::planner) skill_id: String,
    pub(in crate::planner) target_rank_id: Option<String>,
    pub(in crate::planner) total_rush_hours_bits: u64,
    pub(in crate::planner) rush_points_gained: i64,
    pub(in crate::planner) future_level: Option<u32>,
    pub(in crate::planner) blocked_inputs: BTreeSet<Vec<String>>,
    pub(in crate::planner) ranching_animals: BTreeSet<String>,
    pub(in crate::planner) excluded_skills: BTreeSet<String>,
    pub(in crate::planner) avoided_sources: BTreeSet<String>,
    pub(in crate::planner) reserved_outputs: BTreeSet<String>,
    pub(in crate::planner) excluded_fights: Vec<crate::mastery::projections::Fight>,
    pub(in crate::planner) deep: bool,
    pub(in crate::planner) next_step: bool,
    pub(in crate::planner) screen_supplies: bool,
    pub(in crate::planner) observe_mastery: bool,
}

impl SupportChoiceKey {
    pub(in crate::planner) fn hash_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = rustc_hash::FxHasher::default();
        crate::chain::probes::hash_profile_bucket(&self.ledger.profile, &mut h);
        self.ledger.ranching.reserved.hash(&mut h);
        self.ledger.elapsed_hours_bits.hash(&mut h);
        self.ledger.next_interaction_hours_bits.hash(&mut h);
        self.ledger.manual_switches.hash(&mut h);
        self.ledger.check_ins.hash(&mut h);
        self.ready_bits.hash(&mut h);
        self.rank_budget_count.hash(&mut h);
        self.rank_budget_hours_bits.hash(&mut h);
        self.upgrade_count.hash(&mut h);
        self.current_setup_hours_bits.hash(&mut h);
        self.upgrades.hash(&mut h);
        self.plot_ids.hash(&mut h);
        self.skill_id.hash(&mut h);
        self.target_rank_id.hash(&mut h);
        self.total_rush_hours_bits.hash(&mut h);
        self.rush_points_gained.hash(&mut h);
        self.future_level.hash(&mut h);
        self.blocked_inputs.hash(&mut h);
        self.ranching_animals.hash(&mut h);
        self.excluded_skills.hash(&mut h);
        self.avoided_sources.hash(&mut h);
        self.reserved_outputs.hash(&mut h);
        self.excluded_fights.len().hash(&mut h);
        self.deep.hash(&mut h);
        self.next_step.hash(&mut h);
        self.screen_supplies.hash(&mut h);
        self.observe_mastery.hash(&mut h);
        h.finish()
    }
}

struct BoundedCacheEntry<K, V> {
    hash: u64,
    key: K,
    value: V,
}

/// Request-scoped bounded LRU cache. Never waits on in-progress keys inside
/// Rayon workers, eliminating cross-worker work-stealing deadlock cycles while
/// deduplicating repeated evaluations and dropping evictions outside the mutex.
struct BoundedCache<K, V> {
    limit: usize,
    entries: Mutex<std::collections::VecDeque<BoundedCacheEntry<K, V>>>,
}

impl<K: Clone + PartialEq, V: Clone> BoundedCache<K, V> {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            entries: Mutex::new(std::collections::VecDeque::new()),
        }
    }

    fn get_or_compute<E>(
        &self,
        hash: u64,
        key: K,
        token: &SimJobToken,
        cancelled_err: impl Fn() -> E,
        compute: impl FnOnce() -> Result<V, E>,
    ) -> Result<V, E> {
        if token.is_cancelled() {
            return Err(cancelled_err());
        }
        if let Ok(mut guard) = self.entries.lock()
            && let Some(pos) = guard.iter().position(|e| e.hash == hash && e.key == key)
        {
            let val = guard[pos].value.clone();
            if pos + 1 < guard.len()
                && let Some(entry) = guard.remove(pos)
            {
                guard.push_back(entry);
            }
            return Ok(val);
        }
        let val = compute()?;
        if !token.is_cancelled() {
            let _evicted = if let Ok(mut guard) = self.entries.lock() {
                if let Some(pos) = guard.iter().position(|e| e.hash == hash && e.key == key) {
                    if pos + 1 < guard.len()
                        && let Some(entry) = guard.remove(pos)
                    {
                        guard.push_back(entry);
                    }
                    None
                } else {
                    let evicted = if guard.len() >= self.limit {
                        guard.pop_front()
                    } else {
                        None
                    };
                    guard.push_back(BoundedCacheEntry {
                        hash,
                        key,
                        value: val.clone(),
                    });
                    evicted
                }
            } else {
                None
            };
        }
        Ok(val)
    }
}

#[derive(Clone, PartialEq)]
struct PlanCacheKey {
    req: ChainRequest,
    excluded_skills: BTreeSet<String>,
    avoided_sources: BTreeSet<String>,
    reserved_outputs: BTreeSet<String>,
    excluded_fights: Vec<crate::mastery::projections::Fight>,
    next_step: bool,
    screen_supplies: bool,
    observe_mastery: bool,
}

impl PlanCacheKey {
    fn hash_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = rustc_hash::FxHasher::default();
        hash_chain_request_bucket(&self.req).hash(&mut h);
        self.excluded_skills.hash(&mut h);
        self.avoided_sources.hash(&mut h);
        self.reserved_outputs.hash(&mut h);
        self.excluded_fights.len().hash(&mut h);
        self.next_step.hash(&mut h);
        self.screen_supplies.hash(&mut h);
        self.observe_mastery.hash(&mut h);
        h.finish()
    }
}

/// Parallel comparisons can reach the very same supplier order together.
/// Only share successful fixed-seed safety probes for that exact request.
/// Never wait for another Rayon worker. If it is still busy on the second
/// pass, run the missing seed locally. The earliest rejection always wins.
#[derive(Default)]
struct SafetyProbes {
    started: AtomicU8,
    passed: AtomicU8,
}

impl SafetyProbes {
    fn first_failure<T, E>(
        &self,
        mut probe: impl FnMut(u64) -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E> {
        let mut failed = None;
        let mut end = 4;
        for revisit in [false, true] {
            for i in 0..end {
                let bit = 1 << i;
                if (!revisit && self.started.fetch_or(bit, Ordering::Relaxed) & bit != 0)
                    || self.passed.load(Ordering::Relaxed) & bit != 0
                {
                    continue;
                }
                if let Some(outcome) = probe(i)? {
                    failed = Some(outcome);
                    end = i;
                    break;
                }
                self.passed.fetch_or(bit, Ordering::Relaxed);
            }
        }
        Ok(failed)
    }
}

#[derive(Default)]
struct SupplyPlan {
    initial: SafetyProbes,
    resolved: OnceLock<Result<Arc<ResolvedDagPlan>, String>>,
}

/// Request-scoped bounded caches shared across pilot & holdout trials via `Projections`.
pub(crate) struct SharedPlannerCaches {
    fight_checks: super::mastery::fight::Checks,
    calibrations: BoundedCache<CalibKey, CalibValue>,
    support_choices: BoundedCache<SupportChoiceKey, Option<super::Op>>,
    plans: BoundedCache<PlanCacheKey, Arc<SupplyPlan>>,
}

impl Default for SharedPlannerCaches {
    fn default() -> Self {
        Self {
            fight_checks: Default::default(),
            calibrations: BoundedCache::new(256),
            support_choices: BoundedCache::new(64),
            plans: BoundedCache::new(512),
        }
    }
}

impl SharedPlannerCaches {
    pub(in crate::planner) fn get_or_compute_calibration<E>(
        &self,
        hash: u64,
        key: CalibKey,
        token: &SimJobToken,
        cancelled_err: impl Fn() -> E,
        compute: impl FnOnce() -> Result<CalibValue, E>,
    ) -> Result<CalibValue, E> {
        self.calibrations
            .get_or_compute(hash, key, token, cancelled_err, compute)
    }

    pub(in crate::planner) fn get_or_compute_support_choice(
        &self,
        key: SupportChoiceKey,
        token: &SimJobToken,
        compute: impl FnOnce() -> Result<Option<super::Op>, SimError>,
    ) -> Result<Option<super::Op>, SimError> {
        let hash = key.hash_key();
        self.support_choices
            .get_or_compute(hash, key, token, || SimError::Cancelled, compute)
    }

    fn get_or_compute_plan(
        &self,
        key: PlanCacheKey,
        token: &SimJobToken,
        compute: impl FnOnce(&SafetyProbes) -> Result<Result<Arc<ResolvedDagPlan>, String>, SimError>,
    ) -> Result<Result<Arc<ResolvedDagPlan>, String>, SimError> {
        let hash = key.hash_key();
        let work = self.plans.get_or_compute(
            hash,
            key,
            token,
            || SimError::Cancelled,
            || Ok(Arc::default()),
        )?;
        if let Some(plan) = work.resolved.get() {
            return Ok(plan.clone());
        }
        // Keep all expensive work outside get_or_init. A cancelled worker
        // must never publish a failure for the next request.
        let plan = compute(&work.initial)?;
        Ok(work.resolved.get_or_init(|| plan).clone())
    }
}

#[derive(Clone)]
pub(in crate::planner) struct CalibKey {
    pub(in crate::planner) profile: PlayerProfile,
    pub(in crate::planner) target: crate::skills::SkillActionTarget,
    pub(in crate::planner) setup: SkillLoadout,
    pub(in crate::planner) stop: crate::skills::StopCondition,
    pub(in crate::planner) deep: bool,
    pub(in crate::planner) guard_hours_bits: Option<u64>,
}

impl PartialEq for CalibKey {
    fn eq(&self, other: &Self) -> bool {
        self.deep == other.deep
            && self.guard_hours_bits == other.guard_hours_bits
            && self.target == other.target
            && self.stop == other.stop
            && self.setup == other.setup
            && self.profile == other.profile
    }
}

#[derive(Clone, Copy)]
pub(super) enum CalibErr {
    Death,
    FullSupplyDeath,
    ExhaustedFood,
    StillFailedAfterFood,
    StoppedBeforeGoal,
}

pub(super) type CalibValue = Result<Option<super::Buffer>, CalibErr>;

/// Only shared by branches of one planning job, which all use the same
/// catalog snapshot. Resolve a graph once even if several workers hit a
/// cold key together. Inventory simulation and random draws remain private.
#[derive(Default)]
pub(super) struct Plans {
    pub(super) probes: ProbeBook,
    pub(super) fight_checks: super::mastery::fight::Checks,
    pub(super) pilot_cap: Option<f64>,
    pub(super) ingredient_policy: crate::planner::mastery::IngredientPolicy,
    // Only inspected after all candidates and their validation trials finish.
    hazards: Mutex<BTreeSet<String>>,
    // Unsafe pilot branches are reported separately from paid replay deaths.
    pub(super) screened_hazards: Arc<Mutex<BTreeSet<String>>>,
    optional: OnceLock<Box<Plans>>,
    pub(super) failed_fights: Mutex<Vec<crate::mastery::projections::Fight>>,
    entries: std::sync::RwLock<PlanStore>,
    pub(in crate::planner) next_step: bool,
    pub(super) screen_supplies: bool,
    pub(in crate::planner) observe_mastery: bool,
}
impl Plans {
    pub(super) fn for_job_with_probes(goal: &super::Goal, probes: ProbeBook) -> Self {
        Self {
            fight_checks: probes.guild.planner_cache.fight_checks.clone(),
            probes,
            ..Self::for_goal(goal)
        }
    }
    pub(super) fn for_guide(
        goal: &super::Goal,
        token: &SimJobToken,
        excluded: &BTreeSet<String>,
    ) -> Self {
        Self::for_job_with_probes(
            goal,
            ProbeBook::for_job(token).with_excluded_skills(excluded.clone()),
        )
    }
    pub(super) fn for_job(goal: &super::Goal, token: &SimJobToken) -> Self {
        Self::for_job_with_probes(goal, ProbeBook::for_job(token))
    }
    pub(super) fn for_goal(goal: &super::Goal) -> Self {
        Self {
            next_step: matches!(goal, super::Goal::Next {}),
            screen_supplies: matches!(
                goal,
                super::Goal::Guide { .. } | super::Goal::Mastery { .. }
            ),
            observe_mastery: matches!(goal, super::Goal::Mastery { .. })
                || matches!(goal, super::Goal::Guide { mastery_targets, max_all_masteries, .. }
                    if *max_all_masteries || !mastery_targets.is_empty()),
            ..Default::default()
        }
    }

    /// The job has one immutable set of exclusions. Keep the restricted
    /// graph index separate from mandatory work, including on a cold race.
    pub(super) fn optional(&self, excluded: &BTreeSet<String>) -> &Self {
        if excluded.is_empty() {
            return self;
        }
        let plans = self.optional.get_or_init(|| {
            Box::new(Self {
                probes: self.probes.with_excluded_skills(excluded.clone()),
                screened_hazards: self.screened_hazards.clone(),
                next_step: self.next_step,
                screen_supplies: self.screen_supplies,
                observe_mastery: self.observe_mastery,
                ..Default::default()
            })
        });
        debug_assert_eq!(&plans.probes.excluded_skills, excluded);
        plans
    }

    pub(super) fn take_hazards(&self) -> BTreeSet<String> {
        let mut hazards = {
            let mut guard = match self.hazards.lock() {
                Ok(g) => g,
                Err(e) => {
                    self.hazards.clear_poison();
                    e.into_inner()
                }
            };
            std::mem::take(&mut *guard)
        };
        if let Some(plans) = self.optional.get() {
            let mut opt_guard = match plans.hazards.lock() {
                Ok(g) => g,
                Err(e) => {
                    plans.hazards.clear_poison();
                    e.into_inner()
                }
            };
            hazards.append(&mut opt_guard);
        }
        hazards
    }

    pub(super) fn with_avoided_sources(&self, avoided_sources: BTreeSet<String>) -> Self {
        let mut probes = self.probes.clone();
        probes.avoided_sources = avoided_sources;
        Self {
            probes,
            screened_hazards: self.screened_hazards.clone(),
            observe_mastery: self.observe_mastery,
            screen_supplies: self.screen_supplies,
            next_step: self.next_step,
            ..Default::default()
        }
    }

    fn entry(&self, req: &ChainRequest) -> PlanCell {
        let hash = hash_chain_request_bucket(req);
        if let Ok(guard) = self.entries.read()
            && let Some(cell) = guard.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|(_, key, _)| {
                        key.target == req.target && key.mode == req.mode && key == req
                    })
                    .map(|(_, _, value)| Arc::clone(value))
            })
        {
            return cell;
        }
        let mut entries = match self.entries.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.buckets.clear();
                g.fifo.clear();
                g.next_seq = 0;
                self.entries.clear_poison();
                g
            }
        };
        if let Some((_, _, value)) = entries.buckets.get(&hash).and_then(|bucket| {
            bucket
                .iter()
                .rev()
                .find(|(_, key, _)| key.target == req.target && key.mode == req.mode && key == req)
        }) {
            return Arc::clone(value);
        }
        while entries.fifo.len() >= PLANS_LIMIT {
            if let Some((old_hash, old_seq)) = entries.fifo.pop_front()
                && let Some(bucket) = entries.buckets.get_mut(&old_hash)
            {
                bucket.retain(|(seq, _, _)| *seq != old_seq);
                if bucket.is_empty() {
                    entries.buckets.remove(&old_hash);
                }
            }
        }
        let seq = entries.next_seq;
        entries.next_seq = entries.next_seq.wrapping_add(1);
        let cell = Arc::new(OnceLock::new());
        entries.fifo.push_back((hash, seq));
        entries
            .buckets
            .entry(hash)
            .or_default()
            .push((seq, req.clone(), Arc::clone(&cell)));
        cell
    }

    /// Price hazardous supply branches on a separate pilot stream. The
    /// winner is fixed before drawing the requested replay. A paid death
    /// must not be an opportunity to switch to a new source or seed.
    fn resolve_supplies(
        &self,
        catalog: &GameCatalog,
        req: &ChainRequest,
        cache: Option<&MicroBracketCache>,
        initial: &SafetyProbes,
    ) -> Result<ResolvedDagPlan, String> {
        let mut retry = None;
        for _ in 0..4 {
            let plans = retry.as_ref().unwrap_or(self);
            let mut plan = resolve_dag_plan_with_probes(catalog, req, cache, Some(&plans.probes))?;
            plan.nodes[plan.root_idx].use_bank_first = false;
            if !self.screen_supplies
                || !matches!(
                    req.target,
                    crate::chain::ChainTarget::Item { .. }
                        | crate::chain::ChainTarget::Currency { .. }
                )
                || !plan
                    .nodes
                    .iter()
                    .any(|n| crate::chain::can_take_damage(&n.source_kind))
            {
                return Ok(plan);
            }
            let mut avoided = plans.probes.avoided_sources.clone();
            // A retry excludes different sources and needs its own screen.
            let fresh = SafetyProbes::default();
            let checks = if retry.is_none() { initial } else { &fresh };
            let failure = checks.first_failure(|i| -> Result<_, String> {
                if plans.probes.is_cancelled() {
                    return Err("Cancelled".into());
                }
                let draw = simulate_chain_trial_at(
                    catalog,
                    req,
                    &plan,
                    cache,
                    0x7361_6665_7479_0000 + i,
                    false,
                    PassiveStartSchedule::default(),
                );
                if plans.probes.is_cancelled() {
                    return Err("Cancelled".into());
                }
                Ok((draw.died || draw.lethal_oneshot_warning).then_some(draw))
            })?;
            if let Some(draw) = failure {
                for (node, sample) in plan.nodes.iter().zip(&draw.node_samples) {
                    if sample.died || sample.lethal_oneshot_warning {
                        if node.selection_reason
                            != crate::chain::SourceSelectionReason::AutoOptimized
                        {
                            return Err(format!("{} failed the safety check", node.source_label));
                        }
                        avoided.insert(node.source_id.clone());
                        self.screened_hazards
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(node.source_label.clone());
                    }
                }
            }
            if avoided == plans.probes.avoided_sources {
                return Ok(plan);
            }
            retry = Some(self.with_avoided_sources(avoided));
        }
        Err("No safe supply source found".into())
    }

    pub(super) fn get(
        &self,
        catalog: &GameCatalog,
        req: &ChainRequest,
        cache: Option<&MicroBracketCache>,
    ) -> Result<Arc<ResolvedDagPlan>, SimError> {
        let cancelled = || self.probes.is_cancelled();
        if cancelled() {
            return Err(SimError::Cancelled);
        }
        let compute_plan = |initial: &SafetyProbes| -> Result<Arc<ResolvedDagPlan>, String> {
            let mut plan = self.resolve_supplies(catalog, req, cache, initial)?;
            plan.observe_mastery = self.observe_mastery;
            // A combat drop as an ingredient has no independently checked
            // block or stock order. Only a validated Op::Block may recommend
            // a fight, including when it would be the first preparation step.
            if self.next_step
                && let Some(node) = plan.nodes.iter().find(|node| {
                    matches!(
                        node.source_kind,
                        SourceKind::CombatDrop { .. }
                            | SourceKind::DungeonReward { .. }
                            | SourceKind::CombatAreaReward { .. }
                            | SourceKind::SlayerMaster { .. }
                    )
                })
            {
                return Err(format!(
                    "{} needs a separate combat supply check",
                    node.source_label
                ));
            }
            Ok(Arc::new(plan))
        };
        if let Some(token) = self.probes.cancel_token.as_ref() {
            let key = PlanCacheKey {
                req: req.clone(),
                excluded_skills: self.probes.excluded_skills.clone(),
                avoided_sources: self.probes.avoided_sources.clone(),
                reserved_outputs: self.probes.reserved_outputs.clone(),
                excluded_fights: self.probes.guild.excluded.clone(),
                next_step: self.next_step,
                screen_supplies: self.screen_supplies,
                observe_mastery: self.observe_mastery,
            };
            let res =
                self.probes
                    .guild
                    .planner_cache
                    .get_or_compute_plan(key, token, |initial| {
                        let out = compute_plan(initial);
                        if token.is_cancelled() {
                            Err(SimError::Cancelled)
                        } else {
                            Ok(out)
                        }
                    })?;
            return res.map_err(SimError::InvalidTarget);
        }
        // Fallback for unit tests using `Plans::default()` without a job token.
        let cell = self.entry(req);
        if let Some(cached) = cell.get() {
            return cached.clone().map_err(SimError::InvalidTarget);
        }
        let computed = compute_plan(&SafetyProbes::default());
        if cancelled() {
            return Err(SimError::Cancelled);
        }
        cell.get_or_init(|| computed)
            .clone()
            .map_err(SimError::InvalidTarget)
    }
}

impl Ledger {
    /// Use the exact configured length (avoids subtracting two large timestamps).
    /// A block starts at a check-in. Only active time counts toward supplies.
    pub(super) fn scheduled_combat_hours(&self, ready: f64) -> Result<f64, SimError> {
        if self.schedule.is_continuous() {
            return super::combat::block_hours(&self.profile, None);
        }
        let clock = Clock::new(&self.schedule, &self.profile)?;
        let (index, _, _) = clock.interval(ready);
        let duration = clock.blocks[(index % clock.blocks.len() as u64) as usize];
        super::combat::block_hours(
            &self.profile,
            Some(duration.min(clock.cap.unwrap_or(f64::INFINITY))),
        )
    }

    /// Passive timers follow the committed wall clock, including waits and
    /// work in another skill. A concurrent lane only advances the uncovered
    /// tail. Never age a newly credited plot for time before its completion.
    pub(super) fn advance_elapsed(&mut self, catalog: &GameCatalog, end: f64) {
        if end > self.elapsed_hours {
            crate::passive::age_farming_bonuses(
                catalog,
                &mut self.profile,
                self.elapsed_hours,
                end,
            );
            self.elapsed_hours = end;
        }
    }

    /// A larger food order can move the fight back into a short block.
    /// If prep moved to a different check-in, the original order is safe
    /// only at the next occurrence of the window it was tested against.
    pub(super) fn align_combat_window(
        &mut self,
        catalog: &GameCatalog,
        hours: f64,
    ) -> Result<f64, SimError> {
        if self.schedule.is_continuous() {
            return Ok(0.);
        }
        let clock = Clock::new(&self.schedule, &self.profile)?;
        let ready = clock.interaction(self.elapsed_hours).0;
        let (index, _, _) = clock.interval(ready);
        let mut start = ready;
        let i = (index % clock.blocks.len() as u64) as usize;
        for offset in 0..clock.blocks.len() {
            let block = clock.blocks[(i + offset) % clock.blocks.len()];
            if (block.min(clock.cap.unwrap_or(f64::INFINITY)) - hours).abs() <= TIME_EPSILON {
                if offset == 0 {
                    return Ok(0.);
                }
                let wait = start - self.elapsed_hours;
                self.advance_elapsed(catalog, start);
                self.next_interaction_hours = start;
                return Ok(wait);
            }
            start += block;
        }
        Err(SimError::UnsafeRoute(
            "No check-in matches the validated combat duration".into(),
        ))
    }

    // Preparation can move the final action into a different check-in window.
    // A one-hour safety check cannot justify an eight-hour unattended fight.
    pub(super) fn check_next_window(&self) -> Result<(), SimError> {
        if self.schedule.is_continuous() {
            return Ok(());
        }
        for (index, step) in self.steps.iter().enumerate() {
            if !matches!(
                step.step.skill_id.as_str(),
                "MelvorBase:Combat"
                    | "MelvorBase:Agility"
                    | "MelvorBase:Thieving"
                    | "MelvorBase:Hunting"
            ) {
                continue;
            }
            let clock = Clock::new(&self.schedule, &self.profile)?;
            let (_, start, end) = clock.interval(step.start_hours);
            let window = (end - start).min(clock.cap.unwrap_or(f64::INFINITY));
            // Skill duration limits round to the nearest game tick.
            let tick_hours = 1. / (3600. * crate::stats::TICKS_PER_SECOND);
            if index + 1 != self.steps.len() || (step.step.active_hours - window).abs() > tick_hours
            {
                return Err(SimError::UnsafeRoute(format!(
                    "{} needs a separate safety check for its scheduled window",
                    step.step.label
                )));
            }
        }
        Ok(())
    }

    /// Time on the critical path with no active work. Adding passive waits
    /// per node would count the same interval twice when work overlaps.
    pub(super) fn idle_hours(&self) -> f64 {
        (self.elapsed_hours - self.steps.iter().map(|s| s.step.active_hours).sum::<f64>()).max(0.)
    }

    pub fn new(mut profile: PlayerProfile, schedule: AfkSchedule) -> Self {
        if profile.owned_pool.currencies.contains_key(GOLD)
            && let Some(gp) = profile.owned_pool.currencies.remove("MelvorBase:GP")
        {
            *profile
                .owned_pool
                .currencies
                .entry(GOLD.into())
                .or_default() += gp;
        }
        for (id, &quantity) in &profile.owned_pool.consumable_quantities {
            profile
                .owned_pool
                .bank_quantities
                .insert(id.clone(), quantity);
        }
        profile.afk_schedule = schedule.clone();
        Self {
            profile,
            ranching: Default::default(),
            steps: Vec::new(),
            elapsed_hours: 0.0,
            next_interaction_hours: 0.0,
            manual_switches: 0,
            check_ins: 0,
            schedule,
            check_in_indices: CheckIns::default(),
            last_setup: None,
            last_switch_time: None,
            harvest: HarvestCapture::Off,
        }
    }

    /// Apply an external outcome to the same inventory and clock used for production.
    /// A funded partial outcome commits its actual work and returns false.
    pub(super) fn can_record_planting(&self) -> bool {
        matches!(self.harvest, HarvestCapture::Off)
    }
    pub(super) fn record_planting(&mut self) {
        self.harvest = HarvestCapture::Armed;
    }

    pub(super) fn take_planting(&mut self) -> Option<(Self, PendingHarvest)> {
        let HarvestCapture::Planted(snapshot) = std::mem::take(&mut self.harvest) else {
            return None;
        };
        let (opening, entry) = *snapshot;
        let report = opening.steps.len().checked_sub(1)?;
        if opening.steps.len() != self.steps.len()
            || (self.steps[report].finish_hours - self.elapsed_hours).abs() > TIME_EPSILON
        {
            return None;
        }
        Some((opening, PendingHarvest { entry, report }))
    }

    pub(super) fn finish_planting(
        &mut self,
        catalog: &GameCatalog,
        mut pending: PendingHarvest,
    ) -> Result<bool, SimError> {
        let report = pending.report;
        let finish = self.steps[report].finish_hours;
        if self.steps[report + 1..].iter().any(|s| {
            s.step.passive_hours > 0.
                || s.step.skill_id == "MelvorBase:Farming"
                    && !s.step.activity_id.starts_with("farming_plot:")
        }) {
            return Ok(false);
        }
        let after = self.elapsed_hours;
        self.advance_elapsed(catalog, finish);
        let new_plots: BTreeSet<String> = pending
            .entry
            .progress
            .as_ref()
            .into_iter()
            .flat_map(|prog| prog.passive.iter())
            .flat_map(|res| res.successor_plots.keys().cloned())
            .collect();
        self.credit_completion(catalog, report, &mut pending.entry)?;
        if after > finish && !new_plots.is_empty() {
            // Age only the newly credited plot assignments across `[finish, after]`
            // without re-aging pre-existing plots that already aged to `after`.
            let mut other_plots = BTreeMap::new();
            for plot_id in self
                .profile
                .farming
                .plot_assignments
                .keys()
                .filter(|id| !new_plots.contains(*id))
                .cloned()
                .collect::<Vec<_>>()
            {
                if let Some(a) = self.profile.farming.plot_assignments.remove(&plot_id) {
                    other_plots.insert(plot_id, a);
                }
            }
            crate::passive::age_farming_bonuses(catalog, &mut self.profile, finish, after);
            self.profile.farming.plot_assignments.extend(other_plots);
        }
        self.next_interaction_hours = self
            .next_interaction_hours
            .max(self.steps[report].next_interaction_hours);
        self.check_ins = self.check_in_indices.count();
        Ok(true)
    }

    pub fn apply_timed(
        &mut self,
        catalog: &GameCatalog,
        step: TimedStep,
    ) -> Result<bool, SimError> {
        let complete = step.complete;
        let queued = QueuedStep {
            bank_withdrawals: step.inputs.clone(),
            step: Some(step),
            ..QueuedStep::default()
        };
        let result = self.replay(catalog, vec![queued], None)?;
        Ok(complete && result.completed.contains(&0))
    }

    /// Only a funded replay can earn unlocks. Forecast averages and rejected
    /// supply orders have no combat events to settle.
    pub(super) fn apply_observed_combat(
        &mut self,
        catalog: &GameCatalog,
        target: &crate::combat::CombatTarget,
        step: TimedStep,
        completions: Vec<CombatCompletion>,
        mastery: &Stock,
    ) -> Result<bool, SimError> {
        if !self.apply_verified_combat(catalog, target, step)? {
            return Ok(false);
        }
        credit_combat(&mut self.profile, completions);
        credit_tasks(catalog, &mut self.profile, mastery);
        Ok(true)
    }

    /// Apply a verified combat replay whose simulator enforced chronological
    /// currency availability (e.g. Slayer task coins funding later rerolls or
    /// extensions). Only intra-block inflows of the Slayer master's reward
    /// currency that are actually credited by this completed step may fund
    /// same-step fees, preserving gross receipts without double counting or
    /// negative balances.
    pub(super) fn apply_verified_combat(
        &mut self,
        catalog: &GameCatalog,
        target: &crate::combat::CombatTarget,
        step: TimedStep,
    ) -> Result<bool, SimError> {
        let complete = step.complete;
        let intra_block_currencies = if complete && step.skill_id == "MelvorBase:Combat" {
            match target {
                crate::combat::CombatTarget::SlayerMaster(id) => catalog
                    .slayer_masters
                    .get(id)
                    .filter(|master| {
                        !master.reward_currency.is_empty()
                            && master.reward_currency != "MelvorBase:PrayerPoints"
                    })
                    .map(|master| BTreeSet::from([master.reward_currency.clone()]))
                    .unwrap_or_default(),
                _ => BTreeSet::new(),
            }
        } else {
            BTreeSet::new()
        };
        let queued = QueuedStep {
            bank_withdrawals: step.inputs.clone(),
            step: Some(step),
            intra_block_currencies,
            ..QueuedStep::default()
        };
        let result = self.replay(catalog, vec![queued], None)?;
        Ok(complete && result.completed.contains(&0))
    }

    /// Apply the non-inventory events of a funded plot or pen. Mastery
    /// increments and harvest history are credited by the step itself.
    pub(super) fn credit_passive(
        &mut self,
        catalog: &GameCatalog,
        res: crate::passive::PassiveTrialOutcome,
    ) {
        crate::mastery::register_pen_updates(catalog, &mut self.profile, &res);
        if let Some(mill) = res.successor_mill {
            self.profile.farming.grain_mill = Some(mill);
        }
        for (animal, minutes) in res.ranching_animal_minutes_alive {
            let entry = self
                .profile
                .ranching_animal_statistics
                .entry("MelvorBase:RanchingAnimalTimeSpentAliveStatistic".into())
                .or_default()
                .entry(animal)
                .or_default();
            *entry = crate::passive::add_ranching_animal_minutes_hours(*entry, minutes);
        }
        for plot_id in res.successor_plots.keys() {
            self.profile.farming.bonus_ticks_left.remove(plot_id);
        }
        self.profile
            .farming
            .bonus_ticks_left
            .extend(res.successor_bonus_ticks_left);
        self.profile
            .farming
            .plot_assignments
            .extend(res.successor_plots);
        self.ranching
            .apply(res.successor_ranching, &mut self.profile);
    }

    /// Commit a single launch atomically. A concurrent quote is only valid
    /// when all the pens can start together and pay their full inputs then.
    pub(super) fn apply_passives(
        &mut self,
        catalog: &GameCatalog,
        batches: Vec<(TimedStep, BTreeSet<String>)>,
        continuing: bool,
    ) -> Result<bool, SimError> {
        let count = batches.len();
        let mut used = BTreeSet::new();
        let mut queued = Vec::with_capacity(count);
        for (step, slots) in batches {
            if !step.complete
                || (count > 1 && slots.is_empty())
                || slots.iter().any(|land| !used.insert(land.clone()))
            {
                return Ok(false);
            }
            queued.push(QueuedStep {
                bank_withdrawals: step.inputs.clone(),
                step: Some(step),
                slots,
                continuing,
                ..QueuedStep::default()
            });
        }
        let (working, result) = self.simulate_replay(catalog, queued, None)?;
        if result.completed.len() != count {
            return Ok(false);
        }
        *self = working;
        Ok(true)
    }

    /// Replay one seed of a chain against the current inventory. The root makes additional
    /// units; existing target stock can fund other operations but does not fulfill root demand.
    pub fn apply_chain(
        &mut self,
        catalog: &GameCatalog,
        request: &ChainRequest,
        cache: Option<&MicroBracketCache>,
        seed: u64,
        token: &SimJobToken,
    ) -> Result<ChainExecution, SimError> {
        self.apply_cached_chain(&Plans::default(), catalog, request, cache, seed, token)
    }
    pub(super) fn apply_cached_chain(
        &mut self,
        plans: &Plans,
        catalog: &GameCatalog,
        request: &ChainRequest,
        cache: Option<&MicroBracketCache>,
        seed: u64,
        token: &SimJobToken,
    ) -> Result<ChainExecution, SimError> {
        check_cancel(Some(token))?;
        let clock = Clock::new(&self.schedule, &self.profile)?;
        if matches!(request.mode, CalcMode::MaxFromStock) {
            return Err(SimError::InvalidTarget(
                "Use an explicit quantity, duration or training goal for planner replay".into(),
            ));
        }
        if request.preview_locked {
            return Err(SimError::InvalidTarget(
                "Planner routes require current unlocks".into(),
            ));
        }
        let mut req = request.clone();
        req.profile = self.profile.clone();
        req.afk_schedule = Some(self.schedule.clone());
        for loadout in req
            .profile
            .skill_loadouts
            .values_mut()
            .chain(req.profile.slayer_preferences.enemy_loadouts.values_mut())
            .chain(
                req.node_overrides
                    .values_mut()
                    .filter_map(|config| config.loadout.as_mut()),
            )
        {
            use_finite_supplies(loadout);
        }
        if plans.screen_supplies
            && let crate::chain::ChainTarget::Item { item_id: id }
            | crate::chain::ChainTarget::Currency { currency_id: id } = &req.target
            && super::guide::matrix::needs_supply_kit(catalog, &req.profile, id)
        {
            super::guide::matrix::prepare_supply_kit(
                catalog,
                &mut req.profile,
                &plans.probes.excluded_skills,
                id,
            );
        }
        let plan = plans.get(catalog, &req, cache)?;
        let root = plan.root_idx;

        // Mastery rewards are settled at the actual rank milestone. A quest
        // claim is already earned and must be consumed exactly once.
        if let Some(node) = plan
            .nodes
            .iter()
            .find(|node| matches!(node.source_kind, SourceKind::MasteryGuildReward { .. }))
        {
            return Ok(ChainExecution {
                warnings: vec![format!("{} requires a one-time claim", node.display_name)],
                ..ChainExecution::default()
            });
        }

        // Passive steps are anchored to their actual wall-clock check-in start times on the
        // ledger clock (after prior work, upstream prep, and shared passive slot waits).
        let base_passive_start = clock.interaction(self.elapsed_hours).0;
        let mut passive_starts: BTreeMap<usize, f64> = BTreeMap::new();
        let mut seen_starts: Vec<BTreeMap<usize, f64>> = Vec::new();
        let (sample, partial, output_quantity, working, result) = {
            let mut attempt = 0usize;
            loop {
                check_cancel(Some(token))?;
                let schedule_starts = PassiveStartSchedule {
                    ranching: Some(&self.ranching),
                    base_hours: base_passive_start,
                    by_node: (!passive_starts.is_empty()).then_some(&passive_starts),
                };
                let simulate = |req: &ChainRequest| {
                    simulate_chain_trial_at(
                        catalog,
                        req,
                        &plan,
                        cache,
                        seed,
                        false,
                        schedule_starts,
                    )
                };
                let mut sample = simulate(&req);
                let mut partial = false;
                if let CalcMode::TargetQuantity(requested) = req.mode
                    && sample.incomplete
                    && !sample.died
                    && sample.output_quantity < requested as f64
                    && plan
                        .nodes
                        .iter()
                        .zip(&sample.node_samples)
                        .any(|(node, outcome)| {
                            node.parent_idx.is_some()
                                && node.use_bank_first
                                && matches!(node.source_kind, SourceKind::UseBankStock)
                                && outcome.qty_from_bank > 0.0
                                && outcome.qty_produced < outcome.qty_demanded
                        })
                {
                    // Replay the largest funded prefix for a finite ingredient source. Preserve an
                    // interrupted combat attempt as sampled, including its actual costs and elapsed time.
                    let (mut lo, mut hi) = (0, requested);
                    while hi > lo + 1 {
                        check_cancel(Some(token))?;
                        let mid = lo + (hi - lo) / 2;
                        let mut prefix_req = req.clone();
                        prefix_req.mode = CalcMode::TargetQuantity(mid);
                        let attempt = simulate(&prefix_req);
                        if attempt.incomplete {
                            hi = mid;
                        } else {
                            lo = mid;
                            if attempt.output_quantity >= sample.output_quantity {
                                sample = attempt;
                                partial = true;
                            }
                        }
                    }
                }
                check_cancel(Some(token))?;
                if plans.next_step
                    && sample
                        .node_samples
                        .iter()
                        .filter(|node| node.passive_wall_hours > 0.)
                        .flat_map(|node| &node.replay_passive_slots)
                        .any(|slot| self.passive_slot_in_use(slot))
                {
                    return Err(SimError::InvalidTarget(format!(
                        "{} would restart an occupied plot or enclosure. Keep the existing work running.",
                        plan.nodes[root].display_name
                    )));
                }
                let queued = chain_steps(catalog, &plan, &sample);
                let output_quantity = queued[root].step.as_ref().map_or(0, |step| {
                    let node = &plan.nodes[root];
                    if node.is_combat_activity() {
                        step.actions
                    } else if node.is_currency {
                        step.currencies_gained
                            .get(&node.item_id)
                            .copied()
                            .unwrap_or(0)
                            .saturating_sub(sample.node_samples[root].replay_slayer_fees)
                    } else {
                        step.outputs.get(&node.item_id).copied().unwrap_or(0)
                    }
                });
                let (working, result) = self.simulate_replay(catalog, queued, Some(token))?;
                let mut sim_starts = BTreeMap::new();
                let mut next_starts = BTreeMap::new();
                let mut phase_changed = false;
                if result.blocked.is_empty() {
                    for (idx, outcome) in sample.node_samples.iter().enumerate() {
                        if let Some(sim_start) = outcome.replay_passive_start_hours
                            && let Some(&actual_start) = result.started_at.get(&idx)
                        {
                            sim_starts.insert(idx, sim_start);
                            next_starts.insert(idx, actual_start);
                            if (actual_start - sim_start).abs() > TIME_EPSILON {
                                phase_changed = true;
                            }
                        }
                    }
                }
                let repeated = phase_changed
                    && seen_starts.iter().any(|prev| {
                        prev.len() == next_starts.len()
                            && prev.iter().zip(&next_starts).all(|((k1, v1), (k2, v2))| {
                                k1 == k2 && (v1 - v2).abs() <= TIME_EPSILON
                            })
                    });
                if !phase_changed {
                    break (sample, partial, output_quantity, working, result);
                }
                // A correction can propagate through a whole chain of plots.
                // Never commit a harvest using an earlier check-in phase.
                if repeated || attempt >= 8 + 2 * plan.nodes.len() {
                    return Err(SimError::InvalidTarget(format!(
                        "Could not reconcile the check-in times for {}. Plan the passive ingredients separately.",
                        plan.nodes[root].display_name
                    )));
                }
                seen_starts.push(sim_starts);
                passive_starts = next_starts;
                attempt += 1;
            }
        };
        let mut danger = None;
        if sample.died || sample.lethal_oneshot_warning {
            let mut hazards = match plans.hazards.lock() {
                Ok(g) => g,
                Err(e) => {
                    plans.hazards.clear_poison();
                    e.into_inner()
                }
            };
            for (node, draw) in plan.nodes.iter().zip(&sample.node_samples) {
                if !draw.died && !draw.lethal_oneshot_warning {
                    continue;
                }
                if matches!(
                    node.selection_reason,
                    crate::chain::SourceSelectionReason::AutoOptimized
                ) {
                    hazards.insert(node.source_id.clone());
                }
                if danger.is_none() || draw.died {
                    danger = Some(format!("{} via {}", node.display_name, node.source_label));
                }
            }
        }
        let mut warnings = Vec::new();
        if !plan.nodes[root].requirement_status.is_unlocked() {
            warnings.push(format!("{} is locked", plan.nodes[root].display_name));
        }
        if partial || sample.incomplete || sample.xp_goal_unmet {
            warnings.push(format!(
                "{} stopped before reaching the goal",
                plan.nodes[root].display_name
            ));
        }
        if sample.lethal_oneshot_warning {
            warnings.push("A hit can exceed the configured Auto-Eat margin".into());
        }
        if sample
            .node_samples
            .iter()
            .any(|node| node.passive_wall_hours > 0.0)
        {
            warnings.push(
                "Passive batches use a fresh cycle when a remaining timer is unavailable".into(),
            );
        }
        *self = working;
        let ran_root = result.completed.contains(&root);
        let unfunded = !result.blocked.is_empty();
        let mut reasons = result.blocked;
        reasons.extend(warnings);
        Ok(ChainExecution {
            output_quantity: if ran_root { output_quantity } else { 0 },
            complete: ran_root
                && !unfunded
                && !partial
                && !sample.incomplete
                && !sample.xp_goal_unmet
                && !sample.lethal_oneshot_warning,
            died: sample.died,
            lethal: sample.lethal_oneshot_warning,
            danger,
            warnings: reasons,
        })
    }

    fn passive_slot_in_use(&self, slot: &str) -> bool {
        if let Some(id) = slot.strip_prefix("farm_plot:") {
            return self
                .profile
                .farming
                .plot_assignments
                .get(id)
                .is_some_and(|plot| plot.recipe_id.is_some());
        }
        slot.strip_prefix("ranch_land:")
            .and_then(|id| self.profile.ranching.enclosures.get(id))
            .is_some_and(|pen| pen.animals.iter().any(|animal| animal.count > 0))
    }

    fn replay(
        &mut self,
        catalog: &GameCatalog,
        queued: Vec<QueuedStep>,
        token: Option<&SimJobToken>,
    ) -> Result<ReplayResult, SimError> {
        let (working, result) = self.simulate_replay(catalog, queued, token)?;
        *self = working;
        Ok(result)
    }

    fn credit_completion(
        &mut self,
        catalog: &GameCatalog,
        report: usize,
        queued: &mut QueuedStep,
    ) -> Result<(), SimError> {
        let step = &self.steps[report];
        if let Some(id) = queued.quest_claim.take() {
            if self.profile.has_completed_quest(&id) || !self.profile.claimable_quests.contains(&id)
            {
                return Err(SimError::InvalidTarget(format!(
                    "{} is no longer claimable",
                    step.step.label
                )));
            }
            self.profile.complete_quest(id);
        }
        let deferred = std::mem::take(&mut queued.deferred_currency_fees);
        credit_outputs(catalog, &mut self.profile, &step.step, deferred);
        if let Some(id) = queued.purchase_id.take() {
            let count = self.profile.shop_purchases.entry(id).or_default();
            *count = count.saturating_add(step.step.actions.min(u32::MAX as u64) as u32);
        }
        if let Some(mut progress) = queued.progress.take() {
            for res in std::mem::take(&mut progress.passive) {
                self.credit_passive(catalog, res);
            }
            credit_skill_progress(catalog, &mut self.profile, *progress);
        }
        let step = &mut self.steps[report];
        step.leftovers = balances(&self.profile, &step.step);
        Ok(())
    }

    fn simulate_replay(
        &self,
        catalog: &GameCatalog,
        mut queued: Vec<QueuedStep>,
        token: Option<&SimJobToken>,
    ) -> Result<(Ledger, ReplayResult), SimError> {
        check_cancel(token)?;
        let clock = Clock::new(&self.schedule, &self.profile)?;
        for step in queued.iter_mut().filter_map(|entry| entry.step.as_mut()) {
            if step.setup_key.starts_with('{')
                && let Ok(loadout) = serde_json::from_str::<SkillLoadout>(&step.setup_key)
            {
                step.setup_key = setup_key(&loadout);
            }
        }
        let mut working = self.clone();
        let mut result = ReplayResult::default();
        let mut pending: BTreeSet<_> = (0..queued.len()).collect();
        let mut active_until = working.elapsed_hours;
        let mut time = active_until;
        let mut running = Vec::<(usize, usize)>::new();
        let mut failed = BTreeSet::new();
        let mut slot_busy_until: BTreeMap<String, f64> = BTreeMap::new();
        let mut completed_at = vec![self.elapsed_hours; queued.len()];
        let priority = elapsed::preparation_order(
            queued
                .iter()
                .map(|q| q.step.as_ref().map_or(0., |s| s.passive_hours)),
            |i| queued[i].dependencies.iter(),
        );

        while !pending.is_empty() || !running.is_empty() {
            check_cancel(token)?;
            for index in (0..running.len()).rev() {
                let (node, report) = running[index];
                let finish = working.steps[report].finish_hours;
                if finish <= time + TIME_EPSILON {
                    working.advance_elapsed(catalog, finish);
                    working.credit_completion(catalog, report, &mut queued[node])?;
                    completed_at[node] = finish;
                    result.completed.insert(node);
                    running.remove(index);
                }
            }

            let mut ready = Vec::new();
            let mut next_event = running
                .iter()
                .map(|&(_, index)| working.steps[index].finish_hours)
                .fold(f64::INFINITY, f64::min);
            for &index in &pending {
                let entry = &queued[index];
                if entry.dependencies.iter().any(|dep| failed.contains(dep)) {
                    ready.push((index, false));
                    continue;
                }
                if !entry.dependencies.is_subset(&result.completed) {
                    continue;
                }
                let Some(step) = entry.step.as_ref() else {
                    ready.push((index, true));
                    continue;
                };
                let is_passive = is_passive_step(entry, step);
                let slot_available = entry
                    .slots
                    .iter()
                    .filter_map(|slot| slot_busy_until.get(slot))
                    .copied()
                    .fold(time, f64::max);
                let earliest = if is_passive {
                    slot_available
                } else {
                    slot_available.max(active_until)
                };
                let needs_click =
                    !entry.continuing && needs_interaction(&working, step, is_passive, earliest);
                let start = if needs_click {
                    clock.interaction(earliest).0
                } else {
                    earliest
                };
                if start <= time + TIME_EPSILON {
                    ready.push((index, true));
                } else {
                    next_event = next_event.min(start);
                }
            }

            // Reserve passive slots first, leaving independent active work free to run.
            // Preserve continuation affinity for active steps at the same timestamp so
            // gathering for multiple branches completes before switching to crafting.
            ready.sort_by_key(|&(index, _)| {
                let non_passive = queued[index]
                    .step
                    .as_ref()
                    .is_some_and(|s| !is_passive_step(&queued[index], s));
                let occupies_skill = non_passive
                    && queued[index]
                        .step
                        .as_ref()
                        .is_some_and(|s| s.active_hours > 0.);
                let continues_last = non_passive
                    && queued[index].step.as_ref().is_some_and(|s| {
                        working.last_setup.as_ref().is_some_and(|(a, k, ended)| {
                            a == &s.activity_id
                                && k == &s.setup_key
                                && (time - *ended).abs() <= TIME_EPSILON
                        })
                    });
                (
                    non_passive,
                    occupies_skill,
                    queued[index].passive_wave,
                    if non_passive {
                        priority.get(index).copied().unwrap_or(usize::MAX)
                    } else {
                        0
                    },
                    !continues_last,
                    index,
                )
            });
            if let Some((index, supplied)) = ready.into_iter().next() {
                pending.remove(&index);
                if !supplied {
                    failed.insert(index);
                    continue;
                }
                let Some(mut step) = queued[index].step.take() else {
                    result.completed.insert(index);
                    completed_at[index] = queued[index]
                        .dependencies
                        .iter()
                        .map(|&dep| completed_at[dep])
                        .fold(self.elapsed_hours, f64::max);
                    continue;
                };
                resolve_currency_keys(&working.profile, &mut step.currencies_spent);
                resolve_currency_keys(&working.profile, &mut step.currencies_gained);
                let intra_block_currencies: BTreeSet<String> = queued[index]
                    .intra_block_currencies
                    .iter()
                    .map(|id| currency_balance_key(&working.profile, id).to_owned())
                    .collect();
                let shortage = first_shortage(&working.profile, &step, &intra_block_currencies)
                    .or_else(|| {
                        queued[index]
                            .minimum_inputs
                            .iter()
                            .find(|&(id, &required)| {
                                if catalog.currencies.contains_key(id) || is_gp_currency(id) {
                                    (working
                                        .profile
                                        .owned_pool
                                        .currency(currency_balance_key(&working.profile, id))
                                        .max(0) as u64)
                                        < required
                                } else {
                                    working.profile.owned_pool.bank_quantity(id) < required
                                }
                            })
                            .map(|(id, _)| id.clone())
                    });
                if let Some(item) = shortage {
                    result.blocked.push(format!(
                        "{} needs more {}",
                        step.label,
                        display_item(catalog, &item)
                    ));
                    failed.insert(index);
                    continue;
                }
                validate_time(&step)?;
                queued[index].deferred_currency_fees =
                    spend_inputs(&mut working.profile, &step, &intra_block_currencies);
                let is_passive = step.passive_hours > 0.0 || !queued[index].slots.is_empty();
                let click = !queued[index].continuing
                    && needs_interaction(&working, &step, is_passive, time);
                if click {
                    if let Some(check_in) = clock.interaction(time).1.filter(|&index| index > 0) {
                        working.check_in_indices.insert(check_in);
                    }
                    if (working.last_setup.is_some() || time > TIME_EPSILON)
                        && working
                            .last_switch_time
                            .is_none_or(|last| time - last > TIME_EPSILON)
                    {
                        working.manual_switches += 1;
                        working.last_switch_time = Some(time);
                    }
                }
                let next_active = if is_passive {
                    time
                } else {
                    clock.work(time, step.active_hours, &mut working.check_in_indices)
                };
                let mut finish = if is_passive {
                    time + step.passive_hours
                } else {
                    next_active
                };
                if queued[index].manual_harvest {
                    let (harvest_time, check_in) = clock.interaction(finish);
                    if (harvest_time - finish).abs() <= TIME_EPSILON {
                        if let Some(check_in) = check_in.filter(|&index| index > 0) {
                            working.check_in_indices.insert(check_in);
                        }
                    } else if queued[index].slots.is_empty() {
                        finish = harvest_time;
                        if let Some(check_in) = check_in.filter(|&index| index > 0) {
                            working.check_in_indices.insert(check_in);
                        }
                    }
                }
                if !finish.is_finite() {
                    return Err(SimError::InvalidSchedule(
                        "Unrepresentable step finish time".into(),
                    ));
                }
                if !is_passive {
                    working.last_setup = if step.complete {
                        Some((step.activity_id.clone(), step.setup_key.clone(), finish))
                    } else {
                        None
                    };
                }
                let latest_dependency = queued[index]
                    .dependencies
                    .iter()
                    .map(|&dep| completed_at[dep])
                    .fold(self.elapsed_hours, f64::max);
                let slot_ready = queued[index]
                    .slots
                    .iter()
                    .filter_map(|slot| slot_busy_until.get(slot))
                    .copied()
                    .fold(latest_dependency, f64::max);
                for slot in &queued[index].slots {
                    slot_busy_until.insert(slot.clone(), finish);
                }
                let wait = if is_passive {
                    (time - slot_ready).max(0.0) + (finish - time - step.passive_hours).max(0.0)
                } else {
                    (time - latest_dependency.max(active_until)).max(0.0)
                        + (finish - time - step.active_hours).max(0.0)
                };
                if !is_passive && step.active_hours > 0.0 {
                    active_until = next_active;
                }
                result.started_at.insert(index, time);
                working.steps.push(PlanStep {
                    mastery: None,
                    step,
                    start_hours: time,
                    finish_hours: finish,
                    wait_hours: wait,
                    next_interaction_hours: clock.interaction(finish).0,
                    bank_withdrawals: std::mem::take(&mut queued[index].bank_withdrawals),
                    passive_slots: queued[index].slots.len(),
                    leftovers: Stock::new(),
                    required_outputs: Stock::new(),
                });
                if matches!(working.harvest, HarvestCapture::Armed)
                    && is_passive
                    // Already banked leaves can remain as dependency
                    // markers. They have no action, timer or later payout.
                    && pending.iter().all(|&i| queued[i].step.is_none())
                    && running.is_empty()
                    && working.steps.last().is_some_and(|s| {
                        matches!(s.step.skill_id.as_str(), "MelvorBase:Farming" | "MelvorBase:Ranching") && s.step.passive_hours > 0.
                    })
                {
                    let mut opening = working.clone();
                    opening.harvest = HarvestCapture::Off;
                    opening.advance_elapsed(catalog, time);
                    opening.next_interaction_hours = clock.interaction(time).0;
                    opening.check_ins = opening.check_in_indices.count();
                    working.harvest =
                        HarvestCapture::Planted(Box::new((opening, queued[index].clone())));
                }
                running.push((index, working.steps.len() - 1));
                continue;
            }
            if !next_event.is_finite() {
                if !pending.is_empty() {
                    result
                        .blocked
                        .push("Supply steps have a dependency cycle".into());
                }
                break;
            }
            time = next_event;
        }

        working.next_interaction_hours = clock.interaction(working.elapsed_hours).0;
        working.check_ins = working.check_in_indices.count();
        check_cancel(token)?;
        Ok((working, result))
    }
}

fn is_passive_step(entry: &QueuedStep, step: &TimedStep) -> bool {
    step.passive_hours > 0.0 || !entry.slots.is_empty()
}

fn needs_interaction(ledger: &Ledger, step: &TimedStep, is_passive: bool, earliest: f64) -> bool {
    is_passive
        || ledger
            .last_setup
            .as_ref()
            .is_none_or(|(activity, setup, ended_at)| {
                activity != &step.activity_id
                    || setup != &step.setup_key
                    || (earliest - *ended_at).abs() > TIME_EPSILON
            })
}

fn validate_time(step: &TimedStep) -> Result<(), SimError> {
    if [step.active_hours, step.passive_hours]
        .into_iter()
        .any(|hours| !hours.is_finite() || hours < 0.0)
    {
        return Err(SimError::InvalidSchedule(
            "Step time must be finite and nonnegative".into(),
        ));
    }
    Ok(())
}

fn check_cancel(token: Option<&SimJobToken>) -> Result<(), SimError> {
    if token.is_some_and(SimJobToken::is_cancelled) {
        return Err(SimError::Cancelled);
    }
    Ok(())
}

fn use_finite_supplies(loadout: &mut SkillLoadout) {
    for slot in [
        &mut loadout.food,
        &mut loadout.potion,
        &mut loadout.bait,
        &mut loadout.trap,
        &mut loadout.ammo,
    ]
    .into_iter()
    .filter_map(Option::as_mut)
    .chain(loadout.extra_consumables.values_mut())
    {
        if slot.depletion_mode == DepletionMode::Infinite {
            slot.depletion_mode = DepletionMode::Deplete;
        }
        slot.quantity_override = None;
    }
    if loadout.rune_depletion_mode == DepletionMode::Infinite {
        loadout.rune_depletion_mode = DepletionMode::Deplete;
    }
    if loadout.prayer_depletion_mode == DepletionMode::Infinite {
        loadout.prayer_depletion_mode = DepletionMode::Deplete;
    }
}

fn display_item(catalog: &GameCatalog, id: &str) -> String {
    catalog
        .items
        .get(id)
        .map(|item| item.display_name.clone())
        .or_else(|| {
            catalog
                .currencies
                .get(id)
                .map(|currency| currency.display_name.clone())
        })
        .unwrap_or_else(|| id.to_owned())
}

pub(super) fn currency_balance_key<'a>(profile: &PlayerProfile, id: &'a str) -> &'a str {
    mi2_data::profile::currency_balance_key(&profile.owned_pool.currencies, id)
}

pub(super) fn resolve_currency_keys(profile: &PlayerProfile, currencies: &mut Stock) {
    let gold_key = currency_balance_key(profile, GOLD);
    let gp = "MelvorBase:GP";
    if gold_key != GOLD {
        let amount = currencies.remove(GOLD).unwrap_or(0);
        add_quantity(currencies, gold_key, amount);
    } else if let Some(amount) = currencies.remove(gp) {
        add_quantity(currencies, GOLD, amount);
    }
}

fn first_shortage(
    profile: &PlayerProfile,
    step: &TimedStep,
    intra_block_currencies: &BTreeSet<String>,
) -> Option<String> {
    step.inputs
        .iter()
        .find(|&(id, &amount)| profile.owned_pool.bank_quantity(id) < amount)
        .or_else(|| {
            step.currencies_spent.iter().find(|&(id, &amount)| {
                let key = currency_balance_key(profile, id);
                let balance = profile.owned_pool.currency(key).max(0) as u64;
                let inflow = if intra_block_currencies.contains(key) {
                    step.currencies_gained.get(key).copied().unwrap_or(0)
                } else {
                    0
                };
                balance.saturating_add(inflow) < amount
            })
        })
        .map(|(id, _)| id.to_owned())
}

fn set_item_balance(profile: &mut PlayerProfile, id: &str, quantity: u64) {
    profile.owned_pool.set_bank_quantity(id, quantity);
    if profile.owned_pool.consumable_quantities.contains_key(id) {
        profile.owned_pool.set_consumable_quantity(id, quantity);
    }
}

fn spend_inputs(
    profile: &mut PlayerProfile,
    step: &TimedStep,
    intra_block_currencies: &BTreeSet<String>,
) -> Stock {
    for (id, &amount) in &step.inputs {
        set_item_balance(profile, id, profile.owned_pool.bank_quantity(id) - amount);
    }
    let mut deferred_currency_fees = Stock::new();
    for (id, &amount) in &step.currencies_spent {
        if amount == 0 {
            continue;
        }
        let key = currency_balance_key(profile, id).to_owned();
        let balance = profile.owned_pool.currency(&key).max(0) as u64;
        if balance >= amount {
            profile
                .owned_pool
                .currencies
                .insert(key, (balance - amount) as i64);
        } else {
            debug_assert!(
                intra_block_currencies.contains(&key),
                "unverified currency shortage for {key}: balance {balance} < spent {amount}"
            );
            let deferred = amount - balance;
            if balance > 0 {
                profile.owned_pool.currencies.insert(key.clone(), 0);
            }
            add_quantity(&mut deferred_currency_fees, &key, deferred);
        }
    }
    deferred_currency_fees
}

/// Record events once at settlement, including paid partial batches. Recounting
/// displayed steps misses concurrent harvests and can overwrite imported history.
fn add_stat(
    stats: &mut HashMap<String, HashMap<String, f64>>,
    statistic: &str,
    target: &str,
    amount: u64,
) {
    if amount > 0 && !target.is_empty() {
        *stats
            .entry(statistic.into())
            .or_default()
            .entry(target.into())
            .or_default() += amount as f64;
    }
}

pub(super) fn credit_harvests(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    recipe: &str,
    harvests: u64,
) {
    // The Grain Mill shares the Farming skill but a craft is not a harvest.
    if catalog.farming_recipes.contains_key(recipe) {
        add_stat(
            &mut profile.farming_recipe_statistics,
            "MelvorBase:FarmingRecipeHarvested",
            recipe,
            harvests,
        );
    }
}

fn credit_activity(catalog: &GameCatalog, profile: &mut PlayerProfile, step: &TimedStep) {
    let id = step.activity_id.as_str();
    match step.skill_id.as_str() {
        "MelvorBase:Agility" if catalog.agility_courses.contains_key(id) => add_stat(
            &mut profile.agility_course_statistics,
            "MelvorBase:AgilityCourseCompleted",
            id,
            step.actions,
        ),
        // Hunting actions count successful catches. Attempts are sub-actions.
        "MelvorBase:Hunting" if catalog.hunting_animals.contains_key(id) => add_stat(
            &mut profile.hunting_animal_statistics,
            "MelvorBase:HuntingAnimalTrapped",
            id,
            step.actions,
        ),
        "MelvorBase:Farming" => credit_harvests(catalog, profile, id, step.actions),
        "MelvorBase:Firemaking" => {
            if let Some(recipe) = catalog.firemaking_recipes.get(id) {
                for ingredient in &recipe.ingredients.items {
                    let item = &ingredient.item_id;
                    if let Some(&spent) = step.inputs.get(item) {
                        let stat = "MelvorBase:FiremakingItemSpent";
                        profile.set_item_statistic(
                            stat,
                            item,
                            profile.item_statistic(stat, item) + spent as f64,
                        );
                    }
                }
            }
        }
        _ => {}
    }
    // The two sale producers use canonical sell:* activity IDs. Ordinary
    // drops, starting cash and change from another operation do not qualify.
    if id.starts_with("sell:") && !step.inputs.is_empty() {
        for (currency, &amount) in &step.currencies_gained {
            add_stat(
                &mut profile.currency_statistics,
                "MelvorBase:BankCurrencyFromSale",
                if is_gp_currency(currency) {
                    GOLD
                } else {
                    currency
                },
                amount,
            );
        }
    }
}

fn credit_outputs(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    step: &TimedStep,
    mut deferred_currency_fees: Stock,
) {
    credit_activity(catalog, profile, step);
    // Skill item goals track actual additions, including byproducts and
    // excess output. Later spending, initial holdings and other sources do
    // not affect this cumulative counter.
    let earned = (!step.skill_id.is_empty() && !step.outputs.is_empty())
        .then(|| format!("{}ItemGained", step.skill_id));
    for (id, &amount) in &step.outputs {
        if amount == 0 {
            continue;
        }
        if let Some(stat) = &earned {
            let value = profile.item_statistic(stat, id) + amount as f64;
            profile.set_item_statistic(stat, id, value);
        }
        set_item_balance(
            profile,
            id,
            profile.owned_pool.bank_quantity(id).saturating_add(amount),
        );
        // BankItemFound falls back to the discovery flag for older profiles.
        // Read its previous value before marking this item discovered.
        let is_collectable = catalog.hunting_animal_species.values().any(|species| {
            species
                .extra_products
                .iter()
                .any(|p| p.is_collectable && p.item_id == *id)
        });
        let before = profile.item_statistic("MelvorBase:BankItemFound", id);
        if is_collectable && before < 1.0 {
            profile.hunting_unique_collectables_found =
                profile.hunting_unique_collectables_found.saturating_add(1);
        }
        profile.set_item_statistic("MelvorBase:BankItemFound", id, before + amount as f64);
        profile.discovered_items.insert(id.clone());
    }
    for (id, &amount) in &step.currencies_gained {
        let key = currency_balance_key(profile, id).to_owned();
        let deferred = deferred_currency_fees.remove(&key).unwrap_or(0);
        debug_assert!(
            amount >= deferred,
            "deferred currency fee {deferred} exceeded credited inflow {amount} for {key}"
        );
        let net_credit = amount.saturating_sub(deferred);
        let balance = profile.owned_pool.currency(&key);
        let total = balance.saturating_add(i64::try_from(net_credit).unwrap_or(i64::MAX));
        profile.owned_pool.currencies.insert(key, total);
    }
    debug_assert!(
        deferred_currency_fees.is_empty(),
        "unsettled deferred currency fees: {deferred_currency_fees:?}"
    );
    for (id, &gained) in &step.xp_by_skill {
        if !gained.is_finite() || gained <= 0.0 {
            continue;
        }
        let level = profile.skill_level(id).max(1);
        let start_xp = profile
            .skills
            .get(id)
            .map_or(0.0, |progress| progress.xp)
            .max(standard_xp_for_level(level));
        let xp = start_xp + gained;
        profile.set_skill_progress(
            id,
            standard_level_from_xp(xp, MAX_LIVE_SKILL_LEVEL).max(level),
            xp,
        );
    }
}

pub(super) fn credit_tasks(catalog: &GameCatalog, profile: &mut PlayerProfile, earned: &Stock) {
    // Seed all affected guilds before applying any events. A parent and
    // child can both receive the same hit in this batch.
    let linked: std::collections::BTreeSet<_> = earned
        .keys()
        .filter_map(|id| catalog.mastery_guild_tasks.get(id))
        .filter(|t| t.linked_task.is_some())
        .filter_map(|t| t.skill_id.as_deref())
        .collect();
    for skill in linked {
        super::mastery::inherit_progress(catalog, profile, skill);
    }
    for (id, &amount) in earned {
        let Some(task) = catalog.mastery_guild_tasks.get(id) else {
            continue;
        };
        let Some(skill) = &task.skill_id else {
            continue;
        };
        let Some(cap) = task
            .goal
            .as_ref()
            .and_then(|g| g["Data"]["MaxProgress"].as_f64())
            .filter(|n| *n > 0.)
        else {
            continue;
        };
        let entry = profile
            .mastery_guild_task_progress
            .entry(skill.clone())
            .or_default()
            .entry(id.clone())
            .or_default();
        if !entry.completed {
            entry.progress = (entry.progress + amount as f64).min(cap);
            entry.completed = entry.progress >= cap;
        }
    }
}

fn credit_combat(profile: &mut PlayerProfile, completions: Vec<CombatCompletion>) {
    for event in completions {
        let (stats, stat, id, amount) = match event {
            CombatCompletion::Health(hp) => {
                profile.current_hp = Some(hp);
                continue;
            }
            CombatCompletion::Bonus(event) => {
                event.apply(profile);
                continue;
            }
            CombatCompletion::Assignment(task) => {
                task.apply(profile);
                continue;
            }
            CombatCompletion::Kills(id, n) => (
                &mut profile.enemy_statistics,
                "MelvorBase:CombatEnemyKilled",
                id,
                n,
            ),
            CombatCompletion::Dungeon(id, n) => (
                &mut profile.dungeon_statistics,
                "MelvorBase:CombatDungeonCompleted",
                id,
                n,
            ),
            CombatCompletion::Master(id, n) => (
                &mut profile.slayer_master_statistics,
                "MelvorBase:SlayerMasterTasksCompleted",
                id,
                n,
            ),
            CombatCompletion::EnemyTasks(id, n) => (
                &mut profile.enemy_statistics,
                "MelvorBase:EnemyTasksCompleted",
                id,
                n,
            ),
        };
        add_stat(stats, stat, &id, amount);
    }
}

fn credit_skill_progress(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    progress: ChainSkillProgress,
) {
    if let Some(stacks) = progress.overgrowth {
        profile.woodcutting_overgrowth = stacks;
    }
    for event in progress.events {
        event.apply(profile);
    }
    credit_combat(profile, progress.combat);
    credit_tasks(catalog, profile, &progress.mastery_increments);
    crate::skills::hunting::credit_species(profile, &progress.hunting_species);
    for (id, gained) in progress.hunting_journal_xp {
        crate::skills::hunting::credit_journal(profile, &id, gained);
    }
    for (id, gained) in progress.agility_technique_xp {
        let cap = catalog
            .agility_techniques
            .get(&id)
            .map_or(50, |technique| technique.level_cap);
        let technique = profile.agility_techniques.entry(id).or_default();
        technique.xp = technique
            .xp
            .max(agility_technique_xp_for_level(technique.level))
            + gained;
        technique.level = agility_technique_level_from_xp(technique.xp, cap).max(technique.level);
    }
    for (id, gained) in progress.astrology_knowledge {
        profile
            .astrology_constellations
            .entry(id)
            .or_default()
            .knowledge += gained;
    }
}

fn balances(profile: &PlayerProfile, step: &TimedStep) -> Stock {
    step.inputs
        .keys()
        .chain(step.outputs.keys())
        .map(|id| (id.clone(), profile.owned_pool.bank_quantity(id)))
        .collect()
}

fn quantity(value: f64) -> u64 {
    value.round().max(0.0) as u64
}

fn add_quantity(map: &mut Stock, item: &str, amount: u64) {
    if amount > 0 {
        let entry = map.entry(item.to_owned()).or_default();
        *entry = entry.saturating_add(amount);
    }
}

pub(super) fn setup_key(loadout: &SkillLoadout) -> String {
    let mut loadout = loadout.clone();
    for slot in [
        &mut loadout.food,
        &mut loadout.potion,
        &mut loadout.bait,
        &mut loadout.trap,
        &mut loadout.ammo,
    ]
    .into_iter()
    .filter_map(Option::as_mut)
    .chain(loadout.extra_consumables.values_mut())
    {
        slot.quantity_override = None;
        slot.depletion_mode = DepletionMode::Deplete;
    }
    loadout.rune_depletion_mode = DepletionMode::Deplete;
    loadout.prayer_depletion_mode = DepletionMode::Deplete;
    let mut hasher = DefaultHasher::new();
    serde_json::to_string(&loadout)
        .unwrap_or_default()
        .hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn activity_id(node: &ResolvedDagNode) -> String {
    match &node.source_kind {
        SourceKind::Gathering { recipe_id, .. }
        | SourceKind::Recipe { recipe_id, .. }
        | SourceKind::Passive { recipe_id, .. } => recipe_id.clone(),
        SourceKind::AgilityReward { course_id, .. } => course_id.clone(),
        SourceKind::CombatDrop { enemy_id, .. } => enemy_id.clone(),
        SourceKind::DungeonReward { dungeon_id } => dungeon_id.clone(),
        SourceKind::SlayerMaster { master_id } => master_id.clone(),
        _ => node.source_id.clone(),
    }
}

/// Time a funded, whole passive supply order on the same clock used for
/// execution. A mill must wait for wheat that isn't in the bank, but two
/// independent crops can grow together. No changes escape this estimate.
pub(crate) fn passive_supply_hours(
    catalog: &GameCatalog,
    plan: &ResolvedDagPlan,
    sample: &ChainTrialSample,
    token: &SimJobToken,
) -> Option<f64> {
    if sample
        .node_samples
        .iter()
        .all(|s| s.passive_wall_hours <= 0.)
    {
        return Some(sample.denominator_hours);
    }
    let profile = &plan.active_working_profile;
    let mut ledger = Ledger::new(profile.clone(), profile.afk_schedule.clone());
    let queued = chain_steps(catalog, plan, sample);
    let result = ledger.replay(catalog, queued, Some(token)).ok()?;
    (result.blocked.is_empty() && result.completed.contains(&plan.root_idx))
        .then_some(ledger.elapsed_hours)
}

fn chain_steps(
    catalog: &GameCatalog,
    plan: &ResolvedDagPlan,
    sample: &ChainTrialSample,
) -> Vec<QueuedStep> {
    plan.nodes
        .iter()
        .zip(&sample.node_samples)
        .map(|(node, outcome)| {
            let mut step = TimedStep {
                activity_id: activity_id(node),
                label: node.source_label.clone(),
                skill_id: node.skill_id.clone().unwrap_or_default(),
                setup_key: format!(
                    "{}:{}:{}",
                    setup_key(&node.loadout),
                    node.fishing_priority_product_id
                        .as_deref()
                        .unwrap_or_default(),
                    node.artisan_reward_mode_id.as_deref().unwrap_or_default(),
                )
                .trim_end_matches(':')
                .to_owned(),
                active_hours: outcome.active_hours,
                passive_hours: outcome.passive_wall_hours,
                actions: quantity(outcome.actions_completed),
                sub_actions: outcome.replay_sub_actions,
                xp_by_skill: outcome.xp_by_skill.clone(),
                complete: !outcome.died
                    && (node.idx != plan.root_idx || !sample.incomplete && !sample.xp_goal_unmet),
                inputs: outcome.replay_ingredients.clone(),
                currencies_spent: outcome.replay_currencies_spent.clone(),
                currencies_gained: outcome.replay_currencies_gained.clone(),
                ..TimedStep::default()
            };
            let possible_primary = quantity(
                outcome.qty_produced - outcome.qty_from_bank - outcome.qty_from_side_drops,
            );
            let primary = outcome.replay_target_items.unwrap_or(possible_primary);
            if node.is_currency {
                let amount = step
                    .currencies_gained
                    .entry(node.item_id.clone())
                    .or_default();
                *amount = (*amount).max(possible_primary);
            } else if catalog.items.contains_key(&node.item_id) {
                add_quantity(&mut step.outputs, &node.item_id, primary);
            }
            for (id, &amount) in &outcome.byproducts_produced {
                add_quantity(&mut step.outputs, id, quantity(amount));
            }
            if !step.currencies_spent.keys().any(|id| is_gp_currency(id)) {
                add_quantity(
                    &mut step.currencies_spent,
                    GOLD,
                    quantity(outcome.direct_gp_cost),
                );
            }
            if !step.currencies_gained.keys().any(|id| is_gp_currency(id)) {
                add_quantity(
                    &mut step.currencies_gained,
                    GOLD,
                    quantity(outcome.direct_gp_gained),
                );
            }
            let mut dependencies = outcome.replay_side_sources.clone();
            let mut bank_withdrawals = Stock::new();
            for (&child_idx, &used) in &outcome.input_demands {
                let child = &plan.nodes[child_idx];
                dependencies.insert(child_idx);
                // When a recipe preserves its last payment, "used" includes
                // the amount that must be held, not just consumption.
                let held = outcome.replay_minimum_inputs.contains_key(&child.item_id);
                if child.is_currency && held {
                    continue;
                }
                if child.is_currency {
                    step.currencies_spent
                        .entry(child.item_id.clone())
                        .or_insert(used);
                } else {
                    if !child.is_self_sustain_consumable && !held {
                        step.inputs.entry(child.item_id.clone()).or_insert(used);
                    }
                    add_quantity(
                        &mut bank_withdrawals,
                        &child.item_id,
                        used.min(
                            quantity(sample.node_samples[child_idx].qty_from_bank).saturating_sub(
                                sample.node_samples[child_idx].qty_returned_to_bank,
                            ),
                        ),
                    );
                }
            }
            let consumed = if outcome.replay_passive_slots.is_empty() {
                outcome
                    .consumables_consumed
                    .iter()
                    .map(|(id, &qty)| (id, quantity(qty)))
                    .collect::<Vec<_>>()
            } else {
                outcome
                    .replay_passive_consumables
                    .iter()
                    .map(|(id, &qty)| (id, qty))
                    .collect::<Vec<_>>()
            };
            for (id, spent) in consumed {
                if catalog.currencies.contains_key(id) || id == "MelvorBase:PrayerPoints" {
                    step.currencies_spent.entry(id.clone()).or_insert(spent);
                } else {
                    add_quantity(&mut step.inputs, id, spent);
                    if !node.child_for_consumable.contains_key(id) {
                        add_quantity(&mut bank_withdrawals, id, spent);
                    }
                }
            }
            let mut intra_block_currencies = BTreeSet::new();
            if !outcome.replay_slayer_fees_by_currency.is_empty() {
                for (curr_id, &fee) in &outcome.replay_slayer_fees_by_currency {
                    if fee == 0 {
                        continue;
                    }
                    // Only the Slayer simulator checks affordability between kills.
                    // Keep any independent charges for this wallet payable up front.
                    if !step.currencies_spent.contains_key(curr_id) {
                        intra_block_currencies.insert(curr_id.clone());
                    }
                    add_quantity(&mut step.currencies_spent, curr_id, fee);
                }
            } else if outcome.replay_slayer_fees > 0 {
                // Fallback for legacy/synthetic samples without explicit fee currency.
                if !step.currencies_spent.contains_key(&node.item_id) {
                    intra_block_currencies.insert(node.item_id.clone());
                }
                add_quantity(
                    &mut step.currencies_spent,
                    &node.item_id,
                    outcome.replay_slayer_fees,
                );
            }
            let has_activity = step.actions > 0
                || outcome.replay_slayer_fees > 0
                || step.active_hours > 0.0
                || step.passive_hours > 0.0
                || !step.outputs.is_empty()
                || step.currencies_gained.values().any(|&amount| amount > 0);
            let minimum_inputs = outcome.replay_minimum_inputs.clone();
            QueuedStep {
                step: has_activity.then_some(step),
                intra_block_currencies,
                dependencies,
                slots: outcome.replay_passive_slots.clone(),
                manual_harvest: outcome.replay_manual_harvest,
                continuing: false,
                passive_wave: outcome.replay_passive_wave,
                progress: outcome.replay_skill_progress.clone(),
                quest_claim: match &node.source_kind {
                    SourceKind::QuestReward { quest_id } if outcome.actions_completed > 0. => {
                        Some(quest_id.clone())
                    }
                    _ => None,
                },
                purchase_id: match &node.source_kind {
                    SourceKind::ShopPurchase { purchase_id } if outcome.actions_completed > 0. => {
                        Some(purchase_id.clone())
                    }
                    _ => None,
                },
                minimum_inputs,
                bank_withdrawals,
                ..QueuedStep::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::{
        ArtisanRecipe, ChanceItemQty, CostBundle, CurrencyQty, Item, ItemCapabilities, ItemQty,
        MiningRecipe,
    };

    use crate::chain::ChainTarget;

    fn operation(id: &str, active: f64, passive: f64) -> TimedStep {
        TimedStep {
            activity_id: id.into(),
            label: id.into(),
            active_hours: active,
            passive_hours: passive,
            complete: true,
            ..TimedStep::default()
        }
    }

    #[test]
    fn paid_actions_count_once_and_only_sales_unlock_ranching() {
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let mut catalog = GameCatalog::default();
        catalog.agility_courses.insert(
            "course".into(),
            mi2_data::AgilityCourse {
                id: "course".into(),
                display_name: "Course".into(),
                icon: String::new(),
                location: String::new(),
                paths: vec![],
                entry_cost: None,
                completion_rewards: None,
                timed_completion_rewards: vec![],
                gives_technique_xp: false,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let sold = "MelvorBase:BankCurrencyFromSale";
        let laps = "MelvorBase:AgilityCourseCompleted";
        ledger.profile.owned_pool.set_currency(GOLD, 20_000);
        add_stat(
            &mut ledger.profile.agility_course_statistics,
            laps,
            "course",
            3,
        );
        for skill in ["MelvorBase:Agility", "MelvorBase:Hunting"] {
            let mut equip = operation("food:Shrimp", 0., 0.);
            equip.skill_id = skill.into();
            equip.actions = 1;
            assert!(ledger.apply_timed(&catalog, equip).unwrap());
        }
        assert_eq!(
            ledger.profile.agility_course_statistic(laps, "food:Shrimp"),
            0.
        );
        assert!(ledger.profile.hunting_animal_statistics.is_empty());
        let mut lap = operation("course", 1., 0.);
        lap.skill_id = "MelvorBase:Agility".into();
        lap.actions = 2;
        lap.sub_actions = 17;
        lap.outputs.insert("reward".into(), 1);
        lap.currencies_gained.insert(GOLD.into(), 250);
        assert!(ledger.apply_timed(&catalog, lap).unwrap());
        assert_eq!(ledger.profile.agility_course_statistic(laps, "course"), 5.);
        assert_eq!(ledger.profile.currency_statistic(sold, GOLD), 0.);
        let mut sale = operation("sell:surplus", 0., 0.);
        sale.inputs.insert("reward".into(), 1);
        sale.currencies_gained.insert("MelvorBase:GP".into(), 400);
        assert!(ledger.apply_timed(&catalog, sale.clone()).unwrap());
        assert!(!ledger.apply_timed(&catalog, sale).unwrap());
        assert_eq!(ledger.profile.currency_statistic(sold, GOLD), 400.);
        assert_eq!(
            ledger
                .profile
                .item_statistic("MelvorBase:BankItemFound", "reward"),
            1.
        );
    }

    #[test]
    fn ordinary_kills_and_incidental_slayer_completions_are_each_credited_once() {
        use crate::combat::{
            CombatTarget, CombatTrialOutcome, SlayerEnemyBreakdown, SlayerTaskUpdate,
        };
        let out = CombatTrialOutcome {
            target: CombatTarget::Enemy("first".into()),
            kills: 3,
            slayer_per_enemy: BTreeMap::from([(
                "first".into(),
                SlayerEnemyBreakdown {
                    kills: 2,
                    tasks_completed: 1,
                    ..Default::default()
                },
            )]),
            slayer_task_update: Some(SlayerTaskUpdate {
                master_id: "master".into(),
                enemy_id: Some("second".into()),
                length: 11,
                progress: 0,
                extended: false,
                pending_assignment: true,
            }),
            ..Default::default()
        };
        let mut profile = PlayerProfile::default();
        credit_combat(&mut profile, out.completions());
        assert_eq!(
            profile.enemy_statistic("MelvorBase:CombatEnemyKilled", "first"),
            3.
        );
        assert_eq!(
            profile.enemy_statistic("MelvorBase:EnemyTasksCompleted", "first"),
            1.
        );
        assert_eq!(
            profile.slayer_master_statistics["MelvorBase:SlayerMasterTasksCompleted"]["master"],
            1.
        );
        let next = &profile.slayer_preferences.masters["master"];
        assert_eq!(next.current_task_enemy.as_deref(), Some("second"));
        assert!(next.resume_current_task && next.pending_assignment);
    }

    #[test]
    fn combat_unlocks_follow_funded_enemies_and_tasks_not_attempts() {
        use crate::combat::{
            CombatTarget, CombatTrialOutcome, SlayerEnemyBreakdown, SlayerTaskOutcome,
            project_slayer_outcome,
        };
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let catalog = GameCatalog::default();
        let kills = "MelvorBase:CombatEnemyKilled";
        let tasks = "MelvorBase:EnemyTasksCompleted";
        let clears = "MelvorBase:CombatDungeonCompleted";
        let master = "MelvorBase:SlayerMasterTasksCompleted";
        let mut step = operation("fight", 1., 0.);
        step.skill_id = "MelvorBase:Combat".into();
        step.inputs.insert("food".into(), 1);
        let out = CombatTrialOutcome {
            target: CombatTarget::EnemyInArea {
                enemy_id: "golbin".into(),
                area_id: "area".into(),
            },
            kills: 1,
            final_hp: Some(117.),
            ..Default::default()
        };
        assert!(
            !ledger
                .apply_observed_combat(
                    &catalog,
                    &out.target,
                    step.clone(),
                    out.completions(),
                    &Stock::new()
                )
                .unwrap()
        );
        assert_eq!(ledger.profile.current_hp, None);
        assert_eq!(ledger.profile.enemy_statistic(kills, "golbin"), 0.);
        ledger.profile.owned_pool.set_bank_quantity("food", 2);
        assert!(
            ledger
                .apply_observed_combat(
                    &catalog,
                    &out.target,
                    step.clone(),
                    out.completions(),
                    &Stock::new()
                )
                .unwrap()
        );
        assert_eq!(ledger.profile.current_hp, Some(117.));
        let dungeon = CombatTrialOutcome {
            final_hp: Some(98.),
            target: CombatTarget::Dungeon("cave".into()),
            kills: 8,
            dungeon_clears: 2,
            dungeon_enemy_kills: Stock::from([("golbin".into(), 6), ("boss".into(), 2)]),
            ..Default::default()
        };
        assert!(
            ledger
                .apply_observed_combat(
                    &catalog,
                    &dungeon.target,
                    step,
                    dungeon.completions(),
                    &Stock::new()
                )
                .unwrap()
        );
        assert_eq!(ledger.profile.current_hp, Some(98.));
        assert_eq!(ledger.profile.dungeon_statistic(clears, "cave"), 2.);
        assert_eq!(ledger.profile.enemy_statistic(kills, "golbin"), 7.);
        assert_eq!(ledger.profile.enemy_statistic(kills, "boss"), 2.);
        let slayer = SlayerTaskOutcome {
            master_id: "master".into(),
            tasks_completed: 1,
            total_kills: 5,
            per_enemy: BTreeMap::from([
                (
                    "wolf".into(),
                    SlayerEnemyBreakdown {
                        kills: 5,
                        tasks_completed: 1,
                        ..Default::default()
                    },
                ),
                (
                    "dragon".into(),
                    SlayerEnemyBreakdown {
                        tasks_skipped: 1,
                        ..Default::default()
                    },
                ),
            ]),
            ..Default::default()
        };
        let combat = slayer.completions();
        assert_eq!(project_slayer_outcome(slayer).completions(), combat);
        credit_skill_progress(
            &catalog,
            &mut ledger.profile,
            ChainSkillProgress {
                combat,
                ..Default::default()
            },
        );
        assert_eq!(ledger.profile.enemy_statistic(kills, "wolf"), 5.);
        assert_eq!(ledger.profile.enemy_statistic(tasks, "wolf"), 1.);
        assert_eq!(ledger.profile.enemy_statistic(tasks, "dragon"), 0.);
        assert_eq!(ledger.profile.slayer_master_statistic(master, "master"), 1.);
        assert_eq!(ledger.profile.dungeon_statistic(clears, "master"), 0.);
    }

    #[test]
    fn avoiding_a_hazard_keeps_the_mastery_observer() {
        let plans = Plans {
            observe_mastery: true,
            ..Default::default()
        };
        let retry = plans.with_avoided_sources(BTreeSet::from(["hazard".into()]));
        assert!(retry.observe_mastery);
        assert!(retry.probes.avoided_sources.contains("hazard"));
    }

    #[test]
    fn earned_items_are_scoped_to_the_producer_and_survive_spending() {
        let mut profile = PlayerProfile::default();
        let stat = "MelvorBase:WoodcuttingItemGained";
        profile.set_item_statistic(stat, "nest", 3.);
        let catalog = GameCatalog::default();
        for (skill, amount) in [
            ("", 100),
            ("MelvorBase:Thieving", 20),
            ("MelvorBase:Woodcutting", 2),
        ] {
            let step = TimedStep {
                skill_id: skill.into(),
                outputs: Stock::from([("nest".into(), amount)]),
                ..Default::default()
            };
            credit_outputs(&catalog, &mut profile, &step, Stock::new());
        }
        set_item_balance(&mut profile, "nest", 0);
        assert_eq!(profile.item_statistic(stat, "nest"), 5.);
        assert_eq!(
            profile.item_statistic("MelvorBase:ThievingItemGained", "nest"),
            20.
        );
        assert_eq!(profile.owned_pool.bank_quantity("nest"), 0);
    }

    #[test]
    fn graph_index_shares_cold_requests_and_separates_changed_inputs() {
        let plans = Plans::default();
        let mut req = ChainRequest::new(PlayerProfile::default(), Default::default());
        let original = plans.entry(&req);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| assert!(Arc::ptr_eq(&original, &plans.entry(&req))));
            }
        });
        req.profile.owned_pool.set_bank_quantity("ingredient", 1);
        assert!(!Arc::ptr_eq(&original, &plans.entry(&req)));
        req.profile.owned_pool.set_bank_quantity("ingredient", 0);
        req.profile.set_skill_level("skill", 80);
        assert!(!Arc::ptr_eq(&original, &plans.entry(&req)));
        for n in 1..300 {
            req.mode = CalcMode::TargetQuantity(n);
            plans.entry(&req);
        }
        assert!(plans.entries.read().unwrap().fifo.len() <= PLANS_LIMIT);
    }

    #[test]
    fn restricted_routes_share_an_index_and_report_hazards_even_when_a_step_fails() {
        let plans = Plans::for_goal(&super::super::Goal::Next {});
        let req = ChainRequest::new(PlayerProfile::default(), Default::default());
        let excluded = BTreeSet::from(["MelvorBase:Thieving".to_owned()]);
        let optional = plans.optional(&excluded);
        assert!(optional.next_step);
        assert!(plans.probes.excluded_skills.is_empty());
        assert_eq!(optional.probes.excluded_skills, excluded);
        assert!(!Arc::ptr_eq(&plans.entry(&req), &optional.entry(&req)));
        assert!(Arc::ptr_eq(
            &optional.entry(&req),
            &plans.optional(&excluded).entry(&req)
        ));
        assert!(Arc::ptr_eq(
            &plans.entry(&req),
            &plans.optional(&BTreeSet::new()).entry(&req)
        ));
        optional.hazards.lock().unwrap().insert("dangerous".into());
        assert_eq!(plans.take_hazards(), BTreeSet::from(["dangerous".into()]));
        assert!(plans.take_hazards().is_empty());
    }

    fn with_flower(schedule: AfkSchedule) -> (GameCatalog, Ledger) {
        let mut catalog = GameCatalog::default();
        add_test_crop(&mut catalog, "Flower", 1., "Flower", 1, None);
        let recipe = catalog.farming_recipes.get_mut("Flower").unwrap();
        recipe.grown_interval = 48. * 3_600_000.;
        recipe.bonuses_when_grown = Some(Default::default());
        let mut profile = PlayerProfile::default();
        profile.farming.plot_assignments.insert(
            "bed".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("Flower".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        profile
            .farming
            .bonus_ticks_left
            .insert("bed".into(), 5 * 216_000 + 60);
        (catalog, Ledger::new(profile, schedule))
    }

    #[test]
    fn combat_check_in_wait_ages_flowers_only_during_uncapped_time() {
        let (catalog, mut ledger) = with_flower(AfkSchedule::Repeating(vec![1., 4., 2.]));
        ledger.profile.offline_cap_hours = Some(2.);
        ledger
            .apply_timed(&catalog, operation("Mine", 0.25, 0.))
            .unwrap();
        // The next 1h window starts at 7h. Only 1 + 2 + 2h have simulated.
        assert_eq!(ledger.align_combat_window(&catalog, 1.).unwrap(), 6.75);
        assert_eq!(ledger.profile.farming.bonus_ticks_left["bed"], 60);
        ledger
            .apply_timed(&catalog, operation("Combat", 1. / 3600., 0.))
            .unwrap();
        assert!(!ledger.profile.farming.plot_assignments["bed"].providing_bonuses);
        assert!(
            ledger.profile.farming.plot_assignments["bed"]
                .recipe_id
                .is_none()
        );
        assert!(ledger.profile.farming.bonus_ticks_left.is_empty());
    }

    #[test]
    fn split_planting_and_independent_work_age_other_flowers_only_once() {
        let (catalog, mut ledger) = with_flower(AfkSchedule::Continuous);
        let mut crop = operation("Grow", 0., 5.);
        crop.skill_id = "MelvorBase:Farming".into();
        ledger.record_planting();
        ledger
            .apply_passives(
                &catalog,
                vec![(crop, BTreeSet::from(["allotment".into()]))],
                false,
            )
            .unwrap();
        let (mut opening, pending) = ledger.take_planting().unwrap();
        opening
            .apply_timed(&catalog, operation("Mine", 2., 0.))
            .unwrap();
        assert!(opening.finish_planting(&catalog, pending).unwrap());
        assert_eq!(opening.elapsed_hours, 5.);
        assert_eq!(opening.profile.farming.bonus_ticks_left["bed"], 60);
        assert_eq!(
            opening.profile.farming.bonus_ticks_left,
            ledger.profile.farming.bonus_ticks_left
        );
    }

    #[test]
    fn passive_and_active_overlap_while_dependent_work_waits_for_both() {
        let catalog = GameCatalog::default();
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let mut crop = operation("Grow crops", 0.0, 5.0);
        crop.outputs.insert("Crop".into(), 2);
        let mut mine = operation("Mine ore", 2.0, 0.0);
        mine.outputs.insert("Ore".into(), 3);
        let mut craft = operation("Make bundle", 1.0, 0.0);
        craft.inputs.extend([("Crop".into(), 2), ("Ore".into(), 2)]);
        craft.outputs.insert("Bundle".into(), 1);
        craft.xp_by_skill.insert("Smithing".into(), 100.0);

        ledger
            .replay(
                &catalog,
                vec![
                    QueuedStep {
                        step: Some(craft),
                        dependencies: BTreeSet::from([1, 2]),
                        ..QueuedStep::default()
                    },
                    QueuedStep {
                        step: Some(mine),
                        ..QueuedStep::default()
                    },
                    QueuedStep {
                        step: Some(crop),
                        slots: BTreeSet::from(["Plot".into()]),
                        ..QueuedStep::default()
                    },
                ],
                None,
            )
            .unwrap();

        assert_eq!(
            ledger
                .steps
                .iter()
                .map(|s| s.start_hours)
                .collect::<Vec<_>>(),
            [0.0, 0.0, 5.0]
        );
        assert_eq!(ledger.elapsed_hours, 6.0);
        assert_eq!(ledger.next_interaction_hours, 6.0);
        assert_eq!(ledger.idle_hours(), 3.0);
        assert_eq!(ledger.steps[0].wait_hours, 0.0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Ore"), 1);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Crop"), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Bundle"), 1);
        assert_eq!(ledger.profile.skill_level("Smithing"), 2);
    }

    #[test]
    fn shared_passive_slot_releases_only_after_completion() {
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let batch = |label, time| QueuedStep {
            step: Some(operation(label, 0.0, time)),
            slots: BTreeSet::from(["Plot".into()]),
            ..QueuedStep::default()
        };
        ledger
            .replay(
                &GameCatalog::default(),
                vec![batch("First crop", 2.0), batch("Second crop", 3.0)],
                None,
            )
            .unwrap();
        assert_eq!(ledger.steps[0].start_hours, 0.0);
        assert_eq!(ledger.steps[1].start_hours, 2.0);
        assert_eq!(ledger.steps[1].finish_hours, 5.0);
    }

    #[test]
    fn next_step_checks_the_afk_window_after_supply_prep() {
        let mut ledger = Ledger::new(
            PlayerProfile::default(),
            AfkSchedule::Repeating(vec![1., 8.]),
        );
        let catalog = GameCatalog::default();
        ledger
            .apply_timed(&catalog, operation("Cook", 0.5, 0.))
            .unwrap();
        let mut fight = operation("Fight", 1., 0.);
        fight.skill_id = "MelvorBase:Combat".into();
        ledger.apply_timed(&catalog, fight).unwrap();
        assert_eq!(ledger.steps[1].start_hours, 1.);
        assert!(matches!(
            ledger.check_next_window(),
            Err(SimError::UnsafeRoute(_))
        ));
        ledger.profile.offline_cap_hours = Some(1.);
        ledger.check_next_window().unwrap();
    }

    #[test]
    fn afk_completion_clock_offline_cap_and_manual_checks_are_distinct() {
        let catalog = GameCatalog::default();
        let mut ledger = Ledger::new(
            PlayerProfile::default(),
            AfkSchedule::Repeating(vec![4.0, 6.0]),
        );
        ledger.profile.offline_cap_hours = Some(1.0);
        assert!(
            ledger
                .apply_timed(&catalog, operation("Mine", 1.5, 0.0))
                .unwrap()
        );
        assert_eq!(ledger.elapsed_hours, 4.5);
        assert_eq!(ledger.next_interaction_hours, 10.0);
        assert_eq!(ledger.check_ins, 1);
        assert!(
            ledger
                .apply_timed(&catalog, operation("Mine", 0.25, 0.0))
                .unwrap()
        );
        assert_eq!(ledger.elapsed_hours, 4.75);
        assert_eq!(ledger.manual_switches, 0);
        assert!(
            ledger
                .apply_timed(&catalog, operation("Buy materials", 0.0, 0.0))
                .unwrap()
        );
        assert!(
            ledger
                .apply_timed(&catalog, operation("Craft", 0.5, 0.0))
                .unwrap()
        );
        assert_eq!(ledger.steps[2].start_hours, 10.0);
        assert_eq!(ledger.steps[3].start_hours, 10.0);
        assert_eq!(ledger.elapsed_hours, 10.5);
        assert_eq!(ledger.next_interaction_hours, 14.0);
        assert_eq!(ledger.manual_switches, 1);
        assert_eq!(ledger.check_ins, 2);
    }

    #[test]
    fn long_capped_batches_count_check_ins_without_charging_final_idle_time() {
        let mut ledger = Ledger::new(
            PlayerProfile::default(),
            AfkSchedule::SingleWindow {
                hours: 4.0,
                offline_cap_hours: Some(1.0),
            },
        );
        assert!(
            ledger
                .apply_timed(&GameCatalog::default(), operation("Mine", 1_000_000.0, 0.0))
                .unwrap()
        );
        assert_eq!(ledger.check_ins, 999_999);
        assert_eq!(ledger.elapsed_hours, 3_999_997.0);
        assert_eq!(ledger.next_interaction_hours, 4_000_000.0);
    }

    #[test]
    fn timed_batches_charge_real_stock_and_credit_funded_partial_work() {
        let mut pool = PlayerProfile::default();
        pool.owned_pool.set_consumable_quantity("Food", 3);
        pool.owned_pool.currencies.insert("MelvorBase:GP".into(), 5);
        let mut ledger = Ledger::new(pool, AfkSchedule::Continuous);
        let mut too_costly = operation("Cook", 1.0, 0.0);
        too_costly.inputs.insert("Food".into(), 4);
        too_costly.outputs.insert("Cooked".into(), 1);
        let catalog = GameCatalog::default();
        assert!(!ledger.apply_timed(&catalog, too_costly).unwrap());
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Food"), 3);
        assert_eq!(ledger.elapsed_hours, 0.0);
        assert!(ledger.steps.is_empty());

        let mut attempted = operation("Cook", 0.5, 0.0);
        attempted.inputs.insert("Food".into(), 2);
        attempted.currencies_spent.insert(GOLD.into(), 2);
        attempted.outputs.insert("Cooked".into(), 1);
        attempted.complete = false;
        assert!(!ledger.apply_timed(&catalog, attempted).unwrap());
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Food"), 1);
        assert_eq!(ledger.profile.owned_pool.consumable_quantity("Food"), 1);
        assert_eq!(ledger.profile.owned_pool.currency("MelvorBase:GP"), 3);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Cooked"), 1);
        assert_eq!(ledger.elapsed_hours, 0.5);
    }

    fn item_fixture(ingredients: &[(&str, i64)]) -> GameCatalog {
        let mut catalog = GameCatalog::default();
        for id in ["Ore", "Gem", "Bundle"] {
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
                    bank_tags: Vec::new(),
                    ignore_completion: false,
                },
            );
        }
        catalog.artisan_recipes.insert(
            "Craft".into(),
            ArtisanRecipe {
                id: "Craft".into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: "Make bundle".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 20.0,
                base_interval: 1_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: ingredients
                        .iter()
                        .map(|&(id, quantity)| ItemQty {
                            item_id: id.into(),
                            quantity,
                        })
                        .collect(),
                    currencies: Vec::new(),
                },
                products: vec![ChanceItemQty {
                    item_id: "Bundle".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                goal_categories: Vec::new(),
            },
        );
        catalog
    }

    fn request(catalog: &mut GameCatalog, ledger: &Ledger, count: u64) -> ChainRequest {
        catalog.acquisition_index = AcquisitionIndex::build(catalog);
        let mut req = ChainRequest::new(
            ledger.profile.clone(),
            ChainTarget::Item {
                item_id: "Bundle".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(count);
        req
    }

    #[test]
    fn chain_replay_spends_side_drops_once_and_fulfills_additional_output() {
        let mut catalog = item_fixture(&[("Ore", 1), ("Gem", 1)]);
        catalog.mining_recipes.insert(
            "Mine".into(),
            MiningRecipe {
                id: "Mine".into(),
                display_name: "Mine ore".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1_000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: "Ore".into(),
                    quantity: 1,
                },
                random_products_per_hit: vec![ChanceItemQty {
                    item_id: "Gem".into(),
                    quantity: 2,
                    chance: 1.0,
                    is_collectable: false,
                }],
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        ledger.profile.owned_pool.set_bank_quantity("Bundle", 7);
        let req = request(&mut catalog, &ledger, 3);
        let out = ledger
            .apply_chain(&catalog, &req, None, 12, &SimJobToken::new())
            .unwrap();
        assert!(out.complete, "{out:?}");
        assert_eq!(out.output_quantity, 3);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Bundle"), 10);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Gem"), 3);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Ore"), 0);
        assert_eq!(ledger.steps.len(), 2);
        assert_eq!(ledger.steps[1].start_hours, ledger.steps[0].finish_hours);
    }

    #[test]
    fn chain_replay_keeps_whole_funded_prefix_when_finite_material_runs_short() {
        let mut catalog = item_fixture(&[("Ore", 2)]);
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        ledger.profile.owned_pool.set_bank_quantity("Ore", 5);
        let req = request(&mut catalog, &ledger, 3);
        let out = ledger
            .apply_chain(&catalog, &req, None, 7, &SimJobToken::new())
            .unwrap();
        assert!(!out.complete);
        assert_eq!(out.output_quantity, 2);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Ore"), 1);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Bundle"), 2);
        assert_eq!(ledger.profile.skills["MelvorBase:Smithing"].xp, 40.0);
        assert_eq!(
            ledger.steps[0].bank_withdrawals,
            Stock::from([("Ore".into(), 4)])
        );
    }

    #[test]
    fn chain_replay_harvests_on_check_in_before_spending_crop_output() {
        use mi2_data::profile::FarmingPlotAssignment;
        use mi2_data::{FarmingCategory, FarmingPlot, FarmingRecipe};

        let mut catalog = item_fixture(&[("Gem", 1)]);
        catalog.farming_categories.insert(
            "Garden".into(),
            FarmingCategory {
                id: "Garden".into(),
                display_name: "Garden".into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: false,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.farming_plots.insert(
            "Plot".into(),
            FarmingPlot {
                id: "Plot".into(),
                display_name: "Plot".into(),
                category: "Garden".into(),
                costs: CostBundle::default(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.farming_recipes.insert(
            "GrowGem".into(),
            FarmingRecipe {
                id: "GrowGem".into(),
                display_name: "Grow gems".into(),
                icon: String::new(),
                category: "Garden".into(),
                base_experience: 30.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "Gem".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "Ore".into(),
                        quantity: 1,
                    }],
                    currencies: Vec::new(),
                },
                disease_value_adjuster: -10.0,
                pest_value_adjuster: -10.0,
                automation_costs: CostBundle::default(),
                automation_requirements: Vec::new(),
                free_auto_watering_requirements: Vec::new(),
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
            },
        );
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("Ore", 1);
        profile.farming.unlocked_plots.insert("Plot".into());
        profile
            .farming
            .plot_assignments
            .insert("Plot".into(), FarmingPlotAssignment::default());
        let mut ledger = Ledger::new(
            profile,
            AfkSchedule::SingleWindow {
                hours: 4.0,
                offline_cap_hours: None,
            },
        );
        let req = request(&mut catalog, &ledger, 1);
        let out = ledger
            .apply_chain(&catalog, &req, None, 42, &SimJobToken::new())
            .unwrap();
        assert!(out.complete, "{out:?}");
        assert_eq!(ledger.steps.len(), 2);
        assert_eq!(ledger.steps[0].step.activity_id, "GrowGem");
        assert_eq!(ledger.steps[0].finish_hours, 4.0);
        assert_eq!(ledger.steps[1].start_hours, 4.0);
        assert!(ledger.elapsed_hours > 4.0);
        assert_eq!(ledger.next_interaction_hours, 8.0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Ore"), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Gem"), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Bundle"), 1);
    }

    #[test]
    fn next_step_distinguishes_housed_animals_and_planted_crops_from_empty_slots() {
        use mi2_data::profile::RanchingAnimalSlot;
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let pen = ledger
            .profile
            .ranching
            .enclosures
            .entry("Land".into())
            .or_default();
        pen.auto_buy_animals.insert("Sheep".into());
        assert!(!ledger.passive_slot_in_use("ranch_land:Land"));
        ledger
            .profile
            .ranching
            .enclosures
            .get_mut("Land")
            .unwrap()
            .animals
            .push(RanchingAnimalSlot {
                animal_id: "Sheep".into(),
                variant_id: None,
                count: 2,
            });
        let crop = ledger
            .profile
            .farming
            .plot_assignments
            .entry("Garden".into())
            .or_default();
        crop.recipe_id = Some("Crop".into());
        assert!(ledger.passive_slot_in_use("ranch_land:Land"));
        assert!(ledger.passive_slot_in_use("farm_plot:Garden"));
        assert!(!ledger.passive_slot_in_use("farm_plot:Other"));
    }

    #[test]
    fn rejected_supply_sources_affect_children_only_inside_the_new_search() {
        let mut catalog = item_fixture(&[("Ore", 1)]);
        for (id, delay) in [("Quick", 1_000.), ("Safe", 5_000.)] {
            catalog.woodcutting_recipes.insert(
                id.into(),
                mi2_data::WoodcuttingRecipe {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    category: None,
                    subcategory: None,
                    base_experience: 10.,
                    base_interval: delay,
                    product: ItemQty {
                        item_id: "Ore".into(),
                        quantity: 1,
                    },
                    base_max_health: 1,
                    random_products_per_hit: vec![],
                    random_products_per_cut: vec![],
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        let ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let mut req = request(&mut catalog, &ledger, 1);
        let normal = Plans::default();
        let source = |plans: &Plans, req: &ChainRequest| {
            plans
                .get(&catalog, req, None)
                .unwrap()
                .nodes
                .iter()
                .find(|n| n.item_id == "Ore")
                .unwrap()
                .source_id
                .clone()
        };
        let quick = source(&normal, &req);
        assert!(quick.ends_with("Quick"), "{quick}");
        let mut second = Plans::default();
        second.probes.avoided_sources.insert(quick.clone());
        assert!(source(&second, &req).ends_with("Safe"));
        assert_eq!(source(&normal, &req), quick);
        req.profile.preferred_sources.insert("Ore".into(), quick);
        assert!(
            second.get(&catalog, &req, None).is_err(),
            "respect explicit choices"
        );
    }

    #[test]
    fn next_rejects_unchecked_combat_ingredient_but_accepts_banked_stock() {
        use crate::planner::Goal;
        use mi2_data::{DropPool, Enemy, ItemRange};

        let mut catalog = item_fixture(&[("Gem", 1)]);
        catalog.enemies.insert(
            "Guard".into(),
            Enemy {
                id: "Guard".into(),
                display_name: "Guard".into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]),
                stats: Default::default(),
                damage_type: None,
                element: None,
                stances: vec![],
                drops: DropPool {
                    fixed_items: vec![ItemRange {
                        item_id: "Gem".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    }],
                    ..Default::default()
                },
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let req = request(&mut catalog, &ledger, 1);
        let ordinary = Plans::for_goal(&Goal::Item {
            item_id: "Bundle".into(),
            quantity: 1,
            final_bank: false,
        });
        let plan = ordinary.get(&catalog, &req, None).unwrap();
        assert!(plan.nodes.iter().enumerate().any(|(i, node)| {
            i != plan.root_idx && matches!(node.source_kind, SourceKind::CombatDrop { .. })
        }));

        let next = Plans::for_goal(&Goal::Next {});
        assert!(matches!(
            next.get(&catalog, &req, None),
            Err(SimError::InvalidTarget(reason)) if reason.contains("separate combat supply check")
        ));

        ledger.profile.owned_pool.set_bank_quantity("Gem", 1);
        ledger
            .profile
            .preferred_sources
            .insert("Gem".into(), "bank_stock".into());
        let out = ledger
            .apply_cached_chain(&next, &catalog, &req, None, 42, &SimJobToken::new())
            .unwrap();
        assert!(out.complete);
        assert_eq!(ledger.steps.len(), 1);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Gem"), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Bundle"), 1);
    }

    fn farming_item(id: &str) -> Item {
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
            bank_tags: Vec::new(),
            ignore_completion: false,
        }
    }

    fn add_test_farming_plots(
        catalog: &mut GameCatalog,
        profile: &mut PlayerProfile,
        plots: &[&str],
        auto_harvest: bool,
    ) {
        use mi2_data::profile::FarmingPlotAssignment;
        use mi2_data::{FarmingCategory, FarmingPlot};

        catalog.farming_categories.insert(
            "Garden".into(),
            FarmingCategory {
                id: "Garden".into(),
                display_name: "Garden".into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: false,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        for &plot in plots {
            catalog.farming_plots.insert(
                plot.into(),
                FarmingPlot {
                    id: plot.into(),
                    display_name: plot.into(),
                    category: "Garden".into(),
                    costs: CostBundle::default(),
                    requirements: Vec::new(),
                    display_requirements: Vec::new(),
                },
            );
            profile.farming.unlocked_plots.insert(plot.into());
            profile.farming.plot_assignments.insert(
                plot.into(),
                FarmingPlotAssignment {
                    auto_harvest,
                    ..Default::default()
                },
            );
        }
    }

    fn add_test_crop(
        catalog: &mut GameCatalog,
        id: &str,
        grow_hours: f64,
        product_id: &str,
        product_qty: i64,
        seed: Option<(&str, i64)>,
    ) {
        use mi2_data::FarmingRecipe;

        catalog.farming_recipes.insert(
            id.into(),
            FarmingRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: "Garden".into(),
                base_experience: 10.0,
                base_interval: grow_hours * 3_600_000.0,
                product: ItemQty {
                    item_id: product_id.into(),
                    quantity: product_qty,
                },
                ingredients: CostBundle {
                    items: seed
                        .map(|(s, q)| {
                            vec![ItemQty {
                                item_id: s.into(),
                                quantity: q,
                            }]
                        })
                        .unwrap_or_default(),
                    currencies: Vec::new(),
                },
                disease_value_adjuster: -10.0,
                pest_value_adjuster: -10.0,
                automation_costs: CostBundle::default(),
                automation_requirements: Vec::new(),
                free_auto_watering_requirements: Vec::new(),
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
            },
        );
    }

    fn add_test_mine(catalog: &mut GameCatalog, id: &str, interval_hours: f64, product_id: &str) {
        catalog.mining_recipes.insert(
            id.into(),
            MiningRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: interval_hours * 3_600_000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: product_id.into(),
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
    }

    #[test]
    fn stale_last_setup_after_passive_interval_waits_for_next_checkin() {
        let schedule = AfkSchedule::SingleWindow {
            hours: 4.0,
            offline_cap_hours: None,
        };

        // 1. Direct staged chain calls: Craft spends the 1 banked Gem at t=0..1s and stops;
        //    next call plants auto-harvest GrowGem at t=4h (finishes t=5h); Craft must wait
        //    for the t=8h check-in instead of restarting off-clock at t=5h.
        let mut catalog = item_fixture(&[("Gem", 1)]);
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("Gem", 1);
        add_test_farming_plots(&mut catalog, &mut profile, &["PlotA"], true);
        add_test_crop(&mut catalog, "GrowGem", 1.0, "Gem", 1, None);
        let mut ledger = Ledger::new(profile, schedule.clone());
        let req1 = request(&mut catalog, &ledger, 1);
        assert!(
            ledger
                .apply_chain(&catalog, &req1, None, 1, &SimJobToken::new())
                .unwrap()
                .complete
        );
        let req2 = request(&mut catalog, &ledger, 1);
        assert!(
            ledger
                .apply_chain(&catalog, &req2, None, 2, &SimJobToken::new())
                .unwrap()
                .complete
        );
        assert_eq!(ledger.steps.len(), 3);
        assert_eq!(ledger.steps[0].step.activity_id, "Craft");
        assert!((ledger.steps[0].start_hours - 0.0).abs() < 1e-9);
        assert_eq!(ledger.steps[1].step.activity_id, "GrowGem");
        assert!((ledger.steps[1].start_hours - 4.0).abs() < 1e-9);
        assert!((ledger.steps[1].finish_hours - 5.0).abs() < 1e-9);
        assert_eq!(ledger.steps[2].step.activity_id, "Craft");
        assert!(
            (ledger.steps[2].start_hours - 8.0).abs() < 1e-9,
            "same activity must wait for next check-in after passive gap: {:?}",
            ledger.steps
        );
        assert_eq!(ledger.manual_switches, 2);
        assert_eq!(ledger.check_ins, 2);

        // 2. Direct apply_timed across separate calls: active -> passive gap -> same active.
        let mut timed = Ledger::new(PlayerProfile::default(), schedule.clone());
        assert!(
            timed
                .apply_timed(&catalog, operation("Craft", 0.25, 0.0))
                .unwrap()
        );
        assert!(
            timed
                .apply_timed(&catalog, operation("GrowGem", 0.0, 1.0))
                .unwrap()
        );
        assert!(
            timed
                .apply_timed(&catalog, operation("Craft", 0.25, 0.0))
                .unwrap()
        );
        assert!((timed.steps[1].start_hours - 4.0).abs() < 1e-9);
        assert!((timed.steps[1].finish_hours - 5.0).abs() < 1e-9);
        assert!((timed.steps[2].start_hours - 8.0).abs() < 1e-9);
        assert!((timed.elapsed_hours - 8.25).abs() < 1e-9);
        assert_eq!(timed.manual_switches, 2);

        // 3. Positive control: an active batch running continuously through an overlapping
        //    shorter passive batch never stopped, so the immediate continuation does not wait.
        let mut continuous = Ledger::new(PlayerProfile::default(), schedule);
        let mut grow = operation("GrowGem", 0.0, 1.0);
        grow.outputs.insert("Gem".into(), 1);
        let craft1 = operation("Craft", 2.0, 0.0);
        let mut craft2 = operation("Craft", 0.5, 0.0);
        craft2.inputs.insert("Gem".into(), 1);
        continuous
            .replay(
                &catalog,
                vec![
                    QueuedStep {
                        step: Some(grow),
                        slots: BTreeSet::from(["farm_plot:PlotA".into()]),
                        ..QueuedStep::default()
                    },
                    QueuedStep {
                        step: Some(craft1),
                        ..QueuedStep::default()
                    },
                    QueuedStep {
                        step: Some(craft2),
                        dependencies: BTreeSet::from([0]),
                        ..QueuedStep::default()
                    },
                ],
                None,
            )
            .unwrap();
        assert!((continuous.steps[0].finish_hours - 1.0).abs() < 1e-9);
        assert!((continuous.steps[1].finish_hours - 2.0).abs() < 1e-9);
        assert!((continuous.steps[2].start_hours - 2.0).abs() < 1e-9);
        assert!((continuous.elapsed_hours - 2.5).abs() < 1e-9);
        assert_eq!(continuous.manual_switches, 0);
    }

    #[test]
    fn passive_chain_reconciles_start_phase_after_prep_prior_work_and_multi_stage_passive() {
        use mi2_data::GrainMillRecipe;

        let schedule = AfkSchedule::Repeating(vec![10.0, 2.0]);

        // 1. Active prep (0.5h) pushes manual 1.5h crop into the 2h window [10, 12) => 12h + 1s.
        let mut catalog = item_fixture(&[("Gem", 1)]);
        let mut profile = PlayerProfile::default();
        add_test_farming_plots(&mut catalog, &mut profile, &["PlotA"], false);
        add_test_mine(&mut catalog, "MineOre", 0.5, "Ore");
        add_test_crop(&mut catalog, "GrowGem", 1.5, "Gem", 1, Some(("Ore", 1)));
        let mut ledger = Ledger::new(profile.clone(), schedule.clone());
        let req = request(&mut catalog, &ledger, 1);
        let out = ledger
            .apply_chain(&catalog, &req, None, 7, &SimJobToken::new())
            .unwrap();
        assert!(out.complete, "{out:?}");
        assert_eq!(ledger.steps.len(), 3);
        assert!((ledger.steps[0].finish_hours - 0.5).abs() < 1e-9);
        assert!((ledger.steps[1].start_hours - 10.0).abs() < 1e-9);
        assert!((ledger.steps[1].step.passive_hours - 2.0).abs() < 1e-9);
        assert!((ledger.steps[1].finish_hours - 12.0).abs() < 1e-9);
        assert!((ledger.steps[2].start_hours - 12.0).abs() < 1e-9);
        assert!((ledger.elapsed_hours - (12.0 + 1.0 / 3600.0)).abs() < 1e-6);

        // 2. Prior work already on the ledger shifts the initial passive start phase to t=10h.
        let mut prior = profile.clone();
        prior.owned_pool.set_bank_quantity("Ore", 1);
        let mut prior_ledger = Ledger::new(prior, schedule.clone());
        assert!(
            prior_ledger
                .apply_timed(&catalog, operation("Warmup", 0.5, 0.0))
                .unwrap()
        );
        let req_prior = request(&mut catalog, &prior_ledger, 1);
        let out_prior = prior_ledger
            .apply_chain(&catalog, &req_prior, None, 7, &SimJobToken::new())
            .unwrap();
        assert!(out_prior.complete, "{out_prior:?}");
        assert!((prior_ledger.steps[1].start_hours - 10.0).abs() < 1e-9);
        assert!((prior_ledger.steps[1].finish_hours - 12.0).abs() < 1e-9);
        assert!((prior_ledger.elapsed_hours - (12.0 + 1.0 / 3600.0)).abs() < 1e-6);

        // 3. Multi-stage passive chain: MineSeed (0..0.5h) -> GrowWheat (10..12h, 6500 Wheat)
        //    -> MillFlour (starts at t=12h in 10h block: 12 crafts 12..13h, hopper refill at
        //       t=22h, 13th craft finishes at 22h 5m) -> Bundle (starts at check-in t=24h).
        let mut mill_cat = item_fixture(&[("Flour", 13)]);
        for id in ["Seed", "Wheat", "Flour"] {
            mill_cat.items.insert(id.into(), farming_item(id));
        }
        let mut mill_prof = PlayerProfile::default();
        add_test_farming_plots(&mut mill_cat, &mut mill_prof, &["PlotA"], false);
        add_test_mine(&mut mill_cat, "MineSeed", 0.5, "Seed");
        add_test_crop(
            &mut mill_cat,
            "GrowWheat",
            1.5,
            "Wheat",
            6_500,
            Some(("Seed", 1)),
        );
        mill_cat.grain_mill_recipes.insert(
            "MillFlour".into(),
            GrainMillRecipe {
                id: "MillFlour".into(),
                display_name: "Mill Flour".into(),
                icon: String::new(),
                category: None,
                base_experience: 1.0,
                product: ItemQty {
                    item_id: "Flour".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "Wheat".into(),
                        quantity: 500,
                    }],
                    currencies: Vec::new(),
                },
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        let mut mill_ledger = Ledger::new(mill_prof, schedule);
        let mill_req = request(&mut mill_cat, &mill_ledger, 1);
        let mill_out = mill_ledger
            .apply_chain(&mill_cat, &mill_req, None, 7, &SimJobToken::new())
            .unwrap();
        assert!(mill_out.complete, "{mill_out:?}");
        let by_id = |id: &str| {
            mill_ledger
                .steps
                .iter()
                .find(|s| s.step.activity_id == id)
                .unwrap_or_else(|| panic!("missing step {id}: {:?}", mill_ledger.steps))
        };
        assert!((by_id("MineSeed").finish_hours - 0.5).abs() < 1e-6);
        assert!((by_id("GrowWheat").start_hours - 10.0).abs() < 1e-6);
        assert!((by_id("GrowWheat").finish_hours - 12.0).abs() < 1e-6);
        assert!((by_id("MillFlour").start_hours - 12.0).abs() < 1e-6);
        assert!((by_id("MillFlour").finish_hours - (22.0 + 5.0 / 60.0)).abs() < 1e-6);
        assert!((by_id("Craft").start_hours - 24.0).abs() < 1e-6);
        assert!((mill_ledger.elapsed_hours - (24.0 + 1.0 / 3600.0)).abs() < 1e-6);
    }

    #[test]
    fn planted_crop_keeps_growing_while_we_fetch_the_next_seed() {
        let mut catalog = item_fixture(&[("Herb", 2)]);
        catalog.items.insert("Herb".into(), farming_item("Herb"));
        let mut profile = PlayerProfile::default();
        add_test_farming_plots(&mut catalog, &mut profile, &["Plot"], false);
        add_test_mine(&mut catalog, "GetSeed", 0.5, "Gem");
        add_test_crop(&mut catalog, "Grow", 4., "Herb", 1, Some(("Gem", 1)));
        let plot = profile.farming.plot_assignments.get_mut("Plot").unwrap();
        plot.recipe_id = Some("Grow".into());
        plot.crop = Some(mi2_data::profile::FarmingCrop::Growing {
            ticks_left: 216_000,
        });
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
        let mut req = request(&mut catalog, &ledger, 1);
        req.stage1_trials = 2;
        req.stage2_trials = 2;
        let token = SimJobToken::new();
        let runner = crate::runner::SimRunner::new(Arc::new(catalog.clone()), profile);
        let report = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
        // First harvest after an hour, second four hours later. Only one
        // new seed is needed and its half hour of mining overlaps growth.
        let expected = 5. + 1. / 3600.;
        assert!(
            (report.wall_clock_hours - expected).abs() < 1e-6,
            "elapsed {}, warnings {:?}",
            report.wall_clock_hours,
            report.warnings
        );
        let result = ledger
            .apply_chain(&catalog, &req, None, 11, &token)
            .unwrap();
        assert!(result.complete, "{result:?}");
        assert!((ledger.elapsed_hours - expected).abs() < 1e-6);
        assert_eq!(
            ledger
                .steps
                .iter()
                .find(|s| s.step.activity_id == "GetSeed")
                .unwrap()
                .step
                .actions,
            1
        );
    }

    #[test]
    fn get_seeds_before_unrelated_work_and_use_the_real_planting_window() {
        // The ingredient listed first is a long independent job. Planting
        // before that job lets the crop grow in parallel. With check-ins at
        // hours 10 and 12, the crop takes the second (short) window.
        for (schedule, growth, finish) in [
            (AfkSchedule::Continuous, 4.0, 4.5),
            (AfkSchedule::Repeating(vec![10., 2.]), 1.5, 12.),
        ] {
            let mut catalog = item_fixture(&[("Ore", 1), ("Herb", 1)]);
            catalog.items.insert("Herb".into(), farming_item("Herb"));
            let mut profile = PlayerProfile::default();
            add_test_farming_plots(&mut catalog, &mut profile, &["Plot"], false);
            add_test_mine(&mut catalog, "MineOre", 2., "Ore");
            add_test_mine(&mut catalog, "GetSeed", 0.5, "Gem");
            add_test_crop(&mut catalog, "Grow", growth, "Herb", 1, Some(("Gem", 1)));
            let mut ledger = Ledger::new(profile.clone(), schedule.clone());
            let mut req = request(&mut catalog, &ledger, 1);
            req.afk_schedule = Some(schedule.clone());
            req.denominator = crate::chain::RateDenominator::WallClockMax;
            req.stage1_trials = 2;
            req.stage2_trials = 2;
            let token = SimJobToken::new();
            let runner = crate::runner::SimRunner::new(Arc::new(catalog.clone()), profile);
            let report = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
            let result = ledger
                .apply_chain(&catalog, &req, None, 11, &token)
                .unwrap();
            assert!(result.complete, "{result:?}");
            let expected = finish + 1. / 3600.;
            // The crop itself runs from 0.5 to 4.5, or 10 to 12. Do not
            // include the wait for its seed in the passive work column.
            let passive = if schedule.is_continuous() { 4. } else { 2. };
            assert!((report.passive_wall_hours - passive).abs() < 1e-6);
            assert!(
                (report.wall_clock_hours - expected).abs() < 1e-6,
                "{schedule:?}, quote {}, replay {}, expected {expected}",
                report.wall_clock_hours,
                ledger.elapsed_hours
            );
            assert!((ledger.elapsed_hours - expected).abs() < 1e-6);
            assert_eq!(ledger.steps[0].step.activity_id, "GetSeed");
        }
    }

    #[test]
    fn overlapping_parallel_passive_jobs_use_actual_ready_times_and_do_not_block_siblings() {
        let schedule = AfkSchedule::Repeating(vec![10.0, 2.0]);

        // 1. Two plots: GrowA (no seeds, 11h manual -> 0..12h) and MineOre (0..0.5h) must both
        //    start at t=0 (manual overhead on GrowA must not push MineOre to t=10h). GrowB
        //    (1.5h manual, needs Ore) starts at t=10h on PlotB, overlapping GrowA on [10, 12],
        //    and finishes at t=12h (2h duration, not 10h).
        let mut catalog = item_fixture(&[("HerbA", 1), ("HerbB", 1)]);
        for id in ["HerbA", "HerbB"] {
            catalog.items.insert(id.into(), farming_item(id));
        }
        let mut profile = PlayerProfile::default();
        add_test_farming_plots(&mut catalog, &mut profile, &["PlotA", "PlotB"], false);
        add_test_mine(&mut catalog, "MineOre", 0.5, "Ore");
        add_test_crop(&mut catalog, "GrowA", 11.0, "HerbA", 1, None);
        add_test_crop(&mut catalog, "GrowB", 1.5, "HerbB", 1, Some(("Ore", 1)));
        let mut ledger = Ledger::new(profile, schedule.clone());
        let req = request(&mut catalog, &ledger, 1);
        let out = ledger
            .apply_chain(&catalog, &req, None, 11, &SimJobToken::new())
            .unwrap();
        assert!(out.complete, "{out:?}");
        let step_of = |id: &str| {
            ledger
                .steps
                .iter()
                .find(|s| s.step.activity_id == id)
                .unwrap_or_else(|| panic!("missing {id}: {:?}", ledger.steps))
        };
        assert!((step_of("GrowA").start_hours - 0.0).abs() < 1e-6);
        assert!((step_of("GrowA").finish_hours - 12.0).abs() < 1e-6);
        assert!((step_of("MineOre").start_hours - 0.0).abs() < 1e-6);
        assert!((step_of("MineOre").finish_hours - 0.5).abs() < 1e-6);
        assert!((step_of("GrowB").start_hours - 10.0).abs() < 1e-6);
        assert!((step_of("GrowB").step.passive_hours - 2.0).abs() < 1e-6);
        assert!((step_of("GrowB").finish_hours - 12.0).abs() < 1e-6);
        assert!((step_of("Craft").start_hours - 12.0).abs() < 1e-6);
        assert!((ledger.elapsed_hours - (12.0 + 1.0 / 3600.0)).abs() < 1e-6);

        // 2. One shared plot: HerbA needs Ore (ready at t=10h), HerbB has no seeds (ready at
        //    t=0h). HerbB claims PlotA at t=0..10h while MineOre runs 0..0.5h; HerbA then takes
        //    PlotA at t=10..12h (total 12h + 1s instead of 22h).
        let mut shared_cat = item_fixture(&[("HerbA", 1), ("HerbB", 1)]);
        for id in ["HerbA", "HerbB"] {
            shared_cat.items.insert(id.into(), farming_item(id));
        }
        let mut shared_prof = PlayerProfile::default();
        add_test_farming_plots(&mut shared_cat, &mut shared_prof, &["PlotA"], false);
        add_test_mine(&mut shared_cat, "MineOre", 0.5, "Ore");
        add_test_crop(&mut shared_cat, "GrowA", 1.5, "HerbA", 1, Some(("Ore", 1)));
        add_test_crop(&mut shared_cat, "GrowB", 1.5, "HerbB", 1, None);
        let mut shared_ledger = Ledger::new(shared_prof, schedule);
        let shared_req = request(&mut shared_cat, &shared_ledger, 1);
        let shared_out = shared_ledger
            .apply_chain(&shared_cat, &shared_req, None, 11, &SimJobToken::new())
            .unwrap();
        assert!(shared_out.complete, "{shared_out:?}");
        let shared_step = |id: &str| {
            shared_ledger
                .steps
                .iter()
                .find(|s| s.step.activity_id == id)
                .unwrap_or_else(|| panic!("missing {id}: {:?}", shared_ledger.steps))
        };
        assert!((shared_step("GrowB").start_hours - 0.0).abs() < 1e-6);
        assert!((shared_step("GrowB").finish_hours - 10.0).abs() < 1e-6);
        assert!((shared_step("MineOre").start_hours - 0.0).abs() < 1e-6);
        assert!((shared_step("GrowA").start_hours - 10.0).abs() < 1e-6);
        assert!((shared_step("GrowA").finish_hours - 12.0).abs() < 1e-6);
        assert!((shared_step("Craft").start_hours - 12.0).abs() < 1e-6);
        assert!((shared_ledger.elapsed_hours - (12.0 + 1.0 / 3600.0)).abs() < 1e-6);
    }

    fn slayer_master_catalog(master_id: &str, reward_currency: &str) -> GameCatalog {
        let mut catalog = GameCatalog::default();
        catalog.slayer_masters.insert(
            master_id.into(),
            mi2_data::SlayerMaster {
                id: master_id.into(),
                display_name: "Test Master".into(),
                icon: String::new(),
                areas: vec![],
                unlock_requirements: vec![],
                base_task_length: 2,
                reroll_cost: CurrencyQty {
                    currency_id: reward_currency.into(),
                    quantity: 5,
                },
                block_slots: vec![],
                block_cost: CurrencyQty {
                    currency_id: reward_currency.into(),
                    quantity: 25,
                },
                reward_currency: reward_currency.into(),
            },
        );
        catalog
    }

    fn combat_step(
        spent_currency: (&str, u64),
        gained_currency: (&str, u64),
        complete: bool,
    ) -> TimedStep {
        let mut step = operation("Slayer block", 0.25, 0.0);
        step.skill_id = "MelvorBase:Combat".into();
        step.complete = complete;
        if spent_currency.1 > 0 {
            step.currencies_spent
                .insert(spent_currency.0.into(), spent_currency.1);
        }
        if gained_currency.1 > 0 {
            step.currencies_gained
                .insert(gained_currency.0.into(), gained_currency.1);
        }
        step
    }

    #[test]
    fn slayer_chain_replays_paid_fees_once_from_gross_loot() {
        const SC: &str = "MelvorBase:SlayerCoins";
        let mut catalog = slayer_master_catalog("test:Master", SC);
        catalog.currencies.insert(
            SC.into(),
            mi2_data::Currency {
                id: SC.into(),
                display_name: "Slayer Coins".into(),
                display_name_short: "SC".into(),
                icon: String::new(),
                display_priority: 1,
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let mut req = ChainRequest::new(
            ledger.profile.clone(),
            ChainTarget::Currency {
                currency_id: SC.into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(13);
        let plan = Plans::default().get(&catalog, &req, None).unwrap();
        let mut sample = ChainTrialSample::default();
        sample
            .node_samples
            .resize_with(plan.nodes.len(), Default::default);
        let draw = &mut sample.node_samples[plan.root_idx];
        draw.active_hours = 0.25;
        draw.record_slayer_currency(&crate::combat::SlayerTaskOutcome {
            currency_looted: Stock::from([(SC.into(), 20)]),
            slayer_coins_gross: 20,
            slayer_coins_spent_rerolls: 5,
            slayer_coins_spent_extensions: 2,
            slayer_coins_net: 13,
            ..Default::default()
        });
        assert_eq!(draw.qty_produced, 13.);
        let queued = chain_steps(&catalog, &plan, &sample);
        let result = ledger.replay(&catalog, queued, None).unwrap();
        assert!(
            result.completed.contains(&plan.root_idx),
            "{:?}",
            result.blocked
        );
        assert_eq!(ledger.profile.owned_pool.currency(SC), 13);
        assert_eq!(ledger.steps[0].step.currencies_gained[SC], 20);
        assert_eq!(ledger.steps[0].step.currencies_spent[SC], 7);
    }

    #[test]
    fn verified_slayer_combat_funds_fees_from_intra_block_inflows_preserving_gross_receipts() {
        use crate::combat::CombatTarget;

        const SC: &str = "MelvorBase:SlayerCoins";
        const MASTER: &str = "test:Master";
        let catalog = slayer_master_catalog(MASTER, SC);
        let target = CombatTarget::SlayerMaster(MASTER.into());

        // 0 starting coins, 557 gross gained, 58 fees -> final 499, gross preserved, no double count.
        for (start, gained, spent, expected_final) in [
            (0i64, 557u64, 58u64, 499i64),
            (20, 557, 58, 519),
            (100, 557, 58, 599),
            (0, 58, 58, 0),
        ] {
            let mut profile = PlayerProfile::default();
            if start > 0 {
                profile.owned_pool.set_currency(SC, start);
            }
            let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
            let step = combat_step((SC, spent), (SC, gained), true);
            assert!(
                ledger
                    .apply_verified_combat(&catalog, &target, step)
                    .unwrap(),
                "start={start}, gained={gained}, spent={spent}"
            );
            assert_eq!(ledger.profile.owned_pool.currency(SC), expected_final);
            assert_eq!(ledger.steps.len(), 1);
            assert_eq!(
                ledger.steps[0].step.currencies_gained.get(SC),
                Some(&gained)
            );
            assert_eq!(ledger.steps[0].step.currencies_spent.get(SC), Some(&spent));
        }

        // Alias normalization: GoldPieces reward currency against a profile wallet storing MelvorBase:GP.
        let gp_catalog = slayer_master_catalog(MASTER, GOLD);
        let mut gp_profile = PlayerProfile::default();
        gp_profile
            .owned_pool
            .currencies
            .insert("MelvorBase:GP".into(), 10);
        let mut gp_ledger = Ledger::new(gp_profile, AfkSchedule::Continuous);
        let gp_step = combat_step((GOLD, 25), (GOLD, 40), true);
        assert!(
            gp_ledger
                .apply_verified_combat(&gp_catalog, &target, gp_step)
                .unwrap()
        );
        assert_eq!(gp_ledger.profile.owned_pool.currency("MelvorBase:GP"), 25);
        assert_eq!(
            gp_ledger.steps[0]
                .step
                .currencies_gained
                .get("MelvorBase:GP"),
            Some(&40)
        );
        assert_eq!(
            gp_ledger.steps[0]
                .step
                .currencies_spent
                .get("MelvorBase:GP"),
            Some(&25)
        );
    }

    #[test]
    fn intra_block_currency_funding_rejects_shortfalls_non_slayer_other_currencies_items_and_generic_apply_timed()
     {
        use crate::combat::CombatTarget;

        const SC: &str = "MelvorBase:SlayerCoins";
        const PRAYER: &str = "MelvorBase:PrayerPoints";
        const MASTER: &str = "test:Master";
        let catalog = slayer_master_catalog(MASTER, SC);
        let slayer_target = CombatTarget::SlayerMaster(MASTER.into());

        // 1. Shortfall cannot go negative (even by 1 coin from rounding).
        for (start, gained, spent) in [(0i64, 57u64, 58u64), (10, 40, 58), (0, 0, 5)] {
            let mut profile = PlayerProfile::default();
            if start > 0 {
                profile.owned_pool.set_currency(SC, start);
            }
            let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
            let step = combat_step((SC, spent), (SC, gained), true);
            assert!(
                !ledger
                    .apply_verified_combat(&catalog, &slayer_target, step)
                    .unwrap()
            );
            assert_eq!(ledger.profile.owned_pool.currency(SC), start);
            assert!(ledger.steps.is_empty());
        }

        // 2. Non-reward currencies (PrayerPoints, GoldPieces) cannot use intra-block inflows.
        for other_currency in [PRAYER, GOLD] {
            let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
            let step = combat_step((other_currency, 10), (other_currency, 100), true);
            assert!(
                !ledger
                    .apply_verified_combat(&catalog, &slayer_target, step)
                    .unwrap()
            );
            assert_eq!(ledger.profile.owned_pool.currency(other_currency), 0);
            assert!(ledger.steps.is_empty());
        }

        // 3. Non-Slayer combat target cannot use intra-block currency netting.
        let mut enemy_ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        assert!(
            !enemy_ledger
                .apply_verified_combat(
                    &catalog,
                    &CombatTarget::Enemy("test:Enemy".into()),
                    combat_step((SC, 58), (SC, 557), true),
                )
                .unwrap()
        );
        assert!(enemy_ledger.steps.is_empty());

        // 4. Item inputs cannot be funded by same-step item outputs.
        let mut item_ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let mut item_step = combat_step((SC, 58), (SC, 557), true);
        item_step.inputs.insert("test:Food".into(), 5);
        item_step.outputs.insert("test:Food".into(), 20);
        assert!(
            !item_ledger
                .apply_verified_combat(&catalog, &slayer_target, item_step)
                .unwrap()
        );
        assert!(item_ledger.steps.is_empty());

        // 5. Incomplete combat step cannot use intra-block currency netting.
        let mut partial_ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        assert!(
            !partial_ledger
                .apply_verified_combat(
                    &catalog,
                    &slayer_target,
                    combat_step((SC, 58), (SC, 557), false)
                )
                .unwrap()
        );
        assert!(partial_ledger.steps.is_empty());

        // 6. Generic apply_timed must NOT net currencies for other production or unverified steps.
        for skill_id in ["MelvorBase:Smithing", "MelvorBase:Combat"] {
            let mut generic = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
            let mut step = combat_step((SC, 58), (SC, 557), true);
            step.skill_id = skill_id.into();
            assert!(!generic.apply_timed(&catalog, step).unwrap());
            assert_eq!(generic.profile.owned_pool.currency(SC), 0);
            assert!(generic.steps.is_empty());
        }

        // 7. No borrowing from the future: an earlier fee cannot be paid by a later combat block.
        let mut future_ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
        let mut fee = operation("Upfront pass", 0.0, 0.0);
        fee.currencies_spent.insert(SC.into(), 5);
        assert!(!future_ledger.apply_timed(&catalog, fee).unwrap());
        assert_eq!(future_ledger.profile.owned_pool.currency(SC), 0);
        assert!(future_ledger.steps.is_empty());
    }

    #[test]
    fn clock_work_handles_precision_loss_caps_without_hanging() {
        let mut profile = PlayerProfile::default();
        // Trigger 1: tiny cap below TIME_EPSILON is rejected cleanly by Clock::new
        // (both on the schedule and via profile.offline_cap_hours).
        let tiny_cap = AfkSchedule::SingleWindow {
            hours: 4.0,
            offline_cap_hours: Some(TIME_EPSILON * 0.5),
        };
        assert!(Clock::new(&tiny_cap, &profile).is_err());

        profile.offline_cap_hours = Some(TIME_EPSILON * 0.5);
        let profile_cap = AfkSchedule::SingleWindow {
            hours: 4.0,
            offline_cap_hours: None,
        };
        assert!(Clock::new(&profile_cap, &profile).is_err());
        profile.offline_cap_hours = None;

        // Triggers 2 & 3: large remaining time where `start + cap == start` in f64 must finish
        // immediately via relative window_cap arithmetic (never spinning ~10^15 iterations).
        for (hours, cap, remaining) in [(24.0, 1e-4, 1e7), (24.0, 1.0, 1e15 + 0.5)] {
            let sched = AfkSchedule::SingleWindow {
                hours,
                offline_cap_hours: Some(cap),
            };
            let clock = Clock::new(&sched, &profile).expect("valid schedule");
            let mut check_ins = CheckIns::default();
            let done = clock.work(0.0, remaining, &mut check_ins);
            assert!(
                done.is_finite() || done == f64::INFINITY,
                "Clock::work must terminate for ({hours}, {cap}, {remaining}), got {done}"
            );
            if (hours, cap, remaining) == (24.0, 1e-4, 1e7) {
                assert!(
                    done.is_finite() && done > 2.3e12,
                    "expected large finite completion time for (24.0, 1e-4, 1e7), got {done}"
                );
            }
            if (hours, cap, remaining) == (24.0, 1.0, 1e15 + 0.5) {
                assert_eq!(
                    clock.work(1e18, 10.0, &mut check_ins),
                    f64::INFINITY,
                    "expected end <= time guard to return INFINITY at 1e18"
                );
            }
        }

        // Also cover non-finite offline cap rejected by Clock::new.
        profile.shop_purchases.clear();
        let inf_cap = AfkSchedule::SingleWindow {
            hours: 24.0,
            offline_cap_hours: Some(f64::INFINITY),
        };
        assert!(Clock::new(&inf_cap, &profile).is_err());
    }

    #[test]
    fn plans_get_propagates_cancelled_without_poisoning_cell() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "MelvorBase:Log".into(),
            Item {
                id: "MelvorBase:Log".into(),
                display_name: "Log".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let token = SimJobToken::new();
        let book = crate::chain::probes::ProbeBook::for_job(&token);
        let plans = Plans::for_job_with_probes(
            &crate::planner::Goal::Item {
                item_id: "MelvorBase:Log".into(),
                quantity: 1,
                final_bank: false,
            },
            book,
        );
        let req = ChainRequest::new(
            PlayerProfile::default(),
            ChainTarget::Item {
                item_id: "MelvorBase:Log".into(),
            },
        );
        token.cancel();
        assert!(matches!(
            plans.get(&catalog, &req, None),
            Err(SimError::Cancelled)
        ));
        assert!(
            plans.entry(&req).get().is_none(),
            "cancelled Plans::get must not poison the shared OnceLock cell"
        );
    }

    #[test]
    fn parallel_safety_checks_keep_every_seed_and_the_first_failure() {
        // Model a worker that took the first and third seeds and has
        // finished only the first one. Another worker must check both
        // outstanding seeds and fill the gap without waiting.
        let checks = SafetyProbes::default();
        checks.started.store(0b0101, Ordering::Relaxed);
        checks.passed.store(0b0001, Ordering::Relaxed);
        let mut tried = Vec::new();
        let bad = checks
            .first_failure(|seed| {
                tried.push(seed);
                Ok::<_, ()>((seed >= 2).then_some(seed))
            })
            .unwrap();
        assert_eq!(bad, Some(2));
        assert_eq!(tried, [1, 3, 2]);
        assert_eq!(checks.passed.load(Ordering::Relaxed), 0b0011);

        // A cancelled probe and a failed probe are never passes.
        assert_eq!(
            checks.first_failure::<(), _>(|_| Err("cancelled")),
            Err("cancelled")
        );
        tried.clear();
        let result = checks.first_failure(|seed| {
            tried.push(seed);
            Ok::<_, ()>(None::<()>)
        });
        assert_eq!(result, Ok(None));
        assert_eq!(tried, [2, 3]);
        assert_eq!(checks.passed.load(Ordering::Relaxed), 0b1111);
        assert_eq!(
            checks.first_failure::<(), ()>(|_| panic!("repeated completed seed")),
            Ok(None)
        );
    }

    #[test]
    fn bounded_cache_nested_rayon_cross_worker_contention_never_deadlocks() {
        use std::sync::{Arc, Barrier};
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .expect("build 2-thread rayon pool");
        let cache = Arc::new(BoundedCache::<u32, u32>::new(16));
        let barrier = Arc::new(Barrier::new(2));
        let token = SimJobToken::new();

        let (res_a, res_b) = pool.install(|| {
            rayon::join(
                || {
                    cache
                        .get_or_compute(
                            1,
                            1,
                            &token,
                            || (),
                            || {
                                barrier.wait();
                                let (_, b) = rayon::join(
                                    || 10,
                                    || {
                                        cache
                                            .get_or_compute(2, 2, &token, || (), || Ok(200))
                                            .unwrap()
                                    },
                                );
                                Ok(100 + b)
                            },
                        )
                        .unwrap()
                },
                || {
                    cache
                        .get_or_compute(
                            2,
                            2,
                            &token,
                            || (),
                            || {
                                barrier.wait();
                                let (_, a) = rayon::join(
                                    || 20,
                                    || {
                                        cache
                                            .get_or_compute(1, 1, &token, || (), || Ok(100))
                                            .unwrap()
                                    },
                                );
                                Ok(200 + a)
                            },
                        )
                        .unwrap()
                },
            )
        });
        assert!(res_a >= 100 && res_b >= 200);
        // Subsequent lookups return cached values without recomputing.
        let cached_a = cache
            .get_or_compute(1, 1, &token, || (), || Ok(9999))
            .unwrap();
        let cached_b = cache
            .get_or_compute(2, 2, &token, || (), || Ok(9999))
            .unwrap();
        assert_ne!(cached_a, 9999);
        assert_ne!(cached_b, 9999);
    }

    #[test]
    fn finish_planting_ages_newly_credited_plot_bonuses_when_active_prep_outlasts_harvest() {
        use mi2_data::profile::FarmingPlotAssignment;
        let mut catalog = GameCatalog::default();
        catalog.farming_recipes.insert(
            "test:BonusCrop".into(),
            mi2_data::FarmingRecipe {
                id: "test:BonusCrop".into(),
                display_name: "Bonus Crop".into(),
                icon: String::new(),
                category: "MelvorBase:Allotment".into(),
                base_experience: 10.0,
                base_interval: 3_600_000.0,
                product: mi2_data::ItemQty {
                    item_id: "test:Crop".into(),
                    quantity: 1,
                },
                ingredients: mi2_data::CostBundle::default(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: mi2_data::CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 5_400_000.0, // 1.5 hours of grown bonuses
                bonuses_when_grown: Some(mi2_data::ModifierBundle::default()),
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile::default();
        // Pre-existing plot already aged to t=3.0 with 1.0h (216_000 ticks) remaining.
        profile.farming.plot_assignments.insert(
            "plot:existing".into(),
            FarmingPlotAssignment {
                recipe_id: Some("test:BonusCrop".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        profile
            .farming
            .bonus_ticks_left
            .insert("plot:existing".into(), 216_000);

        let mut ledger = Ledger::new(profile, Default::default());
        // Step 0: passive crop finishing at t=1.0h.
        ledger.steps.push(PlanStep {
            mastery: None,
            step: TimedStep {
                activity_id: "test:BonusCrop".into(),
                skill_id: "MelvorBase:Farming".into(),
                label: "Grow Bonus Crop".into(),
                passive_hours: 1.0,
                complete: true,
                ..Default::default()
            },
            start_hours: 0.0,
            finish_hours: 1.0,
            wait_hours: 0.0,
            next_interaction_hours: 1.0,
            bank_withdrawals: Stock::new(),
            passive_slots: 1,
            leftovers: Stock::new(),
            required_outputs: Stock::new(),
        });
        // Concurrent active prep outlasted the harvest until t=3.0h.
        ledger.elapsed_hours = 3.0;

        let mut res = crate::passive::PassiveTrialOutcome::default();
        res.successor_plots.insert(
            "plot:new".into(),
            FarmingPlotAssignment {
                recipe_id: Some("test:BonusCrop".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        let pending = PendingHarvest {
            report: 0,
            entry: QueuedStep {
                progress: Some(Box::new(ChainSkillProgress {
                    passive: vec![res],
                    ..Default::default()
                })),
                ..Default::default()
            },
        };
        assert!(ledger.finish_planting(&catalog, pending).unwrap());
        // Newly credited plot had 1.5h bonus at t=1.0; aged across [1.0, 3.0] (2.0h) -> expired!
        let new_plot = &ledger.profile.farming.plot_assignments["plot:new"];
        assert!(
            !new_plot.providing_bonuses,
            "newly credited plot bonus must be aged across [1.0, 3.0] and expire"
        );
        // Pre-existing plot must NOT be double-aged!
        assert!(ledger.profile.farming.plot_assignments["plot:existing"].providing_bonuses);
        assert_eq!(
            ledger.profile.farming.bonus_ticks_left.get("plot:existing"),
            Some(&216_000),
            "pre-existing plot bonus ticks must not be double-aged"
        );
    }

    #[test]
    fn w5_credit_passive_clears_stale_bonus_ticks_and_propagates_successor_bonus_ticks() {
        let catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        profile.farming.plot_assignments.insert(
            "plot:A".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:OldFlower".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        profile
            .farming
            .bonus_ticks_left
            .insert("plot:A".into(), 999);
        profile
            .farming
            .bonus_ticks_left
            .insert("plot:B".into(), 888);
        profile
            .farming
            .bonus_ticks_left
            .insert("plot:untouched".into(), 777);

        let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
        let mut res = crate::passive::PassiveTrialOutcome::default();
        // plot:A is overwritten without bonus ticks -> stale 999 must be removed.
        res.successor_plots.insert(
            "plot:A".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:Crop".into()),
                providing_bonuses: false,
                is_growing: Some(true),
                ..Default::default()
            },
        );
        // plot:B is overwritten with explicit successor bonus ticks -> 888 replaced by 12345.
        res.successor_plots.insert(
            "plot:B".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:NewFlower".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        res.successor_bonus_ticks_left
            .insert("plot:B".into(), 12_345);

        ledger.credit_passive(&catalog, res);

        assert!(
            !ledger
                .profile
                .farming
                .bonus_ticks_left
                .contains_key("plot:A")
        );
        assert_eq!(
            ledger.profile.farming.bonus_ticks_left.get("plot:B"),
            Some(&12_345)
        );
        assert_eq!(
            ledger
                .profile
                .farming
                .bonus_ticks_left
                .get("plot:untouched"),
            Some(&777)
        );
    }
}
