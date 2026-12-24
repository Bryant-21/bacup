use serde_json::{Map, Value, json};
use ui_kit::dear_app::imgui::{TableColumnFlags, TableFlags, TableOptions, TableSizingPolicy, TreeNodeToken, Ui};
use ui_kit::widgets::scaled;

use super::scalar::pick_text;
use super::{Drawn, Kind, RenderContext, as_strs, draw_value, form_types, help, with_fade};
use crate::schema_form::{child, default_value, field_kind, is_formkey, label_of, map_value_node, preview, py_str, rename_key, required, simplify, summary, tuple_items};

const SUMMARY_FIELDS: usize = 3;

fn key_names(n: &Value) -> Vec<String> {
    n.get("x-key").and_then(Value::as_array).into_iter().flatten().filter_map(|k| k.as_str().map(str::to_owned)).collect()
}

fn header<'u>(ui: &'u Ui, label: &str, fallback: &str, count: usize, n: &Value, suffix: &str) -> Option<TreeNodeToken<'u>> {
    let shown = if label.is_empty() { fallback } else { label };
    let node = ui.tree_node_config(format!("{shown} ({count})###{suffix}")).default_open(true).push();
    help(ui, n);
    node
}

pub(super) fn object(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let cx = ctx.cx;
    let none = Map::new();
    let current = value.as_object().unwrap_or(&none);
    let _open = if label.is_empty() {
        None
    } else {
        let node = ui.tree_node_config(label).default_open(true).push();
        help(ui, n);
        Some(node?)
    };
    let required = required(n);
    let mut out = current.clone();
    let mut changed = false;
    for (name, node) in n.get("properties").and_then(Value::as_object).into_iter().flatten().filter(|(name, _)| *name != "remove") {
        let child_node = child(cx, n, node);
        let present = current.contains_key(name);
        let shown = current.get(name).cloned().unwrap_or_else(|| default_value(cx, &child_node, &[]));
        let faded = !present && !required.contains(name);
        let drawn = with_fade(ui, faded, || draw_value(ui, &label_of(name, &child_node), &child_node, &shown, ctx, &format!("{path}.{name}")));
        if let Some(new) = drawn {
            out.insert(name.clone(), new);
            changed = true;
        } else if present && !required.contains(name) && !ctx.read_only {
            ui.same_line();
            if ui.small_button(format!("unset##{name}")) {
                out.shift_remove(name);
                changed = true;
            }
        }
    }
    changed.then(|| Value::Object(out))
}

/// Scalar and form-key lists: one inline editor per item.
#[allow(clippy::needless_range_loop)] // items are replaced by index while ctx is borrowed
pub(super) fn list(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let cx = ctx.cx;
    let item_node = child(cx, n, &n["items"]);
    let mut out = value.as_array().cloned().unwrap_or_default();
    let mut changed = false;
    if let Some(landed) = ctx.picker.take(&format!("{path}+")).filter(|l| !l.is_empty()) {
        out.push(Value::String(landed));
        changed = true;
    }
    let Some(_open) = header(ui, label, "Items", out.len(), n, "list") else { return changed.then(|| Value::Array(out)) };
    let mut removed = None;
    for index in 0..out.len() {
        let _id = ui.push_id(index as i32);
        if let Some(new) = draw_value(ui, "", &item_node, &out[index], ctx, &format!("{path}[{index}]")) {
            out[index] = new;
            changed = true;
        }
        ui.same_line();
        if ui.small_button("x") {
            removed = Some(index);
        }
    }
    if let Some(index) = removed {
        out.remove(index);
        changed = true;
    }
    if ui.small_button("+ Add") {
        if Kind::of(&field_kind(cx, &item_node)) == Kind::FormKey {
            ctx.picker.request(&format!("{path}+"), &as_strs(&form_types(item_node.get("x-form-type"))), "");
        } else {
            out.push(default_value(cx, &item_node, &[]));
            changed = true;
        }
    }
    changed.then(|| Value::Array(out))
}

