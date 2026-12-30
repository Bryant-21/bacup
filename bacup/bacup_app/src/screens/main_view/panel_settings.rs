use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

use bacup_driver::services::DeployState;
use bacup_driver::tales_ui::menu_presentation::menu_videos;
use bacup_driver::{
    Fo4Faces, Fo76Source, InstallLocation, InstallTarget, LodMode, LodProfile, PairId, ResumePhase, RunMode, RunRequest,
};
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};

use super::progress_estimate::WeightOptions;
use crate::project::ProjectId;
use crate::screens::setup::paths::{CLEANUP_EXTRACTED_KEY, CLEANUP_MOD_OUTPUT_KEY, READ_SOURCE_ARCHIVES_KEY};
use crate::settings_store::SettingsStore;

pub const DEFAULT_ARCHIVE_MAX_GB: u32 = 8;
const ARCHIVE_MAX_GB_RANGE: std::ops::RangeInclusive<u32> = 1..=16;
const DEPLOY_FORMAT_MIGRATION_KEY: &str = "deploy_format_standard_default_v1";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeployFormat {
    #[default]
    Standard,
    Loose,
}

impl DeployFormat {
    fn as_str(self) -> &'static str {
        match self {
            DeployFormat::Standard => "standard",
            DeployFormat::Loose => "loose",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadContext {
    /// A Fallout 76 Public Test Server root is configured; without one the source is always retail.
    pub has_playtest_root: bool,
    pub recommended_workers: u32,
    /// CPU count minus one, at least 1: never offer every thread.
    pub max_workers: u32,
}

/// Settings keys persisted under the project's panel settings. `add_archives_to_ini`, `upgrade`
/// and `re_use_land` are deliberately not keys: they live in memory only.
/// Shared with setup, whose game paths step has the same switch.
pub const CONVERT_FALLOUT3_KEY: &str = "convert_fallout3";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    InstallLocation,
    InstallPath,
    Mo2UseProfileIni,
    Fo76Source,
    ArchiveMaxGb,
    DeployFormat,
    Ba2Compression,
    Ba2Lz4,
    Ba2FasterArchives,
    Workers,
    LodProfile,
    AtlasMipFlooding,
    TextureLandscapeMipFlooding,
    StreamArchives,
    DeleteWhilePacking,
    FullLogging,
    ContinueOnError,
    InstallDevtools,
    InstallF4fs,
    BuildPrecombines,
    GeneratePrevis,
    PrevisGpu,
    InteriorCdxOnly,
    NativeAssets,
    PbrWithoutShaders,
    ReplaceFo4Materials,
    UpgradeFo4Materials,
    RecoveryPhase,
    TalesConfigEdits,
    ExcludedMods,
    StarfieldDlc,
    ConvertFallout3,
    Fo4MorphFaces,
    Fo4Hair,
    FramePowerArmor,
    BakeLighting,
    BakeExteriors,
    BakeWorld,
    WriteLodl,
    Fo76MenuVideo,
}

impl Key {
    pub const ALL: [Key; 40] = [
        Key::InstallLocation,
        Key::InstallPath,
        Key::Mo2UseProfileIni,
        Key::Fo76Source,
        Key::ArchiveMaxGb,
        Key::DeployFormat,
        Key::Ba2Compression,
        Key::Ba2Lz4,
        Key::Ba2FasterArchives,
        Key::Workers,
        Key::LodProfile,
        Key::AtlasMipFlooding,
        Key::TextureLandscapeMipFlooding,
        Key::StreamArchives,
        Key::DeleteWhilePacking,
        Key::FullLogging,
        Key::ContinueOnError,
        Key::InstallDevtools,
        Key::InstallF4fs,
        Key::BuildPrecombines,
        Key::GeneratePrevis,
        Key::PrevisGpu,
        Key::InteriorCdxOnly,
        Key::NativeAssets,
        Key::PbrWithoutShaders,
        Key::ReplaceFo4Materials,
        Key::UpgradeFo4Materials,
        Key::RecoveryPhase,
        Key::TalesConfigEdits,
        Key::ExcludedMods,
        Key::StarfieldDlc,
        Key::ConvertFallout3,
        Key::Fo4MorphFaces,
        Key::Fo4Hair,
        Key::FramePowerArmor,
        Key::BakeLighting,
        Key::BakeExteriors,
        Key::BakeWorld,
        Key::WriteLodl,
        Key::Fo76MenuVideo,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Key::InstallLocation => "install_location",
            Key::InstallPath => "install_path",
            Key::Mo2UseProfileIni => "mo2_use_profile_ini",
            Key::Fo76Source => "fo76_source",
            Key::ArchiveMaxGb => "archive_max_gb",
            Key::DeployFormat => "deploy_format",
            Key::Ba2Compression => "ba2_compression",
            Key::Ba2Lz4 => "ba2_lz4",
            Key::Ba2FasterArchives => "ba2_faster_archives",
            Key::Workers => "workers",
            Key::LodProfile => "lod_profile",
            Key::AtlasMipFlooding => "atlas_mip_flooding",
            Key::TextureLandscapeMipFlooding => "texture_landscape_mip_flooding",
            Key::StreamArchives => "stream_archives",
            Key::DeleteWhilePacking => "delete_while_packing",
            Key::FullLogging => "full_logging",
            Key::ContinueOnError => "continue_on_error",
            Key::InstallDevtools => "install_devtools",
            Key::InstallF4fs => "install_f4fs",
            Key::BuildPrecombines => "build_precombines",
            Key::GeneratePrevis => "generate_previs",
            Key::PrevisGpu => "previs_gpu",
            Key::InteriorCdxOnly => "interior_cdx_only",
            Key::NativeAssets => "native_assets",
            Key::PbrWithoutShaders => "pbr_without_shaders",
            Key::ReplaceFo4Materials => "replace_fo4_materials",
            Key::UpgradeFo4Materials => "upgrade_fo4_materials",
            Key::RecoveryPhase => "recovery_phase",
            Key::TalesConfigEdits => "tales_config_edits",
            Key::ExcludedMods => "excluded_mods",
            Key::StarfieldDlc => "starfield_dlc",
            Key::ConvertFallout3 => CONVERT_FALLOUT3_KEY,
            Key::Fo4MorphFaces => "fo4_morph_faces",
            Key::Fo4Hair => "fo4_hair",
            Key::FramePowerArmor => "frame_power_armor",
            Key::BakeLighting => "bake_lighting",
            Key::BakeExteriors => "bake_exteriors",
            Key::BakeWorld => "bake_world",
            Key::WriteLodl => "write_lodl",
            Key::Fo76MenuVideo => "fo76_menu_video",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PanelSettings {
    pub project: ProjectId,
    pub pair: PairId,
    /// Every further pair the project can convert; [`PanelSettings::chain`] is what this player converts.
    pub full_chain: &'static [PairId],
    pub install_location: InstallLocation,
    pub install_path: String,
    pub mo2_use_profile_ini: bool,
    pub fo76_source: Fo76Source,
    pub archive_max_gb: u32,
    pub deploy_format: DeployFormat,
    /// None = default (recommended); else 1, 6 or 9.
    pub ba2_compression: Option<u8>,
    pub ba2_lz4: bool,
    /// Asciim0v's Faster Archives layout (Fallout 4 archives, LZ4-frame chunks); exclusive with `ba2_lz4`.
    pub ba2_faster_archives: bool,
    /// 0 = let the driver decide.
    pub workers: u32,
    pub lod_profile: LodProfile,
    pub atlas_mip_flooding: bool,
    pub texture_landscape_mip_flooding: bool,
    pub stream_archives: bool,
    pub delete_while_packing: bool,
    pub full_logging: bool,
    pub continue_on_error: bool,
    pub install_devtools: bool,
    pub install_f4fs: bool,
    pub build_precombines: bool,
    pub generate_previs: bool,
    pub previs_gpu: bool,
    pub interior_cdx_only: bool,
    pub native_assets: bool,
    pub pbr_without_shaders: bool,
    pub replace_fo4_materials: bool,
    pub upgrade_fo4_materials: bool,
    pub recovery_phase: ResumePhase,
    /// Pending Tales Config edits, written into the installed ini on companion deploy.
    pub tales_config_edits: BTreeMap<String, String>,
    /// Companion mods whose switch is off.
    pub excluded_mods: Vec<String>,
    /// To The Stars: merge the installed Starfield DLC masters (default off).
    pub starfield_dlc: bool,
    /// Legends of the Wasteland: Fallout 3 after New Vegas (default on). Off = no Fallout 3 needed.
    pub convert_fallout3: bool,
    /// In memory only: with New Vegas converted and Fallout 3 not yet, Convert runs Fallout 3 alone.
    pub keep_new_vegas: bool,
    /// Legends of the Wasteland: FO4's head in the shape and texture of the FNV/FO3 face instead of the FNV/FO3 head (default off).
    pub fo4_morph_faces: bool,
    /// With `fo4_morph_faces`: NPCs wear FO4's hair where FO4 has their FNV/FO3 hairstyle (default off).
    pub fo4_hair: bool,
    pub frame_power_armor: bool,
    /// Baked Lighting (WIP): a regen runs a fresh interior lighting bake afterwards (FO4 targets; default off).
    pub bake_lighting: bool,
    /// Baked World (WIP): a regen runs the F4FS world bake for every exterior worldspace afterwards (FO4 targets; default off).
    pub bake_world: bool,
    /// Write the F4FS `.lodl` landscape file after a fo76:fo4 regen (default off).
    pub write_lodl: bool,
    /// "Bake lighting": exterior worldspaces baked beside the interiors, comma-separated EditorIDs (default none).
    pub bake_exteriors: String,
    /// Intro Video: the picked FO76 main-menu video's Steam manifest (`menu_videos`); None = the installed video.
    /// Conversions use it only while the section's (unsaved) toggle is on and the video is downloaded.
    pub fo76_menu_video: Option<u64>,
    /// In memory only: the toggle exists but is never enabled with the offered formats.
    pub add_archives_to_ini: bool,
    /// In memory only: "Upgrade existing deployment".
    pub upgrade: bool,
    /// In memory only.
    pub re_use_land: bool,
    /// Setup keys, read-only here; a missing key is false.
    pub cleanup_mod_output_after_deploy: bool,
    pub cleanup_extracted_after_deploy: bool,
    pub source_archives: bool,
}

impl PanelSettings {
    pub fn defaults(project: ProjectId, pair: PairId, context: LoadContext) -> Self {
        Self {
            project,
            pair,
            full_chain: crate::project::profile(project).filter(|profile| profile.pair == pair).map_or(&[], |profile| profile.chain),
            install_location: InstallLocation::Mo2,
            install_path: String::new(),
            mo2_use_profile_ini: true,
            fo76_source: Fo76Source::Retail,
            archive_max_gb: DEFAULT_ARCHIVE_MAX_GB,
            deploy_format: DeployFormat::Standard,
            ba2_compression: None,
            ba2_lz4: false,
            ba2_faster_archives: false,
            workers: context.recommended_workers.min(context.max_workers),
            lod_profile: LodProfile::HighQuality,
            atlas_mip_flooding: false,
            texture_landscape_mip_flooding: false,
            stream_archives: false,
            delete_while_packing: false,
            full_logging: false,
            continue_on_error: true,
            install_devtools: false,
            install_f4fs: false,
            build_precombines: true,
            generate_previs: true,
            previs_gpu: true,
            interior_cdx_only: false,
            native_assets: false,
            pbr_without_shaders: false,
            replace_fo4_materials: true,
            upgrade_fo4_materials: false,
            recovery_phase: ResumePhase::Lodgen,
            tales_config_edits: BTreeMap::new(),
            excluded_mods: super::companion_mods::default_excluded_mods(),
            starfield_dlc: false,
            convert_fallout3: true,
            keep_new_vegas: true,
            fo4_morph_faces: false,
            fo4_hair: false,
            frame_power_armor: false,
            bake_lighting: false,
            bake_world: false,
            write_lodl: false,
            bake_exteriors: String::new(),
            fo76_menu_video: Some(menu_videos::RECOMMENDED),
            add_archives_to_ini: true,
            upgrade: false,
            re_use_land: false,
            cleanup_mod_output_after_deploy: false,
            cleanup_extracted_after_deploy: false,
            // As `load`: a project reads its game's archives unless setup turned that off.
            source_archives: true,
        }
    }

    /// Bad values fall back to the default. A project that never stored a deploy format gets `standard` written
    /// (once, with the migration marker).
    pub fn load(
        store: &SettingsStore,
        settings: &mut ToolkitSettings,
        project: ProjectId,
        pair: PairId,
        context: LoadContext,
    ) -> Self {
        let mut this = Self::defaults(project, pair, context);
        let get = |key: Key| store.panel_get(settings, project, key.name());
        let flag = |key: Key, default: bool| get(key).map_or(default, |value| truthy(&value));
        let text = |key: Key| get(key).and_then(|value| value.as_str().map(|text| text.trim().to_lowercase()));
        let parse = |text: String| Value::String(text);

        this.install_location = text(Key::InstallLocation).and_then(|t| serde_json::from_value::<InstallLocation>(parse(t)).ok()).unwrap_or(InstallLocation::Mo2);
        this.install_path = get(Key::InstallPath).and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        this.mo2_use_profile_ini = flag(Key::Mo2UseProfileIni, true);
        this.fo76_source = if context.has_playtest_root {
            text(Key::Fo76Source).and_then(|t| serde_json::from_value::<Fo76Source>(parse(t)).ok()).unwrap_or_default()
        } else {
            Fo76Source::Retail
        };
        this.archive_max_gb = get(Key::ArchiveMaxGb)
            .and_then(|value| value.as_i64())
            .map_or(DEFAULT_ARCHIVE_MAX_GB, |gb| gb.clamp(*ARCHIVE_MAX_GB_RANGE.start() as i64, *ARCHIVE_MAX_GB_RANGE.end() as i64) as u32);
        let saved_format = text(Key::DeployFormat).and_then(|t| match t.as_str() {
            "standard" => Some(DeployFormat::Standard),
            "loose" => Some(DeployFormat::Loose),
            _ => None,
        });
        this.deploy_format = saved_format.unwrap_or_default();
        let migrated = store.panel_get(settings, project, DEPLOY_FORMAT_MIGRATION_KEY).is_some_and(|v| truthy(&v));
        let needs_migration = saved_format.is_none() || !migrated;
        this.ba2_compression = get(Key::Ba2Compression).and_then(|v| v.as_u64()).and_then(|level| match level {
            1 | 6 | 9 => Some(level as u8),
            _ => None,
        });
        this.ba2_lz4 = flag(Key::Ba2Lz4, false);
        this.ba2_faster_archives = !this.ba2_lz4 && flag(Key::Ba2FasterArchives, false);
        this.workers = get(Key::Workers)
            .and_then(|value| value.as_i64())
            .map_or(this.workers, |saved| saved.clamp(0, i64::from(context.max_workers)) as u32);
        this.lod_profile = match text(Key::LodProfile).as_deref() {
            Some("performance") => LodProfile::Performance,
            _ => LodProfile::HighQuality,
        };
        this.atlas_mip_flooding = flag(Key::AtlasMipFlooding, false);
        this.texture_landscape_mip_flooding = flag(Key::TextureLandscapeMipFlooding, false);
        this.stream_archives = flag(Key::StreamArchives, false);
        this.delete_while_packing = flag(Key::DeleteWhilePacking, false);
        this.full_logging = flag(Key::FullLogging, false);
        this.continue_on_error = flag(Key::ContinueOnError, true);
        this.install_devtools = flag(Key::InstallDevtools, false);
        this.install_f4fs = flag(Key::InstallF4fs, false);
        this.build_precombines = flag(Key::BuildPrecombines, true);
        this.generate_previs = flag(Key::GeneratePrevis, true);
        this.previs_gpu = flag(Key::PrevisGpu, true);
        this.interior_cdx_only = flag(Key::InteriorCdxOnly, false);
        this.native_assets = flag(Key::NativeAssets, false);
        this.pbr_without_shaders = flag(Key::PbrWithoutShaders, false);
        this.replace_fo4_materials = flag(Key::ReplaceFo4Materials, true);
        this.upgrade_fo4_materials = flag(Key::UpgradeFo4Materials, false);
        this.starfield_dlc = flag(Key::StarfieldDlc, false);
        this.convert_fallout3 = flag(Key::ConvertFallout3, true);
        this.fo4_morph_faces = flag(Key::Fo4MorphFaces, false);
        this.fo4_hair = flag(Key::Fo4Hair, false);
        this.frame_power_armor = flag(Key::FramePowerArmor, false);
        this.bake_lighting = flag(Key::BakeLighting, false);
        this.bake_world = flag(Key::BakeWorld, false);
        this.write_lodl = flag(Key::WriteLodl, false);
        this.fo76_menu_video = match text(Key::Fo76MenuVideo).as_deref() {
            Some("installed") => None,
            Some(manifest) => manifest.parse().ok().filter(|m| menu_videos::by_manifest(*m).is_some()).or(this.fo76_menu_video),
            None => this.fo76_menu_video,
        };
        this.bake_exteriors = get(Key::BakeExteriors).and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        this.recovery_phase = text(Key::RecoveryPhase)
            .map(|t| t.replace(['-', ' '], "_"))
            .and_then(|t| serde_json::from_value::<ResumePhase>(parse(t)).ok())
            .unwrap_or(ResumePhase::Lodgen);
        this.tales_config_edits = match get(Key::TalesConfigEdits) {
            Some(Value::Object(edits)) => edits.iter().map(|(k, v)| (k.clone(), value_text(v))).collect(),
            _ => BTreeMap::new(),
        };
        this.excluded_mods = match get(Key::ExcludedMods) {
            Some(Value::Array(names)) => names.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect(),
            _ => this.excluded_mods,
        };
        let setup_flag = |key: &str| store.setup_get(settings, project, key).is_some_and(|value| truthy(&value));
        this.cleanup_mod_output_after_deploy = setup_flag(CLEANUP_MOD_OUTPUT_KEY);
        this.cleanup_extracted_after_deploy = setup_flag(CLEANUP_EXTRACTED_KEY);
        this.source_archives = store.setup_get(settings, project, READ_SOURCE_ARCHIVES_KEY).is_none_or(|value| truthy(&value));
        if needs_migration {
            store.panel_set(settings, project, Key::DeployFormat.name(), json!(this.deploy_format.as_str()));
            store.panel_set(settings, project, DEPLOY_FORMAT_MIGRATION_KEY, json!(true));
            if let Err(error) = store.save(settings) {
                eprintln!("cannot save deploy format migration: {error}");
            }
        }
        this
    }

    fn value(&self, key: Key) -> Value {
        match key {
            Key::InstallLocation => json!(self.install_location),
            Key::InstallPath => json!(self.install_path),
            Key::Mo2UseProfileIni => json!(self.mo2_use_profile_ini),
            Key::Fo76Source => json!(self.fo76_source),
            Key::ArchiveMaxGb => json!(self.archive_max_gb),
            Key::DeployFormat => json!(self.deploy_format.as_str()),
            Key::Ba2Compression => json!(self.ba2_compression),
            Key::Ba2Lz4 => json!(self.ba2_lz4),
            Key::Ba2FasterArchives => json!(self.ba2_faster_archives),
            Key::Workers => json!(self.workers),
            Key::LodProfile => json!(self.lod_profile),
            Key::AtlasMipFlooding => json!(self.atlas_mip_flooding),
            Key::TextureLandscapeMipFlooding => json!(self.texture_landscape_mip_flooding),
            Key::StreamArchives => json!(self.stream_archives),
            Key::DeleteWhilePacking => json!(self.delete_while_packing),
            Key::FullLogging => json!(self.full_logging),
            Key::ContinueOnError => json!(self.continue_on_error),
            Key::InstallDevtools => json!(self.install_devtools),
            Key::InstallF4fs => json!(self.install_f4fs),
            Key::BuildPrecombines => json!(self.build_precombines),
            Key::GeneratePrevis => json!(self.generate_previs),
            Key::PrevisGpu => json!(self.previs_gpu),
            Key::InteriorCdxOnly => json!(self.interior_cdx_only),
            Key::NativeAssets => json!(self.native_assets),
            Key::PbrWithoutShaders => json!(self.pbr_without_shaders),
            Key::ReplaceFo4Materials => json!(self.replace_fo4_materials),
            Key::UpgradeFo4Materials => json!(self.upgrade_fo4_materials),
            Key::RecoveryPhase => json!(self.recovery_phase),
            Key::TalesConfigEdits => json!(self.tales_config_edits),
            Key::ExcludedMods => json!(self.excluded_mods),
            Key::StarfieldDlc => json!(self.starfield_dlc),
            Key::ConvertFallout3 => json!(self.convert_fallout3),
            Key::Fo4MorphFaces => json!(self.fo4_morph_faces),
            Key::Fo4Hair => json!(self.fo4_hair),
            Key::FramePowerArmor => json!(self.frame_power_armor),
            Key::BakeLighting => json!(self.bake_lighting),
            Key::BakeExteriors => json!(self.bake_exteriors),
            Key::BakeWorld => json!(self.bake_world),
            Key::WriteLodl => json!(self.write_lodl),
            Key::Fo76MenuVideo => json!(self.fo76_menu_video.map_or_else(|| "installed".to_owned(), |m| m.to_string())),
        }
    }

    pub fn persist(&self, store: &SettingsStore, settings: &mut ToolkitSettings, key: Key) -> io::Result<()> {
        store.panel_set(settings, self.project, key.name(), self.value(key));
        store.save(settings)
    }

    pub fn persist_all(&self, store: &SettingsStore, settings: &mut ToolkitSettings) -> io::Result<()> {
        for key in Key::ALL {
            store.panel_set(settings, self.project, key.name(), self.value(key));
        }
        store.save(settings)
    }

    pub fn is_default_pair(&self) -> bool {
        self.pair == PairId::Fo76Fo4
    }

    pub fn pairs(&self) -> Vec<PairId> {
        std::iter::once(self.pair).chain(self.chain().iter().copied()).collect()
    }

    pub fn chain(&self) -> &'static [PairId] {
        if self.convert_fallout3 { self.full_chain } else { &[] }
    }

    pub fn profile(&self) -> &'static crate::project::Profile {
        crate::project::chosen_profile(self.project, self.convert_fallout3).expect("known project")
    }

