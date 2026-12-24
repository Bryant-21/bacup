//! `formkey_map.json` registry and FormKey rewriting. The mapping engine lives in `conversion::formkey_mapper`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::model::yaml_helpers::{from_ref, to_ref};

const FIRST_ALLOCATION_ID: u32 = 0x000800;
const MAP_FILE: &str = "formkey_map.json";

static FORMKEY_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9A-Fa-f]{2,6}:.+\.(esm|esp|esl)$").expect("static pattern"));

/// Splits `OBJID:Plugin` into a six-digit upper-case object id and the plugin; `("", "")` without a colon.
pub fn split_formkey(formkey: &str) -> (String, String) {
    let Some((object_id, plugin)) = formkey.split_once(':') else {
        return (String::new(), String::new());
    };
    match u32::from_str_radix(object_id.trim(), 16) {
        Ok(id) => (format!("{id:06X}"), plugin.to_string()),
        Err(_) => (String::new(), plugin.to_string()),
    }
}

pub fn normalize_plugin_extension(extension: &str) -> String {
    let trimmed = extension.trim().to_lowercase();
    let ext = if trimmed.is_empty() { ".esp".to_string() } else { trimmed };
    let ext = if ext.starts_with('.') { ext } else { format!(".{ext}") };
    if matches!(ext.as_str(), ".esm" | ".esp" | ".esl") { ext } else { ".esp".to_string() }
}

#[derive(Clone, Debug)]
pub struct FormKeyMap {
    pub mod_name: String,
    pub target_game: String,
    pub use_base_game_assets: bool,
    pub preserve_source_ids: bool,
    output_plugin_extension: String,
    mod_path: PathBuf,
    next_id: u32,
    mappings: Map<String, Value>,
}

impl FormKeyMap {
    /// Loads `<mod_path>/formkey_map.json` when present (incremental conversion) and advances `next_id`
    /// past every object id already used by the output plugin.
    pub fn new(
        mod_name: &str,
        target_game: &str,
        mod_path: &Path,
        use_base_game_assets: bool,
        preserve_source_ids: bool,
        output_plugin_extension: &str,
    ) -> Self {
        let mut map = Self {
            mod_name: mod_name.to_string(),
            target_game: target_game.to_string(),
            use_base_game_assets,
            preserve_source_ids,
            output_plugin_extension: normalize_plugin_extension(output_plugin_extension),
            mod_path: mod_path.to_path_buf(),
            next_id: FIRST_ALLOCATION_ID,
            mappings: Map::new(),
        };
        map.load_existing();
        map.advance_past_local_ids();
        map
    }

    pub fn output_plugin_name(&self) -> String {
        format!("{}{}", self.mod_name, self.output_plugin_extension)
    }

    pub fn mappings(&self) -> &Map<String, Value> {
        &self.mappings
    }

    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    fn load_existing(&mut self) {
        let Ok(text) = source_vfs::read_to_string(self.mod_path.join(MAP_FILE)) else { return };
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else {
            log::warn!("Failed to load {MAP_FILE}");
            return;
        };
        self.mappings = data.get("mappings").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(id) = data.get("next_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            match u32::from_str_radix(id, 16) {
                Ok(parsed) => self.next_id = parsed,
                Err(err) => log::warn!("Failed to load {MAP_FILE}: {err}"),
            }
        }
    }

    fn advance_past_local_ids(&mut self) {
        let output_plugin = self.output_plugin_name().to_lowercase();
        let local: HashSet<String> = self
            .mappings
            .values()
            .filter_map(|mapping| mapping.get("new_formkey").and_then(Value::as_str))
            .map(split_formkey)
            .filter(|(object_id, plugin)| !object_id.is_empty() && plugin.to_lowercase() == output_plugin)
            .map(|(object_id, _)| object_id)
            .collect();
        while local.contains(&format!("{:06X}", self.next_id)) {
            self.next_id += 1;
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let data = json!({
            "mod_name": self.mod_name,
            "target_game": self.target_game,
            "use_base_game_assets": self.use_base_game_assets,
            "preserve_source_ids": self.preserve_source_ids,
            "output_plugin_extension": self.output_plugin_extension,
            "next_id": format!("{:06X}", self.next_id),
            "mappings": self.mappings,
        });
        let text = serde_json::to_string_pretty(&data).map_err(io::Error::other)?;
        fs::write(self.mod_path.join(MAP_FILE), text)
    }
}

