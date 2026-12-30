use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bsarchive_native::mod_pack::{
    ArchiveTarget, PackProgress, pack_archive_plans,
};
use bsarchive_native::pack::{archive_type_default_level, grow_archive_entries, pack_archive_entries};
use conversion_native::api::sinks as sinks_api;
use mk_build::archive_plan::{self, discover_mod_archives as discover_archives};
use mk_build::packer_stage;
use walkdir::WalkDir;

pub use mk_build::archive_plan::{ArchiveEntry, DEFAULT_ARCHIVE_MAX_BYTES, PlannedArchive, estimate_archive_size};

use crate::unified::delete_packed::DeleteWhilePacking;
use crate::unified::driver::UnifiedOptions;
use crate::unified::error::{UnifiedError, UnifiedResult};

pub const STREAM_ARCHIVES_MARKER: &str = ".stream_archives.json";
/// Converted textures and copied sounds skip the loose tree. Face textures stay loose: facegen copy, face texture
/// sets and Repair Face Heads read and rewrite them by path after the waves.
pub const STREAM_PREFIXES: [&str; 2] = ["textures/", "sound/"];
pub const STREAM_LOOSE_PREFIXES: [&str; 1] = ["textures/actors/"];
// shortcut: fixed record reserve (~94 MB over both archives); size it from the planned asset count if a
// conversion ever outgrows 600k files per archive.
pub const STREAM_RESERVED_FILES: u64 = 600_000;
/// FO76 packs 1.4M files into Main; a run that outgrows this copies its spill instead.
pub const SPILL_RESERVED_FILES: u64 = 1_000_000;
pub const FO4_STARFIELD_MAIN_LABEL: &str = "Main";
pub const FO4_STARFIELD_TEXTURES_LABEL: &str = "Textures";
pub const FO4_STARFIELD_PACKED_LABELS: [&str; 2] = [FO4_STARFIELD_MAIN_LABEL, FO4_STARFIELD_TEXTURES_LABEL];
pub const FO4_STARFIELD_MAIN_DIRS: [&str; 7] = ["distantlod", "geometries", "lodsettings", "meshes", "scripts", "sound", "terrain"];
const DEFAULT_TEXTURE_PACK_WORKERS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOptions {
    pub game: String,
    pub direct_pack_textures: bool,
    pub direct_pack_all: bool,
    pub texture_pack_workers: Option<usize>,
    pub reconcile_workers: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackProgressEvent {
    pub message: String,
    pub completed: usize,
    pub total: usize,
}

/// Returning `false` cancels the pack.
pub type ProgressFn<'a> = &'a mut dyn FnMut(&PackProgressEvent) -> bool;

#[derive(Debug, Clone)]
pub struct FinalizeConfig {
    pub asset_cache: regen_core::CacheMode,
    pub game: String,
    pub archive_max_bytes: u64,
    pub ba2_compression_level: Option<u32>,
    pub ba2_lz4: bool,
    pub ba2_faster_archives: bool,
    pub reconcile_workers: Option<usize>,
    pub direct_pack_textures: bool,
    pub direct_pack_all: bool,
    pub texture_pack_workers: Option<usize>,
    pub expanded_archives: bool,
    pub archive_output_dir: Option<PathBuf>,
    pub og: bool,
    pub archive_labels: Option<Vec<String>>,
    /// Spill-finalized archives copy payloads in record order, so the bytes do not depend on which job finished first.
    pub plan_order_payloads: bool,
    pub delete_while_packing: Option<Arc<DeleteWhilePacking>>,
}

impl Default for FinalizeConfig {
    fn default() -> Self {
        Self {
            asset_cache: regen_core::CacheMode::Off,
            game: "fo4".into(),
            archive_max_bytes: DEFAULT_ARCHIVE_MAX_BYTES,
            ba2_compression_level: None,
            ba2_lz4: false,
            ba2_faster_archives: false,
            reconcile_workers: None,
            direct_pack_textures: true,
            direct_pack_all: false,
            texture_pack_workers: None,
            expanded_archives: true,
            archive_output_dir: None,
            og: false,
            archive_labels: None,
            plan_order_payloads: false,
            delete_while_packing: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePackCall {
    pub entries: Vec<ArchiveEntry>,
    pub output: PathBuf,
    pub game: String,
    pub texture_archive: bool,
    pub og: bool,
    pub compress: bool,
    pub compression_level: Option<u32>,
    pub lz4: bool,
    pub faster_archives: bool,
    pub jobs: Option<usize>,
}

fn invalid(message: impl Into<String>) -> UnifiedError {
    UnifiedError::Invalid(message.into())
}

fn native(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

fn py_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|item| format!("'{item}'")).collect::<Vec<_>>().join(", "))
}

/// The Rust spill writers key entries by lowercase forward-slash rels.
pub fn normalize_streamed_rel(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches('/').to_lowercase()
}

pub fn archive_label_selected(label: &str, labels: &[String]) -> bool {
    labels.iter().any(|wanted| {
        label == wanted
            || label
                .strip_prefix(wanted.as_str())
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()))
    })
}

