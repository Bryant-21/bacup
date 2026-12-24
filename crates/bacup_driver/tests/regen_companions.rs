//! Companion deploy against `<MK_PARITY_DIR>/b8/cases/companions/*`.
//! `pack_mod` is stubbed the way the golden capture stubbed it, so the packed cases compare the stub's call, not BA2 bytes.

mod regen_common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use regen_common::{baseline_pair, parity_dir, temp_root};
use bacup_driver::api::{DriverError, LodMode};
use bacup_driver::real_driver::companions::{
    CompanionJob, deploy_companion_mod, deploy_runtime_companion, undeploy_bundled_mods,
};
use bacup_driver::regen::deploy::DeployHooks;
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use mk_build::loose_deploy::{LooseDeployOptions, deploy_loose_assets};
use serde_json::{Value, json};

#[derive(Default)]
struct EventSink(Mutex<Vec<Value>>);

impl RunnerSink for EventSink {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        self.0.lock().unwrap().push(json!({"type": "log", "level": level, "message": message}));
    }
    fn emit_status(&self, message: &str) {
        self.0.lock().unwrap().push(json!({"type": "status", "message": message}));
    }
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
            let modified = entry.metadata().unwrap().modified().unwrap();
            fs::File::options().write(true).open(&target).unwrap().set_modified(modified).unwrap();
        }
    }
}

fn put(base: &Path, rel: &str, bytes: &[u8]) {
    let path = base.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn norm_str(root: &Path, text: &str) -> String {
    let back = root.to_string_lossy().into_owned();
    let out = text.replace(&back, "<ROOT>").replace(&back.replace('\\', "/"), "<ROOT>");
    if out.contains("<ROOT>") { out.replace('\\', "/") } else { out }
}

fn norm_value(root: &Path, value: &mut Value) {
    match value {
        Value::String(text) => *text = norm_str(root, text),
        Value::Array(items) => items.iter_mut().for_each(|item| norm_value(root, item)),
        Value::Object(map) => map.values_mut().for_each(|item| norm_value(root, item)),
        _ => {}
    }
}

/// The loose manifest records deployed_at and the absolute Data dir; the capture tokenised both.
fn normalised_manifest(root: &Path, raw: &[u8]) -> Vec<u8> {
    let mut data: Value = serde_json::from_slice(raw).unwrap();
    data["deployed_at"] = json!("<T>");
    norm_value(root, &mut data);
    let mut out = serde_json::to_string_pretty(&data).unwrap().into_bytes();
    out.push(b'\n');
    out
}

fn is_manifest(rel: &str) -> bool {
    rel.ends_with(".loose_manifest.json")
}

/// `data/...` and `app/...` rows of `path TAB size TAB blake3`, manifests normalised.
fn snapshot(root: &Path, data_dir: &Path, app_mods: &Path) -> (Vec<String>, Vec<String>) {
    let mut rows = Vec::new();
    for (prefix, base) in [("data", data_dir), ("app", app_mods)] {
        for entry in walkdir::WalkDir::new(base).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()) {
            let rel = entry.path().strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let mut bytes = fs::read(entry.path()).unwrap();
            if is_manifest(&rel) {
                bytes = normalised_manifest(root, &bytes);
            }
            rows.push(format!("{prefix}/{rel}\t{}\t{}", bytes.len(), blake3::hash(&bytes).to_hex()));
        }
    }
    let mut dirs: Vec<String> = walkdir::WalkDir::new(data_dir)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_dir())
        .map(|e| format!("data/{}", e.path().strip_prefix(data_dir).unwrap().to_string_lossy().replace('\\', "/")))
        .collect();
    rows.sort();
    dirs.sort();
    (rows, dirs)
}

const F4FS_USER_CONFIG_EDITED: &[u8] = b"[General]\nbEnabled = true\nfUser = 2.5\n\n[Terrain.Dense]\nbEnabled = false\n";
const DEVTOOLS_USER_CONFIG_EDITED: &[u8] = b"[Hotkeys]\r\niMenu = 999\r\n[Filters]\r\nsWorkbench = \"custom\"\r\n";

