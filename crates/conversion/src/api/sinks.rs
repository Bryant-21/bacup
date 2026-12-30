use conv_core::error::ConversionError;
use super::{ApiError, ApiResult};
use crate::run::{OwnedRun, RunError};
use rayon::prelude::*;
use std::path::{Path, PathBuf};

/// Stream mode: in-place final archives replace the spills (see sinks::ba2 stream mode).
pub struct StreamArchivesConfig {
    pub gnrl_archive: PathBuf,
    pub dx10_archive: PathBuf,
    pub reserved_files: u64,
    pub stream_prefixes: Vec<String>,
    pub loose_prefixes: Vec<String>,
    pub og: bool,
    /// Spill mode in these files: every write also stays loose, the prefixes are unused, and the join publishes the files as the BA2s.
    pub keep_loose: bool,
}

pub struct SinkConfig {
    pub mod_root: PathBuf,
    pub emit_loose: bool,
    pub enable_ba2: bool,
    /// Required when `enable_ba2` is set and `stream_archives` is not.
    pub spill_dir: Option<PathBuf>,
    pub stream_archives: Option<StreamArchivesConfig>,
    /// The BA2 writers pack LZ4 frames (Faster Archives) instead of zlib.
    pub lz4_frames: bool,
    pub asset_cache: regen_core::CacheMode,
}

fn sink(sink_id: u64) -> ApiResult<std::sync::Arc<crate::sinks::SinkSet>> {
    crate::sinks::sink_handle(sink_id).map_err(|error| ApiError::Value(error.to_string()))
}

fn ba2_writer(sink: &crate::sinks::SinkSet) -> ApiResult<&crate::sinks::Ba2ShardWriter> {
    sink.ba2
        .as_ref()
        .ok_or_else(|| ApiError::runtime("sink has no BA2 writer"))
}

pub fn create_sink(config: SinkConfig) -> ApiResult<u64> {
    let ba2 = if let Some(stream) = config.stream_archives {
        let writer = crate::sinks::Ba2ShardWriter::new_in_place(
            stream.gnrl_archive,
            stream.dx10_archive,
            stream.reserved_files,
            stream.stream_prefixes,
            stream.loose_prefixes,
            stream.og,
        )
        .map_err(|error| ApiError::Runtime(error.to_string()))?;
        Some(if stream.keep_loose { writer.keep_loose() } else { writer })
    } else if config.enable_ba2 {
        let spill_dir = config
            .spill_dir
            .ok_or_else(|| ApiError::value("missing 'spill_dir'"))?;
        Some(crate::sinks::Ba2ShardWriter::new(spill_dir).map_err(|error| ApiError::Runtime(error.to_string()))?)
    } else {
        None
    };
    let ba2 = if config.lz4_frames { ba2.map(crate::sinks::Ba2ShardWriter::with_lz4_frames) } else { ba2 };
    let asset_cache = config.asset_cache;
    let sink = crate::sinks::SinkSet {
        ba2,
        loose: crate::sinks::LooseSink {
            enabled: config.emit_loose,
            mod_root: config.mod_root,
        },
        terrain: crate::sinks::TerrainSidecarSink::default(),
    };
    let id = crate::sinks::register_sink(sink);
    sink_cache_modes().lock().unwrap_or_else(|e| e.into_inner()).insert(id, asset_cache);
    Ok(id)
}

fn sink_cache_modes() -> &'static std::sync::Mutex<std::collections::HashMap<u64, regen_core::CacheMode>> {
    static MODES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, regen_core::CacheMode>>> =
        std::sync::OnceLock::new();
    MODES.get_or_init(Default::default)
}

/// The asset job core of an output sink, created on its first attach.
fn asset_jobs(sink_id: u64, sink: &std::sync::Arc<crate::sinks::SinkSet>) -> std::sync::Arc<crate::run::AssetJobCore> {
    let cache = sink_cache_modes().lock().unwrap_or_else(|e| e.into_inner()).get(&sink_id).copied().unwrap_or_default();
    let mut cores = asset_job_cores().lock().unwrap_or_else(|e| e.into_inner());
    cores
        .entry(sink_id)
        .or_insert_with(|| {
            let archive = sink.clone() as std::sync::Arc<dyn regen_core::ArchiveSink>;
            std::sync::Arc::new(crate::run::AssetJobCore::new(&sink.loose.mod_root, Some(archive), cache))
        })
        .clone()
}

fn asset_job_cores() -> &'static std::sync::Mutex<std::collections::HashMap<u64, std::sync::Arc<crate::run::AssetJobCore>>> {
    static CORES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, std::sync::Arc<crate::run::AssetJobCore>>>> =
        std::sync::OnceLock::new();
    CORES.get_or_init(Default::default)
}

