mod regen_common;
mod retired_convert;

use std::path::{Path, PathBuf};

use bacup_driver::api::{LodMode, PairId, ResumePhase};
use bacup_driver::model::models::{PhaseSelection, PluginPortOptions};
use bacup_driver::regen::fsx::overlaps_protected;
use bacup_driver::regen::options::{
    BuildOptionsArgs, build_port_options, effective_conversion_workers_with, effective_resource_dir,
    invariant_worker_count_with_cpus, resolve_stamp_version, should_register_runtime_archives,
};
use bacup_driver::regen::types::{
    Ba2Mode, CLEARED_ASSET_SUFFIXES, FO76_PLUGINS, KEPT_ASSET_DIRS,
    LAND_CACHE_ASSET_DIR, LAND_CACHE_MARKER, LAND_CACHE_PLUGIN, MEMORY_SAMPLE_INTERVAL_SECONDS,
    OBJECT_LOD_OVERLAY_RELATIVE_PATH, OUTPUT_MOD_NAME,
    RUNTIME_ARCHIVE_INI_STATE, UNLIMITED_ARCHIVE_MAX_BYTES, UPGRADE_PREVIOUS_ESM, WARNING_ONLY_INVARIANT_PREFIXES,
    APPALACHIA_CELL_CHECK_BOUNDS, RegenOptions, RegenPaths,
};
use bacup_driver::regen::RegenError;
use bacup_driver::unified::UnifiedError;
use serde_json::{Map, Value, json};

const LOD_MODES: [(&str, LodMode); 5] = [
    ("generate", LodMode::Generate),
    ("hybrid", LodMode::Hybrid),
    ("hybrid-atlas", LodMode::HybridAtlas),
    ("hybrid-instanced", LodMode::HybridInstanced),
    ("none", LodMode::None),
];

type Tweak = fn(&mut BuildOptionsArgs);

fn py_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

fn phases(lod_mode: LodMode) -> PhaseSelection {
    PhaseSelection { lod_mode, ..PhaseSelection::default() }
}

fn lod_only_phases(lod_mode: LodMode) -> PhaseSelection {
    let mut ps = phases(lod_mode);
    ps.translate_records = false;
    ps.convert_placed_records = false;
    ps.convert_npc_faces = false;
    ps.convert_terrain = false;
    ps.convert_nifs = false;
    ps.convert_textures = false;
    ps.convert_materials = false;
    ps.convert_havok = false;
    ps.synthesize_drivers = false;
    ps.convert_animations = false;
    ps.convert_scripts = false;
    ps.copy_sounds = false;
    ps.build_esp = false;
    ps
}

/// Strings with Windows separators are written with `/`, as the golden capture normalises them.
fn norm(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace('\\', "/")),
        Value::Array(items) => Value::Array(items.into_iter().map(norm).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, norm(v))).collect()),
        other => other,
    }
}

fn options_value(options: &PluginPortOptions) -> Value {
    norm(serde_json::to_value(options).expect("options serialize"))
}

/// The goldens' `json.dumps(indent=2)` plus the trailing newline the capture writer adds.
fn golden_text(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).expect("pretty json");
    text.push('\n');
    text
}

/// `None` when `MK_PARITY_DIR` is unset.
fn golden_raw(file: &str) -> Option<String> {
    let path = regen_common::parity_dir()?.join("b8").join("cases").join("options").join(file);
    Some(std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display())))
}

fn check_golden(file: &str, actual: &Value) {
    match golden_raw(file) {
        Some(raw) => {
            let golden = without_convert_mode(serde_json::from_str(&raw).expect("golden json"));
            assert_eq!(golden_text(&golden), golden_text(actual), "golden mismatch: options/{file}")
        }
        None => eprintln!("options/{file} not compared: MK_PARITY_DIR unset"),
    }
}

/// Drops the goldens' `lod_mode=convert` rows; `retired_convert` strips the rest.
fn without_convert_mode(mut golden: Value) -> Value {
    let rows = golden.as_object_mut().expect("object");
    rows.retain(|key, _| !key.contains("lod=convert|") && !key.starts_with("convert_lod_false_convert_mode|"));
    retired_convert::stripped(golden)
}

fn str_list(items: &[&str]) -> Value {
    Value::Array(items.iter().map(|item| json!(item)).collect())
}

fn str_pairs(items: &[(&str, &str)]) -> Value {
    Value::Object(items.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
}

fn sorted<'a>(items: &[&'a str]) -> Vec<&'a str> {
    let mut out = items.to_vec();
    out.sort_unstable();
    out
}

