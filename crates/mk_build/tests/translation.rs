//! `mk_build::translation` against the recorded goldens in `$MK_PARITY_DIR/c11` (skips without it).
//! Goldens come from `tools/parity/capture_c11.py`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mk_build::translation::{
    RestoreReport, Tables, collect_translatable_strings, find_translatable_paths, is_translatable_field,
    restore_localized_values, translate_mod,
};
use serde_json::Value;
use walkdir::WalkDir;

fn parity_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("MK_PARITY_DIR")?).join("c11");
    dir.join("cases.json").is_file().then_some(dir)
}

fn cases(dir: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(dir.join("cases.json")).unwrap()).unwrap()
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in WalkDir::new(from).into_iter().flatten().filter(|e| e.file_type().is_file()) {
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(entry.path(), target).unwrap();
    }
}

fn snapshot(root: &Path) -> BTreeMap<String, Value> {
    let yaml_dir = root.join("yaml");
    WalkDir::new(&yaml_dir)
        .into_iter()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "yaml"))
        .map(|e| {
            let rel = e.path().strip_prefix(&yaml_dir).unwrap().to_string_lossy().replace('\\', "/");
            let parsed = serde_saphyr::from_str::<Value>(&fs::read_to_string(e.path()).unwrap())
                .unwrap_or_else(|_| Value::String("<unparseable>".into()));
            (rel, parsed)
        })
        .collect()
}

fn expected_files(case: &Value) -> BTreeMap<String, Value> {
    case["files"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn fake(text: &str, target: &str) -> Result<String, String> {
    if target == "pol_Latn" && text.contains("Fail") {
        return Err("model failure".into());
    }
    Ok(format!("[{target}]{text}"))
}

fn fixture_copy(parity: &Path, name: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let mod_dir = tmp.path().join("mod");
    copy_tree(&parity.join(name), &mod_dir);
    (tmp, mod_dir)
}

fn run_translate(parity: &Path, case: &str, flags: Option<&str>, extra: Option<(&str, &str)>) {
    let cases = cases(parity);
    let (_tmp, mod_dir) = fixture_copy(parity, "fixture_translate");
    if let Some(flags) = flags {
        let path = mod_dir.join("yaml/plugin.yaml");
        let text = fs::read_to_string(&path).unwrap().replace("flags: 512", &format!("flags: {flags}"));
        fs::write(path, text).unwrap();
    }
    if let Some((rel, body)) = extra {
        fs::write(mod_dir.join("yaml/records").join(rel), body).unwrap();
    }

    let report = translate_mod(&mod_dir, &fake, &mut |_| {}).unwrap();
    let want = &cases[case]["report"];
    assert_eq!(report.translated as u64, want["translated"].as_u64().unwrap(), "{case}");
    assert_eq!(report.skipped as u64, want["skipped"].as_u64().unwrap(), "{case}");
    assert_eq!(report.errors.len(), want["errors"].as_array().unwrap().len(), "{case}");
    assert_eq!(snapshot(&mod_dir), expected_files(&cases[case]), "{case}");
}

#[test]
fn translate_mod_matches_baseline() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    run_translate(&parity, "translate_ok", None, None);
}

#[test]
fn string_flags_are_parsed_like_the_baseline() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    run_translate(&parity, "translate_flag_hex_string", Some("\"0x200\""), None);
}

#[test]
fn a_broken_file_is_reported_and_blocks_the_localized_flag() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    run_translate(&parity, "translate_with_bad_file", None, Some(("OMOD/broken.yaml", "fields: [unclosed\n")));
}

#[test]
fn field_detection_matches_baseline() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    let cases = cases(&parity);
    for row in cases["is_translatable"].as_array().unwrap() {
        let (key, value, want) = (row[0].as_str().unwrap(), &row[1], row[2].as_bool().unwrap());
        assert_eq!(is_translatable_field(key, value), want, "{key} {value}");
    }
    for (rel, want) in cases["find_paths"].as_object().unwrap() {
        let text = fs::read_to_string(parity.join("fixture_translate/yaml/records").join(rel)).unwrap();
        let doc: Value = serde_saphyr::from_str(&text).unwrap();
        let got: serde_json::Map<String, Value> =
            find_translatable_paths(&doc).into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        assert_eq!(Value::Object(got), *want, "{rel}");
    }
}

