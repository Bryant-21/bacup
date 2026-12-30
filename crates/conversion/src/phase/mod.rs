//! Phase trait and dispatcher.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde_json::Value as JsonValue;
use thiserror::Error;

use crate::run::ConversionRun;

pub mod animations;
pub mod apply_registry_mappings;
pub mod asset_stage;
pub mod audio_rewire;
pub mod build_esp;
pub mod challenges;
pub mod copy_materialized_facegen;
pub mod creature_corpus;
pub(crate) mod creature_rider;
pub(crate) mod creature_worlds;
pub mod creatures;
pub mod drivers;
pub mod emit_modt_manifest;
pub mod equipment;
pub mod equipment_condition;
pub mod face;
pub mod final_plugin;
pub mod fishing_catalog;
pub mod fixups_v2;
pub mod fnv_legacy;
pub mod fnv_radiation_runtime;
pub(crate) mod destructible;
pub(crate) mod vehicles;
pub mod gamebryo_nifs;
pub mod missing_textures;
pub mod gold_bullion;
pub mod graft_terrain;
pub mod havok;
pub mod havok_postprocess;
pub mod imagespace_data;
pub mod indexed_mod_models;
pub mod interior_cells;
pub mod leveled_catalog;
pub mod loading_screens_catalog;
pub mod lod_assets;
pub mod lod_paths;
pub mod materials;
pub mod materials_v2;
pub mod merge_sources;
pub mod mswp_material_paths;
pub mod fo76_water_flow;
pub mod fo76_ground_actors;
pub mod nif_texture_discovery;
pub mod nifs;
pub mod npc_stats_catalog;
pub mod objective_areas;
pub mod perk_cards;
pub mod pipboy2000_nifs;
pub mod backpack_ground_models;
pub mod pipboy_map;
pub mod progress;
pub mod projected_navi;
pub mod projected_navmeshes;
pub mod rebuild_cell_offsets;
pub mod record_translation;
pub mod reflection_volume_data;
pub mod regenerate_modt;
pub mod relocated_base_material_swaps;
pub mod scaffold;
pub mod skeleton;
pub mod skyrim_magic_runtime;
pub mod sounds;
pub mod starfield_cells;
pub mod starfield_navmesh;
pub mod starfield_legendary;
pub mod starfield_runtime_data;
pub mod starfield_vehicle_data;
pub mod lod_runtime_db;
pub mod starfield_object_lod;
pub mod starfield_animations;
pub mod starfield_creatures;
pub mod starfield_facegen;
pub mod starfield_materials;
mod starfield_mod_textures;
pub mod starfield_lipsync;
pub mod starfield_meshes;
pub mod starfield_decals;
pub mod starfield_particles;
pub mod starfield_sounds;
pub mod starfield_voice;
pub mod fo4_starfield_voice;
pub mod starfield_textures;
pub mod starfield_worldspace_gate;
pub mod story_manager;
pub mod synthesize_object_lod;
pub mod terrain;
pub mod terrain_btd;
pub mod textures;
pub mod textures_v2;
pub mod translate_v2;
pub mod unreal_materials;
pub mod unreal_meshes;
pub mod unreal_navmesh;
pub mod unreal_animations;
pub mod unreal_terrain;
pub mod walk;
pub mod weapon_model_swaps;
pub mod wwise_audio;

#[derive(Debug, Clone, Copy)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub enum PhaseEvent {
    Started {
        phase: &'static str,
    },
    Progress {
        phase: &'static str,
        current: u32,
        total: u32,
        item: Option<String>,
    },
    Log {
        phase: &'static str,
        level: LogLevel,
        message: String,
    },
    Completed {
        phase: &'static str,
        report: PhaseReport,
    },
}

/// A WARN/ERROR phase log, kept losslessly for the failed-asset reports.
#[derive(Debug, Clone)]
pub struct FailureLog {
    pub phase: &'static str,
    pub level: LogLevel,
    pub message: String,
}

/// One `conversion_timing.json` row a phase measured; the driver drains these after the phase.
#[derive(Debug, Clone, PartialEq)]
pub struct TimingRow {
    pub name: String,
    pub elapsed_seconds: f64,
    pub fields: Vec<(String, JsonValue)>,
}

/// Per-item run times of a serial loop, bucketed for a timing row; [`SecondsHistogram::lap`] counts `continue` paths too.
#[derive(Debug, Default)]
pub struct SecondsHistogram {
    counts: [u64; 6],
    slowest: f64,
}

impl SecondsHistogram {
    const LIMITS: [f64; 5] = [0.1, 1.0, 5.0, 20.0, 60.0];

    pub fn add(&mut self, seconds: f64) {
        let bucket = Self::LIMITS.iter().position(|limit| seconds < *limit).unwrap_or(Self::LIMITS.len());
        self.counts[bucket] += 1;
        self.slowest = self.slowest.max(seconds);
    }

    pub fn lap(&mut self) -> HistogramLap<'_> {
        HistogramLap(self, Instant::now())
    }

    pub fn fields(&self) -> Vec<(String, JsonValue)> {
        let names = ["lt_0.1s", "lt_1s", "lt_5s", "lt_20s", "lt_60s", "rest"];
        let histogram: serde_json::Map<String, JsonValue> =
            names.iter().zip(self.counts).map(|(name, count)| ((*name).to_string(), JsonValue::from(count))).collect();
        vec![
            ("items".into(), JsonValue::from(self.counts.iter().sum::<u64>())),
            ("item_seconds_histogram".into(), JsonValue::Object(histogram)),
            ("slowest_item_seconds".into(), JsonValue::from(self.slowest)),
        ]
    }
}