/// Object (and other non-scalar) lists: one collapsible row per item, with reorder and delete.
#[allow(clippy::needless_range_loop)]
pub(super) fn rows(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let cx = ctx.cx;
    let item_node = child(cx, n, &n["items"]);
    let mut out = value.as_array().cloned().unwrap_or_default();
    let mut changed = false;
    let _open = header(ui, label, "Items", out.len(), n, "list")?;
    let mut removed = None;
    for index in 0..out.len() {
        let _id = ui.push_id(index as i32);
        if ui.small_button("^") && index > 0 {
            out.swap(index - 1, index);
            changed = true;
        }
        ui.same_line();
        if ui.small_button("v") && index + 1 < out.len() {
            out.swap(index, index + 1);
            changed = true;
        }
        ui.same_line();
        if ui.small_button("x") {
            removed = Some(index);
        }
        ui.same_line();
        let text = if out[index].is_object() { summary(cx, &item_node, &out[index], SUMMARY_FIELDS) } else { preview(&out[index]) };
        if let Some(_row) = ui.tree_node(format!("{}. {}###row", index + 1, if text.is_empty() { "(empty)" } else { &text }))
            && let Some(new) = draw_value(ui, "", &item_node, &out[index], ctx, &format!("{path}[{index}]"))
        {
            out[index] = new;
            changed = true;
        }
    }
    if let Some(index) = removed {
        out.remove(index);
        changed = true;
    }
    if ui.small_button("+ Add") {
        out.push(default_value(cx, &item_node, &key_names(n)));
        changed = true;
    }
    changed.then(|| Value::Array(out))
}

fn column_name(columns: &[Value], index: usize, item: &Value) -> String {
    columns.get(index).map(py_str).or_else(|| item.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned)).unwrap_or_else(|| format!("#{}", index + 1))
}

