//! Configure Features: the in-game TALES CONFIG settings, chosen before install. Edits stay pending in the project's
//! `tales_config_edits` setting (as `Section/key` values) until the next companion deploy writes them into the installed TOML.

mod editor;
mod keys;

use std::collections::{BTreeMap, HashMap};

use bacup_driver::RunRequest;
use bacup_driver::real_driver::companions::companion_source;
use bacup_driver::model::split_mods::{self, SPLIT_MODS};
use bacup_driver::model::tales_config::{self as tc, Schema, Setting};
use dear_app::imgui::{
    ColorDisplayMode, ColorPickerMode, Condition, MouseButton, TableColumnFlags, TableOptions, TableSizingPolicy, Ui,
};
use serde_json::json;
use ui_kit::widgets::{action_button, navigation_item, scaled, section, semantic_color, toggle};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use editor::{Editor, groups};

const POPUP: &str = "Configure Features##tales_config";
const CONTROL_WIDTH: f32 = 280.0;
const EDITS_KEY: &str = "tales_config_edits";
const ICON_RESET: &str = "\u{f2ea}";
const ICON_SEARCH: &str = "\u{f002}";
const COLOR_PRESETS: [(&str, u32); 6] = [
    ("FO76 Quick-Boy blue", 0x7BAAD9),
    ("FO76 Pip-Boy blue", 0x1A80FF),
    ("FO4 Pip-Boy green", 0x12FF15),
    ("Amber", 0xFFB542),
    ("White", 0xDBEBFF),
    ("Red", 0xFF4F4F),
];

#[derive(Clone, Debug)]
enum Draft {
    Number(f32),
    Text(String),
    Color(u32),
}

/// What the player is doing right now; kept apart from the [`Editor`] so rows can borrow both.
#[derive(Clone, Debug, Default)]
struct View {
    page: usize,
    search: String,
    capturing: Option<String>,
    drafts: HashMap<String, Draft>,
    dirty: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TalesConfigState {
    pub request: RunRequest,
    /// Read once on the first frame (never per frame); `Err` is the text shown instead of the settings.
    editor: Option<Result<Editor, String>>,
    /// Fusion HUD's and the installed standalone B21 mods' settings, listed after Tales' pages; empty until loaded.
    extras: Vec<Extra>,
    view: View,
}

/// Another mod's settings in the dialog: its edits share the project's map under `prefix`.
#[derive(Clone, Debug)]
struct Extra {
    prefix: String,
    schema: Schema,
    editor: Editor,
}

impl Extra {
    fn fusion_hud(deployed: Option<&str>, edits: &BTreeMap<String, String>) -> Self {
        Self {
            prefix: tc::FUSION_HUD_EDIT_PREFIX.to_owned(),
            schema: tc::load_fusion_hud_schema().clone(),
            editor: Editor::open_fusion_hud(deployed, edits),
        }
    }
}

impl TalesConfigState {
    pub fn new(request: RunRequest) -> Self {
        Self { request, ..Self::default() }
    }

