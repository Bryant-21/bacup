//! The source game's BA2/BSA archives mounted at `source_extracted_dir` for the run (real files there still win).

use std::sync::Arc;

use bsarchive_native::source_vfs::ArchiveSource;
use materials_native::sf_mat_json;

use crate::api::LogLevel;
use crate::regen::{RegenError, RegenPaths};
use crate::unified::Runner;

/// Extracted files win over the archives, so a game update since the extraction mixes old assets and strings into the run.
pub fn warn_if_extraction_stale(paths: &RegenPaths, source_game: &str, runner: &Runner) {
    let Some(manifest) = mk_index::extraction::load_manifest(&paths.source_extracted_dir) else { return };
    let Some(stored) = manifest["archives"].as_object() else { return };
    let format = mk_core::game_profiles::get_profile(source_game).map_or("ba2", |profile| profile.archive_format);
    let archives = mk_index::extraction::find_archives(&paths.source_data_dir, format);
    // Names and sizes only: the app and the extractor write the manifest's path and mtimes differently.
    let unchanged = archives.len() == stored.len()
        && archives.iter().all(|archive| {
            let name = archive.file_name().unwrap_or_default().to_string_lossy();
            let size = std::fs::metadata(archive).map(|meta| meta.len()).ok();
            stored.get(name.as_ref()).and_then(|entry| entry["size"].as_u64()).is_some_and(|stored| Some(stored) == size)
        });
    if !unchanged {
        runner.emit_log(
            LogLevel::Warn,
            &format!(
                "{} was extracted {} and the game's archives have changed since: re-extract it, or its old files are used",
                paths.source_extracted_dir.display(),
                manifest["extracted_at"].as_str().unwrap_or("at an unknown time")
            ),
        );
    }
}

pub fn mount(paths: &RegenPaths, source_game: &str, runner: &Runner) -> Result<source_vfs::MountGuard, RegenError> {
    let format = mk_core::game_profiles::get_profile(source_game).map_or("ba2", |profile| profile.archive_format);
    let archives = mk_index::extraction::find_archives(&paths.source_data_dir, format);
    if archives.is_empty() {
        return Err(RegenError::NotFound(format!(
            "--source-archives: no .{format} archives in {}",
            paths.source_data_dir.display()
        )));
    }
    let mut source = ArchiveSource::open(&archives).map_err(RegenError::Native)?;
    let files = source.file_count();
    let skipped = std::mem::take(&mut source.skipped);
    let source: Arc<dyn source_vfs::Source> = Arc::new(source);
    let archives_only = source_vfs::mount(&paths.source_extracted_dir, source.clone());
    // The overlay mount replaces the archives-only one at the same root; dropping that guard leaves it.
    let guard = if source_game == "starfield" { mount_starfield_materials(paths, source, runner)? } else { archives_only };
    // Mirror the install's loose .psc sources next to the archive contents, as the extractor does (small, real files win).
    if let Some(install) = paths.source_data_dir.parent()
        && let Some(papyrus) = mk_index::extraction::resolve_papyrus_source_dir(install, source_game)
    {
        mk_index::extraction::sync_papyrus_sources(&papyrus, &paths.source_extracted_dir)
            .map_err(|e| RegenError::Native(format!("--source-archives: copying Papyrus sources: {e}")))?;
    }
    // esp memory-maps string tables by path, so they become real files (FO76: ~200 MB, all languages).
    let strings = source_vfs::walk_files(paths.source_extracted_dir.join("strings"));
    for table in &strings {
        source_vfs::materialize(table, &paths.source_extracted_dir)
            .map_err(|e| RegenError::Native(format!("--source-archives: writing {}: {e}", table.display())))?;
    }
    for (path, error) in &skipped {
        runner.emit_log(LogLevel::Warn, &format!("source archives: skipped {}: {error}", path.display()));
    }
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "source archives: {} {format} archive(s), {files} files, read in place at {}",
            archives.len(),
            paths.source_extracted_dir.display()
        ),
    );
    Ok(guard)
}

/// Starfield's archives hold materials only as `materialsbeta.cdb` files (the base game's, then one per DLC/Creation).
/// The run needs the loose JSON `.mat` files an extraction would write, so they are generated from the CDBs.
fn mount_starfield_materials(
    paths: &RegenPaths,
    archives: Arc<dyn source_vfs::Source>,
    runner: &Runner,
) -> Result<source_vfs::MountGuard, RegenError> {
    // shortcut: creations merge in name order, not plugin load order; they rarely share a .mat. Upgrade if one must override another.
    let mut creations: Vec<String> = archives
        .keys_under(&format!("{}/", sf_mat_json::CREATIONS_DIR))
        .into_iter()
        .filter(|key| key.to_ascii_lowercase().ends_with("/materialsbeta.cdb"))
        .map(str::to_owned)
        .collect();
    creations.sort_by_key(|key| key.to_ascii_lowercase());
    let keys: Vec<String> = std::iter::once(sf_mat_json::CDB_KEY.to_owned()).chain(creations).collect();
    let cdbs = keys
        .iter()
        .map(|key| {
            let path = paths.source_extracted_dir.join(key);
            source_vfs::read(&path).map_err(|e| RegenError::Native(format!("--source-archives: reading {}: {e}", path.display())))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let cdbs: Vec<&[u8]> = cdbs.iter().map(Vec::as_slice).collect();
    let materials = sf_mat_json::MatJsonSource::from_cdbs(&cdbs)
        .map_err(|e| RegenError::Native(format!("--source-archives: parsing the material CDBs: {e}")))?;
    runner.emit_log(
        LogLevel::Info,
        &format!("source archives: {} Starfield .mat file(s) served from {}", materials.material_count(), keys.join(", ")),
    );
    let overlay = source_vfs::Overlay(vec![archives, Arc::new(materials)]);
    Ok(source_vfs::mount(&paths.source_extracted_dir, Arc::new(overlay)))
}
