//! Each function is the body of one record phase; the caller picks the phase number and decides if an error aborts.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use conversion_native::api::run as native_run;
use conversion_native::api::sinks::sink_register_sidecar;
use conversion_native::phase::{DispatchParams, PhaseId, PhaseReport};
use conversion_native::run::OwnedRun;
use conversion_native::terrain_textures::manifest::TerrainTextureJob;
use serde_json::{Value, json};
use terrain_native::water_scan::{WaterScanOptions, write_water_manifest as write_water_scan};

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::model::models::{AssetRef, ConversionContext};
use crate::pipeline::terrain::{
    WaterManifestRequest, btd4_verification_log, fo76_btd_work_items, grass_assets_from_manifest, plan_native_run,
    skip_message,
};
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::{RecordPhase, Runner};
use crate::unified::timing::record_timing;

/// Starfield worldspaces converted per phase call. Fixed rather than taken from the worker count, so a run's batches, and
/// with them its output, are the same on every machine. Built cells wait in memory until their batch is imported.
const STARFIELD_WORLDSPACE_BATCH: usize = 32;

/// Everything one record phase needs. `phase` is `None` when the run was never created: the phase then logs a
/// warning and skips.
pub struct PhaseEnv<'a> {
    pub phase: Option<&'a RecordPhase<'a>>,
    pub runner: &'a Runner<'a>,
    pub ctx: &'a UnifiedCtx,
    /// Set by the asset track on a wave failure; checked before every phase.
    pub asset_track_failed: Option<&'a AtomicBool>,
}

pub fn native_err(err: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(err.to_string())
}

pub fn dispatch_params(mod_path: &Path, source_extracted_dir: &Path, params: Value) -> DispatchParams {
    DispatchParams {
        mod_path: mod_path.to_path_buf(),
        source_extracted_dir: source_extracted_dir.to_path_buf(),
        target_extracted_dir: None,
        target_data_dir: None,
        params,
    }
}

pub fn interior_params(carry_previs: bool) -> Value {
    json!({"carry_previs": carry_previs})
}

pub fn graft_params(prior_plugin_path: &Path) -> Value {
    json!({"prior_plugin_path": prior_plugin_path.display().to_string()})
}

