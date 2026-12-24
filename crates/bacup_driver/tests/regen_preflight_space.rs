//! Disk usage is always injected; no real drive is queried.

mod regen_common;

use std::io;
use std::path::{Path, PathBuf};

use bacup_driver::api::{DiskUsage, PairId, SpaceVolume};
use bacup_driver::real_driver::preflight::{required_games, run_preflight};
use bacup_driver::real_driver::space::{
    DiskStats, SpacePlan, check_space, disk_space_archive_root, disk_usage_walk_up, mod_archive_sizes, project_disk_space,
    scan_disk_usage, space_estimates, volume_key,
};
use bacup_driver::system::input_preflight::{PreflightProbes, ScanPaths};
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};

const GIB: u64 = 1 << 30;
const STEAM: &str = "steam/steamapps/common";

fn cases_dir(group: &str) -> Option<PathBuf> {
    let dir = regen_common::parity_dir()?.join("b8").join("cases").join(group);
    dir.is_dir().then_some(dir)
}

fn fixture_dir() -> Option<PathBuf> {
    let dir = regen_common::parity_dir()?.join("b8").join("fixture").join("tg3");
    dir.is_dir().then_some(dir)
}

fn golden(dir: &Path, name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join(format!("{name}.json"))).expect("golden file")).expect("golden json")
}

fn golden_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("golden dir")
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".json").map(str::to_string))
        .collect();
    names.sort();
    names
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from).into_iter().flatten() {
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
        } else {
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn norm_text(text: &str, root: &Path) -> String {
    let root_text = root.to_string_lossy().to_string();
    let mut out = text.replace(&root_text, "<ROOT>").replace(&root_text.replace('\\', "/"), "<ROOT>");
    if out.contains("<ROOT>") {
        out = out.replace('\\', "/");
    }
    out
}

fn norm_value(value: Value, root: &Path) -> Value {
    match value {
        Value::String(s) => Value::String(norm_text(&s, root)),
        Value::Array(items) => Value::Array(items.into_iter().map(|v| norm_value(v, root)).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, norm_value(v, root))).collect()),
        other => other,
    }
}

fn report(failures: &[String], group: &str, total: usize) {
    assert!(failures.is_empty(), "{group}: {} of {total} cases differ:\n{}", failures.len(), failures.join("\n---\n"));
    println!("{group}: {total} cases equal");
}

struct Probes {
    bundled_corpus: bool,
}

impl PreflightProbes for Probes {
    fn bundled_fo4_papyrus_corpus_available(&self) -> bool {
        self.bundled_corpus
    }

    fn fo4_archives_hold_scripts(&self, _: &Path, _: &[String]) -> bool {
        false
    }
}

struct Case {
    pair: PairId,
    catalog: bool,
    corpus: bool,
    mutate: Box<dyn Fn(&Path)>,
}

fn rm(fx: &Path, rel: &str) {
    let path = fx.join(rel);
    if path.is_dir() {
        std::fs::remove_dir_all(path).unwrap();
    } else if path.exists() {
        std::fs::remove_file(path).unwrap();
    }
}