fn seed_full_deployed(data: &Path) {
    let files: [(&str, &[u8]); 33] = [
        ("SeventySix.esm", b"TES4"),
        ("B21_TalesFromAppalachia.esm", b"TES4"),
        ("B21_TalesFromAppalachia - Main.ba2", b"BTDX"),
        ("B21_TalesFromAppalachia - Textures.ba2", b"BTDX"),
        ("F4SE/Plugins/B21_TalesFromAppalachia.dll", b"dll"),
        ("F4SE/Plugins/B21_TalesFromAppalachia.toml", b"[General]\r\n"),
        ("F4SE/Plugins/B21_TalesFromAppalachia_Names.txt", b"names"),
        ("F4SE/Plugins/B21_TalesFromAppalachia/catalog.json", b"{}"),
        ("F4SE/Plugins/B21_TalesFromAppalachia/extra/sub.json", b"{}"),
        ("F4SE/Plugins/FusionMap.dll", b"dll"),
        ("F4SE/Plugins/FusionTools.dll", b"dll"),
        ("F4SE/Plugins/FusionTools_Extra.dll", b"dll"),
        ("F4SE/Plugins/FusionTools.toml", b"[Hotkeys]\r\n"),
        ("F4SE/Plugins/FusionTools/filters.json", b"{}"),
        ("F4SE/Plugins/F4FS.dll", b"dll"),
        ("F4SE/Plugins/F4FS.toml", b"[General]\r\n"),
        ("F4SE/Plugins/F4FS_extra.dll", b"dll"),
        ("F4SE/Plugins/F4FS/Shaders/a.hlsli", b"x"),
        ("F4SE/Plugins/B21_LegendsOfTheWasteland.dll", b"dll"),
        ("F4SE/Plugins/B21_NorthernFables.dll", b"dll"),
        ("F4SE/Plugins/Unrelated.dll", b"keep"),
        ("F4SE/Plugins/B21_TalesExtra/readme.txt", b"keep (name does not match a dir)"),
        ("Interface/B21/FullScreenMap.swf", b"swf"),
        ("Interface/B21/TalesFromAppalachia/tales.swf", b"swf"),
        ("Interface/B21/TalesFromAppalachia/sub/x.swf", b"swf"),
        ("Interface/Other.swf", b"keep"),
        ("Textures/B21/map.dds", b"dds"),
        ("Textures/F4FS/t.dds", b"dds"),
        ("Textures/Other/keep.dds", b"keep"),
        ("Scripts/LOTW_Main.pex", b"pex"),
        ("Scripts/NF_Main.pex", b"pex"),
        ("Scripts/AB_Main.pex", b"pex"),
        ("Scripts/Mine.pex", b"keep"),
    ];
    for (rel, bytes) in files {
        put(data, rel, bytes);
    }
}

fn seed_prior_loose_deploy(data: &Path, app: &Path) {
    let mut options = LooseDeployOptions::new("fo4", data, app);
    options.deploy_data_dir = Some(data);
    options.skip_build = true;
    options.skip_validation = true;
    options.skip_papyrus_compile = true;
    options.workers = 8;
    deploy_loose_assets("B21_TalesFromAppalachia", &options, &DeployHooks, &mut |_| {}).unwrap();
}

struct Setup {
    app_root: &'static str,
    remove_mods: &'static [&'static str],
    remove_paths: &'static [&'static str],
    stub_pack: bool,
    repeat: usize,
}

fn setup_for(name: &str) -> Setup {
    let (remove_mods, remove_paths): (&[&str], &[&str]) = match name {
        "error_no_companion_dir" => (&["B21_TalesFromAppalachia"], &[]),
        "error_no_fullscreenmap_dir" => (&["fusion-map-fo4"], &[]),
        "error_no_companion_data_dir" => (&[], &["B21_TalesFromAppalachia/data"]),
        "error_no_fullscreenmap_data" => (&[], &["fusion-map-fo4/data"]),
        "error_no_fullscreenmap_f4se" => (&[], &["fusion-map-fo4/F4SE"]),
        "error_no_companion_esm" => (&[], &["B21_TalesFromAppalachia/B21_TalesFromAppalachia.esm"]),
        "error_no_devtools_f4se" => (&[], &["fusion-tools-fo4/F4SE"]),
        "error_no_f4fs_f4se" => (&[], &["fusion-shaders-fo4/F4SE"]),
        "error_no_companion_f4se" => (&[], &["B21_TalesFromAppalachia/F4SE"]),
        _ => (&[], &[]),
    };
    Setup {
        app_root: if name == "runtime_fnv_partial_app" { "app_root_partial" } else { "app_root" },
        remove_mods,
        remove_paths,
        stub_pack: name != "error_pack_produced_nothing",
        repeat: if name == "default_packed_twice" { 2 } else { 1 },
    }
}

