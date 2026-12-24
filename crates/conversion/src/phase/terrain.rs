//! Phase `convert_terrain`: dispatches terrain conversion by source game.
//!
//! - "fo76" / "starfield": routes through `terrain_textures::run` (two-pass manifest flow) so TXST/LTEX/GRAS records are
//!   emitted. `fo76_data_dir` is the source game's Data dir with archives.
//! - "fnv" / "fo3" / "skyrimse": skipped; the record translation pass emits full-plugin LAND.
//!
//! Params shape (JSON object in PhaseCtx::params). Starfield also takes `{"worldspaces": [params, ...]}` and builds
//! those worldspaces on the run's workers.
//! ```json
//! {
//!   "source_game":             "fo76",
//!   "fo76_data_dir":           "/path/to/fo76/Data",
//!   "source_extracted_dir":    "/path/to/extracted/fo76",
//!   "btd_path":                "/path/to/Appalachia.btd",
//!   "output_authoring_dir":    "/path/to/yaml",
//!   "plugin_name":             "B21_Appalachia.esp",
//!   "worldspace_editor_id":    "Appalachia",
//!   "resample_mode":           "sample4",
//!   "emit_textures":           false,
//!   "export_heightmap":        false,
//!   "preserve_source_ids":     true,
//!   "debug_output_dir":        "/path/to/debug/terrain",
//!   "water_manifest_path":     "",
//!   "source_worldspace_authoring_dir": "",
//!   "heightmap_output_path":   ""
//! }
//! ```

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperState};
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;
use std::collections::{BTreeMap, HashMap};
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};
use std::sync::{Arc, Mutex};
use conv_core::converter_ids::{ConverterIds, ConverterKey};

pub struct ConvertTerrainPhase;

impl Phase for ConvertTerrainPhase {
    fn name(&self) -> &'static str {
        "convert_terrain"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let source_game = ctx.run.source.as_str();

        match source_game {
            "fo76" => run_btd_terrain(ctx),
            "starfield" => run_starfield_worldspaces(ctx),
            "fnv" | "fo3" | "skyrimse" => {
                let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
                    phase: "convert_terrain",
                    level: crate::phase::LogLevel::Info,
                    message: format!(
                        "convert_terrain: {} LAND is emitted by Rust translate_records",
                        source_game
                    ),
                });
                Ok(PhaseReport::default())
            }
            other => {
                let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
                    phase: "convert_terrain",
                    level: crate::phase::LogLevel::Warn,
                    message: format!(
                        "convert_terrain: source game '{other}' is not supported in native phase"
                    ),
                });
                Ok(PhaseReport::default())
            }
        }
    }
}

fn terrain_options(ctx: &PhaseCtx<'_>, params: &serde_json::Value) -> Result<crate::terrain_textures::Options, PhaseError> {
    for legacy_key in ["source_handle_id", "target_handle_id", "record_output_mode"] {
        if params.get(legacy_key).is_some() {
            return Err(PhaseError::BadParams(format!(
                "convert_terrain: legacy parameter is not supported: {legacy_key}"
            )));
        }
    }
    let mut opts: crate::terrain_textures::Options = serde_json::from_value(params.clone())
        .map_err(|e| PhaseError::BadParams(format!("convert_terrain params: {e}")))?;
    opts.source_game = ctx.run.source.as_str().to_owned();
    opts.target_game = ctx.run.target.as_str().to_owned();
    if opts.source_extracted_dir.trim().is_empty() {
        if !ctx.source_extracted_dir.as_os_str().is_empty() {
            opts.source_extracted_dir = ctx.source_extracted_dir.to_string_lossy().into_owned();
        } else if let Some(source_extracted_dir) = ctx.run.config.source_extracted_dir.as_deref() {
            opts.source_extracted_dir = source_extracted_dir.to_string_lossy().into_owned();
        }
    }
    opts.source_handle_id = ctx
        .run
        .require_source_handle()
        .map_err(|error| PhaseError::BadParams(format!("convert_terrain: {error}")))?;
    opts.record_output_mode = crate::terrain_textures::RecordOutputMode::TargetHandle;
    opts.target_handle_id = Some(ctx.run.target_handle_id);
    // Bound the terrain texture remix pool to --workers so it does not add an unbounded rayon pool.
    if opts.conversion_workers.is_none() {
        opts.conversion_workers = ctx.run.config.conversion_workers;
    }

    if opts.btd_path.is_empty() {
        return Err(PhaseError::BadParams(format!(
            "convert_terrain: btd_path is required for {} source",
            opts.source_game
        )));
    }

    if opts.debug_output_dir.is_empty() {
        opts.debug_output_dir = ctx
            .mod_path
            .join("debug")
            .join("terrain")
            .to_string_lossy()
            .into_owned();
    }
    Ok(opts)
}

fn log_timing(ctx: &PhaseCtx<'_>, step: &str, elapsed_seconds: f64, fields: (&str, serde_json::Value)) {
    ctx.run.event_tx.timing(format!("convert_terrain:{step}"), elapsed_seconds, vec![
        ("parent".into(), serde_json::json!("convert_terrain")),
        (fields.0.into(), fields.1),
    ]);
}

