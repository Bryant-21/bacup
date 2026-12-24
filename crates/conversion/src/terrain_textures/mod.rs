//! Terrain-texture manifest builder and grass asset converter, called from `phase::terrain::ConvertTerrainPhase`.

use conv_core::error::ConversionError;
pub mod options;

pub mod ba2_resolver;

pub mod bgsm_terrain;
pub mod grass_assets;
pub mod grass_walk;
pub mod ltex_walk;
pub mod manifest;
mod raw_source;
pub mod nif_refs;
pub mod starfield_records;

pub use options::{Options, RecordOutputMode, Report, TimingEntry};

const PROJECTED_CELL_IMPORT_BATCH_SIZE: usize = 1024;

#[derive(Debug, Default)]
struct TerrainTargetSinkProfile {
    yaml_parse_elapsed: Duration,
    batch_prepare_elapsed: Duration,
    target_insert_elapsed: Duration,
    payloads_parsed: u64,
    yaml_bytes_parsed: u64,
    header_batch_flushes: u64,
    projected_batch_flushes: u64,
    header_values_prepared: u64,
    projected_values_prepared: u64,
    target_insert_calls: u64,
    structured_cell_payloads_received: u64,
}

struct TerrainTargetImportState {
    target_cell_editor_ids: HashSet<String>,
    terrain_record_remaps: TerrainRecordRemaps,
    terrain_header_batch: Vec<AuthoringRecordPayload>,
    projected_cell_batch: Vec<AuthoringRecordValuePayload>,
    profile: TerrainTargetSinkProfile,
    records_imported: u32,
}

impl TerrainTargetImportState {
    fn flush(&mut self, target_handle_id: u64) -> Result<(), ConversionError> {
        let imported = import_terrain_header_batch(
            target_handle_id,
            &mut self.terrain_header_batch,
            &mut self.terrain_record_remaps,
            &mut self.profile,
        )?;
        self.records_imported = self.records_imported.saturating_add(imported);
        let imported = import_projected_structured_cell_batch(
            target_handle_id,
            &mut self.projected_cell_batch,
            &mut self.target_cell_editor_ids,
            &mut self.profile,
        )?;
        self.records_imported = self.records_imported.saturating_add(imported);
        Ok(())
    }
}

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::terrain_textures::ba2_resolver::Ba2Resolver;
use crate::terrain_textures::grass_walk::{
    gcvr_land_texture_form_keys, grass_entries_for_gcvr, grass_entries_for_ltex,
    ground_cover_manifest,
};
use crate::terrain_textures::ltex_walk::{build_bundle, normalize_esp_form_key};
use crate::terrain_textures::manifest::{GrassEntry, TextureManifest};
use terrain_native::authoring_emit::{AuthoringRecordPayload, AuthoringRecordValuePayload};

use std::time::{Duration, Instant};

const PROGRESS_LOG_INTERVAL: Duration = Duration::from_secs(2);

/// Takes options as a JSON string, returns a JSON string report. Two-pass FO76 BTD: pass 1 collects required_ltex_form_ids,
/// `build_manifest` writes the manifest, and pass 2 reuses the decoded BTD so terrain_native emits TXST/LTEX/GRAS records.
pub fn terrain_with_textures_json(options_json: &str) -> Result<String, ConversionError> {
    let report = (|| -> Result<Report, ConversionError> {
            let value: serde_json::Value =
                serde_json::from_str(options_json).map_err(|e| ConversionError::context(format!("bad options: {e}"), e))?;
            for legacy_key in ["source_handle_id", "target_handle_id", "record_output_mode"] {
                if value.get(legacy_key).is_some() {
                    return Err(ConversionError::Unsupported(format!(
                        "legacy terrain option is not supported: {legacy_key}"
                    )));
                }
            }
            let mut opts: Options =
                serde_json::from_value(value).map_err(|e| ConversionError::context(format!("bad options: {e}"), e))?;
            if opts.source_plugin_path.trim().is_empty() {
                return Err(ConversionError::InvalidData("source_plugin_path is required".to_string()));
            }
            let source_game = normalize_source_game(&opts.source_game)?;
            let source_handle = crate::run::OwnedPluginHandle::load_source(
                Path::new(&opts.source_plugin_path),
                source_game.as_str(),
                None,
            ).map_err(ConversionError::external)?;
            opts.source_handle_id = source_handle.id();
            run(opts)
    })()?;
    serde_json::to_string(&report).map_err(ConversionError::external)
}

pub fn run(opts: Options) -> Result<Report, ConversionError> {
    run_with_progress(opts, |message| eprintln!("{message}"))
}

pub fn run_with_progress(
    opts: Options,
    progress: impl FnMut(String),
) -> Result<Report, ConversionError> {
    run_with_shared_resolver(opts, &mut None, progress)
}

/// `shared_resolver` carries the source BA2 resolver (and its archive index) from one worldspace to the next.
pub fn run_with_shared_resolver(
    opts: Options,
    shared_resolver: &mut Option<std::sync::Arc<Ba2Resolver>>,
    mut progress: impl FnMut(String),
) -> Result<Report, ConversionError> {
    use terrain_native::authoring_emit::{
        AuthoringEmitError, TerrainRecordOutput, convert_prepared_btd,
        convert_prepared_btd_with_structured_cell_sink,
    };

    let mut world = WorldConversion::scan(opts, &mut progress)?;
    world.resolve_manifest(shared_resolver, &mut progress)?;
    let mut records_imported = 0u32;
    let mut target_sink_profile = TerrainTargetSinkProfile::default();
    progress("[terrain] emitting and importing LAND/CELL records".to_owned());
    let pass2_started = Instant::now();
    let pass2 = match world.opts.record_output_mode {
        RecordOutputMode::AuthoringDir => {
            let pass2_output = convert_prepared_btd(
                world.take_source()?,
                world.convert_options(),
                TerrainRecordOutput::WriteAuthoringFiles,
            )
            .map_err(|e| ConversionError::context(format!("second-pass terrain: {e}"), e))?;
            serde_json::to_value(&pass2_output.report)
                .map_err(|e| ConversionError::context(format!("second-pass report value: {e}"), e))?
        }
        RecordOutputMode::TargetHandle => {
            let target_handle_id = world.opts.target_handle_id.ok_or_else(|| {
                ConversionError::InvalidData("target_handle_id is required when record_output_mode=target_handle".to_owned())
            })?;
            let state = RefCell::new(TerrainTargetImportState {
                target_cell_editor_ids: target_cell_editor_id_collision_set(&world.opts, &world.source_game),
                terrain_record_remaps: TerrainRecordRemaps::new(&world.opts),
                terrain_header_batch: Vec::new(),
                projected_cell_batch: Vec::with_capacity(PROJECTED_CELL_IMPORT_BATCH_SIZE),
                profile: TerrainTargetSinkProfile::default(),
                records_imported: 0,
            });
            let report = {
                let mut record_sink =
                    |record: AuthoringRecordPayload| -> Result<(), AuthoringEmitError> {
                        if is_projected_cell_record(&record) {
                            return Err(AuthoringEmitError::Message(
                                "structured terrain sink received projected CELL as YAML"
                                    .to_owned(),
                            ));
                        }
                        state.borrow_mut().terrain_header_batch.push(record);
                        Ok(())
                    };
                let mut structured_cell_sink =
                    |record: AuthoringRecordValuePayload| -> Result<(), AuthoringEmitError> {
                        let imported = {
                            let mut state = state.borrow_mut();
                            state.profile.structured_cell_payloads_received = state
                                .profile
                                .structured_cell_payloads_received
                                .saturating_add(1);
                            state.projected_cell_batch.push(record);
                            if state.projected_cell_batch.len() >= PROJECTED_CELL_IMPORT_BATCH_SIZE
                            {
                                state
                                    .flush(target_handle_id)
                                    .map_err(|error| AuthoringEmitError::Message(error.to_string()))?;
                                Some(state.records_imported)
                            } else {
                                None
                            }
                        };
                        if let Some(records_imported) = imported {
                            progress(format!(
                                "[terrain] imported {records_imported} terrain record(s) so far"
                            ));
                        }
                        Ok(())
                    };
                convert_prepared_btd_with_structured_cell_sink(
                    world.take_source()?,
                    world.convert_options(),
                    None,
                    &mut record_sink,
                    &mut structured_cell_sink,
                )
            }
            .map_err(|e| ConversionError::context(format!("second-pass terrain: {e}"), e))?;
            state.borrow_mut().flush(target_handle_id)?;
            let state = state.into_inner();
            records_imported = state.records_imported;
            target_sink_profile = state.profile;
            progress(format!(
                "[terrain] imported {records_imported} terrain record(s)"
            ));
            serde_json::to_value(&report).map_err(|e| ConversionError::context(format!("second-pass report value: {e}"), e))?
        }
    };
    append_target_sink_profile(&mut world.timings, &mut world.operation_counts, &target_sink_profile);
    push_timing(&mut world.timings, "emit_and_import_land", pass2_started);
    world.busy += pass2_started.elapsed();
    world.finish(pass2, records_imported, shared_resolver, &mut progress)
}

/// Terrain's ConvertOptions for one pass over a worldspace.
fn convert_options(opts: &Options, emit_textures: bool, manifest_path: &str) -> terrain_native::authoring_emit::ConvertOptions {
    terrain_native::authoring_emit::ConvertOptions {
        btd_path: opts.btd_path.clone(),
        output_authoring_dir: opts.output_authoring_dir.clone(),
        plugin_name: opts.plugin_name.clone(),
        worldspace_editor_id: opts.worldspace_editor_id.clone(),
        // Terrain always converts the whole worldspace; the inverted range is the full-grid sentinel.
        source_min_x: 0,
        source_min_y: 0,
        source_max_x: -1,
        source_max_y: -1,
        first_form_id: 0x000800,
        world_form_id: opts.world_form_id,
        first_cell_form_id: opts.first_cell_form_id,
        resample_mode: opts.resample_mode.clone(),
        debug_output_dir: opts.debug_output_dir.clone(),
        texture_manifest_path: manifest_path.to_owned(),
        water_manifest_path: opts.water_manifest_path.clone(),
        emit_textures,
        export_heightmap: opts.export_heightmap,
        debug_flat_land: opts.debug_flat_land,
        preserve_source_ids: opts.preserve_source_ids,
        reserved_object_ids: opts.reserved_object_ids.clone(),
        source_worldspace_authoring_dir: opts.source_worldspace_authoring_dir.clone(),
        source_worldspace_terrain_ids_json: opts.source_worldspace_terrain_ids_json.clone(),
        heightmap_output_path: opts.heightmap_output_path.clone(),
        // The scan does not emit a sidecar; it needs this request to retain the entire raw source bank.
        btd4_output_path: opts.btd4_output_path.clone(),
        conversion_workers: opts.conversion_workers,
        land_skip_ground_cover_variants: opts.land_skip_ground_cover_variants,
        // Reuse only matters on the record-emitting pass; pass 1 (emit_textures=false) returns before any encode.
        reuse_existing_textures: opts.reuse_existing_textures && emit_textures,
        fresh_id_window: opts.fresh_id_window,
        keyed_ids: opts.keyed_ids.clone(),
    }
}

