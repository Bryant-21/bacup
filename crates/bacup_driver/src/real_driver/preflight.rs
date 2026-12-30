//! Stateless: every call rescans, so a fixed input is seen at once.

use std::path::Path;

use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};
use mk_core::store_install::validate_store_install_for_game;

use crate::api::{DriverError, MissingInput, PairId, PreflightResult, RunRequest, StoreInstallStatus};
use crate::model::source_pairs::get_pair;
use crate::regen::resources::{MISSING_FILES_HINT, RegenResources};
use crate::system::input_preflight::{PreflightProbes, ScanPaths, scan_conversion_inputs};
use crate::unified::record::scripts::{MISSING_LIBRARY_HINT, missing_script_libraries};

use super::request_map::regen_paths;

const SETTINGS_VARIANT: &str = "appalachia";

pub fn preflight(app: &AppPaths, request: &RunRequest) -> Result<PreflightResult, DriverError> {
    if !request.chain.is_empty() {
        // Every pair's inputs, each missing input and store install named once.
        let mut merged = PreflightResult::default();
        for pair in request.pairs() {
            let report = preflight(app, &crate::regen::chain::step_request(request, pair))?;
            for (into, from) in [
                (&mut merged.required_missing, report.required_missing),
                (&mut merged.optional_missing, report.optional_missing),
            ] {
                for missing in from {
                    if !into.contains(&missing) {
                        into.push(missing);
                    }
                }
            }
            for status in report.store_installs {
                if !merged.store_installs.iter().any(|known| known.game == status.game) {
                    merged.store_installs.push(status);
                }
            }
        }
        return Ok(merged);
    }
    let settings = ToolkitSettings::open(SettingsOptions {
        shared_path: Some(app.shared_settings_path()),
        variant_path: Some(app.variant_settings_path(SETTINGS_VARIANT)),
        variant_id: SETTINGS_VARIANT.into(),
        ..Default::default()
    });
    let mut request = request.clone();
    super::request_map::resolve_source_archives(&settings, &mut request);
    let request = &request;
    let paths = regen_paths(app, &settings, request)?;
    // London keeps its own scripts.
    let missing_libraries = if request.pair == PairId::FolonFo4 {
        Vec::new()
    } else {
        let exe = std::env::current_exe().unwrap_or_default();
        let pair = get_pair(request.pair);
        missing_script_libraries(pair.source_game, pair.target_game, &[&exe, &paths.output_root])
    };
    let scan = ScanPaths {
        source_data_dir: paths.source_data_dir,
        source_extracted_dir: paths.source_extracted_dir,
        source_archives: request.source_archives,
        target_data_dir: paths.target_data_dir,
        target_extracted_dir: paths.target_extracted_dir.unwrap_or_default(),
    };
    let probes = AppProbes;
    let mut result = run_preflight(&settings, request.pair, &scan, &probes);
    if let Some(source) = paths.unreal_source {
        result.required_missing.extend(source.missing_inputs().into_iter().map(|(label, path)| MissingInput {
            label: label.into(), checked_path: path.display().to_string(),
            fix_hint: "Check the remaster install and mappings file in setup; the Unreal exporter and its mappings come with the BACUP package.".into(),
        }));
    }
    result.required_missing.extend(missing_own_files(app));
    result.required_missing.extend(missing_libraries.into_iter().map(|file| MissingInput {
        label: "BACUP's own scripts".into(),
        checked_path: app.app_root().join(file).display().to_string(),
        fix_hint: MISSING_LIBRARY_HINT.into(),
    }));
    Ok(result)
}

fn missing_own_files(app: &AppPaths) -> Option<MissingInput> {
    RegenResources::discover(app).is_err().then(|| MissingInput {
        label: "BACUP's own files".into(),
        checked_path: app.resource_dir().join("bacup_driver").display().to_string(),
        fix_hint: format!("{MISSING_FILES_HINT}."),
    })
}

pub fn required_games(pair: PairId) -> Vec<&'static str> {
    let spec = get_pair(pair);
    let mut games = vec![spec.target_game];
    for game in spec.source_install_games() {
        if !games.contains(&game) {
            games.push(game);
        }
    }
    games
}

pub(crate) fn project_label(pair: PairId) -> &'static str {
    match pair {
        PairId::Fo76Fo4 => "Tales From Appalachia",
        PairId::FnvFo4 | PairId::Fo3Fo4 => "Legends of the Wasteland",
        PairId::SkyrimSeFo4 => "Northern Lands",
        PairId::StarfieldFo4 | PairId::Fo4Starfield => "To The Stars",
        PairId::OblivionRemasteredFo4 => "Fallout 4: Imperial City",
        PairId::FolonFo4 => "London Immigration",
    }
}

