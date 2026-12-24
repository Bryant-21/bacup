mod regen_common;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use regen_common::{parity_dir, temp_root};
use bacup_driver::regen::undeploy;
use bacup_driver::regen::{RegenPaths, SharedTiming};
use bacup_driver::util::timing_report::TimingReport;
use regex::{Captures, Regex};
use serde_json::{Value, json};

const CASES: &[&str] = &[
    "diagnostics_root_set",
    "game_data_always_loose_and_loose_manifest",
    "game_data_ini_files_absent",
    "game_data_no_state_file",
    "game_data_state_for_missing_ini",
    "game_data_state_restored",
    "game_data_state_without_archive_section",
    "mo2_virtual_no_ini",
    "mo2_virtual_runtime_ini",
    "plugin_alias_fnv",
    "plugin_alias_fnv_workspace_missing",
    "source_game_overlap",
    "undeploy_output_mod_files",
    "workspace_missing_removes_by_name",
];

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

/// The temp root becomes `<ROOT>`, separators after it become `/`, stamps are tokenised and timing numbers
/// become 0.0 (the undeploy cases are `timing_normalised`).
struct Normaliser {
    root: Regex,
    written_at: Regex,
    deployed_at: Regex,
    timing: Regex,
}

impl Normaliser {
    fn new(root: &Path) -> Self {
        let pieces: Vec<String> = root
            .to_string_lossy()
            .split(['\\', '/'])
            .filter(|piece| !piece.is_empty())
            .map(regex::escape)
            .collect();
        let sep = r"(?:\\\\|\\|/)";
        let prefix = if root.to_string_lossy().starts_with(['\\', '/']) { sep } else { "" };
        let pattern = format!(r#"(?i){prefix}{}((?:{sep}[^"\\/\s,]+)*)"#, pieces.join(sep));
        Self {
            root: Regex::new(&pattern).unwrap(),
            written_at: Regex::new(r#""written_at": "[^"]*""#).unwrap(),
            deployed_at: Regex::new(r#""deployed_at": "[^"]*""#).unwrap(),
            timing: Regex::new(r#""(elapsed_seconds|total_elapsed_seconds|offset_seconds)": -?[0-9][0-9.eE+-]*"#).unwrap(),
        }
    }

    fn text(&self, text: &str) -> String {
        let rooted = self.root.replace_all(text, |caps: &Captures| {
            let tail = caps[1].replace("\\\\", "/").replace('\\', "/");
            format!("<ROOT>{tail}")
        });
        let stamped = self.written_at.replace_all(&rooted, r#""written_at": "1970-01-01T00:00:00Z""#);
        self.deployed_at.replace_all(&stamped, r#""deployed_at": "1970-01-01T00:00:00""#).into_owned()
    }

    fn normalise_tree_in_place(&self, root: &Path) {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            let is_text = entry
                .path()
                .extension()
                .is_some_and(|ext| ["ini", "json", "md", "txt"].iter().any(|k| ext.eq_ignore_ascii_case(k)));
            if !entry.file_type().is_file() || !is_text {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else { continue };
            let normalised = self.timing.replace_all(&self.text(&text), r#""${1}": 0.0"#).into_owned();
            if normalised != text {
                fs::write(entry.path(), normalised).unwrap();
            }
        }
    }
}

fn files_tsv(root: &Path) -> Vec<String> {
    let mut rows: Vec<String> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let bytes = fs::read(entry.path()).unwrap();
            let rel = entry.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            format!("{rel}\t{}\t{}", bytes.len(), blake3::hash(&bytes).to_hex())
        })
        .collect();
    rows.sort_by(|a, b| a.split('\t').next().cmp(&b.split('\t').next()));
    rows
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

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path).unwrap().lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()
}

fn paths_for(root: &Path, name: &str) -> RegenPaths {
    let alias = name.starts_with("plugin_alias_fnv");
    let mod_name = if alias { "FNV_FO3" } else { "SeventySix" };
    let mut paths = RegenPaths::new(
        root.join("fo76_extracted"),
        root.join("fo76/Data"),
        root.join("Fallout4/Data"),
        root.join("Fallout4/CreationKitCustom.ini"),
        root.join("MyGames/Fallout4Custom.ini"),
        root.join("MyGames/Fallout4.ini"),
        root.join("project/mods").join(mod_name),
    );
    paths.target_extracted_dir = Some(root.join("fo4_extracted"));
    paths.mod_name = mod_name.into();
    paths.archive_base_name = if alias { "FalloutNV" } else { "" }.into();
    paths.resource_dir = Some(root.join("resource"));
    if name.starts_with("mo2_virtual") {
        paths.deploy_data_dir = Some(root.join("mo2/mods").join(mod_name));
    }
    if name == "mo2_virtual_runtime_ini" {
        paths.runtime_ini_path = Some(root.join("mo2/profiles/Default/fallout4custom.ini"));
    }
    if name == "diagnostics_root_set" {
        paths.diagnostics_root = Some(root.join("project/diag"));
    }
    if name == "source_game_overlap" {
        paths.target_data_dir = root.join("fo76/Data/Out");
    }
    paths
}

fn zero_elapsed(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                if key == "elapsed_seconds" {
                    *inner = json!(0.0);
                } else {
                    zero_elapsed(inner);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(zero_elapsed),
        _ => {}
    }
}

fn run_case(name: &str) {
    let Some(parity) = parity_dir() else { return };
    let case_dir = parity.join("b8/cases/undeploy").join(name);
    let fixture = parity.join("b8/fixture/tg2/undeploy").join(name);
    let golden: Value = serde_json::from_str(&fs::read_to_string(case_dir.join("result.json")).unwrap()).unwrap();

    let temp = temp_root();
    let root = temp.path().to_path_buf();
    copy_tree(&fixture, &root);
    let norm = Normaliser::new(&root);

    if name == "undeploy_output_mod_files" {
        let removed = bacup_driver::regen::undeploy::undeploy_output_mod_files("Zed", &root.join("Fallout4/Data")).unwrap();
        assert_eq!(json!(removed), golden["calls"][0]["returned"], "{name}: removed names");
    } else {
        let alias = name.starts_with("plugin_alias_fnv");
        let plugin_names = alias.then(|| vec!["FalloutNV.esm".to_owned()]);
        let paths = paths_for(&root, name);
        let timing: SharedTiming = Arc::new(Mutex::new(TimingReport::new()));
        let outcome = undeploy::undeploy(&paths, plugin_names, Some(timing.clone()));

        let call = &golden["calls"][0];
        match (&outcome, call.get("error")) {
            (Err(err), Some(expected)) => {
                let message = norm.text(&err.to_string());
                let wanted = expected["message"].as_str().unwrap();
                assert!(message.contains(wanted), "{name}: error {message:?} lacks {wanted:?}");
            }
            (Ok(result), None) => {
                let got = json!({
                    "exit_code": result.exit_code,
                    "output_root": norm.text(&result.output_root.to_string_lossy()),
                    "deployed": result.deployed,
                    "failures": result.failures,
                    "warnings": result.warnings,
                });
                let mut want = call["returned"].clone();
                want.as_object_mut().unwrap().remove("elapsed_seconds");
                assert_eq!(got, want, "{name}: result");
            }
            (got, _) => panic!("{name}: outcome ok={} vs golden {call}", got.is_ok()),
        }

        if let Some(expected) = golden["timing_records"].get(0) {
            let mut events = timing.lock().unwrap().events.clone();
            events.iter_mut().for_each(zero_elapsed);
            let events: Vec<Value> = events
                .into_iter()
                .map(|mut event| {
                    if let Some(dir) = event["deploy_data_dir"].as_str() {
                        event["deploy_data_dir"] = json!(norm.text(dir));
                    }
                    event
                })
                .collect();
            let mut want = expected.clone();
            want.as_array_mut().unwrap().iter_mut().for_each(zero_elapsed);
            assert_eq!(Value::Array(events), want, "{name}: timing records");
        }
    }

    norm.normalise_tree_in_place(&root);
    let golden_after = lines(&case_dir.join("after.tsv"));
    assert_eq!(files_tsv(&root), golden_after, "{name}: file tree");
    assert_eq!(dirs_text(&root), lines(&case_dir.join("after_dirs.txt")), "{name}: directories");
}

macro_rules! cases {
    ($($case:ident),* $(,)?) => {
        $(
            #[test]
            fn $case() {
                run_case(stringify!($case));
            }
        )*
    };
}

cases!(
    diagnostics_root_set,
    game_data_always_loose_and_loose_manifest,
    game_data_ini_files_absent,
    game_data_no_state_file,
    game_data_state_for_missing_ini,
    game_data_state_restored,
    game_data_state_without_archive_section,
    mo2_virtual_no_ini,
    mo2_virtual_runtime_ini,
    plugin_alias_fnv,
    plugin_alias_fnv_workspace_missing,
    source_game_overlap,
    undeploy_output_mod_files,
    workspace_missing_removes_by_name,
);

#[test]
fn every_undeploy_golden_is_covered() {
    let Some(parity) = parity_dir() else { return };
    let mut on_disk: Vec<String> = fs::read_dir(parity.join("b8/cases/undeploy"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut listed: Vec<String> = CASES.iter().map(|case| (*case).to_owned()).collect();
    listed.sort();
    assert_eq!(on_disk, listed);
    assert_eq!(listed.len(), 14);
}
