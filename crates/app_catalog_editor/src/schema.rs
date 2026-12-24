use std::collections::BTreeMap;
use std::path::Path;

use jsonschema::paths::LocationSegment;
use jsonschema::{Draft, Registry};
use serde_json::{Map, Value};

use crate::catalog_io::ENVELOPE_VERSION;

const ENVELOPE_FILE: &str = "envelope.schema.json";
const SCHEMA_SUFFIX: &str = ".schema.json";
const MAX_REF_HOPS: usize = 32;
const MAX_MESSAGE_CHARS: usize = 300;

#[derive(Debug, thiserror::Error)]
pub enum SchemaError {
    #[error("{path}: {message}")]
    Read { path: String, message: String },
    #[error("$ref cycle")]
    RefCycle,
    #[error("unresolvable $ref {0}")]
    BadRef(String),
    #[error("schema registry: {0}")]
    Registry(String),
}

/// Feature name -> schema, sorted by file name; `envelope.schema.json` is not a feature.
pub fn load_schemas(directory: &Path) -> Result<BTreeMap<String, Value>, SchemaError> {
    let mut schemas = BTreeMap::new();
    let entries = std::fs::read_dir(directory).map_err(|e| read_error(directory, e))?;
    for entry in entries {
        let path = entry.map_err(|e| read_error(directory, e))?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if name == ENVELOPE_FILE {
            continue;
        }
        if let Some(feature) = name.strip_suffix(SCHEMA_SUFFIX) {
            schemas.insert(feature.to_owned(), read_json(&path)?);
        }
    }
    Ok(schemas)
}

pub fn load_envelope(directory: &Path) -> Result<Value, SchemaError> {
    read_json(&directory.join(ENVELOPE_FILE))
}

fn read_json(path: &Path) -> Result<Value, SchemaError> {
    let text = std::fs::read_to_string(path).map_err(|e| read_error(path, e))?;
    serde_json::from_str(&text).map_err(|e| read_error(path, e))
}

fn read_error(path: &Path, error: impl std::fmt::Display) -> SchemaError {
    SchemaError::Read { path: path.display().to_string(), message: error.to_string() }
}

