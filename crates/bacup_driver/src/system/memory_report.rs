//! Periodic and event-tagged memory samples for a conversion run (`conversion_memory.json` /
//! `conversion_memory.md`). Feed timing events in with [`MemoryReport::timing_sink`].

use std::io;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mk_core::py_json::dumps_indent2_sorted;
use serde_json::{Map, Value, json};

use crate::util::timing_report::text_mode;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;
const UNAVAILABLE: &str = "psutil is not installed";

pub type Fields = Map<String, Value>;
pub type Snapshot = Result<Fields, String>;
pub type SnapshotProvider = Arc<dyn Fn() -> Snapshot + Send + Sync>;
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Round to six decimals through the exact decimal value, like Python's `round(x, 6)`.
fn round6(value: f64) -> f64 {
    format!("{value:.6}").parse().unwrap_or(value)
}

fn gb(value: f64) -> f64 {
    round6(value / BYTES_PER_GB)
}

/// Snapshots between two process-table scans. A child that starts and exits between scans is not
/// counted; a full refresh of every process each second stalled loaded machines.
const CHILD_SCAN_EVERY: u64 = 5;

/// Process plus recursive-children memory, from `sysinfo`. Never fails on a vanished child.
pub fn sysinfo_snapshot_provider() -> SnapshotProvider {
    let pid = Pid::from_u32(std::process::id());
    let system = Mutex::new((System::new(), 0u64));
    Arc::new(move || {
        let mut guard = system.lock().map_err(|e| e.to_string())?;
        let (sys, calls) = &mut *guard;
        if *calls % CHILD_SCAN_EVERY == 0 {
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        }
        *calls += 1;
        let mut children = Vec::new();
        let mut stack = vec![pid];
        while let Some(parent) = stack.pop() {
            for (child_pid, child) in sys.processes() {
                if child.parent() == Some(parent) && *child_pid != pid {
                    children.push(*child_pid);
                    stack.push(*child_pid);
                }
            }
        }
        let tree: Vec<Pid> = std::iter::once(pid).chain(children.iter().copied()).collect();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&tree),
            true,
            ProcessRefreshKind::nothing().with_memory().with_cpu().with_disk_usage(),
        );
        sys.refresh_memory();
        let own = sys.process(pid).ok_or_else(|| "own process not found".to_string())?;
        let (process_rss, process_vms) = (own.memory(), own.virtual_memory());
        let (process_cpu_ms, io) = (own.accumulated_cpu_time(), own.disk_usage());

        let (mut child_rss, mut child_vms, mut child_count) = (0u64, 0u64, 0u64);
        for child in children.iter().filter_map(|child_pid| sys.process(*child_pid)) {
            child_rss += child.memory();
            child_vms += child.virtual_memory();
            child_count += 1;
        }

        let total = sys.total_memory();
        let available = sys.available_memory();
        let used_percent = if total == 0 { 0.0 } else { (total - available.min(total)) as f64 / total as f64 * 100.0 };
        let mut snap = Fields::new();
        snap.insert("available".into(), json!(true));
        snap.insert("process_rss_bytes".into(), json!(process_rss));
        snap.insert("process_vms_bytes".into(), json!(process_vms));
        snap.insert("child_rss_bytes".into(), json!(child_rss));
        snap.insert("child_vms_bytes".into(), json!(child_vms));
        snap.insert("child_count".into(), json!(child_count));
        snap.insert("total_rss_bytes".into(), json!(process_rss + child_rss));
        snap.insert("total_vms_bytes".into(), json!(process_vms + child_vms));
        snap.insert("system_available_bytes".into(), json!(available));
        snap.insert("system_used_percent".into(), json!(used_percent));
        // User + kernel CPU over the process lifetime; a CPU-bound serial step gains ~1 s per second.
        snap.insert("process_cpu_seconds".into(), json!(process_cpu_ms as f64 / 1000.0));
        snap.insert("process_io_read_bytes".into(), json!(io.total_read_bytes));
        snap.insert("process_io_written_bytes".into(), json!(io.total_written_bytes));
        Ok(snap)
    })
}

