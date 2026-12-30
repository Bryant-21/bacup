use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::{ExtractEvent, extract_archive_impl, extract_one_impl, list_archive_files};
use mk_build::archive_plan::{discover_mod_archives, precombine_sidecar_names};
use mk_build::fsutil::copy2_fast;
use rayon::prelude::*;
use serde_json::Value;
use walkdir::WalkDir;

use crate::LogLevel;
use crate::model::py_truthy;
use crate::regen::archives::generated_archive_names;
use crate::regen::error::RegenError;
use crate::regen::fsx::{casefold_child_dirs, link_or_copy, overlaps_protected};
use crate::regen::types::RegenPaths;
use crate::unified::delete_packed::{DeletedMarker, clear_marker};
use crate::unified::{Runner, STREAM_ARCHIVES_MARKER};

pub const UPGRADE_LOOSE_DATA_ROOTS: [&str; 8] =
    ["Interface", "LODSettings", "Materials", "Meshes", "Music", "Scripts", "Sound", "Textures"];

const PLUGIN_SUFFIXES: [&str; 3] = ["esm", "esp", "esl"];

pub(crate) fn bsarchive_error(message: String) -> RegenError {
    if message == "extraction cancelled" { RegenError::Cancelled } else { RegenError::Native(message) }
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case(extension))
}

