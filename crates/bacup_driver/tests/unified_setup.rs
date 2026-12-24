//! `BASELINE_NATIVE_RUN_CONFIG` was dumped for fixed requests; the cases are rebuilt below and compared
//! field by field after parsing the dump with `config_from_json`.

mod unified_common;

use conversion_native::game::Game;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use unified_common::{RecordingSink, assert_json_golden};
use conversion_native::json_inputs::config_from_json;
use serde_json::{Value, json};

use bacup_driver::model::models::{
    ConversionContext, LegacyPackExpectedCounts, LegacyPackOriginRow, PluginPortOptions, PluginPortRequest,
};
use bacup_driver::system::target_assets::TargetAssetStore;
use bacup_driver::unified::UnifiedCtx;
use bacup_driver::unified::context::TargetAssetPreflight;
use bacup_driver::unified::record::setup;
use bacup_driver::unified::sources;

fn sig_set(signatures: impl IntoIterator<Item = impl AsRef<str>>) -> BTreeSet<String> {
    signatures.into_iter().map(|s| s.as_ref().to_string()).collect()
}

fn touch(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn output_plugin_override_requires_one_source_and_a_safe_filename() {
    let mut request = PluginPortRequest::new(Game::Oblivion, Game::Fo4, vec!["AltarESPMain.esp".into()], "mods".into());
    request.output_plugin_name = Some("Oblivion.esm".into());
    assert!(sources::resolved_mod_root(&request).is_ok());
    for name in ["../Oblivion.esm", "..\\Oblivion.esm", "C:Oblivion.esm", "", "Oblivion.txt"] {
        request.output_plugin_name = Some(name.into());
        assert!(sources::resolved_mod_root(&request).is_err(), "{name}");
    }
    request.output_plugin_name = Some("Oblivion.esm".into());
    request.source_plugins.push("Second.esp".into());
    assert!(sources::resolved_mod_root(&request).is_err());
}

#[test]
fn source_strings_dir_prefers_sidecars_then_configured_data() {
    let dir = tempfile::tempdir().unwrap();
    let source_plugin = dir.path().join("merge/Skyrim.esm");
    let adjacent = source_plugin.parent().unwrap().join("Strings");
    let data_root = dir.path().join("extracted");
    let configured = data_root.join("Strings");
    std::fs::create_dir_all(&configured).unwrap();
    std::fs::create_dir_all(source_plugin.parent().unwrap()).unwrap();

    assert_eq!(setup::resolve_source_strings_dir(&source_plugin, &[Some(&data_root)]), Some(configured.clone()));
    assert_eq!(setup::resolve_source_strings_dir(&source_plugin, &[None, Some(&configured)]), Some(configured));
    std::fs::create_dir(&adjacent).unwrap();
    assert_eq!(setup::resolve_source_strings_dir(&source_plugin, &[Some(&data_root)]), Some(adjacent));
    assert_eq!(setup::resolve_source_strings_dir(&dir.path().join("none/X.esm"), &[None]), None);
}

#[test]
fn cleanup_temp_save_strings_removes_only_the_temp_stems_orphans() {
    let dir = tempfile::tempdir().unwrap();
    let strings = dir.path().join("Strings");
    for (name, bytes) in [
        ("SeventySix_en.STRINGS", &b"real"[..]),
        (".SeventySix.esm.abc12345_en.STRINGS", b"orphan"),
        (".SeventySix.esm.abc12345_ru.DLSTRINGS", b"orphan"),
        (".SeventySix.esm.zzz99999_en.STRINGS", b"other run"),
    ] {
        touch(&strings.join(name), bytes);
    }
    setup::cleanup_temp_save_strings(&dir.path().join(".SeventySix.esm.abc12345.tmp"));
    let mut remaining: Vec<String> = std::fs::read_dir(&strings)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    remaining.sort();
    assert_json_golden(
        "cases/pack/cleanup_temp_save_strings.json",
        &json!({"name": "cleanup_temp_save_strings", "remaining": remaining}),
    );
    assert_eq!(remaining, [".SeventySix.esm.zzz99999_en.STRINGS", "SeventySix_en.STRINGS"]);
    setup::cleanup_temp_save_strings(&dir.path().join("missing/x.tmp"));
}

#[test]
fn target_asset_index_matches_asset_ref() {
    let cases = [
        ("Meshes/DLC03/Landscape/Plants/Bramble01.nif", "nif", "meshes/dlc03/landscape/plants/bramble01.nif"),
        ("meshes/DLC03/Landscape/Plants/Bramble01.nif", "nif", "Meshes/DLC03/Landscape/Plants/Bramble01.nif"),
        ("Meshes/DLC03/Landscape/Plants/Bramble01.nif", "nif", "dlc03/landscape/plants/bramble01.nif"),
        ("Textures/DLC03/Plants/Bramble01_d.dds", "texture", "dlc03/plants/bramble01_d.dds"),
        ("Meshes/DLC03/Landscape/Plants/Bramble01.nif", "nif", "<source_root>/meshes/dlc03/landscape/plants/bramble01.nif"),
    ];
    for (target_file, asset_type, source_path) in cases {
        let dir = tempfile::tempdir().unwrap();
        let target_root = dir.path().join("extracted/fo4");
        touch(&target_root.join(target_file), b"asset");
        let source_path = match source_path.strip_prefix("<source_root>/") {
            Some(rest) => dir.path().join("extracted/fo76").join(rest).to_string_lossy().into_owned(),
            None => source_path.to_string(),
        };
        let index = setup::index_target_assets(&[target_root], 1, None).unwrap();
        assert!(index.has_asset(&source_path, asset_type), "{target_file} vs {source_path}");
    }
}

struct BaseOnlyStore;

impl TargetAssetStore for BaseOnlyStore {
    fn has_asset(&self, path: &str) -> bool {
        path.replace('\\', "/").to_lowercase() == "meshes/setdressing/baseonly.nif"
    }
    fn has_asset_for_type(&self, path: &str, _: &str) -> bool {
        self.has_asset(path)
    }
    fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String> {
        let path = "meshes/setdressing/baseonly.nif";
        if path.starts_with(&prefix.to_lowercase()) && path.ends_with(&suffix.to_lowercase()) { vec![path.into()] } else { vec![] }
    }
    fn dependency_closure(&self, _: &[String]) -> Vec<String> {
        vec![]
    }
    fn resolve(&self, _: &str) -> Option<PathBuf> {
        None
    }
    fn data_root(&self) -> PathBuf {
        PathBuf::new()
    }
    fn archive_paths(&self) -> Vec<PathBuf> {
        vec![]
    }
    fn asset_count(&self) -> u64 {
        1
    }
    fn warnings(&self) -> Vec<String> {
        vec![]
    }
    fn stats(&self) -> BTreeMap<String, u64> {
        BTreeMap::new()
    }
    fn open_timings(&self) -> BTreeMap<String, f64> {
        BTreeMap::new()
    }
}

#[test]
fn target_asset_preflight_ignores_live_data_loose_assets() {
    let store: Arc<dyn TargetAssetStore + Send + Sync> = Arc::new(BaseOnlyStore);
    let index = setup::index_target_assets(&[PathBuf::from("unused")], 2, Some(store.clone())).unwrap();
    assert!(index.has_asset("Meshes/SetDressing/BaseOnly.nif", "nif"));
    assert!(!index.has_asset("Meshes/Actors/Frog/CharacterAssets/Frog.nif", "nif"));
    assert!(index.owners().is_empty() && index.keys().is_empty());
    assert_eq!((index.asset_count, index.files_scanned, index.workers), (1, 1, 2));
    let _ = TargetAssetPreflight::from_store(store, 1);
}

fn bare_request(root: &Path, source_game: &str, target_game: &str, plugin: &str) -> PluginPortRequest {
    let source = root.join(plugin);
    touch(&source, b"not a real plugin");
    let mut request = PluginPortRequest::new(Game::from_str(source_game).unwrap(), Game::from_str(target_game).unwrap(), vec![source], root.join("out"));
    request.options.translate_records = false;
    request.options.convert_terrain = false;
    request
}

#[test]
fn build_context_carries_request_fields_without_native_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = bare_request(dir.path(), "fo76", "fo4", "SeventySix.esm");
    request.options.conversion_workers = Some(3);
    request.options.native_assets = true;
    request.source_data_dir = Some(dir.path().join("src"));
    request.additional_source_asset_roots = vec![dir.path().join("graft")];
    let sink = RecordingSink::default();

    let ctx = setup::build_context(&request, &sink).unwrap();

    let conversion = &ctx.conversion;
    assert_eq!(conversion.output_plugin_name, "SeventySix.esm");
    assert_eq!(conversion.mod_path, dir.path().join("out").join("SeventySix"));
    assert_eq!(ctx.mod_path, conversion.mod_path);
    assert!(conversion.is_whole_plugin && conversion.preserve_source_ids && conversion.native_assets);
    assert_eq!(conversion.conversion_workers, Some(3));
    assert_eq!(conversion.source_archive_dirs, vec![dir.path().to_path_buf()]);
    assert_eq!(conversion.base_asset_namespace, "FO76");
    assert!(conversion.base_asset_relocation_mesh_roots.iter().any(|root| root.starts_with("meshes/")));
    assert!(ctx.target_asset_store.is_none() && ctx.target_asset_index.is_none());
    assert_eq!(ctx.target_preflight, Default::default());
    assert!(ctx.source_extracted_dir.is_none() && ctx.extracted_dir.is_none());
    assert_eq!(ctx.source_plugin_path, request.source_plugins[0]);
    let timing = ctx.timing.lock().unwrap();
    let names: Vec<_> = timing.events.iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["setup_master_inputs", "setup_translation_maps"]);
    assert_eq!(timing.events[0]["plugin"], "SeventySix.esm");
}

