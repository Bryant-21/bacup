//! A value the schema does not describe gets the structured tree editor, never a JSON text box.

mod compound;
mod scalar;
mod tree;
mod variant;

use std::collections::HashMap;

use serde_json::Value;
use ui_kit::dear_app::imgui::{StyleVar, Ui};
use ui_kit::widgets::scaled;

use crate::asset_browser::AssetBrowser;
use crate::forms::FormSource;
use crate::picker::Picker;
use crate::schema_form::{Ctx, default_value, empty_value, field_kind, simplify};
use crate::widgets::conditions::{self, ConditionHost, ConditionState};
use crate::widgets::curve;

/// What a drawer returns: the new value when the author changed it.
pub type Drawn = Option<Value>;

type Empty = Option<Value>;

/// Edit buffers that must outlive a frame (half-typed keys, the pending combo choice, condition lists).
#[derive(Default)]
pub struct RenderState {
    drafts: HashMap<String, String>,
    choices: HashMap<String, usize>,
    conditions: HashMap<String, ConditionState>,
}

pub struct RenderContext<'a> {
    pub cx: Ctx<'a>,
    pub forms: Option<&'a dyn FormSource>,
    pub picker: &'a mut Picker,
    /// `None` leaves asset fields typeable but without a working Browse... button.
    pub assets: Option<&'a mut AssetBrowser>,
    pub section_keys: &'a dyn Fn(&str) -> Vec<String>,
    pub read_only: bool,
    pub state: &'a mut RenderState,
}

impl ConditionHost for RenderContext<'_> {
    fn describe(&self, key: &str) -> Option<String> {
        self.forms.and_then(|forms| forms.describe(key))
    }

    fn request_pick(&mut self, slot: &str, signatures: &[&str], current: &str) {
        self.picker.request(slot, signatures, current);
    }

    fn take_landed(&mut self, prefix: &str) -> Vec<(String, String)> {
        self.picker.take_landed(prefix)
    }

    fn section_keys(&self, section: &str) -> Vec<String> {
        (self.section_keys)(section)
    }
}

/// `field_kind`'s answer as a closed set, so every kind needs a draw path (the `match` in `draw_kind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    String,
    Int,
    Number,
    Bool,
    Enum,
    FormKey,
    Ref,
    Asset,
    Flags,
    Object,
    ScalarList,
    FormKeyList,
    ObjectList,
    List,
    Tuple,
    TupleList,
    Map,
    Variant,
    Tree,
    Widget(String),
}

impl Kind {
    pub fn of(kind: &str) -> Self {
        match kind {
            "string" => Self::String,
            "int" => Self::Int,
            "number" => Self::Number,
            "bool" => Self::Bool,
            "enum" => Self::Enum,
            "formkey" => Self::FormKey,
            "ref" => Self::Ref,
            "asset" => Self::Asset,
            "flags" => Self::Flags,
            "object" => Self::Object,
            "scalar_list" => Self::ScalarList,
            "formkey_list" => Self::FormKeyList,
            "object_list" => Self::ObjectList,
            "list" => Self::List,
            "tuple" => Self::Tuple,
            "tuple_list" => Self::TupleList,
            "map" => Self::Map,
            "variant" => Self::Variant,
            other => other.strip_prefix("widget:").map_or(Self::Tree, |name| Self::Widget(name.to_owned())),
        }
    }

    pub(crate) fn is_scalar(&self) -> bool {
        matches!(self, Self::String | Self::Int | Self::Number | Self::Bool | Self::Enum | Self::FormKey | Self::Ref | Self::Asset | Self::Flags)
    }

    fn shows_inline_help(&self) -> bool {
        self.is_scalar() || matches!(self, Self::Variant | Self::Tuple)
    }
}

pub type WidgetDraw = fn(&Ui, &str, &Value, &Value, &mut RenderContext, &str) -> Drawn;

/// `x-widget` name -> draw.
pub const REGISTRY: [(&str, WidgetDraw); 2] = [("conditions", conditions_widget), ("curve", curve_widget)];

pub fn widget(name: &str) -> Option<WidgetDraw> {
    REGISTRY.iter().find(|(known, _)| *known == name).map(|&(_, draw)| draw)
}

fn conditions_widget(ui: &Ui, label: &str, _node: &Value, value: &Value, ctx: &mut RenderContext, path: &str) -> Drawn {
    let mut state = ctx.state.conditions.remove(path).unwrap_or_default();
    let drawn = conditions::draw(ui, label, value, ctx, &mut state, path);
    ctx.state.conditions.insert(path.to_owned(), state);
    drawn
}

fn curve_widget(ui: &Ui, label: &str, node: &Value, value: &Value, _ctx: &mut RenderContext, _path: &str) -> Drawn {
    curve::draw(ui, label, node, value)
}