pub struct HistogramLap<'h>(&'h mut SecondsHistogram, Instant);

impl Drop for HistogramLap<'_> {
    fn drop(&mut self) {
        self.0.add(self.1.elapsed().as_secs_f64());
    }
}

/// Seconds the workers of a parallel loop spent in each named step, summed over the pool.
pub struct WorkerSeconds<const N: usize> {
    steps: [&'static str; N],
    nanos: [std::sync::atomic::AtomicU64; N],
}

impl<const N: usize> WorkerSeconds<N> {
    pub fn new(steps: [&'static str; N]) -> Self {
        Self { steps, nanos: std::array::from_fn(|_| Default::default()) }
    }

    pub fn time<T>(&self, step: &str, work: impl FnOnce() -> T) -> T {
        let slot = self.steps.iter().position(|name| *name == step).expect("a step named at construction");
        let started = Instant::now();
        let out = work();
        self.nanos[slot].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        out
    }

    /// Counts time measured by the caller, for a step whose code returns early with `?`.
    pub fn add(&self, step: &str, elapsed: std::time::Duration) {
        let slot = self.steps.iter().position(|name| *name == step).expect("a step named at construction");
        self.nanos[slot].fetch_add(elapsed.as_nanos() as u64, Ordering::Relaxed);
    }

    pub fn seconds(&self) -> impl Iterator<Item = (&'static str, f64)> + '_ {
        self.steps.iter().zip(&self.nanos).map(|(step, nanos)| (*step, nanos.load(Ordering::Relaxed) as f64 / 1e9))
    }

    pub fn fields(&self) -> Vec<(String, JsonValue)> {
        self.seconds().map(|(step, seconds)| (format!("{step}_worker_seconds"), JsonValue::from(seconds))).collect()
    }
}

/// The run's phase event sender. The channel is bounded and `try_send` drops when it is full,
/// which is fine for progress; WARN/ERROR logs are also recorded here, where nothing is dropped.
#[derive(Clone)]
pub struct EventSender {
    tx: crossbeam_channel::Sender<PhaseEvent>,
    failure_logs: std::sync::Arc<std::sync::Mutex<Vec<FailureLog>>>,
    timings: std::sync::Arc<std::sync::Mutex<Vec<TimingRow>>>,
}

impl EventSender {
    pub fn new(tx: crossbeam_channel::Sender<PhaseEvent>) -> Self {
        Self { tx, failure_logs: Default::default(), timings: Default::default() }
    }

    pub fn try_send(&self, event: PhaseEvent) -> Result<(), crossbeam_channel::TrySendError<PhaseEvent>> {
        self.record_failure(&event);
        self.tx.try_send(event)
    }

    pub fn send(&self, event: PhaseEvent) -> Result<(), crossbeam_channel::SendError<PhaseEvent>> {
        self.record_failure(&event);
        self.tx.send(event)
    }

    pub fn lossy(&self) -> &crossbeam_channel::Sender<PhaseEvent> {
        &self.tx
    }

    pub fn drain_failure_logs(&self) -> Vec<FailureLog> {
        std::mem::take(&mut *self.failure_logs.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Queues a timing row; unlike progress events none are ever dropped.
    pub fn timing(&self, name: impl Into<String>, elapsed_seconds: f64, fields: Vec<(String, JsonValue)>) {
        let row = TimingRow { name: name.into(), elapsed_seconds, fields };
        self.timings.lock().unwrap_or_else(|e| e.into_inner()).push(row);
    }

    pub fn drain_timings(&self) -> Vec<TimingRow> {
        std::mem::take(&mut *self.timings.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn record_failure(&self, event: &PhaseEvent) {
        if let PhaseEvent::Log { phase, level: level @ (LogLevel::Warn | LogLevel::Error), message } = event {
            let log = FailureLog { phase, level: *level, message: message.clone() };
            self.failure_logs.lock().unwrap_or_else(|e| e.into_inner()).push(log);
        }
    }
}

impl From<EventSender> for crossbeam_channel::Sender<PhaseEvent> {
    fn from(sender: EventSender) -> Self {
        sender.tx
    }
}

#[derive(Debug, Default, Clone)]
pub struct PhaseReport {
    pub records_changed: u32,
    pub records_added: u32,
    pub records_vanilla_remapped: u32,
    pub records_dropped: u32,
    pub records_deferred: u32,
    pub assets_written: u32,
    pub warnings: u32,
    pub elapsed_ms: u64,
    /// Per-item failures isolated by the phase; 0 outside the sink-wired asset phases.
    pub items_failed: u32,
}

#[derive(Debug, Error)]
pub enum PhaseError {
    #[error("cancelled")]
    Cancelled,
    #[error("bad params: {0}")]
    BadParams(String),
    #[error("{0}")]
    Internal(String),
}

pub struct PhaseCtx<'a> {
    pub run: &'a mut ConversionRun,
    pub mod_path: &'a Path,
    pub source_extracted_dir: &'a Path,
    pub target_extracted_dir: Option<&'a Path>,
    pub target_data_dir: Option<&'a Path>,
    pub params: &'a JsonValue,
    pub cancel: &'a AtomicBool,
}

/// One error line per Skyrim script that `stage_attack_scripts` could not port.
pub(crate) fn log_unported_scripts(ctx: &PhaseCtx<'_>, phase: &'static str, failures: &[String]) {
    for failure in failures {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase,
            level: LogLevel::Error,
            message: format!("Skyrim script was not converted, what it does is missing in game: {failure}"),
        });
    }
}

/// `rel` under the first of `roots` that has it, else under the last.
pub(crate) fn file_in_roots(roots: &[std::path::PathBuf], rel: impl AsRef<Path>) -> std::path::PathBuf {
    let (last, first) = roots.split_last().expect("the source extract is always a root");
    first.iter().map(|root| root.join(&rel)).find(|path| source_vfs::is_file(path)).unwrap_or_else(|| last.join(&rel))
}

impl<'a> PhaseCtx<'a> {
    /// A user mod's folders, then the source extract: a mod's file replaces the game's.
    pub(crate) fn source_roots(&self) -> Vec<std::path::PathBuf> {
        self.run.config.user_mod_asset_roots.iter().cloned().chain([self.source_extracted_dir.to_path_buf()]).collect()
    }

    /// One vanilla target-game file by data-relative path: read through the target asset store, else from `target_extracted_dir`.
    pub fn vanilla_target_file(&self, rel: &str) -> Option<std::path::PathBuf> {
        if let Some(path) = self.run.target_assets.as_deref().and_then(|store| store.resolve(rel)) {
            return Some(path);
        }
        self.target_extracted_dir.map(|dir| dir.join(rel)).filter(|path| source_vfs::is_file(&path))
    }

    pub fn check_cancel(&self) -> Result<(), PhaseError> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(PhaseError::Cancelled)
        } else {
            Ok(())
        }
    }
}

pub trait Phase: Send + Sync {
    fn name(&self) -> &'static str;
    fn requires_source_plugin(&self) -> bool {
        true
    }
    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError>;
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<unknown panic payload>".to_string()
    }
}

fn phase_panic_message(phase_name: &str, payload: &(dyn std::any::Any + Send)) -> String {
    let raw = panic_payload_message(payload);
    if raw.contains("FailedAllocation")
        || raw.contains("Failed to allocate memory")
        || raw.contains("Failed to get or intern string")
        || raw.contains("string interner allocation failed")
    {
        return format!(
            "phase {phase_name} ran out of memory while interning conversion strings; \
             reduce conversion_workers to 1 and close other memory-heavy apps. Details: {raw}"
        );
    }
    format!("phase {phase_name} panicked: {raw}")
}

/// Every dispatchable phase. The name is the phase's event and tap name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhaseId {
    FinalizeFo76Maps,
    TranslateV2,
    EmitFishingCatalog,
    EmitLeveledCatalog,
    EmitNpcStatsCatalog,
    EmitLoadingScreensCatalog,
    EmitChallengeCatalog,
    EmitEquipmentCondition,
    EmitPerkCards,
    EmitWeaponModelSwaps,
    EmitGoldBullion,
    EmitImagespaceData,
    EmitReflectionVolumeData,
    EmitStarfieldRuntimeData,
    EmitObjectiveAreas,
    EmitStoryManagerSubset,
    FixupsV2,
    FnvLegacy,
    ApplyRegistryMappings,
    StarfieldWorldspaceGate,
    TerrainBtdWrite,
    StarfieldCells,
    StarfieldNavmesh,
    StarfieldObjectLod,
    WwiseAudio,
    AudioRewire,
    Fo4StarfieldVoice,
    StarfieldAnimations,
    StarfieldCreatures,
    StarfieldFacegen,
    StarfieldMeshes,
    StarfieldMaterials,
    StarfieldTextures,
    StarfieldSounds,
    StarfieldVoice,
    StarfieldParticles,
    StarfieldDecals,
    ConvertNifsV2,
    ConvertGamebryoNifs,
    ConvertUnrealMaterials,
    ConvertUnrealMeshes,
    ConvertUnrealNavmesh,
    ConvertUnrealAnimations,
    ConvertUnrealTerrain,
    DiscoverCreatureCorpus,
    PlanCreatureDependencies,
    ExecuteCreatureCorpus,
    ConvertTerrain,
    PrepareGraftTerrain,
    GraftTerrain,
    EmitProjectedNavmeshes,
    RebuildProjectedNavi,
    ConvertInteriorCells,
    ConvertMaterialsV2,
    RewriteMswpMaterialPaths,
    Fo76WaterFlow,
    Fo76GroundActors,
    CopySounds,
    CopyMaterializedFacegen,
    MergeSources,
    ConvertHavok,
    ConvertScripts,
    PostprocessHavokAssets,
    SynthesizeDrivers,
    SynthesizeObjectLod,
    Walk,
    ConvertCreatures,
    ConvertTexturesV2,
    RecordTranslationMaps,
    ConvertEquipment,
    ExtractAtx,
    ConvertFace,
    ConvertLegacyWeaponAnimations,
    ConvertSkyrimWeaponAnimations,
    ConvertOblivionWeaponAnimations,
    ConvertStarfieldWeaponAnimations,
    ConvertLegacyWeaponParts,
    Scaffold,
    BuildEsp,
    PrepareSkyrimMagicRuntime,
    PrepareFnvRadiationRuntime,
    RegenerateModt,
    IndexModConnectPoints,
    EmitBackpackGroundModels,
    EmitModtManifest,
    RebuildCellOffsets,
    FinalizePluginRecords,
    #[cfg(test)]
    TestHandshakeLeft,
    #[cfg(test)]
    TestHandshakeRight,
    #[cfg(test)]
    TestEventBurst,
    #[cfg(test)]
    TestNoop,
    #[cfg(test)]
    TestPanic,
}

