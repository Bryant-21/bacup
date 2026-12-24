use std::collections::BTreeMap;
use std::path::PathBuf;

use mk_core::game_profiles::{GameProfile, get_profile};

use super::namespace::{AssetEnv, ProfileView};
use super::params::nifs::NifBuildInputs;
use super::target_dedupe::TargetDedupe;
use crate::model::models::{AssetRef, ConversionContext, ConversionSummary, DependencyGraph};
use crate::system::target_assets::TargetAssetStore;

pub type ForcedOutput<'a> = &'a dyn Fn(&AssetRef) -> Option<String>;

pub struct AssetPhaseInput<'a> {
    pub ctx: &'a ConversionContext,
    /// `graph.all_assets` is the phase's asset list; textures/materials append to it.
    pub graph: &'a mut DependencyGraph,
    pub dedupe: &'a mut TargetDedupe,
    pub summary: &'a mut ConversionSummary,
    pub target_store: Option<&'a dyn TargetAssetStore>,
    pub source_profile: Option<&'static GameProfile>,
    pub nif: NifBuildInputs<'a>,
    pub forced_output: Option<ForcedOutput<'a>>,
    pub forced_base: Option<&'a dyn Fn(&AssetRef) -> bool>,
    /// Lower-case `/` source path -> override path.
    pub material_source_overrides: BTreeMap<String, String>,
    /// Source material root candidates: `source_data_dir`, `source_extracted_dir`, `extracted_dir`.
    pub source_roots: Vec<PathBuf>,
    /// The orchestrator's `source_extracted_dir` (postprocess falls back to it after `source_data_dir`).
    pub source_extracted_dir: Option<PathBuf>,
}

impl<'a> AssetPhaseInput<'a> {
    /// Profiles come from the context's game ids; source roots start with `source_data_dir`.
    pub fn new(
        ctx: &'a ConversionContext,
        graph: &'a mut DependencyGraph,
        dedupe: &'a mut TargetDedupe,
        summary: &'a mut ConversionSummary,
        nif: NifBuildInputs<'a>,
    ) -> Self {
        Self {
            ctx,
            graph,
            dedupe,
            summary,
            target_store: None,
            source_profile: get_profile(&ctx.source_game),
            nif,
            forced_output: None,
            forced_base: None,
            material_source_overrides: BTreeMap::new(),
            source_roots: ctx.source_data_dir.iter().cloned().collect(),
            source_extracted_dir: None,
        }
    }

    pub fn env(&self) -> AssetEnv<'_> {
        AssetEnv {
            ctx: self.ctx,
            graph: Some(&*self.graph),
            source_profile: self.source_profile.map(|p| ProfileView { id: p.id, asset_prefix: p.asset_prefix }),
            target_store: self.target_store,
            forced_output: self.forced_output,
            forced_base: self.forced_base,
        }
    }
}
