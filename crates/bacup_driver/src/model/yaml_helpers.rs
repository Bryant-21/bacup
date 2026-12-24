//! Field helpers over authoring-YAML records held as `serde_json::Value` (order preserved).

use serde_json::{Value, json};

use super::py_str;

pub fn to_ref(form_key: &str) -> Option<Value> {
    let (object_id, plugin) = form_key.split_once(':')?;
    Some(json!({"reference": {"plugin": plugin, "object_id": object_id}}))
}

/// `{reference: {plugin, object_id}}` to `OBJID:Plugin.esm`; null FormKeys give `None`.
pub fn from_ref(reference: &Value) -> Option<String> {
    let inner = reference.get("reference")?.as_object()?;
    let plugin = inner.get("plugin").unwrap_or(&Value::Null);
    if !super::py_truthy(plugin) {
        return None;
    }
    let object_id = match inner.get("object_id") {
        None => String::new(),
        Some(Value::Null) => return None,
        Some(value) => py_str(value),
    };
    if object_id.trim_start_matches('0').is_empty() {
        return None;
    }
    Some(format!("{object_id}:{}", py_str(plugin)))
}

fn entries(record: &Value) -> impl Iterator<Item = &serde_json::Map<String, Value>> {
    record
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
}

pub fn field_all<'a>(record: &'a Value, label: &str) -> Vec<&'a Value> {
    entries(record).filter_map(|entry| entry.get(label)).collect()
}

pub fn iter_fields(record: &Value) -> impl Iterator<Item = (&String, &Value)> {
    entries(record).flatten()
}

/// Replace the first `label` entry, else insert before the first `before` entry, else append.
pub fn set_field(record: &mut Value, label: &str, value: Value, before: Option<&str>) -> Result<(), String> {
    let object = record.as_object_mut().ok_or("record is not a mapping")?;
    let fields = object
        .entry("fields")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or("record fields is not a list")?;
    let new_entry = |value| {
        let mut entry = serde_json::Map::new();
        entry.insert(label.to_owned(), value);
        Value::Object(entry)
    };
    let position_of = |name: &str, fields: &[Value]| {
        fields.iter().position(|entry| entry.as_object().is_some_and(|map| map.contains_key(name)))
    };
    if let Some(index) = position_of(label, fields) {
        fields[index] = new_entry(value);
    } else if let Some(index) = before.and_then(|anchor| position_of(anchor, fields)) {
        fields.insert(index, new_entry(value));
    } else {
        fields.push(new_entry(value));
    }
    Ok(())
}
