use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use conversion_native::api::run::collect_lod_closures;
use conversion_native::asset_collection::{self, Options as CollectOptions, collect, resolve_asset};
use conversion_native::source_inventory::SourceAssetInventory;
use esp_authoring_core::plugin_api::{LoadOptions, Plugin};
use serde_json::{Value, json};

use crate::api::LogLevel;
use crate::asset_plan::wave_plan_for;
use crate::model::models::{AssetProvenance, AssetRef, PluginPortOptions, PluginPortRequest};
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::record::setup::legacy_music_track_manifest;
use crate::unified::run_handle::RecordRun;
use crate::unified::timing::record_timing;

/// `inventory` becomes the context's source asset inventory.
pub struct NativeAssets {
    pub assets: Vec<AssetRef>,
    pub inventory: Option<Arc<SourceAssetInventory>>,
}

pub fn has_asset_phases(opts: &PluginPortOptions) -> bool {
    opts.convert_nifs
        || opts.convert_textures
        || opts.convert_materials
        || opts.convert_havok
        || opts.convert_animations
        || opts.copy_sounds
}

fn native_err(err: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(err.to_string())
}

fn elapsed_text(started: Instant) -> String {
    format!("{:.3}s", started.elapsed().as_secs_f64())
}

/// `rust_run` supplies the LOD-convention rows when `synthesize_object_lod` is on.
pub fn collect_assets_native(
    request: &PluginPortRequest,
    source_plugin: &Path,
    ctx: &mut UnifiedCtx,
    rust_run: Option<&RecordRun>,
    runner: &Runner,
) -> UnifiedResult<NativeAssets> {
    let opts = &request.options;
    let mut kinds: Vec<String> = Vec::new();
    for (enabled, kind) in [
        (opts.convert_nifs, "nif"),
        (opts.convert_textures, "texture"),
        (opts.convert_materials, "material"),
        (opts.convert_havok || opts.convert_animations, "behavior"),
        (opts.copy_sounds, "sound"),
    ] {
        if enabled {
            kinds.push(kind.into());
        }
    }
    let signatures = SourceAssetInventory::asset_signatures(kinds.clone());

    if !source_vfs::is_file(&source_plugin) {
        return Err(UnifiedError::Invalid(format!(
            "Native asset collection requires a binary plugin file, got {}",
            source_plugin.display()
        )));
    }
    let raw_started = Instant::now();
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Collecting native asset references: kinds={}",
            if kinds.is_empty() { "all".to_string() } else { kinds.join(",") }
        ),
    );
    let raw_assets = if request.user_mod_assets_only {
        let mut rows = crate::regen::user_mod::folder_asset_rows(&request.user_mod_asset_roots);
        rows.retain(|row| row["asset_type"].as_str().is_some_and(|kind| match kind {
            "behavior" | "animation" => kinds.iter().any(|k| k == "behavior"),
            kind => kinds.iter().any(|k| k == kind),
        }));
        rows
    } else {
        let load = LoadOptions { game: Some(request.source_game.as_str().into()), lazy_compressed: true, ..Default::default() };
        let plugin = Plugin::load(source_plugin, &load).map_err(native_err)?;
        let mut rows = plugin
            .collect_assets(&[], (!kinds.is_empty()).then(|| kinds.clone()), signatures, None)
            .map_err(native_err)?;
        if (kinds.is_empty() || opts.copy_sounds) && request.source_game.legacy_asset_root().is_some() {
            rows.extend(media_set_music_rows(&plugin)?);
        }
        if (kinds.is_empty() || opts.convert_textures) && matches!(request.source_game.as_str(), "fnv" | "fo3") && !request.user_mod {
            rows.extend(crate::regen::user_mod::script_texture_rows(&crate::regen::user_mod::script_texts(source_plugin)));
        }
        if request.user_mod && (kinds.is_empty() || opts.convert_nifs) {
            // Meshes only scripts name (model-swap commands) are in no record, so the walk above never finds them.
            let mut scripts = crate::regen::user_mod::script_texts(source_plugin);
            scripts.extend(request.user_mod_runner_files.iter().map(|file| file.text.clone()));
            rows.extend(crate::regen::user_mod::script_mesh_rows(&scripts));
        }
        // These pairs take textures and materials from the folder, not from records: here that is the mod's own folder.
        if request.user_mod && !wave_plan_for(request.source_game.as_str(), request.target_game.as_str()).textures_from_graph {
            let own = crate::regen::user_mod::folder_asset_rows(&request.user_mod_asset_roots);
            rows.extend(own.into_iter().filter(|row| {
                let kind = row["asset_type"].as_str().unwrap_or_default();
                matches!(kind, "texture" | "material") && (kinds.is_empty() || kinds.iter().any(|k| k == kind))
            }));
        }
        rows
    };
    runner.emit_log(
        LogLevel::Info,
        &format!("Collected native asset references: raw={} elapsed={}", raw_assets.len(), elapsed_text(raw_started)),
    );
    record_timing(
        ctx,
        "collect_assets_native_raw",
        raw_started.elapsed().as_secs_f64(),
        &[("raw", json!(raw_assets.len())), ("kinds", json!(kinds.join(",")))],
    );

    let inventory = Arc::new(SourceAssetInventory::default());
    let assets = resolve_and_expand_native_assets(request, &raw_assets, source_plugin, ctx, rust_run, &inventory, runner)?;
    let keep = ctx.conversion.is_whole_plugin && (opts.convert_textures || opts.convert_materials || opts.convert_havok);
    Ok(NativeAssets { assets, inventory: keep.then_some(inventory) })
}

