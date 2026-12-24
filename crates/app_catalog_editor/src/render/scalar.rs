use serde_json::{Value, json};
use ui_kit::dear_app::imgui::Ui;
use ui_kit::widgets::scaled;

use super::{Drawn, Empty, RenderContext, as_strs, form_types, input_label};
use crate::asset_browser::BrowseConfig;
use crate::assets::to_stored_path;
use crate::schema_form::{bounds, flag_bits, py_str, toggle_flag};

const SLIDER_SPAN: f64 = 1_000_000.0;

pub(super) fn string(ui: &Ui, label: &str, value: &Value) -> Drawn {
    ui.set_next_item_width(if label.is_empty() { -1.0 } else { -scaled(ui, 160.0) });
    let mut text = value.as_str().unwrap_or("").to_owned();
    ui.input_text(input_label(label), &mut text).build().then(|| Value::String(text))
}

fn limit(bound: &Option<Value>) -> Option<f64> {
    bound.as_ref().and_then(Value::as_f64)
}

fn to_i32(number: i64) -> i32 {
    number.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub(super) fn int(ui: &Ui, label: &str, n: &Value, value: &Value) -> Drawn {
    let current = value.as_i64().or_else(|| value.as_f64().map(|f| f as i64)).unwrap_or(0);
    let (low, high) = bounds(n);
    let (low, high) = (limit(&low).map(|l| l as i64), limit(&high).map(|h| h as i64));
    if let (Some(low), Some(high)) = (low, high)
        && (high - low) as f64 <= SLIDER_SPAN
    {
        ui.set_next_item_width(scaled(ui, 240.0));
        let mut number = to_i32(current.clamp(low, high));
        return ui.slider_i32(input_label(label), &mut number, to_i32(low), to_i32(high)).then(|| json!(number));
    }
    ui.set_next_item_width(scaled(ui, 160.0));
    let mut number = to_i32(current);
    if !ui.input_int(input_label(label), &mut number) {
        return None;
    }
    let mut number = i64::from(number);
    if let Some(low) = low {
        number = number.max(low);
    }
    if let Some(high) = high {
        number = number.min(high);
    }
    Some(json!(number))
}

pub(super) fn number(ui: &Ui, label: &str, n: &Value, value: &Value) -> Drawn {
    let current = value.as_f64().unwrap_or(0.0);
    let (low, high) = bounds(n);
    let (low, high) = (limit(&low), limit(&high));
    if let (Some(low), Some(high)) = (low, high) {
        ui.set_next_item_width(scaled(ui, 240.0));
        let mut number = current.clamp(low, high) as f32;
        let slider = ui.slider_config(input_label(label), low as f32, high as f32).try_display_format("%.3f").expect("valid format");
        // The shortest f32 text, so 0.3 is stored as 0.3 and not 0.30000001192092896.
        return slider.build(&mut number).then(|| json!(number.to_string().parse::<f64>().unwrap_or(f64::from(number))));
    }
    ui.set_next_item_width(scaled(ui, 160.0));
    let mut number = current;
    let input = ui.input_double_config(input_label(label)).step(0.0).step_fast(0.0).try_display_format("%g").expect("valid format");
    if !input.build(&mut number) {
        return None;
    }
    if let Some(low) = low {
        number = number.max(low);
    }
    if let Some(high) = high {
        number = number.min(high);
    }
    Some(json!(number))
}

pub(super) fn boolean(ui: &Ui, label: &str, value: &Value) -> Drawn {
    let mut flag = value.as_bool().unwrap_or(false);
    ui.checkbox(input_label(label), &mut flag).then(|| json!(flag))
}

pub(super) fn flags(ui: &Ui, label: &str, n: &Value, value: &Value) -> Drawn {
    let current = value.as_i64().unwrap_or(0);
    let mut out = current;
    let mut changed = false;
    ui.text(if label.is_empty() { format!("= {current}") } else { format!("{label}  = {current}") });
    ui.indent();
    for (bit, text) in flag_bits(n) {
        let mut on = current & bit == bit;
        if ui.checkbox(format!("{text}##bit{bit}"), &mut on) {
            out = toggle_flag(out, bit, on);
            changed = true;
        }
    }
    ui.unindent();
    changed.then(|| json!(out))
}

pub(super) fn enumeration(ui: &Ui, label: &str, n: &Value, value: &Value) -> Drawn {
    let Some(options) = n.get("enum").and_then(Value::as_array) else {
        let constant = n.get("const").map(py_str).unwrap_or_default();
        ui.text_disabled(if label.is_empty() { constant } else { format!("{label}: {constant}") });
        return None;
    };
    let labels = n.get("x-enum-labels");
    let shown: Vec<String> = options
        .iter()
        .map(|option| labels.and_then(|l| l.get(py_str(option))).map_or_else(|| py_str(option), py_str))
        .collect();
    let mut index = options.iter().position(|o| o == value).map_or(-1, |i| i as i32);
    ui.set_next_item_width(scaled(ui, 200.0));
    if ui.combo_simple_string_i32(input_label(label), &mut index, &shown) { options.get(usize::try_from(index).ok()?).cloned() } else { None }
}

/// The picker button's caption: the record's name, `(none)` or the key marked unresolved.
pub(super) fn pick_text(value: &str, ctx: &RenderContext) -> String {
    if value.is_empty() {
        return "(none)".to_owned();
    }
    match ctx.forms.and_then(|forms| forms.describe(value)) {
        Some(described) => described.split(" [").next().unwrap_or("").to_owned(),
        None => format!("{value} (unresolved)"),
    }
}

pub(super) fn formkey(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str, empty: &Empty) -> Drawn {
    let cleared = || empty.clone().unwrap_or_else(|| json!(""));
    let mut new = None;
    if let Some(landed) = ctx.picker.take(path) {
        new = Some(if landed.is_empty() { cleared() } else { Value::String(landed) });
    }
    let shown = new.as_ref().unwrap_or(value).as_str().unwrap_or("").to_owned();
    let prefix = if label.is_empty() { String::new() } else { format!("{label}: ") };
    if ui.button(format!("{prefix}{}##pick", pick_text(&shown, ctx))) {
        ctx.picker.request(path, &as_strs(&form_types(n.get("x-form-type"))), &shown);
    }
    if !shown.is_empty() {
        if let Some(forms) = ctx.forms {
            ui.set_item_tooltip(forms.describe(&shown).unwrap_or_else(|| shown.clone()));
        }
        ui.same_line();
        if ui.small_button("x##clear") {
            new = Some(cleared());
        }
    }
    new
}

pub(super) fn asset(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let config = n.get("x-asset").filter(|c| c.is_object()).cloned().unwrap_or_else(|| json!({}));
    let browse_config = BrowseConfig::from_json(&config);
    let mut new = None;
    if let Some(landed) = ctx.assets.as_mut().and_then(|assets| assets.take(path)) {
        new = Some(Value::String(to_stored_path(&landed, &browse_config.root, browse_config.strip_root)));
    }
    let mut text = new.as_ref().unwrap_or(value).as_str().unwrap_or("").to_owned();
    let style = ui.clone_style();
    let spacing = style.item_spacing()[0];
    let browse = ui.calc_text_size("Browse...")[0] + style.frame_padding()[0] * 2.0;
    let label_width = if label.is_empty() { 0.0 } else { ui.calc_text_size(label)[0] + spacing };
    ui.set_next_item_width(-(browse + spacing + label_width));
    if ui.input_text("##asset", &mut text).build() {
        new = Some(Value::String(text.clone()));
    }
    ui.same_line();
    let _disabled = ui.begin_disabled_with_cond(ctx.assets.is_none());
    if ui.button("Browse...##asset")
        && let Some(assets) = ctx.assets.as_mut()
    {
        assets.request(path, browse_config, &text);
    }
    drop(_disabled);
    if !label.is_empty() {
        ui.same_line();
        ui.text(label);
    }
    new
}

pub(super) fn reference(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str, empty: &Empty) -> Drawn {
    let mut options = (ctx.section_keys)(&n.get("x-ref").map(py_str).unwrap_or_default());
    if options.is_empty() {
        return if n.get("x-form-type").is_some_and(|t| !t.is_null()) { formkey(ui, label, n, value, ctx, path, empty) } else { string(ui, label, value) };
    }
    let current = value.as_str().unwrap_or("");
    if !current.is_empty() && !options.iter().any(|o| o == current) {
        options.push(current.to_owned());
    }
    let mut index = options.iter().position(|o| o == current).map_or(-1, |i| i as i32);
    ui.set_next_item_width(scaled(ui, 300.0));
    if ui.combo_simple_string_i32(input_label(label), &mut index, &options) { options.get(usize::try_from(index).ok()?).map(|o| json!(o)) } else { None }
}