struct State {
    samples: Vec<Fields>,
    stage_stack: Vec<Fields>,
    started: bool,
    stop: bool,
    thread: Option<JoinHandle<()>>,
}

pub struct MemoryReport {
    pub sample_interval_seconds: f64,
    started_at: f64,
    clock: Clock,
    provider: Option<SnapshotProvider>,
    state: Mutex<State>,
    wake: Condvar,
}

impl std::fmt::Debug for MemoryReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryReport").field("sample_interval_seconds", &self.sample_interval_seconds).finish_non_exhaustive()
    }
}

fn default_clock() -> Clock {
    let origin = Instant::now();
    Arc::new(move || origin.elapsed().as_secs_f64())
}

impl MemoryReport {
    pub fn new(sample_interval_seconds: f64) -> Arc<Self> {
        Self::with(sample_interval_seconds, Some(sysinfo_snapshot_provider()), default_clock())
    }

    pub fn with(sample_interval_seconds: f64, provider: Option<SnapshotProvider>, clock: Clock) -> Arc<Self> {
        Arc::new(Self {
            sample_interval_seconds: sample_interval_seconds.max(0.1),
            started_at: clock(),
            clock,
            provider,
            state: Mutex::new(State { samples: Vec::new(), stage_stack: Vec::new(), started: false, stop: false, thread: None }),
            wake: Condvar::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start(self: &Arc<Self>) {
        {
            let mut state = self.lock();
            if state.started {
                return;
            }
            state.started = true;
            state.stop = false;
        }
        self.record_event("memory_report_start", Fields::new());
        if self.provider.is_none() {
            log::warn!(target: "conversion.memory", "memory sampling unavailable");
            return;
        }
        let this = Arc::clone(self);
        let handle = std::thread::Builder::new()
            .name("conversion-memory-report".into())
            .spawn(move || this.sample_periodically())
            .expect("spawn memory report thread");
        self.lock().thread = Some(handle);
    }

    pub fn stop(&self) {
        let thread = {
            let mut state = self.lock();
            if !state.started {
                return;
            }
            state.stop = true;
            state.thread.take()
        };
        self.wake.notify_all();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
        self.record_event("memory_report_stop", Fields::new());
        self.lock().started = false;
    }

    fn sample_periodically(&self) {
        let interval = Duration::from_secs_f64(self.sample_interval_seconds);
        let mut state = self.lock();
        loop {
            let (guard, timeout) = self.wake.wait_timeout_while(state, interval, |s| !s.stop).unwrap_or_else(|e| e.into_inner());
            state = guard;
            if state.stop || !timeout.timed_out() {
                return;
            }
            drop(state);
            self.record("sample", None, Fields::new());
            state = self.lock();
        }
    }

    pub fn record_sample(&self) {
        self.record("sample", None, Fields::new());
    }

    pub fn record_event(&self, event: &str, fields: Fields) {
        self.record("event", Some(event), fields);
    }

    pub fn record_timing_event(&self, name: &str, event_fields: &Value) {
        let mut fields = event_fields.as_object().cloned().unwrap_or_default();
        fields.remove("name");
        fields.insert("timing_name".into(), json!(name));
        self.record_event(&format!("timing:{name}"), fields);
    }

    pub fn timing_sink(self: &Arc<Self>) -> impl FnMut(&str, &Value) + Send + 'static {
        let this = Arc::clone(self);
        move |name, event| this.record_timing_event(name, event)
    }

    /// Instant RSS snapshot under a label, so peak RSS can be correlated with pipeline boundaries.
    pub fn mark(&self, label: &str) {
        let snap = self.snapshot();
        let rss = snap.get("rss_bytes").or_else(|| snap.get("process_rss_bytes")).cloned().unwrap_or(json!(0));
        let mut sample = Fields::new();
        sample.insert("kind".into(), json!("mark"));
        sample.insert("label".into(), json!(label));
        sample.insert("elapsed_seconds".into(), json!(self.elapsed()));
        sample.insert("rss_bytes".into(), rss.clone());
        sample.extend(snap);
        add_gb_fields(&mut sample);
        self.lock().samples.push(sample);
        log::info!(target: "conversion.memory", "memory mark={label} rss_bytes={rss}");
    }

    pub fn peak_rss_gb(&self) -> f64 {
        self.summary(None)
            .get("peak")
            .and_then(|p| p.get("total_rss_gb"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    }

    pub fn scoped_stage<T>(&self, stage: &str, fields: Fields, body: impl FnOnce() -> T) -> T {
        let mut entry = Fields::new();
        entry.insert("name".into(), json!(stage));
        entry.extend(fields.clone());
        self.lock().stage_stack.push(entry);
        let mut event_fields = Fields::new();
        event_fields.insert("stage_name".into(), json!(stage));
        event_fields.extend(fields);
        self.record_event("stage_start", event_fields.clone());
        let _end = StageEnd { report: self, fields: event_fields };
        body()
    }

    pub fn to_dict(&self, total_elapsed_seconds: Option<f64>) -> Value {
        let samples = self.samples();
        let marks: Vec<Value> = samples
            .iter()
            .filter(|s| s.get("kind") == Some(&json!("mark")))
            .map(|s| Value::Object(s.clone()))
            .collect();
        let mut payload = Fields::new();
        payload.insert("sample_interval_seconds".into(), json!(self.sample_interval_seconds));
        payload.insert("summary".into(), Value::Object(self.summary(total_elapsed_seconds)));
        payload.insert("samples".into(), Value::Array(samples.into_iter().map(Value::Object).collect()));
        payload.insert("events".into(), Value::Array(marks));
        if let Some(total) = total_elapsed_seconds {
            payload.insert("total_elapsed_seconds".into(), json!(round6(total)));
        }
        payload.insert("available".into(), json!(self.provider.is_some()));
        if self.provider.is_none() {
            payload.insert("unavailable_reason".into(), json!(UNAVAILABLE));
        }
        Value::Object(payload)
    }

    /// Indented JSON with sorted keys, creating parent directories.
    pub fn write_json(&self, path: &Path, total_elapsed_seconds: Option<f64>) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        let text = dumps_indent2_sorted(&self.to_dict(total_elapsed_seconds)) + "\n";
        std::fs::write(path, text_mode(&text))
    }

    pub fn write_markdown(&self, path: &Path, total_elapsed_seconds: Option<f64>) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        let summary = self.summary(total_elapsed_seconds);
        let num = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let text = |v: &Value, key: &str| match v.get(key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        let mut lines = vec![
            "# Conversion Memory Report".to_string(),
            String::new(),
            "RSS values are process working-set memory, including child processes.".to_string(),
            String::new(),
            "## Summary".to_string(),
            String::new(),
            format!("- sample interval: {:.3}s", self.sample_interval_seconds),
            format!("- samples: {}", summary["sample_count"]),
        ];
        if let Some(total) = total_elapsed_seconds {
            lines.push(format!("- elapsed: {total:.3}s"));
        }
        if summary.get("available") == Some(&json!(false)) {
            lines.push("- status: memory sampling unavailable".to_string());
        }
        let summary_value = Value::Object(summary.clone());
        if let Some(peak) = summary.get("peak") {
            lines.push(format!("- peak total RSS: {:.3} GB", num(peak, "total_rss_gb")));
            lines.push(format!("- peak elapsed: {:.3}s", num(peak, "elapsed_seconds")));
            lines.push(format!("- peak stage: `{}`", text(peak, "stage")));
            lines.push(format!("- peak event: `{}`", text(peak, "event")));
        }
        if let Some(rows) = summary_value.get("stage_peaks").and_then(Value::as_array).filter(|r| !r.is_empty()) {
            lines.extend([
                String::new(),
                "## Stage Peaks".into(),
                String::new(),
                "| Stage | Peak RSS GB | Elapsed | Event |".into(),
                "| --- | ---: | ---: | --- |".into(),
            ]);
            for row in rows {
                lines.push(format!(
                    "| {} | {:.3} | {:.3}s | {} |",
                    md_cell(&text(row, "stage")),
                    num(row, "total_rss_gb"),
                    num(row, "elapsed_seconds"),
                    md_cell(&text(row, "event"))
                ));
            }
        }
        let events: Vec<Fields> = self.samples().into_iter().filter(|s| s.get("kind") == Some(&json!("event"))).collect();
        if !events.is_empty() {
            lines.extend([
                String::new(),
                "## Event Samples".into(),
                String::new(),
                "| Elapsed | Event | Stage | Total RSS GB | Process RSS GB | Child RSS GB |".into(),
                "| ---: | --- | --- | ---: | ---: | ---: |".into(),
            ]);
            for sample in events {
                let sample = Value::Object(sample);
                lines.push(format!(
                    "| {:.3}s | {} | {} | {:.3} | {:.3} | {:.3} |",
                    num(&sample, "elapsed_seconds"),
                    md_cell(&text(&sample, "event")),
                    md_cell(&text(&sample, "stage")),
                    num(&sample, "total_rss_gb"),
                    num(&sample, "process_rss_gb"),
                    num(&sample, "child_rss_gb")
                ));
            }
        }
        std::fs::write(path, text_mode(&(lines.join("\n") + "\n")))
    }

    pub fn samples(&self) -> Vec<Fields> {
        self.lock().samples.clone()
    }

    pub fn summary(&self, total_elapsed_seconds: Option<f64>) -> Fields {
        let samples = self.samples();
        let kind_count = |kind: &str| samples.iter().filter(|s| s.get("kind") == Some(&json!(kind))).count();
        let mut summary = Fields::new();
        summary.insert("available".into(), json!(self.provider.is_some()));
        summary.insert("sample_count".into(), json!(samples.len()));
        summary.insert("event_count".into(), json!(kind_count("event")));
        summary.insert("periodic_count".into(), json!(kind_count("sample")));
        if let Some(total) = total_elapsed_seconds {
            summary.insert("total_elapsed_seconds".into(), json!(round6(total)));
        }
        let total_rss = |s: &Fields| s.get("total_rss_bytes").and_then(Value::as_i64);
        let rss_samples: Vec<&Fields> = samples.iter().filter(|s| total_rss(s).is_some()).collect();
        // Python's max() keeps the first of equal maxima.
        let mut peak: Option<&Fields> = None;
        for sample in &rss_samples {
            if peak.is_none_or(|p| total_rss(sample) > total_rss(p)) {
                peak = Some(sample);
            }
        }
        let Some(peak) = peak else { return summary };
        summary.insert("peak".into(), peak_payload(peak));
        summary.insert("peak_rss_bytes".into(), json!(total_rss(peak)));

        let mut stage_peaks: Vec<(String, &Fields)> = Vec::new();
        for sample in &rss_samples {
            let stage = match sample.get("stage") {
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => "(none)".to_string(),
            };
            match stage_peaks.iter_mut().find(|(name, _)| *name == stage) {
                Some(entry) => {
                    if total_rss(sample) > total_rss(entry.1) {
                        entry.1 = sample;
                    }
                }
                None => stage_peaks.push((stage, sample)),
            }
        }
        stage_peaks.sort_by_key(|(_, s)| std::cmp::Reverse(total_rss(s)));
        summary.insert("stage_peaks".into(), Value::Array(stage_peaks.into_iter().map(|(_, s)| peak_payload(s)).collect()));
        summary
    }

    fn elapsed(&self) -> f64 {
        round6((self.clock)() - self.started_at)
    }

    fn snapshot(&self) -> Fields {
        let unavailable = |reason: &str| {
            let mut f = Fields::new();
            f.insert("available".into(), json!(false));
            f.insert("unavailable_reason".into(), json!(reason));
            f
        };
        match &self.provider {
            None => unavailable(UNAVAILABLE),
            Some(provider) => match provider() {
                Ok(snap) => snap,
                Err(err) => {
                    log::warn!(target: "conversion.memory", "memory sampling failed: {err}");
                    unavailable(&err)
                }
            },
        }
    }

    fn record(&self, kind: &str, event: Option<&str>, fields: Fields) {
        let stage = self.lock().stage_stack.last().cloned();
        let snapshot = self.snapshot();
        let mut sample = Fields::new();
        sample.insert("kind".into(), json!(kind));
        sample.insert("elapsed_seconds".into(), json!(self.elapsed()));
        if let Some(event) = event {
            sample.insert("event".into(), json!(event));
        }
        if let Some(stage) = stage {
            for (key, value) in stage {
                if key == "name" {
                    sample.insert("stage".into(), value);
                } else {
                    sample.insert(format!("stage_{key}"), value);
                }
            }
        }
        sample.extend(fields);
        sample.extend(snapshot);
        add_gb_fields(&mut sample);
        self.lock().samples.push(sample.clone());
        if kind == "event" {
            log_event_sample(&sample);
        }
    }
}

struct StageEnd<'a> {
    report: &'a MemoryReport,
    fields: Fields,
}

impl Drop for StageEnd<'_> {
    fn drop(&mut self) {
        self.report.record_event("stage_end", std::mem::take(&mut self.fields));
        self.report.lock().stage_stack.pop();
    }
}

fn log_event_sample(sample: &Fields) {
    let Some(total) = sample.get("total_rss_gb").and_then(Value::as_f64) else { return };
    let f = |key: &str| sample.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let s = |key: &str| sample.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    log::info!(
        target: "conversion.memory",
        "memory event={} stage={} total_rss={:.3}GB process_rss={:.3}GB child_rss={:.3}GB children={}",
        s("event"),
        s("stage"),
        total,
        f("process_rss_gb"),
        f("child_rss_gb"),
        sample.get("child_count").cloned().unwrap_or(json!(0))
    );
}

fn add_gb_fields(sample: &mut Fields) {
    for key in [
        "process_rss_bytes",
        "process_vms_bytes",
        "child_rss_bytes",
        "child_vms_bytes",
        "total_rss_bytes",
        "total_vms_bytes",
        "system_available_bytes",
    ] {
        if let Some(bytes) = sample.get(key).and_then(Value::as_f64) {
            sample.insert(format!("{}_gb", key.trim_end_matches("_bytes")), json!(gb(bytes)));
        }
    }
}

fn peak_payload(sample: &Fields) -> Value {
    let get = |key: &str, default: Value| sample.get(key).cloned().unwrap_or(default);
    json!({
        "stage": get("stage", json!("")),
        "event": get("event", json!("")),
        "elapsed_seconds": get("elapsed_seconds", json!(0.0)),
        "total_rss_bytes": get("total_rss_bytes", json!(0)),
        "total_rss_gb": get("total_rss_gb", json!(0.0)),
        "process_rss_gb": get("process_rss_gb", json!(0.0)),
        "child_rss_gb": get("child_rss_gb", json!(0.0)),
    })
}

/// This process's `PeakWorkingSetSize` (a process-wide figure, like the OS `PeakWorkingSet64`).
#[cfg(windows)]
pub fn os_peak_working_set() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    counters.cb = cb;
    // SAFETY: the pseudo handle needs no closing; `counters` is a valid out-pointer of `cb` bytes.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb) };
    if ok == 0 { 0 } else { counters.PeakWorkingSetSize as u64 }
}