#[test]
fn build_context_indexes_target_assets_when_asset_phases_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = bare_request(dir.path(), "fo76", "fo4", "SeventySix.esm");
    request.options.convert_nifs = true;
    let extracted = dir.path().join("extracted/fo4");
    touch(&extracted.join("Meshes/SetDressing/BaseOnly.nif"), b"nif");
    request.target_extracted_dir = Some(extracted.clone());
    let sink = RecordingSink::default();

    let ctx = setup::build_context(&request, &sink).unwrap();

    let index = ctx.target_asset_index.as_ref().expect("index");
    assert!(index.has_asset("Meshes/SetDressing/BaseOnly.nif", "nif"));
    assert_eq!((index.files_scanned, index.workers), (1, 1));
    let logs: Vec<String> = sink.events().iter().filter_map(|e| e["message"].as_str().map(str::to_string)).collect();
    assert_eq!(logs[0], format!("Indexing target asset catalog/overlay: {} (workers=1)", extracted.display()));
    assert!(logs[1].starts_with("Indexed target asset preflight: files=1 assets=1 warnings=0 elapsed="));
}

#[test]
fn build_context_answers_target_assets_from_the_archives_not_the_extracted_tree() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = bare_request(dir.path(), "fnv", "fo4", "FalloutNV.esm");
    request.options.convert_nifs = true;
    let extracted = dir.path().join("extracted/fo4");
    touch(&extracted.join("Textures/Sky/Phantom.dds"), b"dds");
    let data = dir.path().join("Data");
    std::fs::create_dir_all(&data).unwrap();
    touch(&dir.path().join("staging/textures/sky/real.dds"), b"dds");
    bsarchive_native::archive_api::pack_archive_impl(
        &dir.path().join("staging"), &data.join("Fallout4 - Textures1.ba2"), "fo4", true, 6, false, None, None, vec![], vec![],
    )
    .unwrap();
    request.target_extracted_dir = Some(extracted.clone());
    request.target_data_dir = Some(data);

    let ctx = setup::build_context(&request, &RecordingSink::default()).unwrap();

    let index = ctx.target_asset_index.as_ref().expect("index");
    assert!(!index.has_asset("Sky/Phantom.dds", "texture"));
    assert!(index.has_asset("Sky/Real.dds", "texture"), "read from the official archive");
    assert_eq!(ctx.conversion.target_extracted_dir.as_deref(), Some(extracted.as_path()), "the archives mount at the extraction");
}

