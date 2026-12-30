//! Each service has an `_in` form taking the app paths and settings, so a caller controls where they come from.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use mk_build::archive_plan::discover_mod_archives;
use mk_build::ini::{self, ARCHIVE_SECTION, IniFlavor};
use mk_core::fo4_version::detect_fo4_version;
use mk_core::game_profiles::get_profile;
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;

use super::{open_context, project_settings};
use crate::api::{DriverError, InstallLocation, InstallTarget, PairId, RunMode, RunRequest};
use crate::catalogs::companions::runtime_companion_mods;
use crate::model::source_pairs::{DEFAULT_PAIR_ID, SourcePair, get_pair};
use crate::real_driver::preflight::{required_games, store_install_status};
use crate::real_driver::request_map::{archive_readable, install_target, path_error, regen_paths};
use crate::regen::chain::step_request;
use crate::regen::legacy_pair::check_pair_dependency;
use crate::regen::upgrade::previous_output_esm;
use crate::services::{ArchiveEntry, AuditReport, DeployState, InstallGame, InstallInformation, InstalledVersion};
use crate::system::install_debug::{ArchiveAuditReport, ArchiveAuditRow, ArchiveKind, ArchiveRegistry, audit_archive_ini, repair_archive_ini};
use crate::util::version_stamp::read_plugin_snam_header;

/// alpha1 shipped without a SNAM stamp, so an existing but unstamped plugin reads as alpha1.
const UNSTAMPED_VERSION: &str = "alpha1";
const COMPANION_HINT: &str = "Use Deploy companion mods to update the installed conversion's bundled mods.";

fn game_path(settings: &ToolkitSettings, game: &str, key: &str) -> String {
    settings.get_game_paths(game).get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
}

fn stores_ok(settings: &ToolkitSettings, pair: PairId) -> bool {
    required_games(pair).into_iter().all(|game| store_install_status(settings, game).ok)
}

// A game without an extraction is read from its archives (`resolve_source_archives`). London has no game profile,
// so no archive format here, but its own stages read its install's archives (as `run_preflight` assumes).
fn sources_readable(settings: &ToolkitSettings, pair: &SourcePair) -> bool {
    pair.pair_id == PairId::FolonFo4
        || pair
            .source_install_games()
            .into_iter()
            .all(|game| archive_readable(game) || !game_path(settings, game, "extracted_dir").is_empty())
}