    /// The conversion builds FNV/FO3 NPC faces, which the FO4 face-morph option applies to.
    pub fn converts_fnv_faces(&self) -> bool {
        self.pairs().iter().any(|pair| matches!(pair, PairId::FnvFo4 | PairId::Fo3Fo4))
    }

    /// hybrid-atlas consumes FO76 BTO tiles; every other pair generates from records.
    pub fn lod_mode(&self) -> LodMode {
        match self.pair {
            PairId::Fo76Fo4 => LodMode::HybridAtlas,
            _ => LodMode::Generate,
        }
    }

    pub fn native_assets_effective(&self) -> bool {
        self.native_assets && matches!(self.pair, PairId::Fo76Fo4 | PairId::StarfieldFo4)
    }

    pub fn bake_lighting_effective(&self) -> bool {
        self.bake_lighting && self.pair != PairId::Fo4Starfield
    }

    pub fn bake_world_effective(&self) -> bool {
        self.bake_world && self.pair != PairId::Fo4Starfield
    }

    /// The `.lodl` is built from a FO76 .btd and flowmaps: fo76:fo4 only.
    pub fn write_lodl_effective(&self) -> bool {
        self.write_lodl && self.pair == PairId::Fo76Fo4
    }

    pub fn upgrade_fo4_materials_effective(&self) -> bool {
        self.upgrade_fo4_materials && self.native_assets && self.is_default_pair()
    }