/// One worldspace's conversion, in the stages a batch of worldspaces runs apart: `scan` and the terrain emitter touch no
/// shared state, `resolve_manifest` and `finish` write files worldspaces share and run one worldspace at a time.
struct WorldConversion {
    opts: Options,
    source_game: String,
    debug_dir: std::path::PathBuf,
    manifest_path: std::path::PathBuf,
    extraction_root: std::path::PathBuf,
    output_prefix_root: String,
    source: Option<terrain_native::authoring_emit::PreparedTerrainSource>,
    required_usages: Vec<terrain_native::authoring_emit::RequiredTextureUsage>,
    record_usages: Vec<terrain_native::authoring_emit::RequiredTextureUsage>,
    manifest: Option<TextureManifest>,
    textures_resolved: u32,
    timings: Vec<TimingEntry>,
    operation_counts: BTreeMap<String, u64>,
    /// Time in this worldspace's own stages, without its waits for the rest of a batch.
    busy: Duration,
}

impl WorldConversion {
    fn scan(opts: Options, progress: &mut dyn FnMut(String)) -> Result<Self, ConversionError> {
        use std::path::PathBuf;
        use terrain_native::authoring_emit::{PreparedTerrainTextureScan, prepare_terrain_texture_scan_replacing};
        let total_started = Instant::now();
        let mut timings = Vec::new();
        let mut operation_counts = BTreeMap::new();
        let source_game = normalize_source_game(&opts.source_game)?;
        let debug_dir = if opts.debug_output_dir.is_empty() {
            PathBuf::from(&opts.output_authoring_dir)
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .join("debug")
                .join("terrain")
        } else {
            PathBuf::from(&opts.debug_output_dir)
        };
        let manifest_path = debug_dir.join("texture_manifest.json");
        let extraction_root = if opts.source_textures_dir.is_empty() {
            debug_dir.join("source_textures")
        } else {
            PathBuf::from(&opts.source_textures_dir)
        };
        // Starfield LTEX records are global: worldspaces reuse the same few dozen layers, so they share one texture set
        // per layer instead of a copy per worldspace.
        let output_prefix_root = if source_game == "starfield" {
            "textures/terrain/starfield".to_owned()
        } else {
            format!("textures/terrain/{}", opts.worldspace_editor_id.to_ascii_lowercase())
        };
        let water_manifest_started = Instant::now();
        write_source_water_manifest(&opts, &source_game)?;
        push_timing(
            &mut timings,
            "write_source_water_manifest",
            water_manifest_started,
        );

        // FO76 Lanczos prepares LAND heights here unless a raw BTD4 sidecar also needs the source tiles.
        progress("[terrain_tex] scanning BTD texture usage".to_owned());
        let required_ltex_started = Instant::now();
        let PreparedTerrainTextureScan {
            profile: required_profile,
            source: prepared_source,
        } = prepare_terrain_texture_scan_replacing(convert_options(&opts, false, ""), |ltex| opts.ground.layers.get(&ltex).copied())
            .map_err(|e| ConversionError::context(format!("first-pass terrain texture scan: {e}"), e))?;
        append_profile_timings(
            &mut timings,
            "collect_required_ltex",
            &required_profile.timings,
        );
        extend_prefixed_counts(
            &mut operation_counts,
            "collect_required_ltex",
            required_profile.operation_counts,
        );
        let required_usages = required_profile.usages;
        let record_usages = required_profile.record_usages;
        let required_ltex: BTreeSet<&str> = required_usages
            .iter()
            .map(|usage| usage.ltex_form_key.as_str())
            .collect();
        push_timing(&mut timings, "collect_required_ltex", required_ltex_started);

        progress(format!(
            "[terrain_tex] found {} required LTEX record(s)",
            required_ltex.len()
        ));

        Ok(Self {
            opts,
            source_game,
            debug_dir,
            manifest_path,
            extraction_root,
            output_prefix_root,
            source: Some(prepared_source),
            required_usages,
            record_usages,
            manifest: None,
            textures_resolved: 0,
            timings,
            operation_counts,
            busy: total_started.elapsed(),
        })
    }

    fn source_extracted_dir(&self) -> Option<std::path::PathBuf> {
        (!self.opts.source_extracted_dir.trim().is_empty()).then(|| self.opts.source_extracted_dir.clone().into())
    }

    fn resolve_manifest(
        &mut self,
        shared_resolver: &mut Option<std::sync::Arc<Ba2Resolver>>,
        progress: &mut dyn FnMut(String),
    ) -> Result<(), ConversionError> {
        let source_extracted_dir = self.source_extracted_dir();
        let source_extracted_dir = source_extracted_dir.as_deref();
        let manifest_started = Instant::now();
        let (textures_resolved, opt_manifest) = if self.opts.emit_textures && !self.required_usages.is_empty() {
            progress("[terrain_tex] resolving texture manifest".to_owned());
            let resolver = Ba2Resolver::open_shared(
                shared_resolver,
                Path::new(&self.opts.fo76_data_dir),
                source_extracted_dir,
            )?;
            let manifest = build_manifest(
                self.opts.source_handle_id,
                &resolver,
                source_extracted_dir,
                &self.required_usages,
                &self.extraction_root,
                &self.output_prefix_root,
                &self.source_game,
                &self.opts.ground.covers,
                &self.manifest_path,
            )?;
            let mut manifest = manifest;
            retarget_material_types(&mut manifest, &self.opts.material_type_targets, &self.manifest_path)?;
            let raw_sources = self.source_game == "fo76" && !self.opts.btd4_output_path.trim().is_empty();
            if raw_sources {
                raw_source::prepare_manifest(&mut manifest)?;
                raw_source::mark_raw_bank_only(&mut manifest, &self.record_usages)?;
                manifest.ground_covers =
                    terrain_native::authoring_emit::btd_ground_cover_form_keys(&self.opts.btd_path)
                        .map_err(|e| ConversionError::context(format!("read BTD ground-cover table: {e}"), e))?
                        .iter()
                        .map(|form_key| ground_cover_manifest(self.opts.source_handle_id, form_key))
                        .collect::<Result<_, _>>()?;
            }
            let assigned_grass = assign_target_grass(
                &mut manifest,
                &TerrainRecordRemaps::new(&self.opts).target_grass_by_editor_id,
            );
            if raw_sources || assigned_grass > 0 {
                let json = serde_json::to_string_pretty(&manifest)
                    .map_err(|e| ConversionError::context(format!("serialize manifest: {e}"), e))?;
                fs::write(&self.manifest_path, json)
                    .map_err(|e| ConversionError::context(format!("write manifest {}: {e}", self.manifest_path.display()), e))?;
            }
            let count = manifest.textures.len() as u32;
            (count, Some(manifest))
        } else {
            (0, None)
        };
        push_timing(&mut self.timings, "build_texture_manifest", manifest_started);

        if let Some(manifest) = opt_manifest.as_ref() {
            progress(format!(
                "[terrain_tex] queued {} LTEX texture set(s) for textures_v2",
                manifest.textures.len()
            ));
        }
        self.manifest = opt_manifest;
        self.textures_resolved = textures_resolved;
        self.busy += manifest_started.elapsed();
        Ok(())
    }

    /// The options of the record-emitting pass.
    fn convert_options(&self) -> terrain_native::authoring_emit::ConvertOptions {
        let manifest_path = if self.opts.emit_textures && self.textures_resolved > 0 {
            self.manifest_path.to_string_lossy().into_owned()
        } else {
            String::new()
        };
        convert_options(&self.opts, self.opts.emit_textures, &manifest_path)
    }

    fn take_source(&mut self) -> Result<terrain_native::authoring_emit::PreparedTerrainSource, ConversionError> {
        self.source.take().ok_or_else(|| ConversionError::InvalidData("terrain source was already converted".to_owned()))
    }

    /// Records the emitter's report, resolves the grass assets and writes the worldspace's timing file.
    fn finish(
        self,
        pass2: serde_json::Value,
        records_imported: u32,
        shared_resolver: &mut Option<std::sync::Arc<Ba2Resolver>>,
        progress: &mut dyn FnMut(String),
    ) -> Result<Report, ConversionError> {
        use std::path::PathBuf;
        let finish_started = Instant::now();
        let source_extracted_dir = self.source_extracted_dir();
        let source_extracted_dir = source_extracted_dir.as_deref();
        let Self { opts, source_game, debug_dir, manifest_path, extraction_root, required_usages, manifest: mut opt_manifest, textures_resolved, mut timings, mut operation_counts, busy, .. } = self;
        let grass_resolved = opt_manifest
            .as_ref()
            .map(|m| m.textures.iter().map(|b| b.grass.len() as u32).sum())
            .unwrap_or(0);
        let grass_ltex_variants = opt_manifest
            .as_ref()
            .map(|m| {
                m.textures
                    .iter()
                    .filter(|bundle| bundle.source_gcvr_form_key.is_some())
                    .count() as u32
            })
            .unwrap_or(0);
        let grass_position_range_normalized = opt_manifest
            .as_ref()
            .map(|m| {
                m.textures
                    .iter()
                    .flat_map(|bundle| bundle.grass.iter())
                    .filter(|grass| grass.position_range_normalized)
                    .count() as u32
            })
            .unwrap_or(0);
        let gcvr_records_resolved = required_usages
            .iter()
            .filter_map(|usage| usage.ground_cover_form_key.as_deref())
            .collect::<HashSet<_>>()
            .len() as u32;
        progress(format!(
            "[terrain] emitted {} cell(s); imported {records_imported} terrain record(s)",
            pass2
                .get("cells_written")
                .and_then(|value| value.as_u64())
                .unwrap_or(0)
        ));
        append_terrain_timings(&mut timings, &pass2);
        append_pass2_operation_counts(&mut operation_counts, &pass2);

        let materials_started = Instant::now();
        let materials_written = if opts.write_materials {
            if let Some(ref manifest) = opt_manifest {
                if manifest
                    .textures
                    .iter()
                    .any(|t| !t.source_material_file.is_empty())
                {
                    progress("[terrain] writing converted terrain materials".to_owned());
                    let mod_path = PathBuf::from(&opts.output_authoring_dir)
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| PathBuf::from("."));
                    bgsm_terrain::write_converted_materials(manifest, &mod_path, &source_game)?
                } else {
                    0
                }
            } else {
                0
            }
        } else {
            0
        };
        if materials_written > 0 {
            progress(format!(
                "[terrain] wrote {materials_written} converted terrain material(s)"
            ));
        }
        push_timing(&mut timings, "write_terrain_materials", materials_started);

