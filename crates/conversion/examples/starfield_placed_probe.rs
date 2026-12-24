//! Starfield → FO4 placed refs and decal materials on a real merged source, without a regen: the record translation maps, the worldspace gate,
//! the whole-plugin translate (TranslateV2, with the pack-in flattening and the decal limits) and StarfieldDecals, as the unified record track
//! runs them. Prints the phases' logs and times and saves the target plugin; the decal materials land under `<work dir>/data`.
//!
//! cargo run -p conversion_native --release --example starfield_placed_probe -- <merged Starfield.esm> <Starfield Data> <Fallout4.esm> <work dir> <workers>
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use conversion_native::api::run::{CreateRunParams, RunTarget, SaveTargetParams, create_run_from_paths, drain_events, run_phase, save_target};
use conversion_native::game::Game;
use conversion_native::phase::{DispatchParams, PhaseEvent, PhaseId};
use conversion_native::run::RunConfig;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [source, game_data, fo4_esm, work, workers] = args.as_slice() else {
        return Err("usage: starfield_placed_probe <merged esm> <Starfield Data> <Fallout4.esm> <work dir> <workers>".into());
    };
    let work = PathBuf::from(work);
    let extracted = work.join("source");
    std::fs::create_dir_all(&extracted)?;
    let mut archives: Vec<PathBuf> = std::fs::read_dir(game_data)?.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|ext| ext == "ba2")).collect();
    archives.sort();
    let _mount = source_vfs::mount(&extracted, Arc::new(bsarchive_native::source_vfs::ArchiveSource::open(&archives)?));

    let plugin_name = "Starfield.esm".to_string();
    let strings = PathBuf::from(source).with_file_name("Strings");
    let run = create_run_from_paths(CreateRunParams {
        source: Game::Starfield,
        target: Game::Fo4,
        source_plugin_path: Some(PathBuf::from(source)),
        target_plugin: RunTarget::New { plugin_name: plugin_name.clone() },
        master_plugin_paths: vec![PathBuf::from(fo4_esm)],
        source_strings_dir: strings.is_dir().then_some(strings),
        config: RunConfig { output_plugin_name: plugin_name.clone(), is_whole_plugin: true, conversion_workers: Some(workers.parse()?), ..RunConfig::default() },
    })?;
    let terrain = extracted.join("terrain").to_string_lossy().into_owned();
    for (phase, params) in [
        (PhaseId::RecordTranslationMaps, json!({"validate_only": false})),
        (PhaseId::StarfieldWorldspaceGate, json!({"terrain_dir": terrain})),
        (PhaseId::TranslateV2, json!({})),
        (PhaseId::StarfieldDecals, json!({})),
    ] {
        let started = Instant::now();
        let report = run_phase(&run, phase, DispatchParams { mod_path: work.clone(), source_extracted_dir: extracted.clone(), target_extracted_dir: None, target_data_dir: None, params })?;
        println!("{} {:.1}s changed={} dropped={} written={} failed={}", phase.name(), started.elapsed().as_secs_f64(), report.records_changed, report.records_dropped, report.assets_written, report.items_failed);
        loop {
            let events = drain_events(&run, 4096)?;
            if events.is_empty() {
                break;
            }
            for event in events {
                if let PhaseEvent::Log { level, message, .. } = event {
                    println!("  [{level:?}] {}", message.chars().take(600).collect::<String>());
                }
            }
        }
    }
    let out = work.join(&plugin_name);
    save_target(&run, SaveTargetParams { output_path: Some(out.clone()), emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false })?;
    println!("saved {}", out.display());
    Ok(())
}
