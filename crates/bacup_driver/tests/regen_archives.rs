//! Goldens: `<MK_PARITY_DIR>/cases/deploy/{archive_helpers,precombine_sidecars_*}` (skipped when `MK_PARITY_DIR` is unset).

mod regen_common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use regen_common::{parity_dir, temp_root, tree_tsv, write_file};
use bacup_driver::regen::RegenError;
use bacup_driver::regen::archives::{
    adopt_mod_named_archives, archives_for_labels, deploy_lod_settings, deploy_precombine_sidecars, expose_plugin_mod_dir,
    generated_archive_names, precombine_sidecar_names, remove_precombine_sidecars,
    remove_tracked_loose_deployment,
};
use serde_json::Value;

fn golden_dir(case: &str) -> Option<PathBuf> {
    parity_dir().map(|dir| dir.join("b8").join("cases").join("deploy").join(case))
}

fn fixture_dir(case: &str) -> Option<PathBuf> {
    parity_dir().map(|dir| dir.join("b8").join("fixture").join("tg2").join("deploy").join(case))
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read golden json")).expect("parse golden json")
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from).into_iter().map(|e| e.expect("walk")) {
        let rel = entry.path().strip_prefix(from).expect("under root");
        let dest = to.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&dest).expect("mkdir");
        } else {
            fs::create_dir_all(dest.parent().expect("parent")).expect("mkdir");
            fs::copy(entry.path(), &dest).expect("copy");
        }
    }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().expect("array").iter().map(|v| v.as_str().expect("string").to_owned()).collect()
}

fn call_returned<'a>(result: &'a Value, label: &str) -> &'a Value {
    let calls = result["calls"].as_array().expect("calls");
    let call = calls.iter().find(|c| c["label"] == label).unwrap_or_else(|| panic!("no call {label}"));
    &call["returned"]
}

fn archive_helpers_sample(data: &Path) -> Vec<String> {
    let names: BTreeSet<String> = fs::read_dir(data)
        .expect("read data")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    let mut sample: Vec<String> = names.into_iter().collect();
    sample.push("seventysix - main.ba2".to_owned());
    sample.push("SeventySix - Main.ba2".to_owned());
    sample
}

#[test]
fn archive_helpers_match_golden() {
    let (Some(golden), Some(fixture)) = (golden_dir("archive_helpers"), fixture_dir("archive_helpers")) else {
        return;
    };
    let result = read_json(&golden.join("result.json"));
    let data = fixture.join("Fallout4").join("Data");
    let out = fixture.join("project").join("mods").join("SeventySix");
    let sample = archive_helpers_sample(&data);

    let label_sets: Vec<(&str, Vec<&str>)> = vec![
        ("_archives_for_labels['Meshes']", vec!["Meshes"]),
        ("_archives_for_labels['Meshes', 'MeshesExtra']", vec!["Meshes", "MeshesExtra"]),
        ("_archives_for_labels['Textures']", vec!["Textures"]),
        ("_archives_for_labels['LOD', 'LODTextures']", vec!["LOD", "LODTextures"]),
        ("_archives_for_labels['Sounds']", vec!["Sounds"]),
        ("_archives_for_labels['Main', 'Animations']", vec!["Main", "Animations"]),
        ("_archives_for_labels[]", vec![]),
    ];
    for (label, wanted) in label_sets {
        assert_eq!(strings(call_returned(&result, label)), archives_for_labels(&sample, &wanted), "{label}");
    }

    let deployed = generated_archive_names(&data, &["SeventySix.esm".to_owned()]).expect("deployed");
    assert_eq!(strings(call_returned(&result, "_deployed_archive_names")), deployed);
    let deployed_two = generated_archive_names(&data, &["SeventySix.esm".to_owned(), "Other.esp".to_owned()]).expect("two");
    assert_eq!(strings(call_returned(&result, "_deployed_archive_names[two]")), deployed_two);
    let output = generated_archive_names(&out, &["SeventySix.esm".to_owned()]).expect("output");
    assert_eq!(strings(call_returned(&result, "_output_archive_names")), output);

    let plugins = ["SeventySix.esm".to_owned(), "Beta.esp".to_owned()];
    assert_eq!(strings(call_returned(&result, "_precombine_sidecar_names")), precombine_sidecar_names(&plugins));

    let temp = temp_root();
    copy_tree(&fixture, temp.path());
    let temp_out = temp.path().join("project").join("mods").join("SeventySix");
    let temp_data = temp.path().join("Fallout4").join("Data");
    let deployed_count = deploy_precombine_sidecars(&temp_out, &temp_data, &plugins).expect("deploy sidecars");
    assert_eq!(call_returned(&result, "_deploy_precombine_sidecars"), &Value::from(deployed_count));
    let removed = remove_precombine_sidecars(&temp_data, &["SeventySix.esm".to_owned(), "Beta.esp".to_owned(), "Gone.esm".to_owned()])
        .expect("remove sidecars");
    assert_eq!(strings(call_returned(&result, "_remove_precombine_sidecars")), removed);

    let expected_after = fs::read_to_string(golden.join("after.tsv")).expect("after.tsv");
    let expected_data_lines: Vec<&str> = expected_after.trim_end().lines().filter(|l| l.starts_with("Fallout4/Data/")).collect();
    let actual_data_lines: Vec<String> = tree_tsv(temp.path()).lines().filter(|l| l.starts_with("Fallout4/Data/")).map(str::to_owned).collect();
    assert_eq!(expected_data_lines, actual_data_lines);
}