impl serde::Serialize for PhaseId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

impl PhaseId {
    pub const ALL: &[PhaseId] = &[
        Self::FinalizeFo76Maps,
        Self::TranslateV2,
        Self::EmitFishingCatalog,
        Self::EmitLeveledCatalog,
        Self::EmitNpcStatsCatalog,
        Self::EmitLoadingScreensCatalog,
        Self::EmitChallengeCatalog,
        Self::EmitEquipmentCondition,
        Self::EmitPerkCards,
        Self::EmitWeaponModelSwaps,
        Self::EmitGoldBullion,
        Self::EmitImagespaceData,
        Self::EmitReflectionVolumeData,
        Self::EmitStarfieldRuntimeData,
        Self::EmitObjectiveAreas,
        Self::EmitStoryManagerSubset,
        Self::FixupsV2,
        Self::FnvLegacy,
        Self::ApplyRegistryMappings,
        Self::StarfieldWorldspaceGate,
        Self::TerrainBtdWrite,
        Self::StarfieldCells,
        Self::StarfieldNavmesh,
        Self::StarfieldObjectLod,
        Self::WwiseAudio,
        Self::AudioRewire,
        Self::Fo4StarfieldVoice,
        Self::StarfieldAnimations,
        Self::StarfieldCreatures,
        Self::StarfieldFacegen,
        Self::StarfieldMeshes,
        Self::StarfieldMaterials,
        Self::StarfieldTextures,
        Self::StarfieldSounds,
        Self::StarfieldVoice,
        Self::StarfieldParticles,
        Self::StarfieldDecals,
        Self::ConvertNifsV2,
        Self::ConvertGamebryoNifs,
        Self::ConvertUnrealMaterials,
        Self::ConvertUnrealMeshes,
        Self::ConvertUnrealNavmesh,
        Self::ConvertUnrealAnimations,
        Self::ConvertUnrealTerrain,
        Self::DiscoverCreatureCorpus,
        Self::PlanCreatureDependencies,
        Self::ExecuteCreatureCorpus,
        Self::ConvertTerrain,
        Self::PrepareGraftTerrain,
        Self::GraftTerrain,
        Self::EmitProjectedNavmeshes,
        Self::RebuildProjectedNavi,
        Self::ConvertInteriorCells,
        Self::ConvertMaterialsV2,
        Self::RewriteMswpMaterialPaths,
        Self::Fo76WaterFlow,
        Self::Fo76GroundActors,
        Self::CopySounds,
        Self::CopyMaterializedFacegen,
        Self::MergeSources,
        Self::ConvertHavok,
        Self::ConvertScripts,
        Self::PostprocessHavokAssets,
        Self::SynthesizeDrivers,
        Self::SynthesizeObjectLod,
        Self::Walk,
        Self::ConvertCreatures,
        Self::ConvertTexturesV2,
        Self::RecordTranslationMaps,
        Self::ConvertEquipment,
        Self::ExtractAtx,
        Self::ConvertFace,
        Self::ConvertLegacyWeaponAnimations,
        Self::ConvertSkyrimWeaponAnimations,
        Self::ConvertOblivionWeaponAnimations,
        Self::ConvertStarfieldWeaponAnimations,
        Self::ConvertLegacyWeaponParts,
        Self::Scaffold,
        Self::BuildEsp,
        Self::PrepareSkyrimMagicRuntime,
        Self::PrepareFnvRadiationRuntime,
        Self::RegenerateModt,
        Self::IndexModConnectPoints,
        Self::EmitBackpackGroundModels,
        Self::EmitModtManifest,
        Self::RebuildCellOffsets,
        Self::FinalizePluginRecords,
        #[cfg(test)]
        Self::TestHandshakeLeft,
        #[cfg(test)]
        Self::TestHandshakeRight,
        #[cfg(test)]
        Self::TestEventBurst,
        #[cfg(test)]
        Self::TestNoop,
        #[cfg(test)]
        Self::TestPanic,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::FinalizeFo76Maps => "finalize_fo76_maps",
            Self::TranslateV2 => "translate_v2",
            Self::EmitFishingCatalog => "emit_fishing_catalog",
            Self::EmitLeveledCatalog => "emit_leveled_catalog",
            Self::EmitNpcStatsCatalog => "emit_npc_stats_catalog",
            Self::EmitLoadingScreensCatalog => "emit_loading_screens_catalog",
            Self::EmitChallengeCatalog => "emit_challenge_catalog",
            Self::EmitEquipmentCondition => "emit_equipment_condition",
            Self::EmitPerkCards => "emit_perk_cards",
            Self::EmitWeaponModelSwaps => "emit_weapon_model_swaps",
            Self::EmitGoldBullion => "emit_gold_bullion",
            Self::EmitImagespaceData => "emit_imagespace_data",
            Self::EmitReflectionVolumeData => "emit_reflection_volume_data",
            Self::EmitStarfieldRuntimeData => "emit_starfield_runtime_data",
            Self::EmitObjectiveAreas => "emit_objective_areas",
            Self::EmitStoryManagerSubset => "emit_story_manager_subset",
            Self::FixupsV2 => "fixups_v2",
            Self::FnvLegacy => "fnv_legacy",
            Self::ApplyRegistryMappings => "apply_registry_mappings",
            Self::StarfieldWorldspaceGate => "starfield_worldspace_gate",
            Self::TerrainBtdWrite => "terrain_btd_write",
            Self::StarfieldCells => "starfield_cells",
            Self::StarfieldNavmesh => "starfield_navmesh",
            Self::StarfieldObjectLod => "starfield_object_lod",
            Self::WwiseAudio => "wwise_audio",
            Self::AudioRewire => "audio_rewire",
            Self::Fo4StarfieldVoice => "fo4_starfield_voice",
            Self::StarfieldAnimations => "starfield_animations",
            Self::StarfieldCreatures => "starfield_creatures",
            Self::StarfieldFacegen => "starfield_facegen",
            Self::StarfieldMeshes => "starfield_meshes",
            Self::StarfieldMaterials => "starfield_materials",
            Self::StarfieldTextures => "starfield_textures",
            Self::StarfieldSounds => "starfield_sounds",
            Self::StarfieldVoice => "starfield_voice",
            Self::StarfieldParticles => "starfield_particles",
            Self::StarfieldDecals => "starfield_decals",
            Self::ConvertNifsV2 => "convert_nifs_v2",
            Self::ConvertGamebryoNifs => "convert_gamebryo_nifs",
            Self::ConvertUnrealMaterials => "convert_unreal_materials",
            Self::ConvertUnrealMeshes => "convert_unreal_meshes",
            Self::ConvertUnrealNavmesh => "convert_unreal_navmesh",
            Self::ConvertUnrealAnimations => "convert_unreal_animations",
            Self::ConvertUnrealTerrain => "convert_unreal_terrain",
            Self::DiscoverCreatureCorpus => "discover_creature_corpus",
            Self::PlanCreatureDependencies => "plan_creature_dependencies",
            Self::ExecuteCreatureCorpus => "execute_creature_corpus",
            Self::ConvertTerrain => "convert_terrain",
            Self::PrepareGraftTerrain => "prepare_graft_terrain",
            Self::GraftTerrain => "graft_terrain",
            Self::EmitProjectedNavmeshes => "emit_projected_navmeshes",
            Self::RebuildProjectedNavi => "rebuild_projected_navi",
            Self::ConvertInteriorCells => "convert_interior_cells",
            Self::ConvertMaterialsV2 => "convert_materials_v2",
            Self::RewriteMswpMaterialPaths => "rewrite_mswp_material_paths",
            Self::Fo76WaterFlow => "fo76_water_flow",
            Self::Fo76GroundActors => "fo76_ground_actors",
            Self::CopySounds => "copy_sounds",
            Self::CopyMaterializedFacegen => "copy_materialized_facegen",
            Self::MergeSources => "merge_sources",
            Self::ConvertHavok => "convert_havok",
            Self::ConvertScripts => "convert_scripts",
            Self::PostprocessHavokAssets => "postprocess_havok_assets",
            Self::SynthesizeDrivers => "synthesize_drivers",
            Self::SynthesizeObjectLod => "synthesize_object_lod",
            Self::Walk => "walk",
            Self::ConvertCreatures => "convert_creatures",
            Self::ConvertTexturesV2 => "convert_textures_v2",
            Self::RecordTranslationMaps => "record_translation_maps",
            Self::ConvertEquipment => "convert_equipment",
            Self::ExtractAtx => "extract_atx",
            Self::ConvertFace => "convert_face",
            Self::ConvertLegacyWeaponAnimations => "convert_legacy_weapon_animations",
            Self::ConvertSkyrimWeaponAnimations => "convert_skyrim_weapon_animations",
            Self::ConvertOblivionWeaponAnimations => "convert_oblivion_weapon_animations",
            Self::ConvertStarfieldWeaponAnimations => "convert_starfield_weapon_animations",
            Self::ConvertLegacyWeaponParts => "convert_legacy_weapon_parts",
            Self::Scaffold => "scaffold",
            Self::BuildEsp => "build_esp",
            Self::PrepareSkyrimMagicRuntime => "prepare_skyrim_magic_runtime",
            Self::PrepareFnvRadiationRuntime => "prepare_fnv_radiation_runtime",
            Self::RegenerateModt => "regenerate_modt",
            Self::IndexModConnectPoints => "index_mod_connect_points",
            Self::EmitBackpackGroundModels => "emit_backpack_ground_models",
            Self::EmitModtManifest => "emit_modt_manifest",
            Self::RebuildCellOffsets => "rebuild_cell_offsets",
            Self::FinalizePluginRecords => "finalize_plugin_records",
            #[cfg(test)]
            Self::TestHandshakeLeft => "test_handshake_left",
            #[cfg(test)]
            Self::TestHandshakeRight => "test_handshake_right",
            #[cfg(test)]
            Self::TestEventBurst => "test_event_burst",
            #[cfg(test)]
            Self::TestNoop => "test_noop",
            #[cfg(test)]
            Self::TestPanic => "test_panic",
        }
    }

    pub fn from_name(name: &str) -> Option<PhaseId> {
        Self::ALL.iter().copied().find(|id| id.name() == name)
    }

    pub(crate) fn phase(self) -> &'static dyn Phase {
        match self {
            Self::FinalizeFo76Maps => &pipboy_map::PipboyMapPhase,
            Self::TranslateV2 => &translate_v2::TranslateV2Phase,
            Self::EmitFishingCatalog => &fishing_catalog::FishingCatalogPhase,
            Self::EmitLeveledCatalog => &leveled_catalog::LeveledCatalogPhase,
            Self::EmitNpcStatsCatalog => &npc_stats_catalog::NpcStatsCatalogPhase,
            Self::EmitLoadingScreensCatalog => &loading_screens_catalog::LoadingScreensCatalogPhase,
            Self::EmitChallengeCatalog => &challenges::ChallengesPhase,
            Self::EmitEquipmentCondition => &equipment_condition::EquipmentConditionPhase,
            Self::EmitPerkCards => &perk_cards::PerkCardsPhase,
            Self::EmitWeaponModelSwaps => &weapon_model_swaps::WeaponModelSwapsPhase,
            Self::EmitGoldBullion => &gold_bullion::GoldBullionPhase,
            Self::EmitImagespaceData => &imagespace_data::ImagespaceDataPhase,
            Self::EmitReflectionVolumeData => &reflection_volume_data::ReflectionVolumeDataPhase,
            Self::EmitStarfieldRuntimeData => &starfield_runtime_data::StarfieldRuntimeDataPhase,
            Self::EmitObjectiveAreas => &objective_areas::ObjectiveAreasPhase,
            Self::EmitStoryManagerSubset => &story_manager::EmitStoryManagerSubsetPhase,
            Self::FixupsV2 => &fixups_v2::FixupsV2Phase,
            Self::FnvLegacy => &fnv_legacy::FnvLegacyPhase,
            Self::ApplyRegistryMappings => &apply_registry_mappings::ApplyRegistryMappingsPhase,
            Self::StarfieldWorldspaceGate => &starfield_worldspace_gate::StarfieldWorldspaceGatePhase,
            Self::TerrainBtdWrite => &terrain_btd::TerrainBtdWritePhase,
            Self::StarfieldCells => &starfield_cells::StarfieldCellsPhase,
            Self::StarfieldNavmesh => &starfield_navmesh::StarfieldNavmeshPhase,
            Self::StarfieldObjectLod => &starfield_object_lod::StarfieldObjectLodPhase,
            Self::WwiseAudio => &wwise_audio::WwiseAudioPhase,
            Self::AudioRewire => &audio_rewire::AudioRewirePhase,
            Self::Fo4StarfieldVoice => &fo4_starfield_voice::Fo4StarfieldVoicePhase,
            Self::StarfieldAnimations => &starfield_animations::StarfieldAnimationsPhase,
            Self::StarfieldCreatures => &starfield_creatures::StarfieldCreaturesPhase,
            Self::StarfieldFacegen => &starfield_facegen::StarfieldFacegenPhase,
            Self::StarfieldMeshes => &starfield_meshes::StarfieldMeshesPhase,
            Self::StarfieldMaterials => &starfield_materials::StarfieldMaterialsPhase,
            Self::StarfieldTextures => &starfield_textures::StarfieldTexturesPhase,
            Self::StarfieldSounds => &starfield_sounds::StarfieldSoundsPhase,
            Self::StarfieldVoice => &starfield_voice::StarfieldVoicePhase,
            Self::StarfieldParticles => &starfield_particles::StarfieldParticlesPhase,
            Self::StarfieldDecals => &starfield_decals::StarfieldDecalsPhase,
            Self::ConvertNifsV2 => &nifs::ConvertNifsV2Phase,
            Self::ConvertGamebryoNifs => &gamebryo_nifs::ConvertGamebryoNifsPhase,
            Self::ConvertUnrealMaterials => &unreal_materials::UnrealMaterialsPhase,
            Self::ConvertUnrealMeshes => &unreal_meshes::UnrealMeshesPhase,
            Self::ConvertUnrealNavmesh => &unreal_navmesh::UnrealNavmeshPhase,
            Self::ConvertUnrealAnimations => &unreal_animations::UnrealAnimationsPhase,
            Self::ConvertUnrealTerrain => &unreal_terrain::UnrealTerrainPhase,
            Self::DiscoverCreatureCorpus => &creature_corpus::DiscoverCreatureCorpusPhase,
            Self::PlanCreatureDependencies => &creature_corpus::PlanCreatureDependenciesPhase,
            Self::ExecuteCreatureCorpus => &creature_corpus::ExecuteCreatureCorpusPhase,
            Self::ConvertTerrain => &terrain::ConvertTerrainPhase,
            Self::PrepareGraftTerrain => &graft_terrain::PrepareGraftTerrainPhase,
            Self::GraftTerrain => &graft_terrain::GraftTerrainPhase,
            Self::EmitProjectedNavmeshes => &projected_navmeshes::EmitProjectedNavmeshesPhase,
            Self::RebuildProjectedNavi => &projected_navi::RebuildProjectedNaviPhase,
            Self::ConvertInteriorCells => &interior_cells::ConvertInteriorCellsPhase,
            Self::ConvertMaterialsV2 => &materials_v2::ConvertMaterialsV2Phase,
            Self::RewriteMswpMaterialPaths => &mswp_material_paths::RewriteMswpMaterialPathsPhase,
            Self::Fo76WaterFlow => &fo76_water_flow::Fo76WaterFlowPhase,
            Self::Fo76GroundActors => &fo76_ground_actors::Fo76GroundActorsPhase,
            Self::CopySounds => &sounds::CopySoundsPhase,
            Self::CopyMaterializedFacegen => &copy_materialized_facegen::CopyMaterializedFacegenPhase,
            Self::MergeSources => &merge_sources::MergeSourcesPhase,
            Self::ConvertHavok => &havok::ConvertHavokPhase,
            Self::ConvertScripts => &crate::script_conversion::ConvertScriptsPhase,
            Self::PostprocessHavokAssets => &havok_postprocess::PostprocessHavokAssetsPhase,
            Self::SynthesizeDrivers => &drivers::SynthesizeDriversPhase,
            Self::SynthesizeObjectLod => &synthesize_object_lod::SynthesizeObjectLodPhase,
            Self::Walk => &walk::WalkPhase,
            Self::ConvertCreatures => &creatures::ConvertCreaturesPhase,
            Self::ConvertTexturesV2 => &textures_v2::ConvertTexturesV2Phase,
            Self::RecordTranslationMaps => &record_translation::RecordTranslationMapsPhase,
            Self::ConvertEquipment => &equipment::ConvertEquipmentPhase,
            Self::ExtractAtx => &equipment::ExtractAtxPhase,
            Self::ConvertFace => &face::ConvertFacePhase,
            Self::ConvertLegacyWeaponAnimations => &animations::legacy_weapons::ConvertLegacyWeaponAnimationsPhase,
            Self::ConvertSkyrimWeaponAnimations => &animations::skyrim_weapons::phase::ConvertSkyrimWeaponAnimationsPhase,
            Self::ConvertOblivionWeaponAnimations => &animations::tes_weapons::ConvertOblivionWeaponAnimationsPhase,
            Self::ConvertStarfieldWeaponAnimations => &animations::starfield_weapons_phase::ConvertStarfieldWeaponAnimationsPhase,
            Self::ConvertLegacyWeaponParts => &animations::weapon_parts::ConvertLegacyWeaponPartsPhase,
            Self::Scaffold => &scaffold::ScaffoldPhase,
            Self::BuildEsp => &build_esp::BuildEspPhase,
            Self::PrepareSkyrimMagicRuntime => &skyrim_magic_runtime::PrepareSkyrimMagicRuntimePhase,
            Self::PrepareFnvRadiationRuntime => &fnv_radiation_runtime::PrepareFnvRadiationRuntimePhase,
            Self::RegenerateModt => &regenerate_modt::RegenerateModtPhase,
            Self::IndexModConnectPoints => &indexed_mod_models::IndexModConnectPointsPhase,
            Self::EmitBackpackGroundModels => &backpack_ground_models::BackpackGroundModelsPhase,
            Self::EmitModtManifest => &emit_modt_manifest::EmitModtManifestPhase,
            Self::RebuildCellOffsets => &rebuild_cell_offsets::RebuildCellOffsetsPhase,
            Self::FinalizePluginRecords => &final_plugin::FinalizePluginRecordsPhase,
            #[cfg(test)]
            Self::TestHandshakeLeft => &test_phases::HandshakeLeftPhase,
            #[cfg(test)]
            Self::TestHandshakeRight => &test_phases::HandshakeRightPhase,
            #[cfg(test)]
            Self::TestEventBurst => &test_phases::EventBurstPhase,
            #[cfg(test)]
            Self::TestNoop => &test_phases::NoopPhase,
            #[cfg(test)]
            Self::TestPanic => &test_phases::PanicPhase,
        }
    }

    /// Asset-track phases run without the run's source plugin.
    pub fn requires_source_plugin(self) -> bool {
        !matches!(self, Self::ApplyRegistryMappings | Self::StarfieldAnimations | Self::StarfieldCreatures | Self::StarfieldMeshes | Self::StarfieldMaterials | Self::StarfieldTextures | Self::ConvertNifsV2 | Self::ConvertGamebryoNifs | Self::PrepareGraftTerrain | Self::GraftTerrain | Self::ConvertMaterialsV2 | Self::RewriteMswpMaterialPaths | Self::CopySounds | Self::CopyMaterializedFacegen | Self::MergeSources | Self::ConvertHavok | Self::ConvertScripts | Self::PostprocessHavokAssets | Self::SynthesizeDrivers | Self::ConvertTexturesV2 | Self::RecordTranslationMaps | Self::ExtractAtx | Self::Scaffold | Self::BuildEsp | Self::RegenerateModt | Self::EmitModtManifest | Self::RebuildCellOffsets | Self::FinalizePluginRecords) && self.phase().requires_source_plugin()
    }
}