pub fn archive_file_label(path: &Path, mod_name: &str) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let skip = format!("{mod_name} - ").chars().count();
    let label: String = stem.chars().skip(skip).collect();
    label.strip_suffix("_xbox").map(str::to_string).unwrap_or(label)
}

/// The inventory `pack_mod` archives: `data/**` (textures included) plus root `Strings/`. `Terrain/` sits at the mod
/// root, so its sidecars stay loose.
pub fn inventory_packable_entries(mod_root: &Path) -> UnifiedResult<Vec<ArchiveEntry>> {
    packer_stage::inventory_packable_entries(&mod_root.join("data"), &mod_root.join("Strings"), true).map_err(native)
}

/// Expanded archives cap at `max_bytes`; compact layouts always use the default cap.
pub fn plan_archive_outputs(
    mod_name: &str,
    entries: &[ArchiveEntry],
    max_bytes: Option<u64>,
    game: &str,
    expanded_archives: bool,
) -> UnifiedResult<Vec<PlannedArchive>> {
    archive_plan::plan_archive_outputs(mod_name, entries, "ba2", "", max_bytes, Some(game), expanded_archives)
        .map_err(|error| invalid(error.to_string()))
}

/// Generated `<mod> - <label>[_xbox|_ps]` BA2s in `directory`, sorted by lowercased file name.
pub fn discover_mod_archives(directory: &Path, mod_name: &str) -> Vec<PathBuf> {
    discover_archives(directory, mod_name, &["ba2"]).unwrap_or_default()
}

fn validate_archive(output: &Path, max_bytes: u64) -> UnifiedResult<()> {
    mk_build::packer_stage::validate_archive_size(output, max_bytes).map_err(|error| invalid(error.to_string()))?;
    bsarchive_native::archive_api::check_archive(output).map_err(|error| {
        invalid(format!(
            "{} is damaged on the disk ({error}). Convert again; if it happens twice, use another drive.",
            output.file_name().unwrap_or_default().to_string_lossy()
        ))
    })
}

impl FinalizeConfig {
    fn archive_target(&self) -> ArchiveTarget<'_> {
        ArchiveTarget {
            game: &self.game,
            og: self.og,
            lz4: self.ba2_lz4,
            faster_archives: self.ba2_faster_archives,
            ..Default::default()
        }
    }
}

fn run_native_pack_entries(call: &NativePackCall) -> UnifiedResult<()> {
    let target = ArchiveTarget {
        game: &call.game,
        og: call.og,
        lz4: call.lz4,
        faster_archives: call.faster_archives,
        ..Default::default()
    };
    let archive_type = target.archive_type(call.texture_archive).map_err(native)?;
    let compress = target.compresses(call.texture_archive, call.compress);
    let specs = packer_stage::pack_specs(&call.entries);
    log::info!(
        "bsarchive_native {archive_type} entries={} -> {}",
        specs.len(),
        call.output.file_name().unwrap_or_default().to_string_lossy()
    );
    pack_archive_entries(
        &specs,
        &call.output,
        &archive_type,
        compress,
        call.compression_level.unwrap_or_else(|| archive_type_default_level(&archive_type)),
        false,
        None,
        call.jobs.map(|jobs| jobs.max(1)),
    )
    .map_err(native)?;
    Ok(())
}

fn run_native_pack_plans(
    plans: &[(&PlannedArchive, PathBuf)],
    target: ArchiveTarget,
    total_workers: usize,
    progress: ProgressFn,
) -> UnifiedResult<()> {
    let native_plans = plans
        .iter()
        .map(|(planned, output)| packer_stage::native_pack_plan(planned, output.clone(), target, true, None).map_err(native))
        .collect::<UnifiedResult<Vec<_>>>()?;
    pack_archive_plans(&native_plans, total_workers, |event: PackProgress| {
        if !event.message.is_empty() {
            log::info!("{}", event.message);
        }
        let keep_going = progress(&PackProgressEvent {
            message: event.message,
            completed: event.completed,
            total: event.total,
        });
        if keep_going { Ok(()) } else { Err("archive packing cancelled".to_string()) }
    })
    .map_err(native)?;
    Ok(())
}

const DELETE_BATCH_BYTES: u64 = 2 << 30;

fn pack_and_delete(
    planned: &PlannedArchive,
    output: &Path,
    cfg: &FinalizeConfig,
    workers: usize,
    delete: &DeleteWhilePacking,
    report: &mut dyn FnMut(String) -> bool,
) -> UnifiedResult<()> {
    let archive_type = cfg.archive_target().archive_type(planned.texture_archive).map_err(native)?;
    let specs = packer_stage::pack_specs(&planned.entries);
    let level = cfg.ba2_compression_level.unwrap_or_else(|| archive_type_default_level(&archive_type));
    let mut archive = grow_archive_entries(&specs, output, &archive_type, true, level).map_err(native)?;
    while archive.remaining() > 0 {
        if !report(format!("Packing archive {} files={} of {}", planned.output_name, specs.len() - archive.remaining(), specs.len())) {
            return Err(UnifiedError::Cancelled("archive packing cancelled".into()));
        }
        let batch = mk_core::worker_pool::install(Some(workers), || archive.pack_batch(DELETE_BATCH_BYTES)).map_err(native)?.map_err(native)?;
        let entries: Vec<ArchiveEntry> = batch
            .into_iter()
            .map(|file| ArchiveEntry { relative_path: file.archive_path, source_path: file.source_path, size: file.size })
            .collect();
        delete.delete(output, &entries);
    }
    archive.finish().map_err(native)
}