    /// Stream mode: full fo76:fo4 builds packing standard archives, nothing that changes them.
    pub fn stream_archives_effective(&self, mode: RunMode) -> bool {
        self.stream_archives
            && self.deploy_format == DeployFormat::Standard
            && self.is_default_pair()
            && self.ba2_compression.is_none()
            && !self.ba2_lz4
            && !self.upgrade_fo4_materials_effective()
            && mode != RunMode::Upgrade
    }

    pub fn deploys(&self) -> bool {
        self.install_location != InstallLocation::None
    }

    pub fn needs_install_folder(&self) -> bool {
        matches!(self.install_location, InstallLocation::Mo2 | InstallLocation::Vortex)
    }

    pub fn install_folder_missing(&self) -> bool {
        self.needs_install_folder() && self.install_path.trim().is_empty()
    }

    pub fn convert_mode(&self, upgrade_requires_full: bool) -> RunMode {
        if self.upgrade && !upgrade_requires_full { RunMode::Upgrade } else { RunMode::Full }
    }

    pub fn weight_options(&self, start_phase: ResumePhase) -> WeightOptions {
        WeightOptions {
            pair: self.pair,
            lod_mode: self.lod_mode(),
            packed: self.deploy_format != DeployFormat::Loose,
            deploy: self.deploys(),
            build_precombines: self.build_precombines,
            previs: self.generate_previs,
            upgrade_fo4_materials: self.upgrade_fo4_materials_effective(),
            bake_lighting: self.bake_lighting_effective(),
            bake_world: self.bake_world_effective(),
            start_phase,
        }
    }

