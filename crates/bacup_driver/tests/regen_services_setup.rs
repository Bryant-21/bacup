//! The setup-side `services::*` functions against `<MK_PARITY_DIR>/b8/cases/services/*`, run on the fixture.
//! Each case points `MOD_ROOT` at a scratch app folder and `USERPROFILE`/`HOME` at a scratch home; extraction packs
//! a 3-file BA2 into the scratch copy of the fixture. Nothing outside the temp dir is read or written.

mod regen_common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bacup_driver::api::DiskUsage;
use bacup_driver::services::{self, ExtractJob};
use bacup_driver::services_impl::setup;
use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};
use regex::Regex;
use serde_json::{Map, Value, json};

const STEAM: &str = "steam/steamapps/common";
const PROJECTS: [&str; 4] = ["appalachia", "wasteland", "north", "stars"];

fn game_rel(game: &str) -> Option<String> {
    let folder = match game {
        "fo4" => "Fallout 4",
        "fo76" => "Fallout76",
        "fnv" => "Fallout New Vegas",
        "fo3" => "Fallout 3 goty",
        "skyrimse" => "Skyrim Special Edition",
        "starfield" => "Starfield",
        _ => return None,
    };
    Some(format!("{STEAM}/{folder}"))
}

fn profile(project: &str) -> (&'static [&'static str], &'static [&'static str], &'static str) {
    match project {
        "appalachia" => (&["fo4", "fo76"], &["fo76"], "SeventySix"),
        // The goldens' single FNV_FO3 output is split into FNV and FO3; the measured usage sums both folders.
        "wasteland" => (&["fo4", "fnv", "fo3"], &["fnv", "fo3"], "FNV"),
        "north" => (&["fo4", "skyrimse"], &["skyrimse"], "Skyrim"),
        _ => (&["fo4", "starfield"], &["starfield"], "Starfield"),
    }
}

fn project_key(base: &str, project: &str) -> String {
    if project == "appalachia" { base.to_owned() } else { format!("{project}_{base}") }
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

fn cases(parity: &Path, function: &str) -> Vec<Value> {
    read_json(&parity.join("b8/cases/services").join(format!("{function}.json")))["cases"].as_array().unwrap().clone()
}

struct World {
    _tmp: tempfile::TempDir,
    root: String,
}

impl World {
    fn new(parity: &Path) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap().to_string_lossy().replace('\\', "/").replace("//?/", "");
        copy_tree(&parity.join("b8/fixture/tg3"), &PathBuf::from(format!("{root}/fx")));
        let app_root = PathBuf::from(format!("{root}/app"));
        fs::create_dir_all(app_root.join("resource")).unwrap();
        fs::write(app_root.join("Cargo.toml"), "[workspace]\n").unwrap();
        // SAFETY: this binary runs one test thread that touches the environment.
        unsafe {
            std::env::set_var("MOD_ROOT", &app_root);
            std::env::set_var("USERPROFILE", format!("{root}/home"));
            std::env::set_var("HOME", format!("{root}/home"));
        }
        World { _tmp: tmp, root }
    }

    fn path(&self, relative: &str) -> PathBuf {
        PathBuf::from(format!("{}/{relative}", self.root))
    }

    fn put(&self, relative: &str, data: &[u8]) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn fx_game(&self, game: &str) -> PathBuf {
        self.path(&format!("fx/{}", game_rel(game).unwrap_or_else(|| format!("{STEAM}/Nothing"))))
    }

    fn real(&self, golden: &str) -> String {
        golden.replace("<ROOT>", &self.root)
    }

    fn norm(&self, text: &str) -> String {
        let text = text
            .replace("\\\\?\\", "")
            .replace(&self.root.replace('/', "\\"), "<ROOT>")
            .replace(&self.root, "<ROOT>");
        text.split('\n')
            .map(|line| match line.find("<ROOT>") {
                Some(at) => format!("{}{}", &line[..at], line[at..].replace('\\', "/")),
                None => line.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn settings(&self) -> ToolkitSettings {
        let app = AppPaths::new(self.path("app"));
        let mut settings = ToolkitSettings::open(SettingsOptions {
            shared_path: Some(app.shared_settings_path()),
            variant_path: Some(app.variant_settings_path("appalachia")),
            variant_id: "appalachia".into(),
            ..Default::default()
        });
        for game in ["fo4", "fo76", "fnv", "fo3", "skyrimse", "starfield"] {
            settings.paths.insert(
                game.into(),
                json!({
                    "root_dir": format!("{}/fx/{}", self.root, game_rel(game).unwrap()),
                    "extracted_dir": format!("{}/fx/extracted/{game}", self.root),
                }),
            );
        }
        settings
    }
}

fn game_path(settings: &ToolkitSettings, game: &str, key: &str) -> String {
    settings.get_game_paths(game).get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn workspace_value(settings: &ToolkitSettings, key: &str) -> Value {
    settings.get_workspace_settings("appalachia").get(key).cloned().unwrap_or(Value::Null)
}

fn norm_value(w: &World, value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(w.norm(text)),
        Value::Array(items) => Value::Array(items.iter().map(|v| norm_value(w, v)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), norm_value(w, v))).collect()),
        other => other.clone(),
    }
}

fn check_validate_game_path(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "validate_game_path") {
        let name = golden["case"].as_str().unwrap();
        let w = World::new(parity);
        let (game, path) = match golden["game"].as_str() {
            Some(game) => {
                let raw = golden["path"].as_str().unwrap();
                (game.to_owned(), PathBuf::from(w.real(raw)))
            }
            None => {
                let base = w.fx_game("fo4");
                match name {
                    "fo4_no_exe" => remove_matching(&base, "exe"),
                    "fo4_no_archives" => remove_matching(&base.join("Data"), "ba2"),
                    "fo4_archive_in_subdir" => {
                        remove_matching(&base.join("Data"), "ba2");
                        fs::create_dir_all(base.join("Data/sub")).unwrap();
                        fs::write(base.join("Data/sub/x.ba2"), b"x").unwrap();
                    }
                    "fo4_upper_case_ext" => {
                        for entry in fs::read_dir(base.join("Data")).unwrap().flatten() {
                            if entry.path().extension().is_some_and(|e| e == "ba2") {
                                fs::rename(entry.path(), entry.path().with_extension("BA2")).unwrap();
                            }
                        }
                    }
                    other => panic!("unknown variant {other}"),
                }
                ("fo4".to_owned(), base)
            }
        };
        let got = services::validate_game_path(&game, &path).unwrap();
        assert_eq!(got, golden["valid"].as_bool().unwrap(), "{name}");
        checked += 1;
    }
    checked
}