impl PhaseEnv<'_> {
    pub(crate) fn guard(&self, label: &str) -> UnifiedResult<()> {
        if self.asset_track_failed.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            return Err(UnifiedError::AssetTrack(format!(
                "asset track failed \u{2014} aborting record track before {label}"
            )));
        }
        Ok(())
    }

    pub(crate) fn native(
        &self,
        phase_no: i32,
        label: &str,
        native_phase: PhaseId,
        dispatch: DispatchParams,
    ) -> UnifiedResult<PhaseReport> {
        self.guard(label)?;
        let phase = self.phase.ok_or_else(|| UnifiedError::Invalid(format!("{}: no rust run", native_phase.name())))?;
        phase.run_phase_with_ctx(self.ctx, phase_no, label, native_phase, dispatch)
    }

    pub(crate) fn skipped(&self, phase_no: i32, label: &str, warning: &str) -> UnifiedResult<()> {
        self.no_run_phase(phase_no, label, |_| {
            self.runner.emit_log(LogLevel::Warn, warning);
            Ok(())
        })
    }

    /// A phase run with no native run to drain: events and the timing row only.
    /// The body may set `progress.status` to `Error` to report a failure without raising.
    fn no_run_phase(
        &self,
        phase_no: i32,
        label: &str,
        body: impl FnOnce(&mut PhaseProgress) -> UnifiedResult<()>,
    ) -> UnifiedResult<()> {
        self.guard(label)?;
        if self.runner.is_cancelled() {
            return Err(UnifiedError::Cancelled(format!("conversion cancelled before {label}")));
        }
        let started = Instant::now();
        let mut progress = PhaseProgress {
            phase: phase_no,
            phase_name: label.to_string(),
            status: PhaseStatus::Running,
            ..Default::default()
        };
        self.runner.emit_phase_start(&progress);
        let outcome = body(&mut progress);
        progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
        if let Err(err) = &outcome {
            progress.error = Some(err.message());
            self.runner.emit_log(LogLevel::Error, &format!("{label} failed: {}", err.message()));
        }
        if outcome.is_err() || progress.status == PhaseStatus::Error {
            progress.status = PhaseStatus::Error;
        } else {
            progress.status = PhaseStatus::Completed;
        }
        let status = if progress.status == PhaseStatus::Error { "error" } else { "completed" };
        let fields = [("phase", json!(phase_no)), ("phase_name", json!(label)), ("status", json!(status))];
        record_timing(self.ctx, label, progress.elapsed_seconds.unwrap_or(0.0), &fields);
        self.runner.emit_phase_complete(&progress);
        outcome.map_err(|err| UnifiedError::Phase { label: label.to_string(), msg: err.message() })
    }

    fn body_phase(
        &self,
        phase_no: i32,
        label: &str,
        body: impl FnOnce(&mut PhaseProgress) -> UnifiedResult<()>,
    ) -> UnifiedResult<()> {
        match self.phase {
            Some(phase) => {
                self.guard(label)?;
                phase.run_body_with_ctx(self.ctx, phase_no, label, body)
            }
            None => self.no_run_phase(phase_no, label, body),
        }
    }

    /// Returns `(added, dropped, warnings)`.
    pub(crate) fn fold_report(&self, report: &PhaseReport) -> (u32, u32, u32) {
        let (added, dropped, warnings) = (report.records_added, report.records_dropped, report.warnings);
        let mut summary = self.ctx.summary.lock().unwrap_or_else(|e| e.into_inner());
        summary.records_translated += u64::from(added);
        summary.records_warnings += u64::from(warnings) + u64::from(dropped);
        (added, dropped, warnings)
    }

    fn counts_phase(
        &self,
        phase_no: i32,
        label: &str,
        native_phase: PhaseId,
        log_prefix: &str,
        params: Value,
        mod_path: &Path,
    ) -> UnifiedResult<()> {
        let Some(phase) = self.phase else {
            return self.skipped(phase_no, label, &format!("{}: no rust run; skipping", native_phase.name()));
        };
        self.body_phase(phase_no, label, |progress| {
            let dispatch = dispatch_params(mod_path, Path::new(""), params);
            let report = native_run::run_phase(phase.run.owned(), native_phase, dispatch).map_err(native_err)?;
            let (added, dropped, warnings) = self.fold_report(&report);
            self.runner.emit_log(
                LogLevel::Info,
                &format!("{log_prefix}: records_added={added} records_dropped={dropped} warnings={warnings}"),
            );
            set_item_counts(progress, added, dropped, warnings);
            Ok(())
        })
    }

    pub fn emit_projected_navmeshes(&self, phase_no: i32) -> UnifiedResult<()> {
        self.counts_phase(
            phase_no,
            "Emit Projected NavMeshes",
            PhaseId::EmitProjectedNavmeshes,
            "emit_projected_navmeshes",
            json!({}),
            &self.ctx.mod_path,
        )
    }

    /// "Graft Terrain + Navmesh (reuse)": `--re-use-land`.
    pub fn graft_terrain_navmesh(&self, phase_no: i32, prior_plugin_path: &Path) -> UnifiedResult<()> {
        self.counts_phase(
            phase_no,
            "Graft Terrain + Navmesh (reuse)",
            PhaseId::GraftTerrain,
            "graft_terrain (reuse)",
            graft_params(prior_plugin_path),
            &self.ctx.mod_path,
        )
    }

    /// The native phase gets an empty `mod_path`.
    pub fn convert_interior_cells(&self, phase_no: i32, carry_previs: bool) -> UnifiedResult<()> {
        self.counts_phase(
            phase_no,
            "Convert Interior Cells",
            PhaseId::ConvertInteriorCells,
            "convert_interior_cells",
            interior_params(carry_previs),
            Path::new(""),
        )
    }

    /// Drains the run's warnings itself: the native stats line is logged at INFO, every other warning at WARN and counted.
    pub fn rebuild_projected_navi(&self, phase_no: i32) -> UnifiedResult<()> {
        let label = "Rebuild Projected NAVI";
        let Some(phase) = self.phase else {
            return self.skipped(phase_no, label, "rebuild_projected_navi: no rust run; skipping");
        };
        self.body_phase(phase_no, label, |progress| {
            let dispatch = dispatch_params(&self.ctx.mod_path, Path::new(""), json!({}));
            let report =
                native_run::run_phase(phase.run.owned(), conversion_native::phase::PhaseId::RebuildProjectedNavi, dispatch).map_err(native_err)?;
            let (added, dropped, warnings) = self.fold_report(&report);
            let drained = native_run::drain_warnings(phase.run.owned()).unwrap_or_default();
            let (stats, others): (Vec<_>, Vec<_>) =
                drained.into_iter().partition(|warning| warning.starts_with("rebuild_projected_navi: "));
            for warning in &others {
                self.runner.emit_log(LogLevel::Warn, warning);
            }
            if !others.is_empty() {
                self.ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).records_warnings += others.len() as u64;
            }
            match stats.last() {
                Some(message) => self.runner.emit_log(LogLevel::Info, message),
                None => self.runner.emit_log(
                    LogLevel::Info,
                    &format!("rebuild_projected_navi: records_added={added} records_dropped={dropped} warnings={warnings}"),
                ),
            }
            set_item_counts(progress, added, dropped, warnings);
            Ok(())
        })
    }

    /// One phase envelope around every BTD worldspace. Grass refs the phase queues are appended to `assets`.
    pub fn convert_terrain(
        &self,
        phase_no: i32,
        conv: &ConversionContext,
        shared_asset_conversion: bool,
        assets: &mut Vec<AssetRef>,
    ) -> UnifiedResult<()> {
        self.body_phase(phase_no, "Convert Terrain", |progress| {
            let source = conv.source_game.to_lowercase();
            if let Some((level, message)) = skip_message(&source) {
                self.runner.emit_log(if level == "WARN" { LogLevel::Warn } else { LogLevel::Info }, &message);
                return Ok(());
            }
            let items = match fo76_btd_work_items(conv) {
                Ok(items) => items,
                Err(err) => {
                    self.runner.emit_log(LogLevel::Error, &err.to_string());
                    return Err(UnifiedError::Invalid(err.to_string()));
                }
            };
            let upper = conv.source_game.to_uppercase();
            if items.is_empty() {
                self.runner.emit_log(
                    LogLevel::Warn,
                    &format!("convert_terrain: {upper} source but no BTD path configured; skipping"),
                );
                return Ok(());
            }
            let Some(phase) = self.phase else {
                self.runner.emit_log(
                    LogLevel::Error,
                    &format!("convert_terrain: {upper} BTD conversion requires a native ConversionRun context"),
                );
                progress.status = PhaseStatus::Error;
                return Ok(());
            };
            let total = items.len() as u64;
            let mut done = 0;
            for batch in items.chunks(if source == "starfield" { STARFIELD_WORLDSPACE_BATCH } else { 1 }) {
                let mut plans = Vec::with_capacity(batch.len());
                for item in batch {
                    let plan = match plan_native_run(conv, item, shared_asset_conversion) {
                        Ok(plan) => plan,
                        Err(err) => {
                            self.runner.emit_log(LogLevel::Error, &err.to_string());
                            progress.status = PhaseStatus::Error;
                            return Ok(());
                        }
                    };
                    if let Some(request) = &plan.water_manifest {
                        write_water_manifest(request)?;
                    }
                    plans.push(plan);
                }
                let Some(first) = plans.first() else { continue };
                if shared_asset_conversion && first.params.get("populate_grass_assets") == Some(&Value::Bool(true)) {
                    self.runner.emit_log(
                        LogLevel::Info,
                        "convert_terrain: grass asset conversion delegated to shared asset phases",
                    );
                }
                let names = batch.iter().map(|item| item.worldspace_editor_id.as_str()).collect::<Vec<_>>().join(", ");
                self.runner.emit_log(
                    LogLevel::Info,
                    &format!("convert_terrain: running {upper} BTD -> FO4 LAND (native) for {names} in {}", conv.output_plugin_name),
                );
                let params = if source == "starfield" {
                    json!({"worldspaces": plans.iter().map(|plan| &plan.params).collect::<Vec<_>>()})
                } else {
                    Value::Object(first.params.clone())
                };
                let dispatch = dispatch_params(&conv.mod_path, Path::new(&first.source_extracted_dir), params);
                let report =
                    native_run::run_phase(phase.run.owned(), conversion_native::phase::PhaseId::ConvertTerrain, dispatch).map_err(native_err)?;
                for (item, plan) in batch.iter().zip(&plans) {
                    let timing_path = plan.debug_output_dir.join("terrain_timing.json");
                    if source != "starfield" && source_vfs::is_file(&timing_path) {
                        self.runner
                            .emit_log(LogLevel::Info, &format!("convert_terrain: timing_report={}", timing_path.display()));
                    }
                    if !plan.btd4_output_path.is_empty() {
                        let report_path =
                            plan.debug_output_dir.join(format!("btd4_verify_{}.json", item.worldspace_editor_id));
                        let (level, message) = btd4_verification_log(&report_path);
                        self.runner.emit_log(if level == "WARN" { LogLevel::Warn } else { LogLevel::Info }, &message);
                    }
                    if shared_asset_conversion {
                        let added =
                            grass_assets_from_manifest(assets, &plan.debug_output_dir.join("texture_manifest.json"));
                        if !added.is_empty() {
                            self.runner.emit_log(
                                LogLevel::Info,
                                &format!("convert_terrain: queued {} grass asset refs for shared asset phases", added.len()),
                            );
                        }
                        assets.extend(added);
                    }
                }
                self.runner.emit_log(LogLevel::Info, &format!("convert_terrain: records_added={}", report.records_added));
                done += batch.len() as u64;
                progress.total_items = total;
                progress.completed_items = done;
                progress.status = PhaseStatus::Completed;
                self.runner.emit_item_progress(progress);
            }
            Ok(())
        })
    }
}