fn convert_blocker(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Option<String> {
    let pair = get_pair(request.pair);
    required_games(request.pair)
        .into_iter()
        .map(|game| store_install_status(settings, game))
        .find(|status| !status.ok)
        .map(|status| status.message)
        .or_else(|| Some(path_error(app, settings, request)).filter(|error| !error.is_empty()))
        .or_else(|| (!sources_readable(settings, pair)).then(|| format!("{} must be extracted first.", pair.source_install_game)))
}

fn install_folder_missing(request: &RunRequest) -> bool {
    matches!(request.install.location, InstallLocation::Mo2 | InstallLocation::Vortex)
        && request.install.path.as_deref().is_none_or(|path| path.to_string_lossy().trim().is_empty())
}

pub fn detect_installed_version(pair: PairId, target: &InstallTarget) -> Result<InstalledVersion, DriverError> {
    let (app, settings) = open_context();
    detect_installed_version_in(&app, &settings, pair, target)
}

pub fn detect_installed_version_in(
    app: &AppPaths,
    settings: &ToolkitSettings,
    pair: PairId,
    target: &InstallTarget,
) -> Result<InstalledVersion, DriverError> {
    let request = RunRequest { pair, install: target.clone(), ..RunRequest::default() };
    let paths = regen_paths(app, settings, &request)?;
    let esm = previous_output_esm(&paths, get_pair(pair).output_plugin_name());
    let plugin = source_vfs::is_file(&esm).then(|| read_plugin_snam_header(&esm).unwrap_or_else(|| UNSTAMPED_VERSION.into()));
    let fo4_root = game_path(settings, "fo4", "root_dir");
    Ok(InstalledVersion {
        plugin,
        game_exe: detect_fo4_version(&fo4_root),
        checked_root: (!fo4_root.is_empty()).then(|| PathBuf::from(fo4_root)),
    })
}

fn undeploy_targets(pair: &SourcePair) -> Vec<String> {
    let plugin = pair.output_plugin_name().to_owned();
    if pair.pair_id == DEFAULT_PAIR_ID {
        return [plugin.as_str(), "Tales From Appalachia", "Fusion Map", "FusionHUD", "DevTools", "Fusion Shaders"].map(str::to_owned).to_vec();
    }
    vec![plugin]
}

pub fn deploy_state(request: &RunRequest) -> Result<DeployState, DriverError> {
    let (app, settings) = open_context();
    deploy_state_in(&app, &settings, request)
}

pub fn deploy_state_in(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<DeployState, DriverError> {
    let pair = get_pair(request.pair);
    let error = path_error(app, settings, request);
    let paths = regen_paths(app, settings, request).ok();
    let plugin = pair.output_plugin_name();
    let esm_exists = paths.as_ref().is_some_and(|paths| source_vfs::is_file(&paths.output_root.join(plugin)));
    let previous_esm_exists = paths.as_ref().is_some_and(|paths| source_vfs::is_file(&previous_output_esm(paths, plugin)));
    let root = |game: &str| !game_path(settings, game, "root_dir").is_empty();
    let stores = stores_ok(settings, request.pair);
    let clear = error.is_empty();

    let convert_blocker = request.pairs().into_iter().find_map(|pair| convert_blocker(app, settings, &step_request(request, pair)));
    let can_deploy_existing = clear && root("fo4") && stores && esm_exists;
    let undeploy = RunRequest { mode: RunMode::Undeploy, ..request.clone() };
    let can_undeploy = root("fo4") && path_error(app, settings, &undeploy).is_empty();
    let can_deploy_companions = request.install.location != InstallLocation::None
        && clear
        && (!runtime_companion_mods(pair.source_game, pair.target_game).is_empty()
            || request.install_devtools || request.install_f4fs || request.native_assets)
        && root(pair.target_game)
        && stores
        && previous_esm_exists;

    let hint = if !clear {
        error.clone()
    } else if esm_exists {
        String::new()
    } else if can_deploy_companions {
        COMPANION_HINT.to_owned()
    } else {
        format!("Deploy existing mod is available after {plugin} exists.")
    };
    Ok(DeployState {
        fusion_shaders_available: crate::real_driver::nexus_companions::shaders_available(app.app_root(), settings, request),
        esm_exists,
        can_convert: convert_blocker.is_none(),
        convert_blocker,
        can_deploy_existing,
        can_deploy_companions,
        can_undeploy,
        can_add_fallout3: request.chain.contains(&PairId::Fo3Fo4) && can_add_fallout3(app, settings, request),
        undeploy_targets: undeploy_targets(pair),
        path_error: (!clear).then_some(error),
        hint,
    })
}

/// Fallout 3 builds on the FNV.esm in BACUP's work folder, which has to be the one the player has installed.
fn can_add_fallout3(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> bool {
    let paths = |pair| regen_paths(app, settings, &step_request(request, pair));
    let (Ok(fnv), Ok(fo3)) = (paths(PairId::FnvFo4), paths(PairId::Fo3Fo4)) else { return false };
    let plugin = |pair| get_pair(pair).output_plugin_name();
    if source_vfs::is_file(&previous_output_esm(&fo3, plugin(PairId::Fo3Fo4))) {
        return false;
    }
    let size = |esm: &Path| std::fs::metadata(esm).ok().map(|meta| meta.len());
    let built = size(&fnv.output_root.join(plugin(PairId::FnvFo4)));
    built.is_some()
        && built == size(&previous_output_esm(&fnv, plugin(PairId::FnvFo4)))
        && (!request.deploy || source_vfs::is_file(&fnv.deploy_data_dir.as_ref().unwrap_or(&fnv.target_data_dir).join(plugin(PairId::FnvFo4))))
        && check_pair_dependency(get_pair(PairId::Fo3Fo4), &fo3.output_root).is_ok()
}

pub fn install_information(pair: PairId) -> Result<InstallInformation, DriverError> {
    let (app, settings) = open_context();
    install_information_in(&app, &settings, pair)
}

pub fn install_information_in(app: &AppPaths, settings: &ToolkitSettings, pair: PairId) -> Result<InstallInformation, DriverError> {
    let saved = project_settings(settings, pair)?;
    let text = |key: &str| saved.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let location = match text("install_location").trim().to_lowercase().as_str() {
        "game" => InstallLocation::Game,
        "vortex" => InstallLocation::Vortex,
        "none" => InstallLocation::None,
        _ => InstallLocation::Mo2,
    };
    let install_path = text("install_path");
    let request = RunRequest {
        pair,
        install: InstallTarget {
            location,
            path: (!install_path.is_empty()).then(|| PathBuf::from(&install_path)),
            mo2_use_profile_ini: saved.get("mo2_use_profile_ini").and_then(serde_json::Value::as_bool).unwrap_or(true),
            add_archives_to_ini: true,
        },
        ..RunRequest::default()
    };
    let paths = regen_paths(app, settings, &request)?;
    let target = install_target(&request);
    let standard = !matches!(text("deploy_format").trim().to_lowercase().as_str(), "expanded" | "loose");
    let spec = get_pair(pair);
    let configured = |game: &str, key: &str| Some(game_path(settings, game, key)).filter(|value| !value.is_empty()).map(PathBuf::from);

    Ok(InstallInformation {
        games: required_games(pair)
            .into_iter()
            .map(|game| InstallGame {
                display_name: get_profile(game).map_or_else(|| game.to_owned(), |profile| profile.display_name.to_owned()),
                status: store_install_status(settings, game),
            })
            .collect(),
        extracted_dir: configured(spec.source_install_game, "extracted_dir"),
        target_root: configured(spec.target_game, "root_dir"),
        deploy_folder: (!install_folder_missing(&request)).then(|| paths.deploy_data_dir.unwrap_or(paths.target_data_dir)),
        ini_path: target.runtime_ini_path,
        warning: target.warning.filter(|warning| !standard || !warning.to_lowercase().contains("ini")),
    })
}

/// `mk_build`'s INI and archive code behind the audit's registry seam.
#[derive(Default)]
struct MkRegistry {
    reconcile_error: RefCell<Option<String>>,
}

impl ArchiveRegistry for MkRegistry {
    fn discover_mod_archives(&self, deploy_dir: &Path, mod_name: &str) -> Vec<PathBuf> {
        discover_mod_archives(deploy_dir, mod_name, &[".ba2", ".bsa"]).unwrap_or_default()
    }

    fn archive_ini_values_by_key(&self, ini_path: &Path, keys: &[&str]) -> Vec<(String, Vec<String>)> {
        let Ok(lines) = ini::read_lines(ini_path) else { return Vec::new() };
        let Some((start, end)) = ini::section_bounds(&lines, ARCHIVE_SECTION) else { return Vec::new() };
        keys.iter()
            .filter_map(|key| {
                let (_, _, values) = ini::find_key_line(&lines, start, end, key)?;
                (!values.is_empty()).then(|| ((*key).to_owned(), ini::unique_archive_names(&values)))
            })
            .collect()
    }

    fn ini_archive_names_for_plugins(&self, plugin_names: &[String], ini_path: &Path) -> Vec<String> {
        ini::archive_names_for_plugins(plugin_names, ini_path, IniFlavor::Regen).unwrap_or_default()
    }

    fn reconcile_runtime_archive_ini_entries(
        &self,
        archive_names: &[String],
        plugin_names: &[String],
        ini_path: &Path,
        base_ini_path: &Path,
    ) {
        if let Err(error) = ini::reconcile(archive_names, plugin_names, ini_path, base_ini_path) {
            *self.reconcile_error.borrow_mut() = Some(error.to_string());
        }
    }
}

/// The install audit, before it is flattened for the UI.
pub fn audit_report(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<ArchiveAuditReport, DriverError> {
    let paths = regen_paths(app, settings, request)?;
    let target = install_target(request);
    let deploy_dir = if request.install.location == InstallLocation::None {
        paths.output_root.clone()
    } else {
        target.deploy_data_dir.clone().unwrap_or_else(|| paths.target_data_dir.clone())
    };
    Ok(audit_archive_ini(
        &MkRegistry::default(),
        &deploy_dir,
        target.runtime_ini_path.as_deref(),
        &paths.mod_name,
        get_pair(request.pair).output_plugin_name(),
    ))
}

pub fn install_audit(request: &RunRequest) -> Result<AuditReport, DriverError> {
    let (app, settings) = open_context();
    install_audit_in(&app, &settings, request)
}

/// A row is OK when deployed and not unregistered. The plugin row is reported separately: the repair is offered
/// only for unregistered archives or stale entries, never for the plugin.
pub fn install_audit_in(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<AuditReport, DriverError> {
    Ok(match audit_report(app, settings, request) {
        Ok(report) => {
            let entry = |row: ArchiveAuditRow| ArchiveEntry {
                present: row.deployed && row.registered != Some(false),
                name: row.name,
            };
            let (plugin, archives): (Vec<_>, Vec<_>) = report.rows.into_iter().partition(|row| row.kind == ArchiveKind::Esm);
            AuditReport {
                error: None,
                plugin: plugin.into_iter().next().map(entry),
                note: report.note,
                archives: archives.into_iter().map(entry).collect(),
                stale: report.stale_registration,
            }
        }
        Err(error) => AuditReport { error: Some(error.to_string()), ..AuditReport::default() },
    })
}

pub fn install_repair(request: &RunRequest) -> Result<Vec<String>, DriverError> {
    let (app, settings) = open_context();
    install_repair_in(&app, &settings, request)
}

pub fn install_repair_in(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<Vec<String>, DriverError> {
    let error = path_error(app, settings, request);
    if !error.is_empty() {
        return Err(DriverError::Other(error));
    }
    let report = audit_report(app, settings, request)?;
    let Some(ini_path) = report.ini_path.as_deref() else {
        return Err(DriverError::Other("No INI target for this install location.".into()));
    };
    let paths = regen_paths(app, settings, request)?;
    let deployed: Vec<String> =
        report.rows.iter().filter(|row| row.kind == ArchiveKind::Ba2 && row.deployed).map(|row| row.name.clone()).collect();
    let registry = MkRegistry::default();
    let added = repair_archive_ini(
        &registry,
        ini_path,
        &paths.target_game_ini_path,
        &deployed,
        get_pair(request.pair).output_plugin_name(),
    );
    match registry.reconcile_error.take() {
        Some(error) => Err(DriverError::Other(error)),
        None => Ok(added),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn london_converts_without_an_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let settings = ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
        assert!(sources_readable(&settings, get_pair(PairId::FolonFo4)));
        assert!(sources_readable(&settings, get_pair(PairId::Fo76Fo4)), "a BA2 game reads its archives");
    }

    #[test]
    fn legends_convert_needs_fallout_3_as_well() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
        for (game, exe, archive) in [("fo4", "Fallout4.exe", "a.ba2"), ("fnv", "FalloutNV.exe", "a.bsa"), ("fo3", "Fallout3.exe", "a.bsa")] {
            let root = dir.path().join(game);
            std::fs::create_dir_all(root.join("Data")).unwrap();
            std::fs::write(root.join(exe), b"MZ").unwrap();
            std::fs::write(root.join("Data").join(archive), b"x").unwrap();
            std::fs::write(root.join("goggame-1.info"), format!(r#"{{"gameId":"1","playTasks":[{{"path":"{exe}"}}]}}"#)).unwrap();
            if game != "fo3" {
                settings.set_game_root_dir(game, &root.to_string_lossy()).unwrap();
            }
        }
        let app = AppPaths::new(dir.path().join("app"));
        let request = RunRequest {
            pair: PairId::FnvFo4,
            chain: vec![PairId::Fo3Fo4],
            install: InstallTarget { location: InstallLocation::Mo2, path: Some(dir.path().join("mod")), ..InstallTarget::default() },
            ..RunRequest::default()
        };
        let state = |settings: &ToolkitSettings| deploy_state_in(&app, settings, &request).unwrap();
        let missing = state(&settings);
        assert!(!missing.can_convert);
        assert!(missing.convert_blocker.unwrap().starts_with("Fallout 3 "));
        let new_vegas_only = RunRequest { chain: Vec::new(), ..request.clone() };
        assert_eq!(deploy_state_in(&app, &settings, &new_vegas_only).unwrap().convert_blocker, None);
        settings.set_game_root_dir("fo3", &dir.path().join("fo3").to_string_lossy()).unwrap();
        assert_eq!(state(&settings).convert_blocker, None);
    }

    #[test]
    fn fallout_3_is_added_alone_only_beside_a_current_installed_new_vegas() {
        use crate::regen::legacy_pair::{legacy_fallout_pair_rules, source_id_map_path};
        let dir = tempfile::tempdir().unwrap();
        let settings = ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
        let app = AppPaths::new(dir.path().join("app"));
        let install = dir.path().join("mod");
        let request = RunRequest {
            pair: PairId::FnvFo4,
            chain: vec![PairId::Fo3Fo4],
            deploy: true,
            install: InstallTarget { location: InstallLocation::Mo2, path: Some(install.clone()), ..InstallTarget::default() },
            ..RunRequest::default()
        };
        let ready = || can_add_fallout3(&app, &settings, &request);
        assert!(!ready());
        let fnv = regen_paths(&app, &settings, &step_request(&request, PairId::FnvFo4)).unwrap().output_root;
        let map = source_id_map_path(&fnv);
        std::fs::create_dir_all(map.parent().unwrap()).unwrap();
        std::fs::write(&map, serde_json::json!({ "pair_rules": legacy_fallout_pair_rules() }).to_string()).unwrap();
        std::fs::write(fnv.join("FNV.esm"), b"built").unwrap();
        assert!(!ready(), "not installed");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("FNV.esm"), b"another build").unwrap();
        assert!(!ready(), "another build is installed");
        std::fs::write(install.join("FNV.esm"), b"built").unwrap();
        assert!(ready());
        std::fs::write(install.join("FO3.esm"), b"x").unwrap();
        assert!(!ready(), "both are there: Convert does both");
    }
}