//! `regen::reports` and `regen::invariants` against the goldens in `<MK_PARITY_DIR>/b8/cases/{reports,invariants}`.
//! Skipped when `MK_PARITY_DIR` is unset. Paths in outputs are normalised to `<ROOT>` the way the capture does.

mod regen_common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bacup_driver::regen::invariants::check_run_invariants;
use bacup_driver::regen::reports::{write_conversion_reports, write_timing_json};
use bacup_driver::regen::{NativeRegenBackend, RegenBackend};
use bacup_driver::system::memory_report::{Clock, Fields, MemoryReport, SnapshotProvider};
use bacup_driver::util::timing_report::TimingReport;
use serde_json::{Value, json};

use regen_common::{parity_dir, tree_tsv};

const GB: u64 = 1024 * 1024 * 1024;
const OUT: &str = "project/mods/SeventySix";

fn normalise(text: &str, root: &Path) -> String {
    let root = root.to_string_lossy().trim_end_matches(['\\', '/']).to_owned();
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(root.as_str()) {
        out.push_str(&rest[..at]);
        out.push_str("<ROOT>");
        let after = &rest[at + root.len()..];
        let end = after
            .find(['"', '\'', ' ', '\r', '\n', ':', ',', ')', ']'])
            .unwrap_or(after.len());
        out.push_str(&after[..end].replace('\\', "/"));
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn zero_timing(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if matches!(key.as_str(), "elapsed_seconds" | "offset_seconds" | "total_elapsed_seconds") && item.is_number() {
                    *item = json!(0.0);
                } else {
                    zero_timing(item);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(zero_timing),
        _ => {}
    }
}

fn call(label: &str, returned: Value) -> Value {
    json!({"label": label, "returned": returned})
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

fn dirs_listing(root: &Path) -> String {
    let mut dirs: Vec<String> = walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    dirs.sort();
    dirs.iter().map(|d| format!("{d}\n")).collect()
}

fn rows_by_path(tsv: &str) -> BTreeMap<String, String> {
    tsv.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let (path, rest) = line.split_once('\t').unwrap();
            (path.to_owned(), rest.to_owned())
        })
        .collect()
}

fn is_text_file(path: &str) -> bool {
    [".ini", ".json", ".md", ".txt"].iter().any(|ext| path.to_lowercase().ends_with(ext))
}

/// `run` performs the recorded calls and returns the `calls` entries (label + returned) in order.
fn check_case(group: &str, name: &str, run: impl FnOnce(&Path) -> Vec<Value>) {
    let Some(b8) = parity_dir().map(|dir| dir.join("b8")) else {
        eprintln!("skipped {group}/{name}: MK_PARITY_DIR is not set");
        return;
    };
    let case: PathBuf = b8.join("cases").join(group).join(name);
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    copy_tree(&b8.join("fixture").join("tg2").join(group).join(name), root);
    let before = tree_tsv(root);

    let calls = run(root);

    for line in tree_tsv(root).lines() {
        let rel = line.split('\t').next().unwrap();
        if is_text_file(rel) {
            let path = root.join(rel);
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, normalise(&text, root)).unwrap();
        }
    }
    let after = tree_tsv(root);
    let after_tsv = if after.is_empty() { String::new() } else { format!("{after}\n") };

    let golden = |rel: &str| std::fs::read_to_string(case.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    assert_eq!(after_tsv, golden("after.tsv"), "after tree: {name}");
    assert_eq!(dirs_listing(root), golden("after_dirs.txt"), "after dirs: {name}");

    let (before_rows, after_rows) = (rows_by_path(&before), rows_by_path(&after));
    let mut changes = String::new();
    let paths: BTreeSet<&String> = before_rows.keys().chain(after_rows.keys()).collect();
    for path in paths {
        match (before_rows.get(path), after_rows.get(path)) {
            (None, Some(_)) => changes.push_str(&format!("A\t{path}\n")),
            (Some(_), None) => changes.push_str(&format!("D\t{path}\n")),
            (Some(a), Some(b)) if a != b => changes.push_str(&format!("M\t{path}\n")),
            _ => {}
        }
    }
    assert_eq!(changes, golden("changes.tsv"), "changes: {name}");

    for path in after_rows.keys().filter(|p| is_text_file(p)) {
        let golden_text = case.join("text").join(path);
        if golden_text.is_file() {
            let actual = std::fs::read(root.join(path)).unwrap();
            assert_eq!(actual, std::fs::read(&golden_text).unwrap(), "text bytes: {name} {path}");
        }
    }

    let result: Value = serde_json::from_str(&golden("result.json")).unwrap();
    let expected: Vec<Value> = result["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| call(c["label"].as_str().unwrap(), c["returned"].clone()))
        .collect();
    let mut actual = Value::Array(calls);
    zero_timing(&mut actual);
    let mut expected = Value::Array(expected);
    zero_timing(&mut expected);
    assert_eq!(actual, expected, "calls: {name}");
}

fn fake_clock() -> Clock {
    let now = Mutex::new(100.0_f64);
    Arc::new(move || {
        let mut t = now.lock().unwrap();
        *t += 0.25;
        *t
    })
}

fn fake_provider(values: Vec<(u64, u64)>) -> SnapshotProvider {
    let calls = AtomicUsize::new(0);
    Arc::new(move || {
        let index = calls.fetch_add(1, Ordering::SeqCst).min(values.len() - 1);
        let (process, child) = values[index];
        let mut snap = Fields::new();
        snap.insert("process_rss_bytes".into(), json!(process));
        snap.insert("child_rss_bytes".into(), json!(child));
        snap.insert("total_rss_bytes".into(), json!(process + child));
        Ok(snap)
    })
}

fn fields(value: Value) -> Fields {
    value.as_object().cloned().unwrap_or_default()
}

/// Paths are the capture's `<ROOT>`-normalised values, because the writer never sees the temp root.
fn timing_with_events() -> TimingReport {
    let mut timing = TimingReport::new();
    timing.record(
        "convert",
        12.5,
        &[
            ("scope", json!("phase")),
            ("plugins", json!(["SeventySix.esm"])),
            ("output", json!("<ROOT>/project/mods/SeventySix")),
            ("ok", json!(true)),
            ("ratio", json!(0.5)),
            ("nested", json!({"a": [1, [2, 3]], "p": "x\\y"})),
        ],
    );
    timing.record(
        "deploy",
        3.0,
        &[
            ("scope", json!("detail")),
            ("parent", json!("convert")),
            ("offset_seconds", json!(1.5)),
            ("none", Value::Null),
        ],
    );
    timing.record("odd", 0.0, &[("obj", json!("<class 'type'>"))]);
    timing
}

#[test]
fn reports_memory_off_removes_stale_files() {
    check_case("reports", "memory_off_removes_stale_files", |root| {
        write_conversion_reports(&timing_with_events(), None, &root.join("diag"), 123.456789).unwrap();
        vec![call("_write_conversion_reports", Value::Null)]
    });
}

#[test]
fn reports_memory_on_with_samples() {
    check_case("reports", "memory_on_with_samples", |root| {
        let provider = fake_provider(vec![(2 * GB, GB), (3 * GB, 0), (GB + GB / 2, GB / 2), (GB, GB), (4 * GB, GB), (GB, 0)]);
        let report = MemoryReport::with(2.0, Some(provider), fake_clock());
        report.record_event("memory_report_start", Fields::new());
        report.scoped_stage("pipeline:unified", fields(json!({"plugins": ["SeventySix.esm"]})), || {
            report.record_event("phase_a", fields(json!({"phase": "A"})));
            report.mark("after_a");
            report.scoped_stage("pipeline:deploy", Fields::new(), || report.record_event("phase_b", Fields::new()));
        });
        report.record_sample();
        write_conversion_reports(&timing_with_events(), Some(&report), &root.join("diag"), 88.125).unwrap();
        vec![call("_write_conversion_reports", Value::Null)]
    });
}

#[test]
fn reports_memory_on_unavailable() {
    check_case("reports", "memory_on_unavailable", |root| {
        let report = MemoryReport::with(2.0, None, fake_clock());
        write_conversion_reports(&timing_with_events(), Some(&report), &root.join("diag"), 1.0).unwrap();
        vec![call("_write_conversion_reports", Value::Null)]
    });
}

#[test]
fn reports_timing_report_formats() {
    check_case("reports", "timing_report_formats", |root| {
        let mut timing = TimingReport::new();
        timing.record(
            "a",
            0.1234567891,
            &[
                ("scope", json!("phase")),
                ("p", json!("<ROOT>/diag/x")),
                ("tup", json!([1, 2])),
                ("nested", json!({"k": ["a\\b", null, true, 1.5]})),
            ],
        );
        timing.record(
            "b",
            100.0,
            &[
                ("big", json!(10_u64.pow(12))),
                ("small", json!(1e-9)),
                ("neg", json!(-1.25)),
                ("text", json!("unicode é 中")),
            ],
        );
        write_timing_json(&timing, &root.join("diag/t.json"), Some(1.0000004)).unwrap();
        write_timing_json(&timing, &root.join("diag/t2.json"), None).unwrap();
        vec![
            call("write_json", Value::Null),
            call("write_json[no_total]", Value::Null),
            call("to_dict", timing.to_json(Some(2.5))),
        ]
    });
}

struct InvariantRun<'a> {
    root: &'a Path,
    out: PathBuf,
}

impl InvariantRun<'_> {
    fn check(&self, label: &str, records_only: bool, names: &[&str], workers: usize, deep: bool, skip_pack: bool) -> Value {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let (failures, warnings) = check_run_invariants(&self.out, records_only, &names, workers, deep, skip_pack);
        let norm = |items: Vec<String>| items.iter().map(|s| normalise(s, self.root)).collect::<Vec<_>>();
        call(label, json!([norm(failures), norm(warnings)]))
    }
}