/// The worldspaces of `params.worldspaces` (each one a [`run_btd_terrain`] params object), or the one `params` describes.
/// Their source-grid coordinates are not in the FO4 frame, so the source's terrain ids are never collected.
/// The id scan, the reservation and the plugin's index rebuild each cost about the same for one worldspace as for many.
fn run_starfield_worldspaces(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    use esp_authoring_core::plugin_runtime::{
        plugin_handle_record_form_keys_by_signature_no_py, plugin_handle_set_worldspace_subrecords_no_py, plugin_handle_worldspaces_by_editor_id_no_py,
    };
    let setup_started = std::time::Instant::now();
    let target = ctx.run.target_handle_id;
    let params = ctx.params.get("worldspaces").and_then(serde_json::Value::as_array).map_or(std::slice::from_ref(ctx.params), Vec::as_slice);
    let options = params.iter().map(|params| terrain_options(ctx, params)).collect::<Result<Vec<_>, _>>()?;
    let material_targets = match (ctx.run.mapper_state.as_ref(), options.first()) {
        (Some(state), Some(first)) => {
            let materials = plugin_handle_record_form_keys_by_signature_no_py(first.source_handle_id, "MATT")
                .map_err(|e| PhaseError::Internal(format!("convert_terrain: source MATT list: {e}")))?;
            material_type_targets(&materials, state, &ctx.run.interner)
        }
        _ => BTreeMap::new(),
    };
    let mut grounds = starfield_grounds(ctx.run.source_handle())?;
    let world_error = |step: &str, e: esp_authoring_core::error::EspError| PhaseError::Internal(format!("convert_terrain: WRLD {step}: {e}"));
    let names: Vec<&str> = options.iter().map(|opts| opts.worldspace_editor_id.as_str()).collect();
    let translated = plugin_handle_worldspaces_by_editor_id_no_py(target, &names).map_err(|e| world_error("lookup", e))?;
    let mut worlds = Vec::new();
    let mut translated_fields = Vec::new();
    for (mut opts, translated) in options.into_iter().zip(translated) {
        let Some((raw_form_id, subrecords)) = translated else {
            log_terrain_debug(ctx, format!("convert_terrain: skipped {} because no translated target WRLD exists", opts.worldspace_editor_id));
            continue;
        };
        opts.world_form_id = raw_form_id & 0x00FF_FFFF;
        opts.first_cell_form_id = 0;
        opts.material_type_targets = material_targets.clone();
        opts.ground = grounds.remove(&opts.worldspace_editor_id.to_ascii_lowercase()).unwrap_or_default();
        translated_fields.push(subrecords);
        worlds.push(opts);
    }
    if worlds.is_empty() {
        return Ok(PhaseReport::default());
    }
    let count = serde_json::json!(worlds.len());
    let names: Vec<String> = worlds.iter().map(|opts| opts.worldspace_editor_id.clone()).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();

    let (window, mapper_held) = fresh_id_window(ctx.run);
    let reserved = target_used_object_ids(&mut ctx.run.terrain_shared.used_object_ids, target)
        .map_err(|e| PhaseError::Internal(format!("terrain reserved ID scan failed: {e}")))?;
    // Handed over, not copied: a Starfield run holds over a million keyed ids by now.
    let plugin = ctx.run.config.output_plugin_name.clone();
    let ids = ctx.run.converter_ids_mut().map_or_else(|| ConverterIds::shipped(&plugin), std::mem::take);
    let resolver = Arc::new(TerrainKeyedIds { ids: Mutex::new(ids), plugin });
    let mut planner = terrain_native::authoring_emit::TerrainIdPlanner::new(
        reserved.into_iter().chain(mapper_held),
        Some(window),
        Some(terrain_native::authoring_emit::KeyedIds(resolver.clone())),
    );
    log_timing(ctx, "setup", setup_started.elapsed().as_secs_f64(), ("worldspaces", count.clone()));

    let event_tx = ctx.run.event_tx.clone();
    let report = crate::terrain_textures::run_worldspace_batch(worlds, &mut planner, target, &mut ctx.run.terrain_shared.resolver, &mut |message| {
        let _ = event_tx.try_send(crate::phase::PhaseEvent::Log { phase: "convert_terrain", level: crate::phase::LogLevel::Info, message });
    });
    let ids = std::mem::take(&mut *resolver.ids.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    if let Some(run_ids) = ctx.run.converter_ids_mut() {
        *run_ids = ids;
    }
    let report = report.map_err(|e| PhaseError::Internal(format!("terrain conversion failed: {e}")))?;
    for row in &report.timings {
        log_timing(ctx, &row.name, row.elapsed_seconds, ("worldspaces", count.clone()));
    }

    let restore_started = std::time::Instant::now();
    let written = plugin_handle_worldspaces_by_editor_id_no_py(target, &names).map_err(|e| world_error("read", e))?;
    let restored = translated_fields
        .into_iter()
        .zip(written)
        .filter(|(translated, _)| !translated.is_empty())
        .filter_map(|(translated, written)| written.map(|(raw_form_id, terrain)| (raw_form_id, restore_translated_world_fields(translated, terrain))))
        .collect();
    plugin_handle_set_worldspace_subrecords_no_py(target, restored).map_err(|e| world_error("restore", e))?;
    log_timing(ctx, "restore_worlds", restore_started.elapsed().as_secs_f64(), ("worldspaces", count.clone()));

    let reserve_started = std::time::Instant::now();
    reserve_target_object_ids_in_mapper(ctx)?;
    log_timing(ctx, "reserve_ids", reserve_started.elapsed().as_secs_f64(), ("worldspaces", count));
    ctx.run.terrain_texture_jobs.extend(report.terrain_texture_jobs);
    Ok(terrain_phase_report(true, report.records_imported, report.cells_written, report.dropped_texture_layers))
}

/// Every source world's biome ground, by lowercase EditorID. Empty when the source has no file (a test's in-memory plugin).
fn starfield_grounds(source_handle: Option<u64>) -> Result<HashMap<String, conv_rules_starfield::biomes::Ground>, PhaseError> {
    let Some(path) = source_handle.and_then(regen_taps::write::handle_file_path) else { return Ok(HashMap::new()) };
    let source = conv_core::plugin::Plugin::open(std::path::Path::new(&path)).map_err(|e| PhaseError::Internal(format!("convert_terrain: {path}: {e}")))?;
    let biomes = conv_rules_starfield::biomes::Biomes::read(&source);
    let worlds = source.form_ids(b"WRLD").iter().filter_map(|&id| source.read(id));
    Ok(worlds
        .filter_map(|world| {
            let editor_id = String::from_utf8_lossy(world.first(b"EDID")?.split(|&b| b == 0).next()?).to_ascii_lowercase();
            Some((editor_id, biomes.ground(&world)))
        })
        .collect())
}

/// The window fresh terrain ids come from, top-down, and the ids the run's mapper holds that the target does not show yet
/// (graft reservations and leases). Every id the mapper allocated sits above its cursor.
fn fresh_id_window(run: &crate::run::ConversionRun) -> ((u32, u32), Vec<u32>) {
    match run.mapper_state.as_ref() {
        Some(state) => (
            (state.next_object_id, state.floor()),
            state.reserved_generated_object_ids.iter().chain(&state.leased_object_ids).copied().collect(),
        ),
        None => {
            let output = &run.config.output_plugin_name;
            let top = conv_core::converter_ids::Registry::shipped(output).cursor_start(output);
            ((top, run.config.generated_object_id_floor), Vec::new())
        }
    }
}

fn run_btd_terrain(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    let mut opts = terrain_options(ctx, ctx.params)?;
    let setup_started = std::time::Instant::now();
    let world_timing = |ctx: &PhaseCtx<'_>, step: &str, world: &str, started: std::time::Instant| {
        ctx.run.event_tx.timing(format!("convert_terrain:{step}"), started.elapsed().as_secs_f64(), vec![
            ("parent".into(), serde_json::json!("convert_terrain")),
            ("worldspace".into(), serde_json::json!(world)),
        ]);
    };
    let target_handle_mode =
        opts.record_output_mode == crate::terrain_textures::RecordOutputMode::TargetHandle;
    let mut translated_world = None;
    let mut keyed_resolver = None;
    if target_handle_mode {
        log_terrain_debug(
            ctx,
            format!(
                "convert_terrain: target-handle setup start source_worldspace_authoring_dir_empty={} terrain_ids_json_empty={}",
                opts.source_worldspace_authoring_dir.trim().is_empty(),
                opts.source_worldspace_terrain_ids_json.trim().is_empty()
            ),
        );
        if should_collect_source_terrain_ids(&opts) {
            log_terrain_debug(
                ctx,
                "convert_terrain: collecting source terrain ids from source handle",
            );
            opts.source_worldspace_terrain_ids_json =
                esp_authoring_core::plugin_runtime::plugin_handle_collect_worldspace_terrain_ids_json(
                    opts.source_handle_id,
                    &opts.worldspace_editor_id,
                    0,
                    0,
                    -1,
                    -1,
                )
                .map_err(|e| {
                    PhaseError::Internal(format!("terrain source ID collection failed: {e}"))
                })?;
            log_terrain_debug(
                ctx,
                format!(
                    "convert_terrain: collected source terrain ids json bytes={}",
                    opts.source_worldspace_terrain_ids_json.len()
                ),
            );
        }
        if ctx.run.source.as_str() == "fo76" && ctx.run.target.as_str() == "fo4" {
            opts.target_cell_editor_ids = ctx
                .run
                .config
                .target_record_preflight
                .iter()
                .filter(|row| row.signature.eq_ignore_ascii_case("CELL"))
                .map(|row| row.editor_id.clone())
                .collect();
            opts.target_record_reuse = ctx
                .run
                .config
                .target_record_preflight
                .iter()
                .filter(|row| row.signature.eq_ignore_ascii_case("GRAS"))
                .map(
                    |row| crate::terrain_textures::options::TargetRecordReuseRef {
                        editor_id: row.editor_id.clone(),
                        signature: row.signature.clone(),
                        form_key: row.form_key.clone(),
                    },
                )
                .collect();
            log_terrain_debug(
                ctx,
                format!(
                    "convert_terrain: target preflight cells={} grass_reuse={}",
                    opts.target_cell_editor_ids.len(),
                    opts.target_record_reuse.len()
                ),
            );
        }
        log_terrain_debug(ctx, "convert_terrain: looking up target WRLD");
        let target_world_form_id =
            esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(
                ctx.run.target_handle_id,
                "WRLD",
                &opts.worldspace_editor_id,
            )
            .map_err(|e| PhaseError::Internal(format!("terrain WRLD lookup failed: {e}")))?;

        let (window, mapper_held) = fresh_id_window(ctx.run);
        opts.fresh_id_window = Some(window);
        let output_plugin = ctx.run.config.output_plugin_name.clone();
        let ids = ctx.run.converter_ids_mut().map_or_else(|| ConverterIds::shipped(&output_plugin), |ids| ids.clone());
        let resolver = Arc::new(TerrainKeyedIds { ids: Mutex::new(ids), plugin: output_plugin });
        opts.keyed_ids = Some(terrain_native::authoring_emit::KeyedIds(resolver.clone()));
        keyed_resolver = Some(resolver);
        opts.world_form_id = 0;
        opts.first_cell_form_id = 0;
        if let Some(world_form_id) = target_world_form_id {
            translated_world = world_subrecords(ctx.run.target_handle_id, world_form_id)?
                .map(|subrecords| (world_form_id, subrecords));
            opts.world_form_id = world_form_id;
        }
        log_terrain_debug(ctx, "convert_terrain: scanning target used object ids");
        let scan_started = std::time::Instant::now();
        opts.reserved_object_ids = target_used_object_ids(
            &mut ctx.run.terrain_shared.used_object_ids,
            ctx.run.target_handle_id,
        )
        .map_err(|e| PhaseError::Internal(format!("terrain reserved ID scan failed: {e}")))?;
        opts.reserved_object_ids.extend(mapper_held);
        world_timing(ctx, "used_id_scan", &opts.worldspace_editor_id, scan_started);
        log_terrain_debug(
            ctx,
            format!(
                "convert_terrain: target used object ids={} window={:06X}..{:06X}",
                opts.reserved_object_ids.len(),
                window.1,
                window.0
            ),
        );
    }
    let worldspace = opts.worldspace_editor_id.clone();
    world_timing(ctx, "setup", &worldspace, setup_started);
    let textures_started = std::time::Instant::now();
    log_terrain_debug(ctx, "convert_terrain: terrain_textures::run start");
    let event_tx = ctx.run.event_tx.clone();
    let report = crate::terrain_textures::run_with_shared_resolver(
        opts,
        &mut ctx.run.terrain_shared.resolver,
        |message| {
            let _ = event_tx.try_send(crate::phase::PhaseEvent::Log {
                phase: "convert_terrain",
                level: crate::phase::LogLevel::Info,
                message,
            });
        },
    )
    .map_err(|e| PhaseError::Internal(format!("terrain conversion failed: {e}")))?;
    if let Some(resolver) = keyed_resolver {
        let resolved = resolver.ids.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).resolved().to_vec();
        if let Some(ids) = ctx.run.converter_ids_mut() {
            ids.absorb(resolved).map_err(PhaseError::Internal)?;
        }
    }
    log_terrain_debug(ctx, "convert_terrain: terrain_textures::run done");
    world_timing(ctx, "terrain_textures", &worldspace, textures_started);

    if target_handle_mode {
        let reserve_started = std::time::Instant::now();
        reserve_target_object_ids_in_mapper(ctx)?;
        world_timing(ctx, "reserve_ids", &worldspace, reserve_started);
    }

    // Surface per-step terrain timing in the main conversion log; a later run can clobber the debug/terrain timing JSON.
    if !report.timings.is_empty() {
        let mut rows: Vec<_> = report.timings.iter().collect();
        rows.sort_by(|a, b| b.elapsed_seconds.total_cmp(&a.elapsed_seconds));
        let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
            phase: "convert_terrain",
            level: crate::phase::LogLevel::Info,
            message: format!(
                "convert_terrain timing breakdown (worldspace={worldspace}, steps={}):",
                rows.len()
            ),
        });
        for row in rows {
            let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
                phase: "convert_terrain",
                level: crate::phase::LogLevel::Info,
                message: format!(
                    "  terrain_timing {} = {:.3}s",
                    row.name, row.elapsed_seconds
                ),
            });
        }
    }

    if let Some((world_form_id, translated)) = translated_world {
        let handle = ctx.run.target_handle_id;
        if let Some(terrain) = world_subrecords(handle, world_form_id)? {
            esp_authoring_core::plugin_runtime::plugin_handle_set_record_subrecords_no_py(
                handle,
                own_raw_form_id(handle, world_form_id)?,
                restore_translated_world_fields(translated, terrain),
            )
            .map_err(|e| PhaseError::Internal(format!("convert_terrain: WRLD restore: {e}")))?;
        }
    }

    if !report.terrain_texture_jobs.is_empty() {
        ctx.run
            .terrain_texture_jobs
            .extend(report.terrain_texture_jobs.iter().cloned());
    }

    Ok(terrain_phase_report(
        target_handle_mode,
        report.records_imported,
        report.cells_written,
        report.dropped_texture_layers,
    ))
}

