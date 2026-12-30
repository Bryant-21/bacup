use std::collections::HashMap;
use conversion_native::phase::PhaseId;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use conversion_native::api::run as native_run;
use conversion_native::phase::{DispatchParams, PhaseReport};
use serde_json::{Value, json};

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::model::models::PluginPortOptions;
use crate::system::run_diagnostics::RunnerSink;
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::run_handle::RecordRun;
use crate::unified::timing::{memory_stage, record_timing, record_timing_rows};

pub type Runner<'a> = dyn RunnerSink + Sync + 'a;

const DRAIN_PERIOD: Duration = Duration::from_millis(16);

#[derive(Debug, Default)]
pub struct PhaseFailures(Mutex<Vec<String>>);

impl PhaseFailures {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, label: &str, message: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{label}: {message}"));
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The request options `run_post_phase_with` honours; `UnifiedCtx` does not carry them.
#[derive(Debug, Clone, Default)]
pub struct PostPhasePolicy {
    pub only: Option<Vec<String>>,
    pub skip: Vec<String>,
    pub continue_on_error: bool,
}

impl PostPhasePolicy {
    pub fn from_options(options: &PluginPortOptions) -> Self {
        Self {
            only: options.post_phases_only.clone(),
            skip: options.post_phases_skip.clone(),
            continue_on_error: options.continue_on_error,
        }
    }
}

pub fn emit_grouped_warnings(runner: &Runner, warnings: &[String]) {
    let mut order: Vec<&str> = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for warning in warnings {
        let count = counts.entry(warning).or_insert(0);
        if *count == 0 {
            order.push(warning);
        }
        *count += 1;
    }
    for warning in order {
        match counts[warning] {
            1 => runner.emit_log(LogLevel::Warn, warning),
            n => runner.emit_log(LogLevel::Warn, &format!("{warning} ({n} occurrences)")),
        }
    }
}

/// A phase that reported no unit counts as one finished step, so one that did work never reads 0/0.
fn count_unitless_phase(progress: &mut PhaseProgress) {
    if progress.status == PhaseStatus::Completed && progress.total_items == 0 && progress.completed_items == 0 {
        progress.total_items = 1;
        progress.completed_items = 1;
    }
}

fn running(phase: i32, name: &str) -> PhaseProgress {
    PhaseProgress { phase, phase_name: name.to_string(), status: PhaseStatus::Running, ..Default::default() }
}

/// Ends the event drain also when the phase body panics; without it the run would wait for the drain forever.
struct DoneOnDrop<'a>(&'a AtomicBool);

impl Drop for DoneOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub struct RecordPhase<'a> {
    pub run: &'a RecordRun,
    pub runner: &'a Runner<'a>,
    pub failures: &'a PhaseFailures,
}