fn game_label(game: &str) -> String {
    match game {
        "fo4" => "FO4".into(),
        "fo76" => "FO76".into(),
        "fnv" => "FNV".into(),
        "fo3" => "FO3".into(),
        "skyrimse" => "Skyrim SE".into(),
        "starfield" => "Starfield".into(),
        "oblivionremastered" => "Oblivion Remastered".into(),
        "folon" => "Fallout: London".into(),
        other => other.to_uppercase(),
    }
}

fn setting_text(settings: &ToolkitSettings, game: &str, key: &str) -> String {
    settings
        .get_game_paths(game)
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// `scan` is used only for the default pair; the others check that each source game's extracted directory exists.
pub fn run_preflight(
    settings: &ToolkitSettings,
    pair: PairId,
    scan: &ScanPaths,
    probes: &dyn PreflightProbes,
) -> PreflightResult {
    let (mut required_missing, optional_missing) = if pair == PairId::Fo76Fo4 {
        let report = scan_conversion_inputs(scan, &["Appalachia"], probes);
        (report.required_missing, report.optional_missing)
    } else if pair == PairId::FolonFo4 {
        // London's decouple reads only its plugin, which its install check already requires
        (Vec::new(), Vec::new())
    } else {
        let missing = get_pair(pair)
            .source_install_games()
            .into_iter()
            .filter_map(|game| {
                let extracted = setting_text(settings, game, "extracted_dir");
                if scan.source_archives && super::request_map::archive_readable(game) {
                    return None;
                }
                if !extracted.is_empty() && source_vfs::is_dir(&Path::new(&extracted)) {
                    return None;
                }
                let label = game_label(game);
                Some(MissingInput {
                    label: format!("{label} extracted directory"),
                    checked_path: if extracted.is_empty() { "(not configured)".into() } else { extracted },
                    fix_hint: format!("Re-run {} setup and extract {label} assets.", project_label(pair)),
                })
            })
            .collect();
        (missing, Vec::new())
    };
    // The FO76 scan lists the DLCs itself.
    if pair != PairId::Fo76Fo4 && get_pair(pair).target_game == "fo4" {
        required_missing.extend(crate::system::input_preflight::missing_fo4_dlc(&scan.target_data_dir));
    }
    let store_installs = required_games(pair)
        .into_iter()
        .map(|game| store_install_status(settings, game))
        .collect();
    PreflightResult { required_missing, optional_missing, store_installs }
}

pub(crate) fn store_install_status(settings: &ToolkitSettings, game: &str) -> StoreInstallStatus {
    if game == "folon" {
        return london_install_status(&setting_text(settings, game, "root_dir"));
    }
    let result = validate_store_install_for_game(game, &setting_text(settings, game, "root_dir"));
    StoreInstallStatus {
        game: game.to_string(),
        ok: result.ok,
        store: match result.store.as_str() {
            "steam" => Some("Steam".into()),
            "gog" => Some("GOG".into()),
            _ => None,
        },
        message: result.message,
    }
}

/// Fallout: London is a free download on top of Fallout 4, whose store install the pair verifies already; London's
/// own install only has to hold its plugin.
pub(crate) fn london_install_status(root: &str) -> StoreInstallStatus {
    let plugin = get_pair(PairId::FolonFo4).source_plugins[0];
    let path = mk_core::game_profiles::data_dir("folon", Path::new(root)).join(plugin);
    let ok = !root.trim().is_empty() && source_vfs::is_file(&path);
    let message = if ok {
        format!("Fallout: London found ({plugin}).")
    } else if root.trim().is_empty() {
        "Choose the Fallout: London install folder.".into()
    } else {
        format!("{} not found: choose the folder Fallout: London is installed in.", path.display())
    };
    StoreInstallStatus { game: "folon".into(), ok, store: None, message }
}

/// The FO4 script corpus is compiled into the binary; the archives are read directly.
pub struct AppProbes;

impl PreflightProbes for AppProbes {
    fn bundled_fo4_papyrus_corpus_available(&self) -> bool {
        true
    }

    fn fo4_archives_hold_scripts(&self, fo4_data: &Path, anchors: &[String]) -> bool {
        let wanted: Vec<String> = anchors.iter().map(|a| format!("scripts/{}.pex", a.to_lowercase())).collect();
        let mut found = vec![false; wanted.len()];
        let Ok(entries) = std::fs::read_dir(fo4_data) else { return false };
        for path in entries.flatten().map(|e| e.path()) {
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ba2")) {
                continue;
            }
            let Ok(members) = bsarchive_native::archive_api::list_archive_files(&path) else { continue };
            for member in members {
                let member = member.replace('\\', "/").to_lowercase();
                for (hit, want) in found.iter_mut().zip(&wanted) {
                    *hit |= member == *want;
                }
            }
        }
        found.into_iter().all(|hit| hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_unfinished_extraction_reads_the_archives() {
        let temp = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(temp.path().join("settings.json"), temp.path().join("editor.json"));
        let resolved = |settings: &ToolkitSettings, pair| {
            let mut request = RunRequest { pair, ..RunRequest::default() };
            super::super::request_map::resolve_source_archives(settings, &mut request);
            request.source_archives
        };
        assert!(resolved(&settings, PairId::Fo3Fo4), "never extracted");
        let extracted = temp.path().join("extracted/fo3");
        settings.set_game_extracted_dir("fo3", &extracted.to_string_lossy()).unwrap();
        assert!(resolved(&settings, PairId::Fo3Fo4), "deleted");
        std::fs::create_dir_all(extracted.join("strings")).unwrap();
        assert!(resolved(&settings, PairId::Fo3Fo4), "only an earlier archive run's strings");
        std::fs::create_dir_all(extracted.join("Meshes")).unwrap();
        assert!(!resolved(&settings, PairId::Fo3Fo4), "extracted, by any tool and in any case");
        assert!(resolved(&settings, PairId::OblivionRemasteredFo4), "an Unreal remaster reads its legacy archives too");
    }

    #[test]
    fn a_copy_without_its_resource_folder_is_named() {
        let temp = tempfile::tempdir().unwrap();
        let app = AppPaths::new(temp.path());
        let missing = missing_own_files(&app).expect("only the exe was installed");
        assert_eq!(missing.checked_path, temp.path().join("resource").join("bacup_driver").display().to_string());
        std::fs::create_dir_all(temp.path().join("resource/bacup_driver/resources")).unwrap();
        assert_eq!(missing_own_files(&app), None);
    }

    #[test]
    fn every_fo4_target_pair_requires_the_official_dlcs() {
        let temp = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(temp.path().join("settings.json"), temp.path().join("editor.json"));
        settings.set_game_extracted_dir("skyrimse", &temp.path().to_string_lossy()).unwrap();
        let data = temp.path().join("FO4/Data");
        let scan = ScanPaths { source_data_dir: temp.path().into(), source_extracted_dir: temp.path().into(), source_archives: false,
            target_data_dir: data.clone(), target_extracted_dir: temp.path().into() };
        let missing = |pair| run_preflight(&settings, pair, &scan, &AppProbes).required_missing;
        assert_eq!(missing(PairId::SkyrimSeFo4).len(), 12);
        assert_eq!(missing(PairId::FolonFo4).len(), 12);
        install_fo4_dlc(&data);
        assert!(missing(PairId::SkyrimSeFo4).is_empty());
        std::fs::remove_file(data.join("DLCworkshop03.esm")).unwrap();
        assert_eq!(missing(PairId::FolonFo4)[0].label, "FO4 DLC (DLCworkshop03.esm)");
        assert!(!missing(PairId::Fo4Starfield).iter().any(|input| input.label.starts_with("FO4 DLC")), "a Starfield target needs no FO4 DLC");
    }

    fn install_fo4_dlc(data: &Path) {
        std::fs::create_dir_all(data).unwrap();
        for plugin in crate::system::target_masters::official_target_master_names("fo4", &[]) {
            std::fs::write(data.join(&plugin), b"TES4").unwrap();
            std::fs::write(data.join(format!("{} - Main.ba2", plugin.trim_end_matches(".esm"))), b"BTDX").unwrap();
        }
    }

    #[test]
    fn london_needs_no_extraction_and_its_install_only_its_plugin() {
        let temp = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(temp.path().join("settings.json"), temp.path().join("editor.json"));
        let london = temp.path().join("Fallout 4 - London");
        settings.set_game_root_dir("folon", &london.to_string_lossy()).unwrap();
        let scan = ScanPaths { source_data_dir: london.join("Data"), source_extracted_dir: temp.path().into(), source_archives: false,
            target_data_dir: temp.path().into(), target_extracted_dir: temp.path().into() };
        install_fo4_dlc(temp.path());
        let result = run_preflight(&settings, PairId::FolonFo4, &scan, &AppProbes);
        assert!(result.required_missing.is_empty() && result.optional_missing.is_empty());
        let status = |settings: &ToolkitSettings| store_install_status(settings, "folon");
        assert!(!status(&settings).ok, "{}", status(&settings).message);
        std::fs::create_dir_all(london.join("Data")).unwrap();
        std::fs::write(london.join("Data/LondonWorldSpace.esm"), b"TES4").unwrap();
        assert!(status(&settings).ok, "the saved root holds the plugin");
        assert_eq!(required_games(PairId::FolonFo4), ["fo4", "folon"]);
    }
}
