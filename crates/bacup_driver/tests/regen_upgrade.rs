use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bacup_driver::regen::upgrade::{
    UpgradeResolution, clean_forced_regen_output, clean_scripts_output, plugin_is_readable, previous_output_esm,
    resolve_terrain_graft, resolve_upgrade_plan, stage_previous_output_esm,
};
use bacup_driver::api::LodMode;
use bacup_driver::regen::{RegenError, RegenOptions, RegenPaths};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use serde_json::{Value, json};

mod retired_convert;

#[derive(Default)]
struct EventSink(Mutex<Vec<Value>>);

impl EventSink {
    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

impl RunnerSink for EventSink {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        let name = match level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        };
        self.0.lock().unwrap().push(json!(["log", name, message]));
    }
    fn emit_status(&self, message: &str) {
        self.0.lock().unwrap().push(json!(["status", message]));
    }
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

fn paths(root: &Path, virtual_deploy: bool) -> RegenPaths {
    RegenPaths {
        unreal_source: None,
        source_extracted_dir: root.join("fo76_extracted"),
        source_data_dir: root.join("fo76/Data"),
        target_data_dir: root.join("Fallout4/Data"),
        target_ck_ini_path: root.join("Fallout4/CreationKitCustom.ini"),
        target_custom_ini_path: root.join("MyGames/Fallout4Custom.ini"),
        target_game_ini_path: root.join("MyGames/Fallout4.ini"),
        output_root: root.join("project/mods/SeventySix"),
        target_extracted_dir: Some(root.join("fo4_extracted")),
        mod_name: "SeventySix".into(),
        archive_base_name: String::new(),
        resource_dir: Some(root.join("resource")),
        deploy_data_dir: virtual_deploy.then(|| root.join("mo2/mods/SeventySix")),
        xdi_esm: None,
        mods_dir: None,
        runtime_ini_path: None,
        diagnostics_root: None,
        target_archives: Default::default(),
        merge_primary_plugin_paths: vec![],
        additional_source_asset_roots: vec![],
        skyrim_quest_runtime_converted_asset_roots: vec![],
        source_game_roots: vec![],
        user_mod: None,
    }
}

fn options() -> RegenOptions {
    RegenOptions {
        serialize_tracks: false,
        lod_mode: LodMode::None,
        write_land_cache: false,
        build_precombines: false,
        generate_previs: false,
        continue_on_error: false,
        export_yaml: false,
        update_runtime_ini: false,
        ..RegenOptions::default()
    }
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry.unwrap();
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn error_json(err: &RegenError) -> Value {
    let (kind, message) = match err {
        RegenError::Invalid(m) => ("ValueError", m.clone()),
        RegenError::NotFound(m) => ("FileNotFoundError", m.clone()),
        RegenError::Io(e) if e.kind() == std::io::ErrorKind::NotADirectory => ("NotADirectoryError", e.to_string()),
        other => panic!("unexpected error {other:?}"),
    };
    json!({"type": kind, "message": message})
}

/// Mirrors the goldens' `{"label", "returned" | "error"}` call record; `value` is the returned JSON.
fn record(label: &str, result: Result<Value, RegenError>) -> Value {
    match result {
        Ok(value) => json!({"label": label, "returned": value}),
        Err(err) => json!({"label": label, "error": error_json(&err)}),
    }
}

fn with_events(sink: &EventSink, value: Value) -> Value {
    json!({"value": value, "events": sink.take()})
}

fn path_json(path: &Path) -> Value {
    json!(path.to_string_lossy())
}

fn plan_json(resolution: Option<UpgradeResolution>) -> Value {
    match resolution {
        None => Value::Null,
        Some(UpgradeResolution::NoOp(noop)) => json!({"target": noop.target, "already_current": noop.already_current}),
        Some(UpgradeResolution::Plan(plan)) => json!({
            "phases": serde_json::to_value(&plan.phases).unwrap(),
            "regen_terrain": plan.regen_terrain,
            "swap_labels": plan.swap_labels,
            "full_build": plan.full_build,
            "force_regen": plan.force_regen,
        }),
    }
}

fn normalise(value: &mut Value, root: &str) {
    match value {
        Value::String(text) => {
            let slashed = root.replace('\\', "/");
            *text = text.replace(root, "<ROOT>").replace('\\', "/").replace(&slashed, "<ROOT>");
        }
        Value::Array(items) => items.iter_mut().for_each(|v| normalise(v, root)),
        Value::Object(map) => map.values_mut().for_each(|v| normalise(v, root)),
        _ => {}
    }
}

fn tree_lines(root: &Path) -> (Vec<String>, Vec<String>) {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for entry in walkdir::WalkDir::new(root).min_depth(1) {
        let entry = entry.unwrap();
        let rel = entry.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if entry.file_type().is_dir() {
            dirs.push(rel);
        } else {
            let bytes = std::fs::read(entry.path()).unwrap();
            files.push(format!("{rel}\t{}\t{}", bytes.len(), blake3::hash(&bytes).to_hex()));
        }
    }
    files.sort();
    dirs.sort();
    (files, dirs)
}

fn golden_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap().lines().map(str::to_owned).collect()
}

