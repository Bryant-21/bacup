//! The install-side `services::*` functions against `<MK_PARITY_DIR>/b8/cases/services/*`, run on the fixture.
//! Services find their app root and settings through `AppPaths::discover`, so each case points `MOD_ROOT` at a
//! scratch app folder and `USERPROFILE`/`HOME` at a scratch home.

mod regen_common;

use std::fs;
use std::path::{Path, PathBuf};

use bacup_driver::api::{InstallLocation, InstallTarget, PairId, RunRequest};
use bacup_driver::model::source_pairs::get_pair;
use bacup_driver::model::tales_config::{self, CONFIG_RELATIVE_PATH};
use bacup_driver::model::upgrade_manifest::{bundled_upgrade_manifest, requires_forced_regen, resolve_family_union};
use bacup_driver::services;
use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};
use serde_json::{Map, Value, json};

const FO4: &str = "steam/steamapps/common/Fallout 4";
const FO76: &str = "steam/steamapps/common/Fallout76";
const FO3: &str = "steam/steamapps/common/Fallout 3 goty";
const SKYRIM: &str = "steam/steamapps/common/Skyrim Special Edition";
const GAMES: [(&str, &str); 6] = [
    ("fo4", FO4),
    ("fo76", FO76),
    ("fnv", "steam/steamapps/common/Fallout New Vegas"),
    ("fo3", FO3),
    ("skyrimse", SKYRIM),
    ("starfield", "steam/steamapps/common/Starfield"),
];
const MOD_DIR: &str = "fx/mo2/mods/test-mod";

fn plugin(pair: PairId) -> &'static str {
    get_pair(pair).output_plugin_name()
}

fn project(pair: PairId) -> &'static str {
    match pair {
        PairId::Fo76Fo4 => "appalachia",
        PairId::FnvFo4 | PairId::Fo3Fo4 => "wasteland",
        PairId::SkyrimSeFo4 => "north",
        _ => "stars",
    }
}

fn tes4(snam: Option<&str>) -> Vec<u8> {
    let mut data = b"HEDR".to_vec();
    data.extend(12u16.to_le_bytes());
    data.extend(1.0f32.to_le_bytes());
    data.extend(0u32.to_le_bytes());
    data.extend(0x800u32.to_le_bytes());
    if let Some(snam) = snam {
        let raw = [snam.as_bytes(), &[0]].concat();
        data.extend(b"SNAM");
        data.extend((raw.len() as u16).to_le_bytes());
        data.extend(raw);
    }
    let mut out = b"TES4".to_vec();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(131u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(data);
    out
}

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

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
        .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn slashes(text: &str) -> String {
    text.replace('\\', "/")
}

struct World {
    _tmp: tempfile::TempDir,
    root: String,
    pair: PairId,
    location: InstallLocation,
    install_path: Option<PathBuf>,
}

impl World {
    fn path(&self, relative: &str) -> PathBuf {
        PathBuf::from(format!("{}/{relative}", self.root))
    }

    fn put(&self, relative: &str, data: &[u8]) {
        let path = self.path(&format!("fx/{relative}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn norm(&self, text: &str) -> String {
        let text = slashes(text).replace("//?/", "");
        text.replace(&self.root, "<ROOT>")
    }

    fn request(&self) -> RunRequest {
        RunRequest {
            pair: self.pair,
            deploy: self.location != InstallLocation::None,
            install: InstallTarget {
                location: self.location,
                path: self.install_path.clone(),
                mo2_use_profile_ini: true,
                add_archives_to_ini: true,
            },
            // The goldens only offered the optional Fusion installers on Appalachia.
            install_f4fs: self.pair == PairId::Fo76Fo4,
            ..RunRequest::default()
        }
    }

    fn app(&self) -> PathBuf {
        self.path("app")
    }
}

struct Options<'a> {
    location: &'a str,
    empty_folder: bool,
    workspace: Map<String, Value>,
    game_edits: &'a [(&'a str, &'a str, &'a str)],
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self { location: "mo2", empty_folder: false, workspace: Map::new(), game_edits: &[] }
    }
}

fn location_of(name: &str) -> InstallLocation {
    match name {
        "game" => InstallLocation::Game,
        "vortex" => InstallLocation::Vortex,
        "none" => InstallLocation::None,
        _ => InstallLocation::Mo2,
    }
}

