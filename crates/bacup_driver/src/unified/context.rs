use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use conversion_native::phase::final_plugin::{FinalPlugin, FinalPluginIndex};
use conversion_native::target_preflight::AssetIndex;


use crate::model::models::{ConversionContext, ConversionSummary, RunResult};
use crate::model::source_pairs::CreatureCorpusPolicyPayload;
use crate::system::memory_report::MemoryReport;
use crate::system::target_assets::TargetAssetStore;
use crate::util::timing_report::TimingReport;

#[derive(Debug, Default)]
pub struct ActivePolicies {
    pub creature_corpus_policy: Option<CreatureCorpusPolicyPayload>,
}

/// `target_record_preflight_*` ctx attributes: `(editor_id, signature, form_key)` rows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TargetPreflightInfo {
    pub rows: Vec<(String, String, String)>,
    pub master_names: Vec<String>,
    pub missing_masters: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Default)]
pub struct NativeStats {
    pub translate: serde_json::Value,
    pub story_manager: serde_json::Value,
    pub creature_dependency: serde_json::Value,
    pub creature_corpus_discovery: serde_json::Value,
    pub creature_corpus_execution: serde_json::Value,
    pub overwrite_paths: Vec<String>,
}

#[derive(Debug, Default)]
pub struct FnvLegacyState {
    pub completed: AtomicBool,
    pub skip_reasons: Mutex<BTreeMap<String, u64>>,
    pub weapon_animation_profiles: AtomicBool,
    pub skyrim_weapon_animation_profiles: AtomicBool,
    pub oblivion_weapon_animation_profiles: AtomicBool,
    pub starfield_weapon_animation_profiles: AtomicBool,
}

#[derive(Debug, Default)]
pub struct RecordTrackFlags {
    pub source_closed: AtomicBool,
    pub worldspace_patched: AtomicBool,
    pub shared_asset_conversion_enabled: AtomicBool,
}

enum AssetBacking {
    Files(AssetIndex),
    Store(Arc<dyn TargetAssetStore + Send + Sync>),
}

pub struct TargetAssetPreflight {
    pub workers: usize,
    pub asset_count: u64,
    pub files_scanned: u64,
    pub warnings: Vec<String>,
    backing: AssetBacking,
}

impl TargetAssetPreflight {
    pub fn from_files(index: AssetIndex) -> Self {
        Self {
            workers: index.workers,
            asset_count: index.asset_count() as u64,
            files_scanned: index.files_scanned as u64,
            warnings: index.warnings.clone(),
            backing: AssetBacking::Files(index),
        }
    }

    /// A store answers lookups itself; its asset count stands in for the file scan count.
    pub fn from_store(store: Arc<dyn TargetAssetStore + Send + Sync>, workers: usize) -> Self {
        Self {
            workers,
            asset_count: store.asset_count(),
            files_scanned: store.asset_count(),
            warnings: store.warnings(),
            backing: AssetBacking::Store(store),
        }
    }

    pub fn has_asset(&self, source_path: &str, asset_type: &str) -> bool {
        match &self.backing {
            AssetBacking::Files(index) => index.has_asset_for_type(source_path, asset_type),
            AssetBacking::Store(store) => store.has_asset_for_type(source_path, asset_type),
        }
    }

    /// Empty when a store backs the index.
    pub fn keys(&self) -> BTreeSet<String> {
        match &self.backing {
            AssetBacking::Files(index) => index.keys.iter().cloned().collect(),
            AssetBacking::Store(_) => BTreeSet::new(),
        }
    }

    /// Empty when a store backs the index.
    pub fn owners(&self) -> BTreeMap<String, String> {
        match &self.backing {
            AssetBacking::Files(index) => index.owners.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            AssetBacking::Store(_) => BTreeMap::new(),
        }
    }
}

/// `summary` here is authoritative; the copy in `conversion` is the build-time default.
pub struct UnifiedCtx {
    pub mod_path: PathBuf,
    pub summary: Mutex<ConversionSummary>,
    pub run_result: Mutex<RunResult>,
    /// Shared with the regen when `PluginPortRequest::timing` is set.
    pub timing: crate::regen::SharedTiming,
    /// Set only with `--memory-report`.
    pub memory: Option<Arc<MemoryReport>>,
    pub policies: ActivePolicies,
    pub target_preflight: TargetPreflightInfo,
    pub native_stats: NativeStats,
    pub fnv_legacy: FnvLegacyState,
    pub record_flags: RecordTrackFlags,
    pub conversion: ConversionContext,
    pub source_plugin_path: PathBuf,
    /// Optional extra source roots; the asset-wave input builder appends them after `source_data_dir`.
    pub source_extracted_dir: Option<PathBuf>,
    pub extracted_dir: Option<PathBuf>,
    pub target_master_plugin_paths: Vec<PathBuf>,
    pub anim_text_data_base_race_path: Option<PathBuf>,
    pub target_asset_store: Option<Arc<dyn TargetAssetStore + Send + Sync>>,
    pub target_asset_index: Option<Arc<TargetAssetPreflight>>,
    pub legacy_music_manifest: Option<Vec<BTreeMap<String, String>>>,
    /// The built plugin from Build ESP until Finalize Plugin Records writes it (no file in between).
    pub final_plugin: Mutex<Option<FinalPlugin>>,
    pub final_plugin_index: Mutex<Option<Arc<FinalPluginIndex>>>,
    pub esm_patches: Mutex<Vec<conversion_native::phase::final_plugin::EsmPatch>>,
    /// The final plugin's LOD record groups, from Finalize Plugin Records until Generate LOD takes them.
    pub final_plugin_lod: Mutex<Option<Arc<esp_authoring_core::plugin_runtime::ParsedPlugin>>>,
    /// Kept from the record run's drop until the regen writes the registry files, so post steps can resolve keys.
    pub converter_ids: Mutex<Option<conv_core::converter_ids::ConverterIds>>,
}

impl UnifiedCtx {
    pub fn new(conversion: ConversionContext, source_plugin_path: PathBuf) -> Self {
        Self {
            mod_path: conversion.mod_path.clone(),
            summary: Mutex::new(conversion.summary.clone()),
            run_result: Mutex::new(RunResult::default()),
            timing: Arc::new(Mutex::new(TimingReport::new())),
            memory: None,
            policies: ActivePolicies::default(),
            target_preflight: TargetPreflightInfo::default(),
            native_stats: NativeStats::default(),
            fnv_legacy: FnvLegacyState::default(),
            record_flags: RecordTrackFlags::default(),
            conversion,
            source_plugin_path,
            source_extracted_dir: None,
            extracted_dir: None,
            target_master_plugin_paths: Vec::new(),
            anim_text_data_base_race_path: None,
            target_asset_store: None,
            target_asset_index: None,
            legacy_music_manifest: None,
            final_plugin: Mutex::new(None),
            final_plugin_index: Mutex::new(None),
            esm_patches: Mutex::new(Vec::new()),
            final_plugin_lod: Mutex::new(None),
            converter_ids: Mutex::new(None),
        }
    }
}