fn rm_steam_api(fx: &Path, game_rel: &str) {
    for entry in std::fs::read_dir(fx.join(game_rel)).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("steam_api") {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
}

fn build_catalog(fx: &Path, path: &Path) {
    let rows: Value = serde_json::from_slice(&std::fs::read(fx.join("catalog_rows.json")).unwrap()).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute("CREATE TABLE archives (name TEXT, content_pack TEXT, required INTEGER, priority INTEGER)", []).unwrap();
    for row in rows.as_array().unwrap() {
        db.execute(
            "INSERT INTO archives VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![row["name"].as_str(), row["content_pack"].as_str(), row["required"].as_i64(), row["priority"].as_i64()],
        )
        .unwrap();
    }
}

fn gog_install(fx: &Path, game_rel: &str) {
    let install = fx.join(game_rel);
    let gog_root = fx.join("gog").join(install.file_name().unwrap());
    copy_tree(&install, &gog_root);
    for entry in std::fs::read_dir(&gog_root).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("steam_api") {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    std::fs::write(
        gog_root.join("goggame-1.info"),
        json!({"gameId": "1", "name": "Fallout 4", "playTasks": [{"isPrimary": true, "path": "Fallout4.exe", "type": "FileTask"}]}).to_string(),
    )
    .unwrap();
    std::fs::remove_dir_all(&install).unwrap();
    std::fs::rename(&gog_root, &install).unwrap();
}

fn case(pair: PairId, mutate: impl Fn(&Path) + 'static) -> Case {
    Case { pair, catalog: true, corpus: true, mutate: Box::new(mutate) }
}

fn preflight_cases() -> Vec<(&'static str, Case)> {
    let fo4 = format!("{STEAM}/Fallout 4");
    let fo76 = format!("{STEAM}/Fallout76");
    let d = PairId::Fo76Fo4;
    let none = |_: &Path| {};
    let mut cases: Vec<(&'static str, Case)> = Vec::new();
    let mut add = |name, c: Case| cases.push((name, c));
    add("default_complete", case(d, none));
    add("default_complete_no_catalog", Case { catalog: false, ..case(d, none) });
    add("default_playtest_source_without_pts_files", case(d, none));
    add("default_cached_report_is_not_refreshed", case(d, none));
    {
        let fo4 = fo4.clone();
        add(
            "default_catalog_dlc_missing_required_and_optional",
            case(d, move |fx| {
                rm(fx, &format!("{fo4}/Data/DLCRobot - Main.ba2"));
                rm(fx, &format!("{fo4}/Data/DLCCoast - Main.ba2"));
            }),
        );
    }
    {
        let fo76 = fo76.clone();
        add("default_no_source_plugin", case(d, move |fx| rm(fx, &format!("{fo76}/Data/SeventySix.esm"))));
    }
    {
        let fo76 = fo76.clone();
        add(
            "default_source_plugin_lowercase_name",
            case(d, move |fx| {
                rm(fx, &format!("{fo76}/Data/SeventySix.esm"));
                std::fs::write(fx.join(&fo76).join("Data").join("seventysix.esm"), b"TES4").unwrap();
            }),
        );
    }
    add("default_no_extracted_dir", case(d, |fx| rm(fx, "extracted/fo76")));
    add("default_no_btos", case(d, |fx| rm(fx, "extracted/fo76/Meshes/Terrain/Appalachia/Objects")));
    add(
        "default_btos_wrong_extension",
        case(d, |fx| {
            rm(fx, "extracted/fo76/Meshes/Terrain/Appalachia/Objects");
            let objects = fx.join("extracted/fo76/Meshes/Terrain/Appalachia/Objects");
            std::fs::create_dir_all(&objects).unwrap();
            std::fs::write(objects.join("a.nif"), b"x").unwrap();
        }),
    );
    add(
        "default_btos_lowercase_dirs",
        case(d, |fx| {
            let ext = fx.join("extracted/fo76");
            std::fs::rename(ext.join("Meshes"), ext.join("meshes_tmp")).unwrap();
            std::fs::rename(ext.join("meshes_tmp/Terrain"), ext.join("meshes_tmp/terrain")).unwrap();
            std::fs::rename(ext.join("meshes_tmp"), ext.join("meshes")).unwrap();
        }),
    );
    {
        let fo4 = fo4.clone();
        add("default_no_fo4_data", case(d, move |fx| rm(fx, &format!("{fo4}/Data"))));
    }
    {
        let fo4 = fo4.clone();
        add("default_no_fallout4_esm", case(d, move |fx| rm(fx, &format!("{fo4}/Data/Fallout4.esm"))));
    }
    {
        let fo4 = fo4.clone();
        add(
            "default_no_papyrus_anchors_no_bundled_corpus",
            Case { catalog: false, corpus: false, ..case(d, move |fx| rm(fx, &format!("{fo4}/Data/Scripts"))) },
        );
    }
    {
        let fo4 = fo4.clone();
        add(
            "default_no_papyrus_anchors_bundled_corpus_present",
            Case { catalog: false, ..case(d, move |fx| rm(fx, &format!("{fo4}/Data/Scripts"))) },
        );
    }
    {
        let fo4 = fo4.clone();
        add(
            "default_partial_papyrus_anchors",
            Case { catalog: false, corpus: false, ..case(d, move |fx| rm(fx, &format!("{fo4}/Data/Scripts/Form.pex"))) },
        );
    }
    {
        let (fo4, fo76) = (fo4.clone(), fo76.clone());
        add(
            "default_everything_missing",
            case(d, move |fx| {
                rm(fx, "extracted/fo76");
                rm(fx, &format!("{fo76}/Data/SeventySix.esm"));
                rm(fx, &format!("{fo4}/Data"));
            }),
        );
    }
    for (project, pair, game) in [
        // Golden case names keep the goldens' `wasteland` project; its FNV half is fnv:fo4.
        ("wasteland", PairId::FnvFo4, "fnv"),
        ("north", PairId::SkyrimSeFo4, "skyrimse"),
        ("stars", PairId::StarfieldFo4, "starfield"),
    ] {
        let name_ok: &'static str = Box::leak(format!("{project}_extracted_ok").into_boxed_str());
        let name_missing: &'static str = Box::leak(format!("{project}_extracted_missing").into_boxed_str());
        add(name_ok, case(pair, none));
        add(name_missing, case(pair, move |fx| rm(fx, &format!("extracted/{game}"))));
    }
    // The goldens' combined pair needed both extracted dirs; each split pair needs only its own.
    add(
        "wasteland_both_extracted_missing",
        case(PairId::FnvFo4, |fx| {
            rm(fx, "extracted/fnv");
            rm(fx, "extracted/fo3");
        }),
    );
    {
        let fo76 = fo76.clone();
        add("store_fo76_missing_steam_api", case(d, move |fx| rm_steam_api(fx, &fo76)));
    }
    add("store_fo4_missing_manifest", case(d, |fx| rm(fx, "steam/steamapps/appmanifest_377160.acf")));
    add(
        "store_fo4_wrong_manifest_install_dir",
        case(d, |fx| {
            let manifest = fx.join("steam/steamapps/appmanifest_377160.acf");
            let text = std::fs::read(&manifest).unwrap();
            let text = String::from_utf8(text).unwrap().replace("Fallout 4", "Elsewhere");
            std::fs::write(manifest, text).unwrap();
        }),
    );
    {
        let fo4 = fo4.clone();
        add(
            "store_fo4_not_in_steam_layout",
            case(d, move |fx| std::fs::rename(fx.join(&fo4), fx.join("loose_fo4")).unwrap()),
        );
    }
    {
        let fo4 = fo4.clone();
        add(
            "store_both_fail_wasteland",
            case(PairId::FnvFo4, move |fx| {
                rm_steam_api(fx, &fo4);
                rm_steam_api(fx, &format!("{STEAM}/Fallout New Vegas"));
            }),
        );
    }
    add("store_fo3_missing_grafted_wasteland", case(PairId::Fo3Fo4, |fx| rm(fx, &format!("{STEAM}/Fallout 3 goty"))));
    {
        let fo4 = fo4.clone();
        add("store_gog_install_fo4", case(d, move |fx| gog_install(fx, &fo4)));
    }
    cases
}

fn settings_for(fx: &Path, settings_file: &Path) -> ToolkitSettings {
    let mut settings = ToolkitSettings::from_path(settings_file, settings_file.with_file_name("editor.json"));
    for (game, rel) in [
        ("fo4", "Fallout 4"),
        ("fo76", "Fallout76"),
        ("fnv", "Fallout New Vegas"),
        ("fo3", "Fallout 3 goty"),
        ("skyrimse", "Skyrim Special Edition"),
        ("starfield", "Starfield"),
    ] {
        settings.set_game_root_dir(game, &fx.join(STEAM).join(rel).to_string_lossy()).unwrap();
        settings.set_game_extracted_dir(game, &fx.join("extracted").join(game).to_string_lossy()).unwrap();
    }
    settings
}

fn preflight_record(name: &str, case: &Case, fixture: &Path, root: &Path) -> Value {
    let fx = root.join("fx");
    copy_tree(fixture, &fx);
    (case.mutate)(&fx);
    let catalog = root.join("app/cache/conversion/fo4_target_assets.sqlite3");
    if case.catalog {
        build_catalog(&fx, &catalog);
    }
    let fo4_root = fx.join(STEAM).join("Fallout 4");
    let scan = ScanPaths {
        source_data_dir: fx.join(STEAM).join("Fallout76").join("Data"),
        source_extracted_dir: fx.join("extracted/fo76"),
        source_archives: false,
        target_data_dir: fo4_root.join("Data"),
        target_extracted_dir: fx.join("extracted/fo4"),
    };
    let settings = settings_for(&fx, &root.join("settings.json"));
    let result = run_preflight(&settings, case.pair, &scan, &Probes { bundled_corpus: case.corpus });
    let missing = |items: &[bacup_driver::api::MissingInput]| -> Vec<Value> {
        items
            .iter()
            .map(|m| json!({"label": m.label, "checked_path": m.checked_path, "fix_hint": m.fix_hint}))
            .collect()
    };
    let stores_ok = result.store_installs.iter().all(|s| s.ok);
    let first_failure = result.store_installs.iter().find(|s| !s.ok).map(|s| s.message.clone());
    let record = json!({
        "case": name,
        "pair": case.pair.as_str(),
        "required_missing": missing(&result.required_missing),
        "optional_missing": missing(&result.optional_missing),
        "report_ok": result.required_missing.is_empty(),
        "store_installs": result.store_installs.iter().map(|s| json!({
            "game": s.game, "ok": s.ok, "store": s.store, "message": s.message,
        })).collect::<Vec<_>>(),
        "store_installs_ok": stores_ok,
        "required_games": required_games(case.pair),
        "can_convert": stores_ok,
        "require_store_installs": first_failure,
    });
    norm_value(record, root)
}

/// The golden minus what `PreflightResult` cannot carry: the goldens' raw store token, its
/// `local_install_valid` flag, and the second (cached) call of the cache case.
fn preflight_expected(mut golden: Value) -> Value {
    let object = golden.as_object_mut().unwrap();
    object.remove("second_call_same_object_cached");
    object.remove("second_call_required_missing");
    for store in object["store_installs"].as_array_mut().unwrap() {
        let store = store.as_object_mut().unwrap();
        store.remove("baseline_store");
        store.remove("local_install_valid");
    }
    golden
}

#[test]
fn preflight_cases_equal() {
    let (Some(dir), Some(fixture)) = (cases_dir("preflight"), fixture_dir()) else {
        eprintln!("skip: MK_PARITY_DIR not set");
        return;
    };
    let cases = preflight_cases();
    let mut failures = Vec::new();
    for (name, case) in &cases {
        let tmp = tempfile::tempdir().unwrap();
        let actual = preflight_record(name, case, &fixture, tmp.path());
        let expected = preflight_expected(golden(&dir, name));
        if actual != expected {
            failures.push(format!("{name}\nexpected {}\nactual   {}", expected, actual));
        }
    }
    assert_eq!(cases.len(), golden_names(&dir).len(), "every golden has a case");
    report(&failures, "preflight", cases.len());
}

fn volume_value(volume: &SpaceVolume, root_drive: &str, root: &Path) -> Value {
    let free_raw = volume.free_bytes.map_or(-1i128, i128::from);
    let fill = match volume.free_bytes {
        Some(free) if volume.total_bytes > 0 => {
            let used = i128::from(volume.total_bytes) - i128::from(free) + i128::from(volume.required_bytes);
            (used as f64 / volume.total_bytes as f64).clamp(0.0, 1.0)
        }
        _ => 0.0,
    };
    norm_value(
        json!({
            "key": if volume.key == root_drive { "<ROOTDRIVE>" } else { volume.key.as_str() },
            "path": volume.path.to_string_lossy(),
            "labels": volume.labels,
            "required_bytes": volume.required_bytes,
            "total_bytes": volume.total_bytes,
            "free_bytes_raw": free_raw as i64,
            "free_bytes": volume.free_bytes,
            "insufficient": volume.insufficient(),
            "unavailable": volume.free_bytes.is_none(),
            "space_level": format!("{:?}", volume.level()).to_lowercase(),
            "projected_fill_fraction": fill,
        }),
        root,
    )
}

fn volumes_value(volumes: &[SpaceVolume], root: &Path) -> Value {
    let drive = volume_key(&root.join("x"));
    Value::Array(volumes.iter().map(|v| volume_value(v, &drive, root)).collect())
}

/// `{prefix: (total, free)}` looked up by normcase(abspath) prefix, in table order.
fn fake_usage(table: Vec<(String, Option<(u64, u64)>)>) -> impl Fn(&Path) -> io::Result<Option<DiskStats>> {
    move |path| {
        let text = std::path::absolute(path).unwrap().to_string_lossy().replace('/', "\\").to_lowercase();
        for (prefix, value) in &table {
            if text.starts_with(&prefix.to_lowercase()) {
                return Ok(value.map(|(total, free)| DiskStats { total, free }));
            }
        }
        Ok(None)
    }
}

fn gib_pair(value: &Value) -> Option<(u64, u64)> {
    value.as_array().map(|pair| (pair[0].as_u64().unwrap() * GIB, pair[1].as_u64().unwrap() * GIB))
}

fn put_archives(base: &Path, files: &Value) {
    std::fs::create_dir_all(base).unwrap();
    for (name, size) in files.as_object().unwrap() {
        std::fs::write(base.join(name), vec![b'x'; size.as_u64().unwrap() as usize]).unwrap();
    }
}

fn check(failures: &mut Vec<String>, name: &str, expected: Value, actual: Value) {
    if expected != actual {
        failures.push(format!("{name}\nexpected {expected}\nactual   {actual}"));
    }
}

fn space_golden_group(dir: &Path, prefix: &str) -> Vec<String> {
    golden_names(dir).into_iter().filter(|n| n.starts_with(prefix)).collect()
}

#[test]
fn space_cases_equal() {
    let (Some(dir), Some(fixture)) = (cases_dir("space"), fixture_dir()) else {
        eprintln!("skip: MK_PARITY_DIR not set");
        return;
    };
    let mut failures = Vec::new();
    let mut count = 0;

    type Table = Vec<(&'static str, Option<(u64, u64)>)>;
    let tables: Vec<(&str, Table)> = vec![
        ("pure_same_volume", vec![("z:", Some((2000 * GIB, 900 * GIB)))]),
        ("pure_two_volumes", vec![("z:", Some((2000 * GIB, 900 * GIB))), ("y:", Some((1000 * GIB, 100 * GIB)))]),
        ("pure_red", vec![("z:", Some((1000 * GIB, 100 * GIB)))]),
        ("pure_yellow_headroom_floor", vec![("z:", Some((1000 * GIB, 125 * GIB))), ("y:", Some((1000 * GIB, 75 * GIB)))]),
        ("pure_yellow_quarter", vec![("z:", Some((4000 * GIB, 195 * GIB + 50 * GIB)))]),
        ("pure_unavailable", vec![("z:", None), ("y:", Some((1000 * GIB, 900 * GIB)))]),
        ("pure_exact_fit", vec![("z:", Some((1000 * GIB, 120 * GIB))), ("y:", Some((1000 * GIB, 60 * GIB)))]),
        ("pure_zero_total", vec![("z:", Some((0, 0)))]),
    ];
    let probe_root = tempfile::tempdir().unwrap();
    for (name, table) in tables {
        let g = golden(&dir, &format!("project_{name}"));
        let usage = fake_usage(table.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let volumes = project_disk_space(
            Path::new(g["output_root"].as_str().unwrap()),
            Path::new(g["archive_root"].as_str().unwrap()),
            g["loose_bytes"].as_u64().unwrap(),
            g["packed_bytes"].as_u64().unwrap(),
            &usage,
        )
        .unwrap();
        check(&mut failures, name, g["volumes"].clone(), volumes_value(&volumes, probe_root.path()));
        count += 1;
    }
    {
        let g = golden(&dir, "project_custom_estimates");
        let usage = fake_usage(vec![("z:".into(), Some((100, 50))), ("y:".into(), Some((100, 10)))]);
        let volumes = project_disk_space(Path::new("Z:/a"), Path::new("Y:/b"), 5, 7, &usage).unwrap();
        check(&mut failures, "project_custom_estimates", g["volumes"].clone(), volumes_value(&volumes, probe_root.path()));
        count += 1;
    }
    {
        let root = tempfile::tempdir().unwrap();
        let queried = std::cell::RefCell::new(None);
        let query = |path: &Path| {
            *queried.borrow_mut() = Some(path.to_path_buf());
            Ok(DiskStats { total: 1, free: 1 })
        };
        let usage = disk_usage_walk_up(&root.path().join("does/not/exist"), &query).unwrap();
        let actual = json!({
            "returned_usage_for_existing_parent": usage.is_some(),
            "keys_root_volume": queried.borrow().as_deref().map(volume_key) == Some(volume_key(&root.path().join("x"))),
        });
        let walked_to_root = queried.borrow().as_deref().map(|p| p.to_path_buf()) == Some(std::path::absolute(root.path()).unwrap());
        assert!(walked_to_root, "walks up to the first existing parent");
        check(&mut failures, "disk_usage_for_target_walks_up", golden(&dir, "disk_usage_for_target_walks_up"), actual);
        count += 1;
    }

    for name in space_golden_group(&dir, "mod_archive_sizes_") {
        let g = golden(&dir, &name);
        let root = tempfile::tempdir().unwrap();
        let sizes = if name == "mod_archive_sizes_alias_root" {
            let shared = root.path().join("shared");
            put_archives(&shared, &json!({"SeventySix - Main.ba2": 321}));
            mod_archive_sizes(&shared, &shared.join("..").join("shared"), "SeventySix")
        } else {
            let output_root = root.path().join("work").join("SeventySix");
            put_archives(&output_root, &g["output_files"]);
            let deploy_root = if g["deploy_files"].is_null() {
                output_root.clone()
            } else {
                let deploy_root = root.path().join("deploy").join("Data");
                put_archives(&deploy_root, &g["deploy_files"]);
                deploy_root
            };
            mod_archive_sizes(&output_root, &deploy_root, "SeventySix")
        };
        check(&mut failures, &name, g["returned"].clone(), json!([sizes.0, sizes.1]));
        count += 1;
    }

    {
        let g = golden(&dir, "space_estimates");
        // Listed delta: the goldens' combined FNV+FO3 rows are gone; the split pairs share its allowance.
        let baseline_pair = concat!("fnvfo3", ":fo4");
        let expected: Vec<Value> = g["rows"].as_array().unwrap().iter().filter(|row| row["pair"] != baseline_pair).cloned().collect();
        let pairs = ["fo76:fo4", "skyrimse:fo4", "starfield:fo4"];
        let mut rows = Vec::new();
        for pair in pairs {
            for native in [false, true] {
                for upgrade in [false, true] {
                    let (loose, packed) = space_estimates(pair.parse().unwrap(), native, upgrade).unwrap();
                    rows.push(json!({
                        "pair": pair, "native_assets": native, "upgrade_fo4_materials": upgrade,
                        "space_estimates": [loose, packed],
                    }));
                }
            }
        }
        check(&mut failures, "space_estimates", Value::Array(expected), Value::Array(rows));
        let (fnv, fo3) = (space_estimates(PairId::FnvFo4, false, false).unwrap(), space_estimates(PairId::Fo3Fo4, false, false).unwrap());
        assert_eq!((fnv.0 + fo3.0, fnv.1 + fo3.1), (25 << 30, 10 << 30));
        assert!(space_estimates(PairId::Fo4Starfield, false, false).is_ok());
        count += 1;
    }

    for name in space_golden_group(&dir, "target_") {
        let g = golden(&dir, &name);
        let root = tempfile::tempdir().unwrap();
        let output_root = root.path().join("app/mods/SeventySix");
        let location = g["install_location"].as_str().unwrap();
        let archive_expected = PathBuf::from(g["archive_root"].as_str().unwrap().replace("<ROOT>", &root.path().to_string_lossy()));
        let deploy_root = if location == "none" { root.path().join("fx/unused") } else { archive_expected.clone() };
        let (deploy, direct, loose) = match g["options"].as_object() {
            Some(options) => (
                options["deploy"].as_bool().unwrap(),
                options["direct_deploy_archives"].as_bool().unwrap(),
                options["deploy_loose"].as_bool().unwrap(),
            ),
            None => (location != "none", true, false),
        };
        let archive_root = disk_space_archive_root(&output_root, &deploy_root, deploy, direct, loose);
        let actual = json!({
            "archive_root": norm_text(&archive_root.to_string_lossy(), root.path()),
            "output_root": norm_text(&output_root.to_string_lossy(), root.path()),
        });
        check(&mut failures, &name, json!({"archive_root": g["archive_root"], "output_root": g["output_root"]}), actual);
        count += 1;
    }

    for name in space_golden_group(&dir, "worker_") {
        let g = golden(&dir, &name);
        let scenario = &g["scenario"];
        let root = tempfile::tempdir().unwrap();
        let root_text = root.path().to_string_lossy().to_string();
        let location = scenario["location"].as_str().unwrap();
        let output_root = PathBuf::from(g["volumes"][0]["path"].as_str().unwrap().replace("<ROOT>", &root_text));
        let archive_root = if location == "none" { output_root.clone() } else { PathBuf::from(scenario["install_drive"].as_str().unwrap()) };
        let pair: PairId = scenario.get("pair").and_then(Value::as_str).unwrap_or("fo76:fo4").parse().unwrap();
        let (loose_estimate, packed_estimate) = space_estimates(
            pair,
            scenario.get("native").and_then(Value::as_bool).unwrap_or(false),
            scenario.get("upgrade").and_then(Value::as_bool).unwrap_or(false),
        )
        .unwrap();
        let plan = SpacePlan {
            output_root,
            deploy_root: archive_root.clone(),
            archive_root,
            mod_name: "SeventySix".into(),
            loose_estimate,
            packed_estimate,
        };
        let table: Vec<(String, Option<(u64, u64)>)> = scenario["table_gib"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| {
                let prefix = if key == "@root" { root_text.replace('/', "\\") } else { key.clone() };
                (prefix, gib_pair(value))
            })
            .collect();
        let healthy = fake_usage(table);
        let scan_override = scenario.get("summary").map(|summary| DiskUsage {
            extracted: summary["extracted"].as_u64().unwrap(),
            mod_output: summary["mod_output"].as_u64().unwrap(),
            mod_ba2: summary["mod_ba2"].as_u64().unwrap(),
            deployed_ba2: summary["deployed_ba2"].as_u64().unwrap(),
        });
        let scan_fails = scenario.get("scan_error").is_some();
        let scan = move || -> io::Result<DiskUsage> {
            if scan_fails {
                return Err(io::Error::other("scan failed"));
            }
            Ok(scan_override.clone().unwrap_or_default())
        };
        let usage_fails = scenario.get("usage_error").is_some();
        let usage = |path: &Path| {
            if usage_fails { Err(io::Error::other("usage failed")) } else { healthy(path) }
        };
        let result = check_space(&plan, &scan, &usage);
        let actual = json!({
            "volumes": volumes_value(&result.volumes, root.path()),
            "usage": {"extracted": result.usage.extracted, "mod_output": result.usage.mod_output,
                      "mod_ba2": result.usage.mod_ba2, "deployed_ba2": result.usage.deployed_ba2},
            "space_estimates": [loose_estimate, packed_estimate],
        });
        let expected = json!({"volumes": g["volumes"], "usage": g["usage"], "space_estimates": g["space_estimates"]});
        check(&mut failures, &name, expected, actual);
        count += 1;
    }

    {
        let g = golden(&dir, "summary_output_and_deployed");
        let root = tempfile::tempdir().unwrap();
        copy_tree(&fixture, &root.path().join("fx"));
        let output_root = root.path().join("app/mods/SeventySix");
        put_archives(&output_root, &json!({"SeventySix - Main.ba2": 4000, "SeventySix - Textures.ba2": 6000, "loose.dds": 123}));
        let deploy_root = root.path().join("fx/mo2/mods/test-mod");
        let usage = scan_disk_usage(&output_root, &deploy_root, "SeventySix");
        let actual = json!({"summary": {"extracted": usage.extracted, "mod_output": usage.mod_output,
            "mod_ba2": usage.mod_ba2, "deployed_ba2": usage.deployed_ba2},
            "deploy_data_dir": norm_text(&deploy_root.to_string_lossy(), root.path())});
        check(&mut failures, "summary_output_and_deployed", g, actual);
        count += 1;
    }

    assert_eq!(count, golden_names(&dir).len(), "every golden has a case");
    report(&failures, "space", count);
}
