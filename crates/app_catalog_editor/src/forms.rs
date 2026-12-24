use std::collections::BTreeSet;

pub const OFFICIAL_MASTERS: [&str; 8] = [
    "Fallout4.esm", "DLCRobot.esm", "DLCworkshop01.esm", "DLCCoast.esm", "DLCworkshop02.esm", "DLCworkshop03.esm",
    "DLCNukaWorld.esm", "DLCUltraHighResolution.esm",
];
/// Built by the engine at startup; no plugin carries the record.
pub const PLAYER_REF: &str = "Fallout4.esm:000014";

pub trait FormSource {
    /// `(FormKey, "EditorID [SIG] Plugin:ID")` for records whose EditorID or name contains `text`.
    fn search(&self, text: &str, signatures: &[&str], limit: usize) -> Vec<(String, String)>;
    fn describe(&self, key: &str) -> Option<String>;
    fn resolves(&self, key: &str) -> bool;
    /// Adds a plugin (and its masters) to the searched records; returns its name.
    fn load_more(&mut self, _path: &std::path::Path) -> Option<String> {
        None
    }
    fn global_value(&self, _key: &str) -> Option<f64> {
        None
    }
    /// Raw record access to the open plugin, for features that import its records (`None`: not a plugin load).
    fn plugin_records(&self) -> Option<&dyn PluginRecords> {
        None
    }
}

pub trait PluginRecords {
    fn plugin_name(&self) -> String;
    /// `Plugin.esp:HEX` for a load-order-resolved FormID.
    fn key(&self, form_id: u32) -> String;
    fn signature_of(&self, key: &str) -> Option<String>;
    /// `(form_id, editor_id)` of the open plugin's own `signature` records (defined or overridden).
    fn records(&self, signature: &str) -> Vec<(u32, String)>;
    /// `(subrecord signature, bytes)` in file order.
    fn subrecords(&self, form_id: u32) -> Vec<(String, Vec<u8>)>;
}

/// Test double: describes and resolves exactly the keys it was given.
#[derive(Default)]
pub struct FakeForms {
    pub known: BTreeSet<String>,
}

impl FakeForms {
    pub fn new<I, S>(known: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self { known: known.into_iter().map(Into::into).collect() }
    }
}

impl FormSource for FakeForms {
    fn search(&self, text: &str, _signatures: &[&str], limit: usize) -> Vec<(String, String)> {
        self.known.iter().filter(|key| key.contains(text)).take(limit).map(|key| (key.clone(), key.clone())).collect()
    }

    fn describe(&self, key: &str) -> Option<String> {
        self.known.contains(key).then(|| key.to_owned())
    }

    fn resolves(&self, key: &str) -> bool {
        self.known.contains(key)
    }
}
