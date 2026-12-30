use std::path::{Path, PathBuf};
use std::sync::Mutex;

use conversion_native::api::run::{self as native, CreateRunParams, ProjectedWorld, RunTarget, SaveTargetParams};
use conversion_native::phase::DispatchParams;
use conversion_native::run::{OwnedPluginHandle, OwnedRun, RunConfig};
use conversion_native::game::Game;
use esp_authoring_core::plugin_api::replace_plugin_with_localized_sidecars;
use esp_authoring_core::plugin_runtime::{
    plugin_handle_repair_term_marker_parameters_from_source_no_py, plugin_handle_save_no_py,
};
use serde_json::{Value, json};

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::model::models::{ConversionContext, ConversionSummary};
use crate::pipeline::terrain::{BtdWorkItem, TerrainError, fo76_btd_work_items};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::run_handle::RecordRun;

const LOG_CAP: usize = 25;

/// `run` is `None` when no native run exists: the phases then take their "no run" skip paths.
pub struct WorldEnv<'a> {
    pub runner: &'a Runner<'a>,
    pub ctx: &'a ConversionContext,
    pub summary: &'a Mutex<ConversionSummary>,
    pub run: Option<&'a RecordRun>,
    pub placed_record_position_offset: [f64; 3],
}

pub struct ExistingOutputInputs {
    pub request_source_data_dir: Option<PathBuf>,
    pub master_plugin_paths: Vec<PathBuf>,
    pub source_strings_dir: Option<PathBuf>,
    pub config: RunConfig,
}

impl WorldEnv<'_> {
    fn owned(&self) -> Option<&OwnedRun> {
        self.run.map(RecordRun::owned)
    }
}

/// `request.options` flags the world post-build steps gate on.
#[derive(Clone, Copy)]
pub struct WorldBuildOptions {
    pub build_esp: bool,
    pub convert_terrain: bool,
}

fn native_err(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

fn count(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn strings(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|rows| rows.iter().map(|row| row.as_str().map_or_else(|| row.to_string(), str::to_string)).collect())
        .unwrap_or_default()
}

fn parse_report(text: &str) -> UnifiedResult<Value> {
    serde_json::from_str(text).map_err(native_err)
}

fn py_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

fn seconds_of(timing: &Value) -> Vec<(String, f64)> {
    timing
        .as_object()
        .map(|rows| {
            rows.iter()
                .map(|(name, value)| (name.trim_end_matches("_ms").to_string(), value.as_i64().unwrap_or(0) as f64 / 1000.0))
                .collect()
        })
        .unwrap_or_default()
}

fn timing_line(timings: &[(String, f64)]) -> String {
    timings.iter().map(|(name, secs)| format!("{name}={secs:.3}s")).collect::<Vec<_>>().join(" ")
}

fn counts_desc(value: &Value, key: &str) -> Vec<(String, i64)> {
    let mut rows: Vec<(String, i64)> = value
        .get(key)
        .and_then(Value::as_object)
        .map(|rows| rows.iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap_or(0))).collect())
        .unwrap_or_default();
    rows.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    rows
}

fn finish_progress(runner: &Runner, progress: &mut PhaseProgress, total: u64, completed: u64) {
    progress.total_items = total;
    progress.completed_items = completed;
    progress.status = PhaseStatus::Completed;
    runner.emit_item_progress(progress);
}

fn skip_progress(runner: &Runner, progress: &mut PhaseProgress, message: &str, level: LogLevel) {
    runner.emit_log(level, message);
    finish_progress(runner, progress, 0, 0);
}

/// The count folds into the summary.
fn emit_run_warnings(runner: &Runner, summary: &Mutex<ConversionSummary>, run: Option<&RecordRun>) {
    let Some(run) = run else { return };
    let Ok(emitted) = run.emit_warnings_inline(runner) else { return };
    summary.lock().unwrap_or_else(|e| e.into_inner()).records_warnings += emitted as u64;
}