    /// Fields the panel does not own (store paths, record scope, signature exclusions, upgrade manifest) stay at the
    /// driver's defaults, which resolve them from settings and the pair.
    pub fn build_request(&self, mode: RunMode) -> RunRequest {
        let loose = self.deploy_format == DeployFormat::Loose;
        let native = self.native_assets_effective();
        let default_pair = self.is_default_pair();
        // Fusion tools and shaders are F4SE plugins: nothing to install into Starfield.
        let fo4_target = self.pair != PairId::Fo4Starfield;
        RunRequest {
            mode,
            pair: self.pair,
            // With Fallout 3 switched off, an FO3.esm of an earlier run must still go: it cannot load without FNV.esm.
            chain: if mode == RunMode::Undeploy { self.full_chain } else { self.chain() }.to_vec(),
            fo76_source: self.fo76_source,
            fo76_menu_video: if default_pair { super::intro_video::conversion_video(self.fo76_menu_video) } else { None },
            starfield_dlc: self.pair == PairId::StarfieldFo4 && self.starfield_dlc,
            fo4_faces: Fo4Faces { morphs: self.converts_fnv_faces() && self.fo4_morph_faces, fo4_hair: self.fo4_hair },
            frame_power_armor: self.converts_fnv_faces() && self.frame_power_armor,
            deploy: self.deploys(),
            install: InstallTarget {
                location: self.install_location,
                path: (self.needs_install_folder() && !self.install_path.trim().is_empty())
                    .then(|| PathBuf::from(self.install_path.trim())),
                mo2_use_profile_ini: self.mo2_use_profile_ini,
                // `add_archives_to_ini` only applies to expanded archives, which the UI never offers.
                add_archives_to_ini: true,
            },
            deploy_loose: loose,
            archive_max_size_gb: loose.then_some(f64::from(self.archive_max_gb)),
            ba2_compression_level: if self.ba2_lz4 || self.ba2_faster_archives { None } else { self.ba2_compression },
            ba2_lz4: self.ba2_lz4 && !loose,
            ba2_faster_archives: self.ba2_faster_archives && !self.ba2_lz4 && !loose,
            stream_archives: self.stream_archives_effective(mode),
            delete_while_packing: self.delete_while_packing && !loose,
            install_devtools: fo4_target && self.install_devtools,
            install_f4fs: fo4_target && self.install_f4fs,
            tales_config_edits: self.tales_config_edits.clone(),
            excluded_mods: self.excluded_mods.clone(),
            bake_lighting: self.bake_lighting_effective(),
            bake_world: self.bake_world_effective(),
            write_lodl: self.write_lodl_effective(),
            bake_exteriors: self.bake_exteriors.split(',').map(str::trim).filter(|w| !w.is_empty()).map(str::to_owned).collect(),
            native_assets: native,
            pbr_without_shaders: self.pbr_without_shaders,
            replace_fo4_materials: default_pair && native && self.replace_fo4_materials,
            upgrade_fo4_materials: self.upgrade_fo4_materials_effective(),
            lod_mode: Some(self.lod_mode()),
            lod_profile: self.lod_profile,
            lod_atlas_mip_flooding: Some(self.atlas_mip_flooding),
            texture_landscape_mip_flooding: self.texture_landscape_mip_flooding,
            re_use_land: self.re_use_land,
            build_precombines: self.build_precombines,
            generate_previs: self.generate_previs,
            previs_gpu: self.previs_gpu,
            interior_cdx_only: self.interior_cdx_only,
            generate_anim_text_data: true,
            anim_text_data_native: true,
            full_logging: self.full_logging,
            memory_report: self.full_logging,
            continue_on_error: self.continue_on_error,
            cleanup_mod_output_after_deploy: self.cleanup_mod_output_after_deploy,
            cleanup_extracted_after_deploy: self.cleanup_extracted_after_deploy,
            source_archives: self.source_archives,
            workers: (self.workers > 0).then_some(self.workers),
            ..RunRequest::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionGates {
    pub can_convert: bool,
    pub can_deploy_existing: bool,
    pub can_deploy_companions: bool,
    pub can_undeploy: bool,
}

impl ActionGates {
    /// `run_active`: any project's job is running (one job at a time across projects).
    pub fn new(deploy: &DeployState, run_active: bool, cleanup_deleting: bool, location: InstallLocation) -> Self {
        let free = !run_active && !cleanup_deleting;
        Self {
            can_convert: free && deploy.can_convert,
            can_deploy_existing: free && deploy.can_deploy_existing,
            can_deploy_companions: free && deploy.can_deploy_companions && location != InstallLocation::None,
            can_undeploy: free && deploy.can_undeploy,
        }
    }

    /// The Resume button: default pair only; full-rebuild phases need Convert, others need an existing ESM.
    pub fn can_resume(&self, default_pair: bool, phase: ResumePhase) -> bool {
        default_pair && if phase.is_full_rebuild() { self.can_convert } else { self.can_deploy_existing }
    }

    pub fn can_repair_tales_features(&self, default_pair: bool) -> bool {
        default_pair && self.can_deploy_existing
    }
}

/// Settings files written by other tools store flags as booleans, numbers or strings.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Null => false,
        _ => true,
    }
}

fn value_text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTEXT: LoadContext = LoadContext { has_playtest_root: true, recommended_workers: 6, max_workers: 11 };