pub fn missing_upgrade_loose_data_roots(workspace_data: &Path) -> Vec<&'static str> {
    let Ok(read) = fs::read_dir(workspace_data) else { return UPGRADE_LOOSE_DATA_ROOTS.to_vec() };
    let present: BTreeSet<String> = read
        .filter_map(Result::ok)
        .filter(|entry| source_vfs::is_dir(&entry.path()))
        .map(|entry| entry.file_name().to_string_lossy().to_lowercase())
        .collect();
    UPGRADE_LOOSE_DATA_ROOTS.into_iter().filter(|root| !present.contains(&root.to_lowercase())).collect()
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// 0 when the local loose workspace was reused.
pub fn hydrate_upgrade_workspace_from_deployed(
    paths: &RegenPaths,
    plugin_names: &[String],
    runner: &Runner,
    workers: usize,
) -> Result<usize, RegenError> {
    let output_root = &paths.output_root;
    let deploy_data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    let protected: [&Path; 4] =
        [&paths.source_data_dir, &paths.source_extracted_dir, &paths.target_data_dir, deploy_data_dir];
    if overlaps_protected(output_root, &protected) {
        return Err(RegenError::Invalid(format!(
            "refusing to hydrate upgrade workspace inside a protected path: {}",
            output_root.display()
        )));
    }

    let workspace_data = output_root.join("data");
    if is_symlink(&workspace_data) {
        return Err(RegenError::Invalid(format!(
            "refusing to reuse symlinked upgrade workspace: {}",
            workspace_data.display()
        )));
    }
    let stream_marker = output_root.join(STREAM_ARCHIVES_MARKER);
    let mut missing_roots = missing_upgrade_loose_data_roots(&workspace_data);
    if source_vfs::is_file(&stream_marker) {
        // A streamed build keeps textures and sounds only in its archives.
        missing_roots.extend(["Sound", "Textures"]);
        missing_roots.sort_unstable();
        missing_roots.dedup();
    }
    if DeletedMarker::read(output_root).is_some() {
        // Delete While Packing empties the folders but leaves them in place.
        missing_roots = UPGRADE_LOOSE_DATA_ROOTS.to_vec();
    }

    if missing_roots.is_empty() {
        runner.emit_status("Reusing existing loose-asset workspace");
        runner.emit_log(
            LogLevel::Info,
            "upgrade: reusing existing loose assets; all 8 required data roots are present",
        );
        for archive in discover_mod_archives(output_root, &paths.mod_name, &["ba2"])? {
            crate::util::named_fs::remove_file(archive)?;
        }
        // The local files are the source; the redeploy writes fresh archives.
        for name in generated_archive_names(deploy_data_dir, plugin_names)? {
            crate::util::named_fs::remove_file(deploy_data_dir.join(name))?;
        }
        restore_deployed_sidecars(deploy_data_dir, output_root, plugin_names, runner)?;
        return Ok(0);
    }

    let missing_text = missing_roots.join(", ");
    let archive_paths: Vec<PathBuf> =
        generated_archive_names(deploy_data_dir, plugin_names)?.into_iter().map(|n| deploy_data_dir.join(n)).collect();
    if archive_paths.is_empty() {
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "upgrade: local loose assets are incomplete (missing: {missing_text}); copying the loose deployment back"
            ),
        );
        let restored = restore_loose_deployment(deploy_data_dir, output_root, &paths.mod_name, workers)?;
        if restored == 0 {
            return Err(RegenError::NotFound(format!(
                "upgrade requires deployed BA2 archives or a loose deployment of {} in {}; run a full conversion instead",
                paths.mod_name,
                deploy_data_dir.display()
            )));
        }
        restore_deployed_sidecars(deploy_data_dir, output_root, plugin_names, runner)?;
        runner.emit_log(LogLevel::Info, &format!("upgrade: restored {restored} loose file(s) from the deployment"));
        return Ok(restored);
    }

    runner.emit_log(
        LogLevel::Info,
        &format!("upgrade: local loose assets are incomplete (missing: {missing_text}); extracting deployed BA2s"),
    );
    let parent = output_root.parent().unwrap_or(Path::new("."));
    crate::util::named_fs::create_dir_all(parent)?;
    runner.emit_status("Extracting deployed BA2s into the BACUP workspace");
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "upgrade: extracting {} deployed BA2 archive(s) into {}",
            archive_paths.len(),
            workspace_data.display()
        ),
    );

    let mut extracted_files = 0usize;
    {
        let output_name = output_root.file_name().unwrap_or_default().to_string_lossy();
        let staging = tempfile::Builder::new().prefix(&format!(".{output_name}-upgrade-")).tempdir_in(parent)?;
        let staged_data = staging.path().join("data");
        fs::create_dir(&staged_data)?;

        for (index, archive_path) in archive_paths.iter().enumerate() {
            let archive_name = archive_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            runner.emit_status(&format!(
                "Extracting deployed archive {}/{}: {archive_name}",
                index + 1,
                archive_paths.len()
            ));
            let on_progress = |event: &ExtractEvent| {
                if runner.is_cancelled() {
                    return false;
                }
                runner.emit_status(&format!("Extracting {}: {}/{}", event.archive, event.completed, event.total));
                true
            };
            extracted_files += extract_archive_impl(archive_path, &staged_data, workers.max(1), Some(&on_progress))
                .map_err(bsarchive_error)?;
        }

        if is_symlink(&workspace_data) {
            return Err(RegenError::Invalid(format!(
                "refusing to replace symlinked upgrade workspace: {}",
                workspace_data.display()
            )));
        }
        if source_vfs::exists(&workspace_data) {
            if !source_vfs::is_dir(&workspace_data) {
                return Err(RegenError::Invalid(format!(
                    "upgrade workspace data path is not a directory: {}",
                    workspace_data.display()
                )));
            }
            crate::util::named_fs::remove_dir_all(&workspace_data)?;
        }
        crate::util::named_fs::create_dir_all(output_root)?;
        crate::util::named_fs::rename(&staged_data, &workspace_data)?;
    }

    for archive in discover_mod_archives(output_root, &paths.mod_name, &["ba2"])? {
        crate::util::named_fs::remove_file(archive)?;
    }
    if source_vfs::exists(&stream_marker) {
        crate::util::named_fs::remove_file(&stream_marker)?;
    }
    clear_marker(output_root)?;

    restore_deployed_sidecars(deploy_data_dir, output_root, plugin_names, runner)?;
    runner.emit_log(LogLevel::Info, &format!("upgrade: restored {extracted_files} asset file(s) from deployed BA2s"));
    Ok(extracted_files)
}

