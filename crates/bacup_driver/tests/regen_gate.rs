//! Deploy goldens with the real `write_always_loose`, the GUI status/log cross-check, and the scan for leftover not-ported stubs.

mod regen_common;
#[path = "regen_deploy.rs"]
mod deploy;
#[path = "regen_driver.rs"]
mod driver;

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::api::{Driver, LodMode, PairId, PhaseProgress, RunEvent, RunMode};
use bacup_driver::model::models::{ConversionSummary, PluginPortRequest, RunResult};
use bacup_driver::real_driver::RealDriver;
use bacup_driver::real_driver::jobs::{JobBackend, JobSink};
use bacup_driver::regen::existing_post::{DeployPostArgs, ExistingLodgen, ExistingPostStage};
use bacup_driver::regen::{FullRegenArgs, RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult, ResumeArgs, SharedTiming, run_full_regen};
use bacup_driver::unified::pack::PackProgressEvent;
use bacup_driver::unified::{PackOptions, Runner, UnifiedCtx, UnifiedOptions, UnifiedRunResult};
use conversion_native::api::sinks::SinkConfig;
use conversion_native::merge_sources::{MergeOptions, MergeReport};
use lodgen_native::audit::{AuditSummary, TileAudit};
use lodgen_native::progress::{LodGenStats, LodJobs, LodPaths, Progress};
use lodgen_native::settings::LodSettings;
use serde_json::{Value, json};

use regen_common::parity_dir;

fn gui_parity_dir() -> Option<PathBuf> {
    let dir = parity_dir()?.join("regen/g1/full");
    dir.is_dir().then_some(dir)
}