#[test]
fn build_context_requires_xdi_master_for_fo76_record_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = bare_request(dir.path(), "fo76", "fo4", "SeventySix.esm");
    request.options.translate_records = true;
    let sink = RecordingSink::default();
    let error = setup::build_context(&request, &sink).err().expect("missing XDI.esm");
    assert!(error.to_string().contains("requires XDI.esm as a master"), "{error}");

    let data = dir.path().join("Data");
    touch(&data.join("XDI.esm"), b"");
    request.target_data_dir = Some(data.clone());
    assert_eq!(setup::conversion_target_master_inputs(&request).unwrap(), vec![data.join("XDI.esm")]);

    // A user mod's converted base masters on XDI.esm, so XDI.esm goes ahead of it.
    let base = dir.path().join("mods/FNV/FNV.esm");
    request.target_master_paths = vec![base.clone()];
    request.converted_masters = vec!["FNV.esm".into()];
    assert_eq!(setup::conversion_target_master_inputs(&request).unwrap(), vec![data.join("XDI.esm"), base]);
}

#[test]
fn topo_sort_orders_masters_first_and_warns_about_unselected_ones() {
    let plugins: Vec<PathBuf> = ["C:/m/DeadMoney.esm", "C:/m/FalloutNV.esm"].map(PathBuf::from).to_vec();
    let sink = RecordingSink::default();
    let sorted = setup::topo_sort_with(&plugins, &sink, |path| match path.file_name().unwrap().to_str().unwrap() {
        "DeadMoney.esm" => vec!["FalloutNV".into(), "Mystery.esm".into(), "Fallout4.esm".into()],
        _ => vec![],
    });
    assert_eq!(sorted, vec![plugins[1].clone(), plugins[0].clone()]);
    let warnings: Vec<_> = sink.events().iter().map(|e| e["message"].as_str().unwrap().to_string()).collect();
    assert_eq!(
        warnings,
        ["DeadMoney.esm requires master Mystery.esm which is not selected; cross-plugin references may fall back to vanilla-by-EID lookup"]
    );
    assert!(setup::read_master_chain(Path::new("C:/missing/X.esm"), "fnv").is_empty());
}

#[test]
fn addon_index_map_folds_only_wellformed_remap_decisions() {
    let mut ctx = ConversionContext::default();
    setup::merge_addon_index_map(
        &mut ctx,
        &[
            json!({"kind": "addon_node_index_remap", "message": "4->9"}),
            json!({"kind": "addon_node_index_remap", "message": "x->1"}),
            json!({"kind": "addon_node_index_remap", "message": "nope"}),
            json!({"kind": "other", "message": "1->2"}),
            json!("not an object"),
        ],
    );
    assert_eq!(ctx.addon_index_map, BTreeMap::from([(4, 9)]));
}

#[test]
fn authoring_yaml_and_graft_helpers() {
    let dir = tempfile::tempdir().unwrap();
    touch(&dir.path().join("yaml/records/WEAP/X.yaml"), b"a");
    touch(&dir.path().join("yaml/plugin.yaml"), b"b");
    touch(&dir.path().join("yaml/keep.txt"), b"c");
    setup::clean_stale_authoring_for_direct_esp(dir.path()).unwrap();
    assert!(!dir.path().join("yaml/records").exists() && !dir.path().join("yaml/plugin.yaml").exists());
    assert!(dir.path().join("yaml/keep.txt").exists());

    let sink = RecordingSink::default();
    let mut ctx = ConversionContext { emit_authoring_yaml: true, is_whole_plugin: true, ..Default::default() };
    assert!(!setup::emit_authoring_yaml_for_build(&ctx, &sink));
    assert_eq!(sink.events()[0]["message"], "whole-plugin build: skipping authoring YAML export");
    ctx.is_whole_plugin = false;
    assert!(setup::emit_authoring_yaml_for_build(&ctx, &sink));

    let mut opts = PluginPortOptions::default();
    assert_eq!(setup::terrain_graft_source(&opts, Path::new("m")), Path::new("m").join(".regen_land_cache.esm"));
    opts.terrain_graft_esm = Some(PathBuf::from("live/SeventySix.esm"));
    assert_eq!(setup::terrain_graft_source(&opts, Path::new("m")), PathBuf::from("live/SeventySix.esm"));
}

