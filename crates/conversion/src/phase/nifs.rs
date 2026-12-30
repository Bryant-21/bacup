use conv_core::error::ConversionError;
// Phase: convert_nifs. Converts NIF files under mod_path/data/Meshes/...; assets_written counts converted NIFs.
// Params (JSON): source_game, target_game, nif_paths [{source_path, resolved_path, weapon_role, workshop_wire_point}],
// addon_index_map, bgsm_output_dir, and the optional skin options (skin_policy, translation_maps_dir, ...).

mod attached_behaviors;
pub(crate) mod outputs;

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use std::sync::Mutex;
use std::time::Instant;

use indexmap::IndexMap;
use rayon::prelude::*;
use serde_json::Value as JsonValue;

use crate::native_nifs::{existing_nifs_match_mode, mark_nif_mode_mixed, record_nif_mode};
use crate::phase::destructible::Destructible;
use crate::phase::vehicles;
use crate::phase::progress::ProgressReporter;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use nif_core_native::convert_file::{
    ConvertFileOptions, ConvertFileReport, FinalNifDependencies, Fo76MeshInput, convert_nif_file,
    skyrim_material_source_nif, skyrim_naked_feet_material_names,
};
use nif_core_native::material_swaps::MaterialSwap;
use regen_core::{AssetJob, ItemFailure, JobCx, JobKey, JobKind, JobRef, Jobs};
use nif_core_native::model::{NifFile, NifValue, ReferencedAssetPaths};
use nif_core_native::sf_anim::SfAnimationSource;
use nif_core_native::skeleton_repose::{
    BindMatrix, collect_bind_matrices_by_name, repose_skeleton_to_inverse_bind,
};
use nif_core_native::weapon_attachment::upsert_parent_connect_point_translation;

pub struct ConvertNifsV2Phase;

impl Phase for ConvertNifsV2Phase {
    fn name(&self) -> &'static str {
        "convert_nifs_v2"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        run_convert_nifs(ctx, "convert_nifs_v2")
    }
}

fn run_convert_nifs(
    ctx: &mut PhaseCtx<'_>,
    phase_name: &'static str,
) -> Result<PhaseReport, PhaseError> {
    let p = ctx.params;

    let source_game = p["source_game"]
        .as_str()
        .ok_or_else(|| PhaseError::BadParams("missing source_game".into()))?
        .to_string();
    let target_game = p["target_game"]
        .as_str()
        .ok_or_else(|| PhaseError::BadParams("missing target_game".into()))?
        .to_string();
    let _asset_prefix = p
        .get("asset_prefix")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let conversion_workers = parse_conversion_workers(p, ctx.run.config.conversion_workers);
    let worker_label = crate::worker_pool::normalized_worker_count(conversion_workers).to_string();

    let mut nif_entries: Vec<NifEntry> = parse_nif_entries(p)?;
    let relocation_namespace = crate::run::base_asset_namespace_for_run(ctx.run);
    // Relocation members are FO76-side paths: resolve them against the FO76 source dir, not `source_extracted_dir`
    // (the FO4 dir), or the FO4 base mesh is relocated instead of the converted FO76 mesh.
    let relocation_source_dir: &Path = ctx
        .run
        .config
        .source_extracted_dir
        .as_deref()
        .unwrap_or(ctx.source_extracted_dir);
    let relocation_enabled =
        !ctx.run.relocation_members.is_empty() && !relocation_namespace.trim().is_empty();
    let jobs_core = outputs::job_core(ctx);
    let fo76_to_fo4 = source_game.eq_ignore_ascii_case("fo76") && target_game.eq_ignore_ascii_case("fo4");
    let defer_references = relocation_enabled && fo76_to_fo4 && jobs_core.sink.cache().is_none();
    let material_source_overrides = crate::material_source_overrides::material_source_overrides();
    let relocation_start_len = nif_entries.len();
    let relocation_started = Instant::now();
    if relocation_enabled {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: relocation setup started entries={} members={} workers={worker_label}",
                nif_entries.len(),
                ctx.run.relocation_members.len()
            ),
        });
    }
    let dependency_counts = ctx.run.nif_dependencies.counts();
    crate::worker_pool::install(conversion_workers, || plan_nif_relocation(
        &mut nif_entries,
        &ctx.run.relocation_members,
        &ctx.run.relocation_mesh_only_members,
        &relocation_namespace,
        relocation_source_dir,
        &ctx.run.nif_dependencies,
        defer_references.then_some(ctx.mod_path),
    )).map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?;
    if ctx.run.config.user_mod {
        // The appended members are base-game meshes; the converted base already ships them.
        nif_entries.truncate(relocation_start_len);
    }
    if relocation_enabled {
        let (requests, loads) = ctx.run.nif_dependencies.counts();
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: relocation setup completed entries={} appended={} elapsed_ms={} dependency_requests={} dependency_loads={}",
                nif_entries.len(),
                nif_entries.len().saturating_sub(relocation_start_len),
                relocation_started.elapsed().as_millis(),
                requests - dependency_counts.0,
                loads - dependency_counts.1,
            ),
        });
    }
    // FO76 source root for the Glow_Map flag derivation; the relocation resolves against the same dir.
    let nif_source_material_dir = relocation_source_dir.to_path_buf();
    let addon_index_map: HashMap<i64, i64> = parse_addon_index_map(p)?;
    let bgsm_output_dir: Option<PathBuf> = p
        .get("bgsm_output_dir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let skin_policy =
        crate::api::skin_policy_from_phase_params(p).map_err(|error| PhaseError::BadParams(error.to_string()))?;
    let translation_maps_dir: Option<PathBuf> = p
        .get("translation_maps_dir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let target_skeleton: Option<PathBuf> = p
        .get("target_skeleton")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let auto_skin_reference_body: Option<PathBuf> = p
        .get("auto_skin_reference_body")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let emit_first_person: bool = p
        .get("emit_first_person")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let first_person_reference: Option<PathBuf> = p
        .get("first_person_reference")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let morph_weight_cap: f32 = p
        .get("morph_weight_cap")
        .and_then(|v| v.as_f64())
        .map(|f| f as f32)
        .unwrap_or(0.5);
    let skip_existing: bool = p
        .get("skip_existing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mod_path = ctx.mod_path;
    let sink = &jobs_core.sink;
    let data_root = mod_path.join("data");
    let params_key = stage_params_key(p, mod_path);
    let (mut nif_entries, duplicate_entries) = dedup_identical_nif_entries(mod_path, nif_entries);
    // FNV/FO3 models go through `gamebryo_nifs`, which reads the same list.
    if source_game == "skyrimse" {
        mark_worn_models(&mut nif_entries, &crate::phase::gamebryo_nifs::load_worn_models(mod_path)?);
    }
    if duplicate_entries > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: deduplicated {duplicate_entries} identical case-insensitive NIF destination/source entry pair(s)"
            ),
        });
    }
    let total = nif_entries.len() as u32;
    // Skyrim's alternate textures; FNV/FO3 write theirs in `gamebryo_nifs`.
    let material_swaps = if source_game == "skyrimse" && bgsm_output_dir.is_some() {
        crate::phase::gamebryo_nifs::load_material_swaps(mod_path)?
    } else {
        HashMap::new()
    };
    let (reserved_entries, mut destination_ownership, destination_collisions) =
        crate::worker_pool::install(conversion_workers, || {
            reserve_nif_entry_destinations(
                mod_path,
                nif_entries,
                &source_game,
                &target_game,
                emit_first_person,
                bgsm_output_dir.as_deref(),
                Some(relocation_source_dir),
                &material_swaps,
            )
        })
        .map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?;
    if destination_collisions > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Warn,
            message: format!(
                "{phase_name}: omitted {destination_collisions} NIF entry/entries with case-insensitive artifact destination collisions"
            ),
        });
    }
    let native_mode = crate::run::native_assets_active(ctx.run);
    let native_material_pair = matches!(source_game.as_str(), "fo76" | "starfield") && target_game == "fo4";
    let native_starfield = native_mode && source_game == "starfield";
    let starfield_namespace = crate::native_starfield::material_namespace(ctx.run);
    let reads = NifReads {
        source_roots: vec![nif_source_material_dir.clone()],
        dependencies: Some(ctx.run.nif_dependencies.clone()),
    };
    let fo76_revision = if fo76_to_fo4 { " fo76_collision_v2 inline_effect_textures_v1" } else { "" };
    let stage_key = nif_stage_key(
        params_key,
        &format!(
            "native={native_mode} sf_namespace={starfield_namespace:?} relocation={relocation_namespace} \
             source_materials={}{fo76_revision}",
            nif_source_material_dir.to_string_lossy().replace('\\', "/").to_ascii_lowercase()
        ),
        &[
            target_skeleton.as_deref(),
            auto_skin_reference_body.as_deref(),
            first_person_reference.as_deref(),
        ],
        translation_maps_dir.as_deref(),
        &material_source_overrides,
        &nif_source_material_dir,
    );
    let other_mode_outputs = native_material_pair && !existing_nifs_match_mode(mod_path, native_mode);
    if other_mode_outputs {
        mark_nif_mode_mixed(mod_path).map_err(|error| {
            PhaseError::Internal(format!("could not record the NIF material mode: {error}"))
        })?;
    }
    let keep_existing = skip_existing && !other_mode_outputs && !fo76_to_fo4;
    let vehicles = match target_game.eq_ignore_ascii_case("fo4").then(|| vehicles::Vehicles::load(&source_game)).flatten().transpose() {
        Ok(vehicles) => vehicles,
        Err(error) => {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: phase_name,
                level: LogLevel::Warn,
                message: format!("{phase_name}: {source_game} vehicles skipped: {source_game}_vehicles.json: {error}"),
            });
            None
        }
    };
    let destructible = match target_game.eq_ignore_ascii_case("fo4").then(|| Destructible::load(&source_game)).flatten().transpose() {
        Ok(destructible) => destructible,
        Err(error) => {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: phase_name,
                level: LogLevel::Warn,
                message: format!("{phase_name}: {source_game} destructibles skipped: {error}"),
            });
            None
        }
    };
    let mut skipped_existing: u32 = 0;
    let mut sink_failures: u32 = 0;
    let mut foreign_existing_artifacts: u32 = 0;
    let mut unowned_stale_artifacts: u32 = 0;
    let mut work_entries = Vec::with_capacity(reserved_entries.len());
    for reserved in reserved_entries {
        let dst = nif_output_path(mod_path, &reserved.entry);
        if keep_existing
            && source_vfs::is_file(&dst)
            && reserved.artifacts.attached_behaviors.is_none()
        {
            if let Some(point) = reserved.entry.workshop_wire_point {
                match apply_workshop_wire_point(&dst, point) {
                    Ok(_) => {}
                    Err(message) => {
                        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                            phase: phase_name,
                            level: LogLevel::Warn,
                            message: format!(
                                "{phase_name}: could not update workshop wire point on existing NIF {}: {message}; reconverting",
                                dst.display()
                            ),
                        });
                        work_entries.push(reserved);
                        continue;
                    }
                }
            }
            skipped_existing += 1;
            if let Some(vehicles) = &vehicles
                && let Err(error) = vehicles.capture(&vehicle_key(&reserved.entry), &dst)
            {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: phase_name, level: LogLevel::Warn, message: format!("{phase_name}: {error}") });
            }
            if let Some(destructible) = &destructible
                && let Err(error) = destructible.capture(&vehicle_key(&reserved.entry), &dst)
            {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: phase_name, level: LogLevel::Warn, message: format!("{phase_name}: {error}") });
            }
            match existing_nif_artifacts(
                &dst,
                reserved.artifacts.cleanup_first_person,
                reserved
                    .artifacts
                    .material_relative
                    .as_deref()
                    .zip(bgsm_output_dir.as_deref()),
            ) {
                Ok(artifacts) => {
                    let by = nif_job_ref(&stage_key, mod_path, &reserved.entry, &reads);
                    let registration = register_owned_existing_artifacts(
                        artifacts,
                        &reserved.artifacts,
                        &destination_ownership,
                        |path| outputs::adopt(sink, path, by).is_ok(),
                    );
                    sink_failures += registration.sink_failures;
                    foreign_existing_artifacts += registration.foreign_skipped;
                    unowned_stale_artifacts += registration.unowned_stale_skipped;
                }
                Err(message) => {
                    sink_failures += 1;
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: phase_name,
                        level: LogLevel::Warn,
                        message: format!(
                            "{phase_name}: skip-existing sidecar discovery: {message}"
                        ),
                    });
                }
            }
        } else {
            work_entries.push(reserved);
        }
    }
    let work_count = work_entries.len();
    if let Some(final_root) = bgsm_output_dir.as_deref() {
        destination_ownership.snapshot_material_sidecars(
            work_entries.iter().filter_map(|reserved| reserved.artifacts.material_relative.as_deref()),
            final_root,
        );
    }
    if skip_existing && fo76_to_fo4 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!("{phase_name}: reconverting existing Fallout 76 meshes for the revised collision format"),
        });
    }
    if skip_existing && other_mode_outputs {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: reconverting existing NIF(s): the native assets setting changed since they were written"
            ),
        });
    }
    if skipped_existing > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!("{phase_name}: skipped {skipped_existing} existing NIF(s)"),
        });
    }
    if foreign_existing_artifacts > 0 || unowned_stale_artifacts > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: skip-existing omitted {foreign_existing_artifacts} foreign-owned and {unowned_stale_artifacts} unowned stale sidecar artifact(s) from the output sink"
            ),
        });
    }
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: {work_count} to convert, {skipped_existing} existing-output skipped, workers={worker_label}"
            ),
        });

    let overwrites = crate::native_overwrites::begin_phase(ctx, phase_name);
    let reporter = ProgressReporter::new(phase_name, work_count as u32, ctx.run.event_tx.clone());
    let skyrim_skin_textures = if source_game.eq_ignore_ascii_case("skyrimse") && target_game.eq_ignore_ascii_case("fo4") {
        write_skyrim_skin_textures(ctx, phase_name, conversion_workers, relocation_source_dir, &data_root, sink)?
    } else {
        HashMap::new()
    };
    let stage = NifStage {
        source_game: &source_game,
        target_game: &target_game,
        mod_path,
        data_root: &data_root,
        bgsm_output_dir: bgsm_output_dir.as_deref(),
        emit_first_person,
        stage_key,
        reads,
        deferred_relocation: defer_references.then_some((&ctx.run.relocation_members, &relocation_namespace)),
        options: ConvertFileOptions {
            material_namespace: native_starfield.then(|| starfield_namespace.clone()),
            addon_index_map,
            translation_maps_dir,
            skin_policy,
            target_skeleton,
            auto_skin_reference_body,
            emit_first_person,
            first_person_reference,
            morph_weight_cap,
            source_material_dir: Some(nif_source_material_dir.clone()),
            material_source_overrides: material_source_overrides.clone(),
            keep_fo76_materials: native_mode && source_game == "fo76",
            keep_starfield_materials: native_starfield,
            skyrim_skin_textures: std::sync::Arc::new(skyrim_skin_textures),
            ..Default::default()
        },
        native_starfield,
        fo76_fixes: fo76_to_fo4,
        vehicles: vehicles.as_ref(),
        destructible: destructible.as_ref(),
        material_swaps,
        ownership: &destination_ownership,
        publication_lock: Mutex::new(()),
        reporter: &reporter,
    };
    let jobs: Vec<NifJob<'_>> = crate::worker_pool::install(conversion_workers, || {
        work_entries
            .into_par_iter()
            .map(|reserved| {
                let input_bytes = source_vfs::len(&reserved.entry.resolved_path).unwrap_or(0);
                let serialized_bytes = stage.serialized_bytes(&reserved.entry, input_bytes);
                NifJob { stage: &stage, reserved, input_bytes, serialized_bytes }
            })
            .collect()
    })
    .map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?;
    let runner = Jobs {
        workers: conversion_workers,
        budget: &jobs_core.budget,
        sink,
        gpu: None,
        cancel: ctx.cancel,
    };
    let work_started = Instant::now();
    let results = runner.run_with(&jobs, || reporter.inc(1));
    let output_dependencies = &ctx.run.output_nif_dependencies;
    let mut agg = NifAgg::default();
    let mut fixes = Fo76Fixes::default();
    for (job, result) in jobs.iter().zip(results) {
        let source_path = job.reserved.entry.source_path.clone();
        match result {
            Ok(out) => {
                if let Some((path, dependencies)) = out.dependencies {
                    output_dependencies.insert(&path, dependencies);
                }
                agg.entry_us += out.entry_us;
                agg.staging_us += out.staging_us;
                agg.publication_us += out.publication_us;
                agg.sink_us += out.sink_us;
                agg.sink_failures += out.sink_failures;
                fixes.add(out.fixes);
                agg.add(source_path, out.result);
            }
            Err(ItemFailure::Cancelled) => agg.cancelled = true,
            Err(ItemFailure::Failed(message)) => agg.add(source_path, NifConversionResult::Failed { message, report: None }),
        }
    }
    let budget = jobs_core.budget.stats();
    drop(jobs);
    reporter.finish();
    crate::native_overwrites::finish_phase(ctx, phase_name, &overwrites, &jobs_core.sink);
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: phase_name,
        level: LogLevel::Info,
        message: format!("[nif_dispatch_timing] wall_ms={} entry_worker_ms={} staging_worker_ms={} publication_worker_ms={} sink_worker_ms={} budget_peak_bytes={} budget_waits={} budget_wait_ms={}",
            work_started.elapsed().as_millis(), agg.entry_us / 1000, agg.staging_us / 1000,
            agg.publication_us / 1000, agg.sink_us / 1000, budget.peak_in_flight, budget.waits, budget.waited.as_millis()),
    });
    // A cancelled or failed run leaves the mixed marker, so the next run reconverts everything.
    if native_material_pair && !agg.cancelled && agg.error_messages.is_empty() {
        record_nif_mode(mod_path, native_mode).map_err(|error| {
            PhaseError::Internal(format!("could not record the NIF material mode: {error}"))
        })?;
    }

    // Repose creature skeleton.nif files into the FO4 inverse-bind rest pose (`world @ bind == I` per skinned bone).
    // Gated and name-matched, so correct skeletons and non-skinned helpers are untouched.
    let repose = repose_creature_skeletons(&data_root, sink, output_dependencies);
    if repose.files_reposed > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: reposed {}/{} creature skeleton(s) ({} bones) to FO4 inverse-bind rest pose",
                repose.files_reposed, repose.files_scanned, repose.bones_reposed
            ),
        });
    }
    if fixes.anim_objects_normalized.len() > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: neutralized root scene trajectory on {}/{} anim object(s): {}",
                fixes.anim_objects_normalized.len(),
                fixes.anim_objects_scanned,
                fixes.anim_objects_normalized.join(", ")
            ),
        });
    }
    if fixes.rigid_shapes > 0 || fixes.screen_glow_fixed {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: Pip-Boy 2000 worn meshes: {} rigid 1st-person shape(s), 3rd-person screen glow fixed: {}",
                fixes.rigid_shapes, fixes.screen_glow_fixed
            ),
        });
    }
    for failure in &fixes.failures {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Warn,
            message: format!("{phase_name}: {failure}"),
        });
    }
    if let Some(vehicles) = &vehicles
        && !agg.cancelled
    {
        for (warning, message) in vehicles.cut_all(sink, conversion_workers) {
            let level = if warning { LogLevel::Warn } else { LogLevel::Info };
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: phase_name, level, message: format!("{phase_name}: {message}") });
        }
    }
    if let Some(destructible) = &destructible
        && !agg.cancelled
    {
        if let Err(error) = destructible.capture_records(mod_path) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: phase_name, level: LogLevel::Warn, message: format!("{phase_name}: {error}") });
        }
        for (warning, message) in destructible.cut_all(sink, conversion_workers, &ctx.run.config.output_plugin_name) {
            let level = if warning { LogLevel::Warn } else { LogLevel::Info };
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: phase_name, level, message: format!("{phase_name}: {message}") });
        }
    }
    if fo76_to_fo4 && ensure_floater_projectile_node(&data_root, sink, output_dependencies) {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: added Floater ProjectileNode for FO4 ranged attack emission"
            ),
        });
    }

    let ssf_roots: Vec<&Path> = match (ctx.run.config.nifs_only, ctx.run.config.user_mod) {
        (true, _) => Vec::new(),
        (false, true) => ctx.run.config.user_mod_asset_roots.iter().map(PathBuf::as_path).collect(),
        (false, false) => vec![relocation_source_dir],
    };
    let mut ssf = SsfMirrorSummary::default();
    for root in ssf_roots {
        ssf.add(mirror_all_source_ssf_files(root, &data_root, sink));
    }
    if ssf.files_found > 0 || ssf.failures > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!(
                "{phase_name}: SSF sidecars found={} copied={} reused={} failed={} sink_failed={}",
                ssf.files_found,
                ssf.files_copied,
                ssf.files_reused,
                ssf.failures,
                ssf.sink_failures,
            ),
        });
    }
    for message in &ssf.warning_messages {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Warn,
            message: message.clone(),
        });
    }

    let assets_written: u32 = skipped_existing + agg.assets_written + ssf.files_copied;
    let warnings: u32 = agg.warnings + ssf.failures + ssf.sink_failures;
    if let Err(error) = regen_core::sink::store_receipts(mod_path, &sink.receipts()) {
        agg.error_messages.push(format!("{phase_name}: receipt store: {error}"));
    }
    for msg in agg.error_messages {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Error,
            message: msg,
        });
    }
    if !agg.skipped.is_empty() {
        let classes: Vec<String> = agg.skipped.iter().map(|(class, n)| format!("{class}={n}")).collect();
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: format!("{phase_name}: NIF(s) without render geometry skipped ({})", classes.join(" ")),
        });
    }
    if agg.report_warnings > 0 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Warn,
            message: format!(
                "{phase_name}: emitted {} NIF report warning(s)",
                agg.report_warnings
            ),
        });
    }
    // Summary telemetry goes out before the warning flood: the event channel is bounded and try_send drops on overflow.
    for message in agg.timing_summary.log_messages() {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message,
        });
    }
    for msg in agg.warning_messages {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Warn,
            message: msg,
        });
    }
    if agg.cancelled {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Warn,
            message: format!("{phase_name}: cancelled"),
        });
    }

    let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
        phase: phase_name,
        current: total,
        total,
        item: None,
    });

    Ok(PhaseReport {
        assets_written,
        warnings,
        items_failed: agg.warnings
            + agg.sink_failures
            + sink_failures
            + ssf.failures
            + ssf.sink_failures,
        ..Default::default()
    })
}

fn panic_payload_to_string(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<unknown payload>".to_string()
    }
}

struct NifStage<'s> {
    source_game: &'s str,
    target_game: &'s str,
    mod_path: &'s Path,
    data_root: &'s Path,
    bgsm_output_dir: Option<&'s Path>,
    emit_first_person: bool,
    /// Hash of the stage params, run settings and option files ([`nif_stage_key`]).
    stage_key: [u8; 32],
    /// What each job's key also hashes ([`nif_job_ref`]).
    reads: NifReads,
    deferred_relocation: Option<(&'s HashSet<String>, &'s str)>,
    options: ConvertFileOptions,
    native_starfield: bool,
    /// FO76 -> FO4: the per-mesh fixes run inside the job.
    fo76_fixes: bool,
    /// FO76/FNV -> FO4: keeps the converted meshes the B21_Vehicles cuts read ([`vehicles`]).
    vehicles: Option<&'s vehicles::Vehicles>,
    /// -> FO4: keeps the converted meshes B21_DestructibleWorld cuts pieces from ([`Destructible`]).
    destructible: Option<&'s Destructible>,
    /// Skyrim's alternate-texture rows by model ([`entry_material_swaps`]).
    material_swaps: HashMap<String, Vec<MaterialSwap>>,
    ownership: &'s DestinationOwnership,
    /// Sidecar transactions can touch paths another entry shares.
    publication_lock: Mutex<()>,
    reporter: &'s ProgressReporter,
}

/// One `nif_paths` entry: stage, fix, publish and hand the artifacts to the sink.
struct NifJob<'s> {
    stage: &'s NifStage<'s>,
    reserved: ReservedNifEntry,
    input_bytes: u64,
    /// The part of `input_bytes` the conversion never decodes ([`NifStage::serialized_bytes`]).
    serialized_bytes: u64,
}

/// A job's product: the outcome, the published mesh's final dependencies (so MODT need not re-parse it) and the fixes applied.
struct NifJobOut {
    result: NifConversionResult,
    dependencies: Option<(PathBuf, FinalNifDependencies)>,
    fixes: Fo76Fixes,
    entry_us: u128,
    staging_us: u128,
    publication_us: u128,
    sink_us: u128,
    sink_failures: u32,
}

#[derive(Default)]
struct Fo76Fixes {
    rigid_shapes: usize,
    screen_glow_fixed: bool,
    anim_objects_scanned: usize,
    anim_objects_normalized: Vec<String>,
    failures: Vec<String>,
}

impl Fo76Fixes {
    fn add(&mut self, other: Fo76Fixes) {
        self.rigid_shapes += other.rigid_shapes;
        self.screen_glow_fixed |= other.screen_glow_fixed;
        self.anim_objects_scanned += other.anim_objects_scanned;
        self.anim_objects_normalized.extend(other.anim_objects_normalized);
        self.failures.extend(other.failures);
    }
}

const PIPBOY2000_FIRST_PERSON: &str = "meshes/pipboy2000/characterassets/pipboy2000_1.nif";
const PIPBOY2000_THIRD_PERSON: &str = "meshes/pipboy2000/characterassets/pipboy2000.nif";

