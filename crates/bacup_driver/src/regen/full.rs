//! Keeps only counts and lists from the record run: no conversion data stays resident.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::api::{LodMode, LogLevel, PairId};
use crate::assets::legacy_music::{LegacyMusicInventory, discover_legacy_music_tracks};
use crate::model::models::{
    CoverageDecision, CoverageReport, LegacyPackExpectedCounts, LegacyPackOriginRow, PhaseSelection, PluginPortOptions,
    PluginPortRequest, write_coverage_report,
};
use crate::model::source_pairs::{DEFAULT_PAIR_ID, SourcePair, get_pair};
use crate::regen::archives::{archives_for_labels, generated_archive_names};
use crate::regen::existing_post::{DeployPostArgs, error_text, refuse_deleted_loose_tree, refuse_partial_loose_tree};
use crate::unified::delete_packed::{DeleteWhilePacking, DeletedMarker, clear_marker};
use crate::regen::hydrate::{hydrate_upgrade_workspace_from_deployed, preserve_anim_text_data_from_archives};
use crate::regen::land_cache::{
    check_land_cache, restore_land_cache_assets, snapshot_land_cache, snapshot_land_cache_from_run,
};
use crate::regen::legacy_pair::{self, PairDependency, RetargetPlan};
use crate::regen::lod::{LodHook, ObjectLodOverlayScope, prepare_lod_generation_settings};
use crate::regen::options::{
    BuildOptionsArgs, build_port_options, effective_conversion_workers, invariant_worker_count,
    resolve_stamp_version, should_register_runtime_archives,
};
use crate::regen::reports::{append_missing_textures, log_system_and_drives, record_pipeline_span};
use crate::regen::sources::{MergeStageInputs, merge_as_phase, publish_verified_merge, resolve_source_plugins, run_merge_stage};
use crate::regen::types::{MEMORY_SAMPLE_INTERVAL_SECONDS, OBJECT_LOD_OVERLAY_RELATIVE_PATH};
use crate::regen::upgrade::{
    RecordsOnlyTerrain, UpgradeResolution, clean_forced_regen_output, clean_scripts_output, missing_creature_animation_warnings,
    previous_output_esm, records_only_terrain, resolve_terrain_graft, resolve_upgrade_plan, stage_previous_output_esm,
    stage_workspace_output_esm,
};
use crate::regen::{
    Ba2Mode, BuildOptionOverrides, RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult, SharedTiming,
};
use crate::system::memory_report::MemoryReport;
use crate::unified::driver::{LandCacheHook, LodHook as UnifiedLodHook};
use crate::unified::post::materials::remove_shader_materials;
use crate::unified::{Runner, UnifiedOptions};
use crate::util::timing_report::TimingReport;

pub struct FullRegenArgs {
    pub pair: Option<&'static SourcePair>,
    pub phases: PhaseSelection,
    pub lod_settings: Option<serde_json::Value>,
    pub lod_worldspaces: Option<Vec<String>>,
    pub timing: Option<SharedTiming>,
    pub build_option_overrides: BuildOptionOverrides,
    pub terrain_graft_esm: Option<PathBuf>,
}

fn lock_timing(timing: &SharedTiming) -> std::sync::MutexGuard<'_, TimingReport> {
    timing.lock().unwrap_or_else(|e| e.into_inner())
}

fn span(timing: &SharedTiming, name: &str, started: Instant, parent: &str, fields: &[(&str, Value)]) {
    record_pipeline_span(&mut lock_timing(timing), name, started, parent, fields);
}

/// The merge as a `merge_sources` span plus one `merge:<step>` row per step the merge timed.
fn record_merge(timing: &SharedTiming, started: Instant, report: &conversion_native::merge_sources::MergeReport) {
    span(timing, "merge_sources", started, "run_full_regen", &[]);
    let mut timing = lock_timing(timing);
    for (step, seconds) in &report.step_seconds {
        timing.record(&format!("merge:{step}"), *seconds, &[("parent", json!("merge_sources"))]);
    }
}

fn in_stage<T>(memory: Option<&Arc<MemoryReport>>, stage: &str, plugin_names: &[String], body: impl FnOnce() -> T) -> T {
    match memory {
        Some(report) => {
            let mut fields = Map::new();
            fields.insert("plugins".into(), json!(plugin_names));
            report.scoped_stage(stage, fields, body)
        }
        None => body(),
    }
}

struct NativeMusicInventory;

impl LegacyMusicInventory for NativeMusicInventory {
    fn discover_legacy_music_json(&self, options_json: &str) -> Result<String, String> {
        conversion_native::asset_collection::discover_legacy_music_json(
            &conversion_native::source_inventory::SourceAssetInventory::default(),
            options_json,
        )
        .map_err(|error| error.to_string())
    }
}

fn counts_of(counts: conversion_native::legacy_pack_preflight::LegacyPackExpectedCounts) -> LegacyPackExpectedCounts {
    LegacyPackExpectedCounts { fnv: counts.fnv as u64, fo3: counts.fo3 as u64 }
}

#[derive(Default)]
struct LegacyPackInputs {
    origins: Vec<LegacyPackOriginRow>,
    raw_source_counts: Option<LegacyPackExpectedCounts>,
    expected_counts: Option<LegacyPackExpectedCounts>,
    provenance_required: bool,
    preflight_complete: bool,
    runtime_origins: Vec<conversion_native::merge_sources::LegacyRuntimeOriginRow>,
}

struct Preflight {
    workspace: tempfile::TempDir,
    merged_plugin: PathBuf,
    inputs: LegacyPackInputs,
    /// fo3:fo4: each retargeted record's merged local -> its FNV.esm record.
    mapper_seed: Vec<((String, u32), (String, u32))>,
    /// fo3:fo4: each retargeted WEAP's source subrecords by merged key.
    retargeted_source_weapons: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
}

/// The workspace is dropped (removed) on every error path.
#[allow(clippy::too_many_arguments)] // distinct run-scoped handles; no existing struct groups them
fn fnv_preflight(
    paths: &RegenPaths,
    pair: &SourcePair,
    effective_phases: &PhaseSelection,
    overrides: &BuildOptionOverrides,
    diagnostics_root: &Path,
    resolved_workers: usize,
    runner: &Runner,
    backend: &dyn RegenBackend,
    timing: &SharedTiming,
    retarget: Option<(&PairDependency, &RetargetPlan)>,
) -> Result<Preflight, RegenError> {
    let excluded = overrides.exclude_signatures.clone().unwrap_or_default();
    let preflight_options = PluginPortOptions {
        translate_records: effective_phases.translate_records,
        convert_placed_records: effective_phases.convert_placed_records,
        exclude_signatures: excluded,
        ..PluginPortOptions::default()
    };
    let output_root = &paths.output_root;
    let output_parent = output_root.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut builder = tempfile::Builder::new();
    builder.prefix("bacup-pack-preflight-");
    let workspace = if source_vfs::is_dir(&output_parent) { builder.tempdir_in(&output_parent)? } else { builder.tempdir()? };
    let strings_dir = paths.source_extracted_dir.join("Strings");
    let _rss = regen_taps::assets::stage("stage", "merge_sources", Path::new(""), || Value::Null);
    let merge_started = Instant::now();
    let source_id_map = pair.pair_id.is_legacy_fallout().then(|| legacy_pair::source_id_map_path(output_root));
    let pair_rules = legacy_pair::pair_rules_stamp(pair);
    let dropped = retarget.map(|(_, plan)| plan.dropped()).unwrap_or_default();
    let (merged_plugin, report) = run_merge_stage(
        pair,
        &MergeStageInputs {
            primary_paths: &paths.merge_primary_plugin_paths,
            work_dir: &workspace.path().join("merge"),
            source_strings_dir: Some(&strings_dir),
            conversion_workers: invariant_worker_count(Some(resolved_workers)),
            source_id_map_path: source_id_map.as_deref(),
            pair_rules: pair_rules.as_deref(),
            dropped_source_records: &dropped,
        },
        |options| merge_as_phase(runner, || backend.merge_sources(options)),
    )?;
    record_merge(timing, merge_started, &report);
    let (mapper_seed, retargeted_source_weapons) = match retarget {
        Some((dependency, plan)) => {
            let merged_name = merged_plugin.file_name().unwrap_or_default().to_string_lossy();
            (
                legacy_pair::seed_rows(plan, &report.dropped_source_records, &merged_name, dependency.plugin_name)?,
                legacy_pair::seed_weapons(plan, &report.dropped_source_records, &merged_name),
            )
        }
        None => (Vec::new(), Vec::new()),
    };
    let origins: Vec<LegacyPackOriginRow> = report
        .pack_origins
        .iter()
        .map(|row| LegacyPackOriginRow {
            merged_form_key: row.merged_form_key.clone(),
            source_game: row.source_game.clone(),
            source_plugin: row.source_plugin.clone(),
            source_form_key: row.source_form_key.clone(),
        })
        .collect();
    let raw_source = counts_of(report.pack_accounting.raw_source);
    let survivors = counts_of(report.pack_accounting.final_survivors);
    let (source_game, target_game) = pair.games();
    let mut request = PluginPortRequest::new(source_game, target_game, vec![merged_plugin.clone()], output_parent);
    request.output_mod_name = Some(paths.mod_name.clone());
    request.archive_base_name = Some(paths.archive_name().to_owned());
    request.source_data_dir = Some(paths.source_extracted_dir.clone());
    request.options = preflight_options;
    request.diagnostics_root = Some(diagnostics_root.to_path_buf());
    request.legacy_pack_origins = origins.clone();
    request.legacy_pack_raw_source_counts = Some(raw_source);
    request.legacy_pack_expected_counts = Some(survivors);
    request.legacy_pack_provenance_required = true;
    let pack_started = Instant::now();
    backend.preflight_legacy_packs(&request, runner)?;
    span(timing, "preflight_legacy_packs", pack_started, "run_full_regen", &[]);
    Ok(Preflight {
        workspace,
        merged_plugin,
        mapper_seed,
        retargeted_source_weapons,
        inputs: LegacyPackInputs {
            origins,
            raw_source_counts: Some(raw_source),
            expected_counts: Some(survivors),
            provenance_required: true,
            preflight_complete: true,
            runtime_origins: report.runtime_origins,
        },
    })
}