#[cfg(test)]
pub(crate) mod test_phases {
    //! cfg(test)-only phases for the per-run-lock concurrency tests and the pipeline plan tests.

    use std::sync::OnceLock;
    use std::time::Duration;

    use crossbeam_channel::{Receiver, Sender, bounded};

    use super::{Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

    pub(crate) struct HandshakeChans {
        pub left_to_right: (Sender<()>, Receiver<()>),
        pub right_to_left: (Sender<()>, Receiver<()>),
    }

    pub(crate) fn handshake_chans() -> &'static HandshakeChans {
        static CHANS: OnceLock<HandshakeChans> = OnceLock::new();
        CHANS.get_or_init(|| HandshakeChans {
            left_to_right: bounded(1),
            right_to_left: bounded(1),
        })
    }

    /// Sends to the right phase, then waits for it; completes only when both are in flight.
    pub(crate) struct HandshakeLeftPhase;
    impl Phase for HandshakeLeftPhase {
        fn name(&self) -> &'static str {
            "test_handshake_left"
        }
        fn run(&self, _ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
            let c = handshake_chans();
            c.left_to_right
                .0
                .send(())
                .map_err(|_| PhaseError::Internal("handshake send failed".into()))?;
            c.right_to_left
                .1
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| PhaseError::Internal("no overlap".into()))?;
            Ok(PhaseReport::default())
        }
    }

    pub(crate) struct HandshakeRightPhase;
    impl Phase for HandshakeRightPhase {
        fn name(&self) -> &'static str {
            "test_handshake_right"
        }
        fn run(&self, _ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
            let c = handshake_chans();
            c.right_to_left
                .0
                .send(())
                .map_err(|_| PhaseError::Internal("handshake send failed".into()))?;
            c.left_to_right
                .1
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| PhaseError::Internal("no overlap".into()))?;
            Ok(PhaseReport::default())
        }
    }

    pub(crate) fn burst_release() -> &'static (Sender<()>, Receiver<()>) {
        static REL: OnceLock<(Sender<()>, Receiver<()>)> = OnceLock::new();
        REL.get_or_init(|| bounded(1))
    }

    pub(crate) struct NoopPhase;
    impl Phase for NoopPhase {
        fn name(&self) -> &'static str {
            "test_noop"
        }
        fn run(&self, _ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
            Ok(PhaseReport::default())
        }
    }

    pub(crate) struct PanicPhase;
    impl Phase for PanicPhase {
        fn name(&self) -> &'static str {
            "test_panic"
        }
        fn run(&self, _ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
            panic!("intentional test panic");
        }
    }

    /// Sends 4 progress events, then blocks until released: proves event draining works mid-phase without the run lock.
    pub(crate) struct EventBurstPhase;
    impl Phase for EventBurstPhase {
        fn name(&self) -> &'static str {
            "test_event_burst"
        }
        fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
            for i in 0..4u32 {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
                    phase: "test_event_burst",
                    current: i,
                    total: 4,
                    item: None,
                });
            }
            burst_release()
                .1
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| PhaseError::Internal("never released".into()))?;
            Ok(PhaseReport::default())
        }
    }
}

