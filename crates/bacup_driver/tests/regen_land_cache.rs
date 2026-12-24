//! `land_cache/*` goldens: tree bytes (with the marker's `written_at` normalised as in the
//! capture), directory sets and the call results.

mod regen_common;

use std::path::{Path, PathBuf};

use bacup_driver::regen::RegenError;
use bacup_driver::regen::land_cache::*;
use bacup_driver::regen::sources::resolve_source_plugins;
use serde_json::{Value, json};

fn names() -> Vec<String> {
    vec!["SeventySix.esm".to_owned()]
}

fn copy_fixture(src: &Path, dst: &Path) {
    for entry in walkdir::WalkDir::new(src).min_depth(1) {
        let entry = entry.unwrap();
        let target = dst.join(entry.path().strip_prefix(src).unwrap());
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
        } else {
            mk_build::fsutil::copy2_fast(entry.path(), &target).unwrap();
        }
    }
}

fn norm(text: &str, root: &Path) -> String {
    let root = root.to_string_lossy().replace('\\', "/");
    text.replace('\\', "/").replace(&root, "<ROOT>")
}

fn error_json(err: &RegenError, root: &Path) -> Value {
    let (kind, message) = match err {
        RegenError::NotFound(m) => ("FileNotFoundError", m.clone()),
        RegenError::Invalid(m) if m.starts_with("AttributeError: ") => ("AttributeError", m["AttributeError: ".len()..].to_owned()),
        RegenError::Native(m) => ("RuntimeError", m.clone()),
        other => ("Other", other.to_string()),
    };
    json!({"type": kind, "message": norm(&message, root)})
}

fn call(label: &str, root: &Path, result: Result<Value, RegenError>) -> Value {
    match result {
        Ok(returned) => json!({"label": label, "returned": returned}),
        Err(err) => json!({"label": label, "error": error_json(&err, root)}),
    }
}

fn esm() -> Vec<u8> {
    let mut bytes = b"TES4".to_vec();
    for _ in 0..8 {
        bytes.extend(0..=255u8);
    }
    bytes
}

