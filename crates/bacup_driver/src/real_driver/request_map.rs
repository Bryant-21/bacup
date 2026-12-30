//! Settings are read fresh per call. The panel's "effective" toggles (dense land, stream, native assets, the default LOD
//! mode) are already folded into the request by the UI, so they are carried, not recomputed.

use std::path::{Path, PathBuf};

use mk_build::ini::{default_custom_ini, default_game_ini, starfield_custom_ini};
use mk_build::target::{InstallTarget, resolve_deploy_and_ini};
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::api::{DriverError, Fo76Source, InstallLocation, LodMode, PairId, RunMode, RunRequest};
use crate::model::source_pairs::{SourcePair, get_pair, present_optional_plugins};
use crate::regen::config::{self, RegenConfig};
pub use crate::regen::config::{build_option_overrides, effective_lod_mode, upgrade_manifest_path};
use crate::regen::fsx::overlaps_protected;
use crate::regen::RegenError;
use crate::regen::types::{RegenOptions, RegenPaths};
use crate::regen::user_mod;
use crate::unified::UnifiedError;
use crate::util::lod_settings::load_profile_settings;

fn supported_pair(pair: PairId) -> Result<&'static SourcePair, DriverError> {
    Ok(get_pair(pair))
}

pub const XDI_PATH_KEY: &str = "xdi_esm";
pub const MODS_PATH_KEY: &str = "mods_dir";

fn text(paths: &Map<String, Value>, key: &str) -> String {
    paths.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// The root itself when it is already a `Data` folder.
fn data_dir(root_dir: &str) -> PathBuf {
    let root = Path::new(root_dir);
    if root.file_name().is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("data")) {
        root.to_path_buf()
    } else {
        root.join("Data")
    }
}

pub fn fusion_shaders_dll(settings: &ToolkitSettings, request: &RunRequest) -> Option<PathBuf> {
    const DLL: &str = "F4SE/Plugins/F4FS.dll";
    if let Some(folder) = &request.install.path {
        let dll = folder.join(DLL);
        if source_vfs::is_file(&dll) {
            return Some(dll);
        }
        if request.install.location == InstallLocation::Mo2 {
            if let Some(mods) = folder.parent() {
                let mut candidates: Vec<PathBuf> = std::fs::read_dir(mods).ok().into_iter().flatten()
                    .filter_map(Result::ok).map(|entry| entry.path().join(DLL)).filter(|dll| source_vfs::is_file(&dll)).collect();
                candidates.sort();
                if let Some(dll) = candidates.into_iter().next() {
                    return Some(dll);
                }
            }
        }
    }
    let root = text(&settings.get_game_paths("fo4"), "root_dir");
    if root.trim().is_empty() {
        return None;
    }
    let dll = data_dir(&root).join(DLL);
    source_vfs::is_file(&dll).then_some(dll)
}

/// A path the player picked, in Fallout 4's saved paths.
pub fn picked_path(fo4: &Map<String, Value>, key: &str) -> Option<PathBuf> {
    Some(text(fo4, key)).filter(|path| !path.trim().is_empty()).map(PathBuf::from)
}

