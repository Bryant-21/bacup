use serde_json::{Map, Value, json};
use ui_kit::dear_app::imgui::Ui;
use ui_kit::widgets::scaled;

use super::compound::key_input;
use super::{Drawn, RenderContext, help};
use crate::schema_form::{rename_key, type_of};

const TYPES: [&str; 7] = ["string", "integer", "number", "boolean", "null", "object", "array"];

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn default_of(kind: &str) -> Value {
    match kind {
        "string" => json!(""),
        "integer" => json!(0),
        "number" => json!(0.0),
        "boolean" => json!(false),
        "object" => json!({}),
        "array" => json!([]),
        _ => Value::Null,
    }
}

pub(super) fn tree(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let locked = type_of(n).filter(|kind| TYPES.contains(&kind.as_str()));
    let kind = locked.clone().unwrap_or_else(|| type_name(value).to_owned());
    let value = match (kind.as_str(), value) {
        ("object", Value::Object(_)) | ("array", Value::Array(_)) => value.clone(),
        ("object" | "array", _) => default_of(&kind),
        _ => value.clone(),
    };
    if locked.is_none() {
        let mut index = TYPES.iter().position(|t| *t == kind).unwrap_or(0);
        ui.set_next_item_width(scaled(ui, 100.0));
        if ui.combo_simple_string("##type", &mut index, &TYPES) {
            return Some(default_of(TYPES[index]));
        }
        ui.same_line();
    }
    if kind == "object" || kind == "array" {
        let count = value.as_object().map_or_else(|| value.as_array().map_or(0, Vec::len), Map::len);
        let shown = if label.is_empty() { kind.as_str() } else { label };
        let open = ui.tree_node_config(format!("{shown} ({count})###tree")).default_open(true).push();
        help(ui, n);
        let _open = open?;
        return match &value {
            Value::Object(map) => object(ui, map, ctx, path),
            Value::Array(items) => array(ui, items, ctx, path),
            _ => None,
        };
    }
    if !label.is_empty() {
        ui.text(label);
        ui.same_line();
    }
    match &value {
        Value::String(text) => {
            ui.set_next_item_width(-1.0);
            let mut text = text.clone();
            ui.input_text("##v", &mut text).build().then(|| Value::String(text))
        }
        Value::Number(number) if number.is_f64() => {
            ui.set_next_item_width(scaled(ui, 160.0));
            let mut number = number.as_f64().unwrap_or(0.0);
            ui.input_double_config("##v").step(0.0).step_fast(0.0).try_display_format("%g").expect("valid format").build(&mut number).then(|| json!(number))
        }
        Value::Number(number) => {
            ui.set_next_item_width(scaled(ui, 160.0));
            let mut number = number.as_i64().unwrap_or(0).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            ui.input_int("##v", &mut number).then(|| json!(number))
        }
        Value::Bool(flag) => {
            let mut flag = *flag;
            ui.checkbox("##v", &mut flag).then(|| json!(flag))
        }
        _ => {
            ui.text_disabled("(null)");
            None
        }
    }
}

fn object(ui: &Ui, value: &Map<String, Value>, ctx: &mut RenderContext, path: &str) -> Drawn {
    let mut out = value.clone();
    let mut changed = false;
    for key in value.keys() {
        let _id = ui.push_id(key.as_str());
        if ui.small_button("x") {
            out.shift_remove(key);
            changed = true;
            continue;
        }
        ui.same_line();
        if let Some(new_key) = key_input(ui, ctx, path, key, &out, scaled(ui, 160.0)) {
            out = rename_key(&out, key, &new_key);
            changed = true;
            break;
        }
        ui.same_line();
        if let Some(new) = tree(ui, "", &json!({}), &out[key], ctx, &format!("{path}.{key}")) {
            out.insert(key.clone(), new);
            changed = true;
        }
    }
    let slot = format!("{path}#k");
    let mut text = ctx.state.drafts.get(&slot).cloned().unwrap_or_default();
    ui.set_next_item_width(scaled(ui, 160.0));
    ui.input_text("##newkey", &mut text).hint("new key").build();
    ctx.state.drafts.insert(slot.clone(), text.clone());
    ui.same_line();
    let name = text.trim();
    if ui.small_button("+ Add") && !name.is_empty() && !out.contains_key(name) {
        out.insert(name.to_owned(), json!(""));
        ctx.state.drafts.insert(slot, String::new());
        changed = true;
    }
    changed.then(|| Value::Object(out))
}

#[allow(clippy::needless_range_loop)]
fn array(ui: &Ui, value: &[Value], ctx: &mut RenderContext, path: &str) -> Drawn {
    let mut out = value.to_vec();
    let mut changed = false;
    let mut removed = None;
    for index in 0..out.len() {
        let _id = ui.push_id(index as i32);
        if ui.small_button("x") {
            removed = Some(index);
        }
        ui.same_line();
        if let Some(new) = tree(ui, "", &json!({}), &out[index], ctx, &format!("{path}[{index}]")) {
            out[index] = new;
            changed = true;
        }
    }
    if let Some(index) = removed {
        out.remove(index);
        changed = true;
    }
    if ui.small_button("+ Add") {
        out.push(json!(""));
        changed = true;
    }
    changed.then(|| Value::Array(out))
}
