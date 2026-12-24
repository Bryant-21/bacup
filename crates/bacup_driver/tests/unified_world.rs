mod unified_common;

use std::path::Path;
use std::sync::Mutex;

use unified_common::RecordingSink;
use bacup_driver::model::models::{ConversionContext, ConversionSummary};
use bacup_driver::unified::error::UnifiedError;
use bacup_driver::unified::record::world::{
    ExistingOutputInputs, WorldBuildOptions, WorldEnv, repair_term_marker_parameters_final,
    run_synthesize_object_lod_existing_output,
};
use conversion_native::run::RunConfig;
use esp_authoring_core::plugin_runtime::{
    plugin_handle_add_record_raw_native, plugin_handle_close_native, plugin_handle_load_no_py, plugin_handle_new_no_py,
    plugin_handle_record_subrecords_no_py, plugin_handle_save_no_py,
};

fn ctx(mod_path: &Path, source_game: &str, target_game: &str) -> ConversionContext {
    ConversionContext {
        source_game: source_game.into(),
        target_game: target_game.into(),
        mod_path: mod_path.to_path_buf(),
        output_plugin_name: "SeventySix.esm".into(),
        ..Default::default()
    }
}

fn logs(sink: &RecordingSink) -> Vec<(String, String)> {
    sink.events()
        .into_iter()
        .filter(|e| e["type"] == "log")
        .map(|e| (e["level"].as_str().unwrap().to_string(), e["message"].as_str().unwrap().to_string()))
        .collect()
}

fn marker(a: f32, b: f32, c: f32, d: f32, tail: [u8; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in [a, b, c, d] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&tail);
    bytes
}

fn add_term(handle: u64, form_id: u32, editor_id: &str, form_version: u16, marker_sig: &str, marker_bytes: Vec<u8>) {
    plugin_handle_add_record_raw_native(
        handle,
        "TERM".into(),
        form_id,
        0,
        0,
        Some(form_version),
        Some(1),
        vec![
            ("EDID".into(), [editor_id.as_bytes(), b"\0"].concat(), None),
            ("XMRK".into(), b"Markers\\MarkerDeskTerminal3rdP.nif\0".to_vec(), None),
            (marker_sig.into(), marker_bytes, None),
        ],
    )
    .unwrap();
}

fn existing_inputs() -> ExistingOutputInputs {
    ExistingOutputInputs { request_source_data_dir: None, master_plugin_paths: vec![], source_strings_dir: None, config: RunConfig::default() }
}

#[test]
fn synthesize_object_lod_requires_an_existing_output_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let context = ctx(dir.path(), "fo76", "fo4");
    let sink = RecordingSink::default();
    let summary = Mutex::new(ConversionSummary::default());
    let error = run_synthesize_object_lod_existing_output(&dir.path().join("src.esm"), &context, &summary, existing_inputs(), &sink)
        .unwrap_err();
    let UnifiedError::Invalid(message) = error else { panic!("unexpected {error:?}") };
    assert!(message.starts_with("synthesize_object_lod with --no-translate-records requires an existing output plugin at "));
}

#[test]
fn existing_output_synthesize_replaces_plugin_and_leaves_no_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("source");
    let mod_dir = dir.path().join("out");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&mod_dir).unwrap();
    let source_path = source_dir.join("SeventySix.esm");
    let output_path = mod_dir.join("SeventySix.esm");
    for (path, name, game) in [(&source_path, "SeventySix.esm", "fo76"), (&output_path, "SeventySix.esm", "fo4")] {
        let handle = plugin_handle_new_no_py(name, Some(game));
        plugin_handle_save_no_py(handle, &path.to_string_lossy()).unwrap();
        plugin_handle_close_native(handle);
    }
    let before = std::fs::read(&output_path).unwrap();

    let mut context = ctx(&mod_dir, "fo76", "fo4");
    context.source_data_dir = Some(source_dir.clone());
    let summary = Mutex::new(ConversionSummary::default());
    let sink = RecordingSink::default();
    run_synthesize_object_lod_existing_output(&source_path, &context, &summary, existing_inputs(), &sink).unwrap();

    let last = logs(&sink).pop().unwrap();
    assert_eq!(last.0, "INFO");
    assert!(
        last.1.starts_with("synthesize_object_lod: updated existing output plugin SeventySix.esm; changed="),
        "{}",
        last.1
    );
    assert!(output_path.is_file());
    let mut names: Vec<String> =
        std::fs::read_dir(&mod_dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["SeventySix.esm"], "no .tmp left beside the output");
    assert!(std::fs::read(&output_path).unwrap().len() >= before.len() / 2);
}