/// The sink's asset job core (its `regen_core` sink and budget), for stages that run outside a conversion run (precombines, previs).
pub fn sink_job_core(sink_id: u64) -> ApiResult<std::sync::Arc<crate::run::AssetJobCore>> {
    let sink = sink(sink_id)?;
    Ok(asset_jobs(sink_id, &sink))
}

pub fn attach_sink_to_run(owned: &OwnedRun, sink_id: u64) -> ApiResult<()> {
    let sink = sink(sink_id)?;
    let jobs = asset_jobs(sink_id, &sink);
    owned.with(|run| {
        run.output_sink = Some(sink);
        run.asset_jobs = Some(jobs);
        Ok::<(), RunError>(())
    })
    .map_err(ApiError::from)
}

pub fn sink_streamed(sink_id: u64) -> ApiResult<Vec<String>> {
    Ok(match &sink(sink_id)?.ba2 {
        Some(ba2) => ba2.streamed_rel_paths(),
        None => Vec::new(),
    })
}

/// Spill mode: the sink archives every write as it lands (loose copy kept), so the pack join reads entries from the spills.
pub fn sink_spills(sink_id: u64) -> ApiResult<bool> {
    Ok(sink(sink_id)?.ba2.as_ref().is_some_and(|ba2| !ba2.is_stream_mode()))
}

/// Spill mode: the sink as a `regen_core::Sink` archive policy, for post stages that declare their outputs (the join then reads them from the spills). `None` in every other mode.
pub fn sink_spill_archive(sink_id: u64) -> ApiResult<Option<std::sync::Arc<dyn regen_core::ArchiveSink>>> {
    Ok(sink_spills(sink_id)?.then(|| sink(sink_id).map(|sink| sink as std::sync::Arc<dyn regen_core::ArchiveSink>)).transpose()?)
}

pub fn sink_stale_files(
    sink_id: u64,
    files: &[(String, String)],
    workers: Option<usize>,
) -> ApiResult<Vec<(String, String)>> {
    let sink = sink(sink_id)?;
    let ba2 = ba2_writer(&sink)?;
    crate::worker_pool::install(workers, || {
        files.par_iter().filter(|(abs, rel)| !ba2.is_fresh(rel, Path::new(abs))).cloned().collect()
    })
    .map_err(|e| ApiError::runtime(format!("rayon pool: {e}")))
}

pub fn sink_streamed_entries(sink_id: u64) -> ApiResult<Vec<(String, u64)>> {
    Ok(sink(sink_id)?
        .ba2
        .as_ref()
        .map(|ba2| ba2.streamed_entries())
        .unwrap_or_default())
}

/// Bulk-adds already-on-disk files `(abs_path, data_rel)` to the BA2 spills (the join reconcile). Returns the number actually added (first-wins dedup
/// skips don't count). `replace` is last-wins: the file replaces an already-streamed entry.
pub fn sink_add_files(
    sink_id: u64,
    files: &[(String, String)],
    workers: Option<usize>,
    replace: bool,
) -> ApiResult<usize> {
    let sink = sink(sink_id)?;
    let ba2 = ba2_writer(&sink)?;
    let add_all = || -> Result<usize, ConversionError> {
        let added: Result<Vec<bool>, ConversionError> = files
            .par_iter()
            .map(|(abs, rel)| {
                if replace {
                    ba2.add_file_replacing(rel, Path::new(abs))
                } else {
                    ba2.add_file(rel, Path::new(abs))
                }
            })
            .collect();
        Ok(added?.into_iter().filter(|a| *a).count())
    };
    crate::worker_pool::install(workers, add_all)
        .map_err(|e| ApiError::runtime(format!("rayon pool: {e}")))?
        .map_err(|error| ApiError::Runtime(error.to_string()))
}

/// Stream mode: makes both in-place archives readable for post-wave readers.
pub fn sink_seal_streamed(sink_id: u64) -> ApiResult<()> {
    let sink = sink(sink_id)?;
    ba2_writer(&sink)?.seal_streamed().map_err(|error| ApiError::Runtime(error.to_string()))
}

/// Stream mode: seal one planned archive in place; returns the archive path.
pub fn sink_seal_archive(
    sink_id: u64,
    texture_archive: bool,
    ordered_rels: &[String],
) -> ApiResult<String> {
    let sink = sink(sink_id)?;
    let refs: Vec<&str> = ordered_rels.iter().map(String::as_str).collect();
    ba2_writer(&sink)?
        .seal_archive(texture_archive, &refs)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| ApiError::Runtime(error.to_string()))
}