        let mut report_grass_nifs: u32 = 0;
        let mut report_grass_textures: u32 = 0;
        let mut report_grass_materials: u32 = 0;
        let mut report_grass_nifs_collected: u32 = 0;
        let mut report_grass_textures_collected: u32 = 0;
        let mut report_grass_materials_collected: u32 = 0;

        let grass_assets_started = Instant::now();
        if opts.emit_textures && opts.populate_grass_assets {
            let resolver =
                match Ba2Resolver::open_shared(
                    shared_resolver,
                    Path::new(&opts.fo76_data_dir),
                    source_extracted_dir,
                ) {
                    Ok(r) => Some(r),
                    Err(e) => {
                        eprintln!("[grass_assets] BA2 resolver open failed (Job 3 skipped): {e}");
                        None
                    }
                };
            if let (Some(resolver), Some(manifest_ref)) = (resolver, opt_manifest.as_mut()) {
                let mod_path = PathBuf::from(&opts.output_authoring_dir)
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| PathBuf::from("."));
                let mut grass_asset_cache =
                    crate::terrain_textures::grass_assets::GrassAssetCache::default();
                progress(format!(
                    "[grass_assets] processing {grass_resolved} resolved grass record(s)"
                ));
                let mut grass_processed = 0u32;
                let mut last_grass_progress: Option<Instant> = None;
                for bundle in manifest_ref.textures.iter_mut() {
                    for grass in bundle.grass.iter_mut() {
                        if last_grass_progress
                            .map(|last| last.elapsed() >= PROGRESS_LOG_INTERVAL)
                            .unwrap_or(true)
                        {
                            progress(format!(
                                "[grass_assets] processing {}/{}: {}",
                                grass_processed.saturating_add(1),
                                grass_resolved,
                                grass.source_editor_id
                            ));
                            last_grass_progress = Some(Instant::now());
                        }
                        if opts.convert_grass_assets {
                            crate::terrain_textures::grass_assets::populate_assets_cached(
                                grass,
                                &mut grass_asset_cache,
                                &resolver,
                                &extraction_root,
                                &mod_path,
                                &source_game,
                            );
                        } else {
                            crate::terrain_textures::grass_assets::collect_asset_refs_cached(
                                grass,
                                &mut grass_asset_cache,
                                &resolver,
                                &extraction_root,
                                &source_game,
                            );
                        }
                        grass_processed = grass_processed.saturating_add(1);
                    }
                }
                progress(format!(
                    "[grass_assets] processed {grass_processed} grass record(s)"
                ));
                let _ = std::fs::write(
                    &manifest_path,
                    serde_json::to_string_pretty(&*manifest_ref).unwrap_or_default(),
                );

                let mut nifs = 0u32;
                let mut texs = 0u32;
                let mut mats = 0u32;
                for bundle in &manifest_ref.textures {
                    for g in &bundle.grass {
                        for a in &g.assets {
                            match a.asset_type.as_str() {
                                "nif" => nifs += 1,
                                "texture" => texs += 1,
                                "material" => mats += 1,
                                _ => {}
                            }
                        }
                    }
                }
                if opts.convert_grass_assets {
                    report_grass_nifs = nifs;
                    report_grass_textures = texs;
                    report_grass_materials = mats;
                }
                report_grass_nifs_collected = nifs;
                report_grass_textures_collected = texs;
                report_grass_materials_collected = mats;
            }
        }
        push_timing(&mut timings, "populate_grass_assets", grass_assets_started);
        push_elapsed_timing(&mut timings, "total", busy + finish_started.elapsed());

        let mut report = Report::default();
        report.cells_written = pass2
            .get("cells_written")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        report.dropped_texture_layers = pass2
            .get("dropped_texture_layers")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        report.textures_resolved = textures_resolved;
        report.grass_resolved = grass_resolved;
        report.ground_cover_layers = pass2
            .get("ground_cover_layers")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        report.no_ground_cover_layers = pass2
            .get("no_ground_cover_layers")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        report.grass_ltex_variants = grass_ltex_variants;
        report.gcvr_records_resolved = gcvr_records_resolved;
        report.gcvr_records_missing = 0;
        report.grass_position_range_normalized = grass_position_range_normalized;
        report.materials_written = materials_written;
        report.grass_nifs_collected = report_grass_nifs_collected;
        report.grass_textures_collected = report_grass_textures_collected;
        report.grass_materials_collected = report_grass_materials_collected;
        report.grass_nifs_converted = report_grass_nifs;
        report.grass_textures_converted = report_grass_textures;
        report.grass_materials_converted = report_grass_materials;
        report.records_imported = records_imported;
        report.btd4_output_path = pass2
            .get("btd4_output_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_owned());
        report.btd4_verify_path = pass2
            .get("btd4_verify_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_owned());
        report.layers_recovered = pass2
            .get("layers_recovered")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        report.operation_counts = operation_counts;
        report.timings = timings;
        if let Some(ref manifest) = opt_manifest {
            report.terrain_texture_jobs = manifest
                .textures
                .iter()
                .map(crate::terrain_textures::manifest::TerrainTextureJob::from)
                .collect();
        }
        write_timing_report(&debug_dir, &opts.worldspace_editor_id, &report)?;
        Ok(report)
    }
}

pub struct BatchReport {
    pub cells_written: u32,
    pub dropped_texture_layers: u32,
    pub records_imported: u32,
    pub terrain_texture_jobs: Vec<crate::terrain_textures::manifest::TerrainTextureJob>,
    pub timings: Vec<TimingEntry>,
}

struct EmittedWorld {
    headers: Vec<serde_json::Value>,
    cells: Vec<AuthoringRecordValuePayload>,
    report: serde_json::Value,
}

/// Converts `worlds` into the target plugin exactly as one [`run_with_shared_resolver`] per worldspace would, building
/// them on the current rayon pool. Texture manifests, FormIDs and imports go one worldspace at a time in input order, so
/// the output does not depend on the worker count. Each worldspace needs its own `debug_output_dir`.
pub fn run_worldspace_batch(
    worlds: Vec<Options>,
    ids: &mut terrain_native::authoring_emit::TerrainIdPlanner,
    target_handle_id: u64,
    shared_resolver: &mut Option<std::sync::Arc<Ba2Resolver>>,
    progress: &mut dyn FnMut(String),
) -> Result<BatchReport, ConversionError> {
    use rayon::prelude::*;
    let named = |world: &str, error: ConversionError| ConversionError::context(format!("worldspace {world}: {error}"), error);
    let mut timings = Vec::new();

    let started = Instant::now();
    let scanned: Vec<_> = worlds
        .into_par_iter()
        .map(|opts| {
            let world = opts.worldspace_editor_id.clone();
            WorldConversion::scan(opts, &mut |_| {}).map_err(|error| named(&world, error))
        })
        .collect();
    let mut worlds = scanned.into_iter().collect::<Result<Vec<_>, _>>()?;
    push_timing(&mut timings, "scan", started);

    let started = Instant::now();
    for world in &mut worlds {
        world.resolve_manifest(shared_resolver, &mut |_| {}).map_err(|error| named(&world.opts.worldspace_editor_id, error))?;
    }
    push_timing(&mut timings, "texture_manifest", started);

    let started = Instant::now();
    let mut plans = Vec::with_capacity(worlds.len());
    for world in &worlds {
        let source = world.source.as_ref().expect("a scanned worldspace holds its source until it is emitted");
        let plan = ids
            .plan(&world.convert_options(), source)
            .map_err(|e| named(&world.opts.worldspace_editor_id, ConversionError::context(format!("terrain form ids: {e}"), e)))?;
        plans.push(plan);
    }
    push_timing(&mut timings, "plan_ids", started);

    let started = Instant::now();
    let emitted: Vec<_> = worlds
        .par_iter_mut()
        .zip(plans)
        .map(|(world, plan)| emit_world(world, plan).map_err(|error| named(&world.opts.worldspace_editor_id, error)))
        .collect();
    let mut emitted = emitted.into_iter().collect::<Result<Vec<_>, _>>()?;
    push_timing(&mut timings, "emit", started);

    let started = Instant::now();
    let mut imported: Vec<u32> = emitted.iter().map(|world| world.headers.len() as u32).collect();
    let headers = merge_headers(emitted.iter_mut().flat_map(|world| std::mem::take(&mut world.headers)));
    esp_authoring_core::plugin_runtime::plugin_handle_replace_authoring_record_values(target_handle_id, &headers)
        .map_err(|e| ConversionError::context(format!("terrain header batch import failed: {e}"), e))?;
    push_timing(&mut timings, "import_headers", started);

    let started = Instant::now();
    let mut profile = TerrainTargetSinkProfile::default();
    for (world, imported) in emitted.iter_mut().zip(&mut imported) {
        let mut cells = std::mem::take(&mut world.cells).into_iter();
        while cells.len() > 0 {
            let mut batch = cells.by_ref().take(PROJECTED_CELL_IMPORT_BATCH_SIZE).collect();
            *imported += import_projected_structured_cell_batch(target_handle_id, &mut batch, &mut HashSet::new(), &mut profile)?;
        }
    }
    push_timing(&mut timings, "import_cells", started);

    let started = Instant::now();
    let mut total = BatchReport { cells_written: 0, dropped_texture_layers: 0, records_imported: 0, terrain_texture_jobs: Vec::new(), timings: Vec::new() };
    for ((world, emitted), imported) in worlds.into_iter().zip(emitted).zip(imported) {
        let name = world.opts.worldspace_editor_id.clone();
        let report = world.finish(emitted.report, imported, shared_resolver, &mut |_| {}).map_err(|error| named(&name, error))?;
        progress(format!("convert_terrain: {name} cells={} records_added={imported}", report.cells_written));
        total.cells_written += report.cells_written;
        total.dropped_texture_layers += report.dropped_texture_layers;
        total.records_imported += imported;
        total.terrain_texture_jobs.extend(report.terrain_texture_jobs);
    }
    push_timing(&mut timings, "finish", started);
    total.timings = timings;
    Ok(total)
}

