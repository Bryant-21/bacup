//! Fresh object ids for steps that add records to a plugin handle outside the run's mapper (relattice cells, pack-ins,
//! previs roots, post-write records). They come from the same converter id window as mapper allocations
//! ([`conv_core::converter_ids`]): top-down, past the target's own records. A step run while the mapper exists claims what it took.

use std::path::Path;

use conv_core::converter_ids::{ConverterIds, ConverterKey, Cursor, Registry, check_source_growth};
use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperState};
use conv_legacy_model::sym::StringInterner;
use rustc_hash::FxHashSet;

/// The run's keyed converter ids in registry form (`object_id<TAB>plugin<TAB>key`): what `bacup-regen
/// check-converter-ids` compares with the shipped registry.
pub const RUN_IDS_FILE: &str = "debug/converter_ids.tsv";
/// The shipped registry plus this run's new keys: copied over `crates/conv_core/src/converter_ids/<plugin>.tsv` on release.
pub const NEXT_REGISTRY_FILE: &str = "debug/converter_ids.next.tsv";

/// Writes [`RUN_IDS_FILE`] and [`NEXT_REGISTRY_FILE`] under `mod_path`, once per regen, after the last step that can take a keyed id.
pub fn write_run_ids(mod_path: &Path, ids: &ConverterIds) -> std::io::Result<()> {
    std::fs::create_dir_all(mod_path.join("debug"))?;
    std::fs::write(mod_path.join(RUN_IDS_FILE), ids.run_text())?;
    std::fs::write(mod_path.join(NEXT_REGISTRY_FILE), ids.next_registry_text())
}

/// The window warning when the mapper's fresh ids came within `SOURCE_GROWTH_WARNING` of the source's highest id.
pub fn window_warning(state: &MapperState) -> Option<String> {
    check_source_growth(state.floor().saturating_sub(1), state.next_object_id.saturating_add(1)).unwrap_or_else(Some)
}

pub struct WindowIds {
    cursor: Cursor,
    /// The target's own object ids, sorted.
    target: Vec<u32>,
    /// Ids the mapper holds that the target does not have yet (graft reservations and leases).
    held: FxHashSet<u32>,
    claimed: Vec<u32>,
    plugin: String,
}

impl WindowIds {
    /// Over the run's mapper when there is one (its cursor and floor), else the output plugin's shipped registry
    /// (a step outside a regen run). Every id the mapper allocated sits above its cursor.
    pub fn new(target_handle: u64, mapper: Option<&MapperState>, output_plugin: &str) -> Result<Self, String> {
        let (cursor, held) = match mapper {
            Some(state) => (
                Cursor::new(state.next_object_id, state.floor()),
                state.reserved_generated_object_ids.iter().chain(&state.leased_object_ids).copied().collect(),
            ),
            None => (Cursor::new(Registry::shipped(output_plugin).cursor_start(output_plugin), 0), FxHashSet::default()),
        };
        Self::with_cursor(target_handle, cursor, held, output_plugin)
    }

    /// After the run's mapper is gone (post-write steps): below the run's keyed ids (`ids`, the record run's) and
    /// its plugin's registry, so a fresh id never takes one a key holds.
    pub fn after_run(target_handle: u64, ids: &ConverterIds, output_plugin: &str) -> Result<Self, String> {
        Self::with_cursor(target_handle, Cursor::new(ids.cursor_start(output_plugin), 0), FxHashSet::default(), output_plugin)
    }

    fn with_cursor(target_handle: u64, cursor: Cursor, held: FxHashSet<u32>, output_plugin: &str) -> Result<Self, String> {
        let target = esp_authoring_core::plugin_runtime::plugin_handle_used_object_ids_no_py(target_handle)?;
        Ok(WindowIds { cursor, target, held, claimed: Vec::new(), plugin: output_plugin.to_owned() })
    }

    /// The next free id, top-down; `None` once the window is full.
    pub fn take(&mut self) -> Option<u32> {
        let (target, held) = (&self.target, &self.held);
        let id = self.cursor.take(|id| target.binary_search(&id).is_ok() || held.contains(&id))?;
        self.claimed.push(id);
        Some(id)
    }

