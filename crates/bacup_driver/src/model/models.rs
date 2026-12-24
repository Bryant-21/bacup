//! The opaque runtime handles on `ConversionContext` (formkey mapper, fixups, asset store, plugin handles) belong to the
//! crates that own those types.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use conversion_native::game::Game;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{Fo4Faces, LodMode, PapyrusCompiler};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AssetProvenance {
    pub added_by_record_fk: String,
    pub added_by_record_eid: String,
    pub added_by_field: String,
    pub walk_depth: u32,
    /// "main", "reverse_race", "reverse_skm", "behavior_sound", "nif_inline", ...
    pub walker_pass: String,
    pub added_by_record_sig: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordProvenance {
    pub added_by_record_fk: String,
    pub added_by_record_eid: String,
    pub added_by_field: String,
    pub walk_depth: u32,
    pub walker_pass: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AssetRef {
    /// "nif", "texture", "material", "sound", "behavior", "script"
    pub asset_type: String,
    pub source_path: String,
    pub resolved_path: Option<String>,
    pub resolution_error: Option<String>,
    pub is_cdb_ref: bool,
    pub provenance: Option<AssetProvenance>,
    pub force_convert: bool,
    pub force_reason: String,
    pub output_subpath: Option<String>,
    pub workshop_wire_point: Option<(f64, f64, f64)>,
    pub owner_claims: Vec<serde_json::Map<String, Value>>,
    pub cloth_companion_claims: Vec<serde_json::Map<String, Value>>,
    pub cloth_companion_errors: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtractedRefs {
    pub assets: Vec<AssetRef>,
    pub form_keys: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordNode {
    pub form_key: String,
    pub editor_id: String,
    pub record_type: String,
    pub assets: Vec<AssetRef>,
    pub children: Vec<RecordNode>,
    pub provenance: Option<RecordProvenance>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DependencyGraph {
    pub root: RecordNode,
    pub all_records: Vec<RecordNode>,
    pub all_assets: Vec<AssetRef>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConversionSummary {
    pub records_translated: u64,
    pub records_warnings: u64,
    pub records_vanilla_remapped: u64,
    pub records_new_allocated: u64,
    pub nifs_base_game_skipped: u64,
    pub textures_base_game_skipped: u64,
    pub materials_base_game_skipped: u64,
    pub havok_base_game_skipped: u64,
    pub animations_base_game_skipped: u64,
    pub audio_base_game_skipped: u64,
    pub nifs_total: u64,
    pub nifs_converted: u64,
    pub nifs_failed: u64,
    pub missing_nif_sources: BTreeSet<String>,
    pub combo_nifs_skipped: u64,
    pub textures_total: u64,
    pub textures_converted: u64,
    pub textures_failed: u64,
    pub materials_total: u64,
    pub materials_converted: u64,
    pub materials_failed: u64,
    pub havok_total: u64,
    pub havok_converted: u64,
    pub havok_remapped: u64,
    pub havok_failed: u64,
    pub animations_total: u64,
    pub animations_converted: u64,
    pub animations_failed: u64,
    pub audio_total: u64,
    pub audio_copied: u64,
    pub audio_failed: u64,
    pub scripts_flagged: u64,
    pub formkeys_swept: u64,
    pub formkeys_unresolved: u64,
    pub validation_errors: u64,
    pub validation_warnings: u64,
    pub esp_built: bool,
    pub mod_path: String,
    pub weapon_slot_records: BTreeMap<(String, i64), Vec<String>>,
    pub fnv_translation_gaps: Vec<FnvTranslationGap>,
    pub lip_regeneration_needed: Vec<String>,
    /// Markdown lines of the FNV/FO3 condition lowering findings (never-true rows, unreachable records).
    pub fnv_condition_findings: Vec<String>,
}

impl std::fmt::Display for ConversionSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use mk_core::py_json::py_repr_str;
        let strs = |items: &[String]| format!("[{}]", items.iter().map(|s| py_repr_str(s)).collect::<Vec<_>>().join(", "));
        let counts: [(&str, u64); 35] = [
            ("records_translated", self.records_translated),
            ("records_warnings", self.records_warnings),
            ("records_vanilla_remapped", self.records_vanilla_remapped),
            ("records_new_allocated", self.records_new_allocated),
            ("nifs_base_game_skipped", self.nifs_base_game_skipped),
            ("textures_base_game_skipped", self.textures_base_game_skipped),
            ("materials_base_game_skipped", self.materials_base_game_skipped),
            ("havok_base_game_skipped", self.havok_base_game_skipped),
            ("animations_base_game_skipped", self.animations_base_game_skipped),
            ("audio_base_game_skipped", self.audio_base_game_skipped),
            ("nifs_total", self.nifs_total),
            ("nifs_converted", self.nifs_converted),
            ("nifs_failed", self.nifs_failed),
            ("combo_nifs_skipped", self.combo_nifs_skipped),
            ("textures_total", self.textures_total),
            ("textures_converted", self.textures_converted),
            ("textures_failed", self.textures_failed),
            ("materials_total", self.materials_total),
            ("materials_converted", self.materials_converted),
            ("materials_failed", self.materials_failed),
            ("havok_total", self.havok_total),
            ("havok_converted", self.havok_converted),
            ("havok_remapped", self.havok_remapped),
            ("havok_failed", self.havok_failed),
            ("animations_total", self.animations_total),
            ("animations_converted", self.animations_converted),
            ("animations_failed", self.animations_failed),
            ("audio_total", self.audio_total),
            ("audio_copied", self.audio_copied),
            ("audio_failed", self.audio_failed),
            ("scripts_flagged", self.scripts_flagged),
            ("formkeys_swept", self.formkeys_swept),
            ("formkeys_unresolved", self.formkeys_unresolved),
            ("validation_errors", self.validation_errors),
            ("validation_warnings", self.validation_warnings),
        ];
        f.write_str("ConversionSummary(")?;
        for (name, value) in counts {
            write!(f, "{name}={value}, ")?;
        }
        let slots: Vec<String> = self
            .weapon_slot_records
            .iter()
            .map(|((name, slot), records)| format!("({}, {slot}): {}", py_repr_str(name), strs(records)))
            .collect();
        write!(
            f,
            "esp_built={}, mod_path={}, weapon_slot_records={{{}}}, fnv_translation_gaps={:?}, lip_regeneration_needed={})",
            if self.esp_built { "True" } else { "False" },
            py_repr_str(&self.mod_path),
            slots.join(", "),
            // shortcut: Rust Debug formatting; FO76 runs never record FNV gaps.
            self.fnv_translation_gaps,
            strs(&self.lip_regeneration_needed),
        )
    }
}

/// Per-phase enable flags; defaults are the full-run defaults. `synthesize_drivers` only runs when `convert_havok` is also on.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PhaseSelection {
    pub translate_records: bool,
    pub convert_placed_records: bool,
    pub convert_npc_faces: bool,
    pub convert_terrain: bool,
    pub convert_nifs: bool,
    pub convert_lod: bool,
    pub convert_textures: bool,
    pub convert_materials: bool,
    pub convert_havok: bool,
    pub synthesize_drivers: bool,
    pub convert_animations: bool,
    pub convert_scripts: bool,
    pub copy_sounds: bool,
    pub build_esp: bool,
    pub regenerate_modt: bool,
    pub rebuild_cell_offsets: bool,
    pub generate_anim_text_data: bool,
    pub build_precombines: bool,
    pub generate_previs: bool,
    pub lod_mode: LodMode,
}

impl Default for PhaseSelection {
    fn default() -> Self {
        Self {
            translate_records: true,
            convert_placed_records: true,
            convert_npc_faces: true,
            convert_terrain: true,
            convert_nifs: true,
            convert_lod: true,
            convert_textures: true,
            convert_materials: true,
            convert_havok: true,
            synthesize_drivers: true,
            convert_animations: true,
            convert_scripts: true,
            copy_sounds: true,
            build_esp: true,
            regenerate_modt: true,
            rebuild_cell_offsets: true,
            generate_anim_text_data: true,
            build_precombines: true,
            generate_previs: true,
            lod_mode: LodMode::None,
        }
    }
}

impl PhaseSelection {
    /// Set a flag by its phase name; false when the name is not a flag.
    pub fn set_flag(&mut self, name: &str, value: bool) -> bool {
        let flag = match name {
            "translate_records" => &mut self.translate_records,
            "convert_placed_records" => &mut self.convert_placed_records,
            "convert_npc_faces" => &mut self.convert_npc_faces,
            "convert_terrain" => &mut self.convert_terrain,
            "convert_nifs" => &mut self.convert_nifs,
            "convert_lod" => &mut self.convert_lod,
            "convert_textures" => &mut self.convert_textures,
            "convert_materials" => &mut self.convert_materials,
            "convert_havok" => &mut self.convert_havok,
            "synthesize_drivers" => &mut self.synthesize_drivers,
            "convert_animations" => &mut self.convert_animations,
            "convert_scripts" => &mut self.convert_scripts,
            "copy_sounds" => &mut self.copy_sounds,
            "build_esp" => &mut self.build_esp,
            "regenerate_modt" => &mut self.regenerate_modt,
            "rebuild_cell_offsets" => &mut self.rebuild_cell_offsets,
            "generate_anim_text_data" => &mut self.generate_anim_text_data,
            "build_precombines" => &mut self.build_precombines,
            "generate_previs" => &mut self.generate_previs,
            _ => return false,
        };
        *flag = value;
        true
    }
}

pub fn auto_conversion_worker_count() -> usize {
    crate::util::worker_advice::system_worker_recommendation().recommended
}

/// Plain-data part of the conversion context; see the module note for what is left out.
#[derive(Clone, Debug, Default)]
pub struct ConversionContext {
    pub source_game: String,
    pub target_game: String,
    pub mod_path: PathBuf,
    pub output_plugin_name: String,
    pub target_extracted_dir: Option<PathBuf>,
    pub target_data_dir: Option<PathBuf>,
    pub summary: ConversionSummary,
    pub material_overrides: serde_json::Map<String, Value>,
    pub terrain_options: Option<TerrainOptions>,
    pub is_whole_plugin: bool,
    pub emit_authoring_yaml: bool,
    pub preserve_source_ids: bool,
    pub overwrite_existing: bool,
    pub source_data_dir: Option<PathBuf>,
    pub source_archive_dirs: Vec<PathBuf>,
    pub additional_source_asset_roots: Vec<PathBuf>,
    pub skyrim_quest_runtime_converted_asset_roots: Vec<PathBuf>,
    pub legacy_music_tracks: Vec<BTreeMap<String, String>>,
    pub conversion_workers: Option<usize>,
    pub disable_nif_collision_memo: bool,
    pub generated_object_id_floor: u32,
    pub force_cpu_textures: bool,
    pub pbr_carry: bool,
    pub texture_landscape_mip_flooding: bool,
    pub native_assets: bool,
    pub replace_fo4_materials: bool,
    pub frame_power_armor: bool,
    pub convert_precombined_nifs: bool,
    pub base_asset_relocation_mesh_roots: Vec<String>,
    pub base_asset_namespace: String,
    pub diagnostics_root: Option<PathBuf>,
    /// AddonNode old to new index remap drained from the ESP fixup decisions.
    pub addon_index_map: BTreeMap<i64, i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TerrainOptions {
    pub btd_path: String,
    pub fo76_data_dir: String,
    pub source_extracted_dir: String,
    pub worldspace_editor_id: String,
    pub source_worldspace_editor_id: String,
    pub resample_mode: String,
    pub emit_btd4: bool,
    pub emit_textures: bool,
    pub export_heightmap: bool,
    pub debug_flat_land: bool,
    pub source_worldspace_authoring_dir: String,
    pub water_manifest_path: String,
    pub lod_mode: LodMode,
}

impl Default for TerrainOptions {
    fn default() -> Self {
        Self {
            btd_path: String::new(),
            fo76_data_dir: String::new(),
            source_extracted_dir: String::new(),
            worldspace_editor_id: String::new(),
            source_worldspace_editor_id: String::new(),
            resample_mode: "lanczos".into(),
            emit_btd4: false,
            emit_textures: true,
            export_heightmap: false,
            debug_flat_land: false,
            source_worldspace_authoring_dir: String::new(),
            water_manifest_path: String::new(),
            lod_mode: LodMode::None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FnvUnmappedFunctionPolicy {
    #[default]
    Halt,
    SkipRecord,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PluginPortOptions {
    pub translate_records: bool,
    pub convert_placed_records: bool,
    pub convert_npc_faces: bool,
    pub convert_terrain: bool,
    pub reuse_terrain_navmesh: bool,
    /// Upgrade mode: source the terrain graft from this live deployed ESM.
    pub terrain_graft_esm: Option<PathBuf>,
    /// Upgrade mode: copy this previous ESM's precombine/previs stamps instead of regenerating.
    pub reuse_precombines_from: Option<PathBuf>,
    /// Records-only: never run the precombine or previs generators; a refused reuse leaves the plugin unstamped.
    pub precombine_reuse_only: bool,
    pub convert_nifs: bool,
    pub synthesize_object_lod: bool,
    pub convert_textures: bool,
    pub convert_materials: bool,
    pub convert_havok: bool,
    pub synthesize_drivers: bool,
    pub convert_animations: bool,
    pub generate_anim_text_data: bool,
    pub anim_text_data_native: bool,
    pub validate_collision: bool,
    pub convert_scripts: bool,
    pub copy_sounds: bool,
    pub build_esp: bool,
    pub use_native_asset_collector: bool,
    pub validate_output: bool,
    pub validation_fail_on_error: bool,
    pub conversion_workers: Option<usize>,
    pub disable_nif_collision_memo: bool,
    pub fnv_unmapped_function_policy: FnvUnmappedFunctionPolicy,
    pub continue_on_error: bool,
    pub terrain: TerrainOptions,
    pub placed_record_position_offset: (f64, f64, f64),
    pub exclude_signatures: BTreeSet<String>,
    pub include_signatures: BTreeSet<String>,
    pub overwrite_existing: bool,
    pub force_cpu_textures: bool,
    pub pbr_carry: bool,
    pub texture_landscape_mip_flooding: bool,
    pub native_assets: bool,
    pub replace_fo4_materials: bool,
    pub frame_power_armor: bool,
    pub upgrade_fo4_materials: bool,
    pub post_phases_only: Option<Vec<String>>,
    pub post_phases_skip: Vec<String>,
    pub convert_precombined_nifs: bool,
    pub base_asset_relocation_mesh_roots: Vec<String>,
    pub base_asset_namespace: String,
    pub papyrus_compiler: PapyrusCompiler,
    pub carry_interior_previs: bool,
    pub fail_on_duplicate_form_ids: bool,
    pub interior_cdx_only: bool,
    /// Serialized only when on, so off matches the recorded goldens.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub previs_gpu: bool,
    /// Serialized only when on, so off matches the recorded goldens.
    #[serde(skip_serializing_if = "Fo4Faces::is_off")]
    pub fo4_faces: Fo4Faces,
    /// fo76:fo4: ship this `MainMenuLoop.bk2` (an older season's, downloaded by BACUP) instead of the installed one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fo76_menu_video: Option<PathBuf>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bake_lighting: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bake_world: bool,
    /// FO76 -> FO4: write the F4FS `.lodl` landscape file (`FO4CSLOD/<ws>/<ws>.lodl`, loose) after packing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub write_lodl: bool,
    pub build_precombines: bool,
    pub generate_previs: bool,
}

impl Default for PluginPortOptions {
    fn default() -> Self {
        Self {
            translate_records: true,
            convert_placed_records: true,
            convert_npc_faces: false,
            convert_terrain: true,
            reuse_terrain_navmesh: false,
            terrain_graft_esm: None,
            reuse_precombines_from: None,
            precombine_reuse_only: false,
            convert_nifs: false,
            synthesize_object_lod: false,
            convert_textures: false,
            convert_materials: false,
            convert_havok: false,
            synthesize_drivers: false,
            convert_animations: false,
            generate_anim_text_data: false,
            anim_text_data_native: false,
            validate_collision: false,
            convert_scripts: true,
            copy_sounds: false,
            build_esp: true,
            use_native_asset_collector: false,
            validate_output: false,
            validation_fail_on_error: true,
            conversion_workers: None,
            disable_nif_collision_memo: false,
            fnv_unmapped_function_policy: FnvUnmappedFunctionPolicy::Halt,
            continue_on_error: false,
            terrain: TerrainOptions::default(),
            placed_record_position_offset: (0.0, 0.0, 0.0),
            exclude_signatures: BTreeSet::new(),
            include_signatures: BTreeSet::new(),
            overwrite_existing: false,
            force_cpu_textures: false,
            pbr_carry: false,
            texture_landscape_mip_flooding: false,
            native_assets: false,
            replace_fo4_materials: false,
            frame_power_armor: false,
            upgrade_fo4_materials: false,
            bake_lighting: false,
            bake_world: false,
            write_lodl: false,
            post_phases_only: None,
            post_phases_skip: Vec::new(),
            convert_precombined_nifs: true,
            base_asset_relocation_mesh_roots: Vec::new(),
            base_asset_namespace: String::new(),
            papyrus_compiler: PapyrusCompiler::Native,
            carry_interior_previs: false,
            fail_on_duplicate_form_ids: false,
            interior_cdx_only: false,
            previs_gpu: false,
            fo4_faces: Fo4Faces::default(),
            fo76_menu_video: None,
            build_precombines: true,
            generate_previs: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyPackOriginRow {
    pub merged_form_key: String,
    pub source_game: String,
    pub source_plugin: String,
    pub source_form_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyPackExpectedCounts {
    pub fnv: u64,
    pub fo3: u64,
}

#[derive(Clone, Debug, Default)]
pub struct PluginPortRequest {
    pub nif_record_inputs: Option<PathBuf>,
    pub source_game: Game,
    pub target_game: Game,
    pub source_plugins: Vec<PathBuf>,
    pub output_root: PathBuf,
    pub output_mod_name: Option<String>,
    pub output_plugin_name: Option<String>,
    /// Base name for generated BA2s: the game mounts them by plugin name, not mod folder name.
    pub archive_base_name: Option<String>,
    pub target_extracted_dir: Option<PathBuf>,
    pub target_data_dir: Option<PathBuf>,
    pub source_data_dir: Option<PathBuf>,
    pub additional_source_asset_roots: Vec<PathBuf>,
    pub skyrim_quest_runtime_converted_asset_roots: Vec<PathBuf>,
    pub legacy_music_tracks: Vec<BTreeMap<String, String>>,
    pub target_master_paths: Vec<PathBuf>,
    /// The remaster whose cooked navigation becomes the output's navmeshes.
    pub unreal_source: Option<mk_core::unreal_source::UnrealSource>,
    pub options: PluginPortOptions,
    pub emit_authoring_yaml: bool,
    pub source_worldspace_authoring_dir: Option<PathBuf>,
    pub diagnostics_root: Option<PathBuf>,
    pub legacy_pack_origins: Vec<LegacyPackOriginRow>,
    pub legacy_pack_raw_source_counts: Option<LegacyPackExpectedCounts>,
    pub legacy_pack_expected_counts: Option<LegacyPackExpectedCounts>,
    pub legacy_pack_provenance_required: bool,
    pub phase_failures: Vec<String>,
    pub source_archive_dirs: Vec<PathBuf>,
    /// Release version stamped into the TES4 SNAM before Build ESP (from `UpgradeOptions::mod_version`).
    pub mod_version: Option<String>,
    /// The regen's shared timing report; the unified run records its spans into it when set.
    pub timing: Option<crate::regen::SharedTiming>,
    pub memory: Option<std::sync::Arc<crate::system::memory_report::MemoryReport>>,
    pub legacy_runtime_origins: Vec<conversion_native::merge_sources::LegacyRuntimeOriginRow>,
    /// "Convert your own": one third-party plugin on top of an already-converted base. Turns off the pair's whole-game
    /// policies; `mapper_seed` maps its base-master references, and `user_mod_asset_roots` are searched first.
    pub user_mod: bool,
    pub mapper_seed: Vec<((String, u32), (String, u32))>,
    /// Target masters that are another pair's converted output (fo3:fo4's FNV.esm): reached only through
    /// `mapper_seed`, never searched by EditorID for vanilla remaps.
    pub converted_masters: Vec<String>,
    /// fo3:fo4: each retargeted WEAP's source subrecords by merged key (`RunConfig::retargeted_source_weapons`).
    pub retargeted_source_weapons: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    /// The user mod's edits of converted-base records written as overrides (source raw FormID and how).
    pub base_overrides: Vec<(u32, conv_translate::driver::base_override::BaseOverride)>,
    pub user_mod_asset_roots: Vec<PathBuf>,
    /// The base masters' settings the mod's creatures read (`RunConfig::user_mod_base_settings`).
    pub user_mod_base_settings: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    /// The base masters' body parts the mod's creatures project (`RunConfig::user_mod_base_body_parts`).
    pub user_mod_base_body_parts: Vec<((String, u32), Vec<conv_core::plugin::Sub>)>,
    pub user_mod_base_masters: Vec<PathBuf>,
    /// Assets come from every file under `user_mod_asset_roots`, not from the plugin's records.
    pub user_mod_assets_only: bool,
    /// The mod's xNVSE script runner files (`gr_*.txt`, `ln_*.txt`), converted into one start-game quest.
    pub user_mod_runner_files: Vec<conversion_native::fnv_legacy_scripting::runner::RunnerFile>,
    /// The script files the mod's scripts run through `CompileScript`, converted into `FNVUDF:<name>` scripts.
    pub user_mod_udf_files: Vec<conversion_native::fnv_legacy_scripting::runner::UdfFile>,
    /// The mod's Inventory descriptions `(EditorID, text)` (`Config/B42Descriptions`), baked into the converted records.
    pub user_mod_descriptions: Vec<(String, String)>,
}

impl PluginPortRequest {
    pub fn new(source_game: Game, target_game: Game, source_plugins: Vec<PathBuf>, output_root: PathBuf) -> Self {
        Self {
            source_game,
            target_game,
            source_plugins,
            output_root,
            emit_authoring_yaml: true,
            ..Self::default()
        }
    }
}

/// Per-run source FormKey to resolved target FormKey (None = unresolved).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConvertedPluginRegistry {
    pub resolutions: BTreeMap<String, Option<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversionDecisionKind {
    UnmappedDrop,
    ExplicitDrop,
    TargetInvalid,
    SchemaDefault,
    SemanticDefault,
    FormkeyRemap,
    FormkeyNull,
    FormkeyAllocation,
    ValueTransform,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConversionDecision {
    pub kind: ConversionDecisionKind,
    pub record_type: String,
    pub field: String,
    pub reason: String,
    pub source_value: Value,
    pub target_value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnvGapKind {
    Function,
    ActorValue,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FnvTranslationGap {
    pub function_or_av: String,
    pub kind: FnvGapKind,
    pub affected_records: Vec<String>,
    pub sample_record_eid: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreatureCoverage {
    pub target_name: String,
    pub archetype: String,
    pub clips_total: u64,
    pub clips_converted: u64,
    pub role_coverage_pct: f64,
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunResult {
    pub decisions: Vec<ConversionDecision>,
    pub translated_counts: BTreeMap<String, u64>,
    pub skipped_counts: BTreeMap<String, u64>,
    pub failed_nifs: Vec<String>,
    pub failed_textures: Vec<String>,
    pub failed_bgsms: Vec<String>,
    pub failed_faces: Vec<String>,
    pub degraded_faces: Vec<String>,
    pub fnv_translation_gaps: Vec<FnvTranslationGap>,
    pub lip_regeneration_needed: Vec<String>,
    pub fnv_condition_findings: Vec<String>,
}

pub struct CoverageReport<'a> {
    pub decisions: &'a [CoverageDecision],
    pub translated_counts: &'a BTreeMap<String, u64>,
    pub skipped_counts: &'a BTreeMap<String, u64>,
    pub failed_nifs: &'a [String],
    pub failed_textures: &'a [String],
    pub failed_bgsms: &'a [String],
    pub creature_coverages: &'a [CreatureCoverage],
    pub asset_summary: Option<&'a ConversionSummary>,
    pub condition_findings: &'a [String],
}

/// A decision as the report sees it: typed decisions and the native side's loose dicts both
/// reduce to this. Only `unmapped_drop` rows with a record type and a field are listed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CoverageDecision {
    pub kind: Option<ConversionDecisionKind>,
    pub record_type: String,
    pub field: String,
}

impl From<&ConversionDecision> for CoverageDecision {
    fn from(decision: &ConversionDecision) -> Self {
        Self { kind: Some(decision.kind), record_type: decision.record_type.clone(), field: decision.field.clone() }
    }
}

impl CoverageDecision {
    /// An unrecognised or missing `kind` string is kept as `None` and ignored by the report.
    pub fn from_dict(dict: &serde_json::Map<String, Value>) -> Self {
        let text = |name: &str| dict.get(name).and_then(Value::as_str).unwrap_or("").to_owned();
        let kind = serde_json::from_value(dict.get("kind").cloned().unwrap_or(Value::Null)).ok();
        Self { kind, record_type: text("record_type"), field: text("field") }
    }
}

pub fn write_coverage_report(out_path: &Path, report: &CoverageReport<'_>) -> io::Result<()> {
    std::fs::write(out_path, render_coverage_report(report))
}

/// Line endings are `\n`.
pub fn render_coverage_report(report: &CoverageReport<'_>) -> String {
    let mut lines: Vec<String> = vec!["# Conversion Report".into(), String::new()];
    if let Some(s) = report.asset_summary {
        lines.extend([
            "## Asset outcomes".to_owned(),
            String::new(),
            "| Asset | Total | Converted | Base-game skipped | Failed |".into(),
            "|---|---:|---:|---:|---:|".into(),
            format!("NIF | {} | {} | {} | {}", s.nifs_total, s.nifs_converted, s.nifs_base_game_skipped, s.nifs_failed),
            format!(
                "Texture | {} | {} | {} | {}",
                s.textures_total, s.textures_converted, s.textures_base_game_skipped, s.textures_failed
            ),
            format!(
                "Material | {} | {} | {} | {}",
                s.materials_total, s.materials_converted, s.materials_base_game_skipped, s.materials_failed
            ),
            format!("Havok | {} | {} | {} | {}", s.havok_total, s.havok_converted, s.havok_base_game_skipped, s.havok_failed),
            format!(
                "Animation | {} | {} | {} | {}",
                s.animations_total, s.animations_converted, s.animations_base_game_skipped, s.animations_failed
            ),
            format!("Audio | {} | {} | {} | {}", s.audio_total, s.audio_copied, s.audio_base_game_skipped, s.audio_failed),
            String::new(),
        ]);
    }
    lines.extend(count_table("Translated", report.translated_counts));
    lines.push(String::new());
    lines.extend(count_table("Skipped (V2)", report.skipped_counts));
    if !report.creature_coverages.is_empty() {
        lines.push(String::new());
        append_creature_section(&mut lines, report.creature_coverages);
    }
    if !report.condition_findings.is_empty() {
        lines.push(String::new());
        lines.extend(report.condition_findings.iter().cloned());
    }
    lines.extend(["".into(), "## Unmapped fields".into(), "".into(), "| Type.Field |".into(), "|---|".into()]);
    for decision in report.decisions {
        if decision.kind == Some(ConversionDecisionKind::UnmappedDrop)
            && !decision.record_type.is_empty()
            && !decision.field.is_empty()
        {
            lines.push(format!("{}.{}", decision.record_type, decision.field));
        }
    }
    lines.push(String::new());
    lines.extend(["## Failed NIFs".into(), String::new()]);
    if let Some(summary) = report.asset_summary.filter(|s| !s.missing_nif_sources.is_empty()) {
        lines.extend(["### Missing source files".into(), String::new()]);
        append_nif_paths(&mut lines, &summary.missing_nif_sources);
        if !report.failed_nifs.is_empty() {
            lines.extend([String::new(), "### Conversion failures".into(), String::new()]);
        }
    }
    append_nif_paths(&mut lines, report.failed_nifs);
    lines.push(String::new());
    lines.extend(path_list("Failed textures", report.failed_textures));
    lines.push(String::new());
    lines.extend(path_list("Failed BGSMs", report.failed_bgsms));
    lines.join("\n") + "\n"
}

pub fn append_creature_section(lines: &mut Vec<String>, coverages: &[CreatureCoverage]) {
    lines.extend([
        "## Creature coverage".to_owned(),
        String::new(),
        "| target_name | archetype | clips | converted | role coverage | status |".into(),
        "|---|---|---|---|---|---|".into(),
    ]);
    let mut sorted: Vec<&CreatureCoverage> = coverages.iter().collect();
    sorted.sort_by(|a, b| (&a.archetype, &a.target_name).cmp(&(&b.archetype, &b.target_name)));
    for c in sorted {
        lines.push(format!(
            "{} | {} | {} | {} | {} | {}",
            c.target_name,
            c.archetype,
            c.clips_total,
            c.clips_converted,
            format_coverage_pct(c.role_coverage_pct),
            c.status
        ));
    }
}

fn count_table(title: &str, counts: &BTreeMap<String, u64>) -> Vec<String> {
    let mut lines = vec![format!("## {title}"), String::new(), "| Type | Count |".into(), "|---|---|".into()];
    lines.extend(counts.iter().map(|(record_type, count)| format!("{record_type} | {count}")));
    lines
}

fn path_list(title: &str, paths: &[String]) -> Vec<String> {
    let mut lines = vec![format!("## {title}"), String::new()];
    lines.extend(paths.iter().map(|path| format!("- {path}")));
    lines
}

fn append_nif_paths<'a>(lines: &mut Vec<String>, paths: impl IntoIterator<Item = &'a String>) {
    let mut seen = BTreeSet::new();
    for path in paths {
        if seen.insert(path.replace('\\', "/").to_ascii_lowercase()) {
            lines.push(format!("- {path}"));
        }
    }
}

fn format_coverage_pct(value: f64) -> String {
    let text = format!("{value:.1}");
    format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
}