/// blake3 of the stage params without the entry list; the mod folder is spelled `<mod>` so keys do not depend on its location.
fn stage_params_key(params: &JsonValue, mod_path: &Path) -> [u8; 32] {
    let mut stage = params.clone();
    if let Some(map) = stage.as_object_mut() {
        map.remove("nif_paths");
    }
    let text = stage.to_string().replace("\\\\", "/").to_lowercase();
    let text = text.replace(&mod_path.to_string_lossy().replace('\\', "/").to_lowercase(), "<mod>");
    *blake3::hash(text.as_bytes()).as_bytes()
}

/// The stage key: its params, the run settings it reads, and the fingerprints of every file its options name.
fn nif_stage_key(
    params_key: [u8; 32],
    settings: &str,
    files: &[Option<&Path>],
    translation_maps_dir: Option<&Path>,
    material_source_overrides: &HashMap<String, String>,
    source_material_dir: &Path,
) -> [u8; 32] {
    use regen_core::jobs::input_fingerprint;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&params_key);
    hasher.update(settings.as_bytes());
    for file in files {
        hasher.update(&file.map_or([0; 32], input_fingerprint));
    }
    if let Some(dir) = translation_maps_dir {
        let mut maps: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        maps.sort();
        for map in maps {
            hasher.update(map.file_name().unwrap_or_default().to_string_lossy().as_bytes());
            hasher.update(&input_fingerprint(&map));
        }
    }
    let mut overrides: Vec<_> = material_source_overrides.iter().collect();
    overrides.sort();
    for (from, to) in overrides {
        hasher.update(format!("{from}>{to}").as_bytes());
        hasher.update(&input_fingerprint(&source_material_dir.join(to.replace('\\', "/"))));
    }
    *hasher.finalize().as_bytes()
}

/// What a NIF job reads besides its source and the stage's files.
#[derive(Default)]
struct NifReads {
    source_roots: Vec<PathBuf>,
    dependencies: Option<std::sync::Arc<crate::relocation::NifDependencyCache>>,
}

fn nif_job_ref(stage_key: &[u8; 32], mod_path: &Path, entry: &NifEntry, reads: &NifReads) -> JobRef {
    let refs = reads.dependencies.as_ref().and_then(|cache| cache.get(Path::new(&entry.resolved_path)));
    nif_job_ref_with_refs(stage_key, mod_path, entry, &reads.source_roots, refs.as_ref())
}

fn nif_job_ref_with_refs(
    stage_key: &[u8; 32],
    mod_path: &Path,
    entry: &NifEntry,
    source_roots: &[PathBuf],
    references: Option<&ReferencedAssetPaths>,
) -> JobRef {
    use regen_core::jobs::input_fingerprint;
    // The data-relative destination: a key never depends on where the mod folder is.
    let mut identity = nif_entry_identity(mod_path, entry);
    identity.destination = windows_destination_key(&nif_output_path(Path::new(""), entry));
    let params = match entry.movable_world_model {
        Some(movable) => format!("{identity:?}|fo76_movable_world_model={movable}"),
        None if entry.creature_rig => format!("{identity:?}|creature_rig"),
        None if entry.female_model => format!("{identity:?}|female"),
        None => format!("{identity:?}"),
    };
    let source = Path::new(&entry.resolved_path);
    let mut inputs = vec![*stage_key, input_fingerprint(source)];
    inputs.extend(entry.target_skeleton.as_deref().map(input_fingerprint));
    let mut companions: Vec<&PathBuf> = entry.cloth_companions.iter().collect();
    companions.sort();
    inputs.extend(companions.into_iter().map(|path| input_fingerprint(path)));
    // The materials and textures the source names: the converter reads their shader flags and existence.
    match references {
        Some(references) => {
            for relative in references.materials.iter().chain(&references.textures) {
                for root in source_roots {
                    inputs.push(input_fingerprint(&root.join(relative)));
                }
            }
        }
        // An unreadable source: the job fails; keep the key distinct from an empty reference list.
        None => inputs.push([0xff; 32]),
    }
    JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, params.as_bytes(), &inputs) }
}

impl AssetJob for NifJob<'_> {
    const KIND: JobKind = JobKind::Nif;
    type Out = NifJobOut;

    fn key(&self) -> JobKey {
        nif_job_ref(&self.stage.stage_key, self.stage.mod_path, &self.reserved.entry, &self.stage.reads).key
    }

    fn estimate(&self) -> u64 {
        JobKind::nif_estimate(self.input_bytes, self.serialized_bytes)
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<NifJobOut, ItemFailure> {
        Ok(self.stage.convert(&self.reserved, &self.reserved.entry, None, cx.sink(), cx.by()))
    }

    fn run_uncached<'a>(&self, context: impl FnOnce(JobKey) -> JobCx<'a>) -> Result<NifJobOut, ItemFailure> {
        let stage = self.stage;
        let Some((members, namespace)) = stage.deferred_relocation else {
            return self.run(&context(self.key()));
        };
        let mut entry = self.reserved.entry.clone();
        let source = Path::new(&self.reserved.entry.resolved_path);
        let preparing = Instant::now();
        let prepared = catch_unwind(AssertUnwindSafe(|| Fo76MeshInput::read(source)))
            .ok()
            .and_then(Result::ok)
            .flatten();
        let loaded = preparing.elapsed();
        let refs = match &prepared {
            Some(mesh) => Some(mesh.references()),
            None => stage.reads.dependencies.as_ref().and_then(|cache| cache.get(source)),
        };
        if let Some(refs) = &refs {
            relocate_nif_references(&mut entry, refs, members, namespace);
        }
        let key = nif_job_ref_with_refs(
            &stage.stage_key, stage.mod_path, &entry, &stage.reads.source_roots, refs.as_ref(),
        ).key;
        let cx = context(key);
        let mut out = stage.convert(&self.reserved, &entry, prepared, cx.sink(), cx.by());
        out.entry_us += loaded.as_micros();
        Ok(out)
    }

    /// A written mesh with nothing to report. Skyrim materials and attached behaviors are shared across entries, so those always run.
    fn cacheable(&self, out: &NifJobOut) -> bool {
        self.reserved.artifacts.material_relative.is_none()
            && self.reserved.artifacts.attached_behaviors.is_none()
            && !self.stage.destructible.is_some_and(|cuts| cuts.wants(&vehicle_key(&self.reserved.entry)))
            && !self.stage.vehicles.is_some_and(|vehicles| {
                let entry = &self.reserved.entry;
                vehicles.wants(&vehicle_key(entry))
            })
            && out.sink_failures == 0
            && out.fixes.failures.is_empty()
            && matches!(&out.result, NifConversionResult::Written(report) if report.warnings.is_empty())
    }

    /// A hit counts as written; its dependencies are not captured, so MODT reads them from the file.
    fn cached(&self, _outputs: &[regen_core::Receipt]) -> Option<NifJobOut> {
        Some(NifJobOut {
            result: NifConversionResult::Written(ConvertFileReport::default()),
            dependencies: None,
            fixes: Fo76Fixes::default(),
            entry_us: 0,
            staging_us: 0,
            publication_us: 0,
            sink_us: 0,
            sink_failures: 0,
        })
    }
}

impl NifStage<'_> {
    fn entry_options(&self, entry: &NifEntry) -> ConvertFileOptions {
        let mut options = self.options.clone();
        options.movable_world_model = entry.movable_world_model;
        options.female_model = entry.female_model;
        if entry.creature_rig {
            options.skin_policy = nif_core_native::skin::LegacySkinPolicy::PreserveSourceRig;
        }
        options.asset_prefix = entry.asset_namespace.clone();
        if !self.native_starfield {
            options.material_namespace = entry.material_namespace.clone();
            options.material_namespace_paths = entry.material_namespace_paths.iter().cloned().collect();
        }
        options.asset_namespace_paths = entry.asset_namespace_paths.iter().cloned().collect();
        options.target_skeleton = entry.target_skeleton.clone().or(options.target_skeleton);
        options.cloth_companions = entry.cloth_companions.clone();
        options.weapon_role = entry.weapon_role.clone();
        options.strip_cloth = entry.strip_cloth;
        options.starfield_animation = entry.starfield_animation.clone();
        options.starfield_weapon_animation = entry.starfield_weapon_animation.clone();
        options.material_swaps = entry_material_swaps(&self.material_swaps, entry).to_vec();
        options
    }

    fn convert(
        &self, reserved: &ReservedNifEntry, entry: &NifEntry, prepared: Option<Fo76MeshInput<'_>>,
        sink: &regen_core::Sink, by: JobRef,
    ) -> NifJobOut {
        let entry_started = Instant::now();
        let mut out = NifJobOut {
            result: NifConversionResult::Failed { message: String::new(), report: None },
            dependencies: None,
            fixes: Fo76Fixes::default(),
            entry_us: 0,
            staging_us: 0,
            publication_us: 0,
            sink_us: 0,
            sink_failures: 0,
        };
        let entry_publication_lock = Mutex::new(());
        // Primary destinations are reserved before dispatch; only sidecar transactions can touch shared paths.
        let publication_lock = if !self.emit_first_person && !reserved.artifacts.cleanup_first_person && reserved.artifacts.material_relative.is_none() {
            &entry_publication_lock
        } else {
            &self.publication_lock
        };
        let source_path = entry.source_path.as_str();
        self.reporter.set_item(source_path.to_string());
        let mut options = self.entry_options(entry);
        options.emit_first_person |= reserved.artifacts.cleanup_first_person;
        let dst = nif_output_path(self.mod_path, entry);
        let mut final_dependencies = None;
        let result = match staged_destination_or_cleanup(
            &dst,
            self.bgsm_output_dir,
            &reserved.artifacts,
            self.ownership,
            publication_lock,
            |destination| {
                let started = Instant::now();
                let single_output = self.source_game == "fo76" && self.target_game == "fo4"
                    && !options.emit_first_person && reserved.artifacts.material_relative.is_none()
                    && reserved.artifacts.attached_behaviors.is_none();
                let staged = NifStaging::new(destination, single_output);
                out.staging_us += started.elapsed().as_micros();
                staged
            },
        ) {
            Ok(mut staged) => {
                let stage_skyrim_materials = self.source_game == "skyrimse" && self.bgsm_output_dir.is_some();
                let conversion_bgsm_output_dir = match &staged {
                    NifStaging::Bundle(bundle) if stage_skyrim_materials => Some(bundle.materials_root.as_path()),
                    _ => self.bgsm_output_dir,
                };
                let raw_result = match catch_unwind(AssertUnwindSafe(|| -> Result<ConvertFileReport, ConversionError> {
                    let src = Path::new(&entry.resolved_path);
                    if !source_vfs::exists(&src) {
                        return Err(ConversionError::Missing(format!("NIF not found: {}", entry.resolved_path)));
                    }
                    if let Some(input) = prepared {
                        input.convert(staged.path(), conversion_bgsm_output_dir, &options)
                    } else {
                        convert_nif_file(
                            src, staged.path(), self.source_game, self.target_game,
                            conversion_bgsm_output_dir, &options,
                        )
                    }
                    .map_err(|e| ConversionError::context(format!("{source_path}: {e}"), e))
                })) {
                    Ok(result) => result,
                    Err(payload) => Err(ConversionError::InvalidData(format!(
                        "native NIF converter panicked: {}",
                        panic_payload_to_string(&*payload)
                    ))),
                };
                let raw_result = raw_result.and_then(|report| {
                    apply_workshop_edits(report, staged.path(), entry)
                        .map_err(|error| ConversionError::context(format!("{source_path}: {error}"), error))
                });
                let raw_result = raw_result.and_then(|mut report| {
                    // A failed conversion wrote no staged NIF; staging behaviors onto it would mask the real error.
                    if let (Some(plan), NifStaging::Bundle(bundle)) = (&reserved.artifacts.attached_behaviors, &mut staged)
                        && report.errors.is_empty()
                        && source_vfs::is_file(&bundle.path)
                    {
                        let plan = plan.as_ref().map_err(Clone::clone)?;
                        report.final_dependencies = Some(plan.stage(bundle)?);
                        report.warnings.extend(plan.warnings());
                    }
                    Ok(report)
                });
                let raw_result = raw_result.map(|mut report| {
                    if self.fo76_fixes && report.supported && report.errors.is_empty()
                        && let Some(dependencies) = self.apply_fo76_fixes(&dst, staged.path(), &mut out.fixes)
                    {
                        report.final_dependencies = Some(dependencies);
                    }
                    report
                });
                let publication_started = Instant::now();
                let published = match staged {
                    NifStaging::Single(path) => publish_single_nif(path, raw_result, &dst, &reserved.artifacts, self.ownership),
                    NifStaging::Bundle(mut bundle) => publish_staged_result(
                        classify_convert_result(raw_result, source_vfs::is_file(&bundle.path)),
                        &mut bundle, &dst, if stage_skyrim_materials { self.bgsm_output_dir } else { None },
                        &reserved.artifacts, self.ownership, publication_lock,
                    ),
                };
                out.publication_us += publication_started.elapsed().as_micros();
                published
            }
            Err(message) => NifConversionResult::Failed { message: message.to_string(), report: None },
        };

        let sink_started = Instant::now();
        if let NifConversionResult::Written(report) = &result {
            final_dependencies = report.final_dependencies.clone().map(|dependencies| (dst.clone(), dependencies));
            let mut adopt = |path: &Path| {
                if outputs::adopt(sink, path, by).is_err() {
                    out.sink_failures += 1;
                }
            };
            if let Some(vehicles) = self.vehicles
                && let Err(error) = vehicles.capture(&vehicle_key(entry), &dst)
            {
                out.fixes.failures.push(error);
            }
            if let Some(destructible) = self.destructible
                && let Err(error) = destructible.capture(&vehicle_key(entry), &dst)
            {
                out.fixes.failures.push(error);
            }
            adopt(&dst);
            report.emitted_bgsms.iter().for_each(|path| adopt(Path::new(path)));
            report.emitted_textures.iter().for_each(|path| adopt(Path::new(path)));
            report.emitted_behaviors.iter().for_each(|path| adopt(Path::new(path)));
            if let Some(first_person) = &report.emitted_first_person {
                adopt(Path::new(first_person));
            }
        }
        out.sink_us += sink_started.elapsed().as_micros();
        out.entry_us += entry_started.elapsed().as_micros();
        out.result = result;
        out.dependencies = final_dependencies;
        out
    }

    /// The FO76 per-mesh fixes on the staged NIF. Returns the new dependencies when the mesh changed;
    /// a failed fix is a warning and the mesh still ships.
    fn apply_fo76_fixes(&self, destination: &Path, staged: &Path, fixes: &mut Fo76Fixes) -> Option<FinalNifDependencies> {
        use crate::phase::pipboy2000_nifs::{enable_fo4_screen_glow, replace_missing_effect_texture, rigidify_single_bone_skins};
        let fix = self.fo76_fix(destination)?;
        let mut dependencies = None;
        let mut step = |apply: &mut dyn FnMut(&mut NifFile) -> usize| -> Result<usize, ConversionError> {
            let mut nif = NifFile::load(staged).map_err(|e| ConversionError::context(format!("{}: {e}", destination.display()), e))?;
            let changed = apply(&mut nif);
            if changed > 0 {
                let bytes = outputs::save_nif(&mut nif, staged)?;
                dependencies = Some(FinalNifDependencies::capture(&nif, &bytes));
            }
            Ok(changed)
        };
        let failed = |error: String| format!("Pip-Boy 2000 mesh fix failed: {error}");
        match fix {
            Fo76Fix::PipBoyFirstPerson => {
                match step(&mut rigidify_single_bone_skins) {
                    Ok(count) => fixes.rigid_shapes += count,
                    Err(error) => fixes.failures.push(failed(error.to_string())),
                }
                if let Err(error) = step(&mut replace_missing_effect_texture) {
                    fixes.failures.push(failed(error.to_string()));
                }
            }
            Fo76Fix::PipBoyThirdPerson => match step(&mut |nif| usize::from(enable_fo4_screen_glow(nif))) {
                Ok(count) => fixes.screen_glow_fixed = count > 0,
                Err(error) => fixes.failures.push(failed(error.to_string())),
            },
            Fo76Fix::AnimObject => {
                fixes.anim_objects_scanned += 1;
                // An anim object that does not load or save is skipped silently.
                if step(&mut |nif| usize::from(strip_anim_object_root_trajectory(nif))).is_ok_and(|count| count > 0) {
                    fixes.anim_objects_normalized.push(
                        destination.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
                    );
                }
            }
        }
        dependencies
    }

    fn fo76_fix(&self, destination: &Path) -> Option<Fo76Fix> {
        let relative = destination.strip_prefix(self.data_root).ok()?.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        if relative == PIPBOY2000_FIRST_PERSON {
            Some(Fo76Fix::PipBoyFirstPerson)
        } else if relative == PIPBOY2000_THIRD_PERSON {
            Some(Fo76Fix::PipBoyThirdPerson)
        } else if relative.starts_with("meshes/")
            && destination.parent().and_then(Path::file_name).is_some_and(|name| name.eq_ignore_ascii_case("animobjects"))
        {
            Some(Fo76Fix::AnimObject)
        } else {
            None
        }
    }

    /// Bytes of an entry's input its job never decodes, for the job's estimate. 0 when the job decodes them anyway
    /// (first-person sibling, wire point, per-mesh fixes).
    fn serialized_bytes(&self, entry: &NifEntry, input_bytes: u64) -> u64 {
        // Below this the estimate is mostly its constant; the header is not worth a read.
        const WORTH_A_HEADER_READ: u64 = 512 * 1024;
        if !self.fo76_fixes
            || input_bytes < WORTH_A_HEADER_READ
            || self.emit_first_person
            || entry.workshop_wire_point.is_some()
            || self.fo76_fix(&nif_output_path(self.mod_path, entry)).is_some()
        {
            return 0;
        }
        NifFile::serialized_block_bytes(Path::new(&entry.resolved_path))
    }
}

enum Fo76Fix {
    PipBoyFirstPerson,
    PipBoyThirdPerson,
    AnimObject,
}

#[derive(Clone)]
struct NifEntry {
    source_path: String,
    movable_world_model: Option<bool>,
    resolved_path: String,
    output_subpath: Option<String>,
    asset_namespace: Option<String>,
    material_namespace: Option<String>,
    asset_namespace_paths: Vec<String>,
    material_namespace_paths: Vec<String>,
    weapon_role: Option<String>,
    target_skeleton: Option<PathBuf>,
    cloth_companions: Vec<PathBuf>,
    strip_cloth: bool,
    workshop_wire_point: Option<[f32; 3]>,
    starfield_animation: Option<SfAnimationSource>,
    starfield_weapon_animation: Option<String>,
    /// Worn by women only: fitted to FO4's female body, head and hands.
    female_model: bool,
    /// Worn by converted creatures only: it keeps the source skeleton's bones, which theirs has.
    creature_rig: bool,
}

struct ReservedNifEntry {
    entry: NifEntry,
    artifacts: EntryArtifactContext,
}

struct EntryArtifactContext {
    owner: usize,
    material_relative: Option<PathBuf>,
    cleanup_first_person: bool,
    attached_behaviors: Option<Result<attached_behaviors::AttachedBehaviorPlan, ConversionError>>,
}

#[derive(Debug, Hash, PartialEq, Eq)]
struct NifEntryIdentity {
    destination: String,
    resolved_path: String,
    asset_namespace: Option<String>,
    material_namespace: Option<String>,
    asset_namespace_paths: Vec<String>,
    material_namespace_paths: Vec<String>,
    weapon_role: Option<String>,
    target_skeleton: Option<String>,
    cloth_companions: Vec<String>,
    strip_cloth: bool,
    workshop_wire_point: Option<[u32; 3]>,
    starfield_animation: Option<SfAnimationSource>,
    starfield_weapon_animation: Option<String>,
}

fn nif_entry_identity(mod_path: &Path, entry: &NifEntry) -> NifEntryIdentity {
    let normalized_path = |value: &str| windows_destination_key(Path::new(value));
    NifEntryIdentity {
        destination: windows_destination_key(&nif_output_path(mod_path, entry)),
        resolved_path: normalized_path(&entry.resolved_path),
        asset_namespace: entry.asset_namespace.as_deref().map(normalized_path),
        material_namespace: entry.material_namespace.as_deref().map(normalized_path),
        asset_namespace_paths: entry
            .asset_namespace_paths
            .iter()
            .map(|value| normalized_path(value))
            .collect(),
        material_namespace_paths: entry
            .material_namespace_paths
            .iter()
            .map(|value| normalized_path(value))
            .collect(),
        weapon_role: entry.weapon_role.as_ref().map(|value| value.to_lowercase()),
        target_skeleton: entry.target_skeleton.as_deref().map(windows_destination_key),
        cloth_companions: {
            let mut paths: Vec<_> = entry
                .cloth_companions
                .iter()
                .map(|path| windows_destination_key(path))
                .collect();
            paths.sort();
            paths.dedup();
            paths
        },
        strip_cloth: entry.strip_cloth,
        workshop_wire_point: entry
            .workshop_wire_point
            .map(|point| point.map(f32::to_bits)),
        starfield_animation: entry.starfield_animation.clone(),
        starfield_weapon_animation: entry.starfield_weapon_animation.clone(),
    }
}

fn dedup_identical_nif_entries(mod_path: &Path, entries: Vec<NifEntry>) -> (Vec<NifEntry>, usize) {
    let mut seen = HashSet::new();
    let mut kept = Vec::with_capacity(entries.len());
    let mut duplicates = 0;
    for entry in entries {
        let key = nif_entry_identity(mod_path, &entry);
        if seen.insert(key) {
            kept.push(entry);
        } else {
            duplicates += 1;
        }
    }
    (kept, duplicates)
}

#[derive(Default)]
struct DestinationOwnership {
    owners: HashMap<String, usize>,
    /// Numeric material sidecars on disk when dispatch began: material dir key -> sidecar stem key -> file names.
    /// Listing the directory per NIF under the publication lock made the stage O(n^2) and serial. Sidecars
    /// written during the stage are reserved by other entries, so a pre-stage snapshot gives the same answer.
    sidecar_snapshot: Option<HashMap<String, HashMap<String, Vec<std::ffi::OsString>>>>,
}

impl DestinationOwnership {
    fn snapshot_material_sidecars<'a>(
        &mut self,
        material_relatives: impl IntoIterator<Item = &'a Path>,
        final_material_root: &Path,
    ) {
        let mut snapshot: HashMap<String, HashMap<String, Vec<std::ffi::OsString>>> = HashMap::new();
        for relative in material_relatives {
            let material_parent =
                final_material_root.join(relative.parent().unwrap_or_else(|| Path::new("")));
            let dir_key = windows_destination_key(&material_parent);
            if snapshot.contains_key(&dir_key) {
                continue;
            }
            if !source_vfs::exists(&material_parent) {
                snapshot.insert(dir_key, HashMap::new());
                continue;
            }
            // A dir that can't be listed stays out of the snapshot, so the live scan reports its error.
            let Ok(entries) = std::fs::read_dir(&material_parent) else {
                continue;
            };
            let mut by_stem: HashMap<String, Vec<std::ffi::OsString>> = HashMap::new();
            for entry in entries.flatten() {
                let name = entry.file_name();
                let path = Path::new(&name);
                let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default();
                if !extension.eq_ignore_ascii_case("bgsm") && !extension.eq_ignore_ascii_case("bgem") {
                    continue;
                }
                let Some((stem, shader_id)) = path.file_stem().and_then(|value| value.to_str()).and_then(|value| value.rsplit_once('_')) else {
                    continue;
                };
                if !shader_id.is_empty() && shader_id.bytes().all(|byte| byte.is_ascii_digit()) {
                    by_stem.entry(stem.to_lowercase()).or_default().push(name);
                }
            }
            snapshot.insert(dir_key, by_stem);
        }
        self.sidecar_snapshot = Some(snapshot);
    }

    fn material_sidecars(
        &self,
        material_relative: &Path,
        final_material_root: &Path,
    ) -> Result<Vec<PathBuf>, ConversionError> {
        let Some(stem) = material_relative.file_stem().and_then(|value| value.to_str()) else {
            return Ok(Vec::new());
        };
        let material_parent =
            final_material_root.join(material_relative.parent().unwrap_or_else(|| Path::new("")));
        let Some(by_stem) = self
            .sidecar_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.get(&windows_destination_key(&material_parent)))
        else {
            return discover_material_sidecars(material_relative, final_material_root);
        };
        let mut sidecars: Vec<PathBuf> = by_stem
            .get(&stem.to_lowercase())
            .into_iter()
            .flatten()
            .map(|name| material_parent.join(name))
            .filter(|path| source_vfs::is_file(&path))
            .collect();
        sidecars.sort_by_key(|path| windows_destination_key(path));
        Ok(sidecars)
    }

    fn owner(&self, path: &Path) -> Option<usize> {
        self.owners.get(&windows_destination_key(path)).copied()
    }

    fn is_owned_by(&self, owner: usize, path: &Path) -> bool {
        self.owner(path) == Some(owner)
    }

    fn can_remove(&self, owner: usize, path: &Path) -> bool {
        self.owner(path)
            .is_none_or(|reserved_owner| reserved_owner == owner)
    }
}