#[test]
fn invariants_ok_full_build() {
    check_case("invariants", "ok_full_build", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![
            run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false),
            run.check("_check_run_invariants[workers=4]", false, &["SeventySix.esm"], 4, false, false),
        ]
    });
}

#[test]
fn invariants_missing_output_root() {
    check_case("invariants", "missing_output_root", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false)]
    });
}

#[test]
fn invariants_missing_markers_plugin_and_archives() {
    check_case("invariants", "missing_markers_plugin_and_archives", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![
            run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false),
            run.check("_check_run_invariants[skip_pack]", false, &["SeventySix.esm"], 1, false, true),
        ]
    });
}

#[test]
fn invariants_records_only_requires_yaml() {
    check_case("invariants", "records_only_requires_yaml", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        let mut calls = vec![run.check("_check_run_invariants", true, &["SeventySix.esm"], 1, false, false)];
        std::fs::create_dir_all(run.out.join("yaml")).unwrap();
        calls.push(call("mkdir yaml", Value::Null));
        calls.push(run.check("_check_run_invariants[with_yaml]", true, &["SeventySix.esm"], 1, false, false));
        calls
    });
}

#[test]
fn invariants_archive_name_mismatch() {
    check_case("invariants", "archive_name_mismatch", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![
            run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false),
            run.check("_check_run_invariants[skip_pack]", false, &["SeventySix.esm"], 1, false, true),
        ]
    });
}

