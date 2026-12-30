mod regen_common;

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use regen_common::{parity_dir, tree_tsv};
use bacup_driver::regen::RegenError;
use bacup_driver::regen::RegenPaths;
use bacup_driver::regen::hydrate::{
    hydrate_upgrade_workspace_from_deployed, missing_upgrade_loose_data_roots, restore_deployed_sidecars,
    restore_loose_deployment,
};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use serde_json::{Value, json};

/// Records `["status", msg]` / `["log", LEVEL, msg]` like the recorded runner fake.
#[derive(Default)]
struct EventSink {
    cancelled: bool,
    events: Mutex<Vec<Value>>,
}

impl RunnerSink for EventSink {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        let name = match level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARNING",
            LogLevel::Error => "ERROR",
        };
        self.events.lock().unwrap().push(json!(["log", name, message]));
    }
    fn emit_status(&self, message: &str) {
        self.events.lock().unwrap().push(json!(["status", message]));
    }
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry.unwrap();
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).unwrap();
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn dirs_text(root: &Path) -> Vec<String> {
    let mut dirs: Vec<String> = walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    dirs.sort();
    dirs
}

fn paths_for(root: &Path) -> RegenPaths {
    let virtual_deploy = root.join("mo2/mods/SeventySix").is_dir();
    RegenPaths {
        unreal_source: None,
        source_extracted_dir: root.join("fo76_extracted"),
        source_data_dir: root.join("fo76/Data"),
        target_data_dir: root.join("Fallout4/Data"),
        target_ck_ini_path: root.join("Fallout4/CreationKitCustom.ini"),
        target_custom_ini_path: root.join("MyGames/Fallout4Custom.ini"),
        target_game_ini_path: root.join("MyGames/Fallout4.ini"),
        output_root: if root.join("Fallout4/Data/mods/Inside").is_dir() {
            root.join("Fallout4/Data/mods/Inside")
        } else {
            root.join("project/mods/SeventySix")
        },
        target_extracted_dir: Some(root.join("fo4_extracted")),
        mod_name: "SeventySix".into(),
        archive_base_name: String::new(),
        resource_dir: Some(root.join("resource")),
        deploy_data_dir: virtual_deploy.then(|| root.join("mo2/mods/SeventySix")),
        runtime_ini_path: None,
        diagnostics_root: None,
        target_archives: Default::default(),
        merge_primary_plugin_paths: Vec::new(),
        additional_source_asset_roots: Vec::new(),
        skyrim_quest_runtime_converted_asset_roots: Vec::new(),
        source_game_roots: Vec::new(),
        user_mod: None,
        xdi_esm: None,
        mods_dir: None,
    }
}

fn tokenise(text: &str, root: &Path) -> String {
    let forward = text.replace('\\', "/");
    forward.replace(&root.to_string_lossy().replace('\\', "/"), "<ROOT>")
}

fn error_json(err: &RegenError, root: &Path) -> Value {
    let (kind, message) = match err {
        RegenError::Invalid(m) => ("ValueError", tokenise(m, root)),
        RegenError::NotFound(m) => ("FileNotFoundError", tokenise(m, root)),
        RegenError::Cancelled => ("RuntimeError", "extraction cancelled".to_owned()),
        other => ("Other", other.to_string()),
    };
    json!({"type": kind, "message": message})
}

fn run_case(case_dir: &Path, fixture_dir: &Path) {
    let name = case_dir.file_name().unwrap().to_string_lossy().into_owned();
    let case: Value = serde_json::from_str(&fs::read_to_string(case_dir.join("case.json")).unwrap()).unwrap();
    let golden: Value = serde_json::from_str(&fs::read_to_string(case_dir.join("result.json")).unwrap()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    copy_tree(fixture_dir, &root);
    let paths = paths_for(&root);
    let plugins = vec!["SeventySix.esm".to_owned()];
    let workers = case["call"]["workers"].as_u64().unwrap_or(1) as usize;
    let sink = EventSink { cancelled: name == "ba2_extract_cancelled", ..Default::default() };

    let mut calls: Vec<Value> = Vec::new();
    let take_events = |sink: &EventSink| -> Value {
        let events = std::mem::take(&mut *sink.events.lock().unwrap());
        let tokenised = |e: Value| Value::Array(e.as_array().unwrap().iter().map(|v| json!(tokenise(v.as_str().unwrap(), &root))).collect());
        Value::Array(events.into_iter().map(tokenised).collect())
    };
    let returned_with_events = |value: usize, sink: &EventSink| json!({"value": value, "events": take_events(sink)});

    match name.as_str() {
        "missing_roots_and_partial_loose_tree" => {
            for ws in ["absent", "ws_empty", "ws_partial", "ws_full"] {
                let missing = missing_upgrade_loose_data_roots(&root.join(ws));
                calls.push(json!({"label": format!("_missing_upgrade_loose_data_roots[{ws}]"), "returned": missing}));
            }
            // `_refuse_partial_loose_tree` belongs to existing_post; its goldens are checked there.
            let expected: Vec<Value> = golden["calls"].as_array().unwrap().iter().take(4).cloned().collect();
            assert_eq!(calls, expected, "{name}: calls");
            return;
        }
        "restore_loose_deployment_direct" => {
            let data = root.join("Fallout4/Data");
            let out = root.join("project/mods/SeventySix");
            let count = restore_loose_deployment(&data, &out, "SeventySix", 1).unwrap();
            calls.push(json!({"label": "_restore_loose_deployment", "returned": count}));
            let restored = restore_deployed_sidecars(&data, &out, &plugins, &sink).unwrap();
            calls.push(json!({"label": "_restore_deployed_sidecars", "returned": returned_with_events(restored, &sink)}));
        }
        _ => {
            let result = hydrate_upgrade_workspace_from_deployed(&paths, &plugins, &sink, workers);
            calls.push(match result {
                Ok(count) => json!({"label": "_hydrate_upgrade_workspace_from_deployed", "returned": returned_with_events(count, &sink)}),
                Err(err) => json!({"label": "_hydrate_upgrade_workspace_from_deployed", "error": error_json(&err, &root)}),
            });
        }
    }
    assert_eq!(Value::Array(calls), golden["calls"], "{name}: calls and events");

    let expected_tree = fs::read_to_string(case_dir.join("after.tsv")).unwrap();
    assert_eq!(tree_tsv(&root), expected_tree.trim_end_matches(['\r', '\n']).replace("\r\n", "\n"), "{name}: file tree");
    let expected_dirs: Vec<String> =
        fs::read_to_string(case_dir.join("after_dirs.txt")).unwrap().lines().map(str::to_owned).collect();
    assert_eq!(dirs_text(&root), expected_dirs, "{name}: directories");
}

#[test]
fn hydrate_goldens() {
    let Some(mut parity) = parity_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping");
        return;
    };
    if parity.join("b8").is_dir() {
        parity = parity.join("b8");
    }
    let cases = parity.join("cases/hydrate");
    let mut names: Vec<_> = fs::read_dir(&cases).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    for name in &names {
        run_case(&cases.join(name), &parity.join("fixture/tg2/hydrate").join(name));
        eprintln!("hydrate case ok: {}", name.to_string_lossy());
    }
    eprintln!("hydrate cases: {}", names.len());
    assert_eq!(names.len(), 12);
}
