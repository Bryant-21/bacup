pub mod family_map;
pub mod models;
pub mod omod_property_codec;
pub mod source_pairs;
pub mod split_mods;
pub mod tales_config;
pub mod translations;
pub mod upgrade_manifest;
pub mod user_mod;
pub mod yaml_helpers;

/// Python `str()` of a scalar parsed from YAML/JSON, for ids that are stringified.
pub(crate) fn py_str(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Bool(true) => "True".into(),
        serde_json::Value::Bool(false) => "False".into(),
        serde_json::Value::Null => "None".into(),
        other => other.to_string(),
    }
}

pub(crate) fn py_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => number.as_f64() != Some(0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::Object(map) => !map.is_empty(),
    }
}
