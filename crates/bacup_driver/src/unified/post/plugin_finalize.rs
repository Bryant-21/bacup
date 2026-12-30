//! Each rewrite runs the finalize phases on the built plugin in a fresh native run, saves to a sibling temp file and
//! renames it over the original, so a failure or a cancellation leaves the built plugin untouched.
//!
//! In a full run Build ESP writes no file: it hands the plugin over in memory (`FinalPlugin`), and Finalize Plugin
//! Records applies its patches to it and writes the ESM once (`WriteEsm`). Runs that start from an existing plugin
//! (resume, upgrade, precombine/previs cell offsets) open the file.

use conversion_native::phase::PhaseId;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use conversion_native::phase::final_plugin::{EsmPatch, FinalPlugin, FinalPluginIndex};
use esp_authoring_core::plugin_api::replace_plugin_with_localized_sidecars;
use esp_authoring_core::plugin_runtime::ParsedPlugin;
use regen_core::StageId;

use conversion_native::api::run::{self as native_run, CreateRunParams, RunTarget, SaveTargetParams};
use conversion_native::phase::{DispatchParams, LogLevel as NativeLevel, PhaseEvent, PhaseReport};
use conversion_native::run::{OwnedRun, RunConfig};
use conversion_native::game::Game;
use conv_core::converter_ids::ConverterIds;
use serde_json::{Value, json};

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::model::models::PluginPortRequest;
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::post::table::label_selected;
use crate::unified::record::setup::cleanup_temp_save_strings;
use crate::unified::run_handle::RecordRun;
use crate::unified::timing::record_timing;

const DRAIN_BATCH: usize = 256;
const CANCEL_POLL: Duration = Duration::from_millis(100);
/// `PluginPortOptions` has no `rebuild_cell_offsets`, so it is always on.
pub const REBUILD_CELL_OFFSETS: bool = true;

/// `UnifiedDriver` carries neither the request nor the config, so the caller supplies them.
#[derive(Clone, Copy)]
pub struct FinalizeEnv<'a> {
    pub request: &'a PluginPortRequest,
    pub ctx: &'a UnifiedCtx,
    pub run_config: &'a RunConfig,
    /// Native run whose output NIF dependencies the plugin run shares (`asset_runs.nifs`).
    pub nif_run: Option<&'a OwnedRun>,
    pub progress_label: Option<&'a str>,
    /// Generate LOD runs later: keep the records it enumerates (`UnifiedCtx.final_plugin_lod`).
    pub keep_lod_records: bool,
    /// The run's output sink: precombine and previs files go through its job core. `None`: a loose sink of their own.
    pub sink_id: Option<u64>,
}

impl FinalizeEnv<'_> {
    pub fn without_progress(&self) -> FinalizeEnv<'_> {
        FinalizeEnv { progress_label: None, ..*self }
    }

    pub fn is_fo4_build(&self) -> bool {
        self.request.target_game == Game::Fo4 && self.request.options.build_esp
    }

    pub fn output_path(&self, mod_root: &Path) -> PathBuf {
        mod_root.join(&self.ctx.conversion.output_plugin_name)
    }

    pub fn item_progress(&self, runner: &Runner, total: u64, done: u64, item: &str) {
        emit_item_progress(runner, self.progress_label, total, done, item);
    }
}

pub(crate) fn emit_item_progress(runner: &Runner, label: Option<&str>, total: u64, done: u64, item: &str) {
    let Some(label) = label else { return };
    runner.emit_item_progress(&PhaseProgress {
        phase: 0,
        phase_name: label.to_string(),
        total_items: total,
        completed_items: done,
        current_item: item.to_string(),
        status: PhaseStatus::Running,
        ..Default::default()
    });
}