fn seed(name: &str, data: &Path, app: &Path, template: &str) {
    match name {
        "default_user_inis_preserved" | "undeploy_user_inis_removed" => {
            put(data, "F4SE/Plugins/F4FS.toml", F4FS_USER_CONFIG_EDITED);
            put(data, "F4SE/Plugins/FusionTools.toml", DEVTOOLS_USER_CONFIG_EDITED);
        }
        "default_tales_ini_carry_forward" | "default_tales_edits" => {
            let first_bool = template.lines().find(|line| line.starts_with('b') && line.ends_with("= true")).unwrap();
            let edited = template.replacen(first_bool, &first_bool.replace("= true", "= false"), 1);
            put(data, "F4SE/Plugins/B21_TalesFromAppalachia.toml", edited.as_bytes());
        }
        "default_stale_archives_swept" => {
            put(data, "B21_TalesFromAppalachia - Sounds.ba2", b"stale sounds");
            put(data, "B21_TalesFromAppalachia - Textures.ba2", b"old textures");
            put(data, "B21_TalesFromAppalachia - Main.ba2", b"old main");
            put(data, "Strings/B21_TalesFromAppalachia_en.strings", b"loose strings");
            put(data, "Strings/Other_en.strings", b"keep");
            put(data, "B21_Other - Main.ba2", b"keep");
        }
        "default_packed_after_loose" | "undeploy_after_loose_deploy" => seed_prior_loose_deploy(data, app),
        "default_packed_after_loose_manifest_stale" => {
            seed_prior_loose_deploy(data, app);
            for entry in fs::read_dir(data).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }.unwrap();
            }
        }
        "default_overwrites_existing_files" => put(data, "F4SE/Plugins/B21_TalesFromAppalachia.dll", b"old dll"),
        "runtime_skyrim_overwrite" => put(data, "F4SE/Plugins/B21_NorthernFables.dll", b"old"),
        "undeploy_full" => seed_full_deployed(data),
        "undeploy_data_dir_missing" => fs::remove_dir_all(data).unwrap(),
        "undeploy_partial" => {
            put(data, "F4SE/Plugins/F4FS.dll", b"d");
            put(data, "Interface/B21/FullScreenMap.swf", b"s");
            put(data, "Interface/Keep.swf", b"keep");
        }
        _ => {}
    }
}