    fn with_editor(editor: Result<Editor, String>) -> Self {
        Self { editor: Some(editor), ..Self::default() }
    }
}

fn load(cx: &Cx, request: &RunRequest) -> (Result<Editor, String>, Vec<Extra>) {
    let edits = &request.tales_config_edits;
    match cx.services.tales_ini(request) {
        Ok(ini) => {
            let mut extras = Vec::new();
            if let Some((template, deployed)) = &ini.framework {
                let schema = split_mods::framework_schema(template, &ini.start_mods);
                let prefix = split_mods::edit_prefix(split_mods::FRAMEWORK);
                let editor = Editor::open_prefixed(&schema, template, deployed.as_deref(), edits, &prefix);
                extras.push(Extra { prefix, schema, editor });
            }
            if let Some((template, deployed)) = &ini.papyrus {
                let schema = split_mods::schema_from_toml(split_mods::PAPYRUS_PAGE, template);
                let prefix = split_mods::edit_prefix(split_mods::PAPYRUS);
                let editor = Editor::open_prefixed(&schema, template, deployed.as_deref(), edits, &prefix);
                extras.push(Extra { prefix, schema, editor });
            }
            extras.push(Extra::fusion_hud(ini.fusion_hud_text.as_deref(), edits));
            for (name, template, deployed) in &ini.split_mods {
                let Some(module) = SPLIT_MODS.iter().find(|module| module.name == name.as_str()) else { continue };
                if !split_mods::installs(module, &request.excluded_mods, companion_source(request.pair).unwrap_or_default()) {
                    continue;
                }
                let schema = split_mods::schema_from_toml(module.label, template);
                let prefix = split_mods::edit_prefix(name);
                let editor = Editor::open_prefixed(&schema, template, deployed.as_deref(), edits, &prefix);
                extras.push(Extra { prefix, schema, editor });
            }
            (Ok(Editor::open(tc::load_schema(), ini.text.as_deref(), edits)), extras)
        }
        Err(error) => (Err(format!("Tales settings could not be loaded: {error}")), Vec::new()),
    }
}

fn persist(cx: &mut Cx, edits: &BTreeMap<String, String>) {
    cx.store.panel_set(cx.settings, cx.project, EDITS_KEY, json!(edits));
    if let Err(error) = cx.store.save(cx.settings) {
        eprintln!("cannot save Tales Config edits: {error}");
    }
}

pub fn draw(ui: &Ui, cx: &mut Cx, state: &mut TalesConfigState) -> DialogResult {
    if state.editor.is_none() {
        let (editor, extras) = load(cx, &state.request);
        state.editor = Some(editor);
        state.extras = extras;
    }
    ui.open_popup(POPUP);
    unsafe {
        dear_app::imgui::sys::igSetNextWindowSize([scaled(ui, 1040.0), scaled(ui, 720.0)].into(), Condition::Appearing as i32);
    }
    let Some(_popup) = ui.begin_modal_popup_config(POPUP).begin() else {
        return DialogResult::Closed;
    };
    let TalesConfigState { editor, extras, view, .. } = state;
    let footer = 2.0 * ui.text_line_height_with_spacing() + scaled(ui, 20.0);
    let body_height = ui.content_region_avail()[1] - footer;
    let mut editor = editor.as_mut().expect("loaded above").as_mut();
    match &mut editor {
        Err(message) => ui.text_colored(semantic_color(ui, "error"), message.as_str()),
        Ok(editor) => {
            let mut sets = vec![(tc::load_schema(), &mut **editor)];
            sets.extend(extras.iter_mut().map(|extra| (&extra.schema, &mut extra.editor)));
            draw_body(ui, &mut sets, view, body_height);
        }
    }
    let editor = editor.ok();
    if view.dirty {
        view.dirty = false;
        if let Some(editor) = &editor {
            persist(cx, &merged_edits(editor, extras));
        }
    }
    let outcome = draw_footer(ui, editor, extras, view);
    if outcome == FooterOutcome::Discard {
        persist(cx, &BTreeMap::new());
    }
    if outcome == FooterOutcome::Stay {
        return DialogResult::Open;
    }
    ui.close_current_popup();
    DialogResult::Closed
}

fn merged_edits(tales: &Editor, extras: &[Extra]) -> BTreeMap<String, String> {
    let mut edits = tales.edits.clone();
    for extra in extras {
        for (id, value) in &extra.editor.edits {
            edits.insert(format!("{}{id}", extra.prefix), value.clone());
        }
    }
    edits
}

type SettingSets<'a> = [(&'a Schema, &'a mut Editor)];

fn draw_body(ui: &Ui, sets: &mut SettingSets, view: &mut View, height: f32) {
    ui.child_window("##tc_pages").size([scaled(ui, 210.0), height]).build(ui, || {
        ui.set_next_item_width(-1.0);
        if ui.input_text("##tc_search", &mut view.search).hint(format!("{ICON_SEARCH}  Search settings")).build() {
            view.capturing = None;
        }
        ui.dummy([0.0, scaled(ui, 4.0)]);
        let searching = !view.search.trim().is_empty();
        let titles = sets.iter().flat_map(|(schema, _)| &schema.pages);
        for (index, page) in titles.enumerate() {
            if navigation_item(ui, &format!("tc_page{index}"), &page.title, !searching && index == view.page, &page.icon) {
                view.page = index;
                view.capturing = None;
                view.search.clear();
            }
        }
    });
    ui.same_line_with_spacing(0.0, scaled(ui, 14.0));
    ui.child_window("##tc_content").size([0.0, height]).build(ui, || {
        let mut first_page = 0;
        let mut any = false;
        for (schema, editor) in sets.iter_mut() {
            let page = view.page.wrapping_sub(first_page);
            first_page += schema.pages.len();
            if view.search.trim().is_empty() && page >= schema.pages.len() {
                continue;
            }
            for group in groups(schema, page, &view.search) {
                any = true;
                section(ui, &format!("##tc_group_{}", group.title), &group.title, || draw_rows(ui, &group.settings, editor, view));
                ui.spacing();
            }
        }
        if !any && !view.search.trim().is_empty() {
            ui.text_disabled(format!("No settings match \"{}\".", view.search.trim()));
        }
    });
}

fn draw_rows(ui: &Ui, settings: &[&Setting], editor: &mut Editor, view: &mut View) {
    let options = TableOptions::new().sizing_policy(TableSizingPolicy::StretchProp);
    let Some(_table) = ui.begin_table_with_flags("##rows", 3, options) else { return };
    ui.table_setup_column_stretch_weight("label", TableColumnFlags::NONE, 1.0);
    ui.table_setup_column_fixed_width("control", TableColumnFlags::NONE, scaled(ui, CONTROL_WIDTH));
    ui.table_setup_column_fixed_width("reset", TableColumnFlags::NONE, ui.frame_height());
    for setting in settings {
        draw_row(ui, setting, editor, view);
    }
}

fn draw_row(ui: &Ui, setting: &Setting, editor: &mut Editor, view: &mut View) {
    let _id = ui.push_id(setting.id().as_str());
    ui.table_next_row();
    ui.table_set_column_index(0);
    ui.align_text_to_frame_padding();
    ui.text(&setting.label);
    if !setting.help.is_empty() {
        let _wrap = ui.push_text_wrap_pos(ui.cursor_pos()[0] + ui.content_region_avail()[0] - scaled(ui, 16.0));
        ui.text_disabled(&setting.help);
    }
    ui.dummy([0.0, scaled(ui, 4.0)]);
    ui.table_set_column_index(1);
    ui.set_next_item_width(-1.0);
    draw_control(ui, setting, editor, view);
    ui.table_set_column_index(2);
    if !tc::is_default(editor.config(), setting) {
        let side = ui.frame_height();
        if ui.button_with_size(format!("{ICON_RESET}##reset"), [side, side]) {
            view.drafts.remove(&setting.id());
            editor.reset(setting);
            view.dirty = true;
        }
        if ui.is_item_hovered() {
            ui.set_tooltip("Reset to default");
        }
    }
}

fn write(editor: &mut Editor, view: &mut View, setting: &Setting, value: &str, picked: bool) {
    editor.write(setting, value, picked);
    view.dirty = true;
}

fn draw_control(ui: &Ui, setting: &Setting, editor: &mut Editor, view: &mut View) {
    match setting.kind.as_str() {
        "toggle" => {
            let mut on = tc::read_toggle(editor.config(), setting);
            // The switch is shorter than a frame; centre it on the label's frame-padded line.
            ui.set_cursor_pos_y(ui.cursor_pos_y() + (ui.frame_height() - scaled(ui, 20.0)) / 2.0);
            if toggle(ui, if on { "On###toggle" } else { "Off###toggle" }, &mut on) {
                let value = tc::format_bool(on);
                write(editor, view, setting, value, false);
            }
        }
        "choice" => {
            let current = tc::read(editor.config(), setting);
            let mut labels: Vec<&str> = setting.choices.iter().map(|choice| choice.label.as_str()).collect();
            let known = setting.choices.iter().position(|choice| choice.value == current);
            if known.is_none() {
                labels.push(&current);
            }
            let mut selected = known.unwrap_or(labels.len() - 1);
            if ui.combo_simple_string("##choice", &mut selected, &labels) && selected < setting.choices.len() {
                write(editor, view, setting, &setting.choices[selected].value, false);
            }
        }
        "int" | "float" => draw_slider(ui, setting, editor, view),
        "text" => {
            let initial = || Draft::Text(tc::read(editor.config(), setting));
            let Draft::Text(draft) = view.drafts.entry(setting.id()).or_insert_with(initial) else { return };
            ui.input_text("##text", draft).build();
            if ui.is_item_deactivated_after_edit() {
                let value = draft.clone();
                write(editor, view, setting, &value, false);
            }
        }
        "key" => draw_key(ui, setting, editor, view),
        "color" => draw_color(ui, setting, editor, view),
        _ => {}
    }
}

fn draw_slider(ui: &Ui, setting: &Setting, editor: &mut Editor, view: &mut View) {
    let id = setting.id();
    let mut value = match view.drafts.get(&id) {
        Some(Draft::Number(draft)) => *draft,
        _ => tc::read_number(editor.config(), setting) as f32,
    };
    let decimals = if setting.kind == "int" {
        0
    } else {
        tc::format_number(setting.step, setting.step).len().saturating_sub(2).max(1)
    };
    let slider = ui.slider_config("##value", setting.min as f32, setting.max as f32);
    if slider.try_display_format(format!("%.{decimals}f")).expect("format has no NUL").build(&mut value) {
        view.drafts.insert(id.clone(), Draft::Number(value));
    }
    if ui.is_item_deactivated_after_edit() {
        let stepped = ((f64::from(value) / setting.step).round_ties_even() * setting.step).clamp(setting.min, setting.max);
        view.drafts.remove(&id);
        write(editor, view, setting, &tc::format_number(stepped, setting.step), false);
    }
}

fn channels(rgb: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| (rgb >> shift & 0xFF) as f32 / 255.0)
}