fn kebab<T: Serialize>(value: T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

fn install_location_name(location: InstallLocation) -> String {
    match location {
        InstallLocation::Mo2 => "mo2",
        InstallLocation::Game => "game",
        InstallLocation::Vortex => "vortex",
        InstallLocation::None => "none",
    }
    .to_owned()
}

fn install_path_text(request: &RunRequest) -> String {
    request.install.path.as_deref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

fn custom_ini(pair: PairId) -> PathBuf {
    if pair == PairId::Fo4Starfield { starfield_custom_ini() } else { default_custom_ini() }
}
pub fn install_target(request: &RunRequest) -> InstallTarget {
    resolve_deploy_and_ini(
        &install_location_name(request.install.location),
        &install_path_text(request),
        &custom_ini(request.pair),
        request.install.mo2_use_profile_ini,
    )
}

/// `<app>/mods/<name>`, else the first `BACUP Workspace` above the
/// app folder that keeps clear of every protected path.
fn conversion_output_root(app_root: &Path, mod_name: &str, protected: &[&Path]) -> Result<PathBuf, DriverError> {
    let direct = app_root.join("mods").join(mod_name);
    if !overlaps_protected(&direct, protected) {
        return Ok(direct);
    }
    app_root
        .ancestors()
        .map(|parent| parent.join("BACUP Workspace").join("mods").join(mod_name))
        .find(|candidate| !overlaps_protected(candidate, protected))
        .ok_or_else(|| {
            DriverError::Other("could not find a conversion workspace outside protected game paths".into())
        })
}

pub fn regen_paths(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<RegenPaths, DriverError> {
    let pair = supported_pair(request.pair)?;
    let source = settings.get_game_paths(pair.source_install_game);
    let target = settings.get_game_paths(pair.target_game);
    let mut source_root = text(&source, "root_dir");
    if pair.pair_id == PairId::Fo76Fo4 && request.fo76_source == Fo76Source::Playtest {
        let playtest = text(&source, "pts_root_dir");
        if !playtest.trim().is_empty() {
            source_root = playtest.trim().to_owned();
        }
    }
    let target_root = text(&target, "root_dir");
    let source_extracted = text(&source, "extracted_dir");
    let target_extracted = text(&target, "extracted_dir");
    let source_data_dir = mk_core::game_profiles::data_dir(pair.source_install_game, Path::new(&source_root));
    let target_data_dir = data_dir(&target_root);
    let install = install_target(request);

    let mut merge_primary = Vec::new();
    let base_data_dirs = vec![source_data_dir.clone()];
    if pair.merge.is_some() {
        merge_primary.extend(pair.source_plugins.iter().map(|name| source_data_dir.join(name)));
        merge_primary.extend(present_optional_plugins(pair, &source_data_dir, request.starfield_dlc));
    }

    let source_game_roots: Vec<PathBuf> = pair
        .source_install_games()
        .into_iter()
        .flat_map(|game| {
            let paths = settings.get_game_paths(game);
            ["root_dir", "pts_root_dir"].map(|key| text(&paths, key))
        })
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .collect();

    let mut protected: Vec<&Path> = source_game_roots.iter().map(PathBuf::as_path).collect();
    if !source_root.is_empty() {
        protected.push(&source_data_dir);
    }
    if !source_extracted.is_empty() {
        protected.push(Path::new(&source_extracted));
    }
    if !target_root.is_empty() {
        protected.push(&target_data_dir);
    }
    if !target_extracted.is_empty() {
        protected.push(Path::new(&target_extracted));
    }
    if let Some(deploy) = &install.deploy_data_dir {
        protected.push(deploy);
    }

    let user_mod = match &request.user_mod {
        Some(source) => {
            let candidates = user_mod::base_plugin_candidates(pair.pair_id, install.deploy_data_dir.as_deref(), &app.app_root().join("mods"));
            Some(user_mod::resolve_paths(source, pair.pair_id, &candidates, &base_data_dirs).map_err(DriverError::InvalidRequest)?)
        }
        None => None,
    };
    let output_plugin = user_mod.as_ref().map_or_else(|| pair.output_plugin_name().to_owned(), |user_mod| user_mod.plugin_name());
    let default_mod_name = match &user_mod {
        Some(user_mod) => user_mod::default_mod_name(&user_mod.plugin, pair.pair_id),
        None => pair.output_mod_name.to_owned(),
    };
    let mod_name = match (&request.mod_name, &user_mod) {
        (Some(name), Some(_)) => user_mod::user_mod_name(name, pair.pair_id),
        (Some(name), None) => name.clone(),
        (None, _) => default_mod_name,
    };
    let output_root = conversion_output_root(app.app_root(), &mod_name, &protected)?;
    let archive_base_name = Path::new(&output_plugin)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut paths = RegenPaths::new(
        // Archives mount at a folder of their own: real files at the mount win, so an extraction there (the setup's
        // default folder, or a stale one) would shadow them.
        if request.source_archives && archive_readable(pair.source_install_game) {
            archive_mount_dir(app.app_root(), pair.source_install_game)
        } else {
            PathBuf::from(if source_extracted.is_empty() { "." } else { &source_extracted })
        },
        source_data_dir,
        target_data_dir,
        Path::new(&target_root).join("CreationKitCustom.ini"),
        custom_ini(request.pair),
        default_game_ini(),
        output_root,
    );
    paths.target_extracted_dir = (!target_extracted.is_empty()).then(|| PathBuf::from(target_extracted));
    paths.mod_name = mod_name;
    paths.archive_base_name = archive_base_name;
    paths.resource_dir = Some(app.resource_dir());
    paths.deploy_data_dir = install.deploy_data_dir;
    paths.xdi_esm = picked_path(&target, XDI_PATH_KEY);
    paths.mods_dir = picked_path(&target, MODS_PATH_KEY);
    paths.runtime_ini_path = install.runtime_ini_path;
    paths.merge_primary_plugin_paths = merge_primary;
    paths.source_game_roots = source_game_roots;
    paths.unreal_source = mk_core::unreal_source::UnrealSource::for_game(
        pair.source_install_game, Path::new(&source_root), PathBuf::from(text(&source, "usmap_path")), app,
    );
    if let Some(user_mod) = user_mod {
        apply_user_mod(&mut paths, user_mod);
    }
    Ok(paths)
}

/// A user mod converts its own plugin only: no merge, no Unreal snapshot, its folder searched for assets.
pub(crate) fn apply_user_mod(paths: &mut RegenPaths, user_mod: user_mod::UserModPaths) {
    paths.merge_primary_plugin_paths.clear();
    paths.unreal_source = None;
    paths.additional_source_asset_roots.insert(0, user_mod.data_dir().to_path_buf());
    // Named after the pair's output, the mod's archives would shadow the converted base's.
    paths.archive_base_name = Path::new(&user_mod.plugin_name()).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    paths.user_mod = Some(user_mod);
}

/// Holds only the string tables and Papyrus sources a run writes there.
pub fn archive_mount_dir(app_root: &Path, game: &str) -> PathBuf {
    app_root.join("extracted").join(format!("{game}-archives"))
}

/// Whether `game`'s files can be read from its BA2/BSA archives in place. An Unreal remaster reads its legacy
/// archives; the run exports its Unreal index from the paks.
pub fn archive_readable(game: &str) -> bool {
    mk_core::game_profiles::get_profile(game).is_some_and(|profile| matches!(profile.archive_format, "ba2" | "bsa"))
}

/// Extracted files still win over the archives. An extraction is a `meshes` folder, whatever tool wrote it: an archive
/// run leaves only `strings` and Papyrus sources at the mount.
pub fn resolve_source_archives(settings: &ToolkitSettings, request: &mut RunRequest) {
    request.source_archives |= request.pairs().into_iter().any(|pair| {
        let game = get_pair(pair).source_install_game;
        let extracted = text(&settings.get_game_paths(game), "extracted_dir");
        archive_readable(game) && (extracted.is_empty() || !source_vfs::is_dir(&Path::new(&extracted).join("meshes")))
    });
}

pub fn regen_options(_settings: &ToolkitSettings, request: &RunRequest) -> Result<RegenOptions, DriverError> {
    supported_pair(request.pair)?;
    config::regen_options(request)
}

pub fn selected_lod_settings(app: &AppPaths, request: &RunRequest, lod_mode: LodMode) -> Result<Value, DriverError> {
    let fo4_defaults: Value = serde_json::from_str(&lodgen_native::settings::default_settings_json())
        .map_err(|error| DriverError::Other(format!("lodgen defaults: {error}")))?;
    let mut settings = load_profile_settings(
        &[app.code_root().to_path_buf()],
        Some(&kebab(request.lod_profile)),
        &kebab(lod_mode),
        request.pair.as_str(),
        &fo4_defaults,
    )
    .map_err(|error| DriverError::Other(error.to_string()))?;
    let objects = settings
        .as_object_mut()
        .map(|root| root.entry("objects").or_insert_with(|| json!({})))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| DriverError::Other("LOD settings have no objects section".into()))?;
    objects.insert("atlas_mip_flooding".into(), json!(request.lod_atlas_mip_flooding.unwrap_or(false)));
    Ok(settings)
}

pub fn regen_config(request: &RunRequest, paths: RegenPaths, lod_settings: Option<Value>) -> Result<RegenConfig, DriverError> {
    supported_pair(request.pair)?;
    RegenConfig::new(request, paths, lod_settings)
}

pub(crate) fn target_data_dir(settings: &ToolkitSettings, pair: PairId) -> PathBuf {
    data_dir(&text(&settings.get_game_paths(get_pair(pair).target_game), "root_dir"))
}

/// Only the original London has this archive, never the conversion. London's own ini loads it, which puts London's menus
/// over Fallout 4's, and installing the conversion beside it would delete it as an old archive of the same plugin.
fn original_london_error(target_data_dir: &Path) -> Option<String> {
    target_data_dir.join("LondonWorldSpace - Interface.ba2").is_file().then(|| {
        format!(
            "The original Fallout: London is still in {}, and its menus replace Fallout 4's. Move its LondonWorldSpace files and \
             Interface\\MainMenu.swf out of that folder first, and keep the London install folder BACUP converts from.",
            target_data_dir.display()
        )
    })
}

/// The message the Convert button shows, or "" when the run may start.
pub fn path_error(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> String {
    let needs_folder = matches!(request.install.location, InstallLocation::Mo2 | InstallLocation::Vortex);
    // What an earlier version put into a wrong folder can still be removed from it.
    if request.mode != RunMode::Undeploy
        && let Some(error) = super::vortex::folder_error(request)
    {
        return error;
    }
    if needs_folder && install_path_text(request).trim().is_empty() {
        return "Choose an install folder before deploying.".into();
    }
    let paths = match regen_paths(app, settings, request) {
        Ok(paths) => paths,
        Err(error) => return error.to_string(),
    };
    if paths.source_game_roots.is_empty() {
        return "Choose a source game install folder before conversion or deployment.".into();
    }
    match paths.validate_source_destinations() {
        Ok(()) if request.pair == PairId::FolonFo4 && request.mode != RunMode::Undeploy => {
            original_london_error(&paths.target_data_dir).unwrap_or_default()
        }
        Ok(()) => String::new(),
        Err(RegenError::Invalid(message) | RegenError::Unified(UnifiedError::Invalid(message))) => message,
        Err(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_original_london_beside_fallout_4_stops_the_run_but_its_conversion_does_not() {
        let data = tempfile::tempdir().unwrap();
        for converted in ["LondonWorldSpace.esm", "LondonWorldSpace - Main.ba2", "LondonWorldSpace - Textures.ba2"] {
            std::fs::write(data.path().join(converted), b"").unwrap();
        }
        assert_eq!(original_london_error(data.path()), None);
        std::fs::write(data.path().join("LondonWorldSpace - Interface.ba2"), b"").unwrap();
        assert!(original_london_error(data.path()).unwrap().contains("LondonWorldSpace files"));
    }
}
