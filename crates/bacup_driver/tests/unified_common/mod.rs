#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use serde_json::{Value, json};

#[derive(Default)]
pub struct RecordingSink {
    cancelled: AtomicBool,
    events: Mutex<Vec<Value>>,
}

impl RecordingSink {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn events(&self) -> Vec<Value> {
        self.events.lock().unwrap().clone()
    }

    fn push(&self, event: Value) {
        self.events.lock().unwrap().push(event);
    }
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("runner payload serializes")
}

impl RunnerSink for RecordingSink {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn emit_log(&self, level: LogLevel, message: &str) {
        self.push(json!({"type": "log", "level": to_value(&level), "message": message}));
    }

    fn emit_status(&self, message: &str) {
        self.push(json!({"type": "status", "message": message}));
    }

    fn emit_phase_start(&self, progress: &PhaseProgress) {
        self.push(json!({"type": "phase_start", "data": to_value(progress)}));
    }

    fn emit_item_progress(&self, progress: &PhaseProgress) {
        self.push(json!({"type": "item_progress", "data": to_value(progress)}));
    }

    fn emit_phase_complete(&self, progress: &PhaseProgress) {
        self.push(json!({"type": "phase_complete", "data": to_value(progress)}));
    }

    fn emit_complete(&self, mod_path: &str, summary: &FinalReport) {
        self.push(json!({"type": "complete", "mod_path": mod_path, "summary": to_value(summary)}));
    }
}

/// Golden root from `MK_PARITY_DIR`; `None` means the parity test should skip.
pub fn parity_dir() -> Option<PathBuf> {
    std::env::var_os("MK_PARITY_DIR").map(PathBuf::from)
}

/// Compares `actual` with `$MK_PARITY_DIR/b7/<relative>`. Returns `false` (skipped) when unset.
pub fn assert_json_golden(relative: &str, actual: &Value) -> bool {
    let Some(root) = parity_dir() else {
        eprintln!("MK_PARITY_DIR not set; skipping {relative}");
        return false;
    };
    let path = root.join("b7").join(relative);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let expected: Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
    assert_eq!(actual, &expected, "golden mismatch: {}", path.display());
    true
}
