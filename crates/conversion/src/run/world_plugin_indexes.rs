use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use conv_core::plugin::Plugin;
use rustc_hash::FxHashMap;

use crate::rules_bridge::file_of;

/// Read-only plugin files shared by the projected-world stages of one record run.
pub struct WorldPluginIndexes {
    files: FxHashMap<u64, (PathBuf, OnceLock<Arc<Plugin>>)>,
}

impl WorldPluginIndexes {
    pub(super) fn new(source: u64, masters: &[u64]) -> Self {
        let files = std::iter::once(source).chain(masters.iter().copied())
            .filter_map(|id| Some((id, (file_of(id)?, OnceLock::new()))))
            .collect();
        Self { files }
    }

    pub(crate) fn open<E>(
        indexes: Option<&Self>,
        id: u64,
        open: impl FnOnce(u64) -> Result<Arc<Plugin>, E>,
    ) -> Result<Arc<Plugin>, E> {
        let Some((path, entry)) = indexes.and_then(|indexes| indexes.files.get(&id)) else {
            return open(id);
        };
        if file_of(id).as_ref() != Some(path) {
            return open(id);
        }
        if let Some(plugin) = entry.get() {
            return Ok(Arc::clone(plugin));
        }
        let plugin = open(id)?;
        Ok(Arc::clone(entry.get_or_init(|| plugin)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules_bridge::open_handle_file;
    use crate::run::{Game, OwnedPluginHandle, RunConfig, RunParams, create_run};
    use conv_core::plugin::{Rec, Sub};
    use std::path::Path;

    fn record(sig: &[u8; 4], id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn fixture(dir: &Path, name: &str, game: &str, records: &[Rec]) -> OwnedPluginHandle {
        let path = dir.join(name);
        let plugin = Plugin::from_records(name, &[], records).unwrap();
        std::fs::write(&path, plugin.bytes()).unwrap();
        drop(plugin);
        OwnedPluginHandle::load(&path, game, None).unwrap()
    }

    #[test]
    fn world_plugin_indexes_only_reuse_the_same_backed_handle_and_retry_open_errors() {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(dir.path(), "Source.esm", "fo76", &[]);
        let other = OwnedPluginHandle::load(&dir.path().join("Source.esm"), "fo76", None).unwrap();
        let in_memory = OwnedPluginHandle::new("Master.esm", "fo4");
        let indexes = WorldPluginIndexes::new(source.id(), &[in_memory.id()]);
        let failed = WorldPluginIndexes::open(Some(&indexes), source.id(), |_| Err("read failed"));
        assert_eq!(failed.err(), Some("read failed"));
        let open = |id| WorldPluginIndexes::open(Some(&indexes), id, open_handle_file).unwrap();
        let cached = open(source.id());
        assert!(Arc::ptr_eq(&cached, &open(source.id())));
        assert!(!Arc::ptr_eq(&cached, &open(other.id())));
        assert!(!Arc::ptr_eq(&open(in_memory.id()), &open(in_memory.id())));
        let closed = source.id();
        drop(source);
        assert!(WorldPluginIndexes::open(Some(&indexes), closed, open_handle_file).is_err());
    }

    #[test]
    fn world_plugin_indexes_match_fresh_sky_region_output_and_end_before_repair() {
        let dir = tempfile::tempdir().unwrap();
        let sub = |sig, data| Sub { sig, data };
        let source = fixture(dir.path(), "Source.esm", "fo76", &[
            record(b"CELL", 0x800, vec![sub(*b"XISR", 0xa00u32.to_le_bytes().to_vec())])
        ]);
        let master = fixture(dir.path(), "Master.esm", "fo4", &[]);
        let mut weather = 0xa00u32.to_le_bytes().to_vec();
        weather.resize(12, 0);
        let records = [
            record(b"CELL", 0x800, vec![sub(*b"DATA", vec![0x81, 0])]),
            record(b"REGN", 0x900, vec![sub(*b"RDWT", weather)]),
        ];
        let run = |shared: bool| {
            let target = fixture(dir.path(), "Output.esp", "fo4", &records);
            let owned = create_run(RunParams {
                source: Game::Fo76, target: Game::Fo4, source_handle_id: source.id(),
                target_handle_id: target.id(), master_handle_ids: vec![master.id()],
                config: RunConfig { output_plugin_name: "Output.esp".into(), is_whole_plugin: true, ..Default::default() },
            }).unwrap();
            let mut run = owned.run.lock().unwrap();
            let owner = shared.then(|| run.share_world_plugin_indexes());
            run.sync_cell_locations_from_lctn().unwrap();
            let rule_files = owner.as_ref().map(|indexes| (
                indexes.files[&source.id()].1.get().unwrap(), indexes.files[&master.id()].1.get().unwrap(),
            ));
            let world = crate::subset_bridge::source_world(&run, false).unwrap();
            if let Some((source, master)) = rule_files {
                assert!(Arc::ptr_eq(source, &world.source));
                assert!(Arc::ptr_eq(master, &world.masters[0]));
            }
            let weak_source = Arc::downgrade(&world.source);
            let weak_master = Arc::downgrade(&world.masters[0]);
            drop(world);
            assert_eq!(weak_source.upgrade().is_some(), shared);
            assert_eq!(weak_master.upgrade().is_some(), shared);
            assert_eq!(run.synthesize_sky_regions().unwrap().records_changed, 1);
            drop(owner);
            assert!(weak_source.upgrade().is_none());
            assert!(weak_master.upgrade().is_none());
            regen_taps::write::encode_handle(target.id()).unwrap().1
        };
        assert_eq!(run(false), run(true));
    }
}
