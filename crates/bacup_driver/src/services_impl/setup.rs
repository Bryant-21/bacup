use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use mk_core::path_detector;
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use mk_core::store_install::validate_store_install_for_game;
use serde_json::{Map, Value, json};

use crate::api::{DiskUsage, DriverError, StoreInstallStatus};
use crate::services::SetupPrep;

const WORKSPACE_ID: &str = "appalachia";
const APP_OWNED_GAMES_KEY: &str = "app_owned_extracted_games";
const APP_OWNED_PATHS_KEY: &str = "app_owned_extracted_paths";

struct Profile {
    id: &'static str,
    games: &'static [&'static str],
    source_games: &'static [&'static str],
    /// Every mod folder the project's runs write (Legends of the Wasteland writes FNV and FO3).
    generated_mod_names: &'static [&'static str],
}

const PROFILES: [Profile; 5] = [
    Profile { id: "appalachia", games: &["fo4", "fo76"], source_games: &["fo76"], generated_mod_names: &["SeventySix"] },
    Profile { id: "wasteland", games: &["fo4", "fnv", "fo3"], source_games: &["fnv", "fo3"], generated_mod_names: &["FNV", "FO3"] },
    Profile { id: "north", games: &["fo4", "skyrimse"], source_games: &["skyrimse"], generated_mod_names: &["Skyrim"] },
    Profile { id: "stars", games: &["fo4", "starfield"], source_games: &["starfield"], generated_mod_names: &["Starfield"] },
    Profile { id: "imperialcity", games: &["fo4", "oblivionremastered"], source_games: &["oblivionremastered"], generated_mod_names: &["OblivionRemastered"] },
];

fn profile(project: &str) -> Result<&'static Profile, DriverError> {
    PROFILES
        .iter()
        .find(|p| p.id == project)
        .ok_or_else(|| DriverError::Other(format!("Unknown B.A.C.U.P. project: {project}")))
}

fn project_key(base: &str, project: &str) -> String {
    if project == "appalachia" { base.to_owned() } else { format!("{project}_{base}") }
}

fn game_path(settings: &ToolkitSettings, game: &str, key: &str) -> String {
    settings.get_game_paths(game).get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn io_error(error: std::io::Error) -> DriverError {
    DriverError::Other(error.to_string())
}

fn is_archive(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("ba2") || x.eq_ignore_ascii_case("bsa"))
}

/// Bytes of the `.ba2`/`.bsa` files directly inside `dir`; `None` when it cannot be listed.
fn archive_bytes(dir: &Path) -> Option<u64> {
    let entries = fs::read_dir(dir).ok()?;
    Some(
        entries
            .flatten()
            .filter(|e| is_archive(&e.path()))
            .filter_map(|e| e.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()))
            .sum(),
    )
}

/// Install `Data` archives times the ~1.4x loose expansion.
fn estimated_extract_gb(game: &str, root: &str) -> Option<f64> {
    let root = Path::new(root);
    let mut total = archive_bytes(&mk_core::game_profiles::data_dir(game, root))?;
    if let Some(content) = mk_core::game_profiles::get_profile(game).and_then(|p| p.unreal_content_subpath) {
        total += fs::read_dir(root.join(content).join("Paks")).ok()?.flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ["pak", "utoc", "ucas"].iter().any(|x| ext.eq_ignore_ascii_case(x))))
            .filter_map(|e| e.metadata().ok().filter(|m| m.is_file()).map(|m| m.len())).sum::<u64>();
    }
    (total > 0).then(|| (total as f64 * 1.4) / (1u64 << 30) as f64)
}

/// File size, or the recursive sum without following symlinks.
fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::metadata(path) else { return 0 };
    if meta.is_file() {
        return meta.len();
    }
    let mut total = 0;
    let mut pending = vec![path.to_path_buf()];
    while let Some(current) = pending.pop() {
        let Ok(entries) = fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                total += entry.metadata().map_or(0, |m| m.len());
            }
        }
    }
    total
}

pub fn prepare_setup(project: &str, settings: &ToolkitSettings) -> Result<SetupPrep, DriverError> {
    let profile = profile(project)?;
    let app_root = AppPaths::discover().app_root().to_path_buf();
    let measure = || Ok(measure_space_usage(&app_root, profile));
    let (prep, error) = prepare_setup_with(project, settings, path_detector::detect_game_path, measure)?;
    if let Some(error) = error {
        log::error!("Setup preparation failed: {error}");
    }
    Ok(prep)
}

fn measure_space_usage(app_root: &Path, profile: &Profile) -> DiskUsage {
    let mod_outputs = || profile.generated_mod_names.iter().map(|name| app_root.join("mods").join(name));
    DiskUsage {
        extracted: profile.source_games.iter().map(|game| dir_size_bytes(&app_root.join("extracted").join(game))).sum(),
        mod_output: mod_outputs().map(|dir| dir_size_bytes(&dir)).sum(),
        mod_ba2: mod_outputs().map(|dir| archive_bytes(&dir).unwrap_or(0)).sum(),
        deployed_ba2: 0,
    }
}

