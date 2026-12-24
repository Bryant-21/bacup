use std::sync::Arc;

use esp_authoring_core::catalog_source::PluginCatalog;

use crate::forms::{FormSource, PluginRecords};
use crate::tool::{FormsLoader, FormsRequest, LoadedForms};

/// `PluginCatalog` keeps a `RefCell` cache, so this stays on the thread that uses it.
pub struct EspForms {
    catalog: PluginCatalog,
}

impl EspForms {
    pub fn open(request: &FormsRequest) -> Result<Self, String> {
        let catalog = PluginCatalog::open(&request.plugin, request.data_dir.as_deref(), &request.master_dirs)
            .map_err(|error| error.to_string())?;
        Ok(Self { catalog })
    }

    pub fn missing_masters(&self) -> Vec<String> {
        self.catalog.missing_masters()
    }
}

impl FormSource for EspForms {
    fn search(&self, text: &str, signatures: &[&str], limit: usize) -> Vec<(String, String)> {
        self.catalog.search(text, signatures, limit)
    }

    fn describe(&self, key: &str) -> Option<String> {
        self.catalog.describe(key)
    }

    fn resolves(&self, key: &str) -> bool {
        self.catalog.resolves(key)
    }

    fn load_more(&mut self, path: &std::path::Path) -> Option<String> {
        self.catalog.load_more(path).ok()
    }

    fn global_value(&self, key: &str) -> Option<f64> {
        self.catalog.global_value(key)
    }

    fn plugin_records(&self) -> Option<&dyn PluginRecords> {
        Some(self)
    }
}

impl PluginRecords for EspForms {
    fn plugin_name(&self) -> String {
        self.catalog.plugin_name()
    }

    fn key(&self, form_id: u32) -> String {
        self.catalog.key(form_id)
    }

    fn signature_of(&self, key: &str) -> Option<String> {
        self.catalog.signature_of(key)
    }

    fn records(&self, signature: &str) -> Vec<(u32, String)> {
        self.catalog.records(signature)
    }

    fn subrecords(&self, form_id: u32) -> Vec<(String, Vec<u8>)> {
        self.catalog.subrecords(form_id)
    }
}

pub fn esp_forms_loader() -> FormsLoader {
    Arc::new(|request| Ok(LoadedForms { forms: Box::new(EspForms::open(request)?), weapon_world: None }))
}