pub fn run_full_regen(
    paths: &RegenPaths,
    mut options: RegenOptions,
    args: FullRegenArgs,
    runner: &Runner,
    backend: &dyn RegenBackend,
) -> Result<RegenResult, RegenError> {
    paths.validate_source_destinations()?;
    let started = Instant::now();
    let FullRegenArgs { pair, mut phases, lod_settings, lod_worldspaces, timing, build_option_overrides, terrain_graft_esm } = args;
    let pair = pair.unwrap_or_else(|| get_pair(DEFAULT_PAIR_ID));
    let code_page = conv_core::legacy_text::detect(pair.source_game, &paths.source_data_dir, pair.source_plugins[0]);
    conv_core::legacy_text::set_code_page(code_page);
    if code_page.name() != "windows-1252" {
        runner.emit_log(LogLevel::Info, &format!("Source text is {}: converting it to UTF-8.", code_page.name()));
    }
    if pair.target_game == "fo4" {
        let missing = crate::system::target_masters::missing_fo4_dlc_files(&paths.target_data_dir);
        if !missing.is_empty() {
            return Err(RegenError::NotFound(format!(
                "Fallout 4 DLC missing from {}: {}. Install every official DLC before converting: records that point at a missing DLC would take new FormIDs.",
                paths.target_data_dir.display(),
                missing.join(", ")
            )));
        }
    }
    crate::regen::source_archives::warn_if_extraction_stale(paths, pair.source_install_game, runner);
    crate::regen::source_archives::log_source_edition(paths, pair.source_install_game, pair.source_plugins, runner);
    let (_source_mount, unread_archives) = options
        .source_archives
        .then(|| crate::regen::source_archives::mount(paths, pair.source_install_game, runner))
        .transpose()?
        .unzip();
    if options.records_and_land {
        // Every records_only gate applies (no asset waves, no BA2, records-only invariants); terrain is the difference.
        options.records_only = true;
        options.write_land_cache = false;
        options.lod_mode = LodMode::None;
        options.carry_interior_previs = false;
        runner.emit_log(LogLevel::Warn, RECORDS_AND_LAND_NOTICE);
    }
    if let Some(source) = &paths.unreal_source
        && let Some((label, path)) = source.missing_inputs().first() {
        return Err(RegenError::NotFound(format!("Missing {label}: {}", path.display())));
    }
    let timing: SharedTiming = timing.unwrap_or_else(|| Arc::new(Mutex::new(TimingReport::new())));
    let output_root = paths.output_root.clone();
    let diagnostics_root = paths.diagnostics_root.clone().unwrap_or_else(|| output_root.clone());
    if pair.engine == "bethesda_unreal" {
        runner.emit_log(LogLevel::Warn, crate::unreal_import::PREVIEW_NOTICE);
    }
    let user_mod = paths.user_mod.as_ref();
    let mut plugin_names: Vec<String> = match user_mod {
        Some(user_mod) => vec![user_mod.plugin_name()],
        None => pair.source_plugins.iter().map(|name| (*name).to_owned()).collect(),
    };
    if let Some(missing) = paths.additional_source_asset_roots.iter().find(|root| !source_vfs::is_dir(&root)) {
        return Err(RegenError::NotFound(format!("additional source asset root not found: {}", missing.display())));
    }
    let resolved_workers = options.workers.unwrap_or_else(|| effective_conversion_workers(None));
    log_system_and_drives(paths, runner, resolved_workers as u32);
    crate::regen::reports::record_machine_load(&mut lock_timing(&timing));

    let upgrade_plan = match resolve_upgrade_plan(paths, &options, Some(pair))? {
        Some(UpgradeResolution::NoOp(no_op)) => {
            let message = if no_op.already_current {
                format!("regen upgrade: deployed version already at {}; nothing to regenerate", no_op.target)
            } else {
                format!("regen upgrade: no changes for {} through {}; nothing to regenerate", pair.pair_id.as_str(), no_op.target)
            };
            runner.emit_log(LogLevel::Info, &message);
            return Ok(RegenResult {
                exit_code: 0,
                output_root,
                elapsed_seconds: started.elapsed().as_secs_f64(),
                deployed: false,
                failures: Vec::new(),
                warnings: Vec::new(),
            });
        }
        Some(UpgradeResolution::Plan(plan)) => {
            if plan.full_build {
                return Err(RegenError::Invalid("this upgrade requires a full conversion; turn off Upgrade mode".into()));
            }
            Some(plan)
        }
        None => None,
    };

    // fo3:fo4 masters fnv:fo4's FNV.esm: refuse a missing or stale build before the merge, then resolve
    // the retarget table against it once (user-mod runs build on a converted base of their own).
    let dependency = match user_mod {
        None => legacy_pair::check_pair_dependency(pair, &output_root)?,
        Some(_) => None,
    };
    let retarget_plan = match &dependency {
        Some(dependency) => {
            let plan = legacy_pair::plan_retargets(dependency, &paths.merge_primary_plugin_paths)?;
            runner.emit_log(
                LogLevel::Info,
                &format!("{}: {} records retargeted onto {}", pair.pair_id.as_str(), plan.rows.len(), dependency.plugin_name),
            );
            if !plan.missing.is_empty() {
                // FNV.esm has no record of its own for these (the FNV run vanilla-remapped them, e.g. Ammo10mm onto
                // Fallout4.esm): the FO3 records stay in the merge and the translator remaps them the same way.
                runner.emit_log(
                    LogLevel::Info,
                    &format!(
                        "{}: {} retarget row(s) absent from {} left to the translator (resolved by FO4 vanilla remap)",
                        pair.pair_id.as_str(),
                        plan.missing.len(),
                        dependency.plugin_name
                    ),
                );
            }
            if !plan.ammo_mismatches.is_empty() {
                runner.emit_log(
                    LogLevel::Info,
                    &format!(
                        "{}: {} weapon(s) stay in FO3.esm because their {} twin fires other ammo: {}",
                        pair.pair_id.as_str(),
                        plan.ammo_mismatches.len(),
                        dependency.plugin_name,
                        plan.ammo_mismatches.join(", ")
                    ),
                );
            }
            Some(plan)
        }
        None => None,
    };
    let mut merge_workspace: Option<tempfile::TempDir> = None;
    let mut verified_merged_plugin: Option<PathBuf> = None;
    let mut legacy = LegacyPackInputs::default();
    let mut dependency_seed = Vec::new();
    let mut dependency_weapons = Vec::new();
    if pair.pair_id.is_legacy_fallout() && user_mod.is_none() {
        let effective_phases = upgrade_plan.as_ref().map_or(&phases, |plan| &plan.phases);
        let preflight = fnv_preflight(
            paths,
            pair,
            effective_phases,
            &build_option_overrides,
            &diagnostics_root,
            resolved_workers,
            runner,
            backend,
            &timing,
            dependency.as_ref().zip(retarget_plan.as_ref()),
        )?;
        merge_workspace = Some(preflight.workspace);
        verified_merged_plugin = Some(preflight.merged_plugin);
        legacy = preflight.inputs;
        dependency_seed = preflight.mapper_seed;
        dependency_weapons = preflight.retargeted_source_weapons;
    }

    if upgrade_plan.as_ref().is_some_and(|plan| plan.force_regen) {
        clean_forced_regen_output(paths, runner)?;
    }

    crate::util::named_fs::create_dir_all(&output_root)?;
    crate::util::named_fs::create_dir_all(&diagnostics_root)?;

    let output_plugin = user_mod.map_or_else(|| pair.output_plugin_name().to_owned(), |user_mod| user_mod.plugin_name());
    let output_plugin = output_plugin.as_str();
    let mut user_mod_warnings: Vec<String> = Vec::new();
    let mut user_mod_asset_roots: Vec<PathBuf> = Vec::new();
    let mut mapper_seed = Vec::new();
    let mut base_settings = Vec::new();
    let (mut base_weapons, mut base_body_parts) = (Vec::new(), Vec::new());
    let mut override_plan = None;
    let mut replaced_audio = crate::regen::user_mod::ReplacedAudio::default();
    let source_plugin_files =
        || pair.all_source_plugins().into_iter().map(|name| paths.source_data_dir.join(name)).filter(|path| source_vfs::is_file(path)).collect::<Vec<PathBuf>>();
    let id_maps_of = |user_mod: &crate::regen::user_mod::UserModPaths| {
        let folders: Vec<PathBuf> =
            user_mod.maps_dir.iter().cloned().chain(user_mod.base_plugin.iter().filter_map(|base| base.parent().map(Path::to_path_buf))).collect();
        let base_output = [output_root.parent().unwrap_or(Path::new("")).join(pair.output_mod_name)];
        crate::regen::user_mod::find_id_maps(pair.output_mod_name, &folders, &base_output)
    };
    if let Some(user_mod) = user_mod.filter(|user_mod| !user_mod.assets_only) {
        if user_mod.base_plugin.is_none() {
            let references = crate::regen::user_mod::base_reference_count(&user_mod.plugin, pair.source_game)
                .map_err(|error| RegenError::Invalid(format!("{}: {error}", user_mod.plugin.display())))?;
            if references > 0 {
                user_mod_warnings.push(format!(
                    "the base game is not converted with BACUP: {references} reference(s) in {output_plugin} to base-game records are removed"
                ));
            }
        }
        runner.emit_status("Mapping the mod's base-game references onto the converted base");
        let base_root = id_maps_of(user_mod).unwrap_or_default();
        let (seed, plan) = crate::regen::user_mod::seed_from_paths(user_mod, &base_root).map_err(RegenError::Invalid)?;
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "user mod: base records mapped by {} id map={} by EditorID={} unmapped={}",
                seed.id_maps.unwrap_or("no"),
                seed.by_object_id,
                seed.by_editor_id,
                seed.unmapped
            ),
        );
        if user_mod.base_plugin.is_some() && !seed.id_maps.is_some_and(|maps| maps.contains("translate")) {
            runner.emit_log(
                LogLevel::Warn,
                &format!(
                    "user mod: {} has no translate id map; references to base records it vanilla-remapped are removed until a full {} regen writes it",
                    base_root.display(),
                    pair.pair_id.as_str()
                ),
            );
        }
        mapper_seed = seed.rows;
        base_settings = seed.settings;
        (base_weapons, base_body_parts) = (seed.weapons, seed.body_parts);
        let (summary, skipped) = crate::regen::user_mod::override_report(&plan);
        runner.emit_log(LogLevel::Info, &format!("user mod: {summary}"));
        for line in &skipped {
            runner.emit_log(LogLevel::Warn, &format!("user mod: {line}"));
        }
        if !plan.skipped.is_empty() {
            user_mod_warnings.push(summary);
        }
        override_plan = Some(plan);
    }
    if let Some(user_mod) = user_mod {
        user_mod_asset_roots.push(user_mod.data_dir().to_path_buf());
        if !options.records_only {
            let staged = output_root.join("debug").join("user_mod_archives");
            for archive in crate::regen::user_mod::mod_archives(user_mod) {
                runner.emit_status(&format!("Unpacking {}", archive.display()));
                backend.extract_archive(&archive, &staged, resolved_workers)?;
            }
            if source_vfs::is_dir(&staged) {
                user_mod_asset_roots.push(staged);
            }
        }
        if user_mod.assets_only && pair.pair_id == crate::PairId::StarfieldFo4 {
            let maps = id_maps_of(user_mod);
            replaced_audio = crate::regen::user_mod::replaced_audio(&user_mod_asset_roots, user_mod.base_plugin.as_deref(), maps.as_deref(), &source_plugin_files())
                .map_err(RegenError::Invalid)?;
            mapper_seed = std::mem::take(&mut replaced_audio.rows);
            user_mod_warnings.extend(replaced_audio.problem.clone());
        }
        for warning in &user_mod_warnings {
            runner.emit_log(LogLevel::Warn, warning);
        }
    }
    let previous_esm = match &upgrade_plan {
        Some(_) => stage_previous_output_esm(paths, output_plugin, runner)?,
        None => None,
    };
    if upgrade_plan.is_some() && options.hydrate_upgrade_from_deployed {
        hydrate_upgrade_workspace_from_deployed(paths, &[output_plugin.to_owned()], runner, resolved_workers)?;
    }

    // After hydration: it repopulates the workspace from the deployed archives, so a
    // pre-hydration clean would be undone. force_regen already wiped the whole output root.
    if upgrade_plan.as_ref().is_some_and(|plan| plan.phases.convert_scripts && !plan.force_regen) {
        clean_scripts_output(paths, runner)?;
    }

    let stamp_version = resolve_stamp_version(&options)?;

    // Set only by a selective upgrade, to the changed families' BA2 labels.
    let mut swap_labels: Option<Vec<String>> = None;
    let mut reuse_precombines_from: Option<PathBuf> = None;
    let mut terrain_graft_esm = terrain_graft_esm;
    if let Some(plan) = &upgrade_plan {
        phases = plan.phases.clone();
        let explicit_anim_text_data = options.generate_anim_text_data;
        let reuse_terrain = !plan.regen_terrain && !plan.full_build;
        let graft_source = previous_esm.clone().unwrap_or_else(|| previous_output_esm(paths, output_plugin));
        terrain_graft_esm = reuse_terrain.then_some(graft_source);
        // Precombines only change with placed geometry (NIFs) or the land under it.
        if previous_esm.is_some() && reuse_terrain && !phases.convert_nifs {
            reuse_precombines_from = previous_esm.clone();
        }
        // Unless the LOD family is regenerated, skip lodgen and reuse the deployed LOD BA2.
        let keep_lod = plan.full_build || phases.convert_lod;
        options.re_use_land = reuse_terrain;
        if !keep_lod {
            options.lod_mode = LodMode::None;
        }
        options.generate_anim_text_data = explicit_anim_text_data || phases.generate_anim_text_data;
        phases.generate_anim_text_data = options.generate_anim_text_data;
        swap_labels = (!(plan.full_build || options.hydrate_upgrade_from_deployed))
            .then(|| plan.swap_labels.iter().map(|label| (*label).to_owned()).collect());
        if swap_labels.is_some() {
            refuse_partial_loose_tree(&output_root, "repack a label swap")?;
        }
        if let (true, Some(labels)) = (explicit_anim_text_data, swap_labels.as_mut()) {
            let mut merged: BTreeSet<String> = labels.drain(..).collect();
            merged.extend(["Meshes".to_owned(), "MeshesExtra".to_owned()]);
            *labels = merged.into_iter().collect();
        }
        // NIF-only upgrades replace Meshes shards without regenerating AnimTextData.
        if !plan.full_build && !options.hydrate_upgrade_from_deployed && phases.convert_nifs && !phases.generate_anim_text_data {
            let deploy_data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
            let deployed = generated_archive_names(deploy_data_dir, &[format!("{}.esm", paths.mod_name)])?;
            let mesh_archives: Vec<PathBuf> = archives_for_labels(&deployed, &["Meshes", "MeshesExtra"])
                .into_iter()
                .map(|name| deploy_data_dir.join(name))
                .collect();
            let preserved = preserve_anim_text_data_from_archives(&output_root, &mesh_archives)?;
            runner.emit_log(
                LogLevel::Info,
                &format!("upgrade: preserved {preserved} AnimTextData file(s) from outgoing Meshes archives"),
            );
        }
    }

    let records_only_reuse =
        options.records_only && !options.records_and_land && upgrade_plan.is_none() && user_mod.is_none() && pair.target_game == "fo4";
    let mut terrain_from_records = false;
    if records_only_reuse {
        // LOD and the land cache are asset work the previous full run already did.
        options.lod_mode = LodMode::None;
        options.write_land_cache = false;
        reuse_precombines_from = match terrain_graft_esm.clone() {
            Some(graft) => Some(graft),
            None => stage_workspace_output_esm(paths, output_plugin, runner)?,
        };
        if reuse_precombines_from.is_none() {
            runner.emit_log(LogLevel::Warn, &format!("records-only: no previous {output_plugin} in {}; nothing to reuse", output_root.display()));
        }
        if !options.re_use_land {
            match records_only_terrain(pair) {
                RecordsOnlyTerrain::Graft => terrain_graft_esm = reuse_precombines_from.clone(),
                RecordsOnlyTerrain::FromRecords => {
                    terrain_graft_esm = None;
                    terrain_from_records = true;
                }
                RecordsOnlyTerrain::Absent => runner.emit_log(
                    LogLevel::Warn,
                    &format!("records-only: {} cannot reuse terrain; LAND/NAVM/NAVI and synthesized worldspace cells will be absent", pair.pair_id.as_str()),
                ),
            }
        }
    }

    let graft_plan = resolve_terrain_graft(&options, terrain_graft_esm.as_deref(), runner);

    if graft_plan.run_land_cache_block {
        // A missing cache raises; staleness warnings are returned and dropped.
        check_land_cache(&output_root, &plugin_names, Some(&paths.source_data_dir), &paths.source_extracted_dir)?;
        let restored_assets = restore_land_cache_assets(&output_root)?;
        if restored_assets > 0 {
            log::info!(target: "regen", "regen: restored --re-use-land terrain assets ({restored_assets} files)");
        } else {
            log::warn!(target: "regen", "regen: --re-use-land cache has no terrain asset snapshot; run a full regen once to refresh the cache");
        }
    }

    if !options.native_assets && phases.convert_materials && matches!(pair.pair_id, PairId::Fo76Fo4 | PairId::StarfieldFo4) {
        let removed = remove_shader_materials(&output_root)?;
        if removed > 0 {
            runner.emit_log(LogLevel::Info, &format!("Removed {removed} file(s) an earlier conversion wrote for Fusion Shaders"));
        }
    }

    let memory = options.memory_report.then(|| {
        let report = MemoryReport::new(MEMORY_SAMPLE_INTERVAL_SECONDS);
        lock_timing(&timing).set_memory_sink(report.timing_sink());
        report.start();
        report
    });

    if user_mod.is_some() {
        // Whole-game phases stay off. LOD, precombines and previs run for the worldspaces the mod defines with
        // land (`user_mod_lod_worldspaces`, `user_mod_land_world_cells`).
        options.emit_btd4 = Some(false);
        options.lod_terrain_btd = false;
        options.write_land_cache = false;
        phases.convert_terrain = false;
    }
    if user_mod.is_some_and(|user_mod| user_mod.assets_only) {
        // No plugin is built, so nothing would load archives: the assets ship loose. Script runner files still need
        // a plugin (their start-game quest), so they keep the plugin and script phases on.
        let runner_files = conversion_native::fnv_legacy_scripting::runner::discover(&user_mod_asset_roots);
        if let Some(problem) = user_mod.filter(|_| replaced_audio.files.is_empty()).and_then(|user_mod| {
            crate::regen::user_mod::nothing_to_convert(user_mod.data_dir(), &user_mod_asset_roots, &runner_files, matches!(pair.source_game, "fnv" | "fo3"))
        }) {
            return Err(RegenError::Invalid(replaced_audio.problem.unwrap_or(problem)));
        }
        let runner_files = !runner_files.is_empty();
        phases.build_esp = runner_files;
        phases.convert_scripts = runner_files;
        phases.convert_npc_faces = false;
        phases.convert_lod = false;
        options.lod_mode = LodMode::None;
        options.build_precombines = false;
        options.generate_previs = false;
        options.deploy_loose = true;
        options.deep_invariants = false;
    }
    phases.lod_mode = options.lod_mode;
    // Both default on, so either side opting out turns the phase off.
    phases.build_precombines = phases.build_precombines && options.build_precombines;
    phases.generate_previs = phases.generate_previs && options.generate_previs;
    if graft_plan.force_convert_terrain {
        phases.convert_terrain = true;
    }
    let made_phases = made_phases(&phases);
    if let Some(marker) = DeletedMarker::read(&output_root) {
        refuse_losing_deleted_files(&marker, &made_phases, &options, &output_root)?;
    }
    record_phases(&output_root, &made_phases)?;
    let packs = (options.deploy || options.stream_archives) && !options.deploy_loose && !options.records_only;
    let delete_while_packing = if options.delete_while_packing && packs && upgrade_plan.is_none() {
        let deploy_data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
        let protected = [paths.source_data_dir.as_path(), &paths.source_extracted_dir, &paths.target_data_dir, deploy_data_dir];
        // The bakes, deep invariants, land cache and a user mod's copies read the loose files after packing.
        let wait_for_run = options.bake_lighting
            || options.bake_world
            || options.write_lodl
            || options.deep_invariants
            || options.write_land_cache
            || user_mod.is_some();
        match DeleteWhilePacking::start(&output_root, &protected, made_phases, wait_for_run, Some(resolved_workers)) {
            Ok(delete) => Some(Arc::new(delete)),
            Err(reason) => {
                let warning = format!("Delete While Packing is off for this run: {reason}");
                runner.emit_log(LogLevel::Warn, &warning);
                user_mod_warnings.push(warning);
                None
            }
        }
    } else {
        if options.delete_while_packing {
            runner.emit_log(LogLevel::Info, "Delete While Packing: nothing to delete (this run packs no BA2s or is an upgrade; Deploy Existing deletes the loose files it packs)");
        }
        None
    };
    let mut build_args = BuildOptionsArgs {
        records_only: options.records_only,
        records_and_land: options.records_and_land,
        conversion_workers: Some(resolved_workers),
        validate_output: options.validate_output,
        validation_fail_on_error: !options.validation_warn_only,
        fo76_data_dir: Some(paths.source_data_dir.clone()),
        reuse_terrain_navmesh: graft_plan.reuse_terrain_navmesh,
        terrain_graft_esm: graft_plan.graft_esm.clone(),
        reuse_precombines_from: if graft_plan.graft_esm.is_some() { reuse_precombines_from.clone() } else { None },
        phases: Some(phases.clone()),
        overwrite_existing: true,
        force_cpu_textures: options.cpu_textures,
        pbr_carry: options.pbr_carry,
        texture_landscape_mip_flooding: options.texture_landscape_mip_flooding,
        native_assets: options.native_assets,
        replace_fo4_materials: options.replace_fo4_materials,
        frame_power_armor: options.frame_power_armor,
        upgrade_fo4_materials: options.native_assets && options.upgrade_fo4_materials,
        bake_lighting: options.bake_lighting,
        bake_world: options.bake_world,
        write_lodl: options.write_lodl,
        post_phases_only: options.post_phases_only.clone(),
        post_phases_skip: options.post_phases_skip.clone(),
        emit_btd4: options.emit_btd4,
        generate_anim_text_data: options.generate_anim_text_data,
        anim_text_data_native: options.anim_text_data_native,
        validate_collision: options.validate_collision,
        pair_id: Some(pair.pair_id),
        ..BuildOptionsArgs::default()
    };
    build_option_overrides.apply(&mut build_args);
    let mut port_options = build_port_options(build_args);
    if records_only_reuse {
        port_options.reuse_precombines_from = reuse_precombines_from.clone();
        port_options.precombine_reuse_only = true;
        port_options.convert_terrain |= terrain_from_records && phases.convert_terrain;
    }
    port_options.carry_interior_previs = options.carry_interior_previs;
    port_options.fail_on_duplicate_form_ids = options.fail_on_duplicate_form_ids;
    port_options.interior_cdx_only = options.interior_cdx_only;
    port_options.previs_gpu = options.previs_gpu;
    port_options.fo4_faces = options.fo4_faces;
    port_options.fo76_menu_video = options.fo76_menu_video.clone();
    port_options.continue_on_error = options.continue_on_error;
    let object_lod_overlay_path = output_root.join(OBJECT_LOD_OVERLAY_RELATIVE_PATH);

    let mut remaster_plugins: Vec<PathBuf> = Vec::new();
    let source_plugins: Vec<PathBuf> = if user_mod.is_some_and(|user_mod| user_mod.assets_only) {
        // The record track needs a plugin to open; an empty one gives it nothing to convert.
        let empty = diagnostics_root.join("assets_only").join(output_plugin);
        crate::util::named_fs::create_dir_all(empty.parent().unwrap_or(&diagnostics_root))?;
        let plugin = conv_core::plugin::Plugin::from_records(output_plugin, &[], &[])?;
        crate::util::named_fs::write(&empty, plugin.bytes())?;
        vec![empty]
    } else if let Some(user_mod) = user_mod {
        vec![user_mod.plugin.clone()]
    } else if pair.engine == "bethesda_unreal" {
        let source = paths.unreal_source.as_ref().ok_or_else(|| RegenError::Invalid("Missing remaster source configuration".into()))?;
        let originals = resolve_source_plugins(&plugin_names, Some(&paths.source_data_dir), &paths.source_extracted_dir)?;
        let snapshot = crate::unreal_import::prepare_source_snapshot(source, &originals,
            &paths.source_extracted_dir.join(".bacup"), &diagnostics_root.join("unreal_source")).map_err(RegenError::Native)?;
        if phases.convert_scripts {
            let scripts = crate::unreal_import::preserve_preview_scripts(&snapshot, &diagnostics_root.join("source_scripts"))
                .map_err(RegenError::Native)?;
            runner.emit_log(LogLevel::Info, &format!("Preserved {scripts} original scripts in diagnostics/source_scripts; the legacy scripting phase reports translation and PEX compilation separately."));
        }
        plugin_names = vec![output_plugin.to_owned()];
        remaster_plugins = originals;
        vec![snapshot]
    } else if pair.merge.is_none() {
        resolve_source_plugins(&plugin_names, Some(&paths.source_data_dir), &paths.source_extracted_dir)?
    } else if let Some(merged) = verified_merged_plugin.take() {
        let publish_started = Instant::now();
        let published = publish_verified_merge(&merged, &diagnostics_root)?;
        span(&timing, "merge_publish", publish_started, "run_full_regen", &[]);
        merge_workspace = None;
        plugin_names = vec![published.file_name().unwrap_or_default().to_string_lossy().into_owned()];
        vec![published]
    } else {
        let strings_dir = paths.source_extracted_dir.join("Strings");
        let _rss = regen_taps::assets::stage("stage", "merge_sources", Path::new(""), || Value::Null);
        let merge_started = Instant::now();
        // A pair "Convert your own" builds on keeps the map: a user mod's references into the DLCs go through it.
        // fo4:starfield's scripts find DLC forms by it.
        let keeps_map = crate::model::user_mod::is_user_mod_pair(pair.pair_id) || pair.pair_id == PairId::Fo4Starfield;
        let source_id_map = keeps_map.then(|| legacy_pair::source_id_map_path(&paths.output_root));
        let pair_rules = legacy_pair::pair_rules_stamp(pair);
        let (merged, report) = run_merge_stage(
            pair,
            &MergeStageInputs {
                primary_paths: &paths.merge_primary_plugin_paths,
                work_dir: &diagnostics_root.join("merge"),
                source_strings_dir: Some(&strings_dir),
                conversion_workers: invariant_worker_count(Some(resolved_workers)),
                source_id_map_path: source_id_map.as_deref(),
                pair_rules: pair_rules.as_deref(),
                dropped_source_records: &[],
            },
            |merge_options| merge_as_phase(runner, || backend.merge_sources(merge_options)),
        )?;
        record_merge(&timing, merge_started, &report);
        if pair.pair_id == PairId::StarfieldFo4 {
            // starfield_voice finds a merged DLC INFO's lines in its own plugin's voice folder.
            legacy.runtime_origins = report.runtime_origins.into_iter().filter(|row| row.signature == "INFO").collect();
        }
        plugin_names = vec![merged.file_name().unwrap_or_default().to_string_lossy().into_owned()];
        vec![merged]
    };
    drop(merge_workspace);
    // Everything after the record track (LOD, invariants, land cache, deploy) reads the written plugin.
    if user_mod.is_none() && pair.merge.as_ref().is_some_and(|merge| merge.merged_name != output_plugin) {
        plugin_names = vec![output_plugin.to_owned()];
    }

    let legacy_music_tracks = discover_legacy_music_tracks(
        &NativeMusicInventory,
        pair.source_game,
        pair.target_game,
        &[paths.source_data_dir.clone(), paths.source_extracted_dir.clone()],
        &paths.additional_source_asset_roots,
    )
    .map_err(RegenError::Native)?;
    let (source_game, target_game) = pair.games();
    let mut request = PluginPortRequest::new(
        source_game,
        target_game,
        source_plugins,
        output_root.parent().map(Path::to_path_buf).unwrap_or_default(),
    );
    request.output_mod_name = Some(paths.mod_name.clone());
    request.archive_base_name = Some(paths.archive_name().to_owned());
    request.target_extracted_dir = paths.target_extracted_dir.clone();
    request.target_data_dir = Some(paths.target_data_dir.clone());
    request.source_data_dir = Some(paths.source_extracted_dir.clone());
    if pair.engine == "bethesda_unreal" && user_mod.is_none() {
        request.output_plugin_name = Some(output_plugin.to_owned());
        request.source_archive_dirs = vec![paths.source_data_dir.clone()];
    }
    if pair.pair_id == crate::PairId::StarfieldFo4 {
        // The merged source sits under the run's logs and a mod in its own folder: neither has the game's archives or exe.
        request.source_archive_dirs = vec![paths.source_data_dir.clone()];
    }
    // The record track reads the merged plugin; a pair whose output is named otherwise (FNV/FO3: `FalloutNV.esm`
    // -> `FNV.esm`) writes, precombines and previses under its output name.
    if user_mod.is_none() && pair.merge.as_ref().is_some_and(|merge| merge.merged_name != output_plugin) {
        request.output_plugin_name = Some(output_plugin.to_owned());
    }
    request.additional_source_asset_roots =
        crate::regen::user_mod::with_archive_roots(paths.additional_source_asset_roots.clone(), &user_mod_asset_roots);
    // The primary install's loose files (FNV's radio songs under Sound/songs/radionv) are in no
    // archive the extraction unpacked.
    if pair.merge.is_some() && paths.source_data_dir != paths.source_extracted_dir {
        request.additional_source_asset_roots.push(paths.source_data_dir.clone());
    }
    request.skyrim_quest_runtime_converted_asset_roots = paths.skyrim_quest_runtime_converted_asset_roots.clone();
    request.legacy_music_tracks = legacy_music_tracks;
    request.target_master_paths = paths.deploy_data_dir.iter().filter_map(|dir| dir.parent().map(Path::to_path_buf)).collect();
    // The file itself, so previs and precombines also look in its folder (an XDI in its own mod folder).
    if !conversion_native::target_preflight::required_masters(pair.source_game, pair.target_game, port_options.translate_records).is_empty()
        && let Some(xdi) = crate::system::target_masters::find_xdi(paths)
    {
        request.target_master_paths.push(xdi);
    }
    if pair.engine == "bethesda_unreal" && user_mod.is_none() && port_options.copy_sounds
        && let Some(root) = stage_oblivion_voice(paths, resolved_workers, runner)
    {
        request.additional_source_asset_roots.insert(0, root);
    }
    if !remaster_plugins.is_empty() && phases.convert_nifs && phases.convert_materials && !options.records_only
        && let Some(source) = &paths.unreal_source
    {
        runner.emit_status("Converting remastered Unreal models and PBR materials");
        let mod_root = crate::unified::sources::resolved_mod_root(&request).map_err(|e| RegenError::Invalid(e.to_string()))?;
        match crate::unreal_import::import_record_models(source, &remaster_plugins, &paths.source_extracted_dir.join(".bacup"), &mod_root,
            &diagnostics_root, &paths.mod_name, resolved_workers, &AtomicBool::new(false), &|line| runner.emit_log(LogLevel::Info, line)) {
            Ok(coverage) => runner.emit_log(LogLevel::Info, &coverage.summary()),
            Err(error) => runner.emit_log(LogLevel::Warn, &format!("Remastered PBR models unavailable ({error}); every model keeps its classic NIF")),
        }
    }
    if !remaster_plugins.is_empty() { request.unreal_source = paths.unreal_source.clone(); }
    request.options = port_options;
    request.nif_record_inputs = options.nif_record_inputs.clone();
    request.emit_authoring_yaml = options.export_yaml;
    request.diagnostics_root = Some(diagnostics_root.clone());
    request.legacy_pack_origins = legacy.origins;
    request.legacy_pack_raw_source_counts = legacy.raw_source_counts;
    request.legacy_pack_expected_counts = legacy.expected_counts;
    request.legacy_pack_provenance_required = legacy.provenance_required;
    request.timing = Some(Arc::clone(&timing));
    request.memory = memory.clone();
    request.legacy_runtime_origins = legacy.runtime_origins;
    request.mod_version = stamp_version;
    if let Some(user_mod) = user_mod {
        request.output_plugin_name = Some(output_plugin.to_owned());
        // After the target game's own masters (resolve_target_master_plugin_paths lists explicit files last).
        request.target_master_paths.extend(user_mod.base_plugin.clone());
        // Like a pair dependency: the converted base is reached only through the seed, and the mod's creatures may
        // reference its records.
        request.converted_masters.extend(user_mod.base_plugin.iter().filter_map(|base| Some(base.file_name()?.to_string_lossy().into_owned())));
        request.user_mod = true;
        request.mapper_seed = mapper_seed;
        request.user_mod_base_settings = base_settings;
        // A base weapon is reached only through the seed, as a fo3 run's Fallout3.esm weapons on FNV.esm are.
        request.retargeted_source_weapons = base_weapons;
        request.user_mod_base_body_parts = base_body_parts;
        request.user_mod_base_masters = user_mod.base_masters.iter().map(|(_, path)| path.clone()).collect();
        if pair.pair_id == crate::PairId::StarfieldFo4 {
            // The mod's textures are baked into the game's decals and ground, which only its plugins name.
            request.user_mod_base_masters = source_plugin_files();
        }
        request.base_overrides = override_plan.iter().flat_map(|plan| plan.overrides.iter().map(|(id, how, _)| (*id, *how))).collect();
        request.user_mod_asset_roots = user_mod_asset_roots;
        request.user_mod_assets_only = user_mod.assets_only;
        request.user_mod_runner_files = conversion_native::fnv_legacy_scripting::runner::discover(&request.user_mod_asset_roots);
        // The script files a script runs through CompileScript become UDF scripts (`FNVUDF:<name>`).
        let mut script_texts = if user_mod.assets_only { Vec::new() } else { crate::regen::user_mod::script_texts(&user_mod.plugin) };
        script_texts.extend(request.user_mod_runner_files.iter().map(|file| file.text.clone()));
        let compiled = conversion_native::fnv_legacy_scripting::runner::compiled_script_paths(script_texts.iter().map(String::as_str));
        request.user_mod_udf_files = conversion_native::fnv_legacy_scripting::runner::discover_udfs(&request.user_mod_asset_roots, &compiled);
        request.user_mod_descriptions = conversion_native::fnv_legacy_scripting::descriptions::discover(&request.user_mod_asset_roots);
    }
    if let Some(dependency) = &dependency {
        // After the target game's own masters, like a user mod's converted base; reached only through the seed.
        request.target_master_paths.push(dependency.plugin.clone());
        request.converted_masters.push(dependency.plugin_name.to_owned());
        request.mapper_seed = dependency_seed;
        request.retargeted_source_weapons = dependency_weapons;
    }

    let land_cache_snapshotted = Arc::new(AtomicBool::new(false));
    let hook_backend = backend;
    let land_cache_hook: LandCacheHook = {
        let paths = paths.clone();
        let plugin_names = plugin_names.clone();
        let options = options.clone();
        let snapshotted = Arc::clone(&land_cache_snapshotted);
        Box::new(move |_ctx, run| {
            if options.re_use_land || !options.write_land_cache {
                return false;
            }
            let saved = snapshot_land_cache_from_run(
                &paths.output_root,
                &plugin_names,
                &|tmp| match run {
                    Some(run) => hook_backend.save_target(run, tmp),
                    None => Err(RegenError::Invalid("no live record run".into())),
                },
                Some(&paths.source_data_dir),
                &paths.source_extracted_dir,
            )
            .unwrap_or(false);
            snapshotted.store(saved, Ordering::SeqCst);
            saved
        })
    };

    let prepared = prepare_lod_generation_settings(
        &options,
        lod_settings.as_ref(),
        lod_worldspaces.as_deref(),
        resolved_workers,
        pair.pair_id.as_str(),
    )?;
    let lod_hook: Option<UnifiedLodHook> = prepared.map(|prepared| {
        let paths = paths.clone();
        let options = options.clone();
        let plugin_names = plugin_names.clone();
        let overlay = object_lod_overlay_path.clone();
        let use_overlay = request.options.synthesize_object_lod;
        let preserve_terrain = !request.options.convert_terrain;
        let pair_id = pair.pair_id;
        let snapshotted = Arc::clone(&land_cache_snapshotted);
        Box::new(move |mod_root: &Path, runner: &Runner, records, archive| -> Result<(), String> {
            let hook = LodHook {
                paths: &paths,
                options: &options,
                plugin_names: &plugin_names,
                prepared: &prepared,
                pair_id: pair_id.as_str(),
                object_lod_overlay: &overlay,
                use_object_lod_overlay: use_overlay,
                preserve_terrain_assets: preserve_terrain,
            };
            let mut done = snapshotted.load(Ordering::SeqCst);
            let result = hook.run(mod_root, &mut done, runner, hook_backend, records, archive);
            snapshotted.store(done, Ordering::SeqCst);
            result.map_err(|error| error.to_string())
        }) as UnifiedLodHook
    });

    // A selective swap (swap_labels set) must pack into output_root so the deploy can delete-then-copy the changed
    // families from there; packing straight to the deploy dir would leave the swap source empty.
    let archive_output_dir = (options.deploy
        && options.direct_deploy_archives
        && !options.deploy_loose
        && swap_labels.is_none()
        && !options.hydrate_upgrade_from_deployed
        && !options.stream_archives)
        .then(|| paths.deploy_data_dir.clone().unwrap_or_else(|| paths.target_data_dir.clone()));

    let unified_started = Instant::now();
    span(&timing, "regen_prepare", started, "run_full_regen", &[]);
    let remove_stale_outputs = options.remove_stale_outputs
        && whole_plan(&phases, &options, upgrade_plan.is_some(), graft_plan.graft_esm.is_some());
    if options.remove_stale_outputs && !remove_stale_outputs {
        runner.emit_log(LogLevel::Warn, "regen: --remove-stale-outputs needs a full regen of every phase with nothing reused; stale outputs are kept");
    }
    let unified_options = UnifiedOptions {
        enable_ba2: packs,
        archive_max_bytes: options.archive_max_bytes,
        ba2_compression_level: options.ba2_compression_level.map(i32::from),
        ba2_lz4: options.ba2_lz4,
        ba2_faster_archives: options.ba2_faster_archives,
        max_asset_failures: options.max_asset_failures.map(|n| n as usize),
        serialize_tracks: options.serialize_tracks,
        asset_conversion_workers: Some(options.asset_workers.unwrap_or(resolved_workers)),
        expanded_archives: options.ba2_mode == Ba2Mode::Expanded,
        archive_output_dir: archive_output_dir.clone(),
        fo4_ba2_target: options.fo4_ba2_target == "og",
        archive_labels: swap_labels.clone(),
        lod_hook,
        land_cache_hook: Some(land_cache_hook),
        record_preflight_complete: legacy.preflight_complete,
        stream_archives: options.stream_archives,
        asset_cache: options.asset_cache,
        remove_stale_outputs,
        delete_while_packing: delete_while_packing.clone(),
    };
    let ran = ObjectLodOverlayScope::new(&object_lod_overlay_path).map_err(RegenError::from).and_then(|_overlay| {
        in_stage(memory.as_ref(), "pipeline:unified", &plugin_names, || {
            backend.run_unified(&mut request, runner, unified_options)
        })
    });
    let unified_result = match ran {
        Ok(result) => {
            span(&timing, "regen_unified_envelope", unified_started, "run_full_regen", &[("status", json!("succeeded"))]);
            result
        }
        Err(error) => {
            span(&timing, "regen_unified_envelope", unified_started, "run_full_regen", &[("status", json!("failed"))]);
            // A report-write error must not replace the run error: keep the run error and log this one.
            if let Err(report_error) =
                backend.write_conversion_reports(&timing, memory.as_deref(), &diagnostics_root, started.elapsed().as_secs_f64())
            {
                log::error!(target: "regen", "Failed to write conversion reports: {}", error_text(&report_error));
            }
            return Err(error);
        }
    };
    let result = &unified_result.run_result;
    if user_mod.is_some() {
        // The FusionHUD menu bridge lists these folders from disk, so they ship loose beside the archives.
        let mod_root = crate::unified::sources::resolved_mod_root(&request).map_err(|e| RegenError::Invalid(e.to_string()))?;
        match crate::regen::user_mod::copy_menu_files(&request.user_mod_asset_roots, &mod_root) {
            Ok(0) => {}
            Ok(count) => runner.emit_log(LogLevel::Info, &format!("Shipped {count} FNV menu file(s) loose (Menus, uio/public, textinput and their textures)")),
            Err(error) => runner.emit_log(LogLevel::Warn, &format!("FNV menu files were not all copied: {error}")),
        }
        // Sounds and textures a script names but no record does are missed by the asset pipeline; the natives read them under fnv/.
        let mut scripts = user_mod.filter(|user_mod| !user_mod.assets_only).map(|user_mod| crate::regen::user_mod::script_texts(&user_mod.plugin)).unwrap_or_default();
        scripts.extend(request.user_mod_runner_files.iter().map(|file| file.text.clone()));
        match crate::regen::user_mod::copy_script_assets(&request.user_mod_asset_roots, &scripts, &mod_root) {
            Ok(0) => {}
            Ok(count) => runner.emit_log(LogLevel::Info, &format!("Shipped {count} sound/texture/data file(s) only scripts name (Sound/fnv, Textures/fnv, Data paths)")),
            Err(error) => runner.emit_log(LogLevel::Warn, &format!("Script-named assets were not all copied: {error}")),
        }
        let base_name = user_mod.and_then(|user_mod| user_mod.base_plugin.as_ref()?.file_name().map(|name| name.to_string_lossy().into_owned()));
        if let (Some(plan), Some(base_name), Ok(output)) = (&override_plan, base_name, conv_core::plugin::Plugin::open(&mod_root.join(output_plugin))) {
            for line in crate::regen::user_mod::missing_from_output(plan, &output, &base_name) {
                runner.emit_log(LogLevel::Warn, &format!("user mod: {line}"));
            }
        }
    }
    if options.records_and_land {
        remove_stale_previs_files(&output_root, output_plugin, runner)?;
    }

    let coverage_started = Instant::now();
    runner.emit_status("Writing conversion coverage report");
    let decisions: Vec<CoverageDecision> = result.decisions.iter().map(CoverageDecision::from).collect();
    write_coverage_report(
        &diagnostics_root.join("conversion_report.md"),
        &CoverageReport {
            decisions: &decisions,
            translated_counts: &result.translated_counts,
            skipped_counts: &result.skipped_counts,
            failed_nifs: &result.failed_nifs,
            failed_textures: &result.failed_textures,
            failed_bgsms: &result.failed_bgsms,
            creature_coverages: &[],
            asset_summary: Some(&unified_result.summary),
            condition_findings: &result.fnv_condition_findings,
        },
    )?;
    let missing_files = if options.records_only {
        None
    } else {
        append_missing_textures(&output_root, &diagnostics_root.join("conversion_report.md"), pair.source_game, unified_result.summary.missing_nif_sources.len())?
    };
    let unconverted_files = match user_mod.filter(|user_mod| user_mod.assets_only) {
        Some(user_mod) => {
            let folder = user_mod.data_dir();
            let translates_scripts = matches!(pair.source_game, "fnv" | "fo3");
            let mut handled = crate::regen::user_mod::folder_handled_files(folder, &request.user_mod_asset_roots, &request.user_mod_runner_files, translates_scripts);
            handled.extend(replaced_audio.files);
            crate::regen::user_mod::folder_unconverted_files(folder, &handled)
        }
        None => Vec::new(),
    };
    if !unconverted_files.is_empty() {
        use std::io::Write as _;
        std::fs::OpenOptions::new()
            .append(true)
            .open(diagnostics_root.join("conversion_report.md"))?
            .write_all(crate::regen::user_mod::unconverted_files_report(&unconverted_files).as_bytes())?;
    }
    span(&timing, "regen_coverage_report", coverage_started, "post_unified", &[]);

    let mut failures: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if pair.engine == "bethesda_unreal" {
        warnings.push(crate::unreal_import::PREVIEW_NOTICE.into());
    }
    warnings.extend(unread_archives.unwrap_or_default());
    if let Some(warning) = missing_files {
        runner.emit_log(LogLevel::Warn, &warning);
        warnings.push(warning);
    }
    warnings.extend(user_mod_warnings);
    if !unconverted_files.is_empty() {
        let warning = format!(
            "{} file(s) in the mod folder are not converted (config, INIs, script files nothing translates); listed in {}",
            unconverted_files.len(),
            diagnostics_root.join("conversion_report.md").display()
        );
        runner.emit_log(LogLevel::Warn, &warning);
        warnings.push(warning);
    }
    if let Some(warning) = user_mod.and_then(|_| crate::regen::user_mod::unconverted_creature_warning(&output_root, output_plugin)) {
        runner.emit_log(LogLevel::Warn, &warning);
        warnings.push(warning);
    }
    if options.asset_cache != regen_core::CacheMode::Off {
        let mismatches = report_asset_cache(&output_root, runner);
        if mismatches > 0 {
            failures.push(format!(
                "--verify-cache: {mismatches} cached output(s) differ from a fresh run (cache-key bugs), listed in {}",
                output_root.join(regen_core::cache::CACHE_MISMATCHES).display()
            ));
        }
    }
    if records_only_reuse {
        for warning in missing_creature_animation_warnings(&output_root) {
            runner.emit_log(LogLevel::Warn, &warning);
            warnings.push(warning);
        }
    }
    let summary = &unified_result.summary;
    // Without continue-on-error a fatal phase already raised; what is left here are phases that
    // report an error without stopping the run.
    if options.continue_on_error { &mut failures } else { &mut warnings }.extend(request.phase_failures.iter().cloned());
    let keep_going = failures.is_empty() || options.continue_on_error;

    if keep_going {
        let models_started = Instant::now();
        runner.emit_status("Reading converted models back");
        let (found_failures, found_warnings) = backend.leave_out_faulty_models(
            paths,
            archive_output_dir.as_deref().unwrap_or(&output_root),
            invariant_worker_count(Some(resolved_workers)),
        )?;
        failures.extend(found_failures);
        for warning in found_warnings {
            runner.emit_log(LogLevel::Warn, &warning);
            warnings.push(warning);
        }
        span(&timing, "regen_model_check", models_started, "post_unified", &[]);
        if options.deep_invariants {
            let invariants_started = Instant::now();
            runner.emit_status("Verifying generated mod output");
            runner.emit_log(LogLevel::Info, "postflight: running deep output invariants");
            let (found_failures, found_warnings) = backend.check_run_invariants(
                &output_root,
                options.records_only,
                &plugin_names,
                invariant_worker_count(Some(resolved_workers)),
                archive_output_dir.is_some() || !options.deploy || options.deploy_loose,
            )?;
            failures.extend(found_failures);
            warnings.extend(found_warnings);
            let (found_failures, found_warnings) = backend.check_no_vanilla_replacements(&output_root, paths)?;
            failures.extend(found_failures);
            warnings.extend(found_warnings);
            span(&timing, "regen_deep_invariants", invariants_started, "post_unified", &[]);
        } else {
            runner.emit_log(LogLevel::Info, "postflight: deep output invariants disabled");
        }
    }

    let mut deployed = false;
    if keep_going {
        // A run with failed phases must not become the cache later runs reuse.
        if failures.is_empty()
            && options.write_land_cache
            && !options.re_use_land
            && !options.records_only
            && !land_cache_snapshotted.load(Ordering::SeqCst)
        {
            let land_cache_started = Instant::now();
            runner.emit_status("Saving terrain reuse cache");
            let snapshotted =
                snapshot_land_cache(&output_root, &plugin_names, Some(&paths.source_data_dir), &paths.source_extracted_dir)?;
            land_cache_snapshotted.store(snapshotted, Ordering::SeqCst);
            span(
                &timing,
                "regen_land_cache_bookkeeping",
                land_cache_started,
                "post_unified",
                &[("snapshotted", json!(snapshotted))],
            );
        }
        match &delete_while_packing {
            Some(delete) => {
                if !failures.is_empty() || !request.phase_failures.is_empty() {
                    delete.cancel();
                }
                let (summary, delete_warnings) = delete.finish();
                runner.emit_log(LogLevel::Info, &summary);
                for warning in delete_warnings {
                    runner.emit_log(LogLevel::Warn, &warning);
                    warnings.push(warning);
                }
            }
            // The run rebuilt every file an earlier Delete While Packing removed.
            None if failures.is_empty() && request.phase_failures.is_empty() => clear_marker(&output_root)?,
            None => {}
        }
        if options.deploy {
            let deploy_started = Instant::now();
            let register = should_register_runtime_archives(&options);
            let deploy_args = DeployPostArgs {
                archives_already_deployed: archive_output_dir.is_some(),
                update_runtime_ini: options.update_runtime_ini,
                register_runtime_archives: register,
                swap_labels: if options.deploy_loose { None } else { swap_labels.clone() },
                deploy_loose: options.deploy_loose,
                no_plugin: user_mod.is_some_and(|user_mod| user_mod.assets_only) && !phases.build_esp,
            };
            runner.emit_status(if options.deploy_loose {
                "Deploying converted mod as loose files"
            } else if !register {
                "Deploying converted mod and removing stale archive settings"
            } else {
                "Deploying converted mod and updating archive settings"
            });
            in_stage(memory.as_ref(), "pipeline:deploy", &plugin_names, || {
                backend.deploy_post_steps(paths, &plugin_names, &timing, &deploy_args)
            })?;
            deployed = true;
            span(&timing, "regen_deploy", deploy_started, "post_unified", &[]);
        }
    }

    if options.records_and_land {
        runner.emit_log(LogLevel::Warn, RECORDS_AND_LAND_NOTICE);
    }
    let elapsed = started.elapsed().as_secs_f64();
    runner.emit_status("Writing conversion reports");
    backend.write_conversion_reports(&timing, memory.as_deref(), &diagnostics_root, elapsed)?;

    let mut exit_code = if failures.is_empty() { 0 } else { 2 };
    if exit_code == 0 && options.max_seconds.is_some_and(|max| elapsed > max as f64) {
        exit_code = 3;
    }
    Ok(RegenResult { exit_code, output_root, elapsed_seconds: elapsed, deployed, failures, warnings })
}

