use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use mi2_data::GameCatalog;
use mi2_data::profile::PlayerProfile;
use mi2_sim::chain::{ChainRequest, ChainSimulationReport, ObjectiveMetric};
use mi2_sim::combat::MicroBracketCache;
use mi2_sim::planner::{PlannerReport, guide::GuideProgressEvent};
use mi2_sim::runner::{
    RankingSimOptions, SimError, SimJobToken, SimProgressEvent, SimRunner, SkillRankingRow,
};
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::icon_protocol::{is_safe_resolved_icon_url, resolve_icon_url};

pub const EVENT_SIM_STAGE1: &str = "sim:stage1";
pub const EVENT_SIM_PROGRESS: &str = "sim:progress";
pub const EVENT_SIM_COMPLETE: &str = "sim:complete";
pub const EVENT_SIM_ERROR: &str = "sim:error";
pub const EVENT_RANKINGS_BATCH: &str = "rankings:batch";
pub const EVENT_RANKINGS_COMPLETE: &str = "rankings:complete";
pub const EVENT_RANKINGS_ERROR: &str = "rankings:error";
pub const EVENT_PREWARM_PROGRESS: &str = "prewarm:progress";
pub const EVENT_MASTERY_PROGRESS: &str = "mastery:progress";
pub const EVENT_PLANNER_PROGRESS: &str = "planner:progress";
pub const EVENT_PLANNER_PREVIEW: &str = "planner:preview";
pub const EVENT_SYNC_STATUS: &str = "sync:status";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimChannel {
    Chain,
    Rankings,
    Alternatives,
    UpgradeRoi,
    MasteryRush,
    QuestProgression,
    SeedFinder,
    CombatLab,
    AfkSchedule,
    AutoEquip,
    Prewarm,
    Planner,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStartedDto {
    pub job_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelSimDto {
    pub channel: SimChannel,
    pub new_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankingRequest {
    #[serde(default)]
    pub force_refresh: bool,
    pub profile: PlayerProfile,
    #[serde(default)]
    pub skill_id: Option<String>,
    #[serde(default)]
    pub objective: ObjectiveMetric,
    #[serde(default)]
    pub schedule_aware: bool,
    #[serde(default)]
    pub preview_locked: bool,
    #[serde(default)]
    pub use_bank_stock: bool,
    #[serde(default = "default_true_opt")]
    pub optimize_owned_gear: bool,
    #[serde(default = "default_true_opt")]
    pub include_craft_ups: bool,
}

impl RankingRequest {
    pub(crate) fn runner(
        &mut self,
        catalog: Arc<GameCatalog>,
        cache: Arc<MicroBracketCache>,
    ) -> SimRunner {
        if !self.schedule_aware && self.objective != ObjectiveMetric::BestAfkSchedule {
            // Passive gear optimization also reads the profile's schedule directly.
            self.profile.afk_schedule = mi2_data::profile::AfkSchedule::Continuous;
            self.profile.offline_cap_hours = None;
        }
        if self.force_refresh {
            SimRunner::new(catalog, self.profile.clone())
        } else {
            SimRunner::with_shared_cache(catalog, cache, self.profile.clone())
        }
    }
}

fn default_true_opt() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimStage1Payload {
    pub job_id: u64,
    pub trials_completed: usize,
    pub report: Box<ChainSimulationReport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimProgressPayload {
    pub job_id: u64,
    pub trials_completed: usize,
    pub trials_total: usize,
    pub fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimCompletePayload {
    pub job_id: u64,
    pub trials_completed: usize,
    pub report: Box<ChainSimulationReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimErrorPayload {
    pub job_id: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrewarmProgressPayload {
    pub done: usize,
    pub total: usize,
    pub current_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasteryProgressPayload {
    pub skill_id: String,
    pub done: usize,
    pub total: usize,
    pub phase: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannerProgressPayload {
    pub request_id: String,
    pub event: GuideProgressEvent,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlannerPreviewPayload {
    pub request_id: String,
    pub report: Box<PlannerReport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankingsBatchPayload {
    pub job_id: u64,
    pub batch_index: usize,
    pub completed: usize,
    pub total: usize,
    pub rows: Vec<SkillRankingRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankingsCompletePayload<T = Vec<SkillRankingRow>> {
    pub job_id: u64,
    pub total_rows: usize,
    pub rows: T,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SimIpcEvent {
    SimStage1(SimStage1Payload),
    SimProgress(SimProgressPayload),
    SimComplete(SimCompletePayload),
    SimError(SimErrorPayload),
    RankingsBatch(RankingsBatchPayload),
    RankingsComplete(RankingsCompletePayload),
    RankingsError(SimErrorPayload),
}

impl SimIpcEvent {
    pub fn event_name(&self) -> &'static str {
        match self {
            Self::SimStage1(_) => EVENT_SIM_STAGE1,
            Self::SimProgress(_) => EVENT_SIM_PROGRESS,
            Self::SimComplete(_) => EVENT_SIM_COMPLETE,
            Self::SimError(_) => EVENT_SIM_ERROR,
            Self::RankingsBatch(_) => EVENT_RANKINGS_BATCH,
            Self::RankingsComplete(_) => EVENT_RANKINGS_COMPLETE,
            Self::RankingsError(_) => EVENT_RANKINGS_ERROR,
        }
    }

    pub fn job_id(&self) -> u64 {
        match self {
            Self::SimStage1(p) => p.job_id,
            Self::SimProgress(p) => p.job_id,
            Self::SimComplete(p) => p.job_id,
            Self::SimError(p) | Self::RankingsError(p) => p.job_id,
            Self::RankingsBatch(p) => p.job_id,
            Self::RankingsComplete(p) => p.job_id,
        }
    }
}

pub trait SimEventSink: Send + Sync + 'static {
    fn emit(&self, event: SimIpcEvent);

    fn emit_rankings_complete(&self, job_id: u64, rows: &[SkillRankingRow]) {
        self.emit(SimIpcEvent::RankingsComplete(RankingsCompletePayload {
            job_id,
            total_rows: rows.len(),
            rows: rows.to_vec(),
        }));
    }
}

/// Production Tauri v2 event sink forwarding streaming simulation payloads to the WebView.
pub struct TauriEventSink {
    app: tauri::AppHandle,
}

impl TauriEventSink {
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }
}

impl SimEventSink for TauriEventSink {
    // Tauri serializes synchronously. Borrow the authoritative rows instead of
    // deep-cloning every loadout, craft-up option and supply chain for IPC.
    fn emit_rankings_complete(&self, job_id: u64, rows: &[SkillRankingRow]) {
        let _ = self.app.emit(
            EVENT_RANKINGS_COMPLETE,
            RankingsCompletePayload {
                job_id,
                total_rows: rows.len(),
                rows,
            },
        );
    }

    fn emit(&self, event: SimIpcEvent) {
        let _ = match event {
            SimIpcEvent::SimStage1(p) => self.app.emit(EVENT_SIM_STAGE1, p),
            SimIpcEvent::SimProgress(p) => self.app.emit(EVENT_SIM_PROGRESS, p),
            SimIpcEvent::SimComplete(p) => self.app.emit(EVENT_SIM_COMPLETE, p),
            SimIpcEvent::SimError(p) => self.app.emit(EVENT_SIM_ERROR, p),
            SimIpcEvent::RankingsBatch(p) => self.app.emit(EVENT_RANKINGS_BATCH, p),
            SimIpcEvent::RankingsComplete(p) => self.app.emit(EVENT_RANKINGS_COMPLETE, p),
            SimIpcEvent::RankingsError(p) => self.app.emit(EVENT_RANKINGS_ERROR, p),
        };
    }
}

#[derive(Debug)]
pub enum JobOutcome<T> {
    Completed(T),
    Cancelled,
    Failed(String),
}

pub struct StartedJob<T> {
    pub job_id: u64,
    pub handle: JoinHandle<JobOutcome<T>>,
}

/// Per-channel atomic generation counter paired with an emit barrier mutex.
///
/// Checking `token.is_cancelled()` inside Rayon workers is completely lock-free, while acquiring
/// `emit_lock` around generation bumps and IPC event emissions guarantees causal linearization:
/// once a newer job starts or `cancel()` returns, no superseded job can ever emit `sim:complete`
/// or any other stale event.
#[derive(Debug)]
struct ChannelControl {
    root_token: SimJobToken,
    emit_lock: Mutex<()>,
}

impl ChannelControl {
    fn new() -> Self {
        Self {
            root_token: SimJobToken::new(),
            emit_lock: Mutex::new(()),
        }
    }

    fn current_generation(&self) -> u64 {
        self.root_token.current_generation()
    }

    fn bump_next_token(&self) -> SimJobToken {
        // Lock-free atomic generation bump so callers can linearize ordering on async threads
        // without blocking on `emit_lock`.
        self.root_token.next_generation()
    }

    fn bump_cancel(&self) -> u64 {
        self.root_token.bump()
    }

    fn wait_emit_barrier(&self) {
        let _barrier = self.emit_lock.lock().unwrap_or_else(|e| e.into_inner());
    }

    fn begin_next_token(&self) -> SimJobToken {
        // Bump generation first so Rayon loops observe cancellation immediately.
        let token = self.bump_next_token();
        // Barrier: wait for any in-flight emit from an earlier generation to finish so once
        // this returns, no stale generation can emit afterwards.
        self.wait_emit_barrier();
        token
    }

    fn emit_if_current(
        &self,
        token: &SimJobToken,
        sink: &dyn SimEventSink,
        event: SimIpcEvent,
    ) -> bool {
        self.with_current(token, || sink.emit(event))
    }

    fn with_current(&self, token: &SimJobToken, emit: impl FnOnce()) -> bool {
        if token.is_cancelled() {
            return false;
        }
        let _guard = self.emit_lock.lock().unwrap_or_else(|e| e.into_inner());
        if token.is_cancelled() {
            return false;
        }
        emit();
        true
    }
}

/// Manages cancelable background simulation channels using atomic [`SimJobToken`] generations.
#[derive(Debug)]
pub struct JobCoordinator {
    chain: Arc<ChannelControl>,
    rankings: Arc<ChannelControl>,
    alternatives: Arc<ChannelControl>,
    upgrade_roi: Arc<ChannelControl>,
    mastery_rush: Arc<ChannelControl>,
    quest_progression: Arc<ChannelControl>,
    seed_finder: Arc<ChannelControl>,
    combat_lab: Arc<ChannelControl>,
    afk_schedule: Arc<ChannelControl>,
    auto_equip: Arc<ChannelControl>,
    prewarm: Arc<ChannelControl>,
    planner: Arc<ChannelControl>,
}

impl Default for JobCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl JobCoordinator {
    pub fn new() -> Self {
        Self {
            chain: Arc::new(ChannelControl::new()),
            rankings: Arc::new(ChannelControl::new()),
            alternatives: Arc::new(ChannelControl::new()),
            upgrade_roi: Arc::new(ChannelControl::new()),
            mastery_rush: Arc::new(ChannelControl::new()),
            quest_progression: Arc::new(ChannelControl::new()),
            seed_finder: Arc::new(ChannelControl::new()),
            combat_lab: Arc::new(ChannelControl::new()),
            afk_schedule: Arc::new(ChannelControl::new()),
            auto_equip: Arc::new(ChannelControl::new()),
            prewarm: Arc::new(ChannelControl::new()),
            planner: Arc::new(ChannelControl::new()),
        }
    }

    fn channel_ctrl(&self, channel: SimChannel) -> &Arc<ChannelControl> {
        debug_assert_ne!(
            channel,
            SimChannel::All,
            "channel_ctrl requires a concrete SimChannel, not SimChannel::All"
        );
        match channel {
            SimChannel::Chain | SimChannel::All => &self.chain,
            SimChannel::Rankings => &self.rankings,
            SimChannel::Alternatives => &self.alternatives,
            SimChannel::UpgradeRoi => &self.upgrade_roi,
            SimChannel::MasteryRush => &self.mastery_rush,
            SimChannel::QuestProgression => &self.quest_progression,
            SimChannel::SeedFinder => &self.seed_finder,
            SimChannel::CombatLab => &self.combat_lab,
            SimChannel::AfkSchedule => &self.afk_schedule,
            SimChannel::AutoEquip => &self.auto_equip,
            SimChannel::Prewarm => &self.prewarm,
            SimChannel::Planner => &self.planner,
        }
    }

    fn all_controls(&self) -> [&Arc<ChannelControl>; 12] {
        [
            &self.chain,
            &self.rankings,
            &self.alternatives,
            &self.upgrade_roi,
            &self.mastery_rush,
            &self.quest_progression,
            &self.seed_finder,
            &self.combat_lab,
            &self.afk_schedule,
            &self.auto_equip,
            &self.prewarm,
            &self.planner,
        ]
    }

    pub fn current_generation(&self, channel: SimChannel) -> u64 {
        match channel {
            SimChannel::All => self
                .all_controls()
                .into_iter()
                .map(|c| c.current_generation())
                .max()
                .unwrap_or(1),
            other => self.channel_ctrl(other).current_generation(),
        }
    }

    /// Lock-free atomic generation bump for linearizing command arrival order synchronously before
    /// dispatching blocking work off Tokio async runtime threads.
    pub fn bump_next_token(&self, channel: SimChannel) -> SimJobToken {
        self.channel_ctrl(channel).bump_next_token()
    }

    /// Lock-free atomic generation bump for cancellation; pair with [`Self::wait_emit_barrier`]
    /// on a blocking thread to wait for in-flight emits without stalling Tokio async workers.
    pub fn bump_cancel(&self, channel: SimChannel) -> CancelSimDto {
        let new_generation = match channel {
            SimChannel::All => self
                .all_controls()
                .into_iter()
                .map(|c| c.bump_cancel())
                .max()
                .unwrap_or(1),
            other => self.channel_ctrl(other).bump_cancel(),
        };
        CancelSimDto {
            channel,
            new_generation,
        }
    }

    pub fn wait_emit_barrier(&self, channel: SimChannel) {
        match channel {
            SimChannel::All => {
                for ctrl in self.all_controls() {
                    ctrl.wait_emit_barrier();
                }
            }
            other => self.channel_ctrl(other).wait_emit_barrier(),
        }
    }

    /// Runs `emit` under the channel's emit barrier mutex if `token` is still current.
    /// Prevents cancelled or superseded jobs from emitting stale streaming IPC events.
    pub fn emit_with_barrier<F: FnOnce()>(
        &self,
        channel: SimChannel,
        token: &SimJobToken,
        emit: F,
    ) -> bool {
        self.channel_ctrl(channel).with_current(token, emit)
    }

    pub fn next_token(&self, channel: SimChannel) -> SimJobToken {
        self.channel_ctrl(channel).begin_next_token()
    }

    pub fn cancel(&self, channel: SimChannel) -> CancelSimDto {
        let dto = self.bump_cancel(channel);
        self.wait_emit_barrier(channel);
        dto
    }

    /// Launches a two-stage streaming supply-chain simulation on channel `"chain"`, immediately
    /// cancelling any older in-flight chain job and dropping stale completion events.
    pub fn start_chain_job(
        &self,
        catalog: Arc<GameCatalog>,
        cache: Arc<MicroBracketCache>,
        req: ChainRequest,
        sink: Arc<dyn SimEventSink>,
    ) -> Result<StartedJob<ChainSimulationReport>, String> {
        let token = self.chain.begin_next_token();
        self.start_chain_job_with_token(catalog, cache, req, sink, token)
    }

    /// Launches a chain simulation using a pre-linearized [`SimJobToken`] after waiting for the
    /// emit barrier on a blocking thread.
    pub fn start_chain_job_with_token(
        &self,
        catalog: Arc<GameCatalog>,
        cache: Arc<MicroBracketCache>,
        req: ChainRequest,
        sink: Arc<dyn SimEventSink>,
        token: SimJobToken,
    ) -> Result<StartedJob<ChainSimulationReport>, String> {
        let ctrl = Arc::clone(&self.chain);
        ctrl.wait_emit_barrier();
        let job_id = token.generation();

        let builder = thread::Builder::new()
            .name(format!("mi2-sim-chain-{job_id}"))
            .stack_size(crate::WORKER_STACK_SIZE);
        let worker = move || {
            if token.is_cancelled() {
                return JobOutcome::Cancelled;
            }

            let panic_ctrl = Arc::clone(&ctrl);
            let panic_token = token.clone();
            let panic_sink = Arc::clone(&sink);
            let outcome = catch_unwind(AssertUnwindSafe(move || {
                let runner = SimRunner::with_shared_cache(catalog, cache, req.profile.clone());
                let complete_emitted = Arc::new(AtomicBool::new(false));
                let complete_flag = Arc::clone(&complete_emitted);
                let cb_ctrl = Arc::clone(&ctrl);
                let cb_token = token.clone();
                let cb_sink = Arc::clone(&sink);

                let result = runner.run_chain_two_stage(&req, &token, move |ev| {
                    if cb_token.is_cancelled() {
                        return;
                    }
                    match ev {
                        SimProgressEvent::Stage1Complete {
                            job_id,
                            trials_completed,
                            report,
                        } => {
                            cb_ctrl.emit_if_current(
                                &cb_token,
                                cb_sink.as_ref(),
                                SimIpcEvent::SimStage1(SimStage1Payload {
                                    job_id,
                                    trials_completed,
                                    report,
                                }),
                            );
                        }
                        SimProgressEvent::Stage2Progress {
                            job_id,
                            trials_completed,
                            trials_total,
                            fraction,
                        } => {
                            cb_ctrl.emit_if_current(
                                &cb_token,
                                cb_sink.as_ref(),
                                SimIpcEvent::SimProgress(SimProgressPayload {
                                    job_id,
                                    trials_completed,
                                    trials_total,
                                    fraction,
                                }),
                            );
                        }
                        SimProgressEvent::Stage2Complete {
                            job_id,
                            trials_completed,
                            report,
                        } => {
                            let emitted = cb_ctrl.emit_if_current(
                                &cb_token,
                                cb_sink.as_ref(),
                                SimIpcEvent::SimComplete(SimCompletePayload {
                                    job_id,
                                    trials_completed,
                                    report,
                                }),
                            );
                            if emitted {
                                complete_flag.store(true, Ordering::Release);
                            }
                        }
                    }
                });

                match result {
                    Ok(report) => {
                        if complete_emitted.load(Ordering::Acquire) {
                            JobOutcome::Completed(report)
                        } else {
                            // Cancellation arrived right as Stage2Complete tried to emit; drop cleanly.
                            JobOutcome::Cancelled
                        }
                    }
                    Err(SimError::Cancelled) => JobOutcome::Cancelled,
                    Err(err) => {
                        let msg = err.to_string();
                        ctrl.emit_if_current(
                            &token,
                            sink.as_ref(),
                            SimIpcEvent::SimError(SimErrorPayload {
                                job_id,
                                message: msg.clone(),
                            }),
                        );
                        JobOutcome::Failed(msg)
                    }
                }
            }));

            match outcome {
                Ok(job_outcome) => job_outcome,
                Err(payload) => {
                    let msg = format_panic_payload(payload);
                    panic_ctrl.emit_if_current(
                        &panic_token,
                        panic_sink.as_ref(),
                        SimIpcEvent::SimError(SimErrorPayload {
                            job_id,
                            message: msg.clone(),
                        }),
                    );
                    JobOutcome::Failed(msg)
                }
            }
        };

        let handle = builder
            .spawn(worker)
            .map_err(|e| format!("failed to spawn chain simulation worker thread: {e}"))?;

        Ok(StartedJob { job_id, handle })
    }

    /// Launches a streaming Skill Ranking Browser job on channel `"rankings"`, immediately
    /// cancelling any older in-flight ranking scan and dropping stale batch/complete events.
    pub fn start_rankings_job(
        &self,
        catalog: Arc<GameCatalog>,
        cache: Arc<MicroBracketCache>,
        req: RankingRequest,
        sink: Arc<dyn SimEventSink>,
    ) -> Result<StartedJob<Vec<SkillRankingRow>>, String> {
        let token = self.rankings.begin_next_token();
        self.start_rankings_job_with_token(catalog, cache, req, sink, token)
    }

    /// Launches a rankings scan using a pre-linearized [`SimJobToken`] after waiting for the emit
    /// barrier on a blocking thread.
    pub fn start_rankings_job_with_token(
        &self,
        catalog: Arc<GameCatalog>,
        cache: Arc<MicroBracketCache>,
        mut req: RankingRequest,
        sink: Arc<dyn SimEventSink>,
        token: SimJobToken,
    ) -> Result<StartedJob<Vec<SkillRankingRow>>, String> {
        let ctrl = Arc::clone(&self.rankings);
        ctrl.wait_emit_barrier();
        let job_id = token.generation();

        let builder = thread::Builder::new()
            .name(format!("mi2-sim-rankings-{job_id}"))
            .stack_size(crate::WORKER_STACK_SIZE);
        let worker = move || {
            if token.is_cancelled() {
                return JobOutcome::Cancelled;
            }

            let panic_ctrl = Arc::clone(&ctrl);
            let panic_token = token.clone();
            let panic_sink = Arc::clone(&sink);
            let outcome = catch_unwind(AssertUnwindSafe(move || {
                let runner = req.runner(Arc::clone(&catalog), cache);
                let completed = AtomicUsize::new(0);
                let total = AtomicUsize::new(0);
                let batch_counter = Arc::new(AtomicUsize::new(0));
                let cb_batch_counter = Arc::clone(&batch_counter);
                let cb_catalog = Arc::clone(&catalog);
                let cb_ctrl = Arc::clone(&ctrl);
                let cb_token = token.clone();
                let cb_sink = Arc::clone(&sink);

                let result = runner.rank_skill_methods_with_progress(
                    &req.profile,
                    req.skill_id.as_deref(),
                    req.objective,
                    RankingSimOptions {
                        schedule_aware: req.schedule_aware,
                        preview_locked: req.preview_locked,
                        use_bank_stock: req.use_bank_stock,
                        optimize_owned_gear: req.optimize_owned_gear,
                        include_craft_ups: req.include_craft_ups,
                        dynamic_leveling: true,
                        steady_state_hours: 24.0,
                        trials: 48,
                    },
                    true,
                    &token,
                    |mut batch| {
                        if cb_token.is_cancelled() {
                            return;
                        }
                        rewrite_ranking_icons(&cb_catalog, &mut batch);
                        let batch_index = cb_batch_counter.fetch_add(1, Ordering::AcqRel);
                        cb_ctrl.emit_if_current(
                            &cb_token,
                            cb_sink.as_ref(),
                            SimIpcEvent::RankingsBatch(RankingsBatchPayload {
                                job_id,
                                batch_index,
                                completed: completed.load(Ordering::Relaxed),
                                total: total.load(Ordering::Relaxed),
                                rows: batch,
                            }),
                        );
                    },
                    |done, count, _| {
                        total.store(count, Ordering::Relaxed);
                        completed.fetch_max(done, Ordering::Relaxed);
                    },
                );

                match result {
                    Ok(mut rows) => {
                        rewrite_ranking_icons(&catalog, &mut rows);
                        let emitted = ctrl.with_current(&token, || {
                            sink.emit_rankings_complete(job_id, &rows);
                        });
                        if emitted {
                            JobOutcome::Completed(rows)
                        } else {
                            JobOutcome::Cancelled
                        }
                    }
                    Err(SimError::Cancelled) => JobOutcome::Cancelled,
                    Err(err) => {
                        let msg = err.to_string();
                        ctrl.emit_if_current(
                            &token,
                            sink.as_ref(),
                            SimIpcEvent::RankingsError(SimErrorPayload {
                                job_id,
                                message: msg.clone(),
                            }),
                        );
                        JobOutcome::Failed(msg)
                    }
                }
            }));

            match outcome {
                Ok(job_outcome) => job_outcome,
                Err(payload) => {
                    let msg = format_panic_payload(payload);
                    panic_ctrl.emit_if_current(
                        &panic_token,
                        panic_sink.as_ref(),
                        SimIpcEvent::RankingsError(SimErrorPayload {
                            job_id,
                            message: msg.clone(),
                        }),
                    );
                    JobOutcome::Failed(msg)
                }
            }
        };

        let handle = builder
            .spawn(worker)
            .map_err(|e| format!("failed to spawn rankings worker thread: {e}"))?;

        Ok(StartedJob { job_id, handle })
    }
}

fn format_panic_payload(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        format!("simulation worker panicked: {s}")
    } else if let Some(s) = payload.downcast_ref::<String>() {
        format!("simulation worker panicked: {s}")
    } else {
        "simulation worker panicked unexpectedly".to_string()
    }
}

fn rewrite_icon_field(catalog: &GameCatalog, icon: &mut String) {
    if let Some(url) = resolve_icon_url(&catalog.icon_manifest, icon) {
        *icon = url;
    } else if !is_safe_resolved_icon_url(icon) {
        icon.clear();
    }
}

pub(crate) fn rewrite_ranking_icons(catalog: &GameCatalog, rows: &mut [SkillRankingRow]) {
    for row in rows {
        rewrite_icon_field(catalog, &mut row.icon);
        for step in &mut row.chain_steps {
            rewrite_icon_field(catalog, &mut step.icon);
        }
        for opt in &mut row.craft_up_options {
            rewrite_icon_field(catalog, &mut opt.icon);
            for step in &mut opt.chain_steps {
                rewrite_icon_field(catalog, &mut step.icon);
            }
        }
        if let Some(adv) = row.thieving_advisory.as_mut() {
            for sug in &mut adv.suggestions {
                if let Some(icon) = sug.icon.take() {
                    if let Some(url) = resolve_icon_url(&catalog.icon_manifest, &icon) {
                        sug.icon = Some(url);
                    } else if is_safe_resolved_icon_url(&icon) {
                        sug.icon = Some(icon);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim_channels_isolate_unrelated_jobs_and_all_cancels_every_channel() {
        let jobs = JobCoordinator::new();

        // ROI and Alternatives must not cancel one another.
        let roi_tok = jobs.bump_next_token(SimChannel::UpgradeRoi);
        let alt_tok = jobs.bump_next_token(SimChannel::Alternatives);
        assert!(!roi_tok.is_cancelled());
        assert!(!alt_tok.is_cancelled());

        let _ = jobs.cancel(SimChannel::Alternatives);
        assert!(alt_tok.is_cancelled());
        assert!(!roi_tok.is_cancelled());

        // Rankings, MasteryRush, QuestProgression, and SeedFinder must all be isolated.
        let rank_tok = jobs.bump_next_token(SimChannel::Rankings);
        let mastery_tok = jobs.bump_next_token(SimChannel::MasteryRush);
        let quest_tok = jobs.bump_next_token(SimChannel::QuestProgression);
        let seed_tok = jobs.bump_next_token(SimChannel::SeedFinder);

        let _ = jobs.cancel(SimChannel::Rankings);
        assert!(rank_tok.is_cancelled());
        assert!(!mastery_tok.is_cancelled());
        assert!(!quest_tok.is_cancelled());
        assert!(!seed_tok.is_cancelled());

        let _ = jobs.bump_next_token(SimChannel::MasteryRush);
        assert!(mastery_tok.is_cancelled());
        assert!(!quest_tok.is_cancelled());
        assert!(!seed_tok.is_cancelled());

        let _ = jobs.bump_next_token(SimChannel::QuestProgression);
        assert!(quest_tok.is_cancelled());
        assert!(!seed_tok.is_cancelled());

        // SimChannel::All must cancel every channel including the newly isolated ones.
        let all_channels = [
            SimChannel::Chain,
            SimChannel::Rankings,
            SimChannel::Alternatives,
            SimChannel::UpgradeRoi,
            SimChannel::MasteryRush,
            SimChannel::QuestProgression,
            SimChannel::SeedFinder,
            SimChannel::CombatLab,
            SimChannel::AfkSchedule,
            SimChannel::AutoEquip,
            SimChannel::Prewarm,
            SimChannel::Planner,
        ];
        let tokens: Vec<_> = all_channels
            .iter()
            .map(|&ch| (ch, jobs.bump_next_token(ch)))
            .collect();
        let _ = jobs.cancel(SimChannel::All);
        for (ch, tok) in tokens {
            assert!(
                tok.is_cancelled(),
                "SimChannel::All must cancel channel {ch:?}"
            );
        }

        // Verify serde snake_case wire names match TypeScript SimChannel.
        for (ch, wire) in [
            (SimChannel::UpgradeRoi, "\"upgrade_roi\""),
            (SimChannel::MasteryRush, "\"mastery_rush\""),
            (SimChannel::QuestProgression, "\"quest_progression\""),
            (SimChannel::SeedFinder, "\"seed_finder\""),
        ] {
            assert_eq!(serde_json::to_string(&ch).unwrap(), wire);
            assert_eq!(serde_json::from_str::<SimChannel>(wire).unwrap(), ch);
        }
    }

    #[test]
    fn rewrite_icon_field_strips_missing_artwork_and_unresolved_paths() {
        let mut catalog = GameCatalog::default();
        catalog.icon_manifest.insert(
            "res://Assets/Icons/ok.png".to_string(),
            std::path::PathBuf::from("/tmp/icons/11111111111111111111111111111111.png"),
        );

        let mut ok_res = "res://Assets/Icons/ok.png".to_string();
        rewrite_icon_field(&catalog, &mut ok_res);
        assert_eq!(
            ok_res,
            "mi2icon://localhost/11111111111111111111111111111111.png"
        );

        let mut ok_url = "mi2icon://localhost/11111111111111111111111111111111.png".to_string();
        rewrite_icon_field(&catalog, &mut ok_url);
        assert_eq!(
            ok_url,
            "mi2icon://localhost/11111111111111111111111111111111.png"
        );

        let mut bad_missing = "mi2icon://localhost/missing_artwork.png".to_string();
        rewrite_icon_field(&catalog, &mut bad_missing);
        assert!(bad_missing.is_empty());

        let mut bad_unresolved = "res://Assets/Icons/unknown.png".to_string();
        rewrite_icon_field(&catalog, &mut bad_unresolved);
        assert!(bad_unresolved.is_empty());
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "channel_ctrl requires a concrete SimChannel")]
    fn channel_ctrl_rejects_sim_channel_all_in_debug() {
        let jobs = JobCoordinator::new();
        let _ = jobs.channel_ctrl(SimChannel::All);
    }
}