pub struct DispatchParams {
    pub mod_path: PathBuf,
    pub source_extracted_dir: PathBuf,
    pub target_extracted_dir: Option<PathBuf>,
    pub target_data_dir: Option<PathBuf>,
    pub params: JsonValue,
}

pub fn run_phase(
    owned: &crate::run::OwnedRun,
    id: PhaseId,
    params: DispatchParams,
) -> Result<PhaseReport, PhaseError> {
    let phase = id.phase();

    // Phases on distinct runs run concurrently; the run's own cancel flag reaches PhaseCtx.
    let started = Instant::now();

    // Holds a mutable borrow of this run only.
    let phase_result: Result<PhaseReport, PhaseError> = {
        let mut run = owned
            .run
            .lock()
            .map_err(|_| PhaseError::Internal("run lock poisoned".into()))?;
        if id.requires_source_plugin() && run.source_handle().is_none() {
            return Err(PhaseError::Internal(
                "this phase requires a source plugin".into(),
            ));
        }
        let mut ctx = PhaseCtx {
            run: &mut run,
            mod_path: &params.mod_path,
            source_extracted_dir: &params.source_extracted_dir,
            target_extracted_dir: params.target_extracted_dir.as_deref(),
            target_data_dir: params.target_data_dir.as_deref(),
            params: &params.params,
            cancel: &owned.cancel,
        };
        ctx.run.tap_stage("phase", phase.name(), regen_taps::When::Before, None);
        let result = match catch_unwind(AssertUnwindSafe(|| phase.run(&mut ctx))) {
            Ok(result) => result,
            Err(payload) => Err(PhaseError::Internal(phase_panic_message(
                phase.name(),
                payload.as_ref(),
            ))),
        };
        if result.is_ok() {
            ctx.run.tap_stage("phase", phase.name(), regen_taps::When::After, None);
        }
        result
    };

    let mut report = phase_result?;
    report.elapsed_ms = started.elapsed().as_millis() as u64;

    let _ = owned.event_tx.try_send(PhaseEvent::Completed {
        phase: phase.name(),
        report: report.clone(),
    });

    Ok(report)
}