impl RecordPhase<'_> {
    pub fn run_phase(&self, phase_no: i32, phase: PhaseId, dispatch: DispatchParams) -> UnifiedResult<PhaseReport> {
        self.run_phase_in(None, phase_no, phase.name(), phase, dispatch)
    }

    /// Also records the memory stage and the `phase` timing event on `ctx`. `native_phase` is the registered `conversion` id.
    pub fn run_phase_with_ctx(
        &self,
        ctx: &UnifiedCtx,
        phase_no: i32,
        label: &str,
        native_phase: PhaseId,
        dispatch: DispatchParams,
    ) -> UnifiedResult<PhaseReport> {
        self.run_phase_in(Some(ctx), phase_no, label, native_phase, dispatch)
    }

    /// Same envelope as [`Self::run_phase_with_ctx`], for arbitrary driver code. A body that sets `progress.status = Error`
    /// reports a failure without raising: it is recorded as "reported an error" and the call returns `Ok`.
    pub fn run_body_with_ctx<T>(
        &self,
        ctx: &UnifiedCtx,
        phase_no: i32,
        label: &str,
        body: impl FnOnce(&mut PhaseProgress) -> UnifiedResult<T>,
    ) -> UnifiedResult<T> {
        if self.runner.is_cancelled() {
            return Err(UnifiedError::Cancelled(format!("conversion cancelled before {label}")));
        }
        let _rss = rss_label(label);
        memory_stage(ctx, &format!("phase:{label}"), || self.execute(Some(ctx), phase_no, label, body))
    }

    fn run_phase_in(
        &self,
        ctx: Option<&UnifiedCtx>,
        phase_no: i32,
        label: &str,
        native_phase: PhaseId,
        dispatch: DispatchParams,
    ) -> UnifiedResult<PhaseReport> {
        if self.runner.is_cancelled() {
            return Err(UnifiedError::Cancelled(format!("conversion cancelled before {label}")));
        }
        let _rss = rss_label(label);
        let body = || {
            self.execute(ctx, phase_no, label, |_| {
                native_run::run_phase(self.run.owned(), native_phase, dispatch)
                    .map_err(|e| UnifiedError::Native(e.to_string()))
            })
        };
        match ctx {
            Some(ctx) => memory_stage(ctx, &format!("phase:{label}"), body),
            None => body(),
        }
    }

    fn execute<T>(
        &self,
        ctx: Option<&UnifiedCtx>,
        phase_no: i32,
        phase: &str,
        body: impl FnOnce(&mut PhaseProgress) -> UnifiedResult<T>,
    ) -> UnifiedResult<T> {
        let started = Instant::now();
        let mut progress = running(phase_no, phase);
        self.runner.emit_phase_start(&progress);
        self.run.set_active_phase(Some(progress.clone()));

        let done = AtomicBool::new(false);
        let outcome = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut forwarded = false;
                while !done.load(Ordering::Acquire) {
                    let _ = self.run.drain_events(self.runner);
                    // Native phases poll only the run's own flag, so a user cancel must reach it mid-phase.
                    if !forwarded && self.runner.is_cancelled() {
                        forwarded = true;
                        let _ = self.run.cancel();
                    }
                    std::thread::sleep(DRAIN_PERIOD);
                }
            });
            let _done = DoneOnDrop(&done);
            body(&mut progress)
        });
        let outcome = match outcome {
            Err(_) if self.runner.is_cancelled() => Err(UnifiedError::Cancelled(format!("conversion cancelled during {phase}"))),
            other => other,
        };
        let _ = self.run.drain_events(self.runner);
        self.run.set_active_phase(None);
        // Warnings stay queued for the phase's own inline emit or the final drain, which counts them unlogged.
        let _ = self.run.stash_decisions();

        progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
        let result = match outcome {
            Ok(value) if progress.status == PhaseStatus::Error => Ok((value, Some("reported an error".to_string()))),
            Ok(value) => {
                progress.status = PhaseStatus::Completed;
                count_unitless_phase(&mut progress);
                Ok((value, None))
            }
            Err(err @ UnifiedError::Cancelled(_)) => {
                progress.status = PhaseStatus::Cancelled;
                self.runner.emit_phase_complete(&progress);
                return Err(err);
            }
            Err(err) => {
                let msg = err.message();
                progress.status = PhaseStatus::Error;
                progress.error = Some(msg.clone());
                self.runner.emit_log(LogLevel::Error, &format!("{phase} failed: {msg}"));
                Err(msg)
            }
        };
        if let Some(ctx) = ctx {
            record_timing_rows(ctx, self.run.drain_timings());
            let status = if matches!(result, Ok((_, None))) { "completed" } else { "error" };
            let fields = [("phase", json!(phase_no)), ("phase_name", json!(phase)), ("status", json!(status))];
            record_timing(ctx, phase, progress.elapsed_seconds.unwrap_or(0.0), &fields);
        }
        self.runner.emit_phase_complete(&progress);
        match result {
            Ok((value, reported)) => {
                if let Some(msg) = reported {
                    self.failures.record(phase, &msg);
                }
                Ok(value)
            }
            Err(msg) => {
                self.failures.record(phase, &msg);
                Err(UnifiedError::Phase { label: phase.to_string(), msg })
            }
        }
    }
}

/// Labels RSS samples `record:<label>` for phases the record track's plan does not run; one already labelled keeps its label.
fn rss_label(label: &str) -> Option<regen_taps::assets::Stage> {
    let tag = format!("record:{label}");
    (!regen_taps::assets::active_stages().contains(&tag))
        .then(|| regen_taps::assets::stage("record", label, std::path::Path::new(""), || Value::Null))
}