fn emit_world(world: &mut WorldConversion, plan: terrain_native::authoring_emit::PlannedTerrainIds) -> Result<EmittedWorld, ConversionError> {
    let started = Instant::now();
    let mut records = Vec::new();
    let mut cells = Vec::new();
    let report = terrain_native::authoring_emit::convert_prepared_btd_with_structured_cell_sink(
        world.take_source()?,
        world.convert_options(),
        Some(plan),
        &mut |record| {
            records.push(record);
            Ok(())
        },
        &mut |cell| {
            cells.push(cell);
            Ok(())
        },
    )
    .map_err(|e| ConversionError::context(format!("second-pass terrain: {e}"), e))?;
    let mut remaps = TerrainRecordRemaps::new(&world.opts);
    let mut headers = Vec::with_capacity(records.len());
    for record in records {
        let mut value = terrain_record_value(&record)?;
        remaps.rewrite_references(&mut value);
        if !remaps.skip_or_track(&record, &value) {
            headers.push(value);
        }
    }
    let report = serde_json::to_value(&report).map_err(|e| ConversionError::context(format!("second-pass report value: {e}"), e))?;
    push_timing(&mut world.timings, "emit_land", started);
    world.busy += started.elapsed();
    Ok(EmittedWorld { headers, cells, report })
}

/// Worldspaces share layers, so the same LTEX and TXST come once per worldspace. As importing them one worldspace at a
/// time would, the last copy wins and the record keeps the place of the first.
fn merge_headers(headers: impl Iterator<Item = serde_json::Value>) -> Vec<serde_json::Value> {
    let mut merged: Vec<serde_json::Value> = Vec::new();
    let mut place_by_object_id = HashMap::new();
    for header in headers {
        match record_object_id(&header).and_then(|id| place_by_object_id.insert(id, merged.len()).map(|place| (id, place))) {
            Some((id, place)) => {
                place_by_object_id.insert(id, place);
                merged[place] = header;
            }
            None => merged.push(header),
        }
    }
    merged
}

fn write_source_water_manifest(opts: &Options, source_game: &str) -> Result<(), ConversionError> {
    if source_game != "fo76" || opts.water_manifest_path.trim().is_empty() {
        return Ok(());
    }
    let manifest_text =
        esp_authoring_core::plugin_runtime::plugin_handle_collect_water_manifest_json(
            opts.source_handle_id,
            &opts.worldspace_editor_id,
        )
        .map_err(|err| ConversionError::context(format!("collect FO76 water manifest: {err}"), err))?;
    let path = Path::new(&opts.water_manifest_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| ConversionError::context(format!("create water manifest dir {}: {err}", parent.display()), err))?;
    }
    fs::write(path, manifest_text)
        .map_err(|err| ConversionError::context(format!("write water manifest {}: {err}", path.display()), err))
}

fn push_timing(timings: &mut Vec<TimingEntry>, name: &str, started: Instant) {
    push_elapsed_timing(timings, name, started.elapsed());
}

fn push_elapsed_timing(timings: &mut Vec<TimingEntry>, name: &str, elapsed: Duration) {
    let elapsed_seconds = elapsed.as_secs_f64();
    timings.push(TimingEntry {
        name: name.to_owned(),
        elapsed_seconds: (elapsed_seconds * 1_000_000.0).round() / 1_000_000.0,
    });
}

fn append_profile_timings(
    timings: &mut Vec<TimingEntry>,
    prefix: &str,
    entries: &[terrain_native::authoring_emit::TimingEntry],
) {
    timings.extend(entries.iter().map(|entry| TimingEntry {
        name: format!("{prefix}.{}", entry.name),
        elapsed_seconds: entry.elapsed_seconds,
    }));
}

fn extend_prefixed_counts(
    counts: &mut BTreeMap<String, u64>,
    prefix: &str,
    entries: BTreeMap<String, u64>,
) {
    counts.extend(
        entries
            .into_iter()
            .map(|(name, count)| (format!("{prefix}.{name}"), count)),
    );
}

fn append_pass2_operation_counts(counts: &mut BTreeMap<String, u64>, pass2: &serde_json::Value) {
    let Some(entries) = pass2
        .get("operation_counts")
        .and_then(|value| value.as_object())
    else {
        return;
    };
    counts.extend(entries.iter().filter_map(|(name, value)| {
        value
            .as_u64()
            .map(|count| (format!("terrain_native.{name}"), count))
    }));
}

fn append_target_sink_profile(
    timings: &mut Vec<TimingEntry>,
    counts: &mut BTreeMap<String, u64>,
    profile: &TerrainTargetSinkProfile,
) {
    if profile.payloads_parsed == 0 && profile.structured_cell_payloads_received == 0 {
        return;
    }
    push_elapsed_timing(
        timings,
        "emit_and_import_land.target_sink.yaml_parse_exclusive",
        profile.yaml_parse_elapsed,
    );
    push_elapsed_timing(
        timings,
        "emit_and_import_land.target_sink.batch_prepare_excluding_parse",
        profile.batch_prepare_elapsed,
    );
    push_elapsed_timing(
        timings,
        "emit_and_import_land.target_sink.target_insert_exclusive",
        profile.target_insert_elapsed,
    );
    for (name, count) in [
        ("payloads_parsed", profile.payloads_parsed),
        ("yaml_bytes_parsed", profile.yaml_bytes_parsed),
        ("header_batch_flushes", profile.header_batch_flushes),
        ("projected_batch_flushes", profile.projected_batch_flushes),
        ("header_values_prepared", profile.header_values_prepared),
        (
            "projected_values_prepared",
            profile.projected_values_prepared,
        ),
        ("target_insert_calls", profile.target_insert_calls),
        (
            "structured_cell_payloads_received",
            profile.structured_cell_payloads_received,
        ),
    ] {
        counts.insert(format!("target_sink.{name}"), count);
    }
}

fn append_terrain_timings(timings: &mut Vec<TimingEntry>, pass2: &serde_json::Value) {
    let Some(entries) = pass2.get("timings").and_then(|value| value.as_array()) else {
        return;
    };
    for entry in entries {
        let Some(name) = entry.get("name").and_then(|value| value.as_str()) else {
            continue;
        };
        let Some(elapsed_seconds) = entry
            .get("elapsed_seconds")
            .and_then(|value| value.as_f64())
        else {
            continue;
        };
        timings.push(TimingEntry {
            name: format!("terrain_native.{name}"),
            elapsed_seconds,
        });
    }
}

fn write_timing_report(debug_dir: &Path, worldspace: &str, report: &Report) -> Result<(), ConversionError> {
    fs::create_dir_all(debug_dir).map_err(|e| ConversionError::context(format!("mkdir {}: {e}", debug_dir.display()), e))?;
    let payload = serde_json::json!({
        "cells_written": report.cells_written,
        "textures_resolved": report.textures_resolved,
        "grass_resolved": report.grass_resolved,
        "ground_cover_layers": report.ground_cover_layers,
        "no_ground_cover_layers": report.no_ground_cover_layers,
        "grass_ltex_variants": report.grass_ltex_variants,
        "gcvr_records_resolved": report.gcvr_records_resolved,
        "gcvr_records_missing": report.gcvr_records_missing,
        "grass_position_range_normalized": report.grass_position_range_normalized,
        "materials_written": report.materials_written,
        "grass_nifs_collected": report.grass_nifs_collected,
        "grass_textures_collected": report.grass_textures_collected,
        "grass_materials_collected": report.grass_materials_collected,
        "grass_nifs_converted": report.grass_nifs_converted,
        "grass_textures_converted": report.grass_textures_converted,
        "grass_materials_converted": report.grass_materials_converted,
        "dropped_texture_layers": report.dropped_texture_layers,
        "records_imported": report.records_imported,
        "operation_counts": report.operation_counts,
        "timings": report.timings,
    });
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|e| ConversionError::context(format!("serialize terrain timing report: {e}"), e))?;
    // Canonical name (read by tooling/tests) plus a per-worldspace copy, so a later run on another
    // worldspace cannot clobber this one's detail.
    let canonical = debug_dir.join("terrain_timing.json");
    fs::write(&canonical, &json).map_err(|e| ConversionError::context(format!("write {}: {e}", canonical.display()), e))?;
    let slug: String = worldspace
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if !slug.is_empty() {
        let keyed = debug_dir.join(format!("terrain_timing_{slug}.json"));
        fs::write(&keyed, &json).map_err(|e| ConversionError::context(format!("write {}: {e}", keyed.display()), e))?;
    }
    Ok(())
}

fn import_terrain_header_batch(
    target_handle_id: u64,
    records: &mut Vec<terrain_native::authoring_emit::AuthoringRecordPayload>,
    terrain_record_remaps: &mut TerrainRecordRemaps,
    profile: &mut TerrainTargetSinkProfile,
) -> Result<u32, ConversionError> {
    if records.is_empty() {
        return Ok(0);
    }

    profile.header_batch_flushes = profile.header_batch_flushes.saturating_add(1);
    profile.payloads_parsed = profile.payloads_parsed.saturating_add(records.len() as u64);
    profile.yaml_bytes_parsed = profile.yaml_bytes_parsed.saturating_add(
        records
            .iter()
            .map(|record| record.yaml.len() as u64)
            .sum::<u64>(),
    );
    let yaml_parse_started = Instant::now();
    let parsed = records
        .drain(..)
        .map(|record| terrain_record_value(&record).map(|value| (record, value)))
        .collect::<Result<Vec<_>, _>>()?;
    profile.yaml_parse_elapsed += yaml_parse_started.elapsed();

    let batch_prepare_started = Instant::now();
    let mut values = Vec::with_capacity(parsed.len());
    for (record, mut value) in parsed {
        terrain_record_remaps.rewrite_references(&mut value);
        if !terrain_record_remaps.skip_or_track(&record, &value) {
            values.push(value);
        }
    }
    profile.batch_prepare_elapsed += batch_prepare_started.elapsed();
    profile.header_values_prepared = profile
        .header_values_prepared
        .saturating_add(values.len() as u64);

    let target_insert_started = Instant::now();
    profile.target_insert_calls = profile.target_insert_calls.saturating_add(1);
    let result = esp_authoring_core::plugin_runtime::plugin_handle_replace_authoring_record_values(
        target_handle_id,
        &values,
    )
    .map(|form_keys| form_keys.len() as u32)
    .map_err(|e| ConversionError::context(format!("terrain header batch import failed: {e}"), e));
    profile.target_insert_elapsed += target_insert_started.elapsed();
    result
}