#[cfg(test)]
pub(crate) mod dispatcher_tests {
    use super::*;
    use crate::run::{RunConfig, RunParams, create_run};
    use crate::game::Game;

    pub(crate) fn test_run() -> crate::run::OwnedRun {
        test_run_with_workers(None)
    }

    pub(crate) fn test_run_with_workers(conversion_workers: Option<usize>) -> crate::run::OwnedRun {
        create_run(RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                conversion_workers,
                ..Default::default()
            },
        })
        .expect("create_run")
    }

    pub(crate) fn test_dispatch() -> DispatchParams {
        DispatchParams {
            mod_path: PathBuf::new(),
            source_extracted_dir: PathBuf::new(),
            target_extracted_dir: None,
            target_data_dir: None,
            params: serde_json::json!({}),
        }
    }

    #[test]
    fn phases_on_distinct_runs_run_concurrently() {
        let id_a = test_run();
        let id_b = test_run();

        let (ra, rb) = std::thread::scope(|scope| {
            let ja = scope.spawn(|| run_phase(&id_a, crate::phase::PhaseId::TestHandshakeLeft, test_dispatch()));
            let jb = scope.spawn(|| run_phase(&id_b, crate::phase::PhaseId::TestHandshakeRight, test_dispatch()));
            (ja.join().expect("left thread"), jb.join().expect("right thread"))
        });

        assert!(ra.is_ok(), "left phase: {ra:?}");
        assert!(rb.is_ok(), "right phase: {rb:?}");

        drop(id_a);
        drop(id_b);
    }

    #[test]
    fn drain_during_phase_does_not_block() {
        let owned = std::sync::Arc::new(test_run());
        let j = std::thread::spawn({
            let owned = std::sync::Arc::clone(&owned);
            move || run_phase(&owned, crate::phase::PhaseId::TestEventBurst, test_dispatch())
        });

        let mut got = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while got < 4 && std::time::Instant::now() < deadline {
            match owned.events.try_recv() {
                Ok(PhaseEvent::Progress { phase, .. }) => {
                    assert_eq!(phase, "test_event_burst");
                    got += 1;
                }
                Ok(_) => {}
                Err(_) => std::thread::yield_now(),
            }
        }
        assert_eq!(got, 4, "expected 4 events drained mid-phase");

        test_phases::burst_release().0.send(()).unwrap();
        let r = j.join().expect("phase thread");
        assert!(r.is_ok(), "burst phase: {r:?}");

        drop(owned);
    }

    #[test]
    fn phase_panic_does_not_poison_run_lock() {
        let owned = test_run();

        let err = run_phase(&owned, crate::phase::PhaseId::TestPanic, test_dispatch()).expect_err("panic phase errors");
        let msg = err.to_string();
        assert!(
            msg.contains("phase test_panic panicked: intentional test panic"),
            "unexpected panic error: {msg}"
        );

        let recovered = run_phase(&owned, crate::phase::PhaseId::TestNoop, test_dispatch());
        assert!(
            recovered.is_ok(),
            "run lock should remain usable: {recovered:?}"
        );

        drop(owned);
    }
}