/// The path parts of `value` with `\` read as `/`, or `None` when a part is `..` or
/// absolute for the platform (on Windows a drive or UNC path; a bare leading `/` is only rooted).
fn safe_parts(value: Option<&Value>) -> Option<Vec<String>> {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(other) if !py_truthy(other) => String::new(),
        Some(Value::String(s)) => s.replace('\\', "/"),
        Some(Value::Bool(_)) => "True".to_owned(),
        Some(other) => other.to_string(),
    };
    let bytes = text.as_bytes();
    let mut parts: Vec<String> = Vec::new();
    if cfg!(windows) {
        let drive_absolute = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/';
        if drive_absolute || text.starts_with("//") {
            return None;
        }
        if text.starts_with('/') {
            parts.push("\\".to_owned());
        }
    } else if text.starts_with('/') {
        return None;
    }
    parts.extend(text.split('/').filter(|p| !p.is_empty() && *p != ".").map(str::to_owned));
    parts.iter().all(|p| p != "..").then_some(parts)
}

/// The plugin itself is skipped: the upgrade already staged the previous one.
pub fn restore_loose_deployment(
    deploy_data_dir: &Path,
    output_root: &Path,
    mod_name: &str,
    workers: usize,
) -> Result<usize, RegenError> {
    let manifest_path = deploy_data_dir.join(format!(".bacup-loose-{mod_name}.json"));
    if !source_vfs::is_file(&manifest_path) {
        return Ok(0);
    }
    let manifest: Value = serde_json::from_str(&crate::util::named_fs::source::read_to_string(&manifest_path)?)
        .map_err(|err| RegenError::Invalid(format!("{}: {err}", manifest_path.display())))?;
    let mut jobs: Vec<(PathBuf, PathBuf)> = Vec::new();
    for entry in manifest.get("files").and_then(Value::as_array).into_iter().flatten() {
        let groups = ["rel", "src_root", "src_rel"].map(|key| safe_parts(entry.get(key)));
        let [Some(rel), Some(src_root), Some(src_rel)] = groups else { continue };
        if rel.is_empty() {
            continue;
        }
        let source = rel.iter().fold(deploy_data_dir.to_path_buf(), |p, part| p.join(part));
        let tail = if src_rel.is_empty() { &rel } else { &src_rel };
        let destination = src_root.iter().chain(tail).fold(output_root.to_path_buf(), |p, part| p.join(part));
        let is_plugin = PLUGIN_SUFFIXES.iter().any(|ext| has_extension(&source, ext));
        if source_vfs::is_file(&source) && !is_plugin {
            jobs.push((source, destination));
        }
    }
    mk_core::worker_pool::install(Some(workers.max(1)), || {
        jobs.par_iter().try_for_each(|(source, destination)| {
            crate::util::named_fs::create_dir_all(destination.parent().unwrap_or(Path::new(".")))?;
            copy2_fast(source, destination)
        })
    })
    .map_err(|e| RegenError::Native(e.to_string()))??;
    Ok(jobs.len())
}

/// Brings back the files that always deploy loose beside the plugin, never in a BA2:
/// dense-terrain `Terrain/*.btd4` and the precombine CSG/CDX. Local copies win.
pub fn restore_deployed_sidecars(
    deploy_data_dir: &Path,
    output_root: &Path,
    plugin_names: &[String],
    runner: &Runner,
) -> Result<usize, RegenError> {
    let btd4_in = |root: &Path| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(root)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| source_vfs::is_file(&p) && has_extension(p, "btd4"))
            .collect();
        found.sort();
        found
    };
    let mut restored: Vec<PathBuf> = Vec::new();
    let local_terrain_exists = casefold_child_dirs(output_root, "terrain")?.iter().any(|root| !btd4_in(root).is_empty());
    if !local_terrain_exists {
        // shortcut: takes every deployed .btd4 (only BACUP conversions write them); filter by world if another mod ships one.
        for root in casefold_child_dirs(deploy_data_dir, "terrain")? {
            for path in btd4_in(&root) {
                let destination = output_root.join("Terrain").join(path.file_name().unwrap_or_default());
                crate::util::named_fs::create_dir_all(destination.parent().unwrap_or(Path::new(".")))?;
                link_or_copy(&path, &destination)?;
                restored.push(destination);
            }
        }
    }
    for plugin_name in plugin_names {
        for name in precombine_sidecar_names(plugin_name) {
            let source = deploy_data_dir.join(&name);
            if source_vfs::is_file(&source) && !source_vfs::is_file(&output_root.join(&name)) && !source_vfs::is_file(&output_root.join("data").join(&name)) {
                copy2_fast(&source, &output_root.join(&name))?;
                restored.push(output_root.join(&name));
            }
        }
    }
    if !restored.is_empty() {
        let names: Vec<String> =
            restored.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        runner.emit_log(
            LogLevel::Info,
            &format!("upgrade: restored {} loose sidecar(s) from the deployment: {}", restored.len(), names.join(", ")),
        );
    }
    Ok(restored.len())
}