    fn open(dir: &std::path::Path) -> ToolkitSettings {
        ToolkitSettings::from_path(dir.join("toolkit_settings.json"), dir.join("editor_settings.json"))
    }

    fn fresh() -> PanelSettings {
        PanelSettings::defaults("appalachia", PairId::Fo76Fo4, CONTEXT)
    }

    fn request(edit: impl FnOnce(&mut PanelSettings)) -> RunRequest {
        let mut settings = fresh();
        edit(&mut settings);
        settings.build_request(RunMode::Full)
    }

    fn load_with(saved: Value, project: ProjectId, context: LoadContext) -> PanelSettings {
        let dir = tempfile::tempdir().unwrap();
        let file = json!({"workspaces": {"appalachia": saved}});
        std::fs::write(dir.path().join("toolkit_settings.json"), file.to_string()).unwrap();
        let mut settings = open(dir.path());
        let pair = crate::project::profile(project).unwrap().pair;
        PanelSettings::load(&SettingsStore, &mut settings, project, pair, context)
    }

    #[test]
    fn the_wasteland_project_converts_new_vegas_then_fallout_3() {
        let wasteland = load_with(json!({}), "wasteland", CONTEXT);
        assert_eq!(wasteland.pairs(), [PairId::FnvFo4, PairId::Fo3Fo4]);
        let request = wasteland.build_request(RunMode::Full);
        assert_eq!((request.pair, request.chain.as_slice()), (PairId::FnvFo4, &[PairId::Fo3Fo4][..]));
        assert_eq!(bacup_driver::regen::chain::check_request(&request), Ok(()));
        assert!(fresh().build_request(RunMode::Full).chain.is_empty());
    }

    #[test]
    fn without_fallout_3_the_wasteland_converts_new_vegas_only_and_undeploys_both() {
        let mut wasteland = load_with(json!({}), "wasteland", CONTEXT);
        assert_eq!(wasteland.profile().source_games, ["fnv", "fo3"]);
        wasteland.convert_fallout3 = false;
        assert_eq!(wasteland.build_request(RunMode::Full).pairs(), [PairId::FnvFo4]);
        assert_eq!(wasteland.build_request(RunMode::Undeploy).pairs(), [PairId::FnvFo4, PairId::Fo3Fo4]);
        assert_eq!(wasteland.profile().source_games, ["fnv"]);
    }

    #[test]
    fn request_cleanup_flags_come_from_setup_keys_and_default_false() {
        let missing = load_with(json!({}), "appalachia", CONTEXT).build_request(RunMode::Full);
        assert!(!missing.cleanup_mod_output_after_deploy && !missing.cleanup_extracted_after_deploy);
        let stored = json!({CLEANUP_MOD_OUTPUT_KEY: true, CLEANUP_EXTRACTED_KEY: true});
        let request = load_with(stored, "appalachia", CONTEXT).build_request(RunMode::Full);
        assert!(request.cleanup_mod_output_after_deploy && request.cleanup_extracted_after_deploy);
    }

    #[test]
    fn default_workers_never_exceed_the_cap() {
        let limited = LoadContext { recommended_workers: 20, max_workers: 7, ..CONTEXT };
        assert_eq!(PanelSettings::defaults("appalachia", PairId::Fo76Fo4, limited).workers, 7);
    }