fn pack(channels: [f32; 3]) -> u32 {
    channels.iter().zip([16, 8, 0]).map(|(value, shift)| ((value.clamp(0.0, 1.0) * 255.0).round() as u32) << shift).sum()
}

fn draw_color(ui: &Ui, setting: &Setting, editor: &mut Editor, view: &mut View) {
    let id = setting.id();
    let rgb = match view.drafts.get(&id) {
        Some(Draft::Color(draft)) => *draft,
        _ => tc::read_color(editor.config(), setting),
    };
    let mut edit = channels(rgb);
    let picker = ui.color_edit3_config("##color", &mut edit).display_mode(ColorDisplayMode::Hex).picker_mode(ColorPickerMode::HueWheel);
    if picker.build() {
        view.drafts.insert(id.clone(), Draft::Color(pack(edit)));
    }
    let swatch = ui.frame_height() * 0.8;
    for (index, (name, preset)) in COLOR_PRESETS.iter().enumerate() {
        if index > 0 {
            ui.same_line_with_spacing(0.0, scaled(ui, 6.0));
        }
        let [r, g, b] = channels(*preset);
        if ui.color_button_config(format!("{name}##preset{index}"), [r, g, b, 1.0]).size([swatch, swatch]).build() {
            view.drafts.insert(id.clone(), Draft::Color(*preset));
        }
    }
    // Picker drags save when the mouse is released rather than on every frame.
    if let Some(Draft::Color(draft)) = view.drafts.get(&id).cloned()
        && !ui.is_mouse_down(MouseButton::Left)
    {
        view.drafts.remove(&id);
        write(editor, view, setting, &tc::format_color(draft), true);
    }
}

