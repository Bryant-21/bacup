//! The `NativeRegenBackend` bodies that wrap the unified run, the target archive mount and
//! the legacy PACK preflight. Nothing here converts: each call is aimed at an input it refuses or skips.

mod regen_common;

use bacup_driver::model::models::PluginPortRequest;
use conversion_native::game::Game;
use bacup_driver::regen::{NativeRegenBackend, RegenBackend};

use regen_common::{RecordingSink, temp_root};

#[test]
fn preflight_legacy_source_without_plugins_is_refused() {
    let mut request = PluginPortRequest::new(Game::Fnv, Game::Fo4, Vec::new(), temp_root().path().to_path_buf());
    request.options.translate_records = true;
    let error = NativeRegenBackend::default().preflight_legacy_packs(&request, &RecordingSink::default()).unwrap_err();
    assert!(error.to_string().contains("no source plugins"), "{error}");
}

#[test]
fn mounting_a_data_dir_without_the_games_archives_is_refused() {
    let root = temp_root();
    let data = root.path().join("Data");
    std::fs::create_dir_all(&data).unwrap();
    let mut paths = bacup_driver::regen::RegenPaths::new(
        root.path().join("src"), root.path().join("src"), data, root.path().join("ck.ini"), root.path().join("custom.ini"),
        root.path().join("game.ini"), root.path().join("out"),
    );
    let error = paths.mount_target_archives().err().expect("no archives to mount");
    assert!(error.to_string().contains("no base-game archives"), "{error}");
    assert!(paths.target_extracted_dir.is_none() && paths.target_archives.0.is_none());
}

#[test]
fn extract_one_writes_the_member_under_the_output_dir() {
    let root = temp_root();
    let loose = root.path().join("loose/LODSettings");
    std::fs::create_dir_all(&loose).unwrap();
    std::fs::write(loose.join("Appalachia.lod"), b"lod-bytes").unwrap();
    let archive = root.path().join("SeventySix - Main.ba2");
    bsarchive_native::archive_api::pack_archive_impl(
        &root.path().join("loose"),
        &archive,
        "fo4og",
        false,
        0,
        false,
        None,
        Some(1),
        Vec::new(),
        Vec::new(),
    )
    .unwrap();
    let out = root.path().join("out");
    let backend = NativeRegenBackend::default();
    let member = backend.list_archive(&archive).unwrap().into_iter().next().unwrap();
    let written = backend.extract_one(&archive, &member, &out).unwrap();
    assert_eq!(written, out.join(member.replace('\\', "/")));
    assert_eq!(std::fs::read(&written).unwrap(), b"lod-bytes");
    assert!(backend.extract_one(&archive, "missing/file.lod", &out).is_err());
}

#[test]
fn save_target_writes_the_live_run() {
    use conversion_native::api::run::{self as native_run, CreateRunParams, RunTarget};
    let root = temp_root();
    let config = serde_json::json!({"output_plugin_name": "SeventySix.esm", "mod_path": root.path().to_string_lossy()});
    let config = conversion_native::json_inputs::config_from_json(&config.to_string()).unwrap();
    let run_id = native_run::create_run_from_paths(CreateRunParams {
        source: Game::Fo76,
        target: Game::Fo4,
        source_plugin_path: None,
        target_plugin: RunTarget::New { plugin_name: "SeventySix.esm".into() },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config,
    })
    .unwrap();
    let output = root.path().join(".regen_land_cache.esm.tmp");
    let backend = NativeRegenBackend::default();
    let saved = backend.save_target(&run_id, &output);
    drop(run_id);
    saved.unwrap();
    assert_eq!(&std::fs::read(&output).unwrap()[..4], b"TES4");
}

#[test]
fn write_always_loose_runs_the_b5_body() {
    let root = temp_root();
    let listing = root.path().join("deploy_always_loose.json");
    std::fs::write(&listing, b"stale").unwrap();
    // No startup assets: it removes a stale listing and reports zero entries, as the goldens did.
    assert_eq!(NativeRegenBackend::default().write_always_loose(root.path()).unwrap(), 0);
    assert!(!listing.exists());
}
