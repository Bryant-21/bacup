//! Read access to source/converted plugins for the catalog emitters, over the `esp` crate's plugin-handle API.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use esp_authoring_core::plugin_runtime::{
    plugin_handle_close_native, plugin_handle_get_meta_native, plugin_handle_inspect_record_native,
    plugin_handle_load_index_native, plugin_handle_read_authoring_record_native,
    plugin_handle_record_form_ids_with_subrecords_native, plugin_handle_record_index_rows_native,
    plugin_handle_record_signatures_for_raw_ids_native, plugin_handle_record_subrecords_native,
    plugin_handle_resolve_string_native, plugin_handle_search_records_native,
};
use serde_json::{Map, Value};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, CatalogError>;

pub fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(CatalogError::Invalid(message.into()))
}

fn native<T>(result: std::result::Result<T, impl std::fmt::Display>) -> Result<T> {
    result.map_err(|error| CatalogError::Invalid(error.to_string()))
}

/// `{subrecord name: [values...]}` in first-seen order.
pub type Fields = Map<String, Value>;

pub fn fields_by_name(record: &Value) -> Fields {
    let mut fields = Fields::new();
    for item in record["fields"].as_array().into_iter().flatten() {
        for (key, value) in item.as_object().into_iter().flatten() {
            match fields.entry(key.clone()).or_insert_with(|| Value::Array(Vec::new())) {
                Value::Array(values) => values.push(value.clone()),
                _ => unreachable!("fields_by_name only inserts arrays"),
            }
        }
    }
    fields
}

pub fn first<'a>(fields: &'a Fields, key: &str) -> &'a Value {
    fields.get(key).and_then(|values| values.get(0)).unwrap_or(&Value::Null)
}

/// `value.reference.object_id` as an integer, else None.
pub fn reference_id(value: &Value) -> Option<u32> {
    let id = value.get("reference")?.get("object_id")?.as_str()?;
    u32::from_str_radix(id, 16).ok()
}

pub fn source_form(source_name: &str, object_id: u32) -> String {
    format!("{source_name}:{object_id:06X}")
}

#[derive(Clone, Debug)]
pub struct Row {
    pub raw_id: u32,
    pub signature: String,
    pub editor_id: String,
}

/// `(form_key, editor_id, signature, object_id, raw_form_id)`.
pub type IndexRow = (String, String, String, u32, u32);

/// An index-only plugin handle, closed on drop.
pub struct Plugin {
    handle: u64,
    pub file_name: String,
    pub path: PathBuf,
}

impl Plugin {
    pub fn load(path: &Path, game: &str) -> Result<Self> {
        let handle = native(plugin_handle_load_index_native(&path.to_string_lossy(), Some(game), None, None))?;
        Ok(Self { handle, file_name: file_name(path), path: path.to_path_buf() })
    }

    /// `Plugin.load(path, game, strings_dirs=...)` with `lazy_index=True`: a sibling `Strings`
    /// folder holding the plugin's tables wins, else the first candidate.
    pub fn load_with_strings(path: &Path, game: &str, strings_dirs: &[PathBuf]) -> Result<Self> {
        let stem = path.file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default();
        let holds_tables = |dir: &Path| {
            let prefix = format!("{stem}_");
            std::fs::read_dir(dir).is_ok_and(|entries| {
                entries.filter_map(|entry| entry.ok()).any(|entry| {
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    name.starts_with(&prefix) && [".strings", ".ilstrings", ".dlstrings"].iter().any(|ext| name.ends_with(ext))
                })
            })
        };
        let sibling = path.parent().map(|parent| parent.join("Strings")).filter(|dir| holds_tables(dir));
        let chosen = sibling.or_else(|| {
            strings_dirs.iter().find(|dir| holds_tables(dir)).or(strings_dirs.first()).cloned()
        });
        let strings = chosen.as_ref().map(|dir| dir.to_string_lossy().into_owned());
        let handle = native(plugin_handle_load_index_native(&path.to_string_lossy(), Some(game), strings.as_deref(), None))?;
        Ok(Self { handle, file_name: file_name(path), path: path.to_path_buf() })
    }

    pub fn id(&self) -> u64 {
        self.handle
    }