fn base_args() -> BuildOptionsArgs {
    BuildOptionsArgs {
        phases: Some(phases(LodMode::HybridAtlas)),
        pair_id: Some(PairId::Fo76Fo4),
        conversion_workers: Some(4),
        ..BuildOptionsArgs::default()
    }
}

#[test]
fn matrix_goldens_equal() {
    for pair in PairId::ALL {
        let mut rows = Map::new();
        for records_only in [false, true] {
            for (lod_name, lod_mode) in LOD_MODES {
                for native_assets in [false, true] {
                    let key = format!(
                        "records_only={}|lod={lod_name}|native_assets={}",
                        py_bool(records_only),
                        py_bool(native_assets)
                    );
                    let options = build_port_options(BuildOptionsArgs {
                        records_only,
                        conversion_workers: Some(8),
                        phases: Some(phases(lod_mode)),
                        pair_id: Some(pair),
                        native_assets,
                        ..BuildOptionsArgs::default()
                    });
                    rows.insert(key, options_value(&options));
                }
            }
        }
        check_golden(&format!("matrix_{}.json", pair.as_str().replace(':', "_")), &Value::Object(rows));
    }
}

#[test]
fn lod_only_phase_goldens_equal() {
    let mut rows = Map::new();
    for pair in PairId::ALL {
        for (lod_name, lod_mode) in LOD_MODES {
            for records_only in [false, true] {
                let key = format!("{}|lod={lod_name}|records_only={}", pair.as_str(), py_bool(records_only));
                let options = build_port_options(BuildOptionsArgs {
                    records_only,
                    conversion_workers: Some(20),
                    phases: Some(lod_only_phases(lod_mode)),
                    pair_id: Some(pair),
                    ..BuildOptionsArgs::default()
                });
                rows.insert(key, options_value(&options));
            }
        }
    }
    check_golden("lod_only_phases.json", &Value::Object(rows));
}

/// The goldens' `papyrus_compiler=caprica` rows are outside the typed compiler enum (exe, exe-batch, native), so they
/// have no Rust value. The test checks that exactly those two rows are removed before comparing.
#[test]
fn keyword_input_goldens_equal() {
    let extras: &[(&str, Tweak)] = &[
        ("none", |_a| {}),
        ("exclude_signatures", |a| a.exclude_signatures = ["QUST", "ACHR", "DIAL"].map(String::from).into()),
        ("graft_esm", |a| {
            a.terrain_graft_esm = Some(PathBuf::from("<graft>/SeventySix.esm"));
            a.reuse_terrain_navmesh = true;
        }),
        ("graft_no_reuse", |a| a.terrain_graft_esm = Some(PathBuf::from("<graft>/SeventySix.esm"))),
        ("reuse_precombines_from", |a| {
            a.reuse_precombines_from = Some(PathBuf::from("<prev>/.upgrade_previous.esm"))
        }),
        ("reuse_navmesh_only", |a| a.reuse_terrain_navmesh = true),
        ("validate_output", |a| {
            a.validate_output = true;
            a.validation_fail_on_error = false;
        }),
        ("fo76_data_dir", |a| a.fo76_data_dir = Some(PathBuf::from("<fo76>/Data"))),
        ("skip_animations", |a| a.skip_animations = true),
        ("overwrite_existing", |a| a.overwrite_existing = true),
        ("force_cpu_textures", |a| a.force_cpu_textures = true),
        ("pbr_carry", |a| a.pbr_carry = true),
        ("mip_flooding", |a| a.texture_landscape_mip_flooding = true),
        ("native_assets_replace", |a| {
            a.native_assets = true;
            a.replace_fo4_materials = true;
            a.upgrade_fo4_materials = true;
        }),
        ("post_phases", |a| {
            a.post_phases_only = Some(vec!["Upgrade FO4 Materials".into(), "Repair Face Heads".into()]);
            a.post_phases_skip = vec!["Generate Item Icons".into()];
        }),
        ("precombined_collision", |a| {
            a.convert_precombined_nifs = true;
            a.disable_nif_collision_memo = true;
        }),
        ("emit_btd4_true", |a| a.emit_btd4 = Some(true)),
        ("emit_btd4_false_native", |a| {
            a.emit_btd4 = Some(false);
            a.native_assets = true;
        }),
        ("anim_text", |a| {
            a.generate_anim_text_data = true;
            a.anim_text_data_native = true;
        }),
        ("validate_collision", |a| a.validate_collision = true),
        ("phases_none_default", |a| a.phases = None),
    ];
    let mut rows = Map::new();
    for (label, tweak) in extras {
        for records_only in [false, true] {
            let mut args = base_args();
            args.records_only = records_only;
            tweak(&mut args);
            let key = format!("{label}|records_only={}", py_bool(records_only));
            rows.insert(key, options_value(&build_port_options(args)));
        }
    }
    let Some(raw) = golden_raw("keyword_inputs.json") else {
        eprintln!("options/keyword_inputs.json not compared: MK_PARITY_DIR unset");
        return;
    };
    let mut golden = without_convert_mode(serde_json::from_str(&raw).expect("golden json"));
    let golden_map = golden.as_object_mut().expect("object");
    let caprica: Vec<String> = golden_map.keys().filter(|k| k.starts_with("papyrus_compiler|")).cloned().collect();
    assert_eq!(caprica.len(), 2, "expected the two caprica rows");
    for key in &caprica {
        assert_eq!(golden_map[key]["papyrus_compiler"], json!("caprica"));
    }
    golden_map.retain(|key, _| !key.starts_with("papyrus_compiler|"));
    // Partial-conversion rows have no Rust equivalent: only full-plugin conversions exist.
    golden_map.retain(|key, _| !["skip_placed_records|", "fnv_quest_slice|", "mvp_melee_only|"].iter().any(|p| key.starts_with(p)));
    assert_eq!(golden_text(&golden), golden_text(&Value::Object(rows)), "golden mismatch: keyword_inputs.json");
}