const RECORDS_AND_LAND_NOTICE: &str = "--records-and-land: records and terrain only. Meshes, textures, materials, \
    havok, sounds, NPC faces, weapon animations, AnimTextData and LOD are the previous full run's files (or absent); \
    this plugin has no precombine or previs stamps. Records whose FormIDs changed since the last full run may point \
    at stale per-record assets (FaceGen, creature files). Run a full regen before testing visuals in game.";

/// A records-and-land plugin has no precombine/previs stamps, so the previous run's geometry and
/// index files no longer belong to it: Tales reads the exterior CDX, and an engine-loaded CSG would
/// only waste memory. A stamp without its CSG would be worse (combined refs hidden, geometry missing).
fn remove_stale_previs_files(output_root: &Path, plugin: &str, runner: &Runner) -> std::io::Result<()> {
    use previs_native::precombine_stage::{exterior_index_file_name, geometry_file_name, index_file_name};
    let mut removed = 0;
    for name in [geometry_file_name(plugin), index_file_name(plugin), exterior_index_file_name(plugin)] {
        for path in [output_root.join(&name), output_root.join("data").join(&name)] {
            if source_vfs::is_file(&path) {
                crate::util::named_fs::remove_file(&path)?;
                removed += 1;
                runner.emit_log(LogLevel::Warn, &format!("--records-and-land: removed stale previs/precombine file {}", path.display()));
            }
        }
    }
    runner.emit_log(
        LogLevel::Warn,
        &format!("--records-and-land: {removed} stale CSG/CDX file(s) removed; the plugin carries no precombine or previs stamps"),
    );
    Ok(())
}

