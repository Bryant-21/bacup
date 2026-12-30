//! Returns the `RegenResult` of `deploy_existing` with `deployed` false.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use mk_build::BuildError;
use mk_build::archive_plan::discover_mod_archives;
use mk_build::hooks::BuildHooks;
use mk_build::ini::{IniFlavor, archive_names_for_plugins, remove_archives, unique_archive_names};
use mk_build::ini_state::restore_state;
use mk_build::undeploy::{UndeployOptions, undeploy_mod};
use serde_json::json;

use crate::regen::archives::{
    expose_plugin_mod_dir, generated_archive_names, remove_precombine_sidecars, remove_tracked_loose_deployment,
};
use crate::regen::deploy::plugin_names_or_default;
use crate::regen::types::RUNTIME_ARCHIVE_INI_STATE;
use crate::regen::{RegenError, RegenPaths, RegenResult, SharedTiming};
use crate::util::timing_report::TimingReport;

/// Undeploy never builds, so no build hook runs.
struct UndeployHooks;

impl BuildHooks for UndeployHooks {
    fn validate_authoring(&self, _: &Path) -> Result<Vec<String>, BuildError> {
        Err(BuildError::Message("regen undeploy never validates authoring".into()))
    }
    fn build_plugin(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
        Err(BuildError::Message("regen undeploy never builds plugins".into()))
    }
    fn pack_behavior_xml(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
        Err(BuildError::Message("regen undeploy never packs behaviors".into()))
    }
    fn resize_textures(&self, _: &Path, _: &Path, _: u32, _: &[&str]) -> Result<(), BuildError> {
        Err(BuildError::Message("regen undeploy never resizes textures".into()))
    }
    fn list_patches(&self, _: &Path) -> Result<Vec<String>, BuildError> {
        Ok(Vec::new())
    }
    fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf {
        mod_dir.join(patch)
    }
    fn patch_plugin_name(&self, _: &Path, patch: &str) -> String {
        patch.to_owned()
    }
    fn plugin_ext(&self, _: &Path, _: Option<&str>) -> String {
        "esp".to_owned()
    }
}

fn stem_of(plugin_name: &str) -> String {
    Path::new(plugin_name).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Plugin files, `.ba2`/`.bsa` archives and `Strings/<stem>_*`
/// files named after the plugin stem. Returns the removed names in deletion order.
pub fn undeploy_output_mod_files(plugin_stem: &str, game_data_dir: &Path) -> Result<Vec<String>, RegenError> {
    let mut removed = Vec::new();
    for extension in ["esp", "esl", "esm"] {
        let name = format!("{plugin_stem}.{extension}");
        let path = game_data_dir.join(&name);
        if source_vfs::is_file(&path) {
            crate::util::named_fs::remove_file(&path)?;
            removed.push(name);
        }
    }
    for archive in discover_mod_archives(game_data_dir, plugin_stem, &["ba2", "bsa"])? {
        crate::util::named_fs::remove_file(&archive)?;
        removed.push(archive.file_name().unwrap_or_default().to_string_lossy().into_owned());
    }
    let strings_dir = game_data_dir.join("Strings");
    if source_vfs::is_dir(&strings_dir) {
        let prefix = format!("{}_", plugin_stem.to_lowercase());
        let mut matches = Vec::new();
        for entry in crate::util::named_fs::read_dir(&strings_dir)? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if source_vfs::is_file(&path) && name.to_lowercase().starts_with(&prefix) {
                matches.push(name);
            }
        }
        matches.sort();
        for name in matches {
            crate::util::named_fs::remove_file(strings_dir.join(&name))?;
            removed.push(format!("Strings/{name}"));
        }
    }
    Ok(removed)
}

/// A not-found error means the mod workspace is missing.
fn is_not_found(error: &RegenError) -> bool {
    match error {
        RegenError::NotFound(_) => true,
        RegenError::Io(err) => err.kind() == io::ErrorKind::NotFound,
        RegenError::Build(BuildError::Io { source, .. }) => source.kind() == io::ErrorKind::NotFound,
        _ => false,
    }
}