fn run_calls(name: &str, root: &Path, case: &Value, sink: &EventSink) -> Vec<Value> {
    let std_paths = |virtual_deploy| paths(root, virtual_deploy);
    let runner: &bacup_driver::unified::Runner = sink;
    let clean = |label: &str, f: fn(&RegenPaths, &bacup_driver::unified::Runner) -> Result<(), RegenError>, p: &RegenPaths| {
        record(label, f(p, runner).map(|()| with_events(sink, Value::Null)))
    };
    let with_output = |p: RegenPaths, output: PathBuf| RegenPaths { output_root: output, ..p };
    match name {
        "clean_scripts_both_trees" | "clean_scripts_only_data_scripts" | "clean_scripts_nothing_to_clean" => {
            vec![clean("_clean_scripts_output", clean_scripts_output, &std_paths(false))]
        }
        "clean_scripts_refuses_output_inside_game_data" => {
            let p = with_output(std_paths(false), root.join("Fallout4/Data/mods/Inside"));
            vec![clean("_clean_scripts_output", clean_scripts_output, &p)]
        }
        "clean_scripts_refuses_output_that_contains_game_data" => {
            let p = with_output(std_paths(false), root.join("Fallout4"));
            vec![clean("_clean_scripts_output", clean_scripts_output, &p)]
        }
        "clean_scripts_refuses_output_inside_deploy_dir" => {
            let p = with_output(std_paths(true), root.join("mo2/mods/SeventySix/mods/Inside"));
            vec![clean("_clean_scripts_output", clean_scripts_output, &p)]
        }
        "clean_forced_removes_workspace" | "clean_forced_no_workspace" | "clean_forced_missing_extracted_dir" | "clean_forced_output_is_a_file" => {
            vec![clean("_clean_forced_regen_output", clean_forced_regen_output, &std_paths(false))]
        }
        "clean_forced_refuses_protected_paths" => [
            ("equals_target_data", root.join("Fallout4/Data"), false),
            ("inside_source_data", root.join("fo76/Data/Inside"), false),
            ("ancestor_of_extracted", root.to_path_buf(), false),
            ("inside_deploy_dir", root.join("mo2/mods/SeventySix/mods/Inside"), true),
        ]
        .into_iter()
        .map(|(label, output, virtual_deploy)| {
            let p = with_output(std_paths(virtual_deploy), output);
            clean(&format!("_clean_forced_regen_output[{label}]"), clean_forced_regen_output, &p)
        })
        .collect(),
        n if n.starts_with("stage_previous_esm_") => {
            let p = std_paths(n == "stage_previous_esm_virtual_deploy_dir");
            vec![
                record("previous_output_esm", Ok(path_json(&previous_output_esm(&p, "SeventySix.esm")))),
                record(
                    "_stage_previous_output_esm",
                    stage_previous_output_esm(&p, "SeventySix.esm", runner)
                        .map(|staged| with_events(sink, staged.map_or(Value::Null, |s| path_json(&s)))),
                ),
            ]
        }
        "terrain_graft_matrix" => {
            let graft = root.join("graft");
            let mut calls = Vec::new();
            for reuse in [false, true] {
                let mut opts = options();
                opts.re_use_land = reuse;
                for (label, source) in [
                    ("none", None),
                    ("readable", Some(graft.join("good.esm"))),
                    ("empty", Some(graft.join("empty.esm"))),
                    ("missing", Some(graft.join("gone.esm"))),
                    ("directory", Some(graft.join("dir.esm"))),
                ] {
                    let plan = resolve_terrain_graft(&opts, source.as_deref(), runner);
                    let value = json!({
                        "graft_esm": plan.graft_esm.as_deref().map(path_json),
                        "reuse_terrain_navmesh": plan.reuse_terrain_navmesh,
                        "run_land_cache_block": plan.run_land_cache_block,
                        "force_convert_terrain": plan.force_convert_terrain,
                    });
                    let label = format!("_resolve_terrain_graft[re_use_land={},{label}]", if reuse { "True" } else { "False" });
                    calls.push(record(&label, Ok(with_events(sink, value))));
                }
            }
            let readable: serde_json::Map<String, Value> = ["good.esm", "empty.esm", "gone.esm", "dir.esm"]
                .into_iter()
                .map(|n| (n.to_owned(), json!(plugin_is_readable(&graft.join(n)))))
                .collect();
            calls.push(record("_plugin_is_readable", Ok(Value::Object(readable))));
            calls
        }
        n if n.starts_with("plan_") => {
            let mut opts = options();
            let case_options = &case["options"];
            if n == "plan_off_and_manifest_errors" {
                let mut on = options();
                on.upgrade = true;
                let mut missing = on.clone();
                missing.upgrade_manifest_path = Some(root.join("nope.yaml"));
                let p = std_paths(false);
                return vec![
                    record("upgrade_off", resolve_upgrade_plan(&p, &opts, None).map(plan_json)),
                    record("no_manifest_path", resolve_upgrade_plan(&p, &on, None).map(plan_json)),
                    record("missing_manifest", resolve_upgrade_plan(&p, &missing, None).map(plan_json)),
                ];
            }
            opts.upgrade = true;
            opts.upgrade_manifest_path = Some(root.join("upgrade_manifest.yaml"));
            opts.upgrade_from = case_options["upgrade_from"].as_str().map(str::to_owned);
            opts.mod_version = case_options["mod_version"].as_str().map(str::to_owned);
            vec![record("_resolve_upgrade_plan", resolve_upgrade_plan(&std_paths(false), &opts, None).map(plan_json))]
        }
        other => panic!("no Rust call script for upgrade/{other}"),
    }
}