pub trait PluginSession: Sync {
    fn share_output_nif_dependencies(&self, source_run: &OwnedRun) -> UnifiedResult<()>;
    fn attach_sink(&self, _sink_id: u64) -> UnifiedResult<()> {
        Ok(())
    }
    fn run_phase(&self, name: PhaseId, params: Value, mod_root: &Path) -> UnifiedResult<PhaseReport>;
    /// Log events the run queued (at most one batch).
    fn drain_logs(&self) -> Vec<(LogLevel, String)>;
    fn save_target(&self, path: &Path, rebuild_offsets: bool) -> UnifiedResult<PhaseReport>;
    fn cancel(&self);
    fn index_target(&self) -> UnifiedResult<Option<FinalPluginIndex>> {
        Ok(None)
    }
    fn lod_records(&self) -> UnifiedResult<Option<ParsedPlugin>> {
        Ok(None)
    }
    fn apply_esm_patch(&self, _patch: &EsmPatch) -> UnifiedResult<usize> {
        Err(UnifiedError::Invalid("this plugin session cannot apply an ESM patch".into()))
    }
}

/// The source game's data dir (the run's config leaves it out, but finalize phases read FO76 FaceGen textures from it)
/// and the regen's keyed converter ids: records the run's phases add take their ids by key and reach the registry files.
pub struct NativeSession<'a>(RecordRun, PathBuf, Option<&'a Mutex<Option<ConverterIds>>>);

/// Build ESP keeps the built plugin in memory for Finalize Plugin Records to write once, when that
/// stage will run and nothing before it reads the file (authoring YAML and Validate Output do).
pub fn holds_final_plugin(request: &PluginPortRequest, emit_authoring_yaml: bool) -> bool {
    let options = &request.options;
    request.target_game == Game::Fo4
        && options.build_esp
        && !emit_authoring_yaml
        && !options.validate_output
        && label_selected(options, StageId::FinalizePluginRecords.label())
}

/// The object-LOD proxies are decimated from the converted models, which the asset waves write after the record track.
pub fn finalize_builds_object_lod_proxies(request: &PluginPortRequest) -> bool {
    let options = &request.options;
    request.target_game == Game::Fo4
        && options.build_esp
        && options.synthesize_object_lod
        && label_selected(options, StageId::FinalizePluginRecords.label())
}

pub fn held_final_plugin(ctx: &UnifiedCtx) -> Option<u64> {
    ctx.final_plugin.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|plugin| plugin.handle.id())
}

/// Writes a final plugin still held when the run ends (a stage before Finalize Plugin Records failed or was cancelled).
pub fn write_unfinalized_plugin(ctx: &UnifiedCtx, runner: &Runner) {
    let Some(plugin) = ctx.final_plugin.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let written = (|| -> UnifiedResult<()> {
        let temp = TempPlugin::create_beside(&plugin.path)?;
        esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(plugin.handle.id(), &temp.path.to_string_lossy())
            .map_err(native_err)?;
        replace_plugin_with_localized_sidecars(&temp.path, &plugin.path).map_err(native_err)
    })();
    match written {
        Ok(()) => runner.emit_log(LogLevel::Warn, &format!("unfinalized plugin written: {}", plugin.path.display())),
        Err(error) => runner.emit_log(LogLevel::Error, &format!("unfinalized plugin not written: {error}")),
    }
}

/// The safety net under every run: the written plugin gives each FormID to one record only. A plugin the run never
/// wrote (no Build ESP) passes.
pub fn check_unique_form_ids(plugin: &Path) -> UnifiedResult<()> {
    if !source_vfs::is_file(plugin) {
        return Ok(());
    }
    let duplicates = esp_authoring_core::plugin_runtime::duplicate_record_form_ids(plugin).map_err(native_err)?;
    if duplicates.is_empty() {
        return Ok(());
    }
    let shown: Vec<String> = duplicates.iter().take(20).map(|form_id| format!("{form_id:08X}")).collect();
    Err(UnifiedError::Invalid(format!(
        "{} gives {} FormIDs to more than one record: {}{}",
        plugin.display(),
        duplicates.len(),
        shown.join(", "),
        if duplicates.len() > shown.len() { ", ..." } else { "" }
    )))
}

/// The finalize phases read only the plugin, so their run skips the asset-side setup (35-45 s per open).
fn session_config(env: &FinalizeEnv) -> RunConfig {
    RunConfig { source_extracted_dir: None, ..env.run_config.clone() }
}

fn source_data_dir(env: &FinalizeEnv) -> PathBuf {
    env.ctx.conversion.source_data_dir.clone().unwrap_or_default()
}

fn native_err(err: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(err.to_string())
}

