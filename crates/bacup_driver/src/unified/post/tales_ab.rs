//! Real-data run of the Tales and catalog post stages (ignored test) for A/B gates against another build: every
//! `Body::Run` post body except the materials stages, in table order, on a scratch mod, through `run_body`.
//!
//! Env: `MK_TALES_MOD_ROOT` (scratch mod: the converted plugin, `Strings`, `F4SE`, `data`), `MK_TALES_SOURCE_PLUGIN`,
//! `MK_TALES_SOURCE_DATA` (extracted FO76), `MK_TALES_FO76_DATA` (FO76 `Data`), `MK_TALES_TARGET_DATA`,
//! `MK_TALES_TARGET_EXTRACTED`, `MK_TALES_WORKERS`, and `MK_TALES_SPILL=1` to declare into a spill-mode BA2 sink and
//! report which declared outputs the pack join would still read back (`tales_stale.tsv`).

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::Instant;

    use conversion_native::api::sinks::{SinkConfig, create_sink, drop_sink, sink_spill_archive, sink_stale_files};
    use conversion_native::game::Game;
    use regen_core::StageId;

    use crate::api::{FinalReport, LogLevel, PhaseProgress};
    use crate::model::models::{ConversionContext, PluginPortRequest};
    use crate::system::run_diagnostics::RunnerSink;
    use crate::unified::post::catalogs::remove_legacy_tales_catalogs;
    use crate::unified::post::inputs::PostInputs;
    use crate::unified::post::table::{Body, PostEnv, Step, post_steps, run_body};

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

    fn env(name: &str) -> PathBuf {
        PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name}")))
    }

    #[test]
    #[ignore = "real data; MK_TALES_* env"]
    fn tales_post_real_data() {
        let mod_root = env("MK_TALES_MOD_ROOT");
        let workers: usize = std::env::var("MK_TALES_WORKERS").ok().and_then(|w| w.parse().ok()).unwrap_or(1);
        let mut request = PluginPortRequest::new(Game::Fo76, Game::Fo4, vec![env("MK_TALES_SOURCE_PLUGIN")], mod_root.clone());
        request.options.convert_textures = true;
        request.target_data_dir = Some(env("MK_TALES_TARGET_DATA"));
        request.source_archive_dirs = vec![env("MK_TALES_FO76_DATA")];
        let ctx = ConversionContext {
            source_game: "fo76".into(),
            target_game: "fo4".into(),
            mod_path: mod_root.clone(),
            output_plugin_name: "SeventySix.esm".into(),
            target_extracted_dir: Some(env("MK_TALES_TARGET_EXTRACTED")),
            target_data_dir: Some(env("MK_TALES_TARGET_DATA")),
            source_data_dir: Some(env("MK_TALES_SOURCE_DATA")),
            source_archive_dirs: vec![env("MK_TALES_FO76_DATA")],
            conversion_workers: Some(workers),
            ..ConversionContext::default()
        };
        let spill = std::env::var("MK_TALES_SPILL").is_ok_and(|v| v == "1");
        let sink_id = spill.then(|| {
            create_sink(SinkConfig {
                mod_root: mod_root.clone(),
                emit_loose: true,
                enable_ba2: true,
                spill_dir: Some(mod_root.join(".spill")),
                stream_archives: None,
                lz4_frames: false,
                asset_cache: regen_core::CacheMode::Off,
            })
            .unwrap()
        });
        let log = std::fs::File::create(mod_root.join("tales_stage.log")).unwrap();
        let runner = LogRunner(std::sync::Mutex::new(log));
        let inputs = PostInputs::new(&request, &ctx);
        let post_env = PostEnv {
            request: &request,
            ctx: &ctx,
            runner: &runner,
            native_overwrite_paths: &[],
            target_asset_store: None,
            inputs: &inputs,
            archive: sink_id.and_then(|id| sink_spill_archive(id).unwrap()),
            converter_ids: &std::sync::Mutex::new(None),
        };
        let mut timing = std::fs::File::create(mod_root.join("tales_timing.tsv")).unwrap();
        for step in post_steps() {
            let started = Instant::now();
            let (label, outcome) = match &step {
                Step::RemoveLegacyTalesCatalogs => {
                    ("Remove Legacy Tales Catalogs", format!("removed {}", remove_legacy_tales_catalogs(&mod_root).len()))
                }
                Step::Phase(phase)
                    if matches!(phase.body, Body::Run(_))
                        && !matches!(phase.id, StageId::UpgradeFo4Materials | StageId::RepairFaceHeads) =>
                {
                    (phase.label, match run_body(phase, &post_env) {
                        Ok(()) => "ok".to_string(),
                        Err(error) => format!("error: {error}"),
                    })
                }
                _ => continue,
            };
            runner.emit_log(LogLevel::Info, &format!("[stage] {label}: {outcome}"));
            writeln!(timing, "{label}\t{:.3}\t{outcome}", started.elapsed().as_secs_f64()).unwrap();
        }
        drop(post_env);
        drop(inputs);
        if let Some(id) = sink_id {
            let receipts = regen_core::sink::load_receipts(&mod_root).unwrap();
            let files: Vec<(String, String)> = receipts
                .iter()
                .map(|r| (mod_root.join("data").join(r.path.as_str()).to_string_lossy().into_owned(), r.path.as_str().to_string()))
                .collect();
            let stale = sink_stale_files(id, &files, Some(workers)).unwrap();
            let mut out = std::fs::File::create(mod_root.join("tales_stale.tsv")).unwrap();
            writeln!(out, "receipts\t{}\nstale\t{}", files.len(), stale.len()).unwrap();
            for (_, rel) in stale {
                writeln!(out, "{rel}").unwrap();
            }
            drop_sink(id).unwrap();
        }
    }
}
