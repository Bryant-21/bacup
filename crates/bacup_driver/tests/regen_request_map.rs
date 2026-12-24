//! Goldens: `<MK_PARITY_DIR>/b8/cases/request_map/*` (`RegenPanel.build_paths` / `build_options` over a settings
//! matrix, plus the recorded GUI-run settings).

mod regen_common;
mod retired_convert;

use std::fs;
use std::path::{Path, PathBuf};

use bacup_driver::api::{LodMode, PairId, RunEvent, RunRequest};
use bacup_driver::real_driver::request_map::{
    build_option_overrides, effective_lod_mode, install_target, path_error, regen_options, regen_paths,
    selected_lod_settings,
};
use bacup_driver::real_driver::runner::{ChannelRunner, DeferComplete};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::FinalReport;
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};

const GAME_ROOT_FO4: &str = "fx/steam/steamapps/common/Fallout 4";
const GAME_ROOT_FO76: &str = "fx/steam/steamapps/common/Fallout76";
/// The recorded GUI-run settings name the capture machine's drives (`GUI_RUN_DRIVES`, e.g. `D:`, comma-separated);
/// the case runs against stand-ins for them under the scratch root.
fn gui_run_drive_remaps() -> Vec<(String, String)> {
    let drives = std::env::var("GUI_RUN_DRIVES").unwrap_or_default();
    drives.split(',').map(str::trim).filter(|d| !d.is_empty()).map(|d| (format!("{d}/"), d.trim_end_matches(':').to_ascii_lowercase() + "/")).collect()
}
const BASELINE_MANIFEST: &str =
    "<baseline>/bacup/py_bacup_lib/python/bacup_lib/resources/conversion/upgrade_manifest.yaml";

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn slashes(text: &str) -> String {
    text.replace('\\', "/")
}

/// The recorded GUI-run settings hold the capture machine's extracted root, the parent of `FO76_EXTRACTED_DIR` there.
fn gui_run_extracted_prefix() -> String {
    let dir = std::env::var("FO76_EXTRACTED_DIR").expect("FO76_EXTRACTED_DIR");
    slashes(&dir).trim_end_matches('/').rsplit_once('/').expect("FO76_EXTRACTED_DIR has a parent").0.to_owned()
}

struct Scratch {
    root: String,
    remaps: Vec<(String, String)>,
}

impl Scratch {
    fn new(root: &Path, gui_run: bool) -> Self {
        let root = slashes(&root.to_string_lossy());
        let mut remaps = vec![("<ROOT>".to_owned(), root.clone())];
        if gui_run {
            remaps.extend(gui_run_drive_remaps().into_iter().map(|(from, to)| (from, format!("{root}/{to}"))));
            remaps.push((gui_run_extracted_prefix(), format!("{root}/ix")));
        }
        Self { root, remaps }
    }

    fn localize(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => {
                let mut text = slashes(text);
                for (from, to) in &self.remaps {
                    text = text.replace(from, to);
                }
                Value::String(text)
            }
            Value::Array(items) => Value::Array(items.iter().map(|item| self.localize(item)).collect()),
            Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), self.localize(v))).collect()),
            other => other.clone(),
        }
    }

    fn delocalize_text(&self, text: &str) -> String {
        let mut text = slashes(text);
        for (from, to) in self.remaps.iter().skip(1).rev() {
            text = text.replace(to.as_str(), from);
        }
        text = text.replace(&self.root, "<ROOT>");
        let manifest = slashes(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/conversion/upgrade_manifest.yaml").to_string_lossy(),
        );
        text.replace(&manifest, BASELINE_MANIFEST)
    }

    fn delocalize(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.delocalize_text(&text)),
            Value::Array(items) => Value::Array(items.into_iter().map(|item| self.delocalize(item)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, self.delocalize(v))).collect()),
            other => other,
        }
    }
}

