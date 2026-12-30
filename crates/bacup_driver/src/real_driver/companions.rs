use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::list_archive_files;
use mk_build::archive_plan::discover_mod_archives;
use mk_build::fsutil::copy2_fast;
use mk_build::loose_deploy::{LooseDeployOptions, deploy_loose_assets};
use mk_build::loose_files::undeploy_loose_assets;
use mk_build::loose_manifest::MANIFEST_NAME;
use mk_build::packer::PackOptions;
use mk_build::sidecars::remove_loose_string_sidecars;
use mk_build::undeploy::rglob_files;
use mk_build::{BuildError, BuildHooks};
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;

use crate::api::{DriverError, LodMode, LogLevel, PairId, RunRequest};
use crate::catalogs::companions::runtime_companion_mods;
use crate::model::split_mods::{self, SPLIT_MODS};
use crate::model::tales_config;
use crate::real_driver::fo76_player_icons;
use crate::real_driver::nexus_companions::{self, NexusCompanion};
use crate::real_driver::request_map::regen_paths;
use crate::regen::RegenPaths;
use crate::regen::deploy::DeployHooks;
use crate::system::run_diagnostics::RunnerSink;

const COMPANION_MOD: &str = "B21_TalesFromAppalachia";
const FULL_SCREEN_MAP_MOD: &str = "fusion-map-fo4";
const FULL_SCREEN_MAP_PLUGIN: &str = "FusionMap";
const FUSION_HUD_MOD: &str = "fusion-hud-fo4";
const FUSION_HUD_PLUGIN: &str = "FusionHUD";
// The retired FusionFixes.dll's stem: an undeploy still removes it.
const FUSION_FIXES_PLUGIN: &str = "FusionFixes";
// Hosts the UI and the engine crash fixes; every B21 plugin delay-loads it.
const FUSION_FRAMEWORK_MOD: &str = crate::catalogs::companions::FUSION_FRAMEWORK_MOD;
const FUSION_DLL_NAMES: [&str; 2] = ["FusionFramework", "FusionPapyrus"];
// Ships wherever FusionFramework does, since converted scripts call it.
const FUSION_PAPYRUS_MOD: &str = crate::catalogs::companions::FUSION_PAPYRUS_MOD;
// Rewritten from the installed values and Configure Features edits once FusionPapyrus.dll is in place.
const FUSION_PAPYRUS_USER_CONFIG: &str = "F4SE/Plugins/FusionPapyrus.toml";
const FUSION_PAPYRUS_DLL: &str = "F4SE/Plugins/FusionPapyrus.dll";
const FUSION_FRAMEWORK_DLL: &str = "F4SE/Plugins/FusionFramework.dll";
const FUSION_FRAMEWORK_USER_CONFIG: &str = "F4SE/Plugins/FusionFramework.toml";
pub const NEW_GAME_START_EDIT: &str = "FusionFramework:AlternateStart/sStart";
// The stem of FusionUI/ (assets), FusionUI.toml and the retired FusionUI.dll: an undeploy removes them all.
const FUSION_UI_NAME: &str = "FusionUI";
// FusionUI writes the player's settings here on first run; a redeploy keeps them.
const FUSION_UI_USER_CONFIG: &str = "F4SE/Plugins/FusionUI.toml";
// Installs from before these moved into FusionFramework.dll. Left in place they load twice: a second UI host, the same
// patches applied twice, creature animation from stale catalogs, and a second map.
const RETIRED_FUSION_FILES: [&str; 12] = [
    "F4SE/Plugins/FusionUI.dll",
    "F4SE/Plugins/FusionUI.pdb",
    "F4SE/Plugins/FusionFixes.dll",
    "F4SE/Plugins/FusionFixes.pdb",
    "F4SE/Plugins/B21_TES.dll",
    "F4SE/Plugins/B21_TES.pdb",
    "F4SE/Plugins/B21_AnimationBridge.dll",
    "F4SE/Plugins/B21_AnimationBridge.pdb",
    "F4SE/Plugins/B21_FullScreenMap.dll",
    "F4SE/Plugins/B21_FullScreenMap.pdb",
    "F4SE/Plugins/B21_FullScreenMap.toml",
    "Scripts/B21_FullScreenMap.pex",
];
// Their stems, so an undeploy still removes their catalog folders.
const RETIRED_FRAMEWORK_MODULES: [&str; 3] = ["B21_TES", "B21_AnimationBridge", "B21_FullScreenMap"];
// Installs from before Stash and Power Armor moved into FusionFramework.dll, plus the unreleased B21_KarmaReputation.
// While their DLLs load, the framework keeps its own copy of the feature off.
const RETIRED_SPLIT_MODS: [&str; 3] = ["B21_Stash", "B21_PowerArmor", "B21_KarmaReputation"];
const FUSION_FRAMEWORK_PLUGIN: &str = "FusionFramework.esl";
const DEVTOOLS_MOD: &str = "fusion-tools-fo4";
pub(crate) const F4FS_MOD: &str = "fusion-shaders-fo4";
const F4FS_PLUGIN: &str = "F4FS";
// Every conversion installs it unless the player switched it off; the companions above hold each world's landing pad.
pub const VERTIBIRD_TRAVEL_MOD: &str = "B21_VertibirdTravel";
const RUNTIME_COMPANIONS: [&str; 6] = [
    "B21_LegendsOfTheWasteland",
    "B21_NorthernFables",
    "B21_ImperialCity",
    "B21_ToTheStars",
    "B21_LondonImmigration",
    VERTIBIRD_TRAVEL_MOD,
];
// Each patch belongs to its conversion, even when the player skips the shared mod or gets it from Nexus.
const PAIR_PLUGINS: [(&str, &str, &str); 5] = [
    ("B21_Vehicles", "fo76", "B21_Vehicles76"),
    ("B21_Vehicles", "fnv", "B21_VehiclesNV"),
    ("B21_Vehicles", "folon", "B21_VehiclesLondon"),
    ("B21_Vehicles", "starfield", "B21_VehiclesStarfield"),
    ("B21_Trains", "fo76", "B21_Trains76"),
];
// Hold the user's settings, so a redeploy never overwrites them.
const DEVTOOLS_USER_CONFIG: &str = "F4SE/Plugins/FusionTools.toml";
const F4FS_USER_CONFIG: &str = "F4SE/Plugins/F4FS.toml";
// The toml is rewritten from the installed values below; the layout is the player's own edit.
const FUSION_HUD_USER_FILES: [&str; 2] =
    ["F4SE/Plugins/FusionHUD.toml", "F4SE/Plugins/FusionHUD/hud_layout.toml"];
const UNLIMITED_ARCHIVE_BYTES: u64 = (1 << 63) - 1;
// Converted worldspaces' distant terrain needs both terrain ones (without LODDepth, objects lose depth ties to far
// terrain). The rest are the F4FS masters every install ships on; OptimizedRendering stays the player's opt-in.
const F4FS_DEPLOY_ENABLED_SECTIONS: [&str; 5] = [
    "Terrain.LODDepth",
    "Terrain.FarDistance",
    "OptimizedShadows",
    "AdvancedLighting",
    "DynamicCubemaps",
];
const F4FS_INSTANCED_LOD_KEYS: [(&str, &[(&str, bool)]); 2] =
    [("Terrain.LODObjects", &[("bInstancePairFix", true)]), ("Terrain.LODObjectTextures", &[("bEnabled", true)])];
const OWNED_DIRS: [&str; 3] = ["Interface/B21/TalesFromAppalachia", "Textures/F4FS", "Scripts/Fusion"];
const FULL_SCREEN_MAP_DIRS: [(&str, &str); 2] = [("data", ""), ("F4SE", "F4SE")];

pub struct CompanionJob<'a> {
    pub app_root: &'a Path,
    pub deploy_data_dir: &'a Path,
    pub target_data_dir: &'a Path,
    pub workers: usize,
    pub deploy_loose: bool,
    pub install_devtools: bool,
    pub install_f4fs: bool,
    pub native_assets: bool,
    pub lod_mode: Option<LodMode>,
    pub tales_config_edits: &'a BTreeMap<String, String>,
    pub excluded_mods: &'a [String],
    /// False for `--skip-shared-mods`: shared B21 and Fusion files are neither installed nor removed (a mod manager
    /// supplies them), but the conversion's own FusionHUD.toml and FusionFramework.toml are still written.
    pub install_shared: bool,
    /// Companions the player installed from Nexus: their files are not copied, only their settings are written.
    pub nexus: &'a [(&'static NexusCompanion, PathBuf)],
    pub fo76_icon_roots: &'a [PathBuf],
}

impl CompanionJob<'_> {
    fn from_nexus(&self, name: &str) -> bool {
        from_nexus(self.nexus, name)
    }

    /// Fusion HUD, Fusion Map and Vertibird Travel have their own switches in Companion mods; unticked, they are excluded.
    fn excluded(&self, name: &str) -> bool {
        self.excluded_mods.iter().any(|excluded| excluded == name)
    }
}

fn from_nexus(nexus: &[(&'static NexusCompanion, PathBuf)], name: &str) -> bool {
    nexus.iter().any(|(companion, _)| companion.name == name)
}

pub type PackFn<'a> = &'a dyn Fn(&PackOptions) -> Result<(), BuildError>;

fn bundled_mod_names() -> impl Iterator<Item = &'static str> {
    [COMPANION_MOD, FULL_SCREEN_MAP_PLUGIN, FUSION_HUD_PLUGIN, FUSION_FIXES_PLUGIN, DEVTOOLS_MOD, F4FS_PLUGIN]
        .into_iter()
        .chain(RUNTIME_COMPANIONS)
        .chain(RETIRED_FRAMEWORK_MODULES)
        .chain(FUSION_DLL_NAMES)
        .chain([FUSION_UI_NAME])
        .chain(SPLIT_MODS.iter().map(|module| module.name))
        .chain(RETIRED_SPLIT_MODS)
}

fn err(message: impl Into<String>) -> DriverError {
    DriverError::Other(message.into())
}

fn io_err(error: impl std::fmt::Display) -> DriverError {
    err(error.to_string())
}

// Windows' "file not found" text names no path, and a user's log is all we get to go on.
fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> DriverError + '_ {
    move |error| err(format!("{}: {error}", path.display()))
}

fn build_err(error: BuildError) -> DriverError {
    err(error.to_string())
}

fn log(sink: Option<&dyn RunnerSink>, level: LogLevel, message: &str) {
    match sink {
        Some(sink) => sink.emit_log(level, message),
        None => log::info!("{message}"),
    }
}

fn status(sink: Option<&dyn RunnerSink>, message: &str) {
    if let Some(sink) = sink {
        sink.emit_status(message);
    }
}

// A BACUP build may ship without any bundled mod: skip it with a warning so the conversion still installs.
fn bundled(name: &str, dirs: &[PathBuf], sink: Option<&dyn RunnerSink>) -> bool {
    if dirs.iter().all(|dir| source_vfs::is_dir(&dir)) {
        return true;
    }
    if nexus_companions::released(name) {
        log(sink, LogLevel::Warn, &format!("{name} is missing from this BACUP build; skipped, its features stay inactive"));
    }
    false
}

// A dev checkout of the Fusion repos keeps the built tree under `<name>-private`; the public `<name>` checkout
// beside it has no staged F4SE.
fn fusion_mod_root(mods: &Path, name: &str) -> PathBuf {
    let root = mods.join(name);
    if source_vfs::is_dir(&root.join("F4SE")) { root } else { mods.join(format!("{name}-private")) }
}

