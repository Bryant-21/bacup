use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use conversion_native::target_assets::TargetAssetStore;
use serde::Serialize;

use crate::api::{Fo4Faces, LodMode};
use crate::regen::RegenError;
use crate::unified::sources::require_outside_source_games;
use crate::util::timing_report::TimingReport;

/// Holds the mount [`RegenPaths::mount_target_archives`] made; copies of the paths share it.
#[derive(Clone, Default)]
pub struct TargetArchives(pub Option<Arc<TargetAssetStore>>);

impl PartialEq for TargetArchives {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for TargetArchives {}

impl std::fmt::Debug for TargetArchives {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "TargetArchives(mounted)" } else { "TargetArchives(none)" })
    }
}

pub type SharedTiming = Arc<Mutex<TimingReport>>;

/// No BA2 size limit for the Main + Textures layout (the UI's standard format).
pub const UNLIMITED_ARCHIVE_MAX_BYTES: u64 = (1 << 63) - 1;
pub const OUTPUT_MOD_NAME: &str = "SeventySix";
pub const FO76_PLUGINS: &[&str] = &["SeventySix.esm"];
pub const RUNTIME_ARCHIVE_INI_STATE: &str = ".regen_runtime_archive_ini_state.json";
pub const LAND_CACHE_PLUGIN: &str = ".regen_land_cache.esm";
pub const LAND_CACHE_MARKER: &str = ".regen_land_cache.json";
pub const LAND_CACHE_ASSET_DIR: &str = ".regen_land_cache_assets";
pub const OBJECT_LOD_OVERLAY_RELATIVE_PATH: &str = ".modkit/object_lod_overlay.v1.json";
pub const UPGRADE_PREVIOUS_ESM: &str = ".upgrade_previous.esm";
pub const MEMORY_SAMPLE_INTERVAL_SECONDS: f64 = 2.0;
pub const WARNING_ONLY_INVARIANT_PREFIXES: &[&str] = &["BGSM with bCastShadows=False:"];
pub const APPALACHIA_CELL_CHECK_BOUNDS: (i32, i32, i32, i32) = (-32768, -32768, 32767, 32767);
pub const CLEARED_ASSET_SUFFIXES: &[&str] = &[".nif", ".bgsm", ".bgem", ".dds"];
pub const KEPT_ASSET_DIRS: &[&str] = &["f4fs", "interface", "lod", "precombined", "terrain"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ba2Mode {
    Packed,
    Expanded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegenPaths {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreal_source: Option<mk_core::unreal_source::UnrealSource>,
    pub source_extracted_dir: PathBuf,
    pub source_data_dir: PathBuf,
    pub target_data_dir: PathBuf,
    pub target_ck_ini_path: PathBuf,
    pub target_custom_ini_path: PathBuf,
    pub target_game_ini_path: PathBuf,
    pub output_root: PathBuf,
    pub target_extracted_dir: Option<PathBuf>,
    pub mod_name: String,
    /// Base name for the generated BA2s. The game mounts "<PluginStem> - Main.ba2" by plugin
    /// name, so this tracks the output plugin. Empty falls back to `mod_name`.
    pub archive_base_name: String,
    /// Tool-binary resource dir (texconv, etc.). None falls back to the checkout's `resource`.
    pub resource_dir: Option<PathBuf>,
    /// Optional deploy-only target; conversion still reads FO4 inputs from `target_data_dir`.
    pub deploy_data_dir: Option<PathBuf>,
    /// XDI.esm the player picked in Game install information; found by search when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xdi_esm: Option<PathBuf>,
    /// The mods folder the player picked: searched for installed companion mods and XDI beside the usual places.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mods_dir: Option<PathBuf>,
    pub runtime_ini_path: Option<PathBuf>,
    pub diagnostics_root: Option<PathBuf>,
    /// The target game's archives mounted at `target_extracted_dir` while any copy of these paths lives.
    #[serde(skip)]
    pub target_archives: TargetArchives,
    pub merge_primary_plugin_paths: Vec<PathBuf>,
    /// Ordered loose-asset fallbacks after `source_extracted_dir`.
    pub additional_source_asset_roots: Vec<PathBuf>,
    pub skyrim_quest_runtime_converted_asset_roots: Vec<PathBuf>,
    pub source_game_roots: Vec<PathBuf>,
    /// "Convert your own": one third-party plugin on top of the pair's converted base.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_mod: Option<crate::regen::user_mod::UserModPaths>,
}

impl RegenPaths {
    pub fn new(
        source_extracted_dir: PathBuf,
        source_data_dir: PathBuf,
        target_data_dir: PathBuf,
        target_ck_ini_path: PathBuf,
        target_custom_ini_path: PathBuf,
        target_game_ini_path: PathBuf,
        output_root: PathBuf,
    ) -> Self {
        Self {
            unreal_source: None,
            source_extracted_dir,
            source_data_dir,
            target_data_dir,
            target_ck_ini_path,
            target_custom_ini_path,
            target_game_ini_path,
            output_root,
            target_extracted_dir: None,
            mod_name: OUTPUT_MOD_NAME.into(),
            archive_base_name: String::new(),
            resource_dir: None,
            deploy_data_dir: None,
            xdi_esm: None,
            mods_dir: None,
            runtime_ini_path: None,
            diagnostics_root: None,
            target_archives: TargetArchives::default(),
            merge_primary_plugin_paths: Vec::new(),
            additional_source_asset_roots: Vec::new(),
            skyrim_quest_runtime_converted_asset_roots: Vec::new(),
            source_game_roots: Vec::new(),
            user_mod: None,
        }
    }

    /// Mounts the target game's official archives at `target_extracted_dir` for the run (a real
    /// extraction there still wins); without one, at a folder that does not exist, which then
    /// becomes `target_extracted_dir`. Every FO4 read, extracted or not, goes through this mount.
    pub fn mount_target_archives(&mut self) -> Result<&TargetAssetStore, RegenError> {
        let root = conversion_native::target_assets::mount_root(self.target_extracted_dir.as_deref(), &self.target_data_dir);
        let store = TargetAssetStore::open_shared(&self.target_data_dir, &root)
            .map_err(|error| RegenError::NotFound(format!("target game archives in {}: {error}", self.target_data_dir.display())))?;
        self.target_extracted_dir = Some(root);
        Ok(self.target_archives.0.insert(store))
    }

    pub fn archive_name(&self) -> &str {
        if self.archive_base_name.is_empty() { &self.mod_name } else { &self.archive_base_name }
    }

    pub fn validate_source_destinations(&self) -> Result<(), RegenError> {
        let is_data_dir = self
            .source_data_dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().to_lowercase() == "data");
        let source_root = match self.source_data_dir.parent() {
            Some(parent) if is_data_dir => parent.to_path_buf(),
            _ => self.source_data_dir.clone(),
        };
        let mut roots = vec![source_root];
        roots.extend(self.source_game_roots.iter().cloned());
        let install = self.deploy_data_dir.as_ref().unwrap_or(&self.target_data_dir);
        for (label, destination) in [
            ("Install folder", install),
            ("Target game Data folder", &self.target_data_dir),
            ("Extracted folder", &self.source_extracted_dir),
            ("Conversion workspace", &self.output_root),
        ] {
            require_outside_source_games(destination, &roots, label)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegenOptions {
    pub deploy: bool,
    pub ba2_mode: Ba2Mode,
    pub archive_max_bytes: u64,
    pub ba2_compression_level: Option<u8>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ba2_lz4: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ba2_faster_archives: bool,
    pub deploy_loose: bool,
    pub workers: Option<usize>,
    pub asset_workers: Option<usize>,
    pub serialize_tracks: bool,
    pub lod_mode: LodMode,
    pub pbr_carry: bool,
    pub texture_landscape_mip_flooding: bool,
    /// FO76/Starfield -> FO4: retain native materials and PBR textures (requires F4FS).
    pub native_assets: bool,
    /// With `native_assets`: FO76 materials FO4 also ships, and their textures, replace FO4's.
    pub replace_fo4_materials: bool,
    pub frame_power_armor: bool,
    /// With `native_assets`: FO4's own materials outside the replace set upgrade to BGSM v22+.
    pub upgrade_fo4_materials: bool,
    /// FO4 targets: bake F4FS TransportBake lighting into the mod's loose `F4FS/TransportBake/`.
    pub bake_lighting: bool,
    /// FO4 targets: bake F4FS world bakes into the mod's loose `F4SE/Plugins/F4FS/WorldBake/`.
    pub bake_world: bool,
    /// FO76 -> FO4: write the F4FS `.lodl` landscape file (`FO4CSLOD/<ws>/<ws>.lodl`, loose) after packing.
    pub write_lodl: bool,
    /// When set, only these post phases run (by label); None runs them all.
    pub post_phases_only: Option<Vec<String>>,
    pub nif_record_inputs: Option<PathBuf>,
    pub post_phases_skip: Vec<String>,
    pub re_use_land: bool,
    pub write_land_cache: bool,
    /// Records/plugin-only run: every asset phase off, no BA2 pack.
    /// Terrain and precombine/previs stamps come from the previous build; a stale or missing one leaves the plugin unstamped.
    pub records_only: bool,
    /// `records_only` plus terrain (LAND/NAVM/NAVI, worldspace cells); no precombines, previs or LOD.
    pub records_and_land: bool,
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
    pub build_precombines: bool,
    pub generate_previs: bool,
    /// None follows `native_assets`.
    pub emit_btd4: Option<bool>,
    pub lod_terrain_btd: bool,
    pub generate_anim_text_data: bool,
    pub anim_text_data_native: bool,
    pub validate_collision: bool,
    pub validate_output: bool,
    pub validation_warn_only: bool,
    pub max_asset_failures: Option<u32>,
    /// A failing phase is recorded and the run still packs and deploys what it produced.
    pub continue_on_error: bool,
    pub max_seconds: Option<u64>,
    pub deep_invariants: bool,
    pub export_yaml: bool,
    pub cpu_textures: bool,
    #[serde(skip)]
    pub asset_cache: regen_core::CacheMode,
    #[serde(skip)]
    pub remove_stale_outputs: bool,
    pub memory_report: bool,
    pub direct_deploy_archives: bool,
    pub stream_archives: bool,
    #[serde(skip)]
    pub delete_while_packing: bool,
    /// Mount the source game's archives at `source_extracted_dir` instead of reading an extraction.
    pub source_archives: bool,
    pub update_runtime_ini: bool,
    /// Always "og" (BTDX v1).
    pub fo4_ba2_target: String,
    pub upgrade: bool,
    pub hydrate_upgrade_from_deployed: bool,
    /// Stamped into SNAM; target for upgrades.
    pub mod_version: Option<String>,
    /// Override; else read from the deployed ESM SNAM.
    pub upgrade_from: Option<String>,
    pub upgrade_manifest_path: Option<PathBuf>,
}

impl Default for RegenOptions {
    fn default() -> Self {
        Self {
            deploy: true,
            ba2_mode: Ba2Mode::Packed,
            archive_max_bytes: UNLIMITED_ARCHIVE_MAX_BYTES,
            ba2_compression_level: None,
            ba2_lz4: false,
            ba2_faster_archives: false,
            deploy_loose: false,
            workers: None,
            asset_workers: None,
            serialize_tracks: true,
            lod_mode: LodMode::HybridAtlas,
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
            nif_record_inputs: None,
            post_phases_skip: Vec::new(),
            re_use_land: false,
            write_land_cache: true,
            records_only: false,
            records_and_land: false,
            carry_interior_previs: false,
            fail_on_duplicate_form_ids: false,
            interior_cdx_only: false,
            previs_gpu: false,
            fo4_faces: Fo4Faces::default(),
            fo76_menu_video: None,
            build_precombines: true,
            generate_previs: true,
            emit_btd4: None,
            lod_terrain_btd: false,
            generate_anim_text_data: false,
            anim_text_data_native: false,
            validate_collision: false,
            validate_output: false,
            validation_warn_only: false,
            max_asset_failures: None,
            continue_on_error: true,
            max_seconds: None,
            deep_invariants: false,
            export_yaml: true,
            cpu_textures: false,
            asset_cache: regen_core::CacheMode::On,
            remove_stale_outputs: false,
            memory_report: false,
            direct_deploy_archives: false,
            stream_archives: false,
            delete_while_packing: false,
            source_archives: false,
            update_runtime_ini: true,
            fo4_ba2_target: "og".into(),
            upgrade: false,
            hydrate_upgrade_from_deployed: false,
            mod_version: None,
            upgrade_from: None,
            upgrade_manifest_path: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RegenResult {
    pub exit_code: i32,
    pub output_root: PathBuf,
    pub elapsed_seconds: f64,
    pub deployed: bool,
    pub failures: Vec<String>,
    pub warnings: Vec<String>,
}
