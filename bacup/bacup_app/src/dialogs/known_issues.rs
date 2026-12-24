use dear_app::imgui::{Condition, Ui};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use crate::project;
use crate::services::{CannedServices, FakeServices, Services};
use ui_kit::widgets::{heading, scaled};

const POPUP: &str = "Known Issues##appalachia";

pub fn draw(ui: &Ui, cx: &mut Cx) -> DialogResult {
    ui.open_popup(POPUP);
    unsafe {
        dear_app::imgui::sys::igSetNextWindowSize(
            [scaled(ui, 640.0), scaled(ui, 520.0)].into(),
            Condition::Appearing as i32,
        );
    }
    let Some(_popup) = ui.begin_modal_popup_config(POPUP).begin() else {
        return DialogResult::Closed;
    };
    let profile = project::profile(cx.project).expect("active project is known");
    heading(ui, &format!("Known Issues \u{2014} {}", profile.title), 17.0);
    ui.separator();
    let issues = cx.services.known_issues(profile.pair).unwrap_or_default();
    ui.child_window("##known_issues_body").size([0.0, -ui.frame_height_with_spacing()]).build(ui, || {
        if issues.is_empty() {
            ui.text_disabled("No known issues.");
        }
        for issue in &issues {
            ui.bullet();
            ui.same_line();
            ui.text_wrapped(issue);
        }
    });
    if ui.button("Close") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

pub fn fixture(name: &str) -> Option<App> {
    match name {
        "known-issues" => Some(open_known_issues(Box::new(FakeServices))),
        "known-issues-empty" => Some(open_known_issues(Box::new(CannedServices { no_manifest: true }))),
        _ => None,
    }
}

fn open_known_issues(services: Box<dyn Services>) -> App {
    let mut app = App::for_fixture(Route::Main);
    app.services = services.into();
    app.actions.push(Action::OpenModal(Modal::KnownIssues));
    app
}