fn run_restore(parity: &Path, with_strings: bool) -> (RestoreReport, PathBuf, tempfile::TempDir) {
    let (tmp, mod_dir) = fixture_copy(parity, "fixture_restore");
    if with_strings {
        fs::create_dir_all(mod_dir.join("data/Strings")).unwrap();
    }
    let tables: Tables = cases(parity)["tables_names"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(lang, rows)| {
            let table = rows.as_object().unwrap().iter().map(|(id, s)| (id.parse().unwrap(), s.as_str().unwrap().into()));
            (lang.clone(), table.collect())
        })
        .collect();
    let report = restore_localized_values(&mod_dir, None, &|_, _| Ok(tables.clone()), &mut |_| {});
    (report, mod_dir, tmp)
}

#[test]
fn restore_localized_values_matches_baseline() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    let want = &cases(&parity)["restore"];
    let (report, mod_dir, _tmp) = run_restore(&parity, true);
    let w = &want["report"];
    let got = [report.records, report.fields, report.unresolved, report.languages].map(|n| n as u64);
    let expected = ["records", "fields", "unresolved", "languages"].map(|k| w[k].as_u64().unwrap());
    assert_eq!(got, expected);
    assert!(report.errors.is_empty());
    assert_eq!(report.strings_dir.unwrap(), mod_dir.join("data/Strings"));
    assert_eq!(snapshot(&mod_dir), expected_files(want));
}

#[test]
fn restore_without_a_strings_dir_reports_it() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    let want = &cases(&parity)["restore_no_strings_dir"];
    let (report, mod_dir, _tmp) = run_restore(&parity, false);
    assert_eq!(report.errors, ["no string tables found for B21_Test.esl"]);
    assert_eq!(report.strings_dir, None);
    assert_eq!(snapshot(&mod_dir), expected_files(want));
}

#[test]
fn collect_lists_each_distinct_string_once() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    let (_tmp, mod_dir) = fixture_copy(&parity, "fixture_translate");
    let mut strings = collect_translatable_strings(&mod_dir).unwrap();
    strings.sort();
    assert_eq!(strings, ["Fail on Polish", "Plasma Gun", "Superior range.", "Test Barrel"].map(String::from));
}

fn assert_bytes(parity: &Path, case: &str, mod_dir: &Path) {
    for (rel, want) in cases(parity)[case].as_object().unwrap() {
        let got = fs::read_to_string(mod_dir.join("yaml").join(rel)).unwrap();
        assert_eq!(got, want.as_str().unwrap(), "{case}: {rel}");
    }
}

#[test]
fn translate_keeps_comments_and_matches_baseline_bytes() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    let (_tmp, mod_dir) = fixture_copy(&parity, "fixture_bytes_translate");
    let report = translate_mod(&mod_dir, &fake, &mut |_| {}).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_bytes(&parity, "bytes_translate", &mod_dir);
}

#[test]
fn restore_keeps_comments_and_matches_baseline_bytes() {
    let Some(parity) = parity_dir() else { return eprintln!("MK_PARITY_DIR unset; skipping") };
    let (_tmp, mod_dir) = fixture_copy(&parity, "fixture_bytes_restore");
    fs::create_dir_all(mod_dir.join("data/Strings")).unwrap();
    let tables: Tables = cases(&parity)["tables_names"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(lang, rows)| {
            let table = rows.as_object().unwrap().iter().map(|(id, s)| (id.parse().unwrap(), s.as_str().unwrap().into()));
            (lang.clone(), table.collect())
        })
        .collect();
    let report = restore_localized_values(&mod_dir, None, &|_, _| Ok(tables.clone()), &mut |_| {});
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_bytes(&parity, "bytes_restore", &mod_dir);
}