#[test]
fn source_glue_is_inert_outside_its_pairs() {
    let dir = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let mut request = bare_request(dir.path(), "skyrimse", "fo4", "Skyrim.esm");
    request.options.translate_records = true;
    sources::snapshot_fo76_source_plugins(&mut request, &sink).unwrap();
    sources::restore_fo76_curve_tables(&request, &sink).unwrap();
    sources::preflight_legacy_packs(&request, &sink).unwrap();
    request.source_game = Game::Fo76;
    sources::restore_fo76_curve_tables(&request, &sink).unwrap();
    request.source_data_dir = None;
    assert!(sink.events().is_empty());

    assert_eq!(sources::resolved_mod_root(&request).unwrap(), dir.path().join("out").join("Skyrim"));
    request.output_mod_name = Some("Named".into());
    assert_eq!(sources::resolved_mod_root(&request).unwrap(), dir.path().join("out").join("Named"));
}

#[test]
fn snapshot_copies_into_a_folder_outside_the_game_and_rejects_one_inside() {
    let dir = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let mut request = bare_request(dir.path(), "fo76", "fo4", "Probe76.esm");
    request.output_mod_name = Some(format!("b7t6_probe_{}", std::process::id()));
    let original = request.source_plugins[0].clone();
    sources::snapshot_fo76_source_plugins(&mut request, &sink).unwrap();

    let snapshot = request.source_plugins[0].clone();
    assert_ne!(snapshot, original);
    assert_eq!(std::fs::read(&snapshot).unwrap(), b"not a real plugin");
    assert_eq!(request.source_archive_dirs, vec![dir.path().to_path_buf()]);
    let events = sink.events();
    assert_eq!(events[0], json!({"type": "status", "message": "Copying Probe76.esm to BACUP's temporary folder"}));
    assert_eq!(events[1]["level"], "INFO");
    std::fs::remove_dir_all(snapshot.parent().unwrap()).unwrap();

    let inside = vec![snapshot.parent().unwrap().parent().unwrap().to_path_buf()];
    let error = sources::require_outside_source_games(&snapshot, &inside, "Temporary source folder").unwrap_err();
    assert!(error.to_string().starts_with("invalid: Temporary source folder must be outside the source game installation"));
    sources::require_outside_source_games(&snapshot, &[dir.path().to_path_buf()], "x").unwrap();
}

struct Case {
    request: PluginPortRequest,
    ctx: UnifiedCtx,
}

fn p(path: &str) -> PathBuf {
    PathBuf::from(path)
}

fn baseline_case(name: &str) -> Case {
    let (source, target, plugin) = match name {
        "fo76_fo4" => ("fo76", "fo4", "SeventySix.esm"),
        "fnv_fo4" => ("fnv", "fo4", "FalloutNV.esm"),
        "starfield_fo4" => ("starfield", "fo4", "Starfield.esm"),
        "fo4_starfield" => ("fo4", "starfield", "Fallout4.esm"),
        other => panic!("unknown case {other}"),
    };
    let mut options = PluginPortOptions::default();
    let mut request = PluginPortRequest::new(Game::from_str(source).unwrap(), Game::from_str(target).unwrap(), vec![p("C:/t/src").join(plugin)], p("C:/t/out"));
    request.source_data_dir = Some(p("C:/t/src"));
    request.target_extracted_dir = Some(p("C:/t/ext"));
    request.target_data_dir = Some(p("C:/t/data"));
    let (mut object_id_floor, mut overwrite) = (0, false);
    match name {
        "fo76_fo4" => {
            options.convert_nifs = true;
            options.convert_textures = true;
            options.copy_sounds = true;
            options.native_assets = true;
            object_id_floor = 7;
        }
        "fnv_fo4" => {
            options.exclude_signatures = sig_set(["DIAL", "INFO", "QUST", "SCEN"]);
            options.convert_havok = true;
            options.convert_materials = true;
            request.legacy_pack_origins = vec![LegacyPackOriginRow {
                merged_form_key: "000900@FalloutNV.esm".into(),
                source_game: "fo3".into(),
                source_plugin: "Fallout3.esm".into(),
                source_form_key: "00000900@Fallout3.esm".into(),
            }];
            request.legacy_pack_expected_counts = Some(LegacyPackExpectedCounts { fnv: 1, fo3: 1 });
            request.legacy_pack_raw_source_counts = Some(LegacyPackExpectedCounts { fnv: 2, fo3: 3 });
            request.legacy_pack_provenance_required = true;
        }
        "starfield_fo4" => {
            options.convert_terrain = false;
            options.overwrite_existing = true;
            overwrite = true;
        }
        _ => {}
    }
    request.options = options;
    let conversion = ConversionContext {
        source_game: source.into(),
        target_game: target.into(),
        output_plugin_name: plugin.into(),
        preserve_source_ids: true,
        overwrite_existing: overwrite,
        is_whole_plugin: true,
        mod_path: p("C:/t/out/Mod"),
        source_data_dir: Some(p("C:/t/src")),
        target_extracted_dir: Some(p("C:/t/ext")),
        target_data_dir: Some(p("C:/t/data")),
        additional_source_asset_roots: vec![p("C:/t/graft")],
        conversion_workers: Some(3),
        generated_object_id_floor: object_id_floor,
        base_asset_relocation_mesh_roots: vec!["meshes/landscape".into()],
        base_asset_namespace: "FO76".into(),
        ..ConversionContext::default()
    };
    let mut ctx = UnifiedCtx::new(conversion, request.source_plugins[0].clone());
    ctx.target_preflight.rows = vec![
        ("AnimationMult".into(), "AVIF".into(), "0002D2:Fallout4.esm".into()),
        ("PlayCredits".into(), "GLOB".into(), "000063:Fallout4.esm".into()),
    ];
    ctx.target_preflight.master_names = vec!["Fallout4.esm".into()];
    Case { request, ctx }
}

