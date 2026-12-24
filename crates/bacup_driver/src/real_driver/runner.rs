use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use crate::api::{FinalReport, LogEvent, LogLevel, PhaseProgress, RunEvent};
use crate::system::phase_numbering::PhaseNumbering;
use crate::system::run_diagnostics::RunnerSink;

pub struct ChannelRunner {
    pub events: Sender<RunEvent>,
    pub cancel: Arc<AtomicBool>,
}

impl ChannelRunner {
    /// A dropped receiver means nobody is listening any more; the run still finishes its work.
    fn send(&self, event: RunEvent) {
        let _ = self.events.send(event);
    }
}

impl RunnerSink for ChannelRunner {
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn emit_log(&self, level: LogLevel, message: &str) {
        self.send(RunEvent::Log(LogEvent { level, message: message.to_owned() }));
    }

    fn emit_status(&self, message: &str) {
        self.send(RunEvent::Status { message: message.to_owned() });
    }

    fn emit_phase_start(&self, progress: &PhaseProgress) {
        self.send(RunEvent::PhaseStart { data: progress.clone() });
    }

    fn emit_item_progress(&self, progress: &PhaseProgress) {
        self.send(RunEvent::ItemProgress { data: progress.clone() });
    }

    fn emit_phase_complete(&self, progress: &PhaseProgress) {
        self.send(RunEvent::PhaseComplete { data: progress.clone() });
    }

    fn emit_complete(&self, mod_path: &str, summary: &FinalReport) {
        self.send(RunEvent::Complete { mod_path: mod_path.into(), summary: summary.clone() });
    }
}

/// The pipeline reports "complete" once its BA2s are packed, before deployment. The driver sends
/// the run's only completion after deploying, so this swallows the pipeline's.
pub struct DeferComplete<'a, R: RunnerSink + ?Sized>(pub &'a R);

impl<R: RunnerSink + ?Sized> RunnerSink for DeferComplete<'_, R> {
    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }

    fn emit_log(&self, level: LogLevel, message: &str) {
        self.0.emit_log(level, message);
    }

    fn emit_status(&self, message: &str) {
        self.0.emit_status(message);
    }

    fn emit_phase_start(&self, progress: &PhaseProgress) {
        self.0.emit_phase_start(progress);
    }

    fn emit_item_progress(&self, progress: &PhaseProgress) {
        self.0.emit_item_progress(progress);
    }

    fn emit_phase_complete(&self, progress: &PhaseProgress) {
        self.0.emit_phase_complete(progress);
    }

    fn emit_complete(&self, _mod_path: &str, _summary: &FinalReport) {}

    fn numbering(&self) -> Option<&PhaseNumbering> {
        self.0.numbering()
    }
}
