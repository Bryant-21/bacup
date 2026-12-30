//! `convert_textures_v2`: the native texture phase. It accepts the shared texture-phase params and routes
//! them into `texture_engine::run_texture_engine`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use materials_native::texture_convert::TextureConversionParamsPayload;

use crate::phase::gamebryo_nifs::{SourceTextures, normalize_texture_slot};
use crate::phase::missing_textures::{MissingTextures, REPORT_FILE, flat_color, flat_texture};
use crate::phase::nif_texture_discovery::discover_nif_texture_dependencies_with_progress;
use crate::phase::progress::ProgressReporter;
use crate::phase::textures::{extract_f32, parse_conversion_workers, parse_texture_entries};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::terrain_textures::manifest::TerrainTextureJob;
use crate::texture_engine::{TextureEngineParams, TextureEntryIn, run_texture_engine};

pub struct ConvertTexturesV2Phase;

fn parse_pbr_carry(params: &serde_json::Value) -> bool {
    params
        .get("pbr_carry")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn parse_landscape_mip_flooding(params: &serde_json::Value) -> bool {
    params
        .get("landscape_mip_flooding")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

fn dedup_key(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

/// Appends NIF-discovered textures the explicit list does not already cover; one file reached through two roots would race on its own output.
fn extend_with_nif_dependencies(
    textures: &mut Vec<TextureEntryIn>,
    discovered: Vec<(String, String)>,
) {
    let mut seen: std::collections::HashSet<String> =
        textures.iter().map(|e| dedup_key(&e.source_path)).collect();
    for (_source_path, resolved_path) in discovered {
        if resolved_path.is_empty() || !seen.insert(dedup_key(&resolved_path)) {
            continue;
        }
        textures.push(TextureEntryIn {
            source_path: resolved_path,
            output_subpath: None,
        });
    }
}

/// FNV/FO3 textures (listed and NIF-discovered) are written under the run's per-game root, where
/// the converted NIFs, materials and records name them.
fn root_texture_entries(textures: &mut [TextureEntryIn], source_extracted: &std::path::Path, root: &str) {
    for entry in textures.iter_mut() {
        let subpath = match entry.output_subpath.take() {
            Some(explicit) => explicit,
            None => {
                let relative = crate::phase::textures::texture_relative_to_textures_root(&entry.source_path, source_extracted);
                if relative.is_empty() {
                    continue;
                }
                format!("textures/{relative}")
            }
        };
        entry.output_subpath = Some(conv_core::legacy_assets::rooted_relative_path(&subpath, "textures", root).into_owned());
    }
}

/// FNV/FO3: the textures of the run its game files lack, by who names them.
struct Lacking {
    root: &'static str,
    source: SourceTextures,
    by_records: MissingTextures,
    by_models: MissingTextures,
}

impl Lacking {
    fn find(ctx: &PhaseCtx<'_>, root: &'static str, discovered: &[(String, String)]) -> Self {
        let paths = |key: &str, field: Option<&str>| -> Vec<String> {
            let entries = ctx.params.get(key).and_then(|value| value.as_array()).into_iter().flatten();
            entries.filter_map(|entry| field.map_or(entry, |field| &entry[field]).as_str().map(str::to_owned)).collect()
        };
        let models = paths("nif_paths", Some("resolved_path"));
        let source = SourceTextures::of_run(ctx, models.iter().map(String::as_str));
        let by_records = MissingTextures::sort(paths("missing", None).iter().map(|path| normalize_texture_slot(path)), &source);
        let by_models = MissingTextures::sort(discovered.iter().map(|(path, _)| normalize_texture_slot(path)), &source);
        Self { root, source, by_records, by_models }
    }

    /// Records keep the path they name, so a file found elsewhere is converted to that path. The models already name the file they got.
    fn relocated_entries(&self) -> impl Iterator<Item = TextureEntryIn> + '_ {
        self.by_records.elsewhere.iter().filter_map(|(named, found)| {
            Some(TextureEntryIn {
                source_path: self.source.file(found)?.to_string_lossy().into_owned(),
                output_subpath: Some(format!("textures/{named}")),
            })
        })
    }

    fn output_path(&self, path: &str) -> String {
        conv_core::legacy_assets::rooted_relative_path(&format!("textures/{path}"), "textures", self.root).into_owned()
    }

    /// Fills every path a record names that nothing was converted to, and every color texture that failed to convert.
    fn write_stand_ins(&mut self, sink: &regen_core::Sink, converted: &[TextureEntryIn], failed: bool) -> Vec<String> {
        let mut errors = Vec::new();
        let mut put = |output: &str, bytes: Result<Vec<u8>, String>| {
            let by = regen_core::JobRef {
                kind: regen_core::JobKind::TextureGroup,
                key: regen_core::JobKey::new(regen_core::JobKind::TextureGroup, format!("stand-in {output}").as_bytes(), &[]),
            };
            let written = bytes.and_then(|bytes| {
                let at = regen_core::DataPath::new(output).map_err(|error| error.to_string())?;
                if sink.is_claimed(&at) {
                    return Ok(());
                }
                sink.put(&at, &bytes, by).map(|_| ()).map_err(|error| error.to_string())
            });
            if let Err(error) = written {
                errors.push(format!("texture stand-in failed {output}: {error}"));
            }
        };
        for path in &self.by_records.new_vegas {
            let file = self.source.new_vegas_file(path).unwrap_or_default();
            put(&self.output_path(path), std::fs::read(file).map_err(|error| error.to_string()));
        }
        // Also a file found elsewhere under another name or that did not convert: its path is still unclaimed.
        for path in self.by_records.nowhere.iter().chain(self.by_records.elsewhere.keys()) {
            if let Some(color) = flat_color(path) {
                put(&self.output_path(path), flat_texture(color));
            }
        }
        if failed {
            let readable = converted.iter().filter(|entry| source_vfs::is_file(&entry.source_path));
            for output in readable.filter_map(|entry| entry.output_subpath.as_deref()) {
                let written = regen_core::DataPath::new(output).is_ok_and(|at| sink.is_claimed(&at)) || sink.data_root().join(output).is_file();
                if !written && let Some(color) = flat_color(&normalize_texture_slot(output)) {
                    put(output, flat_texture(color));
                    self.by_records.unreadable.insert(normalize_texture_slot(output).to_ascii_lowercase());
                }
            }
        }
        errors
    }

    /// Writes the full list beside the run's other reports and returns the line for the log.
    fn report(mut self, mod_path: &std::path::Path) -> Result<Option<String>, std::io::Error> {
        self.by_records.extend(self.by_models);
        let missing = self.by_records;
        let file = mod_path.join(REPORT_FILE);
        std::fs::create_dir_all(file.parent().unwrap_or(mod_path))?;
        std::fs::write(&file, serde_json::to_vec_pretty(&missing)?)?;
        if missing.is_empty() {
            return Ok(None);
        }
        const NAMED: usize = 20;
        let names: Vec<&str> = missing.nowhere.iter().chain(&missing.unreadable).chain(missing.elsewhere.keys()).chain(&missing.new_vegas).take(NAMED).map(String::as_str).collect();
        Ok(Some(format!(
            "textures the source game does not have where they are named: {} ({} found in another folder, {} taken from the New Vegas conversion, {} found nowhere, {} unreadable); all are listed in conversion_report.md, first: {}",
            missing.len(),
            missing.elsewhere.len(),
            missing.new_vegas.len(),
            missing.nowhere.len(),
            missing.unreadable.len(),
            names.join(", ")
        )))
    }
}

pub(crate) fn parse_terrain_jobs(params: &serde_json::Value) -> Result<Vec<TerrainTextureJob>, PhaseError> {
    let Some(value) = params.get("terrain_jobs") else {
        return Ok(Vec::new());
    };
    serde_json::from_value(value.clone())
        .map_err(|err| PhaseError::BadParams(format!("convert_textures_v2 terrain_jobs: {err}")))
}

impl Phase for ConvertTexturesV2Phase {
    fn name(&self) -> &'static str {
        "convert_textures_v2"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        let rebaked = super::starfield_mod_textures::rebake(ctx)?;
        if crate::native_starfield::active(ctx.run) {
            let mut report = crate::native_starfield::copy_textures(ctx)?;
            report.assets_written += rebaked.written;
            report.items_failed += rebaked.failed;
            return Ok(report);
        }
        let p = ctx.params;
        let source_extracted: PathBuf = p
            .get("source_extracted")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| ctx.source_extracted_dir.to_path_buf());
        let mut textures: Vec<TextureEntryIn> = parse_texture_entries(p.get("textures"))
            .into_iter()
            .map(|e| TextureEntryIn {
                source_path: e.source_path,
                output_subpath: e.output_subpath,
            })
            .collect();
        let nif_count = p
            .get("nif_paths")
            .and_then(|value| value.as_array())
            .map(|entries| entries.len().min(u32::MAX as usize) as u32)
            .unwrap_or(0);
        let discovery_started = Instant::now();
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_textures_v2",
            level: LogLevel::Info,
            message: format!(
                "textures_v2: scanning {nif_count} NIFs for embedded texture dependencies"
            ),
        });
        let discovery_reporter =
            ProgressReporter::new("convert_textures_v2", nif_count, ctx.run.event_tx.clone());
        let source_refs = ctx.run.asset_jobs.as_ref().map_or_else(HashMap::new, |jobs| {
            jobs.source_nif_texture_refs.lock().unwrap().take().unwrap_or_default()
        });
        let discovery = discover_nif_texture_dependencies_with_progress(
            p,
            &discovery_reporter,
            parse_conversion_workers(p, ctx.run.config.conversion_workers),
            &source_refs,
        )?;
        drop(source_refs);
        discovery_reporter.finish();
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_textures_v2",
            level: LogLevel::Info,
            message: format!(
                "textures_v2: NIF texture dependency scan completed; nifs={nif_count} discovered={} failed={} elapsed_ms={} reused={} disk_scans={}",
                discovery.textures.len(),
                discovery.failures,
                discovery_started.elapsed().as_millis(),
                discovery.reused,
                (nif_count as usize).saturating_sub(discovery.reused),
            ),
        });
        let discovery_failures = discovery.failures;
        let legacy_root = conv_core::legacy_assets::legacy_asset_root(ctx.run.source.as_str());
        let mut lacking = legacy_root.map(|root| Lacking::find(ctx, root, &discovery.textures));
        extend_with_nif_dependencies(&mut textures, discovery.textures);
        if let (Some(root), Some(lacking)) = (legacy_root, &lacking) {
            // After the deduplication by source file: this is a second copy of a file another entry may convert to its own path.
            textures.extend(lacking.relocated_entries());
            root_texture_entries(&mut textures, &source_extracted, root);
        }
        // Nothing names a converted copy of a texture that reaches Fallout 4 baked into its materials.
        textures.retain(|entry| !rebaked.sampled.contains(std::path::Path::new(&entry.source_path)));
        for warning in &discovery.warnings {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "convert_textures_v2",
                level: LogLevel::Warn,
                message: warning.clone(),
            });
        }
        let format_overrides: HashMap<String, String> = p
            .get("target_format_overrides")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let mut target_dirs: Vec<PathBuf> = Vec::new();
        if ctx.run.target_assets.is_none() {
            if let Some(t) = ctx.target_extracted_dir {
                target_dirs.push(t.to_path_buf());
            }
            if let Some(t) = ctx.target_data_dir {
                target_dirs.push(t.to_path_buf());
            }
        }

        let engine_params = TextureEngineParams {
            source_extracted,
            source_inventory: ctx.run.source_asset_inventory.clone(),
            data_root: ctx.mod_path.join("data"),
            source_game: ctx.run.source.as_str().to_string(),
            target_game: ctx.run.target.as_str().to_string(),
            textures,
            terrain_jobs: parse_terrain_jobs(p)?,
            convert_all: p
                .get("convert_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            pbr_carry: parse_pbr_carry(p),
            landscape_mip_flooding: parse_landscape_mip_flooding(p),
            relocation_members: ctx.run.relocation_members.clone(),
            append_relocation_members: !ctx.run.config.user_mod,
            namespace: crate::run::base_asset_namespace_for_run(ctx.run),
            target_dirs,
            target_assets: ctx.run.target_assets.clone(),
            base_overwrite_prefixes: crate::run::base_overwrite_prefixes_for_run(ctx.run),
            base_overwrite_paths: ctx.run.native_overwrite_paths.clone(),
            skip_existing: p
                .get("skip_existing")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            use_gpu: p.get("use_gpu").and_then(|v| v.as_bool()).unwrap_or(true),
            gpu_min_pixels: p
                .get("gpu_min_pixels")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(512 * 512),
            gpu_queue_cap: 8,
            workers: parse_conversion_workers(p, ctx.run.config.conversion_workers),
            conv_params: TextureConversionParamsPayload {
                ao_multiplier: extract_f32(p, "ao_multiplier", 0.5),
                specular_multiplier: extract_f32(p, "specular_multiplier", 1.0),
                gloss_multiplier: extract_f32(p, "gloss_multiplier", 1.0),
                spec_offset: extract_f32(p, "spec_offset", 0.8),
            },
            format_overrides,
            // Full-run texture archives direct-pack from the loose DDS tree at the unified join, not through the incremental DX10 spill
            // (stream mode is the exception: its in-place archive is the output).
            sink: ctx
                .run
                .output_sink
                .clone()
                .filter(|sink| sink.ba2.as_ref().is_some_and(|ba2| ba2.is_stream_mode())),
            native_copy: crate::run::native_assets_active(ctx.run),
        };

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_textures_v2",
            level: LogLevel::Info,
            message: format!(
                "textures_v2: starting; native_copy={} terrain_bundles={} landscape_mip_flooding={}",
                engine_params.native_copy,
                engine_params.terrain_jobs.len(),
                engine_params.landscape_mip_flooding,
            ),
        });

        let event_tx = ctx.run.event_tx.clone();
        let last_sent = AtomicU64::new(0);
        let progress_cb = move |done: u64, total: u64| {
            let interval = if total == 0 { 1 } else { (total / 1000).max(1) };
            let should_send = loop {
                let previous = last_sent.load(Ordering::Relaxed);
                if done <= previous || (done != total && done.saturating_sub(previous) < interval) {
                    break false;
                }
                if last_sent
                    .compare_exchange_weak(previous, done, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    break true;
                }
            };
            if should_send {
                let _ = event_tx.try_send(PhaseEvent::Progress {
                    phase: "convert_textures_v2",
                    current: done.min(u64::from(u32::MAX)) as u32,
                    total: total.min(u64::from(u32::MAX)) as u32,
                    item: None,
                });
            }
        };

        let jobs_core = crate::phase::nifs::outputs::job_core(ctx);
        let overwrites = crate::native_overwrites::begin_phase(ctx, "convert_textures_v2");
        let report = run_texture_engine(&engine_params, &jobs_core, ctx.cancel, Some(&progress_cb));
        crate::native_overwrites::finish_phase(ctx, "convert_textures_v2", &overwrites, &jobs_core.sink);
        let report = report.map_err(|error| PhaseError::Internal(error.to_string()))?;

        if let Some(mut lacking) = lacking.take() {
            let mut log = |level, message| {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "convert_textures_v2", level, message });
            };
            for error in lacking.write_stand_ins(&jobs_core.sink, &engine_params.textures, report.failed > 0) {
                log(LogLevel::Error, error);
            }
            match lacking.report(ctx.mod_path) {
                Ok(Some(message)) => log(LogLevel::Warn, message),
                Ok(None) => {}
                Err(error) => log(LogLevel::Error, format!("{REPORT_FILE}: {error}")),
            }
        }

        if let Err(error) = regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts()) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "convert_textures_v2",
                level: LogLevel::Error,
                message: format!("textures_v2: receipt store: {error}"),
            });
        }

        for error in &report.errors {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "convert_textures_v2",
                level: LogLevel::Error,
                message: error.clone(),
            });
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_textures_v2",
            level: LogLevel::Info,
            message: format!(
                "textures_v2: groups={} written={} failed={} skipped_existing={} base_owned_groups={} terrain_replaced_groups={} no_request={} mip_flooded={} classes[pass_through={} per_texel={} per_texel_demoted={} bundle={} residue={}] class_worker_ms[pass_through={} per_texel={} bundle={} residue={}] gpu[submissions={} dispatches={} cpu={} overflow={} failures={}] elapsed_ms={}",
                report.groups,
                report.outputs_written,
                report.failed,
                report.skipped_existing,
                report.skipped_base_owned_groups,
                report.skipped_terrain_groups,
                report.no_request_groups,
                report.mip_flooded_outputs,
                report.class.pass_through,
                report.class.per_texel,
                report.class.per_texel_demoted,
                report.class.bundle,
                report.class.legacy_residue,
                report.class.pass_through_ms,
                report.class.per_texel_ms,
                report.class.bundle_ms,
                report.class.legacy_residue_ms,
                report.gpu.gpu_submissions,
                report.gpu.gpu_dispatch_batches,
                report.gpu.cpu_encodes,
                report.gpu.overflow_to_cpu,
                report.gpu.gpu_failures,
                report.elapsed_ms
            ),
        });

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_textures_v2",
            level: LogLevel::Info,
            message: format!(
                "textures_v2: exclusive_worker_ms[read={:.3} decode={:.3} material={:.3} mips={:.3} encode={:.3} gpu_wait={:.3} write={:.3} copy={:.3}] gpu_service_ms[queue_sum={:.3} dispatch={:.3} blocking_call_within_dispatch={:.3}]",
                report.timings.read_ns as f64 / 1e6,
                report.timings.decode_ns as f64 / 1e6,
                report.timings.material_ns as f64 / 1e6,
                report.timings.mips_ns as f64 / 1e6,
                report.timings.encode_ns as f64 / 1e6,
                report.timings.gpu_wait_ns as f64 / 1e6,
                report.timings.write_ns as f64 / 1e6,
                report.timings.copy_ns as f64 / 1e6,
                report.gpu.queue_ns as f64 / 1e6,
                report.gpu.dispatch_ns as f64 / 1e6,
                report.gpu.blocking_call_ns as f64 / 1e6,
            ),
        });

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_textures_v2",
            level: LogLevel::Info,
            message: format!(
                "textures_v2: write_detail_ms[directory={:.3} open={:.3} write={:.3} close={:.3}] io[directory_calls={} directory_cache_hits={} write_calls={} bytes={}]",
                report.timings.directory_ns as f64 / 1e6, report.timings.open_ns as f64 / 1e6,
                report.timings.file_write_ns as f64 / 1e6, report.timings.close_ns as f64 / 1e6,
                report.timings.directory_calls, report.timings.directory_cache_hits,
                report.timings.write_calls, report.timings.write_bytes,
            ),
        });

        let failed = report.failed.min(u64::from(u32::MAX)) as u32 + discovery_failures + rebaked.failed;
        Ok(PhaseReport {
            assets_written: report.outputs_written.min(u64::from(u32::MAX)) as u32 + rebaked.written,
            records_dropped: report.skipped_base_owned_outputs.min(u64::from(u32::MAX)) as u32,
            warnings: failed,
            items_failed: failed,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_textures_are_written_under_the_game_root() {
        let source = std::path::Path::new(r"C:\fnv\extracted");
        let mut textures = vec![
            TextureEntryIn { source_path: r"C:\fnv\extracted\Textures\Clutter\crate_d.dds".to_owned(), output_subpath: None },
            TextureEntryIn { source_path: "x".to_owned(), output_subpath: Some("Textures/Interface/Loading/a.dds".to_owned()) },
            TextureEntryIn { source_path: "y".to_owned(), output_subpath: Some("textures/fo3/already.dds".to_owned()) },
        ];
        root_texture_entries(&mut textures, source, "fo3");
        let outputs: Vec<_> = textures.iter().map(|entry| entry.output_subpath.as_deref().unwrap()).collect();
        assert_eq!(outputs, ["textures/fo3/Clutter/crate_d.dds", "Textures/fo3/Interface/Loading/a.dds", "textures/fo3/already.dds"]);
    }

    #[test]
    fn nif_dependencies_extend_the_list_without_duplicating_it() {
        let mut textures = vec![TextureEntryIn {
            source_path: r"C:\src\Textures\Clutter\crate_d.dds".to_owned(),
            output_subpath: Some("Textures/Clutter/crate_d.dds".to_owned()),
        }];

        extend_with_nif_dependencies(
            &mut textures,
            vec![
                (
                    "Textures/Clutter/crate_d.dds".to_owned(),
                    "C:/SRC/textures/clutter/crate_d.dds".to_owned(),
                ),
                (
                    "Textures/Clutter/crate_n.dds".to_owned(),
                    r"C:\src\Textures\Clutter\crate_n.dds".to_owned(),
                ),
                (
                    "Textures/Clutter/crate_n.dds".to_owned(),
                    r"C:\src\Textures\Clutter\crate_n.dds".to_owned(),
                ),
                ("Textures/Clutter/gone.dds".to_owned(), String::new()),
            ],
        );

        assert_eq!(textures.len(), 2);
        assert!(textures[1].source_path.ends_with("crate_n.dds"));
        assert!(textures[1].output_subpath.is_none());
    }

    #[test]
    fn texture_v2_phase_relocation_member_absent_from_params() {
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        fn any_dds_under(dir: &std::path::Path) -> bool {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return false;
            };
            for e in rd.flatten() {
                let p = e.path();
                if source_vfs::is_dir(&p) {
                    if any_dds_under(&p) {
                        return true;
                    }
                } else if p
                    .extension()
                    .and_then(|x| x.to_str())
                    .map(|x| x.eq_ignore_ascii_case("dds"))
                    .unwrap_or(false)
                {
                    return true;
                }
            }
            false
        }

        let tmp = std::env::temp_dir().join("texture_v2_phase_relocation_member_absent");
        let source = tmp.join("source");
        let output = tmp.join("mod");
        let tex_dir = source.join("Textures").join("Landscape").join("Rocks");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tex_dir).unwrap();
        directxtex_native::write_dds_rgba_image(
            &tex_dir.join("rock_d.dds"),
            8,
            8,
            &vec![128u8; 8 * 8 * 4],
            "R8G8B8A8_UNORM",
            false,
        )
        .unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                base_asset_namespace: "FO76".into(),
                ..Default::default()
            },
        })
        .unwrap();

        owned.with(|run| -> Result<(), RunError> {
            run.relocation_members
                .insert("textures/landscape/rocks/rock_d.dds".to_string());
            Ok(())
        })
        .unwrap();

        let _report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let params = serde_json::json!({
                "textures": [],
                "source_extracted": source.to_string_lossy(),
                "skip_existing": false,
                "use_gpu": false
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &output,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertTexturesV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        let fo76_dir = output.join("data").join("Textures").join("FO76");
        assert!(
            any_dds_under(&fo76_dir),
            "expected a relocated texture under {}",
            fo76_dir.display()
        );

        drop(owned);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn texture_v2_phase_writes_loose_and_spills_to_attached_sink() {
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::sinks::{Ba2ShardWriter, LooseSink, SinkSet, TerrainSidecarSink};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp = std::env::temp_dir().join("texture_v2_phase_sink_bypassed");
        let source = tmp.join("source");
        let output = tmp.join("mod");
        let tex_dir = source.join("Textures").join("Props");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tex_dir).unwrap();
        directxtex_native::write_dds_rgba_image(
            &tex_dir.join("crate_d.dds"),
            8,
            8,
            &vec![64u8; 8 * 8 * 4],
            "R8G8B8A8_UNORM",
            false,
        )
        .unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let sink = std::sync::Arc::new(SinkSet {
            ba2: Some(Ba2ShardWriter::new(tmp.join("spill")).unwrap()),
            loose: LooseSink {
                enabled: true,
                mod_root: output.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        });
        owned.with(|run| -> Result<(), RunError> {
            run.output_sink = Some(std::sync::Arc::clone(&sink));
            Ok(())
        })
        .unwrap();

        let src_file = tex_dir.join("crate_d.dds");
        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let params = serde_json::json!({
                "textures": [{"source_path": src_file.to_string_lossy(), "output_subpath": null}],
                "source_extracted": source.to_string_lossy(),
                "skip_existing": false,
                "use_gpu": false
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &output,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertTexturesV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.items_failed, 0);
        let loose = output
            .join("data")
            .join("Textures")
            .join("Props")
            .join("crate_d.dds");
        assert!(loose.is_file(), "loose output missing: {}", loose.display());
        // The DX10 spill holds the same bytes, so the pack join never reads it back.
        let ba2 = sink.ba2.as_ref().unwrap();
        assert_eq!(ba2.streamed_rel_paths(), vec!["textures/props/crate_d.dds".to_string()]);
        assert!(ba2.is_fresh("Textures/Props/crate_d.dds", &loose));

        drop(owned);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn texture_v2_phase_logs_item_failures() {
        use crate::phase::{LogLevel, PhaseEvent};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp = std::env::temp_dir().join("texture_v2_phase_logs_item_failures");
        let source = tmp.join("source");
        let output = tmp.join("mod");
        let bad = source.join("Textures").join("Bad").join("bad_d.dds");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
        std::fs::write(&bad, b"not a dds").unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let (report, events) = owned.with(|run| -> Result<_, RunError> {
            let cancel = AtomicBool::new(false);
            let params = serde_json::json!({
                "textures": [{"source_path": bad.to_string_lossy(), "output_subpath": null}],
                "source_extracted": source.to_string_lossy(),
                "skip_existing": false,
                "use_gpu": false
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &output,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            let report = ConvertTexturesV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))?;
            let events = run.event_rx.try_iter().collect::<Vec<_>>();
            Ok((report, events))
        })
        .unwrap();

        assert_eq!(report.items_failed, 1);
        assert!(events.iter().any(|event| matches!(
            event,
            PhaseEvent::Log {
                phase: "convert_textures_v2",
                level: LogLevel::Error,
                message,
            } if message.contains("texture task failed") && message.contains("bad_d.dds")
        )));

        drop(owned);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