fn flat_debug(value: &impl std::fmt::Debug) -> String {
    format!("{value:#?}").replace("\\\\", "/")
}

#[test]
fn native_run_config_equals_the_baseline_dict() {
    let baseline: Value = serde_json::from_str(BASELINE_NATIVE_RUN_CONFIG).unwrap();
    let mut cases = baseline.as_object().unwrap().clone();
    assert_eq!(cases.len(), 10);
    cases.retain(|name, _| !RETIRED_PARTIAL_CASES.contains(&name.as_str()));
    assert_eq!(cases.len(), 4);
    for (name, expected) in &cases {
        let Case { request, mut ctx } = baseline_case(name);
        let actual = setup::native_run_config(&request, &mut ctx);
        if let Some(message) = expected.get("error").and_then(Value::as_str) {
            let message = message.split_once(": ").unwrap().1;
            assert_eq!(actual.err().unwrap_or_else(|| panic!("{name}: expected error")).to_string(), format!("invalid: {message}"), "{name}");
            continue;
        }
        let actual = actual.unwrap_or_else(|e| panic!("{name}: {e}"));
        let baseline_config = config_from_json(&expected["config"].to_string()).unwrap();
        assert_eq!(flat_debug(&actual), flat_debug(&baseline_config), "{name}");

        let policies = &expected["mvp"];
        assert_eq!(serde_json::to_value(&ctx.policies.creature_corpus_policy).unwrap(), policies["corpus"], "{name}");
    }
}

#[test]
fn oblivion_disabled_scripts_exclude_scripted_creatures_from_admission() {
    let Case { mut request, mut ctx } = baseline_case("fnv_fo4");
    request.source_game = Game::Oblivion;
    request.options.convert_scripts = false;
    assert!(setup::native_run_config(&request, &mut ctx).unwrap().skip_record_signatures.contains(&"SCPT".into()));
    assert_eq!(ctx.policies.creature_corpus_policy.as_ref().unwrap().pair_id, bacup_driver::api::PairId::OblivionRemasteredFo4);
    request.options.convert_scripts = true;
    assert!(!setup::native_run_config(&request, &mut ctx).unwrap().skip_record_signatures.contains(&"SCPT".into()));
}

#[test]
fn native_run_config_flags_follow_options() {
    let Case { mut request, mut ctx } = baseline_case("fo76_fo4");
    assert!(!setup::native_run_config(&request, &mut ctx).unwrap().replace_fo4_materials);
    request.options.replace_fo4_materials = true;
    assert!(setup::native_run_config(&request, &mut ctx).unwrap().replace_fo4_materials);
    assert!(setup::defers_placed_child_ref_class(&request, &ctx.conversion));
    request.options.convert_terrain = false;
    assert!(!setup::defers_placed_child_ref_class(&request, &ctx.conversion));
    assert!(setup::has_asset_phases(&request.options));
    request.options.convert_nifs = false;
    request.options.convert_textures = false;
    request.options.copy_sounds = false;
    assert!(!setup::has_asset_phases(&request.options));
    assert_eq!(
        setup::skip_record_signatures_payload(false, &sig_set(["weap", "ACHR"])),
        ["ACHR", "PARW", "PBAR", "PBEA", "PCON", "PGRE", "PHZD", "PMIS", "REFR", "WEAP"]
    );
}

/// Golden cases of removed partial-conversion modes: the FNV quest slice, melee-only, and the Skyrim MVP fence
/// (`skyrimse_fo4` was dumped with it on).
const RETIRED_PARTIAL_CASES: [&str; 6] = [
    "fnv_quest_slice",
    "fnv_quest_slice_conflict",
    "fnv_quest_slice_no_placed",
    "skyrim_melee_only",
    "fo76_melee_only_rejected",
    "skyrimse_fo4",
];

