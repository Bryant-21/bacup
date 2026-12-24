use std::collections::HashSet;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::schema::{self, PathPart, SchemaIssue, SchemaRegistry, resolve_ref};

pub const PLACEHOLDER_FORM: &str = "Plugin.esp:000001";
const FORMKEY_PATTERN_MARK: &str = ":[0-9A-Fa-f]";
const SCALARS: [&str; 9] = ["string", "int", "number", "bool", "enum", "formkey", "ref", "asset", "flags"];
const MAX_TUPLE: f64 = 8.0;
const MAX_WALK_DEPTH: usize = 12;
const NODE_SCHEMA_ID: &str = "https://modbox21.local/catalog_schemas/_node.schema.json";

/// The schema file a node belongs to, plus the envelope its `$ref`s may point into.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub schema: &'a Value,
    pub envelope: &'a Value,
}

fn empty() -> Value {
    Value::Object(Map::new())
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python `str(value)` for the JSON scalars a catalog holds.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => mk_core::py_json::dumps_indent2_unicode(other),
    }
}

fn py_eq(a: &Value, b: &Value) -> bool {
    let number = |v: &Value| match v {
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64(),
        _ => None,
    };
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn search(pattern: &str, text: &str) -> bool {
    Regex::new(pattern).is_ok_and(|re| re.is_match(text))
}

/// `max_hp` / `maxHp` -> `Max hp`.
pub fn humanize(key: &str) -> String {
    let mut spaced = String::new();
    let mut previous: Option<char> = None;
    for c in key.chars() {
        if c.is_ascii_uppercase() && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit()) {
            spaced.push(' ');
        }
        spaced.push(c);
        previous = Some(c);
    }
    let words = spaced.replace(['_', '-'], " ");
    let mut chars = words.trim().chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub fn label_of(name: &str, node: &Value) -> String {
    match node.get("title") {
        Some(Value::String(title)) if !title.is_empty() => title.clone(),
        _ => humanize(name),
    }
}

fn resolve(cx: Ctx, node: &Value) -> Value {
    if node.is_object() { resolve_ref(cx.schema, cx.envelope, node).unwrap_or_else(|_| empty()) } else { empty() }
}

fn is_null(node: &Value) -> bool {
    node.get("type") == Some(&json!("null")) || node.get("const") == Some(&json!(""))
}

fn is_remove_marker(node: &Value) -> bool {
    node.get("required") == Some(&json!(["remove"]))
}

pub fn type_of(node: &Value) -> Option<String> {
    let kind = match node.get("type") {
        Some(Value::String(kind)) => return Some(kind.clone()),
        Some(Value::Array(kinds)) => {
            let real: Vec<_> = kinds.iter().filter(|k| *k != &json!("null")).collect();
            if let [only] = real[..] { return only.as_str().map(str::to_owned) } else { None }
        }
        _ => None,
    };
    if kind.is_none() {
        if node.get("properties").is_some() {
            return Some("object".into());
        }
        if node.get("items").is_some() || node.get("prefixItems").is_some() {
            return Some("array".into());
        }
    }
    kind
}

fn items_of<'a>(node: &'a Value, key: &str) -> &'a [Value] {
    node.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn without(n: &Value, key: &str) -> Map<String, Value> {
    n.as_object().into_iter().flatten().filter(|(k, _)| *k != key).map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// Resolves refs and collapses `oneOf/anyOf` with one real branch (the rest null or remove markers).
pub fn simplify(cx: Ctx, node: &Value) -> Value {
    let n = resolve(cx, node);
    let all_of = items_of(&n, "allOf");
    if n.get("allOf").is_some() && all_of.iter().all(Value::is_object) {
        let mut merged = without(&n, "allOf");
        for part in all_of {
            for (key, value) in resolve(cx, part).as_object().into_iter().flatten() {
                match (key.as_str(), merged.get_mut(key)) {
                    ("properties", Some(Value::Object(have))) => have.extend(value.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone()))),
                    ("required", Some(Value::Array(have))) => have.extend(value.as_array().into_iter().flatten().cloned()),
                    (_, Some(_)) => {}
                    (_, None) => {
                        merged.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        return simplify(cx, &Value::Object(merged));
    }
    for key in ["oneOf", "anyOf"] {
        if n.get(key).is_none() {
            continue;
        }
        let keep: Vec<Value> = items_of(&n, key).iter().map(|b| resolve(cx, b)).filter(|b| !is_null(b) && !is_remove_marker(b)).collect();
        let rest = without(&n, key);
        if keep.len() == 1 {
            let mut combined = keep[0].as_object().cloned().unwrap_or_default();
            combined.extend(rest);
            return simplify(cx, &Value::Object(combined));
        }
        if !keep.is_empty() && keep.iter().all(|b| b.get("const").is_some() || b.get("enum").is_some()) {
            let values: Vec<Value> = keep.iter().flat_map(|b| b.get("enum").and_then(Value::as_array).cloned().unwrap_or_else(|| vec![b["const"].clone()])).collect();
            let mut collapsed = rest;
            collapsed.insert("enum".into(), Value::Array(values));
            return Value::Object(collapsed);
        }
        return n;
    }
    n
}

pub fn variants(cx: Ctx, n: &Value) -> Vec<Value> {
    for key in ["oneOf", "anyOf"] {
        if n.get(key).is_some() {
            let branches: Vec<Value> = items_of(n, key).iter().map(|b| resolve(cx, b)).filter(|b| !is_remove_marker(b)).collect();
            return if branches.len() > 1 { branches } else { Vec::new() };
        }
    }
    Vec::new()
}

/// Per-position item nodes of a fixed-length array, else `None`.
pub fn tuple_items(cx: Ctx, n: &Value) -> Option<Vec<Value>> {
    if type_of(n).as_deref() != Some("array") {
        return None;
    }
    for key in ["prefixItems", "items"] {
        let list = items_of(n, key);
        if !list.is_empty() {
            return Some(list.iter().map(|p| child(cx, n, p)).collect());
        }
    }
    let low = n.get("minItems").and_then(Value::as_f64)?;
    match n.get("items") {
        Some(items @ Value::Object(_)) if Some(low) == n.get("maxItems").and_then(Value::as_f64) && (1.0..=MAX_TUPLE).contains(&low) => Some(vec![child(cx, n, items); low as usize]),
        _ => None,
    }
}

/// What "no value" is for this field: `Some(Null)` for a null branch, `Some("")` for a const-"" branch, else `None`.
pub(crate) fn empty_value(cx: Ctx, node: &Value) -> Option<Value> {
    let n = resolve(cx, node);
    if matches!(n.get("type"), Some(Value::Array(kinds)) if kinds.contains(&json!("null"))) {
        return Some(Value::Null);
    }
    for key in ["oneOf", "anyOf"] {
        for branch in items_of(&n, key) {
            let branch = resolve(cx, branch);
            if branch.get("type") == Some(&json!("null")) {
                return Some(Value::Null);
            }
            if branch.get("const") == Some(&json!("")) {
                return Some(json!(""));
            }
        }
    }
    None
}

pub(crate) fn is_formkey(n: &Value) -> bool {
    n.get("type") == Some(&json!("string")) && n.get("pattern").and_then(Value::as_str).is_some_and(|p| p.contains(FORMKEY_PATTERN_MARK))
}

/// A child node; a form-key child without its own `x-form-type` inherits the parent's.
pub fn child(cx: Ctx, parent: &Value, node: &Value) -> Value {
    let mut n = simplify(cx, node);
    if let (Some(form_type), true, Some(map)) = (parent.get("x-form-type"), is_formkey(&n), n.as_object_mut()) {
        map.entry("x-form-type").or_insert_with(|| form_type.clone());
    }
    n
}

pub fn map_value_node(cx: Ctx, n: &Value) -> Value {
    if let Some(extra) = n.get("additionalProperties").filter(|e| e.as_object().is_some_and(|o| !o.is_empty())) {
        return child(cx, n, extra);
    }
    if let Some(first) = n.get("patternProperties").and_then(Value::as_object).and_then(|p| p.values().next()) {
        return child(cx, n, first);
    }
    empty()
}

fn is_map(n: &Value) -> bool {
    truthy(n.get("additionalProperties")) || truthy(n.get("patternProperties")) || truthy(n.get("propertyNames"))
}

/// Never `raw`: a shape the schema does not describe is a `tree` (structured editor).
pub fn field_kind(cx: Ctx, node: &Value) -> String {
    let n = simplify(cx, node);
    if let Some(widget) = n.get("x-widget") {
        return format!("widget:{}", py_str(widget));
    }
    if !variants(cx, &n).is_empty() {
        return "variant".into();
    }
    if truthy(n.get("x-opaque")) {
        return "tree".into();
    }
    if n.get("enum").is_some() || n.get("const").is_some() {
        return "enum".into();
    }
    let kind = match type_of(&n).as_deref() {
        Some("string") if truthy(n.get("x-asset")) => "asset",
        Some("string") if truthy(n.get("x-ref")) => "ref",
        Some("string") if is_formkey(&n) => "formkey",
        Some("string") => "string",
        Some("integer") if truthy(n.get("x-flags")) => "flags",
        Some("integer") => "int",
        Some("number") => "number",
        Some("boolean") => "bool",
        Some("object") if n.get("properties").is_some() => "object",
        Some("object") if is_map(&n) => "map",
        Some("array") => return array_kind(cx, &n),
        _ => "tree",
    };
    kind.into()
}

fn array_kind(cx: Ctx, n: &Value) -> String {
    if tuple_items(cx, n).is_some() {
        return "tuple".into();
    }
    let Some(items) = n.get("items").filter(|i| i.as_object().is_some_and(|o| !o.is_empty())) else {
        return "tree".into();
    };
    match field_kind(cx, &child(cx, n, items)).as_str() {
        "formkey" => "formkey_list",
        "string" | "int" | "number" | "bool" | "enum" | "asset" | "ref" | "flags" => "scalar_list",
        "tuple" => "tuple_list",
        "object" => "object_list",
        _ => "list",
    }
    .into()
}

pub(crate) fn required(n: &Value) -> Vec<String> {
    let strings = |v: Option<&Value>| -> Vec<String> { v.and_then(Value::as_array).into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect() };
    let mut names = strings(n.get("required"));
    if n.get("if") == Some(&json!({"not": {"required": ["remove"]}})) {
        names.extend(strings(n.get("then").and_then(|t| t.get("required"))));
    }
    for part in items_of(n, "allOf").iter().filter(|p| p.is_object()) {
        names.extend(required(part));
    }
    let mut seen = HashSet::new();
    names.retain(|name| seen.insert(name.clone()));
    names
}

fn default_curve(cx: Ctx, n: &Value) -> Value {
    let items = simplify(cx, n.get("items").unwrap_or(&Value::Null));
    let count = n.get("minItems").and_then(Value::as_f64).unwrap_or(0.0).max(2.0) as usize;
    if type_of(&items).as_deref() == Some("object") {
        let y = simplify(cx, items.get("properties").and_then(|p| p.get("y")).unwrap_or(&Value::Null));
        let low = y.get("minimum").and_then(Value::as_f64).unwrap_or(0.0);
        return Value::Array((0..count).map(|i| json!({"x": i as f64, "y": low})).collect());
    }
    Value::Array((0..count).map(|i| json!([i as f64, 0.0])).collect())
}

fn string_default(n: &Value) -> String {
    let text = "x".repeat(n.get("minLength").and_then(Value::as_f64).unwrap_or(0.0) as usize);
    let Some(pattern) = n.get("pattern").and_then(Value::as_str).filter(|p| !p.is_empty()) else { return text };
    if search(pattern, &text) {
        return text;
    }
    let guess = Regex::new(r"\[\^?(.)[^\]]*\]\{(\d+)").unwrap().captures(pattern);
    let mut candidates: Vec<String> = guess.and_then(|g| Some(g[1].repeat(g[2].parse().ok()?))).into_iter().collect();
    candidates.extend(["0", "00000000", "a", "A", "Plugin.esp", "Plugin.esp:000001"].map(String::from));
    candidates.into_iter().find(|c| search(pattern, c)).unwrap_or(text)
}

fn plus(value: &Value, delta: i64) -> Value {
    match value.as_i64() {
        Some(i) => Value::from(i + delta),
        None => Value::from(value.as_f64().unwrap_or(0.0) + delta as f64),
    }
}

/// Lowest and highest allowed value (exclusive bounds moved inward by one), numbers kept as written.
pub fn bounds(n: &Value) -> (Option<Value>, Option<Value>) {
    let pick = |keys: [(&str, i64); 2], want_max: bool| {
        let mut best: Option<Value> = None;
        for (key, delta) in keys {
            let Some(v) = n.get(key).filter(|v| v.is_number()).map(|v| plus(v, delta)) else { continue };
            let better = best.as_ref().is_none_or(|b| if want_max { v.as_f64() > b.as_f64() } else { v.as_f64() < b.as_f64() });
            if better {
                best = Some(v);
            }
        }
        best
    };
    (pick([("minimum", 0), ("exclusiveMinimum", 1)], true), pick([("maximum", 0), ("exclusiveMaximum", -1)], false))
}

pub fn variant_default(cx: Ctx, branch: &Value) -> Value {
    let mut value = default_value(cx, branch, &[]);
    if let Value::Object(map) = &mut value {
        for (name, node) in branch.get("properties").and_then(Value::as_object).into_iter().flatten() {
            if let Some(constant) = resolve(cx, node).get("const") {
                map.insert(name.clone(), constant.clone());
            }
        }
    }
    value
}

/// Smallest value that validates against `node`; `keys` are extra object fields to include.
pub fn default_value(cx: Ctx, node: &Value, keys: &[String]) -> Value {
    let n = simplify(cx, node);
    let kind = field_kind(cx, node);
    match kind.as_str() {
        "widget:conditions" => json!([]),
        "widget:curve" => default_curve(cx, &n),
        "variant" => variants(cx, &n).iter().find(|b| !is_null(b)).map_or(Value::Null, |b| variant_default(cx, b)),
        "enum" => n.get("enum").map_or_else(|| n["const"].clone(), |e| e.get(0).cloned().unwrap_or(Value::Null)),
        "string" | "asset" => Value::String(string_default(&n)),
        "int" | "number" | "flags" => match bounds(&n).0 {
            None => json!(0),
            Some(low) if kind == "number" => low,
            Some(low) => Value::from(low.as_i64().unwrap_or_else(|| low.as_f64().unwrap_or(0.0) as i64)),
        },
        "bool" => json!(false),
        "formkey" | "ref" => empty_value(cx, node).unwrap_or_else(|| json!(if is_formkey(&n) { PLACEHOLDER_FORM } else { "" })),
        "object" => {
            let props = n.get("properties").and_then(Value::as_object);
            let mut out = Map::new();
            for name in required(&n).iter().chain(keys) {
                if let Some(prop) = props.and_then(|p| p.get(name)).filter(|_| !out.contains_key(name)) {
                    out.insert(name.clone(), default_value(cx, &child(cx, &n, prop), &[]));
                }
            }
            Value::Object(out)
        }
        "map" => empty(),
        "tuple" => Value::Array(tuple_items(cx, &n).unwrap_or_default().iter().map(|item| default_value(cx, item, &[])).collect()),
        "scalar_list" | "formkey_list" | "object_list" | "list" | "tuple_list" => {
            let count = n.get("minItems").and_then(Value::as_f64).unwrap_or(0.0) as usize;
            Value::Array((0..count).map(|_| default_value(cx, &child(cx, &n, &n["items"]), &[])).collect())
        }
        "tree" if type_of(&n).as_deref() == Some("object") => Value::Object(required(&n).into_iter().map(|name| (name, json!(""))).collect()),
        _ => match type_of(&n).as_deref() {
            Some("object") => empty(),
            Some("array") => json!([]),
            Some("integer") => json!(0),
            Some("number") => json!(0.0),
            Some("boolean") => json!(false),
            Some("null") => Value::Null,
            _ => json!(""),
        },
    }
}

/// One step of [`walk_fields`]: the path, the resolved node and its field kind.
pub type WalkedField = (String, Value, String);

/// Descends exactly as the renderer does.
pub fn walk_fields(cx: Ctx, node: &Value, path: &str) -> Vec<WalkedField> {
    let mut out = Vec::new();
    walk_into(cx, node, path, 0, &mut out);
    out
}

fn walk_into(cx: Ctx, node: &Value, path: &str, depth: usize, out: &mut Vec<WalkedField>) {
    let n = simplify(cx, node);
    let kind = field_kind(cx, node);
    out.push((path.to_owned(), n.clone(), kind.clone()));
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let next = depth + 1;
    match kind.as_str() {
        "object" => {
            for (name, prop) in n["properties"].as_object().into_iter().flatten() {
                let sub = if path.is_empty() { name.clone() } else { format!("{path}.{name}") };
                walk_into(cx, &child(cx, &n, prop), &sub, next, out);
            }
        }
        "object_list" | "list" | "scalar_list" | "formkey_list" | "tuple_list" => walk_into(cx, &child(cx, &n, &n["items"]), &format!("{path}[]"), next, out),
        "tuple" => {
            for (index, item) in tuple_items(cx, &n).unwrap_or_default().iter().enumerate() {
                walk_into(cx, item, &format!("{path}[{index}]"), next, out);
            }
        }
        "map" => walk_into(cx, &map_value_node(cx, &n), &format!("{path}{{}}"), next, out),
        "variant" => {
            for (index, branch) in variants(cx, &n).iter().enumerate() {
                walk_into(cx, branch, &format!("{path}|{index}"), next, out);
            }
        }
        _ => {}
    }
}

/// Schema violations of `value` against `node` (refs resolved against `cx.schema`'s file); `node`'s own `required` is kept.
pub fn validation_errors(cx: Ctx, registry: &SchemaRegistry, node: &Value, value: &Value) -> Vec<SchemaIssue> {
    // `schema_problems` drops the top-level `required`, so the node sits one level down.
    let wrapper = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": cx.schema.get("$id").cloned().unwrap_or_else(|| json!(NODE_SCHEMA_ID)),
        "$defs": cx.schema.get("$defs").cloned().unwrap_or_else(empty),
        "allOf": [resolve(cx, node)],
    });
    schema::schema_problems(&wrapper, registry, value)
        .unwrap_or_else(|error| vec![SchemaIssue { path: vec![PathPart::Key(String::new())], message: error.to_string() }])
}

/// One-line description of an entry: the first `limit` filled scalar fields, else the first list's size.
pub fn summary(cx: Ctx, node: &Value, entry: &Value, limit: usize) -> String {
    let Some(map) = entry.as_object() else {
        return if entry.is_null() { String::new() } else { py_str(entry).chars().take(80).collect() };
    };
    if truthy(map.get("remove")) {
        return "(removed)".into();
    }
    let n = simplify(cx, node);
    let mut parts: Vec<String> = Vec::new();
    for (name, prop) in n.get("properties").and_then(Value::as_object).into_iter().flatten() {
        let Some(value) = map.get(name) else { continue };
        if name == "remove" || parts.len() >= limit {
            continue;
        }
        let kind = field_kind(cx, &child(cx, &n, prop));
        if SCALARS.contains(&kind.as_str()) && !value.is_null() && value != &json!("") {
            parts.push(format!("{name}={}", py_str(value)));
        }
    }
    if parts.is_empty()
        && let Some((name, list)) = map.iter().find_map(|(name, v)| v.as_array().filter(|_| name != "remove").map(|a| (name, a)))
    {
        parts.push(format!("{name} ({})", list.len()));
    }
    parts.join("  ")
}

pub fn preview(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("{} item(s)", items.len()),
        Value::Object(map) => {
            let scalars: Vec<String> = map.iter().filter(|(_, v)| !v.is_object() && !v.is_array()).take(3).map(|(k, v)| format!("{k}={}", py_str(v))).collect();
            if scalars.is_empty() { format!("{} field(s)", map.len()) } else { scalars.join("  ") }
        }
        Value::Null => String::new(),
        other => py_str(other).chars().take(60).collect(),
    }
}