#[test]
fn precombine_sidecar_deploy_matches_golden_state() {
    for case in [
        "precombine_sidecars_present",
        "precombine_sidecars_absent_removes_stale",
        "precombine_sidecars_only_under_data_subdir",
    ] {
        let (Some(golden), Some(fixture)) = (golden_dir(case), fixture_dir(case)) else {
            return;
        };
        let call = read_json(&golden.join("case.json"));
        let plugins = strings(&call["call"]["plugin_names"]);
        let names = precombine_sidecar_names(&plugins);

        let temp = temp_root();
        copy_tree(&fixture, temp.path());
        let mod_dir = fs::read_dir(temp.path().join("project").join("mods")).expect("mods").next().expect("one mod").expect("entry").path();
        deploy_precombine_sidecars(&mod_dir, &temp.path().join("Fallout4").join("Data"), &plugins).expect(case);

        let expected: Vec<String> = fs::read_to_string(golden.join("after.tsv"))
            .expect("after.tsv")
            .trim_end()
            .lines()
            .filter(|l| {
                let rel = l.split('\t').next().unwrap_or_default();
                rel.strip_prefix("Fallout4/Data/").is_some_and(|name| names.iter().any(|n| n == name))
            })
            .map(str::to_owned)
            .collect();
        let actual: Vec<String> = tree_tsv(temp.path())
            .lines()
            .filter(|l| {
                let rel = l.split('\t').next().unwrap_or_default();
                rel.strip_prefix("Fallout4/Data/").is_some_and(|name| names.iter().any(|n| n == name))
            })
            .map(str::to_owned)
            .collect();
        assert_eq!(expected, actual, "{case}");
    }
}

#[test]
fn archives_for_labels_takes_numbered_shards_not_siblings() {
    let names = [
        "Mod - Meshes.ba2",
        "Mod - Meshes2_xbox.ba2",
        "Mod - MeshesExtra1.ba2",
        "Mod - Textures.bsa",
        "Mod - Main.txt",
        "Mod.esm",
        "Other - Textures1.ba2",
    ];
    assert_eq!(
        archives_for_labels(&names, &["Meshes"]),
        vec!["Mod - Meshes.ba2", "Mod - Meshes2_xbox.ba2"]
    );
    assert_eq!(archives_for_labels(&names, &["Textures"]), vec!["Mod - Textures.bsa", "Other - Textures1.ba2"]);
}

#[test]
fn tracked_loose_deployment_removes_files_prunes_dirs_and_manifest() {
    let temp = temp_root();
    let data = temp.path().join("Data");
    write_file(&data, "Meshes/Sub/b.nif", b"b");
    write_file(&data, "Meshes/a.nif", b"a");
    write_file(&data, "Textures/keep.dds", b"k");
    write_file(
        &data,
        ".bacup-loose-Mod.json",
        br#"{"files":[{"rel":"Meshes/a.nif"},{"rel":"Meshes/Sub/b.nif"},{"rel":"../escape.nif"},{"rel":"/abs.nif"},{"rel":"Meshes/missing.nif"}]}"#,
    );

    let removed = remove_tracked_loose_deployment(&data, "Mod").expect("remove");
    assert_eq!(removed, vec!["Meshes/a.nif", "Meshes/Sub/b.nif"]);
    assert!(!data.join("Meshes").exists());
    assert!(data.join("Textures/keep.dds").is_file());
    assert!(!data.join(".bacup-loose-Mod.json").exists());
}

#[test]
fn unreadable_loose_manifest_is_dropped_and_removes_nothing() {
    let temp = temp_root();
    let data = temp.path().join("Data");
    write_file(&data, "Meshes/a.nif", b"a");
    write_file(&data, ".bacup-loose-Mod.json", b"not json");

    assert!(remove_tracked_loose_deployment(&data, "Mod").expect("remove").is_empty());
    assert!(data.join("Meshes/a.nif").is_file());
    assert!(!data.join(".bacup-loose-Mod.json").exists());
}