impl<'a> NativeSession<'a> {
    pub fn open(env: &FinalizeEnv<'a>, output_path: &Path) -> UnifiedResult<Self> {
        RecordRun::create(CreateRunParams {
            source: env.request.source_game,
            target: env.request.target_game,
            source_plugin_path: None,
            target_plugin: RunTarget::Existing { path: output_path.to_path_buf() },
            // The save-time FO4 formlink gate resolves master-indexed FormIDs through these.
            master_plugin_paths: env.ctx.target_master_plugin_paths.clone(),
            source_strings_dir: None,
            config: session_config(env),
        })
        .and_then(|run| Self::holding_converter_ids(env, run))
    }

    pub fn held(env: &FinalizeEnv<'a>, plugin: FinalPlugin) -> UnifiedResult<Self> {
        RecordRun::create(CreateRunParams {
            source: env.request.source_game,
            target: env.request.target_game,
            source_plugin_path: None,
            target_plugin: RunTarget::Held { handle: plugin.handle, path: plugin.path },
            master_plugin_paths: env.ctx.target_master_plugin_paths.clone(),
            source_strings_dir: None,
            config: session_config(env),
        })
        .and_then(|run| Self::holding_converter_ids(env, run))
    }

    fn holding_converter_ids(env: &FinalizeEnv<'a>, run: RecordRun) -> UnifiedResult<Self> {
        let ids = env.ctx.converter_ids.lock().unwrap_or_else(|e| e.into_inner()).take();
        let held = ids.is_some().then_some(&env.ctx.converter_ids);
        if let Some(ids) = ids {
            native_run::give_converter_ids(run.owned(), ids).map_err(native_err)?;
        }
        Ok(Self(run, source_data_dir(env), held))
    }
}

/// Hands the converter ids back to the regen, which writes the registry files once its last step is done.
impl Drop for NativeSession<'_> {
    fn drop(&mut self) {
        if let Some(slot) = self.2
            && let Ok(Some(ids)) = native_run::take_converter_ids(self.0.owned())
        {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(ids);
        }
    }
}

impl PluginSession for NativeSession<'_> {
    fn share_output_nif_dependencies(&self, source_run: &OwnedRun) -> UnifiedResult<()> {
        native_run::share_output_nif_dependencies(source_run, self.0.owned()).map_err(native_err)
    }

    fn attach_sink(&self, sink_id: u64) -> UnifiedResult<()> {
        conversion_native::api::sinks::attach_sink_to_run(self.0.owned(), sink_id).map_err(native_err)
    }

    fn run_phase(&self, name: PhaseId, params: Value, mod_root: &Path) -> UnifiedResult<PhaseReport> {
        let dispatch = DispatchParams {
            mod_path: mod_root.to_path_buf(),
            source_extracted_dir: self.1.clone(),
            target_extracted_dir: None,
            target_data_dir: None,
            params,
        };
        native_run::run_phase(self.0.owned(), name, dispatch).map_err(native_err)
    }

    fn drain_logs(&self) -> Vec<(LogLevel, String)> {
        let events = native_run::drain_events(self.0.owned(), DRAIN_BATCH).unwrap_or_default();
        events
            .into_iter()
            .filter_map(|event| match event {
                PhaseEvent::Log { level, message, .. } => Some((
                    match level {
                        NativeLevel::Debug => LogLevel::Debug,
                        NativeLevel::Info => LogLevel::Info,
                        NativeLevel::Warn => LogLevel::Warn,
                        NativeLevel::Error => LogLevel::Error,
                    },
                    message,
                )),
                _ => None,
            })
            .collect()
    }

    fn save_target(&self, path: &Path, rebuild_offsets: bool) -> UnifiedResult<PhaseReport> {
        if rebuild_offsets {
            return native_run::save_target_rebuilding_offsets(self.0.owned(), path).map_err(native_err);
        }
        native_run::save_target(
            self.0.owned(),
            SaveTargetParams {
                output_path: Some(path.to_path_buf()),
                emit_authoring_yaml: false,
                run_nvnm_validator: false,
                preserve_target_identity: false,
            },
        )
        .map_err(native_err)?;
        Ok(PhaseReport::default())
    }

    fn cancel(&self) {
        let _ = self.0.cancel();
    }

    fn index_target(&self) -> UnifiedResult<Option<FinalPluginIndex>> {
        native_run::index_target(self.0.owned()).map(Some).map_err(native_err)
    }

    fn lod_records(&self) -> UnifiedResult<Option<ParsedPlugin>> {
        native_run::lod_records(self.0.owned(), &lodgen_native::input::LOD_RECORD_GROUPS).map(Some).map_err(native_err)
    }

    fn apply_esm_patch(&self, patch: &EsmPatch) -> UnifiedResult<usize> {
        native_run::apply_esm_patch(self.0.owned(), patch).map_err(native_err)
    }
}

