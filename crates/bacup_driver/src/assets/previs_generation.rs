//! Planning, scene construction, the visibility solve, tome encoding and CELL metadata all run in `previs_native`;
//! nothing from the Creation Kit is loaded. Each cluster is solved as soon as it is planned, and only its tome is
//! written. Clusters outside the verified subset are skipped and reported.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use previs_native::jobs::StageJobs;
use previs_native::metadata::CellStamps;
use previs_native::plugin::Plugin;
use previs_native::precombine_stage::IndexResources;
use serde_json::json;

use super::precombine_generation::{LogFn, ProgressFn, stamp_date};
use crate::api::LogLevel;
use crate::util::stage_progress::stage_progress;

pub struct PrevisRequest {
    pub plugin_path: PathBuf,
    pub mod_data_dir: PathBuf,
    pub master_dirs: Vec<PathBuf>,
    pub loose_roots: Vec<PathBuf>,
    pub archives: Vec<PathBuf>,
    pub work_dir: PathBuf,
    pub worlds: Vec<String>,
    pub interiors: bool,
    /// `None`: the native default of half the logical CPUs.
    pub workers: Option<usize>,
    /// Leave exterior CELLs out when previs rewrites the index (see `PrecombineRequest`).
    pub interior_cdx_only: bool,
    /// Keep exterior rows in `<stem>.cdx` (see `PrecombineRequest`).
    pub single_cdx: bool,
    pub index_resources: Option<IndexResources>,
    /// Read the plugin from this file (precombine's stamped copy); `plugin_path` names it.
    pub read_from: Option<PathBuf>,
    /// Only these CELLs' clusters (raw FormIDs); the rest of the plugin is context.
    pub cells: Option<Vec<u32>>,
    /// Object IDs of own CELLs to leave out (Starfield space cells).
    pub skip_own_cells: Vec<u32>,
    /// Voxelize occluders and label blocks on the GPU (byte-identical; CPU fallback).
    pub gpu_occupancy: bool,
    /// Stamp CELLs with [`previs_native::metadata::CONVERSION_GENERATION_DATE`] instead of today.
    pub fixed_conversion_date: bool,
}

impl PrevisRequest {
    pub fn new(plugin_path: PathBuf, mod_data_dir: PathBuf, work_dir: PathBuf) -> Self {
        Self {
            plugin_path,
            mod_data_dir,
            master_dirs: Vec::new(),
            loose_roots: Vec::new(),
            archives: Vec::new(),
            work_dir,
            worlds: Vec::new(),
            interiors: true,
            workers: None,
            interior_cdx_only: false,
            single_cdx: false,
            index_resources: None,
            read_from: None,
            cells: None,
            skip_own_cells: Vec::new(),
            gpu_occupancy: false,
            fixed_conversion_date: false,
        }
    }
}

#[derive(Default)]
pub struct PrevisResult {
    pub generated: usize,
    pub stamped: usize,
    pub failed: Vec<(String, String)>,
    pub skipped_unsupported: usize,
    pub skipped_invalid: usize,
    pub patched_cells: usize,
    pub report_path: PathBuf,
    pub stamps: CellStamps,
    pub source: Option<Plugin>,
}

/// Removes `Vis\<plugin>` trees from the mod data dir; returns how many.
pub fn remove_existing_vis(mod_data_dir: &Path, plugin_name: &str) -> Result<usize, String> {
    let mut removed = 0;
    let vis_dirs = std::fs::read_dir(mod_data_dir)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| source_vfs::is_dir(&p) && p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == "vis")).collect::<Vec<_>>())
        .unwrap_or_default();
    for vis_dir in vis_dirs {
        for candidate in crate::util::named_fs::read_dir(&vis_dir).map_err(|e| e.to_string())?.filter_map(Result::ok).map(|e| e.path()) {
            if source_vfs::is_dir(&candidate) && candidate.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == plugin_name.to_lowercase()) {
                std::fs::remove_dir_all(&candidate).map_err(|e| format!("{}: {e}", candidate.display()))?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}

fn paths_json(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| p.display().to_string()).collect()
}