fn made_phases(phases: &PhaseSelection) -> Vec<String> {
    [
        ("records", phases.translate_records),
        ("NPC faces", phases.convert_npc_faces),
        ("terrain", phases.convert_terrain),
        ("meshes", phases.convert_nifs),
        ("textures", phases.convert_textures),
        ("materials", phases.convert_materials),
        ("Havok", phases.convert_havok),
        ("drivers", phases.synthesize_drivers),
        ("animations", phases.convert_animations),
        ("scripts", phases.convert_scripts),
        ("sounds", phases.copy_sounds),
        ("AnimTextData", phases.generate_anim_text_data),
        ("precombines", phases.build_precombines),
        ("previs", phases.generate_previs),
        ("LOD", phases.lod_mode != LodMode::None),
    ]
    .into_iter()
    .filter(|(_, on)| *on)
    .map(|(name, _)| name.to_owned())
    .collect()
}

const MADE_PHASES: &str = ".regen/made_phases.json";

/// Every phase that may have files in the output. An output from before they were recorded may have all of them.
pub(crate) fn recorded_phases(output_root: &Path) -> Vec<String> {
    if let Some(phases) = std::fs::read(output_root.join(MADE_PHASES)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()) {
        return phases;
    }
    if !output_root.join("data").exists() {
        return Vec::new();
    }
    made_phases(&PhaseSelection { lod_mode: LodMode::Generate, ..PhaseSelection::default() })
}