fn run_case(parity: &Path, name: &str, fixture: &Path, template: &str) {
    let case_dir = parity.join("b8/cases/companions").join(name);
    let case: Value = serde_json::from_slice(&fs::read(case_dir.join("case.json")).unwrap()).unwrap();
    let tmp = temp_root();
    let root = tmp.path().to_path_buf();
    copy_dir(fixture, &root.join("fx"));
    let setup = setup_for(name);
    let app = root.join("app");
    copy_dir(&fixture.join(setup.app_root), &app);
    for module in setup.remove_mods {
        fs::remove_dir_all(app.join("mods").join(module)).unwrap();
    }
    for rel in setup.remove_paths {
        let path = app.join("mods").join(rel);
        if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }.unwrap();
    }
    let data_dir = root.join(case["deploy_data_dir"].as_str().unwrap().strip_prefix("<ROOT>/").unwrap());
    fs::create_dir_all(&data_dir).unwrap();
    seed(name, &data_dir, &app, template);

    let state = &case["panel_state"];
    let flag = |key: &str| state[key].as_bool().unwrap();
    let pair = baseline_pair(case["pair"].as_str().unwrap());
    let edits: BTreeMap<String, String> = case["settings"]["workspace"]["tales_config_edits"]
        .as_object()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect())
        .unwrap_or_default();
    let lod_mode: LodMode = serde_json::from_value(state["lod_mode"].clone()).unwrap();
    let job = CompanionJob {
        app_root: &app,
        deploy_data_dir: &data_dir,
        target_data_dir: &data_dir,
        workers: state["workers"].as_u64().unwrap() as usize,
        deploy_loose: state["deploy_format"] == "loose",
        install_devtools: flag("install_devtools"),
        install_f4fs: flag("install_f4fs"),
        native_assets: flag("native_assets"),
        lod_mode: Some(lod_mode),
        tales_config_edits: &edits,
        excluded_mods: &[],
        install_shared: true,
        nexus: &[],
        fo76_icon_roots: &[],
    };

    let calls = Mutex::new(Vec::new());
    let stub_pack = setup.stub_pack;
    let pack = |options: &mk_build::packer::PackOptions| {
        calls.lock().unwrap().push(json!({
            "call": "pack_mod",
            "mod": options.mod_name,
            "archive_max_bytes": options.archive_max_bytes,
            "archive_workers": options.archive_workers,
            "expanded_archives": options.expanded_archives,
            "fo4_ba2_target": options.fo4_ba2_target,
            "game": options.game,
            "project_root": options.project_root.as_ref().map(|p| p.to_string_lossy().into_owned()),
        }));
        if stub_pack {
            let mod_dir = options.project_root.as_ref().unwrap().join("mods").join(&options.mod_name);
            fs::write(mod_dir.join(format!("{} - Main.ba2", options.mod_name)), b"BTDX stub main\n").unwrap();
            fs::write(mod_dir.join(format!("{} - Textures.ba2", options.mod_name)), b"BTDX stub textures\n").unwrap();
        }
        Ok(())
    };

    let action = case["runs"][0]["action"].as_str().unwrap();
    let runs = case["runs"].as_array().unwrap();
    assert_eq!(runs.len(), setup.repeat, "{name}: run count");
    for (index, expected) in runs.iter().enumerate() {
        let sink = EventSink::default();
        let result: Result<Vec<String>, DriverError> = match action {
            "default" => deploy_companion_mod(&job, Some(&sink), &pack),
            "runtime" => {
                let source = match pair {
                    "fnv:fo4" => "fnv",
                    "fo3:fo4" => "fo3",
                    "skyrimse:fo4" => "skyrimse",
                    _ => "starfield",
                };
                deploy_runtime_companion(&app, &data_dir, source, "fo4", Some(&sink), true, &[])
            }
            "undeploy" => undeploy_bundled_mods(&app, &data_dir, Some(&sink)),
            other => panic!("{name}: unknown action {other}"),
        };
        let mut events = Value::Array(sink.0.lock().unwrap().clone());
        norm_value(&root, &mut events);
        let mut expected_events = expected["runner_events"].clone();
        for event in expected_events.as_array_mut().unwrap() {
            if let Some(message) = event["message"].as_str() {
                event["message"] = json!(message.replace("and F4FS (", "and Fusion Shaders ("));
            }
        }
        assert_eq!(events, expected_events, "{name} run {index}: runner events");
        match result {
            Ok(returned) => {
                assert!(expected["error"].is_null(), "{name} run {index}: expected error {}", expected["error"]);
                assert_eq!(json!(returned), expected["returned"], "{name} run {index}: returned files");
            }
            Err(error) => {
                assert_eq!(
                    norm_str(&root, &error.to_string()),
                    expected["error"]["message"].as_str().unwrap_or_else(|| panic!("{name}: unexpected error {error}")),
                    "{name} run {index}: error message"
                );
            }
        }
    }

    let mut recorded = calls.into_inner().unwrap();
    for call in &mut recorded {
        norm_value(&root, call);
    }
    let expected_calls: Vec<Value> = case["calls"].as_array().unwrap().to_vec();
    assert_eq!(recorded, expected_calls, "{name}: pack_mod calls");

    let (rows, dirs) = snapshot(&root, &data_dir, &app.join("mods"));
    let mut expected_rows: Vec<String> = fs::read_to_string(case_dir.join("after.tsv"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    expected_rows.sort();
    let only_actual: Vec<_> = rows.iter().filter(|row| !expected_rows.contains(row)).collect();
    let only_expected: Vec<_> = expected_rows.iter().filter(|row| !rows.contains(row)).collect();
    assert!(only_actual.is_empty() && only_expected.is_empty(), "{name}: tree after\nonly actual: {only_actual:#?}\nonly expected: {only_expected:#?}");
    let mut expected_dirs: Vec<String> =
        case["dirs_after"].as_array().unwrap().iter().map(|d| d.as_str().unwrap().to_owned()).collect();
    expected_dirs.sort();
    assert_eq!(dirs, expected_dirs, "{name}: dirs after");

    for rel in case["changed_text_files"].as_array().unwrap() {
        let rel = rel.as_str().unwrap();
        let actual_path: PathBuf = match rel.strip_prefix("data/") {
            Some(rest) => data_dir.join(rest),
            None => app.join("mods").join(rel.strip_prefix("app/").unwrap()),
        };
        let mut actual = fs::read(&actual_path).unwrap();
        if is_manifest(rel) {
            actual = normalised_manifest(&root, &actual);
        }
        let golden_path = case_dir.join("files").join(rel);
        let golden = fs::read(&golden_path).unwrap();
        if actual != golden && std::env::var_os("MK_BLESS").is_some() {
            let backup = PathBuf::from(std::env::var_os("MK_BLESS_BACKUP").expect("MK_BLESS_BACKUP")).join(name);
            fs::create_dir_all(&backup).unwrap();
            fs::write(backup.join(rel.replace('/', "__")), &golden).unwrap();
            fs::write(&golden_path, &actual).unwrap();
            eprintln!("bless: rewrote {}", golden_path.display());
            continue;
        }
        assert_eq!(actual, golden, "{name}: bytes of {rel}");
    }
}

#[test]
fn elder_scrolls_pairs_deploy_their_main_mod_with_the_framework_and_undeploy_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    let data = tmp.path().join("data");
    let dll = "F4SE/Plugins/B21_NorthernFables.dll";
    put(&app, &format!("mods/B21_NorthernFables/{dll}"), b"nf-runtime");
    put(&app, "mods/fusion-framework-fo4/F4SE/Plugins/FusionFramework.dll", b"framework");
    put(&data, "F4SE/Plugins/Unrelated.dll", b"keep");
    let deployed = deploy_runtime_companion(&app, &data, "skyrimse", "fo4", None, true, &[]).unwrap();
    assert!(deployed.iter().any(|path| path == dll));
    assert_eq!(fs::read(data.join(dll)).unwrap(), b"nf-runtime");
    assert!(data.join("F4SE/Plugins/FusionFramework.dll").is_file());
    let removed = undeploy_bundled_mods(&app, &data, None).unwrap();
    assert!(removed.iter().any(|path| path == dll));
    assert!(!data.join(dll).exists());
    assert_eq!(fs::read(data.join("F4SE/Plugins/Unrelated.dll")).unwrap(), b"keep");
}

