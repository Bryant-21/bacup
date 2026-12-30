//! Vortex puts a folder of its staging folder into the game only when it installed that mod itself, or found the folder
//! at its next start and the player confirmed it. So Vortex installs a small placeholder mod, and the conversion goes
//! into that mod's folder.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use serde::Deserialize;
use serde_json::Value;

use super::nexus_companions;
use super::preflight::project_label;
use super::request_map::{regen_paths, target_data_dir};
use crate::api::{DriverError, InstallLocation, PairId, RunRequest};
use crate::model::source_pairs::get_pair;
use crate::services_impl::project_id;

const STAGING_TAG: &str = "__vortex_staging_folder";
const DEPLOYMENT_RECORD: &str = "vortex.deployment.json";
const HARD_LINKS: &str = "hardlink_activator";
const PLUGIN_EXTENSIONS: [&str; 3] = ["esm", "esp", "esl"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VortexState {
    /// Vortex's mod staging folder for the game; `None` when it was not found.
    pub staging: Option<PathBuf>,
    /// The mod folder the conversion goes into; `None` until Vortex has the mod.
    pub mod_folder: Option<PathBuf>,
    pub mod_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VortexCheck {
    pub ok: bool,
    pub text: String,
}

fn game_id(pair: PairId) -> &'static str {
    if pair == PairId::Fo4Starfield { "starfield" } else { "fallout4" }
}

pub fn mod_name(pair: PairId) -> String {
    let label = project_label(pair);
    format!("BACUP - {}", label.rsplit(": ").next().unwrap_or(label))
}

/// Data-relative, below `F4SE`, a folder every Vortex installer keeps where it is.
fn marker(pair: PairId) -> Result<String, DriverError> {
    Ok(format!("F4SE/Plugins/BACUP/{}.txt", project_id(pair)?))
}

fn is_staging(folder: &Path, game: &str) -> bool {
    source_vfs::read_to_string(folder.join(STAGING_TAG))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|tag| tag["game"] == game)
}

/// The staging folder `path` is or lies in, and the mod folder `path` lies in.
pub fn locate(path: &Path, pair: PairId) -> Option<(PathBuf, Option<PathBuf>)> {
    let mut below = None;
    for folder in path.ancestors() {
        if is_staging(folder, game_id(pair)) {
            return Some((folder.to_path_buf(), below));
        }
        below = Some(folder.to_path_buf());
    }
    None
}

