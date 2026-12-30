//! Preconditions checked synchronously (install folder, store installs, the companion gate) come back as
//! `Err(InvalidRequest)` from `start_run`; everything later arrives as events.

use std::any::Any;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use mk_build::BuildError;
use mk_build::packer::PackOptions;
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::api::{
    CancelToken, DriverError, FinalReport, InstallLocation, LodMode, LogLevel, MissingInput, PairId, PapyrusCompiler, PhaseProgress,
    PhaseStatus, PreflightResult, ResumePhase, RunEvent, RunHandle, RunMode, RunRequest,
};
use crate::model::models::PhaseSelection;
use crate::model::source_pairs::{SourcePair, get_pair, source_pairs};
use crate::regen::archives::generated_archive_names;
use crate::regen::config::RegenConfig;
use crate::regen::deploy::DeployHooks;
use crate::regen::existing_post::refuse_deleted_loose_tree;
use crate::regen::{
    FullRegenArgs, NativeRegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult, ResumeArgs, chain, deploy_existing,
    run_assets_only, run_full_regen, run_resume_from_phase, run_scripts_only, run_tales_features_only, undeploy,
};
use crate::services_impl::install::deploy_state_in;
use crate::services_impl::project_id;
use crate::services_impl::setup::reset_project_extractions_with;
use crate::system::phase_numbering::{EventKind, PhaseNumbering};
use crate::system::run_diagnostics::{
    DropTraceConfig, LoggedRunner, RunnerSink, create_run_diagnostics_dir, full_logging_scope,
};
use crate::unified::post::materials::has_shader_materials;
use crate::unified::{Runner, UnifiedError};

use super::companions::{deploy_companions_with, undeploy_bundled_mods};
use super::nexus_companions::pbr_allowed;
use super::open_settings;
use super::preflight::{preflight, project_label, required_games, store_install_status};
use super::request_map::{
    effective_lod_mode, path_error, regen_config, regen_paths, selected_lod_settings, target_data_dir,
};
use super::runner::{ChannelRunner, DeferComplete};
use super::space;
use super::vortex;

const NEEDS_SHADERS: &str =
    "PBR materials need Fusion Shaders, which was not found: without it, Fallout 4 crashes on them. To make them anyway, turn on \"Convert to PBR without Fusion Shaders\" under Native PBR Materials.";
const NATIVE_TURNED_OFF: &str =
    "Native PBR Materials is on, but Fusion Shaders was not found and Fallout 4 crashes on those materials without it: converting to normal Fallout 4 materials instead";
const KEEPS_SHADER_MATERIALS: &str =
    "This conversion has PBR materials for Fusion Shaders, which was not found: without it, Fallout 4 crashes on them.";
const WORK_FOLDER: (&str, &str) = ("its work folder", "Move BACUP to a normal folder, for example C:\\BACUP.");
const INSTALL_FOLDER: (&str, &str) = (
    "the install folder",
    "Choose another install folder, for example a new mod folder of your mod manager, or give your Windows account write access to this one.",
);
const PREPARE_PHASE_NAME: &str = "Prepare Conversion";
const REMOVE_PHASE_NAME: &str = "Remove Temporary Data";
const WORKSPACE_ID: &str = "appalachia";
const PROJECT_SETTINGS_KEY: &str = "conversion_projects";

