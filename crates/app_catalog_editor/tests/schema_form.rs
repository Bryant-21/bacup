use std::collections::BTreeMap;
use std::path::Path;

use app_catalog_editor::schema::{SchemaRegistry, load_envelope, load_schemas};
use app_catalog_editor::schema_form::*;
use serde_json::{Map, Value, json};

struct World {
    schemas: BTreeMap<String, Value>,
    envelope: Value,
    registry: SchemaRegistry,
}

fn world() -> World {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas");
    let schemas = load_schemas(&dir).unwrap();
    let envelope = load_envelope(&dir).unwrap();
    let registry = SchemaRegistry::new(&schemas, &envelope).unwrap();
    World { schemas, envelope, registry }
}

fn form() -> Value {
    json!({"$ref": "envelope.schema.json#/$defs/formKey"})
}

fn with(base: Value, extra: Value) -> Value {
    let mut map = base.as_object().unwrap().clone();
    map.extend(extra.as_object().unwrap().clone());
    Value::Object(map)
}

struct Fixture {
    world: World,
    schema: Value,
}

impl Fixture {
    fn new() -> Self {
        let schema = json!({
            "$id": "https://modbox21.local/catalog_schemas/Test.schema.json",
            "$defs": {"optionalForm": {"oneOf": [{"$ref": "envelope.schema.json#/$defs/formKey"}, {"type": "null"}]}},
        });
        Self { world: world(), schema }
    }
    fn cx(&self) -> Ctx<'_> {
        Ctx { schema: &self.schema, envelope: &self.world.envelope }
    }
    fn kind(&self, node: Value) -> String {
        field_kind(self.cx(), &node)
    }
}

const KINDS: [&str; 21] = [
    "string", "int", "number", "bool", "enum", "formkey", "object", "scalar_list", "formkey_list", "object_list", "map", "ref", "asset", "flags", "tuple", "tuple_list", "list",
    "variant", "tree", "widget:conditions", "widget:curve",
];

fn sections(schema: &Value) -> impl Iterator<Item = (&String, &Value)> {
    schema["properties"].as_object().unwrap().iter().filter(|(name, _)| *name != "version")
}

#[test]
fn every_field_is_classified_and_none_is_raw() {
    let w = world();
    for (feature, schema) in &w.schemas {
        let cx = Ctx { schema, envelope: &w.envelope };
        for (name, node) in sections(schema) {
            for (path, _, kind) in walk_fields(cx, node, name) {
                assert!(KINDS.contains(&kind.as_str()), "{feature}:{path} -> {kind}");
            }
        }
    }
}

#[test]
fn default_value_validates_for_every_section_entry() {
    let w = world();
    for (feature, schema) in &w.schemas {
        let cx = Ctx { schema, envelope: &w.envelope };
        let mut checked = 0;
        for (name, node) in sections(schema) {
            let n = simplify(cx, node);
            let keys: Vec<String> = n["x-key"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(str::to_owned)).collect();
            let (entry, keys) = match field_kind(cx, node).as_str() {
                "object_list" => (child(cx, &n, &n["items"]), keys),
                "map" => (child(cx, &n, &n["additionalProperties"]), Vec::new()),
                _ => continue,
            };
            let value = default_value(cx, &entry, &keys);
            assert!(validation_errors(cx, &w.registry, &entry, &value).is_empty(), "{feature}:{name} {value}");
            checked += 1;
        }
        assert!(checked > 0 || feature == "RealtimeVATS", "{feature}");
    }
}

#[test]
fn default_value_validates_for_settings_fields() {
    let w = world();
    for (feature, schema) in &w.schemas {
        let cx = Ctx { schema, envelope: &w.envelope };
        let settings = simplify(cx, schema["properties"].get("settings").unwrap_or(&Value::Null));
        for (name, prop) in settings["properties"].as_object().into_iter().flatten() {
            let node = child(cx, &settings, prop);
            let value = default_value(cx, &node, &[]);
            assert!(validation_errors(cx, &w.registry, &node, &value).is_empty(), "{feature}:settings.{name} {value}");
        }
    }
}