type Subrecords = Vec<(String, Vec<u8>, Option<String>)>;

fn own_raw_form_id(handle: u64, object_id: u32) -> Result<u32, PhaseError> {
    let store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
        .lock()
        .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let slot = store
        .get(&handle)
        .ok_or_else(|| PhaseError::Internal(format!("unknown target plugin handle: {handle}")))?;
    Ok(((slot.parsed.header.masters.len() as u32) << 24) | (object_id & 0x00FF_FFFF))
}

fn world_subrecords(handle: u64, object_id: u32) -> Result<Option<Subrecords>, PhaseError> {
    esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(
        handle,
        own_raw_form_id(handle, object_id)?,
    )
    .map(|subrecords| subrecords.filter(|subrecords| !subrecords.is_empty()))
    .map_err(|e| PhaseError::Internal(format!("convert_terrain: WRLD read: {e}")))
}

/// Terrain writes the worldspace again with only its own geometry fields: written whole, it replaced the translated record and
/// Starfield worlds lost their name, location, climate, water and music. The translated record keeps its order and every other field.
fn restore_translated_world_fields(translated: Subrecords, terrain: Subrecords) -> Subrecords {
    let written = |signature: &str| terrain.iter().any(|(own, _, _)| own == signature);
    let mut merged = Subrecords::with_capacity(translated.len() + terrain.len());
    let mut placed = std::collections::HashSet::new();
    for field in translated {
        if !written(&field.0) {
            merged.push(field);
        } else if placed.insert(field.0.clone()) {
            merged.extend(terrain.iter().filter(|(own, _, _)| *own == field.0).cloned());
        }
    }
    merged.extend(terrain.iter().filter(|(own, _, _)| !placed.contains(own)).cloned());
    merged
}