/// Production is [`NativeJobs`]; tests substitute a recorder for the pipeline entry points.
pub trait JobBackend: Send + Sync {
    fn full(&self, paths: &RegenPaths, options: RegenOptions, args: FullRegenArgs, runner: &Runner) -> Result<RegenResult, RegenError>;
    fn resume(&self, paths: &RegenPaths, options: RegenOptions, args: ResumeArgs, runner: &Runner) -> Result<RegenResult, RegenError>;
    fn assets_only(&self, paths: &RegenPaths, pair: &'static SourcePair, options: RegenOptions, runner: &Runner, clear: bool) -> Result<RegenResult, RegenError>;
    fn tales_features(&self, paths: &RegenPaths, options: RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError>;
    fn scripts_only(&self, paths: &RegenPaths, pair: &'static SourcePair, options: RegenOptions, compiler: PapyrusCompiler, runner: &Runner) -> Result<RegenResult, RegenError>;
    /// For FO76 this also repairs the face heads.
    fn upgrade_materials(&self, paths: &RegenPaths, pair: &'static SourcePair, workers: usize, runner: &Runner) -> Result<(), RegenError>;
    fn deploy_existing(&self, paths: &RegenPaths, plugin_names: Vec<String>, options: &RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError>;
    fn undeploy(&self, paths: &RegenPaths, plugin_names: Vec<String>) -> Result<RegenResult, RegenError>;

    /// The input scan of the Prepare phase: `(required_missing, optional_missing)`.
    fn scan_inputs(
        &self,
        app: &AppPaths,
        request: &RunRequest,
        _cancel: &CancelToken,
    ) -> Result<(Vec<MissingInput>, Vec<MissingInput>), DriverError> {
        let report = preflight(app, request)?;
        Ok((report.required_missing, report.optional_missing))
    }

    fn lod_settings(&self, app: &AppPaths, request: &RunRequest, mode: LodMode) -> Result<Value, DriverError> {
        selected_lod_settings(app, request, mode)
    }

    fn pack_companion(&self, options: &PackOptions) -> Result<(), BuildError> {
        mk_build::packer::pack_mod(options, &DeployHooks)
    }

    fn logging_scope(&self, root: &Path, sink: &JobSink, body: &mut dyn FnMut(&Runner)) -> io::Result<()> {
        full_logging_scope(root, sink, &NativeDropTrace, |logged| {
            body(&Logged(logged));
        })
    }
}

struct NativeDropTrace;

impl DropTraceConfig for NativeDropTrace {
    fn configure(&self, filter: Option<&str>, path: Option<&str>) {
        if let Err(error) = conv_legacy_model::drop_trace::configure(filter, path) {
            log::warn!("drop trace not configured: {error}");
        }
    }
}

/// `LoggedRunner` has the sink methods but not the trait.
struct Logged<'a, 'b>(&'a LoggedRunner<'b, JobSink>);

impl RunnerSink for Logged<'_, '_> {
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
    fn emit_complete(&self, mod_path: &str, summary: &FinalReport) {
        self.0.emit_complete(mod_path, summary);
    }
    fn numbering(&self) -> Option<&PhaseNumbering> {
        self.0.numbering()
    }
}

#[derive(Default)]
pub struct NativeJobs {
    backend: NativeRegenBackend,
}

fn with_target_archives(paths: &RegenPaths, runner: &Runner) -> Result<RegenPaths, RegenError> {
    let mut paths = paths.clone();
    let store = paths.mount_target_archives()?;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "target archives: {} archive(s), {} files, read in place at {}",
            store.archive_paths().len(),
            store.asset_count(),
            store.data_root().display()
        ),
    );
    Ok(paths)
}

impl JobBackend for NativeJobs {
    fn full(&self, paths: &RegenPaths, options: RegenOptions, args: FullRegenArgs, runner: &Runner) -> Result<RegenResult, RegenError> {
        run_full_regen(&with_target_archives(paths, runner)?, options, args, runner, &self.backend)
    }
    fn resume(&self, paths: &RegenPaths, options: RegenOptions, args: ResumeArgs, runner: &Runner) -> Result<RegenResult, RegenError> {
        run_resume_from_phase(&with_target_archives(paths, runner)?, options, args, runner, &self.backend)
    }
    fn assets_only(&self, paths: &RegenPaths, pair: &'static SourcePair, options: RegenOptions, runner: &Runner, clear: bool) -> Result<RegenResult, RegenError> {
        run_assets_only(&with_target_archives(paths, runner)?, options, pair, runner, None, clear, &self.backend)
    }
    fn scripts_only(&self, paths: &RegenPaths, pair: &'static SourcePair, options: RegenOptions, compiler: PapyrusCompiler, runner: &Runner) -> Result<RegenResult, RegenError> {
        let plugin = pair.output_plugin_name();
        if !source_vfs::is_file(paths.output_root.join(plugin)) {
            return Err(RegenError::NotFound(format!("Scripts only needs an existing {plugin}; run a full conversion first")));
        }
        run_scripts_only(&with_target_archives(paths, runner)?, options, runner, pair, compiler, &self.backend)
    }
    fn upgrade_materials(&self, paths: &RegenPaths, pair: &'static SourcePair, workers: usize, runner: &Runner) -> Result<(), RegenError> {
        use crate::unified::post::materials::{repair_face_heads, rerun_fo4_material_upgrade};
        let paths = &with_target_archives(paths, runner)?;
        rerun_fo4_material_upgrade(
            &paths.output_root,
            &paths.target_data_dir,
            Some(&paths.source_data_dir),
            workers,
            runner,
            paths.target_extracted_dir.as_deref(),
        )?;
        if pair.pair_id == PairId::Fo76Fo4 {
            repair_face_heads(&paths.output_root.join("data"), &paths.source_extracted_dir)?;
        }
        Ok(())
    }
    fn tales_features(&self, paths: &RegenPaths, options: RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError> {
        run_tales_features_only(&with_target_archives(paths, runner)?, options, PhaseSelection::default(), runner, &self.backend)
    }
    fn deploy_existing(&self, paths: &RegenPaths, plugin_names: Vec<String>, options: &RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError> {
        deploy_existing(paths, Some(plugin_names), options.update_runtime_ini, Some(options), None, Some(runner), &self.backend)
    }
    fn undeploy(&self, paths: &RegenPaths, plugin_names: Vec<String>) -> Result<RegenResult, RegenError> {
        undeploy(paths, Some(plugin_names), None)
    }
}

/// A full disk cancels the run and replaces its error.
pub struct JobSink {
    inner: ChannelRunner,
    token: CancelToken,
    disk_full: Mutex<Option<String>>,
    numbering: PhaseNumbering,
    chain: Mutex<Option<ChainStep>>,
    /// The last phase that reported anything, with its item: a bare system error is told with it.
    last_step: Mutex<String>,
}

/// One pair's run inside a chained request: its terminal event and clean-up wait for the chain.
#[derive(Default)]
struct ChainStep {
    pair: PairId,
    held: Option<RunEvent>,
    /// The output `finish` would have cleaned up, and whether the run was clean enough to.
    cleanup: Option<(PathBuf, bool)>,
}

impl JobSink {
    /// Sends `event`; a chained step's terminal event is held for [`chained`] instead.
    fn send(&self, event: RunEvent) {
        if event.is_terminal()
            && let Some(step) = self.chain_step().as_mut()
        {
            step.held = Some(event);
            return;
        }
        let _ = self.inner.events.send(event);
    }

    fn chain_step(&self) -> MutexGuard<'_, Option<ChainStep>> {
        self.chain.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note_step(&self, progress: &PhaseProgress) {
        let mut step = self.last_step.lock().unwrap_or_else(|e| e.into_inner());
        step.clone_from(&progress.phase_name);
        if !progress.current_item.is_empty() {
            step.push_str(&format!(" ({})", progress.current_item));
        }
    }

    /// Stamps events that did not come through the logging scope (the logged runner stamps first).
    fn stamped(&self, kind: EventKind, progress: &PhaseProgress) -> PhaseProgress {
        let mut stamped = progress.clone();
        self.numbering.stamp(kind, &mut stamped);
        if let Some(step) = self.chain_step().as_ref() {
            stamped.phase_name = chain::chain_phase_name(step.pair, &stamped.phase_name);
        }
        stamped
    }
}

fn disk_full_message(message: &str) -> Option<String> {
    static FULL: OnceLock<Regex> = OnceLock::new();
    static DRIVE: OnceLock<Regex> = OnceLock::new();
    let full = FULL.get_or_init(|| {
        Regex::new(r"(?i)os error (?:112|28)\b|not enough space on the disk|no space left on device|\[WinError 112\]|\[Errno 28\]")
            .expect("static regex")
    });
    if !full.is_match(message) {
        return None;
    }
    let drive = DRIVE.get_or_init(|| Regex::new(r"\b([A-Za-z]):[\\/]").expect("static regex"));
    let last = drive.captures_iter(message).last().map(|c| c[1].to_uppercase());
    let place = last.map_or_else(|| "The output drive".to_owned(), |d| format!("Drive {d}:"));
    Some(format!(
        "{place} is full, so the conversion stopped.\nFree up space on it, or choose a folder on a drive with more free space, then convert again.\nFirst error: {message}"
    ))
}

/// Adds where a run stood to an error that came straight from Windows (or Wine), and what "no memory" means there.
fn with_last_step(message: String, step: &str) -> String {
    static SYSTEM: OnceLock<Regex> = OnceLock::new();
    let system = SYSTEM.get_or_init(|| Regex::new(r"os error (\d+)\)").expect("static regex"));
    let Some(code) = system.captures(&message).map(|c| c[1].to_owned()) else { return message };
    let mut text = message;
    if matches!(code.as_str(), "8" | "14" | "1455") {
        text += "\nThe system refused more memory. Close other programs, lower Workers in the settings, or give Windows a larger page file (more swap on Linux).";
    }
    if !step.is_empty() {
        text += &format!("\nLast step: {step}");
    }
    text
}

impl RunnerSink for JobSink {
    fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    fn emit_log(&self, level: LogLevel, message: &str) {
        self.inner.emit_log(level, message);
        if matches!(level, LogLevel::Warn | LogLevel::Error) {
            let mut slot = self.disk_full.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none()
                && let Some(text) = disk_full_message(message)
            {
                *slot = Some(text);
                self.token.cancel();
            }
        }
    }

    fn emit_status(&self, message: &str) {
        self.inner.emit_status(message);
    }
    fn emit_phase_start(&self, progress: &PhaseProgress) {
        self.note_step(progress);
        self.inner.emit_phase_start(&self.stamped(EventKind::Start, progress));
    }
    fn emit_item_progress(&self, progress: &PhaseProgress) {
        self.note_step(progress);
        self.inner.emit_item_progress(&self.stamped(EventKind::Item, progress));
    }
    fn emit_phase_complete(&self, progress: &PhaseProgress) {
        self.inner.emit_phase_complete(&self.stamped(EventKind::Complete, progress));
    }
    fn numbering(&self) -> Option<&PhaseNumbering> {
        Some(&self.numbering)
    }
    fn emit_complete(&self, mod_path: &str, summary: &FinalReport) {
        self.send(RunEvent::Complete { mod_path: mod_path.into(), summary: summary.clone() });
    }
}

enum Stop {
    Cancelled,
    Failed { message: String, details: String },
}

impl Stop {
    fn failed(message: impl Into<String>) -> Self {
        let message = message.into();
        Stop::Failed { details: message.clone(), message }
    }

    fn message(&self) -> String {
        match self {
            Stop::Cancelled => "cancelled".into(),
            Stop::Failed { message, .. } => message.clone(),
        }
    }
}

impl From<RegenError> for Stop {
    fn from(error: RegenError) -> Self {
        let message = match &error {
            RegenError::Cancelled | RegenError::Unified(UnifiedError::Cancelled(_)) => return Stop::Cancelled,
            RegenError::Invalid(text) | RegenError::NotFound(text) | RegenError::Native(text) => text.clone(),
            other => other.to_string(),
        };
        Stop::Failed { details: format!("{error:?}"), message }
    }
}

impl From<DriverError> for Stop {
    fn from(error: DriverError) -> Self {
        Stop::failed(error.to_string())
    }
}

impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Self {
        Stop::failed(error.to_string())
    }
}

struct Job<'a> {
    app: &'a AppPaths,
    request: RunRequest,
    backend: &'a dyn JobBackend,
    sink: &'a JobSink,
}

pub fn start_job(
    app: &AppPaths,
    backend: &Arc<dyn JobBackend>,
    mut request: RunRequest,
    active: Arc<AtomicBool>,
) -> Result<RunHandle, DriverError> {
    if active.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Err(DriverError::Busy);
    }
    let slot = SlotGuard(active);
    let asked_native = request.native_assets;
    check_request(app, &mut request)?;
    let turned_off = asked_native && !request.native_assets;

    let (events, receiver) = channel();
    let token = CancelToken::default();
    let sink = JobSink {
        inner: ChannelRunner { events, cancel: Arc::new(AtomicBool::new(false)) },
        token: token.clone(),
        disk_full: Mutex::new(None),
        numbering: PhaseNumbering::new(),
        chain: Mutex::new(None),
        last_step: Mutex::default(),
    };
    if turned_off {
        sink.emit_log(LogLevel::Warn, NATIVE_TURNED_OFF);
    } else if request.native_assets && request.pbr_without_shaders {
        sink.emit_log(LogLevel::Warn, "Converting to PBR materials without checking for Fusion Shaders, as chosen: Fallout 4 crashes on them without it");
    }
    // The prepare phase runs before the logging scope, outside the conversion's own plan.
    sink.numbering.plan("prepare", 1);
    let (app, backend) = (app.clone(), Arc::clone(backend));
    std::thread::Builder::new()
        .name("bacup-run".into())
        .spawn(move || {
            run_job(&app, backend.as_ref(), request, &sink);
            // Free the slot before the channel closes, so a consumer that saw the stream end can start again.
            drop(slot);
        })
        .map_err(|error| DriverError::Other(format!("could not start the run thread: {error}")))?;
    Ok(RunHandle { events: receiver, cancel: token })
}

fn check_request(app: &AppPaths, request: &mut RunRequest) -> Result<(), DriverError> {
    super::request_map::resolve_source_archives(&open_settings(app), request);
    if request.chain.is_empty() {
        return check_preconditions(app, request);
    }
    chain::check_request(request).map_err(invalid)?;
    for pair in request.pairs() {
        let mut step = chain::step_request(request, pair);
        check_preconditions(app, &mut step)?;
        // Upgrade to PBR turns native assets on, a missing Fusion Shaders off.
        request.native_assets = step.native_assets;
    }
    Ok(())
}

struct SlotGuard(Arc<AtomicBool>);

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn invalid(message: impl Into<String>) -> DriverError {
    DriverError::InvalidRequest(message.into())
}

fn require_store_installs(settings: &ToolkitSettings, pair: PairId) -> Result<(), String> {
    for game in required_games(pair) {
        let status = store_install_status(settings, game);
        if !status.ok {
            return Err(status.message);
        }
    }
    Ok(())
}

fn check_preconditions(app: &AppPaths, request: &mut RunRequest) -> Result<(), DriverError> {
    let settings = open_settings(app);
    let error = path_error(app, &settings, request);
    if !error.is_empty() {
        return Err(invalid(error));
    }
    match request.mode {
        RunMode::Full | RunMode::Upgrade | RunMode::Undeploy => {}
        RunMode::DeployCompanions => {
            if !deploy_state_in(app, &settings, request)?.can_deploy_companions {
                return Err(invalid(
                    "Companion deployment requires an existing converted plugin, a valid game installation and an install destination, with no other operation running.",
                ));
            }
        }
        RunMode::DeployExisting
        | RunMode::ResumeFrom(_)
        | RunMode::RepairTalesFeatures
        | RunMode::UpgradeToPbr
        | RunMode::AssetsOnly
        | RunMode::ScriptsOnly
        | RunMode::UpgradeMaterialsOnly
        | RunMode::EspOnly
        | RunMode::BakeLighting
        | RunMode::BakeWorld => {
            require_store_installs(&settings, request.pair).map_err(invalid)?;
        }
        other => return Err(invalid(format!("{other:?} is a CLI-only run mode; run it through bacup-regen"))),
    }
    if !pbr_allowed(app.app_root(), &settings, request) {
        if matches!(request.mode, RunMode::UpgradeToPbr | RunMode::UpgradeMaterialsOnly) {
            return Err(invalid(NEEDS_SHADERS));
        }
        request.native_assets = false;
    }
    if request.mode == RunMode::UpgradeToPbr {
        request.native_assets = true;
        set_project_settings(app, request.pair, Map::from_iter([("native_assets".to_owned(), json!(true))]))?;
    }
    Ok(())
}

/// Tales keeps its keys at the top of the workspace, every other project under `conversion_projects[<id>]`.
fn set_project_settings(app: &AppPaths, pair: PairId, values: Map<String, Value>) -> Result<(), DriverError> {
    let project = project_id(pair)?;
    let mut settings = open_settings(app);
    if project == "appalachia" {
        settings.set_workspace_settings(WORKSPACE_ID, values);
    } else {
        let workspace = settings.get_workspace_settings(WORKSPACE_ID);
        let mut projects = workspace.get(PROJECT_SETTINGS_KEY).and_then(Value::as_object).cloned().unwrap_or_default();
        let mut project_settings = projects.get(project).and_then(Value::as_object).cloned().unwrap_or_default();
        project_settings.extend(values);
        projects.insert(project.to_owned(), Value::Object(project_settings));
        settings.set_workspace_settings(WORKSPACE_ID, Map::from_iter([(PROJECT_SETTINGS_KEY.to_owned(), Value::Object(projects))]));
    }
    settings.save().map_err(|error| DriverError::Other(error.to_string()))
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "the run panicked".into())
}

/// Whatever ends the work becomes the stream's terminal event.
fn run_job(app: &AppPaths, backend: &dyn JobBackend, request: RunRequest, sink: &JobSink) {
    let job = Job { app, request, backend, sink };
    let outcome = catch_unwind(AssertUnwindSafe(|| work(&job)));
    // A chained step that panicked leaves its state behind; the job's own terminal event goes out.
    sink.chain_step().take();
    let disk_full = sink.disk_full.lock().unwrap_or_else(|e| e.into_inner()).take();
    if matches!(outcome, Ok(Ok(()))) && disk_full.is_none() && job.request.install.location == InstallLocation::Vortex {
        drop_vortex_orphans(&job);
    }
    let disk_full = disk_full.map(|message| match work_folder_note(&job) {
        Some(note) => format!("{message}\n{note}"),
        None => message,
    });
    let stop = match (outcome, disk_full) {
        (_, Some(message)) => Some(Stop::failed(message)),
        (Ok(Ok(())), None) => None,
        (Ok(Err(stop)), None) => Some(stop),
        (Err(payload), None) => Some(Stop::failed(panic_message(payload.as_ref()))),
    };
    match stop {
        None => {}
        Some(Stop::Cancelled) => sink.send(RunEvent::Complete {
            mod_path: Default::default(),
            summary: FinalReport { cancelled: true, ..Default::default() },
        }),
        Some(Stop::Failed { message, details }) => {
            let message = with_last_step(message, &sink.last_step.lock().unwrap_or_else(|e| e.into_inner()));
            sink.emit_log(LogLevel::Error, &format!("Conversion failed: {message}"));
            sink.send(RunEvent::Error { message, details });
        }
    }
}

/// The work folder takes most of a run's space and stays after a failure, so a full disk names it.
fn work_folder_note(job: &Job) -> Option<String> {
    job.sink.emit_status("Measuring the work folder");
    let settings = open_settings(job.app);
    let notes: Vec<String> = job
        .request
        .pairs()
        .into_iter()
        .filter_map(|pair| regen_paths(job.app, &settings, &chain::step_request(&job.request, pair)).ok())
        .filter_map(|paths| {
            let block = space::block_bytes(&paths.output_root);
            let size = space::tree_size(&paths.output_root, block);
            (size.files > 0).then(|| {
                format!(
                    "BACUP's work folder {} takes {} GB in {} files (the drive's block size is {} KB). \
                     \"Free up space\" in BACUP can delete it.",
                    paths.output_root.display(),
                    size.bytes >> 30,
                    size.files,
                    block / 1024
                )
            })
        })
        .collect();
    (!notes.is_empty()).then(|| notes.join("\n"))
}

fn drop_vortex_orphans(job: &Job) {
    let Some(folder) = &job.request.install.path else { return };
    match vortex::drop_orphans(&target_data_dir(&open_settings(job.app), job.request.pair), folder) {
        Ok(0) => {}
        Ok(removed) => log::info!(target: "bacup.run", "removed {removed} file(s) of the earlier conversion that Vortex still had in the game"),
        Err(error) => log::warn!(target: "bacup.run", "could not remove the earlier conversion's files from the game: {error}"),
    }
}

fn work(job: &Job) -> Result<(), Stop> {
    if !job.request.chain.is_empty() {
        return chained(job);
    }
    if job.request.pair == PairId::FolonFo4
        && !matches!(job.request.mode, RunMode::Full | RunMode::Upgrade | RunMode::DeployExisting | RunMode::DeployCompanions | RunMode::Undeploy)
    {
        return Err(Stop::failed("London Immigration converts, deploys and undeploys; its other modes are not built yet"));
    }
    if keeps_shader_materials(job)? {
        if job.request.mode != RunMode::Upgrade {
            return Err(Stop::failed(format!("{KEEPS_SHADER_MATERIALS} Run a full conversion to replace them, or turn on \"Convert to PBR without Fusion Shaders\" to keep them.")));
        }
        job.sink.emit_log(LogLevel::Warn, &format!("{KEEPS_SHADER_MATERIALS} Running a full conversion instead of an upgrade."));
        let request = RunRequest { mode: RunMode::Full, ..job.request.clone() };
        return full(&Job { app: job.app, request, backend: job.backend, sink: job.sink });
    }
    match job.request.mode {
        RunMode::Full | RunMode::Upgrade => full(job),
        RunMode::DeployExisting => deploy_existing_job(job),
        RunMode::DeployCompanions => companions_only(job),
        RunMode::Undeploy => undeploy_job(job),
        RunMode::ResumeFrom(phase) => resume(job, phase),
        RunMode::UpgradeToPbr => rebuild_then_deploy(job, Rebuild::Pbr),
        RunMode::RepairTalesFeatures => rebuild_then_deploy(job, Rebuild::TalesFeatures),
        RunMode::AssetsOnly => rebuild_then_deploy(job, Rebuild::Assets),
        RunMode::ScriptsOnly => rebuild_then_deploy(job, Rebuild::Scripts),
        RunMode::UpgradeMaterialsOnly => rebuild_then_deploy(job, Rebuild::Materials),
        RunMode::EspOnly => rebuild_then_deploy(job, Rebuild::Esp),
        RunMode::BakeLighting => bake_lighting_job(job),
        RunMode::BakeWorld => bake_world_job(job),
        other => Err(Stop::failed(format!("{other:?} is a CLI-only run mode"))),
    }
}

/// Whether the run would install an earlier conversion's PBR materials again for a player without Fusion Shaders.
fn keeps_shader_materials(job: &Job) -> Result<bool, Stop> {
    let request = &job.request;
    let converts_materials = match request.mode {
        RunMode::ResumeFrom(phase) => {
            phase.is_full_rebuild() || phase.asset_rank().is_some_and(|rank| Some(rank) <= ResumePhase::Materials.asset_rank())
        }
        mode => !matches!(
            mode,
            RunMode::Upgrade | RunMode::DeployExisting | RunMode::RepairTalesFeatures | RunMode::ScriptsOnly | RunMode::EspOnly
        ),
    };
    let settings = open_settings(job.app);
    if converts_materials
        || !matches!(request.pair, PairId::Fo76Fo4 | PairId::StarfieldFo4)
        || pbr_allowed(job.app.app_root(), &settings, request)
    {
        return Ok(false);
    }
    let paths = regen_paths(job.app, &settings, request)?;
    let plugin = [get_pair(request.pair).output_plugin_name().to_owned()];
    // Textures have no materials and are the slow half to list.
    let archives = |dir: &Path| -> Result<Vec<PathBuf>, RegenError> {
        let names = generated_archive_names(dir, &plugin)?;
        Ok(names.iter().filter(|name| !name.contains(" - Textures")).map(|name| dir.join(name)).collect())
    };
    let installed = match request.mode {
        RunMode::Upgrade => archives(paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir))?,
        _ => Vec::new(),
    };
    Ok(has_shader_materials(&paths.output_root, &archives(&paths.output_root)?, &installed))
}