/// A temp-path save leaves `Strings/<temp stem>_*` tables that the rename never moves.
fn cleanup_temp_save_strings(temp_plugin_path: &Path) {
    let (Some(parent), Some(stem)) = (temp_plugin_path.parent(), temp_plugin_path.file_stem()) else { return };
    let prefix = format!("{}_", stem.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(parent.join("Strings")) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

struct TempOutput(Option<PathBuf>);

impl Drop for TempOutput {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            cleanup_temp_save_strings(&path);
            let _ = std::fs::remove_file(&path);
        }
    }
}

pub fn run_synthesize_object_lod_existing_output(
    source_plugin: &Path,
    ctx: &ConversionContext,
    summary: &Mutex<ConversionSummary>,
    inputs: ExistingOutputInputs,
    runner: &Runner,
) -> UnifiedResult<()> {
    let output_path = ctx.mod_path.join(&ctx.output_plugin_name);
    if !source_vfs::is_file(&output_path) {
        return Err(UnifiedError::Invalid(format!(
            "synthesize_object_lod with --no-translate-records requires an existing output plugin at {}",
            output_path.display()
        )));
    }
    let source_extracted = ctx
        .source_data_dir
        .clone()
        .or(inputs.request_source_data_dir)
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let parse_game =
        |name: &str| Game::from_str(name).ok_or_else(|| UnifiedError::Invalid(format!("unknown game {name:?}")));

    let mut temp = TempOutput(None);
    let report = {
        let run = RecordRun::create(CreateRunParams {
            source: parse_game(&ctx.source_game)?,
            target: parse_game(&ctx.target_game)?,
            source_plugin_path: Some(source_plugin.to_path_buf()),
            target_plugin: RunTarget::Existing { path: output_path.clone() },
            master_plugin_paths: inputs.master_plugin_paths,
            source_strings_dir: inputs.source_strings_dir,
            config: inputs.config,
        })?;
        let owned = run.owned();
        let report = native::run_phase(
            owned,
            conversion_native::phase::PhaseId::SynthesizeObjectLod,
            DispatchParams {
                mod_path: ctx.mod_path.clone(),
                source_extracted_dir: PathBuf::from(&source_extracted),
                target_extracted_dir: None,
                target_data_dir: None,
                params: json!({ "conversion_workers": ctx.conversion_workers }),
            },
        )
        .map_err(native_err)?;
        emit_run_warnings(runner, summary, Some(&run));
        let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
        let file_name = output_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (file, temp_path) = tempfile::Builder::new()
            .prefix(&format!(".{file_name}."))
            .suffix(".tmp")
            .tempfile_in(parent)?
            .keep()
            .map_err(|e| UnifiedError::Io(e.error))?;
        drop(file);
        temp.0 = Some(temp_path.clone());
        native::save_target(
            owned,
            SaveTargetParams {
                output_path: Some(temp_path),
                emit_authoring_yaml: false,
                run_nvnm_validator: false,
                preserve_target_identity: false,
            },
        )
        .map_err(native_err)?;
        report
    };
    // The run (and its mapped target) is dropped before the replace; Windows refuses otherwise.
    let temp_path = temp.0.clone().expect("temp output recorded");
    crate::util::named_fs::rename(&temp_path, &output_path)?;
    cleanup_temp_save_strings(&temp_path);
    temp.0 = None;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "synthesize_object_lod: updated existing output plugin {}; changed={} assets={} warnings={}",
            output_path.file_name().unwrap_or_default().to_string_lossy(),
            report.records_changed,
            report.assets_written,
            report.warnings
        ),
    );
    Ok(())
}