/// The sibling temp file a save writes to; dropping it also removes the localized strings saved beside it.
pub(crate) struct TempPlugin {
    pub(crate) path: PathBuf,
}

impl TempPlugin {
    pub(crate) fn create_beside(output: &Path) -> io::Result<Self> {
        let dir = output.parent().unwrap_or_else(|| Path::new("."));
        let name = output.file_name().unwrap_or_default().to_string_lossy();
        let file = tempfile::Builder::new().prefix(&format!(".{name}.")).suffix(".tmp").tempfile_in(dir)?;
        let (_, path) = file.keep().map_err(|e| e.error)?;
        Ok(Self { path })
    }
}

impl Drop for TempPlugin {
    fn drop(&mut self) {
        cleanup_temp_save_strings(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

fn require_plugin(what: &str, path: &Path) -> UnifiedResult<()> {
    if source_vfs::is_file(&path) {
        return Ok(());
    }
    Err(UnifiedError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        format!("{what} requires the built output plugin: {}", path.display()),
    )))
}

fn emit_logs(runner: &Runner, logs: Vec<(LogLevel, String)>) {
    for (level, message) in logs {
        runner.emit_log(level, &message);
    }
}

fn time(env: &FinalizeEnv, name: &str, started: Instant) {
    record_timing(env.ctx, name, started.elapsed().as_secs_f64(), &[]);
}

fn cancelled_before(runner: &Runner, what: &str) -> UnifiedResult<()> {
    if runner.is_cancelled() {
        return Err(UnifiedError::Cancelled(format!("conversion cancelled before {what}")));
    }
    Ok(())
}

fn with_cancel_forwarding<S: PluginSession, T>(session: &S, runner: &Runner, body: impl FnOnce() -> T) -> T {
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                if runner.is_cancelled() {
                    session.cancel();
                    return;
                }
                std::thread::sleep(CANCEL_POLL);
            }
        });
        let out = body();
        stop.store(true, Ordering::Release);
        out
    })
}

#[derive(Clone, Copy)]
enum Publish {
    /// Over Build ESP's file: its string tables stay, the temp's are discarded.
    Replace,
    /// The first write of a held plugin: the string tables move with it.
    WithStrings,
}

/// The session is dropped before the rename.
#[allow(clippy::too_many_arguments)]
fn rewrite_plugin<S: PluginSession, R>(
    runner: &Runner,
    output: &Path,
    publish: Publish,
    rebuild_offsets: bool,
    open: impl FnOnce() -> UnifiedResult<S>,
    mutate: impl FnOnce(&S) -> UnifiedResult<R>,
    before_save: impl FnOnce(&S) -> UnifiedResult<()>,
    before_publish: impl FnOnce(&Runner) -> UnifiedResult<()>,
    after_save: impl FnOnce(Instant),
) -> UnifiedResult<(R, PhaseReport)> {
    let temp = TempPlugin::create_beside(output)?;
    let save_started;
    let result = {
        let session = open()?;
        let result = mutate(&session)?;
        before_save(&session)?;
        save_started = Instant::now();
        let offsets = session.save_target(&temp.path, rebuild_offsets)?;
        if rebuild_offsets {
            emit_logs(runner, session.drain_logs());
        }
        (result, offsets)
    };
    before_publish(runner)?;
    match publish {
        Publish::Replace => crate::util::named_fs::rename(&temp.path, output)?,
        Publish::WithStrings => replace_plugin_with_localized_sidecars(&temp.path, output).map_err(native_err)?,
    }
    after_save(save_started);
    Ok(result)
}

