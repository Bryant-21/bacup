//! The FNV/FO3 → FO4 weapon animation path on a real merged source, without a regen: the record translation maps, the whole-plugin translate
//! (TranslateV2), Story Manager subset, FixupsV2 and ConvertLegacyWeaponAnimations, as the unified record track runs them. Prints the phase's
//! receipt counts by status and saves the target plugin so the WEAP keywords and human RACE subgraph blocks can be read with
//! `modkit esp get-record --authoring`.
//!
//! cargo run -p conversion_native --release --example legacy_weapon_probe -- <merged FalloutNV.esm>
//!     <extracted fnv> <extracted fo3> <extracted fo4> <Fallout4.esm> <work dir> <pack origins.json>
//! pack origins: `jq -c '{origins:.pack_origins, raw:.pack_accounting.raw_source,
//!     survivors:.pack_accounting.final_survivors}' merge_report.json` (the PACK preflight the regen runs).
use std::collections::BTreeMap;
use std::path::PathBuf;

use conversion_native::api::run::{CreateRunParams, RunTarget, SaveTargetParams, create_run_from_paths, run_phase, save_target};
use conversion_native::game::Game;
use conversion_native::phase::{DispatchParams, PhaseId};
use conversion_native::run::RunConfig;
use serde_json::{Value, json};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [source, fnv, fo3, fo4, fo4_esm, work, packs] = args.as_slice() else {
        return Err("usage: legacy_weapon_probe <merged esm> <extracted fnv> <extracted fo3> <extracted fo4> <Fallout4.esm> <work dir> <pack origins.json>".into());
    };
    let packs: Value = serde_json::from_slice(&std::fs::read(packs)?)?;
    let work = PathBuf::from(work);
    std::fs::create_dir_all(&work)?;
    let started = std::time::Instant::now();
    let plugin_name = "B21_WeaponProbe.esm".to_string();
    let run = create_run_from_paths(CreateRunParams {
        source: Game::Fnv,
        target: Game::Fo4,
        source_plugin_path: Some(PathBuf::from(source)),
        target_plugin: RunTarget::New { plugin_name: plugin_name.clone() },
        master_plugin_paths: vec![PathBuf::from(fo4_esm)],
        source_strings_dir: None,
        config: RunConfig {
            output_plugin_name: plugin_name.clone(),
            is_whole_plugin: true,
            additional_source_asset_roots: vec![PathBuf::from(fo3)],
            legacy_pack_origins: serde_json::from_value(packs["origins"].clone())?,
            legacy_pack_raw_source_counts: Some(serde_json::from_value(packs["raw"].clone())?),
            legacy_pack_expected_counts: Some(serde_json::from_value(packs["survivors"].clone())?),
            legacy_pack_provenance_required: true,
            // PROBE_WORKERS: the run's worker pool (a regen passes --workers); unset runs on one thread.
            conversion_workers: std::env::var("PROBE_WORKERS").ok().and_then(|workers| workers.parse().ok()),
            ..RunConfig::default()
        },
    })?;
    // PROBE_SPILL=1: a spill-mode archive sink as the regen attaches, so the phase's archive step runs.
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
        source_extracted_dir: PathBuf::from(fnv),
        target_extracted_dir: Some(PathBuf::from(fo4)),
        target_data_dir: None,
        params,
    };
    run_phase(&run, PhaseId::RecordTranslationMaps, dispatch(json!({"validate_only": false})))?;
    let translated = run_phase(&run, PhaseId::TranslateV2, dispatch(json!({})))?;
    println!("translate {:.0}s: records_added={}", started.elapsed().as_secs_f64(), translated.records_added);
    // translate_records' tail before the weapon phase (bacup_driver unified/record/translate.rs); FixupsV2 synthesizes WEAP DNAM/FNAM
    run_phase(&run, PhaseId::EmitStoryManagerSubset, dispatch(json!({})))?;
    let fixups = run_phase(&run, PhaseId::FixupsV2, dispatch(json!({})))?;
    println!("fixups {:.0}s: changed={} added={}", started.elapsed().as_secs_f64(), fixups.records_changed, fixups.records_added);
    if std::env::var_os("PROBE_TRANSLATE_ONLY").is_some() {
        save_target(&run, SaveTargetParams { output_path: Some(work.join(&plugin_name)), emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false })?;
        return Ok(());
    }
    conversion_native::api::run::drain_timings(&run);
    let phase_started = std::time::Instant::now();
    let phase = run_phase(&run, PhaseId::ConvertLegacyWeaponAnimations, dispatch(json!({"mod_prefix": "B21_FNV"})));
    println!("weapon animations {:.0}s (phase {:.1}s): {:?}", started.elapsed().as_secs_f64(), phase_started.elapsed().as_secs_f64(), phase.as_ref().map(|r| (r.records_added, r.records_changed, r.assets_written, r.items_failed)));
    for row in conversion_native::api::run::drain_timings(&run) {
        println!("timing {:9.3}s {} {}", row.elapsed_seconds, row.name, Value::Object(row.fields.into_iter().collect()));
    }
    let manifest: Value = serde_json::from_slice(&std::fs::read(work.join("debug/fnv_weapon_animations.json"))?)?;
    let mut by_status = BTreeMap::<String, usize>::new();
    let mut failures = BTreeMap::<String, usize>::new();
    for receipt in manifest["weapons"].as_array().into_iter().flatten() {
        let status = receipt["status"].as_str().unwrap_or("?").to_string();
        if status == "failed" {
            *failures.entry(receipt["reason"].to_string().chars().take(140).collect()).or_default() += 1;
        }
        *by_status.entry(status).or_default() += 1;
    }
    println!("receipts by status: {by_status:?}");
    for (reason, count) in &failures {
        println!("  failed {count:4} {reason}");
    }
    println!("actor sets: {}, profile warnings: {}", manifest["actor_sets"].as_array().map_or(0, Vec::len), manifest["profile_warnings"]);
    save_target(&run, SaveTargetParams { output_path: Some(work.join(&plugin_name)), emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false })?;
    println!("saved {} in {:.0}s", work.join(&plugin_name).display(), started.elapsed().as_secs_f64());
    Ok(())
}
