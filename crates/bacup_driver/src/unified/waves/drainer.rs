use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use conversion_native::api::run as native_run;
use conversion_native::phase::{LogLevel as NativeLevel, PhaseEvent, PhaseReport};
use conversion_native::run::OwnedRun;
use indexmap::IndexMap;
use serde_json::{Number, Value, json};

use super::summary::json_int;
use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::system::run_diagnostics::RunnerSink;
use crate::util::timing_report::TimingReport;

const DRAIN_BATCH: usize = 256;

/// One native run event in its dict shape; unknown kinds are not representable.
#[derive(Clone, Debug, PartialEq)]
pub enum DrainEvent {
    Log { level: String, message: String },
    Progress { phase: String, current: u64, total: u64, item: String },
    Started { phase: String },
    Completed { phase: String, report: Value },
    StageStarted { stage: String },
    StageCompleted { stage: String, items_done: u64, items_failed: u64, elapsed_ms: Option<Number> },
    StageFailed { stage: String, message: String },
}

/// The string-ish event field as text; `default` when it is missing, null, false, zero or empty.
fn text(value: Option<&Value>, default: &str) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => default.to_string(),
        Some(Value::String(s)) if s.is_empty() => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => default.to_string(),
        Some(other) => other.to_string(),
    }
}

fn event_int(value: Option<&Value>) -> u64 {
    json_int(value).max(0) as u64
}

impl DrainEvent {
    pub fn from_value(ev: &Value) -> Option<Self> {
        let get = |key: &str| ev.get(key);
        Some(match ev.get("kind")?.as_str()? {
            "log" => Self::Log { level: text(get("level"), "INFO").to_uppercase(), message: text(get("message"), "") },
            "progress" => Self::Progress {
                phase: text(get("phase"), ""),
                current: event_int(get("current")),
                total: event_int(get("total")),
                item: text(get("item"), ""),
            },
            "started" => Self::Started { phase: text(get("phase"), "") },
            "completed" => Self::Completed {
                phase: text(get("phase"), ""),
                report: match get("report") {
                    Some(r @ Value::Object(_)) => r.clone(),
                    _ => json!({}),
                },
            },
            "stage_started" => Self::StageStarted { stage: text(get("stage"), "") },
            "stage_completed" => Self::StageCompleted {
                stage: text(get("stage"), ""),
                items_done: event_int(get("items_done")),
                items_failed: event_int(get("items_failed")),
                elapsed_ms: get("elapsed_ms").and_then(|v| v.as_number().cloned()),
            },
            "stage_failed" => Self::StageFailed { stage: text(get("stage"), ""), message: text(get("message"), "") },
            _ => return None,
        })
    }

    pub fn from_phase_event(ev: PhaseEvent) -> Self {
        match ev {
            PhaseEvent::Started { phase } => Self::Started { phase: phase.into() },
            PhaseEvent::Progress { phase, current, total, item } => Self::Progress {
                phase: phase.into(),
                current: current.into(),
                total: total.into(),
                item: item.unwrap_or_default(),
            },
            PhaseEvent::Log { level, message, .. } => Self::Log { level: level_label(level).into(), message },
            PhaseEvent::Completed { phase, report } => {
                Self::Completed { phase: phase.into(), report: phase_report_value(&report) }
            }
        }
    }
}

pub fn phase_report_value(report: &PhaseReport) -> Value {
    json!({
        "records_changed": report.records_changed,
        "records_added": report.records_added,
        "records_vanilla_remapped": report.records_vanilla_remapped,
        "records_dropped": report.records_dropped,
        "records_deferred": report.records_deferred,
        "assets_written": report.assets_written,
        "warnings": report.warnings,
        "elapsed_ms": report.elapsed_ms,
        "items_failed": report.items_failed,
    })
}

fn level_label(level: NativeLevel) -> &'static str {
    match level {
        NativeLevel::Debug => "DEBUG",
        NativeLevel::Info => "INFO",
        NativeLevel::Warn => "WARN",
        NativeLevel::Error => "ERROR",
    }
}