/// Returns the CELL stamps for every verified cluster; the plugin itself is not written.
pub fn generate_previs(
    request: &mut PrevisRequest,
    jobs: StageJobs<'_>,
    log: LogFn<'_>,
    progress: Option<ProgressFn<'_>>,
) -> Result<PrevisResult, String> {
    let plugin_name = request.plugin_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let removed = remove_existing_vis(&request.mod_data_dir, &plugin_name)?;
    super::precombine_generation::forget_removed_outputs(jobs.sink, &request.plugin_path);
    if removed > 0 {
        log(LogLevel::Info, &format!("previs: removed {removed} stale Vis tree(s)"));
    }
    let scene_dir = request.work_dir.join("scenes");
    let mut plan_request: previs_native::stage::PlanRequest = serde_json::from_value(json!({
        "plugin": request.plugin_path.display().to_string(),
        "master_dirs": paths_json(&request.master_dirs),
        "loose_roots": paths_json(&request.loose_roots),
        "archives": paths_json(&request.archives),
        "scene_dir": scene_dir.display().to_string(),
        "worlds": request.worlds,
        "interiors": request.interiors,
        "accept_reference_layer": false,
        "solve_into": request.mod_data_dir.display().to_string(),
        "interior_cdx_only": request.interior_cdx_only,
        "single_cdx": request.single_cdx,
        "cells": request.cells,
        "skip_own_cells": request.skip_own_cells,
        "gpu_occupancy": request.gpu_occupancy,
    }))
    .map_err(|e| e.to_string())?;
    plan_request.read_from = request.read_from.clone();
    if let Some(progress) = progress {
        progress(0, 1, "Planning and solving visibility clusters");
    }
    log(LogLevel::Info, "previs: loading the plugin and solving visibility clusters");
    let report_progress = Mutex::new(stage_progress(
        |level, message: &str| log(level, message),
        progress.map(|p| move |done: usize, total: usize, item: &str| p(done, total, item)),
        "previs",
        "clusters",
        "Solving visibility clusters",
        Duration::from_secs(60),
    ));
    let native_progress = previs_native::throttled_progress(Duration::from_secs(1), |_, done, total| (report_progress.lock().unwrap())(done, total));
    let resources = request.index_resources.take();
    let pool = previs_native::worker_pool(request.workers);
    let prepared = pool
        .install(|| {
            previs_native::generation::prepare_with(
                &plan_request,
                &jobs,
                &request.work_dir.join("previs_plan.json"),
                &request.work_dir.join("previs_timing.json"),
                &|d, t| native_progress("", d, t),
                resources,
            )
        })
        .map_err(|e| e.to_string())?;
    if let Some(progress) = progress {
        progress(1, 1, "Stamping previs cells");
    }
    log(LogLevel::Info, "previs: stamping CELLs and rewriting the precombine index");
    let date = stamp_date(request.fixed_conversion_date)?;
    let patch = pool.install(|| prepared.finalize_patch(date)).map_err(|e| e.to_string())?;
    let summary = patch.summary;
    let result = PrevisResult {
        generated: summary.generated,
        stamped: summary.stamped,
        failed: summary.failed,
        skipped_unsupported: summary.skipped_unsupported,
        skipped_invalid: summary.skipped_invalid,
        patched_cells: summary.patched_cells,
        report_path: summary.report_path,
        stamps: patch.stamps,
        source: Some(patch.source),
    };
    for warning in &summary.warnings {
        log(LogLevel::Warn, warning);
    }
    log(
        LogLevel::Info,
        &format!(
            "previs: {} cluster(s) solved, {} stamp-only, {} outside the verified subset (details: {})",
            result.generated,
            result.stamped,
            result.skipped_unsupported,
            result.report_path.display()
        ),
    );
    log(LogLevel::Info, &format!("previs: timings: {}", summary.timing_path.display()));
    if let Some(index) = &summary.index {
        log(
            LogLevel::Info,
            &format!("previs: precombine index {} lists {}/{} CELL(s) with a UVD", index.cdx_relative_path, index.cells_with_visibility, index.cells),
        );
        if let Some(exterior) = &index.exterior_cdx_relative_path {
            log(LogLevel::Info, &format!("previs: exterior rows in {exterior} (read by Tales)"));
        }
    }
    let _ = std::fs::remove_dir_all(&scene_dir);
    log(
        LogLevel::Info,
        &format!("previs: generated {} UVD(s), stamped {} CELL(s), {} solve failure(s)", result.generated, result.patched_cells, result.failed.len()),
    );
    Ok(result)
}