    #[test]
    fn load_reads_the_baseline_file_format_for_a_secondary_project() {
        let saved = json!({"conversion_projects": {"north": {
            "install_location": "Vortex", "install_path": "D:\\Vortex\\mods\\X", "mo2_use_profile_ini": false,
            "deploy_format": "loose", "archive_max_gb": 40, "ba2_compression": 6, "workers": 99,
            "lod_profile": "performance", "atlas_mip_flooding": true, "texture_landscape_mip_flooding": true,
            "stream_archives": true, "full_logging": true, "continue_on_error": false,
            "install_devtools": true, "install_f4fs": false, "build_precombines": false, "generate_previs": false,
            "interior_cdx_only": true, "native_assets": true, "replace_fo4_materials": false,
            "upgrade_fo4_materials": true, "recovery_phase": "Terrain-Assets",
            "tales_config_edits": {"iFoo": "3", "bBar": true},
            "excluded_mods": ["B21_Teams"],
        }}});
        let s = load_with(saved, "north", CONTEXT);
        assert_eq!(s.install_location, InstallLocation::Vortex);
        assert_eq!(s.install_path, "D:\\Vortex\\mods\\X");
        assert!(!s.mo2_use_profile_ini);
        assert_eq!((s.deploy_format, s.archive_max_gb, s.ba2_compression, s.workers), (DeployFormat::Loose, 16, Some(6), 11));
        assert_eq!(s.lod_profile, LodProfile::Performance);
        assert!(s.atlas_mip_flooding && s.texture_landscape_mip_flooding && s.stream_archives && s.full_logging);
        assert!(!s.continue_on_error && s.install_devtools && !s.install_f4fs);
        assert!(!s.build_precombines && !s.generate_previs && s.interior_cdx_only);
        assert!(s.native_assets && !s.replace_fo4_materials && s.upgrade_fo4_materials);
        assert_eq!(s.recovery_phase, ResumePhase::TerrainAssets);
        assert_eq!(s.tales_config_edits, BTreeMap::from([("iFoo".to_owned(), "3".to_owned()), ("bBar".to_owned(), "true".to_owned())]));
        assert_eq!((s.excluded_mods.as_slice(), s.build_request(RunMode::Full).excluded_mods), (["B21_Teams".to_owned()].as_slice(), vec!["B21_Teams".to_owned()]));
    }

    #[test]
    fn only_vertibird_travel_is_on_until_the_player_picks_more() {
        use bacup_driver::real_driver::nexus_companions;
        let asked = |saved: Value| -> Vec<&str> {
            let request = load_with(saved, "appalachia", CONTEXT).build_request(RunMode::Full);
            nexus_companions::required(&request).iter().map(|companion| companion.name.as_str()).collect()
        };
        let needed = ["fusion-framework-fo4", "fusion-papyrus-fo4", "B21_VertibirdTravel", "B21_TalesFromAppalachia", "B21_CND"];
        assert_eq!(asked(json!({})), needed);
        assert!(!asked(json!({"excluded_mods": ["B21_VertibirdTravel"]})).contains(&"B21_VertibirdTravel"));
        assert!(asked(json!({"excluded_mods": []})).contains(&"B21_Teams"), "saved picks stay");
    }

    #[test]
    fn load_falls_back_on_bad_values() {
        let saved = json!({"install_location": "elsewhere", "fo76_source": "playtest", "deploy_format": "expanded",
            "ba2_compression": 4, "workers": -3, "lod_profile": "native", "recovery_phase": "nope", "archive_max_gb": "x"});
        let s = load_with(saved, "appalachia", CONTEXT);
        assert_eq!(s.install_location, InstallLocation::Mo2);
        assert_eq!(s.fo76_source, Fo76Source::Playtest);
        assert_eq!((s.deploy_format, s.ba2_compression, s.workers), (DeployFormat::Standard, None, 0));
        assert_eq!((s.lod_profile, s.recovery_phase, s.archive_max_gb), (LodProfile::HighQuality, ResumePhase::Lodgen, 8));
    }

    #[test]
    fn playtest_needs_a_configured_root() {
        let no_root = LoadContext { has_playtest_root: false, ..CONTEXT };
        assert_eq!(load_with(json!({"fo76_source": "playtest"}), "appalachia", no_root).fo76_source, Fo76Source::Retail);
    }