/// The capture runs the exe-dir cases from inside the fixture install; every other case from `<root>/app`.
fn exe_dir(case: &str, root: &Path) -> PathBuf {
    let inside = match case {
        "exe_dir_inside_target_data" => format!("{GAME_ROOT_FO4}/Data/app"),
        "exe_dir_inside_source_root" => format!("{GAME_ROOT_FO76}/app"),
        "exe_dir_beside_game_root" => format!("{GAME_ROOT_FO4}/tools"),
        "exe_dir_inside_extracted" => "fx/extracted/fo76/app".to_owned(),
        _ => return root.join("app"),
    };
    root.join(inside)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
        .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn install_target_json(target: &mk_build::target::InstallTarget) -> Value {
    json!({
        "deploy": target.deploy,
        "deploy_data_dir": target.deploy_data_dir,
        "runtime_ini_path": target.runtime_ini_path,
        "warning": target.warning,
    })
}

fn check_case(case_file: &Path, cases_dir: &Path, fixture: &Path) {
    let golden = read_json(case_file);
    let name = golden["case"].as_str().unwrap().to_owned();
    let tmp = tempfile::tempdir().unwrap();
    let scratch = Scratch::new(tmp.path(), name == "g1_gui_run");
    copy_tree(fixture, &tmp.path().join("fx"));
    let exe = exe_dir(&name, tmp.path());
    fs::create_dir_all(&exe).unwrap();
    // SAFETY: this binary has a single test thread that touches the environment.
    unsafe {
        std::env::set_var("USERPROFILE", tmp.path().join("home"));
        std::env::set_var("HOME", tmp.path().join("home"));
    }

    let mut settings = ToolkitSettings::from_path(tmp.path().join("variant.json"), tmp.path().join("editor.json"));
    for (game, entry) in scratch.localize(&golden["settings"]["game_paths"]).as_object().unwrap() {
        settings.paths.insert(game.clone(), entry.clone());
    }
    let request: RunRequest =
        serde_json::from_value(scratch.localize(&golden["run_request"])).unwrap_or_else(|e| panic!("{name}: {e}"));
    let app = AppPaths::new(&exe);
    let context = |what: &str| format!("{name}: {what}");

    let paths = regen_paths(&app, &settings, &request).unwrap_or_else(|e| panic!("{name}: regen_paths: {e}"));
    let paths_json = scratch.delocalize(serde_json::to_value(&paths).unwrap());
    assert_eq!(paths_json, golden["paths"], "{}", context("paths"));

    let options = regen_options(&settings, &request).unwrap_or_else(|e| panic!("{name}: regen_options: {e}"));
    let options_json = scratch.delocalize(serde_json::to_value(&options).unwrap());
    assert_eq!(options_json, retired_convert::stripped(golden["options"].clone()), "{}", context("options"));

    let target = scratch.delocalize(install_target_json(&install_target(&request)));
    assert_eq!(target, golden["install_target"], "{}", context("install_target"));

    let error = scratch.delocalize_text(&path_error(&app, &settings, &request));
    assert_eq!(Value::String(error), golden["path_error"], "{}", context("path_error"));

    // The goldens record None for "no overrides"; Rust uses the all-unset value.
    let overrides = Some(build_option_overrides(&request))
        .filter(|o| *o != Default::default())
        .map_or(Value::Null, |o| serde_json::to_value(o).unwrap());
    assert_eq!(overrides, golden["build_option_overrides"], "{}", context("build_option_overrides"));

    if let Some(file) = golden["lod_settings"]["file"].as_str() {
        let expected = read_json(&cases_dir.join(file));
        let code_root = AppPaths::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."));
        let actual = selected_lod_settings(&code_root, &request, effective_lod_mode(&request)).unwrap();
        assert_eq!(actual, expected, "{}", context("lod_settings"));
    } else {
        assert!(golden["lod_settings"].is_null(), "{}", context("lod_settings expected null"));
    }
}

#[test]
fn request_map_cases_equal_the_baseline() {
    let Some(parity) = regen_common::parity_dir() else {
        eprintln!("request_map not compared: MK_PARITY_DIR unset");
        return;
    };
    if std::env::var_os("FO76_EXTRACTED_DIR").is_none() {
        eprintln!("request_map not compared: FO76_EXTRACTED_DIR unset");
        return;
    }
    let cases_dir = parity.join("b8").join("cases").join("request_map");
    let fixture = parity.join("b8").join("fixture").join("tg3");
    let mut case_files: Vec<PathBuf> = fs::read_dir(&cases_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter(|path| !path.to_string_lossy().ends_with(".run_json_effective_settings.json"))
        .collect();
    case_files.sort();
    for case_file in &case_files {
        check_case(case_file, &cases_dir, &fixture);
    }
    let gui_settings = read_json(&cases_dir.join("g1_gui_run.run_json_effective_settings.json"));
    let gui_case = read_json(&cases_dir.join("g1_gui_run.json"));
    assert_eq!(gui_case["settings"]["workspace"], gui_settings);
    assert_eq!(case_files.len() + 1, 108, "request_map case count");
    eprintln!("request_map: {} cases + run.json settings equal", case_files.len());
}

#[test]
fn fo4_starfield_maps_without_fallout_ini_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = ToolkitSettings::from_path(tmp.path().join("variant.json"), tmp.path().join("editor.json"));
    let mut request = RunRequest { pair: PairId::Fo4Starfield, ..RunRequest::default() };
    let options = regen_options(&settings, &request).unwrap();
    assert!(!options.update_runtime_ini);
    assert_eq!(options.lod_mode, LodMode::Generate);
    let paths = regen_paths(&AppPaths::new(tmp.path()), &settings, &request).unwrap();
    let starfield_custom = Path::new("My Games").join("Starfield").join("StarfieldCustom.ini");
    assert!(paths.target_custom_ini_path.ends_with(&starfield_custom), "{}", paths.target_custom_ini_path.display());
    request.install.location = bacup_driver::InstallLocation::Game;
    assert!(install_target(&request).runtime_ini_path.is_some_and(|ini| ini.ends_with(&starfield_custom)));
}

/// A TES4 header with HEDR and one MAST row: what the optional-plugin gate reads.
fn write_starfield_dlc(data: &Path, name: &str) {
    let mut fields = b"HEDR ".to_vec();
    fields.extend_from_slice(&[0; 12]);
    fields.extend_from_slice(b"MAST Starfield.esm ");
    let mut bytes = b"TES4".to_vec();
    bytes.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&[0; 16]);
    bytes.extend_from_slice(&fields);
    fs::write(data.join(name), bytes).unwrap();
}