fn deploy_fusion_framework(
    mods: &Path,
    deploy: &Path,
    nexus: &[(&'static NexusCompanion, PathBuf)],
    sink: Option<&dyn RunnerSink>,
    deployed: &mut Vec<String>,
) -> Result<(), DriverError> {
    let root = fusion_mod_root(mods, FUSION_FRAMEWORK_MOD);
    let f4se = root.join("F4SE");
    if !from_nexus(nexus, FUSION_FRAMEWORK_MOD) && bundled(FUSION_FRAMEWORK_MOD, &[f4se.clone()], sink) {
        copy_tree(&f4se, &deploy.join("F4SE"), "F4SE", &[FUSION_UI_USER_CONFIG, FUSION_FRAMEWORK_USER_CONFIG], deployed)?;
        if source_vfs::is_file(&root.join(FUSION_FRAMEWORK_PLUGIN)) {
            copy_file(&root.join(FUSION_FRAMEWORK_PLUGIN), &deploy.join(FUSION_FRAMEWORK_PLUGIN))?;
            deployed.push(FUSION_FRAMEWORK_PLUGIN.to_owned());
        }
    }
    for rel in RETIRED_FUSION_FILES {
        let stale = deploy.join(rel);
        if source_vfs::is_file(&stale) {
            fs::remove_file(&stale).map_err(io_at(&stale))?;
        }
    }
    let papyrus = fusion_mod_root(mods, FUSION_PAPYRUS_MOD);
    if !from_nexus(nexus, FUSION_PAPYRUS_MOD) && source_vfs::is_dir(&papyrus.join("F4SE")) {
        copy_tree(&papyrus.join("F4SE"), &deploy.join("F4SE"), "F4SE", &[FUSION_PAPYRUS_USER_CONFIG], deployed)?;
        if source_vfs::is_dir(&papyrus.join("data")) {
            copy_tree(&papyrus.join("data"), deploy, "", &[], deployed)?;
        }
    }
    Ok(())
}

fn deploy_full_screen_map(job: &CompanionJob, sink: Option<&dyn RunnerSink>, deployed: &mut Vec<String>) -> Result<(), DriverError> {
    if !job.install_shared || job.from_nexus(FULL_SCREEN_MAP_MOD) || job.excluded(FULL_SCREEN_MAP_MOD) {
        return Ok(());
    }
    let root = fusion_mod_root(&job.app_root.join("mods"), FULL_SCREEN_MAP_MOD);
    if !bundled(FULL_SCREEN_MAP_MOD, &FULL_SCREEN_MAP_DIRS.map(|(source, _)| root.join(source)), sink) {
        return Ok(());
    }
    for (source, target) in FULL_SCREEN_MAP_DIRS {
        copy_tree(&root.join(source), &job.deploy_data_dir.join(target), target, &[], deployed)?;
    }
    Ok(())
}

// Runs whole: the installed TOML is read before the copy can replace it with the shipped defaults. The TOML is the
// conversion's own HUD setup, so it is written even when the shared files are skipped.
fn deploy_fusion_hud(job: &CompanionJob, sink: Option<&dyn RunnerSink>, deployed: &mut Vec<String>) -> Result<(), DriverError> {
    let root = fusion_mod_root(&job.app_root.join("mods"), FUSION_HUD_MOD);
    let nexus = job.from_nexus(FUSION_HUD_MOD);
    if job.excluded(FUSION_HUD_MOD) || (!nexus && !bundled(FUSION_HUD_MOD, &[root.join("F4SE")], sink)) {
        return Ok(());
    }
    let deploy = job.deploy_data_dir;
    let installed = tales_config::read_fusion_hud_deployed(Some(deploy));
    if job.install_shared && !nexus {
        copy_tree(&root.join("F4SE"), &deploy.join("F4SE"), "F4SE", &FUSION_HUD_USER_FILES, deployed)?;
        // Its Pip-Boy movies and Quick-Boy screen ship packed beside an empty FusionHUD.esl; an older bundle holds them loose.
        let plugin = format!("{FUSION_HUD_PLUGIN}.esl");
        if source_vfs::is_file(&root.join(&plugin)) {
            copy_file(&root.join(&plugin), &deploy.join(&plugin))?;
            deployed.push(plugin);
            install_mod_archives(&root, FUSION_HUD_PLUGIN, deploy, deployed)?;
        } else {
            copy_tree(&root.join("data"), deploy, "", &[], deployed)?;
        }
    }
    let edits: Vec<(String, String)> = job
        .tales_config_edits
        .iter()
        .filter_map(|(id, value)| Some((id.strip_prefix(tales_config::FUSION_HUD_EDIT_PREFIX)?.to_owned(), value.clone())))
        .collect();
    tales_config::write_fusion_hud_install_config(deploy, installed.as_deref(), &edits).map_err(io_at(deploy))?;
    Ok(())
}

fn posix(path: &Path) -> String {
    path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn sorted_files(root: &Path) -> Vec<PathBuf> {
    let mut files = rglob_files(root);
    files.sort_by_key(|file| {
        file.strip_prefix(root)
            .unwrap_or(file)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
    });
    files
}

fn copy_file(src: &Path, dest: &Path) -> Result<(), DriverError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(io_at(parent))?;
    }
    copy2_fast(src, dest).map_err(|error| err(format!("copy {} -> {}: {error}", src.display(), dest.display())))
}

/// `keep_existing` names a Data-relative file that stays when already installed.
fn copy_tree(
    src_root: &Path,
    target_root: &Path,
    label: &str,
    keep_existing: &[&str],
    deployed: &mut Vec<String>,
) -> Result<(), DriverError> {
    for src in sorted_files(src_root) {
        let rel = posix(src.strip_prefix(src_root).map_err(io_err)?);
        let shown = if label.is_empty() { rel.clone() } else { format!("{label}/{rel}") };
        let dest = target_root.join(&rel);
        if keep_existing.iter().any(|keep| keep.eq_ignore_ascii_case(&shown)) && source_vfs::is_file(&dest) {
            continue;
        }
        copy_file(&src, &dest)?;
        deployed.push(shown);
    }
    Ok(())
}

/// Keeps the file's comments and layout. A missing file stays missing: F4FS ships no F4FS.toml, and only a missing one
/// gets its first-start GPU preset over the shipped defaults.
pub fn set_f4fs_config_keys(path: &Path, name: &str, values: &[(&str, bool)]) -> Result<(), DriverError> {
    if !source_vfs::exists(path) {
        return Ok(());
    }
    let text =
        String::from_utf8(source_vfs::read(path).map_err(io_at(path))?).map_err(|e| err(format!("{}: {e}", path.display())))?;
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| err(format!("{}: {e}", path.display())))?;
    let mut table = doc.as_table_mut();
    for part in name.split('.') {
        let item = table.entry(part).or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
        table = item.as_table_mut().ok_or_else(|| err(format!("{}: [{name}] is not a table", path.display())))?;
    }
    for &(key, on) in values {
        match table.get_mut(key).and_then(toml_edit::Item::as_value_mut) {
            Some(existing) => {
                let decor = existing.decor().clone();
                *existing = on.into();
                *existing.decor_mut() = decor;
            }
            None => {
                table.insert(key, toml_edit::value(on));
            }
        }
    }
    fs::write(path, doc.to_string()).map_err(io_at(path))
}

// Texture resizing is the only hook pack_mod calls and the companion pack sets no resolution cap.
fn production_pack(options: &PackOptions) -> Result<(), BuildError> {
    mk_build::packer::pack_mod(options, &DeployHooks)
}

/// Only a missing Data dir is swallowed from the loose undeploy.
fn undeploy_loose(app_root: &Path, data_dir: &Path) -> Result<Option<Vec<String>>, DriverError> {
    match undeploy_loose_assets(COMPANION_MOD, Some(data_dir), app_root, false, false, &mut |_| {}) {
        Ok(files) => Ok(Some(files)),
        Err(BuildError::Message(message)) if message.starts_with("game_data_dir not found") => Ok(None),
        Err(error) => Err(build_err(error)),
    }
}

fn deploy_optional_fusion_mods(
    job: &CompanionJob,
    sink: Option<&dyn RunnerSink>,
    deployed: &mut Vec<String>,
) -> Result<(), DriverError> {
    if !job.install_shared {
        return Ok(());
    }
    let mods = job.app_root.join("mods");
    let deploy = job.deploy_data_dir;
    let devtools_f4se = mods.join(DEVTOOLS_MOD).join("F4SE");
    if job.install_devtools && !job.from_nexus(DEVTOOLS_MOD) && bundled(DEVTOOLS_MOD, &[devtools_f4se.clone()], sink) {
        copy_tree(&devtools_f4se, &deploy.join("F4SE"), "F4SE", &[DEVTOOLS_USER_CONFIG], deployed)?;
        if !deployed.iter().any(|rel| rel == FUSION_FRAMEWORK_DLL) {
            deploy_fusion_framework(&mods, deploy, job.nexus, sink, deployed)?;
        }
    }
    let src_root = mods.join(F4FS_MOD).join("F4SE");
    if (job.native_assets || job.install_f4fs) && !job.from_nexus(F4FS_MOD) && bundled(F4FS_MOD, &[src_root.clone()], sink) {
        copy_tree(&src_root, &deploy.join("F4SE"), "F4SE", &[F4FS_USER_CONFIG], deployed)?;
        let config = deploy.join(F4FS_USER_CONFIG);
        if job.native_assets {
            set_f4fs_config_keys(&config, "Bgsm22Materials", &[("bEnabled", true)])?;
        }
        for section in F4FS_DEPLOY_ENABLED_SECTIONS {
            set_f4fs_config_keys(&config, section, &[("bEnabled", true)])?;
        }
    }
    Ok(())
}

pub fn deploy_companion_mod(
    job: &CompanionJob,
    sink: Option<&dyn RunnerSink>,
    pack: PackFn,
) -> Result<Vec<String>, DriverError> {
    let mods = job.app_root.join("mods");
    let companion_root = mods.join(COMPANION_MOD);
    let companion_f4se = companion_root.join("F4SE");
    let tales_nexus = job.from_nexus(COMPANION_MOD);
    let tales = !tales_nexus && bundled(COMPANION_MOD, &[companion_root.join("data"), companion_f4se.clone()], sink);

    let deploy = job.deploy_data_dir;
    fs::create_dir_all(deploy).map_err(io_at(deploy))?;
    // Read before the companion copy replaces it with the shipped defaults.
    let installed_tales_config = tales_config::read_deployed(Some(deploy));
    let mut deployed = Vec::new();

    if tales {
        deploy_tales_archives(job, sink, pack, &companion_root, &mut deployed)?;
    }
    deploy_full_screen_map(job, sink, &mut deployed)?;
    deploy_fusion_hud(job, sink, &mut deployed)?;
    if job.install_shared {
        deploy_fusion_framework(&mods, deploy, job.nexus, sink, &mut deployed)?;
    }

    deploy_optional_fusion_mods(job, sink, &mut deployed)?;
    let f4fs_config = deploy.join(F4FS_USER_CONFIG);
    if job.install_shared
        && (job.native_assets || job.install_f4fs)
        && job.lod_mode == Some(LodMode::HybridInstanced)
        && source_vfs::is_file(&f4fs_config)
    {
        for (section, values) in F4FS_INSTANCED_LOD_KEYS {
            set_f4fs_config_keys(&f4fs_config, section, values)?;
        }
    }

    let edits: Vec<(String, String)> = job
        .tales_config_edits
        .iter()
        .filter(|(id, _)| !id.starts_with(tales_config::FUSION_HUD_EDIT_PREFIX))
        .map(|(id, value)| (id.clone(), value.clone()))
        .collect();
    if tales || tales_nexus {
        if tales {
            copy_tree(&companion_f4se, &deploy.join("F4SE"), "F4SE", &[], &mut deployed)?;
        }
        tales_config::write_install_config(deploy, installed_tales_config.as_deref(), &edits).map_err(io_at(deploy))?;
        let kept_note = if installed_tales_config.is_some() { ", installed values kept" } else { "" };
        log(
            sink,
            LogLevel::Info,
            &format!("Tales settings written ({} change(s) from Configure Features{kept_note})", edits.len()),
        );
    }
    deploy_split_mods(job, "fo76", sink, &mut deployed)?;
    log(sink, LogLevel::Info, &format!("Companion mod {COMPANION_MOD} deployed ({} file(s))", deployed.len()));
    Ok(deployed)
}