/// Write ESM: the precombine and previs stamps the stages queued (`UnifiedCtx::esm_patches`) go onto the finalized
/// plugin in one native open; the cell offsets are rebuilt and the plugin is saved once. Nothing queued: no open. The
/// stages after it read the file (Tales through its own index open, far lighter than a native session and able to
/// stream records).
pub fn write_esm(env: &FinalizeEnv, runner: &Runner, mod_root: &Path) -> UnifiedResult<()> {
    write_esm_via(env, runner, mod_root, |output| NativeSession::open(env, output))
}

pub fn write_esm_via<S: PluginSession>(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    open: impl Fn(&Path) -> UnifiedResult<S>,
) -> UnifiedResult<()> {
    let patches = std::mem::take(&mut *env.ctx.esm_patches.lock().unwrap_or_else(|e| e.into_inner()));
    let output = env.output_path(mod_root);
    if !env.is_fo4_build() || patches.is_empty() {
        return Ok(());
    }
    require_plugin("Write ESM", &output)?;
    {
        let started = Instant::now();
        let mut cells = 0;
        let ((), offsets) = rewrite_plugin(
            runner,
            &output,
            Publish::Replace,
            REBUILD_CELL_OFFSETS,
            || open(&output),
            |session| {
                for patch in &patches {
                    cells += session.apply_esm_patch(patch)?;
                }
                Ok(())
            },
            |session| {
                emit_logs(runner, session.drain_logs());
                Ok(())
            },
            |_| Ok(()),
            |_| {},
        )?;
        time(env, "write_esm", started);
        if REBUILD_CELL_OFFSETS {
            runner.emit_log(
                LogLevel::Info,
                &format!("cell offset tables rebuilt: worldspaces={} warnings={}", offsets.records_changed, offsets.warnings),
            );
        }
        runner.emit_log(LogLevel::Info, &format!("final plugin written with {cells} stamped CELL record(s): {}", output.display()));
    }
    Ok(())
}
pub fn regenerate_modt(env: &FinalizeEnv, runner: &Runner, mod_root: &Path) -> UnifiedResult<()> {
    regenerate_modt_via(env, runner, mod_root, |output| NativeSession::open(env, output))
}

pub fn regenerate_modt_via<S: PluginSession>(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    open: impl FnOnce(&Path) -> UnifiedResult<S>,
) -> UnifiedResult<()> {
    if !env.is_fo4_build() {
        return Ok(());
    }
    let output = env.output_path(mod_root);
    require_plugin("MODT regeneration", &output)?;
    let manifest = mod_root.join("debug").join("modt").join("mesh_manifest.json");
    env.item_progress(runner, 3, 0, "Building mesh manifest");
    let open_started = Instant::now();
    let ((manifest_entries, records_changed), _) = rewrite_plugin(
        runner,
        &output,
        Publish::Replace,
        false,
        || open(&output),
        |session| {
            time(env, "modt_open_native", open_started);
            if let Some(nif_run) = env.nif_run {
                session.share_output_nif_dependencies(nif_run)?;
            }
            let started = Instant::now();
            let manifest_report =
                session.run_phase(conversion_native::phase::PhaseId::EmitModtManifest, json!({"manifest_path": manifest.to_string_lossy()}), mod_root)?;
            time(env, "modt_manifest", started);
            env.item_progress(runner, 3, 1, "Regenerating MODT records");
            let started = Instant::now();
            let modt_report = session.run_phase(
                conversion_native::phase::PhaseId::RegenerateModt,
                json!({"manifest_path": manifest.to_string_lossy(), "is_upgrade": false}),
                mod_root,
            )?;
            time(env, "modt_apply", started);
            env.item_progress(runner, 3, 2, "Saving updated plugin");
            Ok((manifest_report.records_changed, modt_report.records_changed))
        },
        |_| Ok(()),
        |_| Ok(()),
        |save_started| {
            time(env, "modt_save_plugin", save_started);
            env.item_progress(runner, 3, 3, "");
        },
    )?;
    runner.emit_log(
        LogLevel::Info,
        &format!("post-asset MODT regeneration: manifest_entries={manifest_entries} records_changed={records_changed}"),
    );
    Ok(())
}

/// Regenerates WRLD OFST/CLSZ on the built ESM. Must run after every other record mutation: the tables encode CELL sizes.
pub fn rebuild_cell_offsets(env: &FinalizeEnv, runner: &Runner, mod_root: &Path) -> UnifiedResult<()> {
    rebuild_cell_offsets_via(env, runner, mod_root, |output| NativeSession::open(env, output))
}

