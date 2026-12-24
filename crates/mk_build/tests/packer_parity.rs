//! Packed-archive parity with the recorded goldens (`$MK_PARITY_DIR/c2/cases/game/<case>`).
//! BA2 bytes differ run to run, so archives are compared by member path + size + BLAKE3 of the extracted bytes.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use bsarchive_native::ArchiveReader;
use mk_build::hooks::BuildHooks;
use mk_build::packer::{PackOptions, pack_mod};
use serde_json::Value;

const MOD: &str = "B21_C2Fixture";
fn baseline_resources() -> PathBuf {
    std::env::var_os("MK_BASELINE_DIR").map_or_else(|| PathBuf::from("MK_BASELINE_DIR-is-not-set"), |dir| PathBuf::from(dir).join("py_creation_lib/python/creation_lib/resources"))
}
fn real_fo4() -> String {
    std::env::var("FO4_DIR").unwrap_or_else(|_| r"C:\Games\Fallout 4".into())
}

struct NoHooks;

impl BuildHooks for NoHooks {
    fn validate_authoring(&self, _: &Path) -> Result<Vec<String>, mk_build::BuildError> {
        Ok(Vec::new())
    }
    fn build_plugin(&self, _: &Path, _: &Path) -> Result<(), mk_build::BuildError> {
        Ok(())
    }
    fn pack_behavior_xml(&self, _: &Path, _: &Path) -> Result<(), mk_build::BuildError> {
        Ok(())
    }
    fn resize_textures(&self, _: &Path, _: &Path, _: u32, _: &[&str]) -> Result<(), mk_build::BuildError> {
        Ok(())
    }
    fn list_patches(&self, _: &Path) -> Result<Vec<String>, mk_build::BuildError> {
        Ok(Vec::new())
    }
    fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf {
        mod_dir.join(patch)
    }
    fn patch_plugin_name(&self, _: &Path, patch: &str) -> String {
        format!("{patch}.esp")
    }
    fn plugin_ext(&self, _: &Path, _: Option<&str>) -> String {
        "esp".to_string()
    }
}

fn copy_dir(src: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn apply_fs(mod_dir: &Path, kwargs: &Value) {
    let path = mod_dir.join(kwargs["path"].as_str().unwrap());
    assert_eq!(kwargs["root"], "MOD");
    match kwargs["op"].as_str().unwrap() {
        "delete" => {
            if path.is_dir() { fs::remove_dir_all(path).unwrap() } else { fs::remove_file(path).unwrap() }
        }
        "write" => {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let bytes = match (kwargs["text"].as_str(), kwargs["hexdata"].as_str()) {
                (Some(text), _) => text.as_bytes().to_vec(),
                (None, Some(hex)) => unhex(hex),
                _ => panic!("fs write without content"),
            };
            fs::write(path, bytes).unwrap();
        }
        op => panic!("unsupported fs op {op}"),
    }
}

fn options(kwargs: &Value, project: &Path) -> PackOptions<'static> {
    let flag = |key: &str| kwargs[key].as_bool().unwrap_or(false);
    let mut opts = PackOptions::new(MOD);
    opts.project_root = Some(project.to_path_buf());
    opts.xbox = flag("xbox");
    opts.ps = flag("ps");
    opts.expanded_archives = flag("expanded_archives");
    opts.archive_max_bytes = kwargs["archive_max_bytes"].as_u64();
    opts.fo4_ba2_target = kwargs["fo4_ba2_target"].as_str().unwrap_or("auto").to_string();
    opts.plugin_base_name = Some(MOD.to_string());
    opts.game = kwargs["game"].as_str().unwrap_or("fo4").to_string();
    opts.game_dir = match kwargs["game_dir"].as_str() {
        Some("<REALFO4>") => real_fo4(),
        _ => project.parent().unwrap().join("Fallout 4").to_string_lossy().into_owned(),
    };
    if kwargs["resource_dir"].as_str() == Some("<RES>") {
        opts.resource_dir = Some(baseline_resources());
    }
    opts
}

/// lowercased `/` path -> (size, blake3 hex) of every member of a BA2/BSA.
fn members(archive: &Path) -> BTreeMap<String, (u64, String)> {
    let reader = ArchiveReader::open(archive).unwrap();
    reader
        .list_files()
        .into_iter()
        .map(|name| {
            let bytes = reader.read_file(&name).unwrap();
            (name.replace('\\', "/").to_lowercase(), (bytes.len() as u64, blake3::hash(&bytes).to_hex().to_string()))
        })
        .collect()
}

fn golden_archives(tree: &Value) -> BTreeMap<String, BTreeMap<String, (u64, String)>> {
    let mut found = BTreeMap::new();
    for side in ["target", "mod"] {
        for entry in tree[side].as_array().into_iter().flatten().filter(|e| e.get("ba2").is_some()) {
            let name = entry["path"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
            let listing = entry["ba2"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| {
                    (
                        m["path"].as_str().unwrap().to_string(),
                        (m["size"].as_u64().unwrap(), m["blake3"].as_str().unwrap().to_string()),
                    )
                })
                .collect();
            found.insert(name, listing);
        }
    }
    found
}

fn run_case(case: &str) {
    let Some(parity) = common::parity_dir() else {
        eprintln!("MK_PARITY_DIR unset; skipping {case}");
        return;
    };
    let case_dir = parity.join("cases").join("game").join(case);
    let meta: Value = serde_json::from_slice(&fs::read(case_dir.join("case.json")).unwrap()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let mod_dir = project.join("mods").join(MOD);
    copy_dir(&parity.join("fixture").join("mods").join(MOD), &mod_dir);

    let mut last_error = None;
    for step in meta["steps"].as_array().unwrap() {
        let kwargs = &step["kwargs"];
        match step["api"].as_str().unwrap() {
            "fs" => apply_fs(&mod_dir, kwargs),
            "pack_mod" | "deploy_mod" => {
                let opts = options(kwargs, &project);
                last_error = pack_mod(&opts, &NoHooks).err().map(|err| err.to_string());
            }
            api => panic!("unsupported api {api}"),
        }
    }

    let golden_error = fs::read_to_string(case_dir.join("error.txt")).ok();
    if let Some(golden) = golden_error {
        let expected = golden.trim_end().split_once(": ").unwrap().1.to_string();
        let actual = last_error.expect("expected an error").replace(&project.to_string_lossy().into_owned(), "<PROJECT>");
        assert_eq!(actual, expected, "{case}");
        return;
    }
    assert_eq!(last_error, None, "{case}");

    let tree: Value = serde_json::from_slice(&fs::read(case_dir.join("tree.json")).unwrap()).unwrap();
    let expected = golden_archives(&tree);
    assert!(!expected.is_empty(), "{case}: golden has no archives");
    for (name, golden_members) in &expected {
        let built = mod_dir.join(name);
        assert!(built.is_file(), "{case}: {name} was not packed");
        let actual = members(&built);
        assert_eq!(&actual, golden_members, "{case}: {name} members differ");
    }
}

macro_rules! parity_cases {
    ($($name:ident),* $(,)?) => {
        $(#[test] fn $name() { run_case(stringify!($name)); })*
    };
}

parity_cases!(
    pack_native_pc,
    pack_native_og,
    pack_native_expanded,
    pack_expanded_cap_exceeded,
    pack_invalid_cap,
    packed,
    packed_og,
    expanded_archives,
    expanded_archives_roomy,
    xbox,
    xbox_no_textures,
    ps,
    ps_missing_wav,
    xbox_ps_no_textures,
);