#[cfg(not(windows))]
pub fn os_peak_working_set() -> u64 {
    0
}

pub const PEAK_SAMPLE_PERIOD: Duration = Duration::from_secs(1);
/// `peak_memory.json` and the TSV reach disk every this many samples, and on stop.
const PEAK_WRITE_EVERY: u64 = 5;

/// The sampler must keep its 1 s cadence while every core runs conversion work; at normal priority
/// it starved for up to 68 s and missed peaks.
#[cfg(windows)]
fn raise_sampler_thread_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    // SAFETY: the pseudo handle names the calling thread and needs no closing.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

#[cfg(not(windows))]
fn raise_sampler_thread_priority() {}

/// Per-stage peaks in `peak_memory.json`; a sample counts for every stage active at that moment.
#[derive(Default)]
struct StagePeak {
    peak_process: u64,
    peak_total: u64,
    peak_at: f64,
    first: f64,
    last: f64,
    samples: u64,
}

/// Rewrites `peak_memory.json` every [`PEAK_WRITE_EVERY`] samples until dropped or stopped, with per-stage peaks
/// (stage labels from `regen_taps::assets::active_stages`). Every sample is also appended to `memory_samples.tsv`
/// beside it (`seconds, process_rss, total_rss, stages`).
pub struct PeakMemorySampler {
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<Value>>,
}