fn import_projected_structured_cell_batch(
    target_handle_id: u64,
    records: &mut Vec<AuthoringRecordValuePayload>,
    target_cell_editor_ids: &mut HashSet<String>,
    profile: &mut TerrainTargetSinkProfile,
) -> Result<u32, ConversionError> {
    if records.is_empty() {
        return Ok(0);
    }
    profile.projected_batch_flushes = profile.projected_batch_flushes.saturating_add(1);
    let batch_prepare_started = Instant::now();
    let mut values = Vec::with_capacity(records.len());
    for record in records.drain(..) {
        let mut value = record.value;
        rename_projected_cell_editor_id_collision(&mut value, target_cell_editor_ids);
        values.push((value, record.relative_path));
    }
    profile.batch_prepare_elapsed += batch_prepare_started.elapsed();
    profile.projected_values_prepared = profile
        .projected_values_prepared
        .saturating_add(values.len() as u64);

    let target_insert_started = Instant::now();
    profile.target_insert_calls = profile.target_insert_calls.saturating_add(1);
    let result = esp_authoring_core::plugin_runtime::plugin_handle_replace_projected_cell_authoring_record_values_at_locations(
        target_handle_id,
        values,
    )
    .map(|imported| imported as u32)
    .map_err(|e| ConversionError::context(format!("terrain projected CELL batch import failed: {e}"), e));
    profile.target_insert_elapsed += target_insert_started.elapsed();
    result
}

#[cfg(test)]
fn import_projected_legacy_cell_batch(
    target_handle_id: u64,
    records: &mut Vec<AuthoringRecordPayload>,
    target_cell_editor_ids: &mut HashSet<String>,
    profile: &mut TerrainTargetSinkProfile,
) -> Result<u32, ConversionError> {
    if records.is_empty() {
        return Ok(0);
    }
    profile.projected_batch_flushes = profile.projected_batch_flushes.saturating_add(1);
    profile.payloads_parsed = profile.payloads_parsed.saturating_add(records.len() as u64);
    profile.yaml_bytes_parsed = profile.yaml_bytes_parsed.saturating_add(
        records
            .iter()
            .map(|record| record.yaml.len() as u64)
            .sum::<u64>(),
    );
    let yaml_parse_started = Instant::now();
    let parsed = records
        .drain(..)
        .map(|record| terrain_record_value(&record).map(|value| (record, value)))
        .collect::<Result<Vec<_>, _>>()?;
    profile.yaml_parse_elapsed += yaml_parse_started.elapsed();

    let batch_prepare_started = Instant::now();
    let mut values = Vec::with_capacity(parsed.len());
    for (record, mut value) in parsed {
        rename_projected_cell_editor_id_collision(&mut value, target_cell_editor_ids);
        values.push((value, record.relative_path));
    }
    profile.batch_prepare_elapsed += batch_prepare_started.elapsed();
    profile.projected_values_prepared = profile
        .projected_values_prepared
        .saturating_add(values.len() as u64);

    let target_insert_started = Instant::now();
    profile.target_insert_calls = profile.target_insert_calls.saturating_add(1);
    let result = esp_authoring_core::plugin_runtime::plugin_handle_replace_projected_cell_authoring_record_values_at_locations(
        target_handle_id,
        values,
    )
    .map(|imported| imported as u32)
    .map_err(|e| ConversionError::context(format!("terrain projected CELL batch import failed: {e}"), e));
    profile.target_insert_elapsed += target_insert_started.elapsed();
    result
}