pub fn rebuild_cell_offsets_via<S: PluginSession>(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    open: impl FnOnce(&Path) -> UnifiedResult<S>,
) -> UnifiedResult<()> {
    if !env.is_fo4_build() || !REBUILD_CELL_OFFSETS {
        return Ok(());
    }
    let output = env.output_path(mod_root);
    require_plugin("cell offset rebuild", &output)?;
    env.item_progress(runner, 2, 0, "Rebuilding WRLD cell offset tables");
    let ((), report) = rewrite_plugin(
        runner,
        &output,
        Publish::Replace,
        true,
        || open(&output),
        |_| Ok(()),
        |session| {
            emit_logs(runner, session.drain_logs());
            env.item_progress(runner, 2, 1, "Saving updated plugin");
            Ok(())
        },
        |_| Ok(()),
        |_| env.item_progress(runner, 2, 2, ""),
    )?;
    runner.emit_log(
        LogLevel::Info,
        &format!("cell offset tables rebuilt: worldspaces={} warnings={}", report.records_changed, report.warnings),
    );
    Ok(())
}

/// MODT, TERM and final cell offsets as one atomic plugin update. With a held final plugin this is `WriteEsm`.
pub fn finalize_plugin_records(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    source_plugin: &Path,
) -> UnifiedResult<()> {
    let held = env.ctx.final_plugin.lock().unwrap_or_else(|e| e.into_inner()).take();
    match held {
        Some(plugin) => finalize_held_plugin_via(env, runner, mod_root, source_plugin, || NativeSession::held(env, plugin)),
        None => finalize_plugin_records_via(env, runner, mod_root, source_plugin, |output| NativeSession::open(env, output)),
    }
}

pub fn finalize_plugin_records_via<S: PluginSession>(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    source_plugin: &Path,
    open: impl FnOnce(&Path) -> UnifiedResult<S>,
) -> UnifiedResult<()> {
    finalize_with(env, runner, mod_root, source_plugin, Publish::Replace, open)
}

/// Finalize on the plugin Build ESP held: no file to open, and the save is the plugin's first write.
pub fn finalize_held_plugin_via<S: PluginSession>(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    source_plugin: &Path,
    open: impl FnOnce() -> UnifiedResult<S>,
) -> UnifiedResult<()> {
    finalize_with(env, runner, mod_root, source_plugin, Publish::WithStrings, |_| open())
}

