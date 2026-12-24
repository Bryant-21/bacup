//! Registries: per-FormID/EditorID tables moved out of Rust consts into
//! `registries/<pair>/<family>.yaml`. A rule lane embeds its YAML
//! (`include_str!`), parses it into its own row type once at startup and checks every FormKey against
//! the world (unknown FormID → startup error). The world holds the parsed tables by name for `fn` rules.

use conv_core::error::ConversionError;
use std::any::Any;

use rustc_hash::FxHashMap;
use serde::de::DeserializeOwned;

use crate::world::World;

/// A registry row names the FormKeys (`XXXXXX@Plugin` or `XXXXXX:Plugin`) it depends on.
pub trait RegistryRow {
    fn form_keys(&self) -> Vec<&str> {
        Vec::new()
    }
}

#[derive(Default)]
pub struct Registries {
    tables: FxHashMap<&'static str, Box<dyn Any + Send + Sync>>,
}

impl Registries {
    /// Parses `yaml` (a list of rows) and checks each row's FormKeys exist in `world`.
    pub fn load<T>(world: &mut World, name: &'static str, yaml: &str) -> Result<(), ConversionError>
    where
        T: DeserializeOwned + RegistryRow + Send + Sync + 'static,
    {
        let rows: Vec<T> = serde_saphyr::from_str(yaml).map_err(|e| ConversionError::context(format!("registry {name}: {e}"), e))?;
        for row in &rows {
            for text in row.form_keys() {
                let key = world.names.parse(text).ok_or_else(|| ConversionError::InvalidData(format!("registry {name}: bad FormKey {text:?}")))?;
                if !world.exists(key) {
                    return Err(ConversionError::InvalidData(format!("registry {name}: unknown FormKey {text}")));
                }
            }
        }
        world.registries.tables.insert(name, Box::new(rows));
        Ok(())
    }

    /// Installs rows a startup step built in code (run state a pair's hooks read: admissions, policy).
    pub fn insert<T: Send + Sync + 'static>(&mut self, name: &'static str, rows: Vec<T>) {
        self.tables.insert(name, Box::new(rows));
    }

    /// A registry's rows, if `name` was loaded or inserted as `T`.
    pub fn try_get<T: 'static>(&self, name: &str) -> Option<&[T]> {
        self.tables.get(name).and_then(|t| t.downcast_ref::<Vec<T>>()).map(Vec::as_slice)
    }

    /// A loaded registry's rows. Panics if `name` was not loaded as `T` (a startup wiring bug).
    pub fn get<T: 'static>(&self, name: &str) -> &[T] {
        self.tables
            .get(name)
            .and_then(|t| t.downcast_ref::<Vec<T>>())
            .unwrap_or_else(|| panic!("registry {name} not loaded as {}", std::any::type_name::<T>()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec};
    use serde::Deserialize;

    use super::*;
    use crate::world::RunConfig;

    #[derive(Deserialize)]
    struct MarkerRow {
        source: String,
        fo4_type: u32,
    }

    impl RegistryRow for MarkerRow {
        fn form_keys(&self) -> Vec<&str> {
            vec![&self.source]
        }
    }

    fn world() -> World {
        let rec = Rec { sig: *b"STAT", form_id: 0x0000_0800, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![] };
        let source = Plugin::from_records("Src.esm", &[], &[rec]).unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        World::new(config, Arc::new(source), false, Default::default(), vec![], vec![]).unwrap()
    }

    #[test]
    fn loads_checks_and_serves_rows() {
        let mut w = world();
        Registries::load::<MarkerRow>(&mut w, "fo76/markers", "- source: 000800@Src.esm\n  fo4_type: 7\n").unwrap();
        let rows = w.registries.get::<MarkerRow>("fo76/markers");
        assert_eq!((rows[0].source.as_str(), rows[0].fo4_type), ("000800@Src.esm", 7));
        let err = Registries::load::<MarkerRow>(&mut w, "fo76/bad", "- source: 000801:Src.esm\n  fo4_type: 1\n").unwrap_err();
        assert!(err.to_string().contains("unknown FormKey"), "{err}");
    }
}