#[test]
fn invariants_plugin_set_mismatch() {
    check_case("invariants", "plugin_set_mismatch", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false)]
    });
}

#[test]
fn invariants_asset_inside_source_prefix() {
    check_case("invariants", "asset_inside_source_prefix", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![
            run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false),
            run.check("_check_run_invariants[workers=4]", false, &["SeventySix.esm"], 4, false, false),
        ]
    });
}

#[test]
fn invariants_assets_without_data_dir() {
    check_case("invariants", "assets_without_data_dir", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false)]
    });
}

#[test]
fn invariants_bgsm_problems() {
    check_case("invariants", "bgsm_problems", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![
            run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, false, false),
            run.check("_check_run_invariants[workers=4]", false, &["SeventySix.esm"], 4, false, false),
        ]
    });
}

#[test]
fn invariants_deep_invariants_bad_plugin() {
    check_case("invariants", "deep_invariants_bad_plugin", |root| {
        let run = InvariantRun { root, out: root.join(OUT) };
        vec![
            run.check("_check_run_invariants", false, &["SeventySix.esm"], 1, true, false),
            run.check("_check_run_invariants[deep,records_only]", true, &["SeventySix.esm"], 1, true, false),
        ]
    });
}

#[test]
fn invariants_other_plugin_name() {
    check_case("invariants", "other_plugin_name", |root| {
        let run = InvariantRun { root, out: root.join("project/mods/FNV_FO3") };
        vec![run.check("_check_run_invariants", false, &["FalloutNV.esm"], 1, false, false)]
    });
}