/// Adds to the earlier runs' phases: their files stay in the output.
fn record_phases(output_root: &Path, made: &[String]) -> Result<(), RegenError> {
    let mut phases = recorded_phases(output_root);
    let new: Vec<String> = made.iter().filter(|phase| !phases.contains(phase)).cloned().collect();
    phases.extend(new);
    crate::util::named_fs::create_dir_all(output_root.join(".regen"))?;
    crate::util::named_fs::write(output_root.join(MADE_PHASES), json!(phases).to_string())?;
    Ok(())
}

/// A run that reuses the previous run's files cannot once Delete While Packing removed them.
fn refuse_losing_deleted_files(
    marker: &DeletedMarker,
    made: &[String],
    options: &RegenOptions,
    output_root: &Path,
) -> Result<(), RegenError> {
    if options.records_only
        || options.records_and_land
        || options.re_use_land
        || options.post_phases_only.is_some()
        || !options.post_phases_skip.is_empty()
    {
        refuse_deleted_loose_tree(output_root, "be reused by a partial run")?;
    }
    let off: Vec<&str> = marker.phases.iter().filter(|phase| !made.contains(phase)).map(String::as_str).collect();
    if off.is_empty() {
        return Ok(());
    }
    Err(RegenError::Invalid(format!(
        "{} was converted with Delete While Packing, so its files exist only in its BA2s, and this run has {} turned off and would drop them. \
         Turn them on, or delete that folder to convert without them.",
        output_root.display(),
        off.join(", ")
    )))
}