fn remove_matching(dir: &Path, extension: &str) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)) {
            fs::remove_file(entry.path()).unwrap();
        }
    }
}

fn check_validate_store_install(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "validate_store_install") {
        let name = golden["case"].as_str().unwrap();
        let w = World::new(parity);
        let fo4 = w.fx_game("fo4");
        let fnv = w.fx_game("fnv");
        let manifest = w.path("fx/steam/steamapps/appmanifest_377160.acf");
        match name {
            "missing_steam_api" => remove_prefixed(&fo4, "steam_api"),
            "missing_manifest" => fs::remove_file(&manifest).unwrap(),
            "manifest_other_install_dir" => fs::write(
                &manifest,
                b"\"AppState\"\r\n{\r\n\t\"appid\"\t\t\"377160\"\r\n\t\"installdir\"\t\t\"Somewhere Else\"\r\n}\r\n",
            )
            .unwrap(),
            "manifest_wrong_appid" => fs::write(
                &manifest,
                b"\"AppState\"\r\n{\r\n\t\"appid\"\t\t\"1\"\r\n\t\"installdir\"\t\t\"Fallout 4\"\r\n}\r\n",
            )
            .unwrap(),
            "fnv_missing_32bit_api" => remove_prefixed(&fnv, "steam_api"),
            "outside_steam_layout" => copy_tree(&fo4, &w.path("fx/plain/Fallout 4")),
            _ => {}
        }
        let path = PathBuf::from(w.real(golden["path"].as_str().unwrap()));
        let got = services::validate_store_install(golden["game"].as_str().unwrap(), &path).unwrap();
        assert_eq!(got.ok, golden["ok"].as_bool().unwrap(), "{name}: ok");
        assert_eq!(got.store.as_deref(), golden["store_label"].as_str(), "{name}: store");
        assert_eq!(w.norm(&got.message), golden["message"].as_str().unwrap(), "{name}: message");
        checked += 1;
    }
    checked
}

fn remove_prefixed(dir: &Path, prefix: &str) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with(prefix) {
            fs::remove_file(entry.path()).unwrap();
        }
    }
}