#[test]
fn upgrade_goldens() {
    let Some(parity) = std::env::var_os("MK_PARITY_DIR").map(PathBuf::from) else {
        eprintln!("MK_PARITY_DIR unset: skipping upgrade goldens");
        return;
    };
    let cases_dir = parity.join("b8/cases/upgrade");
    let fixture_dir = parity.join("b8/fixture/tg2/upgrade");
    let mut names: Vec<String> =
        std::fs::read_dir(&cases_dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names.len(), 25, "expected the 25 upgrade cases");

    let mut failures = Vec::new();
    for name in &names {
        let golden = cases_dir.join(name);
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
        copy_tree(&fixture_dir.join(name), &root);
        let case = retired_convert::stripped(serde_json::from_slice(&std::fs::read(golden.join("case.json")).unwrap()).unwrap());

        let sink = EventSink::default();
        let mut calls = run_calls(name, &root, &case, &sink);
        let mut actual = Value::Array(std::mem::take(&mut calls));
        normalise(&mut actual, &root.to_string_lossy());
        let expected = retired_convert::stripped(serde_json::from_slice(&std::fs::read(golden.join("result.json")).unwrap()).unwrap());
        if actual != expected["calls"] {
            failures.push(format!(
                "{name}: calls differ\n  expected {}\n  actual   {}",
                expected["calls"], actual
            ));
        }
        let (files, dirs) = tree_lines(&root);
        if files != golden_lines(&golden.join("after.tsv")) || dirs != golden_lines(&golden.join("after_dirs.txt")) {
            failures.push(format!("{name}: tree differs from after.tsv / after_dirs.txt"));
        }
    }
    assert!(failures.is_empty(), "{} of {} upgrade cases differ:\n{}", failures.len(), names.len(), failures.join("\n"));
    eprintln!("upgrade goldens: {} cases equal", names.len());
}