fn reserve_nif_entry_destinations(
    mod_path: &Path,
    entries: Vec<NifEntry>,
    source_game: &str,
    target_game: &str,
    emit_first_person: bool,
    final_material_root: Option<&Path>,
    source_material_root: Option<&Path>,
    material_swaps: &HashMap<String, Vec<MaterialSwap>>,
) -> (Vec<ReservedNifEntry>, DestinationOwnership, usize) {
    let cleanup_first_person = emit_first_person
        && target_game.eq_ignore_ascii_case("fo4")
        && !source_game.eq_ignore_ascii_case("skyrimse");
    let reserve_skyrim_materials =
        source_game.eq_ignore_ascii_case("skyrimse") && final_material_root.is_some();
    let skyrim_to_fo4 = source_game.eq_ignore_ascii_case("skyrimse") && target_game.eq_ignore_ascii_case("fo4");
    // Source parses run in parallel; the reservation stays in plan order.
    let prepared: Vec<_> = entries
        .par_iter()
        .map(|entry| {
            let destination = nif_output_path(mod_path, entry);
            let resolved = Path::new(&entry.resolved_path);
            let material_relative = reserve_skyrim_materials
                .then(|| skyrim_material_relative_path(resolved));
            let shield_pair = matches!(source_game, "skyrimse" | "oblivion") && target_game == "fo4";
            // One parse serves all three source reads.
            let source = (skyrim_to_fo4 || shield_pair || material_relative.is_some())
                .then(|| NifFile::load(resolved.to_path_buf()).ok())
                .flatten();
            let attached_behaviors = skyrim_to_fo4
                .then(|| source.as_ref().and_then(|nif| attached_behaviors::prepare(nif, resolved, &destination, mod_path)))
                .flatten();
            let shield = shield_pair && source.as_ref().is_some_and(nif_core_native::tes_shield::is_shield);
            let material_destinations = match (material_relative.as_deref(), final_material_root, source) {
                (Some(relative), Some(final_root), Some(source)) => {
                    let mut destinations = possible_skyrim_material_destinations(
                        resolved,
                        source,
                        relative,
                        final_root,
                        source_material_root,
                        entry.female_model,
                    );
                    destinations.extend(
                        entry_material_swaps(material_swaps, entry)
                            .iter()
                            .flat_map(|swap| [&swap.original, &swap.replacement])
                            .map(|material| final_root.join(material.replace('\\', "/"))),
                    );
                    destinations
                }
                _ => Vec::new(),
            };
            (destination, material_relative, attached_behaviors, material_destinations, cleanup_first_person || shield)
        })
        .collect();
    let mut ownership = DestinationOwnership::default();
    let mut kept = Vec::with_capacity(entries.len());
    let mut collisions = 0usize;
    for (owner, (entry, (destination, material_relative, attached_behaviors, material_destinations, cleanup_first_person))) in
        entries.into_iter().zip(prepared).enumerate()
    {
        let mut destinations = vec![destination.clone()];
        if let Some(Ok(plan)) = &attached_behaviors {
            destinations.extend(plan.destinations().cloned());
        }
        if cleanup_first_person {
            destinations.push(first_person_destination_path(&destination));
        }
        destinations.extend(material_destinations);
        let mut entry_keys = HashSet::new();
        destinations.retain(|path| entry_keys.insert(windows_destination_key(path)));
        if destinations
            .iter()
            .any(|path| ownership.owner(path).is_some())
        {
            collisions += 1;
            continue;
        }
        for path in destinations {
            ownership
                .owners
                .insert(windows_destination_key(&path), owner);
        }
        kept.push(ReservedNifEntry {
            entry,
            artifacts: EntryArtifactContext {
                owner,
                material_relative,
                cleanup_first_person,
                attached_behaviors,
            },
        });
    }
    (kept, ownership, collisions)
}

fn windows_destination_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn first_person_destination_path(destination: &Path) -> PathBuf {
    let stem = destination
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("converted");
    destination.with_file_name(format!("{stem}_1stPerson.nif"))
}

fn skyrim_material_relative_path(source_path: &Path) -> PathBuf {
    let components = source_path.components().collect::<Vec<_>>();
    let meshes_index = components.iter().rposition(|component| match component {
        std::path::Component::Normal(value) => {
            value.to_string_lossy().eq_ignore_ascii_case("meshes")
        }
        _ => false,
    });
    meshes_index
        .map(|index| components[index + 1..].iter().collect::<PathBuf>())
        .unwrap_or_else(|| {
            source_path
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("skyrim_static.nif"))
        })
}

fn possible_skyrim_material_destinations(
    resolved_source: &Path,
    source: NifFile,
    material_relative: &Path,
    final_material_root: &Path,
    source_material_root: Option<&Path>,
    female: bool,
) -> Vec<PathBuf> {
    let Ok(nif) = skyrim_material_source_nif(resolved_source, source) else {
        return Vec::new();
    };
    let parent = material_relative.parent().unwrap_or_else(|| Path::new(""));
    let stem = material_relative
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("skyrim_static");
    let added = source_material_root
        .map(|root| skyrim_naked_feet_material_names(&nif, resolved_source, root, female))
        .unwrap_or_default();
    nif.blocks
        .iter()
        .flat_map(|block| {
            skyrim_shader_sidecar_extensions(&block.type_name)
                .iter()
                .map(move |extension| format!("{}.{extension}", block.block_id))
        })
        .chain(added)
        .map(|name| final_material_root.join(parent).join(format!("{stem}_{name}")))
        .collect()
}

/// A girl's dress is left on the male body: the woman's would give it a chest.
fn mark_worn_models(entries: &mut [NifEntry], worn_models: &HashMap<String, crate::phase::gamebryo_nifs::LegacyWornModel>) {
    for entry in entries {
        let model = entry.output_subpath.as_deref().unwrap_or(&entry.source_path);
        let Some(worn) = worn_models.get(&crate::phase::gamebryo_nifs::model_key(model)) else { continue };
        entry.female_model = worn.female && !worn.child && !worn.creature;
        entry.creature_rig = worn.creature;
    }
}

/// The alternate-texture rows of the model `entry` writes, keyed as `gamebryo_nifs` keys them.
fn entry_material_swaps<'a>(material_swaps: &'a HashMap<String, Vec<MaterialSwap>>, entry: &NifEntry) -> &'a [MaterialSwap] {
    let model = entry.output_subpath.as_deref().unwrap_or(&entry.source_path);
    material_swaps.get(&crate::phase::gamebryo_nifs::model_key(model)).map_or(&[], Vec::as_slice)
}

/// A Skyrim lighting shader can publish an effect material too: glow-shader lighting blocks convert to BGEM.
fn skyrim_shader_sidecar_extensions(type_name: &str) -> &'static [&'static str] {
    match type_name {
        "BSLightingShaderProperty" => &["bgsm", "bgem"],
        "BSEffectShaderProperty" => &["bgem"],
        _ => &[],
    }
}

fn existing_nif_artifacts(
    destination: &Path,
    include_first_person: bool,
    material_scope: Option<(&Path, &Path)>,
) -> Result<Vec<PathBuf>, ConversionError> {
    let mut artifacts = vec![destination.to_path_buf()];
    if include_first_person {
        let first_person = first_person_destination_path(destination);
        if source_vfs::is_file(&first_person) {
            artifacts.push(first_person);
        }
    }
    if let Some((material_relative, final_root)) = material_scope {
        artifacts.extend(discover_material_sidecars(material_relative, final_root)?);
    }
    Ok(artifacts)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ExistingArtifactRegistration {
    sink_failures: u32,
    foreign_skipped: u32,
    unowned_stale_skipped: u32,
}

fn register_owned_existing_artifacts(
    artifacts: impl IntoIterator<Item = PathBuf>,
    context: &EntryArtifactContext,
    ownership: &DestinationOwnership,
    register: impl Fn(&Path) -> bool,
) -> ExistingArtifactRegistration {
    let mut outcome = ExistingArtifactRegistration::default();
    for artifact in artifacts {
        match ownership.owner(&artifact) {
            Some(owner) if owner == context.owner => {
                if !register(&artifact) {
                    outcome.sink_failures += 1;
                }
            }
            Some(_) => outcome.foreign_skipped += 1,
            // Numeric sidecars absent from preflight reservations are stale; they must not become first-wins BA2 entries.
            None => outcome.unowned_stale_skipped += 1,
        }
    }
    outcome
}

fn discover_material_sidecars(
    material_relative: &Path,
    final_material_root: &Path,
) -> Result<Vec<PathBuf>, ConversionError> {
    let Some(stem) = material_relative
        .file_stem()
        .and_then(|value| value.to_str())
    else {
        return Ok(Vec::new());
    };
    let material_parent =
        final_material_root.join(material_relative.parent().unwrap_or_else(|| Path::new("")));
    if !source_vfs::exists(&material_parent) {
        return Ok(Vec::new());
    }
    let prefix = format!("{}_", stem.to_lowercase());
    let entries = std::fs::read_dir(&material_parent).map_err(|error| {
        format!(
            "read material sidecars for {}: {error}",
            material_relative.display()
        )
    })?;
    let mut sidecars = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "read material sidecar entry for {}: {error}",
                material_relative.display()
            )
        })?;
        let path = entry.path();
        if !source_vfs::is_file(&path) {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if !extension.eq_ignore_ascii_case("bgsm") && !extension.eq_ignore_ascii_case("bgem") {
            continue;
        }
        let file_stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let Some(shader_id) = file_stem.strip_prefix(&prefix) else {
            continue;
        };
        if !shader_id.is_empty() && shader_id.bytes().all(|byte| byte.is_ascii_digit()) {
            sidecars.push(path);
        }
    }
    sidecars.sort_by_key(|path| windows_destination_key(path));
    Ok(sidecars)
}

/// Applies collision-relocation to the NIF work-list: members output under `<namespace>/` and get the namespaces
/// `nif_core` needs to rewrite their slots (mesh-only members excepted). Missing mesh members are appended.
#[cfg(test)]
fn apply_nif_relocation(
    entries: &mut Vec<NifEntry>,
    members: &std::collections::HashSet<String>,
    namespace: &str,
    source_dir: &Path,
) {
    apply_nif_relocation_with_dependencies(
        entries,
        members,
        &Default::default(),
        namespace,
        source_dir,
        &Default::default(),
    );
}

#[cfg(test)]
fn apply_nif_relocation_with_dependencies(
    entries: &mut Vec<NifEntry>,
    members: &std::collections::HashSet<String>,
    mesh_only_members: &std::collections::HashSet<String>,
    namespace: &str,
    source_dir: &Path,
    dependencies: &crate::relocation::NifDependencyCache,
) {
    plan_nif_relocation(entries, members, mesh_only_members, namespace, source_dir, dependencies, None);
}

fn plan_nif_relocation(
    entries: &mut Vec<NifEntry>,
    members: &std::collections::HashSet<String>,
    mesh_only_members: &std::collections::HashSet<String>,
    namespace: &str,
    source_dir: &Path,
    dependencies: &crate::relocation::NifDependencyCache,
    defer_unique_in: Option<&Path>,
) {
    if members.is_empty() || namespace.trim().is_empty() {
        return;
    }
    let member_key = |entry: &NifEntry| {
        let key = crate::relocation::member_key_for_source_path(&entry.source_path, source_dir);
        if !key.starts_with("meshes/") {
            format!("meshes/{key}")
        } else {
            key
        }
    };
    for entry in entries.iter_mut() {
        let key = member_key(entry);
        if members.contains(&key) {
            if !mesh_only_members.contains(&key) {
                entry.asset_namespace = Some(namespace.to_string());
                entry.material_namespace = Some(namespace.to_string());
            }
            if !entry.strip_cloth {
                let first_person_key = entry.output_subpath.as_deref().and_then(|output| {
                    let output = crate::relocation::normalize_rel(output);
                    let relative = output.strip_prefix("meshes/")?;
                    let namespace_prefix = format!("{}/", namespace.to_ascii_lowercase());
                    let relative = relative.strip_prefix(&namespace_prefix).unwrap_or(relative);
                    let original = relative.strip_prefix("firstperson/")?;
                    (format!("meshes/{original}") == key)
                        .then(|| format!("meshes/{relative}"))
                });
                entry.output_subpath = Some(crate::relocation::insert_namespace_after_root(
                    first_person_key.as_deref().unwrap_or(&key),
                    namespace,
                ));
            }
        }
    }
    let mut existing: std::collections::HashSet<String> = entries
        .iter()
        .filter(|entry| !entry.strip_cloth)
        .map(member_key)
        .collect();
    let mut sorted_members = members.iter().collect::<Vec<_>>();
    sorted_members.sort_unstable();
    for member in sorted_members {
        if !member.starts_with("meshes/") || existing.contains(member) {
            continue;
        }
        let abs = source_dir.join(member.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !source_vfs::is_file(&abs) {
            continue;
        }
        let slot_namespace = (!mesh_only_members.contains(member)).then(|| namespace.to_string());
        entries.push(NifEntry {
            source_path: member.clone(),
            resolved_path: abs.to_string_lossy().to_string(),
            output_subpath: Some(crate::relocation::insert_namespace_after_root(
                member, namespace,
            )),
            asset_namespace: slot_namespace.clone(),
            material_namespace: slot_namespace,
            asset_namespace_paths: Vec::new(),
            material_namespace_paths: Vec::new(),
            weapon_role: None,
            target_skeleton: None,
            cloth_companions: Vec::new(),
            strip_cloth: false,
            workshop_wire_point: None,
            movable_world_model: None,
            starfield_animation: None,
            starfield_weapon_animation: None,
            female_model: false,
            creature_rig: false,
        });
        existing.insert(member.clone());
    }
    // After the append, so appended mesh-only members get namespaced materials (keeps MSWP keys aligned).
    let repeated_destinations = defer_unique_in.map(|root| {
        let mut seen = HashSet::new();
        let mut repeated = HashSet::new();
        for entry in entries.iter() {
            let key = windows_destination_key(&nif_output_path(root, entry));
            if !seen.insert(key.clone()) {
                repeated.insert(key);
            }
        }
        (root, repeated)
    });
    entries.par_iter_mut().for_each(|entry| {
        if entry.material_namespace.is_some() && entry.asset_namespace.is_some() {
            return;
        }
        // Duplicate identities and ownership are decided before workers run. A missing resolved
        // path can also have relocation references under its canonical source key.
        if let Some((root, repeated)) = &repeated_destinations
            && !repeated.contains(&windows_destination_key(&nif_output_path(root, entry)))
            && source_vfs::is_file(&entry.resolved_path)
        {
            return;
        }
        if let Some(refs) = referenced_paths_for_entry(entry, source_dir, dependencies) {
            relocate_nif_references(entry, &refs, members, namespace);
        }
    });
}

fn relocate_nif_references(entry: &mut NifEntry, refs: &ReferencedAssetPaths, members: &HashSet<String>, namespace: &str) {
    if entry.material_namespace.is_some() && entry.asset_namespace.is_some() {
        return;
    }
    let relocated_materials: Vec<String> = refs
        .materials
        .iter()
        .map(|path| normalize_material_member(path))
        .filter(|path| members.contains(path))
        .collect();
    let relocated_textures: Vec<String> = refs
        .textures
        .iter()
        .map(|path| normalize_texture_member(path))
        .filter(|path| members.contains(path))
        .collect();
    if !relocated_materials.is_empty() {
        entry
            .material_namespace
            .get_or_insert_with(|| namespace.to_string());
        entry.material_namespace_paths = relocated_materials;
    }
    if !relocated_textures.is_empty() {
        entry
            .asset_namespace
            .get_or_insert_with(|| namespace.to_string());
        entry.asset_namespace_paths = relocated_textures;
    }
}

fn referenced_paths_for_entry(
    entry: &NifEntry,
    source_dir: &Path,
    dependencies: &crate::relocation::NifDependencyCache,
) -> Option<ReferencedAssetPaths> {
    let resolved = Path::new(&entry.resolved_path);
    let path = if source_vfs::is_file(&resolved) {
        resolved.to_path_buf()
    } else {
        let key = crate::relocation::member_key_for_source_path(&entry.source_path, source_dir);
        source_dir.join(key.replace('/', std::path::MAIN_SEPARATOR_STR))
    };
    dependencies.get(&path)
}

fn normalize_material_member(path: &str) -> String {
    let rel = crate::relocation::normalize_rel(path);
    if rel.is_empty() || rel.starts_with("materials/") {
        rel
    } else {
        format!("materials/{rel}")
    }
}

fn normalize_texture_member(path: &str) -> String {
    let rel = crate::relocation::normalize_rel(path);
    if rel.is_empty() || rel.starts_with("textures/") {
        rel
    } else {
        format!("textures/{rel}")
    }
}

/// Fold accumulator for the parallel conversion pass; keeps counters, not a Vec<NifResult>.
#[derive(Default)]
struct NifAgg {
    entry_us: u128,
    staging_us: u128,
    publication_us: u128,
    sink_us: u128,
    assets_written: u32,
    warnings: u32,
    report_warnings: u32,
    error_messages: Vec<String>,
    warning_messages: Vec<String>,
    timing_summary: TimingSummary,
    cancelled: bool,
    sink_failures: u32,
    /// NIFs deliberately left out of the output (no render geometry), per class.
    skipped: std::collections::BTreeMap<String, u32>,
}

enum NifConversionResult {
    Written(ConvertFileReport),
    Failed {
        message: String,
        report: Option<ConvertFileReport>,
    },
}

enum NifStaging {
    Single(tempfile::TempPath),
    Bundle(StagedNifDestination),
}

impl NifStaging {
    fn new(destination: &Path, single_output: bool) -> Result<Self, ConversionError> {
        // Windows may require backing up an existing read-only file before replacement.
        if !single_output || !matches!(std::fs::symlink_metadata(destination), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            return StagedNifDestination::new(destination).map(Self::Bundle);
        }
        let parent = destination.parent().ok_or_else(|| {
            ConversionError::InvalidData(format!("destination has no parent: {}", destination.display()))
        })?;
        let create = || tempfile::Builder::new().prefix(".modkit-nif-")
            .make_in(parent, |path| std::fs::File::create_new(path));
        let file = match create() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(parent)
                    .map_err(|error| ConversionError::context(format!("create NIF output directory: {error}"), error))?;
                create()
            }
            result => result,
        }.map_err(|error| ConversionError::context(format!("create staged NIF file: {error}"), error))?;
        Ok(Self::Single(file.into_temp_path()))
    }

    fn path(&self) -> &Path {
        match self {
            Self::Single(path) => path,
            Self::Bundle(bundle) => &bundle.path,
        }
    }
}

fn publish_single_nif(
    mut path: tempfile::TempPath, result: Result<ConvertFileReport, ConversionError>,
    destination: &Path, artifacts: &EntryArtifactContext, ownership: &DestinationOwnership,
) -> NifConversionResult {
    // The unique sibling is initially empty. Every successfully encoded FO4 NIF has a header.
    let written = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0);
    match classify_convert_result(result, written) {
        NifConversionResult::Written(report) if ownership.is_owned_by(artifacts.owner, destination) => {
            match std::fs::rename(&path, destination) {
                Ok(()) => {
                    path.disable_cleanup(true);
                    NifConversionResult::Written(report)
                }
                Err(error) => NifConversionResult::Failed {
                    message: format!("publish artifact {}: {error}", destination.display()),
                    report: Some(report),
                },
            }
        }
        NifConversionResult::Written(report) => NifConversionResult::Failed {
            message: format!("primary NIF destination is not owned by this entry: {}", destination.display()),
            report: Some(report),
        },
        NifConversionResult::Failed { mut message, report } => {
            if let Err(error) = remove_failed_outputs(destination, None, None, artifacts, ownership) {
                message.push_str(&format!("; stale output cleanup failed: {error}"));
            }
            NifConversionResult::Failed { message, report }
        }
    }
}

struct StagedNifDestination {
    directory: tempfile::TempDir,
    path: PathBuf,
    materials_root: PathBuf,
    attached_behaviors: Vec<ArtifactPublication>,
}

impl StagedNifDestination {
    fn new(destination: &Path) -> Result<Self, ConversionError> {
        let parent = destination
            .parent()
            .ok_or_else(|| ConversionError::InvalidData(format!("destination has no parent: {}", destination.display())))?;
        std::fs::create_dir_all(parent)
            .map_err(|error| ConversionError::context(format!("create NIF output directory: {error}"), error))?;
        let directory = tempfile::Builder::new()
            .prefix(".modkit-nif-")
            .tempdir_in(parent)
            .map_err(|error| ConversionError::context(format!("create staged NIF directory: {error}"), error))?;
        let file_name = destination
            .file_name()
            .ok_or_else(|| ConversionError::InvalidData(format!("destination has no file name: {}", destination.display())))?;
        let path = directory.path().join(file_name);
        let materials_root = directory.path().join("materials");
        Ok(Self {
            directory,
            path,
            materials_root,
            attached_behaviors: Vec::new(),
        })
    }
}

#[derive(Debug)]
struct ArtifactPublication {
    staged: PathBuf,
    destination: PathBuf,
}

struct ArtifactPlan {
    publications: Vec<ArtifactPublication>,
    stale_removals: Vec<PathBuf>,
    material_destinations: Option<Vec<String>>,
    first_person_destination: Option<String>,
    behavior_destinations: Vec<String>,
}

struct PublishedArtifact {
    destination: PathBuf,
    backup: Option<PathBuf>,
}

struct ArtifactTransactionError {
    message: String,
    preserve_staging: bool,
}

fn classify_convert_result(
    result: Result<ConvertFileReport, ConversionError>,
    destination_written: bool,
) -> NifConversionResult {
    let report = match result {
        Ok(report) => report,
        Err(message) => {
            return NifConversionResult::Failed {
                message: message.to_string(),
                report: None,
            };
        }
    };
    if !report.errors.is_empty() {
        return NifConversionResult::Failed {
            message: report.errors.join("; "),
            report: Some(report),
        };
    }
    if !report.supported {
        return NifConversionResult::Failed {
            message: "converter reported unsupported input".to_string(),
            report: Some(report),
        };
    }
    if !destination_written {
        return NifConversionResult::Failed {
            message: "converter reported success but wrote no destination NIF".to_string(),
            report: Some(report),
        };
    }
    NifConversionResult::Written(report)
}

fn publish_staged_result(
    result: NifConversionResult,
    staged: &mut StagedNifDestination,
    destination: &Path,
    final_material_root: Option<&Path>,
    artifacts: &EntryArtifactContext,
    ownership: &DestinationOwnership,
    publication_lock: &Mutex<()>,
) -> NifConversionResult {
    let _publication_guard = match publication_lock.lock() {
        Ok(guard) => guard,
        Err(_) => {
            cleanup_staged_artifacts(staged);
            return NifConversionResult::Failed {
                message: "NIF artifact publication lock is poisoned".to_string(),
                report: None,
            };
        }
    };
    let mut report = match result {
        NifConversionResult::Written(report) => report,
        NifConversionResult::Failed {
            mut message,
            report,
        } => {
            if let Err(cleanup_error) = remove_failed_outputs(
                destination,
                Some(staged),
                final_material_root,
                artifacts,
                ownership,
            ) {
                message.push_str("; stale output cleanup failed: ");
                message.push_str(&cleanup_error.to_string());
            }
            cleanup_staged_artifacts(staged);
            return NifConversionResult::Failed { message, report };
        }
    };

    let plan = match build_artifact_plan(
        &report,
        staged,
        destination,
        final_material_root,
        artifacts,
        ownership,
    ) {
        Ok(plan) => plan,
        Err(error) => {
            let mut message = error.to_string();
            if let Err(cleanup_error) = remove_failed_outputs(
                destination,
                Some(staged),
                final_material_root,
                artifacts,
                ownership,
            ) {
                message.push_str("; stale output cleanup failed: ");
                message.push_str(&cleanup_error.to_string());
            }
            cleanup_staged_artifacts(staged);
            return NifConversionResult::Failed {
                message: message.to_string(),
                report: Some(report),
            };
        }
    };
    if let Err(error) = publish_artifact_transaction(
        &plan.publications,
        &plan.stale_removals,
        &staged.directory.path().join("backups"),
    ) {
        let message = if error.preserve_staging {
            let recovery = preserve_recovery_directory(staged);
            format!(
                "{}; recovery artifacts preserved at {}",
                error.message,
                recovery.display()
            )
        } else {
            cleanup_staged_artifacts(staged);
            error.message
        };
        return NifConversionResult::Failed {
            message,
            report: Some(report),
        };
    }
    if let Some(material_destinations) = plan.material_destinations {
        report.emitted_bgsms = material_destinations;
    }
    report.emitted_first_person = plan.first_person_destination;
    report.emitted_behaviors = plan.behavior_destinations;
    NifConversionResult::Written(report)
}

fn build_artifact_plan(
    report: &ConvertFileReport,
    staged: &StagedNifDestination,
    destination: &Path,
    final_material_root: Option<&Path>,
    artifacts: &EntryArtifactContext,
    ownership: &DestinationOwnership,
) -> Result<ArtifactPlan, ConversionError> {
    let (mut publications, material_destinations) = match final_material_root {
        Some(final_root) => {
            let (publications, destinations) =
                validate_staged_materials(report, &staged.materials_root, final_root)?;
            (publications, Some(destinations))
        }
        None => (Vec::new(), None),
    };

    let first_person_destination = plan_first_person_publication(
        report,
        staged.directory.path(),
        destination,
        &mut publications,
    )?;
    let behavior_destinations = staged.attached_behaviors.iter().map(|artifact| artifact.destination.to_string_lossy().into_owned()).collect();
    publications.extend(staged.attached_behaviors.iter().map(|artifact| ArtifactPublication {
        staged: artifact.staged.clone(),
        destination: artifact.destination.clone(),
    }));
    for publication in &publications {
        if !ownership.is_owned_by(artifacts.owner, &publication.destination) {
            return Err(ConversionError::InvalidData(format!(
                "converter produced an unreserved or foreign-owned artifact destination: {}",
                publication.destination.display()
            )));
        }
    }
    let kept_destinations: HashSet<String> = publications
        .iter()
        .map(|publication| windows_destination_key(&publication.destination))
        .collect();
    let mut stale_removals = Vec::new();
    if let (Some(relative), Some(final_root)) =
        (artifacts.material_relative.as_deref(), final_material_root)
    {
        for existing in ownership.material_sidecars(relative, final_root)? {
            if !kept_destinations.contains(&windows_destination_key(&existing)) {
                if ownership.can_remove(artifacts.owner, &existing) {
                    stale_removals.push(existing);
                }
            }
        }
    }
    if artifacts.cleanup_first_person {
        let first_person = first_person_destination_path(destination);
        if source_vfs::is_file(&first_person)
            && !kept_destinations.contains(&windows_destination_key(&first_person))
            && ownership.can_remove(artifacts.owner, &first_person)
        {
            stale_removals.push(first_person);
        }
    }
    if !ownership.is_owned_by(artifacts.owner, destination) {
        return Err(ConversionError::InvalidData(format!(
            "primary NIF destination is not owned by this entry: {}",
            destination.display()
        )));
    }
    publications.push(ArtifactPublication {
        staged: staged.path.clone(),
        destination: destination.to_path_buf(),
    });
    Ok(ArtifactPlan {
        publications,
        stale_removals,
        material_destinations,
        first_person_destination,
        behavior_destinations,
    })
}