pub fn variant_label(cx: Ctx, branch: &Value) -> String {
    if let Some(Value::String(title)) = branch.get("title").filter(|t| truthy(Some(t))) {
        return title.clone();
    }
    if is_null(branch) {
        return "None".into();
    }
    if let Some(constant) = branch.get("const") {
        return py_str(constant);
    }
    for prop in branch.get("properties").and_then(Value::as_object).into_iter().flat_map(Map::values) {
        if let Some(constant) = resolve(cx, prop).get("const") {
            return py_str(constant);
        }
    }
    if is_formkey(branch) {
        return "Form".into();
    }
    let kind = type_of(branch).unwrap_or_default();
    match kind.as_str() {
        "string" => "Text",
        "integer" => "Whole number",
        "number" => "Number",
        "boolean" => "Yes / No",
        "array" => "List",
        "object" => "Group",
        "null" => "None",
        "" => "Value",
        other => other,
    }
    .into()
}

fn type_matches(kind: &Value, value: &Value) -> bool {
    let Some(name) = kind.as_str() else {
        return kind.as_array().is_some_and(|kinds| kinds.iter().any(|k| type_matches(k, value)));
    };
    match name {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => true,
    }
}

pub fn branch_matches(cx: Ctx, branch: &Value, value: &Value) -> bool {
    if branch.get("type") == Some(&json!("null")) {
        return value.is_null();
    }
    if let Some(constant) = branch.get("const") {
        return py_eq(value, constant) && value.is_boolean() == constant.is_boolean();
    }
    if let Some(options) = branch.get("enum").and_then(Value::as_array) {
        return options.iter().any(|o| py_eq(value, o));
    }
    let kind = branch.get("type").cloned().or_else(|| {
        if branch.get("properties").is_some() {
            Some(json!("object"))
        } else {
            branch.get("items").map(|_| json!("array"))
        }
    });
    if kind.is_some_and(|kind| !type_matches(&kind, value)) {
        return false;
    }
    if let (Value::String(text), Some(pattern)) = (value, branch.get("pattern").and_then(Value::as_str).filter(|p| !p.is_empty()))
        && !search(pattern, text)
    {
        return false;
    }
    if let Value::Object(map) = value {
        if items_of(branch, "required").iter().any(|name| name.as_str().is_none_or(|n| !map.contains_key(n))) {
            return false;
        }
        for (name, prop) in branch.get("properties").and_then(Value::as_object).into_iter().flatten() {
            if let (Some(constant), Some(have)) = (resolve(cx, prop).get("const"), map.get(name))
                && have != constant
            {
                return false;
            }
        }
    }
    true
}

pub fn variant_index(cx: Ctx, branches: &[Value], value: &Value) -> usize {
    branches.iter().position(|branch| branch_matches(cx, branch, value)).unwrap_or(0)
}

/// `mapping` with `old` renamed to `new`, keeping its position.
pub fn rename_key(mapping: &Map<String, Value>, old: &str, new: &str) -> Map<String, Value> {
    mapping.iter().map(|(key, value)| (if key == old { new.to_owned() } else { key.clone() }, value.clone())).collect()
}

pub fn flag_bits(n: &Value) -> Vec<(i64, String)> {
    let mut bits: Vec<(i64, String)> = n.get("x-flags").and_then(Value::as_object).into_iter().flatten().filter_map(|(bit, label)| Some((bit.parse().ok()?, py_str(label)))).collect();
    bits.sort();
    bits
}

pub fn toggle_flag(value: i64, bit: i64, on: bool) -> i64 {
    if on { value | bit } else { value & !bit }
}