fn log_terrain_debug(ctx: &PhaseCtx<'_>, message: impl Into<String>) {
    let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
        phase: "convert_terrain",
        level: crate::phase::LogLevel::Info,
        message: message.into(),
    });
}

fn should_collect_source_terrain_ids(opts: &crate::terrain_textures::Options) -> bool {
    opts.preserve_source_ids
        && opts.source_worldspace_authoring_dir.trim().is_empty()
        && opts.source_worldspace_terrain_ids_json.trim().is_empty()
}

/// Starfield adds MATTs FO4 does not have: a terrain LTEX must name the plugin each one converted into.
fn material_type_targets(form_keys: &[String], state: &MapperState, interner: &StringInterner) -> BTreeMap<String, (String, String)> {
    form_keys
        .iter()
        .filter_map(|key| {
            let (plugin, object_id) = key.rsplit_once(':')?;
            let local = u32::from_str_radix(object_id, 16).ok()?;
            let target = state.source_to_target.get(&FormKey { local, plugin: interner.get(plugin)? })?;
            Some((object_id.to_owned(), (interner.resolve(target.plugin)?.to_owned(), format!("{:06X}", target.local))))
        })
        .collect()
}

/// Terrain allocates its own CELL/LAND ids outside the mapper, so without this later mapper allocations reuse them and the
/// output carries duplicate FormIDs that crash the CK.
fn reserve_target_object_ids_in_mapper(ctx: &mut PhaseCtx<'_>) -> Result<(), PhaseError> {
    let run = &mut *ctx.run;
    let Some(state) = run.mapper_state.as_mut() else {
        return Ok(());
    };
    let target_ids = target_used_object_ids(&mut run.terrain_shared.used_object_ids, run.target_handle_id)
        .map_err(|e| PhaseError::Internal(format!("terrain ID reservation failed: {e}")))?;
    let shared = &mut run.terrain_shared;
    // Leasing is the only way an id leaves `used_object_ids`; with no new lease only the ids added since need hashing.
    let previous = shared
        .mapper_reserved
        .take()
        .filter(|(leased, _)| *leased == state.leased_object_ids.len())
        .map(|(_, ids)| ids)
        .unwrap_or_default();
    let added: Vec<u32> = sorted_difference(&target_ids, &previous).collect();
    FormKeyMapper::from_state(state, &run.interner).reserve_object_ids(added);
    shared.mapper_reserved = Some((state.leased_object_ids.len(), target_ids));
    Ok(())
}