pub fn apply_placed_record_position_offset(env: &WorldEnv) -> UnifiedResult<()> {
    let [x, y, z] = env.placed_record_position_offset;
    if [x, y, z] == [0.0, 0.0, 0.0] {
        return Ok(());
    }
    let Some(owned) = env.owned() else {
        env.runner.emit_log(LogLevel::Warn, "placed record position offset skipped: no target plugin handle");
        return Ok(());
    };
    let changed = native::apply_placed_record_position_offset(owned, x, y, z).map_err(native_err)?;
    env.runner.emit_log(LogLevel::Info, &format!("placed record position offset: records={changed} x={x:?} y={y:?} z={z:?}"));
    Ok(())
}

fn offset_f32(env: &WorldEnv) -> (f32, f32, f32) {
    let [x, y, z] = env.placed_record_position_offset;
    (x as f32, y as f32, z as f32)
}

/// `fo76_btd_work_items`, logging and flagging the progress when the work-items file is missing.
fn btd_items(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<Vec<BtdWorkItem>> {
    fo76_btd_work_items(env.ctx).map_err(|error| {
        if matches!(error, TerrainError::NotFound(_) | TerrainError::BtdPathMissing(_)) {
            env.runner.emit_log(LogLevel::Error, &error.to_string());
            progress.status = PhaseStatus::Error;
        }
        native_err(error)
    })
}

fn target_worldspace_name(env: &WorldEnv, item: &BtdWorkItem) -> String {
    let id = &item.options.worldspace_editor_id;
    if !id.is_empty() {
        return id.clone();
    }
    let name = &env.ctx.output_plugin_name;
    name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem).to_string()
}

fn source_worldspace_name(env: &WorldEnv, item: &BtdWorkItem) -> String {
    [&item.options.source_worldspace_editor_id, &item.options.worldspace_editor_id]
        .into_iter()
        .find(|name| !name.is_empty())
        .cloned()
        .unwrap_or_else(|| target_worldspace_name(env, item))
}

/// The terrain worldspaces as the projected-world stages take them: `copy` gives each its target name,
/// else the source name (the persistent-cell synthesis).
fn projected_worlds(env: &WorldEnv, items: &[BtdWorkItem], copy: bool) -> Vec<ProjectedWorld> {
    let [x, y, z] = env.placed_record_position_offset;
    items
        .iter()
        .map(|item| {
            let source = source_worldspace_name(env, item);
            let target = if copy { target_worldspace_name(env, item) } else { source.clone() };
            ProjectedWorld { source, target, offset: [x as f32, y as f32, z as f32] }
        })
        .collect()
}

fn projected_world_stage(env: &WorldEnv, owned: &OwnedRun, label: &str, worlds: Vec<ProjectedWorld>) -> UnifiedResult<usize> {
    let (info, warnings) = native::run_projected_world_stage(owned, label, worlds).map_err(native_err)?;
    for line in &info {
        env.runner.emit_log(LogLevel::Info, line);
    }
    for warning in warnings.iter().take(LOG_CAP) {
        env.runner.emit_log(LogLevel::Warn, warning);
    }
    Ok(info.len())
}