/// Whether this run's plan is the whole plan (every asset phase on, nothing reused or upgraded): only
/// then are outputs it did not store stale.
fn whole_plan(phases: &PhaseSelection, options: &RegenOptions, upgrade: bool, reused: bool) -> bool {
    let every_phase = phases.convert_terrain
        && phases.convert_nifs
        && phases.convert_lod
        && phases.convert_textures
        && phases.convert_materials
        && phases.convert_havok
        && phases.synthesize_drivers
        && phases.convert_animations
        && phases.copy_sounds
        && phases.generate_anim_text_data
        && phases.build_precombines
        && phases.generate_previs
        && phases.lod_mode != LodMode::None;
    every_phase
        && !upgrade
        && !reused
        && !options.re_use_land
        && !options.records_only
        && options.post_phases_only.is_none()
        && options.post_phases_skip.is_empty()
}

/// The remastered lines staged as OGG (their root goes before the extracted 2006 MP3s); the MP3s alone without the
/// remaster's archives or when staging fails. Never fails the regen.
fn stage_oblivion_voice(paths: &RegenPaths, workers: usize, runner: &Runner) -> Option<PathBuf> {
    use crate::assets::oblivion_voice;
    let Some(source) = paths.unreal_source.as_ref() else {
        runner.emit_log(LogLevel::Info, "Oblivion voice: 2006 MP3 voice archives for every line (no remastered archives)");
        return None;
    };
    runner.emit_log(LogLevel::Info, "Oblivion voice: remastered Wwise audio; lines the remaster lacks use the 2006 MP3s");
    let root = oblivion_voice::remastered_root(&paths.source_extracted_dir);
    match oblivion_voice::stage_remastered(source, &paths.source_extracted_dir, &root, workers, &std::sync::atomic::AtomicBool::new(false)) {
        Ok(report) => {
            runner.emit_log(LogLevel::Info, &format!(
                "Oblivion voice: {} remastered lines staged, {} keep their 2006 LIP ({} without a sound, {} failed) in {:.0}s",
                report.decoded, report.lips_kept, report.no_media, report.failed.len(), report.seconds
            ));
            Some(root)
        }
        Err(error) => {
            runner.emit_log(LogLevel::Warn, &format!("Oblivion voice: remastered audio unavailable ({error}); using the 2006 MP3s for every line"));
            None
        }
    }
}

