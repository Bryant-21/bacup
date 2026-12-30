//! The land-cache hook's run id is asserted in `unified_record_track.rs`, whose fake bodies drive `UnifiedDriver`.

mod unified_common;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use unified_common::RecordingSink;
use conversion_native::game::Game;
use bacup_driver::model::models::{ConversionContext, PluginPortRequest};
use bacup_driver::regen::RegenResources;
use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::unified::record::setup;
use bacup_driver::unified::{PackOptions, UnifiedCtx, UnifiedOptions, finalize_sinks_for_mod};
use bacup_driver::util::timing_report::TimingReport;
use conversion_native::api::sinks::{SinkConfig, create_sink, drop_sink};
use conversion_native::merge_sources::LegacyRuntimeOriginRow;
use mk_core::paths::AppPaths;

fn touch(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn request_in(root: &Path) -> PluginPortRequest {
    let source = root.join("SeventySix.esm");
    touch(&source, b"not a real plugin");
    let mut request = PluginPortRequest::new(Game::Fo76, Game::Fo4, vec![source], root.join("out"));
    request.options.translate_records = false;
    request.options.convert_terrain = false;
    request
}

#[test]
fn request_timing_and_memory_reach_the_unified_ctx() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = request_in(dir.path());
    let timing = Arc::new(Mutex::new(TimingReport::new()));
    let memory = MemoryReport::new(1.0);
    request.timing = Some(Arc::clone(&timing));
    request.memory = Some(Arc::clone(&memory));

    let ctx = setup::build_context(&request, &RecordingSink::default()).unwrap();

    assert!(Arc::ptr_eq(&ctx.timing, &timing));
    assert!(Arc::ptr_eq(ctx.memory.as_ref().unwrap(), &memory));
    let names: Vec<String> = timing.lock().unwrap().events.iter().map(|e| e["name"].as_str().unwrap().to_owned()).collect();
    assert!(names.contains(&"setup_master_inputs".to_owned()), "{names:?}");
}

#[test]
fn legacy_runtime_origins_reach_the_native_run_config() {
    let mut request = PluginPortRequest::new(Game::Fnv, Game::Fo4, Vec::new(), std::env::temp_dir());
    request.legacy_runtime_origins = vec![LegacyRuntimeOriginRow {
        signature: "PACK".into(),
        merged_form_key: "000900@FalloutNV.esm".into(),
        source_game: "fnv".into(),
        source_plugin: "FalloutNV.esm".into(),
        source_form_key: "00000900@FalloutNV.esm".into(),
        contributing_plugin: "FalloutNV.esm".into(),
        source_parent_form_key: None,
        merged_parent_form_key: None,
        child_group_type: None,
    }];
    let mut ctx = UnifiedCtx::new(ConversionContext::default(), Default::default());
    let config = setup::native_run_config(&request, &mut ctx).unwrap();
    assert_eq!(config.legacy_runtime_origins, request.legacy_runtime_origins);
}

fn pack_with_labels(labels: Option<Vec<String>>) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path().join("SeventySix");
    touch(&mod_root.join("data/Meshes/fixture.nif"), b"nif");
    touch(&mod_root.join("data/Materials/fixture.bgsm"), b"bgsm");
    let sink = create_sink(SinkConfig {
        mod_root: mod_root.clone(),
        emit_loose: true,
        enable_ba2: false,
        spill_dir: Some(mod_root.join("_sink_tmp")),
        stream_archives: None,
        lz4_frames: false,
        asset_cache: regen_core::CacheMode::Off,
    })
    .unwrap();
    let opts = UnifiedOptions { archive_labels: labels, expanded_archives: false, ..UnifiedOptions::default() };
    let pack = PackOptions {
        game: "fo4".into(),
        direct_pack_textures: true,
        direct_pack_all: true,
        texture_pack_workers: None,
        reconcile_workers: None,
    };
    let result = finalize_sinks_for_mod(sink, &mod_root, "SeventySix", &opts, &pack, &mut |_| true);
    drop_sink(sink).unwrap();
    result.unwrap();
    let mut archives: Vec<String> = fs::read_dir(&mod_root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".ba2"))
        .collect();
    archives.sort();
    archives
}

#[test]
fn empty_archive_labels_pack_none_and_none_packs_all() {
    assert!(pack_with_labels(Some(Vec::new())).is_empty());
    assert!(!pack_with_labels(None).is_empty());
}

#[test]
fn stream_archives_rejects_any_label_selection() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = request_in(dir.path());
    let opts = UnifiedOptions { stream_archives: true, expanded_archives: false, archive_labels: Some(Vec::new()), ..UnifiedOptions::default() };
    let err = bacup_driver::unified::run_unified(&mut request, &RecordingSink::default(), opts).err().expect("rejected");
    assert!(err.to_string().contains("stream_archives"), "{err}");
}

#[test]
fn resources_discover_on_a_shipped_layout_and_on_the_checkout() {
    let shipped = tempfile::tempdir().unwrap();
    fs::create_dir_all(shipped.path().join("resource/bacup_driver/resources")).unwrap();
    let found = RegenResources::discover(&AppPaths::new(shipped.path())).unwrap();
    let base = shipped.path().join("resource/bacup_driver");
    assert_eq!(found.bacup_resources, base.join("resources"));
    assert_eq!(found.conversion_embedded, base.join("conversion/embedded"));
    assert_eq!(found.conversion_fnv_legacy_data, base.join("conversion/fnv_legacy_scripting/data"));
    assert_eq!(found.face_resources, base.join("conversion/phase/resources/face"));

    let checkout = RegenResources::discover(&AppPaths::discover()).unwrap();
    assert!(checkout.bacup_resources.join("script_patches").is_dir());
    assert!(checkout.translation_maps().join("fo76_to_fo4.yaml").is_file());
    assert!(checkout.face_resources.join("fnv_to_fo4_correspondence_male.npz").is_file());
    assert!(checkout.conversion_fnv_legacy_data.is_dir());
}