pub trait EventSource: Send + Sync {
    /// `Err` ends this run's drain for the tick (a vanished run is not an error).
    fn drain(&self, run_id: u64, max: usize) -> Result<Vec<DrainEvent>, String>;

    /// True when WARN/ERROR lines come from `drain_failure_logs` instead of the drained events,
    /// which are lossy under load and so cannot feed the failed-asset lists.
    fn lossless_failure_logs(&self) -> bool {
        false
    }

    fn drain_failure_logs(&self, _run_id: u64) -> Vec<String> {
        Vec::new()
    }

    /// Timing rows the run's stages measured (budget windows, sub-steps), never dropped.
    fn drain_timings(&self, _run_id: u64) -> Vec<conversion_native::phase::TimingRow> {
        Vec::new()
    }
}

/// The native runs' event queues, by run id. Holds the runs weakly: a released run just stops draining.
pub struct NativeEvents {
    runs: Vec<(u64, Weak<OwnedRun>)>,
}

impl NativeEvents {
    pub fn new(runs: Vec<(u64, Weak<OwnedRun>)>) -> Self {
        Self { runs }
    }

    fn run(&self, run_id: u64) -> Option<Arc<OwnedRun>> {
        self.runs.iter().find(|(id, _)| *id == run_id).and_then(|(_, run)| run.upgrade())
    }
}

impl EventSource for NativeEvents {
    fn drain(&self, run_id: u64, max: usize) -> Result<Vec<DrainEvent>, String> {
        let run = self.run(run_id).ok_or_else(|| format!("conversion run {run_id} is gone"))?;
        let events = native_run::drain_events(&run, max).map_err(|e| e.to_string())?;
        Ok(events.into_iter().map(DrainEvent::from_phase_event).collect())
    }

    fn lossless_failure_logs(&self) -> bool {
        true
    }

    fn drain_failure_logs(&self, run_id: u64) -> Vec<String> {
        let Some(run) = self.run(run_id) else { return Vec::new() };
        let logs = native_run::drain_failure_logs(&run).unwrap_or_default();
        logs.into_iter().map(|log| format!("[{}] {}", level_label(log.level), log.message)).collect()
    }

    fn drain_timings(&self, run_id: u64) -> Vec<conversion_native::phase::TimingRow> {
        self.run(run_id).map(|run| native_run::drain_timings(&run)).unwrap_or_default()
    }
}

#[derive(Default)]
pub struct DrainerState {
    pub completed_reports: Vec<(String, Value)>,
    reported_phases: BTreeSet<String>,
    pub failure_log_lines: Vec<String>,
    pub active_stages: BTreeSet<String>,
    pub stage_counters: IndexMap<String, u64>,
    pub stage_totals: IndexMap<String, u64>,
    pub stage_items: IndexMap<String, String>,
    pub stage_errors: IndexMap<String, String>,
    pub completed_stages: BTreeSet<String>,
    /// Items of a stage's finished earlier passes (the A3 grass top-up re-runs `convert_nifs_v2`).
    pub earlier_pass_items: IndexMap<String, u64>,
    stage_started_at: HashMap<String, Instant>,
}

impl DrainerState {
    /// A completed stage starting another pass banks its items so the run totals add up.
    fn reopen_stage(&mut self, stage: &str) {
        if self.completed_stages.remove(stage) {
            let done = self.stage_counters.insert(stage.to_string(), 0).unwrap_or(0);
            *self.earlier_pass_items.entry(stage.to_string()).or_default() += done;
        }
    }

    pub fn run_counters(&self) -> IndexMap<String, u64> {
        let mut counters = self.stage_counters.clone();
        for (stage, earlier) in &self.earlier_pass_items {
            *counters.entry(stage.clone()).or_default() += earlier;
        }
        counters
    }
}

/// The state `RunStateMirror` reads; shared so the mirror needs no reference to the drainer.
pub type SharedDrainerState = Arc<Mutex<DrainerState>>;