#[test]
fn native_backend_invariants_deep_invariants_bad_plugin() {
    check_case("invariants", "deep_invariants_bad_plugin", |root| {
        let out = root.join(OUT);
        let backend = NativeRegenBackend::default();
        let check = |label: &str, records_only: bool| {
            let (failures, warnings) = backend.check_run_invariants(&out, records_only, &["SeventySix.esm".to_owned()], 1, false).unwrap();
            let norm = |items: Vec<String>| items.iter().map(|s| normalise(s, root)).collect::<Vec<_>>();
            call(label, json!([norm(failures), norm(warnings)]))
        };
        vec![check("_check_run_invariants", false), check("_check_run_invariants[deep,records_only]", true)]
    });
}

/// Captures `log` records per thread, so parallel tests in this binary do not see each other's lines.
struct ThreadLog;

thread_local! {
    static LINES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static TARGETS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl log::Log for ThreadLog {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        LINES.with(|lines| lines.borrow_mut().push(record.args().to_string()));
        TARGETS.with(|targets| targets.borrow_mut().push(record.target().to_owned()));
    }
    fn flush(&self) {}
}

fn logged_lines(body: impl FnOnce()) -> Vec<String> {
    static LOGGER: ThreadLog = ThreadLog;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    LINES.with(|lines| lines.borrow_mut().clear());
    TARGETS.with(|targets| targets.borrow_mut().clear());
    body();
    LINES.with(|lines| lines.borrow().clone())
}

#[test]
fn native_backend_reports_write_memory_files_once_and_only_when_on() {
    let root = tempfile::tempdir().unwrap();
    let diag = root.path().join("diag");
    let timing = Arc::new(Mutex::new(timing_with_events()));
    let backend = NativeRegenBackend::default();

    let report = MemoryReport::with(2.0, None, fake_clock());
    let on = logged_lines(|| backend.write_conversion_reports(&timing, Some(&report), &diag, 1.0).unwrap());
    assert!(diag.join("conversion_timing.json").is_file());
    assert!(diag.join("conversion_memory.json").is_file());
    assert!(diag.join("conversion_memory.md").is_file());
    assert!(!on.iter().any(|line| line == "memory report disabled"), "{on:?}");
    assert!(on.iter().any(|line| line.starts_with("memory report written: ")), "{on:?}");

    let off = logged_lines(|| backend.write_conversion_reports(&timing, None, &diag, 1.0).unwrap());
    assert!(diag.join("conversion_timing.json").is_file());
    assert!(!diag.join("conversion_memory.json").exists());
    assert!(!diag.join("conversion_memory.md").exists());
    assert_eq!(off, vec!["memory report disabled".to_owned()]);
    assert_eq!(TARGETS.with(|targets| targets.borrow().clone()), vec!["regen".to_owned()]);
}
