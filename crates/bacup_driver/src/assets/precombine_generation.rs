//! Planning, group NIF construction, the shipped `<stem> - Geometry.csg`, its `<stem>.cdx` index and the CELL
//! metadata all run in `previs_native`. The CSG and CDX are plugin sidecars written beside the plugin, never into
//! the archived `data` tree. Only the interior STAT/SCOL subset verified byte-for-byte against CK is combined;
//! every other CELL is skipped and reported.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::Datelike;
use previs_native::jobs::StageJobs;
use previs_native::metadata::CellStamps;
use previs_native::plugin::Plugin;
use previs_native::precombine_stage::{IndexReport, IndexResources};
use serde_json::json;

use crate::api::LogLevel;
use crate::util::stage_progress::stage_progress;

pub type LogFn<'a> = &'a (dyn Fn(LogLevel, &str) + Sync);
/// `progress(done, total, item)`.
pub type ProgressFn<'a> = &'a (dyn Fn(usize, usize, &str) + Sync);

#[derive(Clone, Debug)]
pub struct PrecombineRequest {
    pub plugin_path: PathBuf,
    pub mod_data_dir: PathBuf,
    pub master_dirs: Vec<PathBuf>,
    pub loose_roots: Vec<PathBuf>,
    pub archives: Vec<PathBuf>,
    pub work_dir: PathBuf,
    /// `None`: the native default of half the logical CPUs.
    pub workers: Option<usize>,
    /// Leave exterior CELLs out of the index. By default their rows go to `<stem> - Exterior.cdx` (Tales loads it into its
    /// own index): FO4's single index of about 7.4M rows would overflow on Appalachia's exterior rows and crash the game.
    pub interior_cdx_only: bool,
    /// Keep exterior rows in `<stem>.cdx`: worlds far smaller than Appalachia fit the game's index.
    pub single_cdx: bool,
    /// Only these CELLs (raw FormIDs); stamps on the others are kept.
    pub cells: Option<Vec<u32>>,
    /// Object IDs of own CELLs to leave out (Starfield space cells).
    pub skip_own_cells: Vec<u32>,
    /// Stamp CELLs with [`previs_native::metadata::CONVERSION_GENERATION_DATE`] instead of today.
    pub fixed_conversion_date: bool,
}

#[derive(Default)]
pub struct PrecombineResult {
    pub cells: usize,
    pub groups: usize,
    pub patched_cells: usize,
    /// Other stamped CELLs whose stale precombine/previs stamps were removed.
    pub cleared_cells: usize,
    pub excluded_references: usize,
    pub skipped_unsupported: usize,
    pub skipped_invalid: Vec<String>,
    pub report_path: PathBuf,
    pub timing_path: PathBuf,
    pub index: Option<IndexReport>,
    pub index_resources: Option<IndexResources>,
    /// The CELL stamps for the ESM writer, the plugin they apply to, and a stamped copy of it
    /// for previs (`None` when nothing was stamped; the caller deletes it).
    pub stamps: CellStamps,
    pub source: Option<Plugin>,
    pub stamped: Option<PathBuf>,
}

fn is_dir_named(path: &Path, name: &str) -> bool {
    source_vfs::is_dir(&path) && path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name)
}

fn child_dirs_named(parent: &Path, name: &str) -> Vec<PathBuf> {
    std::fs::read_dir(parent)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| is_dir_named(p, name)).collect())
        .unwrap_or_default()
}