/// Rewrites mapped FormKey references inside YAML data: bare `OBJID:Plugin.esm` strings and the
/// extractor's `{reference: {plugin, object_id}}` dicts. Unmapped references are left as they are.
pub fn rewrite_formkeys(data: &Value, mapping: &Map<String, Value>) -> Value {
    let new_formkey = |source: &str| mapping.get(source)?.get("new_formkey")?.as_str().map(str::to_string);
    match data {
        Value::String(text) => match new_formkey(text).filter(|_| FORMKEY_PATTERN.is_match(text)) {
            Some(new) => Value::String(new),
            None => data.clone(),
        },
        Value::Object(object) => {
            let is_reference = object
                .get("reference")
                .and_then(Value::as_object)
                .is_some_and(|inner| inner.contains_key("plugin") && inner.contains_key("object_id"));
            if is_reference {
                let replacement = from_ref(data)
                    .and_then(|source| new_formkey(&source))
                    .and_then(|new| to_ref(&new))
                    .and_then(|new_ref| new_ref.get("reference").cloned());
                return match replacement {
                    Some(reference) => {
                        let mut rewritten = object.clone();
                        rewritten.insert("reference".into(), reference);
                        Value::Object(rewritten)
                    }
                    None => data.clone(),
                };
            }
            Value::Object(object.iter().map(|(k, v)| (k.clone(), rewrite_formkeys(v, mapping))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(|item| rewrite_formkeys(item, mapping)).collect()),
        _ => data.clone(),
    }
}

/// An empty mapping returns the records unchanged.
pub fn rewrite_formkeys_batch(records: &[Value], mapping: &Map<String, Value>) -> Vec<Value> {
    if mapping.is_empty() {
        return records.to_vec();
    }
    records.iter().map(|record| rewrite_formkeys(record, mapping)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping() -> Map<String, Value> {
        let Value::Object(map) = json!({
            "55C153:SeventySix.esm": {"new_formkey": "55C153:B21_Test.esp", "strategy": "source_id_preserved"},
            "591667:SeventySix.esm": {"new_formkey": "099999:Fallout4.esm", "strategy": "vanilla_remap"},
        }) else {
            unreachable!()
        };
        map
    }

    #[test]
    fn split_formkey_normalizes_object_id() {
        assert_eq!(split_formkey("55c153:A.esm"), ("55C153".into(), "A.esm".into()));
        assert_eq!(split_formkey("zz:A.esm"), (String::new(), "A.esm".into()));
        assert_eq!(split_formkey("nocolon"), (String::new(), String::new()));
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut map = FormKeyMap::new("B21_TestMod", "fo4", dir.path(), true, true, ".esp");
        assert_eq!(map.next_id(), 0x800);
        map.mappings = mapping();
        map.save().unwrap();

        let saved: Value = serde_json::from_str(&source_vfs::read_to_string(dir.path().join(MAP_FILE)).unwrap()).unwrap();
        assert_eq!(saved["mod_name"], "B21_TestMod");
        assert_eq!(saved["next_id"], "000800");
        assert_eq!(saved["use_base_game_assets"], true);
        assert_eq!(saved["mappings"].as_object().unwrap().len(), 2);
        assert_eq!(saved["mappings"]["591667:SeventySix.esm"]["strategy"], "vanilla_remap");

        let reloaded = FormKeyMap::new("B21_TestMod", "fo4", dir.path(), true, true, ".esp");
        assert_eq!(reloaded.mappings().len(), 2);
    }

    #[test]
    fn next_id_skips_ids_already_used_by_the_output_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let text = json!({
            "next_id": "000800",
            "mappings": {
                "A:S.esm": {"new_formkey": "000800:B21_Test.esp"},
                "B:S.esm": {"new_formkey": "000801:b21_test.esp"},
                "C:S.esm": {"new_formkey": "000802:Fallout4.esm"},
            }
        });
        fs::write(dir.path().join(MAP_FILE), text.to_string()).unwrap();
        let map = FormKeyMap::new("B21_Test", "fo4", dir.path(), true, true, ".esp");
        assert_eq!(map.next_id(), 0x802);
    }

    #[test]
    fn a_bad_next_id_keeps_the_loaded_mappings() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(MAP_FILE), r#"{"next_id": "zz", "mappings": {"A:S.esm": {"new_formkey": "000900:M.esp"}}}"#)
            .unwrap();
        let map = FormKeyMap::new("M", "fo4", dir.path(), true, true, ".esp");
        assert_eq!(map.mappings().len(), 1);
        assert_eq!(map.next_id(), 0x800);
    }

    #[test]
    fn rewrite_replaces_bare_strings_and_reference_dicts() {
        let map = mapping();
        let data = json!({
            "a": "591667:SeventySix.esm",
            "b": ["55C153:SeventySix.esm", "ABCDEF:Other.esm", "plain text"],
            "c": {"reference": {"plugin": "SeventySix.esm", "object_id": "55C153"}, "note": 1},
            "d": {"reference": {"plugin": "SeventySix.esm", "object_id": "123456"}},
        });
        let out = rewrite_formkeys(&data, &map);
        assert_eq!(out["a"], "099999:Fallout4.esm");
        assert_eq!(out["b"], json!(["55C153:B21_Test.esp", "ABCDEF:Other.esm", "plain text"]));
        assert_eq!(out["c"], json!({"reference": {"plugin": "B21_Test.esp", "object_id": "55C153"}, "note": 1}));
        assert_eq!(out["d"], data["d"]);
        assert_eq!(rewrite_formkeys_batch(std::slice::from_ref(&data), &Map::new()), vec![data.clone()]);
    }
}