#[test]
fn deploy_goldens_hold_with_the_real_always_loose_body() {
    let Some(parity) = parity_dir() else { return };
    let mut names: Vec<String> = fs::read_dir(parity.join("b8/cases/deploy"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(names.len() >= 40, "deploy cases missing: {}", names.len());
    let is_deploy_call = |name: &String| {
        let case: Value = serde_json::from_slice(&fs::read(parity.join("b8/cases/deploy").join(name).join("case.json")).unwrap()).unwrap();
        case.get("call").is_some()
    };
    let failed: Vec<&String> = names
        .iter()
        .filter(|name| is_deploy_call(name))
        .filter(|name| catch_unwind(AssertUnwindSafe(|| deploy::run_case_with(name, true))).is_err())
        .collect();
    assert!(failed.is_empty(), "deploy goldens differ with the real write_always_loose: {failed:?}");
}

/// Scripts the callees a fully-fake GUI-shaped `run_full_regen` reaches; everything else errors.
struct FakeUnified;

fn unscripted<T>(name: &str) -> Result<T, RegenError> {
    Err(RegenError::Invalid(format!("unscripted fake call: {name}")))
}

impl RegenBackend for FakeUnified {
    fn run_unified(&self, _: &mut PluginPortRequest, _: &Runner, _: UnifiedOptions) -> Result<UnifiedRunResult, RegenError> {
        Ok(UnifiedRunResult { summary: ConversionSummary::default(), run_result: RunResult::default(), planned_archives: Vec::new() })
    }
    fn merge_sources(&self, _: &MergeOptions) -> Result<MergeReport, RegenError> {
        unscripted("merge_sources")
    }
    fn preflight_legacy_packs(&self, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        unscripted("preflight_legacy_packs")
    }
    fn generate_lod(&self, _: &str, _: &LodSettings, _: Option<&Path>, _: Option<&Path>, _: Option<&dyn lodgen_native::LodWorldSource>, _: &LodPaths, _: &LodJobs, _: &mut dyn Progress) -> Result<LodGenStats, RegenError> {
        unscripted("generate_lod")
    }
    fn count_fo76_bto_tiles(&self, _: &Path, _: &str) -> Result<usize, RegenError> {
        Ok(1)
    }
    fn audit_object_lod_tiles(&self, _: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError> {
        unscripted("audit_object_lod_tiles")
    }
    fn discover_worldspaces(&self, _: &Path, _: &str) -> Result<Vec<String>, RegenError> {
        Ok(vec!["APPALACHIA".into()])
    }
    fn extract_archive(&self, _: &Path, _: &Path, _: usize) -> Result<usize, RegenError> {
        unscripted("extract_archive")
    }
    fn list_archive(&self, _: &Path) -> Result<Vec<String>, RegenError> {
        Ok(Vec::new())
    }
    fn extract_one(&self, _: &Path, _: &str, _: &Path) -> Result<PathBuf, RegenError> {
        unscripted("extract_one")
    }
    fn save_target(&self, _: &conversion_native::run::OwnedRun, _: &Path) -> Result<(), RegenError> {
        unscripted("save_target")
    }
    fn write_always_loose(&self, _: &Path) -> Result<usize, RegenError> {
        Ok(0)
    }
    fn open_session(&self, _: &mut PluginPortRequest, _: &str, _: &Path, _: &Runner) -> Result<(), RegenError> {
        unscripted("open_session")
    }
    fn post_phase(&self, _: ExistingPostStage, _: &mut PluginPortRequest, _: &Path, _: &Runner, _: bool) -> Result<(), RegenError> {
        unscripted("post_phase")
    }
    fn repair_term_markers(&self, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        unscripted("repair_term_markers")
    }
    fn close_session(&self, _: &PluginPortRequest) {}
    fn run_existing_lodgen(&self, _: &ExistingLodgen<'_>, _: &Runner) -> Result<(), RegenError> {
        unscripted("run_existing_lodgen")
    }
    fn create_sink(&self, _: SinkConfig) -> Result<u64, RegenError> {
        unscripted("create_sink")
    }
    fn finalize_sinks(&self, _: u64, _: &Path, _: &str, _: &UnifiedOptions, _: &PackOptions, _: &mut dyn FnMut(&PackProgressEvent) -> bool) -> Result<(), RegenError> {
        unscripted("finalize_sinks")
    }
    fn drop_sink(&self, _: u64) -> bool {
        true
    }
    fn check_run_invariants(&self, _: &Path, _: bool, _: &[String], _: usize, _: bool) -> Result<(Vec<String>, Vec<String>), RegenError> {
        unscripted("check_run_invariants")
    }
    fn deploy_post_steps(&self, _: &RegenPaths, _: &[String], _: &SharedTiming, _: &DeployPostArgs) -> Result<(), RegenError> {
        Ok(())
    }
    fn write_conversion_reports(&self, _: &SharedTiming, _: Option<&MemoryReport>, _: &Path, _: f64) -> Result<(), RegenError> {
        Ok(())
    }
    fn convert_scripts(&self, _: &mut UnifiedCtx, _: &PluginPortRequest, _: &Runner) -> Result<(), RegenError> {
        unscripted("convert_scripts")
    }
    fn finalize_pipboy_map(&self, _: &PluginPortRequest, _: &UnifiedCtx, _: &Runner) -> Result<(), RegenError> {
        unscripted("finalize_pipboy_map")
    }
}

/// Real `run_full_regen` behind `RealDriver`, the unified backend faked, the companion pack stubbed.
struct G1Jobs;

impl JobBackend for G1Jobs {
    fn full(&self, paths: &RegenPaths, options: RegenOptions, args: FullRegenArgs, runner: &Runner) -> Result<RegenResult, RegenError> {
        run_full_regen(paths, options, args, runner, &FakeUnified)
    }
    fn resume(&self, _: &RegenPaths, _: RegenOptions, _: ResumeArgs, _: &Runner) -> Result<RegenResult, RegenError> {
        unscripted("resume")
    }
    fn assets_only(&self, _: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: RegenOptions, _: &Runner, _: bool) -> Result<RegenResult, RegenError> {
        unscripted("assets_only")
    }
    fn scripts_only(&self, _: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: RegenOptions, _: bacup_driver::PapyrusCompiler, _: &Runner) -> Result<RegenResult, RegenError> {
        unscripted("scripts_only")
    }
    fn upgrade_materials(&self, _: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: usize, _: &Runner) -> Result<(), RegenError> {
        unscripted("upgrade_materials")
    }
    fn tales_features(&self, _: &RegenPaths, _: RegenOptions, _: &Runner) -> Result<RegenResult, RegenError> {
        unscripted("tales_features")
    }
    fn deploy_existing(&self, _: &RegenPaths, _: Vec<String>, _: &RegenOptions, _: &Runner) -> Result<RegenResult, RegenError> {
        unscripted("deploy_existing")
    }
    fn undeploy(&self, _: &RegenPaths, _: Vec<String>) -> Result<RegenResult, RegenError> {
        unscripted("undeploy")
    }
    fn scan_inputs(
        &self,
        _: &mk_core::paths::AppPaths,
        _: &bacup_driver::api::RunRequest,
        _: &bacup_driver::api::CancelToken,
    ) -> Result<(Vec<bacup_driver::api::MissingInput>, Vec<bacup_driver::api::MissingInput>), bacup_driver::api::DriverError> {
        Ok((Vec::new(), Vec::new()))
    }
    fn lod_settings(&self, _: &mk_core::paths::AppPaths, _: &bacup_driver::api::RunRequest, _: LodMode) -> Result<Value, bacup_driver::api::DriverError> {
        Ok(json!({"stub": true}))
    }
    fn pack_companion(&self, options: &mk_build::packer::PackOptions) -> Result<(), mk_build::BuildError> {
        let mod_dir = options.project_root.as_ref().unwrap().join("mods").join(&options.mod_name);
        fs::write(mod_dir.join(format!("{} - Main.ba2", options.mod_name)), b"BTDX stub\n").unwrap();
        Ok(())
    }
    fn logging_scope(&self, _: &Path, sink: &JobSink, body: &mut dyn FnMut(&Runner)) -> std::io::Result<()> {
        body(sink);
        Ok(())
    }
}

/// The lines of a run outside the unified phases that depend on neither the machine nor the converted tree: Prepare,
/// the regen-level logs and statuses, the companion step. Counts (`N file(s)`) and seconds are placeholders.
fn regen_level_line(kind: &str, text: &str) -> Option<String> {
    let number = regex::Regex::new(r"\d+(\.\d+)?").unwrap();
    let companion_deployed = regex::Regex::new(r"^Companion mod \S+ deployed \(\d+ file\(s\)\)$").unwrap();
    let keep = match kind {
        "log" => {
            text == "Starting Prepare Conversion"
                || text.starts_with("Completed Prepare Conversion")
                || text.starts_with("postflight: ")
                || text.starts_with("Packing companion mod ")
                || text.starts_with("Deploying companion mod ")
                || text.starts_with("Tales settings written")
                || companion_deployed.is_match(text)
        }
        _ => matches!(
            text,
            "Preparing Fallout 4 asset index"
                | "Writing conversion coverage report"
                | "Writing conversion reports"
                | "Removing temporary conversion data"
        ) || text.starts_with("Deploying converted mod"),
    };
    keep.then(|| format!("{kind} {}", number.replace_all(text, "#")))
}

fn drain(events: &Receiver<RunEvent>) -> Vec<RunEvent> {
    let mut out = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_secs(120)) {
        out.push(event);
    }
    out
}

/// What `RegenPanel`'s log handler wrote for phase events (the GUI log is the only record of them).
fn rust_lines(events: &[RunEvent]) -> Vec<(String, String)> {
    // The goldens call Prepare phase 0 but the run numbers it phase 1, so match it by name.
    let phase_zero = |data: &PhaseProgress| data.phase_name == "Prepare Conversion";
    events
        .iter()
        .filter_map(|event| match event {
            RunEvent::Status { message } => Some(("status".to_owned(), message.clone())),
            RunEvent::Log(log) => Some(("log".to_owned(), log.message.clone())),
            RunEvent::PhaseStart { data } if phase_zero(data) => Some(("log".to_owned(), format!("Starting {}", data.phase_name))),
            RunEvent::PhaseComplete { data } if phase_zero(data) => Some((
                "log".to_owned(),
                format!("Completed {} ({}/{} items) in {}s", data.phase_name, data.completed_items, data.total_items, data.elapsed_seconds.unwrap_or(0.0)),
            )),
            _ => None,
        })
        .collect()
}

fn gui_log_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["type"] == "log")
        .filter_map(|row| regen_level_line("log", row["message"].as_str().unwrap()))
        .collect()
}

