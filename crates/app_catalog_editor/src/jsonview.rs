//! JSON viewer, plus the one-time "this copies a master's entry" confirmation.

use mk_core::py_json::dumps_indent2;
use serde_json::Value;
use ui_kit::dear_app::imgui::{Condition, Ui, WindowFlags};
use ui_kit::widgets::{scaled, set_clipboard};

pub const POPUP_ID: &str = "View JSON##catalog_editor_json";
pub const COPY_POPUP_ID: &str = "Make your own copy?##catalog_copy_confirm";

pub fn json_text(value: &Value) -> String {
    dumps_indent2(value)
}

pub fn copy_notice_text(master: &str, noun: &str, count: &str) -> String {
    format!(
        "This {noun} belongs to {master}. To change it, your plugin saves its own copy of the whole {noun}{count}. \
         From now on, changes {master} makes to this {noun} won't reach you."
    )
}

pub(crate) fn size_modal(ui: &Ui, max: [f32; 2]) {
    let work = ui.main_viewport().work_size();
    // SAFETY: plain ImGui call during a frame; applies to the next Begin (the modal).
    unsafe {
        ui_kit::dear_app::imgui::sys::igSetNextWindowSize(
            [scaled(ui, max[0]).min(work[0] * 0.9), scaled(ui, max[1]).min(work[1] * 0.85)].into(),
            Condition::Appearing as i32,
        );
    }
}

#[derive(Default)]
pub struct JsonViewer {
    wants_open: bool,
    title: String,
    text: String,
}

impl JsonViewer {
    pub fn show(&mut self, title: &str, value: &Value) {
        self.title = title.to_string();
        self.text = json_text(value);
        self.wants_open = true;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn draw(&mut self, ui: &Ui) {
        if std::mem::take(&mut self.wants_open) {
            ui.open_popup(POPUP_ID);
        }
        size_modal(ui, [800.0, 600.0]);
        let Some(_popup) = ui.begin_modal_popup(POPUP_ID) else { return };
        ui.text(&self.title);
        let mut shown = self.text.clone();
        ui.input_text_multiline("##json", &mut shown, [-1.0, -scaled(ui, 40.0)]).read_only(true).build();
        if ui.button("Copy") {
            set_clipboard(&self.text);
        }
        ui.same_line();
        if ui.button("Close") {
            ui.close_current_popup();
        }
    }
}

/// An inherited entry's first edit waits here for the author's go-ahead.
pub struct CopyNotice {
    wants_open: bool,
    text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CopyChoice {
    MakeCopy,
    Cancel,
}

impl CopyNotice {
    pub fn new(text: String) -> Self {
        Self { wants_open: true, text }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// `Some` once the author chose; the caller then drops the notice.
    pub fn draw(&mut self, ui: &Ui) -> Option<CopyChoice> {
        if std::mem::take(&mut self.wants_open) {
            ui.open_popup(COPY_POPUP_ID);
        }
        let _popup = ui.begin_modal_popup_config(COPY_POPUP_ID).flags(WindowFlags::ALWAYS_AUTO_RESIZE).begin()?;
        let _wrap = ui.push_text_wrap_pos(scaled(ui, 460.0));
        ui.text_wrapped(&self.text);
        drop(_wrap);
        ui.spacing();
        let mut choice = None;
        if ui.button("Make my copy") {
            choice = Some(CopyChoice::MakeCopy);
        }
        ui.same_line();
        if ui.button("Cancel") {
            choice = Some(CopyChoice::Cancel);
        }
        if choice.is_some() {
            ui.close_current_popup();
        }
        choice
    }
}