#[test]
fn final_term_marker_repair_roundtrips_real_plugins() {
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("source");
    let mod_dir = dir.path().join("mod");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&mod_dir).unwrap();
    let source_path = source_dir.join("SeventySix.esm");
    let output_path = mod_dir.join("SeventySix.esm");

    let tail = [0, 0xFF, 1, 0];
    let records = [
        (0x0072_6E6C_u32, "Storm_UpperAtrium_ClinicTerminal", marker(1.0, -59.0, 1.0, 0.0, tail), vec![0, 0, 0x80, 0]),
        (0x006F_C53D_u32, "zzzStorm_CR_B_SR", marker(0.0, -61.0, 0.0, 0.0, tail), vec![]),
    ];
    let source = plugin_handle_new_no_py("SeventySix.esm", Some("fo76"));
    let target = plugin_handle_new_no_py("SeventySix.esm", Some("fo4"));
    for (form_id, editor_id, good, corrupt) in &records {
        add_term(source, *form_id, editor_id, 208, "ZNAM", good.clone());
        add_term(target, *form_id, editor_id, 131, "SNAM", corrupt.clone());
    }
    plugin_handle_save_no_py(source, &source_path.to_string_lossy()).unwrap();
    plugin_handle_save_no_py(target, &output_path.to_string_lossy()).unwrap();
    plugin_handle_close_native(source);
    plugin_handle_close_native(target);

    let context = ctx(&mod_dir, "fo76", "fo4");
    let summary = Mutex::new(ConversionSummary::default());
    let sink = RecordingSink::default();
    let env = WorldEnv { runner: &sink, ctx: &context, summary: &summary, run: None, placed_record_position_offset: [0.0; 3] };
    let options = WorldBuildOptions { build_esp: true, convert_terrain: true };

    repair_term_marker_parameters_final(&env, &source_path, None, options).unwrap();

    let repaired = plugin_handle_load_no_py(&output_path.to_string_lossy(), Some("fo4"), None, None, false).unwrap();
    for (form_id, _, good, _) in &records {
        let subrecords = plugin_handle_record_subrecords_no_py(repaired, *form_id).unwrap().unwrap();
        let xmrk = subrecords.iter().position(|(sig, _, _)| sig == "XMRK").unwrap();
        let snam: Vec<(usize, &Vec<u8>)> =
            subrecords.iter().enumerate().filter(|(_, (sig, _, _))| sig == "SNAM").map(|(i, (_, data, _))| (i, data)).collect();
        assert_eq!(snam, [(xmrk + 1, good)]);
    }
    plugin_handle_close_native(repaired);

    let last = logs(&sink).pop().unwrap().1;
    assert!(last.contains("modified=2"), "{last}");
    assert!(last.contains("audit_modified=0"), "{last}");
    assert!(!mod_dir.join("SeventySix.esm.termrepair.tmp").exists());
}

#[test]
fn term_marker_repair_is_gated_on_the_pair_and_build_esp() {
    let dir = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let summary = Mutex::new(ConversionSummary::default());
    let context = ctx(dir.path(), "skyrimse", "fo4");
    let env = WorldEnv { runner: &sink, ctx: &context, summary: &summary, run: None, placed_record_position_offset: [0.0; 3] };
    let options = WorldBuildOptions { build_esp: true, convert_terrain: true };
    repair_term_marker_parameters_final(&env, Path::new("none.esm"), None, options).unwrap();

    let context = ctx(dir.path(), "fo76", "fo4");
    let env = WorldEnv { runner: &sink, ctx: &context, summary: &summary, run: None, placed_record_position_offset: [0.0; 3] };
    repair_term_marker_parameters_final(&env, Path::new("none.esm"), None, WorldBuildOptions { build_esp: false, ..options }).unwrap();
    assert!(sink.events().is_empty());
    let missing = repair_term_marker_parameters_final(&env, Path::new("none.esm"), None, options).unwrap_err();
    assert!(matches!(missing, UnifiedError::Io(_)));
}