pub(crate) fn help(ui: &Ui, n: &Value) {
    let Some(text) = n.get("description").and_then(Value::as_str).filter(|t| !t.is_empty()) else { return };
    ui.same_line();
    ui.text_disabled("(?)");
    if ui.is_item_hovered() {
        ui.tooltip(|| {
            let _wrap = ui.push_text_wrap_pos(scaled(ui, 32.0 * 16.0));
            ui.text(text);
        });
    }
}

/// Labels an input; an empty label becomes a hidden one.
pub(crate) fn input_label(label: &str) -> &str {
    if label.is_empty() { "##v" } else { label }
}

pub fn draw_value(ui: &Ui, label: &str, node: &Value, value: &Value, ctx: &mut RenderContext, id_path: &str) -> Drawn {
    let cx = ctx.cx;
    let n = simplify(cx, node);
    let kind = Kind::of(&field_kind(cx, node));
    let empty = empty_value(cx, node);
    let _id = ui.push_id(if !id_path.is_empty() { id_path } else if !label.is_empty() { label } else { "root" });
    let _disabled = ui.begin_disabled_with_cond(ctx.read_only);
    let nullable = matches!(empty, Some(Value::Null)) && !matches!(kind, Kind::FormKey | Kind::Ref | Kind::Enum | Kind::Variant | Kind::Widget(_));
    let drawn = if nullable { draw_nullable(ui, label, node, &n, value, ctx, id_path, &kind) } else { draw_kind(ui, label, &n, value, ctx, id_path, &kind, &empty) };
    if kind.shows_inline_help() && !value.is_null() {
        help(ui, &n);
    }
    drawn
}

#[allow(clippy::too_many_arguments)]
fn draw_kind(ui: &Ui, label: &str, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str, kind: &Kind, empty: &Empty) -> Drawn {
    match kind {
        Kind::Widget(name) => match widget(name) {
            Some(draw) => draw(ui, label, n, value, ctx, path),
            None => tree::tree(ui, label, n, value, ctx, path),
        },
        Kind::String => scalar::string(ui, label, value),
        Kind::Int => scalar::int(ui, label, n, value),
        Kind::Number => scalar::number(ui, label, n, value),
        Kind::Bool => scalar::boolean(ui, label, value),
        Kind::Flags => scalar::flags(ui, label, n, value),
        Kind::Enum => scalar::enumeration(ui, label, n, value),
        Kind::FormKey => scalar::formkey(ui, label, n, value, ctx, path, empty),
        Kind::Asset => scalar::asset(ui, label, n, value, ctx, path),
        Kind::Ref => scalar::reference(ui, label, n, value, ctx, path, empty),
        Kind::Object => compound::object(ui, label, n, value, ctx, path),
        Kind::ScalarList | Kind::FormKeyList => compound::list(ui, label, n, value, ctx, path),
        Kind::ObjectList | Kind::List => compound::rows(ui, label, n, value, ctx, path),
        Kind::Tuple => compound::tuple(ui, label, n, value, ctx, path),
        Kind::TupleList => compound::tuple_list(ui, label, n, value, ctx, path),
        Kind::Map => compound::map(ui, label, n, value, ctx, path),
        Kind::Variant => variant::variant(ui, label, n, value, ctx, path),
        Kind::Tree => tree::tree(ui, label, n, value, ctx, path),
    }
}

/// A field that may be absent (null): a checkbox turns it on with a default or off to null.
#[allow(clippy::too_many_arguments)]
fn draw_nullable(ui: &Ui, label: &str, node: &Value, n: &Value, value: &Value, ctx: &mut RenderContext, path: &str, kind: &Kind) -> Drawn {
    let mut has = !value.is_null();
    let toggled = ui.checkbox("##has", &mut has);
    ui.same_line();
    if toggled {
        return Some(if has { default_value(ctx.cx, node, &[]) } else { Value::Null });
    }
    if value.is_null() {
        ui.text_disabled(if label.is_empty() { "(not set)".to_owned() } else { format!("{label}: (not set)") });
        help(ui, n);
        return None;
    }
    draw_kind(ui, label, n, value, ctx, path, kind, &None)
}

/// Runs `draw` dimmed when `faded` (an optional field the entry does not have yet).
pub(crate) fn with_fade<R>(ui: &Ui, faded: bool, draw: impl FnOnce() -> R) -> R {
    let _alpha = faded.then(|| ui.push_style_var(StyleVar::Alpha(0.55)));
    draw()
}

/// Signatures named by an `x-form-type` / `x-key-form-type` value (a list, or one name).
pub(crate) fn form_types(spec: Option<&Value>) -> Vec<String> {
    match spec {
        Some(Value::Array(types)) => types.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect(),
        Some(Value::String(one)) => vec![one.clone()],
        _ => Vec::new(),
    }
}

pub(crate) fn as_strs(items: &[String]) -> Vec<&str> {
    items.iter().map(String::as_str).collect()
}
