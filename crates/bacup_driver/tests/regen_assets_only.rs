//! `clear_assets/*` goldens (the tree, count or error kind) and `assets_only/*` arguments (options and phases handed to `run_full_regen`).
#![recursion_limit = "256"]

mod regen_common;
mod retired_convert;

use std::path::{Path, PathBuf};

use bacup_driver::regen::assets_only::{
    assets_only_options, assets_only_phases, clear_asset_outputs, tales_features_options, tales_features_phases,
};
use bacup_driver::api::LodMode;
use bacup_driver::regen::{Ba2Mode, RegenOptions};
use serde_json::{Value, json};

use regen_common::{parity_dir, temp_root, tree_tsv};

fn parity_cases_dir() -> Option<PathBuf> {
    let parity = parity_dir()?;
    Some(if parity.join("b8").is_dir() { parity.join("b8") } else { parity })
}

const CLEAR_CASES: [&str; 5] = [
    "basic",
    "data_dir_missing",
    "manifest_entry_prefix_and_separator_forms",
    "no_asset_dirs",
    "ui_manifests_keep_listed_files",
];

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("read golden json")).expect("parse golden json")
}

fn copy_tree(src: &Path, dst: &Path) {
    if !src.is_dir() {
        return;
    }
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

fn golden_text(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read golden tsv").trim_end_matches('\n').to_owned()
}

#[test]
fn clear_assets_cases_match_goldens() {
    let Some(parity) = parity_cases_dir() else { return };
    for case in CLEAR_CASES {
        let case_dir = parity.join("cases/clear_assets").join(case);
        let root = temp_root();
        copy_tree(&parity.join("fixture/tg2/clear_assets").join(case), root.path());
        assert_eq!(tree_tsv(root.path()), golden_text(&case_dir.join("before.tsv")), "{case}: before tree");

        let result = clear_asset_outputs(&root.path().join("data"));
        let expected = &read_json(&case_dir.join("result.json"))["calls"][0];
        match (&result, expected.get("error")) {
            (Ok(removed), None) => assert_eq!(json!(removed), expected["returned"], "{case}: returned"),
            (Err(err), Some(error)) => {
                assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{case}: error kind");
                assert_eq!(error["type"], "FileNotFoundError", "{case}: golden error type");
            }
            (actual, expected) => panic!("{case}: result {actual:?} vs golden {expected:?}"),
        }
        assert_eq!(tree_tsv(root.path()), golden_text(&case_dir.join("after.tsv")), "{case}: after tree");
    }
}

#[test]
fn assets_only_run_arguments_match_goldens() {
    let Some(parity) = parity_cases_dir() else { return };
    let doc = read_json(&parity.join("cases/assets_only/run_assets_only_and_tales_features.json"));
    let mut checked = 0;
    for (name, case) in doc.as_object().expect("object") {
        let Some(call) = case["calls"].get(0) else { continue };
        let options = options_from_json(&case["inputs"]["options"]);
        let (derived, phases) = match case["inputs"]["fn"].as_str().expect("fn") {
            "run_assets_only" => (assets_only_options(options), assets_only_phases()),
            "run_tales_features_only" => (tales_features_options(options), tales_features_phases()),
            other => panic!("{name}: unknown entry {other}"),
        };
        assert_eq!(options_to_json(&derived), retired_convert::stripped(call["options"].clone()), "{name}: options");
        assert_eq!(serde_json::to_value(&phases).unwrap(), call["phases"], "{name}: phases");
        checked += 1;
    }
    assert!(checked > 0, "no run_full_regen call records found");
}

fn opt<T>(value: &Value, convert: impl Fn(&Value) -> Option<T>) -> Option<T> {
    if value.is_null() { None } else { convert(value) }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().expect("array").iter().map(|item| item.as_str().expect("string").to_owned()).collect()
}

fn options_from_json(v: &Value) -> RegenOptions {
    let lod_mode = serde_json::from_value::<LodMode>(Value::from(v["lod_mode"].as_str().expect("lod_mode"))).unwrap();
    RegenOptions {
        deploy: v["deploy"].as_bool().unwrap(),
        ba2_mode: match v["ba2_mode"].as_str().unwrap() {
            "packed" => Ba2Mode::Packed,
            "expanded" => Ba2Mode::Expanded,
            other => panic!("unknown ba2_mode {other}"),
        },
        archive_max_bytes: v["archive_max_bytes"].as_u64().unwrap(),
        ba2_compression_level: opt(&v["ba2_compression_level"], |x| x.as_u64().map(|n| n as u8)),
        ba2_lz4: v["ba2_lz4"].as_bool().unwrap_or(false),
        ba2_faster_archives: v["ba2_faster_archives"].as_bool().unwrap_or(false),
        write_lodl: false,
        deploy_loose: v["deploy_loose"].as_bool().unwrap(),
        workers: opt(&v["workers"], |x| x.as_u64().map(|n| n as usize)),
        asset_workers: opt(&v["asset_workers"], |x| x.as_u64().map(|n| n as usize)),
        serialize_tracks: v["serialize_tracks"].as_bool().unwrap(),
        lod_mode,
        pbr_carry: v["pbr_carry"].as_bool().unwrap(),
        texture_landscape_mip_flooding: v["texture_landscape_mip_flooding"].as_bool().unwrap(),
        native_assets: v["native_assets"].as_bool().unwrap(),
        replace_fo4_materials: v["replace_fo4_materials"].as_bool().unwrap(),
        frame_power_armor: false,
        upgrade_fo4_materials: v["upgrade_fo4_materials"].as_bool().unwrap(),
        bake_lighting: false,
        bake_world: false,
        post_phases_only: opt(&v["post_phases_only"], |x| Some(strings(x))),
        nif_record_inputs: None,
        post_phases_skip: strings(&v["post_phases_skip"]),
        re_use_land: v["re_use_land"].as_bool().unwrap(),
        write_land_cache: v["write_land_cache"].as_bool().unwrap(),
        records_only: v["records_only"].as_bool().unwrap(),
        records_and_land: false,
        carry_interior_previs: v["carry_interior_previs"].as_bool().unwrap(),
        fail_on_duplicate_form_ids: v["fail_on_duplicate_form_ids"].as_bool().unwrap(),
        interior_cdx_only: v["interior_cdx_only"].as_bool().unwrap(),
        previs_gpu: false,
        fo4_faces: Default::default(),
        fo76_menu_video: None,
        build_precombines: v["build_precombines"].as_bool().unwrap(),
        generate_previs: v["generate_previs"].as_bool().unwrap(),
        emit_btd4: opt(&v["emit_btd4"], Value::as_bool),
        lod_terrain_btd: v["lod_terrain_btd"].as_bool().unwrap(),
        generate_anim_text_data: v["generate_anim_text_data"].as_bool().unwrap(),
        anim_text_data_native: v["anim_text_data_native"].as_bool().unwrap(),
        validate_collision: v["validate_collision"].as_bool().unwrap(),
        validate_output: v["validate_output"].as_bool().unwrap(),
        validation_warn_only: v["validation_warn_only"].as_bool().unwrap(),
        max_asset_failures: opt(&v["max_asset_failures"], |x| x.as_u64().map(|n| n as u32)),
        continue_on_error: v["continue_on_error"].as_bool().unwrap(),
        max_seconds: opt(&v["max_seconds"], Value::as_u64),
        deep_invariants: v["deep_invariants"].as_bool().unwrap(),
        export_yaml: v["export_yaml"].as_bool().unwrap(),
        cpu_textures: v["cpu_textures"].as_bool().unwrap(),
        asset_cache: regen_core::CacheMode::Off,
        remove_stale_outputs: false,
        memory_report: v["memory_report"].as_bool().unwrap(),
        direct_deploy_archives: v["direct_deploy_archives"].as_bool().unwrap(),
        source_archives: false,
        stream_archives: v["stream_archives"].as_bool().unwrap(),
        delete_while_packing: false,
        update_runtime_ini: v["update_runtime_ini"].as_bool().unwrap(),
        fo4_ba2_target: v["fo4_ba2_target"].as_str().unwrap().to_owned(),
        upgrade: v["upgrade"].as_bool().unwrap(),
        hydrate_upgrade_from_deployed: v["hydrate_upgrade_from_deployed"].as_bool().unwrap(),
        mod_version: opt(&v["mod_version"], |x| x.as_str().map(str::to_owned)),
        upgrade_from: opt(&v["upgrade_from"], |x| x.as_str().map(str::to_owned)),
        upgrade_manifest_path: opt(&v["upgrade_manifest_path"], |x| x.as_str().map(PathBuf::from)),
    }
}

fn options_to_json(o: &RegenOptions) -> Value {
    let lod_mode = o.lod_mode.as_str();
    json!({
        "deploy": o.deploy,
        "ba2_mode": match o.ba2_mode { Ba2Mode::Packed => "packed", Ba2Mode::Expanded => "expanded" },
        "archive_max_bytes": o.archive_max_bytes,
        "ba2_compression_level": o.ba2_compression_level,
        "deploy_loose": o.deploy_loose,
        "workers": o.workers,
        "asset_workers": o.asset_workers,
        "serialize_tracks": o.serialize_tracks,
        "lod_mode": lod_mode,
        "pbr_carry": o.pbr_carry,
        "texture_landscape_mip_flooding": o.texture_landscape_mip_flooding,
        "native_assets": o.native_assets,
        "replace_fo4_materials": o.replace_fo4_materials,
        "upgrade_fo4_materials": o.upgrade_fo4_materials,
        "post_phases_only": o.post_phases_only,
        "post_phases_skip": o.post_phases_skip,
        "re_use_land": o.re_use_land,
        "write_land_cache": o.write_land_cache,
        "records_only": o.records_only,
        "carry_interior_previs": o.carry_interior_previs,
        "fail_on_duplicate_form_ids": o.fail_on_duplicate_form_ids,
        "interior_cdx_only": o.interior_cdx_only,
        "build_precombines": o.build_precombines,
        "generate_previs": o.generate_previs,
        "emit_btd4": o.emit_btd4,
        "lod_terrain_btd": o.lod_terrain_btd,
        "generate_anim_text_data": o.generate_anim_text_data,
        "anim_text_data_native": o.anim_text_data_native,
        "validate_collision": o.validate_collision,
        "validate_output": o.validate_output,
        "validation_warn_only": o.validation_warn_only,
        "max_asset_failures": o.max_asset_failures,
        "continue_on_error": o.continue_on_error,
        "max_seconds": o.max_seconds,
        "deep_invariants": o.deep_invariants,
        "export_yaml": o.export_yaml,
        "cpu_textures": o.cpu_textures,
        "memory_report": o.memory_report,
        "direct_deploy_archives": o.direct_deploy_archives,
        "stream_archives": o.stream_archives,
        "update_runtime_ini": o.update_runtime_ini,
        "fo4_ba2_target": o.fo4_ba2_target,
        "upgrade": o.upgrade,
        "hydrate_upgrade_from_deployed": o.hydrate_upgrade_from_deployed,
        "mod_version": o.mod_version,
        "upgrade_from": o.upgrade_from,
        "upgrade_manifest_path": o.upgrade_manifest_path.as_ref().map(|p| p.to_string_lossy().replace('\\', "/")),
    })
}

/// The `assets_only/*` cases that fail before `run_full_regen` is reached: the goldens'
/// `_require_existing_plugins`, the destination guard and the clear step.
#[test]
fn assets_only_early_failures_match_goldens() {
    use bacup_driver::regen::assets_only::{run_assets_only, run_tales_features_only};
    use bacup_driver::regen::RegenPaths;
    use regen_common::{FakeRegenBackend, RecordingSink, write_file};

    let Some(parity) = parity_cases_dir() else { return };
    let doc = read_json(&parity.join("cases/assets_only/run_assets_only_and_tales_features.json"));
    let names = [
        "assets_only_missing_plugin",
        "assets_only_custom_plugin_missing",
        "tales_features_missing_plugin",
        "assets_only_clear_without_data_dir_errors",
        "assets_only_destination_guard",
    ];
    for name in names {
        let case = &doc[name];
        let inputs = &case["inputs"];
        let root = temp_root();
        let source_data = root.path().join("src/Data");
        std::fs::create_dir_all(&source_data).unwrap();
        std::fs::create_dir_all(root.path().join("src_extracted")).unwrap();
        let mut paths = RegenPaths::new(
            root.path().join("src_extracted"),
            source_data,
            root.path().join("Fallout4/Data"),
            root.path().join("Fallout4/CreationKitCustom.ini"),
            root.path().join("Fallout4Custom.ini"),
            root.path().join("Fallout4.ini"),
            root.path().join("mods/SeventySix"),
        );
        if name.ends_with("destination_guard") {
            paths.deploy_data_dir = Some(root.path().join("MO2/mods/SeventySix"));
            paths.source_game_roots = vec![root.path().join("MO2")];
        }
        std::fs::create_dir_all(&paths.output_root).unwrap();
        if inputs["plugin_present"].as_bool().unwrap() {
            write_file(&paths.output_root, "SeventySix.esm", b"TES4");
        }
        let plugin_names = inputs["plugin_names"].as_array().map(|list| strings(&Value::Array(list.clone())));
        let options = RegenOptions::default();
        let (backend, sink) = (FakeRegenBackend::default(), RecordingSink::default());
        let result = match inputs["fn"].as_str().unwrap() {
            "run_assets_only" => run_assets_only(
                &paths,
                options,
                bacup_driver::model::source_pairs::get_pair(bacup_driver::PairId::Fo76Fo4),
                &sink,
                plugin_names,
                inputs["clear"].as_bool().unwrap(),
                &backend,
            ),
            _ => run_tales_features_only(&paths, options, tales_features_phases(), &sink, &backend),
        };
        let error = result.expect_err(name);
        let root_text = root.path().to_string_lossy().replace('\\', "/");
        let expected = &case["result"];
        let expected_text = expected["error"].as_str().unwrap().replace("<ROOT>", &root_text);
        match expected["error_type"].as_str().unwrap() {
            "FileNotFoundError" if name.contains("clear_without") => {
                assert!(matches!(&error, bacup_driver::regen::RegenError::Io(io) if io.kind() == std::io::ErrorKind::NotFound), "{name}: {error}");
            }
            "FileNotFoundError" => assert!(
                matches!(&error, bacup_driver::regen::RegenError::NotFound(text) if text.replace('\\', "/") == expected_text),
                "{name}: {error}"
            ),
            // Raised as RegenError::Invalid or UnifiedError::Invalid; both display as "invalid: <text>".
            _ => assert_eq!(error.to_string().replace('\\', "/"), format!("invalid: {expected_text}"), "{name}"),
        }
        let messages: Vec<Value> = sink.events().iter().map(|event| event["message"].clone()).collect();
        let expected_messages: Vec<Value> = case["events"].as_array().unwrap().iter().map(|e| e["message"].clone()).collect();
        assert_eq!(messages, expected_messages, "{name}: log events");
        assert!(backend.calls().is_empty(), "{name}: backend called");
    }
}