/// An unpicked mod is removed, keeping its settings file for when it is picked again.
fn deploy_split_mods(
    job: &CompanionJob,
    source: &str,
    sink: Option<&dyn RunnerSink>,
    deployed: &mut Vec<String>,
) -> Result<(), DriverError> {
    let deploy = job.deploy_data_dir;
    let mods = job.app_root.join("mods");
    for module in SPLIT_MODS.iter().filter(|_| job.install_shared) {
        let root = mods.join(module.name);
        if !split_mods::installs(module, job.excluded_mods, source) {
            // In the game's Data folder the files can be the player's own Nexus install.
            if deploy == job.target_data_dir && !source_vfs::is_dir(&root.join("F4SE")) {
                continue;
            }
            let removed = undeploy_split_mod(&root, module.name, deploy, true)?;
            if !removed.is_empty() {
                log(sink, LogLevel::Info, &format!("{} not selected; removed {} file(s)", module.name, removed.len()));
            }
            continue;
        }
        if job.from_nexus(module.name) {
            // The Nexus copy leaves out what only a conversion needs (B21_Challenges' sets for the converted games).
            copy_tree(&root.join("converted/Plugins"), &deploy.join("F4SE/Plugins"), "F4SE/Plugins", &[], deployed)?;
        } else if !bundled(module.name, &[root.join("F4SE")], sink) {
            continue;
        } else {
            install_split_mod_files(&root, module.name, deploy, deployed)?;
        }
        if let Some(template) = split_mods::read_text(&split_mods::template_path(job.app_root, module.name)) {
            let prefix = split_mods::edit_prefix(module.name);
            let edits: Vec<(String, String)> = job
                .tales_config_edits
                .iter()
                .filter_map(|(id, value)| Some((id.strip_prefix(&prefix)?.to_owned(), value.clone())))
                .collect();
            split_mods::write_install_config(deploy, module.name, &template, module.label, &edits).map_err(io_at(deploy))?;
        }
        if module.name == "B21_Teams" && source == "fo76" && !job.fo76_icon_roots.is_empty() {
            let (written, failed) = fo76_player_icons::copy(job.fo76_icon_roots, deploy, deployed).map_err(io_at(deploy))?;
            log(sink, LogLevel::Info, &format!("B21_Teams: {written} Fallout 76 player icon(s) for companion icons"));
            if !failed.is_empty() {
                log(sink, LogLevel::Warn, &format!("B21_Teams: {} player icon(s) unreadable: {}", failed.len(), failed.join("; ")));
            }
        }
        log(sink, LogLevel::Info, &format!("{} deployed", module.name));
    }
    for (module, game, stem) in PAIR_PLUGINS {
        if game != source || !nexus_companions::released(module) {
            continue;
        }
        let plugin = format!("{stem}.esp");
        let patch = mods.join(module).join(&plugin);
        if !source_vfs::is_file(&patch) {
            log(sink, LogLevel::Warn, &format!("{plugin} is missing from this BACUP build"));
            continue;
        }
        copy_file(&patch, &deploy.join(&plugin))?;
        let needs = if module == "B21_Trains" { "Fusion Trains and Fusion Vehicles" } else { "Fusion Vehicles" };
        log(sink, LogLevel::Info, &format!("{plugin} installed. Enable it only with {needs}."));
        deployed.push(plugin);
    }
    for name in RETIRED_SPLIT_MODS.iter().filter(|_| job.install_shared) {
        let removed = undeploy_retired_split_mod(name, deploy)?;
        if !removed.is_empty() {
            log(sink, LogLevel::Info, &format!("{name} is retired; removed {} file(s)", removed.len()));
        }
    }
    if job.install_shared && !deployed.iter().any(|rel| rel == FUSION_FRAMEWORK_DLL) {
        deploy_fusion_framework(&mods, deploy, job.nexus, sink, deployed)?;
    }
    deploy_framework(job, sink, deployed)
}

fn install_split_mod_files(
    root: &Path,
    name: &str,
    deploy: &Path,
    deployed: &mut Vec<String>,
) -> Result<(), DriverError> {
    // A mod that ships its TOML in F4SE too (B21_Vehicles): the installed one holds the player's values, merged by the caller.
    let config = split_mods::config_relative_path(name);
    copy_tree(&root.join("F4SE"), &deploy.join("F4SE"), "F4SE", &[config.as_str()], deployed)?;
    // A mod with a plugin ships data/ packed, its textures in their own archive; one without (B21_DualWield) ships
    // it loose, since the game only loads an archive beside its plugin.
    if source_vfs::is_dir(&root.join("data")) {
        copy_tree(&root.join("data"), deploy, "", &[], deployed)?;
    } else {
        install_mod_archives(root, name, deploy, deployed)?;
    }
    let plugin = format!("{name}.esp");
    if source_vfs::is_file(&root.join(&plugin)) {
        copy_file(&root.join(&plugin), &deploy.join(&plugin))?;
        deployed.push(plugin);
    }
    Ok(())
}

fn prefixed_edits(job: &CompanionJob, name: &str) -> Vec<(String, String)> {
    let prefix = split_mods::edit_prefix(name);
    job.tales_config_edits.iter().filter_map(|(id, value)| Some((id.strip_prefix(&prefix)?.to_owned(), value.clone()))).collect()
}

/// FusionPapyrus.toml is written when its DLL went in. FusionFramework.toml holds the conversion's own start, so it is
/// written even when the shared files are skipped.
fn deploy_framework(job: &CompanionJob, sink: Option<&dyn RunnerSink>, deployed: &mut Vec<String>) -> Result<(), DriverError> {
    let deploy = job.deploy_data_dir;
    if job.install_shared
        && (job.from_nexus(FUSION_PAPYRUS_MOD) || source_vfs::is_file(&deploy.join(FUSION_PAPYRUS_DLL)))
        && let Some(template) = split_mods::read_text(&split_mods::papyrus_template_path(job.app_root))
    {
        let edits = prefixed_edits(job, split_mods::PAPYRUS);
        split_mods::write_install_config(deploy, split_mods::PAPYRUS, &template, split_mods::PAPYRUS_PAGE, &edits)
            .map_err(io_err)?;
    }
    let root = split_mods::framework_root(job.app_root);
    let Some(template) = split_mods::framework_template(job.app_root) else {
        log(sink, LogLevel::Warn, "Fusion Framework settings are missing from this BACUP build; New Game Start stays vanilla");
        return Ok(());
    };
    if job.install_shared && !job.from_nexus(FUSION_FRAMEWORK_MOD) && bundled("Fusion Framework scripts", &[root.join("data")], sink) {
        copy_tree(&root.join("data"), deploy, "", &[], deployed)?;
    }
    let edits = prefixed_edits(job, split_mods::FRAMEWORK);
    split_mods::write_install_config(deploy, split_mods::FRAMEWORK, &template, split_mods::FRAMEWORK_PAGE, &edits)
        .map_err(io_err)?;
    Ok(())
}

fn undeploy_split_mod(root: &Path, name: &str, data_dir: &Path, keep_config: bool) -> Result<Vec<String>, DriverError> {
    let mut removed = undeploy_output_mod_files(name, data_dir)?;
    let rel_of = |path: &Path| posix(path.strip_prefix(data_dir).unwrap_or(path));
    let plugins = data_dir.join("F4SE/Plugins");
    let folder = plugins.join(name);
    if source_vfs::is_dir(&folder) {
        removed.extend(rglob_files(&folder).iter().map(|path| rel_of(path)));
        fs::remove_dir_all(&folder).map_err(io_at(&folder))?;
    }
    removed.extend(undeploy_native_files(name, data_dir, keep_config)?);
    let loose = root.join("data");
    for src in rglob_files(&loose) {
        let installed = data_dir.join(src.strip_prefix(&loose).map_err(io_err)?);
        if source_vfs::is_file(&installed) {
            fs::remove_file(&installed).map_err(io_at(&installed))?;
            removed.push(rel_of(&installed));
        }
    }
    Ok(removed)
}

fn undeploy_native_files(name: &str, data_dir: &Path, keep_config: bool) -> Result<Vec<String>, DriverError> {
    let mut removed = Vec::new();
    for extension in ["dll", "pdb", "toml"] {
        let rel = format!("F4SE/Plugins/{name}.{extension}");
        let file = data_dir.join(&rel);
        if source_vfs::is_file(&file) && !(keep_config && extension == "toml") {
            fs::remove_file(&file).map_err(io_at(&file))?;
            removed.push(rel);
        }
    }
    Ok(removed)
}

fn undeploy_retired_split_mod(name: &str, data_dir: &Path) -> Result<Vec<String>, DriverError> {
    let mut removed = undeploy_output_mod_files(name, data_dir)?;
    removed.extend(undeploy_native_files(name, data_dir, false)?);
    let folder = data_dir.join("F4SE/Plugins").join(name);
    if source_vfs::is_dir(&folder) {
        removed.extend(rglob_files(&folder).iter().map(|path| posix(path.strip_prefix(data_dir).unwrap_or(path))));
        fs::remove_dir_all(&folder).map_err(io_at(&folder))?;
    }
    Ok(removed)
}

fn deploy_tales_archives(
    job: &CompanionJob,
    sink: Option<&dyn RunnerSink>,
    pack: PackFn,
    companion_root: &Path,
    deployed: &mut Vec<String>,
) -> Result<(), DriverError> {
    let deploy = job.deploy_data_dir;
    if source_vfs::is_file(&companion_root.join(MANIFEST_NAME)) && undeploy_loose(job.app_root, deploy)?.is_none() {
        let _ = fs::remove_file(companion_root.join(MANIFEST_NAME));
    }

    if job.deploy_loose {
        status(sink, "Preparing loose companion mod");
        log(sink, LogLevel::Info, &format!("Preparing loose companion mod {COMPANION_MOD}..."));
    } else {
        status(sink, "Packing companion mod");
        log(sink, LogLevel::Info, &format!("Packing companion mod {COMPANION_MOD}..."));
    }

    let mut companion_archives = Vec::new();
    if job.deploy_loose {
        let mut options = LooseDeployOptions::new("fo4", job.target_data_dir, job.app_root);
        options.deploy_data_dir = Some(deploy);
        options.skip_build = true;
        options.skip_validation = true;
        options.skip_papyrus_compile = true;
        options.workers = job.workers;
        let hooks: &dyn BuildHooks = &DeployHooks;
        let result = deploy_loose_assets(COMPANION_MOD, &options, hooks, &mut |_| {}).map_err(build_err)?;
        deployed.push(result.plugin);
    } else {
        let mut options = PackOptions::new(COMPANION_MOD);
        options.project_root = Some(job.app_root.to_path_buf());
        options.archive_max_bytes = Some(UNLIMITED_ARCHIVE_BYTES);
        options.archive_workers = job.workers;
        options.fo4_ba2_target = "og".into();
        pack(&options).map_err(build_err)?;
        companion_archives = discover_mod_archives(&companion_root, COMPANION_MOD, &["ba2", "bsa"]).map_err(build_err)?;
        if companion_archives.is_empty() {
            return Err(err(format!("Companion mod archive not found after packing: {}", companion_root.display())));
        }
    }
    status(sink, "Deploying companion mod");
    log(sink, LogLevel::Info, &format!("Deploying companion mod {COMPANION_MOD}..."));

    if !job.deploy_loose {
        let name = format!("{COMPANION_MOD}.esm");
        let src = companion_root.join(&name);
        if !source_vfs::is_file(&src) {
            return Err(err(format!("Companion mod file not found: {}", src.display())));
        }
        copy_file(&src, &deploy.join(&name))?;
        deployed.push(name);
    }

    let kept: Vec<String> = companion_archives.iter().map(|archive| file_name(archive)).collect();
    for stale in discover_mod_archives(deploy, COMPANION_MOD, &["ba2", "bsa"]).map_err(build_err)? {
        if job.deploy_loose || !kept.contains(&file_name(&stale)) {
            fs::remove_file(&stale).map_err(io_at(&stale))?;
        }
    }
    if !job.deploy_loose {
        for archive in &companion_archives {
            copy_file(archive, &deploy.join(file_name(archive)))?;
            deployed.push(file_name(archive));
        }
        let mut emit = |message: &str| log(sink, LogLevel::Info, message);
        remove_loose_string_sidecars(deploy, COMPANION_MOD, &mut emit, true, false, &Default::default()).map_err(io_err)?;
    }

    Ok(())
}