/// `roots_detected`, `detect_nothing` and `measure_fails` replay the capture's patched
/// `detect_game_path` / `_measure_space_usage` through `prepare_setup_with`.
fn check_prepare_setup(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "prepare_setup") {
        let name = golden["case"].as_str().unwrap();
        let Some(project) = PROJECTS.iter().find(|p| name.starts_with(&format!("{p}_"))) else { continue };
        let label = &name[project.len() + 1..];
        let (games, source_games, mod_name) = profile(project);
        let w = World::new(parity);
        let mut settings = w.settings();
        if matches!(label, "roots_detected" | "detect_nothing") {
            for game in games {
                settings.paths.insert((*game).into(), json!({"root_dir": "", "extracted_dir": ""}));
            }
        }
        match label {
            "no_data_dir" => {
                for game in source_games {
                    fs::remove_dir_all(w.fx_game(game).join("Data")).unwrap();
                }
            }
            "existing_output" => {
                w.put(&format!("app/extracted/{}/a/b.bin", source_games[0]), &[b'x'; 1000]);
                w.put(&format!("app/mods/{mod_name}/{mod_name} - Main.ba2"), &[b'x'; 4000]);
                w.put(&format!("app/mods/{mod_name}/loose/f.nif"), &[b'x'; 123]);
            }
            "configured" | "roots_detected" | "detect_nothing" | "measure_fails" => {}
            other => panic!("unknown variant {other}"),
        }
        let detect = |game: &str| (label == "roots_detected").then(|| w.fx_game(game).to_string_lossy().into_owned());
        let measure = || -> Result<DiskUsage, String> {
            if label == "measure_fails" { Err("scan failed".into()) } else { unreachable!() }
        };
        let got = if matches!(label, "roots_detected" | "detect_nothing" | "measure_fails") {
            let usage_ok = label != "measure_fails";
            let (prep, error) = if usage_ok {
                setup::prepare_setup_with(project, &settings, detect, || Ok(DiskUsage::default())).unwrap()
            } else {
                setup::prepare_setup_with(project, &settings, detect, measure).unwrap()
            };
            assert_eq!(error.as_deref(), golden["error"].as_str(), "{name}: error");
            prep
        } else {
            services::prepare_setup(project, &settings).unwrap()
        };
        let expected_games: Vec<&str> = golden["games"].as_array().unwrap().iter().map(|g| g.as_str().unwrap()).collect();
        assert_eq!(expected_games, games, "{name}: games");
        let roots: Vec<(String, String)> =
            got.game_roots.iter().map(|(g, p)| (g.clone(), w.norm(&p.to_string_lossy()))).collect();
        let expected_roots: Vec<(String, String)> = games
            .iter()
            .map(|g| ((*g).to_owned(), golden["game_roots"][*g].as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(roots, expected_roots, "{name}: game_roots");
        let expected_gb: std::collections::HashMap<&str, f64> = golden["estimated_extract_gb"]
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(game, row)| Some((game.as_str(), row[1].as_f64()?)))
            .collect();
        assert_eq!(got.estimated_extract_gb.len(), expected_gb.len(), "{name}: gb games {:?}", got.estimated_extract_gb);
        for (game, gb) in &expected_gb {
            assert!((got.estimated_extract_gb[*game] - gb).abs() < 1e-12, "{name}: {game} gb vs {gb}");
        }
        let usage = &golden["space_usage"];
        assert_eq!(
            (got.space_usage.extracted, got.space_usage.mod_output, got.space_usage.mod_ba2, got.space_usage.deployed_ba2),
            (usage["extracted"].as_u64().unwrap(), usage["mod_output"].as_u64().unwrap(), usage["ba2"].as_u64().unwrap(), 0),
            "{name}: space_usage"
        );
        checked += 1;
    }
    checked
}

fn seed_ownership(w: &World, settings: &mut ToolkitSettings, project: &str, label: &str) -> (String, PathBuf) {
    let (_, source_games, _) = profile(project);
    let game = source_games[0];
    let target = w.path(&format!("app/extracted/{game}"));
    if label != "owned_missing_dir" {
        w.put(&format!("app/extracted/{game}/a.bin"), &[b'x'; 100]);
    }
    if label != "not_owned" {
        let mut values = Map::from_iter([(project_key("app_owned_extracted_games", project), json!([game]))]);
        if label != "owned_no_recorded_path" {
            values.insert(
                project_key("app_owned_extracted_paths", project),
                json!({ game: target.to_string_lossy().replace('\\', "/") }),
            );
        }
        settings.set_workspace_settings("appalachia", values);
    }
    let configured =
        if label == "owned_but_other_dir_configured" { format!("{}/fx/extracted/{game}", w.root) } else { target.to_string_lossy().replace('\\', "/") };
    settings.set_game_extracted_dir(game, &configured).unwrap();
    (game.to_owned(), target)
}

