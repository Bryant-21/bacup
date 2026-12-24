mod unified_common;

use std::fs;
use std::path::Path;

use unified_common::RecordingSink;
use bacup_driver::model::models::ConversionContext;
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::post::anim_text::{remove_existing_anim_text_data, run_anim_text_data_generation};

fn context(mod_dir: &Path, source: &str, target: &str) -> UnifiedCtx {
    let conversion = ConversionContext {
        source_game: source.into(),
        target_game: target.into(),
        mod_path: mod_dir.to_path_buf(),
        output_plugin_name: "Target.esp".into(),
        ..ConversionContext::default()
    };
    UnifiedCtx::new(conversion, mod_dir.join("source.esm"))
}

fn messages(sink: &RecordingSink, level: &str) -> Vec<String> {
    sink.events()
        .iter()
        .filter(|e| e["type"] == "log" && e["level"] == level)
        .map(|e| e["message"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn removes_animtextdata_under_any_case_meshes_only() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(remove_existing_anim_text_data(tmp.path()).unwrap(), 0);
    let data = tmp.path().join("data");
    for dir in ["Meshes/AnimTextdata", "Meshes/Keep", "Textures/AnimTextData"] {
        fs::create_dir_all(data.join(dir)).unwrap();
    }
    assert_eq!(remove_existing_anim_text_data(tmp.path()).unwrap(), 1);
    assert!(!data.join("Meshes/AnimTextData").exists());
    assert!(data.join("Meshes/Keep").is_dir());
    assert!(data.join("Textures/AnimTextData").is_dir());
}

#[test]
fn generation_clears_stale_trees_then_skips_without_loose_meshes() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("Target.esp"), b"plugin").unwrap();
    fs::create_dir_all(tmp.path().join("data/Other")).unwrap();
    let sink = RecordingSink::default();
    let ctx = context(tmp.path(), "fo76", "fo4");
    run_anim_text_data_generation(&ctx, &sink, false, None).unwrap();
    let warnings = messages(&sink, "WARN");
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].starts_with("animtext: no loose Meshes at "), "{warnings:?}");
    assert!(warnings[0].ends_with("; skipping CK-free generation"));
}

#[test]
fn present_creation_kit_does_not_win_over_native_for_fo76_or_force() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    fs::create_dir_all(game.join("Data")).unwrap();
    fs::write(game.join("CreationKit.exe"), b"present").unwrap();
    let mod_dir = tmp.path().join("mod");
    fs::create_dir_all(&mod_dir).unwrap();
    fs::write(mod_dir.join("Target.esp"), b"plugin").unwrap();
    for (source, force) in [("fo76", false), ("skyrimse", true)] {
        let sink = RecordingSink::default();
        let mut ctx = context(&mod_dir, source, "fo4");
        ctx.conversion.target_data_dir = Some(game.join("Data"));
        run_anim_text_data_generation(&ctx, &sink, force, None).unwrap();
        let info = messages(&sink, "INFO");
        assert!(
            info.iter().any(|m| m.starts_with("animtext: CreationKit.exe present but native generation required")),
            "{source}: {info:?}"
        );
        assert!(!info.iter().any(|m| m.contains("CK -GenerateAnimInfo")));
    }
}
