//! Replays Finalize Plugin Records (MODT manifest, then the finalize phases, one save) on a built plugin, as `bacup_driver`'s
//! `plugin_finalize` runs it for an FO76 → FO4 build. Use it to compare worker counts on one Build ESP output.
//!
//! usage: final_plugin_replay BUILT_ESM MOD_ROOT OUT_ESM SOURCE_ESM WORKERS
//! `OUT_ESM`'s directory gets the string tables; the MODT manifest goes to `OUT_ESM.manifest.json`.
use std::path::PathBuf;

use conversion_native::api::run::{
    CreateRunParams, RunTarget, create_run_from_paths, index_target, run_phase, save_target_rebuilding_offsets,
};
use conversion_native::phase::{DispatchParams, PhaseId};
use conversion_native::run::{OwnedPluginHandle, RunConfig};
use conversion_native::game::Game;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [built, mod_root, out, source, workers] = args.as_slice() else {
        return Err("usage: final_plugin_replay BUILT_ESM MOD_ROOT OUT_ESM SOURCE_ESM WORKERS".into());
    };
    let (mod_root, out) = (PathBuf::from(mod_root), PathBuf::from(out));
    let manifest = out.with_extension("manifest.json");
    let started = std::time::Instant::now();
    let handle = OwnedPluginHandle::load(&PathBuf::from(built), "fo4", None)?;
    let run = create_run_from_paths(CreateRunParams {
        source: Game::Fo76,
        target: Game::Fo4,
        source_plugin_path: None,
        target_plugin: RunTarget::Held { handle, path: out.clone() },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config: RunConfig { conversion_workers: Some(workers.parse()?), ..RunConfig::default() },
    })?;
    let dispatch = |params| DispatchParams {
        mod_path: mod_root.clone(),
        source_extracted_dir: PathBuf::new(),
        target_extracted_dir: None,
        target_data_dir: None,
        params,
    };
    let entries = run_phase(&run, PhaseId::EmitModtManifest, dispatch(json!({"manifest_path": manifest.to_string_lossy()})))?;
    let report = run_phase(
        &run,
        PhaseId::FinalizePluginRecords,
        dispatch(json!({
            "manifest_path": manifest.to_string_lossy(),
            "manifest_entries": entries.records_changed,
            "is_upgrade": false,
            "regenerate_modt": true,
            "repair_term_markers": true,
            "rebuild_cell_offsets": false,
            "convert_legacy_landscape_specular": false,
            "fail_on_duplicate_form_ids": false,
            "source_plugin_path": source,
        })),
    )?;
    let index = index_target(&run)?;
    let offsets = save_target_rebuilding_offsets(&run, &out)?;
    drop(run);
    println!(
        "manifest_entries={} records_changed={} warnings={} index cells={} bases={} refs={} elapsed_s={:.1}",
        entries.records_changed,
        report.records_changed.saturating_add(offsets.records_changed),
        report.warnings.saturating_add(offsets.warnings),
        index.cells.len(),
        index.bases.len(),
        index.refs.len(),
        started.elapsed().as_secs_f64()
    );
    Ok(())
}