fn chained(job: &Job) -> Result<(), Stop> {
    let step_job = |request| Job { app: job.app, request, backend: job.backend, sink: job.sink };
    run_chained(&job.request, job.sink, |request| work(&step_job(request)), |request, root| {
        cleanup_after_deploy(&step_job(request), job.sink, root, true)
    })
}

struct ChainDone {
    mod_path: PathBuf,
    summary: FinalReport,
    pair: PairId,
    cleanup: Option<(PathBuf, bool)>,
}

enum ChainEnd {
    Stop(Stop),
    /// A pair's run completed with a failure exit code or was cancelled.
    Completed(ChainDone),
    /// A pair's own terminal event (its preflight failed).
    Event(RunEvent),
}

/// Each pair's phases are named for it and its terminal event is held. The first run that fails, is cancelled or stops at
/// preflight ends the chain. Clean-up waits for the whole chain (a later pair builds on an earlier one's output) and runs
/// only when every pair deployed cleanly.
fn run_chained(
    request: &RunRequest,
    sink: &JobSink,
    mut step: impl FnMut(RunRequest) -> Result<(), Stop>,
    mut cleanup: impl FnMut(RunRequest, &Path) -> Cleanup,
) -> Result<(), Stop> {
    let started = Instant::now();
    let pairs = request.pairs();
    let mut done = Vec::new();
    let outcome = chain::run_chain(&pairs, |index, pair| {
        sink.emit_log(LogLevel::Info, &format!("Converting {} ({}/{})", pair.as_str(), index + 1, pairs.len()));
        *sink.chain_step() = Some(ChainStep { pair, ..ChainStep::default() });
        let result = step(chain::step_request(request, pair));
        let ChainStep { held, cleanup, .. } = sink.chain_step().take().unwrap_or_default();
        result.map_err(ChainEnd::Stop)?;
        match held {
            Some(RunEvent::Complete { mod_path, summary }) => {
                let failed = summary.exit_code != 0 || summary.cancelled;
                let finished = ChainDone { mod_path, summary, pair, cleanup };
                if failed {
                    return Err(ChainEnd::Completed(finished));
                }
                done.push(finished);
                Ok(())
            }
            Some(event) => Err(ChainEnd::Event(event)),
            None => Err(ChainEnd::Stop(Stop::failed(format!("the {} run ended without a result", pair.as_str())))),
        }
    });
    let mut cleaned = Cleanup::default();
    match outcome {
        Err(ChainEnd::Stop(stop)) => return Err(stop),
        Err(ChainEnd::Event(event)) => {
            sink.send(event);
            return Ok(());
        }
        Err(ChainEnd::Completed(failed)) => done.push(failed),
        Ok(()) => {
            if done.iter().all(|step| step.cleanup.as_ref().is_some_and(|(_, clean)| *clean)) {
                for step in &done {
                    if let Some((root, _)) = &step.cleanup {
                        let step = cleanup(chain::step_request(request, step.pair), root);
                        cleaned.removed.extend(step.removed);
                        cleaned.warnings.extend(step.warnings);
                    }
                }
            }
        }
    }
    let (mod_path, mut summary) = combine_chain(&done, started);
    summary.cleanup_removed.extend(cleaned.removed);
    summary.warnings.extend(cleaned.warnings);
    sink.send(RunEvent::Complete { mod_path, summary });
    Ok(())
}