fn pointer<'a>(document: &'a Value, pointer: &str) -> Option<&'a Value> {
    let trimmed = pointer.trim_start_matches(['#', '/']);
    let mut target = document;
    if !trimmed.is_empty() {
        for part in trimmed.split('/') {
            let key = part.replace("~1", "/").replace("~0", "~");
            target = match target {
                Value::Object(map) => map.get(&key)?,
                Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
    }
    Some(target)
}

/// Follows `$ref` (local `#/...` or `envelope.schema.json#/...`); sibling keywords win over the target's.
pub fn resolve_ref(schema: &Value, envelope: &Value, node: &Value) -> Result<Value, SchemaError> {
    let mut node = node.clone();
    for _ in 0..MAX_REF_HOPS {
        let Some(reference) = node.get("$ref").and_then(Value::as_str).map(str::to_owned) else {
            return Ok(node);
        };
        let (file_part, fragment) = reference.split_once('#').unwrap_or((reference.as_str(), ""));
        let document = if file_part.is_empty() { schema } else { envelope };
        let target = pointer(document, fragment).ok_or_else(|| SchemaError::BadRef(reference.clone()))?;
        let mut merged = target.as_object().cloned().unwrap_or_default();
        for (key, value) in node.as_object().into_iter().flatten().filter(|(k, _)| *k != "$ref") {
            merged.insert(key.clone(), value.clone());
        }
        node = Value::Object(merged);
    }
    Err(SchemaError::RefCycle)
}

/// The versions the schema accepts: `version.const`, `version.enum`, else the current envelope version.
pub fn known_versions(schema: &Value) -> Vec<Value> {
    let version = &schema["properties"]["version"];
    if let Some(constant) = version.get("const") {
        return vec![constant.clone()];
    }
    if let Some(Value::Array(items)) = version.get("enum") {
        return items.clone();
    }
    vec![Value::from(ENVELOPE_VERSION)]
}

/// Every feature schema plus the envelope, registered by `$id` so cross-file `$ref`s resolve.
pub struct SchemaRegistry(Registry<'static>);

impl SchemaRegistry {
    pub fn new(schemas: &BTreeMap<String, Value>, envelope: &Value) -> Result<Self, SchemaError> {
        let has_envelope = schemas.values().any(|s| s["$id"].as_str().is_some_and(|id| id.ends_with("/envelope.schema.json")));
        let extra = (!has_envelope).then_some(envelope);
        let mut builder = Registry::new();
        for schema in schemas.values().chain(extra) {
            let id = schema["$id"].as_str().ok_or_else(|| SchemaError::Registry("schema without $id".into()))?;
            builder = builder.add(id, schema.clone()).map_err(|e| SchemaError::Registry(e.to_string()))?;
        }
        builder.prepare().map(Self).map_err(|e| SchemaError::Registry(e.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PathPart {
    Key(String),
    Index(usize),
}

impl std::fmt::Display for PathPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PathPart::Key(key) => f.write_str(key),
            PathPart::Index(index) => write!(f, "{index}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SchemaIssue {
    pub path: Vec<PathPart>,
    pub message: String,
}

impl SchemaIssue {
    /// `where: message`, cut to 300 chars.
    pub fn text(&self) -> String {
        let place = self.path.iter().map(ToString::to_string).collect::<Vec<_>>().join("/");
        format!("{place}: {}", self.message).chars().take(MAX_MESSAGE_CHARS).collect()
    }
}

/// Violations of `doc` against `schema` (its top-level `required` ignored), sorted by absolute path as strings.
pub fn schema_problems(schema: &Value, registry: &SchemaRegistry, doc: &Value) -> Result<Vec<SchemaIssue>, SchemaError> {
    let relaxed: Map<String, Value> = schema.as_object().into_iter().flatten().filter(|(k, _)| *k != "required").map(|(k, v)| (k.clone(), v.clone())).collect();
    let validator = jsonschema::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(false)
        .with_registry(&registry.0)
        .build(&Value::Object(relaxed))
        .map_err(|e| SchemaError::Registry(e.to_string()))?;
    let mut issues: Vec<SchemaIssue> = validator
        .iter_errors(doc)
        .map(|error| SchemaIssue {
            path: error
                .instance_path()
                .segments()
                .map(|segment| match segment {
                    LocationSegment::Property(key) => PathPart::Key(key.into_owned()),
                    LocationSegment::Index(index) => PathPart::Index(index),
                })
                .collect(),
            message: error.to_string(),
        })
        .collect();
    issues.sort_by_cached_key(|issue| issue.path.iter().map(ToString::to_string).collect::<Vec<_>>());
    Ok(issues)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")
    }

    fn world() -> (BTreeMap<String, Value>, Value, SchemaRegistry) {
        let schemas = load_schemas(&schema_dir()).unwrap();
        let envelope = load_envelope(&schema_dir()).unwrap();
        let registry = SchemaRegistry::new(&schemas, &envelope).unwrap();
        (schemas, envelope, registry)
    }

    fn pet(actor: &str, species: &str) -> Value {
        json!({"actor": actor, "home": "Fallout4.esm:000100", "species": species})
    }

    #[test]
    fn resolve_ref_follows_envelope_and_local_refs() {
        let (schemas, envelope, _) = world();
        let schema = &schemas["Pets"];
        let node = resolve_ref(schema, &envelope, &schema["properties"]["pets"]["items"]["properties"]["actor"]).unwrap();
        assert_eq!(node["type"], "string");
        assert_eq!(node["x-form-type"], json!(["NPC_"]));
        assert!(resolve_ref(schema, &envelope, &json!({"$ref": "#/$defs/optionalForm"})).unwrap()["oneOf"].is_array());
    }

    #[test]
    fn resolve_ref_sibling_keywords_override_the_target() {
        let schema = json!({"$defs": {"a": {"title": "target", "type": "string"}}});
        let node = resolve_ref(&schema, &json!({}), &json!({"$ref": "#/$defs/a", "title": "mine"})).unwrap();
        assert_eq!(node, json!({"title": "mine", "type": "string"}));
    }

    #[test]
    fn resolve_ref_cycle_errors_after_32_hops_and_missing_target_errors() {
        let schema = json!({"$defs": {"a": {"$ref": "#/$defs/b"}, "b": {"$ref": "#/$defs/a"}}});
        assert!(matches!(resolve_ref(&schema, &json!({}), &json!({"$ref": "#/$defs/a"})), Err(SchemaError::RefCycle)));
        assert!(matches!(resolve_ref(&schema, &json!({}), &json!({"$ref": "#/$defs/zzz"})), Err(SchemaError::BadRef(_))));
    }

    #[test]
    fn known_versions_reads_const_enum_or_defaults() {
        assert_eq!(known_versions(&json!({"properties": {"version": {"const": 2}}})), vec![json!(2)]);
        assert_eq!(known_versions(&json!({"properties": {"version": {"enum": [1, 2]}}})), vec![json!(1), json!(2)]);
        assert_eq!(known_versions(&json!({})), vec![json!(1)]);
    }

    #[test]
    fn schema_problems_reports_enum_errors_with_path_and_ignores_required() {
        let (schemas, _, registry) = world();
        let schema = &schemas["Pets"];
        assert!(schema_problems(schema, &registry, &json!({"version": 1, "pets": [pet("My.esp:000800", "dog")]})).unwrap().is_empty());
        let issues = schema_problems(schema, &registry, &json!({"version": 1, "pets": [pet("My.esp:000800", "dragon")]})).unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].path, vec![PathPart::Key("pets".into()), PathPart::Index(0), PathPart::Key("species".into())]);
        assert!(issues[0].message.contains("dragon") && issues[0].text().starts_with("pets/0/species: "));
    }

    #[test]
    fn schema_problems_ignores_top_level_required() {
        let (schemas, envelope, _) = world();
        let registry = SchemaRegistry::new(&schemas, &envelope).unwrap();
        let schema = json!({"$id": "https://modbox21.local/t.schema.json", "required": ["a"], "properties": {"b": {"type": "integer"}}});
        assert!(schema_problems(&schema, &registry, &json!({})).unwrap().is_empty());
        assert_eq!(schema_problems(&schema, &registry, &json!({"b": "x"})).unwrap().len(), 1);
    }

    #[test]
    fn schema_problems_resolves_envelope_refs_and_sorts_by_path_strings() {
        let (schemas, _, registry) = world();
        let doc = json!({"version": 1, "pets": [pet("not a key", "dog"), pet("My.esp:000800", "dragon")]});
        let issues = schema_problems(&schemas["Pets"], &registry, &doc).unwrap();
        let paths: Vec<_> = issues.iter().map(|i| i.path.iter().map(ToString::to_string).collect::<Vec<_>>().join("/")).collect();
        assert!(paths.contains(&"pets/0/actor".to_owned()) && paths.contains(&"pets/1/species".to_owned()), "{paths:?}");
        assert!(paths.windows(2).all(|w| w[0] <= w[1]));
    }
}