/// The space-prepare worker body with the detector and the usage scan injectable.
/// A failing scan keeps the roots and estimates, reports zero usage and returns the error text.
pub fn prepare_setup_with(
    project: &str,
    settings: &ToolkitSettings,
    detect: impl Fn(&str) -> Option<String>,
    measure: impl FnOnce() -> Result<DiskUsage, String>,
) -> Result<(SetupPrep, Option<String>), DriverError> {
    let profile = profile(project)?;

    let game_roots: Vec<(String, PathBuf)> = profile
        .games
        .iter()
        .map(|&game| {
            let mut root = game_path(settings, game, "root_dir");
            if root.is_empty() {
                root = detect(game).unwrap_or_default();
            }
            (game.to_owned(), PathBuf::from(root))
        })
        .collect();

    let estimated_extract_gb = game_roots
        .iter()
        .filter(|(game, root)| profile.source_games.contains(&game.as_str()) && !root.as_os_str().is_empty())
        .filter_map(|(game, root)| Some((game.clone(), estimated_extract_gb(game, &root.to_string_lossy())?)))
        .collect();

    let (space_usage, error) = match measure() {
        Ok(usage) => (usage, None),
        Err(error) => (DiskUsage::default(), Some(error)),
    };
    Ok((SetupPrep { game_roots, estimated_extract_gb, space_usage }, error))
}

pub fn validate_game_path(game: &str, path: &Path) -> Result<bool, DriverError> {
    if game == "folon" {
        return Ok(crate::real_driver::preflight::london_install_status(&path.to_string_lossy()).ok);
    }
    Ok(path_detector::validate_game_path(game, &path.to_string_lossy()))
}

pub fn validate_store_install(game: &str, path: &Path) -> Result<StoreInstallStatus, DriverError> {
    let result = validate_store_install_for_game(game, &path.to_string_lossy());
    Ok(StoreInstallStatus {
        game: game.to_owned(),
        ok: result.ok,
        store: match result.store.as_str() {
            "steam" => Some("Steam".into()),
            "gog" => Some("GOG".into()),
            _ => None,
        },
        message: result.message,
    })
}

struct Ownership {
    games: BTreeSet<String>,
    paths: Map<String, Value>,
}

fn ownership(settings: &ToolkitSettings, project: &str) -> Ownership {
    let workspace = settings.get_workspace_settings(WORKSPACE_ID);
    let games = workspace
        .get(&project_key(APP_OWNED_GAMES_KEY, project))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let paths = workspace
        .get(&project_key(APP_OWNED_PATHS_KEY, project))
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.clone(), json!(v.as_str().map_or_else(|| v.to_string(), str::to_owned)))).collect())
        .unwrap_or_default();
    Ownership { games, paths }
}

fn persist_ownership(settings: &mut ToolkitSettings, project: &str, owned: &Ownership) -> Result<(), DriverError> {
    settings.set_workspace_settings(
        WORKSPACE_ID,
        Map::from_iter([
            (project_key(APP_OWNED_GAMES_KEY, project), json!(owned.games.iter().collect::<Vec<_>>())),
            (project_key(APP_OWNED_PATHS_KEY, project), Value::Object(owned.paths.clone())),
        ]),
    );
    settings.save().map_err(io_error)
}

/// Existing paths are canonical, missing tails keep their lexical form.
fn resolve(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    match (path.parent().filter(|p| !p.as_os_str().is_empty()), path.file_name()) {
        (Some(parent), Some(name)) => resolve(parent).join(name),
        _ => path.to_path_buf(),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let text = |p: &Path| resolve(p).to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/").to_lowercase();
    text(a) == text(b)
}

fn project_owns_extracted_path(owned: &Ownership, game: &str, path: &Path, default_root: &Path) -> bool {
    if !owned.games.contains(game) {
        return false;
    }
    let expected = owned_target(owned, game, default_root);
    expected.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(game)) && same_path(path, &expected)
}

fn owned_target(owned: &Ownership, game: &str, default_root: &Path) -> PathBuf {
    match owned.paths.get(game).and_then(Value::as_str).filter(|p| !p.is_empty()) {
        Some(recorded) => PathBuf::from(recorded),
        None => default_root.join(game),
    }
}

pub fn default_extracted_dir(game: &str) -> PathBuf {
    AppPaths::discover().app_root().join("extracted").join(game)
}

/// Removes only the extraction folders the project created.
pub fn reset_project_extractions(project: &str, settings: &mut ToolkitSettings) -> Result<(), DriverError> {
    reset_project_extractions_with(project, settings, &mut crate::util::remove_dir::remove_dir_in_background)
}

/// [`reset_project_extractions`] deleting each folder with `remove`.
pub fn reset_project_extractions_with(
    project: &str,
    settings: &mut ToolkitSettings,
    remove: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> Result<(), DriverError> {
    let profile = profile(project)?;
    let default_root = AppPaths::discover().app_root().join("extracted");
    let mut owned = ownership(settings, project);
    for &game in profile.source_games {
        if !owned.games.contains(game) {
            continue;
        }
        let current = game_path(settings, game, "extracted_dir");
        if current.is_empty() || !project_owns_extracted_path(&owned, game, Path::new(&current), &default_root) {
            continue;
        }
        let target = owned_target(&owned, game, &default_root);
        if source_vfs::exists(&target)
            && let Err(error) = remove(&target)
        {
            log::warn!("Could not clear {game} extraction at {}: {error}", target.display());
            continue;
        }
        settings.set_game_extracted_dir(game, "").map_err(io_error)?;
        owned.games.remove(game);
        owned.paths.remove(game);
    }
    persist_ownership(settings, project, &owned)
}

pub fn record_app_owned_extraction(
    project: &str,
    settings: &mut ToolkitSettings,
    game: &str,
    out_dir: &Path,
) -> Result<(), DriverError> {
    if !profile(project)?.source_games.contains(&game) {
        return Ok(());
    }
    let out_dir = out_dir.to_string_lossy().into_owned();
    settings.set_game_extracted_dir(game, &out_dir).map_err(io_error)?;
    let mut owned = ownership(settings, project);
    owned.games.insert(game.to_owned());
    owned.paths.insert(game.to_owned(), json!(out_dir));
    persist_ownership(settings, project, &owned)
}
