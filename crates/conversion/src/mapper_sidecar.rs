//! The mapper state a stage tap's `mapper.tsv` (`conv_core::mapper::MapperTable`) cannot carry: the run's mapper options and
//! the target-master EditorID index. Neither changes during the fixups, so they are written once per tap directory to
//! `<tap dir>/mapper/run.json`; a replay restores the run from it, then loads `mapper.tsv`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState, ResolutionMode};
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::sym::StringInterner;

type Key = (u32, String);

#[derive(Serialize, Deserialize)]
pub struct RunSidecar {
    pub output_plugin_name: String,
    pub source_plugin_name: String,
    pub source_master_names: Vec<String>,
    pub target_master_names: Vec<String>,
    pub use_base_game_assets: bool,
    pub vanilla_remap_blocked_signatures: Vec<String>,
    pub vanilla_remap_blocked_source_form_keys: Vec<Key>,
    pub shared_dna_remap_signatures: Vec<String>,
    pub preserve_source_ids: bool,
    pub generated_object_id_floor: u32,
    pub resolution_mode: u8,
    /// `eid → [(target, sig)]` in the index's own per-EditorID order.
    pub eid_index: Vec<(String, Vec<(Key, String)>)>,
}

fn key(fk: &FormKey, interner: &StringInterner) -> Key {
    (fk.local, interner.resolve(fk.plugin).unwrap_or_default().to_string())
}

fn fk(key: &Key, interner: &StringInterner) -> FormKey {
    FormKey { local: key.0, plugin: interner.intern(&key.1) }
}

fn sorted<T: Ord>(mut items: Vec<T>) -> Vec<T> {
    items.sort();
    items
}

impl RunSidecar {
    pub fn capture(state: &MapperState, interner: &StringInterner) -> Self {
        let o = &state.options;
        Self {
            output_plugin_name: o.output_plugin_name.clone(),
            source_plugin_name: o.source_plugin_name.clone(),
            source_master_names: o.source_master_names.clone(),
            target_master_names: o.target_master_names.clone(),
            use_base_game_assets: o.use_base_game_assets,
            vanilla_remap_blocked_signatures: o.vanilla_remap_blocked_signatures.clone(),
            vanilla_remap_blocked_source_form_keys: sorted(
                o.vanilla_remap_blocked_source_form_keys.iter().map(|f| key(f, interner)).collect(),
            ),
            shared_dna_remap_signatures: o.shared_dna_remap_signatures.clone(),
            preserve_source_ids: o.preserve_source_ids,
            generated_object_id_floor: o.generated_object_id_floor,
            resolution_mode: match o.resolution_mode {
                ResolutionMode::DeferAndFixup => 0,
                ResolutionMode::Strict => 1,
                ResolutionMode::NullAndWarn => 2,
            },
            eid_index: sorted(
                state
                    .target_eid_index
                    .iter()
                    .map(|(eid, rows)| {
                        let rows = rows.iter().map(|(f, sig)| (key(f, interner), sig.as_str().to_string())).collect();
                        (interner.resolve(*eid).unwrap_or_default().to_string(), rows)
                    })
                    .collect(),
            ),
        }
    }

    pub fn restore(&self, interner: &StringInterner) -> MapperState {
        let options = MapperOptions {
            output_plugin_name: self.output_plugin_name.clone(),
            source_plugin_name: self.source_plugin_name.clone(),
            source_master_names: self.source_master_names.clone(),
            target_master_names: self.target_master_names.clone(),
            use_base_game_assets: self.use_base_game_assets,
            vanilla_remap_blocked_signatures: self.vanilla_remap_blocked_signatures.clone(),
            vanilla_remap_blocked_source_form_keys: self
                .vanilla_remap_blocked_source_form_keys
                .iter()
                .map(|k| fk(k, interner))
                .collect(),
            shared_dna_remap_signatures: self.shared_dna_remap_signatures.clone(),
            preserve_source_ids: self.preserve_source_ids,
            generated_object_id_floor: self.generated_object_id_floor,
            resolution_mode: match self.resolution_mode {
                1 => ResolutionMode::Strict,
                2 => ResolutionMode::NullAndWarn,
                _ => ResolutionMode::DeferAndFixup,
            },
        };
        let mut state = MapperState::new([], options);
        for (eid, rows) in &self.eid_index {
            let rows = rows
                .iter()
                .filter_map(|(k, sig)| Some((fk(k, interner), SigCode::from_str(sig).ok()?)))
                .collect();
            state.target_eid_index.insert(interner.intern(eid), rows);
        }
        state
    }
}

pub fn run_sidecar_path(tap_root: &Path) -> PathBuf {
    tap_root.join("mapper").join("run.json")
}

/// Writes the run sidecar when taps are on and it is not there yet. Never fails the run.
pub fn tap_run_sidecar(state: &MapperState, interner: &StringInterner) {
    let Some(taps) = regen_taps::active() else { return };
    let path = run_sidecar_path(&taps.config().dir);
    if source_vfs::exists(&path) {
        return;
    }
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().expect("sidecar dir"))?;
        std::fs::write(&path, serde_json::to_vec(&RunSidecar::capture(state, interner))?)
    };
    if let Err(error) = write() {
        eprintln!("[regen_taps] mapper run sidecar: {error}");
    }
}

pub fn load_run(tap_root: &Path, interner: &StringInterner) -> std::io::Result<MapperState> {
    let sidecar: RunSidecar = serde_json::from_slice(&source_vfs::read(run_sidecar_path(tap_root))?)?;
    Ok(sidecar.restore(interner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_round_trips_options_and_eid_index() {
        let interner = StringInterner::default();
        let options = MapperOptions { output_plugin_name: "Out.esm".into(), preserve_source_ids: true, ..Default::default() };
        let eids = [(interner.intern("foo"), FormKey { local: 0x10, plugin: interner.intern("Fallout4.esm") }, SigCode(*b"KYWD"))];
        let state = MapperState::new(eids, options);
        let back = RunSidecar::capture(&state, &interner).restore(&interner);
        assert_eq!(back.target_eid_index, state.target_eid_index);
        assert_eq!(back.options.output_plugin_name, "Out.esm");
        assert!(back.options.preserve_source_ids);
    }
}
