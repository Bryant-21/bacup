//! `defaults.json` from the recorded capture. Skips unless `MK_PARITY_DIR` points at the parity tree.

use std::path::{Path, PathBuf};

use app_catalog_editor::schema::{SchemaRegistry, load_envelope, load_schemas, resolve_ref};
use app_catalog_editor::schema_form::{Ctx, child, default_value, field_kind, humanize, simplify, summary, validation_errors, variant_default, variant_index, variants, walk_fields};
use serde_json::{Value, json};

fn walk_rows(cx: Ctx, node: &Value, path: &str) -> Value {
    walk_fields(cx, node, path).into_iter().map(|(p, _, kind)| json!([p, kind, humanize(p.rsplit('.').next().unwrap())])).collect()
}

#[test]
fn defaults_match_the_baseline_for_every_feature_and_section() {
    let Ok(dir) = std::env::var("MK_PARITY_DIR") else { return };
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(PathBuf::from(dir).join("u5/catalog/defaults.json")).unwrap()).unwrap();
    let schema_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas");
    let schemas = load_schemas(&schema_dir).unwrap();
    let envelope = load_envelope(&schema_dir).unwrap();
    let registry = SchemaRegistry::new(&schemas, &envelope).unwrap();
    let mut matched = 0;
    for (feature, schema) in &schemas {
        let cx = Ctx { schema, envelope: &envelope };
        let expected = golden[feature].as_object().unwrap_or_else(|| panic!("{feature} missing from golden"));
        let mut sections = 0;
        for (name, node) in schema["properties"].as_object().unwrap() {
            if name == "version" || name == "settings" {
                continue;
            }
            let n = simplify(cx, node);
            let kind = field_kind(cx, node);
            let keys: Vec<String> = n["x-key"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect();
            let (entry, keys) = match kind.as_str() {
                "object_list" => (child(cx, &n, &n["items"]), keys),
                "map" => (child(cx, &n, &n["additionalProperties"]), Vec::new()),
                _ => (node.clone(), keys),
            };
            let want = &expected[name];
            let at = format!("{feature}:{name}");
            assert_eq!(want["kind"], kind, "{at} kind");
            assert_eq!(want["key_fields"], json!(keys), "{at} key_fields");
            let value = default_value(cx, &entry, &keys);
            assert_eq!(want["default"], value, "{at} default");
            assert_eq!(want["summary"], summary(cx, &entry, &value, 3), "{at} summary");
            assert_eq!(want["errors"].as_array().unwrap().len(), validation_errors(cx, &registry, &entry, &value).len(), "{at} validation");
            let mut walk = walk_rows(cx, node, name);
            if at == "ObjectiveAreas:areas" {
                // The capture predates the schema's areas[].reveal_distance.
                walk.as_array_mut().unwrap().retain(|row| row[0] != "areas[].reveal_distance");
            }
            assert_eq!(want["walk"], walk, "{at} walk");
            let mut found = Vec::new();
            for (path, wn, wkind) in walk_fields(cx, node, name) {
                if wkind != "variant" {
                    continue;
                }
                let branches = variants(cx, &wn);
                let cases: Vec<Value> = branches
                    .iter()
                    .enumerate()
                    .map(|(branch, b)| {
                        let value = variant_default(cx, b);
                        json!({"branch": branch, "value": value, "variant_index": variant_index(cx, &branches, &value)})
                    })
                    .collect();
                found.push(json!({"path": path, "count": branches.len(), "cases": cases}));
            }
            assert_eq!(want["variants"], Value::Array(found), "{at} variants");
            sections += 1;
            matched += 1;
        }
        if let Some(settings) = schema["properties"].get("settings") {
            let want = &expected["settings"];
            let at = format!("{feature}:settings");
            assert_eq!(want["kind"], field_kind(cx, settings), "{at} kind");
            assert_eq!(want["default"], default_value(cx, settings, &[]), "{at} default");
            assert_eq!(want["walk"], walk_rows(cx, settings, "settings"), "{at} walk");
            let resolved = resolve_ref(schema, &envelope, settings).unwrap();
            let props: Vec<&String> = resolved["properties"].as_object().map(|p| p.keys().collect()).unwrap_or_default();
            assert_eq!(want["properties"], json!(props), "{at} properties");
            matched += 1;
        }
        assert!(sections > 0 || feature == "RealtimeVATS", "{feature} had no sections");
    }
    println!("matched {matched} feature sections over {} features", schemas.len());
}