fn finalize_with<S: PluginSession>(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    source_plugin: &Path,
    publish: Publish,
    open: impl FnOnce(&Path) -> UnifiedResult<S>,
) -> UnifiedResult<()> {
    if !env.is_fo4_build() {
        return Ok(());
    }
    let output = env.output_path(mod_root);
    if let Publish::Replace = publish {
        require_plugin("final plugin record update", &output)?;
    }
    let options = &env.request.options;
    let source_game = env.request.source_game;
    let repair_term_markers = source_game == Game::Fo76;
    let legacy_specular =
        options.convert_textures && matches!(source_game, Game::Fnv | Game::Fo3 | Game::Skyrim | Game::SkyrimSe | Game::Oblivion);
    let manifest = mod_root.join("debug").join("modt").join("mesh_manifest.json");
    env.item_progress(runner, 3, 0, "Building mesh manifest");
    let open_started = Instant::now();
    let ((report, index, lod), offsets) = rewrite_plugin(
        runner,
        &output,
        publish,
        REBUILD_CELL_OFFSETS,
        || open(&output),
        |session| {
            time(env, "final_plugin_open_native", open_started);
            cancelled_before(runner, "final plugin update")?;
            if let Some(nif_run) = env.nif_run {
                session.share_output_nif_dependencies(nif_run)?;
            }
            with_cancel_forwarding(session, runner, || {
                if finalize_builds_object_lod_proxies(env.request) {
                    let started = Instant::now();
                    if let Some(sink_id) = env.sink_id {
                        session.attach_sink(sink_id)?;
                    }
                    session.run_phase(
                        conversion_native::phase::PhaseId::SynthesizeObjectLod,
                        json!({"proxy_plan": true, "conversion_workers": env.ctx.conversion.conversion_workers}),
                        mod_root,
                    )?;
                    time(env, "object_lod_proxies", started);
                }
                // Writes indexed model copies, so before the manifest walks the meshes.
                if source_game == Game::Fo76 {
                    let started = Instant::now();
                    if let Some(sink_id) = env.sink_id {
                        session.attach_sink(sink_id)?;
                    }
                    session.run_phase(
                        conversion_native::phase::PhaseId::IndexModConnectPoints,
                        json!({"source_plugin_path": source_plugin.to_string_lossy()}),
                        mod_root,
                    )?;
                    time(env, "index_mod_connect_points", started);
                    let started = Instant::now();
                    if let Some(sink_id) = env.sink_id {
                        session.attach_sink(sink_id)?;
                    }
                    session.run_phase(conversion_native::phase::PhaseId::EmitBackpackGroundModels, json!({}), mod_root)?;
                    time(env, "emit_backpack_ground_models", started);
                }
                let started = Instant::now();
                let manifest_report = session.run_phase(
                    conversion_native::phase::PhaseId::EmitModtManifest,
                    json!({"manifest_path": manifest.to_string_lossy()}),
                    mod_root,
                )?;
                time(env, "modt_manifest", started);
                env.item_progress(runner, 3, 1, "Regenerating MODT and finalizing plugin records");
                let started = Instant::now();
                let report = session.run_phase(
                    conversion_native::phase::PhaseId::FinalizePluginRecords,
                    json!({
                        "manifest_path": manifest.to_string_lossy(),
                        "manifest_entries": manifest_report.records_changed,
                        "is_upgrade": false,
                        "regenerate_modt": true,
                        "repair_term_markers": repair_term_markers,
                        "rebuild_cell_offsets": false,
                        "convert_legacy_landscape_specular": legacy_specular,
                        "fail_on_duplicate_form_ids": options.fail_on_duplicate_form_ids,
                        "source_plugin_path": repair_term_markers.then(|| source_plugin.to_string_lossy().into_owned()),
                    }),
                    mod_root,
                )?;
                time(env, "final_plugin_mutations_native", started);
                let started = Instant::now();
                let index = session.index_target()?;
                time(env, "final_plugin_index", started);
                let lod = if env.keep_lod_records {
                    let started = Instant::now();
                    let lod = session.lod_records()?;
                    time(env, "final_plugin_lod_records", started);
                    lod
                } else {
                    None
                };
                Ok((report, index, lod))
            })
        },
        |session| {
            cancelled_before(runner, "final plugin save")?;
            emit_logs(runner, session.drain_logs());
            env.item_progress(runner, 3, 2, "Saving updated plugin");
            Ok(())
        },
        |runner| cancelled_before(runner, "final plugin publication"),
        |save_started| {
            time(env, "final_plugin_save", save_started);
            env.item_progress(runner, 3, 3, "");
        },
    )?;
    *env.ctx.final_plugin_index.lock().unwrap_or_else(|e| e.into_inner()) = index.map(Arc::new);
    *env.ctx.final_plugin_lod.lock().unwrap_or_else(|e| e.into_inner()) = lod.map(Arc::new);
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "final plugin records published atomically: records_changed={} warnings={}",
            report.records_changed.saturating_add(offsets.records_changed), report.warnings.saturating_add(offsets.warnings)
        ),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use conv_core::plugin::{Plugin, Rec};

    use super::*;

    fn glob(form_id: u32) -> Rec {
        Rec { sig: *b"GLOB", form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new() }
    }

    #[test]
    fn check_unique_form_ids_fails_on_a_planted_duplicate_and_passes_a_missing_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, records: &[Rec]| {
            let path = dir.path().join(name);
            std::fs::write(&path, Plugin::from_records(name, &[], records).unwrap().bytes()).unwrap();
            path
        };
        check_unique_form_ids(&write("Unique.esm", &[glob(0x800), glob(0x801)])).unwrap();
        check_unique_form_ids(&dir.path().join("Missing.esm")).unwrap();
        let error = check_unique_form_ids(&write("Planted.esm", &[glob(0x800), glob(0x801), glob(0x800)])).unwrap_err();
        assert!(error.message().contains("gives 1 FormIDs to more than one record: 00000800"), "{}", error.message());
    }
}