fn archive_members(archive: &Path) -> Result<Vec<Vec<String>>, RegenError> {
    Ok(list_archive_files(archive)
        .map_err(RegenError::Native)?
        .into_iter()
        .map(|member| member.replace('\\', "/").split('/').map(str::to_owned).collect())
        .collect())
}

fn write_member(archive: &Path, member: &str, destination: &Path) -> Result<(), RegenError> {
    let payload = extract_one_impl(archive, member).map_err(|_| {
        RegenError::Native(format!("could not preserve {member} from outgoing archive {}", archive.display()))
    })?;
    crate::util::named_fs::create_dir_all(destination.parent().unwrap_or(Path::new(".")))?;
    crate::util::named_fs::write(destination, payload)?;
    Ok(())
}

/// Keeps `LODSettings/*.lod` members of the outgoing archives that the workspace lacks.
pub fn preserve_lod_settings_from_archives(output_root: &Path, archive_paths: &[PathBuf]) -> Result<usize, RegenError> {
    let destination_root = output_root.join("data").join("LODSettings");
    let mut existing: BTreeSet<String> = WalkDir::new(&destination_root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && has_extension(e.path(), "lod"))
        .filter_map(|e| {
            let rel = e.path().strip_prefix(&destination_root).ok()?;
            Some(rel.to_string_lossy().replace('\\', "/").to_lowercase())
        })
        .collect();
    let mut preserved = 0;
    for archive in archive_paths {
        for parts in archive_members(archive)? {
            let tail = parts.get(1..).unwrap_or_default();
            let last_is_lod = parts.last().is_some_and(|l| has_extension(Path::new(l), "lod"));
            if parts.len() < 2
                || !parts[0].eq_ignore_ascii_case("lodsettings")
                || tail.iter().any(|p| matches!(p.as_str(), "" | "." | ".."))
                || !last_is_lod
            {
                continue;
            }
            let key = tail.join("/").to_lowercase();
            if existing.contains(&key) {
                continue;
            }
            let destination = tail.iter().fold(destination_root.clone(), |p, part| p.join(part));
            write_member(archive, &parts.join("/"), &destination)?;
            existing.insert(key);
            preserved += 1;
        }
    }
    Ok(preserved)
}

pub fn preserve_anim_text_data_from_archives(output_root: &Path, archive_paths: &[PathBuf]) -> Result<usize, RegenError> {
    let destination_root = output_root.join("data").join("Meshes").join("AnimTextData");
    if source_vfs::is_dir(&destination_root) {
        crate::util::named_fs::remove_dir_all(&destination_root)?;
    }
    let mut destinations: BTreeMap<String, PathBuf> = BTreeMap::new();
    for archive in archive_paths {
        for parts in archive_members(archive)? {
            let tail = parts.get(2..).unwrap_or_default();
            if parts.len() < 3
                || !parts[0].eq_ignore_ascii_case("meshes")
                || !parts[1].eq_ignore_ascii_case("animtextdata")
                || tail.iter().any(|p| matches!(p.as_str(), "" | "." | ".."))
            {
                continue;
            }
            let destination = destinations
                .entry(tail.join("/").to_lowercase())
                .or_insert_with(|| tail.iter().fold(destination_root.clone(), |p, part| p.join(part)))
                .clone();
            write_member(archive, &parts.join("/"), &destination)?;
        }
    }
    Ok(destinations.len())
}
