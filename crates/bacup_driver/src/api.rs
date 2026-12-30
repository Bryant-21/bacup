//! `RunRequest` defaults match `bacup-regen`. The UI overrides `generate_anim_text_data`, `anim_text_data_native`,
//! `workers` (from its slider) and `deploy` (unless the install location is none).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PairId {
    #[default]
    #[serde(rename = "fo76:fo4")]
    Fo76Fo4,
    #[serde(rename = "fnv:fo4")]
    FnvFo4,
    #[serde(rename = "fo3:fo4")]
    Fo3Fo4,
    #[serde(rename = "skyrimse:fo4")]
    SkyrimSeFo4,
    #[serde(rename = "fo4:starfield")]
    Fo4Starfield,
    #[serde(rename = "starfield:fo4")]
    StarfieldFo4,
    #[serde(rename = "oblivionremastered:fo4")]
    OblivionRemasteredFo4,
    /// Fallout: London decoupled from Fallout4.esm into a world beside the Commonwealth.
    #[serde(rename = "folon:fo4")]
    FolonFo4,
}

impl PairId {
    pub const ALL: [PairId; 8] = [
        PairId::Fo76Fo4,
        PairId::FnvFo4,
        PairId::Fo3Fo4,
        PairId::SkyrimSeFo4,
        PairId::Fo4Starfield,
        PairId::StarfieldFo4,
        PairId::OblivionRemasteredFo4,
        PairId::FolonFo4,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PairId::Fo76Fo4 => "fo76:fo4",
            PairId::FnvFo4 => "fnv:fo4",
            PairId::Fo3Fo4 => "fo3:fo4",
            PairId::SkyrimSeFo4 => "skyrimse:fo4",
            PairId::Fo4Starfield => "fo4:starfield",
            PairId::StarfieldFo4 => "starfield:fo4",
            PairId::OblivionRemasteredFo4 => "oblivionremastered:fo4",
            PairId::FolonFo4 => "folon:fo4",
        }
    }

    pub fn is_legacy_fallout(self) -> bool {
        matches!(self, PairId::FnvFo4 | PairId::Fo3Fo4)
    }
}