#[test]
fn field_kind_classifies_every_shape() {
    let f = Fixture::new();
    assert_eq!(f.kind(json!({"type": "string"})), "string");
    assert_eq!(f.kind(json!({"type": "integer"})), "int");
    assert_eq!(f.kind(json!({"type": "number"})), "number");
    assert_eq!(f.kind(json!({"type": "boolean"})), "bool");
    assert_eq!(f.kind(json!({"enum": ["a", "b"]})), "enum");
    assert_eq!(f.kind(json!({"oneOf": [{"const": "a"}, {"const": "b"}]})), "enum");
    assert_eq!(f.kind(with(form(), json!({"x-form-type": ["SPEL"]}))), "formkey");
    assert_eq!(f.kind(json!({"$ref": "#/$defs/optionalForm"})), "formkey");
    assert_eq!(f.kind(with(form(), json!({"x-ref": "diseases"}))), "ref");
    assert_eq!(f.kind(json!({"type": "array", "items": form()})), "formkey_list");
    assert_eq!(f.kind(json!({"type": "object", "properties": {"a": {"type": "string"}}})), "object");
    assert_eq!(f.kind(json!({"type": "object", "additionalProperties": {"type": "number"}})), "map");
    assert_eq!(f.kind(json!({"type": "array", "items": {"type": "string"}})), "scalar_list");
    assert_eq!(f.kind(json!({"type": "array", "items": {"type": "object", "properties": {}}})), "object_list");
    assert_eq!(f.kind(json!({"type": "array", "x-widget": "curve"})), "widget:curve");
    assert_eq!(f.kind(json!({"type": "object", "x-opaque": true})), "tree");
    assert_eq!(f.kind(json!({"oneOf": [{"type": "string"}, {"type": "integer"}]})), "variant");
    for bare in [json!({}), json!({"type": "object"}), json!({"type": "array"})] {
        assert_eq!(f.kind(bare), "tree");
    }
    assert_eq!(f.kind(json!({"type": "string", "x-asset": {"kind": "nif", "root": "Meshes", "strip_root": true}})), "asset");
    assert_eq!(f.kind(json!({"type": "integer", "x-flags": {"1": "A", "2": "B"}})), "flags");
    let pair = json!({"type": "array", "items": {"type": "array", "prefixItems": [{"type": "string"}, {"type": "string"}], "minItems": 2, "maxItems": 2}});
    assert_eq!(f.kind(pair), "tuple_list");
    assert_eq!(f.kind(json!({"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}]})), "tuple");
    assert_eq!(f.kind(json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3})), "tuple");
    assert_eq!(f.kind(json!({"type": "array", "items": {"type": "array", "items": {"type": "string"}}})), "list");
    assert_eq!(f.kind(json!({"type": "object", "patternProperties": {"^a": {"type": "string"}}})), "map");
    assert_eq!(f.kind(json!({"type": "object", "propertyNames": form()})), "map");
    assert_eq!(f.kind(json!({"type": ["object", "null"]})), "tree");
}

#[test]
fn default_value_is_minimal_and_valid() {
    let f = Fixture::new();
    let node = json!({"type": "object", "required": ["form", "n"], "properties": {"form": form(), "n": {"type": "integer", "minimum": 2}, "note": {"type": "string"}}});
    let value = default_value(f.cx(), &node, &[]);
    assert_eq!(value, json!({"form": PLACEHOLDER_FORM, "n": 2}));
    assert!(validation_errors(f.cx(), &f.world.registry, &node, &value).is_empty());
    assert!(!validation_errors(f.cx(), &f.world.registry, &node, &json!({"n": 2})).is_empty());
    assert_eq!(default_value(f.cx(), &json!({"$ref": "#/$defs/optionalForm"}), &[]), Value::Null);
}

#[test]
fn summary_uses_first_scalar_fields() {
    let f = Fixture::new();
    let node = json!({"type": "object", "properties": {
        "form": form(), "items": {"type": "array", "items": {"type": "string"}},
        "chance": {"type": "number"}, "name": {"type": "string"}, "extra": {"type": "string"}, "remove": {"type": "boolean"}}});
    let entry = json!({"form": "A.esm:00000F", "items": ["x"], "chance": 0.5, "name": "n", "extra": "e"});
    assert_eq!(summary(f.cx(), &node, &entry, 3), "form=A.esm:00000F  chance=0.5  name=n");
    assert_eq!(summary(f.cx(), &node, &json!({"form": "A.esm:00000F", "remove": true}), 3), "(removed)");
    assert_eq!(summary(f.cx(), &node, &json!({"items": ["x", "y"]}), 3), "items (2)");
    assert_eq!(summary(f.cx(), &node, &json!("text"), 3), "text");
}

#[test]
fn variant_labels_and_selection() {
    let f = Fixture::new();
    let cx = f.cx();
    let radius = json!({"oneOf": [
        {"type": "object", "required": ["kind", "value"], "properties": {"kind": {"const": "literal"}, "value": {"type": "integer"}}},
        {"type": "object", "required": ["kind", "form"], "properties": {"kind": {"const": "global"}, "form": form()}},
        {"type": "null"}, {"$ref": "envelope.schema.json#/$defs/formKey", "title": "Form"}]});
    let branches = variants(cx, &simplify(cx, &radius));
    let labels: Vec<_> = branches.iter().map(|b| variant_label(cx, b)).collect();
    assert_eq!(labels, ["literal", "global", "None", "Form"]);
    assert_eq!(variant_index(cx, &branches, &json!({"kind": "global", "form": "A.esm:000001"})), 1);
    assert_eq!(variant_index(cx, &branches, &Value::Null), 2);
    assert_eq!(variant_index(cx, &branches, &json!("A.esm:000001")), 3);
    assert_eq!(variant_default(cx, &branches[1])["kind"], "global");
    assert_eq!(default_value(cx, &radius, &[]), json!({"kind": "literal", "value": 0}));
}

#[test]
fn rename_key_keeps_order() {
    let map: Map<String, Value> = [("a", 1), ("b", 2), ("c", 3)].into_iter().map(|(k, v)| (k.to_owned(), json!(v))).collect();
    assert_eq!(rename_key(&map, "b", "z").keys().collect::<Vec<_>>(), ["a", "z", "c"]);
}

#[test]
fn bounds_and_default_values_for_curves_sliders_and_tuples() {
    let f = Fixture::new();
    let objects = json!({"type": "array", "minItems": 2, "x-widget": "curve", "items": {"type": "object", "properties": {"x": {}, "y": {}}}});
    let pairs = json!({"type": "array", "x-widget": "curve", "items": {"type": "array", "items": {"type": "number"}}});
    assert_eq!(default_value(f.cx(), &objects, &[]), json!([{"x": 0.0, "y": 0.0}, {"x": 1.0, "y": 0.0}]));
    assert_eq!(default_value(f.cx(), &pairs, &[]), json!([[0.0, 0.0], [1.0, 0.0]]));
    assert_eq!(bounds(&json!({"minimum": 0, "maximum": 5})), (Some(json!(0)), Some(json!(5))));
    assert_eq!(bounds(&json!({"exclusiveMinimum": 0})), (Some(json!(1)), None));
    assert_eq!(default_value(f.cx(), &json!({"type": "integer", "minimum": 2, "x-flags": {"1": "a"}}), &[]), json!(2));
    let tuple = json!({"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}]});
    assert_eq!(default_value(f.cx(), &tuple, &[]), json!(["", 0]));
}
