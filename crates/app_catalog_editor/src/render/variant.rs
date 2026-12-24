use serde_json::Value;
use ui_kit::dear_app::imgui::Ui;
use ui_kit::widgets::scaled;

use super::{Drawn, Kind, RenderContext, draw_value};
use crate::schema_form::{field_kind, variant_default, variant_index, variant_label, variants};

fn is_null_branch(branch: &Value) -> bool {
    branch.get("type") == Some(&serde_json::json!("null")) || branch.get("const") == Some(&serde_json::json!(""))
}

pub(super) fn variant(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let cx = ctx.cx;
    let branches = variants(cx, n);
    let labels: Vec<String> = branches.iter().map(|b| variant_label(cx, b)).collect();
    let index = variant_index(cx, &branches, value);
    if !label.is_empty() {
        ui.text(label);
        ui.same_line();
    }
    ui.set_next_item_width(scaled(ui, 150.0));
    let mut picked = index;
    if ui.combo_simple_string("##variant", &mut picked, &labels) && picked != index {
        return Some(variant_default(cx, &branches[picked]));
    }
    let branch = &branches[index];
    if is_null_branch(branch) {
        return None;
    }
    let branch_path = format!("{path}|{index}");
    if Kind::of(&field_kind(cx, branch)).is_scalar() {
        ui.same_line();
        return draw_value(ui, "", branch, value, ctx, &branch_path);
    }
    ui.indent();
    let drawn = draw_value(ui, "", branch, value, ctx, &branch_path);
    ui.unindent();
    drawn
}
