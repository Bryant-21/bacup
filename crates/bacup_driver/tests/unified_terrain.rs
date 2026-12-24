mod unified_common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use unified_common::{RecordingSink, parity_dir};
use bacup_driver::model::models::{ConversionContext, TerrainOptions};
use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::events::{PhaseFailures, RecordPhase};
use bacup_driver::unified::record::fo4_starfield::StarfieldTail;
use bacup_driver::unified::record::terrain::{PhaseEnv, btd4_sidecars, harvest_terrain_products};
use bacup_driver::unified::run_handle::RecordRun;
use bacup_driver::unified::UnifiedError;
use conversion_native::api::run::{CreateRunParams, RunTarget};
use conversion_native::game::Game;
use serde_json::{Value, json};

fn ctx(mod_path: &Path) -> UnifiedCtx {
    let mut ctx = UnifiedCtx::new(
        bacup_driver::model::models::ConversionContext { mod_path: mod_path.to_path_buf(), ..Default::default() },
        Default::default(),
    );
    ctx.memory = Some(MemoryReport::with(60.0, None, Arc::new(|| 0.0)));
    ctx
}

fn new_run(mod_path: &Path) -> RecordRun {
    let config = json!({"output_plugin_name": "TerrainTest.esp", "mod_path": mod_path.to_string_lossy()});
    let config = conversion_native::json_inputs::config_from_json(&config.to_string()).unwrap();
    RecordRun::create(CreateRunParams {
        source: Game::Fo76,
        target: Game::Fo4,
        source_plugin_path: None,
        target_plugin: RunTarget::New { plugin_name: "TerrainTest.esp".into() },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config,
    })
    .unwrap()
}

fn logs(sink: &RecordingSink) -> Vec<(String, String)> {
    sink.events()
        .iter()
        .filter(|e| e["type"] == "log")
        .map(|e| (e["level"].as_str().unwrap().to_string(), e["message"].as_str().unwrap().to_string()))
        .collect()
}

fn phase_starts(sink: &RecordingSink) -> Vec<(i64, String)> {
    sink.events()
        .iter()
        .filter(|e| e["type"] == "phase_start")
        .map(|e| (e["data"]["phase"].as_i64().unwrap(), e["data"]["phase_name"].as_str().unwrap().to_string()))
        .collect()
}

fn phase_completes(sink: &RecordingSink) -> Vec<Value> {
    sink.events().into_iter().filter(|e| e["type"] == "phase_complete").map(|e| e["data"].clone()).collect()
}

fn env_none<'a>(sink: &'a RecordingSink, ctx: &'a UnifiedCtx) -> PhaseEnv<'a> {
    PhaseEnv { phase: None, runner: sink, ctx, asset_track_failed: None }
}

// "no rust run" cases: the goldens still open and close the phase around the warning.
#[test]
fn projected_phases_without_a_run_warn_and_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    let sink = RecordingSink::default();
    let env = env_none(&sink, &ctx);
    env.emit_projected_navmeshes(4).unwrap();
    env.convert_interior_cells(5, true).unwrap();
    env.rebuild_projected_navi(6).unwrap();
    env.graft_terrain_navmesh(3, Path::new("cache.esm")).unwrap();

    assert_eq!(
        phase_starts(&sink),
        [
            (4, "Emit Projected NavMeshes".to_string()),
            (5, "Convert Interior Cells".to_string()),
            (6, "Rebuild Projected NAVI".to_string()),
            (3, "Graft Terrain + Navmesh (reuse)".to_string()),
        ]
    );
    let warnings: Vec<String> = logs(&sink).into_iter().filter(|(l, _)| l == "WARN").map(|(_, m)| m).collect();
    assert_eq!(
        warnings,
        [
            "emit_projected_navmeshes: no rust run; skipping",
            "convert_interior_cells: no rust run; skipping",
            "rebuild_projected_navi: no rust run; skipping",
            "graft_terrain: no rust run; skipping",
        ]
    );
    assert!(phase_completes(&sink).iter().all(|p| p["status"] == "completed" && p["elapsed_seconds"].is_number()));
    let timing = ctx.timing.lock().unwrap();
    assert_eq!(timing.events.iter().filter(|e| e["phase_name"].is_string() && e["name"] == e["phase_name"]).count(), 4);
}