/// The tracks FNV's media sets name (no schema field marks them as files); its default music types are made from them.
fn media_set_music_rows(plugin: &Plugin) -> UnifiedResult<Vec<Value>> {
    let mut rows = Vec::new();
    for (form_key, _, _, _, raw) in plugin.record_index_rows(Some(&["MSET"]), None).map_err(native_err)? {
        let Some(subrecords) =
            esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(plugin.handle(), raw).map_err(native_err)?
        else {
            continue;
        };
        let subrecords: Vec<(&str, &[u8])> = subrecords.iter().map(|(signature, data, _)| (signature.as_str(), data.as_slice())).collect();
        for (field, path) in conversion_native::fixups::synthesize_legacy_music::media_set_track_paths(&subrecords) {
            rows.push(json!({
                "asset_type": "sound", "source_path": path, "source_form_key": form_key,
                "source_record_signature": "MSET", "source_subrecord_sig": field,
            }));
        }
    }
    Ok(rows)
}

pub fn resolve_and_expand_native_assets(
    request: &PluginPortRequest,
    raw_assets: &[Value],
    source_plugin: &Path,
    ctx: &mut UnifiedCtx,
    rust_run: Option<&RecordRun>,
    inventory: &SourceAssetInventory,
    runner: &Runner,
) -> UnifiedResult<Vec<AssetRef>> {
    let mut options = native_asset_collection_options(request, source_plugin, ctx);
    options.legacy_music_tracks =
        legacy_music_track_manifest(request, ctx)?.into_iter().map(|row| json!(row)).collect();
    if let Some(run) = rust_run.filter(|_| request.options.synthesize_object_lod) {
        let started = Instant::now();
        match collect_lod_closures(run.owned(), &[]) {
            Ok(rows) => options.lod_rows = rows,
            Err(err) => runner.emit_log(LogLevel::Warn, &format!("LOD-convention asset collection skipped: {err}")),
        }
        record_timing(ctx, "collect_assets_lod_convention", started.elapsed().as_secs_f64(), &[]);
    }

    let started = Instant::now();
    let result = collect(inventory, raw_assets, options).map_err(|error| UnifiedError::Native(error.to_string()))?;
    {
        let mut timing = ctx.timing.lock().unwrap_or_else(|e| e.into_inner());
        for event in &result.timings {
            let Some(fields) = event.as_object() else { continue };
            let name = fields.get("name").and_then(Value::as_str).unwrap_or_default();
            let elapsed = fields.get("elapsed_seconds").and_then(Value::as_f64).unwrap_or_default();
            let rest: Vec<(&str, Value)> = fields
                .iter()
                .filter(|(key, _)| *key != "name" && *key != "elapsed_seconds")
                .map(|(key, value)| (key.as_str(), value.clone()))
                .collect();
            timing.record(name, elapsed, &rest);
        }
    }
    for (level, message) in &result.logs {
        let level = match level.as_str() {
            "WARN" => LogLevel::Warn,
            "ERROR" => LogLevel::Error,
            "DEBUG" => LogLevel::Debug,
            _ => LogLevel::Info,
        };
        runner.emit_log(level, message);
    }
    let assets: Vec<AssetRef> = result.assets.into_iter().map(asset_ref_from_collection_item).collect();
    record_timing(
        ctx,
        "collect_assets_native_expansion",
        started.elapsed().as_secs_f64(),
        &[("assets", json!(assets.len()))],
    );
    runner.emit_log(LogLevel::Info, &format!("Source asset inventory: {}", inventory_stats_text(inventory)));
    Ok(assets)
}