fn terrain_record_value(
    record: &terrain_native::authoring_emit::AuthoringRecordPayload,
) -> Result<serde_json::Value, ConversionError> {
    let mut value: serde_json::Value = serde_saphyr::from_str(&record.yaml)
        .map_err(|e| ConversionError::context(format!("terrain record {} parse failed: {e}", record.relative_path), e))?;
    if value.get("signature").is_none() {
        let object = value.as_object_mut().ok_or_else(|| {
            ConversionError::InvalidData(format!(
                "terrain record {} parsed to non-object YAML",
                record.relative_path
            ))
        })?;
        object.insert(
            "signature".to_owned(),
            serde_json::Value::String(record.signature.clone()),
        );
    }
    Ok(value)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FormReference {
    plugin: String,
    object_id: String,
}

impl FormReference {
    fn new(plugin: impl Into<String>, object_id: u32) -> Self {
        Self {
            plugin: plugin.into(),
            object_id: form_id_hex(object_id),
        }
    }
}

struct TerrainRecordRemaps {
    output_plugin_name: String,
    target_grass_by_editor_id: HashMap<String, FormReference>,
    output_grass_by_editor_id: HashMap<String, FormReference>,
    remaps_by_object_id: HashMap<u32, FormReference>,
}

impl TerrainRecordRemaps {
    fn new(opts: &Options) -> Self {
        let target_grass_by_editor_id = opts
            .target_record_reuse
            .iter()
            .filter(|row| row.signature.eq_ignore_ascii_case("GRAS"))
            .filter_map(|row| {
                form_reference_from_form_key(&row.form_key)
                    .map(|reference| (normalized_editor_id(&row.editor_id), reference))
            })
            .collect();
        Self {
            output_plugin_name: opts.plugin_name.clone(),
            target_grass_by_editor_id,
            output_grass_by_editor_id: HashMap::new(),
            remaps_by_object_id: HashMap::new(),
        }
    }

    fn rewrite_references(&self, value: &mut serde_json::Value) -> u32 {
        rewrite_form_references(value, &self.output_plugin_name, &self.remaps_by_object_id)
    }

    fn skip_or_track(
        &mut self,
        record: &terrain_native::authoring_emit::AuthoringRecordPayload,
        value: &serde_json::Value,
    ) -> bool {
        if record.signature != "GRAS" {
            return false;
        }
        let Some(editor_id) = record_editor_id(value) else {
            return false;
        };
        let Some(object_id) = record_object_id(value) else {
            return false;
        };
        let key = normalized_editor_id(&editor_id);
        if let Some(reference) = self.target_grass_by_editor_id.get(&key).cloned() {
            self.remaps_by_object_id.insert(object_id, reference);
            return true;
        }
        if let Some(reference) = self.output_grass_by_editor_id.get(&key).cloned() {
            self.remaps_by_object_id.insert(object_id, reference);
            return true;
        }
        self.output_grass_by_editor_id.insert(
            key,
            FormReference::new(self.output_plugin_name.clone(), object_id),
        );
        false
    }
}

fn rewrite_form_references(
    value: &mut serde_json::Value,
    output_plugin_name: &str,
    remaps_by_object_id: &HashMap<u32, FormReference>,
) -> u32 {
    match value {
        serde_json::Value::Object(object) => {
            let mut rewritten =
                rewrite_reference_object(object, output_plugin_name, remaps_by_object_id);
            for child in object.values_mut() {
                rewritten +=
                    rewrite_form_references(child, output_plugin_name, remaps_by_object_id);
            }
            rewritten
        }
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(|item| rewrite_form_references(item, output_plugin_name, remaps_by_object_id))
            .sum(),
        _ => 0,
    }
}

fn rewrite_reference_object(
    object: &mut serde_json::Map<String, serde_json::Value>,
    output_plugin_name: &str,
    remaps_by_object_id: &HashMap<u32, FormReference>,
) -> u32 {
    let Some(plugin) = object
        .get("plugin")
        .and_then(|value| value.as_str())
        .map(str::to_owned)
    else {
        return 0;
    };
    if !plugin.eq_ignore_ascii_case(output_plugin_name) {
        return 0;
    }
    let Some(object_id) = object.get("object_id").and_then(object_id_from_value) else {
        return 0;
    };
    let Some(reference) = remaps_by_object_id.get(&object_id) else {
        return 0;
    };
    object.insert(
        "plugin".to_owned(),
        serde_json::Value::String(reference.plugin.clone()),
    );
    object.insert(
        "object_id".to_owned(),
        serde_json::Value::String(reference.object_id.clone()),
    );
    1
}

fn record_editor_id(value: &serde_json::Value) -> Option<String> {
    for key in ["eid", "editor_id", "EditorID"] {
        if let Some(editor_id) = value.get(key).and_then(|value| value.as_str()) {
            let trimmed = editor_id.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn record_object_id(value: &serde_json::Value) -> Option<u32> {
    value.get("form_id").and_then(object_id_from_value)
}

fn object_id_from_value(value: &serde_json::Value) -> Option<u32> {
    if let Some(number) = value.as_u64() {
        return Some((number as u32) & 0x00FF_FFFF);
    }
    value.as_str().and_then(object_id_from_form_key)
}

fn form_reference_from_form_key(value: &str) -> Option<FormReference> {
    for delimiter in ['@', ':'] {
        let Some((left, right)) = value.split_once(delimiter) else {
            continue;
        };
        if let Some(object_id) = parse_hex_object_id(left) {
            return Some(FormReference::new(right.trim(), object_id));
        }
        if let Some(object_id) = parse_hex_object_id(right) {
            return Some(FormReference::new(left.trim(), object_id));
        }
    }
    None
}

fn object_id_from_form_key(value: &str) -> Option<u32> {
    value
        .split(['@', ':'])
        .find_map(parse_hex_object_id)
        .map(|object_id| object_id & 0x00FF_FFFF)
}

fn parse_hex_object_id(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    let hex = trimmed.strip_prefix("0x").unwrap_or(trimmed);
    if hex.is_empty() || hex.len() > 8 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn form_id_hex(value: u32) -> String {
    format!("{:06X}", value & 0x00FF_FFFF)
}

fn target_cell_editor_id_collision_set(opts: &Options, source_game: &str) -> HashSet<String> {
    if source_game != "fo76" || normalized_game_option(&opts.target_game) != "fo4" {
        return HashSet::new();
    }
    opts.target_cell_editor_ids
        .iter()
        .filter(|editor_id| !editor_id.is_empty())
        .map(|editor_id| normalized_editor_id(editor_id))
        .collect()
}

fn rename_projected_cell_editor_id_collision(
    value: &mut serde_json::Value,
    target_cell_editor_ids: &mut HashSet<String>,
) -> Option<(String, String)> {
    let original = projected_cell_editor_id(value)?;
    if original.is_empty() || !target_cell_editor_ids.contains(&normalized_editor_id(&original)) {
        return None;
    }

    let mut candidate = format!("{original}fo76");
    let mut suffix = 1_u32;
    while target_cell_editor_ids.contains(&normalized_editor_id(&candidate)) {
        candidate = format!("{original}fo76{suffix}");
        suffix += 1;
    }
    set_projected_cell_editor_id(value, &candidate);
    target_cell_editor_ids.insert(normalized_editor_id(&candidate));
    Some((original, candidate))
}

fn projected_cell_editor_id(value: &serde_json::Value) -> Option<String> {
    for key in ["eid", "editor_id", "EditorID"] {
        if let Some(editor_id) = value.get(key).and_then(|value| value.as_str()) {
            return Some(editor_id.to_owned());
        }
    }
    None
}

fn set_projected_cell_editor_id(value: &mut serde_json::Value, editor_id: &str) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    for key in ["eid", "editor_id", "EditorID"] {
        if object.contains_key(key) {
            object.insert(
                key.to_owned(),
                serde_json::Value::String(editor_id.to_owned()),
            );
        }
    }
    set_projected_cell_edid_subrecord(object, editor_id);
}

fn set_projected_cell_edid_subrecord(
    object: &mut serde_json::Map<String, serde_json::Value>,
    editor_id: &str,
) {
    let Some(subrecords) = object
        .get_mut("subrecords")
        .and_then(|value| value.as_array_mut())
    else {
        return;
    };
    for subrecord in subrecords {
        let Some(subrecord) = subrecord.as_object_mut() else {
            continue;
        };
        let is_edid = subrecord
            .get("signature")
            .and_then(|value| value.as_str())
            .is_some_and(|signature| signature.eq_ignore_ascii_case("EDID"));
        if is_edid {
            subrecord.insert(
                "data_hex".to_owned(),
                serde_json::Value::String(zstring_hex(editor_id)),
            );
        }
    }
}

fn zstring_hex(value: &str) -> String {
    let mut out = String::with_capacity((value.len() + 1) * 2);
    for byte in value.as_bytes() {
        out.push_str(&format!("{byte:02X}"));
    }
    out.push_str("00");
    out
}

fn normalized_game_option(game: &str) -> String {
    game.trim().to_ascii_lowercase().replace('-', "")
}

fn normalized_editor_id(editor_id: &str) -> String {
    editor_id.to_ascii_lowercase()
}

fn is_projected_cell_record(
    record: &terrain_native::authoring_emit::AuthoringRecordPayload,
) -> bool {
    record.signature == "CELL" && record.yaml.contains("\nLandscape:")
}

fn normalize_source_game(source_game: &str) -> Result<String, ConversionError> {
    let normalized = source_game.trim().to_ascii_lowercase().replace('-', "");
    if normalized.is_empty() {
        return Err(ConversionError::InvalidData("terrain conversion requires source_game".to_owned()));
    }
    if crate::game::Game::from_str(&normalized).is_none() {
        return Err(ConversionError::InvalidData(format!(
            "unknown source game for terrain conversion: {source_game}"
        )));
    }
    Ok(normalized)
}

/// Builds the BTD-source→FO4 terrain texture manifest (one bundle per LTEX, grass attached to the standard
/// LTEX), writes it as pretty JSON to `manifest_output_path` and returns it so callers can fill grass.assets.
/// The plugin handle is not thread-safe, so the loop is sequential.
pub fn build_manifest(
    handle_id: u64,
    resolver: &Ba2Resolver,
    source_extracted_dir: Option<&Path>,
    required_texture_usages: &[terrain_native::authoring_emit::RequiredTextureUsage],
    extraction_root: &Path,
    output_prefix_root: &str,
    source_game: &str,
    biome_covers: &rustc_hash::FxHashMap<u32, u32>,
    manifest_output_path: &Path,
) -> Result<TextureManifest, ConversionError> {
    // Starfield LTEX materials (`.mat`) resolve through the CDB rather than a
    // standalone parseable BGSM/BGEM file; see ltex_walk::mat_branch.
    let materials_cdb_path =
        source_extracted_dir.map(|dir| dir.join("materials").join("materialsbeta.cdb"));
    let mut usages_by_ltex: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for usage in required_texture_usages {
        let ltex_form_key = normalize_esp_form_key(&usage.ltex_form_key).into_owned();
        let ground_cover_form_keys = usages_by_ltex.entry(ltex_form_key).or_default();
        if let Some(gcvr_form_key) = usage.ground_cover_form_key.clone() {
            ground_cover_form_keys.insert(normalize_esp_form_key(&gcvr_form_key).into_owned());
        }
    }
    for (ltex_form_key, ground_cover_form_keys) in &mut usages_by_ltex {
        let cover = object_id_from_form_key(ltex_form_key).and_then(|ltex| biome_covers.get(&ltex));
        if let (Some(cover), Some((plugin, _))) = (cover, ltex_form_key.split_once(':')) {
            ground_cover_form_keys.insert(format!("{plugin}:{cover:06X}"));
        }
    }
    let mut textures = Vec::with_capacity(usages_by_ltex.len());
    let mut gcvr_ltex_cache: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (ltex_fk, ground_cover_form_keys) in usages_by_ltex {
        let mut bundle = build_bundle(
            handle_id,
            &ltex_fk,
            resolver,
            extraction_root,
            output_prefix_root,
            source_game,
            materials_cdb_path.as_deref(),
        )?;
        bundle.source_gcvr_form_key = None;
        bundle.source_gcvr_editor_id = None;
        bundle.grass = grass_entries_for_ltex(handle_id, &ltex_fk, source_game)?;
        let mut seen_grass = bundle
            .grass
            .iter()
            .map(|grass| normalize_esp_form_key(&grass.source_form_key).into_owned())
            .collect::<BTreeSet<_>>();

        for gcvr_form_key in ground_cover_form_keys {
            if !gcvr_supports_ltex(handle_id, &gcvr_form_key, &ltex_fk, &mut gcvr_ltex_cache)? {
                continue;
            }
            let entries = grass_entries_for_gcvr(handle_id, &gcvr_form_key, source_game)?;
            if !biome_covers.is_empty() && !entries.is_empty() {
                // Worlds share an LTEX but not its ground cover, so each pair is its own LTEX over the same textures.
                let editor_id = grass_walk::record_editor_id(handle_id, &gcvr_form_key)?;
                bundle.source_gcvr_editor_id = Some(editor_id.strip_prefix("GC_").unwrap_or(&editor_id).to_owned());
                bundle.source_gcvr_form_key = Some(gcvr_form_key.clone());
            }
            attach_gcvr_grass(&mut bundle.grass, &mut seen_grass, &gcvr_form_key, entries);
        }
        textures.push(bundle);
    }

    let manifest = TextureManifest {
        textures,
        ground_covers: Vec::new(),
    };
    if let Some(parent) = manifest_output_path.parent() {
        fs::create_dir_all(parent).map_err(|e| ConversionError::context(format!("mkdir {}: {e}", parent.display()), e))?;
    }
    let json =
        serde_json::to_string_pretty(&manifest).map_err(|e| ConversionError::context(format!("serialize manifest: {e}"), e))?;
    fs::write(manifest_output_path, json)
        .map_err(|e| ConversionError::context(format!("write manifest {}: {e}", manifest_output_path.display()), e))?;
    Ok(manifest)
}

/// Names the plugin each material type converted into. The terrain writer reads the manifest file back,
/// so a retargeted manifest has to be rewritten.
fn retarget_material_types(
    manifest: &mut TextureManifest,
    targets: &BTreeMap<String, (String, String)>,
    path: &Path,
) -> Result<(), ConversionError> {
    let mut retargeted = false;
    for bundle in &mut manifest.textures {
        let target = bundle.material_type_object_id.as_ref().and_then(|id| targets.get(id));
        if let Some((plugin, object_id)) = target.cloned() {
            bundle.material_type_plugin = Some(plugin);
            bundle.material_type_object_id = Some(object_id);
            retargeted = true;
        }
    }
    if retargeted {
        let json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| ConversionError::context(format!("serialize manifest: {e}"), e))?;
        fs::write(path, json).map_err(|e| ConversionError::context(format!("write manifest {}: {e}", path.display()), e))?;
    }
    Ok(())
}

fn assign_target_grass(
    manifest: &mut TextureManifest,
    target_grass_by_editor_id: &HashMap<String, FormReference>,
) -> usize {
    let mut assigned = 0;
    for grass in manifest
        .textures
        .iter_mut()
        .flat_map(|bundle| bundle.grass.iter_mut())
    {
        grass.target_form_key = target_grass_by_editor_id
            .get(&normalized_editor_id(&grass.source_editor_id))
            .map(|reference| format!("{}:{}", reference.object_id, reference.plugin));
        assigned += usize::from(grass.target_form_key.is_some());
    }
    assigned
}

/// Merges a GCVR's grasses into an LTEX's list and records the GCVR on every grass it
/// places (new or already listed), so the `.btd4` GCVR channel can map mask samples to grass.
fn attach_gcvr_grass(
    grass: &mut Vec<GrassEntry>,
    seen_grass: &mut BTreeSet<String>,
    gcvr_form_key: &str,
    entries: Vec<GrassEntry>,
) {
    let gcvr = normalize_esp_form_key(gcvr_form_key).into_owned();
    for mut entry in entries {
        let key = normalize_esp_form_key(&entry.source_form_key).into_owned();
        let target = if seen_grass.insert(key.clone()) {
            entry.source_gcvr_form_keys.clear();
            grass.push(entry);
            grass.last_mut()
        } else {
            grass
                .iter_mut()
                .find(|existing| normalize_esp_form_key(&existing.source_form_key) == key)
        };
        if let Some(target) = target {
            if !target.source_gcvr_form_keys.contains(&gcvr) {
                target.source_gcvr_form_keys.push(gcvr.clone());
            }
        }
    }
}

fn gcvr_supports_ltex(
    handle_id: u64,
    gcvr_form_key: &str,
    ltex_form_key: &str,
    gcvr_ltex_cache: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<bool, ConversionError> {
    let gcvr_key = normalize_esp_form_key(gcvr_form_key).into_owned();
    if !gcvr_ltex_cache.contains_key(&gcvr_key) {
        let refs = gcvr_land_texture_form_keys(handle_id, &gcvr_key)?;
        let normalized_refs = refs
            .into_iter()
            .map(|value| normalize_esp_form_key(&value).into_owned())
            .collect::<BTreeSet<_>>();
        gcvr_ltex_cache.insert(gcvr_key.clone(), normalized_refs);
    }
    let Some(land_textures) = gcvr_ltex_cache.get(&gcvr_key) else {
        return Ok(false);
    };
    if land_textures.is_empty() {
        return Ok(true);
    }
    let ltex_key = normalize_esp_form_key(ltex_form_key).into_owned();
    Ok(land_textures.contains(&ltex_key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The planner reads the written file, not the in-memory manifest.
    #[test]
    fn retargeted_material_types_reach_the_manifest_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("texture_manifest.json");
        let mut manifest = TextureManifest {
            textures: vec![crate::terrain_textures::manifest::TextureBundle {
                material_type_object_id: Some("2F0A48".to_owned()),
                ..crate::terrain_textures::manifest::TextureBundle::default()
            }],
            ..TextureManifest::default()
        };
        fs::write(&path, serde_json::to_string(&manifest).unwrap()).unwrap();
        let targets = BTreeMap::from([("2F0A48".to_owned(), ("Starfield.esm".to_owned(), "2F0A48".to_owned()))]);
        retarget_material_types(&mut manifest, &targets, &path).unwrap();
        let written: serde_json::Value = serde_json::from_str(&source_vfs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["textures"][0]["material_type_plugin"], "Starfield.esm");
    }

    #[test]
    fn grass_sharing_a_target_editor_id_points_at_the_target_record() {
        let grass = |editor_id: &str| GrassEntry {
            source_editor_id: editor_id.to_owned(),
            ..GrassEntry::default()
        };
        let mut manifest = TextureManifest {
            textures: vec![crate::terrain_textures::manifest::TextureBundle {
                grass: vec![grass("RiverRockGrassObj01"), grass("Forest76GrassObj03A")],
                ..crate::terrain_textures::manifest::TextureBundle::default()
            }],
            ..TextureManifest::default()
        };
        let targets = HashMap::from([(
            normalized_editor_id("riverrockgrassobj01"),
            FormReference::new("Fallout4.esm", 0x0BA520),
        )]);

        assert_eq!(assign_target_grass(&mut manifest, &targets), 1);
        let grass = &manifest.textures[0].grass;
        assert_eq!(
            grass[0].target_form_key.as_deref(),
            Some("0BA520:Fallout4.esm")
        );
        assert_eq!(grass[1].target_form_key, None);
    }

    #[test]
    fn gcvr_grass_records_every_gcvr_that_places_it() {
        let grass = |form_key: &str| GrassEntry {
            source_form_key: form_key.to_owned(),
            ..GrassEntry::default()
        };
        let mut list = vec![grass("00A000:SeventySix.esm")];
        let mut seen = list
            .iter()
            .map(|entry| normalize_esp_form_key(&entry.source_form_key).into_owned())
            .collect::<BTreeSet<_>>();

        attach_gcvr_grass(
            &mut list,
            &mut seen,
            "011C67:SeventySix.esm",
            vec![
                grass("00A000:SeventySix.esm"),
                grass("00B000:SeventySix.esm"),
            ],
        );
        attach_gcvr_grass(
            &mut list,
            &mut seen,
            "081263:SeventySix.esm",
            vec![grass("00B000:SeventySix.esm")],
        );

        assert_eq!(list.len(), 2);
        let gcvr = |key: &str| normalize_esp_form_key(key).into_owned();
        assert_eq!(
            list[0].source_gcvr_form_keys,
            vec![gcvr("011C67:SeventySix.esm")]
        );
        assert_eq!(
            list[1].source_gcvr_form_keys,
            vec![gcvr("011C67:SeventySix.esm"), gcvr("081263:SeventySix.esm")]
        );
        let json = serde_json::to_value(&list[1]).unwrap();
        assert_eq!(json["source_gcvr_form_keys"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn structured_target_flush_matches_legacy_yaml_plugin_bytes() {
        let plugin_name = "B21_Test.esp";
        let world_path = "records/WRLD/B21_World - 000800_B21_Test.esp/RecordData.yaml";
        let cell_path =
            "records/WRLD/B21_World - 000800_B21_Test.esp/0, 0/0, 0/0, 0/RecordData.yaml";
        let headers = vec![
            AuthoringRecordPayload {
                signature: "WRLD".to_owned(),
                relative_path: world_path.to_owned(),
                yaml: "signature: WRLD\nform_id: \"000800:B21_Test.esp\"\nform_version: 131\nversion2: 1\neid: B21_World\nsubrecords:\n  - signature: EDID\n    data_hex: \"4232315F576F726C6400\"\n  - signature: NAMA\n    data_hex: \"0000803F\"\n  - signature: DATA\n    data_hex: \"00\"\n  - signature: NAM0\n    data_hex: \"0000000000000000\"\n  - signature: NAM9\n    data_hex: \"0000804500008045\"\n".to_owned(),
            },
            AuthoringRecordPayload {
                signature: "TXST".to_owned(),
                relative_path: "records/TXST/B21_TextureSet.yaml".to_owned(),
                yaml: "form_id: \"000901:B21_Test.esp\"\nform_version: 131\nversion2: 1\neid: B21_TextureSet\nfields: []\n".to_owned(),
            },
            AuthoringRecordPayload {
                signature: "LTEX".to_owned(),
                relative_path: "records/LTEX/B21_LandTexture.yaml".to_owned(),
                yaml: "form_id: \"000902:B21_Test.esp\"\nform_version: 131\nversion2: 1\neid: B21_LandTexture\nfields:\n- TextureSet:\n    reference:\n      plugin: B21_Test.esp\n      object_id: \"000900\"\n- HavokData:\n    Friction: 30\n    Restitution: 30\n- TextureSpecularExponent: 30\n".to_owned(),
            },
        ];
        let legacy_cell = AuthoringRecordPayload {
            signature: "CELL".to_owned(),
            relative_path: cell_path.to_owned(),
            yaml: "signature: CELL\nform_id: \"000803:B21_Test.esp\"\nform_version: 131\nversion2: 1\neid: B21_Cell\nsubrecords:\n  - signature: EDID\n    data_hex: \"4232315F43656C6C00\"\n  - signature: DATA\n    data_hex: \"0200\"\n  - signature: XCLC\n    data_hex: \"000000000000000000000000\"\n  - signature: LTMP\n    data_hex: \"00000000\"\n  - signature: XCLW\n    data_hex: \"FFFF7F7F\"\nLandscape:\n  signature: LAND\n  form_id: \"000804:B21_Test.esp\"\n  form_version: 131\n  version2: 1\n  fields:\n    - Flags: 29\n    - VertexNormals:\n        raw_hex: \"007F80FF\"\n    - VertexHeightMap:\n        raw_hex: \"FF00A55A\"\n    - BTXT:\n        Texture:\n          reference:\n            plugin: B21_Test.esp\n            object_id: \"000902\"\n        Quadrant: 0\n        UnknownByte3: 2\n        Layer: -1\n    - ATXT:\n        Texture:\n          reference:\n            plugin: B21_Test.esp\n            object_id: \"000902\"\n        Quadrant: 0\n        UnknownByte3: 0\n        Layer: 0\n    - AlphaLayerData:\n        raw_hex: \"0000FF7F0000803F\"\n".to_owned(),
        };
        let structured_cell_value: serde_json::Value =
            serde_saphyr::from_str(&legacy_cell.yaml).expect("legacy CELL fixture parses");
        let structured_cell = AuthoringRecordValuePayload {
            signature: "CELL".to_owned(),
            relative_path: cell_path.to_owned(),
            value: structured_cell_value,
        };

        let mut opts = minimal_options();
        opts.source_game = "fo76".to_owned();
        opts.target_game = "fo4".to_owned();
        opts.plugin_name = plugin_name.to_owned();
        opts.target_cell_editor_ids = vec!["B21_Cell".to_owned()];
        let remapped_texture = FormReference::new(plugin_name, 0x000901);

        let legacy_handle =
            esp_authoring_core::plugin_runtime::plugin_handle_new_no_py(plugin_name, Some("fo4"));
        let mut legacy_remaps = TerrainRecordRemaps::new(&opts);
        legacy_remaps
            .remaps_by_object_id
            .insert(0x000900, remapped_texture.clone());
        let mut legacy_headers = headers.clone();
        let mut legacy_profile = TerrainTargetSinkProfile::default();
        let mut legacy_imported = import_terrain_header_batch(
            legacy_handle,
            &mut legacy_headers,
            &mut legacy_remaps,
            &mut legacy_profile,
        )
        .expect("legacy header import");
        let mut legacy_cells = vec![legacy_cell];
        legacy_imported = legacy_imported.saturating_add(
            import_projected_legacy_cell_batch(
                legacy_handle,
                &mut legacy_cells,
                &mut target_cell_editor_id_collision_set(&opts, "fo76"),
                &mut legacy_profile,
            )
            .expect("legacy projected CELL import"),
        );

        let structured_handle =
            esp_authoring_core::plugin_runtime::plugin_handle_new_no_py(plugin_name, Some("fo4"));
        let mut structured_remaps = TerrainRecordRemaps::new(&opts);
        structured_remaps
            .remaps_by_object_id
            .insert(0x000900, remapped_texture);
        let structured_state = RefCell::new(TerrainTargetImportState {
            target_cell_editor_ids: target_cell_editor_id_collision_set(&opts, "fo76"),
            terrain_record_remaps: structured_remaps,
            terrain_header_batch: headers,
            projected_cell_batch: Vec::new(),
            profile: TerrainTargetSinkProfile::default(),
            records_imported: 0,
        });
        {
            let mut state = structured_state.borrow_mut();
            state.profile.structured_cell_payloads_received = 1;
            state.projected_cell_batch.push(structured_cell);
            state
                .flush(structured_handle)
                .expect("structured target flush");
        }
        let structured_state = structured_state.into_inner();

        let temp = tempfile::tempdir().expect("tempdir");
        let legacy_path = temp.path().join("legacy.esp");
        let structured_path = temp.path().join("structured.esp");
        esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(
            legacy_handle,
            legacy_path.to_str().expect("legacy path"),
        )
        .expect("save legacy plugin");
        esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(
            structured_handle,
            structured_path.to_str().expect("structured path"),
        )
        .expect("save structured plugin");
        let legacy_bytes = source_vfs::read(&legacy_path).expect("legacy plugin bytes");
        let structured_bytes = source_vfs::read(&structured_path).expect("structured plugin bytes");
        assert_eq!(legacy_bytes, structured_bytes);
        assert!(
            structured_bytes
                .windows(b"B21_Cellfo76".len())
                .any(|window| window == b"B21_Cellfo76")
        );
        assert!(
            structured_bytes
                .windows(8)
                .any(|window| window == [0x00, 0x00, 0xFF, 0x7F, 0x00, 0x00, 0x80, 0x3F])
        );
        let null_ltmp_before_xclw = b"LTMP\x04\x00\x00\x00\x00\x00XCLW";
        assert!(
            structured_bytes
                .windows(null_ltmp_before_xclw.len())
                .any(|window| window == null_ltmp_before_xclw)
        );

        assert_eq!(legacy_imported, structured_state.records_imported);
        assert_eq!(legacy_imported, 5);
        assert_eq!(legacy_profile.header_batch_flushes, 1);
        assert_eq!(structured_state.profile.header_batch_flushes, 1);
        assert_eq!(legacy_profile.projected_batch_flushes, 1);
        assert_eq!(structured_state.profile.projected_batch_flushes, 1);
        assert_eq!(
            legacy_profile.header_values_prepared,
            structured_state.profile.header_values_prepared
        );
        assert_eq!(
            legacy_profile.projected_values_prepared,
            structured_state.profile.projected_values_prepared
        );
        assert_eq!(
            legacy_profile.target_insert_calls,
            structured_state.profile.target_insert_calls
        );
        assert_eq!(legacy_profile.payloads_parsed, 4);
        assert_eq!(structured_state.profile.payloads_parsed, 3);
        assert_eq!(
            structured_state.profile.structured_cell_payloads_received,
            1
        );
        assert!(legacy_profile.yaml_bytes_parsed > structured_state.profile.yaml_bytes_parsed);

        assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(legacy_handle));
        assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(structured_handle));
    }

    #[test]
    fn projected_cell_editor_id_suffixes_only_fo76_to_fo4_collisions() {
        {
            let opts = Options {
                source_game: "fo76".to_owned(),
                target_game: "fo4".to_owned(),
                target_cell_editor_ids: vec!["RelayTower03Ext".to_owned()],
                ..minimal_options()
            };
            let mut target_cell_editor_ids = target_cell_editor_id_collision_set(&opts, "fo76");
            let mut value = json!({
                "signature": "CELL",
                "eid": "RelayTower03Ext",
                "subrecords": [
                    {
                        "signature": "EDID",
                        "data_hex": "52656C6179546F776572303345787400"
                    },
                    {
                        "signature": "DATA",
                        "data_hex": "0200"
                    }
                ],
                "Landscape": {}
            });

            let rename =
                rename_projected_cell_editor_id_collision(&mut value, &mut target_cell_editor_ids);

            assert_eq!(
                rename,
                Some((
                    "RelayTower03Ext".to_owned(),
                    "RelayTower03Extfo76".to_owned()
                ))
            );
            assert_eq!(
                value.get("eid").and_then(|value| value.as_str()),
                Some("RelayTower03Extfo76")
            );
            assert_eq!(
                value
                    .get("subrecords")
                    .and_then(|value| value.as_array())
                    .and_then(|subrecords| subrecords.first())
                    .and_then(|subrecord| subrecord.get("data_hex"))
                    .and_then(|value| value.as_str()),
                Some("52656C6179546F7765723033457874666F373600")
            );
            assert!(target_cell_editor_ids.contains("relaytower03extfo76"));
        }
        {
            let opts = Options {
                source_game: "fo76".to_owned(),
                target_game: "fo4".to_owned(),
                target_cell_editor_ids: vec![
                    "RelayTower03Ext".to_owned(),
                    "RelayTower03Extfo76".to_owned(),
                ],
                ..minimal_options()
            };
            let mut target_cell_editor_ids = target_cell_editor_id_collision_set(&opts, "fo76");
            let mut value = json!({
                "signature": "CELL",
                "editor_id": "RelayTower03Ext",
                "Landscape": {}
            });

            let rename =
                rename_projected_cell_editor_id_collision(&mut value, &mut target_cell_editor_ids);

            assert_eq!(
                rename,
                Some((
                    "RelayTower03Ext".to_owned(),
                    "RelayTower03Extfo761".to_owned()
                ))
            );
            assert_eq!(
                value.get("editor_id").and_then(|value| value.as_str()),
                Some("RelayTower03Extfo761")
            );
        }
        {
            let opts = Options {
                source_game: "fo76".to_owned(),
                target_game: "fo4".to_owned(),
                target_cell_editor_ids: vec!["RelayTower03Ext".to_owned()],
                ..minimal_options()
            };
            let mut target_cell_editor_ids = target_cell_editor_id_collision_set(&opts, "fo76");
            let mut value = json!({
                "signature": "CELL",
                "eid": "RelayTower05Ext",
                "Landscape": {}
            });

            let rename =
                rename_projected_cell_editor_id_collision(&mut value, &mut target_cell_editor_ids);

            assert_eq!(rename, None);
            assert_eq!(
                value.get("eid").and_then(|value| value.as_str()),
                Some("RelayTower05Ext")
            );
        }
        {
            let opts = Options {
                source_game: "fo76".to_owned(),
                target_game: "skyrimse".to_owned(),
                target_cell_editor_ids: vec!["RelayTower03Ext".to_owned()],
                ..minimal_options()
            };

            assert!(target_cell_editor_id_collision_set(&opts, "fo76").is_empty());
            assert!(target_cell_editor_id_collision_set(&opts, "fo4").is_empty());
        }
    }

    #[test]
    fn terrain_record_remaps_vanilla_and_duplicate_grass() {
        {
            let opts = Options {
                plugin_name: "SeventySix.esm".to_owned(),
                target_record_reuse: vec![crate::terrain_textures::options::TargetRecordReuseRef {
                    editor_id: "GrassphaltObj03".to_owned(),
                    signature: "GRAS".to_owned(),
                    form_key: "044181:Fallout4.esm".to_owned(),
                }],
                ..minimal_options()
            };
            let mut remaps = TerrainRecordRemaps::new(&opts);
            let grass_record = terrain_native::authoring_emit::AuthoringRecordPayload {
                signature: "GRAS".to_owned(),
                relative_path: "records/GRAS/GrassphaltObj03.yaml".to_owned(),
                yaml: String::new(),
            };
            let grass_value = json!({
                "signature": "GRAS",
                "form_id": "044181",
                "eid": "GrassphaltObj03",
                "fields": [],
            });

            assert!(remaps.skip_or_track(&grass_record, &grass_value));

            let mut ltex = json!({
                "signature": "LTEX",
                "fields": [{
                    "Grass": {
                        "reference": {
                            "plugin": "SeventySix.esm",
                            "object_id": "044181"
                        }
                    }
                }]
            });
            assert_eq!(remaps.rewrite_references(&mut ltex), 1);
            let reference = &ltex["fields"][0]["Grass"]["reference"];
            assert_eq!(reference["plugin"], "Fallout4.esm");
            assert_eq!(reference["object_id"], "044181");
        }
        {
            let opts = Options {
                plugin_name: "SeventySix.esm".to_owned(),
                ..minimal_options()
            };
            let mut remaps = TerrainRecordRemaps::new(&opts);
            let grass_record = terrain_native::authoring_emit::AuthoringRecordPayload {
                signature: "GRAS".to_owned(),
                relative_path: "records/GRAS/MtnRemovalRockObj02.yaml".to_owned(),
                yaml: String::new(),
            };
            let first_grass = json!({
                "signature": "GRAS",
                "form_id": "00869F",
                "eid": "MtnRemovalRockObj02",
                "fields": [],
            });
            let duplicate_grass = json!({
                "signature": "GRAS",
                "form_id": "A09E26",
                "eid": "MtnRemovalRockObj02",
                "fields": [],
            });

            assert!(!remaps.skip_or_track(&grass_record, &first_grass));
            assert!(remaps.skip_or_track(&grass_record, &duplicate_grass));

            let mut ltex = json!({
                "signature": "LTEX",
                "fields": [{
                    "Grass": {
                        "reference": {
                            "plugin": "SeventySix.esm",
                            "object_id": "A09E26"
                        }
                    }
                }]
            });
            assert_eq!(remaps.rewrite_references(&mut ltex), 1);
            let reference = &ltex["fields"][0]["Grass"]["reference"];
            assert_eq!(reference["plugin"], "SeventySix.esm");
            assert_eq!(reference["object_id"], "00869F");
        }
    }

    #[test]
    fn a_layer_shared_by_worldspaces_imports_once_with_its_last_copy_in_its_first_place() {
        let header = |id: &str, eid: &str| json!({"signature": "LTEX", "form_id": id, "eid": eid});
        let merged = merge_headers([header("000801", "First"), header("000802", "Other"), header("000801", "Last"), header("000801", "Last2")].into_iter());
        assert_eq!(merged, [header("000801", "Last2"), header("000802", "Other")]);
    }

    fn minimal_options() -> Options {
        Options {
            source_game: String::new(),
            target_game: String::new(),
            material_type_targets: Default::default(),
            ground: Default::default(),
            source_plugin_path: String::new(),
            source_handle_id: 1,
            fo76_data_dir: String::new(),
            source_extracted_dir: String::new(),
            btd_path: String::new(),
            output_authoring_dir: String::new(),
            plugin_name: "Test.esp".to_owned(),
            worldspace_editor_id: "TestWorld".to_owned(),
            world_form_id: 0,
            first_cell_form_id: 0,
            resample_mode: "sample4".to_owned(),
            debug_output_dir: String::new(),
            emit_textures: true,
            write_materials: true,
            export_heightmap: false,
            debug_flat_land: false,
            preserve_source_ids: true,
            reserved_object_ids: Vec::new(),
            source_worldspace_authoring_dir: String::new(),
            source_worldspace_terrain_ids_json: String::new(),
            heightmap_output_path: String::new(),
            btd4_output_path: String::new(),
            water_manifest_path: String::new(),
            populate_grass_assets: true,
            convert_grass_assets: true,
            record_output_mode: RecordOutputMode::AuthoringDir,
            target_handle_id: None,
            target_cell_editor_ids: Vec::new(),
            target_record_reuse: Vec::new(),
            conversion_workers: None,
            land_skip_ground_cover_variants: false,
            reuse_existing_textures: false,
            fresh_id_window: None,
            keyed_ids: None,
            source_textures_dir: String::new(),
        }
    }

    #[test]
    fn gcvr_supports_ltex_uses_normalized_land_texture_refs() {
        let mut cache = BTreeMap::from([(
            "SeventySix.esm:081263".to_owned(),
            BTreeSet::from(["SeventySix.esm:00E559".to_owned()]),
        )]);

        assert!(
            gcvr_supports_ltex(
                0,
                "081263:SeventySix.esm",
                "00E559:SeventySix.esm",
                &mut cache
            )
            .unwrap()
        );
        assert!(
            !gcvr_supports_ltex(
                0,
                "081263:SeventySix.esm",
                "00D677:SeventySix.esm",
                &mut cache
            )
            .unwrap()
        );
    }
}
