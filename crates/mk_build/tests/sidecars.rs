use mk_build::sidecars::{deploy_precombine_sidecars, plugin_string_files, remove_loose_string_sidecars};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn touch(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn plugin_string_files_match_stem_and_extension() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("B21_Test.esp");
    for name in [
        "B21_Test_en.STRINGS",
        "b21_test_en.dlstrings",
        "B21_Test_en.ilstrings",
        "B21_TestOther_en.STRINGS",
        ".B21_Test.ckfix.tmp_en.STRINGS",
        "B21_Test_en.txt",
    ] {
        touch(&dir.path().join("Strings").join(name), b"s");
    }
    let names: Vec<String> = plugin_string_files(&plugin)
        .unwrap()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["B21_Test_en.STRINGS", "B21_Test_en.ilstrings", "b21_test_en.dlstrings"]);
    assert!(plugin_string_files(&dir.path().join("none").join("X.esp")).unwrap().is_empty());
}

#[test]
fn remove_sidecars_matches_only_the_mod_and_honours_keep_and_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let strings = dir.path().join("Strings");
    for name in [
        "B21_Test_en.STRINGS",
        "B21_Test.esm_en.ILSTRINGS",
        "B21_TestOther_en.STRINGS",
        "B21_Test_fr.STRINGS",
        "B21_Test_en.txt",
    ] {
        touch(&strings.join(name), b"s");
    }
    let keep = HashSet::from(["b21_test_fr.strings".to_string()]);
    let mut lines = Vec::new();
    let mut emit = |line: &str| lines.push(line.to_string());

    let dry = remove_loose_string_sidecars(dir.path(), "B21_Test", &mut emit, false, true, &keep).unwrap();
    assert_eq!(dry, ["Strings/B21_Test.esm_en.ILSTRINGS", "Strings/B21_Test_en.STRINGS"]);
    assert!(strings.join("B21_Test_en.STRINGS").exists());

    let removed = remove_loose_string_sidecars(dir.path(), "B21_Test", &mut emit, true, false, &keep).unwrap();
    assert_eq!(removed, dry);
    for survivor in ["B21_TestOther_en.STRINGS", "B21_Test_fr.STRINGS", "B21_Test_en.txt"] {
        assert!(strings.join(survivor).exists(), "{survivor}");
    }
    let missing = remove_loose_string_sidecars(&dir.path().join("x"), "B21_Test", &mut emit, false, false, &keep);
    assert!(missing.unwrap().is_empty());
    assert!(lines.contains(&"  Removed stale loose string: Strings/B21_Test_en.STRINGS".to_string()));
}

#[test]
fn remove_sidecars_leaves_tables_of_a_plugin_whose_name_extends_the_mod() {
    let dir = tempfile::tempdir().unwrap();
    let strings = dir.path().join("Strings");
    for name in [
        "B21_Test_en.STRINGS",
        "B21_Test_Spanish_Mexico.STRINGS",
        "B21_Test_Addon_en.STRINGS",
        "B21_Test_Addon_en.DLSTRINGS",
    ] {
        touch(&strings.join(name), b"s");
    }
    let mut emit = |_: &str| {};
    let mut removed =
        remove_loose_string_sidecars(dir.path(), "B21_Test", &mut emit, false, false, &HashSet::new()).unwrap();
    removed.sort();
    // Spanish_Mexico is one language whose name has an underscore, so that table is still the mod's own.
    assert_eq!(removed, ["Strings/B21_Test_Spanish_Mexico.STRINGS", "Strings/B21_Test_en.STRINGS"]);
    assert!(strings.join("B21_Test_Addon_en.STRINGS").exists());
    assert!(strings.join("B21_Test_Addon_en.DLSTRINGS").exists());
}

#[test]
fn precombine_sidecars_copy_and_prune_stale() {
    let dir = tempfile::tempdir().unwrap();
    let (mod_dir, data, target) = (dir.path().join("mod"), dir.path().join("mod/data"), dir.path().join("target"));
    fs::create_dir_all(&target).unwrap();
    touch(&mod_dir.join("B21_X.esp"), b"esp");
    touch(&data.join("B21_X.cdx"), b"cdx");
    touch(&target.join("B21_X - Geometry.csg"), b"stale");
    let names = vec!["B21_X - Geometry.csg".to_string(), "B21_X.cdx".to_string()];
    let mut lines = Vec::new();
    let mut emit = |line: &str| lines.push(line.to_string());
    let n = deploy_precombine_sidecars(&mod_dir.join("B21_X.esp"), &data, &target, &names, &mut emit).unwrap();
    assert_eq!(n, 1);
    assert_eq!(fs::read(target.join("B21_X.cdx")).unwrap(), b"cdx");
    assert!(!target.join("B21_X - Geometry.csg").exists());
    assert_eq!(lines, ["  Removed stale precombine sidecar: B21_X - Geometry.csg", "  Copied: B21_X.cdx"]);
}