fn set_item_counts(progress: &mut PhaseProgress, added: u32, dropped: u32, warnings: u32) {
    progress.total_items = u64::from(added + dropped + warnings).max(1);
    progress.completed_items = progress.total_items;
}

/// A no-op without a source worldspace authoring dir.
fn write_water_manifest(request: &WaterManifestRequest) -> UnifiedResult<()> {
    if request.source_worldspace_authoring_dir.is_empty() || request.output_manifest_path.is_empty() {
        return Ok(());
    }
    write_water_scan(WaterScanOptions {
        source_worldspace_authoring_dir: request.source_worldspace_authoring_dir.clone(),
        output_manifest_path: request.output_manifest_path.clone(),
    })
    .map(|_| ())
    .map_err(native_err)
}

/// `owned` is `None` when the record run does not exist.
pub fn harvest_terrain_products(
    owned: Option<&OwnedRun>,
    sink_id: Option<u64>,
    mod_path: &Path,
    runner: &Runner,
) -> UnifiedResult<Vec<TerrainTextureJob>> {
    let mut jobs = Vec::new();
    if let Some(owned) = owned {
        jobs = native_run::terrain_texture_jobs(owned)
            .map_err(|_| UnifiedError::Native("Failed to transfer LAND texture jobs to textures_v2".into()))?;
        runner.emit_log(LogLevel::Info, &format!("Queued {} LAND texture bundle(s) for textures_v2", jobs.len()));
    }
    if let Some(sink_id) = sink_id {
        for name in btd4_sidecars(&mod_path.join("Terrain")) {
            sink_register_sidecar(sink_id, &format!("Terrain/{name}")).map_err(native_err)?;
        }
    }
    Ok(jobs)
}

/// Sorted `*.btd4` file names directly under `terrain_dir`; empty when it is not a directory.
pub fn btd4_sidecars(terrain_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(terrain_dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("btd4")))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}
