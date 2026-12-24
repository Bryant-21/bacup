//! Against recorded goldens (`data/parity/b1/*.json`); skipped unless `MK_PARITY_DIR` names `data/parity`.

use std::path::{Path, PathBuf};

use bacup_driver::util::lod_settings::{
    available_profiles, cross_game_default_settings, load_profile_settings,
};
use bacup_driver::util::timing_report::TimingReport;
use bacup_driver::util::version_stamp::read_plugin_snam_header;
use serde_json::Value;

fn golden(name: &str) -> Option<Value> {
    let Some(dir) = std::env::var_os("MK_PARITY_DIR") else {
        eprintln!("skipped {name}: MK_PARITY_DIR is not set");
        return None;
    };
    let path = PathBuf::from(dir).join("b1").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Some(serde_json::from_str(&text).expect("golden is JSON"))
}

fn decode_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

fn scratch_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lod_settings_parity_{tag}_{}", std::process::id()))
}

#[test]
fn timing_report_json_matches_baseline() {
    let Some(g) = golden("timing_report.json") else {
        return;
    };
    let mut report = TimingReport::new();
    for input in g["inputs"].as_array().unwrap() {
        let fields: Vec<(&str, Value)> = input["fields"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        report.record(
            input["name"].as_str().unwrap(),
            input["elapsed"].as_f64().unwrap(),
            &fields,
        );
    }

    let dir = scratch_dir("timing");
    let target = dir.join("nested").join("conversion_timing.json");
    report
        .write_json(&target, g["total_elapsed_seconds"].as_f64())
        .unwrap();
    let actual: Value = serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    assert_eq!(actual, g["expected"]);
}

#[test]
fn version_stamp_snam_matches_baseline() {
    let Some(g) = golden("version_stamp.json") else {
        return;
    };
    let dir = scratch_dir("snam");
    std::fs::create_dir_all(&dir).unwrap();
    for (case_id, case) in g["cases"].as_object().unwrap() {
        let path = dir.join(format!("{case_id}.esm"));
        std::fs::write(&path, decode_hex(case["bytes_hex"].as_str().unwrap())).unwrap();
        let actual = read_plugin_snam_header(&path);
        assert_eq!(
            actual.as_deref(),
            case["expected"].as_str(),
            "case {case_id}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn lod_settings_match_baseline() {
    let Some(g) = golden("lod_settings.json") else {
        return;
    };
    let fo4_defaults = &g["fo4_defaults"];
    assert_eq!(cross_game_default_settings(fo4_defaults), g["cross_game"]);

    // The goldens' combined FNV+FO3 pair maps to fnv:fo4 and fo3:fo4, which ship the same profile.
    let pairs = |key: &str| -> Vec<String> {
        if key == concat!("fnvfo3", ":fo4") { vec!["fnv:fo4".into(), "fo3:fo4".into()] } else { vec![key.to_owned()] }
    };
    for (key, profiles) in g["available"].as_object().unwrap() {
        let expected: Vec<&str> = profiles
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        for pair in pairs(key) {
            assert_eq!(available_profiles(&pair), expected, "pair {pair}");
        }
    }

    let code_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    for case in g["cases"].as_array().unwrap() {
        for pair in pairs(case["pair_id"].as_str().unwrap()) {
            let actual = load_profile_settings(
                std::slice::from_ref(&code_root),
                case["profile"].as_str(),
                case["lod_mode"].as_str().unwrap(),
                &pair,
                fo4_defaults,
            )
            .unwrap();
            assert_eq!(actual, case["expected"], "case {case} as {pair}");
        }
    }
}
