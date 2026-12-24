mod common;

use std::fs;

use mk_build::ini::{IniFlavor, register_runtime_archives, remove_archives};
use mk_build::ini_state::{restore_state, write_state};

const CASES: [&str; 8] = ["lf", "crlf", "mixed", "lone_cr", "bom", "no_trailing_newline", "missing", "non_ascii"];

#[test]
fn ini_edits_and_state_file_match_baseline_bytes() {
    let Some(root) = common::parity_dir() else { return };
    // The goldens come from Python on Windows (os.linesep == "\r\n").
    if !cfg!(windows) {
        return;
    }
    let dir = root.join("ini_newlines");
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    let names: Vec<String> =
        manifest["names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect();

    for case in CASES {
        let golden = dir.join(case);
        let work = tempfile::tempdir().unwrap();
        let ini = work.path().join("sub").join("Fallout4Custom.ini");
        fs::create_dir_all(ini.parent().unwrap()).unwrap();
        if manifest[case]["has_input"].as_bool().unwrap() {
            fs::copy(golden.join("input.ini"), &ini).unwrap();
        }
        let state = work.path().join("state.json");

        assert!(write_state(&state, &ini).unwrap(), "{case}: state written");
        assert_eq!(fs::read(&state).unwrap(), fs::read(golden.join("state.json")).unwrap(), "{case}: state.json");

        let added = register_runtime_archives(&names, &ini, &golden.join("base.ini"), IniFlavor::Regen).unwrap();
        assert_eq!(serde_json::json!(added), manifest[case]["added"], "{case}: added");
        assert_eq!(fs::read(&ini).unwrap(), fs::read(golden.join("register.ini")).unwrap(), "{case}: register");

        let removed = remove_archives(&added, &ini).unwrap();
        assert_eq!(serde_json::json!(removed), manifest[case]["removed"], "{case}: removed");
        assert_eq!(fs::read(&ini).unwrap(), fs::read(golden.join("remove.ini")).unwrap(), "{case}: remove");

        let restored = restore_state(&state, &ini).unwrap();
        assert_eq!(restored, manifest[case]["restored"].as_bool().unwrap(), "{case}: restored");
        let expected = fs::read(golden.join("restore.ini")).unwrap();
        if expected == b"<absent>" {
            assert!(!ini.exists(), "{case}: ini absent");
        } else {
            assert_eq!(fs::read(&ini).unwrap(), expected, "{case}: restore");
        }
    }
}
