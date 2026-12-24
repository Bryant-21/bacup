use std::sync::{Arc, Mutex, Weak};

use conversion_native::api::run::{self as native_run, CreateRunParams};
use conversion_native::run::OwnedRun;
use conversion_native::phase::{LogLevel as NativeLevel, PhaseEvent};

use crate::api::{LogLevel, PhaseProgress};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::{Runner, emit_grouped_warnings};

const DRAIN_BATCH: usize = 256;

/// Owner of one native conversion run; dropping it releases it. Other tracks borrow it through [`Self::downgrade`].
pub struct RecordRun {
    owned: Arc<OwnedRun>,
    decisions: Mutex<Vec<(String, String)>>,
    active_phase: Mutex<Option<PhaseProgress>>,
    _trim: TrimAllocatorOnDrop,
}

fn native_err(err: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(err.to_string())
}

fn level(level: NativeLevel) -> LogLevel {
    match level {
        NativeLevel::Debug => LogLevel::Debug,
        NativeLevel::Info => LogLevel::Info,
        NativeLevel::Warn => LogLevel::Warn,
        NativeLevel::Error => LogLevel::Error,
    }
}

/// Forwards one native event. Item progress also shows as the `active` UI phase's progress when one is running.
pub fn dispatch_event(runner: &Runner, event: &PhaseEvent, active: Option<&PhaseProgress>) {
    match event {
        PhaseEvent::Log { level: lvl, message, .. } => runner.emit_log(level(*lvl), message),
        PhaseEvent::Progress { phase, current, total, item } => {
            let line = format!("[{phase}] {current}/{total} {}", item.as_deref().unwrap_or(""));
            runner.emit_log(LogLevel::Info, line.trim_end());
            if let Some(active) = active {
                runner.emit_item_progress(&PhaseProgress {
                    completed_items: u64::from(*current),
                    total_items: u64::from(*total),
                    current_item: item.clone().unwrap_or_else(|| (*phase).to_string()),
                    ..active.clone()
                });
            }
        }
        PhaseEvent::Started { phase } => runner.emit_log(LogLevel::Info, &format!("phase started: {phase}")),
        PhaseEvent::Completed { phase, report } => runner.emit_log(
            LogLevel::Info,
            &format!(
                "phase completed: {phase} changed={} added={} dropped={} warnings={} elapsed_ms={}",
                report.records_changed, report.records_added, report.records_dropped, report.warnings, report.elapsed_ms
            ),
        ),
    }
}

impl RecordRun {
    pub fn create(params: CreateRunParams) -> UnifiedResult<Self> {
        let owned = Arc::new(native_run::create_run_from_paths(params).map_err(native_err)?);
        Ok(Self { owned, decisions: Mutex::new(Vec::new()), active_phase: Mutex::new(None), _trim: TrimAllocatorOnDrop })
    }

    pub fn owned(&self) -> &OwnedRun {
        &self.owned
    }

    pub fn downgrade(&self) -> Weak<OwnedRun> {
        Arc::downgrade(&self.owned)
    }

    pub fn drain_events(&self, runner: &Runner) -> UnifiedResult<()> {
        loop {
            let events = native_run::drain_events(&self.owned, DRAIN_BATCH).map_err(native_err)?;
            if events.is_empty() {
                return Ok(());
            }
            let active = self.active_phase.lock().unwrap_or_else(|e| e.into_inner()).clone();
            events.iter().for_each(|event| dispatch_event(runner, event, active.as_ref()));
        }
    }

    pub fn set_active_phase(&self, phase: Option<PhaseProgress>) {
        *self.active_phase.lock().unwrap_or_else(|e| e.into_inner()) = phase;
    }

    /// Dropped when no UI phase is running.
    pub fn emit_active_progress(&self, runner: &Runner, done: usize, total: usize, item: &str) {
        let active = self.active_phase.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(active) = active {
            runner.emit_item_progress(&PhaseProgress {
                completed_items: done as u64,
                total_items: total as u64,
                current_item: item.to_string(),
                ..active
            });
        }
    }

    pub fn drain_timings(&self) -> Vec<conversion_native::phase::TimingRow> {
        native_run::drain_timings(&self.owned)
    }

    pub fn cancel(&self) -> UnifiedResult<()> {
        native_run::cancel_run(&self.owned).map_err(native_err)
    }

    pub fn stash_decisions(&self) -> UnifiedResult<()> {
        let decisions = native_run::drain_decisions(&self.owned).map_err(native_err)?;
        self.decisions.lock().unwrap_or_else(|e| e.into_inner()).extend(decisions);
        Ok(())
    }

    /// Logs the warnings grouped; returns their count for the caller to add to `records_warnings`.
    pub fn emit_warnings_inline(&self, runner: &Runner) -> UnifiedResult<usize> {
        self.stash_decisions()?;
        let warnings = native_run::drain_warnings(&self.owned).map_err(native_err)?;
        emit_grouped_warnings(runner, &warnings);
        Ok(warnings.len())
    }

    pub fn take_decisions(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.decisions.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Declared after the run, so the allocator is trimmed once the run has released its memory.
struct TrimAllocatorOnDrop;

impl Drop for TrimAllocatorOnDrop {
    fn drop(&mut self) {
        esp_authoring_core::trim_allocator();
    }
}