#[test]
fn regen_level_lines_match_what_run_full_regen_and_real_driver_emit() {
    let Some(g1) = gui_parity_dir() else { return };
    let Some(parity) = parity_dir() else { return };
    let fixture = parity.join("b8/fixture/tg3");
    if !fixture.is_dir() {
        return;
    }
    let env = driver::Env::new(&fixture, "app_root");
    let mut request = env.request(RunMode::Full, PairId::Fo76Fo4);
    request.install.mo2_use_profile_ini = false;
    request.workers = Some(26);
    request.cleanup_mod_output_after_deploy = false;
    let handle = RealDriver::with_backend(env.app.clone(), Arc::new(G1Jobs)).start_run(request).unwrap();
    let events = drain(&handle.events);
    let terminal = events.last().map(|e| serde_json::to_value(e).unwrap());
    assert_eq!(terminal.as_ref().map(|v| v["type"].clone()), Some(json!("complete")), "run did not complete: {terminal:?}");

    let actual: Vec<(String, String)> = rust_lines(&events)
        .into_iter()
        .filter_map(|(kind, text)| regen_level_line(&kind, &text).map(|line| (kind, line)))
        .collect();

    let actual_logs: Vec<String> = actual.iter().filter(|(kind, _)| kind == "log").map(|(_, line)| line.clone()).collect();
    assert_eq!(actual_logs, gui_log_lines(&g1.join("events.from-log.ndjson")), "regen-level log lines differ from the GUI log");

    // The GUI log never records statuses; the goldens' gui_g1_effective case does, in order.
    let golden: Value = serde_json::from_slice(&fs::read(parity.join("b8/cases/full/gui_g1_effective.json")).unwrap()).unwrap();
    let mut expected_statuses: Vec<String> = golden["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "status")
        .filter_map(|e| regen_level_line("status", e["message"].as_str().unwrap()))
        .collect();
    expected_statuses.push("status Removing temporary conversion data".into());
    let actual_statuses: Vec<String> = actual.iter().filter(|(kind, _)| kind == "status").map(|(_, line)| line.clone()).collect();
    assert_eq!(actual_statuses, expected_statuses, "regen-level statuses differ from the goldens");
}