// Keys follow the native declaration order.
fn inventory_stats_text(inventory: &SourceAssetInventory) -> String {
    const ORDER: [&str; 10] = [
        "directories",
        "entries",
        "fallback_probes",
        "directory_requests",
        "directory_cache_hits",
        "directory_reads",
        "snapshot_requests",
        "snapshot_hits",
        "snapshot_fallbacks",
        "retained_path_bytes_lower_bound",
    ];
    let stats = inventory.stats();
    let parts: Vec<String> = ORDER
        .iter()
        .filter_map(|key| stats.get(*key).map(|value| format!("'{key}': {value}")))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

fn nonempty(path: &Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    path.clone().filter(|p| !p.as_os_str().is_empty())
}

pub fn native_asset_collection_options(request: &PluginPortRequest, source_plugin: &Path, ctx: &UnifiedCtx) -> CollectOptions {
    let opts = &request.options;
    let conversion = &ctx.conversion;
    CollectOptions {
        source_game: request.source_game.as_str().into(),
        target_game: request.target_game.as_str().into(),
        source_plugin: source_plugin.to_path_buf(),
        source_extracted_dir: nonempty(&ctx.source_extracted_dir),
        source_data_dir: nonempty(&conversion.source_data_dir),
        extracted_dir: nonempty(&ctx.extracted_dir),
        additional_source_asset_roots: conversion.additional_source_asset_roots.clone(),
        output_plugin_name: conversion.output_plugin_name.clone(),
        // A user mod converts its own assets; the sweep would add every base-game NIF.
        full_plugin_nifs: conversion.is_whole_plugin && !request.user_mod,
        user_mod: request.user_mod,
        nifs: opts.convert_nifs,
        sounds: opts.copy_sounds,
        havok: opts.convert_havok || opts.convert_animations,
        textures: opts.convert_textures,
        workers: conversion.conversion_workers.filter(|w| *w > 0).unwrap_or(1),
        source_roots: request.user_mod_asset_roots.clone(),
        ..CollectOptions::default()
    }
}

pub fn asset_ref_from_collection_item(asset: asset_collection::Asset) -> AssetRef {
    let claims = |rows: Vec<Value>| -> Vec<serde_json::Map<String, Value>> {
        rows.into_iter().filter_map(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        }).collect()
    };
    let provenance = asset.provenance.map(|p| AssetProvenance {
        added_by_record_fk: p.added_by_record_fk,
        added_by_record_eid: p.added_by_record_eid,
        added_by_field: p.added_by_field,
        walk_depth: p.walk_depth as u32,
        walker_pass: p.walker_pass,
        added_by_record_sig: p.added_by_record_sig,
    });
    AssetRef {
        asset_type: asset.asset_type,
        source_path: asset.source_path,
        resolved_path: asset.resolved_path,
        resolution_error: asset.resolution_error,
        is_cdb_ref: false,
        provenance,
        force_convert: asset.force_convert,
        force_reason: asset.force_reason,
        output_subpath: asset.output_subpath,
        workshop_wire_point: asset.workshop_wire_point.map(|[x, y, z]| (x, y, z)),
        owner_claims: claims(asset.owner_claims),
        cloth_companion_claims: claims(asset.cloth_companion_claims),
        cloth_companion_errors: asset.cloth_companion_errors,
    }
}

pub fn resolve_native_asset_path(
    request: &PluginPortRequest,
    asset_type: &str,
    source_path: &str,
    source_plugin: &Path,
    ctx: &UnifiedCtx,
    inventory: &SourceAssetInventory,
    source_plugin_names: &[String],
) -> UnifiedResult<(Option<String>, Option<String>)> {
    let options = native_asset_collection_options(request, source_plugin, ctx);
    Ok(resolve_asset(inventory, asset_type, source_path, &options, source_plugin_names))
}
