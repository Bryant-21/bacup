//! Missing conversion inputs: a plain 640x440 window, not a modal popup.
use std::path::Path;

use bacup_driver::PreflightResult;
use dear_app::imgui::{Condition, Ui};
use ui_kit::widgets::{scaled, semantic_color};

use crate::actions::{Action, ActionQueue};
use crate::app::{App, Cx, DialogResult, Modal, Route};
use crate::screens::main_view::run_state::RunState;

const WINDOW: &str = "Missing conversion inputs##appalachia_preflight";

/// Called by `App::deliver_event` after `PreflightFailed`: moves the report into a `Preflight` modal, not the completion popup.
pub fn open_pending(run_state: &mut RunState, actions: &mut ActionQueue) {
    if let Some(report) = run_state.preflight.take() {
        actions.push(Action::OpenModal(Modal::Preflight(Box::new(report))));
    }
}

pub fn draw(ui: &Ui, cx: &mut Cx, report: &mut PreflightResult) -> DialogResult {
    let mut closed = false;
    ui.window(WINDOW).size([scaled(ui, 640.0), scaled(ui, 440.0)], Condition::Appearing).build(|| {
        ui.text_wrapped("Conversion cannot start until these inputs are extracted:");
        ui.separator();
        for item in &report.required_missing {
            ui.text_colored(semantic_color(ui, "warning"), &item.label);
            ui.text_wrapped(&item.checked_path);
            ui.text_wrapped(&item.fix_hint);
            ui.separator();
        }
        for item in &report.optional_missing {
            ui.text_disabled(format!("Optional: {} \u{2014} {}", item.label, item.fix_hint));
        }
        if ui.button("Open FO76 extracted folder##pf_open") {
            open_extracted_folder(cx);
        }
        ui.same_line();
        closed = ui.button("Close##pf_close");
    });
    if closed { DialogResult::Closed } else { DialogResult::Open }
}

fn open_extracted_folder(cx: &Cx) {
    let paths = cx.settings.get_game_paths("fo76");
    let dir = paths.get("extracted_dir").and_then(|value| value.as_str()).unwrap_or("");
    if dir.is_empty() || !Path::new(dir).is_dir() {
        return;
    }
    if let Err(error) = std::process::Command::new("explorer").arg(dir).spawn() {
        eprintln!("cannot open {dir}: {error}");
    }
}

fn panel_index(app: &App) -> usize {
    crate::project::PROFILES.iter().position(|p| p.id == app.active_project).unwrap_or(0)
}

pub fn fixture(name: &str) -> Option<App> {
    let stream = match name {
        "preflight" => include_str!("../../fixtures/preflight_required.ndjson"),
        "preflight-optional-only-visible" => include_str!("../../fixtures/preflight_optional_only.ndjson"),
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    crate::fixtures::replay(&mut app, stream, 1000);
    let panel = panel_index(&app);
    open_pending(&mut app.panels[panel].run_state, &mut app.actions);
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::main_view::run_state::RunPhaseView;

    #[test]
    fn preflight_failed_event_opens_the_preflight_modal_only() {
        let mut app = fixture("preflight").unwrap();
        let panel = panel_index(&app);
        assert_eq!(app.panels[panel].run_state.view, RunPhaseView::PreflightFailed);
        let mut opened = app.actions.drain();
        assert_eq!(opened.len(), 1);
        match opened.remove(0) {
            Action::OpenModal(Modal::Preflight(report)) => {
                assert_eq!(report.required_missing.len(), 2);
                assert_eq!(report.optional_missing.len(), 1);
            }
            other => panic!("expected the preflight modal, got {other:?}"),
        }
        assert!(app.panels[panel].run_state.preflight.is_none());
    }
}