/// Lists are joined, flags hold only when they hold for every run, and the first failing exit code wins.
fn combine_chain(done: &[ChainDone], started: Instant) -> (PathBuf, FinalReport) {
    let mut report = FinalReport { deployed: true, undeployed: true, deploy_existing: true, companions_only: true, ..FinalReport::default() };
    for ChainDone { mod_path, summary, .. } in done {
        if report.exit_code == 0 {
            report.exit_code = summary.exit_code;
        }
        report.cancelled |= summary.cancelled;
        report.deployed &= summary.deployed;
        report.undeployed &= summary.undeployed;
        report.deploy_existing &= summary.deploy_existing;
        report.companions_only &= summary.companions_only;
        report.resume_from = report.resume_from.or(summary.resume_from);
        report.bundled_removed.extend(summary.bundled_removed.iter().cloned());
        report.companion_deployed.extend(summary.companion_deployed.iter().cloned());
        report.cleanup_removed.extend(summary.cleanup_removed.iter().cloned());
        report.failures.extend(summary.failures.iter().cloned());
        report.warnings.extend(summary.warnings.iter().cloned());
        report.outputs.push(mod_path.clone());
    }
    report.elapsed_seconds = seconds(started);
    (done.last().map(|step| step.mod_path.clone()).unwrap_or_default(), report)
}

