use dear_app::imgui::{Condition, Ui};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use ui_kit::widgets::{scaled, set_clipboard};

const POPUP: &str = "Conversion failed##appalachia_error";

/// The terminal `Error` event: message and traceback.
#[derive(Clone, Debug)]
pub struct ErrorState {
    pub message: String,
    pub details: String,
}

pub fn draw(ui: &Ui, _cx: &mut Cx, error: &ErrorState) -> DialogResult {
    ui.open_popup(POPUP);
    let viewport = ui.main_viewport();
    let [x, y] = viewport.work_pos();
    let [w, h] = viewport.work_size();
    // SAFETY: plain ImGui calls during a frame; they apply to the next Begin (the popup below).
    unsafe {
        dear_app::imgui::sys::igSetNextWindowPos(
            [x + w * 0.5, y + h * 0.5].into(),
            Condition::Appearing as i32,
            [0.5, 0.5].into(),
        );
        dear_app::imgui::sys::igSetNextWindowSize(
            [scaled(ui, 720.0), scaled(ui, 440.0)].into(),
            Condition::Appearing as i32,
        );
    }
    let Some(_popup) = ui.begin_modal_popup_config(POPUP).begin() else {
        return DialogResult::Closed;
    };
    ui.child_window("##error_message").size([0.0, -ui.frame_height_with_spacing()]).build(ui, || {
        ui.text_wrapped(&error.message);
    });
    if ui.button("Copy error details##appalachia_error") {
        set_clipboard(&format!("{}\n\n{}", error.message, error.details));
    }
    ui.same_line();
    if ui.button("Close##appalachia_error") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

pub fn fixture(name: &str) -> Option<App> {
    let error = match name {
        "error-popup" => ErrorState {
            message: "Conversion stopped: could not read Meshes/Architecture/Wall01.nif (access denied).".into(),
            details: "Traceback (most recent call last):\n  File \"regen.py\", line 10, in run\nPermissionError".into(),
        },
        "error-popup-long-details" => ErrorState {
            message: (1..=60)
                .map(|n| {
                    format!(
                        "Step {n} failed: Meshes/Landscape/Chunk{n:03}.nif could not be converted because the source record referenced a missing shader."
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
            details: "long".into(),
        },
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    app.actions.push(Action::OpenModal(Modal::ErrorPopup(error)));
    Some(app)
}
