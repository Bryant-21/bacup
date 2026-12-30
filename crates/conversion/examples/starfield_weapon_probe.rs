//! The Starfield → FO4 weapon animation phase on a real merged source, without a regen: the record translation maps, the worldspace gate and
//! the whole-plugin translate (TranslateV2), then ConvertStarfieldWeaponAnimations as the unified record track runs it. Prints the phase's
//! timing rows and receipt counts and saves the target plugin, so two builds can be compared file by file.
//!
//! cargo run -p conversion_native --release --example starfield_weapon_probe -- <merged Starfield.esm>
//!     <extracted starfield> <extracted fo4> <Fallout4.esm> <work dir>
//! `PROBE_WORKERS`: the run's worker pool (a regen passes --workers); unset runs on one thread.
//! `PROBE_SPILL=1`: a spill-mode archive sink as the regen attaches, so the phase's archive step runs.
use std::collections::BTreeMap;
use std::path::PathBuf;

use conversion_native::api::run::{CreateRunParams, RunTarget, SaveTargetParams, create_run_from_paths, drain_events, drain_timings, run_phase, save_target};
use conversion_native::game::Game;
use conversion_native::phase::{DispatchParams, PhaseEvent, PhaseId};
use conversion_native::run::RunConfig;
use serde_json::{Value, json};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [source, starfield, fo4, fo4_esm, work] = args.as_slice() else {
        return Err("usage: starfield_weapon_probe <merged esm> <extracted starfield> <extracted fo4> <Fallout4.esm> <work dir>".into());
    };
    let work = PathBuf::from(work);
    std::fs::create_dir_all(&work)?;
    let started = std::time::Instant::now();
    let plugin_name = "B21_WeaponProbe.esm".to_string();
    let strings = PathBuf::from(source).with_file_name("Strings");
    let run = create_run_from_paths(CreateRunParams {
        source: Game::Starfield,
        target: Game::Fo4,
        source_plugin_path: Some(PathBuf::from(source)),
        target_plugin: RunTarget::New { plugin_name: plugin_name.clone() },
        master_plugin_paths: vec![PathBuf::from(fo4_esm)],
        source_strings_dir: strings.is_dir().then_some(strings),
        config: RunConfig {
            output_plugin_name: plugin_name.clone(),
            is_whole_plugin: true,
            conversion_workers: std::env::var("PROBE_WORKERS").ok().and_then(|workers| workers.parse().ok()),
            ..RunConfig::default()
        },
    })?;
    if std::env::var_os("PROBE_SPILL").is_some() {
        let sink = conversion_native::api::sinks::create_sink(conversion_native::api::sinks::SinkConfig {
            mod_root: work.clone(),
            emit_loose: true,
            enable_ba2: true,
            spill_dir: Some(work.join("spill")),
            stream_archives: None,
            lz4_frames: false,
            asset_cache: Default::default(),
        })?;
        conversion_native::api::sinks::attach_sink_to_run(&run, sink)?;
    }
    let dispatch = |params| DispatchParams {
        mod_path: work.clone(),
        source_extracted_dir: PathBuf::from(starfield),
        target_extracted_dir: Some(PathBuf::from(fo4)),
        target_data_dir: None,
        params,
    };
    run_phase(&run, PhaseId::RecordTranslationMaps, dispatch(json!({"validate_only": false})))?;
    let terrain = PathBuf::from(starfield).join("terrain");
    run_phase(&run, PhaseId::StarfieldWorldspaceGate, dispatch(json!({"terrain_dir": terrain.to_string_lossy()})))?;
    let translated = run_phase(&run, PhaseId::TranslateV2, dispatch(json!({})))?;
    println!("translate {:.0}s: records_changed={}", started.elapsed().as_secs_f64(), translated.records_changed);
    drain_timings(&run);
    while !drain_events(&run, 4096)?.is_empty() {}
    let phase_started = std::time::Instant::now();
    let phase = run_phase(&run, PhaseId::ConvertStarfieldWeaponAnimations, dispatch(json!({"mod_prefix": "B21_SF"})));
    println!(
        "weapon animations {:.0}s (phase {:.1}s): {:?}",
        started.elapsed().as_secs_f64(),
        phase_started.elapsed().as_secs_f64(),
        phase.as_ref().map(|r| (r.records_added, r.records_changed, r.assets_written, r.items_failed, r.warnings))
    );
    for row in drain_timings(&run) {
        println!("timing {:9.3}s {} {}", row.elapsed_seconds, row.name, Value::Object(row.fields.into_iter().collect()));
    }
    for event in drain_events(&run, 4096)? {
        if let PhaseEvent::Log { level, message, .. } = event {
            println!("[{level:?}] {}", message.chars().take(400).collect::<String>());
        }
    }
    let manifest: Value = serde_json::from_slice(&std::fs::read(work.join("debug/starfield_weapon_animations.json"))?)?;
    let mut by_status = BTreeMap::<String, usize>::new();
    for receipt in manifest["weapons"].as_array().into_iter().flatten() {
        *by_status.entry(receipt["status"].as_str().unwrap_or("?").to_string()).or_default() += 1;
    }
    println!("receipts by status: {by_status:?}");
    save_target(&run, SaveTargetParams { output_path: Some(work.join(&plugin_name)), emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false })?;
    println!("saved {} in {:.0}s", work.join(&plugin_name).display(), started.elapsed().as_secs_f64());
    Ok(())
}