fn world(parity: &Path, pair: PairId, options: Options) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = slashes(&fs::canonicalize(tmp.path()).unwrap().to_string_lossy()).replace("//?/", "");
    copy_tree(&parity.join("b8").join("fixture").join("tg3"), &PathBuf::from(format!("{root}/fx")));
    let app_root = PathBuf::from(format!("{root}/app"));
    fs::create_dir_all(app_root.join("resource")).unwrap();
    fs::write(app_root.join("Cargo.toml"), "[workspace]\n").unwrap();
    // SAFETY: this binary runs one test thread that touches the environment.
    unsafe {
        std::env::set_var("MOD_ROOT", &app_root);
        std::env::set_var("USERPROFILE", format!("{root}/home"));
        std::env::set_var("HOME", format!("{root}/home"));
    }

    let location = location_of(options.location);
    let needs_folder = matches!(location, InstallLocation::Mo2 | InstallLocation::Vortex);
    let install_path = (needs_folder && !options.empty_folder).then(|| PathBuf::from(format!("{root}/{MOD_DIR}")));

    let app = AppPaths::new(&app_root);
    let mut settings = ToolkitSettings::open(SettingsOptions {
        shared_path: Some(app.shared_settings_path()),
        variant_path: Some(app.variant_settings_path("appalachia")),
        variant_id: "appalachia".into(),
        ..Default::default()
    });
    for (game, relative) in GAMES {
        settings.paths.insert(
            game.into(),
            json!({"root_dir": format!("{root}/fx/{relative}"), "extracted_dir": format!("{root}/fx/extracted/{game}")}),
        );
    }
    for (game, key, value) in options.game_edits {
        settings.paths.get_mut(*game).unwrap().as_object_mut().unwrap().insert((*key).into(), json!(value));
    }
    let mut flat = options.workspace;
    flat.insert("install_location".into(), json!(options.location));
    flat.insert("install_path".into(), json!(install_path.as_ref().map_or(String::new(), |p| slashes(&p.to_string_lossy()))));
    let workspace = if project(pair) == "appalachia" {
        flat
    } else {
        Map::from_iter([("conversion_projects".to_owned(), json!({ project(pair): flat }))])
    };
    settings.set_workspace_settings("appalachia", workspace);
    settings.save().unwrap();
    World { _tmp: tmp, root, pair, location, install_path }
}

fn pair_of(golden: &Value) -> PairId {
    regen_common::baseline_pair(golden["pair"].as_str().unwrap()).parse().unwrap()
}

fn cases(parity: &Path, function: &str) -> Vec<Value> {
    read_json(&parity.join("b8/cases/services").join(format!("{function}.json")))["cases"].as_array().unwrap().clone()
}

fn natural_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn splits(name: &str, pair: PairId) -> &str {
    name.strip_prefix(&format!("{}_", project(pair))).unwrap_or_else(|| panic!("case {name}"))
}

fn check_detect(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "detect_installed_version") {
        let Some(pair_text) = golden["pair"].as_str() else { continue };
        let pair: PairId = regen_common::baseline_pair(pair_text).parse().unwrap();
        let name = golden["case"].as_str().unwrap();
        let variant = splits(name, pair).split_once('_').unwrap().1;
        let w = world(parity, pair, Options { location: golden["install_location"].as_str().unwrap(), ..Options::default() });
        let esm = match w.location {
            InstallLocation::Game => format!("{FO4}/Data/{}", plugin(pair)),
            _ => format!("{MOD_DIR}/{}", plugin(pair)).replacen("fx/", "", 1),
        };
        match variant {
            "deployed_stamped" => w.put(&esm, &tes4(Some("alpha9.1"))),
            "deployed_unstamped" => w.put(&esm, &tes4(None)),
            "deployed_garbage" => w.put(&esm, b"not a plugin"),
            "deployed_truncated_header" => w.put(&esm, b"TES4\x01"),
            "workspace_only" => {
                let out = w.path(&format!("app/mods/{}", get_pair(pair).output_mod_name));
                fs::create_dir_all(&out).unwrap();
                fs::write(out.join(plugin(pair)), tes4(Some("alpha4"))).unwrap();
            }
            "not_deployed" => {}
            other => panic!("unknown variant {other}"),
        }
        let got = services::detect_installed_version(pair, &w.request().install).unwrap();
        let expected = golden["plugin_version"].as_str().unwrap();
        assert_eq!(got.plugin.as_deref().unwrap_or("(not deployed)"), expected, "{name}: plugin");
        assert_eq!(got.game_exe.as_deref(), golden["game_exe_version"].as_str(), "{name}: game exe");
        assert_eq!(got.checked_root.map(|p| w.norm(&p.to_string_lossy())).as_deref(), golden["checked_root"].as_str(), "{name}: root");
        checked += 1;
    }
    checked
}

