//! BACUP's Advanced "Partial run" and `bacup-regen` both call these.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::api::{LodMode, LogLevel, ResumePhase};
use crate::model::models::PhaseSelection;
use crate::model::source_pairs::{DEFAULT_PAIR_ID, SourcePair, get_pair};
use crate::regen::full::{FullRegenArgs, run_full_regen};
use crate::regen::resume::require_existing_plugins;
use crate::regen::{BuildOptionOverrides, RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult};
use crate::unified::Runner;

const CLEARED_ASSET_TOPS: [&str; 3] = ["meshes", "textures", "materials"];
const CLEARED_ASSET_SUFFIXES: [&str; 4] = [".nif", ".bgsm", ".bgem", ".dds"];
const KEPT_ASSET_DIRS: [&str; 5] = ["lod", "precombined", "terrain", "interface", "f4fs"];

pub fn run_assets_only(
    paths: &RegenPaths,
    options: RegenOptions,
    pair: &'static SourcePair,
    runner: &Runner,
    plugin_names: Option<Vec<String>>,
    clear: bool,
    backend: &dyn RegenBackend,
) -> Result<RegenResult, RegenError> {
    paths.validate_source_destinations()?;
    let plugins = plugin_names.unwrap_or_else(|| vec![pair.output_plugin_name().to_owned()]);
    require_existing_plugins(paths, &plugins, ResumePhase::Nifs)?;
    if clear {
        runner.emit_log(LogLevel::Info, "Clearing meshes, textures and materials (keeping LOD, precombines, UI)");
        let removed = clear_asset_outputs(&paths.output_root.join("data"))?;
        runner.emit_log(LogLevel::Info, &format!("Cleared {removed} asset files"));
    }
    let args = full_regen_args(pair, assets_only_phases());
    run_full_regen(paths, assets_only_options(options), args, runner, backend)
}

pub fn run_tales_features_only(
    paths: &RegenPaths,
    options: RegenOptions,
    _phases: PhaseSelection,
    runner: &Runner,
    backend: &dyn RegenBackend,
) -> Result<RegenResult, RegenError> {
    paths.validate_source_destinations()?;
    require_existing_plugins(paths, &default_plugins(), ResumePhase::Nifs)?;
    let args = full_regen_args(get_pair(DEFAULT_PAIR_ID), tales_features_phases());
    run_full_regen(paths, tales_features_options(options), args, runner, backend)
}

pub fn clear_asset_outputs(data_dir: &Path) -> io::Result<usize> {
    let ui_files = tales_ui_manifest_files(data_dir)?;
    let mut removed = 0;
    for top in CLEARED_ASSET_TOPS {
        if let Some(root) = child_dir_ci(data_dir, top)? {
            removed += clear_under(data_dir, &root, &ui_files)?;
        }
    }
    Ok(removed)
}

pub fn assets_only_options(mut options: RegenOptions) -> RegenOptions {
    options.deploy = false;
    options.lod_mode = LodMode::None;
    options.build_precombines = false;
    options.generate_previs = false;
    options.generate_anim_text_data = false;
    options.write_land_cache = false;
    options.post_phases_only = Some(vec!["Upgrade FO4 Materials".to_owned(), "Repair Face Heads".to_owned()]);
    options
}

pub fn assets_only_phases() -> PhaseSelection {
    PhaseSelection { convert_nifs: true, convert_textures: true, convert_materials: true, ..no_phases() }
}

pub fn tales_features_options(mut options: RegenOptions) -> RegenOptions {
    options.deploy = false;
    options.lod_mode = LodMode::None;
    options.build_precombines = false;
    options.generate_previs = false;
    options.generate_anim_text_data = false;
    options.write_land_cache = false;
    options.upgrade_fo4_materials = false;
    options.bake_lighting = false;
    options.bake_world = false;
    options.write_lodl = false;
    options.post_phases_skip = vec!["Generate Item Icons".to_owned()];
    options
}

pub fn tales_features_phases() -> PhaseSelection {
    no_phases()
}