fn seconds(since: Instant) -> Option<f64> {
    Some(since.elapsed().as_secs_f64())
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn build_paths(job: &Job, settings: &ToolkitSettings) -> Result<RegenPaths, Stop> {
    let mut paths = regen_paths(job.app, settings, &job.request)?;
    let install = job.request.deploy.then(|| paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir));
    let blocked: Vec<String> = [Some((WORK_FOLDER, paths.output_root.as_path())), install.map(|dir| (INSTALL_FOLDER, dir))]
        .into_iter()
        .flatten()
        .filter_map(|((what, fix), dir)| crate::util::writable::problem(what, fix, dir))
        .collect();
    if !blocked.is_empty() {
        return Err(Stop::failed(blocked.join("\n\n")));
    }
    if job.request.full_logging {
        paths.diagnostics_root = Some(create_run_diagnostics_dir(&job.app.logs_dir(), &paths.mod_name)?);
    }
    Ok(paths)
}

fn lod_settings(job: &Job) -> Result<Option<Value>, Stop> {
    if !RegenConfig::needs_lod_settings(&job.request) {
        return Ok(None);
    }
    Ok(Some(job.backend.lod_settings(job.app, &job.request, effective_lod_mode(&job.request))?))
}

fn scoped<T>(job: &Job, diagnostics: Option<&Path>, body: impl FnOnce(&Runner) -> Result<T, Stop>) -> Result<T, Stop> {
    let Some(root) = diagnostics else { return body(job.sink) };
    let mut body = Some(body);
    let mut result = None;
    job.backend.logging_scope(root, job.sink, &mut |runner| {
        if let Some(body) = body.take() {
            result = Some(body(runner));
        }
    })?;
    result.unwrap_or_else(|| Err(Stop::failed("the logging scope did not run")))
}

fn full(job: &Job) -> Result<(), Stop> {
    let sink = job.sink;
    let started = Instant::now();
    let mut prep = PhaseProgress {
        phase: 0,
        phase_name: PREPARE_PHASE_NAME.into(),
        total_items: 4,
        current_item: "Verifying game installations".into(),
        status: PhaseStatus::Running,
        ..Default::default()
    };
    sink.emit_phase_start(&prep);
    let advance = |prep: &mut PhaseProgress, done: u64, item: &str| {
        prep.completed_items = done;
        prep.current_item = item.into();
        sink.emit_item_progress(prep);
    };

    let prepared = (|| -> Result<Result<RegenConfig, PreflightResult>, Stop> {
        let settings = open_settings(job.app);
        require_store_installs(&settings, job.request.pair).map_err(Stop::failed)?;
        advance(&mut prep, 1, "Checking required conversion inputs");
        let (required_missing, optional_missing) = job.backend.scan_inputs(job.app, &job.request, &sink.token)?;
        advance(&mut prep, 2, "Preparing conversion paths and options");
        if !required_missing.is_empty() {
            return Ok(Err(PreflightResult { required_missing, optional_missing, store_installs: Vec::new() }));
        }
        let paths = build_paths(job, &settings)?;
        advance(&mut prep, 3, "Loading LOD configuration");
        let lod = lod_settings(job)?;
        advance(&mut prep, 4, "Starting conversion");
        Ok(Ok(regen_config(&job.request, paths, lod)?))
    })();

    let finish_prepare = |prep: &mut PhaseProgress, status: PhaseStatus, error: Option<String>| {
        prep.status = status;
        prep.error = error;
        prep.elapsed_seconds = seconds(started);
        sink.emit_phase_complete(prep);
    };
    let cfg = match prepared {
        Err(stop) => {
            finish_prepare(&mut prep, PhaseStatus::Error, Some(stop.message()));
            return Err(stop);
        }
        Ok(Err(report)) => {
            finish_prepare(&mut prep, PhaseStatus::Completed, None);
            sink.send(RunEvent::PreflightFailed(report));
            return Ok(());
        }
        Ok(Ok(ready)) => ready,
    };
    if sink.is_cancelled() {
        finish_prepare(&mut prep, PhaseStatus::Cancelled, None);
        return Err(Stop::Cancelled);
    }
    finish_prepare(&mut prep, PhaseStatus::Completed, None);

    scoped(job, cfg.paths.diagnostics_root.as_deref(), |runner| {
        let deferred = DeferComplete(runner);
        let result = if job.request.pair == PairId::FolonFo4 {
            crate::regen::london::run(&cfg.paths, &cfg.options, &deferred)?
        } else {
            job.backend.full(&cfg.paths, cfg.options.clone(), cfg.full_args(), &deferred)?
        };
        finish(job, &cfg.paths, runner, &result, cfg.options.continue_on_error, started, FinalReport::default())
    })
}