/// Logs the fingerprint cache's hits per stage kind; returns the `--verify-cache` mismatch count.
fn report_asset_cache(output_root: &Path, runner: &Runner) -> usize {
    let mut totals: std::collections::BTreeMap<String, regen_core::cache::CacheStats> = Default::default();
    for (kind, stats) in regen_core::cache::read_log(output_root) {
        let total = totals.entry(kind).or_default();
        total.hits += stats.hits;
        total.ran += stats.ran;
        total.committed += stats.committed;
        total.verified += stats.verified;
        total.mismatches += stats.mismatches;
    }
    for (kind, t) in &totals {
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "asset cache: {kind}: {} hit, {} ran, {} recorded, {} verified, {} mismatched",
                t.hits, t.ran, t.committed, t.verified, t.mismatches
            ),
        );
    }
    let mismatches = regen_core::cache::read_mismatches(output_root);
    for line in mismatches.iter().take(25) {
        runner.emit_log(LogLevel::Error, &format!("asset cache mismatch (cache-key bug): {line}"));
    }
    mismatches.len()
}

#[cfg(test)]
mod delete_while_packing_tests {
    use super::*;

    #[test]
    fn phases_add_up_over_runs_and_an_unrecorded_output_may_have_all() {
        let tmp = tempfile::tempdir().unwrap();
        let [old, new] = ["old", "new"].map(|name| tmp.path().join(name));
        record_phases(&new, &["meshes".into()]).unwrap();
        record_phases(&new, &["meshes".into(), "LOD".into()]).unwrap();
        assert_eq!(recorded_phases(&new), ["meshes", "LOD"]);
        std::fs::create_dir_all(old.join("data")).unwrap();
        record_phases(&old, &["meshes".into()]).unwrap();
        assert_eq!(recorded_phases(&old).len(), 15);
    }

    #[test]
    fn a_rerun_that_would_lose_deleted_files_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let all = made_phases(&PhaseSelection::default());
        let marker = DeletedMarker { complete: true, phases: all.clone(), archives: Vec::new() };
        std::fs::write(root.join(crate::unified::delete_packed::DELETED_MARKER), serde_json::to_vec(&marker).unwrap()).unwrap();
        let check = |made: &[String], options: RegenOptions| refuse_losing_deleted_files(&marker, made, &options, root);
        assert!(check(&all, RegenOptions::default()).is_ok());
        for options in [
            RegenOptions { records_only: true, ..RegenOptions::default() },
            RegenOptions { re_use_land: true, ..RegenOptions::default() },
            RegenOptions { post_phases_only: Some(Vec::new()), ..RegenOptions::default() },
        ] {
            assert!(check(&all, options).unwrap_err().to_string().contains("full conversion"));
        }
        let no_meshes = made_phases(&PhaseSelection { convert_nifs: false, ..PhaseSelection::default() });
        assert!(check(&no_meshes, RegenOptions::default()).unwrap_err().to_string().contains("has meshes turned off"));
        assert!(refuse_partial_loose_tree(root, "repack it").is_err());
    }
}
