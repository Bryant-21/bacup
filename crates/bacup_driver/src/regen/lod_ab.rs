//! Ignored real-data `Generate LOD` run for A/B gates against another build, writing into a scratch mod root.
//!
//! Configured by `MK_LOD_*` environment variables: `MK_LOD_MOD_ROOT` is scratch (output goes to `<root>/data`), and
//! `MK_LOD_ESM` and `MK_LOD_BTD4` are read only. `MK_LOD_WORLDS` and `MK_LOD_ASSET_DIRS` are `;`-separated.

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;

    use serde_json::json;

    use crate::api::{FinalReport, LodMode, LogLevel, PhaseProgress};
    use crate::regen::RegenOptions;
    use crate::regen::backend::NativeRegenBackend;
    use crate::regen::lod::{
        DEFAULT_PAIR_ID, GenerateLodArgs, lod_stage_jobs, prepare_lod_generation_settings, run_generate_lod, store_lod_receipts,
    };
    use crate::system::run_diagnostics::RunnerSink;

    struct LogRunner(std::sync::Mutex<std::fs::File>);

    impl RunnerSink for LogRunner {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn emit_log(&self, level: LogLevel, message: &str) {
            let _ = writeln!(self.0.lock().unwrap(), "{level:?} {message}");
        }
        fn emit_status(&self, _: &str) {}
        fn emit_phase_start(&self, _: &PhaseProgress) {}
        fn emit_item_progress(&self, _: &PhaseProgress) {}
        fn emit_phase_complete(&self, _: &PhaseProgress) {}
        fn emit_complete(&self, _: &str, _: &FinalReport) {}
    }

    fn env(name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn paths(name: &str) -> Vec<PathBuf> {
        env(name).map(|v| v.split(';').filter(|p| !p.is_empty()).map(PathBuf::from).collect()).unwrap_or_default()
    }

    #[test]
    #[ignore = "real data; MK_LOD_* env"]
    fn lod_stage_real_data() {
        let mod_root = PathBuf::from(env("MK_LOD_MOD_ROOT").expect("MK_LOD_MOD_ROOT"));
        let esm = PathBuf::from(env("MK_LOD_ESM").expect("MK_LOD_ESM"));
        let worlds: Vec<String> = env("MK_LOD_WORLDS").unwrap_or_else(|| "APPALACHIA".into()).split(';').map(str::to_owned).collect();
        let workers: usize = env("MK_LOD_WORKERS").and_then(|w| w.parse().ok()).unwrap_or(1);
        let mode = env("MK_LOD_MODE").unwrap_or_else(|| "hybrid-atlas".into());
        let lod_mode = LodMode::ALL.into_iter().find(|m| m.as_str() == mode).expect("MK_LOD_MODE");
        let code_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let defaults: serde_json::Value = serde_json::from_str(&lodgen_native::settings::default_settings_json()).unwrap();
        let profile = env("MK_LOD_PROFILE").unwrap_or_else(|| "auto".into());
        let settings = crate::util::lod_settings::load_profile_settings(&[code_root], Some(&profile), &mode, DEFAULT_PAIR_ID, &defaults)
            .expect("profile settings");
        let options = RegenOptions {
            lod_mode,
            native_assets: env("MK_LOD_NATIVE_ASSETS").as_deref() != Some("0"),
            ..RegenOptions::default()
        };
        let mut prepared = prepare_lod_generation_settings(&options, Some(&settings), Some(&worlds), workers, DEFAULT_PAIR_ID)
            .expect("prepare")
            .expect("generated mode");
        if let Some(btd4) = env("MK_LOD_BTD4") {
            prepared.settings["terrain"]["btd4_path"] = json!(btd4);
        }
        std::fs::create_dir_all(mod_root.join("data")).unwrap();
        let log = std::fs::File::create(mod_root.join("lod_stage.log")).unwrap();
        let runner = LogRunner(std::sync::Mutex::new(log));
        let source = env("MK_LOD_SOURCE").map(PathBuf::from);
        let fo76_data = env("MK_LOD_FO76_DATA").map(PathBuf::from);
        let started = std::time::Instant::now();
        let jobs = lod_stage_jobs(&mod_root, &lodgen_native::BuiltPlugin { esm: &esm, overlay: None, master_dirs: &[] }, source.as_deref(), None);
        run_generate_lod(
            &GenerateLodArgs {
                mod_root: &mod_root,
                worldspaces: &worlds,
                working_esm: &esm,
                asset_dirs: &paths("MK_LOD_ASSET_DIRS"),
                settings: &prepared.settings,
                source_data_dir: source.as_deref(),
                fo76_profile: true,
                object_lod_overlay: None,
                fo76_data_dir: fo76_data.as_deref(),
                jobs: &jobs,
                held: None,
            },
            &runner,
            &NativeRegenBackend::default(),
        )
        .expect("generate LOD");
        store_lod_receipts(&mod_root, &jobs).expect("receipts");
        runner.emit_log(LogLevel::Info, &format!("lod_stage_real_data: {:.1}s", started.elapsed().as_secs_f64()));
    }

    struct HashWriter(blake3::Hasher);

    impl std::fmt::Write for HashWriter {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0.update(s.as_bytes());
            Ok(())
        }
    }

    fn debug_hash(value: &impl std::fmt::Debug) -> String {
        let mut writer = HashWriter(blake3::Hasher::new());
        std::fmt::Write::write_fmt(&mut writer, format_args!("{value:?}")).unwrap();
        writer.0.finalize().to_hex()[..16].to_owned()
    }

    /// Finalize Plugin Records replayed on a Build ESP output (`MK_LOD_BUILT_ESM`, MODT meshes under `MK_LOD_MOD_ROOT`)
    /// keeps the LOD records and writes `MK_LOD_OUT_ESM`. The LOD worlds enumerated from the records in memory must equal
    /// those enumerated from the written ESM. Per-part hashes go to `MK_LOD_REPORT`.
    #[test]
    #[ignore = "real data; MK_LOD_* env"]
    fn held_plugin_lod_input_matches_the_written_esm() {
        use conversion_native::api::run::{
            CreateRunParams, RunTarget, SaveTargetParams, create_run_from_paths, lod_records, run_phase,
            save_target,
        };
        use conversion_native::phase::{DispatchParams, PhaseId};
        use conversion_native::run::{OwnedPluginHandle, RunConfig};
        use conversion_native::game::Game;
        let built = PathBuf::from(env("MK_LOD_BUILT_ESM").expect("MK_LOD_BUILT_ESM"));
        let mod_root = PathBuf::from(env("MK_LOD_MOD_ROOT").expect("MK_LOD_MOD_ROOT"));
        let out = PathBuf::from(env("MK_LOD_OUT_ESM").expect("MK_LOD_OUT_ESM"));
        let source = env("MK_LOD_SOURCE_ESM").expect("MK_LOD_SOURCE_ESM");
        let workers: usize = env("MK_LOD_WORKERS").and_then(|w| w.parse().ok()).unwrap_or(8);
        let mut report = std::fs::File::create(env("MK_LOD_REPORT").expect("MK_LOD_REPORT")).unwrap();
        let mut line = |text: String| {
            println!("{text}");
            writeln!(report, "{text}").unwrap();
        };

        let started = std::time::Instant::now();
        let manifest = out.with_extension("manifest.json");
        let handle = OwnedPluginHandle::load(&built, "fo4", None).unwrap();
        let run = create_run_from_paths(CreateRunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_plugin_path: None,
            target_plugin: RunTarget::Held { handle, path: out.clone() },
            master_plugin_paths: Vec::new(),
            source_strings_dir: None,
            config: RunConfig { conversion_workers: Some(workers), ..RunConfig::default() },
        })
        .unwrap();
        let dispatch = |params| DispatchParams {
            mod_path: mod_root.clone(),
            source_extracted_dir: PathBuf::new(),
            target_extracted_dir: None,
            target_data_dir: None,
            params,
        };
        let entries = run_phase(&run, PhaseId::EmitModtManifest, dispatch(json!({"manifest_path": manifest.to_string_lossy()}))).unwrap();
        run_phase(
            &run,
            PhaseId::FinalizePluginRecords,
            dispatch(json!({
                "manifest_path": manifest.to_string_lossy(),
                "manifest_entries": entries.records_changed,
                "is_upgrade": false,
                "regenerate_modt": true,
                "repair_term_markers": true,
                "rebuild_cell_offsets": true,
                "convert_legacy_landscape_specular": false,
                "fail_on_duplicate_form_ids": false,
                "source_plugin_path": source,
            })),
        )
        .unwrap();
        let lod_started = std::time::Instant::now();
        let records = std::sync::Arc::new(lod_records(&run, &lodgen_native::input::LOD_RECORD_GROUPS).unwrap());
        line(format!("lod_records groups={} elapsed_s={:.1}", records.root_items.len(), lod_started.elapsed().as_secs_f64()));
        save_target(
            &run,
            SaveTargetParams { output_path: None, emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false },
        )
        .unwrap();
        drop(run);
        line(format!("finalize replay workers={workers} elapsed_s={:.1}", started.elapsed().as_secs_f64()));

        assert_lod_inputs_match(records, &out, None, workers, &mut line);
    }

    struct Quiet;

    impl lodgen_native::progress::Progress for Quiet {
        fn report(&mut self, _: &str, _: f32) {}
    }

    fn assert_lod_inputs_match(
        records: std::sync::Arc<esp_authoring_core::plugin_runtime::ParsedPlugin>,
        out: &std::path::Path,
        overlay: Option<&std::path::Path>,
        workers: usize,
        line: &mut dyn FnMut(String),
    ) {
        use lodgen_native::{BuiltPlugin, HeldPlugin, LodWorldSource};
        let code_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let defaults: serde_json::Value = serde_json::from_str(&lodgen_native::settings::default_settings_json()).unwrap();
        let profile_settings =
            crate::util::lod_settings::load_profile_settings(&[code_root], Some("auto"), "hybrid-atlas", DEFAULT_PAIR_ID, &defaults)
                .expect("profile settings");
        let options = RegenOptions { lod_mode: LodMode::HybridAtlas, native_assets: true, ..RegenOptions::default() };

        let held = HeldPlugin::new(records, out, overlay).unwrap();
        let written = BuiltPlugin { esm: out, overlay, master_dirs: &[] };
        let worlds = held.worldspaces().unwrap();
        assert_eq!(worlds, written.worldspaces().unwrap(), "LOD worldspaces");
        line(format!("worldspaces {}", worlds.join(",")));
        let mut differ = Vec::new();
        for world in &worlds {
            let prepared = prepare_lod_generation_settings(&options, Some(&profile_settings), Some(std::slice::from_ref(world)), workers, DEFAULT_PAIR_ID)
                .unwrap()
                .unwrap();
            let settings = crate::regen::lod::lod_settings_from_value(&prepared.settings).unwrap();
            let timed = |source: &dyn LodWorldSource| {
                let started = std::time::Instant::now();
                let input = source.world(world, &settings, &mut Quiet).unwrap();
                (input, started.elapsed().as_secs_f64())
            };
            let (from_memory, memory_s) = timed(&held);
            let (from_file, file_s) = timed(&written);
            let parts = |w: &lodgen_native::input::WorldspaceInput| {
                let header = (&w.editor_id, w.sw_cell, w.ne_cell, w.water_height, w.no_lod_water, &w.default_diffuse, &w.default_normal);
                [debug_hash(&header), debug_hash(&w.cells()), debug_hash(&w.refs)]
            };
            let (a, b) = (parts(&from_memory), parts(&from_file));
            line(format!(
                "{world}: cells={} refs={} memory[{}] {memory_s:.1}s file[{}] {file_s:.1}s {}",
                from_memory.cells().len(),
                from_memory.refs.len(),
                a.join(" "),
                b.join(" "),
                if a == b { "SAME" } else { "DIFF" }
            ));
            if a != b {
                differ.push(world.clone());
            }
        }
        assert!(differ.is_empty(), "worlds whose LOD input differs: {differ:?}");
    }

    /// A plugin that is already final (`MK_LOD_FINAL_ESM`): loaded into the conversion store as a run holds it (compressed
    /// records lazy), pruned with `lod_records`, and compared with the file. With `MK_LOD_OVERLAY` (a path to write) both
    /// sides also load a synthetic object-LOD overlay that gives every placed ref of an ACTI/MSTT/SCOL/TREE/FLOR base a
    /// LOD model, so the ref path (base resolution, SCOL parts, material swaps, transforms) runs on real records.
    #[test]
    #[ignore = "real data; MK_LOD_* env"]
    fn lod_records_of_a_final_plugin_enumerate_as_its_file() {
        let esm = PathBuf::from(env("MK_LOD_FINAL_ESM").expect("MK_LOD_FINAL_ESM"));
        let mut report = std::fs::File::create(env("MK_LOD_REPORT").expect("MK_LOD_REPORT")).unwrap();
        let mut line = |text: String| {
            println!("{text}");
            writeln!(report, "{text}").unwrap();
        };
        let started = std::time::Instant::now();
        let handle = conversion_native::run::OwnedPluginHandle::load(&esm, "fo4", None).unwrap();
        let records = conversion_native::phase::final_plugin::lod_records(handle.id(), &lodgen_native::input::LOD_RECORD_GROUPS).unwrap();
        line(format!("lod_records groups={} elapsed_s={:.1}", records.root_items.len(), started.elapsed().as_secs_f64()));
        let overlay = env("MK_LOD_OVERLAY").map(PathBuf::from);
        if let Some(path) = &overlay {
            let index = conversion_native::phase::final_plugin::FinalPluginIndex::from_handle(handle.id()).unwrap();
            let entries: Vec<serde_json::Value> = index
                .refs
                .iter()
                .filter(|r| r.worldspace.is_some())
                .filter_map(|r| {
                    let base = index.base(r.base)?;
                    let signature = std::str::from_utf8(&base.signature).ok()?;
                    ["ACTI", "MSTT", "SCOL", "TREE", "FLOR"].contains(&signature).then(|| {
                        json!({
                            "reference_form_id": r.form_id,
                            "placed_base_form_id": r.base,
                            "component_index": null,
                            "component_base_form_id": null,
                            "base_signature": signature,
                            "lod_models": ["Meshes\\LOD\\LodGate.nif", null, null, null],
                            "force_visible": true,
                        })
                    })
                })
                .collect();
            let meta = std::fs::metadata(&esm).unwrap();
            let mtime_ns = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
            let document = json!({
                "schema_version": 1,
                "plugin_name": esm.file_name().unwrap().to_string_lossy(),
                "plugin_size": meta.len(),
                "plugin_mtime_ns": mtime_ns,
                "entries": entries,
            });
            std::fs::write(path, serde_json::to_vec(&document).unwrap()).unwrap();
            line(format!("synthetic overlay entries={}", entries.len()));
        }
        drop(handle);
        assert_lod_inputs_match(std::sync::Arc::new(records), &esm, overlay.as_deref(), 8, &mut line);
    }
}