pub fn deploy_runtime_companion(
    app_root: &Path,
    deploy_data_dir: &Path,
    source_game: &str,
    target_game: &str,
    sink: Option<&dyn RunnerSink>,
    install_shared: bool,
    nexus: &[(&'static NexusCompanion, PathBuf)],
) -> Result<Vec<String>, DriverError> {
    let mut deployed = Vec::new();
    let mut needs_fusion_dlls = false;
    for name in runtime_companion_mods(source_game, target_game) {
        let companion_root = app_root.join("mods").join(name);
        if from_nexus(nexus, name) {
            needs_fusion_dlls = true;
            continue;
        }
        if !source_vfs::is_dir(&companion_root.join("F4SE")) {
            let message = format!(
                "Companion mod {name} is missing from this BACUP build; the converted mod's runtime features stay inactive"
            );
            log(sink, LogLevel::Warn, &message);
            continue;
        }
        let before = deployed.len();
        // Ships data/ packed; a bundle that still holds it loose installs it loose.
        let packed = !source_vfs::is_dir(&companion_root.join("data"));
        for (dirname, target_root) in [("F4SE", deploy_data_dir.join("F4SE")), ("data", deploy_data_dir.to_path_buf())] {
            let src_root = companion_root.join(dirname);
            for src in sorted_files(&src_root) {
                let dest = target_root.join(src.strip_prefix(&src_root).map_err(io_err)?);
                copy_file(&src, &dest)?;
                deployed.push(posix(dest.strip_prefix(deploy_data_dir).map_err(io_err)?));
            }
        }
        if packed {
            install_mod_archives(&companion_root, name, deploy_data_dir, &mut deployed)?;
        }
        let plugin = format!("{name}.esp");
        // The Legends plugin masters FO3.esm; its installer's option for New Vegas alone does not.
        let new_vegas_only = companion_root.join(nexus_companions::NEW_VEGAS_ONLY_DIR).join(&plugin);
        let source = if source_game == "fnv" && !nexus_companions::fallout3_installed(deploy_data_dir) && source_vfs::is_file(&new_vegas_only) {
            new_vegas_only
        } else {
            companion_root.join(&plugin)
        };
        if source_vfs::is_file(&source) {
            copy_file(&source, &deploy_data_dir.join(&plugin))?;
            deployed.push(plugin);
        }
        log(sink, LogLevel::Info, &format!("Companion mod {name} deployed ({} file(s))", deployed.len() - before));
        needs_fusion_dlls = true;
    }
    if needs_fusion_dlls && install_shared {
        deploy_fusion_framework(&app_root.join("mods"), deploy_data_dir, nexus, sink, &mut deployed)?;
    }
    Ok(deployed)
}

/// Needs no DLL of its own: its picker is FusionFramework's.
fn deploy_vertibird_travel(
    app_root: &Path,
    deploy_data_dir: &Path,
    sink: Option<&dyn RunnerSink>,
    deployed: &mut Vec<String>,
) -> Result<(), DriverError> {
    let root = app_root.join("mods").join(VERTIBIRD_TRAVEL_MOD);
    let plugin = format!("{VERTIBIRD_TRAVEL_MOD}.esp");
    if !source_vfs::is_file(&root.join(&plugin)) {
        log(sink, LogLevel::Warn, &format!("{VERTIBIRD_TRAVEL_MOD} is missing from this BACUP build; no vertibird travel between worlds"));
        return Ok(());
    }
    let before = deployed.len();
    install_mod_archives(&root, VERTIBIRD_TRAVEL_MOD, deploy_data_dir, deployed)?;
    copy_file(&root.join(&plugin), &deploy_data_dir.join(&plugin))?;
    deployed.push(plugin);
    log(sink, LogLevel::Info, &format!("{VERTIBIRD_TRAVEL_MOD} deployed ({} file(s))", deployed.len() - before));
    Ok(())
}

/// Removes loose copies of what the archives hold first: an older loose install would override them.
fn install_mod_archives(root: &Path, name: &str, deploy: &Path, deployed: &mut Vec<String>) -> Result<(), DriverError> {
    for archive in discover_mod_archives(root, name, &["ba2"]).map_err(build_err)? {
        for member in list_archive_files(&archive).map_err(|e| err(format!("{}: {e}", archive.display())))? {
            let stale = deploy.join(member.replace('\\', "/"));
            if source_vfs::is_file(&stale) {
                fs::remove_file(&stale).map_err(io_at(&stale))?;
            }
        }
        let file = file_name(&archive);
        copy_file(&archive, &deploy.join(&file))?;
        deployed.push(file);
    }
    Ok(())
}

fn undeploy_output_mod_files(stem: &str, data_dir: &Path) -> Result<Vec<String>, DriverError> {
    let mut removed = Vec::new();
    for extension in ["esp", "esl", "esm"] {
        let plugin = data_dir.join(format!("{stem}.{extension}"));
        if source_vfs::is_file(&plugin) {
            fs::remove_file(&plugin).map_err(io_at(&plugin))?;
            removed.push(file_name(&plugin));
        }
    }
    for archive in discover_mod_archives(data_dir, stem, &["ba2", "bsa"]).map_err(build_err)? {
        fs::remove_file(&archive).map_err(io_at(&archive))?;
        removed.push(file_name(&archive));
    }
    let strings_dir = data_dir.join("Strings");
    if source_vfs::is_dir(&strings_dir) {
        let prefix = format!("{}_", stem.to_lowercase());
        let mut entries: Vec<_> = fs::read_dir(&strings_dir).map_err(io_at(&strings_dir))?.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if source_vfs::is_file(&entry.path()) && name.to_lowercase().starts_with(&prefix) {
                fs::remove_file(entry.path()).map_err(io_at(&entry.path()))?;
                removed.push(format!("Strings/{name}"));
            }
        }
    }
    Ok(removed)
}

pub fn undeploy_bundled_mods(
    app_root: &Path,
    data_dir: &Path,
    sink: Option<&dyn RunnerSink>,
) -> Result<Vec<String>, DriverError> {
    if !source_vfs::is_dir(&data_dir) {
        return Ok(Vec::new());
    }
    let mut removed: Vec<String> = Vec::new();
    let mut touched: Vec<PathBuf> = Vec::new();
    let rel_of = |path: &Path| posix(path.strip_prefix(data_dir).unwrap_or(path));

    if source_vfs::is_file(&app_root.join("mods").join(COMPANION_MOD).join(MANIFEST_NAME)) {
        removed.extend(undeploy_loose(app_root, data_dir)?.unwrap_or_default());
    }
    removed.extend(undeploy_output_mod_files(COMPANION_MOD, data_dir)?);
    for (.., stem) in PAIR_PLUGINS {
        removed.extend(undeploy_output_mod_files(stem, data_dir)?);
    }
    for module in &SPLIT_MODS {
        removed.extend(undeploy_split_mod(&app_root.join("mods").join(module.name), module.name, data_dir, false)?);
    }
    for name in RUNTIME_COMPANIONS.into_iter().chain([FUSION_HUD_PLUGIN, "FusionFramework"]).chain(RETIRED_SPLIT_MODS) {
        removed.extend(undeploy_output_mod_files(name, data_dir)?);
    }

    let owned = bundled_mod_names().map(|name| format!("F4SE/Plugins/{name}")).chain(OWNED_DIRS.map(str::to_owned));
    for owned_rel in owned {
        let owned_dir = data_dir.join(owned_rel);
        if source_vfs::is_dir(&owned_dir) {
            removed.extend(rglob_files(&owned_dir).iter().map(|path| rel_of(path)));
            fs::remove_dir_all(&owned_dir).map_err(io_at(&owned_dir))?;
            touched.extend(owned_dir.parent().map(Path::to_path_buf));
        }
    }

    let plugins_dir = data_dir.join("F4SE").join("Plugins");
    if source_vfs::is_dir(&plugins_dir) {
        let mut entries: Vec<_> = fs::read_dir(&plugins_dir).map_err(io_at(&plugins_dir))?.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            let path = entry.path();
            let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            if source_vfs::is_file(&path) && bundled_mod_names().any(|name| stem == name || stem.starts_with(&format!("{name}_"))) {
                fs::remove_file(&path).map_err(io_at(&path))?;
                removed.push(rel_of(&path));
                touched.extend(path.parent().map(Path::to_path_buf));
            }
        }
    }

    let mods = app_root.join("mods");
    let loose_roots = [fusion_mod_root(&mods, FULL_SCREEN_MAP_MOD).join("data"), fusion_mod_root(&mods, FUSION_HUD_MOD).join("data")]
        .into_iter()
        .chain(RUNTIME_COMPANIONS.map(|name| mods.join(name).join("data")))
        .chain([split_mods::framework_root(app_root).join("data")]);
    for loose_data in loose_roots.filter(|root| source_vfs::is_dir(&root)) {
        for src in rglob_files(&loose_data) {
            let deployed = data_dir.join(src.strip_prefix(&loose_data).map_err(io_err)?);
            if source_vfs::is_file(&deployed) {
                fs::remove_file(&deployed).map_err(io_at(&deployed))?;
                removed.push(rel_of(&deployed));
                touched.extend(deployed.parent().map(Path::to_path_buf));
            }
        }
    }

    touched.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for mut directory in touched {
        while directory != data_dir && directory.starts_with(data_dir) && fs::remove_dir(&directory).is_ok() {
            if !directory.pop() {
                break;
            }
        }
    }

    log(sink, LogLevel::Info, &format!("Removed Tales, Fusion Map, FusionHUD, Fusion Framework, DevTools and Fusion Shaders ({} file(s))", removed.len()));
    Ok(removed)
}