fn check_deploy_state(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "deploy_state") {
        let pair = pair_of(&golden);
        let name = golden["case"].as_str().unwrap();
        let location = golden["install_location"].as_str().unwrap();
        let special = golden["special"].as_str();
        let (loc, empty) = match location.strip_suffix("_empty") {
            Some(base) => (base, true),
            None => (location, false),
        };
        let edits: &[(&str, &str, &str)] = match special {
            Some("no_source_extracted") => &[("fo76", "extracted_dir", "")],
            Some("no_source_root") => &[("fo76", "root_dir", "")],
            Some("no_target_root") => &[("fo4", "root_dir", "")],
            Some("no_grafted_root") => &[("fo3", "root_dir", "")],
            Some("no_fo3_extracted") => &[("fo3", "extracted_dir", "")],
            _ => &[],
        };
        let mut w = world(parity, pair, Options { location: loc, empty_folder: empty, game_edits: edits, ..Options::default() });
        let drop_dlls = |dir: &str| {
            for entry in fs::read_dir(w.path(&format!("fx/{dir}"))).unwrap().flatten() {
                if entry.file_name().to_string_lossy().starts_with("steam_api") {
                    fs::remove_file(entry.path()).unwrap();
                }
            }
        };
        match special {
            Some("store_fo4_fails") => drop_dlls(FO4),
            Some("store_fo76_fails") => drop_dlls(FO76),
            Some("store_fo3_fails") => drop_dlls(FO3),
            Some("install_inside_source") => {
                w.install_path = Some(w.path(&format!("fx/{SKYRIM}/Data/mod")));
                // The scenario edits the panel after construction; mirror it in the saved workspace.
                let app = AppPaths::new(w.app());
                let mut settings = ToolkitSettings::open(SettingsOptions {
                    shared_path: Some(app.shared_settings_path()),
                    variant_path: Some(app.variant_settings_path("appalachia")),
                    variant_id: "appalachia".into(),
                    ..Default::default()
                });
                let path = slashes(&w.install_path.as_ref().unwrap().to_string_lossy());
                settings.set_workspace_settings(
                    "appalachia",
                    Map::from_iter([("conversion_projects".to_owned(), json!({ project(pair): {"install_location": "mo2", "install_path": path}}))]),
                );
                settings.save().unwrap();
            }
            _ => {}
        }
        let esm = golden["esm"].as_str().unwrap();
        let file = tes4(Some("alpha9.2"));
        if esm == "workspace" {
            w.put(&format!("../app/mods/{}/{}", get_pair(pair).output_mod_name, plugin(pair)), &file);
        } else if esm == "deployed" {
            let dir = match &w.install_path {
                Some(path) => slashes(&path.to_string_lossy()).replace(&format!("{}/fx/", w.root), ""),
                None => format!("{FO4}/Data"),
            };
            w.put(&format!("{dir}/{}", plugin(pair)), &file);
        }
        let got = services::deploy_state(&w.request()).unwrap();
        let ctx = |what: &str| format!("{name}: {what}");
        assert_eq!(got.esm_exists, golden["esm_exists"], "{}", ctx("esm_exists"));
        // Differs from the goldens: a missing extraction does not block Convert, since the run reads the BA2/BSA archives.
        let can_convert = golden["can_convert"].as_bool().unwrap()
            || matches!(special, Some("no_source_extracted" | "no_fo3_extracted")) && golden["path_error"].as_str() == Some("");
        assert_eq!(got.can_convert, can_convert, "{}", ctx("can_convert"));
        assert_eq!(got.can_deploy_existing, golden["can_deploy_existing"], "{}", ctx("can_deploy_existing"));
        assert_eq!(got.can_deploy_companions, golden["can_deploy_companions"], "{}", ctx("can_deploy_companions"));
        assert_eq!(got.can_undeploy, golden["can_undeploy"], "{}", ctx("can_undeploy"));
        assert_eq!(w.norm(&got.path_error.clone().unwrap_or_default()), golden["path_error"].as_str().unwrap(), "{}", ctx("path_error"));
        assert_eq!(w.norm(&got.hint), golden["hint"].as_str().unwrap(), "{}", ctx("hint"));
        assert_eq!(natural_list(&got.undeploy_targets), golden["undeploy_targets_label"].as_str().unwrap().replace("F4FS", "Fusion Shaders"), "{}", ctx("targets"));
        checked += 1;
    }
    checked
}