impl PeakMemorySampler {
    pub fn start(path: std::path::PathBuf) -> Self {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let signal = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            raise_sampler_thread_priority();
            let snapshot = sysinfo_snapshot_provider();
            let started = Instant::now();
            let (mut peak_process, mut peak_total, mut peak_at, mut samples) = (0u64, 0u64, 0.0f64, 0u64);
            let mut stages: std::collections::BTreeMap<String, StagePeak> = std::collections::BTreeMap::new();
            let mut peak_stages: Vec<String> = Vec::new();
            let mut timeline = std::fs::File::create(path.with_file_name("memory_samples.tsv")).ok().map(std::io::BufWriter::new);
            let mut ticks = 0u64;
            loop {
                // Read before sampling so the stop request still gets one last sample.
                let stopping = *signal.0.lock().unwrap_or_else(|e| e.into_inner());
                if let Ok(snap) = snapshot() {
                    let process = snap.get("process_rss_bytes").and_then(Value::as_u64).unwrap_or(0);
                    let total = snap.get("total_rss_bytes").and_then(Value::as_u64).unwrap_or(0);
                    let now = started.elapsed().as_secs_f64();
                    let active = regen_taps::assets::active_stages();
                    peak_process = peak_process.max(process);
                    if total > peak_total {
                        (peak_total, peak_at) = (total, now);
                        peak_stages.clone_from(&active);
                    }
                    samples += 1;
                    let labels = if active.is_empty() { vec!["(none)".to_string()] } else { active.clone() };
                    for label in labels {
                        let stage = stages.entry(label).or_insert_with(|| StagePeak { first: now, ..StagePeak::default() });
                        stage.peak_process = stage.peak_process.max(process);
                        if total > stage.peak_total {
                            (stage.peak_total, stage.peak_at) = (total, now);
                        }
                        stage.last = now;
                        stage.samples += 1;
                    }
                    if let Some(file) = timeline.as_mut() {
                        use std::io::Write as _;
                        let number = |key: &str| snap.get(key).cloned().unwrap_or(json!(0));
                        let _ = writeln!(
                            file,
                            "{now:.1}\t{process}\t{total}\t{}\t{}\t{}\t{}",
                            active.join("|"),
                            number("process_cpu_seconds"),
                            number("process_io_read_bytes"),
                            number("process_io_written_bytes"),
                        );
                    }
                }
                ticks += 1;
                if !stopping && ticks % PEAK_WRITE_EVERY != 1 {
                    let guard = signal.0.lock().unwrap_or_else(|e| e.into_inner());
                    drop(signal.1.wait_timeout_while(guard, PEAK_SAMPLE_PERIOD, |stop| !*stop));
                    continue;
                }
                if let Some(file) = timeline.as_mut() {
                    use std::io::Write as _;
                    let _ = file.flush();
                }
                let os_peak = os_peak_working_set();
                let report = json!({
                    "sample_period_seconds": PEAK_SAMPLE_PERIOD.as_secs(),
                    "samples": samples,
                    "elapsed_seconds": started.elapsed().as_secs_f64(),
                    "peak_working_set_bytes": os_peak,
                    "peak_working_set_gb": os_peak as f64 / BYTES_PER_GB,
                    "under_24_gb": os_peak < 24 * (1u64 << 30),
                    "peak_sampled_process_working_set_bytes": peak_process,
                    // sysinfo: this process plus its children (Papyrus compiler, CK, lodgen helpers).
                    "peak_sampled_total_working_set_bytes": peak_total,
                    "peak_sampled_total_at_seconds": peak_at,
                    "peak_sampled_total_stages": peak_stages,
                    "stages": stages.iter().map(|(label, s)| (label.clone(), json!({
                        "peak_process_bytes": s.peak_process,
                        "peak_total_bytes": s.peak_total,
                        "peak_total_gb": s.peak_total as f64 / BYTES_PER_GB,
                        "peak_total_at_seconds": s.peak_at,
                        "first_seconds": s.first,
                        "last_seconds": s.last,
                        "samples": s.samples,
                    }))).collect::<Map<String, Value>>(),
                });
                // A failed write must never abort the run; the next tick retries.
                let _ = std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap_or_default());
                if stopping {
                    return report;
                }
                let guard = signal.0.lock().unwrap_or_else(|e| e.into_inner());
                drop(signal.1.wait_timeout_while(guard, PEAK_SAMPLE_PERIOD, |stop| !*stop));
            }
        });
        Self { stop, thread: Some(thread) }
    }

    pub fn stop(mut self) -> Value {
        self.finish()
    }

    fn finish(&mut self) -> Value {
        *self.stop.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.stop.1.notify_all();
        self.thread.take().and_then(|t| t.join().ok()).unwrap_or(Value::Null)
    }
}