fn draw_key(ui: &Ui, setting: &Setting, editor: &mut Editor, view: &mut View) {
    let id = setting.id();
    // Keys are read before the button so Enter/Space bind instead of re-pressing it.
    if view.capturing.as_deref() == Some(id.as_str()) {
        let pressed = keys::vk_table().into_iter().find(|(key, _)| ui.is_key_pressed_with_repeat(*key, false));
        if let Some((_, vk)) = pressed {
            view.capturing = None;
            if vk != keys::VK_ESCAPE {
                let vk = if vk == keys::VK_BACKSPACE || vk == keys::VK_DELETE { 0 } else { vk };
                write(editor, view, setting, &tc::format_key(i64::from(vk)), false);
            }
        }
    }
    let capturing = view.capturing.as_deref() == Some(id.as_str());
    let label = if capturing {
        "Press a key...  (Esc cancels)".to_owned()
    } else {
        keys::key_name(tc::key_code(&tc::read(editor.config(), setting)))
    };
    if ui.button_with_size(format!("{label}##key"), [ui.content_region_avail()[0], 0.0]) {
        view.capturing = if capturing { None } else { Some(id) };
    }
    if ui.is_item_hovered() {
        ui.set_tooltip("Click, then press a key. Backspace or Delete unbinds.");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterOutcome {
    Stay,
    Discard,
    Done,
}

fn draw_footer(ui: &Ui, editor: Option<&mut Editor>, extras: &mut [Extra], view: &mut View) -> FooterOutcome {
    ui.separator();
    ui.dummy([0.0, scaled(ui, 4.0)]);
    let fusion_count: usize = extras.iter().map(|extra| extra.editor.edits.len()).sum();
    let (tales_count, source) = editor.as_ref().map_or((0, ""), |e| (e.edits.len(), e.source.as_str()));
    let count = tales_count + fusion_count;
    let note = if count > 0 {
        format!("{count} change{} will be written on the next install.", if count == 1 { "" } else { "s" })
    } else if source.is_empty() {
        "Changes are written to the Tales settings file on the next install.".to_owned()
    } else {
        source.to_owned()
    };
    let button_width = scaled(ui, 120.0);
    let spacing = ui.clone_style().item_spacing()[0];
    let buttons_x = ui.cursor_pos()[0] + ui.content_region_avail()[0] - 2.0 * button_width - spacing;
    {
        let _group = ui.begin_group();
        let _wrap = ui.push_text_wrap_pos(buttons_x - scaled(ui, 16.0));
        ui.text_colored(semantic_color(ui, if count > 0 { "accent" } else { "muted" }), note.as_str());
    }
    ui.same_line_with_pos(buttons_x);
    let mut outcome = FooterOutcome::Stay;
    if action_button(ui, "Discard##tc_discard", false, button_width, 0.0, "", count > 0)
        && let Some(editor) = editor
    {
        editor.discard();
        for extra in extras.iter_mut() {
            extra.editor.discard();
        }
        outcome = FooterOutcome::Discard;
    }
    ui.same_line();
    if action_button(ui, "Done##tc_done", true, button_width, 0.0, "", true) {
        view.capturing = None;
        outcome = FooterOutcome::Done;
    }
    outcome
}

pub fn fixture(name: &str) -> Option<App> {
    let schema = tc::load_schema();
    let installed = || Editor::open(schema, Some(tc::template_text()), &BTreeMap::new());
    let first_of = |kind: &str| schema.settings().find(|s| s.kind == kind).expect("schema has the kind");
    let page_of = |id: &str| {
        schema.pages.iter().position(|p| p.groups.iter().any(|g| g.settings.iter().any(|s| s.id() == id))).unwrap_or(0)
    };
    let state = match name {
        "tales-config-first-page" => TalesConfigState::with_editor(Ok(installed())),
        "tales-config-search" => {
            let mut state = TalesConfigState::with_editor(Ok(installed()));
            state.view.search = "volume".into();
            state
        }
        "tales-config-color" => {
            // Color settings live in Fusion HUD's schema, whose pages follow Tales'.
            let hud = tc::load_fusion_hud_schema();
            let color = hud.settings().find(|s| s.kind == "color").expect("Fusion HUD has a color");
            let mut state = TalesConfigState::with_editor(Ok(installed()));
            state.extras = vec![Extra::fusion_hud(None, &BTreeMap::new())];
            let hud_page = hud.pages.iter().position(|p| p.groups.iter().any(|g| g.settings.iter().any(|s| s.id() == color.id())));
            state.view.page = schema.pages.len() + hud_page.unwrap_or(0);
            state.view.search = color.label.clone();
            state
        }
        "tales-config-with-edits" => {
            let mut editor = installed();
            let mut page = 0;
            for kind in ["toggle", "int", "float", "choice"] {
                let setting = first_of(kind);
                let other = match kind {
                    "toggle" => tc::format_bool(setting.default != "1").to_owned(),
                    "choice" => setting.choices.last().map(|c| c.value.clone()).unwrap_or_default(),
                    _ => tc::format_number(setting.max, setting.step),
                };
                editor.write(setting, &other, true);
                if kind == "toggle" {
                    page = page_of(&setting.id());
                }
            }
            let mut state = TalesConfigState::with_editor(Ok(editor));
            state.view.page = page;
            state
        }
        "tales-config-no-ini" => TalesConfigState::with_editor(Ok(Editor::open(schema, None, &BTreeMap::new()))),
        "tales-config-load-error" => {
            TalesConfigState::with_editor(Err("Tales settings could not be loaded: permission denied".to_owned()))
        }
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    app.actions.push(Action::OpenModal(Modal::TalesConfig(Box::new(state))));
    Some(app)
}
