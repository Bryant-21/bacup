//! Bridge from the structured writers to the subset translator (`conv_translate_stage::subset`): a raw `World` over the
//! run's masters, the run's mapper as [`Persisted`] state, and an [`Emitter`] over the target handle's string tables.
//!
//! shortcut: the run's mapper is still the old `MapperState`, so each writer converts it in and out. Drop
//! the conversion once the main translate stage persists its own state.

use std::path::PathBuf;
use std::sync::Arc;

use conv_core::plugin::Plugin;
use conv_core::strings::{Kind, StringTables};
use conv_translate::driver::mapper::{EidIndex, MapperOptions, MapperState, Resolution};
use conv_translate::driver::DriverConfig;
use conv_translate::emit::Emitter;
use conv_translate::site::FormKey as RawKey;
use conv_translate::world::{RunConfig, World};
use conv_translate_stage::subset::Persisted;
use esp_authoring_core::plugin_runtime::{NativePluginSlot, plugin_handle_store_ref};
use rustc_hash::FxHashMap;

use conv_legacy_model::formkey_mapper::ResolutionMode;
use conv_legacy_model::ids::{FormKey, SigCode};
use crate::run::{ConversionRun, RunError};
use conv_legacy_model::sym::StringInterner;

fn err(e: impl std::fmt::Display) -> RunError {
    RunError::InvalidConfig(format!("subset_translate:{e}"))
}

fn with_slot<T>(handle: u64, f: impl FnOnce(&mut NativePluginSlot) -> T) -> Result<T, RunError> {
    let mut store = plugin_handle_store_ref().lock().map_err(err)?;
    Ok(f(store.get_mut(&handle).ok_or_else(|| err(format!("unknown plugin handle {handle}")))?))
}

/// A read-only plugin from its file, or encoded from the handle when it was built in memory.
pub(crate) fn open_plugin(handle: u64) -> Result<Arc<Plugin>, RunError> {
    match regen_taps::write::handle_file_path(handle).map(PathBuf::from).filter(|p| source_vfs::is_file(&p)) {
        Some(path) => {
            let plugin = Plugin::open(&path).map_err(|e| err(format!("{}: {e}", path.display())))?;
            release_mapped_pages(plugin.bytes());
            Ok(Arc::new(plugin))
        }
        None => {
            let (name, bytes) = regen_taps::write::encode_handle(handle).map_err(err)?;
            Plugin::from_bytes(name, bytes).map(Arc::new).map_err(err)
        }
    }
}

/// Indexing touches every page of the mapped file. VirtualUnlock on an unlocked range drops them from the
/// working set, so only the records the writer reads come back, from the file cache.
#[cfg(windows)]
fn release_mapped_pages(bytes: &[u8]) {
    // SAFETY: `bytes` is a live read-only file mapping; unlocking only trims residency.
    unsafe { windows_sys::Win32::System::Memory::VirtualUnlock(bytes.as_ptr().cast(), bytes.len()) };
}

#[cfg(not(windows))]
fn release_mapped_pages(_: &[u8]) {}

/// Source lstring id to text: the default language first, then `en`, then any.
fn source_strings(handle: u64) -> Result<FxHashMap<u32, String>, RunError> {
    with_slot(handle, |slot| {
        let state = slot.strings_mut();
        state.materialize_all();
        let mut order: Vec<&String> = state.by_language.keys().collect();
        order.sort_by_key(|lang| (**lang != state.default_language, lang.as_str() != "en", lang.to_string()));
        let mut out = FxHashMap::default();
        for lang in order {
            for (id, text) in &state.by_language[lang] {
                out.entry(*id).or_insert_with(|| text.clone());
            }
        }
        out
    })
}

/// The target handle's string tables, every language, moved out of the handle until the bridge drops.
fn take_target_strings(handle: u64) -> Result<Option<StringTables>, RunError> {
    with_slot(handle, |slot| {
        let state = slot.strings_mut();
        state.materialize_all();
        let languages = std::mem::take(&mut state.by_language).into_iter().map(|(lang, table)| (lang, table.into_iter().collect()));
        let kinds = state.table_types.iter().filter_map(|(id, t)| Some((*id, Kind::from_ext(t)?)));
        Some(StringTables::new(&state.default_language, languages, kinds))
    })
}

pub(crate) struct Bridge {
    pub world: World,
    pub persisted: Persisted,
    pub emitter: Emitter,
    target_handle: u64,
}

/// The emitter's string tables are moved out of the target handle until [`restore_strings`].
pub(crate) struct StageInputs {
    pub world: World,
    pub target_masters: Vec<String>,
    pub emitter: Emitter,
}