#[test]
fn companions_match_baseline() {
    let Some(parity) = parity_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping");
        return;
    };
    let fixture = parity.join("b8/fixture/tg3");
    let template = bacup_driver::model::tales_config::template_text().to_owned();
    let mut names: Vec<String> = fs::read_dir(parity.join("b8/cases/companions"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 39);
    let failures: Vec<String> = names
        .iter()
        .filter_map(|name| {
            let outcome = std::panic::catch_unwind(|| run_case(&parity, name, &fixture, &template));
            outcome.err().map(|panic| {
                let text = panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()));
                format!("{name}: {}", text.unwrap_or_default())
            })
        })
        .collect();
    assert!(failures.is_empty(), "{} of {} cases failed:\n{}", failures.len(), names.len(), failures.join("\n\n"));
    eprintln!("companions: {} cases ok", names.len());
}

/// The `deploy_companions` wrapper end to end on the loose path (the packed path would run the
/// real `pack_mod`, which the goldens stubbed): same tree as the `default_loose` golden.
#[test]
fn wrapper_deploys_default_loose() {
    let Some(parity) = parity_dir() else {
        return;
    };
    let fixture = parity.join("b8/fixture/tg3");
    let case_dir = parity.join("b8/cases/companions/default_loose");
    let tmp = temp_root();
    let root = tmp.path().to_path_buf();
    copy_dir(&fixture, &root.join("fx"));
    let app = root.join("app");
    copy_dir(&fixture.join("app_root"), &app);
    let data_dir = root.join("fx/mo2/mods/test-mod");
    fs::create_dir_all(&data_dir).unwrap();

    let request = bacup_driver::api::RunRequest {
        install: bacup_driver::api::InstallTarget {
            location: bacup_driver::api::InstallLocation::Mo2,
            path: Some(data_dir.clone()),
            ..Default::default()
        },
        deploy_loose: true,
        install_f4fs: true,
        workers: Some(8),
        ..Default::default()
    };
    let settings =
        mk_core::settings::ToolkitSettings::from_path(root.join("variant.json"), root.join("editor.json"));
    bacup_driver::real_driver::companions::deploy_companions(&mk_core::paths::AppPaths::new(&app), &settings, &request)
        .unwrap();

    let (rows, dirs) = snapshot(&root, &data_dir, &app.join("mods"));
    let mut expected: Vec<String> =
        fs::read_to_string(case_dir.join("after.tsv")).unwrap().lines().map(str::to_owned).collect();
    expected.sort();
    assert_eq!(rows, expected);
    let case: Value = serde_json::from_slice(&fs::read(case_dir.join("case.json")).unwrap()).unwrap();
    let mut expected_dirs: Vec<String> =
        case["dirs_after"].as_array().unwrap().iter().map(|d| d.as_str().unwrap().to_owned()).collect();
    expected_dirs.sort();
    assert_eq!(dirs, expected_dirs);
}
