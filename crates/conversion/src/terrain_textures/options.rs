use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecordOutputMode {
    AuthoringDir,
    TargetHandle,
}

impl Default for RecordOutputMode {
    fn default() -> Self {
        Self::AuthoringDir
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TargetRecordReuseRef {
    pub editor_id: String,
    pub signature: String,
    pub form_key: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Options {
    #[serde(default)]
    pub source_game: String,
    #[serde(default)]
    pub target_game: String,
    /// Starfield only: source MATT object id -> (owning plugin, object id) after conversion.
    #[serde(skip)]
    pub material_type_targets: BTreeMap<String, (String, String)>,
    /// Starfield only: the world's biome's layers and ground cover.
    #[serde(skip)]
    pub ground: conv_rules_starfield::biomes::Ground,
    #[serde(default)]
    pub source_plugin_path: String,
    #[serde(skip)]
    pub source_handle_id: u64,
    pub fo76_data_dir: String,
    #[serde(default)]
    pub source_extracted_dir: String,
    pub btd_path: String,
    pub output_authoring_dir: String,
    pub plugin_name: String,
    pub worldspace_editor_id: String,
    #[serde(default)]
    pub world_form_id: u32,
    #[serde(default)]
    pub first_cell_form_id: u32,
    #[serde(default = "default_sample4")]
    pub resample_mode: String,
    #[serde(default)]
    pub debug_output_dir: String,
    /// Where source textures are extracted and baked; empty puts them in `debug_output_dir`. Worldspaces converted
    /// together share one, so each has its own `debug_output_dir`.
    #[serde(default)]
    pub source_textures_dir: String,
    #[serde(default = "default_true")]
    pub emit_textures: bool,
    #[serde(default = "default_true")]
    pub write_materials: bool,
    #[serde(default)]
    pub export_heightmap: bool,
    #[serde(default)]
    pub debug_flat_land: bool,
    #[serde(default = "default_true")]
    pub preserve_source_ids: bool,
    #[serde(default)]
    pub reserved_object_ids: Vec<u32>,
    #[serde(default)]
    pub source_worldspace_authoring_dir: String,
    #[serde(default)]
    pub source_worldspace_terrain_ids_json: String,
    #[serde(default)]
    pub heightmap_output_path: String,
    #[serde(default)]
    pub btd4_output_path: String,
    #[serde(default)]
    pub water_manifest_path: String,
    #[serde(default = "default_true")]
    pub populate_grass_assets: bool,
    #[serde(default = "default_true")]
    pub convert_grass_assets: bool,
    #[serde(skip)]
    pub record_output_mode: RecordOutputMode,
    #[serde(skip)]
    pub target_handle_id: Option<u64>,
    #[serde(default)]
    pub target_cell_editor_ids: Vec<String>,
    #[serde(default)]
    pub target_record_reuse: Vec<TargetRecordReuseRef>,
    /// Unused; kept for compatibility (`convert_textures_v2` owns the texture conversion workers).
    #[serde(default)]
    pub conversion_workers: Option<usize>,
    /// When true, LAND BTXT/ATXT layers resolve the plain base LTEX instead of the `{base}_GC_{gcvr}` ground-cover
    /// composite, whose incomplete TXST renders black in FO4. Ground cover still flows to the `.btd4` GCVR channel.
    #[serde(default)]
    pub land_skip_ground_cover_variants: bool,
    /// Unused; kept for compatibility (terrain doesn't encode DDS files).
    #[serde(default)]
    pub reuse_existing_textures: bool,
    /// `terrain::authoring_emit::ConvertOptions::fresh_id_window`.
    #[serde(default)]
    pub fresh_id_window: Option<(u32, u32)>,
    /// `terrain::authoring_emit::ConvertOptions::keyed_ids`.
    #[serde(skip)]
    pub keyed_ids: Option<terrain_native::authoring_emit::KeyedIds>,
}

fn default_sample4() -> String {
    "sample4".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub cells_written: u32,
    pub textures_resolved: u32,
    pub grass_resolved: u32,
    pub ground_cover_layers: u32,
    pub no_ground_cover_layers: u32,
    pub grass_ltex_variants: u32,
    pub gcvr_records_resolved: u32,
    pub gcvr_records_missing: u32,
    pub grass_position_range_normalized: u32,
    pub materials_written: u32,
    pub grass_nifs_collected: u32,
    pub grass_textures_collected: u32,
    pub grass_materials_collected: u32,
    pub grass_nifs_converted: u32,
    pub grass_textures_converted: u32,
    pub grass_materials_converted: u32,
    pub dropped_texture_layers: u32,
    pub records_imported: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub btd4_output_path: Option<String>,
    /// Streaming verification report written beside the terrain diagnostics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub btd4_verify_path: Option<String>,
    #[serde(default)]
    pub layers_recovered: u32,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub operation_counts: BTreeMap<String, u64>,
    pub timings: Vec<TimingEntry>,
    #[serde(skip)]
    pub emitted_records: Vec<terrain_native::authoring_emit::AuthoringRecordPayload>,
    /// Explicit LAND bundles queued for `convert_textures_v2`.
    #[serde(skip)]
    pub terrain_texture_jobs: Vec<crate::terrain_textures::manifest::TerrainTextureJob>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimingEntry {
    pub name: String,
    pub elapsed_seconds: f64,
}