fn validate_staged_materials(
    report: &ConvertFileReport,
    staged_root: &Path,
    final_root: &Path,
) -> Result<(Vec<ArtifactPublication>, Vec<String>), ConversionError> {
    let actual_files = collect_staged_files(staged_root)?;
    let actual_set: HashSet<PathBuf> = actual_files.into_iter().collect();
    let mut reported_set = HashSet::new();
    let mut publications = Vec::with_capacity(report.emitted_bgsms.len());
    let mut destinations = Vec::with_capacity(report.emitted_bgsms.len());

    for emitted in &report.emitted_bgsms {
        let staged_path = PathBuf::from(emitted);
        let relative = staged_path.strip_prefix(staged_root).map_err(|_| {
            format!(
                "converter reported material outside staged root: {}",
                staged_path.display()
            )
        })?;
        if relative.as_os_str().is_empty()
            || relative.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Err(ConversionError::InvalidData(format!(
                "converter reported invalid staged material path: {}",
                staged_path.display()
            )));
        }
        let extension = staged_path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if !extension.eq_ignore_ascii_case("bgsm") && !extension.eq_ignore_ascii_case("bgem") {
            return Err(ConversionError::Unsupported(format!(
                "converter reported unsupported staged material artifact: {}",
                staged_path.display()
            )));
        }
        if !source_vfs::is_file(&staged_path) {
            return Err(ConversionError::Missing(format!(
                "converter reported missing staged material: {}",
                staged_path.display()
            )));
        }
        if !reported_set.insert(staged_path.clone()) {
            return Err(ConversionError::Conflict(format!(
                "converter reported duplicate staged material: {}",
                staged_path.display()
            )));
        }
        let final_path = final_root.join(relative);
        publications.push(ArtifactPublication {
            staged: staged_path,
            destination: final_path.clone(),
        });
        destinations.push(final_path.to_string_lossy().into_owned());
    }

    if actual_set != reported_set {
        let unreported = actual_set
            .difference(&reported_set)
            .next()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "unknown material artifact".to_string());
        return Err(ConversionError::InvalidData(format!(
            "staged material artifact was not reported by converter: {unreported}"
        )));
    }
    Ok((publications, destinations))
}

fn collect_staged_files(root: &Path) -> Result<Vec<PathBuf>, ConversionError> {
    if !source_vfs::exists(&root) {
        return Ok(Vec::new());
    }
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        let entries = std::fs::read_dir(&directory).map_err(|error| {
            format!(
                "read staged material directory {}: {error}",
                directory.display()
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                format!(
                    "read staged material entry in {}: {error}",
                    directory.display()
                )
            })?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| ConversionError::context(format!("inspect staged material {}: {error}", path.display()), error))?;
            if file_type.is_dir() {
                pending.push(path);
            } else if file_type.is_file() {
                files.push(path);
            } else {
                return Err(ConversionError::Unsupported(format!(
                    "unsupported staged material artifact: {}",
                    path.display()
                )));
            }
        }
    }
    Ok(files)
}

fn plan_first_person_publication(
    report: &ConvertFileReport,
    staged_root: &Path,
    destination: &Path,
    publications: &mut Vec<ArtifactPublication>,
) -> Result<Option<String>, ConversionError> {
    let Some(staged_value) = report.emitted_first_person.clone() else {
        return Ok(None);
    };
    let staged_path = PathBuf::from(&staged_value);
    if !staged_path.starts_with(staged_root) || !source_vfs::is_file(&staged_path) {
        return Err(ConversionError::Missing(format!(
            "first-person NIF output is missing or outside staged root: {}",
            staged_path.display()
        )));
    }
    let Some(file_name) = staged_path.file_name() else {
        return Err(ConversionError::InvalidData("first-person NIF output has no file name".to_string()));
    };
    let Some(parent) = destination.parent() else {
        return Err(ConversionError::InvalidData("first-person NIF destination has no parent".to_string()));
    };
    let published = parent.join(file_name);
    publications.push(ArtifactPublication {
        staged: staged_path,
        destination: published.clone(),
    });
    Ok(Some(published.to_string_lossy().into_owned()))
}

fn publish_artifact_transaction(
    publications: &[ArtifactPublication],
    stale_removals: &[PathBuf],
    backup_root: &Path,
) -> Result<(), ArtifactTransactionError> {
    for publication in publications {
        if !source_vfs::is_file(&publication.staged) {
            return Err(ArtifactTransactionError {
                message: format!(
                    "staged artifact is missing: {}",
                    publication.staged.display()
                ),
                preserve_staging: false,
            });
        }
        let parent = publication
            .destination
            .parent()
            .ok_or_else(|| ArtifactTransactionError {
                message: format!(
                    "artifact destination has no parent: {}",
                    publication.destination.display()
                ),
                preserve_staging: false,
            })?;
        std::fs::create_dir_all(parent).map_err(|error| ArtifactTransactionError {
            message: format!(
                "create artifact output directory {}: {error}",
                parent.display()
            ),
            preserve_staging: false,
        })?;
    }

    let mut published = Vec::with_capacity(publications.len() + stale_removals.len());
    let mut backup_index = 0usize;
    let mut stage_backup = |destination: &Path, kind: &str| -> Result<PathBuf, String> {
        if backup_index == 0 {
            std::fs::create_dir_all(backup_root)
                .map_err(|error| format!("create artifact backup directory: {error}"))?;
        }
        let backup = backup_root.join(format!("{backup_index}.backup"));
        std::fs::rename(destination, &backup)
            .map_err(|error| format!("stage {kind} artifact {}: {error}", destination.display()))?;
        backup_index += 1;
        Ok(backup)
    };
    for destination in stale_removals {
        if !source_vfs::exists(&destination) {
            continue;
        }
        if !source_vfs::is_file(&destination) {
            let rollback = rollback_artifacts(&mut published);
            return Err(transaction_error(
                format!("stale artifact is not a file: {}", destination.display()),
                None,
                rollback,
            ));
        }
        let backup = stage_backup(destination, "stale")
            .map_err(|message| transaction_error(message, None, rollback_artifacts(&mut published)))?;
        published.push(PublishedArtifact {
            destination: destination.clone(),
            backup: Some(backup),
        });
    }
    for publication in publications {
        let backup = if source_vfs::is_file(&publication.destination) {
            Some(stage_backup(&publication.destination, "previous")
                .map_err(|message| transaction_error(message, None, rollback_artifacts(&mut published)))?)
        } else {
            None
        };

        if let Err(error) = std::fs::rename(&publication.staged, &publication.destination) {
            let restore = backup
                .as_ref()
                .map(|backup| restore_backup(backup, &publication.destination));
            let rollback = rollback_artifacts(&mut published);
            return Err(transaction_error(
                format!(
                    "publish artifact {}: {error}",
                    publication.destination.display()
                ),
                restore,
                rollback,
            ));
        }
        published.push(PublishedArtifact {
            destination: publication.destination.clone(),
            backup,
        });
    }
    Ok(())
}

fn restore_backup(backup: &Path, destination: &Path) -> Result<(), ConversionError> {
    (std::fs::rename(backup, destination).map_err(|error| {
        format!(
            "restore current artifact {} from {}: {error}",
            destination.display(),
            backup.display()
        )
    })).map_err(ConversionError::external)
}

fn rollback_artifacts(published: &mut Vec<PublishedArtifact>) -> Result<(), ConversionError> {
    let mut errors = Vec::new();
    while let Some(artifact) = published.pop() {
        if let Err(error) = std::fs::remove_file(&artifact.destination) {
            if error.kind() != std::io::ErrorKind::NotFound {
                errors.push(format!(
                    "remove {}: {error}",
                    artifact.destination.display()
                ));
            }
        }
        if let Some(backup) = artifact.backup
            && let Err(error) = std::fs::rename(&backup, &artifact.destination)
        {
            errors.push(format!(
                "restore {}: {error}",
                artifact.destination.display()
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err((errors.join("; ")).into())
    }
}

fn transaction_error(
    mut message: String,
    current_restore: Option<Result<(), ConversionError>>,
    rollback: Result<(), ConversionError>,
) -> ArtifactTransactionError {
    let mut preserve_staging = false;
    if let Some(Err(error)) = current_restore {
        preserve_staging = true;
        message.push_str("; ");
        message.push_str(&error.to_string());
    }
    if let Err(error) = rollback {
        preserve_staging = true;
        message.push_str("; rollback failed: ");
        message.push_str(&error.to_string());
    }
    ArtifactTransactionError {
        message,
        preserve_staging,
    }
}

fn cleanup_staged_artifacts(staged: &StagedNifDestination) {
    let _ = std::fs::remove_dir_all(staged.directory.path());
}

fn preserve_recovery_directory(staged: &mut StagedNifDestination) -> PathBuf {
    staged.directory.disable_cleanup(true);
    staged.directory.path().to_path_buf()
}

fn staged_destination_or_cleanup<F>(
    destination: &Path,
    final_material_root: Option<&Path>,
    artifacts: &EntryArtifactContext,
    ownership: &DestinationOwnership,
    publication_lock: &Mutex<()>,
    create: F,
) -> Result<NifStaging, ConversionError>
where
    F: FnOnce(&Path) -> Result<NifStaging, ConversionError>,
{
    match create(destination) {
        Ok(staged) => Ok(staged),
        Err(error) => {
            let mut message = error.to_string();
            if let Err(cleanup_error) = cleanup_after_staging_init_failure(
                destination,
                final_material_root,
                artifacts,
                ownership,
                publication_lock,
            ) {
                message.push_str("; stale output cleanup failed: ");
                message.push_str(&cleanup_error.to_string());
            }
            Err((message).into())
        }
    }
}

fn cleanup_after_staging_init_failure(
    destination: &Path,
    final_material_root: Option<&Path>,
    artifacts: &EntryArtifactContext,
    ownership: &DestinationOwnership,
    publication_lock: &Mutex<()>,
) -> Result<(), ConversionError> {
    let _publication_guard = publication_lock
        .lock()
        .map_err(|_| ConversionError::InvalidData("NIF artifact publication lock is poisoned".to_string()))?;
    remove_failed_outputs(destination, None, final_material_root, artifacts, ownership)
}

fn remove_failed_outputs(
    destination: &Path,
    staged: Option<&StagedNifDestination>,
    final_material_root: Option<&Path>,
    artifacts: &EntryArtifactContext,
    ownership: &DestinationOwnership,
) -> Result<(), ConversionError> {
    let mut outputs = vec![destination.to_path_buf()];
    if let Some(Ok(plan)) = &artifacts.attached_behaviors {
        outputs.extend(plan.destinations().cloned());
    }
    if artifacts.cleanup_first_person {
        outputs.push(first_person_destination_path(destination));
    }
    if let (Some(relative), Some(final_root)) =
        (artifacts.material_relative.as_deref(), final_material_root)
    {
        outputs.extend(ownership.material_sidecars(relative, final_root)?);
        let staged_material_root = staged.map(|staged| staged.materials_root.as_path());
        for staged_file in staged_material_root
            .map(collect_staged_files)
            .transpose()?
            .unwrap_or_default()
        {
            let extension = staged_file
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default();
            if !extension.eq_ignore_ascii_case("bgsm") && !extension.eq_ignore_ascii_case("bgem") {
                continue;
            }
            if let Some(staged_root) = staged_material_root
                && let Ok(relative) = staged_file.strip_prefix(staged_root)
            {
                outputs.push(final_root.join(relative));
            }
        }
    }
    let mut seen = HashSet::new();
    let mut errors = Vec::new();
    for output in outputs {
        if !seen.insert(windows_destination_key(&output)) {
            continue;
        }
        if !ownership.can_remove(artifacts.owner, &output) {
            continue;
        }
        if let Err(error) = std::fs::remove_file(&output)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            errors.push(format!("remove {}: {error}", output.display()));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err((errors.join("; ")).into())
    }
}

impl NifAgg {
    fn add(&mut self, source_path: String, result: NifConversionResult) {
        match result {
            NifConversionResult::Written(report) => {
                self.assets_written += 1;
                self.timing_summary.add(&source_path, &report);
                self.add_report_warnings(&source_path, &report);
            }
            NifConversionResult::Failed { ref message, .. } if let Some(class) = no_render_geometry_class(message) => {
                *self.skipped.entry(class.to_string()).or_default() += 1;
            }
            NifConversionResult::Failed { message, report } => {
                self.error_messages
                    .push(format!("convert_nifs failed {source_path}: {message}"));
                self.warnings += 1;
                if let Some(report) = report {
                    self.timing_summary.add(&source_path, &report);
                    self.add_report_warnings(&source_path, &report);
                }
            }
        }
    }

    fn add_report_warnings(&mut self, source_path: &str, report: &ConvertFileReport) {
        for warning in &report.warnings {
            self.warning_messages
                .push(nif_report_warning_message(source_path, warning));
            self.report_warnings += 1;
        }
    }
}

fn no_render_geometry_class(message: &str) -> Option<&str> {
    let (_, rest) = message.split_once(nif_core_native::sf_convert::NO_RENDER_GEOMETRY)?;
    rest.trim().strip_prefix('(')?.strip_suffix(')')
}

fn nif_report_warning_message(source_path: &str, warning: &str) -> String {
    if is_havok_or_collision_warning(warning) {
        format!("NIF Havok/collision warning {source_path}: {warning}")
    } else {
        format!("NIF warning {source_path}: {warning}")
    }
}

fn is_havok_or_collision_warning(warning: &str) -> bool {
    let lower = warning.to_ascii_lowercase();
    lower.contains("havok")
        || lower.contains("bhk")
        || lower.contains("hknp")
        || lower.contains("collision")
}

#[derive(Default)]
struct TimingSummary {
    file_count: u32,
    total_file_ms: f64,
    by_step_ms: HashMap<String, f64>,
    slowest: Vec<SlowNifTiming>,
}

struct SlowNifTiming {
    elapsed_ms: f64,
    source_path: String,
}

impl TimingSummary {
    fn add(&mut self, source_path: &str, report: &ConvertFileReport) {
        if report.timings_ms.is_empty() {
            return;
        }

        self.file_count += 1;
        let mut file_total_ms = 0.0;
        for (step, elapsed_ms) in &report.timings_ms {
            if step == "total" {
                file_total_ms = *elapsed_ms;
            } else {
                *self.by_step_ms.entry(step.clone()).or_insert(0.0) += *elapsed_ms;
            }
        }
        if file_total_ms == 0.0 {
            file_total_ms = report
                .timings_ms
                .iter()
                .filter(|(step, _)| step != "total")
                .map(|(_, elapsed_ms)| *elapsed_ms)
                .sum();
        }
        self.total_file_ms += file_total_ms;
        self.slowest.push(SlowNifTiming {
            elapsed_ms: file_total_ms,
            source_path: source_path.to_string(),
        });
        self.slowest
            .sort_by(|left, right| right.elapsed_ms.total_cmp(&left.elapsed_ms));
        self.slowest.truncate(5);
    }

    fn log_messages(&self) -> Vec<String> {
        if self.file_count == 0 {
            return Vec::new();
        }

        let avg_ms = self.total_file_ms / f64::from(self.file_count);
        let mut step_totals: Vec<_> = self.by_step_ms.iter().collect();
        step_totals.sort_by(|left, right| right.1.total_cmp(left.1).then_with(|| left.0.cmp(right.0)));
        let step_text = step_totals
            .into_iter()
            .take(12)
            .map(|(step, elapsed_ms)| format!("{step}={elapsed_ms:.0}ms"))
            .collect::<Vec<_>>()
            .join(", ");

        let mut messages = vec![format!(
            "convert_nifs timings: files={}, total_file_ms={:.0}, avg_file_ms={avg_ms:.1}, steps=[{step_text}]",
            self.file_count, self.total_file_ms
        )];
        let slowest_text = self
            .slowest
            .iter()
            .map(|timing| format!("{:.0}ms {}", timing.elapsed_ms, timing.source_path))
            .collect::<Vec<_>>()
            .join("; ");
        if !slowest_text.is_empty() {
            messages.push(format!("convert_nifs slowest: {slowest_text}"));
        }
        messages
    }
}

fn parse_nif_entries(p: &JsonValue) -> Result<Vec<NifEntry>, PhaseError> {
    let arr = p
        .get("nif_paths")
        .and_then(|v| v.as_array())
        .ok_or_else(|| PhaseError::BadParams("missing nif_paths array".into()))?;

    arr.iter()
        .enumerate()
        .map(|(i, entry)| {
            let source_path = entry["source_path"]
                .as_str()
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "nif_paths[{i}].source_path missing or not a string"
                    ))
                })?
                .to_string();
            let resolved_path = entry["resolved_path"]
                .as_str()
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "nif_paths[{i}].resolved_path missing or not a string"
                    ))
                })?
                .to_string();
            let weapon_role = entry
                .get("weapon_role")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let target_skeleton = entry.get("target_skeleton").and_then(|v| v.as_str())
                .filter(|s| !s.is_empty()).map(PathBuf::from);
            let cloth_companions = parse_string_list(
                entry.get("cloth_companions"), &format!("nif_paths[{i}].cloth_companions"),
            )?.into_iter().map(PathBuf::from).collect();
            let output_subpath = entry
                .get("output_subpath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let strip_cloth = entry
                .get("strip_cloth")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let workshop_wire_point = parse_workshop_wire_point(
                entry.get("workshop_wire_point"),
                &format!("nif_paths[{i}].workshop_wire_point"),
            )?;
            let asset_namespace = entry
                .get("asset_namespace")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let material_namespace = entry
                .get("material_namespace")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let asset_namespace_paths = parse_string_list(
                entry.get("asset_namespace_paths"),
                &format!("nif_paths[{i}].asset_namespace_paths"),
            )?;
            let material_namespace_paths = parse_string_list(
                entry.get("material_namespace_paths"),
                &format!("nif_paths[{i}].material_namespace_paths"),
            )?;
            let starfield_animation = entry.get("starfield_animation").and_then(|graph| {
                let path = |key: &str| graph.get(key).and_then(JsonValue::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                let open_close = graph.get("open_close").and_then(JsonValue::as_bool) == Some(true);
                Some(SfAnimationSource { rig: path("rig")?, animations: path("animations")?, open_close })
            });
            Ok(NifEntry {
                source_path,
                movable_world_model: entry.get("movable_world_model").and_then(JsonValue::as_bool),
                resolved_path,
                output_subpath,
                asset_namespace,
                material_namespace,
                asset_namespace_paths,
                material_namespace_paths,
                weapon_role,
                target_skeleton,
                cloth_companions,
                strip_cloth,
                workshop_wire_point,
                starfield_animation,
                starfield_weapon_animation: entry.get("starfield_weapon_animation").and_then(JsonValue::as_str).filter(|s| !s.is_empty()).map(str::to_string),
                female_model: false,
                creature_rig: false,
            })
        })
        .collect()
}

fn parse_workshop_wire_point(
    value: Option<&JsonValue>,
    field: &str,
) -> Result<Option<[f32; 3]>, PhaseError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(items) = value.as_array() else {
        return Err(PhaseError::BadParams(format!(
            "{field} must be an array of three finite numbers"
        )));
    };
    if items.len() != 3 {
        return Err(PhaseError::BadParams(format!(
            "{field} must contain exactly three numbers"
        )));
    }
    let mut point = [0.0; 3];
    for (index, item) in items.iter().enumerate() {
        let Some(number) = item.as_f64() else {
            return Err(PhaseError::BadParams(format!(
                "{field}[{index}] must be a number"
            )));
        };
        let number = number as f32;
        if !number.is_finite() {
            return Err(PhaseError::BadParams(format!(
                "{field}[{index}] must be finite"
            )));
        }
        point[index] = number;
    }
    Ok(Some(point))
}

fn apply_workshop_edits(
    report: ConvertFileReport,
    path: &Path,
    entry: &NifEntry,
) -> Result<ConvertFileReport, ConversionError> {
    // A rejected conversion writes no staged NIF; editing it would mask the converter's error.
    if !report.supported || !report.errors.is_empty() {
        return Ok(report);
    }
    if let Some(point) = entry.workshop_wire_point {
        apply_workshop_wire_point(path, point)?;
    }
    Ok(report)
}

fn apply_workshop_wire_point(path: &Path, point: [f32; 3]) -> Result<bool, ConversionError> {
    let mut nif =
        NifFile::load(path).map_err(|error| ConversionError::context(format!("could not load converted NIF: {error}"), error))?;
    if has_parent_connect_point(&nif, WORKSHOP_WIRE_POINT_NAME) {
        return Ok(false);
    }
    let changed = upsert_parent_connect_point_translation(&mut nif, WORKSHOP_WIRE_POINT_NAME, point);
    if changed {
        nif.save(Some(path.to_path_buf()))
            .map_err(|error| ConversionError::context(format!("could not save workshop wire point: {error}"), error))?;
    }
    Ok(changed)
}

const WORKSHOP_WIRE_POINT_NAME: &str = "P-WS-Snap";

/// Some FO76 meshes author their own wire attach point; it must survive conversion untouched.
fn has_parent_connect_point(nif: &NifFile, point_name: &str) -> bool {
    nif.blocks
        .iter()
        .filter(|block| block.type_name == "BSConnectPoint::Parents")
        .filter_map(|block| match block.get_field("Connect Points") {
            Some(NifValue::Array(points)) => Some(points),
            _ => None,
        })
        .flatten()
        .any(|point| {
            matches!(
                point,
                NifValue::Struct(fields)
                    if matches!(
                        fields.get("Name"),
                        Some(NifValue::String(name)) if name.eq_ignore_ascii_case(point_name)
                    )
            )
        })
}

fn parse_string_list(value: Option<&JsonValue>, field: &str) -> Result<Vec<String>, PhaseError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(PhaseError::BadParams(format!("{field} must be an array")));
    };
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(PhaseError::BadParams(format!(
                "{field}[{index}] missing or not a string"
            )));
        };
        if !text.is_empty() {
            out.push(text.to_string());
        }
    }
    Ok(out)
}

pub(crate) fn parse_addon_index_map(p: &JsonValue) -> Result<HashMap<i64, i64>, PhaseError> {
    let Some(obj) = p.get("addon_index_map").and_then(|v| v.as_object()) else {
        return Ok(HashMap::new());
    };
    obj.iter()
        .map(|(k, v)| {
            let key: i64 = k.parse().map_err(|_| {
                PhaseError::BadParams(format!("addon_index_map key not integer: {k}"))
            })?;
            let val: i64 = v.as_i64().ok_or_else(|| {
                PhaseError::BadParams(format!("addon_index_map[{k}] not integer"))
            })?;
            Ok((key, val))
        })
        .collect()
}

fn parse_conversion_workers(p: &JsonValue, fallback: Option<usize>) -> Option<usize> {
    p.get("conversion_workers")
        .and_then(|v| v.as_u64())
        .and_then(|v| usize::try_from(v).ok())
        .filter(|workers| *workers > 0)
        .or_else(|| fallback.filter(|workers| *workers > 0))
}

/// The output path inside the mod directory: `mod_path/data/Meshes/<relative>`. A leading `Data/` or `Meshes/`
/// segment of `source_path` is normalized away.
fn nif_output_path(mod_path: &Path, entry: &NifEntry) -> PathBuf {
    let mut out = mod_path.to_path_buf();
    out.push("data");
    if let Some(output_subpath) = entry.output_subpath.as_deref() {
        push_rel_components(&mut out, output_subpath);
        return out;
    }

    out.push("Meshes");
    let rel = mesh_relative_nif_path(&entry.source_path);
    for component in rel.split('/') {
        if !component.is_empty() {
            out.push(component);
        }
    }
    out
}

fn vehicle_key(entry: &NifEntry) -> String {
    vehicles::mesh_key(&entry.source_path)
}

fn push_rel_components(out: &mut PathBuf, rel: &str) {
    for component in rel.replace('\\', "/").split('/') {
        let component = component.trim();
        if component.is_empty() || component == "." || component == ".." {
            continue;
        }
        out.push(component);
    }
}

pub(crate) fn mesh_relative_nif_path(source_path: &str) -> String {
    let mut rel = source_path.replace('\\', "/");
    rel = rel.trim_start_matches('/').to_string();
    if let Some(rest) = crate::ascii_case::strip_prefix_ignore_ascii_case(&rel, "data/") {
        rel = rest.to_string();
    }
    if let Some(rest) = crate::ascii_case::strip_prefix_ignore_ascii_case(&rel, "meshes/") {
        rel = rest.to_string();
    }
    rel = strip_known_asset_prefix(&rel).to_string();
    rel
}

fn strip_known_asset_prefix(path: &str) -> &str {
    let Some((first, rest)) = path.split_once('/') else {
        return path;
    };
    if mk_core::asset_path::is_known_asset_prefix(first) {
        rest
    } else {
        path
    }
}