#[test]
fn asset_track_failure_aborts_before_the_phase() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    let sink = RecordingSink::default();
    let flag = AtomicBool::new(true);
    let env = PhaseEnv { phase: None, runner: &sink, ctx: &ctx, asset_track_failed: Some(&flag) };
    let err = env.emit_projected_navmeshes(4).unwrap_err();
    assert_eq!(err.message(), "asset track failed \u{2014} aborting record track before Emit Projected NavMeshes");
    assert!(sink.events().is_empty());
}

#[test]
fn cancellation_stops_the_phase_before_it_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    let sink = RecordingSink::default();
    sink.cancel();
    let err = env_none(&sink, &ctx).rebuild_projected_navi(6).unwrap_err();
    assert!(matches!(err, UnifiedError::Cancelled(m) if m == "conversion cancelled before Rebuild Projected NAVI"));
    assert!(sink.events().is_empty());
}

fn conversion_context(source: &str, root: &Path) -> ConversionContext {
    ConversionContext {
        source_game: source.into(),
        target_game: "fo4".into(),
        mod_path: root.to_path_buf(),
        output_plugin_name: "SeventySix.esm".into(),
        ..Default::default()
    }
}

#[test]
fn convert_terrain_skips_sources_the_translate_phase_covers() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    let sink = RecordingSink::default();
    let env = env_none(&sink, &ctx);
    let mut assets = Vec::new();
    for (source, level, message) in [
        ("fnv", "INFO", "convert_terrain: fnv LAND is emitted by Rust translate_records"),
        ("oblivion", "INFO", "convert_terrain: oblivion LAND is emitted by Rust translate_records"),
    ] {
        let conv = conversion_context(source, tmp.path());
        env.convert_terrain(3, &conv, false, &mut assets).unwrap();
        assert_eq!(logs(&sink).last().unwrap(), &(level.to_string(), message.to_string()));
    }
    assert_eq!(phase_starts(&sink).len(), 2);
}

#[test]
fn convert_terrain_missing_btd_path_raises_and_logs() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    let sink = RecordingSink::default();
    let mut conv = conversion_context("fo76", tmp.path());
    let missing = tmp.path().join("missing.btd");
    conv.terrain_options = Some(TerrainOptions { btd_path: missing.display().to_string(), ..terrain_options() });
    let err = env_none(&sink, &ctx).convert_terrain(3, &conv, false, &mut Vec::new()).unwrap_err();
    let expected = format!("FO76 BTD path does not exist: {}", missing.display());
    assert_eq!(err.message(), expected);
    let logged = logs(&sink);
    assert_eq!(logged[0], ("ERROR".to_string(), expected.clone()));
    assert_eq!(logged[1], ("ERROR".to_string(), format!("Convert Terrain failed: {expected}")));
    let complete = phase_completes(&sink);
    assert_eq!(complete[0]["status"], "error");
    assert_eq!(complete[0]["error"], expected);
}

fn terrain_options() -> TerrainOptions {
    TerrainOptions {
        btd_path: String::new(),
        fo76_data_dir: String::new(),
        source_extracted_dir: String::new(),
        worldspace_editor_id: String::new(),
        source_worldspace_editor_id: String::new(),
        resample_mode: "lanczos".into(),
        emit_btd4: false,
        emit_textures: true,
        export_heightmap: false,
        debug_flat_land: false,
        source_worldspace_authoring_dir: String::new(),
        water_manifest_path: String::new(),
        lod_mode: bacup_driver::LodMode::None,
    }
}

#[test]
fn harvest_does_not_hide_a_transfer_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let run = new_run(tmp.path());
    let owned = run.owned();
    let poisoned = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let _guard = owned.run.lock().unwrap();
                panic!("poison the run lock");
            })
            .join()
    });
    assert!(poisoned.is_err());
    let err = harvest_terrain_products(Some(owned), None, tmp.path(), &sink).unwrap_err();
    assert!(err.message().contains("transfer LAND texture jobs"), "{}", err.message());
}

