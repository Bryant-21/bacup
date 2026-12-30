use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use sysinfo::{Pid, ProcessesToUpdate, System};

use super::drainer::SharedDrainerState;

/// `run_state.json` (status, stage, started_at, updated_at, counters, rss_bytes) of both tracks, rewritten every
/// heartbeat. Run [`Self::run_loop`] on a scoped thread; [`Self::finish`] stops it and writes the final state.
pub struct RunStateMirror<'a> {
    path: PathBuf,
    record_label: Box<dyn Fn() -> Option<String> + Send + Sync + 'a>,
    heartbeat: Duration,
    started_at: String,
    drainer: Mutex<Option<SharedDrainerState>>,
    status: Mutex<String>,
    stop: (Mutex<bool>, Condvar),
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, false)
}

fn rss_bytes() -> u64 {
    let pid = Pid::from_u32(std::process::id());
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).map_or(0, |p| p.memory())
}

impl<'a> RunStateMirror<'a> {
    pub fn new(
        path: impl Into<PathBuf>,
        record_label: impl Fn() -> Option<String> + Send + Sync + 'a,
        heartbeat: Duration,
    ) -> Self {
        Self {
            path: path.into(),
            record_label: Box::new(record_label),
            heartbeat,
            started_at: now(),
            drainer: Mutex::new(None),
            status: Mutex::new("running".into()),
            stop: (Mutex::new(false), Condvar::new()),
        }
    }

    pub fn set_drainer(&self, state: SharedDrainerState) {
        *self.drainer.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    }

    pub fn start(&self) {
        self.write_now();
    }

    pub fn run_loop(&self) {
        let (flag, cv) = &self.stop;
        let mut stopped = flag.lock().unwrap_or_else(|e| e.into_inner());
        while !*stopped {
            let (guard, timeout) = cv.wait_timeout(stopped, self.heartbeat).unwrap_or_else(|e| e.into_inner());
            stopped = guard;
            if timeout.timed_out() && !*stopped {
                self.write_now();
            }
        }
    }

    pub fn finish(&self, status: &str) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = status.to_string();
        *self.stop.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.stop.1.notify_all();
        self.write_now();
    }

    pub fn write_now(&self) {
        let label = (self.record_label)().filter(|l| !l.is_empty()).unwrap_or_else(|| "-".into());
        let mut asset_stages = "-".to_string();
        let mut counters = indexmap::IndexMap::new();
        if let Some(state) = self.drainer.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.active_stages.is_empty() {
                asset_stages = st.active_stages.iter().cloned().collect::<Vec<_>>().join("+");
            }
            counters = st.run_counters();
        }
        let state = serde_json::json!({
            "status": *self.status.lock().unwrap_or_else(|e| e.into_inner()),
            "stage": format!("record:{label}+assets:{asset_stages}"),
            "started_at": self.started_at,
            "updated_at": now(),
            "counters": super::drainer::ordered(&counters),
            "rss_bytes": rss_bytes(),
        });
        // Write failures never abort the run (locked schema contract).
        let _ = write_atomic(&self.path, &state);
    }
}

fn write_atomic(path: &Path, state: &serde_json::Value) -> std::io::Result<()> {
    let mut text = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    state.serialize(&mut serde_json::Serializer::with_formatter(&mut text, formatter))?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    crate::util::named_fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}