fn paths_with(output_root: &str) -> RegenPaths {
    RegenPaths::new(
        "x".into(),
        "x".into(),
        "x".into(),
        "x".into(),
        "x".into(),
        "x".into(),
        output_root.into(),
    )
}

/// Result record: `{"ok": value}` or `{"error_type", "error"}` with the root normalised.
fn outcome(result: Result<(), RegenError>, root: &str) -> Value {
    match result {
        Ok(()) => json!({"ok": null}),
        Err(RegenError::Unified(UnifiedError::Invalid(message))) => json!({
            "error_type": "ValueError",
            "error": message.replace(root, "<ROOT>").replace('\\', "/"),
        }),
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

fn validation_helpers() -> Value {
    let root = tempfile::tempdir().expect("tempdir");
    let root_text = root.path().to_string_lossy().into_owned();
    let game = root.path().join("Games").join("Fallout76");
    std::fs::create_dir_all(game.join("Data")).expect("mkdir game data");
    let ok = RegenPaths {
        source_extracted_dir: root.path().join("extracted"),
        source_data_dir: game.join("Data"),
        target_data_dir: root.path().join("FO4").join("Data"),
        output_root: root.path().join("mods").join("SeventySix"),
        ..paths_with("x")
    };
    let variant = |edit: &dyn Fn(&mut RegenPaths)| {
        let mut paths = ok.clone();
        edit(&mut paths);
        paths
    };
    let cases: Vec<(&str, RegenPaths)> = vec![
        ("ok", ok.clone()),
        ("install_inside_source_game", variant(&|p| p.deploy_data_dir = Some(game.join("Data").join("mods")))),
        ("target_data_inside_source_game", variant(&|p| p.target_data_dir = game.join("Data").join("x"))),
        ("extracted_inside_source_game", variant(&|p| p.source_extracted_dir = game.join("Data").join("ex"))),
        ("output_inside_source_game", variant(&|p| p.output_root = game.join("out"))),
        (
            "extra_source_game_root",
            variant(&|p| {
                p.source_game_roots = vec![root.path().join("Other")];
                p.output_root = root.path().join("Other").join("out");
            }),
        ),
        (
            "source_dir_not_named_data",
            variant(&|p| {
                p.source_data_dir = root.path().join("Games").join("Plain");
                p.output_root = root.path().join("Games").join("Plain").join("o");
            }),
        ),
    ];
    let mut map = Map::new();
    for (name, paths) in cases {
        map.insert(name.into(), outcome(paths.validate_source_destinations(), &root_text));
    }
    Value::Object(map)
}

fn stamp_helpers() -> Value {
    let root = tempfile::tempdir().expect("tempdir");
    let manifest = root.path().join("manifest.yaml");
    std::fs::write(
        &manifest,
        "current: alpha9\nversions:\n  - id: alpha9\n    families_by_conversion:\n      'fo76:fo4': [ALL]\n",
    )
    .expect("write manifest");
    let with = |mod_version: Option<&str>, path: Option<&Path>| RegenOptions {
        mod_version: mod_version.map(String::from),
        upgrade_manifest_path: path.map(Path::to_path_buf),
        ..RegenOptions::default()
    };
    let resolve = |options: RegenOptions| resolve_stamp_version(&options).expect("stamp version");
    json!({
        "mod_version_wins": resolve(with(Some("alpha2"), Some(&manifest))),
        "manifest_current": resolve(with(None, Some(&manifest))),
        "manifest_missing": resolve(with(None, Some(&root.path().join("nope.yaml")))),
        "neither": resolve(with(None, None)),
        "empty_mod_version_falls_back": resolve(with(Some(""), Some(&manifest))),
    })
}

fn constants() -> Value {
    let mut map = Map::new();
    map.insert("UNLIMITED_ARCHIVE_MAX_BYTES".into(), json!(UNLIMITED_ARCHIVE_MAX_BYTES));
    map.insert("FO76_PLUGINS".into(), str_list(FO76_PLUGINS));
    let phases = ResumePhase::ALL;
    map.insert("RESUME_PHASES".into(), str_list(&phases.map(ResumePhase::as_str)));
    let full_rebuild: Vec<&str> = phases.into_iter().filter(|p| p.is_full_rebuild()).map(ResumePhase::as_str).collect();
    map.insert("_FULL_REBUILD_RESUME_PHASES".into(), str_list(&sorted(&full_rebuild)));
    let labels: Vec<(&str, &str)> = phases.into_iter().map(|p| (p.as_str(), p.label())).collect();
    map.insert("_RESUME_PHASE_LABELS".into(), str_pairs(&labels));
    map.insert("_WARNING_ONLY_INVARIANT_PREFIXES".into(), str_list(WARNING_ONLY_INVARIANT_PREFIXES));
    let (a, b, c, d) = APPALACHIA_CELL_CHECK_BOUNDS;
    map.insert("_APPALACHIA_CELL_CHECK_BOUNDS".into(), json!([a, b, c, d]));
    map.insert("_MEMORY_SAMPLE_INTERVAL_SECONDS".into(), json!(MEMORY_SAMPLE_INTERVAL_SECONDS));
    map.insert("_UPGRADE_PREVIOUS_ESM".into(), json!(UPGRADE_PREVIOUS_ESM));
    map.insert("_LAND_CACHE_PLUGIN".into(), json!(LAND_CACHE_PLUGIN));
    map.insert("_LAND_CACHE_MARKER".into(), json!(LAND_CACHE_MARKER));
    map.insert("_LAND_CACHE_ASSET_DIR".into(), json!(LAND_CACHE_ASSET_DIR));
    map.insert("_RUNTIME_ARCHIVE_INI_STATE".into(), json!(RUNTIME_ARCHIVE_INI_STATE));
    map.insert("_OBJECT_LOD_OVERLAY_RELATIVE_PATH".into(), json!(OBJECT_LOD_OVERLAY_RELATIVE_PATH));
    map.insert("_CLEARED_ASSET_SUFFIXES".into(), str_list(CLEARED_ASSET_SUFFIXES));
    map.insert("_KEPT_ASSET_DIRS".into(), str_list(&sorted(KEPT_ASSET_DIRS)));
    map.insert("OUTPUT_MOD_NAME".into(), json!(OUTPUT_MOD_NAME));
    Value::Object(map)
}

#[test]
fn helper_goldens_equal() {
    let mut helpers = Map::new();

    let mut invariant = Map::new();
    for (key, workers) in [("None", None), ("0", Some(0)), ("1", Some(1)), ("7", Some(7)), ("16", Some(16)), ("17", Some(17)), ("64", Some(64))] {
        invariant.insert(key.into(), json!(invariant_worker_count_with_cpus(workers, Some(24))));
    }
    helpers.insert("invariant_worker_count".into(), Value::Object(invariant));
    helpers.insert("invariant_worker_count_cpu_none".into(), json!(invariant_worker_count_with_cpus(None, None)));

    let mut effective = Map::new();
    for (key, workers) in [("None", None), ("0", Some(0)), ("3", Some(3))] {
        effective.insert(key.into(), json!(effective_conversion_workers_with(workers, || 14)));
    }
    helpers.insert("effective_conversion_workers".into(), Value::Object(effective));

    let mut register = Map::new();
    for mode in [Ba2Mode::Packed, Ba2Mode::Expanded] {
        let mode_name = if mode == Ba2Mode::Packed { "packed" } else { "expanded" };
        for deploy_loose in [false, true] {
            let options = RegenOptions { ba2_mode: mode, deploy_loose, ..RegenOptions::default() };
            register.insert(
                format!("{mode_name}|deploy_loose={}", py_bool(deploy_loose)),
                json!(should_register_runtime_archives(&options)),
            );
        }
    }
    helpers.insert("should_register_runtime_archives".into(), Value::Object(register));

    helpers.insert("regen_options_defaults".into(), norm(serde_json::to_value(RegenOptions::default()).unwrap()));

    let defaults = paths_with("R/mods/SeventySix");
    helpers.insert("regen_paths_defaults".into(), norm(serde_json::to_value(&defaults).unwrap()));

    let renamed = RegenPaths { archive_base_name: "FalloutNV".into(), mod_name: "FNV".into(), ..paths_with("x") };
    helpers.insert(
        "archive_name".into(),
        json!({
            "default_is_mod_name": defaults.archive_name(),
            "archive_base_name": renamed.archive_name(),
        }),
    );

    let explicit = RegenPaths { resource_dir: Some("Z/bundle/resource".into()), ..defaults.clone() };
    helpers.insert(
        "effective_resource_dir".into(),
        norm(json!({
            "explicit": effective_resource_dir(&explicit),
            "fallback_project_root": effective_resource_dir(&defaults),
        })),
    );

    helpers.insert("constants".into(), norm(constants()));
    helpers.insert("resolve_stamp_version".into(), stamp_helpers());
    helpers.insert("validate_source_destinations".into(), validation_helpers());

    // Phases are typed, so the golden's resume-phase alias spellings have no Rust equivalent.
    match golden_raw("helpers.json") {
        Some(raw) => {
            let mut expected: Value = retired_convert::stripped(serde_json::from_str(&raw).expect("parse helpers.json"));
            expected["constants"].as_object_mut().expect("constants").remove("_RESUME_PHASE_ALIASES");
            assert_eq!(expected, Value::Object(helpers), "golden mismatch: options/helpers.json");
        }
        None => eprintln!("options/helpers.json not compared: MK_PARITY_DIR unset"),
    }
}

#[test]
fn overlaps_protected_covers_nested_and_containing_paths() {
    let root = tempfile::tempdir().expect("tempdir");
    let protected = root.path().join("Data");
    std::fs::create_dir_all(&protected).expect("mkdir");
    let inside = protected.join("out");
    let sibling = root.path().join("Other");
    assert!(overlaps_protected(&inside, &[protected.as_path()]));
    assert!(overlaps_protected(root.path(), &[protected.as_path()]));
    assert!(!overlaps_protected(&sibling, &[protected.as_path()]));
    let folded = root.path().join("DATA").join("out");
    assert_eq!(overlaps_protected(&folded, &[protected.as_path()]), cfg!(windows));
}

#[test]
fn records_and_land_converts_terrain_and_plans_no_asset_phase() {
    use bacup_driver::model::models::PluginPortRequest;
    use bacup_driver::unified::driver::toggles_from_options;
    use bacup_driver::unified::post::table::{PostGate, planned_labels, post_steps};
    use conversion_native::game::Game;

    let records_only = build_port_options(BuildOptionsArgs { records_only: true, ..base_args() });
    assert!(!records_only.convert_terrain, "--records-only alone keeps terrain off");

    let options = build_port_options(BuildOptionsArgs { records_only: true, records_and_land: true, ..base_args() });
    assert!(options.convert_terrain && !options.reuse_terrain_navmesh);
    assert!(options.translate_records && options.convert_placed_records && options.build_esp);
    let toggles = toggles_from_options(&options);
    assert!(
        ![toggles.nifs, toggles.textures, toggles.materials, toggles.havok, toggles.drivers, toggles.sounds, toggles.animations]
            .contains(&true),
        "no asset wave may run"
    );
    assert!(!options.convert_npc_faces && !options.generate_anim_text_data && !options.synthesize_object_lod);
    assert!(!options.build_precombines && !options.generate_previs);

    let mut request = PluginPortRequest::new(Game::Fnv, Game::Fo4, Vec::new(), PathBuf::from("out"));
    request.options = options;
    // run_full_regen sets LodMode::None (no LOD hook) and records_only turns BA2 packing off.
    let planned = planned_labels(&post_steps(), &PostGate::for_request(&request, true, false, false), &request.options);
    for skipped in ["Build Precombines", "Generate Previs", "Generate AnimTextData", "Generate LOD", "Pack BA2"] {
        assert!(!planned.contains(&skipped), "{skipped} planned: {planned:?}");
    }
    assert!(planned.contains(&"Finalize Plugin Records"), "{planned:?}");
}