    /// Drops the index sections cached on the handle; a later read rebuilds what it needs. An
    /// all-records query leaves a whole-plugin index behind (gigabytes for SeventySix.esm).
    pub fn release_index(&self) {
        let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = store.get_mut(&self.handle) {
            slot.invalidate_sections();
        }
    }

    pub fn index_rows(&self, signature: &str) -> Result<Vec<IndexRow>> {
        native(plugin_handle_record_index_rows_native(self.handle, Some(vec![signature.to_owned()]), None))
    }

    /// The compact authoring-dir record (`{form_id, eid, fields: [...]}`).
    pub fn authoring_record(&self, form_id: u32) -> Result<Option<Value>> {
        match native(plugin_handle_read_authoring_record_native(self.handle, form_id, false))? {
            Some(text) => Ok(Some(native(serde_json::from_str(&text))?)),
            None => Ok(None),
        }
    }

    pub fn index_rows_of(&self, signatures: Option<&[&str]>) -> Result<Vec<IndexRow>> {
        native(plugin_handle_record_index_rows_native(
            self.handle,
            signatures.map(|list| list.iter().map(|s| s.to_string()).collect()),
            None,
        ))
    }

    pub fn subrecords(&self, raw_id: u32) -> Result<Vec<(String, Vec<u8>)>> {
        let rows = native(plugin_handle_record_subrecords_native(self.handle, raw_id))?;
        Ok(rows.unwrap_or_default().into_iter().map(|(name, data, _)| (name, data)).collect())
    }

    pub fn ids_with_subrecords(&self, signatures: &[&str]) -> Result<Vec<u32>> {
        native(plugin_handle_record_form_ids_with_subrecords_native(
            self.handle,
            signatures.iter().map(|s| s.to_string()).collect(),
        ))
    }

    pub fn record_signatures(&self, raw_ids: &[u32]) -> Result<HashMap<u32, String>> {
        native(plugin_handle_record_signatures_for_raw_ids_native(self.handle, raw_ids))
    }

    pub fn resolve_string(&self, string_id: u32) -> Result<Option<String>> {
        native(plugin_handle_resolve_string_native(self.handle, string_id, None))
    }

    pub fn masters(&self) -> Result<Vec<String>> {
        Ok(native(plugin_handle_get_meta_native(self.handle, false))?.4.5)
    }

    /// Glob search (`*` and `?`).
    pub fn search(&self, query: &str, signature: &str, case_sensitive: bool) -> Result<Vec<Row>> {
        self.search_any(query, &[signature], case_sensitive)
    }

    pub fn search_any(&self, query: &str, signatures: &[&str], case_sensitive: bool) -> Result<Vec<Row>> {
        let rows = native(plugin_handle_search_records_native(
            self.handle,
            query.to_owned(),
            "glob",
            false,
            false,
            Some(signatures.iter().map(|s| s.to_string()).collect()),
            case_sensitive,
            None,
        ))?;
        Ok(rows
            .into_iter()
            .map(|(raw_id, signature, editor_id, _)| Row {
                raw_id,
                signature,
                editor_id: editor_id.unwrap_or_default(),
            })
            .collect())
    }

    /// `{signature, record: {...}}`, None when the id is unknown.
    pub fn inspect(&self, raw_id: u32) -> Result<Option<Value>> {
        match native(plugin_handle_inspect_record_native(self.handle, raw_id))? {
            Some(text) => Ok(Some(native(serde_json::from_str(&text))?)),
            None => Ok(None),
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        plugin_handle_close_native(self.handle);
    }
}

/// Opens a target-game plugin (Fallout4.esm, a DLC master). The post stages hand every catalog the
/// same handle per path; [`open_target`] opens a fresh one.
pub type OpenTarget<'a> = &'a dyn Fn(&Path) -> Result<std::sync::Arc<Plugin>>;

pub fn open_target(path: &Path) -> Result<std::sync::Arc<Plugin>> {
    Plugin::load(path, "fo4").map(std::sync::Arc::new)
}

pub type Record = (String, String, Fields);

pub struct Reader<'a> {
    plugin: &'a Plugin,
    cache: RefCell<HashMap<u32, Record>>,
    records: RefCell<HashMap<u32, Value>>,
}