#[test]
fn lod_settings_copy_only_lod_files_recursively() {
    let temp = temp_root();
    let output = temp.path().join("out");
    let data = temp.path().join("Data");
    write_file(&output, "data/LODSettings/Appalachia.lod", b"a");
    write_file(&output, "data/LODSettings/sub/Other.LOD", b"b");
    write_file(&output, "data/LODSettings/notes.txt", b"n");

    assert_eq!(deploy_lod_settings(&output, &data).expect("lod"), 2);
    assert!(data.join("LODSettings/Appalachia.lod").is_file());
    assert!(data.join("LODSettings/sub/Other.LOD").is_file());
    assert!(!data.join("LODSettings/notes.txt").exists());
}

#[test]
fn plugin_alias_exists_only_while_guard_lives() {
    let temp = temp_root();
    let project = temp.path();
    write_file(project, "mods/OblivionRemastered/Oblivion.esm", b"plugin");

    let alias = project.join("mods/OblivionRemastered/OblivionRemastered.esm");
    {
        let _guard = expose_plugin_mod_dir("OblivionRemastered", "Oblivion.esm", project).expect("expose");
        assert_eq!(fs::read(&alias).expect("alias"), b"plugin");
    }
    assert!(!alias.exists());
    assert!(project.join("mods/OblivionRemastered/Oblivion.esm").is_file());
}

#[test]
fn plugin_alias_is_skipped_when_names_match() {
    let temp = temp_root();
    write_file(temp.path(), "mods/FNV/FNV.esm", b"plugin");
    let _guard = expose_plugin_mod_dir("FNV", "FNV.esm", temp.path()).expect("expose");
    assert_eq!(fs::read_dir(temp.path().join("mods/FNV")).expect("dir").count(), 1);
}

#[test]
fn plugin_alias_refusals_match_the_baseline_cases() {
    let temp = temp_root();
    let project = temp.path();
    write_file(project, "mods/OblivionRemastered/Oblivion.esm", b"plugin");
    write_file(project, "mods/OblivionRemastered/OblivionRemastered.esm", b"taken");

    let invalid = expose_plugin_mod_dir("a/b", "Oblivion.esm", project).err().expect("invalid name");
    assert!(matches!(invalid, RegenError::Invalid(_)));
    let unregistered = expose_plugin_mod_dir("OblivionRemastered", "Mystery.esm", project).err().expect("unregistered");
    assert!(matches!(unregistered, RegenError::Invalid(ref m) if m == "unsupported conversion output plugin: Mystery.esm"));
    let missing_dir = expose_plugin_mod_dir("Nope", "Oblivion.esm", project).err().expect("missing dir");
    assert!(matches!(missing_dir, RegenError::NotFound(_)));
    let taken = expose_plugin_mod_dir("OblivionRemastered", "Oblivion.esm", project).err().expect("alias exists");
    assert!(matches!(taken, RegenError::Io(ref e) if e.kind() == std::io::ErrorKind::AlreadyExists));
    assert_eq!(fs::read(project.join("mods/OblivionRemastered/OblivionRemastered.esm")).expect("existing"), b"taken");
}

#[test]
fn deploy_renames_mod_named_archives_to_the_plugin_stem() {
    let temp = temp_root();
    let root = temp.path().join("MyFNV");
    write_file(&root, "MyFNV - Main.ba2", b"main");
    write_file(&root, "MyFNV - Textures.ba2", b"textures");
    let plugin = ["FNV.esm".to_owned()];
    adopt_mod_named_archives(&root, &plugin).unwrap();
    assert_eq!(generated_archive_names(&root, &plugin).unwrap(), ["FNV - Main.ba2", "FNV - Textures.ba2"]);
    assert_eq!(fs::read(root.join("FNV - Main.ba2")).unwrap(), b"main");
    assert!(!root.join("MyFNV - Main.ba2").exists());
}

#[test]
fn deploy_keeps_a_newer_plugin_named_archive() {
    let temp = temp_root();
    let root = temp.path().join("MyFO3");
    let old = write_file(&root, "MyFO3 - Main.ba2", b"old");
    write_file(&root, "FO3 - Main.ba2", b"new");
    let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::options().write(true).open(&old).unwrap().set_modified(past).unwrap();
    adopt_mod_named_archives(&root, &["FO3.esm".to_owned()]).unwrap();
    assert_eq!(fs::read(root.join("FO3 - Main.ba2")).unwrap(), b"new");
}