/// Read from the head of Vortex's record alone: its file list can take many megabytes.
fn recorded_staging(game_data: &Path) -> Option<PathBuf> {
    let mut head = Vec::new();
    std::fs::File::open(game_data.join(DEPLOYMENT_RECORD)).ok()?.take(8192).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let value = regex::Regex::new(r#""stagingPath"\s*:\s*("(?:[^"\\]|\\.)*")"#).ok()?.captures(&head)?.get(1)?.as_str().to_owned();
    serde_json::from_str::<String>(&value).ok().map(PathBuf::from)
}

fn find_staging(game_data: &Path, pair: PairId) -> Option<PathBuf> {
    let game = game_id(pair);
    let user = std::env::var_os("APPDATA").map(|root| Path::new(&root).join("Vortex").join(game).join("mods"));
    let shared = std::env::var_os("ProgramData").map(|root| Path::new(&root).join("vortex").join(game).join("mods"));
    let same_drive = game_data.ancestors().last().map(|root| root.join("Vortex Mods").join(game));
    [recorded_staging(game_data), user, same_drive, shared].into_iter().flatten().find(|folder| is_staging(folder, game))
}

/// The placeholder's folder, else one that already holds the converted plugin.
fn own_folder(staging: &Path, request: &RunRequest) -> Option<PathBuf> {
    let mut folders = source_vfs::read_dir(staging).ok()?;
    folders.retain(|folder| source_vfs::is_dir(folder) && folder.extension().is_none_or(|end| end != "installing"));
    folders.sort();
    let holding = |file: &str| folders.iter().find(|folder| source_vfs::is_file(folder.join(file))).cloned();
    holding(&marker(request.pair).ok()?).or_else(|| holding(get_pair(request.pair).output_plugin_name()))
}

pub fn state(settings: &ToolkitSettings, request: &RunRequest) -> VortexState {
    let picked = request.install.path.as_deref().and_then(|path| locate(path, request.pair));
    let (staging, picked_folder) = match picked {
        Some((staging, folder)) => (Some(staging), folder.filter(|folder| source_vfs::is_dir(folder))),
        None => (find_staging(&target_data_dir(settings, request.pair), request.pair), None),
    };
    let mod_folder = picked_folder.or_else(|| own_folder(staging.as_deref()?, request));
    VortexState { staging, mod_folder, mod_name: mod_name(request.pair) }
}

/// Why a run cannot install into the chosen Vortex folder.
pub fn folder_error(request: &RunRequest) -> Option<String> {
    let folder = request.install.path.as_deref().and_then(|path| locate(path, request.pair)).and_then(|(_, folder)| folder);
    (request.install.location == InstallLocation::Vortex && folder.is_none())
        .then(|| "Press Add to Vortex first: Vortex only puts mods it knows into the game.".to_owned())
}

pub fn write_placeholder(app: &AppPaths, request: &RunRequest) -> Result<PathBuf, DriverError> {
    let other = |error: String| DriverError::Other(error);
    let folder = app.app_root().join("vortex");
    std::fs::create_dir_all(&folder).map_err(|error| other(format!("{}: {error}", folder.display())))?;
    let name = mod_name(request.pair);
    let mut note = tempfile::NamedTempFile::new().map_err(|error| other(error.to_string()))?;
    let text = "BACUP converts into this mod's folder. Do not reinstall this mod in Vortex: that empties the folder.\r\n";
    std::io::Write::write_all(&mut note, text.as_bytes()).map_err(|error| other(error.to_string()))?;
    let zip = folder.join(format!("{name}.zip"));
    mk_build::native_release::write_zip(&zip, &[(note.path().to_path_buf(), marker(request.pair)?)], &mut |_| {}).map_err(other)?;
    Ok(zip)
}

/// Vortex's exe, and whether it is running.
fn vortex_exe() -> Option<(PathBuf, bool)> {
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let running = system.processes_by_exact_name("Vortex.exe".as_ref()).find_map(|process| process.exe().map(Path::to_path_buf));
    if let Some(exe) = running {
        return Some((exe, true));
    }
    let programs = PathBuf::from(std::env::var_os("ProgramFiles")?);
    ["Vortex", "Black Tree Gaming Ltd/Vortex"]
        .into_iter()
        .map(|folder| programs.join(folder).join("Vortex.exe"))
        .find(|exe| source_vfs::is_file(exe))
        .map(|exe| (exe, false))
}

/// Has Vortex install the placeholder mod. Without a Vortex to start, opens the folder with its zip and returns false.
pub fn add(app: &AppPaths, request: &RunRequest) -> Result<bool, DriverError> {
    let zip = write_placeholder(app, request)?;
    let started = vortex_exe().is_some_and(|(exe, running)| {
        let mut command = Command::new(exe);
        // An open Vortex installs into the game it shows and ignores --game.
        if !running {
            command.args(["--game", game_id(request.pair)]);
        }
        command.arg("--install-archive").arg(&zip).spawn().is_ok()
    });
    if !started {
        Command::new("explorer").arg(zip.parent().unwrap_or(&zip)).spawn().map_err(|error| DriverError::Other(error.to_string()))?;
    }
    Ok(started)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Deployment {
    #[serde(default)]
    deployment_method: Option<String>,
    #[serde(default)]
    files: Vec<DeployedFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeployedFile {
    #[serde(default)]
    rel_path: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    target: Option<String>,
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Removes the game's copy of every file this run took out of the mod folder. Left there, Vortex's next deploy offers to
/// copy the old file back into the mod, and that is its default choice.
// shortcut: hard links only (Vortex's default). With its "move" method the staging folder holds stand-ins, so a file that
// looks gone is not.
pub fn drop_orphans(game_data: &Path, mod_folder: &Path) -> std::io::Result<usize> {
    let (Some(staging), Some(name)) = (mod_folder.parent(), mod_folder.file_name()) else { return Ok(0) };
    if !source_vfs::is_dir(mod_folder) || !recorded_staging(game_data).is_some_and(|recorded| same_folder(&recorded, staging)) {
        return Ok(0);
    }
    let text = crate::util::named_fs::source::read_to_string(game_data.join(DEPLOYMENT_RECORD))?;
    let record: Deployment = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    if record.deployment_method.as_deref() != Some(HARD_LINKS) {
        return Ok(0);
    }
    let name = name.to_string_lossy();
    let mut removed = 0;
    for file in record.files.iter().filter(|file| file.source.eq_ignore_ascii_case(&name) && !file.rel_path.is_empty()) {
        let relative = Path::new(file.target.as_deref().unwrap_or_default()).join(&file.rel_path);
        if !relative.components().all(|part| matches!(part, Component::Normal(_))) {
            continue;
        }
        let deployed = game_data.join(&relative);
        if !source_vfs::exists(mod_folder.join(&file.rel_path)) && source_vfs::is_file(&deployed) {
            crate::util::named_fs::remove_file(&deployed)?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn enabled_plugins(plugins_txt: &Path) -> BTreeSet<String> {
    let text = source_vfs::read_to_string(plugins_txt).unwrap_or_default();
    text.lines().filter_map(|line| line.trim().strip_prefix('*')).map(str::to_lowercase).collect()
}

/// Vortex links or copies files with their time, so an equal size and time is the same file.
fn in_game(staged: &Path, deployed: &Path) -> bool {
    let stamp = |path: &Path| std::fs::metadata(path).ok().and_then(|meta| Some((meta.len(), meta.modified().ok()?)));
    stamp(staged).is_some() && stamp(staged) == stamp(deployed)
}

pub fn check(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<Vec<VortexCheck>, DriverError> {
    if let Some(error) = folder_error(request) {
        return Err(DriverError::Other(error));
    }
    let paths = regen_paths(app, settings, request)?;
    let game = if request.pair == PairId::Fo4Starfield { "Starfield" } else { "Fallout4" };
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    let mod_folder = paths.deploy_data_dir.unwrap_or_default();
    Ok(check_in(request, &paths.target_data_dir, &mod_folder, &enabled_plugins(&local.join(game).join("plugins.txt"))))
}

fn check_in(request: &RunRequest, game_data: &Path, mod_folder: &Path, enabled: &BTreeSet<String>) -> Vec<VortexCheck> {
    let mut lines = Vec::new();
    let mut line = |ok: bool, text: String| lines.push(VortexCheck { ok, text });
    let name = mod_folder.file_name().unwrap_or_default().to_string_lossy();
    if let (Some(recorded), Some(staging)) = (recorded_staging(game_data), mod_folder.parent())
        && !same_folder(&recorded, staging)
    {
        line(false, format!("Vortex fills this game from {}, but the converted mod is in {}.", recorded.display(), staging.display()));
    }

    let outputs: Vec<String> = request.pairs().into_iter().map(|pair| get_pair(pair).output_plugin_name().to_owned()).collect();
    for plugin in outputs.iter().filter(|plugin| !source_vfs::is_file(mod_folder.join(plugin))) {
        line(false, format!("{plugin} is not converted yet: press Convert."));
    }
    let mut files = source_vfs::read_dir(mod_folder).unwrap_or_default();
    files.retain(|file| {
        file.extension().is_some_and(|end| end.eq_ignore_ascii_case("ba2") || PLUGIN_EXTENSIONS.iter().any(|plugin| end.eq_ignore_ascii_case(plugin)))
    });
    let waiting = files.iter().filter(|file| !in_game(file, &game_data.join(file.file_name().unwrap_or_default()))).count();
    if waiting > 0 {
        line(false, format!("{waiting} of {} converted files are not in the game yet. In Vortex, enable \"{name}\" under Mods and press Deploy Mods.", files.len()));
    } else if !files.is_empty() {
        line(true, format!("The converted mod is in the game ({} files).", files.len()));
    }

    let mut plugins = outputs;
    let needed = nexus_companions::needed_files(request);
    let mut present = 0;
    for needed in &needed {
        plugins.extend(PLUGIN_EXTENSIONS.map(|end| format!("{}.{end}", needed.name)));
        if source_vfs::is_file(game_data.join(&needed.marker)) {
            present += 1;
        } else if nexus_companions::holds(mod_folder.parent(), &needed.marker) {
            line(false, format!("{} is in Vortex but not in the game. Enable it under Mods and press Deploy Mods.", needed.label));
        } else if needed.released {
            line(false, format!("{} is not installed. Download it from Nexus and install it in Vortex.", needed.label));
        }
    }
    if present > 0 {
        line(true, format!("{present} of the needed mods are in the game."));
    }
    plugins.retain(|plugin| source_vfs::is_file(game_data.join(plugin)));
    let on = plugins.len();
    plugins.retain(|plugin| !enabled.contains(&plugin.to_lowercase()));
    if !plugins.is_empty() {
        line(false, format!("Turned off: {}. Turn them on in Vortex under Plugins.", plugins.join(", ")));
    } else if on > 0 {
        line(true, format!("All {on} plugins are turned on."));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::InstallTarget;

    struct World {
        _dir: tempfile::TempDir,
        data: PathBuf,
        staging: PathBuf,
    }

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let (data, staging) = (dir.path().join("Fallout 4/Data"), dir.path().join("Vortex Mods/fallout4"));
        std::fs::create_dir_all(&data).unwrap();
        put(&staging.join(STAGING_TAG), r#"{"instance":"a","game":"fallout4"}"#);
        World { data, staging, _dir: dir }
    }

    fn request(path: Option<&Path>) -> RunRequest {
        let install = InstallTarget { location: InstallLocation::Vortex, path: path.map(Path::to_path_buf), ..Default::default() };
        RunRequest { install, ..Default::default() }
    }

    fn record(world: &World, method: &str, files: &[(&str, &str)]) {
        let files: Vec<Value> = files.iter().map(|(source, rel)| serde_json::json!({"relPath": rel, "source": source, "target": "", "time": 1})).collect();
        let record = serde_json::json!({"instance": "a", "version": 1, "deploymentMethod": method, "gameId": "fallout4", "stagingPath": world.staging, "targetPath": world.data, "files": files});
        put(&world.data.join(DEPLOYMENT_RECORD), &serde_json::to_string_pretty(&record).unwrap());
    }

    #[test]
    fn only_a_mod_folder_inside_the_games_staging_folder_can_be_converted_into() {
        let world = world();
        let folder = world.staging.join("BACUP - Tales From Appalachia");
        std::fs::create_dir_all(folder.join("F4SE")).unwrap();
        assert_eq!(locate(&folder.join("F4SE"), PairId::Fo76Fo4), Some((world.staging.clone(), Some(folder.clone()))));
        assert_eq!(folder_error(&request(Some(&folder))), None);
        assert!(folder_error(&request(Some(&world.staging))).is_some(), "the staging folder itself");
        assert!(folder_error(&request(Some(&world.data))).is_some(), "a folder Vortex does not manage");
        assert!(folder_error(&request(None)).is_some());
        put(&world.staging.join(STAGING_TAG), r#"{"instance":"a","game":"skyrimse"}"#);
        assert!(folder_error(&request(Some(&folder))).is_some(), "another game's staging folder");
    }

    #[test]
    fn the_staging_folder_comes_from_the_deployment_record_and_the_mod_from_its_marker() {
        let world = world();
        record(&world, HARD_LINKS, &[]);
        assert_eq!(recorded_staging(&world.data), Some(world.staging.clone()));
        let old = world.staging.join("AAA old install");
        put(&old.join("SeventySix.esm"), "x");
        assert_eq!(own_folder(&world.staging, &request(None)), Some(old));
        let placeholder = world.staging.join("BACUP - Tales From Appalachia");
        put(&placeholder.join(marker(PairId::Fo76Fo4).unwrap()), "x");
        put(&world.staging.join("A.installing").join(marker(PairId::Fo76Fo4).unwrap()), "x");
        assert_eq!(own_folder(&world.staging, &request(None)), Some(placeholder));
    }

    #[test]
    fn the_placeholder_zip_holds_only_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let zip = write_placeholder(&AppPaths::new(dir.path()), &RunRequest { pair: PairId::OblivionRemasteredFo4, ..Default::default() }).unwrap();
        assert_eq!(zip.file_name().unwrap(), "BACUP - Imperial City.zip");
        let bytes = std::fs::read(&zip).unwrap();
        let name = b"F4SE/Plugins/BACUP/imperialcity.txt";
        assert!(bytes.windows(name.len()).any(|window| window == name));
    }

    #[test]
    fn a_file_the_run_removed_leaves_the_game_too_and_nothing_else_does() {
        let world = world();
        let folder = world.staging.join("Tales");
        put(&folder.join("SeventySix.esm"), "new");
        for file in ["SeventySix.esm", "SeventySix - Old.ba2", "Other.esp"] {
            put(&world.data.join(file), "x");
        }
        put(&world.data.join("../outside.txt"), "x");
        let files = [("tales", "SeventySix.esm"), ("Tales", "SeventySix - Old.ba2"), ("Other", "Other.esp"), ("Tales", "../outside.txt")];
        record(&world, "move_activator", &files);
        assert_eq!(drop_orphans(&world.data, &folder).unwrap(), 0, "the staging folder holds stand-ins");
        record(&world, HARD_LINKS, &files);
        assert_eq!(drop_orphans(&world.data, &folder).unwrap(), 1);
        assert!(!world.data.join("SeventySix - Old.ba2").exists());
        for kept in ["SeventySix.esm", "Other.esp", "../outside.txt"] {
            assert!(world.data.join(kept).exists(), "{kept}");
        }
        assert_eq!(drop_orphans(&world.data, &world.staging.join("Gone")).unwrap(), 0);
    }

    #[test]
    fn the_check_names_what_is_not_deployed_not_installed_and_turned_off() {
        let world = world();
        let folder = world.staging.join("Tales");
        put(&folder.join("SeventySix.esm"), "x");
        put(&folder.join("SeventySix - Main.ba2"), "x");
        put(&world.staging.join("Fusion Papyrus-112132/F4SE/Plugins/FusionPapyrus.dll"), "x");
        put(&world.data.join("XDI.esm"), "x");
        let report = |enabled: &[&str]| {
            let enabled = enabled.iter().map(|name| name.to_lowercase()).collect();
            check_in(&request(Some(&folder)), &world.data, &folder, &enabled)
        };
        let problem = |lines: &[VortexCheck], text: &str| lines.iter().any(|line| !line.ok && line.text.contains(text));

        let lines = report(&[]);
        assert!(problem(&lines, "2 of 2 converted files are not in the game yet"), "{lines:?}");
        assert!(problem(&lines, "Fusion Papyrus is in Vortex but not in the game"), "{lines:?}");
        assert!(problem(&lines, "Fusion Framework is not installed"), "{lines:?}");
        assert!(problem(&lines, "Turned off: XDI.esm"), "{lines:?}");

        for file in ["SeventySix.esm", "SeventySix - Main.ba2"] {
            std::fs::hard_link(folder.join(file), world.data.join(file)).unwrap();
        }
        let lines = report(&["XDI.esm"]);
        assert!(lines.iter().any(|line| line.ok && line.text.contains("in the game (2 files)")), "{lines:?}");
        assert!(problem(&lines, "Turned off: SeventySix.esm."), "{lines:?}");
        assert!(report(&["xdi.esm", "SeventySix.esm"]).iter().any(|line| line.ok && line.text.contains("All 2 plugins")));
    }
}