fn undeploy_output_mods(
    output_root_name: &str,
    plugin_names: &[String],
    project_root: &Path,
    game_data_dir: &Path,
) -> Result<Vec<String>, RegenError> {
    let mut removed = Vec::new();
    let id_maps = crate::regen::user_mod::id_map_file_name(output_root_name);
    if source_vfs::is_file(&game_data_dir.join(&id_maps)) {
        crate::util::named_fs::remove_file(game_data_dir.join(&id_maps))?;
        removed.push(id_maps);
    }
    for plugin_name in plugin_names {
        let plugin_stem = stem_of(plugin_name);
        let attempt = || -> Result<Vec<String>, RegenError> {
            let _alias = expose_plugin_mod_dir(output_root_name, plugin_name, project_root)?;
            let options = UndeployOptions {
                game: "fo4".into(),
                game_data_dir: game_data_dir.to_path_buf(),
                project_root: Some(project_root.to_path_buf()),
                ..Default::default()
            };
            let mut emit = crate::regen::deploy::deployer_line;
            let mut names = undeploy_mod(output_root_name, &options, &UndeployHooks, &mut emit)?;
            if output_root_name != plugin_stem {
                names.extend(undeploy_output_mod_files(&plugin_stem, game_data_dir)?);
            }
            Ok(names)
        };
        match attempt() {
            Ok(names) => removed.extend(names),
            Err(error) if is_not_found(&error) => {
                if output_root_name != plugin_stem {
                    removed.extend(undeploy_output_mod_files(output_root_name, game_data_dir)?);
                }
                removed.extend(undeploy_output_mod_files(&plugin_stem, game_data_dir)?);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

fn undeploy_main(paths: &RegenPaths, plugin_names: &[String], timing: &mut TimingReport, started: Instant) -> Result<(), RegenError> {
    let output_root = paths.output_root.as_path();
    let diagnostics_root = paths.diagnostics_root.as_deref().unwrap_or(output_root);
    let game_data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    let undeploys_virtual_data = paths.deploy_data_dir.is_some();
    let ck_ini_path = paths.target_ck_ini_path.as_path();
    let runtime_ini_target: Option<&Path> = match (&paths.runtime_ini_path, undeploys_virtual_data) {
        (Some(path), _) => Some(path),
        (None, false) => Some(&paths.target_custom_ini_path),
        (None, true) => None,
    };
    let archive_plugin_names = [format!("{}.esm", paths.mod_name)];
    let mut archive_name_inputs = generated_archive_names(game_data_dir, &archive_plugin_names)?;
    archive_name_inputs.extend(generated_archive_names(output_root, &archive_plugin_names)?);
    if !undeploys_virtual_data {
        archive_name_inputs.extend(archive_names_for_plugins(&archive_plugin_names, ck_ini_path, IniFlavor::Regen)?);
    }
    let archive_names = unique_archive_names(&archive_name_inputs);

    let undeploy_started = Instant::now();
    let project_root = output_root.parent().and_then(Path::parent).unwrap_or(Path::new(""));
    let mut removed_files = undeploy_output_mods(&paths.mod_name, plugin_names, project_root, game_data_dir)?;
    removed_files.extend(remove_tracked_loose_deployment(game_data_dir, &paths.mod_name)?);
    removed_files.extend(remove_precombine_sidecars(game_data_dir, plugin_names)?);
    for plugin in plugin_names {
        let kept_overlay = lodgen_native::input::persisted_object_lod_overlay(&game_data_dir.join(plugin));
        if source_vfs::is_file(&kept_overlay) {
            crate::util::named_fs::remove_file(&kept_overlay)?;
            removed_files.push(kept_overlay.file_name().unwrap_or_default().to_string_lossy().into_owned());
        }
    }

    let removed_ini_entries = if undeploys_virtual_data {
        Vec::new()
    } else {
        remove_archives(&archive_names, ck_ini_path)?
    };
    let (removed_runtime_ini_entries, runtime_ini_state_restored) = match runtime_ini_target {
        None => (Vec::new(), false),
        Some(target) => {
            let removed = remove_archives(&archive_names, target)?;
            let restored = restore_state(&output_root.join(RUNTIME_ARCHIVE_INI_STATE), target)?;
            (removed, restored)
        }
    };
    timing.record(
        "undeploy",
        undeploy_started.elapsed().as_secs_f64(),
        &[
            ("plugins", json!(plugin_names)),
            ("deploy_data_dir", json!(game_data_dir.display().to_string())),
            ("removed_files", json!(removed_files.len())),
            ("removed_ini_entries", json!(removed_ini_entries.len())),
            ("removed_runtime_ini_entries", json!(removed_runtime_ini_entries.len())),
            ("runtime_ini_state_restored", json!(runtime_ini_state_restored)),
            ("ini_updates_skipped", json!(runtime_ini_target.is_none())),
        ],
    );
    timing.write_json(&diagnostics_root.join("conversion_timing.json"), Some(started.elapsed().as_secs_f64()))?;
    log::info!(
        target: "regen",
        "regen undeploy removed files={} CK archive INI entries={} runtime archive INI entries={}",
        removed_files.len(),
        removed_ini_entries.len(),
        removed_runtime_ini_entries.len()
    );
    Ok(())
}

pub fn undeploy(
    paths: &RegenPaths,
    plugin_names: Option<Vec<String>>,
    timing: Option<SharedTiming>,
) -> Result<RegenResult, RegenError> {
    paths.validate_source_destinations()?;
    let started = Instant::now();
    let timing = timing.unwrap_or_else(|| Arc::new(Mutex::new(TimingReport::new())));
    let names = plugin_names_or_default(plugin_names);
    undeploy_main(paths, &names, &mut timing.lock().unwrap_or_else(|e| e.into_inner()), started)?;
    Ok(RegenResult {
        exit_code: 0,
        output_root: paths.output_root.clone(),
        elapsed_seconds: 0.0,
        deployed: false,
        failures: Vec::new(),
        warnings: Vec::new(),
    })
}
