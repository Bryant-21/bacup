use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use crate::api::LogLevel;
use crate::model::family_map::{UpgradePlan, resolve_upgrade_plan as family_plan};
use crate::model::source_pairs::{DEFAULT_PAIR_ID, SourcePair, get_pair};
use crate::pipeline::terrain::{TerrainDispatch, dispatch};
use crate::model::upgrade_manifest::{ManifestError, load_upgrade_manifest, requires_forced_regen, resolve_family_union};
use crate::regen::fsx::overlaps_protected;
use crate::regen::types::UPGRADE_PREVIOUS_ESM;
use crate::regen::{RegenError, RegenOptions, RegenPaths};
use crate::unified::Runner;
use crate::util::version_stamp::read_plugin_snam;

/// The installed output plugin: the deployed copy, else the one left in the workspace.
pub fn previous_output_esm(paths: &RegenPaths, plugin_name: &str) -> PathBuf {
    let deployed = paths.deploy_data_dir.as_ref().unwrap_or(&paths.target_data_dir).join(plugin_name);
    if source_vfs::is_file(&deployed) { deployed } else { paths.output_root.join(plugin_name) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainGraftPlan {
    pub graft_esm: Option<PathBuf>,
    pub reuse_terrain_navmesh: bool,
    pub run_land_cache_block: bool,
    pub force_convert_terrain: bool,
}

/// The selected manifest range declares nothing to regenerate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeNoOp {
    pub target: String,
    pub already_current: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpgradeResolution {
    Plan(UpgradePlan),
    NoOp(UpgradeNoOp),
}

pub fn plugin_is_readable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

pub fn resolve_terrain_graft(options: &RegenOptions, terrain_graft_esm: Option<&Path>, runner: &Runner) -> TerrainGraftPlan {
    let Some(graft) = terrain_graft_esm else {
        return TerrainGraftPlan {
            graft_esm: None,
            reuse_terrain_navmesh: options.re_use_land,
            run_land_cache_block: options.re_use_land,
            force_convert_terrain: false,
        };
    };
    if plugin_is_readable(graft) {
        return TerrainGraftPlan {
            graft_esm: Some(graft.to_path_buf()),
            reuse_terrain_navmesh: true,
            run_land_cache_block: false,
            force_convert_terrain: false,
        };
    }
    runner.emit_log(
        LogLevel::Warn,
        &format!("regen upgrade: terrain graft source unreadable ({}); regenerating terrain from scratch", graft.display()),
    );
    TerrainGraftPlan { graft_esm: None, reuse_terrain_navmesh: false, run_land_cache_block: false, force_convert_terrain: true }
}

/// Copies the installed plugin into the workspace before anything rebuilds it, so the
/// terrain/precombine grafts read the old version after the new ESM is written.
pub fn stage_previous_output_esm(paths: &RegenPaths, plugin_name: &str, runner: &Runner) -> Result<Option<PathBuf>, RegenError> {
    stage_output_esm(paths, plugin_name, previous_output_esm(paths, plugin_name), runner)
}

/// [`stage_previous_output_esm`] for the workspace's own plugin: the one built with the assets a
/// records-only run keeps, which a deployed copy may not be.
pub fn stage_workspace_output_esm(paths: &RegenPaths, plugin_name: &str, runner: &Runner) -> Result<Option<PathBuf>, RegenError> {
    stage_output_esm(paths, plugin_name, paths.output_root.join(plugin_name), runner)
}

fn stage_output_esm(paths: &RegenPaths, plugin_name: &str, source: PathBuf, runner: &Runner) -> Result<Option<PathBuf>, RegenError> {
    if !source_vfs::is_file(&source) {
        return Ok(None);
    }
    let staged = paths.output_root.join(UPGRADE_PREVIOUS_ESM);
    crate::util::named_fs::create_dir_all(&paths.output_root)?;
    crate::util::named_fs::source::copy(&source, &staged)?;
    runner.emit_log(LogLevel::Info, &format!("upgrade: previous {plugin_name} copied from {}", source.display()));
    Ok(Some(staged))
}

fn manifest_error(err: ManifestError) -> RegenError {
    match err {
        ManifestError::Invalid(message) => RegenError::Invalid(message),
        ManifestError::Io(err) => RegenError::Io(err),
        ManifestError::Yaml(message) => RegenError::Invalid(format!("cannot parse upgrade manifest: {message}")),
    }
}

/// `None` when `options.upgrade` is off. `from_version` is `upgrade_from`, else the SNAM of the
/// installed plugin; an unknown or missing version unions to ALL (a full-build plan).
pub fn resolve_upgrade_plan(
    paths: &RegenPaths,
    options: &RegenOptions,
    pair: Option<&SourcePair>,
) -> Result<Option<UpgradeResolution>, RegenError> {
    if !options.upgrade {
        return Ok(None);
    }
    let pair = pair.unwrap_or_else(|| get_pair(DEFAULT_PAIR_ID));
    let Some(manifest_path) = options.upgrade_manifest_path.as_deref() else {
        return Err(RegenError::Invalid("upgrade mode requires options.upgrade_manifest_path".into()));
    };
    if !source_vfs::is_file(&manifest_path) {
        return Err(RegenError::NotFound(format!("upgrade manifest not found: {}", manifest_path.display())));
    }
    let manifest = load_upgrade_manifest(manifest_path).map_err(manifest_error)?;

    let from_version = match &options.upgrade_from {
        Some(version) => Some(version.clone()),
        None => read_plugin_snam(&previous_output_esm(paths, pair.output_plugin_name())),
    };
    let target = options.mod_version.clone().filter(|v| !v.is_empty()).unwrap_or_else(|| manifest.current.clone());
    let conversion_id = pair.pair_id.as_str();
    let family_union = resolve_family_union(&manifest, from_version.as_deref(), &target, conversion_id).map_err(manifest_error)?;
    let force_regen = requires_forced_regen(&manifest, from_version.as_deref(), &target, conversion_id).map_err(manifest_error)?;
    if family_union.is_empty() && !force_regen {
        let already_current = from_version.as_deref() == Some(target.as_str());
        return Ok(Some(UpgradeResolution::NoOp(UpgradeNoOp { target, already_current })));
    }
    let families = if force_regen { BTreeSet::from(["ALL".to_owned()]) } else { family_union };
    let mut plan = family_plan(&families).map_err(|err| RegenError::Invalid(err.to_string()))?;
    plan.force_regen = force_regen;
    Ok(Some(UpgradeResolution::Plan(plan)))
}

fn refuse_protected_output(paths: &RegenPaths) -> Result<(), RegenError> {
    let mut protected: Vec<&Path> = vec![&paths.source_data_dir, &paths.source_extracted_dir, &paths.target_data_dir];
    if let Some(deploy) = &paths.deploy_data_dir {
        protected.push(deploy);
    }
    if overlaps_protected(&paths.output_root, &protected) {
        return Err(RegenError::Invalid(format!("refusing to clean protected conversion path: {}", paths.output_root.display())));
    }
    Ok(())
}

pub fn clean_forced_regen_output(paths: &RegenPaths, runner: &Runner) -> Result<(), RegenError> {
    let extracted_dir = &paths.source_extracted_dir;
    if !source_vfs::is_dir(&extracted_dir) {
        return Err(RegenError::NotFound(format!(
            "forced regen requires an existing source extracted directory: {}. Extract the game in Settings > Extraction before converting.",
            extracted_dir.display()
        )));
    }
    refuse_protected_output(paths)?;
    let output_root = &paths.output_root;
    if source_vfs::exists(&output_root) && !source_vfs::is_dir(&output_root) {
        return Err(RegenError::Io(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("conversion output root is not a directory: {}", output_root.display()),
        )));
    }
    if source_vfs::is_dir(&output_root) {
        runner.emit_status("Clearing previous conversion output");
        runner.emit_log(LogLevel::Info, &format!("forced regen: clearing local output {}", output_root.display()));
        crate::util::named_fs::remove_dir_all(output_root)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordsOnlyTerrain {
    /// Grafted from the previous output (the native graft is FO76-only).
    Graft,
    /// Emitted by the record track from the source plugin, as on a full run.
    FromRecords,
    Absent,
}

pub fn records_only_terrain(pair: &SourcePair) -> RecordsOnlyTerrain {
    if pair.source_game == "fo76" {
        RecordsOnlyTerrain::Graft
    } else if dispatch(pair.source_game) == TerrainDispatch::RustTranslated {
        RecordsOnlyTerrain::FromRecords
    } else {
        RecordsOnlyTerrain::Absent
    }
}

/// Warnings for planned creature families whose animation data is not on disk. Records-only builds no graph assets or
/// AnimTextData, so a family that became convertible since the last full run has records and nothing to animate them.
/// AnimTextData buckets are keyed by subgraph id, not family, so a missing tree names every planned family.
pub fn missing_creature_animation_warnings(output_root: &Path) -> Vec<String> {
    let Ok(bytes) = source_vfs::read(output_root.join("debug/creature_corpus/plan.json")) else { return Vec::new() };
    let Ok(plan) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return Vec::new() };
    let data = output_root.join("data");
    let anim_text_present = std::fs::read_dir(data.join("Meshes/AnimTextData/AnimationFileData")).is_ok_and(|mut dir| dir.next().is_some());
    let mut missing_graphs = BTreeSet::new();
    let mut planned = BTreeSet::new();
    let jobs = plan.get("jobs").and_then(|jobs| jobs.as_array()).map_or(&[][..], Vec::as_slice);
    for job in jobs.iter().filter(|job| job.get("unsupported_capability").is_none_or(serde_json::Value::is_null)) {
        let Some(family) = job.get("family_id").and_then(|family| family.as_str()) else { continue };
        let on_disk = |relative: &str| source_vfs::exists(&data.join(relative.replace('\\', "/")));
        let graphs = job.get("graph_paths").and_then(|graphs| graphs.as_array()).map_or(&[][..], Vec::as_slice);
        let publish_root = job.get("publish_root").and_then(|root| root.as_str()).unwrap_or_default();
        planned.insert(family.to_owned());
        if !on_disk(publish_root) || !graphs.iter().filter_map(|graph| graph.as_str()).all(on_disk) {
            missing_graphs.insert(family.to_owned());
        }
    }
    let mut warnings = Vec::new();
    if !missing_graphs.is_empty() {
        let names = missing_graphs.into_iter().collect::<Vec<_>>().join(", ");
        warnings.push(format!("records-only: creature families with records but no graph assets on disk (a full regen builds them): {names}"));
    }
    if !planned.is_empty() && !anim_text_present {
        let names = planned.into_iter().collect::<Vec<_>>().join(", ");
        warnings.push(format!("records-only: no AnimTextData on disk for the planned creature families (a full regen builds it): {names}"));
    }
    warnings
}

/// Drops the workspace's compiled PEX and decompiled/patched PSC before an upgrade recompiles
/// them, so orphans from a prior script set cannot be repacked against the rebuilt ESM's VMAD.
pub fn clean_scripts_output(paths: &RegenPaths, runner: &Runner) -> Result<(), RegenError> {
    refuse_protected_output(paths)?;
    let mut removed: Vec<&str> = Vec::new();
    for relative in ["data/Scripts", "Scripts/Source/User"] {
        let target = relative.split('/').fold(paths.output_root.clone(), |acc, part| acc.join(part));
        if target.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(RegenError::Invalid(format!("refusing to clean symlinked script path: {}", target.display())));
        }
        if source_vfs::is_dir(&target) {
            crate::util::named_fs::remove_dir_all(&target)?;
            removed.push(relative);
        }
    }
    if !removed.is_empty() {
        runner.emit_status("Clearing previous script output");
        runner.emit_log(
            LogLevel::Info,
            &format!("upgrade: cleared stale script output ({}) before recompiling", removed.join(", ")),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creature_families_without_animation_data_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(missing_creature_animation_warnings(root).is_empty(), "no plan, no warning");
        let plan = root.join("debug/creature_corpus/plan.json");
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        let job = |family: &str, root_dir: &str, graph: &str, unsupported: serde_json::Value| {
            serde_json::json!({"family_id": family, "publish_root": root_dir, "graph_paths": [graph], "unsupported_capability": unsupported})
        };
        let jobs = serde_json::json!({"jobs": [
            job("gecko", "Meshes/Actors/Gecko", "Meshes/Actors/Gecko/Behavior.hkx", serde_json::Value::Null),
            job("rat", "Meshes/Actors/Rat", "Meshes/Actors/Rat/Behavior.hkx", serde_json::Value::Null),
            job("skipped", "Meshes/Actors/Skipped", "Meshes/Actors/Skipped/Behavior.hkx", serde_json::json!("needs_x")),
        ]});
        std::fs::write(&plan, serde_json::to_vec(&jobs).unwrap()).unwrap();
        let gecko = root.join("data/Meshes/Actors/Gecko/Behavior.hkx");
        std::fs::create_dir_all(gecko.parent().unwrap()).unwrap();
        std::fs::write(&gecko, b"x").unwrap();
        let warnings = missing_creature_animation_warnings(root);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("graph assets") && warnings[0].ends_with(": rat"), "{warnings:?}");
        assert!(warnings[1].contains("AnimTextData") && warnings[1].ends_with(": gecko, rat"), "{warnings:?}");

        let bucket = root.join("data/Meshes/AnimTextData/AnimationFileData/1.txt");
        std::fs::create_dir_all(bucket.parent().unwrap()).unwrap();
        std::fs::write(&bucket, b"x").unwrap();
        let warnings = missing_creature_animation_warnings(root);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }
}