#[derive(Default)]
struct SsfMirrorSummary {
    files_found: u32,
    files_copied: u32,
    files_reused: u32,
    failures: u32,
    sink_failures: u32,
    warning_messages: Vec<String>,
}

impl SsfMirrorSummary {
    fn add(&mut self, other: Self) {
        self.files_found += other.files_found;
        self.files_copied += other.files_copied;
        self.files_reused += other.files_reused;
        self.failures += other.failures;
        self.sink_failures += other.sink_failures;
        self.warning_messages.extend(other.warning_messages);
    }
}

fn mirror_all_source_ssf_files(
    source_extracted_dir: &Path,
    data_root: &Path,
    sink: &regen_core::Sink,
) -> SsfMirrorSummary {
    let mut summary = SsfMirrorSummary::default();
    let Some(source_meshes) = find_child_ci(source_extracted_dir, "meshes") else {
        return summary;
    };
    let output_meshes =
        find_child_ci(data_root, "meshes").unwrap_or_else(|| data_root.join("Meshes"));
    let mut walked = if source_vfs::is_mounted(&source_meshes) {
        source_vfs::walk_files(&source_meshes)
            .into_iter()
            .filter(|path| path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("ssf")))
            .map(Ok)
            .collect()
    } else { crate::filesystem::walk_parallel(&source_meshes, |entry| {
        std::ops::ControlFlow::Continue(match entry {
            Ok(entry) => entry
                .file_type()
                .is_some_and(|kind| kind.is_file())
                .then(|| entry.into_path())
                .filter(|path| path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("ssf")))
                .map(Ok),
            Err(error) => Some(Err(format!("read SSF source: {error}"))),
        })
    }) };
    walked.sort_by_cached_key(|item| match item {
        Ok(path) => (false, path.to_string_lossy().to_ascii_lowercase()),
        Err(message) => (true, message.clone()),
    });

    for item in walked {
        let source = match item {
            Ok(source) => source,
            Err(message) => {
                summary.failures += 1;
                summary.warning_messages.push(message);
                continue;
            }
        };

        summary.files_found += 1;
        let relative = source
            .strip_prefix(&source_meshes)
            .expect("walked SSF must remain under source Meshes");
        let destination = join_relative_ci(&output_meshes, relative);
        let key = JobKey::new(
            JobKind::Nif,
            format!("ssf:{}", relative.to_string_lossy()).as_bytes(),
            &[regen_core::jobs::input_fingerprint(&source)],
        );
        let by = JobRef { kind: JobKind::Nif, key };
        let registered = if source_vfs::is_file(&destination) {
            summary.files_reused += 1;
            outputs::adopt(sink, &destination, by)
        } else {
            let copied = match outputs::data_path(sink, &destination) {
                Some(Ok(at)) => sink.put_file(&at, &source, by).map(|_| ()).map_err(|error| format!("copy SSF: {error}")),
                Some(Err(error)) => Err(format!("copy SSF: {error}")),
                None => Err("copy SSF: destination is outside the data root".to_string()),
            };
            if let Err(error) = copied {
                summary.failures += 1;
                summary.warning_messages.push(format!(
                    "{} -> {}: {error}",
                    source.display(),
                    destination.display()
                ));
                continue;
            }
            summary.files_copied += 1;
            Ok(())
        };

        if registered.is_err() {
            summary.sink_failures += 1;
            summary.warning_messages.push(format!(
                "register SSF output with sink: {}",
                destination.display()
            ));
        }
    }

    summary
}

fn write_skyrim_skin_textures(
    ctx: &PhaseCtx<'_>,
    phase_name: &'static str,
    conversion_workers: Option<usize>,
    source_root: &Path,
    data_root: &Path,
    sink: &regen_core::Sink,
) -> Result<HashMap<String, String>, PhaseError> {
    let log = |level, message: String| {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: phase_name, level, message });
    };
    let baked = crate::worker_pool::install(conversion_workers, || {
        crate::phase::face::skyrim_skin::write_skyrim_skin_textures(source_root, ctx.target_extracted_dir, data_root)
    })
    .map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?;
    let baked = match baked {
        Ok(baked) => baked,
        Err(error) => {
            log(LogLevel::Warn, format!("{phase_name}: Skyrim skin textures: {error}; armor skin stays untinted"));
            return Ok(HashMap::new());
        }
    };
    for (path, source) in &baked.written {
        let key = JobKey::new(
            JobKind::Nif,
            format!("skyrim_skin:{}", path.to_string_lossy()).as_bytes(),
            &[regen_core::jobs::input_fingerprint(source)],
        );
        if let Err(error) = outputs::adopt(sink, path, JobRef { kind: JobKind::Nif, key }) {
            log(LogLevel::Warn, format!("{phase_name}: register {}: {error}", path.display()));
        }
    }
    log(
        LogLevel::Info,
        format!("{phase_name}: Skyrim skin textures baked for Skin Tint: {} file(s)", baked.written.len()),
    );
    Ok(baked.replacements)
}

fn join_relative_ci(root: &Path, relative: &Path) -> PathBuf {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            continue;
        };
        let name = name.to_string_lossy();
        path = find_child_ci(&path, &name).unwrap_or_else(|| path.join(name.as_ref()));
    }
    path
}

/// A skinned bone is already correct when `world @ bind` is within this of the identity.
const REPOSE_TOL: f64 = 1e-3;

#[derive(Default)]
struct ReposeSummary {
    files_scanned: usize,
    files_reposed: usize,
    bones_reposed: usize,
}

/// Reposes each creature `skeleton.nif` into the FO4 inverse-bind rest pose using bind matrices from the sibling body
/// meshes. Only writes when a bone was reposed, so correct skeletons stay byte-identical.
fn repose_creature_skeletons(
    data_root: &Path,
    sink: &regen_core::Sink,
    dependencies: &crate::modt_manifest::OutputNifDependencies,
) -> ReposeSummary {
    let mut summary = ReposeSummary::default();
    let Some(meshes) = find_child_ci(data_root, "meshes") else {
        return summary;
    };
    let Some(actors) = find_child_ci(&meshes, "actors") else {
        return summary;
    };
    let Ok(entries) = std::fs::read_dir(&actors) else {
        return summary;
    };
    for entry in entries.flatten() {
        let creature_dir = entry.path();
        if !source_vfs::is_dir(&creature_dir) {
            continue;
        }
        let Some(ca_dir) = find_child_ci(&creature_dir, "characterassets") else {
            continue;
        };
        let Some(skel_path) = find_child_ci(&ca_dir, "skeleton.nif") else {
            continue;
        };
        summary.files_scanned += 1;

        let bind = gather_bind_matrices(&ca_dir, &skel_path);
        if bind.is_empty() {
            continue;
        }
        let Ok(mut skel) = NifFile::load(&skel_path) else {
            continue;
        };
        let report = repose_skeleton_to_inverse_bind(&mut skel, &bind, REPOSE_TOL);
        if report.reposed > 0 && matches!(outputs::rewrite_nif(sink, dependencies, &skel_path, &mut skel), Ok(true)) {
            summary.files_reposed += 1;
            summary.bones_reposed += report.reposed;
        }
    }
    summary
}

/// Drops a root `NiTransformController` with translation keys, resets the root transform to identity and clears the
/// BSX animated bit. Returns false when the NIF has no such controller.
fn strip_anim_object_root_trajectory(nif: &mut NifFile) -> bool {
    let root_id = *nif.header.footer_roots.first().unwrap_or(&0);
    if root_id < 0 {
        return false;
    }
    let root_id = root_id as usize;
    let Some(root) = nif.blocks.get(root_id) else {
        return false;
    };
    let controller_id = match root.get_field("Controller") {
        Some(NifValue::Ref(id)) if *id >= 0 => *id as usize,
        _ => return false,
    };
    let Some(controller) = nif.blocks.get(controller_id) else {
        return false;
    };
    if controller.type_name != "NiTransformController" {
        return false;
    }
    let interpolator_id = match controller.get_field("Interpolator") {
        Some(NifValue::Ref(id)) if *id >= 0 => *id as usize,
        _ => return false,
    };
    let Some(interpolator) = nif.blocks.get(interpolator_id) else {
        return false;
    };
    let data_id = match interpolator.get_field("Data") {
        Some(NifValue::Ref(id)) if *id >= 0 => *id as usize,
        _ => return false,
    };
    let Some(data) = nif.blocks.get(data_id) else {
        return false;
    };
    if translation_key_count(data) == 0 {
        return false;
    }

    let bsx_ids: Vec<usize> = nif
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| block.type_name == "BSXFlags")
        .map(|(id, _)| id)
        .collect();
    for id in bsx_ids {
        let flags = nif.blocks[id]
            .get_field("Integer Data")
            .map(|value| value.as_i64())
            .unwrap_or(0);
        if flags & 1 != 0 {
            nif.blocks[id].set_field("Integer Data", NifValue::UInt((flags & !1) as u64));
        }
    }

    let root = &mut nif.blocks[root_id];
    root.set_field("Controller", NifValue::Ref(-1));
    root.set_field("Translation", NifValue::Vec3([0.0, 0.0, 0.0]));
    root.set_field(
        "Rotation",
        NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
    );
    root.set_field("Scale", NifValue::Float(1.0));
    nif.remove_blocks(&[controller_id, interpolator_id, data_id]);
    true
}

fn translation_key_count(data: &nif_core_native::model::NifBlock) -> usize {
    match data.get_field("Translations") {
        Some(NifValue::Struct(fields)) => match fields.get("Keys") {
            Some(NifValue::Array(keys)) => keys.len(),
            _ => fields
                .get("Num Keys")
                .map(|value| value.as_i64().max(0) as usize)
                .unwrap_or(0),
        },
        _ => 0,
    }
}

fn ensure_floater_projectile_node(
    data_root: &Path,
    sink: &regen_core::Sink,
    dependencies: &crate::modt_manifest::OutputNifDependencies,
) -> bool {
    let Some(meshes) = find_child_ci(data_root, "meshes") else {
        return false;
    };
    let Some(actors) = find_child_ci(&meshes, "actors") else {
        return false;
    };
    let Some(floater) = find_child_ci(&actors, "floater") else {
        return false;
    };
    let Some(character_assets) = find_child_ci(&floater, "characterassets") else {
        return false;
    };
    let Some(skeleton_path) = find_child_ci(&character_assets, "skeleton.nif") else {
        return false;
    };
    let Ok(mut skeleton) = NifFile::load(&skeleton_path) else {
        return false;
    };
    let Some(head_id) = skeleton.blocks.iter().position(|block| {
        block.type_name == "NiNode"
            && matches!(
                block.get_field("Name"),
                Some(NifValue::String(name)) if name.trim_end_matches('\0').eq_ignore_ascii_case("HEAD")
            )
    }) else {
        return false;
    };
    let projectile_id = skeleton.blocks.iter().position(|block| {
        block.type_name == "NiNode"
            && matches!(
                block.get_field("Name"),
                Some(NifValue::String(name)) if name.trim_end_matches('\0').eq_ignore_ascii_case("ProjectileNode")
            )
    });
    let projectile_id = projectile_id.unwrap_or_else(|| {
        let mut fields = IndexMap::new();
        fields.insert(
            "Name".to_string(),
            NifValue::String("ProjectileNode".to_string()),
        );
        fields.insert("Num Extra Data List".to_string(), NifValue::UInt(0));
        fields.insert("Extra Data List".to_string(), NifValue::Array(Vec::new()));
        fields.insert("Controller".to_string(), NifValue::Ref(-1));
        fields.insert("Flags".to_string(), NifValue::UInt(14));
        fields.insert("Translation".to_string(), NifValue::Vec3([0.0, 15.0, 0.0]));
        fields.insert(
            "Rotation".to_string(),
            NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
        );
        fields.insert("Scale".to_string(), NifValue::Float(1.0));
        fields.insert("Collision Object".to_string(), NifValue::Ref(-1));
        fields.insert("Num Children".to_string(), NifValue::UInt(0));
        fields.insert("Children".to_string(), NifValue::Array(Vec::new()));
        skeleton.add_block("NiNode", Some(fields))
    });

    let mut children = match skeleton.blocks[head_id].get_field("Children") {
        Some(NifValue::Array(children)) => children.clone(),
        _ => Vec::new(),
    };
    if children
        .iter()
        .any(|child| matches!(child, NifValue::Ref(id) if *id == projectile_id as i32))
    {
        return false;
    }
    children.push(NifValue::Ref(projectile_id as i32));
    skeleton.blocks[head_id].set_field("Num Children", NifValue::UInt(children.len() as u64));
    skeleton.blocks[head_id].set_field("Children", NifValue::Array(children));
    matches!(outputs::rewrite_nif(sink, dependencies, &skeleton_path, &mut skeleton), Ok(true))
}

/// Merges bind matrices from every skinned sibling NIF except the skeleton, largest file first so the primary body
/// mesh wins on name collisions.
fn gather_bind_matrices(ca_dir: &Path, skel_path: &Path) -> HashMap<String, BindMatrix> {
    let skel_name = skel_path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase());
    let mut siblings: Vec<(u64, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(ca_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !source_vfs::is_file(&path) {
                continue;
            }
            if !path
                .extension()
                .map(|ext| ext.eq_ignore_ascii_case("nif"))
                .unwrap_or(false)
            {
                continue;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase());
            if name == skel_name {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            siblings.push((size, path));
        }
    }
    siblings.sort_by(|a, b| b.0.cmp(&a.0));

    let mut binds: HashMap<String, BindMatrix> = HashMap::new();
    for (_, path) in siblings {
        let Ok(nif) = NifFile::load(&path) else {
            continue;
        };
        for (name, matrix) in collect_bind_matrices_by_name(&nif) {
            binds.entry(name).or_insert(matrix);
        }
    }
    binds
}

