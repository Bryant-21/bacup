//! [`FakeDriver`]: replays a recorded event stream (format: see the crate docs).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde_json::Value;

use crate::api::*;

enum Step {
    Event(RunEvent),
    Delay(Duration),
}

pub struct FakeDriver {
    steps: Arc<Vec<Step>>,
    preflight: PreflightResult,
    space: SpaceCheck,
    realtime: bool,
    running: Arc<AtomicBool>,
}

impl FakeDriver {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, DriverError> {
        let path = path.as_ref();
        let text = source_vfs::read_to_string(path)
            .map_err(|e| DriverError::Other(format!("{}: {e}", path.display())))?;
        Self::from_ndjson(&text)
    }

    pub fn from_ndjson(text: &str) -> Result<Self, DriverError> {
        let mut driver = Self {
            steps: Arc::default(),
            preflight: PreflightResult::default(),
            space: SpaceCheck::default(),
            realtime: false,
            running: Arc::default(),
        };
        let mut steps = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = |e: serde_json::Error| DriverError::Other(format!("line {}: {e}", index + 1));
            let value: Value = serde_json::from_str(line).map_err(bad)?;
            match value.get("type").and_then(Value::as_str) {
                Some("preflight") => driver.preflight = serde_json::from_value(value).map_err(bad)?,
                Some("space_check") => driver.space = serde_json::from_value(value).map_err(bad)?,
                Some("delay") => {
                    let ms = value.get("ms").and_then(Value::as_u64).unwrap_or(0);
                    steps.push(Step::Delay(Duration::from_millis(ms)));
                }
                _ => steps.push(Step::Event(serde_json::from_value(value).map_err(bad)?)),
            }
        }
        driver.steps = Arc::new(steps);
        Ok(driver)
    }

    /// Honor `delay` lines (off by default so tests run instantly).
    pub fn realtime(mut self, on: bool) -> Self {
        self.realtime = on;
        self
    }
}

struct RunningGuard(Arc<AtomicBool>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Driver for FakeDriver {
    fn start_run(&self, _request: RunRequest) -> Result<RunHandle, DriverError> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Err(DriverError::Busy);
        }
        let guard = RunningGuard(self.running.clone());
        let (sender, events) = mpsc::channel();
        let cancel = CancelToken::default();
        let (steps, token, realtime) = (self.steps.clone(), cancel.clone(), self.realtime);
        std::thread::spawn(move || {
            let _guard = guard;
            for step in steps.iter() {
                if token.is_cancelled() {
                    let summary = FinalReport { exit_code: 1, cancelled: true, ..Default::default() };
                    let _ = sender.send(RunEvent::Complete { mod_path: Default::default(), summary });
                    return;
                }
                match step {
                    Step::Delay(wait) if realtime => std::thread::sleep(*wait),
                    Step::Delay(_) => {}
                    Step::Event(event) => {
                        if sender.send(event.clone()).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(RunHandle { events, cancel })
    }

    fn preflight(&self, _request: &RunRequest) -> Result<PreflightResult, DriverError> {
        Ok(self.preflight.clone())
    }

    fn space_check(&self, _request: &RunRequest) -> Result<SpaceCheck, DriverError> {
        Ok(self.space.clone())
    }
}