fn finish(
    job: &Job,
    paths: &RegenPaths,
    runner: &Runner,
    result: &RegenResult,
    continue_on_error: bool,
    started: Instant,
    base: FinalReport,
) -> Result<(), Stop> {
    if runner.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    let mut failures = result.failures.clone();
    let mut companion_deployed = Vec::new();
    // A user mod rides on the base's install, which already brought the companions.
    if result.deployed && job.request.user_mod.is_none() {
        match deploy_bundled(job, runner) {
            Ok(deployed) => companion_deployed = deployed,
            Err(error) if continue_on_error && !job.request.ba2_lz4 => {
                failures.push(format!("Deploy companion mod: {}", error.message()));
                runner.emit_log(LogLevel::Error, &format!("Companion mod deploy failed; continuing: {}", error.message()));
            }
            Err(error) => return Err(error),
        }
    }
    // A run with failures keeps its output so it can be resumed or redeployed. A chained step's
    // clean-up waits for the chain.
    let clean = result.deployed && failures.is_empty();
    let deferred = match job.sink.chain_step().as_mut() {
        Some(step) => {
            step.cleanup = Some((paths.output_root.clone(), clean));
            true
        }
        None => false,
    };
    let cleaned = if deferred { Cleanup::default() } else { cleanup_after_deploy(job, runner, &paths.output_root, clean) };
    let report = FinalReport {
        deployed: result.deployed,
        exit_code: result.exit_code,
        elapsed_seconds: seconds(started),
        companion_deployed,
        cleanup_removed: cleaned.removed,
        failures,
        warnings: result.warnings.iter().cloned().chain(cleaned.warnings).collect(),
        ..base
    };
    runner.emit_complete(&path_text(&result.output_root), &report);
    Ok(())
}

/// Clears the pending Tales edits the install ini just absorbed.
fn deploy_bundled(job: &Job, runner: &Runner) -> Result<Vec<String>, Stop> {
    let settings = open_settings(job.app);
    let pack = |options: &PackOptions| job.backend.pack_companion(options);
    let deployed = deploy_companions_with(job.app, &settings, &job.request, Some(runner), &pack)?;
    if job.request.pair == PairId::Fo76Fo4 && !job.request.tales_config_edits.is_empty() {
        let cleared = Map::from_iter([("tales_config_edits".to_owned(), json!({}))]);
        if let Err(error) = set_project_settings(job.app, job.request.pair, cleared) {
            runner.emit_log(LogLevel::Warn, &format!("Could not save that the Tales settings are installed: {error}"));
        }
    }
    Ok(deployed)
}

#[derive(Default)]
struct Cleanup {
    removed: Vec<String>,
    warnings: Vec<String>,
}

/// The setup preferences, applied only to a clean deploy. Deleting the output and the
/// extraction takes minutes, so it is a phase of its own with a file count.
/// The mod is installed by now, so a fault here is a warning.
fn cleanup_after_deploy(job: &Job, runner: &Runner, output_root: &Path, deployed: bool) -> Cleanup {
    let Cleanup { mut removed, mut warnings } = Cleanup::default();
    if !deployed || !(job.request.cleanup_mod_output_after_deploy || job.request.cleanup_extracted_after_deploy) {
        return Cleanup::default();
    }
    let started = Instant::now();
    let mut phase = PhaseProgress { phase_name: REMOVE_PHASE_NAME.into(), status: PhaseStatus::Running, ..Default::default() };
    runner.emit_phase_start(&phase);
    let mut remove = |dir: &Path| {
        phase.current_item = path_text(dir);
        crate::util::remove_dir::remove_dir_with_progress(dir, &mut |done, total| {
            (phase.completed_items, phase.total_items) = (done, total);
            runner.emit_item_progress(&phase);
        })
        .inspect_err(|error| {
            warnings.push(format!(
                "The mod is installed, but BACUP could not delete {}: {error}. You can delete it yourself.",
                dir.display()
            ));
        })
    };
    if job.request.cleanup_mod_output_after_deploy && source_vfs::is_dir(&output_root) && remove(output_root).is_ok() {
        removed.push(path_text(output_root));
    }
    if job.request.cleanup_extracted_after_deploy {
        let mut settings = open_settings(job.app);
        let extracted = |settings: &ToolkitSettings, game: &str| {
            settings.get_game_paths(game).get("extracted_dir").and_then(Value::as_str).unwrap_or_default().to_owned()
        };
        // The reset covers the whole project (both Legends of the Wasteland games), so report every game it owns.
        let project = project_id(job.request.pair).unwrap_or_default();
        let before: Vec<(&str, String)> = source_pairs()
            .iter()
            .filter(|pair| project_id(pair.pair_id).is_ok_and(|id| id == project))
            .flat_map(SourcePair::source_install_games)
            .map(|game| (game, extracted(&settings, game)))
            .filter(|(_, dir)| !dir.is_empty())
            .collect();
        if let Err(error) = reset_project_extractions_with(project, &mut settings, &mut remove) {
            warnings.push(format!("The mod is installed, but BACUP could not save that its extracted files are gone: {error}"));
        }
        removed.extend(before.into_iter().filter(|(game, _)| extracted(&settings, game).is_empty()).map(|(_, dir)| dir));
    }
    warnings.iter().for_each(|warning| runner.emit_log(LogLevel::Warn, warning));
    phase.status = PhaseStatus::Completed;
    phase.elapsed_seconds = seconds(started);
    runner.emit_phase_complete(&phase);
    Cleanup { removed, warnings }
}

fn deploy_existing_job(job: &Job) -> Result<(), Stop> {
    let started = Instant::now();
    let sink = job.sink;
    let settings = open_settings(job.app);
    let RegenConfig { paths, options, plugin_names, .. } = regen_config(&job.request, build_paths(job, &settings)?, None)?;
    sink.emit_status("Deploying existing converted mod");
    sink.emit_log(LogLevel::Info, &format!("Deploying existing {} output...", project_label(job.request.pair)));
    let result = if job.request.pair == PairId::FolonFo4 {
        crate::regen::london::deploy(&paths, &options, sink)?
    } else {
        job.backend.deploy_existing(&paths, plugin_names, &options, sink)?
    };
    if !result.failures.is_empty() && !options.continue_on_error {
        return Err(Stop::failed(result.failures.join("; ")));
    }
    let base = FinalReport { deploy_existing: true, ..Default::default() };
    finish(job, &paths, sink, &result, options.continue_on_error, started, base)
}

/// Resumed when the plugin has not changed since the last bake. Runs apart from a regen: a full worldspace takes hours.
fn bake_lighting_job(job: &Job) -> Result<(), Stop> {
    use crate::unified::post::lighting::{BAKE_DIR, BakeTarget, SUMMARY_NAME, bake_mod, sync_deployed_bake};
    let started = Instant::now();
    let BakeInputs { paths, plugin_name, master_dirs, .. } = bake_inputs(job, "Bake lighting")?;
    scoped(job, paths.diagnostics_root.as_deref(), |runner| {
        runner.emit_status("Baking lighting");
        let target = BakeTarget {
            mod_path: &paths.output_root,
            plugin_name: &plugin_name,
            target_data_dir: &paths.target_data_dir,
            master_dirs,
            exteriors: &job.request.bake_exteriors,
        };
        let summary = bake_mod(&target, runner, false).map_err(|error| Stop::failed(error.message()))?;
        if runner.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        let deployed = job.request.deploy;
        if deployed {
            let data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
            let copied =
                sync_deployed_bake(&paths.output_root, data_dir, &plugin_name, BAKE_DIR).map_err(|error| Stop::failed(error.to_string()))?;
            runner.emit_log(LogLevel::Info, &format!("Bake lighting: {copied} sector file(s) deployed to {}", data_dir.display()));
        }
        let failed = summary["failed"].as_u64().unwrap_or(0);
        let report = FinalReport {
            deployed,
            exit_code: i32::from(failed > 0),
            elapsed_seconds: seconds(started),
            failures: (failed > 0)
                .then(|| format!("Bake lighting: {failed} target(s) failed; see {SUMMARY_NAME}"))
                .into_iter()
                .collect(),
            ..Default::default()
        };
        runner.emit_complete(&path_text(&paths.output_root), &report);
        Ok(())
    })
}