fn rels_of(planned: &PlannedArchive) -> Vec<String> {
    planned.entries.iter().map(|entry| entry.relative_path.clone()).collect()
}

fn same_directory(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

pub fn finalize_sinks_for_mod(
    sink_id: u64,
    mod_root: &Path,
    mod_name: &str,
    opts: &UnifiedOptions,
    pack: &PackOptions,
    progress: ProgressFn,
) -> UnifiedResult<Vec<PathBuf>> {
    let cfg = FinalizeConfig {
        asset_cache: opts.asset_cache,
        game: pack.game.clone(),
        archive_max_bytes: opts.archive_max_bytes,
        ba2_compression_level: opts.ba2_compression_level.map(|level| level.max(0) as u32),
        ba2_lz4: opts.ba2_lz4,
        ba2_faster_archives: opts.ba2_faster_archives,
        reconcile_workers: pack.reconcile_workers,
        direct_pack_textures: pack.direct_pack_textures,
        direct_pack_all: pack.direct_pack_all,
        texture_pack_workers: pack.texture_pack_workers,
        expanded_archives: opts.expanded_archives,
        archive_output_dir: opts.archive_output_dir.clone(),
        og: opts.fo4_ba2_target,
        archive_labels: opts.archive_labels.clone(),
        plan_order_payloads: false,
        delete_while_packing: opts.delete_while_packing.clone(),
    };
    let archive_root = cfg.archive_output_dir.clone().unwrap_or_else(|| mod_root.to_path_buf());
    let plans = finalize_sinks(sink_id, mod_root, mod_name, &cfg, progress)?;
    Ok(plans.into_iter().map(|plan| archive_root.join(plan.output_name)).collect())
}

/// A spilled file is read back from the loose tree only when its spill entry is missing or older than the loose file.
/// On any error the spills are aborted and every archive this call wrote is deleted, except one that holds the only
/// copy of files "Delete While Packing" removed.
pub fn finalize_sinks(
    sink_id: u64,
    mod_root: &Path,
    mod_name: &str,
    cfg: &FinalizeConfig,
    progress: ProgressFn,
) -> UnifiedResult<Vec<PlannedArchive>> {
    let archive_root = cfg.archive_output_dir.clone().unwrap_or_else(|| mod_root.to_path_buf());
    crate::util::named_fs::create_dir_all(&archive_root)?;
    let use_temp_outputs = !same_directory(&archive_root, mod_root);
    let inventory_started = Instant::now();
    let entries = inventory_packable_entries(mod_root)?;
    let inventory_seconds = inventory_started.elapsed().as_secs_f64();

    let mut plans =
        plan_archive_outputs(mod_name, &entries, Some(cfg.archive_max_bytes), &cfg.game, cfg.expanded_archives)?;
    if let Some(labels) = &cfg.archive_labels {
        plans.retain(|planned| archive_label_selected(&planned.label, labels));
    }
    let inventory_message = format!(
        "Archive inventory: {} files, {:.1} GiB in {:.1}s; packing {} BA2 archive(s)",
        entries.len(),
        entries.iter().map(|entry| entry.size).sum::<u64>() as f64 / 1024f64.powi(3),
        inventory_seconds,
        plans.len()
    );
    log::info!("{inventory_message}");
    progress(&PackProgressEvent { message: inventory_message, completed: 0, total: plans.len() });

    let custom_compression = cfg.ba2_lz4 || cfg.ba2_compression_level.is_some();
    let direct = |planned: &PlannedArchive| {
        custom_compression || cfg.direct_pack_all || (cfg.direct_pack_textures && planned.texture_archive)
    };
    let spilled: Vec<(String, String)> = if cfg.direct_pack_all {
        Vec::new()
    } else {
        let selected_rels: HashSet<String> = plans
            .iter()
            .flat_map(|planned| &planned.entries)
            .map(|entry| normalize_streamed_rel(&entry.relative_path))
            .collect();
        let direct_pack_rels: HashSet<String> = plans
            .iter()
            .filter(|planned| direct(planned))
            .flat_map(|planned| &planned.entries)
            .map(|entry| normalize_streamed_rel(&entry.relative_path))
            .collect();

        // Pack every output that exists in the tree: the final BA2 must not drop assets because the phase that
        // usually owns them was skipped.
        entries
            .iter()
            .filter(|entry| {
                let rel = normalize_streamed_rel(&entry.relative_path);
                (cfg.archive_labels.is_none() || selected_rels.contains(&rel)) && !direct_pack_rels.contains(&rel)
            })
            .map(|entry| (entry.source_path.to_string_lossy().into_owned(), entry.relative_path.clone()))
            .collect()
    };
    if !spilled.is_empty() {
        let stale = sinks_api::sink_stale_files(sink_id, &spilled, cfg.reconcile_workers).map_err(native)?;
        let message = read_back_summary(&stale, spilled.len());
        log::info!("{message}");
        progress(&PackProgressEvent { message, completed: 0, total: plans.len() });
        if !stale.is_empty() {
            sinks_api::sink_add_files(sink_id, &stale, cfg.reconcile_workers, true).map_err(native)?;
        }
    }

    let mut written: Vec<PathBuf> = Vec::new();
    let packed = pack_planned(sink_id, &plans, cfg, mod_root, &archive_root, use_temp_outputs, &direct, &mut written, progress);
    if let Err(error) = packed {
        let _ = sinks_api::sink_abort(sink_id);
        if let Some(delete) = &cfg.delete_while_packing {
            delete.cancel();
        }
        for path in &written {
            if cfg.delete_while_packing.as_ref().is_some_and(|delete| delete.holds_only_copies(path)) {
                continue;
            }
            let _ = fs::remove_file(path);
        }
        return Err(error);
    }

    let expected_names: HashSet<String> = plans.iter().map(|planned| planned.output_name.clone()).collect();
    let selected = |archive: &Path| {
        cfg.archive_labels
            .as_ref()
            .is_none_or(|labels| archive_label_selected(&archive_file_label(archive, mod_name), labels))
    };
    packer_stage::remove_obsolete_archives(&archive_root, mod_name, &["ba2"], &expected_names, &selected).map_err(native)?;
    if use_temp_outputs {
        for archive in discover_mod_archives(mod_root, mod_name) {
            if !selected(&archive) {
                continue;
            }
            if let Err(error) = fs::remove_file(&archive) {
                log::warn!("Could not remove local archive duplicate {}: {error}", archive.display());
            }
        }
    }

    sinks_api::sink_cleanup_spills(sink_id).map_err(native)?;
    let outputs: Vec<_> = plans.iter().map(|planned| archive_root.join(&planned.output_name)).collect();
    regen_taps::assets::archives_written("post:Pack BA2", &outputs);
    Ok(plans)
}

/// What the join reads back from the loose tree (the files no sink write covers), by top folder and the eight largest below it.
fn read_back_summary(stale: &[(String, String)], spilled: usize) -> String {
    type Rows = std::collections::BTreeMap<String, (usize, u64)>;
    let (mut by_top, mut by_folder) = (Rows::new(), Rows::new());
    for (abs, rel) in stale {
        let rel = normalize_streamed_rel(rel);
        let size = fs::metadata(abs).map(|m| m.len()).unwrap_or(0);
        let mut parts = rel.split('/');
        let top = parts.next().unwrap_or_default();
        let folder = match (parts.next(), parts.next()) {
            (Some(sub), Some(_)) => format!("{top}/{sub}"),
            _ => top.to_string(),
        };
        for (rows, key) in [(&mut by_top, top.to_string()), (&mut by_folder, folder)] {
            let row = rows.entry(key).or_default();
            row.0 += 1;
            row.1 += size;
        }
    }
    let gib = |size: u64| size as f64 / 1024f64.powi(3);
    let row = |(name, (files, size)): (&String, &(usize, u64))| format!("{name}={files}/{:.2}GiB", gib(*size));
    let mut folders: Vec<_> = by_folder.iter().collect();
    folders.sort_by_key(|(_, (_, size))| std::cmp::Reverse(*size));
    format!(
        "Archive read-back: {} of {spilled} spilled files ({:.2} GiB) re-read from the loose tree [{}]; largest folders: [{}]",
        stale.len(),
        gib(by_top.values().map(|row| row.1).sum()),
        by_top.iter().map(&row).collect::<Vec<_>>().join(", "),
        folders.into_iter().take(8).map(&row).collect::<Vec<_>>().join(", ")
    )
}

#[allow(clippy::too_many_arguments)]
fn pack_planned(
    sink_id: u64,
    plans: &[PlannedArchive],
    cfg: &FinalizeConfig,
    mod_root: &Path,
    archive_root: &Path,
    use_temp_outputs: bool,
    direct: &dyn Fn(&PlannedArchive) -> bool,
    written: &mut Vec<PathBuf>,
    progress: ProgressFn,
) -> UnifiedResult<()> {
    let output_paths = |name: &str| -> (PathBuf, PathBuf) {
        let final_path = archive_root.join(name);
        if !use_temp_outputs {
            return (final_path.clone(), final_path);
        }
        let temp = archive_root.join(format!("{name}.tmp"));
        let _ = fs::remove_file(&temp);
        (temp, final_path)
    };
    let commit = |written: &mut Vec<PathBuf>, temp: &Path, final_path: &Path| -> UnifiedResult<()> {
        if temp != final_path {
            crate::util::named_fs::rename(temp, final_path)?;
            written.push(final_path.to_path_buf());
        }
        Ok(())
    };

    let (direct_plans, spill_plans): (Vec<&PlannedArchive>, Vec<&PlannedArchive>) =
        plans.iter().partition(|planned| direct(planned));
    let spill_total = spill_plans.len();
    for (index, planned) in spill_plans.iter().enumerate() {
        let started = Instant::now();
        let (output, final_path) = output_paths(&planned.output_name);
        written.push(output.clone());
        let rels = rels_of(planned);
        let only_of_kind = spill_plans.iter().filter(|other| other.texture_archive == planned.texture_archive).count() == 1;
        let unused = if only_of_kind && !cfg.plan_order_payloads {
            sinks_api::sink_publish_archive(sink_id, &output, planned.texture_archive, &rels).map_err(native)?
        } else {
            None
        };
        if unused.is_none() {
            sinks_api::sink_finalize_archive(
                sink_id,
                &output,
                planned.texture_archive,
                &rels,
                cfg.reconcile_workers,
                cfg.og,
                cfg.plan_order_payloads,
            )
            .map_err(native)?;
        }
        validate_archive(&output, cfg.archive_max_bytes)?;
        commit(written, &output, &final_path)?;
        let source = match unused {
            Some(bytes) => format!("in place ({:.2} GiB unused)", bytes as f64 / 1024f64.powi(3)),
            None => "from spill".to_owned(),
        };
        let message = format!(
            "Archive finalized {source}: name={} files={} in {:.1}s",
            planned.output_name,
            planned.entries.len(),
            started.elapsed().as_secs_f64()
        );
        log::info!("{message}");
        if !progress(&PackProgressEvent { message, completed: index + 1, total: spill_total }) {
            return Err(UnifiedError::Cancelled("archive packing cancelled".into()));
        }
    }

    let workers = cfg.texture_pack_workers.unwrap_or(DEFAULT_TEXTURE_PACK_WORKERS).max(1);
    let mut direct_outputs: Vec<(&PlannedArchive, PathBuf, PathBuf)> = Vec::new();
    let mut receipts = Vec::new();
    let direct_total = direct_plans.len();
    for (index, planned) in direct_plans.into_iter().enumerate() {
        if let Some(delete) = cfg.delete_while_packing.as_ref().filter(|delete| !delete.waits_for_run()) {
            let started = Instant::now();
            let (output, final_path) = output_paths(&planned.output_name);
            written.push(output.clone());
            pack_and_delete(planned, &output, cfg, workers, delete, &mut |message| {
                progress(&PackProgressEvent { message, completed: index, total: direct_total })
            })?;
            validate_archive(&output, cfg.archive_max_bytes)?;
            commit(written, &output, &final_path)?;
            delete.archive_done(&output, &final_path);
            let message = format!(
                "Archive packed native: name={} files={} in {:.1}s",
                planned.output_name,
                planned.entries.len(),
                started.elapsed().as_secs_f64()
            );
            log::info!("{message}");
            if !progress(&PackProgressEvent { message, completed: index + 1, total: direct_total }) {
                return Err(UnifiedError::Cancelled("archive packing cancelled".into()));
            }
            continue;
        }
        if let Some(delete) = &cfg.delete_while_packing {
            delete.queue(&archive_root.join(&planned.output_name), &planned.entries);
        }
        let receipt = if cfg.direct_pack_all && planned.texture_archive && cfg.asset_cache == regen_core::CacheMode::On {
            let started = Instant::now();
            // Loose files can change outside regen; stored conversion receipts cannot prove their current bytes.
            let fingerprint = pack_fingerprint(planned, cfg)?;
            let receipt_path = mod_root.join(".regen/pack").join(format!("{}.json", planned.output_name));
            let final_path = archive_root.join(&planned.output_name);
            let previous = fs::read(&receipt_path).ok()
                .and_then(|bytes| serde_json::from_slice::<PackReceipt>(&bytes).ok());
            if previous.is_some_and(|receipt| receipt.inputs == fingerprint
                && final_path.is_file()
                && regen_core::sink::hash_file(&final_path).ok() == Some(receipt.archive)) {
                validate_archive(&final_path, cfg.archive_max_bytes)?;
                let message = format!("Archive reused after content verification: name={} in {:.1}s",
                    planned.output_name, started.elapsed().as_secs_f64());
                log::info!("{message}");
                if !progress(&PackProgressEvent { message, completed: 0, total: plans.len() }) {
                    return Err(UnifiedError::Cancelled("archive packing cancelled".into()));
                }
                continue;
            }
            log::info!("Archive reuse miss: name={} checked in {:.1}s", planned.output_name, started.elapsed().as_secs_f64());
            if receipt_path.exists() {
                crate::util::named_fs::remove_file(&receipt_path)?;
            }
            Some((receipt_path, fingerprint))
        } else {
            None
        };
        let (output, final_path) = output_paths(&planned.output_name);
        written.push(output.clone());
        direct_outputs.push((planned, output, final_path));
        receipts.push(receipt);
    }
    if !direct_outputs.is_empty() {
        match cfg.ba2_compression_level {
            None => {
                let batch: Vec<(&PlannedArchive, PathBuf)> =
                    direct_outputs.iter().map(|(planned, output, _)| (*planned, output.clone())).collect();
                run_native_pack_plans(&batch, cfg.archive_target(), workers, progress)?;
            }
            Some(level) => {
                let total = direct_outputs.len();
                for (index, (planned, output, _)) in direct_outputs.iter().enumerate() {
                    let message = format!("Packing archive {}", planned.output_name);
                    if !progress(&PackProgressEvent { message, completed: index, total }) {
                        return Err(UnifiedError::Cancelled("archive packing cancelled".into()));
                    }
                    run_native_pack_entries(&NativePackCall {
                        entries: planned.entries.clone(),
                        output: output.clone(),
                        game: cfg.game.clone(),
                        texture_archive: planned.texture_archive,
                        og: cfg.og,
                        compress: true,
                        compression_level: Some(level),
                        lz4: cfg.ba2_lz4,
                        faster_archives: cfg.ba2_faster_archives,
                        jobs: Some(workers),
                    })?;
                    let message = format!("Archive packed native: name={}", planned.output_name);
                    progress(&PackProgressEvent { message, completed: index + 1, total });
                }
            }
        }
    }
    for ((planned, output, final_path), receipt) in direct_outputs.iter().zip(receipts) {
        validate_archive(output, cfg.archive_max_bytes)?;
        commit(written, output, final_path)?;
        if let Some((path, inputs)) = receipt {
            let started = Instant::now();
            if pack_fingerprint(planned, cfg)? != inputs {
                return Err(invalid(format!("Archive sources changed while packing {}", planned.output_name)));
            }
            let receipt = PackReceipt { inputs, archive: regen_core::sink::hash_file(final_path)? };
            crate::util::named_fs::create_dir_all(path.parent().unwrap())?;
            crate::util::named_fs::write(path, serde_json::to_vec(&receipt).map_err(native)?)?;
            log::info!("Archive receipt verified: name={} in {:.1}s", planned.output_name, started.elapsed().as_secs_f64());
        }
    }
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PackReceipt {
    inputs: [u8; 32],
    archive: (u64, [u8; 32]),
}

fn pack_fingerprint(planned: &PlannedArchive, cfg: &FinalizeConfig) -> UnifiedResult<[u8; 32]> {
    let mut hash = blake3::Hasher::new();
    hash.update(&regen_core::cache::code_hash());
    hash.update(&serde_json::to_vec(&(
        1, &planned.output_name, &planned.label, &planned.family, planned.texture_archive,
        &cfg.game, cfg.og, cfg.ba2_lz4, cfg.ba2_faster_archives, cfg.ba2_compression_level, cfg.archive_max_bytes,
        cfg.expanded_archives, &cfg.archive_labels,
    )).map_err(native)?);
    // Exact ordered names preserve duplicate winners and BA2 hash collisions.
    for entry in &planned.entries {
        hash.update(&serde_json::to_vec(&(
            &entry.relative_path, normalize_streamed_rel(&entry.relative_path), &entry.source_path,
            regen_core::sink::hash_file(&entry.source_path)?,
        )).map_err(native)?);
    }
    Ok(*hash.finalize().as_bytes())
}

/// The in-place Main (GNRL) and Textures (DX10) archives of stream mode.
pub fn stream_archive_paths(mod_root: &Path, mod_name: &str) -> (PathBuf, PathBuf) {
    (
        mod_root.join(format!("{mod_name} - Main.ba2")),
        mod_root.join(format!("{mod_name} - Textures.ba2")),
    )
}

/// Stream-mode join: append the loose leftovers to the in-place archives (a loose file replaces a streamed entry
/// of the same path) and seal each planned archive. Packed layout only: one Main and one Textures archive.
pub fn finalize_streamed_archives(
    sink_id: u64,
    mod_root: &Path,
    mod_name: &str,
    game: &str,
    workers: Option<usize>,
    progress: ProgressFn,
) -> UnifiedResult<Vec<PlannedArchive>> {
    let loose = inventory_packable_entries(mod_root)?;
    let loose_rels: HashSet<String> =
        loose.iter().map(|entry| normalize_streamed_rel(&entry.relative_path)).collect();
    let streamed: Vec<ArchiveEntry> = sinks_api::sink_streamed_entries(sink_id)
        .map_err(native)?
        .into_iter()
        .filter(|(rel, _)| !loose_rels.contains(&normalize_streamed_rel(rel)))
        .map(|(rel, size)| ArchiveEntry { source_path: mod_root.join("data").join(&rel), relative_path: rel, size })
        .collect();
    let all: Vec<ArchiveEntry> = loose.iter().chain(&streamed).cloned().collect();
    let plans = plan_archive_outputs(mod_name, &all, None, game, false)?;
    let (main_archive, texture_archive) = stream_archive_paths(mod_root, mod_name);
    let main_name = main_archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let texture_name = texture_archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for planned in &plans {
        let expected = if planned.texture_archive { &texture_name } else { &main_name };
        if &planned.output_name != expected {
            return Err(invalid(format!(
                "stream mode packs exactly '{main_name}' and '{texture_name}'; the planner produced '{}'",
                planned.output_name
            )));
        }
    }
    let message = format!(
        "Stream archives: {} streamed + {} loose files; sealing {} BA2 archive(s)",
        streamed.len(),
        loose.len(),
        plans.len()
    );
    log::info!("{message}");
    progress(&PackProgressEvent { message, completed: 0, total: plans.len() });
    let leftovers: Vec<(String, String)> = plans
        .iter()
        .flat_map(|planned| &planned.entries)
        .filter(|entry| loose_rels.contains(&normalize_streamed_rel(&entry.relative_path)))
        .map(|entry| (entry.source_path.to_string_lossy().into_owned(), entry.relative_path.clone()))
        .collect();
    if !leftovers.is_empty() {
        sinks_api::sink_add_files(sink_id, &leftovers, workers, true).map_err(native)?;
    }
    for (index, planned) in plans.iter().enumerate() {
        sinks_api::sink_seal_archive(sink_id, planned.texture_archive, &rels_of(planned)).map_err(native)?;
        let message = format!("Archive packed native: name={}", planned.output_name);
        progress(&PackProgressEvent { message, completed: index + 1, total: plans.len() });
    }
    regen_taps::assets::archives_written("post:Pack BA2", &[main_archive, texture_archive]);
    Ok(plans)
}

// fo4:starfield packaging tail. Starfield auto-loads only `<plugin> - Main.ba2`, `- Textures.ba2`,
// `- Voices_<lang>.ba2` and `- Localization.ba2` for a mod plugin, so this tail builds exactly the two archives it
// opens instead of using the generic per-family planner.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fo4StarfieldPackFlags {
    pub mod_name: String,
}

impl Default for Fo4StarfieldPackFlags {
    fn default() -> Self {
        Self { mod_name: "Fallout4_SF".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackJob {
    /// Forward-slash path relative to the mod's `data/` root.
    pub relative_path: String,
    pub source_path: PathBuf,
    pub destination: String,
    /// `"starfield"` / `"starfielddds"`, `None` when loose.
    pub pack_kind: Option<&'static str>,
    pub compress: bool,
}

pub fn fo4_starfield_archive_name(mod_name: &str, label: &str) -> String {
    format!("{mod_name} - {label}.ba2")
}

/// `(label, pack_kind, compress)` for one `data/`-relative path; `label` is `Main`, `Textures` or `loose`. Unknown classes are errors.
pub fn classify_fo4_starfield_path(
    relative_path: &str,
) -> UnifiedResult<(&'static str, Option<&'static str>, bool)> {
    let top = relative_path.split('/').next().unwrap_or_default().to_lowercase();
    if top == "materials" {
        // No vanilla archived file is a .mat (checked across ~1.26M files); ship loose.
        return Ok(("loose", None, false));
    }
    if top == "textures" {
        return Ok((FO4_STARFIELD_TEXTURES_LABEL, Some("starfielddds"), true));
    }
    if FO4_STARFIELD_MAIN_DIRS.contains(&top.as_str()) {
        return Ok((FO4_STARFIELD_MAIN_LABEL, Some("starfield"), false));
    }
    Err(invalid(format!(
        "fo4:starfield packaging: '{relative_path}' is outside the R-doc packaging rules (materials/, textures/, \
         meshes/, geometries/, terrain/, lodsettings/, distantlod/, scripts/, sound/) \u{2014} extend _classify_fo4_starfield_path instead of silently \
         bucketing it (SD-8)."
    )))
}

/// Pure: `mod_dir` is the `data/` root.
pub fn build_pack_plan(mod_dir: &Path, flags: &Fo4StarfieldPackFlags) -> UnifiedResult<Vec<PackJob>> {
    let mut files: Vec<(Vec<String>, String, PathBuf)> = WalkDir::new(mod_dir)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let rel = entry.path().strip_prefix(mod_dir).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
            // Windows path ordering compares case-folded components.
            let parts = rel.split('/').map(str::to_lowercase).collect();
            (parts, rel, entry.into_path())
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut jobs = Vec::with_capacity(files.len());
    for (_, relative_path, source_path) in files {
        let (label, pack_kind, compress) = classify_fo4_starfield_path(&relative_path)?;
        let destination = if label == "loose" {
            "loose".to_string()
        } else {
            fo4_starfield_archive_name(&flags.mod_name, label)
        };
        jobs.push(PackJob { relative_path, source_path, destination, pack_kind, compress });
    }
    Ok(jobs)
}

#[derive(Debug, Clone)]
pub struct StarfieldPackOptions {
    /// Defaults to the mod root's folder name.
    pub mod_name: Option<String>,
    pub archive_max_bytes: u64,
    pub archive_output_dir: Option<PathBuf>,
    pub expanded_archives: bool,
    pub ba2_compression_level: Option<u32>,
}

impl Default for StarfieldPackOptions {
    fn default() -> Self {
        Self {
            mod_name: None,
            archive_max_bytes: DEFAULT_ARCHIVE_MAX_BYTES,
            archive_output_dir: None,
            expanded_archives: false,
            ba2_compression_level: None,
        }
    }
}

pub fn pack_fo4_starfield_archives(
    mod_root: &Path,
    opts: &StarfieldPackOptions,
    progress: ProgressFn,
) -> UnifiedResult<Vec<PlannedArchive>> {
    pack_fo4_starfield_archives_with(mod_root, opts, &mut run_native_pack_entries, progress)
}

pub fn pack_fo4_starfield_archives_with(
    mod_root: &Path,
    opts: &StarfieldPackOptions,
    writer: &mut dyn FnMut(&NativePackCall) -> UnifiedResult<()>,
    progress: ProgressFn,
) -> UnifiedResult<Vec<PlannedArchive>> {
    if opts.expanded_archives {
        return Err(invalid(
            "fo4:starfield packaging refuses expanded_archives=True (R1 SD-8): Starfield auto-loads only \
             '<plugin> - Main.ba2' and '- Textures.ba2' for a mod plugin. Per-family archives ('- Terrain.ba2', \
             '- Meshes.ba2', '- Materials.ba2', ...) are never opened by the engine for a mod plugin \u{2014} only \
             vanilla's Starfield.ini-registered archives are \u{2014} so expanding would be silent total content \
             loss. Pass expanded_archives=False (the pin for this pair).",
        ));
    }
    let mod_name = opts
        .mod_name
        .clone()
        .unwrap_or_else(|| mod_root.file_name().unwrap_or_default().to_string_lossy().into_owned());
    let archive_root = opts.archive_output_dir.clone().unwrap_or_else(|| mod_root.to_path_buf());
    crate::util::named_fs::create_dir_all(&archive_root)?;

    let mut required_names: Vec<String> = FO4_STARFIELD_PACKED_LABELS
        .iter()
        .map(|label| fo4_starfield_archive_name(&mod_name, label))
        .collect();
    let plan = build_pack_plan(&mod_root.join("data"), &Fo4StarfieldPackFlags { mod_name: mod_name.clone() })?;
    let mut unexpected: Vec<String> = plan
        .iter()
        .map(|job| job.destination.as_str())
        .filter(|destination| *destination != "loose" && !required_names.iter().any(|name| name == destination))
        .map(str::to_string)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    unexpected.sort();
    required_names.sort();
    if !unexpected.is_empty() {
        return Err(invalid(format!(
            "fo4:starfield packaging (R1 SD-8): build_pack_plan produced unexpected archive destination(s) \
             {}; the only names Starfield auto-loads for this plugin are {}",
            py_list(&unexpected),
            py_list(&required_names)
        )));
    }

    let mut planned: Vec<PlannedArchive> = Vec::new();
    for label in FO4_STARFIELD_PACKED_LABELS {
        let archive_name = fo4_starfield_archive_name(&mod_name, label);
        let jobs: Vec<&PackJob> = plan.iter().filter(|job| job.destination == archive_name).collect();
        if jobs.is_empty() {
            continue;
        }
        let entries: Vec<ArchiveEntry> = jobs
            .iter()
            .map(|job| {
                Ok(ArchiveEntry {
                    relative_path: job.relative_path.clone(),
                    source_path: job.source_path.clone(),
                    size: crate::util::named_fs::metadata(&job.source_path)?.len(),
                })
            })
            .collect::<UnifiedResult<_>>()?;
        let estimated_size = estimate_archive_size(&entries);
        if estimated_size > opts.archive_max_bytes {
            return Err(invalid(format!(
                "fo4:starfield packaging (R1 SD-8): {archive_name} would be ~{:.2} GiB, over the {:.0} GiB BA2 cap. \
                 Sharding to '{mod_name} - {label}1.ba2'/'-{label}2.ba2' is refused: those names are never \
                 auto-loaded by Starfield for a mod plugin. Deploy this mod with loose files (--deploy-loose) instead of packed archives.",
                estimated_size as f64 / 1024f64.powi(3),
                opts.archive_max_bytes as f64 / 1024f64.powi(3),
            )));
        }
        let output = archive_root.join(&archive_name);
        let compress = jobs[0].compress;
        let texture_archive = label == FO4_STARFIELD_TEXTURES_LABEL;
        writer(&NativePackCall {
            entries: entries.clone(),
            output: output.clone(),
            game: "starfield".into(),
            texture_archive,
            og: false,
            compress,
            compression_level: if compress { opts.ba2_compression_level } else { None },
            lz4: false,
            faster_archives: false,
            jobs: None,
        })?;
        validate_archive(&output, opts.archive_max_bytes)?;
        let file_count = entries.len();
        planned.push(PlannedArchive {
            family: label.into(),
            label: label.into(),
            output_name: archive_name.clone(),
            entries,
            texture_archive,
        });
        progress(&PackProgressEvent {
            message: format!("Archive packed native: name={archive_name} files={file_count}"),
            completed: planned.len(),
            total: FO4_STARFIELD_PACKED_LABELS.len(),
        });
    }

    let mut produced: Vec<String> = planned.iter().map(|p| p.output_name.clone()).collect();
    produced.sort();
    if produced != required_names {
        return Err(invalid(format!(
            "fo4:starfield packaging (R1 SD-8): produced archive set {} != the required {} \u{2014} Starfield only \
             auto-loads '- Main.ba2'/'- Textures.ba2' for a mod plugin; a missing archive here means an asset \
             class silently failed to convert.",
            py_list(&produced),
            py_list(&required_names)
        )));
    }

    // A leftover per-family archive from an earlier expanded run must not survive.
    for archive in discover_mod_archives(&archive_root, &mod_name) {
        let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !produced.contains(&name) {
            crate::util::named_fs::remove_file(&archive)?;
        }
    }
    Ok(planned)
}