impl std::str::FromStr for PairId {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        PairId::ALL
            .into_iter()
            .find(|pair| pair.as_str() == text)
            .ok_or_else(|| format!("unknown pair {text:?}"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LodMode {
    Generate,
    Hybrid,
    HybridAtlas,
    HybridInstanced,
    None,
}

impl LodMode {
    pub const ALL: [LodMode; 5] =
        [LodMode::Generate, LodMode::Hybrid, LodMode::HybridAtlas, LodMode::HybridInstanced, LodMode::None];

    pub fn as_str(self) -> &'static str {
        match self {
            LodMode::Generate => "generate",
            LodMode::Hybrid => "hybrid",
            LodMode::HybridAtlas => "hybrid-atlas",
            LodMode::HybridInstanced => "hybrid-instanced",
            LodMode::None => "none",
        }
    }

    pub fn is_generated(self) -> bool {
        matches!(self, LodMode::Generate | LodMode::Hybrid | LodMode::HybridAtlas | LodMode::HybridInstanced)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LodProfile {
    #[default]
    Auto,
    Native,
    HighQuality,
    Performance,
}

impl LodProfile {
    pub const ALL: [LodProfile; 4] = [LodProfile::Auto, LodProfile::Native, LodProfile::HighQuality, LodProfile::Performance];

    pub fn as_str(self) -> &'static str {
        match self {
            LodProfile::Auto => "auto",
            LodProfile::Native => "native",
            LodProfile::HighQuality => "high-quality",
            LodProfile::Performance => "performance",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PapyrusCompiler {
    Exe,
    ExeBatch,
    #[default]
    Native,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallLocation {
    Mo2,
    #[default]
    Game,
    Vortex,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fo76Source {
    #[default]
    Retail,
    Playtest,
}

/// fnv:fo4 / fo3:fo4 NPC heads (`--fo4-morph-faces`, `--fo4-hair`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fo4Faces {
    /// Human and ghoul NPCs get FO4's own head in the shape and with the texture of their FNV/FO3 face, built at
    /// runtime, instead of their FNV/FO3 FaceGen head.
    pub morphs: bool,
    /// With `morphs`: humans wear FO4's hair instead of the converted hair where FO4 has the same style
    /// (ghouls keep theirs: FO4 has no ghoul hair).
    pub fo4_hair: bool,
}

impl Fo4Faces {
    pub fn is_off(&self) -> bool {
        !self.morphs
    }
}

/// Where the UI installs to. `bacup-regen` leaves this at the default and uses [`RunRequest::deploy_to_mo2`] instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallTarget {
    pub location: InstallLocation,
    /// The mod manager's mod folder; unused for `Game` and `None`.
    pub path: Option<PathBuf>,
    pub mo2_use_profile_ini: bool,
    pub add_archives_to_ini: bool,
}

impl Default for InstallTarget {
    fn default() -> Self {
        Self {
            location: InstallLocation::Game,
            path: None,
            mo2_use_profile_ini: true,
            add_archives_to_ini: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumePhase {
    Prepare,
    Records,
    Terrain,
    TerrainAssets,
    Nifs,
    Textures,
    Materials,
    Havok,
    Drivers,
    Animations,
    Sounds,
    Scaffold,
    Build,
    Modt,
    Offsets,
    Precombine,
    Previs,
    Animtext,
    Lodgen,
    Pack,
    Deploy,
}

impl ResumePhase {
    pub const ALL: [ResumePhase; 21] = {
        use ResumePhase::*;
        [
            Prepare, Records, Terrain, TerrainAssets, Nifs, Textures, Materials, Havok, Drivers, Animations, Sounds,
            Scaffold, Build, Modt, Offsets, Precombine, Previs, Animtext, Lodgen, Pack, Deploy,
        ]
    };

    /// Phases before the first durable ESP checkpoint: resuming there reruns record conversion.
    pub fn is_full_rebuild(self) -> bool {
        use ResumePhase::*;
        matches!(self, Prepare | Records | Terrain | TerrainAssets | Scaffold | Build)
    }

    pub fn as_str(self) -> &'static str {
        use ResumePhase::*;
        match self {
            Prepare => "prepare",
            Records => "records",
            Terrain => "terrain",
            TerrainAssets => "terrain_assets",
            Nifs => "nifs",
            Textures => "textures",
            Materials => "materials",
            Havok => "havok",
            Drivers => "drivers",
            Animations => "animations",
            Sounds => "sounds",
            Scaffold => "scaffold",
            Build => "build",
            Modt => "modt",
            Offsets => "offsets",
            Precombine => "precombine",
            Previs => "previs",
            Animtext => "animtext",
            Lodgen => "lodgen",
            Pack => "pack",
            Deploy => "deploy",
        }
    }

    pub fn label(self) -> &'static str {
        use ResumePhase::*;
        match self {
            Prepare => "Prepare Conversion",
            Records => "Translate Records",
            Terrain => "Convert Terrain",
            TerrainAssets => "Convert Terrain Assets",
            Nifs => "Convert NIFs",
            Textures => "Convert Textures",
            Materials => "Convert Materials",
            Havok => "Convert Havok",
            Drivers => "Synthesize Drivers",
            Animations => "Convert Animations",
            Sounds => "Copy Sounds",
            Scaffold => "Scaffold Mod",
            Build => "Build ESP",
            Modt => "Regenerate MODT",
            Offsets => "Rebuild Cell Offsets",
            Precombine => "Build Precombines",
            Previs => "Generate Previs",
            Animtext => "Generate AnimTextData",
            Lodgen => "Generate LOD",
            Pack => "Pack BA2",
            Deploy => "Deploy Mod",
        }
    }

    /// Position among the asset phases (NIFs .. sounds), which resume by rerunning the asset waves.
    pub fn asset_rank(self) -> Option<usize> {
        use ResumePhase::*;
        [Nifs, Textures, Materials, Havok, Drivers, Animations, Sounds].iter().position(|phase| *phase == self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    /// `run_full_regen`: `bacup-regen` with no mode flag, UI Convert.
    #[default]
    Full,
    /// `--upgrade`, UI "Upgrade existing deployment".
    Upgrade,
    ScriptsOnly,
    AssetsOnly,
    /// Headless conversion of source NIFs and their embedded collision.
    NifsOnly,
    UpgradeMaterialsOnly,
    PrevisOnly,
    LodOnly,
    PackOnly,
    /// `--deploy-only`, UI "Deploy existing mod".
    DeployExisting,
    /// `--undeploy`, UI "Undeploy": also removes the bundled companion mods.
    Undeploy,
    DeployCompanions,
    ResumeFrom(ResumePhase),
    /// UI "Repair Tales features", then pack and deploy.
    RepairTalesFeatures,
    /// UI "Upgrade to PBR": `run_assets_only(clear=true)`, then pack and deploy.
    UpgradeToPbr,
    /// UI Partial run "ESP only": a records-only rebuild over the existing assets, then pack and deploy.
    EspOnly,
    /// UI Partial run "Bake lighting": F4FS TransportBake over the existing plugin (resumable), then syncs the deployed copy.
    BakeLighting,
    /// "Bake world": F4FS world bakes for every exterior worldspace of the existing plugin (resumable per worldspace).
    BakeWorld,
}

/// Default-on pipeline phases (`--no-nifs` etc.); `true` runs. Plugin contents are never toggled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaseToggles {
    pub convert_npc_faces: bool,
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
}

impl Default for PhaseToggles {
    fn default() -> Self {
        Self {
            convert_npc_faces: true,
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
        }
    }
}

/// `--mod-version`, `--upgrade-from`, `--upgrade-manifest`; the mode itself is [`RunMode::Upgrade`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpgradeOptions {
    /// Version stamped into TES4 SNAM; None = the manifest's `current`.
    pub mod_version: Option<String>,
    /// Override the installed version instead of reading the deployed ESM; None = detect.
    pub from_version: Option<String>,
    pub manifest_path: Option<PathBuf>,
}

/// Paths to game installs and extracted data are not fields: the driver resolves them from settings and `.env`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunRequest {
    pub mode: RunMode,
    pub pair: PairId,
    /// Pairs converted after `pair`, in order, each as its own run with its default mod name and output
    /// (`regen::chain`); empty = `pair` alone. Legends of the Wasteland runs `fnv:fo4` then `fo3:fo4`.
    pub chain: Vec<PairId>,
    /// None = the pair's output mod name.
    pub mod_name: Option<String>,
    /// "Convert your own": convert this one plugin on top of `pair`'s already-converted base
    /// instead of the pair's base game. `mod_name` names its output folder.
    pub user_mod: Option<crate::model::user_mod::UserModSource>,
    pub fo76_source: Fo76Source,
    /// starfield:fo4: merges the installed optional DLC masters into the source. Off converts Starfield.esm plus
    /// `source_pairs::STARFIELD_ALWAYS_MERGED_PLUGINS` when installed.
    pub starfield_dlc: bool,
    pub fo4_faces: Fo4Faces,
    /// fo76:fo4 (`--fo76-menu-video`): ship this `MainMenuLoop.bk2` (an older season's) instead of the installed one.
    pub fo76_menu_video: Option<PathBuf>,

    pub records_only: bool,
    /// Records plus terrain (LAND/NAVM/NAVI, worldspace cells), no asset phases, previs or LOD; the mod
    /// folder keeps the previous full run's assets.
    pub records_and_land: bool,
    pub re_use_land: bool,
    /// Snapshot LAND/NAVM/NAVI for later `re_use_land` runs. The UI only reuses the cache; `bacup-regen`
    /// writes it (its `--re-use-land` dev loop needs a prior run's cache).
    pub write_land_cache: bool,
    pub carry_interior_previs: bool,
    pub fail_on_duplicate_form_ids: bool,
    pub phases: PhaseToggles,

    pub deploy: bool,
    pub install: InstallTarget,
    /// `--deploy-to-mo2 DIR`: deploys into a mod manager's folder as a virtual Data root, with no Fallout INI edits.
    pub deploy_to_mo2: Option<PathBuf>,
    pub deploy_loose: bool,
    pub expanded_archives: bool,
    /// None = unlimited (16 with `expanded_archives`).
    pub archive_max_size_gb: Option<f64>,
    /// None = default, else 1, 6 or 9.
    pub ba2_compression_level: Option<u8>,
    pub ba2_lz4: bool,
    /// Packs Fallout 4 archives whose chunks are LZ4 frames (Faster Archives), which Fusion Framework reads.
    /// `ba2_lz4` or a zlib level replaces it. See [`RunRequest::packs_faster_archives`].
    pub ba2_faster_archives: bool,
    pub stream_archives: bool,
    pub delete_while_packing: bool,
    pub source_archives: bool,
    /// UI "Install Fusion Tools" and "Install Fusion Shaders" (companion deploy).
    pub install_devtools: bool,
    pub install_f4fs: bool,
    /// `--skip-shared-mods`: the companion deploy neither installs nor removes the shared B21, Fusion and vertibird travel companions.
    /// The conversion's own companions, FusionHUD.toml and FusionFramework.toml still install.
    pub skip_shared_mods: bool,
    /// Pending Tales Config edits, written into the installed ini on companion deploy.
    pub tales_config_edits: BTreeMap<String, String>,
    /// Companion mods the player switched off: the companion deploy skips them and removes the standalone B21 ones
    /// (`model::split_mods`).
    pub excluded_mods: Vec<String>,
    /// UI setup prefs: remove the mod output / app-owned extracted dirs after a clean deploy.
    pub cleanup_mod_output_after_deploy: bool,
    pub cleanup_extracted_after_deploy: bool,

    pub native_assets: bool,
    /// The player chose PBR materials although Fusion Shaders was not found.
    pub pbr_without_shaders: bool,
    pub replace_fo4_materials: bool,
    pub frame_power_armor: bool,
    pub upgrade_fo4_materials: bool,
    /// FO4 targets: bake F4FS TransportBake lighting after packing (loose, never in a BA2).
    pub bake_lighting: bool,
    /// FO4 targets: bake F4FS world bakes for every exterior worldspace after packing (loose, never in a BA2).
    pub bake_world: bool,
    /// FO76 -> FO4: write the F4FS `.lodl` landscape file (`FO4CSLOD/<ws>/<ws>.lodl`, loose) after packing.
    pub write_lodl: bool,
    /// `BakeLighting`: exterior worldspaces to bake too, by EditorID (interiors always bake).
    pub bake_exteriors: Vec<String>,
    pub pbr_carry: bool,
    pub cpu_textures: bool,
    /// Off unless `cache`: a cold regen never reuses a hit, so the stores only cost time. `cache` adopts unchanged outputs;
    /// `verify_cache` re-runs every hit and fails the run on a mismatch (a cache-key bug).
    pub cache: bool,
    pub verify_cache: bool,
    /// After a whole full regen, delete outputs a previous run stored that this run's plan no longer
    /// produces (only files still byte-equal to their receipt).
    pub remove_stale_outputs: bool,
    pub convert_precombined_nifs: bool,
    pub disable_nif_collision_memo: bool,
    /// With `AssetsOnly`: delete the output's nif/bgsm/bgem/dds first.
    pub clear_assets: bool,
    /// None = the pair default: on for fo76:fo4 (`dense_land`).
    pub emit_btd4: Option<bool>,

    /// None = not given: the driver picks the pair default (hybrid-atlas for fo76:fo4).
    pub lod_mode: Option<LodMode>,
    pub lod_profile: LodProfile,
    pub lod_atlas_mip_flooding: Option<bool>,
    pub texture_landscape_mip_flooding: bool,

    pub build_precombines: bool,
    pub interior_cdx_only: bool,
    pub previs_gpu: bool,
    pub generate_previs: bool,
    pub generate_anim_text_data: bool,
    pub anim_text_data_native: bool,
    pub validate_output: bool,
    pub validate_collision: bool,
    pub validation_warn_only: bool,
    pub deep_invariants: bool,
    pub export_yaml: bool,

    pub max_asset_failures: Option<i64>,
    pub max_seconds: Option<u64>,
    /// A failing phase is recorded and the run still packs and deploys.
    pub continue_on_error: bool,

    /// None uses the RAM-aware recommendation.
    pub workers: Option<u32>,
    pub asset_workers: Option<u32>,
    pub serialize_tracks: bool,
    pub papyrus_compiler: PapyrusCompiler,

    pub upgrade: UpgradeOptions,

    pub full_logging: bool,
    /// `--drop-trace [FILTER]`; a bare flag is `Some("1")`.
    pub drop_trace: Option<String>,
    pub memory_report: bool,
    pub dhat_heap: bool,
    pub dhat_output: Option<PathBuf>,
}

impl Default for RunRequest {
    fn default() -> Self {
        Self {
            mode: RunMode::Full,
            pair: PairId::Fo76Fo4,
            chain: Vec::new(),
            mod_name: None,
            user_mod: None,
            fo76_source: Fo76Source::Retail,
            starfield_dlc: false,
            fo4_faces: Fo4Faces::default(),
            fo76_menu_video: None,
            records_only: false,
            records_and_land: false,
            re_use_land: false,
            write_land_cache: false,
            carry_interior_previs: false,
            fail_on_duplicate_form_ids: false,
            phases: PhaseToggles::default(),
            deploy: false,
            install: InstallTarget::default(),
            deploy_to_mo2: None,
            deploy_loose: false,
            expanded_archives: false,
            archive_max_size_gb: None,
            ba2_compression_level: None,
            ba2_lz4: false,
            ba2_faster_archives: false,
            stream_archives: false,
            delete_while_packing: false,
            source_archives: false,
            install_devtools: false,
            install_f4fs: true,
            skip_shared_mods: false,
            tales_config_edits: BTreeMap::new(),
            excluded_mods: Vec::new(),
            cleanup_mod_output_after_deploy: true,
            cleanup_extracted_after_deploy: false,
            native_assets: false,
            pbr_without_shaders: false,
            replace_fo4_materials: false,
            frame_power_armor: false,
            upgrade_fo4_materials: false,
            bake_lighting: false,
            bake_world: false,
            write_lodl: false,
            bake_exteriors: Vec::new(),
            pbr_carry: false,
            cpu_textures: false,
            cache: false,
            verify_cache: false,
            remove_stale_outputs: false,
            convert_precombined_nifs: false,
            disable_nif_collision_memo: false,
            clear_assets: false,
            emit_btd4: None,
            lod_mode: None,
            lod_profile: LodProfile::Auto,
            lod_atlas_mip_flooding: None,
            texture_landscape_mip_flooding: false,
            build_precombines: true,
            interior_cdx_only: false,
            previs_gpu: true,
            generate_previs: true,
            generate_anim_text_data: false,
            anim_text_data_native: false,
            validate_output: false,
            validate_collision: false,
            validation_warn_only: false,
            deep_invariants: false,
            export_yaml: true,
            max_asset_failures: None,
            max_seconds: None,
            continue_on_error: true,
            workers: None,
            asset_workers: None,
            serialize_tracks: true,
            papyrus_compiler: PapyrusCompiler::Native,
            upgrade: UpgradeOptions::default(),
            full_logging: false,
            drop_trace: None,
            memory_report: false,
            dhat_heap: false,
            dhat_output: None,
        }
    }
}

impl RunRequest {
    pub fn packs_faster_archives(&self) -> bool {
        self.ba2_faster_archives
            && !self.ba2_lz4
            && self.ba2_compression_level.is_none()
            && !self.deploy_loose
            && self.pair != PairId::Fo4Starfield
    }

    pub fn pairs(&self) -> Vec<PairId> {
        std::iter::once(self.pair).chain(self.chain.iter().copied()).collect()
    }

    /// FO76 land at full resolution: the BTD4, and distant terrain from the same heights.
    pub fn dense_land(&self) -> bool {
        self.pair == PairId::Fo76Fo4 && self.emit_btd4.unwrap_or(true)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhaseStatus {
    #[default]
    Pending,
    Running,
    Completed,
    Error,
    Cancelled,
    Skipped,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaseProgress {
    /// 1-based position in the run, unique and increasing in start order (0 until stamped).
    pub phase: i32,
    /// Phases the run plans in all; at least `phase` (0 when unknown).
    pub phase_total: i32,
    pub phase_name: String,
    pub total_items: u64,
    pub completed_items: u64,
    pub current_item: String,
    pub status: PhaseStatus,
    pub error: Option<String>,
    pub elapsed_seconds: Option<f64>,
}

/// Log-line form, e.g. `PhaseProgress(phase=77, phase_total=77, phase_name='Generate LOD', ..., status='completed', error=None, elapsed_seconds=166.6)`.
impl std::fmt::Display for PhaseProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use mk_core::py_json::{float_repr, py_repr_str};
        let status = serde_json::to_value(self.status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        write!(
            f,
            "PhaseProgress(phase={}, phase_total={}, phase_name={}, total_items={}, completed_items={}, current_item={}, status={}, error={}, elapsed_seconds={})",
            self.phase,
            self.phase_total,
            py_repr_str(&self.phase_name),
            self.total_items,
            self.completed_items,
            py_repr_str(&self.current_item),
            py_repr_str(&status),
            self.error.as_deref().map_or_else(|| "None".to_owned(), py_repr_str),
            self.elapsed_seconds.map_or_else(|| "None".to_owned(), float_repr),
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogLevel {
    #[serde(rename = "DEBUG")]
    Debug,
    #[default]
    #[serde(rename = "INFO")]
    Info,
    #[serde(rename = "WARN", alias = "WARNING")]
    Warn,
    #[serde(rename = "ERROR")]
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEvent {
    pub level: LogLevel,
    pub message: String,
}

/// The `summary` of the completion event (the keys the UI reads).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FinalReport {
    pub exit_code: i32,
    pub cancelled: bool,
    pub deployed: bool,
    pub elapsed_seconds: Option<f64>,
    pub undeployed: bool,
    pub deploy_existing: bool,
    pub companions_only: bool,
    pub resume_from: Option<ResumePhase>,
    pub bundled_removed: Vec<String>,
    pub companion_deployed: Vec<String>,
    pub cleanup_removed: Vec<String>,
    pub failures: Vec<String>,
    pub warnings: Vec<String>,
    /// A chained run's output folders, one per pair in run order (the event's `mod_path` is the last);
    /// empty for a single-pair run.
    pub outputs: Vec<PathBuf>,
    /// The unified driver's aggregate summary, carried by the completion event.
    #[serde(skip)]
    pub conversion_summary: Option<crate::model::models::ConversionSummary>,
}

/// Prints the aggregate `ConversionSummary`; other completions keep the Rust dump.
impl std::fmt::Display for FinalReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.conversion_summary {
            Some(summary) => write!(f, "{summary}"),
            None => write!(f, "{self:?}"),
        }
    }
}

/// `phase_start`, `item_progress` and `phase_complete` carry [`PhaseProgress`] under `data`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    Status {
        message: String,
    },
    PhaseStart {
        data: PhaseProgress,
    },
    ItemProgress {
        data: PhaseProgress,
    },
    PhaseComplete {
        data: PhaseProgress,
    },
    Log(LogEvent),
    /// Terminal: the run raised. `details` is the traceback.
    Error {
        message: String,
        #[serde(default)]
        details: String,
    },
    /// Terminal: required inputs are missing, so the run never started.
    PreflightFailed(PreflightResult),
    /// Terminal: the run finished, or was cancelled (see [`FinalReport::cancelled`]).
    Complete {
        #[serde(default)]
        mod_path: PathBuf,
        #[serde(default)]
        summary: FinalReport,
    },
}

impl RunEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            RunEvent::Error { .. } | RunEvent::PreflightFailed(_) | RunEvent::Complete { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingInput {
    pub label: String,
    pub checked_path: String,
    pub fix_hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreInstallStatus {
    pub game: String,
    pub ok: bool,
    /// "Steam" or "GOG" when verified.
    pub store: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PreflightResult {
    pub required_missing: Vec<MissingInput>,
    pub optional_missing: Vec<MissingInput>,
    pub store_installs: Vec<StoreInstallStatus>,
}

impl PreflightResult {
    pub fn ok(&self) -> bool {
        self.required_missing.is_empty() && self.store_installs.iter().all(|s| s.ok)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceVolume {
    pub key: String,
    pub path: PathBuf,
    /// "loose workspace", "packed BA2s".
    pub labels: Vec<String>,
    pub required_bytes: u64,
    pub total_bytes: u64,
    /// None = could not be measured.
    pub free_bytes: Option<u64>,
    /// What takes or raises the need on this drive, one sentence each.
    #[serde(default)]
    pub notes: Vec<String>,
    /// So far short that the run is certain to fail.
    #[serde(default)]
    pub blocked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceLevel {
    Green,
    Yellow,
    Red,
}

impl SpaceVolume {
    pub fn insufficient(&self) -> bool {
        self.free_bytes.is_none_or(|free| free < self.required_bytes)
    }

    /// Red when short; yellow when unmeasurable or the remainder is under
    /// max(20 GiB, a quarter of the need).
    pub fn level(&self) -> SpaceLevel {
        let Some(free) = self.free_bytes else {
            return SpaceLevel::Yellow;
        };
        if free < self.required_bytes {
            return SpaceLevel::Red;
        }
        let headroom = (20u64 << 30).max(self.required_bytes / 4);
        if free - self.required_bytes < headroom {
            SpaceLevel::Yellow
        } else {
            SpaceLevel::Green
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiskUsage {
    pub extracted: u64,
    pub mod_output: u64,
    pub mod_ba2: u64,
    pub deployed_ba2: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpaceCheck {
    pub volumes: Vec<SpaceVolume>,
    pub usage: DiskUsage,
}

impl SpaceCheck {
    pub fn low_space(&self) -> impl Iterator<Item = &SpaceVolume> {
        self.volumes.iter().filter(|volume| volume.insufficient())
    }
}

/// The driver polls [`CancelToken::is_cancelled`] between work items.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Poll or block on `events`; the channel closes after the terminal event.
#[derive(Debug)]
pub struct RunHandle {
    pub events: Receiver<RunEvent>,
    pub cancel: CancelToken,
}

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("another run is already in progress")]
    Busy,
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("{0}")]
    Other(String),
}

pub trait Driver: Send + Sync {
    /// Failures of the run itself arrive as [`RunEvent::Error`]; `Err` means it never started.
    fn start_run(&self, request: RunRequest) -> Result<RunHandle, DriverError>;

    /// Input scan plus store-install verification (the Convert button's gate).
    fn preflight(&self, request: &RunRequest) -> Result<PreflightResult, DriverError>;

    /// Slow; call off the UI thread.
    fn space_check(&self, request: &RunRequest) -> Result<SpaceCheck, DriverError>;

    /// The Nexus companion mods the run installs and their install locations (the Convert button's gate).
    fn nexus_companions(&self, _request: &RunRequest) -> Result<Vec<NexusCompanionStatus>, DriverError> {
        Ok(Vec::new())
    }

    /// A user mod's converted base is installed but its id maps (`<mod>_translate_id_map.json`) are nowhere to be
    /// found, so the run would map the mod's references by EditorID alone.
    fn missing_base_id_maps(&self, _request: &RunRequest) -> Result<bool, DriverError> {
        Ok(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NexusCompanionStatus {
    pub label: String,
    pub url: String,
    pub installed_at: Option<PathBuf>,
    /// A plugin the player can point to by hand instead (XDI.esm).
    pub locate_file: Option<String>,
    /// The conversion cannot run without it (a master of the converted plugin), so Convert offers no way past it.
    pub blocks_conversion: bool,
}