fn normalise_marker(out: &Path) {
    let re = regex::Regex::new(r#""written_at": "[^"]*""#).unwrap();
    for entry in walkdir::WalkDir::new(out).into_iter().filter_map(Result::ok) {
        if entry.path().extension().is_some_and(|e| e == "json")
            && let Ok(text) = std::fs::read_to_string(entry.path())
        {
            std::fs::write(entry.path(), re.replace(&text, r#""written_at": "1970-01-01T00:00:00Z""#).as_bytes()).unwrap();
        }
    }
}

fn dirs_of(root: &Path) -> Vec<String> {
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

fn calls_for(name: &str, root: &Path) -> Vec<Value> {
    let out = root.join("project/mods/SeventySix");
    let data = root.join("fo76/Data");
    let extracted = root.join("fo76_extracted");
    let n = names();
    let check = |label: &str| call(label, root, check_land_cache(&out, &n, Some(&data), &extracted).map(|w| json!(w)));
    let count = |r: std::io::Result<usize>| r.map(|c| json!(c)).map_err(RegenError::from);
    let terrain_only = |out: &Path| {
        restore_land_cache_terrain_assets_through(out, &regen_core::Sink::loose(out.join("data"))).map(|c| json!(c))
    };
    match name {
        "snapshot_full" | "snapshot_replaces_previous_cache" | "snapshot_no_terrain_assets" | "snapshot_no_esm" => {
            let result = snapshot_land_cache(&out, &n, Some(&data), &extracted).map(|b| json!(b));
            vec![call("_snapshot_land_cache", root, result)]
        }
        "snapshot_from_run_ok" | "snapshot_from_run_failure" => {
            let fail = name.ends_with("failure");
            let save = |tmp: &Path| {
                std::fs::write(tmp, esm())?;
                if fail { Err(RegenError::Native("synthetic save failure".into())) } else { Ok(()) }
            };
            let result = snapshot_land_cache_from_run(&out, &n, &save, Some(&data), &extracted).map(|b| json!(b));
            vec![call("_snapshot_land_cache_from_run", root, result)]
        }
        "snapshot_source_signature_variants" => {
            let nope = vec!["Nope.esm".to_owned()];
            let only_extracted = root.join("only_extracted_data");
            vec![
                call("sig[data_dir]", root, Ok(source_plugin_signature(&n, Some(&data), &extracted))),
                call("sig[data_dir_none]", root, Ok(source_plugin_signature(&n, None, &extracted))),
                call("sig[empty_data_dir]", root, Ok(source_plugin_signature(&n, Some(&only_extracted), &extracted))),
                call("sig[neither]", root, Ok(source_plugin_signature(&nope, Some(&data), &extracted))),
                call("_resolve_source_plugins[error]", root, resolve_source_plugins(&nope, Some(&data), &extracted).map(|p| json!(p))),
                call(
                    "_resolve_source_plugins[ok]",
                    root,
                    resolve_source_plugins(&n, Some(&data), &extracted)
                        .map(|p| json!(p.iter().map(|p| norm(&p.to_string_lossy(), root)).collect::<Vec<_>>())),
                ),
            ]
        }
        "restore_all" => vec![call("_restore_land_cache_assets", root, count(restore_land_cache_assets(&out)))],
        "restore_terrain_only" => vec![call("_restore_land_cache_terrain_assets", root, terrain_only(&out))],
        "restore_without_cache_dir" => vec![
            call("_restore_land_cache_assets", root, count(restore_land_cache_assets(&out))),
            call("_restore_land_cache_terrain_assets", root, terrain_only(&out)),
        ],
        "check_fresh" | "check_stale_source" | "check_missing_cache" => vec![check("_check_land_cache")],
        "check_marker_variants" => {
            let mut calls = vec![check("no_marker")];
            for variant in ["invalid", "empty_source", "list"] {
                std::fs::copy(out.join("variants").join(format!("{variant}.json")), out.join(".regen_land_cache.json")).unwrap();
                calls.push(check(variant));
            }
            calls
        }
        other => panic!("unknown case {other}"),
    }
}

#[test]
fn land_cache_goldens() {
    let Some(parity) = regen_common::parity_dir() else {
        eprintln!("MK_PARITY_DIR unset: skipping");
        return;
    };
    let parity = if parity.join("b8").is_dir() { parity.join("b8") } else { parity };
    let cases = parity.join("cases/land_cache");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&cases).unwrap().map(|e| e.unwrap().path()).collect();
    dirs.sort();
    let mut count = 0;
    for case_dir in dirs {
        let name = case_dir.file_name().unwrap().to_string_lossy().into_owned();
        let tmp = regen_common::temp_root();
        let root = tmp.path().join("r");
        std::fs::create_dir_all(&root).unwrap();
        copy_fixture(&parity.join("fixture/tg2/land_cache").join(&name), &root);

        let calls = calls_for(&name, &root);
        normalise_marker(&root.join("project/mods/SeventySix"));

        let expected: Value = serde_json::from_str(&std::fs::read_to_string(case_dir.join("result.json")).unwrap()).unwrap();
        assert_eq!(expected["calls"], Value::Array(calls), "{name}: call results");
        let want_tsv = std::fs::read_to_string(case_dir.join("after.tsv")).unwrap();
        assert_eq!(want_tsv.trim_end(), regen_common::tree_tsv(&root), "{name}: tree");
        let want_dirs = std::fs::read_to_string(case_dir.join("after_dirs.txt")).unwrap();
        assert_eq!(want_dirs.lines().map(str::to_owned).collect::<Vec<_>>(), dirs_of(&root), "{name}: dirs");
        count += 1;
    }
    assert_eq!(count, 14);
    eprintln!("land_cache cases passed: {count}");
}