fn check_install_information(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "install_information") {
        let Some(pair_text) = golden["pair"].as_str() else { continue };
        let pair: PairId = regen_common::baseline_pair(pair_text).parse().unwrap();
        let name = golden["case"].as_str().unwrap();
        let rest = splits(name, pair);
        let (rest, profile) = rest.rsplit_once("_profile").unwrap();
        let (location, format) = rest.rsplit_once('_').unwrap();
        let (loc, empty) = match location.strip_suffix("_empty") {
            Some(base) => (base, true),
            None => (location, false),
        };
        let workspace = Map::from_iter([
            ("deploy_format".to_owned(), json!(format)),
            ("mo2_use_profile_ini".to_owned(), json!(profile == "1")),
        ]);
        let w = world(parity, pair, Options { location: loc, empty_folder: empty, workspace, ..Options::default() });
        let got = services::install_information(pair).unwrap();
        let ctx = |what: &str| format!("{name}: {what}");
        let games: Vec<Value> = got
            .games
            .iter()
            .map(|game| {
                json!({
                    "game": game.status.game,
                    "display_name": game.display_name,
                    "ok": game.status.ok,
                    "store": game.status.store.as_ref().map(|s| s.to_lowercase()),
                    "message": w.norm(&game.status.message),
                })
            })
            .collect();
        let expected: Vec<Value> = golden["games"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                let mut g = g.clone();
                g["message"] = json!(g["message"].as_str().unwrap());
                g
            })
            .collect();
        assert_eq!(games, expected, "{}", ctx("games"));
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| w.norm(&p.to_string_lossy()));
        assert_eq!(path(&got.extracted_dir).as_deref(), golden["source_extracted_dir"].as_str(), "{}", ctx("extracted"));
        assert_eq!(path(&got.target_root).as_deref(), golden["target_root"].as_str(), "{}", ctx("target_root"));
        assert_eq!(
            path(&got.deploy_folder).as_deref().unwrap_or("Choose an install folder"),
            golden["deploy_folder"].as_str().unwrap(),
            "{}",
            ctx("deploy_folder")
        );
        assert_eq!(path(&got.ini_path).as_deref(), golden["ini_path"].as_str(), "{}", ctx("ini_path"));
        assert_eq!(got.warning.as_deref().map(|t| w.norm(t)).as_deref(), golden["warning"].as_str(), "{}", ctx("warning"));
        checked += 1;
    }
    checked
}

fn check_upgrade_plan(parity: &Path) -> usize {
    let mut checked = 0;
    let manifest = bundled_upgrade_manifest().unwrap();
    for golden in cases(parity, "upgrade_plan") {
        let name = golden["case"].as_str().unwrap();
        if let Some(rows) = golden.get("rows") {
            let pair = pair_of(&golden);
            assert_eq!(golden["manifest_current"], json!(manifest.current), "{name}");
            for row in rows.as_array().unwrap() {
                let from = row["from"].as_str();
                let union = resolve_family_union(&manifest, from, &manifest.current, pair.as_str());
                let forced = requires_forced_regen(&manifest, from, &manifest.current, pair.as_str());
                match (&union, &forced) {
                    (Ok(families), Ok(forced)) => {
                        assert_eq!(json!(families), row["families"], "{name}: {from:?}");
                        assert_eq!(json!(forced), row["forced_regen"], "{name}: {from:?}");
                    }
                    _ => assert!(row["error"].is_string(), "{name}: {from:?} errored"),
                }
            }
            checked += 1;
            continue;
        }
        let Some(pair_text) = golden["pair"].as_str() else { continue };
        let pair: PairId = regen_common::baseline_pair(pair_text).parse().unwrap();
        let detected = golden["detected"].as_str().unwrap();
        let w = world(parity, pair, Options { workspace: Map::from_iter([("deploy_format".to_owned(), golden["deploy_format"].clone())]), ..Options::default() });
        match detected {
            "(not deployed)" => {}
            _ if name.contains("alpha1_unstamped") => w.put(&format!("mo2/mods/test-mod/{}", plugin(pair)), &tes4(None)),
            version => w.put(&format!("mo2/mods/test-mod/{}", plugin(pair)), &tes4(Some(version))),
        }
        let got = services::upgrade_plan(pair, &w.request().install, None).unwrap();
        assert!(got.manifest_found, "{name}");
        assert_eq!(got.target, golden["target"].as_str().unwrap(), "{name}: target");
        assert_eq!(got.detected.as_deref().unwrap_or("(not deployed)"), detected, "{name}: detected");
        assert_eq!(json!(got.requires_full), golden["requires_full"], "{name}: requires_full");
        assert_eq!(got.preview, vec![golden["preview"].as_str().unwrap().to_owned()], "{name}: preview");
        checked += 1;
    }
    checked
}

