mod common;

use std::fs;
use std::path::{Path, PathBuf};

use mk_build::BuildError;
use mk_build::BuildHooks;
use mk_build::loose_deploy::{LooseDeployOptions, deploy_loose_assets};
use mk_build::loose_manifest::{manifest_path, read_manifest};
use mk_core::py_json::dumps_indent2_sorted;
use serde_json::Value;

/// Mirrors the capture stub: behavior XML -> HKX writes `HKX-STUB\n` + the XML bytes.
struct StubHooks;

impl BuildHooks for StubHooks {
    fn validate_authoring(&self, _: &Path) -> Result<Vec<String>, BuildError> {
        Ok(Vec::new())
    }
    fn build_plugin(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
        Ok(())
    }
    fn pack_behavior_xml(&self, xml: &Path, hkx: &Path) -> Result<(), BuildError> {
        let mut bytes = b"HKX-STUB\n".to_vec();
        bytes.extend(fs::read(xml).map_err(|source| BuildError::Io { path: xml.to_path_buf(), source })?);
        fs::write(hkx, bytes).map_err(|source| BuildError::Io { path: hkx.to_path_buf(), source })
    }
    fn resize_textures(&self, src: &Path, dst: &Path, max_px: u32, _: &[&str]) -> Result<(), BuildError> {
        fs::write(dst.join(format!("resized_{max_px}.marker")), src.display().to_string()).unwrap();
        Ok(())
    }
    fn list_patches(&self, _: &Path) -> Result<Vec<String>, BuildError> {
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

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

struct Run {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    data: PathBuf,
    mod_dir: PathBuf,
}

fn fixture_run(parity: &Path) -> Run {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let mod_dir = project.join("mods").join("B21_C2Fixture");
    copy_dir(&parity.join("fixture/mods/B21_C2Fixture"), &mod_dir);
    let data = tmp.path().join("Fallout 4").join("Data");
    fs::create_dir_all(&data).unwrap();
    Run { project, data, mod_dir, _tmp: tmp }
}

fn normalise_manifest(mut manifest: Value) -> Value {
    let object = manifest.as_object_mut().unwrap();
    object.remove("deployed_at");
    object.remove("imported_at");
    object.insert("game_data_dir".into(), "<DATA>".into());
    for file in object["files"].as_array_mut().unwrap() {
        file.as_object_mut().unwrap().remove("mtime");
    }
    manifest
}

fn normalised_progress(lines: &[String], data: &Path) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let line = line.replace(&data.display().to_string(), "<DATA>");
            match line.split_once(" with ") {
                Some((head, tail)) if tail.ends_with("worker(s)...") => format!("{head} with N worker(s)..."),
                _ => line,
            }
        })
        .collect()
}

fn golden_progress(case: &Path) -> Vec<String> {
    fs::read_to_string(case.join("progress.txt"))
        .unwrap()
        .lines()
        .map(|line| match line.split_once(" with ") {
            Some((head, tail)) if tail.ends_with("worker(s)...") => format!("{head} with N worker(s)..."),
            _ => line.to_string(),
        })
        .collect()
}

fn run_case(parity: &Path, case: &str, preserve_xse_inis: bool) {
    let run = fixture_run(parity);
    let case_dir = parity.join("cases/game").join(case);
    if preserve_xse_inis {
        let ini = run.data.join("F4SE/Plugins/B21_C2Fixture.ini");
        fs::create_dir_all(ini.parent().unwrap()).unwrap();
        fs::write(ini, "seed:existing ini\n").unwrap();
    }
    let mut opts = LooseDeployOptions::new("fo4", &run.data, &run.project);
    opts.skip_build = true;
    opts.skip_papyrus_compile = true;
    opts.preserve_xse_inis = preserve_xse_inis;
    let mut lines = Vec::new();
    let result = deploy_loose_assets("B21_C2Fixture", &opts, &StubHooks, &mut |line| lines.push(line.to_string())).unwrap();

    let golden_result: Value = serde_json::from_str(&fs::read_to_string(case_dir.join("result.json")).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&result).unwrap(), golden_result, "{case} result");
    assert_eq!(normalised_progress(&lines, &run.data), golden_progress(&case_dir), "{case} progress");

    let manifest = normalise_manifest(read_manifest(&run.mod_dir).unwrap());
    let golden = fs::read_to_string(case_dir.join("loose_manifest.json")).unwrap();
    assert_eq!(dumps_indent2_sorted(&manifest), golden.replace("\r\n", "\n"), "{case} manifest");

    let raw = fs::read_to_string(manifest_path(&run.mod_dir)).unwrap().replace("\r\n", "\n");
    let reparsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(dumps_indent2_sorted(&reparsed), raw, "{case} raw manifest is canonical");

    for entry in manifest["files"].as_array().unwrap() {
        let rel = entry["rel"].as_str().unwrap();
        let on_disk = fs::metadata(run.data.join(rel)).unwrap();
        assert_eq!(on_disk.len(), entry["size"].as_u64().unwrap(), "{rel}");
    }
}

#[test]
fn loose_deploy_matches_parity_golden() {
    let Some(parity) = common::parity_dir() else { return };
    run_case(&parity, "loose", false);
}

#[test]
fn loose_deploy_preserve_xse_inis_matches_parity_golden() {
    let Some(parity) = common::parity_dir() else { return };
    run_case(&parity, "loose_preserve_xse_inis", true);
}

#[test]
fn loose_deploy_resizes_data_textures_through_the_hook() {
    let Some(parity) = common::parity_dir() else { return };
    let run = fixture_run(&parity);
    let mut opts = LooseDeployOptions::new("fo4", &run.data, &run.project);
    opts.skip_build = true;
    opts.skip_papyrus_compile = true;
    opts.pc_max_res = 1024;
    let mut lines = Vec::new();
    deploy_loose_assets("B21_C2Fixture", &opts, &StubHooks, &mut |line| lines.push(line.to_string())).unwrap();
    assert!(lines.iter().any(|l| l == "  Resizing loose textures for PC deploy (max 1024px, effects 1024px)..."));
    let manifest = read_manifest(&run.mod_dir).unwrap();
    let rels: Vec<&str> = manifest["files"].as_array().unwrap().iter().map(|f| f["rel"].as_str().unwrap()).collect();
    assert!(rels.contains(&"Textures/resized_1024.marker"));
}
