use bacup_driver::PairId;
use dear_app::imgui::{Condition, Ui, WindowFlags};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use ui_kit::widgets::scaled;

const POPUP: &str = "About BACUP##about";
const PRODUCT: &str = "B.A.C.U.P. Bethesda Asset Converter Universal Platform";

pub fn draw(ui: &Ui, cx: &mut Cx) -> DialogResult {
    ui.open_popup(POPUP);
    let viewport = ui.main_viewport();
    let [x, y] = viewport.work_pos();
    let [w, h] = viewport.work_size();
    // SAFETY: plain ImGui call during a frame; applies to the next Begin (the popup below).
    unsafe {
        dear_app::imgui::sys::igSetNextWindowPos(
            [x + w * 0.5, y + h * 0.5].into(),
            Condition::Appearing as i32,
            [0.5, 0.5].into(),
        );
    }
    let Some(_popup) = ui.begin_modal_popup_config(POPUP).flags(WindowFlags::ALWAYS_AUTO_RESIZE).begin() else {
        return DialogResult::Closed;
    };
    {
        let _font = ui.push_font_with_size(None, scaled(ui, 17.0));
        ui.text(PRODUCT);
    }
    ui.separator();
    ui.text(format!("Version:  {}", cx.services.release_label(PairId::default())));
    ui.spacing();
    let button = [scaled(ui, 80.0), 0.0];
    ui.set_cursor_pos_x((ui.window_width() - button[0]) * 0.5);
    if ui.button_with_size("OK", button) {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

pub fn fixture(name: &str) -> Option<App> {
    (name == "about").then(|| {
        let mut app = App::for_fixture(Route::Main);
        app.actions.push(Action::OpenModal(Modal::About));
        app
    })
}