fn check_reset(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "reset_project_extractions") {
        let name = golden["case"].as_str().unwrap();
        let Some(project) = PROJECTS.iter().copied().find(|p| name.starts_with(&format!("{p}_"))) else { continue };
        let label = &name[project.len() + 1..];
        let (games, _, _) = profile(project);
        let w = World::new(parity);
        let mut settings = w.settings();
        let seed_label = if label == "rerun_setup" { "owned_present" } else { label };
        let (game, target) = seed_ownership(&w, &mut settings, project, seed_label);

        services::reset_project_extractions(project, &mut settings).unwrap();

        if label == "rerun_setup" {
            // `_rerun_setup` then blanks every source game's extracted_dir; `confirm.rs` owns that step.
            for source in golden["source_games_reset"].as_array().unwrap() {
                settings.set_game_extracted_dir(source.as_str().unwrap(), "").unwrap();
            }
            let expected = golden["extracted_dirs_after"].as_object().unwrap();
            for g in games {
                assert_eq!(w.norm(&game_path(&settings, g, "extracted_dir")), expected[*g].as_str().unwrap(), "{name}: {g}");
            }
        } else {
            assert_eq!(
                w.norm(&game_path(&settings, &game, "extracted_dir")),
                golden["extracted_dir_after"].as_str().unwrap(),
                "{name}: extracted_dir_after"
            );
        }
        assert_eq!(target.exists(), golden["target_exists_after"].as_bool().unwrap(), "{name}: target_exists_after");

        let final_write = golden["settings_writes"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|row| row[0] == "set_workspace_settings" && row[2].get(project_key("app_owned_extracted_games", project)).is_some())
            .unwrap();
        for base in ["app_owned_extracted_games", "app_owned_extracted_paths"] {
            let key = project_key(base, project);
            assert_eq!(norm_value(&w, &workspace_value(&settings, &key)), final_write[2][&key], "{name}: {key}");
        }
        checked += 1;
    }
    checked
}

fn check_record(parity: &Path) -> usize {
    let mut checked = 0;
    for golden in cases(parity, "record_app_owned_extraction") {
        let name = golden["case"].as_str().unwrap();
        let Some(project) = PROJECTS.iter().find(|p| name.starts_with(&format!("{p}_"))) else { continue };
        let rest = &name[project.len() + 1..];
        let (label, existing) = match rest.strip_suffix("_with_existing") {
            Some(label) => (label, true),
            None => (rest.strip_suffix("_fresh").unwrap(), false),
        };
        let (games, source_games, _) = profile(project);
        let w = World::new(parity);
        let mut settings = w.settings();
        if existing {
            settings.set_workspace_settings(
                "appalachia",
                Map::from_iter([
                    (project_key("app_owned_extracted_games", project), json!(["zzz_old"])),
                    (project_key("app_owned_extracted_paths", project), json!({"zzz_old": "old/path"})),
                ]),
            );
        }
        let source = source_games[0];
        let results: Vec<&str> = match label {
            "one_source_game" => vec![source],
            "non_source_game_ignored" => vec!["fo4"],
            "source_and_non_source" => vec![source, "fo4"],
            "nothing" => vec![],
            other => panic!("unknown variant {other}"),
        };
        for game in results {
            services::record_app_owned_extraction(project, &mut settings, game, &w.path(&format!("app/extracted/{game}"))).unwrap();
        }

        let expected_dirs = golden["extracted_dirs"].as_object().unwrap();
        for g in games {
            assert_eq!(w.norm(&game_path(&settings, g, "extracted_dir")), expected_dirs[*g].as_str().unwrap(), "{name}: {g}");
        }
        let mut owned: Vec<Value> = workspace_value(&settings, &project_key("app_owned_extracted_games", project))
            .as_array()
            .cloned()
            .unwrap_or_default();
        owned.sort_by_key(|v| v.as_str().unwrap().to_owned());
        assert_eq!(Value::Array(owned), golden["ownership_owned_games"], "{name}: owned games");
        let paths = match workspace_value(&settings, &project_key("app_owned_extracted_paths", project)) {
            Value::Null => json!({}),
            other => norm_value(&w, &other),
        };
        assert_eq!(paths, golden["ownership_owned_paths"], "{name}: owned paths");
        checked += 1;
    }
    checked
}