/// The caller clears the pending Tales edits from settings afterwards (`ToolkitSettings` is read-only here).
pub fn deploy_companions(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<(), DriverError> {
    if deploy_companions_with(app, settings, request, None, &production_pack)?.is_empty()
        && nexus_installs(app.app_root(), &regen_paths(app, settings, request)?, request).is_empty()
    {
        return Err(err("No bundled companion mods were deployed."));
    }
    Ok(())
}

/// Empty when a runtime pair has no companion payload.
pub fn deploy_companions_with(
    app: &AppPaths,
    settings: &ToolkitSettings,
    request: &RunRequest,
    sink: Option<&dyn RunnerSink>,
    pack: PackFn,
) -> Result<Vec<String>, DriverError> {
    // Every companion is an F4SE/FO4 payload; a Starfield install gets none.
    if request.pair == PairId::Fo4Starfield {
        return Ok(Vec::new());
    }
    let paths = regen_paths(app, settings, request)?;
    let deploy = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    let nexus = nexus_installs(app.app_root(), &paths, request);
    for (companion, at) in &nexus {
        let removed = if at == deploy { 0 } else { remove_bundled_copy(&app.app_root().join("mods"), deploy, companion)? };
        let note = if removed > 0 { format!("; removed {removed} file(s) of BACUP's earlier copy") } else { String::new() };
        log(sink, LogLevel::Info, &format!("{} is installed at {}{note}", companion.label, at.display()));
    }
    deploy_companions_to(app.app_root(), deploy, &paths.target_data_dir, request, sink, pack, &nexus, &fo76_icon_roots(&paths))
}

/// Only the app's deploys look: bacup-regen deploys the bundled ones, so a dev run always installs the checkout's
/// latest build.
fn nexus_installs(app_root: &Path, paths: &RegenPaths, request: &RunRequest) -> Vec<(&'static NexusCompanion, PathBuf)> {
    let deploy = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    nexus_companions::installed(request, app_root, &paths.target_data_dir, deploy, paths.mods_dir.as_deref())
}

/// A copy deployed into the conversion's own folder would load over the player's Nexus install in another mod folder.
/// Its settings TOMLs stay.
fn remove_bundled_copy(mods: &Path, deploy: &Path, companion: &NexusCompanion) -> Result<usize, DriverError> {
    let mut removed = undeploy_output_mod_files(&companion.name, deploy)?.len();
    // A Nexus build ships no DLL to list, so the one an earlier zip install left goes by name.
    removed += undeploy_native_files(&companion.name, deploy, true)?.len();
    // A Nexus build stages the compiled scripts in the plain folder, which has no F4SE for fusion_mod_root to find.
    for root in [fusion_mod_root(mods, &companion.name), mods.join(&companion.name)] {
        for (source, target) in [("F4SE", "F4SE"), ("data", "")] {
            let src_root = root.join(source);
            for src in rglob_files(&src_root) {
                let installed = deploy.join(target).join(src.strip_prefix(&src_root).map_err(io_err)?);
                let settings = installed.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
                if !settings && source_vfs::is_file(&installed) {
                    fs::remove_file(&installed).map_err(io_at(&installed))?;
                    removed += 1;
                }
            }
        }
    }
    Ok(removed)
}

fn deploy_companions_to(
    app_root: &Path,
    deploy: &Path,
    target_data_dir: &Path,
    request: &RunRequest,
    sink: Option<&dyn RunnerSink>,
    pack: PackFn,
    nexus: &[(&'static NexusCompanion, PathBuf)],
    fo76_icon_roots: &[PathBuf],
) -> Result<Vec<String>, DriverError> {
    if request.skip_shared_mods {
        log(sink, LogLevel::Info, "Shared B21, Fusion and vertibird travel companions skipped (--skip-shared-mods)");
    }
    let job = CompanionJob {
        app_root,
        deploy_data_dir: deploy,
        target_data_dir,
        workers: request.workers.unwrap_or(0) as usize,
        deploy_loose: request.deploy_loose,
        install_devtools: request.install_devtools,
        install_f4fs: request.install_f4fs,
        native_assets: request.native_assets,
        lod_mode: request.lod_mode,
        tales_config_edits: &request.tales_config_edits,
        excluded_mods: &request.excluded_mods,
        install_shared: !request.skip_shared_mods,
        nexus,
        fo76_icon_roots,
    };
    let mut deployed = if request.pair == PairId::Fo76Fo4 {
        deploy_companion_mod(&job, sink, pack)?
    } else {
        let Some(source) = companion_source(request.pair).filter(|_| request.pair != PairId::Fo76Fo4) else {
            return Err(err("no runtime companions for this pair"));
        };
        let mut deployed = deploy_runtime_companion(app_root, deploy, source, "fo4", sink, job.install_shared, nexus)?;
        deploy_full_screen_map(&job, sink, &mut deployed)?;
        deploy_fusion_hud(&job, sink, &mut deployed)?;
        deploy_optional_fusion_mods(&job, sink, &mut deployed)?;
        deploy_split_mods(&job, source, sink, &mut deployed)?;
        deployed
    };
    if job.install_shared && !job.from_nexus(VERTIBIRD_TRAVEL_MOD) && !job.excluded(VERTIBIRD_TRAVEL_MOD) {
        deploy_vertibird_travel(app_root, deploy, sink, &mut deployed)?;
    }
    if request.ba2_lz4 {
        let installs: Vec<&Path> = nexus.iter().map(|(_, at)| at.as_path()).collect();
        for config in enable_lz4_archives(deploy, &installs)? {
            log(sink, LogLevel::Info, &format!("Enabled Fusion Framework LZ4 archives in {}", config.display()));
        }
    }
    Ok(deployed)
}

fn fo76_icon_roots(paths: &RegenPaths) -> Vec<PathBuf> {
    [&paths.source_data_dir].into_iter().filter(|dir| !dir.as_os_str().is_empty()).cloned().collect()
}

/// Installs into the CLI's own Data dir (resolved from `.env`, not the app settings), then runs the `--start` check.
/// Returns the TOML files `--start` changed.
pub fn deploy_regen_companions(
    app_root: &Path,
    paths: &RegenPaths,
    request: &RunRequest,
    sink: Option<&dyn RunnerSink>,
) -> Result<Vec<PathBuf>, DriverError> {
    // As in the app: a user mod rides on the base's install, and a Starfield target has no F4SE.
    if request.user_mod.is_some() || request.pair == PairId::Fo4Starfield {
        return Ok(Vec::new());
    }
    let deploy = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    deploy_companions_to(app_root, deploy, &paths.target_data_dir, request, sink, &production_pack, &[], &fo76_icon_roots(paths))?;
    let Some(start) = request.tales_config_edits.get(NEW_GAME_START_EDIT) else { return Ok(Vec::new()) };
    let config = deploy.join(FUSION_FRAMEWORK_USER_CONFIG);
    require_start(&config, start)?;
    let mut changed = vec![config];
    if let Some(overwrite) = paths.deploy_data_dir.as_deref().and_then(mo2_overwrite_config) {
        let text = split_mods::read_text(&overwrite).ok_or_else(|| err(format!("{}: not readable as UTF-8", overwrite.display())))?;
        fs::write(&overwrite, tales_config::set_value(&text, "AlternateStart", "sStart", start)).map_err(io_at(&overwrite))?;
        require_start(&overwrite, start)?;
        changed.push(overwrite);
    }
    for file in &changed {
        log(sink, LogLevel::Info, &format!("New game start {start} set in {}", file.display()));
    }
    Ok(changed)
}

fn require_start(config: &Path, start: &str) -> Result<(), DriverError> {
    let doc = split_mods::read_text(config).and_then(|text| text.parse::<toml_edit::DocumentMut>().ok());
    let current = doc.as_ref().and_then(|doc| doc.get("AlternateStart")?.get("sStart")?.as_str());
    if current == Some(start) {
        return Ok(());
    }
    Err(err(format!("{} does not set [AlternateStart] sStart = \"{start}\" after the deploy", config.display())))
}

// A mod manager's overwrite folder wins over every mod folder, so a stale copy there would hide the new start.
fn mo2_overwrite_config(mod_folder: &Path) -> Option<PathBuf> {
    let mods = mod_folder.parent()?;
    let overwrite = mods.parent()?.join("overwrite");
    let is_mo2 = mods.file_name()?.eq_ignore_ascii_case("mods") && source_vfs::is_dir(&overwrite);
    Some(overwrite.join(FUSION_FRAMEWORK_USER_CONFIG)).filter(|config| is_mo2 && source_vfs::is_file(&config))
}

pub fn companion_source(pair: PairId) -> Option<&'static str> {
    match pair {
        PairId::Fo76Fo4 => Some("fo76"),
        PairId::FnvFo4 => Some("fnv"),
        PairId::Fo3Fo4 => Some("fo3"),
        PairId::SkyrimSeFo4 => Some("skyrimse"),
        PairId::StarfieldFo4 => Some("starfield"),
        PairId::OblivionRemasteredFo4 => Some("oblivion"),
        PairId::FolonFo4 => Some("folon"),
        PairId::Fo4Starfield => None,
    }
}

// The Starfield-format (v3, LZ4) reader lives in FusionFramework. Without it AE still accepts a v3 header but reads
// its extension as records, which corrupts the archive index and crashes at startup. The mod manager's order decides
// which copy of the settings the game reads, so every copy is switched on; a new one would hide the player's own.
fn enable_lz4_archives(deploy: &Path, installs: &[&Path]) -> Result<Vec<PathBuf>, DriverError> {
    let own = deploy.join(FUSION_FRAMEWORK_USER_CONFIG);
    let mut configs: Vec<PathBuf> = installs.iter().map(|at| at.join(FUSION_FRAMEWORK_USER_CONFIG)).collect();
    configs.retain(|config| *config != own && source_vfs::is_file(config));
    configs.extend(mo2_overwrite_config(deploy));
    if configs.is_empty() && !source_vfs::exists(&own) {
        fs::create_dir_all(own.parent().unwrap_or(deploy)).map_err(io_at(deploy))?;
        fs::write(&own, "").map_err(io_at(&own))?;
    }
    if source_vfs::exists(&own) {
        configs.push(own);
    }
    for config in &configs {
        set_f4fs_config_keys(config, "Archives", &[("bStarfieldArchives", true)])?;
    }
    Ok(configs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, rel: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    fn put_ba2(root: &Path, rel: &str, members: &[&str]) {
        let path = root.join(rel);
        let staging = path.with_extension("src");
        let entries: Vec<_> = members
            .iter()
            .map(|member| {
                put(&staging, member);
                bsarchive_native::pack::PackEntrySpec {
                    source_path: staging.join(member),
                    archive_path: (*member).into(),
                    source_size: None,
                }
            })
            .collect();
        bsarchive_native::pack::pack_archive_entries(&entries, &path, "fo4", false, 0, false, None, Some(1)).unwrap();
        fs::remove_dir_all(staging).unwrap();
    }

    const FRAMEWORK_TOML: &str = "# header\n[AlternateStart]\n# vanilla|legends.fnv|legends.fo3\nsStart = \"vanilla\"\n\n[Fixes]\nbCold = true\n";
    const OVERWRITE_TOML: &str = "# player note\n[AlternateStart]\nsStart = \"vanilla\" # keep\n\n[Fixes]\nbCold = false\n";

    /// A checkout's layout: the public Fusion folder has no payload, the built trees are `-private`.
    fn regen_checkout(root: &Path) -> (PathBuf, RegenPaths) {
        let app = root.join("app");
        put(&app, "mods/B21_LegendsOfTheWasteland/F4SE/Plugins/B21_LegendsOfTheWasteland.dll");
        put(&app, "mods/fusion-framework-fo4/README.md");
        put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll");
        fs::write(app.join("mods/fusion-framework-fo4/FusionFramework.toml"), FRAMEWORK_TOML).unwrap();
        put(&app, "mods/fusion-papyrus-fo4/F4SE/Plugins/FusionPapyrus.dll");
        put(&app, "mods/fusion-papyrus-fo4/data/Scripts/Fusion/Geck.pex");
        put(&app, "mods/fusion-hud-fo4/F4SE/Plugins/FusionHUD.dll");
        put(&app, "mods/fusion-hud-fo4/data/Interface/Fusion/Hud.swf");
        put(&app, "mods/fusion-map-fo4/F4SE/Plugins/FusionMap.dll");
        put(&app, "mods/fusion-map-fo4/data/Scripts/FusionMap.pex");
        let p = PathBuf::from;
        let mut paths = RegenPaths::new(p("s"), p("s/Data"), root.join("game/Data"), p("c"), p("c"), p("g"), p("o"));
        paths.deploy_data_dir = Some(root.join("manager/mods/fnv"));
        (app, paths)
    }

    fn fnv_request(start: Option<&str>) -> RunRequest {
        RunRequest {
            pair: PairId::FnvFo4,
            tales_config_edits: start.iter().map(|id| (NEW_GAME_START_EDIT.to_owned(), (*id).to_owned())).collect(),
            ..RunRequest::default()
        }
    }

    fn sstart(config: &Path) -> String {
        let doc: toml_edit::DocumentMut = source_vfs::read_to_string(config).unwrap().parse().unwrap();
        doc["AlternateStart"]["sStart"].as_str().unwrap().to_owned()
    }

    fn write_config(root: &Path, text: &str) -> PathBuf {
        let config = root.join(FUSION_FRAMEWORK_USER_CONFIG);
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, text).unwrap();
        config
    }

    #[test]
    fn regen_deploy_installs_the_pairs_companions_and_sets_the_start() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, paths) = regen_checkout(tmp.path());
        let overwrite = write_config(&tmp.path().join("manager/overwrite"), OVERWRITE_TOML);
        let changed = deploy_regen_companions(&app, &paths, &fnv_request(Some("legends.fnv")), None).unwrap();
        let data = tmp.path().join("manager/mods/fnv");
        for rel in [
            "F4SE/Plugins/B21_LegendsOfTheWasteland.dll",
            "F4SE/Plugins/FusionFramework.dll",
            "F4SE/Plugins/FusionPapyrus.dll",
            "Scripts/Fusion/Geck.pex",
            "F4SE/Plugins/FusionHUD.dll",
            "F4SE/Plugins/FusionHUD.toml",
            "Interface/Fusion/Hud.swf",
            "F4SE/Plugins/FusionMap.dll",
            "Scripts/FusionMap.pex",
        ] {
            assert!(data.join(rel).is_file(), "{rel} missing");
        }
        let config = data.join(FUSION_FRAMEWORK_USER_CONFIG);
        assert_eq!(changed, [config.clone(), overwrite.clone()]);
        assert_eq!(sstart(&config), "legends.fnv");
        let text = source_vfs::read_to_string(&config).unwrap();
        assert!(text.contains("# vanilla|legends.fnv|legends.fo3") && text.contains("bCold = true"), "{text}");
        assert_eq!(sstart(&overwrite), "legends.fnv");
        let text = source_vfs::read_to_string(&overwrite).unwrap();
        assert!(text.contains("# player note") && text.contains("# keep") && text.contains("bCold = false"), "{text}");
    }

    #[test]
    fn the_bundled_legends_plugin_needs_fallout_3_only_when_it_is_there() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, paths) = regen_checkout(tmp.path());
        let legends = app.join("mods/B21_LegendsOfTheWasteland");
        let option = legends.join(nexus_companions::NEW_VEGAS_ONLY_DIR);
        fs::create_dir_all(&option).unwrap();
        fs::write(legends.join("B21_LegendsOfTheWasteland.esp"), "both").unwrap();
        fs::write(option.join("B21_LegendsOfTheWasteland.esp"), "new vegas").unwrap();
        let deploy = paths.deploy_data_dir.clone().unwrap();
        let plugin = |source: &str| {
            deploy_runtime_companion(&app, &deploy, source, "fo4", None, false, &[]).unwrap();
            fs::read_to_string(deploy.join("B21_LegendsOfTheWasteland.esp")).unwrap()
        };
        assert_eq!(plugin("fnv"), "new vegas");
        assert_eq!(plugin("fo3"), "both");
        fs::write(deploy.join("FO3.esm"), "x").unwrap();
        assert_eq!(plugin("fnv"), "both", "New Vegas converted again beside an installed Fallout 3");
    }

    #[test]
    fn regen_deploy_without_start_keeps_deployed_and_overwrite_values() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, paths) = regen_checkout(tmp.path());
        let overwrite = write_config(&tmp.path().join("manager/overwrite"), OVERWRITE_TOML);
        let config = write_config(&tmp.path().join("manager/mods/fnv"), "[AlternateStart]\nsStart = \"legends.fo3\"\n");
        assert!(deploy_regen_companions(&app, &paths, &fnv_request(None), None).unwrap().is_empty());
        assert_eq!(sstart(&config), "legends.fo3");
        assert!(source_vfs::read_to_string(&config).unwrap().contains("bCold = true"), "new shipped keys still arrive");
        assert_eq!(source_vfs::read_to_string(overwrite).unwrap(), OVERWRITE_TOML);
    }

    #[test]
    fn mo2_overwrite_is_only_touched_beside_a_real_mods_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, mut paths) = regen_checkout(tmp.path());
        let overwrite = write_config(&tmp.path().join("inst/overwrite"), OVERWRITE_TOML);
        paths.deploy_data_dir = Some(tmp.path().join("inst/Data/fnv"));
        let changed = deploy_regen_companions(&app, &paths, &fnv_request(Some("legends.fo3")), None).unwrap();
        assert_eq!(changed, [tmp.path().join("inst/Data/fnv").join(FUSION_FRAMEWORK_USER_CONFIG)]);
        assert_eq!(source_vfs::read_to_string(&overwrite).unwrap(), OVERWRITE_TOML);

        // A plain game-Data deploy has no mod manager instance around it, even beside an `overwrite` folder.
        paths.deploy_data_dir = None;
        paths.target_data_dir = tmp.path().join("inst/mods/fnv");
        let changed = deploy_regen_companions(&app, &paths, &fnv_request(Some("legends.fo3")), None).unwrap();
        assert_eq!(changed.len(), 1);
    }

    #[test]
    fn regen_deploy_skips_user_mods_and_starfield_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, paths) = regen_checkout(tmp.path());
        let user_mod = crate::model::user_mod::UserModSource { plugin: "x.esp".into(), game: Default::default(), assets_only: false, regen_master_lod: false, maps_dir: None };
        for request in [
            RunRequest { user_mod: Some(user_mod), ..fnv_request(None) },
            RunRequest { pair: PairId::Fo4Starfield, ..RunRequest::default() },
        ] {
            assert!(deploy_regen_companions(&app, &paths, &request, None).unwrap().is_empty());
        }
        assert!(!tmp.path().join("manager/mods/fnv").exists());
    }

    #[test]
    fn runtime_projects_honor_optional_fusion_installs() {
        use crate::api::{InstallLocation, InstallTarget};

        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let paths = AppPaths::new(&app);
        let settings = ToolkitSettings::from_path(tmp.path().join("settings.json"), tmp.path().join("editor.json"));
        for name in ["FusionFramework.dll", "FusionUI/fonts/Roboto-Regular.ttf"] {
            put(&app, &format!("mods/fusion-framework-fo4/F4SE/Plugins/{name}"));
        }
        put(&app, "mods/fusion-tools-fo4/F4SE/Plugins/FusionTools.dll");
        put(&app, "mods/fusion-tools-fo4/F4SE/Plugins/FusionTools.toml");
        put(&app, "mods/fusion-shaders-fo4/F4SE/Plugins/F4FS.dll");
        let config = app.join("mods/fusion-shaders-fo4/F4SE/Plugins/F4FS.toml");
        fs::write(config, "[General]\nbEnabled = true\n").unwrap();
        for name in RUNTIME_COMPANIONS {
            put(&app, &format!("mods/{name}/F4SE/Plugins/{name}.dll"));
        }
        for (pair, native) in [
            (PairId::FnvFo4, false),
            (PairId::Fo3Fo4, false),
            (PairId::SkyrimSeFo4, false),
            (PairId::StarfieldFo4, false),
            (PairId::StarfieldFo4, true),
        ] {
            for (tools, shaders) in [(false, false), (true, false), (false, true), (true, true)] {
                let data = tmp.path().join(format!("{pair:?}-{native}-{tools}-{shaders}")).join("mod");
                put(&data, DEVTOOLS_USER_CONFIG);
                let user_config = data.join(F4FS_USER_CONFIG);
                let user_text = "# user settings\n[General]\nfUser = 2.5\n[Terrain.Dense]\nbGroundCover = false\n";
                fs::write(&user_config, user_text).unwrap();
                let request = RunRequest {
                    pair,
                    install: InstallTarget { location: InstallLocation::Mo2, path: Some(data.clone()), ..Default::default() },
                    install_devtools: tools,
                    install_f4fs: shaders,
                    native_assets: native,
                    ba2_lz4: shaders || native,
                    ..RunRequest::default()
                };
                let deployed = deploy_companions_with(&paths, &settings, &request, None, &|_| unreachable!()).unwrap();
                assert_eq!(data.join("F4SE/Plugins/FusionTools.dll").is_file(), tools);
                assert_eq!(data.join("F4SE/Plugins/F4FS.dll").is_file(), shaders || native);
                assert_eq!(deployed.iter().any(|rel| rel == "F4SE/Plugins/FusionTools.dll"), tools);
                assert_eq!(deployed.iter().any(|rel| rel == "F4SE/Plugins/F4FS.dll"), shaders || native);
                assert_eq!(source_vfs::read(data.join(DEVTOOLS_USER_CONFIG)).unwrap(), b"x");
                let text = source_vfs::read_to_string(&user_config).unwrap();
                assert!(text.contains("# user settings") && text.contains("fUser = 2.5"));
                let config: toml_edit::DocumentMut = text.parse().unwrap();
                assert_eq!(config["Terrain"]["Dense"]["bGroundCover"].as_bool(), Some(false));
                if shaders || native {
                    let framework: toml_edit::DocumentMut =
                        source_vfs::read_to_string(data.join("F4SE/Plugins/FusionFramework.toml")).unwrap().parse().unwrap();
                    assert_eq!(framework["Archives"]["bStarfieldArchives"].as_bool(), Some(true));
                    for section in ["OptimizedShadows", "AdvancedLighting", "DynamicCubemaps"] {
                        assert_eq!(config[section]["bEnabled"].as_bool(), Some(true), "{section}");
                    }
                    assert_ne!(config.get("OptimizedRendering").and_then(|t| t["bEnabled"].as_bool()), Some(true));
                    assert_ne!(config.get("AdvancedImage").and_then(|t| t["bEnabled"].as_bool()), Some(true));
                } else {
                    assert_eq!(text, user_text);
                }
                if native {
                    assert_eq!(config["Bgsm22Materials"]["bEnabled"].as_bool(), Some(true));
                }
                if tools {
                    assert!(data.join("F4SE/Plugins/FusionUI/fonts/Roboto-Regular.ttf").is_file());
                    assert!(data.join("F4SE/Plugins/FusionFramework.dll").is_file());
                }
            }
        }
    }

    // F4FS ships no F4FS.toml; a fresh mod folder failed the whole run with a bare "os error 2". Writing a
    // short one would cost F4FS its first-start GPU preset, so a fresh install gets none.
    #[test]
    fn fresh_data_dir_deploys_without_writing_an_f4fs_config() {
        use crate::api::{InstallLocation, InstallTarget};

        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let paths = AppPaths::new(&app);
        let settings = ToolkitSettings::from_path(tmp.path().join("settings.json"), tmp.path().join("editor.json"));
        put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll");
        put(&app, "mods/fusion-shaders-fo4/F4SE/Plugins/F4FS.dll");
        put(&app, "mods/B21_LegendsOfTheWasteland/F4SE/Plugins/B21_LegendsOfTheWasteland.dll");
        let data = tmp.path().join("fresh");
        let request = RunRequest {
            pair: PairId::FnvFo4,
            install: InstallTarget { location: InstallLocation::Mo2, path: Some(data.clone()), ..Default::default() },
            install_f4fs: true,
            native_assets: true,
            ba2_lz4: true,
            ..RunRequest::default()
        };
        deploy_companions_with(&paths, &settings, &request, None, &|_| unreachable!()).unwrap();
        assert!(data.join("F4SE/Plugins/F4FS.dll").is_file());
        assert!(!data.join(F4FS_USER_CONFIG).exists());
        let framework: toml_edit::DocumentMut =
            source_vfs::read_to_string(data.join(FUSION_FRAMEWORK_USER_CONFIG)).unwrap().parse().unwrap();
        assert_eq!(framework["Archives"]["bStarfieldArchives"].as_bool(), Some(true));
    }

    #[test]
    fn lz4_archives_are_switched_on_in_every_copy_of_the_framework_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let (deploy, nexus) = (tmp.path().join("mods/FNV"), tmp.path().join("mods/Fusion Framework"));
        let configs = [&nexus, &tmp.path().join("overwrite")].map(|folder| folder.join(FUSION_FRAMEWORK_USER_CONFIG));
        for config in &configs {
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            fs::write(config, "[Archives]\nbStarfieldArchives = false # keep\n").unwrap();
        }
        assert_eq!(enable_lz4_archives(&deploy, &[&nexus]).unwrap(), configs);
        for config in &configs {
            assert_eq!(fs::read_to_string(config).unwrap(), "[Archives]\nbStarfieldArchives = true # keep\n");
        }
        assert!(!deploy.exists());
    }

    #[test]
    fn fusion_hud_installs_its_plugin_and_archive_over_old_loose_files_and_uninstalls_them() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        put(&app, "mods/fusion-hud-fo4/F4SE/Plugins/FusionHUD.dll");
        put(&app, "mods/fusion-hud-fo4/FusionHUD.esl");
        put_ba2(&app, "mods/fusion-hud-fo4/FusionHUD - Main.ba2", &["Meshes/Fusion/QuickBoyScreen.nif"]);
        put(&data, "Meshes/Fusion/QuickBoyScreen.nif");
        let edits = BTreeMap::new();
        let job = CompanionJob {
            app_root: &app,
            deploy_data_dir: &data,
            target_data_dir: &data,
            workers: 0,
            deploy_loose: false,
            install_devtools: false,
            install_f4fs: false,
            native_assets: false,
            lod_mode: None,
            tales_config_edits: &edits,
            excluded_mods: &[],
            install_shared: true,
            nexus: &[],
            fo76_icon_roots: &[],
        };
        let deployed = deploy_companion_mod(&job, None, &|_| unreachable!("Tales is missing, nothing to pack")).unwrap();
        for file in ["FusionHUD.esl", "FusionHUD - Main.ba2"] {
            assert!(data.join(file).is_file() && deployed.iter().any(|rel| rel == file), "{file}: {deployed:?}");
        }
        assert!(!data.join("Meshes/Fusion/QuickBoyScreen.nif").exists(), "an old loose copy would override the archive");

        let removed = undeploy_bundled_mods(&app, &data, None).unwrap();
        for file in ["FusionHUD.esl", "FusionHUD - Main.ba2"] {
            assert!(!data.join(file).exists() && removed.iter().any(|rel| rel == file), "{file}: {removed:?}");
        }
    }

    #[test]
    fn split_mods_deploy_when_picked_and_leave_when_unpicked() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        for name in ["B21_Teams", "B21_Legendary"] {
            put(&app, &format!("mods/{name}/F4SE/Plugins/{name}.dll"));
            put(&app, &format!("mods/{name}/data/Scripts/B21/{name}_Quest.pex"));
            put(&app, &format!("mods/{name}/{name}.esp"));
        }
        fs::write(app.join("mods/B21_Teams/B21_Teams.toml"), "[Companions]
# Slots, 1-8.
iLightCompanionSlots = 5
").unwrap();
        let edits = BTreeMap::from([("B21_Teams:Companions/iLightCompanionSlots".to_owned(), "3".to_owned())]);
        let mut excluded = vec!["B21_Legendary".to_owned()];
        let job = |excluded: &[String]| deploy_split_mods_for_test(&app, &data, "fo76", &edits, excluded);
        put(&data, "B21_Legendary.esp");
        put(&data, "F4SE/Plugins/B21_Legendary.dll");
        put(&data, "F4SE/Plugins/B21_Legendary.toml");
        put(&data, "Scripts/B21/B21_Legendary_Quest.pex");
        let retired = ["B21_Stash.esp", "F4SE/Plugins/B21_Stash.dll", "F4SE/Plugins/B21_Stash.toml", "B21_PowerArmor.esp",
            "B21_PowerArmor - Main.ba2", "F4SE/Plugins/B21_PowerArmor.dll", "F4SE/Plugins/B21_PowerArmor.pdb",
            "B21_KarmaReputation.esp", "B21_KarmaReputation - Main.ba2"];
        for rel in retired.iter().chain(&["F4SE/Plugins/B21_Stash/stash/Tales.json", "F4SE/Plugins/FusionFramework/Stash/Tales.json"]) {
            put(&data, rel);
        }
        job(&excluded);
        assert!(data.join("B21_Teams.esp").is_file() && data.join("F4SE/Plugins/B21_Teams.dll").is_file());
        assert!(data.join("Scripts/B21/B21_Teams_Quest.pex").is_file());
        let config: toml_edit::DocumentMut = source_vfs::read_to_string(data.join("F4SE/Plugins/B21_Teams.toml")).unwrap().parse().unwrap();
        assert_eq!(config["Companions"]["iLightCompanionSlots"].as_integer(), Some(3));
        assert!(!data.join("B21_Legendary.esp").exists() && !data.join("F4SE/Plugins/B21_Legendary.dll").exists());
        assert!(!data.join("Scripts/B21/B21_Legendary_Quest.pex").exists());
        assert!(data.join("F4SE/Plugins/B21_Legendary.toml").is_file(), "an unpicked mod keeps its settings");
        assert!(retired.iter().all(|rel| !data.join(rel).exists()), "a retired mod's files stay behind");
        assert!(!data.join("F4SE/Plugins/B21_Stash").exists(), "the retired stash catalog folder stays behind");
        assert!(data.join("F4SE/Plugins/FusionFramework/Stash/Tales.json").is_file(), "the framework's stash catalogs went");
        excluded.push("B21_Teams".to_owned());
        job(&excluded);
        assert!(!data.join("B21_Teams.esp").exists());
    }

    fn deploy_split_mods_for_test(
        app: &Path,
        data: &Path,
        source: &str,
        edits: &BTreeMap<String, String>,
        excluded: &[String],
    ) {
        let job = CompanionJob {
            app_root: app,
            deploy_data_dir: data,
            target_data_dir: data,
            workers: 0,
            deploy_loose: false,
            install_devtools: false,
            install_f4fs: false,
            native_assets: false,
            lod_mode: None,
            tales_config_edits: edits,
            excluded_mods: excluded,
            install_shared: true,
            nexus: &[],
            fo76_icon_roots: &[],
        };
        deploy_split_mods(&job, source, None, &mut Vec::new()).unwrap();
    }

    #[test]
    fn switching_a_mod_off_keeps_the_players_own_install_in_data() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("Data");
        put(&app, "mods/B21_Teams/data/Scripts/B21/TeamsQuest.pex");
        let own = ["B21_Teams.esp", "F4SE/Plugins/B21_Teams.dll", "Scripts/B21/TeamsQuest.pex"];
        for rel in own {
            put(&data, rel);
        }
        deploy_split_mods_for_test(&app, &data, "fnv", &BTreeMap::new(), &["B21_Teams".to_owned()]);
        assert!(own.iter().all(|rel| data.join(rel).is_file()));
    }

    #[test]
    fn a_nexus_install_retires_the_split_mod_an_earlier_zip_deployed() {
        let tmp = tempfile::tempdir().unwrap();
        let mods = tmp.path().join("BACUP/mods");
        let deploy = tmp.path().join("manager/mods/SeventySix");
        // A Nexus build stages only the scripts and settings template.
        put(&mods, "B21_Teams/B21_Teams.toml");
        put(&mods, "B21_Teams/data/Scripts/B21/TeamsQuest.pex");
        let stale = ["B21_Teams.esp", "B21_Teams - Main.ba2", "F4SE/Plugins/B21_Teams.dll", "F4SE/Plugins/B21_Teams.pdb", "Scripts/B21/TeamsQuest.pex"];
        for rel in stale.iter().chain(&["F4SE/Plugins/B21_Teams.toml"]) {
            put(&deploy, rel);
        }
        let teams = nexus_companions::all().iter().find(|companion| companion.name == "B21_Teams").unwrap();
        assert_eq!(remove_bundled_copy(&mods, &deploy, teams).unwrap(), stale.len());
        assert!(stale.iter().all(|rel| !deploy.join(rel).exists()), "a stale copy loads over the Nexus install");
        assert!(deploy.join("F4SE/Plugins/B21_Teams.toml").is_file(), "the settings stay");
    }

    #[test]
    fn challenges_from_nexus_gets_only_the_converted_sets() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, data) = (tmp.path().join("app"), tmp.path().join("data"));
        let sets = ["B21_Challenges/Challenges/FNV.esm.json", "B21_Challenges_Converted_en.txt"];
        // A checkout holds the built tree beside converted/; a release bundle only converted/.
        put(&app, "mods/B21_Challenges/F4SE/Plugins/B21_Challenges.dll");
        put(&app, "mods/B21_Challenges/B21_Challenges.esp");
        for file in sets {
            put(&app, &format!("mods/B21_Challenges/converted/Plugins/{file}"));
        }
        let challenges = nexus_companions::all().iter().find(|companion| companion.name == "B21_Challenges").unwrap();
        let edits = BTreeMap::new();
        let job = CompanionJob {
            app_root: &app,
            deploy_data_dir: &data,
            target_data_dir: &data,
            workers: 0,
            deploy_loose: false,
            install_devtools: false,
            install_f4fs: false,
            native_assets: false,
            lod_mode: None,
            tales_config_edits: &edits,
            excluded_mods: &[],
            install_shared: true,
            nexus: &[(challenges, tmp.path().join("nexus"))],
            fo76_icon_roots: &[],
        };
        deploy_split_mods(&job, "fnv", None, &mut Vec::new()).unwrap();
        assert!(sets.iter().all(|file| data.join("F4SE/Plugins").join(file).is_file()));
        assert!(!data.join("F4SE/Plugins/B21_Challenges.dll").exists() && !data.join("B21_Challenges.esp").exists());
        undeploy_bundled_mods(&app, &data, None).unwrap();
        assert!(sets.iter().all(|file| !data.join("F4SE/Plugins").join(file).exists()));
    }

    #[test]
    fn train_patch_is_not_installed_while_trains_is_unreleased() {
        const TRAIN_PATCH: &str = "B21_Trains76.esp";
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("game/Data");
        let output = tmp.path().join("mods/fo76");
        put(&app, "mods/B21_Trains/B21_Trains76.esp");
        let request = RunRequest { pair: PairId::Fo76Fo4, excluded_mods: vec!["B21_Vehicles".into()], ..RunRequest::default() };
        let deployed = deploy_companions_to(&app, &output, &data, &request, None, &|_| unreachable!(), &[], &[]).unwrap();
        assert!(!output.join(TRAIN_PATCH).exists() && !deployed.iter().any(|path| path == TRAIN_PATCH));
        // One an earlier version installed still goes with an uninstall; the player's own copy stays.
        let separate = tmp.path().join("mods/Fusion Trains");
        put(&output, TRAIN_PATCH);
        put(&separate, TRAIN_PATCH);
        undeploy_bundled_mods(&app, &output, None).unwrap();
        assert!(!output.join(TRAIN_PATCH).exists() && separate.join(TRAIN_PATCH).is_file());
    }

    #[test]
    fn vehicles_pair_plugins_install_only_with_their_conversion() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        put(&app, "mods/B21_Vehicles/F4SE/Plugins/B21_Vehicles.dll");
        let pair_plugins = ["B21_Vehicles76.esp", "B21_VehiclesNV.esp", "B21_VehiclesLondon.esp", "B21_VehiclesStarfield.esp"];
        for plugin in ["B21_Vehicles.esp"].iter().chain(&pair_plugins) {
            put(&app, &format!("mods/B21_Vehicles/{plugin}"));
        }
        let edits = BTreeMap::new();
        for (source, expected) in [("fo76", Some(pair_plugins[0])), ("fnv", Some(pair_plugins[1])), ("folon", Some(pair_plugins[2])), ("skyrimse", None)] {
            let data = tmp.path().join(source);
            deploy_split_mods_for_test(&app, &data, source, &edits, &[]);
            assert!(data.join("B21_Vehicles.esp").is_file(), "{source}");
            for plugin in pair_plugins {
                assert_eq!(data.join(plugin).is_file(), expected == Some(plugin), "{source}: {plugin}");
            }
            deploy_split_mods_for_test(&app, &data, source, &edits, &["B21_Vehicles".to_owned()]);
            assert!(!data.join("B21_Vehicles.esp").exists(), "{source}: unticked");
            for plugin in pair_plugins {
                assert_eq!(data.join(plugin).is_file(), expected == Some(plugin), "{source}: unticked {plugin}");
            }
            undeploy_bundled_mods(&app, &data, None).unwrap();
            assert!(pair_plugins.iter().all(|plugin| !data.join(plugin).exists()), "{source}: undeployed");
        }
    }

    #[test]
    fn vehicles_patches_ship_without_the_bundled_base_and_redeploy_after_deletion() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("game/Data");
        let separate = tmp.path().join("mods/Fusion Vehicles");
        let vehicles = nexus_companions::all().iter().find(|c| c.name == "B21_Vehicles").unwrap();
        put(&separate, &vehicles.marker);
        put(&separate, "B21_Vehicles.esp");
        let pairs = [
            (PairId::Fo76Fo4, "B21_Vehicles76.esp"),
            (PairId::FnvFo4, "B21_VehiclesNV.esp"),
            (PairId::FolonFo4, "B21_VehiclesLondon.esp"),
            (PairId::StarfieldFo4, "B21_VehiclesStarfield.esp"),
        ];
        for (_, plugin) in pairs {
            put(&app, &format!("mods/B21_Vehicles/{plugin}"));
        }
        for (pair, plugin) in pairs {
            let output = tmp.path().join("mods").join(companion_source(pair).unwrap());
            let patch = output.join(plugin);
            let mut request = RunRequest { pair, skip_shared_mods: true, ..RunRequest::default() };
            let deploy = |request: &RunRequest, nexus: &[(&'static NexusCompanion, PathBuf)]| {
                deploy_companions_to(&app, &output, &data, request, None, &|_| unreachable!(), nexus, &[]).unwrap()
            };
            let deployed = deploy(&request, &[]);
            assert!(patch.is_file() && deployed.iter().any(|file| file == plugin));
            fs::remove_file(&patch).unwrap();
            request.skip_shared_mods = false;
            deploy(&request, &[(vehicles, separate.clone())]);
            for (_, other) in pairs {
                assert_eq!(output.join(other).is_file(), plugin == other, "{plugin}: {other}");
            }
            assert!(!output.join("B21_Vehicles.esp").exists() && !output.join(&vehicles.marker).exists());
            undeploy_bundled_mods(&app, &output, None).unwrap();
            assert!(!patch.exists() && separate.join("B21_Vehicles.esp").is_file());
        }
    }

    #[test]
    fn vehicles_deploy_with_starfield_even_when_unpicked_and_keep_installed_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        put(&app, "mods/B21_Vehicles/F4SE/Plugins/B21_Vehicles.dll");
        put_ba2(&app, "mods/B21_Vehicles/B21_Vehicles - Main.ba2", &["Sound/B21/Vehicles/Horn.wav"]);
        put_ba2(&app, "mods/B21_Vehicles/B21_Vehicles - Textures.ba2", &["Textures/B21/Vehicles/Body_d.dds"]);
        put(&data, "Sound/B21/Vehicles/Horn.wav");
        for rel in ["mods/B21_Vehicles/B21_Vehicles.toml", "mods/B21_Vehicles/F4SE/Plugins/B21_Vehicles.toml"] {
            fs::write(app.join(rel), "[Vehicles]\n# Companions ride along.\nbPassengers = true\n").unwrap();
        }
        put(&data, "F4SE/Plugins/B21_Vehicles/Starfield.esm.json");
        fs::write(data.join("F4SE/Plugins/B21_Vehicles.toml"), "[Vehicles]\nbPassengers = false\n").unwrap();
        let job = CompanionJob {
            app_root: &app,
            deploy_data_dir: &data,
            target_data_dir: &data,
            workers: 0,
            deploy_loose: false,
            install_devtools: false,
            install_f4fs: false,
            native_assets: false,
            lod_mode: None,
            tales_config_edits: &BTreeMap::new(),
            excluded_mods: &["B21_Vehicles".to_owned()],
            install_shared: true,
            nexus: &[],
            fo76_icon_roots: &[],
        };
        deploy_split_mods(&job, "starfield", None, &mut Vec::new()).unwrap();
        assert!(data.join("F4SE/Plugins/B21_Vehicles.dll").is_file(), "a Starfield conversion needs it whatever the pick");
        assert!(data.join("F4SE/Plugins/B21_Vehicles/Starfield.esm.json").is_file());
        assert!(data.join("B21_Vehicles - Main.ba2").is_file(), "a shipped mod without data/ installs its archive");
        assert!(data.join("B21_Vehicles - Textures.ba2").is_file(), "and its textures' archive");
        assert!(!data.join("Sound/B21/Vehicles/Horn.wav").exists(), "the stale loose copy goes");
        let text = source_vfs::read_to_string(data.join("F4SE/Plugins/B21_Vehicles.toml")).unwrap();
        let config: toml_edit::DocumentMut = text.parse().unwrap();
        assert_eq!(config["Vehicles"]["bPassengers"].as_bool(), Some(false), "{text}");
        deploy_split_mods(&job, "skyrimse", None, &mut Vec::new()).unwrap();
        assert!(!data.join("F4SE/Plugins/B21_Vehicles.dll").exists(), "unpicked elsewhere");
        assert!(!data.join("B21_Vehicles - Main.ba2").exists());
        assert!(!data.join("B21_Vehicles - Textures.ba2").exists());
    }

    #[test]
    fn fusion_papyrus_config_keeps_installed_values_and_applies_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll");
        put(&app, "mods/fusion-papyrus-fo4/F4SE/Plugins/FusionPapyrus.dll");
        let shipped = "[Fixes]\nbPapyrusBufferedReads = false\n[VM]\n# Experimental.\nbLockProfiler = false\n";
        fs::write(app.join("mods/fusion-papyrus-fo4/F4SE/Plugins/FusionPapyrus.toml"), shipped).unwrap();
        fs::write(app.join("mods/fusion-papyrus-fo4/FusionPapyrus.toml"), shipped).unwrap();
        fs::create_dir_all(data.join("F4SE/Plugins")).unwrap();
        fs::write(data.join(FUSION_PAPYRUS_USER_CONFIG), "[Fixes]\nbPapyrusBufferedReads = true\n").unwrap();
        let edits = BTreeMap::from([("FusionPapyrus:VM/bLockProfiler".to_owned(), "1".to_owned())]);
        let job = CompanionJob {
            app_root: &app,
            deploy_data_dir: &data,
            target_data_dir: &data,
            workers: 0,
            deploy_loose: false,
            install_devtools: false,
            install_f4fs: false,
            native_assets: false,
            lod_mode: None,
            tales_config_edits: &edits,
            excluded_mods: &[],
            install_shared: true,
            nexus: &[],
            fo76_icon_roots: &[],
        };
        deploy_split_mods(&job, "skyrimse", None, &mut Vec::new()).unwrap();
        assert!(data.join(FUSION_PAPYRUS_DLL).is_file());
        let text = source_vfs::read_to_string(data.join(FUSION_PAPYRUS_USER_CONFIG)).unwrap();
        let config: toml_edit::DocumentMut = text.parse().unwrap();
        assert_eq!(config["Fixes"]["bPapyrusBufferedReads"].as_bool(), Some(true), "{text}");
        assert_eq!(config["VM"]["bLockProfiler"].as_bool(), Some(true), "{text}");
        assert!(text.contains("# Experimental."), "{text}");
    }

    #[test]
    fn split_mods_without_tales_bring_fusion_ui_and_skip_unpicked_cnd() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        for name in ["B21_Teams", "B21_CND"] {
            put(&app, &format!("mods/{name}/F4SE/Plugins/{name}.dll"));
        }
        put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll");
        put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionUI/icons/map.dds");
        put(&app, "mods/fusion-framework-fo4/data/Scripts/FusionFramework/AlternateStart.pex");
        fs::write(
            app.join("mods/fusion-framework-fo4/FusionFramework.toml"),
            "[AlternateStart]
# vanilla|legends.fnv
sStart = \"vanilla\"
",
        )
        .unwrap();
        let edits = BTreeMap::from([("FusionFramework:AlternateStart/sStart".to_owned(), "legends.fnv".to_owned())]);
        let job = CompanionJob {
            app_root: &app,
            deploy_data_dir: &data,
            target_data_dir: &data,
            workers: 0,
            deploy_loose: false,
            install_devtools: false,
            install_f4fs: false,
            native_assets: false,
            lod_mode: None,
            tales_config_edits: &edits,
            excluded_mods: &["B21_CND".to_owned()],
            install_shared: true,
            nexus: &[],
            fo76_icon_roots: &[],
        };
        let mut deployed = Vec::new();
        deploy_split_mods(&job, "skyrimse", None, &mut deployed).unwrap();
        assert!(data.join("Scripts/FusionFramework/AlternateStart.pex").is_file());
        let config: toml_edit::DocumentMut = source_vfs::read_to_string(data.join("F4SE/Plugins/FusionFramework.toml")).unwrap().parse().unwrap();
        assert_eq!(config["AlternateStart"]["sStart"].as_str(), Some("legends.fnv"));
        undeploy_bundled_mods(&app, &data, None).unwrap();
        assert!(!data.join("Scripts/FusionFramework/AlternateStart.pex").exists());
        deployed.clear();
        deploy_split_mods(&job, "skyrimse", None, &mut deployed).unwrap();
        assert!(data.join("F4SE/Plugins/B21_Teams.dll").is_file());
        assert!(!data.join("F4SE/Plugins/B21_CND.dll").exists(), "B21_CND is only forced with Tales");
        assert!(data.join("F4SE/Plugins/FusionFramework.dll").is_file() && data.join("F4SE/Plugins/FusionUI/icons/map.dds").is_file());
        assert_eq!(deployed.iter().filter(|rel| *rel == "F4SE/Plugins/FusionFramework.dll").count(), 1);
    }

    #[test]
    fn fusion_framework_installs_with_every_conversion_and_retires_fusion_fixes() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll");
        put(&app, "mods/fusion-framework-fo4/FusionFramework.esl");
        put(&data, "F4SE/Plugins/FusionFixes.dll");
        put(&data, "F4SE/Plugins/FusionFixes.pdb");
        let excluded: Vec<String> = SPLIT_MODS.iter().map(|module| module.name.to_owned()).collect();
        let job = CompanionJob {
            app_root: &app,
            deploy_data_dir: &data,
            target_data_dir: &data,
            workers: 0,
            deploy_loose: false,
            install_devtools: false,
            install_f4fs: false,
            native_assets: false,
            lod_mode: None,
            tales_config_edits: &BTreeMap::new(),
            excluded_mods: &excluded,
            install_shared: true,
            nexus: &[],
            fo76_icon_roots: &[],
        };
        deploy_split_mods(&job, "skyrimse", None, &mut Vec::new()).unwrap();
        assert!(data.join("F4SE/Plugins/FusionFramework.dll").is_file(), "no split mod picked, the fixes still install");
        assert!(data.join(FUSION_FRAMEWORK_PLUGIN).is_file(), "the stash and power armor records");
        for rel in ["F4SE/Plugins/FusionFixes.dll", "F4SE/Plugins/FusionFixes.pdb"] {
            assert!(!data.join(rel).exists(), "{rel} from an earlier install survived the deploy");
        }
        put(&data, "F4SE/Plugins/FusionFixes.dll");
        undeploy_bundled_mods(&app, &data, None).unwrap();
        assert!(!data.join("F4SE/Plugins/FusionFixes.dll").exists());
        assert!(!data.join("F4SE/Plugins/FusionFramework.dll").exists());
        assert!(!data.join(FUSION_FRAMEWORK_PLUGIN).exists());
    }

    #[test]
    fn starfield_conversions_deploy_and_undeploy_to_the_stars() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        // The esp holds New Atlantis' vertibird door pair: without it the hub lists no Starfield destination.
        let files = ["F4SE/Plugins/B21_ToTheStars.dll", "F4SE/Plugins/B21_ToTheStars.toml", "B21_ToTheStars.esp"];
        for rel in files {
            put(&app, &format!("mods/B21_ToTheStars/{rel}"));
        }
        let script = "Scripts/B21_TTS_AlternateStart.pex";
        put_ba2(&app, "mods/B21_ToTheStars/B21_ToTheStars - Main.ba2", &[script]);
        put(&data, script);
        put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll");
        let deployed = deploy_runtime_companion(&app, &data, "starfield", "fo4", None, true, &[]).unwrap();
        let files = [&files[..], &["B21_ToTheStars - Main.ba2"]].concat();
        for rel in files.iter().copied().chain(["F4SE/Plugins/FusionFramework.dll"]) {
            assert!(deployed.iter().any(|d| d == rel), "{rel} not deployed: {deployed:?}");
            assert!(data.join(rel).is_file(), "{rel} missing");
        }
        assert!(!data.join(script).exists(), "a stale loose script would shadow the archive");
        undeploy_bundled_mods(&app, &data, None).unwrap();
        for rel in files {
            assert!(!data.join(rel).exists(), "{rel} survived the undeploy");
        }
    }

    #[test]
    fn skip_shared_mods_installs_and_removes_no_shared_file_but_writes_the_conversions_own() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        put(&app, "mods/B21_NorthernFables/F4SE/Plugins/B21_NorthernFables.dll");
        put(&app, "mods/B21_NorthernFables/B21_NorthernFables.esp");
        let shared = [
            "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll",
            "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.pdb",
            "mods/fusion-framework-fo4/F4SE/Plugins/FusionUI/fonts/Roboto-Regular.ttf",
            "mods/fusion-framework-fo4/data/Scripts/FusionFramework/AlternateStart.pex",
            "mods/fusion-papyrus-fo4/F4SE/Plugins/FusionPapyrus.dll",
            "mods/fusion-papyrus-fo4/data/Scripts/Fusion/Geck.pex",
            "mods/fusion-hud-fo4/F4SE/Plugins/FusionHUD.dll",
            "mods/fusion-hud-fo4/data/Interface/Fusion/Hud.swf",
            "mods/fusion-tools-fo4/F4SE/Plugins/FusionTools.dll",
            "mods/fusion-shaders-fo4/F4SE/Plugins/F4FS.dll",
            "mods/fusion-map-fo4/F4SE/Plugins/FusionMap.dll",
            "mods/fusion-map-fo4/data/Scripts/FusionMap.pex",
            "mods/B21_CND/F4SE/Plugins/B21_CND.dll",
            "mods/B21_Teams/F4SE/Plugins/B21_Teams.dll",
            "mods/B21_Teams/data/Scripts/B21/B21_Teams_Quest.pex",
            "mods/B21_Teams/B21_Teams.esp",
            "mods/B21_VertibirdTravel/B21_VertibirdTravel.esp",
            "mods/B21_VertibirdTravel/B21_VertibirdTravel - Main.ba2",
        ];
        for rel in shared {
            put(&app, rel);
        }
        fs::write(app.join("mods/fusion-framework-fo4/FusionFramework.toml"), FRAMEWORK_TOML).unwrap();
        fs::write(app.join("mods/B21_Teams/B21_Teams.toml"), "[Companions]\niLightCompanionSlots = 5\n").unwrap();
        let installed = [
            ("F4SE/Plugins/FusionFramework.dll", "installed"),
            ("F4SE/Plugins/F4FS.toml", "[General]\nbEnabled = true\n"),
            ("F4SE/Plugins/B21_Teams.toml", "user"),
            ("F4SE/Plugins/B21_Legendary.dll", "unpicked"),
            ("F4SE/Plugins/FusionFramework/Reputation/Skyrim.esm.json", "catalog"),
        ];
        for (pair, deployed_expected) in [
            (PairId::SkyrimSeFo4, &["F4SE/Plugins/B21_NorthernFables.dll", "B21_NorthernFables.esp"][..]),
            (PairId::Fo76Fo4, &[][..]),
        ] {
            let data = tmp.path().join(format!("{pair:?}"));
            for (rel, text) in installed {
                fs::create_dir_all(data.join(rel).parent().unwrap()).unwrap();
                fs::write(data.join(rel), text).unwrap();
            }
            let request = RunRequest {
                pair,
                skip_shared_mods: true,
                install_devtools: true,
                install_f4fs: true,
                native_assets: true,
                tales_config_edits: [(NEW_GAME_START_EDIT.to_owned(), "legends.fnv".to_owned())].into(),
                excluded_mods: vec!["B21_Legendary".to_owned()],
                ..RunRequest::default()
            };
            let deployed = deploy_companions_to(&app, &data, &data, &request, None, &|_| unreachable!(), &[], &[]).unwrap();

            assert_eq!(deployed, deployed_expected, "{pair:?}");
            for app_rel in shared {
                let in_mod = app_rel.splitn(3, '/').nth(2).unwrap();
                let rel = in_mod.strip_prefix("data/").unwrap_or(in_mod);
                if !installed.iter().any(|(kept, _)| *kept == rel) {
                    assert!(!data.join(rel).exists(), "{pair:?}: {rel} installed");
                }
            }
            for (rel, text) in installed {
                assert_eq!(source_vfs::read_to_string(data.join(rel)).unwrap(), text, "{pair:?}: {rel} changed");
            }
            assert!(data.join(FUSION_HUD_USER_FILES[0]).is_file(), "{pair:?}: the conversion's HUD setup");
            assert_eq!(sstart(&data.join(FUSION_FRAMEWORK_USER_CONFIG)), "legends.fnv", "{pair:?}");
        }
    }

    #[test]
    fn runtime_companions_bring_the_fusion_dlls_and_undeploy_removes_them() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let data = tmp.path().join("data");
        put(&app, "mods/B21_NorthernFables/F4SE/Plugins/B21_NorthernFables.dll");
        put(&app, "mods/B21_NorthernFables/B21_NorthernFables.esp");
        put(&app, "mods/B21_NorthernFables/data/Scripts/B21_NF_AlternateStart.pex");
        for rel in ["FusionFramework.dll", "FusionUI/fonts/Roboto-Regular.ttf"] {
            put(&app, &format!("mods/fusion-framework-fo4/F4SE/Plugins/{rel}"));
        }
        for rel in RETIRED_FUSION_FILES {
            put(&data, rel);
        }
        let deployed = deploy_runtime_companion(&app, &data, "skyrimse", "fo4", None, true, &[]).unwrap();
        for rel in RETIRED_FUSION_FILES {
            assert!(!data.join(rel).exists(), "{rel} from an earlier install survived the deploy");
        }
        for rel in [
            "F4SE/Plugins/FusionFramework.dll",
            "F4SE/Plugins/FusionUI/fonts/Roboto-Regular.ttf",
            "B21_NorthernFables.esp",
            "Scripts/B21_NF_AlternateStart.pex",
        ] {
            assert!(deployed.iter().any(|d| d == rel), "{rel} not deployed: {deployed:?}");
            assert!(data.join(rel).is_file(), "{rel} missing");
        }
        put(&data, "F4SE/Plugins/FusionUI.toml");
        put(&data, "F4SE/Plugins/FusionUI.dll");
        put(&data, "F4SE/Plugins/B21_AnimationBridge/FNV.esm.json");
        undeploy_bundled_mods(&app, &data, None).unwrap();
        for rel in [
            "F4SE/Plugins/FusionUI.dll",
            "F4SE/Plugins/FusionFramework.dll",
            "F4SE/Plugins/FusionUI",
            "F4SE/Plugins/FusionUI.toml",
            "F4SE/Plugins/B21_AnimationBridge",
            "B21_NorthernFables.esp",
            "Scripts/B21_NF_AlternateStart.pex",
        ] {
            assert!(!data.join(rel).exists(), "{rel} survived the undeploy");
        }
    }
}
