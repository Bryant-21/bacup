mod tales_ui_replay_common;

use std::fs;
use std::path::{Path, PathBuf};

use tales_ui_replay_common::{parity_root, Step};
use bacup_driver::tales_ui::fullscreen_map::{
    export_legacy_world_maps, export_terrain_world_maps, finalize_converted_world_maps, markers, regions,
};
use serde_json::{json, Value};

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()) {
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(entry.path(), target).unwrap();
    }
}

fn files_under(root: &Path) -> Vec<String> {
    let mut files: Vec<String> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    files.sort();
    files
}

fn same_file(rel: &str, golden: &[u8], actual: &[u8]) -> Result<(), String> {
    if golden == actual {
        return Ok(());
    }
    if !rel.ends_with(".dds") {
        return Err(format!("{rel}: bytes differ"));
    }
    let (a, b) = (
        directxtex_native::read_dds_rgba_image_bytes(golden).map_err(|e| format!("{rel}: {e}"))?,
        directxtex_native::read_dds_rgba_image_bytes(actual).map_err(|e| format!("{rel}: {e}"))?,
    );
    if (a.width, a.height, &a.rgba) == (b.width, b.height, &b.rgba) { Ok(()) } else { Err(format!("{rel}: decoded pixels differ")) }
}

struct Case {
    dir: PathBuf,
    mod_root: tempfile::TempDir,
}

impl Case {
    fn load(name: &str) -> Option<Case> {
        let dir = parity_root()?.join("cases").join("fullscreen_map").join(name);
        let mod_root = tempfile::tempdir().unwrap();
        copy_tree(&dir.join("inputs"), mod_root.path());
        Some(Case { dir, mod_root })
    }

    fn root(&self) -> &Path {
        self.mod_root.path()
    }

    fn returned(&self) -> Value {
        let case: Value = serde_json::from_slice(&fs::read(self.dir.join("case.json")).unwrap()).unwrap();
        case["returned"].clone()
    }

    /// The pack files the goldens wrote, and nothing else beyond the inputs.
    fn check_outputs(&self) {
        let golden = self.dir.join("out");
        let expected = if golden.is_dir() { files_under(&golden) } else { Vec::new() };
        let inputs = files_under(&self.dir.join("inputs"));
        let written: Vec<String> = files_under(self.root()).into_iter().filter(|f| !inputs.contains(f)).collect();
        assert_eq!(written, expected);
        for rel in &expected {
            let diff = same_file(rel, &fs::read(golden.join(rel)).unwrap(), &fs::read(self.root().join(rel)).unwrap());
            assert!(diff.is_ok(), "{diff:?}");
        }
    }
}

fn to_names(set: std::collections::BTreeSet<String>) -> Value {
    json!(set.into_iter().collect::<Vec<_>>())
}

#[test]
fn legacy_fnv_8x4() {
    let Some(case) = Case::load("legacy_fnv_8x4") else { return };
    let plugins = [case.root().join("FalloutNV.esm")];
    let exported = export_legacy_world_maps(case.root(), &plugins, "fnv").unwrap();
    assert_eq!(to_names(exported), case.returned());
    case.check_outputs();
}

#[test]
fn legacy_fo3_pad_missing() {
    let Some(case) = Case::load("legacy_fo3_pad_missing") else { return };
    let plugins = [case.root().join("Fallout3.esm"), case.root().join("Missing.esm")];
    let exported = export_legacy_world_maps(case.root(), &plugins, "fo3").unwrap();
    assert_eq!(to_names(exported), case.returned());
    case.check_outputs();
}

#[test]
fn terrain_tamriel_4x4() {
    let Some(case) = Case::load("terrain_tamriel_4x4") else { return };
    let exported = export_terrain_world_maps(case.root(), &Default::default()).unwrap();
    assert_eq!(to_names(exported), case.returned());
    case.check_outputs();
}

#[test]
fn terrain_two_worlds_pad_skip() {
    let Some(case) = Case::load("terrain_two_worlds_pad_skip") else { return };
    let skip = ["solstheim".to_string()].into_iter().collect();
    let exported = export_terrain_world_maps(case.root(), &skip).unwrap();
    assert_eq!(to_names(exported), case.returned());
    case.check_outputs();
}

#[test]
fn finalize_fnv_legacy_and_terrain() {
    let Some(case) = Case::load("finalize_fnv_legacy_and_terrain") else { return };
    let plugins = [case.root().join("FalloutNV.esm")];
    let exported = finalize_converted_world_maps("fnv", "fo4", true, case.root(), &plugins).unwrap();
    assert_eq!(json!(exported), case.returned());
    case.check_outputs();
}

#[test]
fn finalize_skyrimse() {
    let Some(case) = Case::load("finalize_skyrimse") else { return };
    let exported = finalize_converted_world_maps("skyrimse", "fo4", true, case.root(), &[]).unwrap();
    assert_eq!(json!(exported), case.returned());
    case.check_outputs();
}

#[test]
fn finalize_gated_off() {
    let Some(case) = Case::load("finalize_gated_off") else { return };
    let gated = |source: &str, target: &str, textures: bool| {
        finalize_converted_world_maps(source, target, textures, case.root(), &[]).unwrap()
    };
    let returned = case.returned();
    let expected = |key: &str| -> Vec<String> { serde_json::from_value(returned[key].clone()).unwrap() };
    assert_eq!(gated("skyrimse", "fo4", false), expected("skyrimse_no_textures"));
    assert_eq!(gated("fo76", "fo4", true), expected("fo76_source"));
    assert_eq!(gated("fo4", "fo4", true), expected("unknown_source"));
    assert_eq!(gated("skyrimse", "skyrimse", true), expected("non_fo4_target"));
    case.check_outputs();
}

/// Step 01 also runs the native `finalize_fo76_maps` phase; its four outputs and report are
/// placed from the golden so the comparison covers what this module writes.
#[test]
fn replay_finalize_map() {
    let Some(step) = Step::load("finalize_map") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    let golden_out = parity_root().unwrap().join("steps").join(&step.name).join("out");
    for rel in [
        "F4SE/Plugins/FusionMap/maps/appalachia/map.dds",
        "F4SE/Plugins/FusionMap/maps/appalachia/map.json",
        "F4SE/Plugins/FusionMap/maps/appalachia/military.dds",
        "conversion/pipboy_map_timing.json",
        "data/textures/interface/pip-boy/papermap_city_d.dds",
    ] {
        let target = mod_dir.path().join(rel);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(golden_out.join(rel), target).unwrap();
    }
    step.seed(mod_dir.path());

    let inputs = step.inputs();
    let strings = [inputs.source_data.join("strings"), inputs.source_plugin.parent().unwrap().join("strings")];
    let source = bacup_driver::catalogs::source::Plugin::load_with_strings(&inputs.source_plugin, "fo76", &strings).unwrap();
    let labels = regions::export_region_labels(&source, mod_dir.path()).unwrap();
    let icons = markers::export_marker_icons(&inputs.source_data, &source, mod_dir.path()).unwrap();
    let expected = step.returned();
    let result = json!({
        "native_phase_report": expected["native_phase_report"],
        "native_phase_log": expected["native_phase_log"],
        "region_labels": labels,
        "marker_icons": icons,
    });
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