fn golden_audit(rows: &Value, stale: &Value) -> (Vec<(String, bool)>, Vec<String>) {
    let archives = rows
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "ba2")
        .map(|row| (row["name"].as_str().unwrap().to_owned(), row["deployed"] == true && row["registered"] != false))
        .collect();
    let stale = stale.as_array().map(|items| items.iter().map(|s| s.as_str().unwrap().to_owned()).collect()).unwrap_or_default();
    (archives, stale)
}

fn audit_matches(w: &World, name: &str, got: &services::AuditReport, rows: &Value, stale: &Value, note: Option<&Value>) {
    assert_eq!(got.error, None, "{name}: error");
    if let Some(note) = note {
        assert_eq!(got.note.as_deref().map(|n| w.norm(n)).as_deref(), note.as_str(), "{name}: note");
    }
    let plugin_row = rows.as_array().unwrap().iter().find(|row| row["kind"] == "esm").unwrap();
    let plugin = got.plugin.as_ref().unwrap_or_else(|| panic!("{name}: plugin row"));
    assert_eq!(plugin.name, plugin_row["name"].as_str().unwrap(), "{name}: plugin name");
    assert_eq!(plugin.present, plugin_row["deployed"] == true, "{name}: plugin present");
    let stale_recorded = !stale.is_null();
    let (archives, stale) = golden_audit(rows, stale);
    let actual: Vec<(String, bool)> = got.archives.iter().map(|a| (a.name.clone(), a.present)).collect();
    assert_eq!(actual, archives, "{name}: archives");
    if stale_recorded {
        assert_eq!(got.stale, stale, "{name}: stale");
    }
}

fn ini_world(parity: &Path, pair: PairId, ini: &[u8]) -> World {
    let w = world(parity, pair, Options::default());
    w.put("mo2/profiles/Test/fallout4custom.ini", ini);
    if pair != PairId::Fo76Fo4 {
        let dir = w.path(MOD_DIR);
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("SeventySix") {
                fs::rename(entry.path(), dir.join(name.replace("SeventySix", "Skyrim"))).unwrap();
            }
        }
    }
    fs::write(w.path(MOD_DIR).join(plugin(pair)), tes4(Some("alpha9.2"))).unwrap();
    w
}

fn check_audit(parity: &Path) -> usize {
    let services_dir = parity.join("b8/cases/services");
    let mut checked = 0;
    for golden in cases(parity, "install_audit") {
        let name = golden["case"].as_str().unwrap();
        if let Some(ini) = golden["ini"].as_str() {
            let pair = pair_of(&golden);
            let w = ini_world(parity, pair, &fs::read(services_dir.join(ini)).unwrap());
            let got = services::install_audit(&w.request()).unwrap();
            audit_matches(&w, name, &got, &golden["report"]["rows"], &golden["report"]["stale_registration"], golden["report"].get("note"));
            checked += 1;
            continue;
        }
        let (w, rows, stale) = match name {
            "ini_file_missing" => {
                let w = world(parity, PairId::Fo76Fo4, Options::default());
                fs::remove_file(w.path("fx/mo2/profiles/Test/fallout4custom.ini")).unwrap();
                (w, &golden["rows"], &Value::Null)
            }
            "location_none_uses_output_root" => {
                (world(parity, PairId::Fo76Fo4, Options { location: "none", ..Options::default() }), &golden["rows"], &Value::Null)
            }
            "location_game_global_custom_ini" => {
                let w = world(parity, PairId::Fo76Fo4, Options { location: "game", ..Options::default() });
                w.put(&format!("{FO4}/Data/SeventySix.esm"), &tes4(Some("alpha9.2")));
                w.put(&format!("{FO4}/Data/SeventySix - Main.ba2"), b"BTDX");
                (w, &golden["rows"], &golden["stale"])
            }
            "deploy_dir_missing" => {
                let w = world(parity, PairId::Fo76Fo4, Options::default());
                fs::remove_dir_all(w.path(MOD_DIR)).unwrap();
                (w, &golden["rows"], &Value::Null)
            }
            "mo2_without_folder" => {
                let w = world(parity, PairId::Fo76Fo4, Options { empty_folder: true, ..Options::default() });
                let got = services::install_audit(&w.request()).unwrap();
                assert_eq!(got.error.as_deref(), golden["error"].as_str(), "{name}");
                assert!(got.archives.is_empty() && got.stale.is_empty(), "{name}");
                assert_eq!(got.note.as_deref(), golden["note"].as_str(), "{name}: note");
                checked += 1;
                continue;
            }
            other => panic!("unknown install_audit case {other}"),
        };
        let got = services::install_audit(&w.request()).unwrap();
        audit_matches(&w, name, &got, rows, stale, golden.get("note"));
        checked += 1;
    }
    checked
}