/// The raw world over the run's source and master plugins (no target strings taken).
pub(crate) fn source_world(run: &ConversionRun, target_localized: bool) -> Result<World, RunError> {
    let indexes = run.world_plugin_indexes.upgrade();
    let open = |id| crate::run::WorldPluginIndexes::open(indexes.as_deref(), id, open_plugin);
    let source = open(run.source_handle_id)?;
    let masters = run.master_handle_ids.iter().copied().map(open).collect::<Result<Vec<_>, _>>()?;
    let source_localized = source.is_localized();
    let strings = if source_localized { source_strings(run.source_handle_id)? } else { FxHashMap::default() };
    let config = RunConfig {
        source_game: run.source.as_str().to_string(),
        target_game: run.target.as_str().to_string(),
        output_plugin: run.config.output_plugin_name.clone(),
        target_localized,
    };
    World::new(config, source, source_localized, strings, Vec::new(), masters).map_err(err)
}

fn open_world(run: &ConversionRun) -> Result<StageInputs, RunError> {
    let (target_masters, target_flags) = with_slot(run.target_handle_id, |slot| (slot.parsed.header.masters.clone(), slot.parsed.header.flags))?;
    let localized = |flags: u32| flags & 0x0000_0080 != 0;
    let world = source_world(run, localized(target_flags))?;
    let tables = if localized(target_flags) { take_target_strings(run.target_handle_id)? } else { None };
    let emitter = Emitter::new(run.target.as_str(), &target_masters, tables);
    Ok(StageInputs { world, target_masters, emitter })
}

/// [`open_world`] for the main translate stage: `World::masters` must be the target header's masters, in
/// order (raw site lookups index it by master index).
pub(crate) fn open_stage(run: &ConversionRun) -> Result<StageInputs, RunError> {
    let inputs = open_world(run)?;
    let same = inputs.world.masters.len() == inputs.target_masters.len()
        && inputs.world.masters.iter().zip(&inputs.target_masters).all(|(plugin, name)| plugin.name.eq_ignore_ascii_case(name));
    if !same {
        let handles: Vec<&str> = inputs.world.masters.iter().map(|p| p.name.as_str()).collect();
        return Err(err(format!("target masters {:?} are not the master handles {handles:?}", inputs.target_masters)));
    }
    Ok(inputs)
}

impl Bridge {
    pub(crate) fn open(run: &ConversionRun) -> Result<Self, RunError> {
        let StageInputs { mut world, emitter, .. } = open_world(run)?;
        let old = run.mapper_state.as_ref().ok_or_else(|| err("mapper state not initialized"))?;
        let persisted = persisted_from_old(&mut world, old, run)?;
        Ok(Bridge { world, persisted, emitter, target_handle: run.target_handle_id })
    }

    pub(crate) fn sync_mapper(&self, run: &mut ConversionRun) -> Result<(), RunError> {
        let interner = &run.interner;
        let names = &self.persisted.names;
        let key = |k: &RawKey| FormKey { local: k.local, plugin: interner.intern(names.name(k.plugin)) };
        let old = run.mapper_state.as_mut().ok_or_else(|| err("mapper state not initialized"))?;
        for (s, t) in &self.persisted.map {
            old.source_to_target.insert(key(s), key(t));
        }
        let st = &self.persisted.state;
        old.next_object_id = st.next_object_id;
        old.used_object_ids = st.used.clone();
        old.reserved_generated_object_ids = st.reserved.clone();
        old.leased_object_ids = st.leased.clone();
        old.ess_clone_registry = st.ess_clone_registry.iter().map(|(k, v)| (*k, key(v))).collect();
        old.ess_clone_next_local = st.ess_clone_next_local;
        old.converter_ids.absorb(st.converter_ids.resolved().iter().cloned()).map_err(err)?;
        Ok(())
    }

/// Syncs the mapper. Dropping the bridge hands the string tables back.
    pub(crate) fn close(self, run: &mut ConversionRun) -> Result<(), RunError> {
        self.sync_mapper(run)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        restore_strings(self.target_handle, &mut self.emitter);
    }
}

/// The emitter's string tables back into the target handle (no-op when the target is not localized).
pub(crate) fn restore_strings(target_handle: u64, emitter: &mut Emitter) {
    let Some(strings) = emitter.strings.take() else { return };
    let kinds: Vec<(u32, Kind)> = strings.touched_state().into_iter().filter_map(|(id, _, kind)| Some((id, kind?))).collect();
    let languages = strings.into_languages();
    let restored = with_slot(target_handle, |slot| {
        let state = slot.strings_mut();
        state.by_language = languages.into_iter().map(|(lang, table)| (lang, table.into_iter().collect())).collect();
        for (id, kind) in kinds {
            state.table_types.insert(id, kind.ext().to_ascii_lowercase());
        }
    });
    if let Err(e) = restored {
        eprintln!("subset_translate: string tables not handed back to the target: {e:?}");
    }
}

