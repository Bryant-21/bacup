#![allow(dead_code)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::model::models::PluginPortRequest;
use bacup_driver::regen::existing_post::{DeployPostArgs, ExistingLodgen, ExistingPostStage};
use bacup_driver::regen::{RegenBackend, RegenError, RegenPaths, SharedTiming};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::unified::pack::PackProgressEvent;
use bacup_driver::unified::{PackOptions, Runner, UnifiedCtx, UnifiedOptions, UnifiedRunResult};
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use conversion_native::api::sinks::SinkConfig;
use lodgen_native::audit::{AuditSummary, TileAudit};
use lodgen_native::progress::{LodGenStats, LodJobs, LodPaths, Progress};
use lodgen_native::settings::LodSettings;
use serde_json::{Value, json};

/// Records every sink call as an NDJSON-shaped value.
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

impl RunnerSink for RecordingSink {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn emit_log(&self, _level: LogLevel, message: &str) {
        self.push(json!({"type": "log", "message": message}));
    }

    fn emit_status(&self, message: &str) {
        self.push(json!({"type": "status", "message": message}));
    }

    fn emit_phase_start(&self, _progress: &PhaseProgress) {
        self.push(json!({"type": "phase_start"}));
    }

    fn emit_item_progress(&self, _progress: &PhaseProgress) {
        self.push(json!({"type": "item_progress"}));
    }

    fn emit_phase_complete(&self, _progress: &PhaseProgress) {
        self.push(json!({"type": "phase_complete"}));
    }

    fn emit_complete(&self, mod_path: &str, _summary: &FinalReport) {
        self.push(json!({"type": "complete", "mod_path": mod_path}));
    }
}

/// Logs each backend call by name and returns `Err` unless a test scripts the result.
#[derive(Default)]
pub struct FakeRegenBackend {
    calls: Mutex<Vec<String>>,
}

impl FakeRegenBackend {
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn record<T>(&self, name: &str) -> Result<T, RegenError> {
        self.calls.lock().unwrap().push(name.to_owned());
        Err(RegenError::Invalid(format!("unscripted fake call: {name}")))
    }
}

