use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Weak};

use conversion_native::api::run::{self as native_run, CreateRunParams, RunTarget};
use conversion_native::api::sinks::attach_sink_to_run;
use conversion_native::run::{OwnedRun, RunConfig};
use conversion_native::game::Game;

use crate::unified::error::{UnifiedError, UnifiedResult};

/// Which run slots a wave group needs; the textures run also serves materials, the havok run drivers.
#[derive(Clone, Copy, Debug, Default)]
pub struct WaveRunNeeds {
    pub textures_or_materials: bool,
    pub nifs: bool,
    pub havok_or_drivers: bool,
    /// Havok proper (not just drivers): the havok run gets the source asset inventory.
    pub havok: bool,
    pub sounds: bool,
}

#[derive(Clone, Debug)]
pub struct AssetRunsParams {
    pub source: Game,
    pub target: Game,
    pub output_plugin_name: String,
    pub is_whole_plugin: bool,
    pub user_mod: bool,
    pub conversion_workers: Option<usize>,
    pub native_assets: bool,
    pub replace_fo4_materials: bool,
    pub base_asset_namespace: String,
    pub base_asset_relocation_mesh_roots: Vec<String>,
    pub target_data_dir: Option<PathBuf>,
    pub target_extracted_dir: Option<PathBuf>,
    pub source_data_dir: Option<PathBuf>,
    /// The record run builds the relocation plan and shares it (`share_relocation`); the
    /// textures and nifs runs then skip their own scan. Off for assets-only runs.
    pub relocation_from_record_run: bool,
    pub relocation_source_plugin: Option<PathBuf>,
    pub mod_path: Option<PathBuf>,
    /// A user mod's own folder and the extra install roots: the weapon parts read the KFs the mod ships.
    pub additional_source_asset_roots: Vec<PathBuf>,
    /// The converted masters' `<stem> - Main.ba2`: a user mod's weapon may wear a model only its converted master ships.
    pub converted_master_archives: Vec<PathBuf>,
    pub user_mod_asset_roots: Vec<PathBuf>,
    /// `RunConfig`'s, for the textures run: it bakes the mod's textures into the game's materials.
    pub user_mod_base_masters: Vec<PathBuf>,
}

pub type InventoryAttach<'a> = &'a (dyn Fn(&OwnedRun) -> Result<(), String> + Sync);

/// A native conversion run; dropping it releases it. The drainer reads its events through a [`Weak`].
pub struct AssetRun(Arc<OwnedRun>);

impl std::fmt::Debug for AssetRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("AssetRun").field(&self.0.id()).finish()
    }
}

impl AssetRun {
    pub fn id(&self) -> u64 {
        self.0.id()
    }

    pub fn owned(&self) -> &OwnedRun {
        &self.0
    }

    pub fn shared(&self) -> Arc<OwnedRun> {
        Arc::clone(&self.0)
    }
}

/// Per-wave-group native runs: `textures` (textures + materials), `nifs`, `havok` (havok + drivers), `sounds`. Stub
/// plugin handles; asset phases never read them.
#[derive(Debug, Default)]
pub struct AssetRuns {
    pub textures: Option<AssetRun>,
    pub nifs: Option<AssetRun>,
    pub havok: Option<AssetRun>,
    pub sounds: Option<AssetRun>,
}

fn clean(path: &Option<PathBuf>) -> Option<PathBuf> {
    path.clone().filter(|p| !p.as_os_str().is_empty())
}