pub(super) fn no_phases() -> PhaseSelection {
    PhaseSelection {
        translate_records: false,
        convert_placed_records: false,
        convert_npc_faces: false,
        convert_terrain: false,
        convert_nifs: false,
        convert_lod: false,
        convert_textures: false,
        convert_materials: false,
        convert_havok: false,
        synthesize_drivers: false,
        convert_animations: false,
        convert_scripts: false,
        copy_sounds: false,
        build_esp: false,
        regenerate_modt: false,
        rebuild_cell_offsets: false,
        generate_anim_text_data: false,
        build_precombines: false,
        generate_previs: false,
        lod_mode: LodMode::None,
    }
}

fn full_regen_args(pair: &'static SourcePair, phases: PhaseSelection) -> FullRegenArgs {
    FullRegenArgs {
        pair: Some(pair),
        phases,
        lod_settings: None,
        lod_worldspaces: None,
        timing: None,
        build_option_overrides: BuildOptionOverrides::default(),
        terrain_graft_esm: None,
    }
}

fn default_plugins() -> Vec<String> {
    get_pair(DEFAULT_PAIR_ID).source_plugins.iter().map(|name| (*name).to_owned()).collect()
}

/// Lowercase data-relative paths the Tales UI converters list
/// in `Interface/B21/**/*.json`, with one leading `data/` stripped.
fn tales_ui_manifest_files(data_dir: &Path) -> io::Result<HashSet<String>> {
    let mut kept = HashSet::new();
    let Some(interface) = child_dir_ci(data_dir, "interface")? else { return Ok(kept) };
    let Some(b21) = child_dir_ci(&interface, "b21")? else { return Ok(kept) };
    for entry in walkdir::WalkDir::new(&b21).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() || !has_json_extension(entry.path()) {
            continue;
        }
        let Ok(text) = source_vfs::read_to_string(entry.path()) else { continue };
        let Ok(manifest) = serde_json::from_str::<Value>(&text) else { continue };
        let Some(files) = manifest.get("files").and_then(Value::as_array) else { continue };
        for item in files {
            let path = if item.is_object() { item.get("path") } else { Some(item) };
            if let Some(path) = path.and_then(Value::as_str) {
                kept.insert(normalise_manifest_path(path));
            }
        }
    }
    Ok(kept)
}

fn normalise_manifest_path(path: &str) -> String {
    let lower = path.replace('\\', "/").to_lowercase();
    match lower.strip_prefix("data/") {
        Some(stripped) => stripped.to_owned(),
        None => lower,
    }
}

fn has_json_extension(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

fn clear_under(data_dir: &Path, root: &Path, ui_files: &HashSet<String>) -> io::Result<usize> {
    let mut removed = 0;
    let walk = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| entry.depth() == 0 || !(entry.file_type().is_dir() && is_kept_dir(entry.file_name())));
    for entry in walk {
        let Ok(entry) = entry else { continue };
        if entry.depth() == 0 || source_vfs::is_dir(&entry.path()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        // _bacup_face copies are written by the record phase, which --assets-only skips.
        if !CLEARED_ASSET_SUFFIXES.iter().any(|suffix| name.ends_with(suffix)) || name.ends_with("_bacup_face.dds") {
            continue;
        }
        if ui_files.contains(&relative_key(data_dir, entry.path())) {
            continue;
        }
        crate::util::named_fs::remove_file(entry.path())?;
        removed += 1;
    }
    Ok(removed)
}

fn is_kept_dir(name: &OsStr) -> bool {
    KEPT_ASSET_DIRS.contains(&name.to_string_lossy().to_lowercase().as_str())
}

fn relative_key(data_dir: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(data_dir).unwrap_or(path);
    let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
    parts.join("/").to_lowercase()
}

fn child_dir_ci(dir: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    for entry in crate::util::named_fs::read_dir(dir)? {
        let path = entry?.path();
        if source_vfs::is_dir(&path) && path.file_name().is_some_and(|file| file.to_string_lossy().to_lowercase() == name) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