/// Ids in sorted `ids` that are not in sorted `minus`.
fn sorted_difference<'a>(ids: &'a [u32], minus: &'a [u32]) -> impl Iterator<Item = u32> + 'a {
    let mut minus = minus.iter().copied().peekable();
    ids.iter().copied().filter(move |id| {
        while minus.next_if(|other| other < id).is_some() {}
        minus.peek() != Some(id)
    })
}

/// The run's converter ids for the terrain planner: it resolves keys on a copy that the phase absorbs afterwards.
struct TerrainKeyedIds {
    ids: Mutex<ConverterIds>,
    plugin: String,
}

impl terrain_native::authoring_emit::KeyedIdResolver for TerrainKeyedIds {
    fn resolve(&self, kind: &str, identity: &str, taken: &dyn Fn(u32) -> bool, fresh: &mut dyn FnMut() -> Option<u32>) -> Result<u32, String> {
        let key = ConverterKey::new(kind, identity);
        self.ids.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).resolve(&key, &self.plugin, taken, fresh)
    }
}

#[derive(Default)]
pub struct TerrainRunShared {
    pub(crate) resolver: Option<Arc<crate::terrain_textures::ba2_resolver::Ba2Resolver>>,
    /// The target's last used-object-id scan and the fingerprint it was taken at. Each worldspace scans after its
    /// import and the next one scans before its own; the fingerprint proves nothing changed in between.
    used_object_ids: Option<((u64, u64), Vec<u32>)>,
    /// The mapper's leased-id count and the sorted target ids at the last reservation.
    mapper_reserved: Option<(usize, Vec<u32>)>,
}