struct LastItemProgress<'r, 'a> {
    inner: &'r Runner<'a>,
    label: &'r str,
    last: Mutex<Option<PhaseProgress>>,
}

impl RunnerSink for LastItemProgress<'_, '_> {
    fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        self.inner.emit_log(level, message);
    }
    fn emit_status(&self, message: &str) {
        self.inner.emit_status(message);
    }
    fn emit_phase_start(&self, progress: &PhaseProgress) {
        self.inner.emit_phase_start(progress);
    }
    fn emit_item_progress(&self, progress: &PhaseProgress) {
        if progress.phase_name == self.label {
            *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(progress.clone());
        }
        self.inner.emit_item_progress(progress);
    }
    fn emit_phase_complete(&self, progress: &PhaseProgress) {
        self.inner.emit_phase_complete(progress);
    }
    fn emit_complete(&self, mod_path: &str, summary: &crate::api::FinalReport) {
        self.inner.emit_complete(mod_path, summary);
    }
    fn numbering(&self) -> Option<&crate::system::phase_numbering::PhaseNumbering> {
        self.inner.numbering()
    }
}

/// Runs a post phase with every option unset: nothing filtered, first failure aborts, failures unrecorded.
pub fn run_post_phase(
    ctx: &UnifiedCtx,
    runner: &Runner,
    label: &str,
    body: impl FnOnce(&Runner) -> UnifiedResult<()>,
) -> UnifiedResult<()> {
    run_post_phase_with(ctx, runner, &PostPhasePolicy::default(), None, label, body)
}

/// Filters by `policy`, honours cancellation, emits `phase: 0` events and a `track=post` timing row.
pub fn run_post_phase_with(
    ctx: &UnifiedCtx,
    runner: &Runner,
    policy: &PostPhasePolicy,
    failures: Option<&PhaseFailures>,
    label: &str,
    body: impl FnOnce(&Runner) -> UnifiedResult<()>,
) -> UnifiedResult<()> {
    if policy.only.as_ref().is_some_and(|only| !only.iter().any(|l| l == label))
        || policy.skip.iter().any(|l| l == label)
    {
        return Ok(());
    }
    if runner.is_cancelled() {
        return Err(UnifiedError::Cancelled(format!("conversion cancelled before {label}")));
    }
    let mut progress = running(0, label);
    let started = Instant::now();
    runner.emit_phase_start(&progress);
    let recorder = LastItemProgress { inner: runner, label, last: Mutex::new(None) };
    let tap = regen_taps::assets::stage("post", label, &ctx.mod_path, || json!({"label": label}));
    let result = body(&recorder);
    tap.finish(result.is_ok());
    if let Some(last) = &recorder.last.into_inner().unwrap_or_else(|e| e.into_inner()) {
        progress.total_items = last.total_items;
        progress.completed_items = last.completed_items;
        progress.current_item.clone_from(&last.current_item);
    }
    progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
    match &result {
        Ok(()) => {
            progress.status = PhaseStatus::Completed;
            count_unitless_phase(&mut progress);
            runner.emit_phase_complete(&progress);
        }
        Err(err) => {
            let msg = err.message();
            progress.status = PhaseStatus::Error;
            progress.error = Some(msg.clone());
            if let Some(failures) = failures {
                failures.record(label, &msg);
            }
            let suffix = if policy.continue_on_error { "; continuing" } else { "" };
            runner.emit_log(LogLevel::Error, &format!("{label} failed{suffix}: {msg}"));
            runner.emit_phase_complete(&progress);
        }
    }
    let status = if result.is_ok() { "completed" } else { "error" };
    let error = progress.error.clone().map_or(Value::Null, Value::from);
    let fields = [("track", json!("post")), ("status", json!(status)), ("error", error)];
    record_timing(ctx, label, started.elapsed().as_secs_f64(), &fields);
    match result {
        Err(_) if policy.continue_on_error => Ok(()),
        other => other,
    }
}