impl<'a> Reader<'a> {
    pub fn new(plugin: &'a Plugin) -> Self {
        Self { plugin, cache: RefCell::new(HashMap::new()), records: RefCell::new(HashMap::new()) }
    }

    /// (object id, fields) of the one record whose editor id is exactly `editor_id`.
    pub fn lookup(&self, signature: &str, editor_id: &str) -> Result<(u32, Fields)> {
        let exact: Vec<u32> = self
            .plugin
            .search(editor_id, signature, true)?
            .into_iter()
            .filter(|row| row.editor_id == editor_id)
            .map(|row| row.raw_id)
            .collect();
        if exact.len() != 1 {
            return invalid(format!("Expected one source {signature} {editor_id}, found {}", exact.len()));
        }
        let raw_id = exact[0];
        let fields = self.fields(raw_id)?.2;
        Ok((raw_id & 0xFF_FFFF, fields))
    }

    pub fn fields(&self, object_id: u32) -> Result<Record> {
        if let Some(record) = self.cache.borrow().get(&object_id) {
            return Ok(record.clone());
        }
        let Some(data) = self.plugin.inspect(object_id)? else {
            return invalid(format!("Unable to inspect record {object_id:08X}"));
        };
        let record = (
            data["signature"].as_str().unwrap_or_default().to_owned(),
            data["record"]["eid"].as_str().unwrap_or_default().to_owned(),
            fields_by_name(&data["record"]),
        );
        self.cache.borrow_mut().insert(object_id, record.clone());
        Ok(record)
    }

    pub fn editor_id(&self, object_id: u32) -> Result<String> {
        Ok(self.fields(object_id)?.1)
    }

    pub fn record(&self, object_id: u32) -> Result<Value> {
        if let Some(record) = self.records.borrow().get(&object_id) {
            return Ok(record.clone());
        }
        let Some(data) = self.plugin.inspect(object_id)? else {
            return invalid(format!("Unable to inspect record {object_id:08X}"));
        };
        let record = data["record"].clone();
        self.records.borrow_mut().insert(object_id, record.clone());
        Ok(record)
    }

    /// Case-insensitive glob search; `query` "*" lists every record of the signature.
    pub fn rows(&self, signature: &str, query: &str) -> Result<Vec<Row>> {
        self.plugin.search(query, signature, false)
    }
}

/// Editor id to `Owner.esm:XXXXXX` in a converted/target plugin.
pub struct Resolver<'a> {
    pub plugin_name: String,
    plugin: &'a Plugin,
    pub masters: Vec<String>,
}

impl<'a> Resolver<'a> {
    pub fn plugin(&self) -> &Plugin {
        self.plugin
    }

    pub fn new(plugin: &'a Plugin) -> Result<Self> {
        Ok(Self { plugin_name: plugin.file_name.clone(), plugin, masters: plugin.masters()? })
    }

    pub fn resolve(&self, signature: &str, editor_id: &str) -> Result<Option<String>> {
        let exact: Vec<u32> = self
            .plugin
            .search(editor_id, signature, true)?
            .into_iter()
            .filter(|row| row.editor_id == editor_id)
            .map(|row| row.raw_id)
            .collect();
        if exact.len() != 1 {
            return Ok(None);
        }
        let raw_id = exact[0];
        let index = (raw_id >> 24) as usize;
        if index > self.masters.len() {
            return invalid(format!("Invalid master index {index} for {}:{raw_id:08X}", self.plugin_name));
        }
        let owner = self.masters.get(index).unwrap_or(&self.plugin_name);
        Ok(Some(format!("{owner}:{:06X}", raw_id & 0xFF_FFFF)))
    }

    pub fn resolve_or(&self, base: Option<&Resolver>, signature: &str, editor_id: &str) -> Result<Option<String>> {
        match (self.resolve(signature, editor_id)?, base) {
            (None, Some(base)) => base.resolve(signature, editor_id),
            (found, _) => Ok(found),
        }
    }
}

pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = crate::util::named_fs::source::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Finite float as a JSON number; non-finite values are rejected.
pub fn number(value: &Value) -> Result<f64> {
    match value {
        Value::Number(number) if !value.is_boolean() => match number.as_f64() {
            Some(float) if float.is_finite() => Ok(float),
            _ => invalid("Invalid numeric ghoul rule"),
        },
        _ => invalid("Invalid numeric ghoul rule"),
    }
}

/// `bytes.fromhex(value.get("raw_hex", ""))`; malformed hex yields the bytes before the error.
pub fn raw_hex(value: &Value) -> Vec<u8> {
    let text = value.get("raw_hex").and_then(Value::as_str).unwrap_or("");
    text.as_bytes()
        .chunks(2)
        .map_while(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

pub fn u32_at(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().expect("4 bytes"))
}

pub fn f32_at(data: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(data[offset..offset + 4].try_into().expect("4 bytes"))
}

pub fn sha256_bytes(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(data))
}

pub fn try_u32_at(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4).map(|bytes| u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
}

pub fn try_f32_at(data: &[u8], offset: usize) -> Option<f32> {
    try_u32_at(data, offset).map(f32::from_bits)
}

pub fn values<'a>(fields: &'a Fields, key: &str) -> &'a [Value] {
    fields.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// First value of `key`, None when absent or null (Python `first(...)` is `None`).
pub fn first_set<'a>(fields: &'a Fields, key: &str) -> Option<&'a Value> {
    Some(first(fields, key)).filter(|value| !value.is_null())
}

pub fn decode_hex(text: &str) -> Vec<u8> {
    text.as_bytes().chunks(2).map_while(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

/// Python truthiness of an optional JSON value.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

pub fn reference_of(value: Option<&Value>) -> Option<u32> {
    value.and_then(reference_id)
}

pub fn form_key(plugin: &str, object_id: u32) -> String {
    mk_core::plugin_catalog::form_key(plugin, object_id)
}

pub fn write_document(feature: &str, plugin: &str, document: &Map<String, Value>, out_root: &Path) -> Result<PathBuf> {
    Ok(mk_core::plugin_catalog::write_document(feature, plugin, document, out_root)?)
}

pub fn write_owned_document(
    owner: &str,
    feature: &str,
    plugin: &str,
    document: &Map<String, Value>,
    out_root: &Path,
) -> Result<PathBuf> {
    Ok(mk_core::plugin_catalog::write_owned_document(owner, feature, plugin, document, out_root)?)
}

pub fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("catalog documents are JSON objects"),
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What the catalog builders need from a source plugin; `Reader` is the real one, tests fake it.
pub trait RecordSource {
    fn lookup(&self, signature: &str, editor_id: &str) -> Result<(u32, Fields)>;
    fn fields(&self, object_id: u32) -> Result<Record>;
}

pub trait FormResolver {
    fn resolve(&self, signature: &str, editor_id: &str) -> Result<Option<String>>;
}

impl RecordSource for Reader<'_> {
    fn lookup(&self, signature: &str, editor_id: &str) -> Result<(u32, Fields)> {
        Reader::lookup(self, signature, editor_id)
    }

    fn fields(&self, object_id: u32) -> Result<Record> {
        Reader::fields(self, object_id)
    }
}

impl FormResolver for Resolver<'_> {
    fn resolve(&self, signature: &str, editor_id: &str) -> Result<Option<String>> {
        Resolver::resolve(self, signature, editor_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_the_index_changes_no_answer() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../conversion/src/test_fixtures/fo4_minimal_weap.esm");
        let plugin = Plugin::load(&fixture, "fo4").unwrap();
        let cached = || esp_authoring_core::plugin_runtime::plugin_handle_store_ref().lock().unwrap()[&plugin.id()].has_core_section();

        let all = plugin.index_rows_of(None).unwrap();
        assert!(!all.is_empty(), "the fixture has records");
        assert!(cached(), "an all-records query caches the whole-plugin index");
        let weapons = plugin.index_rows_of(Some(&["WEAP"])).unwrap();

        plugin.release_index();
        assert!(!cached());
        assert_eq!(plugin.index_rows_of(Some(&["WEAP"])).unwrap(), weapons);
        assert_eq!(plugin.index_rows_of(None).unwrap(), all);
    }
}
