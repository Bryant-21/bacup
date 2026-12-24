//! The Skyrim SE → FO4 creature conversion on the real Skyrim.esm, without a regen: the record maps, the creature dependency plan,
//! `translate_v2`, then creature corpus discovery and execution (each Ready recipe rebuilds its record batch, which runs conv_rigs' closure
//! checks), in the order `bacup_driver`'s record track runs them. Everything is written under `<work dir>` (a scratch mod root); no plugin
//! is saved. Prints the preparation registry: Ready / blocked families and candidates and the blocker codes.
//!
//! `<sources>` is `;`-separated; several are merged first the way regen merges the Skyrim pair into one Skyrim.esm in `<work dir>`.
//!
//! cargo run -p conversion_native --release --example skyrim_creature_probe -- <sources> <extracted skyrimse>
//!     <extracted fo4> <FO4 Data> <work dir> [workers] [--no-execute] [--save]
use std::path::PathBuf;

use conversion_native::api::run::{CreateRunParams, RunTarget, SaveTargetParams, create_run_from_paths, run_phase, save_target};
use conversion_native::game::Game;
use conversion_native::phase::{DispatchParams, PhaseId};
use conversion_native::run::RunConfig;
use serde_json::json;

const FO4_MASTERS: [&str; 8] = [
    "Fallout4.esm",
    "DLCRobot.esm",
    "DLCworkshop01.esm",
    "DLCCoast.esm",
    "DLCworkshop02.esm",
    "DLCworkshop03.esm",
    "DLCNukaWorld.esm",
    "XDI.esm",
];
const DEBUG_DIR: &str = "debug/creature_corpus";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [source, extracted, fo4_extracted, fo4_data, work, rest @ ..] = args.as_slice() else {
        return Err("usage: <Skyrim.esm> <extracted skyrimse> <extracted fo4> <FO4 Data> <work dir> [workers] [--no-execute] [--save]".into());
    };
    let workers = rest.iter().find_map(|arg| arg.parse().ok()).unwrap_or(8usize);
    let execute = !rest.iter().any(|arg| arg == "--no-execute");
    let save = rest.iter().any(|arg| arg == "--save");
    let (extracted, fo4_data, work) = (PathBuf::from(extracted), PathBuf::from(fo4_data), PathBuf::from(work));
    std::fs::create_dir_all(&work)?;
    let started = std::time::Instant::now();
    let strings = extracted.join("strings");
    let sources: Vec<PathBuf> = source.split(';').map(PathBuf::from).collect();
    let source = if sources.len() > 1 {
        let merged = work.join("Skyrim.esm");
        if !merged.is_file() {
            conversion_native::merge_sources::run(&conversion_native::merge_sources::MergeOptions {
                primary_paths: sources,
                output_path: merged.clone(),
                report_path: None,
                game: "skyrimse".into(),
                source_strings_dir: strings.is_dir().then(|| strings.clone()),
                conversion_workers: Some(workers),
                dlc_id_slots: Vec::new(),
                source_id_map_path: None,
                pair_rules: None,
                dropped_source_records: Vec::new(),
                variant_swaps: Vec::new(),
            })?;
            println!("merged {:.0}s", started.elapsed().as_secs_f64());
        }
        merged
    } else {
        sources[0].clone()
    };
    let run = create_run_from_paths(CreateRunParams {
        source: Game::SkyrimSe,
        target: Game::Fo4,
        source_plugin_path: Some(source),
        target_plugin: RunTarget::New { plugin_name: "SkyrimProbe.esm".into() },
        master_plugin_paths: FO4_MASTERS.iter().map(|name| fo4_data.join(name)).collect(),
        source_strings_dir: strings.is_dir().then_some(strings),
        config: RunConfig {
            use_base_game_assets: true,
            preserve_source_ids: true,
            output_plugin_name: "SkyrimProbe.esm".into(),
            is_whole_plugin: true,
            mod_path: Some(work.clone()),
            source_extracted_dir: Some(extracted.clone()),
            target_extracted_dir: Some(PathBuf::from(fo4_extracted)),
            target_data_dir: Some(fo4_data.clone()),
            conversion_workers: Some(workers),
            target_master_names: FO4_MASTERS.map(String::from).to_vec(),
            ..RunConfig::default()
        },
    })?;
    let dispatch = |params| DispatchParams {
        mod_path: work.clone(),
        source_extracted_dir: extracted.clone(),
        target_extracted_dir: Some(PathBuf::from(fo4_extracted)),
        target_data_dir: Some(fo4_data.clone()),
        params,
    };
    let step = |name: &str, phase, params| -> Result<(), Box<dyn std::error::Error>> {
        let report = run_phase(&run, phase, dispatch(params)).map_err(|error| format!("{name}: {error}"))?;
        println!("{name} {:.0}s: changed {} deferred {} dropped {} warnings {}", started.elapsed().as_secs_f64(), report.records_changed, report.records_deferred, report.records_dropped, report.warnings);
        Ok(())
    };
    step("record_translation_maps", PhaseId::RecordTranslationMaps, json!({"validate_only": false}))?;
    step("plan_creature_dependencies", PhaseId::PlanCreatureDependencies, json!({"debug_dir": DEBUG_DIR}))?;
    step("translate_v2", PhaseId::TranslateV2, json!({}))?;
    let discovery = step("discover_creature_corpus", PhaseId::DiscoverCreatureCorpus, json!({"profile": "all_creatures_v1", "debug_dir": DEBUG_DIR}));
    summarize(&work.join(DEBUG_DIR))?;
    discovery?;
    if execute {
        step("execute_creature_corpus", PhaseId::ExecuteCreatureCorpus, json!({"profile": "all_creatures_v1", "debug_dir": DEBUG_DIR}))?;
    }
    if save {
        let output_path = work.join("SkyrimProbe.esm");
        save_target(&run, SaveTargetParams { output_path: Some(output_path.clone()), emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false })?;
        println!("saved {} {:.0}s", output_path.display(), started.elapsed().as_secs_f64());
    }
    Ok(())
}

/// Ready / blocked counts and blocker codes from the preparation registry discovery writes.
fn summarize(debug: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let Some(registry) = std::fs::read_dir(debug)?.flatten().map(|entry| entry.path()).find(|path| path.file_name().is_some_and(|name| name.to_string_lossy().contains("preparation") && name.to_string_lossy().ends_with(".json"))) else {
        println!("no preparation registry under {}", debug.display());
        return Ok(());
    };
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&registry)?)?;
    let families = value["terminals"].as_array().cloned().unwrap_or_default();
    let mut codes = std::collections::BTreeMap::<String, usize>::new();
    for family in &families {
        let members = family["member_source_keys"].as_array().map_or(0, Vec::len);
        let disposition = family["disposition"].as_str().unwrap_or("?");
        println!("  {disposition} family {} ({members} races)", family["family_id"].as_str().unwrap_or("?"));
        for blocker in family["blockers"].as_array().into_iter().flatten() {
            let code = blocker["code"].as_str().unwrap_or("?");
            let detail: String = blocker["detail"].as_str().unwrap_or("").chars().take(160).collect();
            *codes.entry(format!("{code}: {detail}")).or_default() += 1;
        }
    }
    println!("registry {}: {} families, {} ready ({} races), {} races blocked", registry.display(), families.len(), value["ready_family_count"], value["ready_candidate_count"], value["blocked_candidate_count"]);
    let mut rows: Vec<_> = codes.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1));
    for (code, count) in rows.iter().take(40) {
        println!("  blocker {count:4} {code}");
    }
    Ok(())
}
