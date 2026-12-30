use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};

use conversion_native::api::run::RelocationPlan;
use conversion_native::run::OwnedRun;
use conversion_native::source_inventory::SourceAssetInventory;
use conversion_native::terrain_textures::manifest::TerrainTextureJob;

use crate::asset_phases::nif_options::NifSkinInputs;
use crate::asset_phases::target_dedupe::TargetDedupe;
use crate::assets::weapon_report::MetadataRow;
use crate::model::models::{AssetRef, ConversionContext};
use crate::system::target_assets::TargetAssetStore;
use crate::asset_plan::planner::AssetPolicy;

pub type ForcedOutputFn = Box<dyn Fn(&AssetRef) -> Option<String> + Send + Sync>;
pub type ForcedBaseFn = Box<dyn Fn(&AssetRef) -> bool + Send + Sync>;
/// Weapon rows the record track writes after the seed was published; the asset track reads them live.
pub type SharedRows = Arc<Mutex<Vec<MetadataRow>>>;

/// Published after `collect_assets`: everything wave A1 (and the asset-run setup) reads.
pub struct AssetSeed {
    /// The live `ConversionContext` at hand-off (`ctx.assets` lives in `assets`).
    pub conversion: ConversionContext,
    pub assets: Vec<AssetRef>,
    pub translate_records: bool,
    pub relocation_source_plugin: Option<PathBuf>,
    /// A third-party mod on top of a converted base: base-game relocation members are not re-shipped.
    pub user_mod: bool,
    /// An assets-only user mod: no records drive its assets (Skyrim sounds copy without receipts).
    pub user_mod_assets_only: bool,
    pub source_extracted_dir: Option<PathBuf>,
    pub extracted_dir: Option<PathBuf>,
    pub weapon_metadata_rows: SharedRows,
    pub skin: NifSkinInputs,
    pub target_store: Option<Arc<dyn TargetAssetStore + Send + Sync>>,
    /// Builds the asset track's own `TargetDedupe` on the asset thread (it holds non-`Send` lookups).
    pub dedupe: Option<Box<dyn Fn() -> TargetDedupe + Send + Sync>>,
    pub forced_output: Option<ForcedOutputFn>,
    pub forced_base: Option<ForcedBaseFn>,
    pub policies: Option<Arc<dyn AssetPolicy + Send + Sync>>,
    pub inventory: Option<Arc<SourceAssetInventory>>,
    pub creature_corpus_policy_present: bool,
    /// The converted masters' `<stem> - Main.ba2` (user mods only).
    pub converted_master_archives: Vec<PathBuf>,
    pub user_mod_asset_roots: Vec<PathBuf>,
    pub user_mod_base_masters: Vec<PathBuf>,
}

impl Default for AssetSeed {
    fn default() -> Self {
        Self {
            conversion: ConversionContext::default(),
            assets: Vec::new(),
            translate_records: true,
            relocation_source_plugin: None,
            user_mod: false,
            user_mod_assets_only: false,
            source_extracted_dir: None,
            extracted_dir: None,
            weapon_metadata_rows: SharedRows::default(),
            skin: NifSkinInputs::new(PathBuf::new()),
            target_store: None,
            dedupe: None,
            forced_output: None,
            forced_base: None,
            policies: None,
            inventory: None,
            creature_corpus_policy_present: false,
            converted_master_archives: Vec::new(),
            user_mod_asset_roots: Vec::new(),
            user_mod_base_masters: Vec::new(),
        }
    }
}

/// The record track's products the asset plan reads, published after translate, creatures, equipment and weapon animations.
#[derive(Debug, Default)]
pub struct RecordAssetInputs {
    /// The context with `addon_index_map` merged (wave A2 reads it); `None` keeps the seed's.
    pub conversion: Option<ConversionContext>,
    pub decisions: Vec<(String, String)>,
    pub creature_corpus_executed: bool,
    pub fnv_weapon_animation_profiles: bool,
    /// Paths the record run overwrites in the target game's files on purpose; the base-game skip does not apply.
    pub native_overwrite: Vec<String>,
    /// The record run's relocation plan, taken at publish: the record run is dropped after Build ESP,
    /// often before the asset track builds A2, so a handle to the run would dangle.
    pub relocation: Option<Arc<RelocationPlan>>,
}

/// The terrain phase's products the asset plan reads, published on every record path (with or without terrain). The
/// plan's NIF and texture nodes wait for it, so grass NIFs convert in the one NIF stage.
#[derive(Debug, Default)]
pub struct TerrainAssetInputs {
    pub texture_jobs: Vec<TerrainTextureJob>,
    pub grass_nifs: Vec<AssetRef>,
}