    #[test]
    fn deploy_format_migration_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("toolkit_settings.json"),
            json!({"workspaces": {"appalachia": {"deploy_format": "loose"}}}).to_string(),
        )
        .unwrap();
        let mut settings = open(dir.path());
        let loaded = PanelSettings::load(&SettingsStore, &mut settings, "appalachia", PairId::Fo76Fo4, CONTEXT);
        assert_eq!(loaded.deploy_format, DeployFormat::Loose);
        let reopened = open(dir.path());
        assert_eq!(SettingsStore.panel_get(&reopened, "appalachia", DEPLOY_FORMAT_MIGRATION_KEY), Some(json!(true)));
        assert_eq!(SettingsStore.panel_get(&reopened, "appalachia", "deploy_format"), Some(json!("loose")));
    }

    #[test]
    fn every_key_round_trips_and_the_in_memory_ones_do_not_persist() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = open(dir.path());
        let mut edited = PanelSettings::defaults("stars", PairId::StarfieldFo4, CONTEXT);
        edited.install_location = InstallLocation::Game;
        edited.install_path = "E:\\mods\\x".into();
        edited.mo2_use_profile_ini = false;
        edited.deploy_format = DeployFormat::Loose;
        edited.archive_max_gb = 12;
        edited.ba2_compression = Some(9);
        edited.ba2_lz4 = true;
        edited.ba2_faster_archives = false;
        edited.workers = 3;
        edited.lod_profile = LodProfile::Performance;
        edited.atlas_mip_flooding = true;
        edited.texture_landscape_mip_flooding = true;
        edited.stream_archives = true;
        edited.delete_while_packing = true;
        edited.full_logging = true;
        edited.continue_on_error = false;
        edited.install_devtools = true;
        edited.install_f4fs = false;
        edited.build_precombines = false;
        edited.generate_previs = false;
        edited.interior_cdx_only = true;
        edited.native_assets = true;
        edited.pbr_without_shaders = true;
        edited.replace_fo4_materials = false;
        edited.upgrade_fo4_materials = true;
        edited.recovery_phase = ResumePhase::Pack;
        edited.tales_config_edits.insert("iX".into(), "1".into());
        edited.add_archives_to_ini = false;
        edited.upgrade = true;
        edited.re_use_land = true;
        edited.bake_lighting = true;
        edited.bake_exteriors = "Appalachia, Wasteland".into();
        edited.bake_world = true;
        edited.persist_all(&SettingsStore, &mut settings).unwrap();

        let loaded = PanelSettings::load(&SettingsStore, &mut open(dir.path()), "stars", PairId::StarfieldFo4, CONTEXT);
        let expected = PanelSettings { add_archives_to_ini: true, upgrade: false, re_use_land: false, ..edited.clone() };
        assert_eq!(loaded, expected);
        for key in Key::ALL {
            assert_eq!(SettingsStore.panel_get(&settings, "stars", key.name()), Some(edited.value(key)), "{key:?}");
        }
        let stored = SettingsStore.get(&settings, "conversion_projects").unwrap();
        assert!(stored["stars"].get("add_archives_to_ini").is_none() && stored["stars"].get("upgrade").is_none());
    }

    #[test]
    fn persist_writes_one_key_for_tales_at_the_top_level() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = open(dir.path());
        let mut s = fresh();
        s.workers = 2;
        s.persist(&SettingsStore, &mut settings, Key::Workers).unwrap();
        let reopened = open(dir.path());
        assert_eq!(SettingsStore.get(&reopened, "workers"), Some(json!(2)));
        assert_eq!(SettingsStore.get(&reopened, "native_assets"), None);
    }


    #[test]
    fn request_install_location_and_deploy() {
        for (location, deploy) in [
            (InstallLocation::Mo2, true),
            (InstallLocation::Game, true),
            (InstallLocation::Vortex, true),
            (InstallLocation::None, false),
        ] {
            let r = request(|s| s.install_location = location);
            assert_eq!((r.install.location, r.deploy), (location, deploy));
        }
    }

    #[test]
    fn request_install_path_only_for_folder_locations() {
        let mo2 = request(|s| s.install_path = " D:\\mods\\X ".into());
        assert_eq!(mo2.install.path, Some(PathBuf::from("D:\\mods\\X")));
        let game = request(|s| {
            s.install_location = InstallLocation::Game;
            s.install_path = "D:\\mods\\X".into();
        });
        assert_eq!(game.install.path, None);
        assert_eq!(request(|_| {}).install.path, None);
    }

    #[test]
    fn request_starfield_dlc_defaults_off_and_applies_to_to_the_stars_only() {
        assert!(!fresh().starfield_dlc);
        assert!(!request(|s| s.starfield_dlc = true).starfield_dlc);
        let mut stars = PanelSettings::defaults("stars", PairId::StarfieldFo4, CONTEXT);
        assert!(!stars.build_request(RunMode::Full).starfield_dlc);
        stars.starfield_dlc = true;
        assert!(stars.build_request(RunMode::Full).starfield_dlc);
    }

    #[test]
    fn request_fo4_faces_default_off_and_apply_to_the_wasteland_only() {
        assert!(!fresh().fo4_morph_faces && !fresh().fo4_hair);
        assert!(!request(|s| s.fo4_morph_faces = true).fo4_faces.morphs);
        let mut wasteland = load_with(json!({}), "wasteland", CONTEXT);
        assert_eq!(wasteland.build_request(RunMode::Full).fo4_faces, Fo4Faces::default());
        wasteland.fo4_morph_faces = true;
        wasteland.fo4_hair = true;
        assert_eq!(wasteland.build_request(RunMode::Full).fo4_faces, Fo4Faces { morphs: true, fo4_hair: true });
        assert!(load_with(json!({"fo4_hair": true}), "appalachia", CONTEXT).fo4_hair, "saved and loaded");
    }

    #[test]
    fn request_deploy_format_and_archive_size() {
        let standard = request(|_| {});
        assert_eq!((standard.deploy_loose, standard.archive_max_size_gb, standard.expanded_archives), (false, None, false));
        let loose = request(|s| {
            s.deploy_format = DeployFormat::Loose;
            s.archive_max_gb = 12;
        });
        assert_eq!((loose.deploy_loose, loose.archive_max_size_gb), (true, Some(12.0)));
    }

    #[test]
    fn request_lz4_disables_zlib_levels_streaming_and_loose_packing() {
        let mut s = PanelSettings::defaults("appalachia", PairId::Fo76Fo4, CONTEXT);
        s.ba2_lz4 = true;
        s.ba2_compression = Some(9);
        s.stream_archives = true;
        let r = s.build_request(RunMode::Full);
        assert!(r.ba2_lz4);
        assert_eq!(r.ba2_compression_level, None);
        assert!(!r.stream_archives);
        s.deploy_format = DeployFormat::Loose;
        assert!(!s.build_request(RunMode::Full).ba2_lz4);
    }

    #[test]
    fn faster_archives_is_off_until_picked() {
        for (saved, faster) in [
            (json!({}), false),
            (json!({"ba2_lz4": true}), false),
            (json!({"ba2_faster_archives": false}), false),
            (json!({"ba2_faster_archives": true, "ba2_compression": 9}), true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut settings = open(dir.path());
            for (key, value) in saved.as_object().unwrap() {
                SettingsStore.panel_set(&mut settings, "appalachia", key, value.clone());
            }
            let loaded = PanelSettings::load(&SettingsStore, &mut settings, "appalachia", PairId::Fo76Fo4, CONTEXT);
            assert_eq!(loaded.ba2_faster_archives, faster, "{saved}");
        }
    }

    #[test]
    fn request_faster_archives_packs_without_zlib_levels_streaming_or_loose() {
        let mut s = PanelSettings::defaults("appalachia", PairId::Fo76Fo4, CONTEXT);
        s.ba2_faster_archives = true;
        s.ba2_compression = Some(9);
        s.stream_archives = true;
        let r = s.build_request(RunMode::Full);
        assert!(r.ba2_faster_archives && !r.ba2_lz4);
        assert_eq!(r.ba2_compression_level, None);
        assert!(!r.stream_archives);
        s.deploy_format = DeployFormat::Loose;
        assert!(!s.build_request(RunMode::Full).ba2_faster_archives);
    }

    #[test]
    fn request_workers() {
        assert_eq!(request(|s| s.workers = 5).workers, Some(5));
        assert_eq!(request(|s| s.workers = 0).workers, None);
    }

    #[test]
    fn request_lod_profile_and_mode() {
        let r = request(|s| s.lod_profile = LodProfile::Performance);
        assert_eq!((r.lod_profile, r.lod_mode), (LodProfile::Performance, Some(LodMode::HybridAtlas)));
        let other = PanelSettings::defaults("north", PairId::SkyrimSeFo4, CONTEXT).build_request(RunMode::Full);
        assert_eq!((other.pair, other.lod_mode), (PairId::SkyrimSeFo4, Some(LodMode::Generate)));
    }

    #[test]
    fn delete_while_packing_is_off_by_default_and_needs_packed_archives() {
        assert!(!fresh().delete_while_packing && !request(|_| {}).delete_while_packing);
        assert!(request(|s| s.delete_while_packing = true).delete_while_packing);
        assert!(!request(|s| {
            s.delete_while_packing = true;
            s.deploy_format = DeployFormat::Loose;
        })
        .delete_while_packing);
    }

    #[test]
    fn request_stream_archives_only_where_supported() {
        assert!(request(|s| s.stream_archives = true).stream_archives);
        assert!(!request(|_| {}).stream_archives);
        assert!(!request(|s| {
            s.stream_archives = true;
            s.deploy_format = DeployFormat::Loose;
        })
        .stream_archives);
        assert!(!request(|s| {
            s.stream_archives = true;
            s.ba2_compression = Some(1);
        })
        .stream_archives);
        assert!(!request(|s| {
            s.stream_archives = true;
            s.native_assets = true;
            s.upgrade_fo4_materials = true;
        })
        .stream_archives);
        let mut s = fresh();
        s.stream_archives = true;
        assert!(!s.build_request(RunMode::Upgrade).stream_archives);
        let other = PanelSettings { stream_archives: true, ..PanelSettings::defaults("north", PairId::SkyrimSeFo4, CONTEXT) };
        assert!(!other.build_request(RunMode::Full).stream_archives);
    }

    #[test]
    fn request_full_logging_also_reports_memory() {
        let r = request(|s| s.full_logging = true);
        assert!(r.full_logging && r.memory_report);
        let off = request(|_| {});
        assert!(!off.full_logging && !off.memory_report);
    }

    #[test]
    fn request_precombines_previs_and_interior_index() {
        let r = request(|s| {
            s.build_precombines = false;
            s.generate_previs = false;
            s.interior_cdx_only = true;
        });
        assert!(!r.build_precombines && !r.generate_previs && r.interior_cdx_only);
        let on = request(|_| {});
        assert!(on.build_precombines && on.generate_previs && !on.interior_cdx_only);
        assert!(on.bake_exteriors.is_empty(), "the lighting bake is interiors only by default");
        assert!(!on.bake_lighting, "Baked Lighting is off by default");
        assert!(!on.bake_world, "Baked World is off by default");
        assert!(request(|s| s.bake_world = true).bake_world);
        assert!(!request(|s| s.bake_world = true).bake_lighting, "the world bake does not turn the lighting bake on");
        assert!(request(|s| s.bake_lighting = true).bake_lighting);
        assert_eq!(request(|s| s.bake_exteriors = " Appalachia, ,Wasteland".into()).bake_exteriors, ["Appalachia", "Wasteland"]);
        assert!(on.previs_gpu, "GPU previs is on by default");
        assert!(!request(|s| s.previs_gpu = false).previs_gpu);
    }

    #[test]
    fn request_native_assets_family() {
        let off = request(|s| {
            s.replace_fo4_materials = true;
            s.upgrade_fo4_materials = true;
        });
        assert!(!off.native_assets && !off.replace_fo4_materials && !off.upgrade_fo4_materials);
        let on = request(|s| {
            s.native_assets = true;
            s.upgrade_fo4_materials = true;
        });
        assert!(on.native_assets && on.replace_fo4_materials && on.upgrade_fo4_materials);
        let plain = request(|s| {
            s.native_assets = true;
            s.replace_fo4_materials = false;
        });
        assert!(plain.native_assets && !plain.replace_fo4_materials);
    }

    #[test]
    fn request_native_assets_on_starfield_is_native_only() {
        let s = PanelSettings { native_assets: true, ..PanelSettings::defaults("stars", PairId::StarfieldFo4, CONTEXT) };
        let r = s.build_request(RunMode::Full);
        assert!(r.native_assets && !r.replace_fo4_materials && !r.dense_land());
    }

    #[test]
    fn dense_land_is_always_on_and_never_installs_fusion_shaders() {
        // A stale saved `dense_land` is ignored.
        let mut s = load_with(json!({"dense_land": false}), "appalachia", CONTEXT);
        s.install_f4fs = false;
        let r = s.build_request(RunMode::Full);
        assert!(r.dense_land() && !r.install_f4fs && !r.native_assets);
    }

    #[test]
    fn fo76_menu_video_defaults_to_the_recommended_one_and_never_reaches_a_request_while_off() {
        let load = |saved: Value| load_with(saved, "appalachia", CONTEXT).fo76_menu_video;
        assert_eq!(load(json!({})), Some(menu_videos::RECOMMENDED));
        assert_eq!(load(json!({"fo76_menu_video": "installed"})), None);
        assert_eq!(load(json!({"fo76_menu_video": "4920367627857187076"})), Some(4920367627857187076));
        assert_eq!(load(json!({"fo76_menu_video": "123"})), Some(menu_videos::RECOMMENDED), "unknown manifest");
        let s = load_with(json!({}), "appalachia", CONTEXT);
        assert_eq!(s.value(Key::Fo76MenuVideo), json!("1608271094953765508"));
        // The section's toggle starts off every launch and is not a setting.
        assert_eq!(s.build_request(RunMode::Full).fo76_menu_video, None);
    }

    #[test]
    fn request_re_use_land_and_fixed_ui_overrides() {
        let r = request(|s| s.re_use_land = true);
        assert!(r.re_use_land);
        assert!(r.generate_anim_text_data && r.anim_text_data_native);
    }

    #[test]
    fn convert_mode_follows_the_upgrade_toggle() {
        let mut s = fresh();
        assert_eq!(s.convert_mode(false), RunMode::Full);
        s.upgrade = true;
        assert_eq!(s.convert_mode(false), RunMode::Upgrade);
        assert_eq!(s.convert_mode(true), RunMode::Full);
    }

    #[test]
    fn weight_options_follow_the_panel() {
        let mut s = fresh();
        s.deploy_format = DeployFormat::Loose;
        s.install_location = InstallLocation::None;
        s.build_precombines = false;
        let options = s.weight_options(ResumePhase::Textures);
        assert_eq!(
            options,
            WeightOptions {
                pair: PairId::Fo76Fo4,
                lod_mode: LodMode::HybridAtlas,
                packed: false,
                deploy: false,
                build_precombines: false,
                previs: true,
                upgrade_fo4_materials: false,
                bake_lighting: false,
                bake_world: false,
                start_phase: ResumePhase::Textures,
            }
        );
    }

    #[test]
    fn install_folder_rules() {
        let mut s = fresh();
        assert!(s.needs_install_folder() && s.install_folder_missing());
        s.install_path = "D:\\x".into();
        assert!(!s.install_folder_missing());
        s.install_location = InstallLocation::Game;
        s.install_path.clear();
        assert!(!s.needs_install_folder() && !s.install_folder_missing());
    }

    fn deploy_state(all: bool) -> DeployState {
        DeployState {
            fusion_shaders_available: false,
            esm_exists: all,
            can_convert: all,
            convert_blocker: None,
            can_deploy_existing: all,
            can_deploy_companions: all,
            can_undeploy: all,
            can_add_fallout3: false,
            undeploy_targets: Vec::new(),
            path_error: None,
            hint: String::new(),
        }
    }

    #[test]
    fn gates_follow_deploy_state_and_are_blocked_while_busy() {
        let open = ActionGates::new(&deploy_state(true), false, false, InstallLocation::Mo2);
        assert_eq!((open.can_convert, open.can_deploy_existing, open.can_deploy_companions, open.can_undeploy), (true, true, true, true));
        let none = ActionGates::new(&deploy_state(false), false, false, InstallLocation::Mo2);
        assert!(!none.can_convert && !none.can_deploy_existing && !none.can_deploy_companions && !none.can_undeploy);
        for (run, cleanup) in [(true, false), (false, true)] {
            let busy = ActionGates::new(&deploy_state(true), run, cleanup, InstallLocation::Mo2);
            assert!(!busy.can_convert && !busy.can_deploy_existing && !busy.can_deploy_companions && !busy.can_undeploy);
        }
    }

    #[test]
    fn companions_need_a_deploy_location() {
        let gates = ActionGates::new(&deploy_state(true), false, false, InstallLocation::None);
        assert!(!gates.can_deploy_companions && gates.can_convert);
    }

    #[test]
    fn resume_and_repair_gates() {
        let convert_only = ActionGates { can_convert: true, can_deploy_existing: false, can_deploy_companions: false, can_undeploy: false };
        assert!(convert_only.can_resume(true, ResumePhase::Records));
        assert!(!convert_only.can_resume(true, ResumePhase::Lodgen));
        assert!(!convert_only.can_resume(false, ResumePhase::Records));
        let deploy_only = ActionGates { can_convert: false, can_deploy_existing: true, ..convert_only };
        assert!(deploy_only.can_resume(true, ResumePhase::Lodgen));
        assert!(deploy_only.can_repair_tales_features(true) && !deploy_only.can_repair_tales_features(false));
    }
}
