use bacup_driver::services::*;
use dear_app::imgui::{Condition, Ui};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use crate::project;
use crate::services::{CannedServices, FakeServices, Services};
use ui_kit::widgets::{heading, scaled, semantic_color};

const POPUP: &str = "Changelog##appalachia";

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
    heading(ui, &format!("Changelog \u{2014} {}", profile.title), 17.0);
    ui.separator();
    let versions = with_notes(cx.services.changelog(profile.pair).unwrap_or_default());
    ui.child_window("##changelog_body").size([0.0, -ui.frame_height_with_spacing()]).build(ui, || {
        if versions.is_empty() {
            ui.text_disabled("No changelog available.");
        }
        for version in &versions {
            ui.text_colored(semantic_color(ui, "accent"), &version.id);
            if version.current {
                ui.same_line();
                ui.text_colored(semantic_color(ui, "success"), "(current)");
            }
            ui.indent();
            for note in &version.notes {
                ui.bullet();
                ui.same_line();
                ui.text_wrapped(note);
            }
            ui.unindent();
            ui.dummy([0.0, scaled(ui, 4.0)]);
        }
    });
    if ui.button("Close") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

/// The manifest lists versions with no notes for a pair; those entries are skipped.
fn with_notes(versions: Vec<VersionNotes>) -> Vec<VersionNotes> {
    versions.into_iter().filter(|version| !version.notes.is_empty()).collect()
}

pub fn fixture(name: &str) -> Option<App> {
    match name {
        "changelog" => Some(open_changelog(Box::new(FakeServices))),
        "changelog-empty" => Some(open_changelog(Box::new(CannedServices { no_manifest: true }))),
        _ => None,
    }
}

fn open_changelog(services: Box<dyn Services>) -> App {
    let mut app = App::for_fixture(Route::Main);
    app.services = services.into();
    app.actions.push(Action::OpenModal(Modal::Changelog));
    app
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_without_notes_are_dropped_and_order_is_kept() {
        let version = |id: &str, notes: &[&str]| VersionNotes {
            id: id.into(),
            current: false,
            notes: notes.iter().map(|note| note.to_string()).collect(),
        };
        let kept = with_notes(vec![version("b", &["x"]), version("a", &[]), version("c", &["y"])]);
        let ids: Vec<&str> = kept.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["b", "c"]);
    }
}
