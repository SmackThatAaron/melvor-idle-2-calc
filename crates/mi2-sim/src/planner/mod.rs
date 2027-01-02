//! Goal-first routes. Each edge is replayed against a private copy of the last
//! checkpoint. A rejected alternative cannot spend another alternative's bank.
pub mod combat;
pub mod guide;
pub mod ledger;
mod mastery;
mod purchases;
mod ranch;
mod search;
mod supplies;
pub(crate) use supplies::timeline::check_block;

pub mod upgrades;

use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator,
};
use crate::combat::CombatTarget;
use crate::runner::{SimError, SimJobToken, SimRunner};
use crate::skills::{ProgressionMode, SkillActionTarget};
use combat::CombatBlockCandidate;
use ledger::{Ledger, PlanStep, TimedStep};
use upgrades::{UpgradeCandidate, UpgradePrep};

use crate::stock::Stock;
type Result<T> = std::result::Result<T, SimError>;
const SEED: u64 = 0x4750_4c41_4e00_0000;
const COVERAGE: f64 = 0.95;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Goal {
    /// Pick a useful, executable batch toward level 99 in every catalog skill.
    Next {},
    /// Full tailored multi-skill or all-skills leveling guide from current save state.
    Guide {
        /// Per-skill target levels. Empty map targets all live catalog skills to 99.
        #[serde(default)]
        targets: BTreeMap<String, u32>,
        /// Per-skill target Mastery Guild Rank IDs (`skill_id -> rank_id`).
        #[serde(default)]
        mastery_targets: BTreeMap<String, String>,
        /// Target the highest Mastery Guild Rank for every selected skill (or every
        /// catalog skill with Mastery Guild ranks when `targets` is empty).
        #[serde(default)]
        max_all_masteries: bool,
        /// Allow selling newly produced surplus byproducts for GP (never starting bank stock).
        #[serde(default = "default_true_guide")]
        allow_sell_surplus: bool,
        /// Use existing bank stock & consumables toward the guide.
        #[serde(default = "default_true_guide")]
        use_bank_stock: bool,
    },
    Level {
        skill_id: String,
        level: u32,
        #[serde(default)]
        pin: Option<ChainTarget>,
    },
    Item {
        item_id: String,
        quantity: u64,
        #[serde(default)]
        final_bank: bool,
    },
    Mastery {
        skill_id: String,
        #[serde(default)]
        rank_id: Option<String>,
        #[serde(default)]
        min_thieving_success_chance: Option<f64>,
    },
    Combat {
        target: CombatTarget,
        #[serde(default)]
        duration_hours: Option<f64>,
        #[serde(default)]
        loadout_override: Option<Box<SkillLoadout>>,
        #[serde(default)]
        fighting_slayer_task: bool,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlannerRequest {
    pub profile: PlayerProfile,
    pub goal: Goal,
    pub max_upgrades: usize,
    pub setup_hours: f64,
    #[serde(default)]
    pub excluded_skills: BTreeSet<String>,
    #[serde(default)]
    pub deep: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlannerReport {
    pub deep: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<NextAdvice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide: Option<guide::GuideReport>,
    pub fastest: Option<Route>,
    /// Absent when the fastest route already wins the secondary objective.
    pub fewer_switches: Option<Route>,
    pub alternatives: Vec<Comparison>,
    pub rejected: Vec<String>,
    pub evaluated: usize,
    pub validated: usize,
    pub warnings: Vec<String>,
    pub combat: Vec<CombatBlockCandidate>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct NextAdvice {
    pub at_99: usize,
    pub total: usize,
    /// Mean XP in successful replays, capped at each gap *before* averaging.
    pub useful_xp: BTreeMap<String, f64>,
    /// Alternatives screened for a change in training speed.
    pub upgrades_checked: usize,
    pub upgrade: Option<UpgradePayback>,
}
#[derive(Clone, Debug, Serialize)]
pub struct UpgradePayback {
    pub labels: Vec<String>,
    pub affected_skills: Vec<String>,
    pub setup_hours: f64,
    pub saved_hours: f64,
    pub net_hours: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Comparison {
    pub label: String,
    pub hours: f64,
    pub manual_switches: u64,
    pub setup_hours: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Route {
    pub label: String,
    pub hours: f64,
    pub next_interaction_hours: f64,
    /// Mean time without active work across the same completed trials as `hours`.
    pub wait_hours: f64,
    pub manual_switches: u64,
    pub check_ins: u64,
    pub setup_hours: f64,
    /// Count each paid optional change, including multiple purchases in one phase.
    pub upgrade_count: usize,
    pub upgrades: Vec<String>,
    pub phases: Vec<Phase>,
    pub steps: Vec<PlanStep>,
    pub crafts: Vec<CraftEstimate>,
    pub warnings: Vec<String>,
    pub buffers: Vec<Buffer>,
    pub bulk_prep: Option<BulkCost>,
    pub completed: usize,
    pub trials: usize,
    pub p10: f64,
    pub p90: f64,
    pub final_levels: BTreeMap<String, u32>,
}
const SWITCH_TIME_FACTOR: f64 = 1.05;

// Includes waits between preparation steps. A check-in before the first
// action or after the last is not part of the purchased setup.
fn setup_span(steps: &[PlanStep]) -> f64 {
    let Some(first) = steps.first() else {
        return 0.;
    };
    // Steps are ordered by launch. A crop can finish after a later job.
    steps
        .iter()
        .map(|s| s.finish_hours)
        .fold(first.start_hours, f64::max)
        - first.start_hours
}

// Ticks are substantially coarser than this (3.6 microseconds). Use a
// transitive key rather than a pairwise epsilon comparator for sorting.
fn time_key(hours: f64) -> f64 {
    (hours * 1e9).round()
}

impl Route {
    // Compare fractions directly. A candidate that finished only its lucky
    // trials should not win on the average time of those trials.
    fn reliability(&self, other: &Self) -> std::cmp::Ordering {
        ((self.completed as u128) * other.trials.max(1) as u128)
            .cmp(&((other.completed as u128) * self.trials.max(1) as u128))
    }

    fn fastest_order(&self, other: &Self) -> std::cmp::Ordering {
        other
            .reliability(self)
            .then_with(|| time_key(self.hours).total_cmp(&time_key(other.hours)))
            .then_with(|| self.manual_switches.cmp(&other.manual_switches))
    }

    fn fewer_switches_than(&self, best: &Self) -> bool {
        self.completed > 0
            && self.trials > 0
            && best.completed > 0
            && !self.reliability(best).is_lt()
            && self.hours <= best.hours * SWITCH_TIME_FACTOR
            && self.manual_switches < best.manual_switches
    }
}
/// Counts are aggregated per recipe across the full successful route,
/// including preparation and repeated visits. Outputs exclude byproducts.
#[derive(Clone, Debug, Serialize)]
pub struct CraftEstimate {
    pub recipe_id: String,
    pub mean_actions: f64,
    pub min_actions: u64,
    pub max_actions: u64,
    pub mean_products: BTreeMap<String, f64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Phase {
    pub kind: &'static str,
    pub label: String,
    /// Half-open indices into the scheduled steps.
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Debug, Serialize)]
pub struct Buffer {
    pub label: String,
    pub mean: Stock,
    pub recommended: Stock,
    pub covered: usize,
    pub trials: usize,
    pub extra_hours: f64,
    pub mean_hours: f64,
    pub prepared_hours: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct BulkCost {
    pub mean_hours: f64,
    pub prepared_hours: f64,
    pub extra_hours: f64,
}

#[derive(Clone)]
struct Path {
    ledger: Ledger,
    ops: Vec<Op>,
    phases: Vec<Phase>,
    conditions: BTreeSet<String>,
    warnings: Vec<String>,
    buffers: Vec<Buffer>,
    bulk_prep: Option<BulkCost>,
    bulk_offset: usize,
    op_step_starts: Vec<usize>,
    upgrades: BTreeSet<String>,
    /// Keys of enclosing optional upgrades not yet committed to `upgrades`.
    reserved_upgrades: BTreeSet<String>,
    /// Nesting depth of active optional setup (purchases, side training, upgrades).
    optional_depth: usize,
    /// `ready()` timestamp where the outermost optional setup began.
    optional_start: Option<f64>,
    /// Active prerequisite search only. Siblings may acquire the same item later.
    acquiring: BTreeSet<String>,
    rank_budget: guide::access::SetupBudget,
    // Set only on disposable copies used to price optional rank purchases.
    // All nested unlocks, including plots and pens, share the same window.
    rank_setup_window: Option<(usize, f64)>,
    setup_hours: f64,
}
#[derive(Clone)]
enum Op {
    Earn(Box<search::access::Earn>),
    Plot(String),
    Rations {
        skill: String,
        food: String,
    },
    Starter {
        item: String,
        source: String,
    },
    CombatLevel {
        skill: &'static str,
        level: u32,
    },
    ExtraPlot {
        id: String,
        setup_limit: f64,
        saved_hours: f64,
    },
    RankSetup(Box<mastery::support::Detour>),
    Chain {
        label: String,
        target: ChainTarget,
        mode: CalcMode,
        source: Option<String>,
        loadout: Option<Box<SkillLoadout>>,
    },
    Bulk {
        mean: Stock,
        recommended: Stock,
    },
    BulkRaw {
        items: Vec<String>,
        target: Stock,
    },
    PrepareIngredient(Box<mastery::IngredientOrder>),
    Gate {
        skill: String,
        level: u32,
        required: bool,
        actions: Vec<Op>,
    },
    Equip(Box<UpgradeCandidate>),
    Claim(String),
    Purchase(Box<purchases::Purchase>),
    Ranch {
        order: Box<ranch::Investment>,
        required: bool,
    },
    ReservePen {
        land: String,
        species: String,
    },
    Guild {
        skill: String,
        rank: String,
        batch: Option<Box<supplies::Batch>>,
    },
    Task(Box<mastery::Task>),
    Skill(Box<supplies::Batch>),
    Block {
        candidate: Box<CombatBlockCandidate>,
        hours: f64,
        target: CombatTarget,
        slayer_wallet: Option<i64>,
    },
}
impl Path {
    fn new(req: &PlannerRequest) -> Self {
        let mut profile = req.profile.clone();
        if let Goal::Combat {
            target,
            loadout_override,
            ..
        } = &req.goal
        {
            // Detours must start from the same enemy/Combat Lab setup as the baseline.
            let selected = loadout_override
                .as_deref()
                .cloned()
                .or_else(|| match target {
                    CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. } => {
                        Some(profile.loadout_for_enemy(id))
                    }
                    _ => None,
                });
            if let Some(lo) = selected {
                profile
                    .skill_loadouts
                    .insert("MelvorBase:Combat".into(), lo);
            }
        }
        Self {
            ledger: Ledger::new(profile, req.profile.afk_schedule.clone()),
            ops: Vec::new(),
            phases: Vec::new(),
            conditions: BTreeSet::new(),
            warnings: Vec::new(),
            buffers: Vec::new(),
            bulk_prep: None,
            bulk_offset: 0,
            op_step_starts: Vec::new(),
            upgrades: BTreeSet::new(),
            reserved_upgrades: BTreeSet::new(),
            optional_depth: 0,
            optional_start: None,
            acquiring: BTreeSet::new(),
            rank_budget: Default::default(),
            rank_setup_window: None,
            setup_hours: 0.,
        }
    }
    fn upgrade_count(&self) -> usize {
        self.upgrades.len()
            + self
                .reserved_upgrades
                .iter()
                .filter(|k| !self.upgrades.contains(*k))
                .count()
    }
    fn upgrade_keys(&self, candidate: &UpgradeCandidate) -> BTreeSet<String> {
        if let upgrades::UpgradeSetup::AstrologyNodes {
            constellation_id,
            minor_nodes,
            major_node,
        } = &candidate.setup
        {
            let known = self
                .ledger
                .profile
                .astrology_constellations
                .get(constellation_id);
            minor_nodes
                .iter()
                .chain(major_node.iter())
                .filter(|id| {
                    !known.is_some_and(|k| {
                        k.unlocked_major_nodes.contains(*id) || k.unlocked_minor_nodes.contains(*id)
                    })
                })
                .map(|id| format!("node:{id}"))
                .collect()
        } else if candidate.counts_as_upgrade() {
            BTreeSet::from([candidate.id.clone()])
        } else {
            BTreeSet::new()
        }
    }
    fn upgrade_count_with<'a>(&self, keys: impl IntoIterator<Item = &'a String>) -> usize {
        self.upgrade_count()
            + keys
                .into_iter()
                .filter(|k| !self.upgrades.contains(*k) && !self.reserved_upgrades.contains(*k))
                .count()
    }
    fn can_expand_rank(&self) -> bool {
        self.upgrade_count() < self.rank_budget.count
            && self.current_setup_hours() < self.rank_budget.hours
    }

    fn current_setup_hours(&self) -> f64 {
        self.setup_hours
            + self
                .optional_start
                .map_or(0., |start| (self.ready() - start).max(0.))
    }
    /// Keep outer upgrades reserved while acquiring their prerequisites.
    /// A nested purchase or training leg must respect the same total
    /// setup budget. The outer caller adds the elapsed time just once.
    fn during_setup<T>(
        &mut self,
        optional: bool,
        start: f64,
        keys: impl IntoIterator<Item = String>,
        run: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if !optional {
            return run(self);
        }
        let reserved: Vec<_> = keys
            .into_iter()
            .filter(|key| self.reserved_upgrades.insert(key.clone()))
            .collect();
        if self.optional_depth == 0 {
            self.optional_start = Some(start);
        }
        self.optional_depth += 1;
        let result = run(self);
        self.optional_depth -= 1;
        if self.optional_depth == 0 {
            self.optional_start = None;
        }
        for key in reserved {
            self.reserved_upgrades.remove(&key);
        }
        result
    }
    fn phase(&mut self, start: usize, kind: &'static str, label: String) {
        let end = self.ledger.steps.len();
        if end > start || kind == "Upgrade" || kind == "Milestone" {
            self.phases.push(Phase {
                kind,
                label,
                start,
                end,
            });
        }
    }
    fn chain_phases(&mut self, start: usize, label: String) {
        let end = self.ledger.steps.len();
        if end <= start {
            return;
        }
        let root = end - 1;
        if root > start {
            self.phases.push(Phase {
                kind: "Prepare",
                label: "Gather and prepare inputs".into(),
                start,
                end: root,
            });
        }
        self.phase(root, "Execute", label);
    }
    fn label(&self) -> String {
        let mut parts: Vec<_> = self
            .phases
            .iter()
            .filter(|p| p.kind != "Prepare")
            .map(|p| p.label.as_str())
            .collect();
        parts.dedup();
        match parts.len() {
            0 => "Already complete".into(),
            1..=3 => parts.join(" → "),
            n => format!("{} → {} more → {}", parts[0], n - 2, parts[n - 1]),
        }
    }
    fn rank_preview(&self) -> Self {
        let mut preview = self.clone();
        if self.rank_budget.active() {
            preview.rank_setup_window.get_or_insert((
                self.ledger.steps.len(),
                (self.rank_budget.hours - self.current_setup_hours()).max(0.),
            ));
        }
        preview
    }

    fn checked_rank_setup(self) -> Result<Self> {
        if let Some((start, remaining)) = self.rank_setup_window
            && setup_span(&self.ledger.steps[start..]) > remaining + 1e-9
        {
            return Err(rank_setup_limit());
        }
        Ok(self)
    }

    fn ready(&self) -> f64 {
        self.ledger
            .next_interaction_hours
            .max(self.ledger.elapsed_hours)
    }
    fn cost(&self) -> f64 {
        self.ledger.elapsed_hours
    }
}
struct Context<'a> {
    runner: &'a SimRunner,
    req: &'a PlannerRequest,
    token: &'a SimJobToken,
    plans: ledger::Plans,
}
fn rank_setup_limit() -> SimError {
    invalid("Producer training exceeds the optional setup budget")
}
fn invalid(s: impl Into<String>) -> SimError {
    SimError::InvalidTarget(s.into())
}
fn short(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}
fn target_skill(target: &ChainTarget) -> Option<&str> {
    match target {
        ChainTarget::SkillAction(t) => Some(t.skill_id()),
        ChainTarget::Passive(t) => Some(t.skill_id()),
        ChainTarget::Combat(CombatTarget::SlayerMaster(_)) => Some("MelvorBase:Slayer"),
        ChainTarget::Combat(_) => Some("MelvorBase:Combat"),
        _ => None,
    }
}
fn slayer_currency<'a>(catalog: &'a GameCatalog, target: &CombatTarget) -> Option<&'a str> {
    let CombatTarget::SlayerMaster(id) = target else {
        return None;
    };
    let currency = catalog.slayer_masters.get(id)?.reward_currency.as_str();
    (!currency.is_empty()).then_some(currency)
}
fn target_key(target: &ChainTarget) -> &str {
    match target {
        ChainTarget::SkillAction(t) => t.target_id(),
        ChainTarget::Passive(t) => t.target_id(),
        ChainTarget::Item { item_id } => item_id,
        ChainTarget::Currency { currency_id } => currency_id,
        ChainTarget::Combat(
            CombatTarget::SlayerMaster(id)
            | CombatTarget::Dungeon(id)
            | CombatTarget::Enemy(id)
            | CombatTarget::EnemyInArea { enemy_id: id, .. },
        ) => id,
    }
}
impl Context<'_> {
    fn catalog(&self) -> &GameCatalog {
        self.runner.catalog()
    }
    fn check(&self) -> Result<()> {
        if self.token.is_cancelled() {
            Err(SimError::Cancelled)
        } else {
            Ok(())
        }
    }
    fn chain(
        &self,
        p: &mut Path,
        target: &ChainTarget,
        mode: &CalcMode,
        source: Option<&str>,
        loadout: Option<&SkillLoadout>,
        seed: u64,
    ) -> Result<()> {
        self.check()?;
        if let CalcMode::TargetLevel {
            skill_id: Some(id),
            target_level,
        } = mode
            && p.ledger.profile.skill_level(id) >= *target_level
        {
            return Ok(());
        }
        let mut req = ChainRequest::new(PlayerProfile::default(), target.clone());
        req.objective = ObjectiveMetric::FastestTime;
        req.denominator = RateDenominator::WallClockMax;
        req.use_bank_for_submaterials = true;
        req.fund_gp = true;
        req.mode = mode.clone();
        if p.rank_setup_window.is_some() && p.rank_budget.hours.is_finite() {
            req.max_duration_hours_override =
                Some((p.rank_budget.hours.max(0.0) * 2.0 + 4.0).min(10_000.0));
        }
        // Sampling receives its own seed. Topology is shared across paired replays.
        req.progression_mode = Some(ProgressionMode::Dynamic);
        if let CalcMode::TargetLevel { skill_id, .. } = mode {
            req.target_skill_id = skill_id.clone();
        }
        if let Some(lo) = loadout
            && let Some(id) = target_skill(target)
        {
            p.ledger
                .profile
                .skill_loadouts
                .insert(id.into(), lo.clone());
        }
        if let (
            Some(lo),
            ChainTarget::Combat(
                CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. },
            ),
        ) = (loadout, target)
        {
            p.ledger
                .profile
                .slayer_preferences
                .enemy_loadouts
                .insert(id.clone(), lo.clone());
        }
        if let Some(s) = source {
            req.node_overrides.insert(
                target_key(target).into(),
                ChainNodeOverride {
                    source_id: Some(s.to_owned()),
                    use_bank_first: Some(false),
                    ..Default::default()
                },
            );
        }
        if let Some(lo) = loadout
            && matches!(
                target,
                ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
            )
        {
            req.node_overrides
                .entry(target_key(target).to_owned())
                .or_default()
                .loadout = Some(lo.clone());
        }
        let plans = if p.optional_depth > 0 {
            self.plans.optional(&self.req.excluded_skills)
        } else {
            &self.plans
        };
        let result = p.ledger.apply_cached_chain(
            plans,
            self.catalog(),
            &req,
            Some(self.runner.cache()),
            seed,
            self.token,
        )?;
        if result.died {
            return Err(SimError::UnsafeRoute(format!(
                "{} caused a death",
                result
                    .danger
                    .as_deref()
                    .unwrap_or_else(|| short(target_key(target)))
            )));
        }
        if result.lethal {
            return Err(SimError::UnsafeRoute(format!(
                "{} has a lethal hit risk",
                result
                    .danger
                    .as_deref()
                    .unwrap_or_else(|| short(target_key(target)))
            )));
        }
        if !result.complete {
            return Err(invalid(result.warnings.first().cloned().unwrap_or_else(
                || format!("Could not fund or finish {}", short(target_key(target))),
            )));
        }
        if let CalcMode::TargetQuantity(n) = mode
            && result.output_quantity < *n
        {
            return Err(invalid(format!(
                "Only {} of {n} {} obtained",
                result.output_quantity,
                short(target_key(target))
            )));
        }
        if let CalcMode::TargetLevel {
            skill_id: Some(id),
            target_level,
        } = mode
            && p.ledger.profile.skill_level(id) < *target_level
        {
            return Err(invalid(format!(
                "{} did not reach {} level {target_level}",
                short(target_key(target)),
                short(id)
            )));
        }
        p.warnings.extend(result.warnings);
        Ok(())
    }
    fn upgrade(&self, p: &mut Path, c: &UpgradeCandidate, seed: u64) -> Result<()> {
        let added = p.upgrade_keys(c);
        if p.upgrade_count_with(&added) > self.req.max_upgrades || p.upgrades.contains(&c.id) {
            return Err(invalid("Optional upgrade limit reached"));
        }
        let start = p.ledger.steps.len();
        let before = p.ready();
        let nested = p.optional_depth > 0;
        let tracks_optional = !c.prep.is_empty() || !added.is_empty();
        p.during_setup(tracks_optional, before, added.iter().cloned(), |p| {
            for (i, prep) in c.prep.iter().enumerate() {
                self.check()?;
                let seed = seed.wrapping_add(i as u64);
                match prep {
                    UpgradePrep::Chain {
                        target,
                        mode,
                        loadout,
                        source_id,
                    } => self.chain(
                        p,
                        target,
                        mode,
                        source_id.as_deref(),
                        loadout.as_deref(),
                        seed,
                    )?,
                    UpgradePrep::Study {
                        constellation_id,
                        target_knowledge,
                    } => {
                        use rand_core::SeedableRng;
                        let mut rng = rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(seed);
                        let out = upgrades::simulate_study_to_knowledge_with_token(
                            self.catalog(),
                            &p.ledger.profile,
                            constellation_id,
                            *target_knowledge,
                            (self.req.setup_hours - p.current_setup_hours()).max(0.),
                            &mut rng,
                            Some(self.token),
                        );
                        if out.stop_reason == crate::skills::StopReason::Cancelled
                            || self.token.is_cancelled()
                        {
                            return Err(SimError::Cancelled);
                        }
                        supplies::apply_skill(
                            &mut p.ledger,
                            self.catalog(),
                            out,
                            &c.label,
                            String::new(),
                            false,
                        )?;
                    }
                }
                if p.ledger.steps[start..].iter().any(|s| {
                    upgrades::excludes_step(self.catalog(), &self.req.excluded_skills, &s.step)
                }) {
                    return Err(invalid(format!(
                        "{} would require an excluded optional skill",
                        c.label
                    )));
                }
                if p.current_setup_hours() > self.req.setup_hours + 1e-9 {
                    return Err(invalid(format!("{} exceeds the setup budget", c.label)));
                }
            }
            Ok(())
        })?;
        if p.upgrade_count_with(&added) > self.req.max_upgrades {
            return Err(invalid("Optional upgrade limit reached"));
        }
        c.apply(self.catalog(), &mut p.ledger.profile)
            .map_err(invalid)?;
        if !nested {
            p.setup_hours += (p.ready() - before).max(0.);
        }
        p.upgrades.extend(added);
        p.phase(start, "Upgrade", c.label.clone());
        Ok(())
    }
    fn advance(&self, p: &mut Path, op: &Op, seed: u64) -> Result<()> {
        self.check()?;
        let start = p.ledger.steps.len();
        match op {
            Op::Chain {
                label,
                target,
                mode,
                source,
                loadout,
            } => {
                let mut actual = mode.clone();
                if let (
                    Goal::Item {
                        item_id,
                        quantity,
                        final_bank: true,
                    },
                    ChainTarget::Item { item_id: id },
                ) = (&self.req.goal, target)
                    && id == item_id
                {
                    let needed =
                        quantity.saturating_sub(p.ledger.profile.owned_pool.bank_quantity(id));
                    if needed == 0 {
                        return Ok(());
                    }
                    actual = CalcMode::TargetQuantity(needed);
                }
                self.chain(
                    p,
                    target,
                    &actual,
                    source.as_deref(),
                    loadout.as_deref(),
                    seed,
                )?;
                p.chain_phases(start, label.clone());
            }
            Op::Bulk { mean, recommended } => {
                let before = p.ready();
                let mean_hours = if mean == recommended {
                    self.procure(p, recommended, seed)?;
                    p.ready() - before
                } else {
                    let mut average = p.clone();
                    self.procure(&mut average, mean, seed)?;
                    self.procure(p, recommended, seed)?;
                    average.ready() - before
                };
                let prepared_hours = p.ready() - before;
                p.bulk_prep = Some(BulkCost {
                    mean_hours,
                    prepared_hours,
                    extra_hours: (prepared_hours - mean_hours).max(0.),
                });
                p.bulk_offset += 1;
            }
            Op::Starter { item, source } => {
                let before = p.ops.len();
                let phases = p.phases.len();
                let offset = p.bulk_offset;
                self.make_starter(p, item, source, seed)?;
                // Replay the same recipe on each prefix. Any extra training
                // within that order is already included in its ledger steps.
                p.ops.truncate(before);
                p.op_step_starts.truncate(before);
                p.bulk_offset = offset;
                p.phases.truncate(phases);
                p.chain_phases(start, format!("Prepare {}", short(item)));
            }
            Op::BulkRaw { items, target } => {
                if !target.is_empty() {
                    self.procure_in_order(p, items, target, seed)?;
                }
                p.bulk_offset += 1;
            }
            Op::PrepareIngredient(order) => order.prepare(self, p, seed)?,
            Op::Gate {
                skill,
                level,
                required,
                actions,
            } => {
                let first = p.ops.len();
                let phase = p.phases.len();
                let goal_checkpoint = matches!(
                    &self.req.goal,
                    Goal::Level {
                        skill_id,
                        level: goal,
                        ..
                    } if skill_id == skill && level <= goal
                );
                let nested = p.optional_depth > 0;
                let optional = !*required || (nested && !goal_checkpoint);
                let before = p.ready();
                let train_key = format!("train:{skill}:{level}");
                p.during_setup(optional, before, [train_key.clone()], |p| {
                    for (i, action) in actions.iter().enumerate() {
                        self.advance(p, action, seed.wrapping_add(i as u64))?;
                    }
                    Ok(())
                })?;
                p.ops.truncate(first);
                p.op_step_starts.truncate(first);
                if p.ledger.profile.skill_level(skill) < *level {
                    return Err(invalid("Prerequisite training fell short"));
                }
                if optional {
                    let excluded = &self.req.excluded_skills;
                    if upgrades::excludes_training(self.catalog(), excluded, skill)
                        || p.ledger.steps[start..]
                            .iter()
                            .any(|s| upgrades::excludes_step(self.catalog(), excluded, &s.step))
                    {
                        return Err(invalid("Optional training requires an excluded skill"));
                    }
                    p.upgrades.insert(train_key);
                    if !nested {
                        p.setup_hours += (p.ready() - before).max(0.);
                    }
                    if p.upgrade_count() > self.req.max_upgrades
                        || p.current_setup_hours() > self.req.setup_hours + 1e-9
                    {
                        return Err(invalid(format!(
                            "Training {} to {level} exceeds the optional setup limits",
                            short(skill)
                        )));
                    }
                }
                p.phases.truncate(phase);
                p.phase(
                    start,
                    if optional { "Upgrade" } else { "Prepare" },
                    format!(
                        "Train {} to level {level} to unlock the method",
                        short(skill)
                    ),
                );
            }
            Op::Equip(c) => self.upgrade(p, c, seed)?,
            Op::Claim(id) => {
                if p.ledger.profile.has_completed_quest(id) {
                    return Ok(());
                }
                let quest = self
                    .catalog()
                    .quests
                    .get(id)
                    .ok_or_else(|| invalid("Unknown quest"))?;
                if !p.ledger.profile.claimable_quests.contains(id) {
                    return Err(invalid(format!(
                        "Finish {} before claiming it",
                        quest.display_name
                    )));
                }
                let (outputs, currencies_gained) =
                    purchases::quantities(&quest.rewards.items, &quest.rewards.currencies)?;
                let label = format!("Claim {}", quest.display_name);
                let step = TimedStep {
                    activity_id: format!("quest:{id}"),
                    label: label.clone(),
                    outputs,
                    currencies_gained,
                    complete: true,
                    actions: 1,
                    ..Default::default()
                };
                if !p.ledger.apply_timed(self.catalog(), step)? {
                    return Err(invalid(format!("Could not claim {}", quest.display_name)));
                }
                p.ledger.profile.complete_quest(id);
                p.phase(start, "Prepare", label);
            }
            Op::Purchase(c) => purchases::buy(self, p, c, seed)?,
            Op::Ranch { order, required } => purchases::invest(self, p, order, *required, seed)?,
            Op::ReservePen { land, species } => {
                let catalog = self.catalog();
                let pen = p
                    .ledger
                    .profile
                    .ranching
                    .enclosures
                    .get(land)
                    .filter(|pen| pen.animals.iter().all(|a| a.count == 0))
                    .and_then(|pen| catalog.ranching_enclosures.get(&pen.enclosure_id))
                    .filter(|enc| enc.animals.contains(species))
                    .ok_or_else(|| invalid("The reserved enclosure is occupied or incompatible"))?;
                let land_name = catalog
                    .ranching_lands
                    .get(land)
                    .map_or_else(|| short(land), |l| l.display_name.as_str());
                let animal = catalog
                    .ranching_animals
                    .get(species)
                    .ok_or_else(|| invalid("Missing Ranching species"))?;
                p.ledger
                    .ranching
                    .reserved
                    .insert(land.clone(), species.clone());
                p.phase(
                    start,
                    "Milestone",
                    format!(
                        "Use {} on {} for {} only",
                        pen.display_name, land_name, animal.display_name
                    ),
                );
            }
            Op::Guild { skill, rank, batch } => {
                let phase = p.phases.len();
                let key = format!("guild:{rank}");
                let nested = p.optional_depth > 0;
                let before = p.ready();
                if p.upgrades.contains(&key) || p.upgrade_count() >= self.req.max_upgrades {
                    return Err(invalid("Optional upgrade limit reached"));
                }
                p.during_setup(true, before, [key.clone()], |p| {
                    if let Some(b) = batch {
                        self.skill(p, b, seed)?;
                    }
                    self.batch_promotion(p, skill, rank, seed)
                })?;
                if !nested {
                    p.setup_hours += (p.ready() - before).max(0.);
                }
                if !crate::mastery::owns_rank(self.catalog(), &p.ledger.profile, skill, rank)
                    || !p.upgrades.insert(key)
                    || p.upgrade_count() > self.req.max_upgrades
                    || p.current_setup_hours() > self.req.setup_hours + 1e-9
                    || upgrades::excludes_training(self.catalog(), &self.req.excluded_skills, skill)
                    || p.ledger.steps[start..].iter().any(|s| {
                        upgrades::excludes_step(self.catalog(), &self.req.excluded_skills, &s.step)
                    })
                {
                    return Err(invalid(
                        "Guild bonus could not be earned within the setup limits",
                    ));
                }
                p.phases.truncate(phase);
                p.phase(
                    start,
                    "Upgrade",
                    format!(
                        "Earn {} in the {} Guild",
                        self.catalog().mastery_guild_ranks[rank].display_name,
                        short(skill)
                    ),
                );
            }
            Op::Plot(id) => self.buy_plot(p, id, seed)?,
            Op::CombatLevel { skill, level } => {
                guide::validate::combat_training::train_combat_gate(
                    self,
                    &mut p.ledger,
                    skill,
                    *level,
                    seed,
                )?;
                p.phase(
                    start,
                    "Prepare",
                    format!("Train {} to {level}", short(skill)),
                );
            }
            Op::Rations { skill, food } => {
                if !self
                    .catalog()
                    .items
                    .get(food)
                    .and_then(|item| item.capabilities.food.as_ref())
                    .is_some_and(|f| f.base_healing > 0)
                {
                    return Err(invalid("Missing food for training"));
                }
                self.procure(p, &Stock::from([(food.clone(), 1)]), seed)?;
                let mut kit = p.ledger.profile.loadout_for_skill(skill);
                kit.food = Some(mi2_data::profile::ConsumableSlotConfig::new(
                    food,
                    mi2_data::profile::DepletionMode::Deplete,
                ));
                p.ledger.profile.skill_loadouts.insert(skill.clone(), kit);
                p.phase(
                    start,
                    "Prepare",
                    format!("Equip {} for {}", short(food), short(skill)),
                );
            }
            Op::ExtraPlot {
                id, setup_limit, ..
            } => {
                let key = format!("farming_plot:{id}");
                let max_count = if p.rank_budget.active() {
                    p.rank_budget.count
                } else {
                    self.req.max_upgrades
                };
                if p.upgrades.contains(&key) || p.upgrade_count() >= max_count {
                    return Err(invalid("Optional upgrade limit reached"));
                }
                let first = p.ledger.steps.len();
                let paid = p.setup_hours;
                self.buy_plot(p, id, seed)?;
                p.setup_hours = paid + setup_span(&p.ledger.steps[first..]);
                if !p.upgrades.insert(key)
                    || p.upgrade_count() > max_count
                    || p.current_setup_hours() > *setup_limit + 1e-9
                {
                    return Err(invalid("Extra plot exceeded the setup budget"));
                }
            }
            Op::RankSetup(detour) => detour.apply(self, p, seed)?,
            Op::Earn(order) => order.run(self, p, seed)?,
            Op::Task(t) => self.task(p, t, seed)?,
            Op::Skill(b) => self.skill(p, b, seed)?,
            Op::Block {
                candidate,
                hours,
                target,
                slayer_wallet,
            } => {
                self.block(p, candidate, target, *hours, *slayer_wallet, seed)?;
            }
        }
        let excluded = &self.plans.probes.excluded_skills;
        if !excluded.is_empty()
            && p.ledger.steps[start..].iter().any(|s| {
                upgrades::excludes_step(self.catalog(), excluded, &s.step)
                    || guide::matrix::xp_map_trains_excluded(
                        self.catalog(),
                        excluded,
                        &s.step.xp_by_skill,
                    )
            })
        {
            return Err(invalid("This guide step requires an excluded skill"));
        }
        p.ops.push(op.clone());
        p.op_step_starts.push(start);
        Ok(())
    }
}

