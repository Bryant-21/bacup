//! The merge is `conversion::api::run::merge_sources`; this module builds its options and moves the outputs.

use std::path::{Path, PathBuf};

use conversion_native::merge_sources::merged_ids::NEXT_REGISTRY_FILE;
use conversion_native::merge_sources::{MergeOptions, MergeReport};
use mk_build::fsutil::move_archive;

use crate::model::source_pairs::SourcePair;
use crate::regen::RegenError;

const MERGE_REPORT_NAME: &str = "merge_report.json";

pub fn resolve_source_plugins(
    plugin_names: &[String],
    data_dir: Option<&Path>,
    extracted_dir: &Path,
) -> Result<Vec<PathBuf>, RegenError> {
    let mut sources = Vec::with_capacity(plugin_names.len());
    for name in plugin_names {
        let mut checked = Vec::new();
        if let Some(dir) = data_dir {
            let path = dir.join(name);
            if source_vfs::is_file(&path) {
                sources.push(path);
                continue;
            }
            checked.push(path);
        }
        let extracted = extracted_dir.join(name);
        if source_vfs::is_file(&extracted) {
            sources.push(extracted);
            continue;
        }
        checked.push(extracted);
        let checked = checked.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(", ");
        return Err(RegenError::NotFound(format!("missing source plugin {name}; checked {checked}")));
    }
    Ok(sources)
}

pub struct MergeStageInputs<'a> {
    pub primary_paths: &'a [PathBuf],
    pub work_dir: &'a Path,
    pub source_strings_dir: Option<&'a Path>,
    /// Already clamped by the caller with the invariant worker count.
    pub conversion_workers: usize,
    /// Where the merge writes `source_id_map.json`; `None` skips it.
    pub source_id_map_path: Option<&'a Path>,
    /// The pair rules stamp written into `source_id_map.json` (fnv:fo4; fo3:fo4 checks it).
    pub pair_rules: Option<&'a str>,
    /// Source records a converted master provides (fo3:fo4 retargets): (source plugin, source local id).
    pub dropped_source_records: &'a [(String, u32)],
}

pub fn merge_stage_options(pair: &SourcePair, inputs: &MergeStageInputs) -> Result<MergeOptions, RegenError> {
    let merge = pair
        .merge
        .as_ref()
        .ok_or_else(|| RegenError::Invalid(format!("source pair {:?} has no merge stage", pair.pair_id.as_str())))?;
    Ok(MergeOptions {
        primary_paths: inputs.primary_paths.to_vec(),
        output_path: inputs.work_dir.join(merge.merged_name),
        report_path: Some(inputs.work_dir.join(MERGE_REPORT_NAME)),
        game: pair.source_game.to_owned(),
        source_strings_dir: inputs.source_strings_dir.filter(|dir| source_vfs::is_dir(&dir)).map(Path::to_path_buf),
        conversion_workers: Some(inputs.conversion_workers),
        dlc_id_slots: merge.dlc_id_slots.iter().map(|&(name, slot)| (name.to_owned(), slot)).collect(),
        source_id_map_path: inputs.source_id_map_path.map(Path::to_path_buf),
        pair_rules: inputs.pair_rules.map(str::to_owned),
        dropped_source_records: inputs.dropped_source_records.to_vec(),
        variant_swaps: merge
            .variant_swaps
            .iter()
            .map(|&(variant, variant_local, original, original_local)| {
                (variant.to_owned(), variant_local, original.to_owned(), original_local)
            })
            .collect(),
    })
}

/// `merge` runs the native merge; production passes [`native_merge`], tests pass a fake.
pub fn run_merge_stage(
    pair: &SourcePair,
    inputs: &MergeStageInputs,
    merge: impl FnOnce(&MergeOptions) -> Result<MergeReport, RegenError>,
) -> Result<(PathBuf, MergeReport), RegenError> {
    let options = merge_stage_options(pair, inputs)?;
    crate::util::named_fs::create_dir_all(inputs.work_dir)?;
    let report = merge(&options)?;
    Ok((options.output_path, report))
}

/// Runs `merge` as the UI phase "Merge Sources": it takes minutes on FNV+FO3 before any record phase starts.
pub fn merge_as_phase(
    runner: &crate::unified::Runner,
    merge: impl FnOnce() -> Result<MergeReport, RegenError>,
) -> Result<MergeReport, RegenError> {
    use crate::api::{PhaseProgress, PhaseStatus};
    let started = std::time::Instant::now();
    let mut progress = PhaseProgress { phase_name: "Merge Sources".into(), status: PhaseStatus::Running, ..Default::default() };
    runner.plan_phases("merge", 1);
    runner.emit_phase_start(&progress);
    let result = merge();
    progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
    progress.status = if result.is_ok() { PhaseStatus::Completed } else { PhaseStatus::Error };
    progress.error = result.as_ref().err().map(ToString::to_string);
    runner.emit_phase_complete(&progress);
    result
}

pub fn native_merge(options: &MergeOptions) -> Result<MergeReport, RegenError> {
    conversion_native::api::run::merge_sources(options).map_err(|error| RegenError::Native(error.to_string()))
}

/// Moves the merged plugin, its report and its next merged-ids registry into `<diagnostics_root>/merge`, replacing
/// older copies.
pub fn publish_verified_merge(merged_plugin: &Path, diagnostics_root: &Path) -> Result<PathBuf, RegenError> {
    let merge_dir = diagnostics_root.join("merge");
    crate::util::named_fs::create_dir_all(&merge_dir)?;
    let file_name = merged_plugin
        .file_name()
        .ok_or_else(|| RegenError::Invalid(format!("no file name: {}", merged_plugin.display())))?;
    let published_plugin = merge_dir.join(file_name);
    move_archive(merged_plugin, &published_plugin)?;
    move_archive(&merged_plugin.with_file_name(MERGE_REPORT_NAME), &merge_dir.join(MERGE_REPORT_NAME))?;
    move_archive(&merged_plugin.with_file_name(NEXT_REGISTRY_FILE), &merge_dir.join(NEXT_REGISTRY_FILE))?;
    Ok(published_plugin)
}