struct BakeInputs {
    paths: RegenPaths,
    plugin_name: String,
    master_dirs: Vec<PathBuf>,
    workers: usize,
}

fn bake_inputs(job: &Job, action: &str) -> Result<BakeInputs, Stop> {
    let settings = open_settings(job.app);
    let RegenConfig { paths, plugin_names, workers, .. } = regen_config(&job.request, build_paths(job, &settings)?, None)?;
    let plugin_name = plugin_names.first().cloned().ok_or_else(|| Stop::failed(format!("{action}: no output plugin")))?;
    if !paths.output_root.join(&plugin_name).is_file() {
        return Err(Stop::failed(format!("{action} needs an existing {plugin_name}; run a conversion first")));
    }
    refuse_deleted_loose_tree(&paths.output_root, "bake from its loose files")?;
    // A converted master (FNV.esm for FO3, a user mod's base) sits in a sibling mod folder.
    let mut master_dirs: Vec<PathBuf> = paths.deploy_data_dir.iter().cloned().collect();
    if let Some(mods) = paths.output_root.parent() {
        let mut siblings: Vec<PathBuf> =
            std::fs::read_dir(mods).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        siblings.sort();
        master_dirs.extend(siblings);
    }
    Ok(BakeInputs { paths, plugin_name, master_dirs, workers })
}

/// Keeps the worlds already newer than the plugin. Independent of Bake lighting.
fn bake_world_job(job: &Job) -> Result<(), Stop> {
    use crate::unified::post::lighting::sync_deployed_bake;
    use crate::unified::post::world::{WORLD_BAKE_DIR, WorldBakeTarget, bake_worlds, drop_stale_deployed_world_bake};
    let started = Instant::now();
    let BakeInputs { paths, plugin_name, master_dirs, workers } = bake_inputs(job, "Bake world")?;
    scoped(job, paths.diagnostics_root.as_deref(), |runner| {
        runner.emit_status("Baking world");
        let target = WorldBakeTarget {
            mod_path: &paths.output_root,
            plugin_name: &plugin_name,
            target_data_dir: &paths.target_data_dir,
            master_dirs,
            threads: workers,
        };
        let summary = bake_worlds(&target, runner).map_err(|error| Stop::failed(error.message()))?;
        if runner.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        let deployed = job.request.deploy;
        if deployed {
            let data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
            let io = |error: std::io::Error| Stop::failed(error.to_string());
            let copied = sync_deployed_bake(&paths.output_root, data_dir, &plugin_name, WORLD_BAKE_DIR).map_err(io)?;
            let stale = drop_stale_deployed_world_bake(&paths.output_root, data_dir, &plugin_name).map_err(io)?;
            runner.emit_log(LogLevel::Info, &format!("Bake world: {} file(s) deployed to {}", copied - stale, data_dir.display()));
        }
        let failed = summary.failed;
        let report = FinalReport {
            deployed,
            exit_code: i32::from(failed > 0),
            elapsed_seconds: seconds(started),
            failures: (failed > 0).then(|| format!("Bake world: {failed} worldspace(s) failed; see the log")).into_iter().collect(),
            ..Default::default()
        };
        runner.emit_complete(&path_text(&paths.output_root), &report);
        Ok(())
    })
}

fn companions_only(job: &Job) -> Result<(), Stop> {
    let started = Instant::now();
    let sink = job.sink;
    let settings = open_settings(job.app);
    let paths = regen_paths(job.app, &settings, &job.request)?;
    sink.emit_status("Deploying companion mods");
    sink.emit_log(LogLevel::Info, &format!("Deploying companion mods for {}...", project_label(job.request.pair)));
    let deployed = deploy_bundled(job, sink)?;
    if deployed.is_empty() {
        return Err(Stop::failed("No bundled companion mods were deployed."));
    }
    let data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    let report = FinalReport {
        deployed: true,
        companions_only: true,
        exit_code: 0,
        elapsed_seconds: seconds(started),
        companion_deployed: deployed,
        ..Default::default()
    };
    sink.emit_complete(&path_text(data_dir), &report);
    Ok(())
}

fn undeploy_job(job: &Job) -> Result<(), Stop> {
    let started = Instant::now();
    let sink = job.sink;
    let settings = open_settings(job.app);
    let paths = regen_paths(job.app, &settings, &job.request)?;
    let plugin = get_pair(job.request.pair).output_plugin_name();
    sink.emit_status(&format!("Removing {plugin}"));
    sink.emit_log(LogLevel::Info, &format!("Undeploying {}...", project_label(job.request.pair)));
    let result = job.backend.undeploy(&paths, vec![plugin.to_owned()])?;
    let removed = if job.request.pair == PairId::Fo76Fo4 {
        let data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
        undeploy_bundled_mods(job.app.app_root(), data_dir, Some(sink))?
    } else {
        Vec::new()
    };
    let report = FinalReport {
        deployed: false,
        undeployed: true,
        exit_code: result.exit_code,
        elapsed_seconds: seconds(started),
        bundled_removed: removed,
        ..Default::default()
    };
    sink.emit_complete(&path_text(&result.output_root), &report);
    Ok(())
}

fn resume(job: &Job, phase: ResumePhase) -> Result<(), Stop> {
    let started = Instant::now();
    let settings = open_settings(job.app);
    let paths = build_paths(job, &settings)?;
    let RegenConfig { pair, paths, options, phases, lod_settings, .. } =
        regen_config(&job.request, paths, lod_settings(job)?)?;
    scoped(job, paths.diagnostics_root.as_deref(), |runner| {
        let args = ResumeArgs {
            pair: Some(pair),
            start_phase: phase,
            phases,
            lod_settings,
            lod_worldspaces: None,
            timing: None,
            plugin_names: None,
        };
        let continue_on_error = options.continue_on_error;
        let deferred = DeferComplete(runner);
        let result = job.backend.resume(&paths, options, args, &deferred)?;
        if !result.failures.is_empty() && !continue_on_error {
            return Err(Stop::failed(result.failures.join("; ")));
        }
        let base = FinalReport { resume_from: Some(phase), ..Default::default() };
        finish(job, &paths, runner, &result, continue_on_error, started, base)
    })
}

enum Rebuild {
    Pbr,
    TalesFeatures,
    Assets,
    Scripts,
    Materials,
    /// Records only: the plugin is rebuilt over the existing assets, LOD and archives inputs.
    Esp,
}

