//! A full regen through `RealDriver`, from a recorded GUI request. Never runs by default.
//!
//! Environment:
//! - `FULL_RUN_APP_ROOT`: the staged app root (`settings/`, `mods/`, `cache/`); default `AppPaths::discover()`.
//! - `FULL_RUN_INSTALL_PATH`: the mod folder to deploy into, in place of the request's own.
//! - `FULL_RUN_PROTECTED_MOD_FOLDER`: a mod folder name the run must never deploy into.
//! - `FULL_RUN_OUT_DIR`: where `events.ndjson`, `rust_log.ndjson` and `peak_memory.json` go (default `<app root>/full_run`).
//! - `FULL_RUN_USERPROFILE`: a stand-in home, so the runtime `Fallout4Custom.ini` edit lands there.
//! - `MK_PARITY_DIR`: holds `b8/cases/request_map/g1_gui_run.json` (required).

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use bacup_driver::api::{Driver, RunEvent, RunRequest};
use bacup_driver::real_driver::RealDriver;
use bacup_driver::system::memory_report::PeakMemorySampler;
use mk_core::paths::AppPaths;
use serde_json::{Value, json};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `log` records (deploy/report lines carry the logger name as their target) as ndjson.
struct NdjsonLog(Mutex<Option<BufWriter<File>>>);

impl log::Log for NdjsonLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = json!({"level": record.level().as_str(), "target": record.target(), "message": record.args().to_string()});
        if let Some(out) = self.0.lock().unwrap().as_mut() {
            let _ = writeln!(out, "{line}");
        }
    }
    fn flush(&self) {
        if let Some(out) = self.0.lock().unwrap().as_mut() {
            let _ = out.flush();
        }
    }
}

static RUST_LOG: NdjsonLog = NdjsonLog(Mutex::new(None));

#[test]
#[ignore = "full regen: hours of runtime and a staged app root"]
fn full_run_manual() {
    let app = env_path("FULL_RUN_APP_ROOT").map_or_else(AppPaths::discover, AppPaths::new);
    let out_dir = env_path("FULL_RUN_OUT_DIR").unwrap_or_else(|| app.app_root().join("full_run"));
    std::fs::create_dir_all(&out_dir).unwrap();
    if let Some(home) = env_path("FULL_RUN_USERPROFILE") {
        // SAFETY: set before any run thread starts; nothing else in this binary reads the environment.
        unsafe {
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("HOME", &home);
        }
    }

    let Some(parity) = env_path("MK_PARITY_DIR") else {
        eprintln!("skipped full_run_manual: MK_PARITY_DIR is not set");
        return;
    };
    let case: Value =
        serde_json::from_slice(&std::fs::read(parity.join("b8/cases/request_map/g1_gui_run.json")).unwrap()).unwrap();
    let mut request: RunRequest = serde_json::from_value(case["run_request"].clone()).unwrap();
    if let Some(install_path) = env_path("FULL_RUN_INSTALL_PATH") {
        request.install.path = Some(install_path);
    }
    let install = request.install.path.as_ref().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    if let Some(protected) = std::env::var("FULL_RUN_PROTECTED_MOD_FOLDER").ok().filter(|v| !v.is_empty()) {
        assert!(
            !install.trim_end_matches(['/', '\\']).ends_with(&protected.to_lowercase()),
            "the full run must not deploy into the protected folder {protected}; set FULL_RUN_INSTALL_PATH"
        );
    }

    *RUST_LOG.0.lock().unwrap() = Some(BufWriter::new(File::create(out_dir.join("rust_log.ndjson")).unwrap()));
    if log::set_logger(&RUST_LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }

    let sampler = PeakMemorySampler::start(out_dir.join("peak_memory.json"));

    let started = Instant::now();
    let handle = RealDriver::new(app).start_run(request).expect("run did not start");
    let mut events = BufWriter::new(File::create(out_dir.join("events.ndjson")).unwrap());
    let mut terminal = None;
    for event in handle.events.iter() {
        let line = json!({"t": started.elapsed().as_secs_f64(), "event": event});
        writeln!(events, "{line}").unwrap();
        if matches!(event, RunEvent::Error { .. } | RunEvent::PreflightFailed(_) | RunEvent::Complete { .. }) {
            terminal = Some(event);
        }
    }
    events.flush().unwrap();
    log::logger().flush();
    let peak = sampler.stop();
    eprintln!("full run finished in {:.0}s; peak memory {peak}", started.elapsed().as_secs_f64());

    match terminal {
        Some(RunEvent::Complete { summary, .. }) => {
            assert!(!summary.cancelled, "run was cancelled");
            eprintln!("failures: {:?}\nwarnings: {}", summary.failures, summary.warnings.len());
        }
        other => panic!("run did not complete: {other:?}"),
    }
}