fn starfield_merge_inputs(dlc: &[&str], starfield_dlc: bool) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("Starfield/Data");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("Starfield.esm"), b"TES4").unwrap();
    for name in dlc {
        write_starfield_dlc(&data, name);
    }
    let mut settings = ToolkitSettings::from_path(tmp.path().join("variant.json"), tmp.path().join("editor.json"));
    settings.paths.insert("starfield".into(), json!({"root_dir": tmp.path().join("Starfield")}));
    let request = RunRequest { pair: PairId::StarfieldFo4, starfield_dlc, ..RunRequest::default() };
    let paths = regen_paths(&AppPaths::new(tmp.path()), &settings, &request).unwrap();
    assert_eq!(paths.merge_primary_plugin_paths[0], data.join("Starfield.esm"));
    paths.merge_primary_plugin_paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
}

#[test]
fn starfield_dlc_toggle_picks_the_merged_plugins() {
    let cases: [(&[&str], bool, &[&str]); 4] = [
        (&["SFBGS007.esm", "ShatteredSpace.esm"], false, &["Starfield.esm"]),
        (&["SFBGS007.esm", "SFBGS00D.esm"], false, &["Starfield.esm", "SFBGS00D.esm"]),
        (&["SFBGS004.esm", "SFBGS007.esm"], false, &["Starfield.esm", "SFBGS004.esm"]),
        (
            &["SFBGS007.esm", "SFBGS004.esm", "ShatteredSpace.esm"],
            true,
            &["Starfield.esm", "ShatteredSpace.esm", "SFBGS004.esm", "SFBGS007.esm"],
        ),
    ];
    for (installed, starfield_dlc, expected) in cases {
        assert_eq!(starfield_merge_inputs(installed, starfield_dlc), expected, "installed {installed:?}, starfield_dlc={starfield_dlc}");
    }
}