fn check_repair(parity: &Path) -> usize {
    let services_dir = parity.join("b8/cases/services");
    let all = cases(parity, "install_repair");
    let mut checked = 0;
    for golden in &all {
        let name = golden["case"].as_str().unwrap();
        if name == "repair_without_install_folder" {
            let w = world(parity, PairId::Fo76Fo4, Options { empty_folder: true, ..Options::default() });
            let error = services::install_repair(&w.request()).unwrap_err();
            assert_eq!(error.to_string(), golden["error"].as_str().unwrap(), "{name}");
            checked += 1;
            continue;
        }
        if name.ends_with("__returned_list") {
            continue;
        }
        let pair = pair_of(golden);
        let returned = all.iter().find(|c| c["case"] == format!("{name}__returned_list")).unwrap();
        let before = fs::read(services_dir.join(golden["ini_before"].as_str().unwrap())).unwrap();
        let w = ini_world(parity, pair, &before);
        let added = services::install_repair(&w.request()).unwrap();
        assert_eq!(json!(added), returned["returned"], "{name}: returned");
        let ini = fs::read(w.path("fx/mo2/profiles/Test/fallout4custom.ini")).unwrap();
        for key in [&golden["ini_after"], &returned["ini_after"]] {
            assert_eq!(ini, fs::read(services_dir.join(key.as_str().unwrap())).unwrap(), "{name}: ini bytes vs {key}");
        }
        let after = services::install_audit(&w.request()).unwrap();
        audit_matches(&w, name, &after, &golden["audit_after"]["rows"], &golden["audit_after"]["stale_registration"], None);
        checked += 1;
    }
    checked
}

/// Only the install-location lookup is compared: the text goldens are INI, and the Tales config is TOML (its
/// read/write is covered by `tales_config_style.rs`).
fn check_tales_ini(parity: &Path) -> usize {
    let template = tales_config::template_text();
    let mut checked = 0;
    for golden in cases(parity, "tales_ini") {
        let name = golden["case"].as_str().unwrap();
        let location = match name {
            "install_location_game_uses_target_data" => "game",
            "install_location_none_uses_target_data" => "none",
            _ => continue,
        };
        let w = world(parity, PairId::Fo76Fo4, Options { location, ..Options::default() });
        let data_dir = golden["data_dir"].as_str().unwrap().replace("<ROOT>", &w.root);
        let target = PathBuf::from(&data_dir).join(CONFIG_RELATIVE_PATH);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, template.as_bytes()).unwrap();
        let got = services::tales_ini(&w.request()).unwrap();
        assert_eq!(got.path.map(|p| w.norm(&p.to_string_lossy())), Some(w.norm(&target.to_string_lossy())), "{name}");
        assert_eq!(got.text.as_deref(), Some(template), "{name}");
        checked += 1;
    }
    checked
}

#[test]
fn install_services_equal_the_baseline() {
    let Some(parity) = regen_common::parity_dir() else {
        eprintln!("install services not compared: MK_PARITY_DIR unset");
        return;
    };
    let detect = check_detect(&parity);
    let deploy = check_deploy_state(&parity);
    let information = check_install_information(&parity);
    let upgrade = check_upgrade_plan(&parity);
    let audit = check_audit(&parity);
    let repair = check_repair(&parity);
    let tales = check_tales_ini(&parity);
    eprintln!(
        "services equal: detect_installed_version {detect}, deploy_state {deploy}, install_information {information}, \
         upgrade_plan {upgrade}, install_audit {audit}, install_repair {repair}, tales_ini {tales}"
    );
    assert_eq!(
        (detect, deploy, information, upgrade, audit, repair, tales),
        (32, 63, 40, 52, 23, 19, 2),
        "case counts (the skipped ones need patched callees or are UI-only)"
    );
}