type Observer = Box<dyn Fn(&'static str) + Send + Sync>;
type ObserverSlot = Arc<Mutex<Option<Observer>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn notify(observer: &ObserverSlot, name: &'static str) {
    if let Some(f) = lock(observer).as_ref() {
        f(name);
    }
}

/// A one-shot hand-off. `wait` returns `None` once the gate was released as failed, even if a value was published earlier.
pub struct Gate<T> {
    name: &'static str,
    slot: OnceLock<Arc<T>>,
    failed: AtomicBool,
    cv: (Mutex<()>, Condvar),
    observer: ObserverSlot,
}

impl<T> Default for Gate<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Gate<T> {
    pub fn new() -> Self {
        Self::with_observer("gate", ObserverSlot::default())
    }

    fn with_observer(name: &'static str, observer: ObserverSlot) -> Self {
        Self { name, slot: OnceLock::new(), failed: AtomicBool::new(false), cv: (Mutex::new(()), Condvar::new()), observer }
    }

    /// A second publish keeps the first value.
    pub fn publish(&self, value: T) {
        {
            let _guard = lock(&self.cv.0);
            let _ = self.slot.set(Arc::new(value));
            self.cv.1.notify_all();
        }
        notify(&self.observer, self.name);
    }

    pub fn release_failed(&self) {
        {
            let _guard = lock(&self.cv.0);
            self.failed.store(true, Ordering::SeqCst);
            self.cv.1.notify_all();
        }
        notify(&self.observer, self.name);
    }

    pub fn release_if_pending(&self) {
        if self.slot.get().is_none() {
            self.release_failed();
        }
    }

    pub fn is_released(&self) -> bool {
        self.failed.load(Ordering::SeqCst) || self.slot.get().is_some()
    }

    pub fn get(&self) -> Option<Arc<T>> {
        self.slot.get().cloned()
    }

    pub fn wait(&self) -> Option<Arc<T>> {
        let mut guard = lock(&self.cv.0);
        loop {
            if self.failed.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(value) = self.slot.get() {
                return Some(Arc::clone(value));
            }
            guard = self.cv.1.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

pub struct TrackSignals {
    pub assets_ready: Gate<AssetSeed>,
    pub fixups_done: Gate<RecordAssetInputs>,
    pub terrain_done: Gate<TerrainAssetInputs>,
    pub asset_a2_done: Gate<()>,
    pub record_done: Gate<()>,
    pub asset_track_failed: AtomicBool,
    /// The record run once it exists; a wave failure cancels it. Dangling once the run is gone.
    pub record_run: Mutex<Weak<OwnedRun>>,
    pub record_label: Mutex<Option<String>>,
    record_failed: AtomicBool,
    observer: ObserverSlot,
}

impl Default for TrackSignals {
    fn default() -> Self {
        Self::new()
    }
}

impl TrackSignals {
    pub fn new() -> Self {
        let observer = ObserverSlot::default();
        Self {
            assets_ready: Gate::with_observer("assets_ready", observer.clone()),
            fixups_done: Gate::with_observer("fixups_done", observer.clone()),
            terrain_done: Gate::with_observer("terrain_done", observer.clone()),
            asset_a2_done: Gate::with_observer("asset_a2_done", observer.clone()),
            record_done: Gate::with_observer("record_done", observer.clone()),
            asset_track_failed: AtomicBool::new(false),
            record_run: Mutex::new(Weak::new()),
            record_label: Mutex::new(None),
            record_failed: AtomicBool::new(false),
            observer,
        }
    }

    /// Reports every gate publish / release, and `record_failed`, by name (test and diagnostics hook).
    pub fn set_observer(&self, observer: impl Fn(&'static str) + Send + Sync + 'static) {
        *lock(&self.observer) = Some(Box::new(observer));
    }

    pub fn record_failed(&self) -> bool {
        self.record_failed.load(Ordering::SeqCst)
    }

    /// Releases every gate the asset track may wait on, so `wait` returns `None` and nothing deadlocks.
    pub fn release_record_failed(&self) {
        self.record_failed.store(true, Ordering::SeqCst);
        notify(&self.observer, "record_failed");
        self.assets_ready.release_failed();
        self.fixups_done.release_failed();
        self.asset_a2_done.release_failed();
        self.terrain_done.release_failed();
        self.record_done.release_failed();
    }

    /// For a record track cancelled before it published everything: a pending gate would hang the asset track.
    pub fn release_pending(&self) {
        self.assets_ready.release_if_pending();
        self.fixups_done.release_if_pending();
        self.terrain_done.release_if_pending();
        self.record_done.release_if_pending();
    }

    pub fn record_run(&self) -> Option<Arc<OwnedRun>> {
        self.record_run.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
    }

    pub fn record_label(&self) -> Option<String> {
        self.record_label.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}