#[test]
fn sidecars_are_the_sorted_btd4_files_of_the_terrain_dir() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(btd4_sidecars(&tmp.path().join("Terrain")).is_empty());
    let terrain = tmp.path().join("Terrain");
    std::fs::create_dir_all(&terrain).unwrap();
    for name in ["b.btd4", "A.BTD4", "a.btd4.tmp", "notes.txt", "c.btd"] {
        std::fs::write(terrain.join(name), b"x").unwrap();
    }
    assert_eq!(btd4_sidecars(&terrain), ["A.BTD4", "b.btd4"]);
}

fn tail<'a>(convert_terrain: bool) -> StarfieldTail<'a> {
    StarfieldTail { convert_terrain, worldspace_editor_id: "", source_extracted_dir: "X:/fo4x" }
}

fn run_tail(tail: &StarfieldTail<'_>) -> (Result<i32, UnifiedError>, RecordingSink, usize) {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ctx(tmp.path());
    let sink = RecordingSink::default();
    let run = new_run(tmp.path());
    let failures = PhaseFailures::new();
    let phase = RecordPhase { run: &run, runner: &sink, failures: &failures };
    let env = PhaseEnv { phase: Some(&phase), runner: &sink, ctx: &ctx, asset_track_failed: None };
    let released = AtomicUsize::new(0);
    let result = env.fo4_starfield_record_tail(tail, 0, &|| {
        released.fetch_add(1, Ordering::SeqCst);
    });
    let released = released.load(Ordering::SeqCst);
    (result, sink, released)
}

#[test]
fn record_tail_order_is_btd_then_cells_then_navmesh_then_wwise_then_rewire() {
    let (result, sink, released) = run_tail(&tail(true));
    assert_eq!(result.unwrap(), 6);
    assert_eq!(released, 1);
    assert_eq!(
        phase_starts(&sink),
        [
            (3, "Write Starfield BTD Terrain".to_string()),
            (4, "Emit Starfield Cells + Placed Refs".to_string()),
            (5, "Convert Navmeshes".to_string()),
            (6, "Wwise Audio (bank build)".to_string()),
            (7, "Audio Rewire".to_string()),
            (8, "Convert Voices".to_string()),
        ]
    );
}

#[test]
fn record_tail_still_releases_the_terrain_gate_without_terrain() {
    let (result, sink, released) = run_tail(&tail(false));
    assert_eq!(result.unwrap(), 5);
    assert_eq!(released, 1);
    assert_eq!(
        phase_starts(&sink).into_iter().map(|(_, name)| name).collect::<Vec<_>>(),
        ["Emit Starfield Cells + Placed Refs", "Convert Navmeshes", "Wwise Audio (bank build)", "Audio Rewire", "Convert Voices"]
    );
    assert_eq!(phase_starts(&sink)[0].0, 3);
}

#[test]
fn record_tail_matches_the_golden_phase_sequence() {
    let Some(root) = parity_dir() else {
        eprintln!("MK_PARITY_DIR not set; skipping");
        return;
    };
    // Audio is always built natively, so there is no placeholder-audio case.
    for case in ["fo4_starfield_real_audio"] {
        let path = root.join("b7/cases/record_sequence").join(format!("{case}.json"));
        let golden: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let expected: Vec<(i64, String)> = golden["phases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["phase_no"].as_i64().unwrap(), p["label"].as_str().unwrap().to_string()))
            .filter(|(no, _)| (3..=6).contains(no))
            .collect();
        let (result, sink, _) = run_tail(&tail(true));
        assert_eq!(result.unwrap(), 5, "{case}");
        // The goldens predate `starfield_navmesh` (phase 5): compare the rest, renumbered.
        let actual: Vec<(i64, String)> = phase_starts(&sink)
            .into_iter()
            .filter(|(_, label)| label != "Convert Navmeshes")
            .map(|(no, label)| (if no > 5 { no - 1 } else { no }, label))
            .collect();
        assert_eq!(actual, expected, "{case}");
    }
}