impl Drop for PeakMemorySampler {
    fn drop(&mut self) {
        self.finish();
    }
}

fn md_cell(value: &str) -> String {
    value.replace('|', "\\|")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn scripted(values: Vec<u64>) -> SnapshotProvider {
        let queue = Mutex::new(values.into_iter());
        Arc::new(move || {
            let rss = queue.lock().unwrap().next().expect("snapshot script exhausted");
            let mut f = Fields::new();
            f.insert("available".into(), json!(true));
            for key in ["process_rss_bytes", "process_vms_bytes", "total_rss_bytes", "total_vms_bytes"] {
                f.insert(key.into(), json!(rss));
            }
            for key in ["child_rss_bytes", "child_vms_bytes", "child_count"] {
                f.insert(key.into(), json!(0));
            }
            Ok(f)
        })
    }

    #[test]
    fn peak_sampler_records_active_stages_and_timeline() {
        let dir = tempfile::tempdir().unwrap();
        let stage = regen_taps::assets::stage("asset", "sampler_test", dir.path(), || Value::Null);
        let report = PeakMemorySampler::start(dir.path().join("peak_memory.json")).stop();
        drop(stage);
        assert!(report["stages"]["asset:sampler_test"]["peak_total_bytes"].as_u64().unwrap() > 0);
        let timeline = source_vfs::read_to_string(dir.path().join("memory_samples.tsv")).unwrap();
        assert!(timeline.lines().any(|line| line.contains("asset:sampler_test")));
    }

    #[test]
    fn writes_peak_stage_summary() {
        let ticks = Arc::new(AtomicU64::new(0));
        let clock_ticks = Arc::clone(&ticks);
        let clock: Clock = Arc::new(move || clock_ticks.load(Ordering::SeqCst) as f64);
        let report = MemoryReport::with(2.0, Some(scripted(vec![GIB, 3 * GIB, 2 * GIB, 2 * GIB])), clock);

        report.record_event("before", Fields::new());
        let mut fields = Fields::new();
        fields.insert("phase".into(), json!(2));
        report.scoped_stage("phase:Translate Records (Rust)", fields, || {
            ticks.store(1, Ordering::SeqCst);
            report.record_event("during", Fields::new());
        });

        let dir = tempfile::tempdir().unwrap();
        let (json_path, md_path) = (dir.path().join("conversion_memory.json"), dir.path().join("conversion_memory.md"));
        report.write_json(&json_path, Some(2.0)).unwrap();
        report.write_markdown(&md_path, Some(2.0)).unwrap();

        let payload: Value = serde_json::from_str(&source_vfs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(payload["summary"]["peak"]["total_rss_gb"], json!(3.0));
        assert_eq!(payload["summary"]["peak"]["stage"], json!("phase:Translate Records (Rust)"));
        assert!(source_vfs::read_to_string(&md_path).unwrap().contains("phase:Translate Records (Rust)"));
    }

    #[cfg(windows)]
    #[test]
    fn sysinfo_provider_refreshes_cpu_and_io_counters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workload");
        let snapshot = sysinfo_snapshot_provider();
        let before = snapshot().unwrap();
        let data = vec![42; 64 * 1024];
        std::fs::write(&path, &data).unwrap();
        assert_eq!(source_vfs::read(&path).unwrap(), data);

        let cpu_before = before["process_cpu_seconds"].as_f64().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let after = loop {
            for count in 0..1_000_000u64 {
                std::hint::black_box(count.wrapping_mul(count));
            }
            let sample = snapshot().unwrap();
            if sample["process_cpu_seconds"].as_f64().unwrap() > cpu_before || Instant::now() >= deadline {
                break sample;
            }
        };
        let cpu_delta = after["process_cpu_seconds"].as_f64().unwrap() - cpu_before;
        assert!(cpu_delta > 0.0, "CPU time failed to advance: {cpu_delta} s");
        for key in ["process_io_read_bytes", "process_io_written_bytes"] {
            let delta = after[key].as_u64().unwrap().saturating_sub(before[key].as_u64().unwrap());
            assert!(delta >= data.len() as u64, "{key} only advanced by {delta} bytes");
            eprintln!("{key} advanced by {delta} bytes");
        }
        eprintln!("process_cpu_seconds advanced by {cpu_delta:.3} s");
    }

    #[test]
    fn start_stop_samples_periodically() {
        let report = MemoryReport::with(0.1, Some(sysinfo_snapshot_provider()), default_clock());
        report.start();
        // Poll instead of a fixed sleep: under parallel test load the sampler thread can start late.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while report.summary(None)["periodic_count"].as_u64().unwrap() == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        report.stop();
        assert!(report.summary(None)["periodic_count"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn peak_sampler_writes_the_runbook_file_and_samples_on_stop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peak_memory.json");
        let report = PeakMemorySampler::start(path.clone()).stop();
        let written: Value = serde_json::from_slice(&source_vfs::read(&path).unwrap()).unwrap();
        assert_eq!(written, report);
        assert!(report["samples"].as_u64().unwrap() >= 1);
        assert_eq!(report["sample_period_seconds"], 1);
        assert!(report["peak_sampled_process_working_set_bytes"].as_u64().unwrap() > 0);
        if cfg!(windows) {
            assert!(report["peak_working_set_bytes"].as_u64().unwrap() > 0);
            assert_eq!(report["under_24_gb"], true);
        }
    }
}