/// JSON object in insertion order (`indexmap` is built without its serde feature here).
pub fn ordered<V: Clone + Into<Value>>(map: &IndexMap<String, V>) -> Value {
    Value::Object(map.iter().map(|(k, v)| (k.clone(), v.clone().into())).collect())
}

fn level_of(name: &str) -> LogLevel {
    match name {
        "DEBUG" => LogLevel::Debug,
        "WARN" | "WARNING" => LogLevel::Warn,
        "ERROR" => LogLevel::Error,
        _ => LogLevel::Info,
    }
}

fn seconds_from_ms(ms: Option<&Number>) -> Option<f64> {
    ms.and_then(Number::as_f64).map(|v| (v / 1000.0).max(0.0))
}

fn show(report: &Value, key: &str) -> String {
    match report.get(key) {
        None => "0".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Polls every live asset run's event queue and forwards to the runner, capturing per-phase `Completed` reports for
/// the summary merge and the live stage set for the run_state mirror. Run [`Self::run_loop`] on a scoped thread, then
/// call [`Self::stop`] (it ends the loop with one final drain) before joining it.
pub struct MultiRunDrainer<'a> {
    run_ids: Vec<u64>,
    runner: &'a (dyn RunnerSink + Sync),
    source: Box<dyn EventSource + 'a>,
    timing: Option<Arc<Mutex<TimingReport>>>,
    period: Duration,
    stop: (Mutex<bool>, Condvar),
    drain_lock: Mutex<()>,
    state: SharedDrainerState,
}

impl<'a> MultiRunDrainer<'a> {
    pub fn with_source(
        run_ids: Vec<u64>,
        runner: &'a (dyn RunnerSink + Sync),
        hz: f64,
        timing: Option<Arc<Mutex<TimingReport>>>,
        source: Box<dyn EventSource + 'a>,
    ) -> Self {
        Self {
            run_ids,
            runner,
            source,
            timing,
            period: Duration::from_secs_f64(1.0 / hz),
            stop: (Mutex::new(false), Condvar::new()),
            drain_lock: Mutex::new(()),
            state: Arc::default(),
        }
    }

    pub fn shared_state(&self) -> SharedDrainerState {
        Arc::clone(&self.state)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, DrainerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn run_loop(&self) {
        let (flag, cv) = &self.stop;
        loop {
            self.drain_once(false);
            let stopped = flag.lock().unwrap_or_else(|e| e.into_inner());
            if *stopped {
                return;
            }
            if *cv.wait_timeout(stopped, self.period).unwrap_or_else(|e| e.into_inner()).0 {
                return;
            }
        }
    }

    pub fn stop(&self) {
        *self.stop.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.stop.1.notify_all();
        self.drain_once(false);
    }

    pub fn drain_completed(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.state().completed_reports)
    }

    pub fn drain_failure_logs(&self) -> Vec<String> {
        std::mem::take(&mut self.state().failure_log_lines)
    }

    /// Lets the next wave's reports for these phases through again.
    pub fn begin_wave<'p>(&self, phases: impl IntoIterator<Item = &'p str>) {
        let mut st = self.state();
        for phase in phases {
            st.reported_phases.remove(phase);
            st.reopen_stage(phase);
        }
    }

    /// A dict-shaped report: `{"phase_reports": {..}, "stages": [[name, done, failed, _, ms], ..]}`.
    pub fn reconcile_pipeline_report_value(&self, report: &Value) {
        if let Some(Value::Object(reports)) = report.get("phase_reports") {
            for (phase, phase_report) in reports {
                self.capture_phase_report(phase, phase_report.clone());
            }
        }
        for row in report.get("stages").and_then(Value::as_array).into_iter().flatten() {
            let Some(row) = row.as_array().filter(|r| r.len() >= 5) else { continue };
            self.complete_stage(
                row[0].as_str().unwrap_or_default(),
                event_int(row.get(1)),
                event_int(row.get(2)),
                row[4].as_number(),
            );
        }
    }

    /// Keeps the phase's first report this wave for the summary merge.
    pub fn capture_phase_report(&self, phase: &str, report: Value) {
        let mut st = self.state();
        if st.reported_phases.insert(phase.to_string()) {
            st.completed_reports.push((phase.to_string(), report));
        }
    }

    pub fn describe_active(&self) -> String {
        let st = self.state();
        let stages: BTreeSet<&String> =
            st.active_stages.iter().chain(st.stage_counters.keys()).chain(st.stage_errors.keys()).collect();
        stages
            .into_iter()
            .map(|stage| {
                let mut detail = stage.clone();
                let (current, total) = (st.stage_counters.get(stage), st.stage_totals.get(stage));
                if current.is_some() || total.is_some() {
                    detail += &format!(" {}/{}", current.copied().unwrap_or(0), total.copied().unwrap_or(0));
                }
                if let Some(item) = st.stage_items.get(stage).filter(|i| !i.is_empty()) {
                    detail += &format!(" {item}");
                }
                if let Some(error) = st.stage_errors.get(stage).filter(|e| !e.is_empty()) {
                    detail += &format!(" error={error}");
                }
                detail
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn emit_stage_progress(&self, progress: PhaseProgress) {
        let total_zero = progress.completed_items == 0 && progress.total_items == 0;
        match progress.status {
            PhaseStatus::Running if total_zero => self.runner.emit_phase_start(&progress),
            PhaseStatus::Running => self.runner.emit_item_progress(&progress),
            _ => self.runner.emit_phase_complete(&progress),
        }
    }

    fn stage_progress(stage: &str, status: PhaseStatus) -> PhaseProgress {
        PhaseProgress { phase_name: stage.to_string(), status, ..Default::default() }
    }

    fn complete_stage(&self, stage: &str, items_done: u64, items_failed: u64, elapsed_ms: Option<&Number>) {
        let total = items_done + items_failed;
        let started = {
            let mut st = self.state();
            if !st.completed_stages.insert(stage.to_string()) {
                return;
            }
            st.active_stages.remove(stage);
            st.stage_counters.insert(stage.to_string(), total);
            st.stage_totals.insert(stage.to_string(), total);
            st.stage_items.shift_remove(stage);
            st.stage_errors.shift_remove(stage);
            st.stage_started_at.remove(stage)
        };
        let elapsed = seconds_from_ms(elapsed_ms);
        if let Some(timing) = &self.timing {
            let elapsed_seconds = elapsed.unwrap_or_else(|| started.map_or(0.0, |s| s.elapsed().as_secs_f64()));
            timing.lock().unwrap_or_else(|e| e.into_inner()).record(
                stage,
                elapsed_seconds,
                &[
                    ("track", json!("assets")),
                    ("status", json!("completed")),
                    ("items_done", json!(items_done)),
                    ("items_failed", json!(items_failed)),
                ],
            );
        }
        self.emit_stage_progress(PhaseProgress {
            total_items: total,
            completed_items: total,
            elapsed_seconds: elapsed,
            ..Self::stage_progress(stage, PhaseStatus::Completed)
        });
    }

    /// One tick over every run; with `exhaust`, keeps pulling a run while it returns full batches.
    pub fn drain_once(&self, exhaust: bool) {
        let _guard = self.drain_lock.lock().unwrap_or_else(|e| e.into_inner());
        for &run_id in &self.run_ids {
            loop {
                let Ok(events) = self.source.drain(run_id, DRAIN_BATCH) else { break };
                for ev in &events {
                    self.dispatch(ev);
                }
                if !exhaust || events.len() < DRAIN_BATCH {
                    break;
                }
            }
            let failure_logs = self.source.drain_failure_logs(run_id);
            self.state().failure_log_lines.extend(failure_logs);
            let rows = self.source.drain_timings(run_id);
            if let (Some(timing), false) = (&self.timing, rows.is_empty()) {
                let mut timing = timing.lock().unwrap_or_else(|e| e.into_inner());
                for row in rows {
                    let fields: Vec<(&str, Value)> = row.fields.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                    timing.record_quiet(&row.name, row.elapsed_seconds, &fields);
                }
            }
        }
    }

    pub fn dispatch(&self, ev: &DrainEvent) {
        match ev {
            DrainEvent::Log { level, message } => {
                if (level == "WARN" || level == "ERROR") && !self.source.lossless_failure_logs() {
                    self.state().failure_log_lines.push(format!("[{level}] {message}"));
                }
                self.runner.emit_log(level_of(level), message);
            }
            DrainEvent::Progress { phase, current, total, item } => {
                {
                    let mut st = self.state();
                    if st.completed_stages.contains(phase) {
                        return;
                    }
                    st.stage_counters.insert(phase.clone(), *current);
                    st.stage_totals.insert(phase.clone(), *total);
                    if !item.is_empty() {
                        st.stage_items.insert(phase.clone(), item.clone());
                    }
                }
                self.emit_stage_progress(PhaseProgress {
                    total_items: *total,
                    completed_items: *current,
                    current_item: item.clone(),
                    ..Self::stage_progress(phase, PhaseStatus::Running)
                });
                self.runner.emit_log(LogLevel::Info, format!("[{phase}] {current}/{total} {item}").trim_end());
            }
            DrainEvent::Started { phase } => {
                self.state().reopen_stage(phase);
                self.emit_stage_progress(Self::stage_progress(phase, PhaseStatus::Running));
                self.runner.emit_log(LogLevel::Info, &format!("phase started: {phase}"));
            }
            DrainEvent::Completed { phase, report } => {
                self.capture_phase_report(phase, report.clone());
                self.runner.emit_log(
                    LogLevel::Info,
                    &format!(
                        "phase completed: {phase} written={} warnings={} items_failed={} elapsed_ms={}",
                        show(report, "assets_written"),
                        show(report, "warnings"),
                        show(report, "items_failed"),
                        show(report, "elapsed_ms"),
                    ),
                );
            }
            DrainEvent::StageStarted { stage } => {
                {
                    let mut st = self.state();
                    st.reopen_stage(stage);
                    st.active_stages.insert(stage.clone());
                    st.stage_errors.shift_remove(stage);
                    st.stage_started_at.insert(stage.clone(), Instant::now());
                }
                self.emit_stage_progress(Self::stage_progress(stage, PhaseStatus::Running));
                self.runner.emit_log(LogLevel::Info, &format!("stage started: {stage}"));
            }
            DrainEvent::StageCompleted { stage, items_done, items_failed, elapsed_ms } => {
                self.complete_stage(stage, *items_done, *items_failed, elapsed_ms.as_ref());
                let elapsed = elapsed_ms.as_ref().map_or("0".into(), Number::to_string);
                self.runner.emit_log(
                    LogLevel::Info,
                    &format!("stage completed: {stage} items_done={items_done} items_failed={items_failed} elapsed_ms={elapsed}"),
                );
            }
            DrainEvent::StageFailed { stage, message } => {
                let started = {
                    let mut st = self.state();
                    st.active_stages.remove(stage);
                    st.stage_errors.insert(stage.clone(), message.clone());
                    st.stage_started_at.remove(stage)
                };
                if let (Some(timing), Some(started)) = (&self.timing, started) {
                    timing.lock().unwrap_or_else(|e| e.into_inner()).record(
                        stage,
                        started.elapsed().as_secs_f64(),
                        &[("track", json!("assets")), ("status", json!("error")), ("error", json!(message))],
                    );
                }
                self.emit_stage_progress(PhaseProgress {
                    error: Some(message.clone()),
                    ..Self::stage_progress(stage, PhaseStatus::Error)
                });
                self.runner.emit_log(LogLevel::Error, &format!("stage failed: {stage}: {message}"));
            }
        }
    }

    pub fn state_snapshot(&self) -> Value {
        let st = self.state();
        json!({
            "active_stages": st.active_stages,
            "stage_counters": ordered(&st.stage_counters),
            "stage_totals": ordered(&st.stage_totals),
            "stage_items": ordered(&st.stage_items),
            "stage_errors": ordered(&st.stage_errors),
            "completed_stages": st.completed_stages,
            "failure_log_lines": st.failure_log_lines,
            "completed_reports": st.completed_reports,
        })
    }
}