#[test]
fn fusion_shaders_detection_checks_game_selected_mod_and_mo2_siblings() {
    use bacup_driver::InstallLocation;
    use bacup_driver::real_driver::request_map::fusion_shaders_dll;

    let tmp = tempfile::tempdir().unwrap();
    let mut settings = ToolkitSettings::from_path(tmp.path().join("settings.json"), tmp.path().join("editor.json"));
    let mut request = RunRequest::default();
    assert_eq!(fusion_shaders_dll(&settings, &request), None);
    let game = tmp.path().join("Fallout4");
    settings.paths.insert("fo4".into(), json!({"root_dir": game}));
    let game_dll = game.join("Data/F4SE/Plugins/F4FS.dll");
    fs::create_dir_all(game_dll.parent().unwrap()).unwrap();
    fs::write(&game_dll, b"dll").unwrap();
    assert_eq!(fusion_shaders_dll(&settings, &request), Some(game_dll.clone()));
    settings.paths.insert("fo4".into(), json!({"root_dir": game.join("Data")}));
    assert_eq!(fusion_shaders_dll(&settings, &request), Some(game_dll));

    let selected = tmp.path().join("MO2/CustomMods/SeventySix");
    request.install.location = InstallLocation::Mo2;
    request.install.path = Some(selected.clone());
    let sibling_dll = tmp.path().join("MO2/CustomMods/Fusion Shaders/F4SE/Plugins/F4FS.dll");
    fs::create_dir_all(sibling_dll.parent().unwrap()).unwrap();
    fs::write(&sibling_dll, b"dll").unwrap();
    assert_eq!(fusion_shaders_dll(&settings, &request), Some(sibling_dll));
    let selected_dll = selected.join("F4SE/Plugins/F4FS.dll");
    fs::create_dir_all(selected_dll.parent().unwrap()).unwrap();
    fs::write(&selected_dll, b"dll").unwrap();
    assert_eq!(fusion_shaders_dll(&settings, &request), Some(selected_dll));
}

#[test]
fn lz4_requires_packed_non_streaming_archives() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = ToolkitSettings::from_path(tmp.path().join("settings.json"), tmp.path().join("editor.json"));
    let mut request = RunRequest { ba2_lz4: true, ..RunRequest::default() };
    assert!(regen_options(&settings, &request).unwrap().ba2_lz4);
    request.stream_archives = true;
    assert!(regen_options(&settings, &request).is_err());
    request.stream_archives = false;
    request.deploy_loose = true;
    assert!(regen_options(&settings, &request).is_err());
}

#[test]
fn channel_runner_forwards_and_defer_complete_swallows_completion() {
    let (events, received) = std::sync::mpsc::channel();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let runner = ChannelRunner { events, cancel: cancel.clone() };
    let deferred = DeferComplete(&runner);
    deferred.emit_status("working");
    deferred.emit_complete("mod", &FinalReport::default());
    assert!(!deferred.is_cancelled());
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(deferred.is_cancelled());
    runner.emit_complete("mod", &FinalReport::default());
    let got: Vec<RunEvent> = received.try_iter().collect();
    assert_eq!(got.len(), 2);
    assert!(matches!(&got[0], RunEvent::Status { message } if message == "working"));
    assert!(matches!(&got[1], RunEvent::Complete { .. }));
}
