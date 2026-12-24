#![cfg(feature = "native-hooks")]

use std::fs;
use std::path::{Path, PathBuf};

use mk_build::BuildHooks;
use mk_build::hooks_native::NativeHooks;

fn parity_missing() -> bool {
    let missing = std::env::var_os("MK_PARITY_DIR").is_none_or(|dir| !std::path::Path::new(&dir).exists());
    if missing {
        eprintln!("skipped {}: MK_PARITY_DIR is not set", module_path!());
    }
    missing
}

fn fixture(name: &str) -> PathBuf {
    let parity = std::env::var("MK_PARITY_DIR").unwrap_or_default();
    PathBuf::from(parity).join("c13/g4/authoring/inputs").join(name)
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap().flatten() {
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn scratch() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
    fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

#[test]
fn builds_and_validates_clean_fixture() {
    if parity_missing() { return; }
    let src = fixture("Clean");
    if !src.is_dir() {
        eprintln!("skipping: {} missing", src.display());
        return;
    }
    let tmp = scratch();
    let mod_dir = tmp.path().join("Clean");
    copy_dir(&src, &mod_dir);
    let hooks = NativeHooks;
    assert_eq!(hooks.validate_authoring(&mod_dir.join("yaml")).unwrap(), Vec::<String>::new());
    let output = tmp.path().join("out").join("Clean.esp");
    hooks.build_plugin(&mod_dir.join("yaml"), &output).unwrap();
    assert!(output.is_file());
    assert_eq!(hooks.plugin_ext(&mod_dir, Some(&mod_dir.join("yaml").to_string_lossy())), "esp");
}

#[test]
fn patches_follow_python_layout() {
    let tmp = scratch();
    let yaml = tmp.path().join("patches").join("Alt").join("yaml");
    fs::create_dir_all(&yaml).unwrap();
    fs::write(yaml.join("plugin.yaml"), "plugin: Alt_Patch.esl\n").unwrap();
    fs::create_dir_all(tmp.path().join("patches").join("Empty")).unwrap();
    let hooks = NativeHooks;
    assert_eq!(hooks.list_patches(tmp.path()).unwrap(), ["Alt"]);
    assert_eq!(hooks.patch_plugin_name(tmp.path(), "Alt"), "Alt_Patch.esl");
    assert_eq!(hooks.patch_plugin_name(tmp.path(), "Nope"), "Nope.esp");
    assert_eq!(hooks.patch_yaml_dir(tmp.path(), "Alt"), yaml);
}