/// `plugin_handle_used_object_ids_no_py`, reusing `cache` while the target's records are unchanged.
fn target_used_object_ids(cache: &mut Option<((u64, u64), Vec<u32>)>, target_handle_id: u64) -> Result<Vec<u32>, String> {
    use esp_authoring_core::plugin_runtime::{plugin_handle_object_id_fingerprint_no_py, plugin_handle_used_object_ids_no_py};
    let fingerprint = plugin_handle_object_id_fingerprint_no_py(target_handle_id)?;
    if let Some((cached_fingerprint, ids)) = cache.as_ref() {
        if *cached_fingerprint == fingerprint {
            return Ok(ids.clone());
        }
    }
    let ids = plugin_handle_used_object_ids_no_py(target_handle_id)?;
    *cache = Some((fingerprint, ids.clone()));
    Ok(ids)
}

fn terrain_phase_report(
    target_handle_mode: bool,
    imported_count: u32,
    cells_written: u32,
    dropped_texture_layers: u32,
) -> PhaseReport {
    PhaseReport {
        records_added: if target_handle_mode {
            imported_count
        } else {
            cells_written
        },
        warnings: dropped_texture_layers,
        ..PhaseReport::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_world_record_keeps_the_translated_fields_it_does_not_write() {
        let fields = |rows: &[(&str, u8)]| -> Subrecords {
            rows.iter().map(|(signature, value)| (signature.to_string(), vec![*value], None)).collect()
        };
        let translated = fields(&[("EDID", 1), ("FULL", 2), ("XLCN", 3), ("CNAM", 4), ("NAMA", 5), ("DATA", 6), ("NAM0", 7), ("NAM9", 8), ("ZNAM", 9)]);
        let terrain = fields(&[("EDID", 1), ("NAMA", 50), ("DATA", 60), ("NAM0", 70), ("NAM9", 80), ("XTRA", 90)]);
        let merged = restore_translated_world_fields(translated, terrain);
        assert_eq!(
            merged,
            fields(&[("EDID", 1), ("FULL", 2), ("XLCN", 3), ("CNAM", 4), ("NAMA", 50), ("DATA", 60), ("NAM0", 70), ("NAM9", 80), ("ZNAM", 9), ("XTRA", 90)])
        );
    }

    /// Five worldspaces of different sizes, two of them without a translated WRLD. Returns the saved target plugin, the run's
    /// converter ids and the ids its mapper reserved.
    fn convert_worldspaces(terrain_dir: &std::path::Path, workers: usize, batch: usize) -> (Vec<u8>, String, Vec<u32>) {
        use crate::phase::{DispatchParams, PhaseId};
        use esp_authoring_core::plugin_runtime::{plugin_handle_new_no_py, plugin_handle_replace_authoring_record_values, plugin_handle_to_bytes_native};
        let worlds = ["Alpha", "Bravo", "Cut", "Delta", "Echo"];
        let source = plugin_handle_new_no_py("Starfield.esm", Some("starfield"));
        let target = plugin_handle_new_no_py("Starfield.esm", Some("fo4"));
        let records: Vec<_> = worlds
            .iter()
            .enumerate()
            .filter(|(_, world)| !matches!(**world, "Cut" | "Echo"))
            .map(|(index, world)| {
                let hex: String = world.bytes().chain([0]).map(|byte| format!("{byte:02X}")).collect();
                serde_json::json!({
                    "signature": "WRLD", "form_id": format!("{:06X}:Starfield.esm", 0x900 + index), "eid": world, "form_version": 131,
                    "subrecords": [{"signature": "EDID", "data_hex": hex}, {"signature": "DATA", "data_hex": "01"}, {"signature": "ZNAM", "data_hex": format!("0{index}000000")}],
                })
            })
            .collect();
        plugin_handle_replace_authoring_record_values(target, &records).unwrap();
        let owned = crate::run::create_run(crate::run::RunParams {
            source: crate::game::Game::Starfield,
            target: crate::game::Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: crate::run::RunConfig { output_plugin_name: "Starfield.esm".into(), conversion_workers: Some(workers), ..Default::default() },
        })
        .unwrap();
        let options = conv_legacy_model::formkey_mapper::MapperOptions { output_plugin_name: "Starfield.esm".into(), generated_object_id_floor: 0x60_0000, ..Default::default() };
        owned.run.lock().unwrap().mapper_state = Some(MapperState::new([], options));
        let params: Vec<_> = worlds
            .iter()
            .map(|world| {
                serde_json::json!({
                    "source_game": "starfield", "fo76_data_dir": "", "btd_path": terrain_dir.join(format!("{world}.btd")),
                    "output_authoring_dir": "", "plugin_name": "Starfield.esm", "worldspace_editor_id": world.to_lowercase(),
                    "resample_mode": "lanczos", "emit_textures": false, "debug_output_dir": terrain_dir.join(format!("{workers}_{batch}/{world}")),
                })
            })
            .collect();
        for worldspaces in params.chunks(batch) {
            let dispatch = DispatchParams {
                mod_path: terrain_dir.to_path_buf(),
                source_extracted_dir: Default::default(),
                target_extracted_dir: None,
                target_data_dir: None,
                params: serde_json::json!({"worldspaces": worldspaces}),
            };
            crate::api::run::run_phase(&owned, PhaseId::ConvertTerrain, dispatch).unwrap();
        }
        let run = owned.run.lock().unwrap();
        let state = run.mapper_state.as_ref().unwrap();
        let mut reserved: Vec<u32> = state.used_object_ids.iter().copied().collect();
        reserved.sort_unstable();
        (plugin_handle_to_bytes_native(run.target_handle_id).unwrap(), state.converter_ids.run_text(), reserved)
    }

    #[test]
    fn starfield_worldspaces_convert_the_same_on_any_worker_count_and_batch_size() {
        use terrain_native::btd_write::{BtdWriteCell, BtdWriteInput, write_starfield_btd};
        let dir = tempfile::tempdir().unwrap();
        for (index, world) in ["Alpha", "Bravo", "Cut", "Delta", "Echo"].into_iter().enumerate() {
            let size = 2 + index as i32 % 3;
            let cells = (0..size * size)
                .map(|cell| BtdWriteCell {
                    cell_x: cell % size - (size >> 1),
                    cell_y: cell / size - (size >> 1),
                    heights: (0..128 * 128).map(|i| (index + 1) as f32 * ((i % 128) as f32 * 0.1 + (i / 128) as f32 * 0.05)).collect(),
                    quad_layers: [[0, 1, 0xFF, 0xFF, 0xFF, 0xFF]; 4],
                    quad_alphas: (0..128 * 128).map(|i| (i % 8) as u16).collect(),
                })
                .collect();
            let input = BtdWriteInput { cells_x: size as u32, cells_y: size as u32, ltex_form_ids: vec![0x1234, 0x5678], cells };
            write_starfield_btd(&dir.path().join(format!("{world}.btd")), &input).unwrap();
        }
        let one_by_one = convert_worldspaces(dir.path(), 1, 1);
        assert!(one_by_one.1.contains("LAND|delta|") && !one_by_one.1.contains("LAND|cut|"), "{}", one_by_one.1);
        assert!(one_by_one.0.windows(4).any(|sig| sig == b"ZNAM"), "a translated WRLD keeps its own fields");
        assert!(one_by_one.0.windows(4).any(|sig| sig == b"VHGT"));
        for (workers, batch) in [(1, 5), (16, 5), (16, 2)] {
            assert!(convert_worldspaces(dir.path(), workers, batch) == one_by_one, "{workers} worker(s), batches of {batch}");
        }
    }

    #[test]
    fn material_types_name_the_plugin_they_converted_into() {
        let interner = StringInterner::new();
        let mut state = MapperState::new([], Default::default());
        let key = |plugin: &str, local| FormKey { local, plugin: interner.intern(plugin) };
        state.source_to_target.insert(key("Starfield.esm", 0x2F0A48), key("Starfield.esm", 0x2F0A48));
        state.source_to_target.insert(key("Starfield.esm", 0x012F3E), key("Fallout4.esm", 0x012F3E));
        let forms = ["Starfield.esm:2F0A48", "Starfield.esm:012F3E", "Starfield.esm:300000"].map(str::to_owned);
        let targets = material_type_targets(&forms, &state, &interner);
        assert_eq!(targets["2F0A48"], ("Starfield.esm".to_owned(), "2F0A48".to_owned()));
        assert_eq!(targets["012F3E"], ("Fallout4.esm".to_owned(), "012F3E".to_owned()));
        assert!(!targets.contains_key("300000"), "an unmapped material keeps the shared-id default");
    }

    #[test]
    fn shared_used_object_ids_equal_a_fresh_scan_after_each_worldspace() {
        use esp_authoring_core::plugin_runtime::{
            ParsedRecord, insert_parsed_record_in_slot, plugin_handle_close_native,
            plugin_handle_new_no_py, plugin_handle_store_ref, plugin_handle_used_object_ids_no_py,
        };
        let add_land = |handle: u64, form_id: u32| {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            insert_parsed_record_in_slot(
                store.get_mut(&handle).unwrap(),
                ParsedRecord {
                    signature: "LAND".into(),
                    form_id,
                    flags: 0,
                    version_control: 0,
                    form_version: None,
                    version2: None,
                    subrecords: Vec::new(),
                    raw_payload: None,
                    parse_error: None,
                },
            );
        };
        let target = plugin_handle_new_no_py("Shared.esm", Some("fo4"));
        add_land(target, 0x0000_0900);
        let mut cache = None;
        // Each worldspace: scan before (reserved ids), import, scan after (mapper reservation).
        for world_ids in [[0x0000_0A00, 0x0000_0A01], [0x0000_0B00, 0x0000_0B01]] {
            let before = target_used_object_ids(&mut cache, target).unwrap();
            assert_eq!(before, plugin_handle_used_object_ids_no_py(target).unwrap());
            for id in world_ids {
                add_land(target, id);
            }
            let after = target_used_object_ids(&mut cache, target).unwrap();
            assert_eq!(after, plugin_handle_used_object_ids_no_py(target).unwrap());
            assert!(world_ids.iter().all(|id| after.contains(id)));
        }
        assert!(plugin_handle_close_native(target));
    }

    #[test]
    fn reserving_only_new_target_ids_leaves_the_mapper_as_a_full_reservation() {
        assert_eq!(sorted_difference(&[1, 3, 5, 7, 9], &[0, 3, 4, 9, 12]).collect::<Vec<_>>(), [1, 5, 7]);
        assert_eq!(sorted_difference(&[2, 4], &[]).collect::<Vec<_>>(), [2, 4]);

        let options = || conv_legacy_model::formkey_mapper::MapperOptions {
            output_plugin_name: "Starfield.esm".to_string(),
            ..Default::default()
        };
        let interner = conv_legacy_model::sym::StringInterner::new();
        let worlds: [&[u32]; 3] = [&[0x10, 0x11, 0x20], &[0x10, 0x11, 0x20, 0x21, 0x30], &[0x05, 0x10, 0x11, 0x20, 0x21, 0x30]];
        let mut full = MapperState::new([], options());
        let mut incremental = MapperState::new([], options());
        let mut previous: Option<(usize, Vec<u32>)> = None;
        for (index, world) in worlds.iter().enumerate() {
            if index == 1 {
                // A lease takes an id out of `used_object_ids`; this reservation must put it back.
                for state in [&mut full, &mut incremental] {
                    FormKeyMapper::from_state(state, &interner).lease_allocated_object_ids([0x11]).unwrap();
                }
            }
            FormKeyMapper::from_state(&mut full, &interner).reserve_object_ids(world.iter().copied());
            let reuse = previous.take().filter(|(leased, _)| *leased == incremental.leased_object_ids.len());
            let minus = reuse.map(|(_, ids)| ids).unwrap_or_default();
            FormKeyMapper::from_state(&mut incremental, &interner).reserve_object_ids(sorted_difference(world, &minus));
            previous = Some((incremental.leased_object_ids.len(), world.to_vec()));
            let sorted = |state: &MapperState| state.used_object_ids.iter().copied().collect::<std::collections::BTreeSet<_>>();
            assert_eq!(sorted(&full), sorted(&incremental), "world {index}");
        }
    }

    #[test]
    fn terrain_keys_resolve_once_and_land_in_the_runs_ids() {
        use terrain_native::authoring_emit::KeyedIdResolver;
        let resolver = TerrainKeyedIds { ids: Mutex::new(ConverterIds::default()), plugin: "Terrain.esm".into() };
        let mut next = 0xFF_FFFF;
        let mut fresh = || {
            next -= 1;
            Some(next + 1)
        };
        let land = resolver.resolve("LAND", "appalachia|3|-2", &|_| false, &mut fresh).unwrap();
        let cell = resolver.resolve("CELL.exterior", "appalachia|3|-2", &|_| false, &mut fresh).unwrap();
        assert_ne!(land, cell, "one grid cell, two record kinds, two keys");
        assert_eq!(resolver.resolve("LAND", "appalachia|3|-2", &|_| false, &mut fresh).unwrap(), land, "a key keeps its id");
        let mut ids = ConverterIds::default();
        ids.absorb(resolver.ids.lock().unwrap().resolved().to_vec()).unwrap();
        assert_eq!(ids.resolved().len(), 2);
    }
}