fn find_child_ci(parent: &Path, name: &str) -> Option<PathBuf> {
    let target = name.to_ascii_lowercase();
    source_vfs::read_dir(parent)
        .ok()?
        .into_iter()
        .find(|path| path.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase() == target))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact_context(
        owner: usize,
        material_relative: Option<&str>,
        cleanup_first_person: bool,
    ) -> EntryArtifactContext {
        EntryArtifactContext {
            owner,
            material_relative: material_relative.map(PathBuf::from),
            cleanup_first_person,
            attached_behaviors: None,
        }
    }

    fn destination_ownership(owner: usize, paths: &[&Path]) -> DestinationOwnership {
        DestinationOwnership {
            owners: paths
                .iter()
                .map(|path| (windows_destination_key(path), owner))
                .collect(),
            sidecar_snapshot: None,
        }
    }

    #[test]
    fn sidecar_snapshot_matches_live_directory_scan() {
        let temp = tempfile::tempdir().unwrap();
        let final_root = temp.path().join("materials");
        let dir = final_root.join("actors/FaceGeom/Skyrim.esm");
        std::fs::create_dir_all(dir.join("00013292_7.bgsm")).unwrap();
        for name in [
            "00013292_3.bgsm", "00013292_12.BGEM", "00013292_x.bgsm", "00013292_.bgsm", "00013292_4.txt",
            "00013292_1_2.bgsm", "000132A9_5.bgsm", "000132a9_6.bgsm", "000132a9_1_9.bgsm", "other.bgsm",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let relatives = [
            PathBuf::from("actors/FaceGeom/Skyrim.esm/00013292.nif"),
            PathBuf::from("actors/facegeom/skyrim.esm/000132A9.nif"),
            PathBuf::from("actors/FaceGeom/Skyrim.esm/000132a9_1.nif"),
            PathBuf::from("actors/FaceGeom/Skyrim.esm/missing.nif"),
            PathBuf::from("absent/dir/thing.nif"),
        ];
        let mut ownership = DestinationOwnership::default();
        ownership.snapshot_material_sidecars(relatives.iter().map(PathBuf::as_path), &final_root);
        for relative in &relatives {
            assert_eq!(
                ownership.material_sidecars(relative, &final_root).unwrap(),
                discover_material_sidecars(relative, &final_root).unwrap(),
                "{}",
                relative.display()
            );
        }
        assert_eq!(ownership.material_sidecars(&relatives[0], &final_root).unwrap().len(), 2);
        assert_eq!(ownership.material_sidecars(&relatives[1], &final_root).unwrap().len(), 2);

        std::fs::remove_file(dir.join("00013292_3.bgsm")).unwrap();
        assert_eq!(
            ownership.material_sidecars(&relatives[0], &final_root).unwrap(),
            discover_material_sidecars(&relatives[0], &final_root).unwrap()
        );
    }

    #[test]
    fn mirrors_all_ssf_files_and_is_a_no_op_without_source_meshes() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let data_root = tmp.path().join("output/data");
        let clothing = source.join("Meshes/Clothes/Raiders/Outfit.ssf");
        let creature = source.join("Meshes/Actors/Mothman/CharacterAssets/Mothman.SSF");
        let ignored = source.join("Meshes/Clothes/Raiders/Outfit.txt");
        for (path, bytes) in [
            (&clothing, b"clothing".as_slice()),
            (&creature, b"creature".as_slice()),
            (&ignored, b"ignored".as_slice()),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let sink = regen_core::Sink::loose(data_root.clone());

        let summary = mirror_all_source_ssf_files(&source, &data_root, &sink);
        let registered = sink.receipts();

        assert_eq!(summary.files_found, 2);
        assert_eq!(summary.files_copied, 2);
        assert_eq!(summary.files_reused, 0);
        assert_eq!(summary.failures, 0);
        assert_eq!(summary.sink_failures, 0);
        assert_eq!(registered.len(), 2);
        assert_eq!(
            source_vfs::read(data_root.join("Meshes/Clothes/Raiders/Outfit.ssf")).unwrap(),
            b"clothing"
        );
        assert_eq!(
            source_vfs::read(data_root.join("Meshes/Actors/Mothman/CharacterAssets/Mothman.SSF"))
                .unwrap(),
            b"creature"
        );
        assert!(!data_root.join("Meshes/Clothes/Raiders/Outfit.txt").exists());

        let tmp = tempfile::tempdir().unwrap();
        let sink = regen_core::Sink::loose(tmp.path().join("output/data"));

        let summary = mirror_all_source_ssf_files(
            &tmp.path().join("source"),
            &tmp.path().join("output/data"),
            &sink,
        );
        let registered = sink.receipts();

        assert_eq!(summary.files_found, 0);
        assert_eq!(summary.files_copied, 0);
        assert_eq!(summary.failures, 0);
        assert!(registered.is_empty());
    }

    #[test]
    fn preserves_and_registers_an_existing_ssf_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let data_root = tmp.path().join("output/data");
        let source_ssf = source.join("Meshes/Clothes/Raiders/Outfit.ssf");
        let existing_ssf = data_root.join("meshes/clothes/raiders/OUTFIT.SSF");
        std::fs::create_dir_all(source_ssf.parent().unwrap()).unwrap();
        std::fs::write(&source_ssf, b"source").unwrap();
        std::fs::create_dir_all(existing_ssf.parent().unwrap()).unwrap();
        std::fs::write(&existing_ssf, b"existing").unwrap();
        let sink = regen_core::Sink::loose(data_root.clone());

        let summary = mirror_all_source_ssf_files(&source, &data_root, &sink);
        let registered = sink.receipts();

        assert_eq!(summary.files_found, 1);
        assert_eq!(summary.files_copied, 0);
        assert_eq!(summary.files_reused, 1);
        assert_eq!(summary.failures, 0);
        assert_eq!(source_vfs::read(&existing_ssf).unwrap(), b"existing");
        assert_eq!(registered.len(), 1);
        assert_eq!(registered[0].path.as_str(), "meshes/clothes/raiders/OUTFIT.SSF");
    }

    #[test]
    fn convert_result_classification_counts_only_supported_written_reports() {
        let report = ConvertFileReport {
            supported: true,
            errors: vec!["animated Skyrim NIF excluded".to_string()],
            warnings: vec!["collision stripped".to_string()],
            ..Default::default()
        };
        let mut agg = NifAgg::default();
        agg.add(
            "Meshes/Architecture/Animated.nif".to_string(),
            classify_convert_result(Ok(report), true),
        );

        assert_eq!(agg.assets_written, 0);
        assert_eq!(agg.warnings, 1);
        assert_eq!(agg.report_warnings, 1);
        assert!(agg.error_messages[0].contains("animated Skyrim NIF excluded"));
        assert!(agg.warning_messages[0].contains("collision stripped"));

        let unsupported = classify_convert_result(Ok(ConvertFileReport::default()), false);
        assert!(matches!(
            unsupported,
            NifConversionResult::Failed { message, .. }
                if message == "converter reported unsupported input"
        ));

        let missing_output = classify_convert_result(
            Ok(ConvertFileReport {
                supported: true,
                ..Default::default()
            }),
            false,
        );
        assert!(matches!(
            missing_output,
            NifConversionResult::Failed { message, .. }
                if message == "converter reported success but wrote no destination NIF"
        ));

        let mut agg = NifAgg::default();
        agg.add(
            "Meshes/Architecture/Wall.nif".to_string(),
            classify_convert_result(
                Ok(ConvertFileReport {
                    supported: true,
                    ..Default::default()
                }),
                true,
            ),
        );

        assert_eq!(agg.assets_written, 1);
        assert_eq!(agg.warnings, 0);
        assert!(agg.error_messages.is_empty());
    }

    #[test]
    fn single_nif_publication_matches_bundle_receipts_and_rejection_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let bytes = b"encoded FO4 NIF";
        let artifacts = artifact_context(0, None, false);
        let owner = JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, b"fixture", &[]) };
        let mut runs = Vec::new();
        for single in [false, true] {
            let data = temp.path().join(if single { "single" } else { "bundle" });
            let dst = data.join("Meshes/Architecture/Wall.nif");
            let ownership = destination_ownership(0, &[&dst]);
            let publish = |output: Option<&[u8]>, actor: &EntryArtifactContext| {
                let report = ConvertFileReport { supported: true, warnings: vec!["fixture warning".into()], ..Default::default() };
                match NifStaging::new(&dst, single).unwrap() {
                    NifStaging::Single(path) => {
                        if let Some(bytes) = output {
                            std::fs::write(&path, bytes).unwrap();
                        }
                        publish_single_nif(path, Ok(report), &dst, actor, &ownership)
                    }
                    NifStaging::Bundle(mut bundle) => {
                        if let Some(bytes) = output {
                            std::fs::write(&bundle.path, bytes).unwrap();
                        }
                        publish_staged_result(classify_convert_result(Ok(report), bundle.path.is_file()),
                            &mut bundle, &dst, None, actor, &ownership, &Mutex::new(()))
                    }
                }
            };
            assert!(matches!(publish(None, &artifacts), NifConversionResult::Failed { message, .. }
                if message == "converter reported success but wrote no destination NIF"));
            assert!(matches!(publish(Some(b"foreign"), &artifact_context(1, None, false)), NifConversionResult::Failed { .. }));
            assert!(!dst.exists());
            assert!(matches!(publish(Some(b"old"), &artifacts), NifConversionResult::Written(_)));
            let previous = std::fs::metadata(&dst).unwrap().permissions();
            let mut read_only = previous.clone();
            read_only.set_readonly(true);
            std::fs::set_permissions(&dst, read_only).unwrap();
            assert!(matches!(NifStaging::new(&dst, single), Ok(NifStaging::Bundle(_))));
            std::fs::set_permissions(&dst, previous).unwrap();
            assert!(matches!(publish(Some(b"foreign"), &artifact_context(1, None, false)), NifConversionResult::Failed { .. }));
            assert_eq!(std::fs::read(&dst).unwrap(), b"old");
            let NifConversionResult::Written(report) = publish(Some(bytes), &artifacts) else { panic!("replacement failed") };
            assert_eq!(report.warnings, ["fixture warning"]);
            assert_eq!(std::fs::read(&dst).unwrap(), bytes);
            let sink = regen_core::Sink::loose(data);
            outputs::adopt(&sink, &dst, owner).unwrap();
            runs.push(sink.receipts());
            assert!(matches!(publish(None, &artifacts), NifConversionResult::Failed { message, .. }
                if message == "converter reported success but wrote no destination NIF"));
            assert!(!dst.exists());
            std::fs::create_dir(&dst).unwrap();
            assert!(matches!(publish(Some(bytes), &artifacts), NifConversionResult::Failed { .. }));
            assert!(dst.is_dir());
            std::fs::remove_dir(&dst).unwrap();
            assert!(matches!(publish(Some(bytes), &artifacts), NifConversionResult::Written(_)));
            assert_eq!(std::fs::read_dir(dst.parent().unwrap()).unwrap().count(), 1);
        }
        assert_eq!(runs[0], runs[1]);
    }

    #[test]
    fn material_written_before_later_nif_failure_never_reaches_final_output() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mod/data/Meshes/Architecture/Wall.nif");
        let final_material_root = temp.path().join("mod/data/Materials");
        let final_material = final_material_root.join("Architecture/Wall_1.bgsm");
        std::fs::create_dir_all(final_material.parent().unwrap()).unwrap();
        std::fs::write(&final_material, b"stale-material").unwrap();
        let mut staged = StagedNifDestination::new(&destination).unwrap();
        let publication_lock = Mutex::new(());
        let staged_material = staged.materials_root.join("Architecture/Wall_1.bgsm");
        std::fs::create_dir_all(staged_material.parent().unwrap()).unwrap();
        std::fs::write(&staged_material, b"material").unwrap();
        let artifacts = artifact_context(0, Some("Architecture/Wall.nif"), false);
        let ownership = destination_ownership(0, &[&destination, &final_material]);

        let result = publish_staged_result(
            classify_convert_result(
                Ok(ConvertFileReport {
                    supported: true,
                    errors: vec!["NIF encoding failed after material synthesis".to_string()],
                    emitted_bgsms: vec![staged_material.to_string_lossy().into_owned()],
                    ..Default::default()
                }),
                false,
            ),
            &mut staged,
            &destination,
            Some(&final_material_root),
            &artifacts,
            &ownership,
            &publication_lock,
        );

        assert!(matches!(result, NifConversionResult::Failed { .. }));
        assert!(!destination.exists());
        assert!(!final_material.exists());
        assert!(!staged.directory.path().exists());
    }

    #[test]
    fn multi_artifact_publish_failure_restores_previous_material() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mod/data/Meshes/Architecture/Wall.nif");
        let final_material_root = temp.path().join("mod/data/Materials");
        let final_material = final_material_root.join("Architecture/Wall_1.bgsm");
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::create_dir_all(final_material.parent().unwrap()).unwrap();
        std::fs::write(&final_material, b"previous-material").unwrap();

        let mut staged = StagedNifDestination::new(&destination).unwrap();
        let publication_lock = Mutex::new(());
        std::fs::write(&staged.path, b"converted-nif").unwrap();
        let staged_material = staged.materials_root.join("Architecture/Wall_1.bgsm");
        std::fs::create_dir_all(staged_material.parent().unwrap()).unwrap();
        std::fs::write(&staged_material, b"converted-material").unwrap();
        let artifacts = artifact_context(0, Some("Architecture/Wall.nif"), false);
        let ownership = destination_ownership(0, &[&destination, &final_material]);

        let result = publish_staged_result(
            classify_convert_result(
                Ok(ConvertFileReport {
                    supported: true,
                    emitted_bgsms: vec![staged_material.to_string_lossy().into_owned()],
                    ..Default::default()
                }),
                true,
            ),
            &mut staged,
            &destination,
            Some(&final_material_root),
            &artifacts,
            &ownership,
            &publication_lock,
        );

        assert!(matches!(result, NifConversionResult::Failed { .. }));
        assert_eq!(
            source_vfs::read(&final_material).unwrap(),
            b"previous-material"
        );
        assert!(destination.is_dir());
        assert!(!staged.directory.path().exists());
    }

    #[test]
    fn case_variant_entries_are_deduplicated_and_primary_destinations_reserved() {
        let mod_path = Path::new("C:/mods/Skyrim");
        let entries = vec![
            nif_entry("Meshes/Architecture/Whiterun/Wall.nif"),
            nif_entry("meshes/architecture/whiterun/WALL.NIF"),
        ];

        let (kept, ownership, collisions) =
            reserve_nif_entry_destinations(mod_path, entries, "fo76", "fo4", false, None, None, &HashMap::new());

        assert_eq!(kept.len(), 1);
        assert_eq!(collisions, 1);
        assert_eq!(ownership.owners.len(), 1);

        let mod_path = Path::new("C:/mods/Starfield");
        let entries = vec![
            nif_entry("Meshes/Architecture/Akila/Wall.nif"),
            nif_entry("meshes/architecture/akila/WALL.NIF"),
        ];

        let (kept, duplicates) = dedup_identical_nif_entries(mod_path, entries);

        assert_eq!(kept.len(), 1);
        assert_eq!(duplicates, 1);
    }

    #[test]
    fn same_paths_with_different_conversion_metadata_are_retained() {
        let mod_path = Path::new("C:/mods/Starfield");
        let path = "Meshes/Architecture/Akila/Wall.nif";
        let base = nif_entry(path);
        let mut asset_namespace = nif_entry(path);
        asset_namespace.asset_namespace = Some("Starfield".into());
        let mut material_namespace = nif_entry(path);
        material_namespace.material_namespace = Some("StarfieldMaterials".into());
        let mut asset_paths = nif_entry(path);
        asset_paths.asset_namespace_paths = vec!["Textures/Akila/Wall_d.dds".into()];
        let mut material_paths = nif_entry(path);
        material_paths.material_namespace_paths = vec!["Materials/Akila/Wall.mat".into()];
        let mut weapon_role = nif_entry(path);
        weapon_role.weapon_role = Some("gun".into());
        let mut first_person_pose = nif_entry(path);
        first_person_pose.target_skeleton = Some(PathBuf::from("C:/FO4/meshes/actors/character/_1stperson/characterassets/skeleton.nif"));
        let mut cloth_companion = nif_entry(path);
        cloth_companion.cloth_companions = vec![PathBuf::from("C:/Starfield/Sleeves.nif")];
        let mut strip_cloth = nif_entry(path);
        strip_cloth.strip_cloth = true;
        let mut wire_point = nif_entry(path);
        wire_point.workshop_wire_point = Some([1.0, 2.0, 3.0]);

        let (kept, duplicates) = dedup_identical_nif_entries(
            mod_path,
            vec![
                base,
                asset_namespace,
                material_namespace,
                asset_paths,
                material_paths,
                weapon_role,
                first_person_pose,
                cloth_companion,
                strip_cloth,
                wire_point,
            ],
        );

        assert_eq!(kept.len(), 10);
        assert_eq!(duplicates, 0);
    }

    #[test]
    fn cloth_companion_identity_ignores_path_case_order_and_duplicates() {
        let mut first = nif_entry("Meshes/Clothes/Torso.nif");
        first.cloth_companions = vec![
            PathBuf::from("C:/Starfield/Sleeves.nif"),
            PathBuf::from("C:/Starfield/Pants.nif"),
        ];
        let mut second = nif_entry("Meshes/Clothes/Torso.nif");
        second.cloth_companions = vec![
            PathBuf::from("c:\\starfield\\pants.nif"),
            PathBuf::from("c:\\starfield\\sleeves.nif"),
            PathBuf::from("C:/STARFIELD/SLEEVES.NIF"),
        ];
        let (kept, duplicates) = dedup_identical_nif_entries(
            Path::new("C:/mods/Starfield"), vec![first, second],
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(duplicates, 1);
    }

    #[test]
    fn primary_and_generated_first_person_collision_drops_later_owner() {
        let mod_path = Path::new("C:/mods/FNV");
        let entries = vec![
            nif_entry("Meshes/Armor/Cuirass.nif"),
            nif_entry("Meshes/Armor/Cuirass_1stPerson.nif"),
        ];

        let (kept, ownership, collisions) =
            reserve_nif_entry_destinations(mod_path, entries, "fnv", "fo4", true, None, None, &HashMap::new());

        let first_person =
            first_person_destination_path(&nif_output_path(mod_path, &kept[0].entry));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].entry.source_path, "Meshes/Armor/Cuirass.nif");
        assert_eq!(collisions, 1);
        assert_eq!(ownership.owner(&first_person), Some(0));

        let entries = vec![
            nif_entry("Meshes/Armor/Cuirass.nif"),
            nif_entry("Meshes/Armor/Cuirass_1stPerson.nif"),
        ];
        let (kept, _, collisions) =
            reserve_nif_entry_destinations(mod_path, entries, "fo76", "fo4", false, None, None, &HashMap::new());
        assert_eq!(kept.len(), 2);
        assert_eq!(collisions, 0);
        assert!(
            kept.iter()
                .all(|entry| !entry.artifacts.cleanup_first_person)
        );
    }

    #[test]
    fn skyrim_material_case_variant_collision_drops_later_primary_owner() {
        let temp = tempfile::tempdir().unwrap();
        let mod_path = temp.path().join("mod");
        let final_material_root = mod_path.join("data/Materials");
        let source = temp
            .path()
            .join("source/Meshes/Skyrim/Architecture/Wall.nif");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        let mut nif = NifFile::new("skyrimse");
        let shader_id = nif.add_block("BSLightingShaderProperty", None);
        nif.save(Some(source.clone())).unwrap();

        let mut material_owner = nif_entry("Meshes/Skyrim/Architecture/Wall.nif");
        material_owner.resolved_path = source.to_string_lossy().into_owned();
        material_owner.output_subpath = Some("Meshes/Relocated/Wall.nif".to_string());
        let mut colliding_primary = nif_entry("Meshes/Collision.nif");
        colliding_primary.output_subpath = Some(format!(
            "Materials/sKyRiM/aRcHiTeCtUrE/wAlL_{shader_id}.BGSM"
        ));

        let (kept, ownership, collisions) = reserve_nif_entry_destinations(
            &mod_path,
            vec![material_owner, colliding_primary],
            "skyrimse",
            "fo4",
            false,
            Some(&final_material_root),
            None,
            &HashMap::new(),
        );

        let material =
            final_material_root.join(format!("Skyrim/Architecture/Wall_{shader_id}.bgsm"));
        assert_eq!(kept.len(), 1);
        assert_eq!(collisions, 1);
        assert_eq!(ownership.owner(&material), Some(0));
    }

    #[test]
    fn skyrim_tree_fallback_materials_are_reserved_and_published() {
        let temp = tempfile::tempdir().unwrap();
        let mod_path = temp.path().join("mod");
        let final_material_root = mod_path.join("data/Materials");
        let tree_dir = temp.path().join("source/Meshes/Landscape/Trees");
        std::fs::create_dir_all(&tree_dir).unwrap();
        let source = tree_dir.join("TreePineForest01.nif");

        let mut tree = NifFile::new("skyrimse");
        tree.blocks[0].type_name = "BSTreeNode".to_string();
        let mut skinned_fields = IndexMap::new();
        skinned_fields.insert("Skin".to_string(), NifValue::Ref(0));
        tree.add_block("BSTriShape", Some(skinned_fields));
        tree.add_block("NiNode", None);
        tree.add_block("NiNode", None);
        tree.add_block("BSLightingShaderProperty", None);
        tree.rebuild_header();
        tree.save(Some(source.clone())).unwrap();

        let fallback_dir = tree_dir.join("switchnodechildren");
        std::fs::create_dir_all(&fallback_dir).unwrap();
        let mut fallback = NifFile::new("skyrimse");
        fallback.blocks[0].type_name = "BSLeafAnimNode".to_string();
        let mut static_fields = IndexMap::new();
        static_fields.insert("Skin".to_string(), NifValue::Ref(-1));
        fallback.add_block("BSTriShape", Some(static_fields));
        let fallback_shader_id = fallback.add_block("BSLightingShaderProperty", None);
        fallback.rebuild_header();
        fallback
            .save(Some(fallback_dir.join("TreePineForest01_1.nif")))
            .unwrap();

        let mut entry = nif_entry("Meshes/Landscape/Trees/TreePineForest01.nif");
        entry.resolved_path = source.to_string_lossy().into_owned();
        let (mut kept, ownership, collisions) = reserve_nif_entry_destinations(
            &mod_path,
            vec![entry],
            "skyrimse",
            "fo4",
            false,
            Some(&final_material_root),
            None,
            &HashMap::new(),
        );

        assert_eq!(collisions, 0);
        assert_eq!(kept.len(), 1);
        let reserved = kept.pop().unwrap();
        let destination = nif_output_path(&mod_path, &reserved.entry);
        let final_material = final_material_root.join(format!(
            "Landscape/Trees/TreePineForest01_{fallback_shader_id}.bgsm"
        ));
        assert!(ownership.is_owned_by(reserved.artifacts.owner, &final_material));

        let mut staged = StagedNifDestination::new(&destination).unwrap();
        let report = convert_nif_file(
            &source,
            &staged.path,
            "skyrimse",
            "fo4",
            Some(&staged.materials_root),
            &ConvertFileOptions::default(),
        )
        .unwrap();
        let destination_written = source_vfs::is_file(&staged.path);
        let result = publish_staged_result(
            classify_convert_result(Ok(report), destination_written),
            &mut staged,
            &destination,
            Some(&final_material_root),
            &reserved.artifacts,
            &ownership,
            &Mutex::new(()),
        );

        assert!(matches!(result, NifConversionResult::Written(_)));
        assert!(destination.is_file());
        assert!(final_material.is_file());
    }

    #[test]
    fn skyrim_material_discovery_uses_resolved_source_not_output_subpath() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp
            .path()
            .join("mod/data/Meshes/Relocated/Architecture/Wall.nif");
        let final_material_root = temp.path().join("mod/data/Materials");
        let resolved_source =
            Path::new("X:/Extracted/SkyrimSE/Meshes/Skyrim/Architecture/Whiterun/Wall.nif");
        let relative = skyrim_material_relative_path(resolved_source);
        let expected = final_material_root.join("Skyrim/Architecture/Whiterun/Wall_7.bgsm");
        let wrong = final_material_root.join("Relocated/Architecture/Wall_7.bgsm");
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
        std::fs::create_dir_all(wrong.parent().unwrap()).unwrap();
        std::fs::write(&destination, b"nif").unwrap();
        std::fs::write(&expected, b"material").unwrap();
        std::fs::write(&wrong, b"wrong-material").unwrap();

        let artifacts =
            existing_nif_artifacts(&destination, false, Some((&relative, &final_material_root)))
                .unwrap();
        let keys = artifacts
            .iter()
            .map(|path| windows_destination_key(path))
            .collect::<HashSet<_>>();

        assert_eq!(relative, Path::new("Skyrim/Architecture/Whiterun/Wall.nif"));
        assert!(keys.contains(&windows_destination_key(&expected)));
        assert!(!keys.contains(&windows_destination_key(&wrong)));
    }

    #[test]
    fn staging_init_failure_cleanup_is_locked_and_ownership_aware() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mod/data/Meshes/Architecture/Wall.nif");
        let first_person = first_person_destination_path(&destination);
        let final_material_root = temp.path().join("mod/data/Materials");
        let material = final_material_root.join("Architecture/Wall_0.bgsm");
        let foreign_material = final_material_root.join("Architecture/Wall_1.bgsm");
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::create_dir_all(material.parent().unwrap()).unwrap();
        std::fs::write(&destination, b"stale-primary").unwrap();
        std::fs::write(&first_person, b"other-owner-primary").unwrap();
        std::fs::write(&material, b"stale-material").unwrap();
        std::fs::write(&foreign_material, b"other-owner-sidecar").unwrap();

        let artifacts = artifact_context(0, Some("Architecture/Wall.nif"), true);
        let mut ownership = destination_ownership(0, &[&destination, &material]);
        ownership
            .owners
            .insert(windows_destination_key(&first_person), 1);
        ownership
            .owners
            .insert(windows_destination_key(&foreign_material), 1);
        let publication_lock = Mutex::new(());

        let error = match staged_destination_or_cleanup(
            &destination,
            Some(&final_material_root),
            &artifacts,
            &ownership,
            &publication_lock,
            |_| Err(ConversionError::InvalidData("forced staging initialization failure".into())),
        ) {
            Ok(_) => panic!("forced staging initialization unexpectedly succeeded"),
            Err(error) => error,
        };

        assert_eq!((error).to_string(), "forced staging initialization failure");
        assert!(!destination.exists());
        assert!(!material.exists());
        assert_eq!(source_vfs::read(first_person).unwrap(), b"other-owner-primary");
        assert_eq!(
            source_vfs::read(foreign_material).unwrap(),
            b"other-owner-sidecar"
        );
    }

    #[test]
    fn backup_creation_failure_rolls_back_earlier_fresh_publication() {
        let temp = tempfile::tempdir().unwrap();
        let backup_root = temp.path().join("backups");
        std::fs::write(&backup_root, b"obstructed").unwrap();
        let artifacts = ["fresh", "replacement"].map(|name| ArtifactPublication {
            staged: temp.path().join(format!("{name}.tmp")),
            destination: temp.path().join(format!("{name}.nif")),
        });
        for artifact in &artifacts {
            std::fs::write(&artifact.staged, b"new mesh").unwrap();
        }
        std::fs::write(&artifacts[1].destination, b"existing mesh").unwrap();
        let error = publish_artifact_transaction(&artifacts, &[], &backup_root).unwrap_err();
        assert!(error.message.starts_with("create artifact backup directory:"));
        assert!(!error.preserve_staging);
        assert!(!artifacts[0].destination.exists());
        assert_eq!(std::fs::read(&artifacts[1].destination).unwrap(), b"existing mesh");
    }

    #[test]
    fn rollback_restore_failure_surfaces_and_preserves_backup() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mod/data/Meshes/Architecture/Wall.nif");
        std::fs::create_dir_all(&destination).unwrap();
        let mut staged = StagedNifDestination::new(&destination).unwrap();
        let backup = staged.directory.path().join("backups/0.backup");
        std::fs::create_dir_all(backup.parent().unwrap()).unwrap();
        std::fs::write(&backup, b"previous-output").unwrap();
        let mut published = vec![PublishedArtifact {
            destination,
            backup: Some(backup.clone()),
        }];

        let rollback = rollback_artifacts(&mut published);
        assert!(
            rollback
                .as_ref()
                .is_err_and(|message| message.to_string().contains("restore"))
        );
        let error = transaction_error("publish failed".to_string(), None, rollback);
        assert!(error.preserve_staging);
        assert!(error.message.contains("rollback failed"));

        let recovery = preserve_recovery_directory(&mut staged);
        drop(staged);
        assert_eq!(source_vfs::read(&backup).unwrap(), b"previous-output");
        std::fs::remove_dir_all(recovery).unwrap();
    }

    #[test]
    fn successful_publish_removes_stale_material_and_first_person_sidecars() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mod/data/Meshes/Architecture/Wall.nif");
        let final_material_root = temp.path().join("mod/data/Materials");
        let material_1 = final_material_root.join("Architecture/Wall_1.bgsm");
        let material_2 = final_material_root.join("Architecture/Wall_2.bgem");
        let first_person = first_person_destination_path(&destination);
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::create_dir_all(material_1.parent().unwrap()).unwrap();
        std::fs::write(&destination, b"old-nif").unwrap();
        std::fs::write(&material_1, b"old-material-1").unwrap();
        std::fs::write(&material_2, b"old-material-2").unwrap();
        std::fs::write(&first_person, b"old-first-person").unwrap();

        let mut staged = StagedNifDestination::new(&destination).unwrap();
        std::fs::write(&staged.path, b"new-nif").unwrap();
        let staged_material = staged.materials_root.join("Architecture/Wall_1.bgsm");
        std::fs::create_dir_all(staged_material.parent().unwrap()).unwrap();
        std::fs::write(&staged_material, b"new-material-1").unwrap();
        let publication_lock = Mutex::new(());
        let artifacts = artifact_context(0, Some("Architecture/Wall.nif"), true);
        let ownership = destination_ownership(0, &[&destination, &material_1, &first_person]);

        let result = publish_staged_result(
            NifConversionResult::Written(ConvertFileReport {
                supported: true,
                emitted_bgsms: vec![staged_material.to_string_lossy().into_owned()],
                ..Default::default()
            }),
            &mut staged,
            &destination,
            Some(&final_material_root),
            &artifacts,
            &ownership,
            &publication_lock,
        );

        assert!(matches!(result, NifConversionResult::Written(_)));
        assert_eq!(source_vfs::read(&destination).unwrap(), b"new-nif");
        assert_eq!(source_vfs::read(&material_1).unwrap(), b"new-material-1");
        assert!(!material_2.exists());
        assert!(!first_person.exists());
    }

    #[test]
    fn skip_existing_discovers_primary_material_and_first_person_sidecars() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mod/data/Meshes/Architecture/Wall.nif");
        let final_material_root = temp.path().join("mod/data/Materials");
        let material_1 = final_material_root.join("Architecture/Wall_1.bgsm");
        let material_2 = final_material_root.join("Architecture/Wall_2.bgem");
        let unrelated = final_material_root.join("Architecture/Wall_extra.bgsm");
        let first_person = first_person_destination_path(&destination);
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::create_dir_all(material_1.parent().unwrap()).unwrap();
        for path in [
            &destination,
            &material_1,
            &material_2,
            &unrelated,
            &first_person,
        ] {
            std::fs::write(path, b"artifact").unwrap();
        }

        let artifacts = existing_nif_artifacts(
            &destination,
            true,
            Some((Path::new("Architecture/Wall.nif"), &final_material_root)),
        )
        .unwrap();
        let keys = artifacts
            .iter()
            .map(|path| windows_destination_key(path))
            .collect::<HashSet<_>>();

        assert_eq!(keys.len(), 4);
        for expected in [&destination, &material_1, &material_2, &first_person] {
            assert!(keys.contains(&windows_destination_key(expected)));
        }
        assert!(!keys.contains(&windows_destination_key(&unrelated)));
    }

    #[test]
    fn skip_existing_sink_omits_foreign_and_unowned_stale_sidecars() {
        use crate::sinks::{Ba2ShardWriter, LooseSink, SinkSet, TerrainSidecarSink};

        let temp = tempfile::tempdir().unwrap();
        let mod_root = temp.path().join("mod");
        let data_root = mod_root.join("data");
        let destination = data_root.join("Meshes/Architecture/Wall.nif");
        let final_material_root = data_root.join("Materials");
        let owned_material = final_material_root.join("Architecture/Wall_0.bgsm");
        let foreign_material = final_material_root.join("Architecture/Wall_1.bgsm");
        let unowned_stale = final_material_root.join("Architecture/Wall_2.bgsm");
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::create_dir_all(owned_material.parent().unwrap()).unwrap();
        std::fs::write(&destination, b"existing-nif").unwrap();
        std::fs::write(&owned_material, b"owned-material").unwrap();
        std::fs::write(&foreign_material, b"stale-foreign-material").unwrap();
        std::fs::write(&unowned_stale, b"stale-unowned-material").unwrap();

        let artifacts = existing_nif_artifacts(
            &destination,
            false,
            Some((Path::new("Architecture/Wall.nif"), &final_material_root)),
        )
        .unwrap();
        let context = artifact_context(0, Some("Architecture/Wall.nif"), false);
        let mut ownership = destination_ownership(0, &[&destination, &owned_material]);
        ownership
            .owners
            .insert(windows_destination_key(&foreign_material), 1);
        let sink = SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.path().join("spill")).unwrap()),
            loose: LooseSink {
                enabled: false,
                mod_root: mod_root.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        };
        let register = |path: &Path| {
            let relative = path.strip_prefix(&data_root).unwrap();
            sink.add_existing_file(&relative.to_string_lossy().replace('\\', "/"), path)
                .is_ok()
        };

        let outcome = register_owned_existing_artifacts(artifacts, &context, &ownership, register);

        assert_eq!(
            outcome,
            ExistingArtifactRegistration {
                sink_failures: 0,
                foreign_skipped: 1,
                unowned_stale_skipped: 1,
            }
        );
        assert_eq!(
            sink.ba2.as_ref().unwrap().streamed_rel_paths(),
            vec![
                "materials/architecture/wall_0.bgsm".to_string(),
                "meshes/architecture/wall.nif".to_string(),
            ]
        );

        std::fs::write(&foreign_material, b"live-foreign-material").unwrap();
        std::fs::write(&unowned_stale, b"new-live-material").unwrap();
        assert!(
            sink.add_existing_file("Materials/Architecture/Wall_1.bgsm", &foreign_material)
                .unwrap()
        );
        assert!(
            sink.add_existing_file("Materials/Architecture/Wall_2.bgsm", &unowned_stale)
                .unwrap()
        );
    }

    #[test]
    fn declared_missing_first_person_output_fails_transaction() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("mod/data/Meshes/Armor/Cuirass.nif");
        let missing_first_person = temp.path().join("outside/Cuirass_1stPerson.nif");
        let mut staged = StagedNifDestination::new(&destination).unwrap();
        std::fs::write(&staged.path, b"converted").unwrap();
        let publication_lock = Mutex::new(());
        let expected_first_person = first_person_destination_path(&destination);
        let artifacts = artifact_context(0, None, true);
        let ownership = destination_ownership(0, &[&destination, &expected_first_person]);

        let result = publish_staged_result(
            NifConversionResult::Written(ConvertFileReport {
                supported: true,
                emitted_first_person: Some(missing_first_person.to_string_lossy().into_owned()),
                ..Default::default()
            }),
            &mut staged,
            &destination,
            None,
            &artifacts,
            &ownership,
            &publication_lock,
        );

        assert!(matches!(
            result,
            NifConversionResult::Failed { message, .. }
                if message.contains("first-person NIF output is missing or outside staged root")
        ));
        assert!(!destination.exists());
    }

    fn nif_entry(source_path: &str) -> NifEntry {
        NifEntry {
            source_path: source_path.into(),
            resolved_path: String::new(),
            output_subpath: None,
            asset_namespace: None,
            material_namespace: None,
            asset_namespace_paths: Vec::new(),
            material_namespace_paths: Vec::new(),
            weapon_role: None,
            target_skeleton: None,
            cloth_companions: Vec::new(),
            strip_cloth: false,
            workshop_wire_point: None,
            movable_world_model: None,
            starfield_animation: None,
            starfield_weapon_animation: None,
            female_model: false,
            creature_rig: false,
        }
    }

    #[test]
    fn convert_nifs_missing_file_counts_as_warning() {
        use crate::phase::{PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let owned = create_run(RunParams {
            source: Game::Fo4,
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

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "source_game": "fo4",
                "target_game": "fo4",
                "asset_prefix": "",
                "nif_paths": [
                    {
                        "source_path": "Meshes/Test.nif",
                        "resolved_path": "/nonexistent/Test.nif"
                    }
                ]
            });
            let source_dir = std::path::PathBuf::from("/nonexistent");
            let mod_dir = std::path::PathBuf::from("/nonexistent");
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertNifsV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 0);
        assert_eq!(report.warnings, 1);
        drop(owned);
    }

    #[test]
    fn convert_nifs_skip_existing_counts_existing_output() {
        use crate::phase::{PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().unwrap();
        let meshes = temp.path().join("data").join("Meshes");
        std::fs::create_dir_all(&meshes).unwrap();
        let output = meshes.join("Test.nif");
        std::fs::write(&output, b"existing").unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo4,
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

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "source_game": "fo4",
                "target_game": "fo4",
                "asset_prefix": "",
                "skip_existing": true,
                "nif_paths": [
                    {
                        "source_path": "Meshes/Test.nif",
                        "resolved_path": temp.path().join("missing-source.nif").to_string_lossy()
                    }
                ]
            });
            let source_dir = temp.path().join("source");
            let mut ctx = PhaseCtx {
                run,
                mod_path: temp.path(),
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertNifsV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 1);
        assert_eq!(report.warnings, 0);
        assert_eq!(source_vfs::read(output).unwrap(), b"existing");
        drop(owned);
    }

    #[test]
    fn convert_nifs_logs_havok_report_warnings_from_successful_nif() {
        use crate::phase::{PhaseCtx, PhaseEvent, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use indexmap::IndexMap;
        use nif_core_native::model::{NifFile, NifValue};
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("bad_havok.nif");
        let mod_dir = temp.path().join("mod");

        let mut nif = NifFile::new("fo76");
        let mut binary_data = IndexMap::new();
        binary_data.insert("Data Size".to_string(), NifValue::UInt(4));
        binary_data.insert("Data".to_string(), NifValue::Bytes(vec![1, 2, 3, 4]));
        let mut fields = IndexMap::new();
        fields.insert("Binary Data".to_string(), NifValue::Struct(binary_data));
        nif.add_block("bhkRagdollSystem", Some(fields));
        nif.save(Some(src.clone())).unwrap();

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

        let (report, events) = owned.with(|run| -> Result<(PhaseReport, Vec<PhaseEvent>), RunError> {
                let cancel = std::sync::Arc::new(AtomicBool::new(false));
                let params = serde_json::json!({
                    "source_game": "fo76",
                    "target_game": "fo4",
                    "asset_prefix": "",
                    "nif_paths": [
                        {
                            "source_path": "Meshes/BadHavok.nif",
                            "resolved_path": src.to_string_lossy()
                        }
                    ]
                });
                let source_dir = temp.path().join("source");
                let mut ctx = PhaseCtx {
                    run,
                    mod_path: &mod_dir,
                    source_extracted_dir: &source_dir,
                    target_extracted_dir: None,
                    target_data_dir: None,
                    params: &params,
                    cancel: &cancel,
                };
                let report = ConvertNifsV2Phase
                    .run(&mut ctx)
                    .map_err(|e| RunError::InvalidConfig(e.to_string()))?;
                let events = run.event_rx.try_iter().collect();
                Ok((report, events))
            },
        )
        .unwrap();

        assert_eq!(report.assets_written, 1);
        assert_eq!(report.warnings, 0);
        assert!(events.iter().any(|event| matches!(
            event,
            PhaseEvent::Log {
                phase: "convert_nifs_v2",
                level: LogLevel::Warn,
                message,
            } if message.contains("NIF Havok/collision warning Meshes/BadHavok.nif")
                && message.contains("Havok blobs: failed to convert bhkRagdollSystem block")
        )));

        drop(owned);
    }

    fn run_fo76_static_nif(native_assets: bool) -> (Vec<u8>, Vec<u8>, Vec<PhaseEvent>) {
        let temp = tempfile::tempdir().unwrap();
        run_fo76_static_nif_in(temp.path(), native_assets, false)
    }

    fn run_fo76_static_nif_in(
        root: &Path,
        native_assets: bool,
        skip_existing: bool,
    ) -> (Vec<u8>, Vec<u8>, Vec<PhaseEvent>) {
        use crate::phase::{PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use nif_core_native::model::{NifFile, NifValue};
        use std::sync::atomic::AtomicBool;

        let src = root.join("Rock01.nif");
        let mod_dir = root.join("mod");
        let mut nif = NifFile::new("fo76");
        nif.blocks[0].set_field("Name", NifValue::String("Rock01".into()));
        let mut textures = vec![NifValue::String(String::new()); 15];
        textures[0] = NifValue::String("Rocks/Rock01_d.dds".into());
        textures[9] = NifValue::String("Rocks/Rock01_r.dds".into());
        textures[10] = NifValue::String("Rocks/Rock01_l.dds".into());
        nif.add_block(
            "BSShaderTextureSet",
            Some(indexmap::IndexMap::from([
                ("Num Textures".to_string(), NifValue::UInt(15)),
                ("Textures".to_string(), NifValue::Array(textures)),
            ])),
        );
        nif.save(Some(src.clone())).unwrap();
        let source_bytes = source_vfs::read(&src).unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                native_assets,
                ..Default::default()
            },
        })
        .unwrap();
        let events = owned.with(|run| -> Result<Vec<PhaseEvent>, RunError> {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "source_game": "fo76",
                "target_game": "fo4",
                "asset_prefix": "",
                "skip_existing": skip_existing,
                "nif_paths": [
                    { "source_path": "Meshes/Rocks/Rock01.nif", "resolved_path": src.to_string_lossy() }
                ]
            });
            let source_dir = root.join("source");
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            let report: PhaseReport = ConvertNifsV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))?;
            if !skip_existing {
                assert_eq!(report.assets_written, 1);
            }
            Ok(run.event_rx.try_iter().collect())
        })
        .unwrap();
        drop(owned);
        let written = source_vfs::read(mod_dir.join("data/Meshes/Rocks/Rock01.nif")).unwrap();
        (source_bytes, written, events)
    }

    fn texture_slot(nif_bytes: &[u8], slot: usize) -> String {
        use nif_core_native::model::{NifFile, NifValue};
        let nif = NifFile::from_bytes(nif_bytes, None).unwrap();
        let texset = nif
            .blocks
            .iter()
            .find(|block| block.type_name == "BSShaderTextureSet")
            .unwrap();
        match texset.get_field("Textures") {
            Some(NifValue::Array(items)) => match &items[slot] {
                NifValue::String(path) => path.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        }
    }

    #[test]
    fn native_assets_converts_an_fo76_mesh_but_keeps_its_texture_info() {
        let (source, written, _) = run_fo76_static_nif(true);
        assert_ne!(written, source);
        assert_eq!(crate::native_nifs::nif_stream_version(&written), Some(130));
        assert_eq!(texture_slot(&written, 9), "textures\\Rocks\\Rock01_r.dds");
        assert_eq!(texture_slot(&written, 8), "textures\\Rocks\\Rock01_l.dds");
    }

    #[test]
    fn a_rerun_that_keeps_existing_outputs_reconverts_meshes_the_other_mode_wrote() {
        let temp = tempfile::tempdir().unwrap();
        run_fo76_static_nif_in(temp.path(), true, false);

        let (_, rerun, events) = run_fo76_static_nif_in(temp.path(), false, true);
        assert_eq!(texture_slot(&rerun, 9), "");
        assert!(events.iter().any(|event| matches!(
            event,
            PhaseEvent::Log { message, .. } if message.contains("reconverting existing NIF(s)")
        )));

        let (_, rerun, _) = run_fo76_static_nif_in(temp.path(), true, true);
        assert_eq!(texture_slot(&rerun, 9), "textures\\Rocks\\Rock01_r.dds");
    }

    #[test]
    fn parse_nif_entries_reads_optional_flags_and_rejects_missing_fields() {
        let p = serde_json::json!({
            "nif_paths": [{
                "source_path": "Meshes/Foo.nif",
                "resolved_path": "/source/Foo.nif",
                "output_subpath": "Meshes/BACUP_Static/Foo.nif",
                "cloth_companions": ["C:/Starfield/Sleeves.nif"],
                "strip_cloth": true
            }]
        });

        let entries = parse_nif_entries(&p).expect("parse NIF entries");

        assert_eq!(entries.len(), 1);
        assert!(entries[0].strip_cloth);
        assert_eq!(entries[0].cloth_companions, vec![PathBuf::from("C:/Starfield/Sleeves.nif")]);

        let mut invalid = p.clone();
        invalid["nif_paths"][0]["cloth_companions"] = serde_json::json!([42]);
        assert!(parse_nif_entries(&invalid).is_err());

        let p = serde_json::json!({
            "nif_paths": [{
                "source_path": "Meshes/Workshop/Generator.nif",
                "resolved_path": "/source/Generator.nif",
                "workshop_wire_point": [3.5, 15.0, 77.0]
            }]
        });

        let entries = parse_nif_entries(&p).expect("parse NIF entries");

        assert_eq!(entries[0].workshop_wire_point, Some([3.5, 15.0, 77.0]));

        let p = serde_json::json!({
            "nif_paths": [{ "source_path": "Meshes/Foo.nif" }]
        });
        assert!(parse_nif_entries(&p).is_err());
    }

    #[test]
    fn rejected_workshop_conversion_reports_converter_error_not_missing_staged_file() {
        let temp = tempfile::tempdir().unwrap();
        let staged = temp.path().join("WorkshopPlayerVendingMachine01.nif");
        let mut entry = nif_entry("Meshes/SetDressing/Workshop/VendingMachines/Machine.nif");
        entry.workshop_wire_point = Some([0.0, 0.0, 64.0]);
        let rejected = ConvertFileReport {
            errors: vec!["block types absent from the FO4 runtime would fail the whole file load: BSCollisionQueryProxyExtraData x1".into()],
            ..ConvertFileReport::default()
        };

        let result = apply_workshop_edits(rejected, &staged, &entry);

        match classify_convert_result(result, source_vfs::is_file(&staged)) {
            NifConversionResult::Failed { message, .. } => {
                assert!(
                    message.contains("BSCollisionQueryProxyExtraData"),
                    "{message}"
                );
            }
            NifConversionResult::Written(_) => panic!("rejected conversion was published"),
        }
    }

    #[test]
    fn workshop_wire_point_is_added_to_nif_without_one() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Generator.nif");
        let mut nif = NifFile::new("fo4");
        nif.save(Some(path.clone())).unwrap();

        assert!(apply_workshop_wire_point(&path, [3.5, 15.0, 77.0]).unwrap());
        assert!(!apply_workshop_wire_point(&path, [3.5, 15.0, 77.0]).unwrap());
        assert!(has_parent_connect_point(&NifFile::load(&path).unwrap(), "P-WS-Snap"));
    }

    #[test]
    fn workshop_wire_point_keeps_source_authored_point() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Generator.nif");
        let mut nif = NifFile::new("fo4");
        upsert_parent_connect_point_translation(&mut nif, "p-ws-snap", [1.0, 2.0, 3.0]);
        nif.save(Some(path.clone())).unwrap();
        let before = source_vfs::read(&path).unwrap();

        assert!(!apply_workshop_wire_point(&path, [3.5, 15.0, 77.0]).unwrap());
        assert_eq!(source_vfs::read(&path).unwrap(), before);
    }

    #[test]
    fn apply_nif_relocation_namespaces_members_and_appends_absent() {
        let tmp = std::env::temp_dir().join("apply_nif_relocation_namespaces_members");
        let landscape = tmp.join("meshes").join("landscape");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&landscape).unwrap();
        std::fs::write(landscape.join("present.nif"), b"nif").unwrap();
        std::fs::write(landscape.join("rock01.nif"), b"nif").unwrap();

        let members: std::collections::HashSet<String> = [
            "meshes/landscape/present.nif".to_string(),
            "meshes/landscape/rock01.nif".to_string(),
        ]
        .into_iter()
        .collect();

        let mut entries = vec![
            nif_entry("Meshes/Landscape/Present.nif"),
            nif_entry("Meshes/Clutter/Unique.nif"),
        ];

        apply_nif_relocation(&mut entries, &members, "FO76", &tmp);

        let present = entries
            .iter()
            .find(|e| e.source_path == "Meshes/Landscape/Present.nif")
            .unwrap();
        assert_eq!(present.asset_namespace.as_deref(), Some("FO76"));
        assert_eq!(present.material_namespace.as_deref(), Some("FO76"));
        assert_eq!(
            present.output_subpath.as_deref(),
            Some("meshes/FO76/landscape/present.nif")
        );

        let unique = entries
            .iter()
            .find(|e| e.source_path == "Meshes/Clutter/Unique.nif")
            .unwrap();
        assert!(unique.asset_namespace.is_none());
        assert!(unique.material_namespace.is_none());
        assert!(unique.output_subpath.is_none());

        let rock = entries
            .iter()
            .find(|e| e.source_path == "meshes/landscape/rock01.nif")
            .unwrap();
        assert_eq!(rock.asset_namespace.as_deref(), Some("FO76"));
        assert_eq!(
            rock.output_subpath.as_deref(),
            Some("meshes/FO76/landscape/rock01.nif")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn shared_nif_originals_respect_landscape_and_interior_exclusions() {
        let root = tempfile::tempdir().unwrap();
        let landscape = "landscape/rocks/rockcliff01.nif";
        let interior = "interiors/hightech/lgrooms/hitlgrmbotwallcurve01.nif";
        let cart = "setdressing/shoppingcart/shoppingcart.nif";
        let members = [landscape, interior].map(|p| format!("meshes/{p}")).into_iter().collect();
        let mesh_only = [format!("meshes/{interior}")].into_iter().collect();
        let mut entries = vec![nif_entry(landscape), nif_entry(interior), nif_entry(cart)];
        entries[2].movable_world_model = Some(true);
        apply_nif_relocation_with_dependencies(&mut entries, &members, &mesh_only, "FO76", root.path(), &Default::default());
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].output_subpath, Some(format!("meshes/FO76/{landscape}")));
        assert_eq!(entries[1].output_subpath, Some(format!("meshes/FO76/{interior}")));
        assert_eq!(entries[1].material_namespace, None);
        assert_eq!(entries[2].output_subpath, None);
        assert_eq!(nif_output_path(root.path(), &entries[2]), root.path().join("data/Meshes").join(cart));
        assert_eq!(entries[2].movable_world_model, Some(true));
    }

    #[test]
    fn apply_nif_relocation_preserves_first_person_armor_variants() {
        let source_dir = tempfile::tempdir().unwrap();
        let source = "meshes/armor/dragonbone/dragonbonegauntlets_1.nif";
        let members: std::collections::HashSet<String> = [source.to_string()].into_iter().collect();
        for output in [
            "Meshes/FirstPerson/Armor/Dragonbone/DragonboneGauntlets_1.nif",
            "Meshes/Skyrim/FirstPerson/Armor/Dragonbone/DragonboneGauntlets_1.nif",
        ] {
            for mesh_only in [false, true] {
                let mut first_person = nif_entry(source);
                first_person.output_subpath = Some(output.to_string());
                first_person.target_skeleton = Some(PathBuf::from("first_person_skeleton.nif"));
                let mut entries = vec![nif_entry(source), first_person];
                let mesh_only_members = if mesh_only {
                    members.clone()
                } else {
                    Default::default()
                };
                for _ in 0..2 {
                    apply_nif_relocation_with_dependencies(
                        &mut entries,
                        &members,
                        &mesh_only_members,
                        "Skyrim",
                        source_dir.path(),
                        &Default::default(),
                    );
                }
                assert_eq!(entries.len(), 2);
                assert_eq!(
                    entries[0].output_subpath.as_deref(),
                    Some("meshes/Skyrim/armor/dragonbone/dragonbonegauntlets_1.nif")
                );
                assert_eq!(
                    entries[1].output_subpath.as_deref(),
                    Some("meshes/Skyrim/firstperson/armor/dragonbone/dragonbonegauntlets_1.nif")
                );
                assert_eq!(
                    entries[1].target_skeleton.as_deref(),
                    Some(Path::new("first_person_skeleton.nif"))
                );
            }
        }
    }

    #[test]
    fn apply_nif_relocation_mesh_only_member_keeps_material_and_texture_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let lgrooms = tmp
            .path()
            .join("meshes")
            .join("interiors")
            .join("hightech")
            .join("lgrooms");
        std::fs::create_dir_all(&lgrooms).unwrap();
        std::fs::write(lgrooms.join("present.nif"), b"nif").unwrap();
        std::fs::write(lgrooms.join("absent.nif"), b"nif").unwrap();
        let members: std::collections::HashSet<String> = [
            "meshes/interiors/hightech/lgrooms/present.nif".to_string(),
            "meshes/interiors/hightech/lgrooms/absent.nif".to_string(),
        ]
        .into_iter()
        .collect();
        let mut entries = vec![nif_entry("Meshes/Interiors/HighTech/LgRooms/Present.nif")];

        apply_nif_relocation_with_dependencies(
            &mut entries,
            &members,
            &members,
            "FO76",
            tmp.path(),
            &Default::default(),
        );

        let present = entries
            .iter()
            .find(|e| e.source_path == "Meshes/Interiors/HighTech/LgRooms/Present.nif")
            .unwrap();
        assert_eq!(
            present.output_subpath.as_deref(),
            Some("meshes/FO76/interiors/hightech/lgrooms/present.nif")
        );
        assert!(present.asset_namespace.is_none());
        assert!(present.material_namespace.is_none());

        let absent = entries
            .iter()
            .find(|e| e.source_path == "meshes/interiors/hightech/lgrooms/absent.nif")
            .unwrap();
        assert_eq!(
            absent.output_subpath.as_deref(),
            Some("meshes/FO76/interiors/hightech/lgrooms/absent.nif")
        );
        assert!(absent.asset_namespace.is_none());
        assert!(absent.material_namespace.is_none());
    }

    #[test]
    fn apply_nif_relocation_appended_mesh_only_member_namespaces_relocated_materials() {
        use indexmap::IndexMap;
        use nif_core_native::model::{NifFile, NifValue};

        let tmp = tempfile::tempdir().unwrap();
        let mesh = "meshes/setdressing/acducts/acductlgsplit01.nif";
        let nif_path = tmp.path().join(mesh);
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        let mut nif = NifFile::new("fo76");
        let mut fields = IndexMap::new();
        fields.insert(
            "Name".to_string(),
            NifValue::String("Materials\\SetDressing\\ACDucts\\ACDuctsMed01.BGSM".to_string()),
        );
        nif.add_block("BSLightingShaderProperty", Some(fields));
        nif.save(Some(nif_path)).unwrap();

        let members: std::collections::HashSet<String> = [
            mesh.to_string(),
            "materials/setdressing/acducts/acductsmed01.bgsm".to_string(),
        ]
        .into_iter()
        .collect();
        let mesh_only: std::collections::HashSet<String> = [mesh.to_string()].into_iter().collect();
        let mut entries = Vec::new();

        apply_nif_relocation_with_dependencies(
            &mut entries,
            &members,
            &mesh_only,
            "FO76",
            tmp.path(),
            &Default::default(),
        );

        let entry = &entries[0];
        assert_eq!(
            entry.output_subpath.as_deref(),
            Some("meshes/FO76/setdressing/acducts/acductlgsplit01.nif")
        );
        assert_eq!(entry.material_namespace.as_deref(), Some("FO76"));
        assert_eq!(
            entry.material_namespace_paths,
            vec!["materials/setdressing/acducts/acductsmed01.bgsm"]
        );
        assert!(entry.asset_namespace.is_none());
    }

    #[test]
    fn apply_nif_relocation_selectively_namespaces_nonmember_relocated_material() {
        use indexmap::IndexMap;
        use nif_core_native::model::{NifFile, NifValue};

        let tmp = std::env::temp_dir()
            .join("apply_nif_relocation_namespaces_nonmember_referencing_relocated_material");
        let nif_path = tmp
            .join("meshes")
            .join("landscape")
            .join("trees")
            .join("treeforest03.nif");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();

        let mut nif = NifFile::new("fo76");
        let mut fields = IndexMap::new();
        fields.insert(
            "Name".to_string(),
            NifValue::String("Materials\\Landscape\\Trees\\TreeForestBare.BGSM".to_string()),
        );
        nif.add_block("BSLightingShaderProperty", Some(fields));
        nif.save(Some(nif_path.clone())).unwrap();

        let members: std::collections::HashSet<String> =
            ["materials/landscape/trees/treeforestbare.bgsm".to_string()]
                .into_iter()
                .collect();
        let mut entries = vec![nif_entry("Meshes/Landscape/Trees/TreeForest03.nif")];

        apply_nif_relocation(&mut entries, &members, "FO76", &tmp);

        let entry = &entries[0];
        assert_eq!(entry.material_namespace.as_deref(), Some("FO76"));
        assert!(entry.asset_namespace.is_none());
        assert!(entry.output_subpath.is_none());
        assert_eq!(
            entry.material_namespace_paths,
            vec!["materials/landscape/trees/treeforestbare.bgsm"]
        );
        assert!(entry.asset_namespace_paths.is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn apply_nif_relocation_namespaces_absolute_fo76_material_without_data_segment() {
        use indexmap::IndexMap;
        use nif_core_native::model::{NifFile, NifValue};

        let tmp = std::env::temp_dir()
            .join("apply_nif_relocation_namespaces_absolute_fo76_material_without_data_segment");
        let nif_path = tmp
            .join("meshes")
            .join("landscape")
            .join("dirtcliffs")
            .join("ecliffgrassstr01.nif");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();

        let mut nif = NifFile::new("fo76");
        let mut fields = IndexMap::new();
        fields.insert(
            "Name".to_string(),
            NifValue::String(
                r"C:\Projects\76\Build\PC\Materials\Landscape\Rocks\MtnTopCliff_Tiled01.BGSM"
                    .to_string(),
            ),
        );
        nif.add_block("BSLightingShaderProperty", Some(fields));
        nif.save(Some(nif_path.clone())).unwrap();

        let members: std::collections::HashSet<String> =
            ["materials/landscape/rocks/mtntopcliff_tiled01.bgsm".to_string()]
                .into_iter()
                .collect();
        let mut entries = vec![nif_entry(
            "Meshes/Landscape/DirtCliffs/ECliffGrassStr01.nif",
        )];

        apply_nif_relocation(&mut entries, &members, "FO76", &tmp);

        let entry = &entries[0];
        assert_eq!(entry.material_namespace.as_deref(), Some("FO76"));
        assert_eq!(
            entry.material_namespace_paths,
            vec!["materials/landscape/rocks/mtntopcliff_tiled01.bgsm"]
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Guards the "purple tree" bug: a colliding landscape mesh must relocate from the FO76 source, not the FO4 dir the phase param names.
    #[test]
    fn convert_nifs_relocation_member_resolves_from_config_source_not_phase_param() {
        use crate::phase::{PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use indexmap::IndexMap;
        use nif_core_native::model::{NifFile, NifValue};
        use std::sync::atomic::AtomicBool;

        fn write_material_nif(path: &Path, material: &str) {
            let mut nif = NifFile::new("fo76");
            let mut fields = IndexMap::new();
            fields.insert("Name".to_string(), NifValue::String(material.to_string()));
            nif.add_block("BSLightingShaderProperty", Some(fields));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            nif.save(Some(path.to_path_buf())).unwrap();
        }

        let tmp =
            std::env::temp_dir().join("convert_nifs_relocation_member_resolves_from_config_source");
        let _ = std::fs::remove_dir_all(&tmp);
        let fo76 = tmp.join("fo76");
        let fo4 = tmp.join("fo4");
        let mod_dir = tmp.join("mod");
        let member = "meshes/landscape/x.nif";
        let member_native = member.replace('/', std::path::MAIN_SEPARATOR_STR);
        write_material_nif(
            &fo76.join(&member_native),
            "Materials\\Landscape\\Fo76Mat.bgsm",
        );
        write_material_nif(
            &fo4.join(&member_native),
            "Materials\\Landscape\\Fo4Mat.bgsm",
        );

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                source_extracted_dir: Some(fo76.clone()),
                target_extracted_dir: Some(fo4.clone()),
                base_asset_relocation_mesh_roots: vec!["meshes/landscape".to_string()],
                base_asset_namespace: "FO76".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            assert!(
                run.relocation_members.contains(member),
                "colliding mesh should be a relocation member"
            );
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "source_game": "fo76",
                "target_game": "fo4",
                "asset_prefix": "",
                "nif_paths": []
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &fo4,
                target_extracted_dir: Some(fo4.as_path()),
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertNifsV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
        assert_eq!(report.assets_written, 1);

        let out = mod_dir.join("data/meshes/FO76/landscape/x.nif");
        let refs = NifFile::load(&out).unwrap().referenced_asset_paths();
        let joined = refs.materials.join(",");
        assert!(
            joined.contains("fo76mat"),
            "relocated NIF must carry the FO76 source material, got {joined:?}"
        );
        assert!(
            !joined.contains("fo4mat"),
            "relocated NIF must NOT carry the FO4 base material, got {joined:?}"
        );

        drop(owned);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    use nif_core_native::skeleton_repose::skeleton_bind_consistency;

    fn rz(deg: f64) -> [[f64; 3]; 3] {
        let r = deg.to_radians();
        let (s, c) = r.sin_cos();
        [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
    }

    fn transpose3(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
        [
            [m[0][0], m[1][0], m[2][0]],
            [m[0][1], m[1][1], m[2][1]],
            [m[0][2], m[1][2], m[2][2]],
        ]
    }

    fn apply3(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    }

    fn rot_struct(m: [[f64; 3]; 3]) -> NifValue {
        let mut f = IndexMap::new();
        for (k, v) in [
            ("m11", m[0][0]),
            ("m21", m[0][1]),
            ("m31", m[0][2]),
            ("m12", m[1][0]),
            ("m22", m[1][1]),
            ("m32", m[1][2]),
            ("m13", m[2][0]),
            ("m23", m[2][1]),
            ("m33", m[2][2]),
        ] {
            f.insert(k.to_string(), NifValue::Float(v));
        }
        NifValue::Struct(f)
    }

    fn vec_struct(t: [f64; 3]) -> NifValue {
        let mut f = IndexMap::new();
        f.insert("x".to_string(), NifValue::Float(t[0]));
        f.insert("y".to_string(), NifValue::Float(t[1]));
        f.insert("z".to_string(), NifValue::Float(t[2]));
        NifValue::Struct(f)
    }

    fn add_skel_bone(
        nif: &mut NifFile,
        name: &str,
        rot: [[f64; 3]; 3],
        trans: [f64; 3],
        children: &[usize],
    ) -> usize {
        let mut fields = IndexMap::new();
        fields.insert("Name".to_string(), NifValue::String(name.to_string()));
        fields.insert("Translation".to_string(), vec_struct(trans));
        fields.insert("Rotation".to_string(), rot_struct(rot));
        fields.insert(
            "Num Children".to_string(),
            NifValue::UInt(children.len() as u64),
        );
        fields.insert(
            "Children".to_string(),
            NifValue::Array(children.iter().map(|c| NifValue::Ref(*c as i32)).collect()),
        );
        nif.add_block("NiNode", Some(fields))
    }

    fn adopted(data_root: &Path, paths: &[&Path]) -> (regen_core::Sink, crate::modt_manifest::OutputNifDependencies) {
        let sink = regen_core::Sink::loose(data_root.to_path_buf());
        let by = JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, b"test", &[]) };
        for path in paths {
            outputs::adopt(&sink, path, by).unwrap();
        }
        (sink, Default::default())
    }

    fn fo76_fixes_stage<'s>(
        data_root: &'s Path,
        ownership: &'s DestinationOwnership,
        reporter: &'s ProgressReporter,
    ) -> NifStage<'s> {
        NifStage {
            source_game: "fo76",
            target_game: "fo4",
            mod_path: data_root.parent().unwrap(),
            data_root,
            bgsm_output_dir: None,
            emit_first_person: false,
            stage_key: [0; 32],
            reads: NifReads::default(),
            deferred_relocation: None,
            options: ConvertFileOptions::default(),
            native_starfield: false,
            fo76_fixes: true,
            vehicles: None,
            destructible: None,
            material_swaps: HashMap::new(),
            ownership,
            publication_lock: Mutex::new(()),
            reporter,
        }
    }

    #[test]
    fn fo76_fixes_edit_only_the_worn_pip_boy_meshes_and_report_their_dependencies() {
        use crate::phase::pipboy2000_nifs::tests::{fo76_style_first_person, fo76_style_third_person};
        let tmp = tempfile::tempdir().unwrap();
        let data_root = tmp.path().join("data");
        let assets = data_root.join("Meshes/Pipboy2000/CharacterAssets");
        std::fs::create_dir_all(&assets).unwrap();
        let first_person = assets.join("PipBoy2000_1.nif");
        let third_person = assets.join("PipBoy2000.nif");
        let other = assets.join("Pipboy2000_InventoryObject.nif");
        fo76_style_first_person().0.save(Some(first_person.clone())).unwrap();
        fo76_style_third_person().save(Some(third_person.clone())).unwrap();
        fo76_style_first_person().0.save(Some(other.clone())).unwrap();
        let ownership = DestinationOwnership::default();
        let reporter = ProgressReporter::new("convert_nifs_v2", 3, crossbeam_channel::unbounded().0);
        let stage = fo76_fixes_stage(&data_root, &ownership, &reporter);

        let mut fixes = Fo76Fixes::default();
        for path in [&first_person, &third_person] {
            let dependencies = stage.apply_fo76_fixes(path, path, &mut fixes).expect("worn mesh changed");
            assert_eq!(dependencies.digest, *blake3::hash(&source_vfs::read(path).unwrap()).as_bytes());
        }
        assert!(stage.apply_fo76_fixes(&other, &other, &mut fixes).is_none());
        assert_eq!(fixes.rigid_shapes, 2);
        assert!(fixes.screen_glow_fixed);
        assert!(fixes.failures.is_empty(), "{:?}", fixes.failures);
        let untouched = NifFile::load(&other).unwrap();
        assert!(untouched.blocks.iter().any(|b| b.type_name == "BSSkin::Instance"));

        let mut again = Fo76Fixes::default();
        for path in [&first_person, &third_person] {
            assert!(stage.apply_fo76_fixes(path, path, &mut again).is_none());
        }
        assert_eq!(again.rigid_shapes, 0);
        assert!(!again.screen_glow_fixed);
    }

    #[test]
    fn floater_projectile_node_is_added_under_head_once() {
        let tmp = tempfile::tempdir().unwrap();
        let character_assets = tmp
            .path()
            .join("data/Meshes/Actors/Floater/CharacterAssets");
        std::fs::create_dir_all(&character_assets).unwrap();
        let skeleton_path = character_assets.join("skeleton.nif");
        let mut skeleton = NifFile::new("fo4");
        let head_id = add_skel_bone(
            &mut skeleton,
            "HEAD",
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            [0.0, 0.0, 0.0],
            &[],
        );
        skeleton.save(Some(skeleton_path.clone())).unwrap();
        let (sink, dependencies) = adopted(&tmp.path().join("data"), &[&skeleton_path]);

        assert!(ensure_floater_projectile_node(&tmp.path().join("data"), &sink, &dependencies));
        let skeleton = NifFile::load(&skeleton_path).unwrap();
        let projectile_ids: Vec<usize> = skeleton
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(id, block)| match block.get_field("Name") {
                Some(NifValue::String(name)) if name == "ProjectileNode" => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(projectile_ids.len(), 1);
        let projectile_id = projectile_ids[0];
        assert_eq!(
            skeleton.blocks[projectile_id]
                .get_field("Flags")
                .map(NifValue::as_i64),
            Some(14)
        );
        assert!(matches!(
            skeleton.blocks[projectile_id].get_field("Translation"),
            Some(NifValue::Vec3([0.0, 15.0, 0.0])) | Some(NifValue::Struct(_))
        ));
        assert!(matches!(
            skeleton.blocks[head_id].get_field("Children"),
            Some(NifValue::Array(children))
                if children.iter().any(|child| matches!(child, NifValue::Ref(id) if *id == projectile_id as i32))
        ));

        assert!(!ensure_floater_projectile_node(&tmp.path().join("data"), &sink, &dependencies));
        let bytes = source_vfs::read(&skeleton_path).unwrap();
        assert_eq!(sink.receipts()[0].blake3, *blake3::hash(&bytes).as_bytes());
        assert!(dependencies.matching(&skeleton_path, &bytes).is_some());
        let skeleton = NifFile::load(&skeleton_path).unwrap();
        assert_eq!(
            skeleton
                .blocks
                .iter()
                .filter(|block| matches!(block.get_field("Name"), Some(NifValue::String(name)) if name == "ProjectileNode"))
                .count(),
            1
        );
    }

    /// A `Prn`-attached anim object with scene motion baked onto its root: translation keys and a frame-0 rotation.
    fn write_anim_object(path: &Path, translation_keys: usize) {
        let mut nif = NifFile::new("fo4");

        let mut prn = IndexMap::new();
        prn.insert("Name".to_string(), NifValue::String("Prn".to_string()));
        prn.insert(
            "String Data".to_string(),
            NifValue::String("AnimObjectR1".to_string()),
        );
        let prn_id = nif.add_block("NiStringExtraData", Some(prn));

        let mut bsx = IndexMap::new();
        bsx.insert("Name".to_string(), NifValue::String("BSX".to_string()));
        bsx.insert("Integer Data".to_string(), NifValue::UInt(1));
        let bsx_id = nif.add_block("BSXFlags", Some(bsx));

        let mut keys = Vec::new();
        for i in 0..translation_keys {
            let mut key = IndexMap::new();
            key.insert("Time".to_string(), NifValue::Float(i as f64 / 30.0));
            key.insert(
                "Value".to_string(),
                NifValue::Vec3([14.0, 3.6, 60.3 + i as f32]),
            );
            keys.push(NifValue::Struct(key));
        }
        let mut translations = IndexMap::new();
        translations.insert("Num Keys".to_string(), NifValue::UInt(keys.len() as u64));
        translations.insert("Interpolation".to_string(), NifValue::UInt(1));
        translations.insert("Keys".to_string(), NifValue::Array(keys));

        let mut data = IndexMap::new();
        data.insert("Num Rotation Keys".to_string(), NifValue::UInt(1));
        data.insert(
            "Rotation Type".to_string(),
            NifValue::String("LINEAR_KEY".to_string()),
        );
        data.insert(
            "Quaternion Keys".to_string(),
            NifValue::Array(vec![NifValue::Struct({
                let mut key = IndexMap::new();
                key.insert("Time".to_string(), NifValue::Float(0.0));
                key.insert(
                    "Value".to_string(),
                    NifValue::Quaternion([-0.011, 0.955, -0.046, 0.291]),
                );
                key
            })]),
        );
        data.insert("Translations".to_string(), NifValue::Struct(translations));
        let data_id = nif.add_block("NiTransformData", Some(data));

        let mut interpolator = IndexMap::new();
        interpolator.insert("Data".to_string(), NifValue::Ref(data_id as i32));
        let interpolator_id = nif.add_block("NiTransformInterpolator", Some(interpolator));

        let mut controller = IndexMap::new();
        controller.insert("Flags".to_string(), NifValue::UInt(76));
        controller.insert("Frequency".to_string(), NifValue::Float(1.0));
        controller.insert("Stop Time".to_string(), NifValue::Float(24.2));
        controller.insert(
            "Interpolator".to_string(),
            NifValue::Ref(interpolator_id as i32),
        );
        let controller_id = nif.add_block("NiTransformController", Some(controller));

        let mut root = IndexMap::new();
        root.insert(
            "Name".to_string(),
            NifValue::String("Binoculars".to_string()),
        );
        root.insert("Num Extra Data List".to_string(), NifValue::UInt(2));
        root.insert(
            "Extra Data List".to_string(),
            NifValue::Array(vec![
                NifValue::Ref(prn_id as i32),
                NifValue::Ref(bsx_id as i32),
            ]),
        );
        root.insert(
            "Controller".to_string(),
            NifValue::Ref(controller_id as i32),
        );
        root.insert("Flags".to_string(), NifValue::UInt(14));
        root.insert("Translation".to_string(), NifValue::Vec3([0.0, 0.0, 0.0]));
        root.insert(
            "Rotation".to_string(),
            NifValue::Matrix33([
                [0.826, -0.095, 0.555],
                [-0.082, -0.995, -0.048],
                [0.557, -0.006, -0.830],
            ]),
        );
        root.insert("Scale".to_string(), NifValue::Float(1.0));
        root.insert("Num Children".to_string(), NifValue::UInt(0));
        root.insert("Children".to_string(), NifValue::Array(Vec::new()));
        let root_id = nif.add_block("NiNode", Some(root));
        nif.header.footer_roots = vec![root_id as i32];

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        nif.save(Some(path.to_path_buf())).unwrap();
    }

    #[test]
    fn anim_object_root_scene_trajectory_is_neutralized() {
        let tmp = tempfile::tempdir().unwrap();
        let data_root = tmp.path().join("data");
        let animated = data_root.join("Meshes/AnimObjects/AnimObjectBinoculars.nif");
        let still = data_root.join("Meshes/DLC01/AnimObjects/Static.nif");
        let unrelated = data_root.join("Meshes/Weapons/Binoculars/Binoculars.nif");
        write_anim_object(&animated, 678);
        write_anim_object(&still, 0);
        write_anim_object(&unrelated, 678);

        let ownership = DestinationOwnership::default();
        let reporter = ProgressReporter::new("convert_nifs_v2", 3, crossbeam_channel::unbounded().0);
        let stage = fo76_fixes_stage(&data_root, &ownership, &reporter);
        let mut fixes = Fo76Fixes::default();
        let changed: Vec<bool> = [&animated, &still, &unrelated]
            .into_iter()
            .map(|path| stage.apply_fo76_fixes(path, path, &mut fixes).is_some())
            .collect();
        assert_eq!(changed, [true, false, false]);
        assert_eq!(fixes.anim_objects_scanned, 2, "both AnimObjects trees count");
        assert_eq!(fixes.anim_objects_normalized, ["AnimObjectBinoculars.nif"]);

        let fixed = NifFile::load(&animated).unwrap();
        let root_id = fixed.header.footer_roots[0] as usize;
        assert_eq!(
            fixed.blocks[root_id].get_field("Controller"),
            Some(&NifValue::Ref(-1)),
            "root controller must be dropped"
        );
        let rotation = fixed.blocks[root_id].get_field("Rotation").unwrap();
        for (member, expected) in [
            ("m11", 1.0),
            ("m21", 0.0),
            ("m31", 0.0),
            ("m12", 0.0),
            ("m22", 1.0),
            ("m32", 0.0),
            ("m13", 0.0),
            ("m23", 0.0),
            ("m33", 1.0),
        ] {
            let actual = match rotation {
                NifValue::Struct(fields) => match fields.get(member) {
                    Some(NifValue::Float(value)) => *value,
                    other => panic!("unexpected rotation member {member}: {other:?}"),
                },
                NifValue::Matrix33(m) => {
                    let row = member.as_bytes()[2] - b'1';
                    let col = member.as_bytes()[1] - b'1';
                    m[row as usize][col as usize] as f64
                }
                other => panic!("unexpected rotation encoding {other:?}"),
            };
            assert!(
                (actual - expected).abs() < 1e-6,
                "baked scene rotation must be cleared so the attach bone owns the pose ({member} = {actual})"
            );
        }
        assert!(
            !fixed
                .blocks
                .iter()
                .any(|block| block.type_name.starts_with("NiTransform")),
            "controller chain must be gone"
        );
        assert!(
            fixed.blocks.iter().any(
                |block| matches!(block.get_field("String Data"), Some(NifValue::String(v)) if v == "AnimObjectR1")
            ),
            "the Prn attachment must survive"
        );
        assert_eq!(
            fixed
                .blocks
                .iter()
                .find(|block| block.type_name == "BSXFlags")
                .and_then(|block| block.get_field("Integer Data"))
                .map(NifValue::as_i64),
            Some(0),
            "the animated BSX bit must be cleared with the controller"
        );

        for untouched in [&still, &unrelated] {
            let nif = NifFile::load(untouched).unwrap();
            let root_id = nif.header.footer_roots[0] as usize;
            assert!(
                matches!(nif.blocks[root_id].get_field("Controller"), Some(NifValue::Ref(id)) if *id >= 0),
                "{} must keep its root controller",
                untouched.display()
            );
        }
    }

    /// Body mesh with a BSSkin chain binding BoneA (world Rz(30)+t) and BoneB (world Rz(75)+t).
    fn write_body_mesh(path: &Path) {
        let bind_entry = |rot: [[f64; 3]; 3], trans: [f64; 3]| {
            let br = transpose3(rot);
            let bt = apply3(br, trans).map(|x| -x);
            let mut sphere = IndexMap::new();
            sphere.insert("Center".to_string(), NifValue::Vec3([0.0, 0.0, 0.0]));
            sphere.insert("Radius".to_string(), NifValue::Float(0.0));
            let mut e = IndexMap::new();
            e.insert("Bounding Sphere".to_string(), NifValue::Struct(sphere));
            e.insert("Rotation".to_string(), rot_struct(br));
            e.insert("Translation".to_string(), vec_struct(bt));
            e.insert("Scale".to_string(), NifValue::Float(1.0));
            NifValue::Struct(e)
        };

        let mut nif = NifFile::new("fo4");
        let a = add_skel_bone(&mut nif, "BoneA", rz(30.0), [10.0, 0.0, 0.0], &[]);
        let b = add_skel_bone(&mut nif, "BoneB", rz(75.0), [10.0, 20.0, 0.0], &[]);

        let mut data_fields = IndexMap::new();
        data_fields.insert("Num Bones".to_string(), NifValue::UInt(2));
        data_fields.insert(
            "Bone List".to_string(),
            NifValue::Array(vec![
                bind_entry(rz(30.0), [10.0, 0.0, 0.0]),
                bind_entry(rz(75.0), [10.0, 20.0, 0.0]),
            ]),
        );
        let data = nif.add_block("BSSkin::BoneData", Some(data_fields));

        let mut inst = IndexMap::new();
        inst.insert("Data".to_string(), NifValue::Ref(data as i32));
        inst.insert("Skin Partition".to_string(), NifValue::Ref(-1));
        inst.insert("Skeleton Root".to_string(), NifValue::Ref(0));
        inst.insert("Num Bones".to_string(), NifValue::UInt(2));
        inst.insert(
            "Bones".to_string(),
            NifValue::Array(vec![NifValue::Ref(a as i32), NifValue::Ref(b as i32)]),
        );
        nif.add_block("BSSkin::Instance", Some(inst));

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        nif.save(Some(path.to_path_buf())).unwrap();
    }

    fn body_bind_map(body_path: &Path) -> HashMap<String, BindMatrix> {
        collect_bind_matrices_by_name(&NifFile::load(body_path).unwrap())
    }

    #[test]
    fn repose_creature_skeletons_fixes_broken_and_keeps_consistent_skeletons() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let ca = tmp.join("data/Meshes/Actors/TestCreature/CharacterAssets");
        write_body_mesh(&ca.join("TestCreature.nif"));

        let skel_path = ca.join("skeleton.nif");
        let mut skel = NifFile::new("fo4");
        let b = add_skel_bone(&mut skel, "BoneB", rz(0.0), [0.0; 3], &[]);
        add_skel_bone(&mut skel, "BoneA", rz(0.0), [0.0; 3], &[b]);
        skel.save(Some(skel_path.clone())).unwrap();

        let bind = body_bind_map(&ca.join("TestCreature.nif"));
        let (before, total) =
            skeleton_bind_consistency(&NifFile::load(&skel_path).unwrap(), &bind, REPOSE_TOL);
        assert_eq!((before, total), (0, 2), "raw skeleton is inconsistent");

        let (sink, dependencies) = adopted(&tmp.join("data"), &[&skel_path]);
        let summary = repose_creature_skeletons(&tmp.join("data"), &sink, &dependencies);
        assert_eq!(summary.files_scanned, 1);
        assert_eq!(summary.files_reposed, 1);
        assert_eq!(summary.bones_reposed, 2);

        let (after, total) =
            skeleton_bind_consistency(&NifFile::load(&skel_path).unwrap(), &bind, REPOSE_TOL);
        assert_eq!(after, total, "every skinned bone consistent after repose");
        let _ = std::fs::remove_dir_all(&tmp);

        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        let ca = tmp.join("data/Meshes/Actors/TestCreature/CharacterAssets");
        write_body_mesh(&ca.join("TestCreature.nif"));

        // localA = W_A, localB = inv(W_A) @ W_B.
        let ra = rz(30.0);
        let ta = [10.0, 0.0, 0.0];
        let rb = rz(75.0);
        let tb = [10.0, 20.0, 0.0];
        let rat = transpose3(ra);
        let mut lb_rot = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                lb_rot[i][j] = rat[i][0] * rb[0][j] + rat[i][1] * rb[1][j] + rat[i][2] * rb[2][j];
            }
        }
        let lb_trans = apply3(rat, [tb[0] - ta[0], tb[1] - ta[1], tb[2] - ta[2]]);

        let skel_path = ca.join("skeleton.nif");
        let mut skel = NifFile::new("fo4");
        let b = add_skel_bone(&mut skel, "BoneB", lb_rot, lb_trans, &[]);
        add_skel_bone(&mut skel, "BoneA", ra, ta, &[b]);
        skel.save(Some(skel_path.clone())).unwrap();

        let bind = body_bind_map(&ca.join("TestCreature.nif"));
        let (before, total) =
            skeleton_bind_consistency(&NifFile::load(&skel_path).unwrap(), &bind, REPOSE_TOL);
        assert_eq!((before, total), (2, 2), "skeleton already consistent");

        let bytes_before = source_vfs::read(&skel_path).unwrap();
        let (sink, dependencies) = adopted(&tmp.join("data"), &[&skel_path]);
        let summary = repose_creature_skeletons(&tmp.join("data"), &sink, &dependencies);
        assert_eq!(summary.files_scanned, 1);
        assert_eq!(
            summary.files_reposed, 0,
            "no-op gate must not rewrite skeleton"
        );
        let bytes_after = source_vfs::read(&skel_path).unwrap();
        assert_eq!(
            bytes_before, bytes_after,
            "skeleton.nif must be byte-identical"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn key_entry(resolved: &Path) -> NifEntry {
        NifEntry {
            source_path: "meshes/clutter/crate.nif".into(),
            resolved_path: resolved.to_string_lossy().into_owned(),
            output_subpath: None,
            asset_namespace: None,
            material_namespace: None,
            asset_namespace_paths: Vec::new(),
            material_namespace_paths: Vec::new(),
            weapon_role: None,
            target_skeleton: None,
            cloth_companions: Vec::new(),
            strip_cloth: false,
            workshop_wire_point: None,
            movable_world_model: None,
            starfield_animation: None,
            starfield_weapon_animation: None,
            female_model: false,
            creature_rig: false,
        }
    }

    fn touch(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn worn_models_pick_the_body_or_skeleton_they_are_fitted_to() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("debug/legacy_worn_models.json"), br#"[
            {"model": "armor\\iron\\f\\cuirass_1.nif", "head": false, "female": true, "female_refit": false, "child": false},
            {"model": "armor\\iron\\m\\cuirass_1.nif", "head": false, "female": false, "female_refit": false, "child": false},
            {"model": "clothes\\childrenclothes\\f\\torso01_1.nif", "head": false, "female": true, "female_refit": false, "child": true},
            {"model": "actors\\draugr\\beard.nif", "head": true, "female": false, "female_refit": false, "child": false, "creature": true}
        ]"#);
        let mut entries: Vec<NifEntry> = ["Armor/Iron/F/Cuirass_1.nif", "Armor/Iron/M/Cuirass_1.nif", "Clothes/ChildrenClothes/F/Torso01_1.nif", "Clutter/Bucket.nif", "Actors/Draugr/Beard.nif"]
            .map(|model| NifEntry { output_subpath: Some(format!("Meshes/{model}")), ..key_entry(Path::new("x.nif")) })
            .into();
        mark_worn_models(&mut entries, &crate::phase::gamebryo_nifs::load_worn_models(dir.path()).unwrap());
        assert_eq!(entries.iter().map(|entry| entry.female_model).collect::<Vec<_>>(), [true, false, false, false, false]);
        assert_eq!(entries.iter().map(|entry| entry.creature_rig).collect::<Vec<_>>(), [false, false, false, false, true]);
    }

    #[test]
    fn nif_job_keys_cover_the_source_skeleton_companions_and_the_files_it_references() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source/meshes/clutter/crate.nif");
        nif_core_native::legacy_samples::write_crate(&source);
        let root = tmp.path().join("source");
        let references = NifFile::load_referenced_asset_paths(&source).unwrap();
        let referenced = root.join(references.textures.first().expect("the fixture names a texture"));
        touch(&referenced, b"texture");
        let reads = NifReads { source_roots: vec![root.clone()], dependencies: Some(Default::default()) };
        let mod_path = tmp.path().join("mod");
        let key = |entry: &NifEntry, stage: &[u8; 32]| nif_job_ref(stage, &mod_path, entry, &reads).key;

        let mut entry = key_entry(&source);
        let base = key(&entry, &[1; 32]);
        assert_eq!(base, key(&entry, &[1; 32]), "a key is stable");
        assert_ne!(base, key(&entry, &[2; 32]), "the stage key");
        assert_eq!(
            base,
            nif_job_ref(&[1; 32], &tmp.path().join("elsewhere"), &entry, &reads).key,
            "never the mod folder"
        );

        touch(&referenced, b"another texture");
        let after_texture = key(&entry, &[1; 32]);
        assert_ne!(base, after_texture, "a referenced texture changed");

        let skeleton = tmp.path().join("skeleton.nif");
        touch(&skeleton, b"skeleton");
        entry.target_skeleton = Some(skeleton.clone());
        let with_skeleton = key(&entry, &[1; 32]);
        assert_ne!(after_texture, with_skeleton);
        touch(&skeleton, b"another skeleton");
        assert_ne!(with_skeleton, key(&entry, &[1; 32]), "the skeleton's bytes, not only its path");

        let companion = tmp.path().join("cloth.nif");
        touch(&companion, b"cloth");
        entry.cloth_companions = vec![companion.clone()];
        let with_companion = key(&entry, &[1; 32]);
        touch(&companion, b"other cloth");
        assert_ne!(with_companion, key(&entry, &[1; 32]));

        let male = key(&entry, &[1; 32]);
        entry.female_model = true;
        assert_ne!(male, key(&entry, &[1; 32]), "the body it is fitted to");
        entry.creature_rig = true;
        assert_ne!(male, key(&entry, &[1; 32]), "the skeleton it is fitted to");
        entry.creature_rig = false;

        let before_source = key(&entry, &[1; 32]);
        let mut bytes = source_vfs::read(&source).unwrap();
        bytes.push(0);
        touch(&source, &bytes);
        assert_ne!(before_source, key(&entry, &[1; 32]), "the source");
    }

    #[test]
    fn the_nif_stage_key_covers_run_settings_named_files_maps_and_override_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let skeleton = tmp.path().join("skeleton.nif");
        touch(&skeleton, b"s");
        let maps = tmp.path().join("maps");
        touch(&maps.join("a.yaml"), b"a");
        let materials = tmp.path().join("source");
        let overrides: HashMap<String, String> = [("materials/temp.bgsm".to_string(), "materials/real.bgsm".to_string())].into();
        touch(&materials.join("materials/real.bgsm"), b"m");
        let key = |settings: &str| nif_stage_key([7; 32], settings, &[Some(skeleton.as_path()), None], Some(&maps), &overrides, &materials);

        let base = key("native=true");
        assert_eq!(base, key("native=true"));
        assert_ne!(base, key("native=false"), "a run setting");
        touch(&skeleton, b"another skeleton");
        let after_skeleton = key("native=true");
        assert_ne!(base, after_skeleton, "a named file");
        touch(&maps.join("b.yaml"), b"b");
        let after_maps = key("native=true");
        assert_ne!(after_skeleton, after_maps, "a translation map");
        touch(&materials.join("materials/real.bgsm"), b"another material");
        assert_ne!(after_maps, key("native=true"), "an override's target");
    }
}