fn default_true_guide() -> bool {
    true
}

/// Transactionally replay a skill's Mastery Guild rank target (`rank_id`) starting from an
/// existing validated `Ledger`, honoring `excluded_skills` and retrying around any detected
/// lethal/death hazards. The ledger already contains all earned history, including
/// overlapping passive output. Never mutates the caller's ledger on error or unsafe steps.
pub fn run_mastery_on_ledger(
    runner: &SimRunner,
    step0_profile: &PlayerProfile,
    ledger: &Ledger,
    skill_id: &str,
    rank_id: &str,
    excluded_skills: &BTreeSet<String>,
    token: &SimJobToken,
) -> std::result::Result<Ledger, SimError> {
    run_mastery_on_ledger_seeded(
        runner,
        step0_profile,
        ledger,
        skill_id,
        rank_id,
        excluded_skills,
        token,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_mastery_on_ledger_seeded(
    runner: &SimRunner,
    step0_profile: &PlayerProfile,
    ledger: &Ledger,
    skill_id: &str,
    rank_id: &str,
    excluded_skills: &BTreeSet<String>,
    token: &SimJobToken,
    seed: Option<u64>,
    mut purchases: Option<&mut guide::access::RankPurchases>,
) -> std::result::Result<Ledger, SimError> {
    if upgrades::excludes_training(runner.catalog(), excluded_skills, skill_id) {
        return Err(invalid(format!(
            "Skill {skill_id} is excluded from training"
        )));
    }
    let mreq = PlannerRequest {
        profile: step0_profile.clone(),
        goal: Goal::Mastery {
            skill_id: skill_id.to_string(),
            rank_id: Some(rank_id.to_string()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: excluded_skills.clone(),
        deep: purchases.as_ref().is_some_and(|p| p.deep),
    };
    let lease = runner
        .cache()
        .prices
        .checkout_ref(runner.catalog(), &ledger.profile, token);
    let mut avoided = BTreeSet::new();
    let mut guild = purchases
        .as_ref()
        .map(|p| p.guild.clone())
        .unwrap_or_default();
    let start_step_len = ledger.steps.len();

    for _attempt in 0..4usize {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let mut probes = lease.with_job_state(token, avoided.clone(), guild.clone());
        if !excluded_skills.is_empty() {
            probes = probes.with_excluded_skills(excluded_skills.clone());
        }
        let mut ctx = Context {
            runner,
            req: &mreq,
            token,
            plans: ledger::Plans::for_job_with_probes(&mreq.goal, probes),
        };
        let mut path = Path::new(&mreq);
        path.ledger = ledger.clone();
        if let Some(p) = purchases.as_ref() {
            path.rank_budget = p.remaining;
            ctx.plans.pilot_cap = p.pilot_cap;
            ctx.plans.ingredient_policy = p.ingredient_policy.clone();
        }
        match ctx.mastery_path_seeded(path, skill_id, Some(rank_id), None, 0.0, seed) {
            Ok(mut out) => {
                // If incidental progress during leveling already earned enough points for
                // `rank_id` (`points_needed == 0`), `mastery_path` returns immediately without
                // writing the rank ID into `mastery_guild_ranks`. Verify via the authoritative
                // mastery evaluator and claim every honestly earned rank up to `rank_id`!
                if !crate::mastery::owns_rank(
                    runner.catalog(),
                    &out.ledger.profile,
                    skill_id,
                    rank_id,
                ) {
                    let report = match crate::mastery::plan_mastery_with_handoff_cost(
                        runner.catalog(),
                        &crate::mastery::MasteryRushRequest {
                            profile: out.ledger.profile.clone(),
                            skill_id: skill_id.to_string(),
                            target_rank_id: Some(rank_id.to_string()),
                            use_bank_stock: true,
                            include_locked: true,
                            min_thieving_success_chance: None,
                        },
                        Some(runner.cache()),
                        token,
                        0.0,
                        &ctx.plans.probes,
                        &out.ledger.ranching,
                        out.ready(),
                    ) {
                        Ok(report) => Some(report),
                        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                        Err(_) => None,
                    };
                    if let Some(report) = report
                        && let Some(target_summary) = report.target_rank.as_ref()
                        && (target_summary.unlocked || report.points_needed == 0)
                    {
                        let max_pct = target_summary.point_percent_required;
                        for r in &report.all_ranks {
                            if r.point_percent_required <= max_pct
                                && (r.unlocked || report.earned_points >= r.required_points)
                            {
                                let already_unlocked =
                                    crate::mastery::owns_rank(
                                        runner.catalog(),
                                        &ledger.profile,
                                        skill_id,
                                        &r.id,
                                    ) || out.ledger.profile.has_mastery_guild_rank(skill_id, &r.id);
                                out.ledger
                                    .profile
                                    .unlock_mastery_guild_rank(skill_id, &r.id);
                                for bonus in runner.catalog().mastery_guild_bonuses.values() {
                                    if bonus.requirements.iter().any(|req_item| {
                                        matches!(
                                            &req_item.kind,
                                            mi2_data::requirements::RequirementKind::MasteryGuildRank {
                                                skill_id: bs,
                                                rank_id: br,
                                            } if bs == skill_id && br == &r.id
                                        )
                                    }) && mi2_data::requirements::evaluate_requirements(
                                        &bonus.requirements,
                                        &out.ledger.profile,
                                        runner.catalog(),
                                    )
                                    .is_unlocked()
                                        && out
                                            .ledger
                                            .profile
                                            .mastery_guild_bonuses
                                            .insert(bonus.id.clone())
                                        && !already_unlocked
                                    {
                                        for it in &bonus.rewards.items {
                                            let pool = &mut out.ledger.profile.owned_pool;
                                            let n = pool
                                                .bank_quantity(&it.item_id)
                                                .saturating_add(it.quantity.max(0) as u64);
                                            pool.set_bank_quantity(&it.item_id, n);
                                            if pool.consumable_quantities.contains_key(&it.item_id)
                                            {
                                                pool.set_consumable_quantity(&it.item_id, n);
                                            }
                                        }
                                        for c in &bonus.rewards.currencies {
                                            let pool = &mut out.ledger.profile.owned_pool;
                                            pool.set_currency(
                                                &c.currency_id,
                                                pool.currency(&c.currency_id)
                                                    .saturating_add(c.quantity),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                mastery::backfill_owned_mastery_guild_bonuses(
                    runner.catalog(),
                    &mut out.ledger.profile,
                    skill_id,
                );
                let rank_met = crate::mastery::owns_rank(
                    runner.catalog(),
                    &out.ledger.profile,
                    skill_id,
                    rank_id,
                );
                let new_steps = &out.ledger.steps[start_step_len..];
                let all_complete = new_steps.iter().all(|s| s.step.complete);
                let trains_excluded = new_steps.iter().any(|s| {
                    upgrades::excludes_step(runner.catalog(), excluded_skills, &s.step)
                        || guide::matrix::xp_map_trains_excluded(
                            runner.catalog(),
                            excluded_skills,
                            &s.step.xp_by_skill,
                        )
                });
                if rank_met && all_complete && !trains_excluded {
                    if let Some(p) = purchases.as_deref_mut() {
                        for m in guide::access::milestones(&out) {
                            p.remaining.charge(&m);
                            p.milestones.push(m);
                        }
                    }
                    return Ok(out.ledger);
                }
                let new_hazards = ctx.plans.take_hazards();
                let new_fights = ctx
                    .plans
                    .failed_fights
                    .into_inner()
                    .unwrap_or_else(|e| e.into_inner());
                let prev_a = avoided.len();
                let prev_f = guild.excluded.len();
                avoided.extend(new_hazards);
                for f in new_fights {
                    if !guild.excluded.contains(&f) {
                        guild.excluded.push(f);
                    }
                }
                if avoided.len() == prev_a && guild.excluded.len() == prev_f {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    return Err(invalid(format!(
                        "Mastery replay for {skill_id} did not satisfy rank {rank_id} cleanly"
                    )));
                }
            }
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            // A paid safety failure is a failed trial. Only preflight
            // rejections may suggest an alternative on this seed.
            Err(err @ SimError::UnsafeRoute(_)) if seed.is_some() => return Err(err),
            Err(err) => {
                let new_hazards = ctx.plans.take_hazards();
                let new_fights = ctx
                    .plans
                    .failed_fights
                    .into_inner()
                    .unwrap_or_else(|e| e.into_inner());
                let prev_a = avoided.len();
                let prev_f = guild.excluded.len();
                avoided.extend(new_hazards);
                for f in new_fights {
                    if !guild.excluded.contains(&f) {
                        guild.excluded.push(f);
                    }
                }
                if avoided.len() == prev_a && guild.excluded.len() == prev_f {
                    return Err(err);
                }
            }
        }
    }
    Err(invalid(format!(
        "Could not complete Mastery rank {rank_id} for {skill_id} without hazards"
    )))
}

pub fn plan_route(
    runner: &SimRunner,
    req: &PlannerRequest,
    token: &SimJobToken,
) -> Result<PlannerReport> {
    if matches!(req.goal, Goal::Guide { .. }) {
        return guide::plan_guide(runner, req, token);
    }
    let lease = runner
        .cache()
        .prices
        .checkout_ref(runner.catalog(), &req.profile, token);
    let ctx = Context {
        runner,
        req,
        token,
        plans: ledger::Plans::for_job_with_probes(
            &req.goal,
            lease.with_job_state(token, BTreeSet::new(), Default::default()),
        ),
    };
    ctx.check()?;
    req.profile
        .afk_schedule
        .validate()
        .map_err(|e| SimError::InvalidSchedule(e.to_string()))?;
    if !req.setup_hours.is_finite() || req.setup_hours < 0. {
        return Err(invalid("Use a nonnegative setup budget"));
    }
    let mut report = search::search(&ctx)?;
    if !matches!(req.goal, Goal::Mastery { .. }) {
        return Ok(report);
    }

    // A dangerous source can be a child of a key, a crop, or another
    // intermediate. Restart from the original bank, excluding the actual
    // source in both the task quotes and the independently funded replay.
    // Never replace a failed trial with another roll of the same method.
    let screened_hazards = ctx.plans.screened_hazards.clone();
    let mut new_hazards = ctx.plans.take_hazards();
    let fight_checks = ctx.plans.fight_checks;
    let mut guild = ctx.plans.probes.guild;
    let mut new_fights = ctx
        .plans
        .failed_fights
        .into_inner()
        .unwrap_or_else(|e| e.into_inner());
    let mut avoided = BTreeSet::new();
    for _ in 0..if req.deep { 6 } else { 3 } {
        if report.fastest.is_some() {
            break;
        }
        // Exclude only the checked target/loadout pair. Another owned
        // stance, weapon or enemy can still earn exactly the same event.
        let prior = guild.excluded.len();
        for fight in new_fights.drain(..) {
            if !guild.excluded.contains(&fight) {
                guild.excluded.push(fight);
            }
        }
        if prior == guild.excluded.len() && new_hazards.is_subset(&avoided) {
            break;
        }
        avoided.append(&mut new_hazards);
        let mut plans = ledger::Plans::for_job_with_probes(
            &req.goal,
            lease.with_job_state(token, avoided.clone(), guild.clone()),
        );
        plans.fight_checks.clone_from(&fight_checks);
        plans.screened_hazards.clone_from(&screened_hazards);
        let retry = Context {
            runner,
            req,
            token,
            plans,
        };
        retry.check()?;
        let mut alternative = search::search(&retry)?;
        new_hazards = retry.plans.take_hazards();
        new_fights = retry
            .plans
            .failed_fights
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        alternative.evaluated += report.evaluated;
        for reason in alternative.rejected.drain(..) {
            if !report.rejected.contains(&reason) {
                report.rejected.push(reason);
            }
        }
        std::mem::swap(&mut report.rejected, &mut alternative.rejected);
        report = alternative;
    }
    if !guild.excluded.is_empty() {
        report.warnings.push(format!(
            "Replanned from your starting bank after {} combat {} failed validation. See rejected routes for details.",
            guild.excluded.len(), if guild.excluded.len() == 1 { "setup" } else { "setups" }
        ));
    }
    let screened = screened_hazards.lock().unwrap_or_else(|e| e.into_inner());
    if !screened.is_empty() {
        let names = screened
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let noun = if screened.len() == 1 {
            "source"
        } else {
            "sources"
        };
        report.warnings.push(format!(
            "The safety check ruled out {} unsafe supply {noun} before route validation ({names}).",
            screened.len()
        ));
    }
    if !avoided.is_empty() {
        report.warnings.push(format!(
            "Replanned from your starting bank after excluding {} unsafe supply {}. See rejected routes for the failed checks.",
            avoided.len(), if avoided.len() == 1 { "source" } else { "sources" }
        ));
    }
    Ok(report)
}

#[doc(hidden)]
pub mod wave4_support {
    use super::*;
    use guide::lp::{LpOverlay, LpSolution};
    use guide::matrix::{ActivityMatrix, PassiveLane};
    use guide::passive_lane::PassiveLaneEngine;
    use guide::unlocks::{CampaignUnlock, UnlockEffect, UnlockKind};

    pub fn best_farming_recipe_for_product(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        item_id: &str,
        quoted_hours: f64,
    ) -> Option<String> {
        guide::access::best_farming_recipe_for_product(catalog, profile, item_id, quoted_hours)
            .map(|r| r.id.clone())
    }

    pub fn merge_short_active_columns(matrix: &ActivityMatrix, alt_lp: &mut LpSolution) -> usize {
        guide::beam::merge_short_active_columns(matrix, alt_lp)
    }

    pub fn passive_required_replenishments(
        catalog: &GameCatalog,
        matrix: &ActivityMatrix,
        sol: &LpSolution,
        ledger: &Ledger,
        window_hours: f64,
        excluded_skills: &BTreeSet<String>,
        token: &SimJobToken,
    ) -> BTreeMap<String, u64> {
        let lane = PassiveLaneEngine::from_lp(catalog, matrix, sol);
        lane.required_replenishments(catalog, ledger, window_hours, excluded_skills, token)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn passive_required_replenishments_for_lane(
        catalog: &GameCatalog,
        matrix: &ActivityMatrix,
        sol: &LpSolution,
        ledger: &Ledger,
        lane: PassiveLane,
        window_hours: f64,
        failed: &BTreeSet<String>,
        excluded_skills: &BTreeSet<String>,
        token: &SimJobToken,
    ) -> Vec<(String, u64)> {
        let engine = PassiveLaneEngine::from_lp(catalog, matrix, sol);
        engine.required_replenishments_for_lane(
            catalog,
            ledger,
            lane,
            window_hours,
            failed,
            excluded_skills,
            token,
        )
    }

    fn quest_unlock(quest_id: &str) -> CampaignUnlock {
        CampaignUnlock {
            id: format!("quest:{quest_id}"),
            kind: UnlockKind::Quest,
            label: quest_id.into(),
            affected_skills: BTreeSet::new(),
            item_costs: BTreeMap::new(),
            currency_costs: BTreeMap::new(),
            prereq_levels: BTreeMap::new(),
            direct_setup_hours: 0.0,
            extra_passive_slots: BTreeMap::new(),
            extra_passive_bucket_slots: BTreeMap::new(),
            enables_columns: BTreeSet::new(),
            unblocks_deficit: false,
            effect: UnlockEffect::Quest {
                quest_id: quest_id.into(),
                required_kills: vec![],
                claimable_only: true,
                non_kill_hours: 0.0,
            },
        }
    }

    pub fn apply_quest_unlock_preview(
        catalog: &GameCatalog,
        profile: &mut PlayerProfile,
        quest_id: &str,
    ) -> bool {
        quest_unlock(quest_id).apply_preview_to_profile(catalog, profile)
    }

    pub fn apply_quest_unlock_verified(
        catalog: &GameCatalog,
        profile: &mut PlayerProfile,
        quest_id: &str,
    ) -> bool {
        quest_unlock(quest_id).apply_verified_to_profile(catalog, profile)
    }

    pub fn extract_level_prereqs(
        reqs: &[mi2_data::requirements::Requirement],
        profile: &PlayerProfile,
    ) -> (bool, BTreeMap<String, u32>) {
        let mut out = BTreeMap::new();
        let ok = guide::unlocks::extract_level_prereqs(reqs, profile, &mut out);
        (ok, out)
    }

    pub fn discover_ranching_unlock_ids(
        runner: &SimRunner,
        profile: &PlayerProfile,
        matrix: &ActivityMatrix,
        sol: &LpSolution,
        excluded: &BTreeSet<String>,
        token: &SimJobToken,
    ) -> Result<Vec<String>> {
        let unlocks = guide::unlocks::discover_campaign_unlocks(
            runner,
            profile,
            matrix,
            sol,
            excluded,
            &BTreeSet::new(),
            token,
            |_| {},
        )?;
        Ok(unlocks
            .into_iter()
            .filter(|u| u.kind == UnlockKind::Ranching)
            .map(|u| u.id)
            .collect())
    }

    pub fn guild_access_ranks(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
    ) -> BTreeMap<String, BTreeSet<String>> {
        guide::unlocks::guild::access_ranks(catalog, profile)
    }

    pub fn sell_surplus_for_gp(
        catalog: &GameCatalog,
        allow_sell_surplus: bool,
        ledger: &mut Ledger,
        newly_produced: &mut BTreeMap<String, u64>,
        surplus_allowance: &mut BTreeMap<String, u64>,
        need_gp: u64,
    ) {
        let campaign = guide::beam::CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: ledger.profile.clone(),
            matrix: ActivityMatrix {
                allow_sell_surplus,
                ..Default::default()
            },
            overlay: LpOverlay::default(),
            lp: LpSolution::default(),
            unlocks: vec![],
            applied_ids: BTreeSet::new(),
        };
        guide::validate::sell_surplus_for_gp(
            catalog,
            &campaign,
            &BTreeSet::new(),
            &BTreeMap::new(),
            ledger,
            newly_produced,
            surplus_allowance,
            need_gp,
        );
    }

    pub fn apply_extra_plot_ops(
        runner: &SimRunner,
        req: &PlannerRequest,
        plot_ids: &[&str],
        setup_limit: f64,
    ) -> Result<usize> {
        let token = SimJobToken::new();
        let ctx = Context {
            runner,
            req,
            token: &token,
            plans: ledger::Plans::for_job(&req.goal, &token),
        };
        let mut path = Path::new(req);
        for &id in plot_ids {
            let op = Op::ExtraPlot {
                id: id.into(),
                setup_limit,
                saved_hours: 0.0,
            };
            ctx.advance(&mut path, &op, SEED)?;
        }
        Ok(path.upgrade_count())
    }

    pub fn rates_hours_for(records: &[(&str, f64, f64)], skill: &str, xp: f64) -> f64 {
        let mut rates = search::next::Rates::default();
        for &(s, rxp, hours) in records {
            rates.record(s, rxp, hours);
        }
        rates.hours_for(skill, xp)
    }

    pub fn sync_delivered_prep_state(bank: &mut PlayerProfile, delivered: PlayerProfile) {
        supplies::timeline::sync_delivered_prep_state(bank, delivered);
    }
}