type TreeRow = (String, u64, String);

fn tree_rows(base: &Path) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    let mut pending = vec![base.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if entry.file_type().unwrap().is_dir() {
                pending.push(entry.path());
                continue;
            }
            let rel = entry.path().strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if rel.contains("manifest") {
                continue;
            }
            let data = fs::read(entry.path()).unwrap();
            rows.push((rel, data.len() as u64, blake3::hash(&data).to_hex().to_string()));
        }
    }
    rows.sort_by_key(|row| row.0.to_lowercase());
    rows
}

fn golden_tree(golden: &Value) -> Vec<TreeRow> {
    golden["tree"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["path"].as_str().unwrap().to_owned(), row["size"].as_u64().unwrap(), row["blake3"].as_str().unwrap().to_owned()))
        .collect()
}

fn pack_game_archive(w: &World, game: &str, files: &[(&str, &[u8])], name: &str, format: &str) {
    let source = w.path(&format!("pack_src/{game}_{name}"));
    for (relative, data) in files {
        let path = source.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    let install = w.fx_game(game);
    let prefix = install.file_name().unwrap().to_string_lossy().split(' ').next().unwrap().to_owned();
    let out = install.join("Data").join(format!("{prefix} - {name}.ba2"));
    bsarchive_native::pack::pack_archive(&source, &out, format, false, 0, false, None, None, Default::default()).unwrap();
}

fn base_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("Meshes/a.nif", b"nif a".repeat(20)),
        ("Meshes/sub/b.nif", b"nif b".repeat(20)),
        ("Scripts/c.pex", b"pex".repeat(20)),
    ]
}

fn pack_base(w: &World, game: &str, name: &str, format: &str) {
    let files = base_files();
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, d)| (*p, d.as_slice())).collect();
    pack_game_archive(w, game, &refs, name, format);
}