/// Listed delta: `fnv_fo4`'s melee/corpus policies were dumped for the combined FNV+FO3 pair; they name
/// `fnv:fo4` and the FNV plugins only (FO3 is its own `fo3:fo4` pair).
const BASELINE_NATIVE_RUN_CONFIG: &str = r####"{"fo76_fo4":{"config":{"output_plugin_name":"SeventySix.esm","preserve_source_ids":true,"overwrite_existing":false,"use_base_game_assets":true,"is_whole_plugin":true,"root_sig":null,"mod_path":"C:/t/out/Mod","source_extracted_dir":"C:/t/src","additional_source_asset_roots":["C:/t/graft"],"legacy_music_tracks":[],"target_extracted_dir":"C:/t/ext","target_data_dir":"C:/t/data","conversion_workers":3,"generated_object_id_floor":7,"target_record_preflight":[["AnimationMult","AVIF","0002D2:Fallout4.esm"],["PlayCredits","GLOB","000063:Fallout4.esm"]],"target_master_names":["Fallout4.esm"],"base_asset_relocation_mesh_roots":["meshes/landscape"],"base_asset_namespace":"FO76","native_assets":true,"replace_fo4_materials":false,"warning_policy":"warn_playable","skip_record_signatures":[],"fnv_quest_slice":false,"mvp_melee_only":false,"fnv_quest_slice_records":{},"mvp_record_exceptions":[],"fnv_force_greet_donor_form_key":null,"defer_placed_child_ref_class":true,"legacy_pack_origins":[],"legacy_runtime_origins":[],"legacy_pack_raw_source_counts":null,"legacy_pack_expected_counts":null,"legacy_pack_provenance_required":false,"asset_phases":{"terrain":true,"nifs":true,"textures":true,"materials":false,"havok":false,"animations":false,"sounds":true}},"mvp":{"record_exceptions":[],"melee":null,"corpus":null,"profile":null}},"fnv_fo4":{"config":{"output_plugin_name":"FalloutNV.esm","preserve_source_ids":true,"overwrite_existing":false,"use_base_game_assets":true,"is_whole_plugin":true,"root_sig":null,"mod_path":"C:/t/out/Mod","source_extracted_dir":"C:/t/src","additional_source_asset_roots":["C:/t/graft"],"legacy_music_tracks":[],"target_extracted_dir":"C:/t/ext","target_data_dir":"C:/t/data","conversion_workers":3,"generated_object_id_floor":0,"target_record_preflight":[["AnimationMult","AVIF","0002D2:Fallout4.esm"],["PlayCredits","GLOB","000063:Fallout4.esm"]],"target_master_names":["Fallout4.esm"],"base_asset_relocation_mesh_roots":["meshes/landscape"],"base_asset_namespace":"FO76","native_assets":false,"replace_fo4_materials":false,"warning_policy":"warn_playable","skip_record_signatures":["DIAL","INFO","QUST","SCEN"],"fnv_quest_slice":false,"mvp_melee_only":false,"fnv_quest_slice_records":{},"mvp_record_exceptions":[],"fnv_force_greet_donor_form_key":null,"defer_placed_child_ref_class":false,"legacy_pack_origins":[{"merged_form_key":"000900@FalloutNV.esm","source_game":"fo3","source_plugin":"Fallout3.esm","source_form_key":"00000900@Fallout3.esm"}],"legacy_runtime_origins":[],"legacy_pack_raw_source_counts":{"fnv":2,"fo3":3},"legacy_pack_expected_counts":{"fnv":1,"fo3":1},"legacy_pack_provenance_required":true,"asset_phases":{"terrain":true,"nifs":false,"textures":false,"materials":true,"havok":true,"animations":false,"sounds":false}},"mvp":{"record_exceptions":[],"melee":{"policy_id":"bulk_melee_v1","pair_id":"fnv:fo4","signature":"WEAP","source_games":["fnv"],"source_plugins":["FalloutNV.esm","DeadMoney.esm","HonestHearts.esm","OldWorldBlues.esm","LonesomeRoad.esm","GunRunnersArsenal.esm","CaravanPack.esm","ClassicPack.esm","MercenaryPack.esm","TribalPack.esm"],"allowed_raw_animation_types":[0,1,2],"include_model_less_unarmed":true,"provenance_policy":"official_source_plugins"},"corpus":{"policy_id":"all_creatures_v1","pair_id":"fnv:fo4","source_games":["fnv"],"source_plugins":["FalloutNV.esm","DeadMoney.esm","HonestHearts.esm","OldWorldBlues.esm","LonesomeRoad.esm","GunRunnersArsenal.esm","CaravanPack.esm","ClassicPack.esm","MercenaryPack.esm","TribalPack.esm"],"execution_mode":"strict","debug_dir":"debug/creature_corpus"},"profile":null}},"skyrimse_fo4":{"config":{"output_plugin_name":"Skyrim.esm","preserve_source_ids":true,"overwrite_existing":false,"use_base_game_assets":true,"is_whole_plugin":true,"root_sig":null,"mod_path":"C:/t/out/Mod","source_extracted_dir":"C:/t/src","additional_source_asset_roots":["C:/t/graft"],"legacy_music_tracks":[],"target_extracted_dir":"C:/t/ext","target_data_dir":"C:/t/data","conversion_workers":3,"generated_object_id_floor":0,"target_record_preflight":[["AnimationMult","AVIF","0002D2:Fallout4.esm"],["PlayCredits","GLOB","000063:Fallout4.esm"]],"target_master_names":["Fallout4.esm"],"base_asset_relocation_mesh_roots":["meshes/landscape"],"base_asset_namespace":"FO76","native_assets":false,"replace_fo4_materials":true,"warning_policy":"warn_playable","skip_record_signatures":["ACHR","AMMO","BPTD","CLFM","CSTY","DIAL","DLBR","DLVW","ENCH","EYES","HDPT","INFO","LSCR","LVLN","MOVT","NPC_","PACK","PARW","PBAR","PBEA","PCON","PERK","PGRE","PHZD","PMIS","PROJ","QUST","RACE","REFR","SCEN","SMBN","SMEN","SMQN","SPEL","WEAP"],"fnv_quest_slice":false,"mvp_melee_only":false,"fnv_quest_slice_records":{},"mvp_record_exceptions":[],"fnv_force_greet_donor_form_key":null,"defer_placed_child_ref_class":false,"legacy_pack_origins":[],"legacy_runtime_origins":[],"legacy_pack_raw_source_counts":null,"legacy_pack_expected_counts":null,"legacy_pack_provenance_required":false,"asset_phases":{"terrain":true,"nifs":false,"textures":false,"materials":false,"havok":false,"animations":true,"sounds":false}},"mvp":{"record_exceptions":[],"melee":{"policy_id":"bulk_melee_v1","pair_id":"skyrimse:fo4","signature":"WEAP","source_games":["skyrimse"],"source_plugins":["Skyrim.esm","Update.esm","Dawnguard.esm","HearthFires.esm","Dragonborn.esm"],"allowed_raw_animation_types":[0,1,2,3,4,5,6],"include_model_less_unarmed":true,"provenance_policy":"official_source_plugins"},"corpus":{"policy_id":"all_creatures_v1","pair_id":"skyrimse:fo4","source_games":["skyrimse"],"source_plugins":["Skyrim.esm","Update.esm","Dawnguard.esm","HearthFires.esm","Dragonborn.esm"],"execution_mode":"strict","debug_dir":"debug/creature_corpus"},"profile":null}},"starfield_fo4":{"config":{"output_plugin_name":"Starfield.esm","preserve_source_ids":true,"overwrite_existing":true,"use_base_game_assets":true,"is_whole_plugin":true,"root_sig":null,"mod_path":"C:/t/out/Mod","source_extracted_dir":"C:/t/src","additional_source_asset_roots":["C:/t/graft"],"legacy_music_tracks":[],"target_extracted_dir":"C:/t/ext","target_data_dir":"C:/t/data","conversion_workers":3,"generated_object_id_floor":0,"target_record_preflight":[["AnimationMult","AVIF","0002D2:Fallout4.esm"],["PlayCredits","GLOB","000063:Fallout4.esm"]],"target_master_names":["Fallout4.esm"],"base_asset_relocation_mesh_roots":["meshes/landscape"],"base_asset_namespace":"FO76","native_assets":false,"replace_fo4_materials":false,"warning_policy":"warn_playable","skip_record_signatures":["AMBS","AOPF","AOPS","AORU","ATMO","BIOM","CLDF","DLVW","FOGV","GBFM","GBFT","IRES","MOVT","PCBN","PCCN","PCMT","PNDT","SFBK","SFPC","SFPT","SFTR","STDT","SUNP","WBAR","WKMF","WWED"],"fnv_quest_slice":false,"mvp_melee_only":false,"fnv_quest_slice_records":{},"mvp_record_exceptions":[],"fnv_force_greet_donor_form_key":null,"defer_placed_child_ref_class":false,"legacy_pack_origins":[],"legacy_runtime_origins":[],"legacy_pack_raw_source_counts":null,"legacy_pack_expected_counts":null,"legacy_pack_provenance_required":false,"asset_phases":{"terrain":false,"nifs":false,"textures":false,"materials":false,"havok":false,"animations":false,"sounds":false}},"mvp":{"record_exceptions":[],"melee":null,"corpus":null,"profile":null}},"fo4_starfield":{"config":{"output_plugin_name":"Fallout4.esm","preserve_source_ids":true,"overwrite_existing":false,"use_base_game_assets":true,"is_whole_plugin":true,"root_sig":null,"mod_path":"C:/t/out/Mod","source_extracted_dir":"C:/t/src","additional_source_asset_roots":["C:/t/graft"],"legacy_music_tracks":[],"target_extracted_dir":"C:/t/ext","target_data_dir":"C:/t/data","conversion_workers":3,"generated_object_id_floor":0,"target_record_preflight":[["AnimationMult","AVIF","0002D2:Fallout4.esm"],["PlayCredits","GLOB","000063:Fallout4.esm"]],"target_master_names":["Fallout4.esm"],"base_asset_relocation_mesh_roots":["meshes/landscape"],"base_asset_namespace":"FO76","native_assets":false,"replace_fo4_materials":false,"warning_policy":"warn_playable","skip_record_signatures":[],"fnv_quest_slice":false,"mvp_melee_only":false,"fnv_quest_slice_records":{},"mvp_record_exceptions":[],"fnv_force_greet_donor_form_key":null,"defer_placed_child_ref_class":false,"legacy_pack_origins":[],"legacy_runtime_origins":[],"legacy_pack_raw_source_counts":null,"legacy_pack_expected_counts":null,"legacy_pack_provenance_required":false,"asset_phases":{"terrain":true,"nifs":false,"textures":false,"materials":false,"havok":false,"animations":false,"sounds":false}},"mvp":{"record_exceptions":[],"melee":null,"corpus":null,"profile":null}},"fnv_quest_slice":{"config":{"output_plugin_name":"FalloutNV.esm","preserve_source_ids":true,"overwrite_existing":false,"use_base_game_assets":true,"is_whole_plugin":true,"root_sig":null,"mod_path":"C:/t/out/Mod","source_extracted_dir":"C:/t/src","additional_source_asset_roots":["C:/t/graft"],"legacy_music_tracks":[],"target_extracted_dir":"C:/t/ext","target_data_dir":"C:/t/data","conversion_workers":3,"generated_object_id_floor":0,"target_record_preflight":[["AnimationMult","AVIF","0002D2:Fallout4.esm"],["PlayCredits","GLOB","000063:Fallout4.esm"]],"target_master_names":["Fallout4.esm"],"base_asset_relocation_mesh_roots":["meshes/landscape"],"base_asset_namespace":"FO76","native_assets":false,"replace_fo4_materials":false,"warning_policy":"warn_playable","skip_record_signatures":["ACRE","AMMO","BPTD","CREA","CSTY","DIAL","ENCH","EYES","HAIR","HDPT","INFO","LVLC","PACK","PERK","PROJ","QUST","RACE","SCEN","SPEL","WEAP"],"fnv_quest_slice":true,"mvp_melee_only":false,"fnv_quest_slice_records":{"ACHR":[1192347,1192348,1264540],"ACTI":[1261377],"DIAL":[1245531,1264538,1280628],"INFO":[1245537,1264539,1405771,1405772,1405773],"MGEF":[831581],"PACK":[1192374,1192375,1255582,1261374],"PERK":[364511],"QUST":[398189,1177909],"REFR":[1261378],"SCPT":[1178724,1192337,1262737,1467141],"SPEL":[1515665]},"mvp_record_exceptions":[],"fnv_force_greet_donor_form_key":"05B307@Fallout4.esm","defer_placed_child_ref_class":false,"legacy_pack_origins":[],"legacy_runtime_origins":[],"legacy_pack_raw_source_counts":null,"legacy_pack_expected_counts":null,"legacy_pack_provenance_required":false,"asset_phases":{"terrain":true,"nifs":false,"textures":false,"materials":false,"havok":false,"animations":false,"sounds":false}},"mvp":{"record_exceptions":[],"melee":null,"corpus":null,"profile":null}},"fnv_quest_slice_conflict":{"error":"RuntimeError: strict FNV quest slice excludes required record signatures: INFO"},"fnv_quest_slice_no_placed":{"error":"RuntimeError: strict FNV quest slice requires placed-record conversion"},"skyrim_melee_only":{"config":{"output_plugin_name":"Skyrim.esm","preserve_source_ids":true,"overwrite_existing":false,"use_base_game_assets":true,"is_whole_plugin":true,"root_sig":null,"mod_path":"C:/t/out/Mod","source_extracted_dir":"C:/t/src","additional_source_asset_roots":["C:/t/graft"],"legacy_music_tracks":[],"target_extracted_dir":"C:/t/ext","target_data_dir":"C:/t/data","conversion_workers":3,"generated_object_id_floor":0,"target_record_preflight":[["AnimationMult","AVIF","0002D2:Fallout4.esm"],["PlayCredits","GLOB","000063:Fallout4.esm"]],"target_master_names":["Fallout4.esm"],"base_asset_relocation_mesh_roots":["meshes/landscape"],"base_asset_namespace":"FO76","native_assets":false,"replace_fo4_materials":false,"warning_policy":"warn_playable","skip_record_signatures":["ACHR","AMMO","BPTD","CLFM","CSTY","DIAL","DLBR","DLVW","ENCH","EYES","HDPT","INFO","LSCR","LVLN","MOVT","NPC_","PACK","PERK","PROJ","QUST","RACE","SCEN","SMBN","SMEN","SMQN","SPEL","WEAP"],"fnv_quest_slice":false,"mvp_melee_only":true,"fnv_quest_slice_records":{},"mvp_record_exceptions":[],"fnv_force_greet_donor_form_key":null,"defer_placed_child_ref_class":false,"legacy_pack_origins":[],"legacy_runtime_origins":[],"legacy_pack_raw_source_counts":null,"legacy_pack_expected_counts":null,"legacy_pack_provenance_required":false,"asset_phases":{"terrain":true,"nifs":false,"textures":false,"materials":false,"havok":false,"animations":false,"sounds":false}},"mvp":{"record_exceptions":[],"melee":{"policy_id":"bulk_melee_v1","pair_id":"skyrimse:fo4","signature":"WEAP","source_games":["skyrimse"],"source_plugins":["Skyrim.esm","Update.esm","Dawnguard.esm","HearthFires.esm","Dragonborn.esm"],"allowed_raw_animation_types":[0,1,2,3,4,5,6],"include_model_less_unarmed":true,"provenance_policy":"official_source_plugins"},"corpus":null,"profile":null}},"fo76_melee_only_rejected":{"error":"RuntimeError: melee-only conversion requires the complete bulk_melee_v1 MVP fence"}}"####;