/// Finalizes one planned archive from the spills. `texture_archive` is the planner's PlannedArchive flag; `ordered_rels` are the planned
/// entries' relative paths; `og` writes a v1 header; `plan_order` copies payloads in record order (byte-stable archives) instead of spill order.
pub fn sink_finalize_archive(
    sink_id: u64,
    output_path: &Path,
    texture_archive: bool,
    ordered_rels: &[String],
    workers: Option<usize>,
    og: bool,
    plan_order: bool,
) -> ApiResult<()> {
    let sink = sink(sink_id)?;
    let ba2 = ba2_writer(&sink)?;
    let rel_refs: Vec<&str> = ordered_rels.iter().map(String::as_str).collect();
    crate::worker_pool::install(workers, || {
        ba2.finalize_archive_with(output_path, texture_archive, &rel_refs, og, plan_order)
    })
    .map_err(|error| ApiError::runtime(format!("rayon pool: {error}")))?
    .map_err(|error| ApiError::Runtime(error.to_string()))
}

/// Spill mode: make the spill itself the planned archive `output_path`, without copying; returns
/// its unused bytes. Only for the one archive of its kind; `None` means `sink_finalize_archive` must copy it.
pub fn sink_publish_archive(
    sink_id: u64,
    output_path: &Path,
    texture_archive: bool,
    ordered_rels: &[String],
) -> ApiResult<Option<u64>> {
    let refs: Vec<&str> = ordered_rels.iter().map(String::as_str).collect();
    ba2_writer(&*sink(sink_id)?)?
        .publish_archive(output_path, texture_archive, &refs)
        .map_err(|error| ApiError::Runtime(error.to_string()))
}

pub fn sink_register_sidecar(sink_id: u64, rel: &str) -> ApiResult<()> {
    sink(sink_id)?.terrain.register(rel);
    Ok(())
}

pub fn sink_sidecars(sink_id: u64) -> ApiResult<Vec<String>> {
    Ok(sink(sink_id)?.terrain.list())
}

/// Deletes the spill files. Partial `*.ba2` outputs are the caller's to clean up; it knows which it wrote.
pub fn sink_abort(sink_id: u64) -> ApiResult<()> {
    if let Some(ba2) = &sink(sink_id)?.ba2 {
        ba2.abort();
    }
    Ok(())
}

/// Deletes the spill files after a successful join; the sink stays registered because the manifest step still consumes the sidecar list.
pub fn sink_cleanup_spills(sink_id: u64) -> ApiResult<()> {
    if let Some(ba2) = &sink(sink_id)?.ba2 {
        ba2.cleanup();
    }
    Ok(())
}

pub fn drop_sink(sink_id: u64) -> ApiResult<()> {
    asset_job_cores().lock().unwrap_or_else(|e| e.into_inner()).remove(&sink_id);
    sink_cache_modes().lock().unwrap_or_else(|e| e.into_inner()).remove(&sink_id);
    if let Ok(sink) = crate::sinks::sink_handle(sink_id) {
        if let Some(ba2) = &sink.ba2 {
            ba2.cleanup();
        }
    }
    crate::sinks::drop_sink(sink_id).map_err(|error| ApiError::Value(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_attached_to_one_sink_share_one_asset_job_core() {
        let dir = tempfile::tempdir().unwrap();
        let config = |root: &Path| SinkConfig {
            mod_root: root.to_path_buf(),
            emit_loose: true,
            enable_ba2: false,
            spill_dir: None,
            stream_archives: None,
            lz4_frames: false,
            asset_cache: regen_core::CacheMode::Off,
        };
        let (sink_a, sink_b) = (create_sink(config(dir.path())).unwrap(), create_sink(config(dir.path())).unwrap());
        let runs = [crate::phase::dispatcher_tests::test_run(), crate::phase::dispatcher_tests::test_run(), crate::phase::dispatcher_tests::test_run()];
        attach_sink_to_run(&runs[0], sink_a).unwrap();
        attach_sink_to_run(&runs[1], sink_a).unwrap();
        attach_sink_to_run(&runs[2], sink_b).unwrap();
        let core = |id: &crate::run::OwnedRun| id.with(|run| Ok::<_, RunError>(run.asset_jobs.clone().unwrap())).unwrap();
        assert!(std::sync::Arc::ptr_eq(&core(&runs[0]), &core(&runs[1])));
        assert!(!std::sync::Arc::ptr_eq(&core(&runs[0]), &core(&runs[2])));
        for id in runs {
            drop(id);
        }
        drop_sink(sink_a).unwrap();
        drop_sink(sink_b).unwrap();
        assert!(asset_job_cores().lock().unwrap().get(&sink_a).is_none());
    }
}