fn persisted_from_old(world: &mut World, old: &conv_legacy_model::formkey_mapper::MapperState, run: &ConversionRun) -> Result<Persisted, RunError> {
    let interner: &StringInterner = &run.interner;
    let o = &old.options;
    let names = &mut world.names;
    let output = names.intern(&o.output_plugin_name);
    let source = names.intern(&o.source_plugin_name);
    let source_masters = o.source_master_names.iter().map(|n| names.intern(n)).collect();
    let target_masters = o.target_master_names.iter().map(|n| names.intern(n)).collect();
    let plugin_names = names.names().into();
    // Synthetic source keys (`__synth_*` and similar) name no plugin a raw site can point at, so they stay in the old mapper.
    let rows: Vec<_> =
        old.source_to_target.iter().filter(|(s, _)| interner.resolve(s.plugin).is_some_and(|n| names.get(&n).is_some())).collect();
    let mut key = |k: &FormKey| RawKey { plugin: names.intern(&interner.resolve(k.plugin).unwrap_or_default()), local: k.local };
    let map: FxHashMap<RawKey, RawKey> = rows.into_iter().map(|(s, t)| (key(s), key(t))).collect();
    let sig = |s: &String| -> Result<[u8; 4], RunError> { s.as_bytes().try_into().map_err(|_| err(format!("signature {s:?}"))) };
    let options = MapperOptions {
        output,
        source,
        source_masters,
        target_masters,
        use_base_game_assets: o.use_base_game_assets,
        blocked_sigs: o.vanilla_remap_blocked_signatures.iter().map(sig).collect::<Result<_, _>>()?,
        blocked_sources: o.vanilla_remap_blocked_source_form_keys.iter().map(&mut key).collect(),
        shared_dna_sigs: o.shared_dna_remap_signatures.iter().map(sig).collect::<Result<_, _>>()?,
        preserve_source_ids: o.preserve_source_ids,
        generated_floor: o.generated_object_id_floor,
        resolution: match o.resolution_mode {
            ResolutionMode::DeferAndFixup => Resolution::DeferAndFixup,
            ResolutionMode::Strict => Resolution::Strict,
            mode => return Err(err(format!("mapper resolution {mode:?} has no subset form"))),
        },
        plugin_names,
    };
    let mut eids = EidIndex::default();
    for (eid, rows) in &old.target_eid_index {
        let text = interner.resolve(*eid).unwrap_or_default().to_ascii_lowercase();
        let rows: Vec<(RawKey, [u8; 4])> = rows.iter().map(|(k, s): &(FormKey, SigCode)| (key(k), s.0)).collect();
        if eids.by_eid.insert(text.clone(), rows).is_some() {
            return Err(err(format!("EditorID index holds {text:?} under two spellings")));
        }
    }
    let ess_clone_registry = old.ess_clone_registry.iter().map(|(k, v)| (*k, key(v))).collect();
    let state = MapperState {
        options,
        eids: Arc::new(eids),
        next_object_id: old.next_object_id,
        used: old.used_object_ids.clone(),
        reserved: old.reserved_generated_object_ids.clone(),
        leased: old.leased_object_ids.clone(),
        ess_clone_registry,
        ess_clone_next_local: old.ess_clone_next_local,
        journal: None,
        converter_ids: old.converter_ids.clone(),
    };
    let exclude: Vec<[u8; 4]> = run.config.skip_record_signatures.iter().filter_map(|s| s.trim().to_ascii_uppercase().as_bytes().try_into().ok()).collect();
    let opts = conv_translate_stage::Options { exclude, whole_plugin: run.config.is_whole_plugin, ..Default::default() };
    let skip = conv_translate_stage::skip_signatures(world, &opts).map_err(err)?;
    Ok(Persisted { state, map, names: world.names.clone(), skip, relocation: DriverConfig::for_pair(world).relocation, whole_plugin: run.config.is_whole_plugin })
}

pub(crate) fn run_key(interner: &StringInterner, names: &conv_translate::site::PluginNames, key: RawKey) -> FormKey {
    FormKey { local: key.local, plugin: interner.intern(names.name(key.plugin)) }
}

/// A translated record's warnings, decisions and deferrals into the run's lists, in order.
pub(crate) fn absorb(run: &mut ConversionRun, names: &conv_translate::site::PluginNames, c: &conv_translate::driver::Cand) {
    use conv_translate::world::Deferred;
    use crate::game::{Decision, DeferredKind};
    for warning in &c.warnings {
        let sym = run.interner.intern(warning);
        run.warnings.push(sym);
    }
    for d in &c.decisions {
        let kind = run.interner.intern(d.kind);
        run.decisions.push(Decision { kind, message: d.message.clone() });
    }
    for (key, kind) in &c.deferred {
        let kind = match kind {
            Deferred::FnvLegacyScripting => DeferredKind::FnvLegacyScripting,
            Deferred::V2Pipeline => DeferredKind::V2Pipeline,
        };
        let key = run_key(&run.interner, names, *key);
        run.deferred.push((key, kind));
    }
}