fn columns_of(n: &Value) -> Vec<Value> {
    n.get("x-columns").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn padded(cells: &[Value], cx: crate::schema_form::Ctx, items: &[Value]) -> Vec<Value> {
    let mut out = cells.to_vec();
    out.extend(items.iter().skip(cells.len()).map(|item| default_value(cx, item, &[])));
    out
}

pub(super) fn tuple(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let cx = ctx.cx;
    let items = tuple_items(cx, n).unwrap_or_default();
    let current = padded(value.as_array().map_or(&[], Vec::as_slice), cx, &items);
    let columns = columns_of(n);
    let mut out = current.clone();
    let mut changed = false;
    if !label.is_empty() {
        ui.text(label);
        help(ui, n);
        ui.indent();
    }
    for (index, item) in items.iter().enumerate() {
        if let Some(new) = draw_value(ui, &column_name(&columns, index, item), item, &current[index], ctx, &format!("{path}[{index}]")) {
            out[index] = new;
            changed = true;
        }
    }
    if !label.is_empty() {
        ui.unindent();
    }
    changed.then(|| Value::Array(out))
}

#[allow(clippy::needless_range_loop)]
pub(super) fn tuple_list(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let cx = ctx.cx;
    let row_node = child(cx, n, &n["items"]);
    let items = tuple_items(cx, &row_node).unwrap_or_default();
    let mut columns = columns_of(n);
    if columns.is_empty() {
        columns = columns_of(&row_node);
    }
    let mut out = value.as_array().cloned().unwrap_or_default();
    let mut changed = false;
    let _open = header(ui, label, "Rows", out.len(), n, "table")?;
    let options = TableOptions::new().flags(TableFlags::BORDERS_INNER_H | TableFlags::ROW_BG | TableFlags::RESIZABLE).sizing_policy(TableSizingPolicy::StretchSame);
    if !out.is_empty()
        && let Some(_table) = ui.begin_table_with_flags("##tuples", items.len() + 1, options)
    {
        for (index, item) in items.iter().enumerate() {
            ui.table_setup_column_stretch_weight(column_name(&columns, index, item), TableColumnFlags::NONE, 1.0);
        }
        ui.table_setup_column_fixed_width("##remove", TableColumnFlags::NONE, scaled(ui, 28.0));
        ui.table_headers_row();
        let mut removed = None;
        for row in 0..out.len() {
            ui.table_next_row();
            let mut cells = padded(out[row].as_array().map_or(&[], Vec::as_slice), cx, &items);
            for (index, item) in items.iter().enumerate() {
                ui.table_next_column();
                let _id = ui.push_id((row * 64 + index) as i32);
                if let Some(new) = draw_value(ui, "", item, &cells[index], ctx, &format!("{path}[{row}][{index}]")) {
                    cells[index] = new;
                    out[row] = Value::Array(cells.clone());
                    changed = true;
                }
            }
            ui.table_next_column();
            let _id = ui.push_id((row * 64 + 63) as i32);
            if ui.small_button("x") {
                removed = Some(row);
            }
        }
        if let Some(row) = removed {
            out.remove(row);
            changed = true;
        }
    }
    if ui.small_button("+ Add row") {
        out.push(default_value(cx, &row_node, &[]));
        changed = true;
    }
    changed.then(|| Value::Array(out))
}

/// Editable key text; returns the new key when the author finishes editing to a free, non-empty one.
pub(super) fn key_input(ui: &Ui, ctx: &mut RenderContext, path: &str, key: &str, existing: &Map<String, Value>, width: f32) -> Option<String> {
    let slot = format!("{path}#rename:{key}");
    let mut text = ctx.state.drafts.get(&slot).cloned().unwrap_or_else(|| key.to_owned());
    ui.set_next_item_width(width);
    ui.input_text("##key", &mut text).build();
    ctx.state.drafts.insert(slot.clone(), text.clone());
    if !ui.is_item_deactivated_after_edit() {
        return None;
    }
    ctx.state.drafts.remove(&slot);
    let new = text.trim();
    (!new.is_empty() && new != key && !existing.contains_key(new)).then(|| new.to_owned())
}

pub(super) fn map(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let cx = ctx.cx;
    let value_node = map_value_node(cx, n);
    let value_is_scalar = Kind::of(&field_kind(cx, &value_node)).is_scalar();
    let key_node = simplify(cx, n.get("propertyNames").unwrap_or(&json!({})));
    let key_form_spec = n.get("x-key-form-type").filter(|t| !t.is_null()).or_else(|| key_node.get("x-form-type"));
    let key_is_form = n.get("x-key-form-type").is_some_and(|t| !t.is_null()) || is_formkey(&key_node);
    let key_types = form_types(key_form_spec);
    let key_options = key_node.get("enum").and_then(Value::as_array).cloned();
    let key_title = n.get("x-key-title").map_or_else(|| "Name".to_owned(), py_str);
    let mut out = value.as_object().cloned().unwrap_or_default();
    let mut changed = false;
    let add = |out: &mut Map<String, Value>, key: &str| -> bool {
        let fresh = !key.is_empty() && !out.contains_key(key);
        if fresh {
            out.insert(key.to_owned(), default_value(cx, &value_node, &[]));
        }
        fresh
    };

    if let Some(landed) = ctx.picker.take(&format!("{path}+")).filter(|l| !l.is_empty()) {
        changed = add(&mut out, &landed);
    }
    let Some(_open) = header(ui, label, "Entries", out.len(), n, "map") else { return changed.then(|| Value::Object(out)) };
    if !out.is_empty() {
        ui.text_disabled(format!("{key_title}  ->  value"));
    }
    for key in out.keys().cloned().collect::<Vec<_>>() {
        let _id = ui.push_id(key.as_str());
        if ui.small_button("x") {
            out.shift_remove(&key);
            changed = true;
            continue;
        }
        ui.same_line();
        let mut new_key = None;
        if key_is_form {
            new_key = ctx.picker.take(&format!("{path}~{key}")).filter(|picked| !picked.is_empty() && !out.contains_key(picked));
            if ui.button(format!("{}##key", pick_text(&key, ctx).replace(" (unresolved)", ""))) {
                ctx.picker.request(&format!("{path}~{key}"), &as_strs(&key_types), &key);
            }
        } else if key_options.is_some() {
            ui.text(&key);
        } else {
            new_key = key_input(ui, ctx, path, &key, &out, scaled(ui, 220.0));
        }
        if let Some(new_key) = new_key {
            out = rename_key(&out, &key, &new_key);
            changed = true;
            break;
        }
        let shown = out[&key].clone();
        if value_is_scalar {
            ui.same_line();
        } else {
            ui.indent();
        }
        let drawn = draw_value(ui, "", &value_node, &shown, ctx, &format!("{path}.{key}"));
        if !value_is_scalar {
            ui.unindent();
        }
        if let Some(new) = drawn {
            out.insert(key.clone(), new);
            changed = true;
        }
    }
    if key_is_form {
        if ui.small_button(format!("+ Add {}", key_title.to_lowercase())) {
            ctx.picker.request(&format!("{path}+"), &as_strs(&key_types), "");
        }
    } else if let Some(options) = key_options {
        let free: Vec<String> = options.iter().map(py_str).filter(|o| !out.contains_key(o)).collect();
        if !free.is_empty() {
            let slot = format!("{path}#choice");
            let mut choice = ctx.state.choices.get(&slot).copied().unwrap_or(0) % free.len();
            ui.set_next_item_width(scaled(ui, 240.0));
            ui.combo_simple_string("##newkey", &mut choice, &free);
            ctx.state.choices.insert(slot, choice);
            ui.same_line();
            if ui.small_button("+ Add") {
                changed = add(&mut out, &free[choice]) || changed;
            }
        }
    } else {
        let slot = format!("{path}#k");
        let mut text = ctx.state.drafts.get(&slot).cloned().unwrap_or_default();
        ui.set_next_item_width(scaled(ui, 240.0));
        ui.input_text("##newkey", &mut text).hint(format!("new {}", key_title.to_lowercase())).build();
        ctx.state.drafts.insert(slot.clone(), text.clone());
        ui.same_line();
        if ui.small_button("+ Add") && add(&mut out, text.trim()) {
            ctx.state.drafts.insert(slot, String::new());
            changed = true;
        }
    }
    changed.then(|| Value::Object(out))
}