    /// [`Self::take`], or an error naming `what`.
    pub fn take_for(&mut self, what: &str) -> Result<u32, String> {
        self.take().ok_or_else(|| format!("{what}: the converter id window is full"))
    }

    /// The id `key` holds ([`ConverterIds::resolve`]): the one it took earlier in the run, else its registry id, else the next
    /// free id. `ids` is the run's (the mapper's `converter_ids` while it exists, then the ones the record run handed on).
    pub fn take_keyed(&mut self, ids: &mut ConverterIds, key: &ConverterKey) -> Result<u32, String> {
        let (target, held, cursor) = (&self.target, &self.held, &mut self.cursor);
        let taken = |id: u32| target.binary_search(&id).is_ok() || held.contains(&id);
        let id = ids.resolve(key, &self.plugin, taken, || cursor.take(taken))?;
        self.claimed.push(id);
        Ok(id)
    }

    pub fn claimed(&self) -> &[u32] {
        &self.claimed
    }

    /// Marks what this handed out as used in the run's mapper and moves its cursor below them.
    pub fn claim_in(self, mapper: Option<&mut MapperState>, interner: &StringInterner) {
        if let Some(state) = mapper {
            state.next_object_id = state.next_object_id.min(self.cursor.next);
            FormKeyMapper::from_state(state, interner).reserve_object_ids(self.claimed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::MapperOptions;
    use esp_authoring_core::plugin_runtime::{
        ParsedRecord, insert_parsed_record_in_slot, plugin_handle_close_native, plugin_handle_new_no_py, plugin_handle_store_ref,
    };

    fn add(handle: u64, form_id: u32) {
        let mut store = plugin_handle_store_ref().lock().unwrap();
        let record = ParsedRecord {
            signature: "STAT".into(),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: None,
            version2: None,
            subrecords: Vec::new(),
            raw_payload: None,
            parse_error: None,
        };
        insert_parsed_record_in_slot(store.get_mut(&handle).unwrap(), record);
    }

    #[test]
    fn ids_go_top_down_past_the_target_and_the_mapper_and_are_claimed_there() {
        let target = plugin_handle_new_no_py("WindowIds.esm", Some("fo4"));
        add(target, 0x00FF_FFFE);
        let mut state = MapperState::new([], MapperOptions { output_plugin_name: "WindowIds.esm".into(), ..Default::default() });
        state.leased_object_ids.insert(0x00FF_FFFC);
        let mut ids = WindowIds::new(target, Some(&state), "WindowIds.esm").unwrap();
        assert_eq!([ids.take(), ids.take(), ids.take()], [Some(0xFF_FFFF), Some(0xFF_FFFD), Some(0xFF_FFFB)]);
        let interner = StringInterner::new();
        ids.claim_in(Some(&mut state), &interner);
        assert!(state.used_object_ids.contains(&0xFF_FFFD));
        assert_eq!(FormKeyMapper::from_state(&mut state, &interner).allocate_generated().local, 0xFF_FFFA);
        assert!(plugin_handle_close_native(target));
    }

    #[test]
    fn the_run_writes_its_keyed_ids_and_the_next_registry_and_warns_near_the_source() {
        use conv_core::converter_ids::form;
        let interner = StringInterner::new();
        let options = MapperOptions { output_plugin_name: "SeventySix.esm".into(), generated_object_id_floor: 0x97_6162, ..Default::default() };
        let mut state = MapperState::new([], options);
        let fresh = Registry::shipped("SeventySix.esm").cursor_start("SeventySix.esm");
        let source = conv_legacy_model::ids::FormKey { plugin: interner.intern("__synth_eczn__"), local: 0x0F_FFF0 };
        let key = ConverterKey::new("ECZN", form("SeventySix.esm", 0x0F_FFF0));
        FormKeyMapper::from_state(&mut state, &interner).allocate_keyed(source, &key).unwrap();
        assert_eq!(window_warning(&state), None);
        let dir = tempfile::tempdir().unwrap();
        write_run_ids(dir.path(), &state.converter_ids).unwrap();
        let run = Registry::parse(&std::fs::read_to_string(dir.path().join(RUN_IDS_FILE)).unwrap()).unwrap();
        assert_eq!(run.get(&key).map(|e| e.object_id), Some(fresh));
        let next = std::fs::read_to_string(dir.path().join(NEXT_REGISTRY_FILE)).unwrap();
        assert!(next.ends_with(&format!("{fresh:06X}\tSeventySix.esm\t{key}\n")));
        state.next_object_id = 0xA0_0000;
        assert!(window_warning(&state).is_some_and(|w| w.contains("only")));
    }

    #[test]
    fn keyed_ids_after_the_run_keep_registry_ids_and_repeat_across_runs() {
        use conv_core::converter_ids::{RegistryEntry, form};
        let plugin = "WindowIdsKeyed.esm";
        let key = |n: u32| ConverterKey::new("OMOD.legacy_weapon", form("FalloutNV.esm", n));
        let registry = std::sync::Arc::new(Registry::from_entries(vec![RegistryEntry { key: key(1), plugin: plugin.into(), object_id: 0xFF_FFF0 }]).unwrap());
        let run = || {
            let target = plugin_handle_new_no_py(plugin, Some("fo4"));
            add(target, 0xFF_FFEC);
            let mut ids = ConverterIds::new(registry.clone());
            ids.resolve(&key(2), plugin, |_| false, || Some(0xFF_FFED)).unwrap();
            let mut window = WindowIds::after_run(target, &ids, plugin).unwrap();
            let taken = [key(1), key(3), key(2), key(4)].map(|k| window.take_keyed(&mut ids, &k).unwrap());
            assert!(plugin_handle_close_native(target));
            (taken, ids.next_registry_text())
        };
        let (taken, next) = run();
        assert_eq!(taken, [0xFF_FFF0, 0xFF_FFEB, 0xFF_FFED, 0xFF_FFEA]);
        assert_eq!(run(), (taken, next));
    }

    #[test]
    fn a_finalize_run_continues_the_regens_ids_and_hands_its_keys_back() {
        use crate::run::{RunConfig, RunParams, create_run};
        use conv_core::converter_ids::{RegistryEntry, form};
        let plugin = "WindowIdsFinalize.esm";
        let target = plugin_handle_new_no_py(plugin, Some("fo4"));
        let config = RunConfig { output_plugin_name: plugin.into(), ..Default::default() };
        let params = RunParams { source: crate::game::Game::Fo4, target: crate::game::Game::Fo4, source_handle_id: 9999, target_handle_id: target, master_handle_ids: vec![], config };
        let owned = create_run(params).unwrap();
        let earlier = ConverterKey::new("ECZN", form("SeventySix.esm", 1));
        let mut regen = ConverterIds::shipped(plugin);
        regen.absorb([RegistryEntry { key: earlier.clone(), plugin: plugin.into(), object_id: 0xFF_FFF0 }]).unwrap();
        crate::api::run::give_converter_ids(&owned, regen).unwrap();
        let water = ConverterKey::new("WATR.tilted", form("SeventySix.esm", 2));
        let back = owned
            .with(|run| {
                let mut window = run.window_ids().map_err(crate::run::RunError::InvalidConfig)?;
                let id = window.take_keyed(run.converter_ids_mut().expect("given"), &water).map_err(crate::run::RunError::InvalidConfig)?;
                assert_eq!(id, 0xFF_FFEF, "below the record run's keys, not the shipped registry's");
                Ok::<_, crate::run::RunError>(run.take_converter_ids())
            })
            .unwrap()
            .expect("the run hands the ids back");
        assert_eq!([&earlier, &water].map(|key| back.get(key).map(|e| e.object_id)), [Some(0xFF_FFF0), Some(0xFF_FFEF)]);
        assert!(plugin_handle_close_native(target));
    }
}
