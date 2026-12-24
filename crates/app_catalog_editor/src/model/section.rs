use serde_json::Value;

use crate::catalog_io::parse_form_key;

pub const KEY_SEPARATOR: &str = " | ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Array,
    Map,
    Opaque,
}

impl SectionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SectionKind::Array => "array",
            SectionKind::Map => "map",
            SectionKind::Opaque => "opaque",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub kind: SectionKind,
    pub key_fields: Vec<String>,
    pub ordered: bool,
    pub node: Value,
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))`.
fn compact_sorted(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                compact_sorted(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut pairs: Vec<_> = map.iter().collect();
            pairs.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (index, (key, item)) in pairs.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&mk_core::py_json::dumps_indent2(&Value::String(key.clone())));
                out.push(':');
                compact_sorted(item, out);
            }
            out.push('}');
        }
        scalar => out.push_str(&mk_core::py_json::dumps_indent2(scalar)),
    }
}

pub(crate) fn compact_json(value: &Value) -> String {
    let mut out = String::new();
    compact_sorted(value, &mut out);
    out
}

/// FormKeys compare as `plugin:HEX` (lowercase plugin, no padding); other strings as-is.
pub(crate) fn normalize_part(value: &Value) -> String {
    match value {
        Value::String(text) => match parse_form_key(text) {
            Some((plugin, id)) => format!("{plugin}:{id:X}"),
            None => text.clone(),
        },
        other => compact_json(other),
    }
}

fn display_part(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => compact_json(other),
    }
}

pub(crate) fn is_remove(entry: &Value) -> bool {
    entry.get("remove") == Some(&Value::Bool(true))
}

impl Section {
    /// (identity, display) of an entry; None when it has no usable key.
    pub fn key_of(&self, entry: &Value, map_key: &str) -> Option<(String, String)> {
        if self.kind == SectionKind::Map {
            return (!map_key.is_empty()).then(|| (normalize_part(&Value::String(map_key.to_owned())), map_key.to_owned()));
        }
        let object = entry.as_object()?;
        if !self.key_fields.iter().any(|field| object.contains_key(field)) {
            return None;
        }
        let values: Vec<&Value> = self.key_fields.iter().map(|field| object.get(field).unwrap_or(&Value::Null)).collect();
        Some((
            values.iter().map(|v| normalize_part(v)).collect::<Vec<_>>().join(KEY_SEPARATOR),
            values.iter().map(|v| display_part(v)).collect::<Vec<_>>().join(KEY_SEPARATOR),
        ))
    }

    pub fn identity_of_text(&self, text: &str) -> String {
        if self.kind == SectionKind::Map {
            return normalize_part(&Value::String(text.to_owned()));
        }
        text.split(KEY_SEPARATOR).map(|part| normalize_part(&Value::String(part.to_owned()))).collect::<Vec<_>>().join(KEY_SEPARATOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn array(fields: &[&str]) -> Section {
        Section {
            name: "s".into(),
            kind: SectionKind::Array,
            key_fields: fields.iter().map(|f| (*f).to_owned()).collect(),
            ordered: false,
            node: json!({}),
        }
    }

    #[test]
    fn composite_keys_join_and_non_strings_use_compact_json() {
        let section = array(&["a", "b"]);
        let (identity, _) = section.key_of(&json!({"a": "x", "b": {"z": 1, "y": [1.5, "é"]}}), "").unwrap();
        assert_eq!(identity, "x | {\"y\":[1.5,\"\\u00e9\"],\"z\":1}");
        assert_eq!(section.key_of(&json!({"a": "x"}), "").unwrap(), ("x | null".to_owned(), "x | ".to_owned()));
        assert!(section.key_of(&json!({"c": 1}), "").is_none() && section.key_of(&json!(5), "").is_none());
    }
}