fn rebuild_then_deploy(job: &Job, rebuild: Rebuild) -> Result<(), Stop> {
    let started = Instant::now();
    let settings = open_settings(job.app);
    let config = regen_config(&job.request, build_paths(job, &settings)?, None)?;
    let full_args = config.full_args();
    let RegenConfig { pair, paths, options, workers, papyrus_compiler, clear_assets, .. } = config;
    refuse_deleted_loose_tree(&paths.output_root, "run a partial rebuild")?;
    scoped(job, paths.diagnostics_root.as_deref(), |runner| {
        let deferred = DeferComplete(runner);
        let deferred = &deferred;
        let continue_on_error = options.continue_on_error;
        let mut result = match rebuild {
            Rebuild::Pbr => job.backend.assets_only(&paths, pair, options.clone(), deferred, true)?,
            Rebuild::TalesFeatures => job.backend.tales_features(&paths, options.clone(), deferred)?,
            Rebuild::Assets => job.backend.assets_only(&paths, pair, options.clone(), deferred, clear_assets)?,
            Rebuild::Scripts => job.backend.scripts_only(&paths, pair, options.clone(), papyrus_compiler, deferred)?,
            Rebuild::Materials => {
                job.backend.upgrade_materials(&paths, pair, workers, deferred)?;
                RegenResult {
                    exit_code: 0,
                    output_root: paths.output_root.clone(),
                    elapsed_seconds: 0.0,
                    deployed: false,
                    failures: Vec::new(),
                    warnings: Vec::new(),
                }
            }
            Rebuild::Esp => {
                let mut esp = options.clone();
                esp.records_only = true;
                esp.deploy = false;
                esp.lod_mode = LodMode::None;
                esp.write_land_cache = false;
                // Records-only skips terrain conversion: graft LAND and navmesh from the current plugin, as an upgrade does.
                let plugin = pair.output_plugin_name();
                let previous = crate::regen::upgrade::stage_previous_output_esm(&paths, plugin, deferred)?
                    .ok_or_else(|| Stop::failed(format!("ESP only needs an existing {plugin}; run a full conversion first")))?;
                job.backend.full(&paths, esp, FullRegenArgs { terrain_graft_esm: Some(previous), ..full_args }, deferred)?
            }
        };
        if result.failures.is_empty() || continue_on_error {
            let args = ResumeArgs {
                pair: Some(pair),
                start_phase: ResumePhase::Pack,
                phases: PhaseSelection::default(),
                lod_settings: None,
                lod_worldspaces: None,
                timing: None,
                plugin_names: None,
            };
            result = job.backend.resume(&paths, options, args, deferred)?;
        }
        if !result.failures.is_empty() && !continue_on_error {
            return Err(Stop::failed(result.failures.join("; ")));
        }
        finish(job, &paths, runner, &result, continue_on_error, started, FinalReport::default())
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use super::*;

    fn new_sink() -> (JobSink, Receiver<RunEvent>) {
        let (events, receiver) = channel();
        let sink = JobSink {
            inner: ChannelRunner { events, cancel: Arc::new(AtomicBool::new(false)) },
            token: CancelToken::default(),
            disk_full: Mutex::new(None),
            numbering: PhaseNumbering::new(),
            chain: Mutex::new(None),
            last_step: Mutex::default(),
        };
        (sink, receiver)
    }

    #[test]
    fn a_bare_system_error_is_told_with_the_last_step() {
        let (sink, _receiver) = new_sink();
        sink.emit_item_progress(&PhaseProgress { phase_name: "Pack BA2".into(), current_item: "SeventySix - Main.ba2".into(), ..Default::default() });
        let step = sink.last_step.lock().unwrap().clone();
        let told = with_last_step("Not enough memory resources. (os error 8)".into(), &step);
        assert!(told.contains("Last step: Pack BA2 (SeventySix - Main.ba2)") && told.contains("Workers"), "{told}");
        assert!(!with_last_step("File not found. (os error 2)".into(), &step).contains("Workers"));
        assert_eq!(with_last_step("Pick an install folder".into(), &step), "Pick an install folder");
    }

    fn legends() -> RunRequest {
        RunRequest { pair: PairId::FnvFo4, chain: vec![PairId::Fo3Fo4], deploy: true, ..RunRequest::default() }
    }

    fn output(pair: PairId) -> PathBuf {
        PathBuf::from("mods").join(get_pair(pair).output_mod_name)
    }

    fn convert(sink: &JobSink, request: &RunRequest, exit_code: i32) {
        let phase = PhaseProgress { phase_name: "Translate Records".into(), status: PhaseStatus::Running, ..Default::default() };
        sink.emit_phase_start(&phase);
        let root = output(request.pair);
        if let Some(step) = sink.chain_step().as_mut() {
            step.cleanup = Some((root.clone(), exit_code == 0));
        }
        let failures = if exit_code == 0 { Vec::new() } else { vec![format!("{} failed", request.pair.as_str())] };
        sink.emit_complete(&path_text(&root), &FinalReport { exit_code, deployed: true, failures, ..FinalReport::default() });
    }

    fn drain(receiver: &Receiver<RunEvent>) -> Vec<RunEvent> {
        receiver.try_iter().collect()
    }

    fn phase_names(events: &[RunEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                RunEvent::PhaseStart { data } => Some(data.phase_name.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_chain_runs_each_pair_in_order_then_cleans_up_and_completes_once() {
        let (sink, receiver) = new_sink();
        let (mut ran, mut cleaned) = (Vec::new(), Vec::new());
        let outcome = run_chained(
            &legends(),
            &sink,
            |request| {
                assert!(request.chain.is_empty() && request.mod_name.is_none());
                ran.push(request.pair);
                convert(&sink, &request, 0);
                Ok(())
            },
            |request, root| {
                cleaned.push((request.pair, root.to_path_buf()));
                Cleanup { removed: vec![path_text(root)], warnings: vec![format!("{} stays", request.pair.as_str())] }
            },
        );
        assert!(outcome.is_ok());
        assert_eq!(ran, [PairId::FnvFo4, PairId::Fo3Fo4]);
        assert_eq!(cleaned, [(PairId::FnvFo4, output(PairId::FnvFo4)), (PairId::Fo3Fo4, output(PairId::Fo3Fo4))]);
        let events = drain(&receiver);
        assert_eq!(phase_names(&events), ["FNV: Translate Records", "FO3: Translate Records"]);
        let completions: Vec<_> = events.iter().filter(|event| event.is_terminal()).collect();
        let [RunEvent::Complete { mod_path, summary }] = completions.as_slice() else { panic!("{completions:?}") };
        assert_eq!(mod_path, &output(PairId::Fo3Fo4));
        assert_eq!(summary.outputs, [output(PairId::FnvFo4), output(PairId::Fo3Fo4)]);
        assert_eq!(summary.cleanup_removed.len(), 2);
        assert_eq!(summary.warnings, ["fnv:fo4 stays", "fo3:fo4 stays"]);
        assert!(summary.deployed && summary.exit_code == 0);
    }

    #[test]
    fn a_chain_stops_at_the_first_failed_pair() {
        let (sink, receiver) = new_sink();
        let mut ran = Vec::new();
        let mut cleaned = 0;
        let outcome = run_chained(
            &legends(),
            &sink,
            |request| {
                ran.push(request.pair);
                convert(&sink, &request, 1);
                Ok(())
            },
            |_, _| {
                cleaned += 1;
                Cleanup::default()
            },
        );
        assert!(outcome.is_ok());
        assert_eq!((ran, cleaned), (vec![PairId::FnvFo4], 0));
        let events = drain(&receiver);
        let Some(RunEvent::Complete { summary, .. }) = events.last() else { panic!("{events:?}") };
        assert_eq!((summary.exit_code, summary.outputs.as_slice()), (1, &[output(PairId::FnvFo4)][..]));
        assert_eq!(summary.failures, ["fnv:fo4 failed"]);

        // A run that raised ends the chain with its error; one stopped at preflight with its report.
        let (sink, receiver) = new_sink();
        let mut ran = Vec::new();
        let outcome = run_chained(&legends(), &sink, |request| {
            ran.push(request.pair);
            Err(Stop::failed("boom"))
        }, |_, _| Cleanup::default());
        assert!(matches!(outcome, Err(Stop::Failed { message, .. }) if message == "boom"));
        assert_eq!(ran, [PairId::FnvFo4]);
        assert!(!drain(&receiver).iter().any(RunEvent::is_terminal));

        let (sink, receiver) = new_sink();
        let outcome = run_chained(&legends(), &sink, |_| {
            sink.send(RunEvent::PreflightFailed(PreflightResult::default()));
            Ok(())
        }, |_, _| Cleanup::default());
        assert!(outcome.is_ok());
        let terminal: Vec<_> = drain(&receiver).into_iter().filter(RunEvent::is_terminal).collect();
        assert!(matches!(terminal.as_slice(), [RunEvent::PreflightFailed(_)]), "{terminal:?}");
    }
}