fn remove_generated(path: &Path) -> Result<(), String> {
    previs_native::cleanup::remove_generated_directory(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Removes the plugin's earlier `Meshes\PreCombined\<plugin>` and `Vis\<plugin>` trees and its
/// sidecar files; returns how many were removed.
pub fn remove_existing_precombines(mod_data_dir: &Path, plugin_path: &Path) -> Result<usize, String> {
    let plugin_name = plugin_path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let stem = plugin_path.file_stem().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut removed = 0;
    for meshes in child_dirs_named(mod_data_dir, "meshes") {
        for combined in child_dirs_named(&meshes, "precombined") {
            for candidate in crate::util::named_fs::read_dir(&combined).map_err(|e| e.to_string())?.filter_map(Result::ok).map(|e| e.path()) {
                if is_dir_named(&candidate, &plugin_name) {
                    remove_generated(&candidate)?;
                    removed += 1;
                }
            }
        }
    }
    // Stamping clears every previs stamp, so earlier UVDs are orphaned.
    for vis in child_dirs_named(mod_data_dir, "vis") {
        for candidate in crate::util::named_fs::read_dir(&vis).map_err(|e| e.to_string())?.filter_map(Result::ok).map(|e| e.path()) {
            if is_dir_named(&candidate, &plugin_name) {
                remove_generated(&candidate)?;
                removed += 1;
            }
        }
    }
    let stale = [format!("{stem} - geometry.csg"), format!("{stem} - geometry.psg"), format!("{stem}.cdx"), format!("{stem} - exterior.cdx")];
    let mut directories = vec![mod_data_dir.to_path_buf()];
    if plugin_path.parent().is_some_and(|parent| parent != mod_data_dir) {
        directories.push(plugin_path.parent().unwrap().to_path_buf());
    }
    for directory in directories.iter().filter(|d| source_vfs::is_dir(&d)) {
        for candidate in crate::util::named_fs::read_dir(directory).map_err(|e| e.to_string())?.filter_map(Result::ok).map(|e| e.path()) {
            let name = candidate.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if source_vfs::is_file(&candidate) && stale.contains(&name) {
                crate::util::named_fs::remove_file(&candidate).map_err(|e| e.to_string())?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}

pub(super) fn stamp_date(fixed_conversion_date: bool) -> Result<u16, String> {
    if fixed_conversion_date {
        return Ok(previs_native::metadata::CONVERSION_GENERATION_DATE);
    }
    let today = chrono::Local::now().date_naive();
    previs_native::metadata::pack_generation_date(today.year(), today.month(), today.day()).map_err(|e| e.to_string())
}

fn paths_json(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| p.display().to_string()).collect()
}

/// Forgets the sink's receipts under the plugin's precombined and Vis folders, which
/// [`remove_existing_precombines`] deleted.
pub fn forget_removed_outputs(sink: &regen_core::Sink, plugin_path: &Path) {
    let plugin = plugin_path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let prefixes = [format!("meshes/precombined/{plugin}/"), format!("vis/{plugin}/")];
    for receipt in sink.receipts() {
        if prefixes.iter().any(|prefix| receipt.path.key().starts_with(prefix.as_str())) {
            sink.forget(&receipt.path);
        }
    }
}

/// Returns the CELL stamps for every verified CELL; the plugin itself is not written.
pub fn generate_precombines(
    request: &PrecombineRequest,
    jobs: StageJobs<'_>,
    log: LogFn<'_>,
    progress: Option<ProgressFn<'_>>,
) -> Result<PrecombineResult, String> {
    let cleanup_started = std::time::Instant::now();
    let removed = remove_existing_precombines(&request.mod_data_dir, &request.plugin_path)?;
    forget_removed_outputs(jobs.sink, &request.plugin_path);
    if removed > 0 {
        log(LogLevel::Info, &format!("precombine: removed {removed} stale precombined output(s) in {:.3}s", cleanup_started.elapsed().as_secs_f64()));
    }
    if let Some(progress) = progress {
        progress(0, 0, "Building precombined meshes");
    }
    let cell_progress = Mutex::new((0usize, 0usize));
    let report_progress = Mutex::new(stage_progress(
        |level, message: &str| log(level, message),
        progress.map(|p| move |done: usize, total: usize, item: &str| p(done, total, item)),
        "precombine",
        "CELLs",
        "Building precombined meshes",
        Duration::from_secs(60),
    ));
    let native_progress = previs_native::throttled_progress(Duration::from_secs(1), |_, done, total| {
        *cell_progress.lock().unwrap() = (done, total);
        (report_progress.lock().unwrap())(done, total);
    });

    let report_path = request.work_dir.join("precombine_report.json");
    let timing_path = request.work_dir.join("precombine_timing.json");
    log(LogLevel::Info, "precombine: loading the plugin and building precombined meshes");
    let native_request: previs_native::precombine_stage::PrecombineRequest = serde_json::from_value(json!({
        "plugin": request.plugin_path.display().to_string(),
        "master_dirs": paths_json(&request.master_dirs),
        "loose_roots": paths_json(&request.loose_roots),
        "archives": paths_json(&request.archives),
        "output_dir": request.mod_data_dir.display().to_string(),
        "interior_cdx_only": request.interior_cdx_only,
        "single_cdx": request.single_cdx,
        "cells": request.cells,
        "skip_own_cells": request.skip_own_cells,
    }))
    .map_err(|e| e.to_string())?;
    let pool = previs_native::worker_pool(request.workers);
    let prepared = pool
        .install(|| previs_native::precombine_generation::prepare_with(&native_request, &jobs, &report_path, &timing_path, &|d, t| native_progress("", d, t)))
        .map_err(|e| e.to_string())?;

    let (done, total) = *cell_progress.lock().unwrap();
    if let Some(progress) = progress {
        progress(done, total, "Stamping CELL precombine data");
    }
    log(LogLevel::Info, "precombine: stamping CELLs and writing the precombine index");
    let date = stamp_date(request.fixed_conversion_date)?;
    let patch = pool.install(|| prepared.finalize_patch(date)).map_err(|e| e.to_string())?;
    let (summary, resources) = (patch.summary, patch.resources);
    let result = PrecombineResult {
        cells: summary.cells,
        groups: summary.groups,
        patched_cells: summary.patched_cells,
        cleared_cells: summary.cleared_cells,
        excluded_references: summary.excluded_references,
        skipped_unsupported: summary.skipped_unsupported,
        skipped_invalid: summary.skipped_invalid,
        report_path: summary.report_path,
        timing_path: summary.timing_path,
        index: summary.index,
        index_resources: Some(resources),
        stamps: patch.stamps,
        source: Some(patch.source),
        stamped: patch.stamped,
    };
    for reason in &result.skipped_invalid {
        log(LogLevel::Warn, &format!("precombine: invalid input skipped: {reason}"));
    }
    if let Some(progress) = progress {
        progress(done, total, "");
    }
    log(
        LogLevel::Info,
        &format!(
            "precombine: combined {} CELL(s) into {} group(s), stamped {} (cleared stale stamps on {}), {} CELL(s) outside the verified subset (details: {})",
            result.cells,
            result.groups,
            result.patched_cells,
            result.cleared_cells,
            result.skipped_unsupported,
            result.report_path.display()
        ),
    );
    Ok(result)
}