impl AssetRuns {
    /// On any failure the runs created so far are dropped.
    pub fn create(
        params: &AssetRunsParams,
        needs: WaveRunNeeds,
        inventory: Option<InventoryAttach<'_>>,
    ) -> UnifiedResult<Self> {
        let make = |needs_relocation: bool, needs_inventory: bool, bakes_mod_textures: bool| -> UnifiedResult<AssetRun> {
            let mut config = RunConfig {
                output_plugin_name: params.output_plugin_name.clone(),
                is_whole_plugin: params.is_whole_plugin,
                user_mod: params.user_mod,
                conversion_workers: params.conversion_workers,
                native_assets: params.native_assets,
                nifs_only: params.relocation_source_plugin.is_some(),
                replace_fo4_materials: params.replace_fo4_materials,
                base_asset_namespace: params.base_asset_namespace.clone(),
                base_asset_relocation_mesh_roots: params.base_asset_relocation_mesh_roots.clone(),
                target_data_dir: clean(&params.target_data_dir),
                target_extracted_dir: clean(&params.target_extracted_dir),
                mod_path: clean(&params.mod_path),
                additional_source_asset_roots: params.additional_source_asset_roots.clone(),
                converted_master_archives: params.converted_master_archives.clone(),
                user_mod_asset_roots: params.user_mod_asset_roots.clone(),
                ..RunConfig::default()
            };
            if bakes_mod_textures {
                config.user_mod_base_masters = params.user_mod_base_masters.clone();
            }
            if needs_relocation && !params.relocation_from_record_run {
                // The source extracted dir makes the run build the relocation member set.
                config.source_extracted_dir = clean(&params.source_data_dir);
            }
            let owned = native_run::create_run_from_paths(CreateRunParams {
                source: params.source,
                target: params.target,
                source_plugin_path: params.relocation_source_plugin.clone().filter(|_| needs_relocation),
                target_plugin: RunTarget::New { plugin_name: params.output_plugin_name.clone() },
                master_plugin_paths: Vec::new(),
                source_strings_dir: None,
                config,
            })
            .map_err(|e| UnifiedError::Native(format!("create asset run: {e}")))?;
            let run = AssetRun(Arc::new(owned));
            if needs_relocation && params.relocation_source_plugin.is_some() {
                native_run::release_source_handle(run.owned()).map_err(|e| UnifiedError::Native(e.to_string()))?;
            }
            if let (true, Some(attach)) = (needs_inventory, inventory) {
                attach(run.owned()).map_err(|e| UnifiedError::Native(format!("attach source asset inventory: {e}")))?;
            }
            Ok(run)
        };
        let maybe = |wanted: bool, relocation: bool, inventory: bool, bakes_mod_textures: bool| -> UnifiedResult<Option<AssetRun>> {
            wanted.then(|| make(relocation, inventory, bakes_mod_textures)).transpose()
        };
        Ok(Self {
            textures: maybe(needs.textures_or_materials, true, true, true)?,
            nifs: maybe(needs.nifs, true, false, false)?,
            havok: maybe(needs.havok_or_drivers, false, needs.havok, false)?,
            sounds: maybe(needs.sounds, false, false, false)?,
        })
    }

    pub fn share_relocation(&self, plan: &native_run::RelocationPlan) -> UnifiedResult<()> {
        for run in [&self.textures, &self.nifs].into_iter().flatten() {
            native_run::apply_relocation(plan, run.owned())
                .map_err(|e| UnifiedError::Native(format!("share relocation: {e}")))?;
        }
        Ok(())
    }

    fn runs(&self) -> impl Iterator<Item = &AssetRun> {
        [&self.textures, &self.nifs, &self.havok, &self.sounds].into_iter().flatten()
    }

    pub fn run_ids(&self) -> Vec<u64> {
        self.runs().map(AssetRun::id).collect()
    }

    pub fn find(&self, id: u64) -> Option<&OwnedRun> {
        self.runs().find(|run| run.id() == id).map(AssetRun::owned)
    }

    pub fn event_handles(&self) -> Vec<(u64, Weak<OwnedRun>)> {
        self.runs().map(|run| (run.id(), Arc::downgrade(&run.0))).collect()
    }

    pub fn cancel_flags(&self) -> Vec<Arc<AtomicBool>> {
        self.runs().map(|run| Arc::clone(&run.owned().cancel)).collect()
    }

    pub fn attach_sink(&self, sink_id: u64) -> UnifiedResult<()> {
        for run in self.runs() {
            attach_sink_to_run(run.owned(), sink_id).map_err(|e| UnifiedError::Native(format!("attach sink: {e}")))?;
        }
        Ok(())
    }

    pub fn cancel_all(&self) {
        for run in self.runs() {
            let _ = native_run::cancel_run(run.owned());
        }
    }

    pub fn drop_all(&mut self) {
        self.textures = None;
        self.nifs = None;
        self.havok = None;
        self.sounds = None;
    }
}