impl RegenBackend for FakeRegenBackend {
    fn run_unified(&self, _: &mut PluginPortRequest, _: &Runner, _: UnifiedOptions) -> Result<UnifiedRunResult, RegenError> {
        self.record("run_unified")
    }
    fn merge_sources(&self, _: &conversion_native::merge_sources::MergeOptions) -> Result<conversion_native::merge_sources::MergeReport, RegenError> {
        self.record("merge_sources")
    }
    fn preflight_legacy_packs(&self, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        self.record("preflight_legacy_packs")
    }
    fn generate_lod(
        &self,
        _: &str,
        _: &LodSettings,
        _: Option<&Path>,
        _: Option<&Path>,
        _: Option<&dyn lodgen_native::LodWorldSource>,
        _: &LodPaths,
        _: &LodJobs,
        _: &mut dyn Progress,
    ) -> Result<LodGenStats, RegenError> {
        self.record("generate_lod")
    }
    fn count_fo76_bto_tiles(&self, _: &Path, _: &str) -> Result<usize, RegenError> {
        self.record("count_fo76_bto_tiles")
    }
    fn audit_object_lod_tiles(&self, _: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError> {
        self.record("audit_object_lod_tiles")
    }
    fn discover_worldspaces(&self, _: &Path, _: &str) -> Result<Vec<String>, RegenError> {
        self.record("discover_worldspaces")
    }
    fn extract_archive(&self, _: &Path, _: &Path, _: usize) -> Result<usize, RegenError> {
        self.record("extract_archive")
    }
    fn list_archive(&self, _: &Path) -> Result<Vec<String>, RegenError> {
        self.record("list_archive")
    }
    fn extract_one(&self, _: &Path, _: &str, _: &Path) -> Result<PathBuf, RegenError> {
        self.record("extract_one")
    }
    fn save_target(&self, _: &conversion_native::run::OwnedRun, _: &Path) -> Result<(), RegenError> {
        self.record("save_target")
    }
    fn write_always_loose(&self, _: &Path) -> Result<usize, RegenError> {
        self.record("write_always_loose")
    }
    fn open_session(&self, _: &mut PluginPortRequest, _: &str, _: &Path, _: &Runner) -> Result<(), RegenError> {
        self.record("open_session")
    }
    fn post_phase(&self, _: ExistingPostStage, _: &mut PluginPortRequest, _: &Path, _: &Runner, _: bool) -> Result<(), RegenError> {
        self.record("post_phase")
    }
    fn repair_term_markers(&self, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        self.record("repair_term_markers")
    }
    fn close_session(&self, _: &PluginPortRequest) {
        self.calls.lock().unwrap().push("close_session".to_owned());
    }
    fn run_existing_lodgen(&self, _: &ExistingLodgen<'_>, _: &Runner) -> Result<(), RegenError> {
        self.record("run_existing_lodgen")
    }
    fn create_sink(&self, _: SinkConfig) -> Result<u64, RegenError> {
        self.record("create_sink")
    }
    fn finalize_sinks(
        &self,
        _: u64,
        _: &Path,
        _: &str,
        _: &UnifiedOptions,
        _: &PackOptions,
        _: &mut dyn FnMut(&PackProgressEvent) -> bool,
    ) -> Result<(), RegenError> {
        self.record("finalize_sinks")
    }
    fn drop_sink(&self, _: u64) -> bool {
        self.calls.lock().unwrap().push("drop_sink".to_owned());
        true
    }
    fn check_run_invariants(&self, _: &Path, _: bool, _: &[String], _: usize, _: bool) -> Result<(Vec<String>, Vec<String>), RegenError> {
        self.record("check_run_invariants")
    }
    fn deploy_post_steps(&self, _: &RegenPaths, _: &[String], _: &SharedTiming, _: &DeployPostArgs) -> Result<(), RegenError> {
        self.record("deploy_post_steps")
    }
    fn write_conversion_reports(&self, _: &SharedTiming, _: Option<&MemoryReport>, _: &Path, _: f64) -> Result<(), RegenError> {
        self.record("write_conversion_reports")
    }
    fn convert_scripts(&self, _: &mut UnifiedCtx, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        self.record("convert_scripts")
    }
    fn finalize_pipboy_map(&self, _: &PluginPortRequest, _: &UnifiedCtx, _: &Runner) -> Result<(), RegenError> {
        self.record("finalize_pipboy_map")
    }
}

/// `MK_PARITY_DIR`: where the goldens live (`<parity>/b8`). Unset means golden tests skip.
pub fn parity_dir() -> Option<PathBuf> {
    std::env::var_os("MK_PARITY_DIR").map(PathBuf::from)
}

/// Maps a golden's pair id to the current one: the combined FNV+FO3 pair becomes `fnv:fo4` (FO3 is `fo3:fo4`).
pub fn baseline_pair(text: &str) -> &str {
    if text == concat!("fnvfo3", ":fo4") { "fnv:fo4" } else { text }
}

/// Compares `actual` with the golden at `<MK_PARITY_DIR>/<relative>`. Returns false (skip) when
/// the env var or the file is absent; panics on a mismatch.
pub fn assert_golden_text(relative: &str, actual: &str) -> bool {
    let Some(path) = parity_dir().map(|dir| dir.join(relative)) else {
        return false;
    };
    if !path.is_file() {
        return false;
    }
    let expected = std::fs::read_to_string(&path).expect("read golden");
    assert_eq!(expected, actual, "golden mismatch: {}", path.display());
    true
}

/// Sorted `relative-path TAB size TAB blake3` lines for every file under `root`.
pub fn tree_tsv(root: &Path) -> String {
    let mut rows: Vec<String> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let bytes = std::fs::read(entry.path()).expect("read tree file");
            let rel = entry.path().strip_prefix(root).expect("under root").to_string_lossy().replace('\\', "/");
            format!("{rel}\t{}\t{}", bytes.len(), blake3::hash(&bytes).to_hex())
        })
        .collect();
    rows.sort();
    rows.join("\n")
}

pub fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let mut file = std::fs::File::create(&path).expect("create");
    file.write_all(bytes).expect("write");
    path
}

/// The six official FO4 DLC plugins and main archives every FO4-target conversion requires.
#[allow(dead_code)]
pub fn install_fo4_dlc(data: &Path) {
    for dlc in ["DLCRobot", "DLCworkshop01", "DLCCoast", "DLCworkshop02", "DLCworkshop03", "DLCNukaWorld"] {
        write_file(data, &format!("{dlc}.esm"), b"TES4");
        write_file(data, &format!("{dlc} - Main.ba2"), b"BTDX");
    }
}

pub fn temp_root() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}