fn wait_done(handle: &services::ExtractHandle) {
    let started = Instant::now();
    while !handle.done() {
        assert!(started.elapsed() < Duration::from_secs(60), "extraction did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn mask_times(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if key.contains("mtime") || key == "extracted_at" {
                    *entry = json!("<T>");
                } else {
                    mask_times(entry);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(mask_times),
        _ => {}
    }
}

fn check_extract_games(parity: &Path) -> usize {
    let mut checked = 0;
    let names_in_parens = Regex::new(r"\([^()]*\(\+\d+ more\)\)").unwrap();
    for golden in cases(parity, "extract_games") {
        let name = golden["case"].as_str().unwrap();
        let w = World::new(parity);
        let direct = name.starts_with("direct_");
        let games: Vec<String> = if direct {
            vec!["fo4".into()]
        } else {
            golden["games"].as_array().unwrap().iter().map(|g| g.as_str().unwrap().to_owned()).collect()
        };
        if !(direct || name == "fake_stub_archives_are_reported_unsupported") {
            for game in &games {
                if game_rel(game).is_some() {
                    remove_matching(&w.fx_game(game).join("Data"), "ba2");
                    remove_matching(&w.fx_game(game).join("Data"), "bsa");
                }
            }
        }
        if direct {
            remove_matching(&w.fx_game("fo4").join("Data"), "ba2");
        }
        match name {
            "single_game_default_dir" | "single_game_chosen_dir" => pack_base(&w, "fo4", "Main", "fo4"),
            "two_archives_update_phases" => {
                pack_base(&w, "fo4", "Main", "fo4");
                pack_game_archive(&w, "fo4", &[("Meshes/new.nif", b"n")], "Main2", "fo4");
            }
            "fo76_ba2_v1" => pack_base(&w, "fo76", "Main", "fo76"),
            "two_games" => {
                pack_base(&w, "fo4", "Main", "fo4");
                pack_game_archive(&w, "fo76", &[("Meshes/x.nif", b"x")], "Main", "fo76");
            }
            "no_data_dir" => fs::remove_dir_all(w.fx_game("fo4").join("Data")).unwrap(),
            "corrupt_archive" => w.put(&format!("fx/{}/Data/Fallout - Broken.ba2", game_rel("fo4").unwrap()), b"not an archive at all"),
            "no_archives" | "unknown_game_skipped" | "fake_stub_archives_are_reported_unsupported" => {}
            _ if direct => pack_base(&w, "fo4", "Main", "fo4"),
            other => panic!("unknown case {other}"),
        }

        let chosen = name == "single_game_chosen_dir";
        let out_for = |game: &str| -> PathBuf {
            if direct {
                w.path("pref_out")
            } else if chosen {
                w.path(&format!("chosen/{game}"))
            } else {
                w.path(&format!("extract_out/{game}"))
            }
        };
        if direct {
            fs::create_dir_all(w.path("pref_out")).unwrap();
        }
        let smart = golden["smart"].as_bool().unwrap_or(false);
        let jobs: Vec<ExtractJob> = games
            .iter()
            .map(|game| ExtractJob { game: game.clone(), root: w.fx_game(game), out_dir: out_for(game), smart })
            .collect();
        let runs = if name == "direct_smart_skipped" { 2 } else { 1 };
        let mut handle = None;
        let mut recorded = 0;
        for _ in 0..runs {
            let started = services::extract_games(&jobs).unwrap();
            wait_done(&started);
            // The goldens' `settings_writes` are one `set_game_extracted_dir` per finished game.
            recorded += started.results().iter().filter(|r| r.ok && r.out_dir == out_for(&r.game)).count();
            handle = Some(started);
        }
        let handle = handle.unwrap();

        if direct {
            assert_eq!(tree_rows(&w.path("pref_out")), golden_tree(&golden), "{name}: tree");
            let writes = golden["settings_writes"].as_array().unwrap();
            assert!(writes.iter().all(|row| row[0] == "set_game_extracted_dir" && row[1] == "fo4"), "{name}: writes");
            assert_eq!(recorded, writes.len(), "{name}: settings writes");
            checked += 1;
            continue;
        }
        assert_eq!(handle.progress(), golden["progress"].as_f64().unwrap() as f32, "{name}: progress");
        assert_eq!(handle.status(), golden["status"].as_str().unwrap(), "{name}: status");
        let error = handle.error().unwrap_or_default();
        let error = names_in_parens.replace_all(&error, "(<names>)").into_owned();
        let golden_error = golden["error"].as_str().unwrap();
        if name == "fake_stub_archives_are_reported_unsupported" {
            assert!(error.starts_with("Fallout 4: 5 of 5 archive(s) failed to extract"), "{name}: error {error}");
            assert_eq!(error, golden_error, "{name}: error");
        } else {
            assert_eq!(error, golden_error, "{name}: error");
        }
        let results: Map<String, Value> = handle
            .results()
            .into_iter()
            .filter(|r| r.ok)
            .map(|r| (r.game, json!(w.norm(&r.out_dir.to_string_lossy()))))
            .collect();
        assert_eq!(Value::Object(results), golden["results"], "{name}: results");
        let base = if chosen { w.path("chosen") } else { w.path("extract_out") };
        assert_eq!(tree_rows(&base), golden_tree(&golden), "{name}: tree");

        for (key, file) in golden["manifest_files"].as_object().unwrap() {
            let mut actual = read_json(&base.join(key));
            mask_times(&mut actual);
            let mut expected = read_json(&parity.join("b8/cases/services").join(file.as_str().unwrap()));
            mask_times(&mut expected);
            assert_eq!(norm_value(&w, &actual), expected, "{name}: manifest {key}");
        }
        checked += 1;
    }
    checked
}

#[test]
fn setup_services_equal_the_baseline() {
    let Some(parity) = regen_common::parity_dir() else {
        eprintln!("setup services not compared: MK_PARITY_DIR unset");
        return;
    };
    let game_path = check_validate_game_path(&parity);
    let store = check_validate_store_install(&parity);
    let prepare = check_prepare_setup(&parity);
    let reset = check_reset(&parity);
    let record = check_record(&parity);
    let extract = check_extract_games(&parity);
    eprintln!(
        "services equal: validate_game_path {game_path}, validate_store_install {store}, prepare_setup {prepare}, \
         reset_project_extractions {reset}, record_app_owned_extraction {record}, extract_games {extract}"
    );
    assert_eq!(
        (game_path, store, prepare, reset, record, extract),
        (44, 14, 24, 24, 32, 13),
        "case counts (the skipped ones need patched callees)"
    );
}
