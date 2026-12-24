mod unified_common;

use conversion_native::game::Game;
use std::fs;
use std::path::Path;

use unified_common::RecordingSink;
use bacup_driver::model::models::{ConversionContext, PluginPortRequest};
use bacup_driver::unified::post::inputs::PostInputs;
use bacup_driver::unified::post::table::PostEnv;
use bacup_driver::unified::post::tales_ui;
use serde_json::Value;

fn request(source: &str, root: &Path) -> PluginPortRequest {
    PluginPortRequest::new(Game::from_str(source).unwrap(), Game::Fo4, vec![root.join("SeventySix.esm")], root.join("out"))
}

fn context(root: &Path) -> ConversionContext {
    ConversionContext {
        mod_path: root.join("out"),
        output_plugin_name: "SeventySix.esm".into(),
        source_data_dir: Some(root.join("src")),
        ..ConversionContext::default()
    }
}

fn env<'a>(request: &'a PluginPortRequest, ctx: &'a ConversionContext, sink: &'a RecordingSink) -> PostEnv<'a> {
    let inputs = Box::leak(Box::new(PostInputs::new(request, ctx)));
    PostEnv { request, ctx, runner: sink, native_overwrite_paths: &[], target_asset_store: None, inputs, archive: None, converter_ids: Box::leak(Box::default()) }
}

fn messages(sink: &RecordingSink) -> Vec<(String, String)> {
    sink.events()
        .iter()
        .filter(|event| event["type"] == "log")
        .map(|event| (text(&event["level"]), text(&event["message"])))
        .collect()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

type Body = fn(&PostEnv) -> Result<usize, bacup_driver::unified::error::UnifiedError>;

#[test]
fn every_converter_is_a_noop_outside_fo76_to_fo4() {
    let dir = tempfile::tempdir().unwrap();
    let mut request = request("skyrimse", dir.path());
    request.options.convert_textures = false;
    let ctx = context(dir.path());
    let sink = RecordingSink::default();
    let env = env(&request, &ctx, &sink);
    let bodies: [Body; 3] = [
        tales_ui::finalize_pipboy_map_phase,
        tales_ui::convert_combat_perks,
        tales_ui::convert_pipboy2000_anim_text,
    ];
    for body in bodies {
        assert_eq!(body(&env).unwrap(), 0);
    }
    assert!(messages(&sink).is_empty());
}

#[test]
fn missing_sources_log_the_baseline_warnings_in_table_order() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    let request = request("fo76", dir.path());
    let ctx = context(dir.path());
    let sink = RecordingSink::default();
    let env = env(&request, &ctx, &sink);
    let skipped: [(Body, &str); 9] = [
        (tales_ui::convert_perk_vaultboys, "Perk Vault Boy HUD clips skipped: perks library has not been extracted"),
        (tales_ui::convert_daily_ops_ui, "Daily Ops UI skipped: source menu has not been extracted"),
        (tales_ui::convert_mission_map_ui, "Mission map PNGs skipped: source UI has not been extracted"),
        (tales_ui::convert_menu_presentation, "FO76 menu presentation skipped: source menus are missing"),
        (tales_ui::convert_fishing_ui, "Fishing UI skipped: source menu has not been extracted"),
        (tales_ui::convert_casino_ui, "Casino UI skipped: source menu has not been extracted"),
        (tales_ui::convert_respawn_map, "Death bag skipped: source mesh has not been extracted"),
        (tales_ui::copy_holotape_programs, "Holotape games skipped: source programs have not been extracted"),
        (tales_ui::generate_item_icons, "Item icons skipped: Fallout 4's data directory is not set"),
    ];
    for (body, warning) in skipped {
        assert_eq!(body(&env).unwrap(), 0, "{warning}");
        let last = messages(&sink).pop().unwrap();
        assert_eq!(last, ("WARN".to_owned(), warning.to_owned()));
    }
}

#[test]
fn converters_that_need_fo4_data_fail_without_it() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src/interface")).unwrap();
    fs::write(dir.path().join("src/interface/securetrade.swf"), b"x").unwrap();
    let request = request("fo76", dir.path());
    let ctx = context(dir.path());
    let sink = RecordingSink::default();
    let env = env(&request, &ctx, &sink);
    for (body, needle) in [
        (tales_ui::convert_barter_ui as Body, "Power armor icons require"),
        (tales_ui::convert_challenges, "Challenge conversion requires"),
    ] {
        let error = body(&env).unwrap_err().to_string();
        assert!(error.contains(needle), "{error}");
    }
    assert_eq!(tales_ui::convert_pipboy2000_anim_text(&env).unwrap(), 0);
    assert_eq!(messages(&sink).pop().unwrap().1, "Pip-Boy 2000 AnimTextData skipped: the Fallout 4 Data directory is unknown");
}

#[test]
fn holotape_games_copy_and_log() {
    let dir = tempfile::tempdir().unwrap();
    let programs = dir.path().join("src/programs/nukatapper");
    fs::create_dir_all(&programs).unwrap();
    fs::write(programs.join("nukatapper.swf"), b"swf").unwrap();
    fs::write(dir.path().join("src/programs/other.swf"), b"swf").unwrap();
    let request = request("fo76", dir.path());
    let ctx = context(dir.path());
    let sink = RecordingSink::default();
    let env = env(&request, &ctx, &sink);
    assert_eq!(tales_ui::copy_holotape_programs(&env).unwrap(), 1);
    assert_eq!(messages(&sink).pop().unwrap(), ("INFO".to_owned(), "Copied 1 FO76 holotape game files".to_owned()));
    assert!(dir.path().join("out/data/Programs/nukatapper/nukatapper.swf").is_file());
}
