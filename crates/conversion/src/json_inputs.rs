//! JSON-shaped inputs (run config, sink config, phase dispatch params) parsed into the typed
//! structs the `api` layer takes.

use crate::api::{self, ApiError, ApiResult};
use crate::full_plugin::{AssetPhaseFlags, WarningPolicy};
use conv_legacy_model::ids::SigCode;
use crate::phase::DispatchParams;
use crate::run::{
    LegacyMusicTrackRow, RunConfig, TargetRecordPreflightRow,
};
use serde_json::Value;
use std::path::PathBuf;

fn config_object_from_json(config_json: &str) -> ApiResult<Value> {
    if config_json.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let value: Value = serde_json::from_str(config_json)
        .map_err(|e| ApiError::value(format!("invalid config json: {e}")))?;
    match value {
        Value::Object(_) => Ok(value),
        _ => Err(ApiError::value("config json must be an object")),
    }
}

fn optional_path(config: &Value, key: &str) -> Option<PathBuf> {
    config
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

fn optional_usize(config: &Value, key: &str) -> Option<usize> {
    config
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
}

fn optional_u32(config: &Value, key: &str) -> Option<u32> {
    config
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn bool_from_value(config: &Value, key: &str, default: bool) -> bool {
    config.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn asset_phase_flags_from_value(config: &Value) -> AssetPhaseFlags {
    let Some(phases) = config.get("asset_phases").filter(|value| value.is_object()) else {
        return AssetPhaseFlags::default();
    };
    AssetPhaseFlags {
        terrain: bool_from_value(phases, "terrain", false),
        nifs: bool_from_value(phases, "nifs", false),
        textures: bool_from_value(phases, "textures", false),
        materials: bool_from_value(phases, "materials", false),
        havok: bool_from_value(phases, "havok", false),
        animations: bool_from_value(phases, "animations", false),
        sounds: bool_from_value(phases, "sounds", false),
    }
}

fn target_record_preflight_from_value(config: &Value) -> Vec<TargetRecordPreflightRow> {
    let Some(items) = config
        .get("target_record_preflight")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for item in items {
        if let Some(row) = target_record_preflight_row_from_value(item) {
            rows.push(row);
        }
    }
    rows
}

fn target_record_preflight_row_from_value(item: &Value) -> Option<TargetRecordPreflightRow> {
    if let Some(items) = item.as_array() {
        if items.len() != 3 {
            return None;
        }
        return Some(TargetRecordPreflightRow {
            editor_id: items[0].as_str()?.to_string(),
            signature: items[1].as_str()?.to_string(),
            form_key: items[2].as_str()?.to_string(),
        });
    }
    let object = item.as_object()?;
    Some(TargetRecordPreflightRow {
        editor_id: object.get("editor_id")?.as_str()?.to_string(),
        signature: object.get("signature")?.as_str()?.to_string(),
        form_key: object.get("form_key")?.as_str()?.to_string(),
    })
}

fn string_list_from_value(config: &Value, key: &str) -> Vec<String> {
    config
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect()
}

fn projected_navmesh_offset_from_value(config: &Value) -> [f32; 3] {
    let Some(items) = config
        .get("projected_navmesh_offset")
        .and_then(Value::as_array)
    else {
        return [0.0, 0.0, 0.0];
    };
    if items.len() != 3 {
        return [0.0, 0.0, 0.0];
    }
    [
        items[0].as_f64().unwrap_or(0.0) as f32,
        items[1].as_f64().unwrap_or(0.0) as f32,
        items[2].as_f64().unwrap_or(0.0) as f32,
    ]
}

fn legacy_pack_origins_from_value(
    config: &Value,
) -> ApiResult<Vec<crate::legacy_pack_preflight::LegacyPackOriginRow>> {
    config
        .get("legacy_pack_origins")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .cloned()
        .map(|value| {
            serde_json::from_value(value).map_err(|error| {
                ApiError::value(format!(
                    "invalid legacy_pack_origins row: {error}"
                ))
            })
        })
        .collect()
}

fn legacy_runtime_origins_from_value(
    config: &Value,
) -> ApiResult<Vec<crate::merge_sources::LegacyRuntimeOriginRow>> {
    config
        .get("legacy_runtime_origins")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .cloned()
        .map(|value| {
            serde_json::from_value(value).map_err(|error| {
                ApiError::value(format!(
                    "invalid legacy_runtime_origins row: {error}"
                ))
            })
        })
        .collect()
}

fn legacy_pack_counts_from_value(
    config: &Value,
    key: &str,
) -> ApiResult<Option<crate::legacy_pack_preflight::LegacyPackExpectedCounts>> {
    let Some(value) = config.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    serde_json::from_value(value.clone())
        .map(Some)
        .map_err(|error| ApiError::value(format!("invalid {key}: {error}")))
}

fn legacy_music_tracks_from_value(config: &Value) -> ApiResult<Vec<LegacyMusicTrackRow>> {
    config
        .get("legacy_music_tracks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .cloned()
        .map(|value| {
            serde_json::from_value(value).map_err(|error| {
                ApiError::value(format!(
                    "invalid legacy_music_tracks row: {error}"
                ))
            })
        })
        .collect()
}

pub fn config_from_json(config_json: &str) -> ApiResult<RunConfig> {
    let config = config_object_from_json(config_json)?;
    let strict_mapper = bool_from_value(&config, "strict_mapper", false);
    let use_base_game_assets = bool_from_value(&config, "use_base_game_assets", false);
    let preserve_source_ids = bool_from_value(&config, "preserve_source_ids", false);
    let overwrite_existing = bool_from_value(&config, "overwrite_existing", false);
    let native_assets = bool_from_value(&config, "native_assets", false);
    let replace_fo4_materials = bool_from_value(&config, "replace_fo4_materials", false);
    let frame_power_armor = bool_from_value(&config, "frame_power_armor", false);
    let output_plugin_name = config
        .get("output_plugin_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let is_whole_plugin = bool_from_value(&config, "is_whole_plugin", false);
    let root_sig = config
        .get("root_sig")
        .and_then(Value::as_str)
        .and_then(|s| SigCode::from_str(s).ok());
    let mod_path = optional_path(&config, "mod_path");
    let source_extracted_dir = optional_path(&config, "source_extracted_dir");
    let projected_navmesh_offset = projected_navmesh_offset_from_value(&config);
    Ok(RunConfig {
        strict_mapper,
        use_base_game_assets,
        preserve_source_ids,
        overwrite_existing,
        asset_cache: regen_core::CacheMode::Off,
        native_assets,
        replace_fo4_materials,
        frame_power_armor,
        nifs_only: bool_from_value(&config, "nifs_only", false),
        generated_object_id_floor: optional_u32(&config, "generated_object_id_floor").unwrap_or(0),
        output_plugin_name,
        is_whole_plugin,
        user_mod: false,
        root_sig,
        mod_path,
        source_extracted_dir,
        additional_source_asset_roots: string_list_from_value(
            &config,
            "additional_source_asset_roots",
        )
        .into_iter()
        .map(PathBuf::from)
        .collect(),
        legacy_music_tracks: legacy_music_tracks_from_value(&config)?,
        target_extracted_dir: optional_path(&config, "target_extracted_dir"),
        // Derived during the run from the target asset store, never supplied.
        target_data_dir: optional_path(&config, "target_data_dir"),
        conversion_workers: optional_usize(&config, "conversion_workers"),
        warning_policy: WarningPolicy::WarnPlayable,
        asset_phases: asset_phase_flags_from_value(&config),
        target_record_preflight: target_record_preflight_from_value(&config),
        target_master_names: string_list_from_value(&config, "target_master_names"),
        base_asset_namespace: config
            .get("base_asset_namespace")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        base_asset_relocation_mesh_roots: string_list_from_value(
            &config,
            "base_asset_relocation_mesh_roots",
        ),
        base_overwrite_prefixes: string_list_from_value(&config, "base_overwrite_prefixes"),
        projected_navmesh_offset,
        skip_record_signatures: string_list_from_value(&config, "skip_record_signatures"),
        defer_placed_child_ref_class: bool_from_value(
            &config,
            "defer_placed_child_ref_class",
            false,
        ),
        legacy_pack_origins: legacy_pack_origins_from_value(&config)?,
        legacy_pack_raw_source_counts: legacy_pack_counts_from_value(
            &config,
            "legacy_pack_raw_source_counts",
        )?,
        legacy_pack_expected_counts: legacy_pack_counts_from_value(
            &config,
            "legacy_pack_expected_counts",
        )?,
        legacy_pack_provenance_required: bool_from_value(
            &config,
            "legacy_pack_provenance_required",
            false,
        ),
        legacy_runtime_origins: legacy_runtime_origins_from_value(&config)?,
        mapper_seed: Vec::new(),
        converted_masters: Vec::new(),
        retargeted_source_weapons: Vec::new(),
        converted_master_archives: Vec::new(),
        converted_master_plugins: Vec::new(),
        base_overrides: Vec::new(),
        user_mod_asset_roots: Vec::new(),
        user_mod_base_settings: Vec::new(),
        user_mod_base_body_parts: Vec::new(),
        user_mod_base_masters: Vec::new(),
        fnv_runner_files: Vec::new(),
        fnv_udf_files: Vec::new(),
        fnv_descriptions: Vec::new(),
    })
}

pub fn sink_config_from_json(config_json: &str) -> ApiResult<api::SinkConfig> {
    let config: Value = serde_json::from_str(config_json)
        .map_err(|e| ApiError::value(format!("invalid sink config json: {e}")))?;
    let mod_root = config
        .get("mod_root")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::value("missing 'mod_root'"))?;
    let stream_archives = match config.get("stream_archives").filter(|v| !v.is_null()) {
        Some(stream) => {
            let text = |key: &str| -> ApiResult<String> {
                stream
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| ApiError::value(format!("missing stream_archives.{key}")))
            };
            let list = |key: &str| -> Vec<String> {
                stream
                    .get(key)
                    .and_then(Value::as_array)
                    .map(|v| v.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default()
            };
            let reserved_files = stream
                .get("reserved_files")
                .and_then(Value::as_u64)
                .ok_or_else(|| ApiError::value("missing stream_archives.reserved_files"))?;
            Some(api::StreamArchivesConfig {
                gnrl_archive: PathBuf::from(text("gnrl_archive")?),
                dx10_archive: PathBuf::from(text("dx10_archive")?),
                reserved_files,
                stream_prefixes: list("stream_prefixes"),
                loose_prefixes: list("loose_prefixes"),
                og: stream.get("og").and_then(Value::as_bool).unwrap_or(false),
                keep_loose: false,
            })
        }
        None => None,
    };
    Ok(api::SinkConfig {
        mod_root: PathBuf::from(mod_root),
        emit_loose: config
            .get("emit_loose")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        enable_ba2: config
            .get("enable_ba2")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        spill_dir: config
            .get("spill_dir")
            .and_then(Value::as_str)
            .map(PathBuf::from),
        stream_archives,
        lz4_frames: false,
        asset_cache: regen_core::CacheMode::Off,
    })
}

pub fn dispatch_params_from_json(params_json: &str) -> ApiResult<DispatchParams> {
    let value: Value = serde_json::from_str(params_json)
        .map_err(|e| ApiError::value(format!("invalid phase params json: {e}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| ApiError::value("phase params json must be an object"))?;
    let mod_path = object
        .get("mod_path")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::value("missing 'mod_path'"))?
        .to_string();
    let source_extracted_dir = object
        .get("source_extracted_dir")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let target_extracted_dir = object
        .get("target_extracted_dir")
        .and_then(Value::as_str)
        .map(str::to_string);
    let target_data_dir = object
        .get("target_data_dir")
        .and_then(Value::as_str)
        .map(str::to_string);
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    Ok(DispatchParams {
        mod_path: PathBuf::from(mod_path),
        source_extracted_dir: PathBuf::from(source_extracted_dir),
        target_extracted_dir: target_extracted_dir.map(PathBuf::from),
        target_data_dir: target_data_dir.map(PathBuf::from),
        params,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_from_json_reads_full_plugin_fields_and_treats_absent_values_as_none() {
        let cfg = config_from_json(
            r#"{
                "output_plugin_name": "SeventySix.esm",
                "preserve_source_ids": true,
                "use_base_game_assets": true,
                "is_whole_plugin": true,
                "mod_path": "X:/mods/SeventySix",
                "source_extracted_dir": "X:/extracted/fo76",
                "additional_source_asset_roots": ["X:/extracted/fo3", "X:/Fallout3/Data"],
                "legacy_music_tracks": [{
                    "legacy_relative_path": "Explore/Explore_01.mp3",
                    "source_path": "X:/FalloutNV/Data/Music/Explore/Explore_01.mp3",
                    "asset_path": "Music/FalloutNV/FNV/Explore/Explore_01.xwm",
                    "track_path": "Data\\Music\\FalloutNV\\FNV\\Explore\\Explore_01.wav"
                }],
                "target_extracted_dir": "X:/extracted/fo4",
                "target_data_dir": "C:/Games/Fallout 4/Data",
                "target_record_preflight": [["Ammo10mm", "AMMO", "01F276:Fallout4.esm"]],
                "target_master_names": ["Fallout4.esm"],
                "legacy_pack_origins": [{
                    "merged_form_key": "000900@FalloutNV.esm",
                    "source_game": "fo3",
                    "source_plugin": "Fallout3.esm",
                    "source_form_key": "00000900@Fallout3.esm"
                }],
                "legacy_runtime_origins": [{
                    "signature": "QUST",
                    "merged_form_key": "00A900@FalloutNV.esm",
                    "source_game": "fo3",
                    "source_plugin": "Fallout3.esm",
                    "source_form_key": "00000900@Fallout3.esm",
                    "contributing_plugin": "ThePitt.esm",
                    "source_parent_form_key": null,
                    "merged_parent_form_key": null,
                    "child_group_type": null
                }],
                "legacy_pack_raw_source_counts": {"fnv": 2, "fo3": 3},
                "legacy_pack_expected_counts": {"fnv": 1, "fo3": 1},
                "legacy_pack_provenance_required": true,
                "conversion_workers": 7,
                "asset_phases": {
                    "terrain": true,
                    "nifs": true,
                    "textures": true,
                    "materials": true,
                    "havok": true,
                    "animations": true,
                    "sounds": true
                }
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.output_plugin_name, "SeventySix.esm");
        assert!(cfg.preserve_source_ids);
        assert!(cfg.use_base_game_assets);
        assert!(cfg.is_whole_plugin);
        assert_eq!(cfg.conversion_workers, Some(7));
        assert_eq!(cfg.additional_source_asset_roots.len(), 2);
        assert_eq!(cfg.legacy_music_tracks.len(), 1);
        assert_eq!(
            cfg.legacy_music_tracks[0].legacy_relative_path,
            "Explore/Explore_01.mp3"
        );
        assert_eq!(cfg.warning_policy, WarningPolicy::WarnPlayable);
        assert_eq!(cfg.target_record_preflight.len(), 1);
        assert_eq!(cfg.target_record_preflight[0].editor_id, "Ammo10mm");
        assert_eq!(cfg.target_record_preflight[0].signature, "AMMO");
        assert_eq!(
            cfg.target_record_preflight[0].form_key,
            "01F276:Fallout4.esm"
        );
        assert_eq!(cfg.target_master_names, vec!["Fallout4.esm".to_string()]);
        assert_eq!(cfg.legacy_pack_origins.len(), 1);
        assert_eq!(cfg.legacy_pack_origins[0].source_game, "fo3");
        assert_eq!(cfg.legacy_runtime_origins.len(), 1);
        assert_eq!(cfg.legacy_runtime_origins[0].signature, "QUST");
        assert_eq!(
            cfg.legacy_runtime_origins[0].contributing_plugin,
            "ThePitt.esm"
        );
        assert_eq!(
            cfg.legacy_pack_raw_source_counts,
            Some(crate::legacy_pack_preflight::LegacyPackExpectedCounts { fnv: 2, fo3: 3 })
        );
        assert_eq!(
            cfg.legacy_pack_expected_counts,
            Some(crate::legacy_pack_preflight::LegacyPackExpectedCounts { fnv: 1, fo3: 1 })
        );
        assert!(cfg.legacy_pack_provenance_required);
        assert!(cfg.mod_path.is_some());
        assert!(cfg.source_extracted_dir.is_some());
        assert!(cfg.target_extracted_dir.is_some());
        assert!(cfg.target_data_dir.is_some());
        assert!(cfg.asset_phases.terrain);
        assert!(cfg.asset_phases.nifs);
        assert!(cfg.asset_phases.textures);
        assert!(cfg.asset_phases.materials);
        assert!(cfg.asset_phases.havok);
        assert!(cfg.asset_phases.animations);
        assert!(cfg.asset_phases.sounds);

        for config in [
            "{}",
            r#"{"legacy_pack_raw_source_counts": null, "legacy_pack_expected_counts": null}"#,
        ] {
            let cfg = config_from_json(config).unwrap();
            assert_eq!(cfg.legacy_pack_raw_source_counts, None);
            assert_eq!(cfg.legacy_pack_expected_counts, None);
        }

        let value: Value =
            serde_json::from_str(r#"{"none_path": null, "empty_path": "", "blank_path": "   "}"#)
                .unwrap();
        for key in ["missing_path", "none_path", "empty_path", "blank_path"] {
            assert_eq!(optional_path(&value, key), None, "{key}");
        }
    }

}