pub fn copy_fo76_projected_placed_children(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<()> {
    let runner = env.runner;
    let Some(owned) = env.owned() else {
        runner.emit_log(LogLevel::Warn, "projected placed children copy skipped: no target plugin handle");
        progress.total_items = 0;
        progress.completed_items = 0;
        return Ok(());
    };
    let items = btd_items(env, progress)?;
    if items.is_empty() {
        runner.emit_log(LogLevel::Info, "projected placed children copy skipped: no FO76 terrain worldspaces");
        finish_progress(runner, progress, 0, 0);
        return Ok(());
    }
    let worlds = projected_worlds(env, &items, true);
    projected_world_stage(env, owned, "Copy Projected Placed Children", worlds)?;
    finish_progress(runner, progress, items.len() as u64, items.len() as u64);
    Ok(())
}

pub fn synthesize_worldspace_persistent_cells(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<()> {
    let runner = env.runner;
    let Some(owned) = env.owned() else {
        skip_progress(runner, progress, "worldspace persistent cell synthesis skipped: no plugin handle", LogLevel::Warn);
        return Ok(());
    };
    let items = btd_items(env, progress)?;
    if items.is_empty() {
        skip_progress(runner, progress, "worldspace persistent cell synthesis skipped: no FO76 terrain worldspaces", LogLevel::Info);
        return Ok(());
    }
    let worlds = projected_worlds(env, &items, false);
    projected_world_stage(env, owned, "Synthesize Worldspace Persistent Cell", worlds)?;
    finish_progress(runner, progress, items.len() as u64, items.len() as u64);
    Ok(())
}

pub fn sync_fo76_projected_cell_locations(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<()> {
    let owned = env
        .owned()
        .ok_or_else(|| UnifiedError::Invalid("projected cell location sync requires a conversion run".into()))?;
    let (changed, summary) = native::sync_cell_locations_from_lctn(owned).map_err(native_err)?;
    finish_progress(env.runner, progress, u64::from(changed), u64::from(changed));
    env.runner.emit_log(LogLevel::Info, &format!("projected cell location sync: {summary}"));
    Ok(())
}

pub fn repair_placed_child_refs(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<()> {
    let runner = env.runner;
    let Some(owned) = env.owned() else {
        skip_progress(runner, progress, "repair_placed_child_refs: no rust run; skipping", LogLevel::Warn);
        return Ok(());
    };
    let records_changed = native::repair_placed_child_refs(owned).map_err(native_err)?;
    env.summary.lock().unwrap_or_else(|e| e.into_inner()).records_warnings += u64::from(records_changed);
    runner.emit_log(LogLevel::Info, &format!("repair_placed_child_refs: records_changed={records_changed}"));
    emit_run_warnings(runner, env.summary, env.run);
    // Needs the terrain cells and the copied placed planes, both of which exist only from here on.
    if env.ctx.source_game == "fo76" {
        native::run_phase(
            owned,
            conversion_native::phase::PhaseId::Fo76WaterFlow,
            DispatchParams {
                mod_path: env.ctx.mod_path.clone(),
                source_extracted_dir: env.ctx.source_data_dir.clone().unwrap_or_default(),
                target_extracted_dir: None,
                target_data_dir: None,
                params: json!({}),
            },
        )
        .map_err(native_err)?;
        // Compares placed actors with the FO76 terrain at the same coordinates, which a moved placement breaks.
        if env.placed_record_position_offset == [0.0; 3] {
            let worlds: Vec<_> = btd_items(env, progress)?
                .iter()
                .map(|item| json!({ "world": target_worldspace_name(env, item), "btd_path": item.btd_path }))
                .collect();
            native::run_phase(
                owned,
                conversion_native::phase::PhaseId::Fo76GroundActors,
                DispatchParams {
                    mod_path: env.ctx.mod_path.clone(),
                    source_extracted_dir: PathBuf::new(),
                    target_extracted_dir: None,
                    target_data_dir: None,
                    params: json!({ "worlds": worlds }),
                },
            )
            .map_err(native_err)?;
        } else {
            runner.emit_log(LogLevel::Info, "fo76_ground_actors: skipped, placed records carry a position offset");
        }
    }
    let catalog = native::run_phase(
        owned,
        conversion_native::phase::PhaseId::EmitLeveledCatalog,
        DispatchParams {
            mod_path: env.ctx.mod_path.clone(),
            source_extracted_dir: PathBuf::new(),
            target_extracted_dir: None,
            target_data_dir: None,
            params: json!({}),
        },
    )
    .map_err(native_err)?;
    runner.emit_log(
        LogLevel::Info,
        &format!("Leveled-list catalog: {} file(s), {} unmapped form(s)", catalog.assets_written, catalog.warnings),
    );
    let total = u64::from(records_changed).max(1);
    finish_progress(runner, progress, total, total);
    Ok(())
}

fn synthesis_phase(
    env: &WorldEnv,
    progress: &mut PhaseProgress,
    label: &str,
    run: impl FnOnce(&OwnedRun) -> UnifiedResult<u32>,
    warn_inline: bool,
) -> UnifiedResult<()> {
    let Some(owned) = env.owned() else {
        skip_progress(env.runner, progress, &format!("{label}: no rust run; skipping"), LogLevel::Warn);
        return Ok(());
    };
    let records_changed = run(owned)?;
    env.runner.emit_log(LogLevel::Info, &format!("{label}: records_changed={records_changed}"));
    if warn_inline {
        emit_run_warnings(env.runner, env.summary, env.run);
    }
    let total = u64::from(records_changed).max(1);
    finish_progress(env.runner, progress, total, total);
    Ok(())
}

pub fn synthesize_encounter_zones(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<()> {
    synthesis_phase(env, progress, "synthesize_encounter_zones", |id| native::synthesize_encounter_zones(id).map_err(native_err), true)
}

pub fn synthesize_sky_regions(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<()> {
    synthesis_phase(env, progress, "synthesize_sky_regions", |id| native::synthesize_sky_regions(id).map_err(native_err), false)
}

/// Non-fatal: a failure logs a warning and counts as zero records changed.
pub fn synthesize_vendor_dialogue(env: &WorldEnv, progress: &mut PhaseProgress) -> UnifiedResult<()> {
    let Some(owned) = env.owned() else {
        skip_progress(env.runner, progress, "synthesize_vendor_dialogue: no rust run; skipping", LogLevel::Warn);
        return Ok(());
    };
    let records_changed = match native::synthesize_vendor_dialogue(owned) {
        Ok(changed) => {
            env.runner.emit_log(LogLevel::Info, &format!("synthesize_vendor_dialogue: records_changed={changed}"));
            changed
        }
        Err(error) => {
            env.runner.emit_log(
                LogLevel::Warn,
                &format!(
                    "synthesize_vendor_dialogue FAILED (non-fatal; converted vendors will lack trade dialogue this run): {}",
                    native_err(error)
                ),
            );
            0
        }
    };
    let total = u64::from(records_changed).max(1);
    finish_progress(env.runner, progress, total, total);
    Ok(())
}

enum SourceHandle {
    Borrowed(u64),
    Opened(OwnedPluginHandle),
}

impl SourceHandle {
    fn open(existing: Option<u64>, source_plugin: &Path, game: &str) -> UnifiedResult<Self> {
        match existing {
            Some(id) => Ok(Self::Borrowed(id)),
            None => OwnedPluginHandle::load(source_plugin, game, None).map(Self::Opened).map_err(native_err),
        }
    }

    fn id(&self) -> u64 {
        match self {
            Self::Borrowed(id) => *id,
            Self::Opened(handle) => handle.id(),
        }
    }
}

/// `conv_world::worldspace_carry` on the held final plugin, or the Build ESP file (saved back when changed) when none is held.
fn carry_worldspaces(source_plugin: &Path, target_plugin_path: &Path, held: Option<u64>, worldspaces: Vec<String>, target_game: &str) -> UnifiedResult<conv_core::engine::Report> {
    let Some(held) = held else {
        let target = OwnedPluginHandle::load(target_plugin_path, target_game, None).map_err(native_err)?;
        let report = native::carry_worldspace_headers(target.id(), source_plugin, worldspaces).map_err(native_err)?;
        if report.total_changed() > 0 {
            // A sibling file: replacing the target while its large mapped handle is open fails on Windows.
            let temp = PathBuf::from(format!("{}.wrldcarry.tmp", target_plugin_path.display()));
            let saved = plugin_handle_save_no_py(target.id(), &temp.to_string_lossy());
            drop(target);
            saved.map_err(native_err)?;
            replace_plugin_with_localized_sidecars(&temp, target_plugin_path).map_err(native_err)?;
        }
        return Ok(report);
    };
    native::carry_worldspace_headers(held, source_plugin, worldspaces).map_err(native_err)
}

/// Best-effort: failures are logged, never raised.
pub fn patch_projected_worldspace_subrecords(env: &WorldEnv, source_plugin: &Path, held_target: Option<u64>, options: WorldBuildOptions) {
    let ctx = env.ctx;
    if !(ctx.source_game.eq_ignore_ascii_case("fo76") && ctx.target_game.eq_ignore_ascii_case("fo4")) {
        return;
    }
    if !(options.build_esp && options.convert_terrain) || !source_vfs::is_file(&source_plugin) {
        return;
    }
    let worldspaces: Vec<String> = fo76_btd_work_items(ctx)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            [&item.options.source_worldspace_editor_id, &item.options.worldspace_editor_id]
                .into_iter()
                .find(|name| !name.is_empty())
                .cloned()
        })
        .collect();
    if worldspaces.is_empty() {
        return;
    }
    let output = ctx.mod_path.join(&ctx.output_plugin_name);
    match carry_worldspaces(source_plugin, &output, held_target, worldspaces, &ctx.target_game) {
        Ok(report) => {
            for rule in &report.rules {
                for line in &rule.diagnostics {
                    env.runner.emit_log(LogLevel::Info, &format!("projected worldspace subrecord carry: {line}"));
                }
                for warning in &rule.warnings {
                    env.runner.emit_log(LogLevel::Warn, &format!("projected worldspace subrecord carry: {warning}"));
                }
            }
        }
        Err(error) => env.runner.emit_log(LogLevel::Warn, &format!("projected worldspace subrecord carry failed: {error}")),
    }
}

pub fn repair_term_marker_parameters_final(
    env: &WorldEnv,
    source_plugin: &Path,
    source_handle: Option<u64>,
    options: WorldBuildOptions,
) -> UnifiedResult<()> {
    let ctx = env.ctx;
    if !(ctx.source_game == "fo76" && ctx.target_game == "fo4" && options.build_esp) {
        return Ok(());
    }
    let output_path = ctx.mod_path.join(&ctx.output_plugin_name);
    if !source_vfs::is_file(&output_path) {
        return Err(UnifiedError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("TERM marker post-build repair could not find {}", output_path.display()),
        )));
    }
    let source = SourceHandle::open(source_handle, source_plugin, &ctx.source_game)?;
    let temp_path = PathBuf::from(format!("{}.termrepair.tmp", output_path.display()));
    let _ = std::fs::remove_file(&temp_path);
    type TermChange = (u32, Option<String>, usize, usize);
    let result = (|| -> UnifiedResult<Vec<TermChange>> {
        let target = OwnedPluginHandle::load(&output_path, &ctx.target_game, None).map_err(native_err)?;
        let changes =
            plugin_handle_repair_term_marker_parameters_from_source_no_py(target.id(), source.id(), false).map_err(native_err)?;
        if !changes.is_empty() {
            plugin_handle_save_no_py(target.id(), &temp_path.to_string_lossy()).map_err(native_err)?;
        }
        drop(target);
        if !changes.is_empty() {
            replace_plugin_with_localized_sidecars(&temp_path, &output_path).map_err(native_err)?;
        }
        let audit = OwnedPluginHandle::load(&output_path, &ctx.target_game, None).map_err(native_err)?;
        let remaining =
            plugin_handle_repair_term_marker_parameters_from_source_no_py(audit.id(), source.id(), true).map_err(native_err)?;
        if !remaining.is_empty() {
            return Err(UnifiedError::Invalid(format!(
                "TERM marker post-build audit found {} unrepaired record(s)",
                remaining.len()
            )));
        }
        Ok(changes)
    })();
    let _ = std::fs::remove_file(&temp_path);
    let changes = result?;
    env.runner.emit_log(
        LogLevel::Info,
        &format!(
            "TERM marker post-build repair: modified={} removed={} inserted={} audit_modified=0",
            changes.len(),
            changes.iter().map(|c| c.2).sum::<usize>(),
            changes.iter().map(|c| c.3).sum::<usize>()
        ),
    );
    Ok(())
}
