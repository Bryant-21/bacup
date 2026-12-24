use std::cell::Cell;

use dear_app::imgui::{Condition, Ui, WindowFlags};
use ui_kit::widgets::{action_button, heading, navigation_item, scaled, section, status_indicator};

use crate::actions::Action;
use crate::app::{App, Cx, Route};
use crate::project::{self, ProjectId, PROFILES};
use crate::screens::setup::SetupState;

thread_local! {
    // The selection is discarded on window close, so it must not live in persisted settings.
    static SELECTED: Cell<Option<ProjectId>> = const { Cell::new(None) };
}

pub fn draw(ui: &Ui, cx: &mut Cx) {
    let selected = SELECTED.get().unwrap_or(cx.project);
    let viewport = ui.main_viewport();
    ui.window("##project_picker_window")
        .position(viewport.work_pos(), Condition::Always)
        .size(viewport.work_size(), Condition::Always)
        .flags(WindowFlags::NO_DECORATION | WindowFlags::NO_MOVE)
        .build(|| {
            heading(ui, "B.A.C.U.P. Setup", 24.0);
            let label = cx.services.release_label(project::profile(selected).map_or(PROFILES[0].pair, |p| p.pair));
            status_indicator(ui, &format!("{label} - Steam or GOG installs required"), "muted");
            ui.spacing();
            section(ui, "##project_picker", "Choose a conversion project", || {
                for profile in &PROFILES {
                    let detail = format!("{} \u{2192} {}", profile.source_label, profile.target_label());
                    let soon = if profile.coming_soon() { " (coming soon)" } else { "" };
                    let title = format!("{}{soon}\n{detail}", profile.title);
                    let _disabled = ui.begin_disabled_with_cond(profile.coming_soon());
                    if navigation_item(ui, profile.id, &title, selected == profile.id, profile.icon) {
                        SELECTED.set(Some(profile.id));
                    }
                    ui.text_wrapped(profile.description);
                    ui.spacing();
                }
            });
            ui.spacing();
            if action_button(ui, "Continue", true, scaled(ui, 180.0), 0.0, "", true) {
                confirm(cx, selected);
            }
        });
}

fn confirm(cx: &mut Cx, selected: ProjectId) {
    if let Err(error) = cx.store.set_active_project(cx.settings, selected) {
        eprintln!("cannot save active project: {error}");
    }
    SELECTED.set(None);
    cx.actions.push(Action::SetRoute(Route::Setup(SetupState::new(selected))));
}

pub fn fixture(name: &str) -> Option<App> {
    let mut app = App::for_fixture(Route::Picker);
    match name {
        "picker" => {}
        "picker-second-selected" => app.active_project = "wasteland",
        _ => return None,
    }
    Some(app)
}

#[cfg(test)]
mod tests {
    use bacup_driver::FakeDriver;
    use mk_core::settings::ToolkitSettings;

    use super::*;
    use crate::actions::ActionQueue;
    use crate::services::FakeServices;
    use crate::settings_store::SettingsStore;

    #[test]
    fn continue_persists_selection_and_routes_to_setup() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings =
            ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
        let mut store = SettingsStore;
        let driver: std::sync::Arc<dyn bacup_driver::Driver> = std::sync::Arc::new(FakeDriver::from_ndjson("").unwrap());
        let mut actions = ActionQueue::default();
        let mut cx = Cx {
            settings: &mut settings,
            store: &mut store,
            driver: &driver,
            services: &FakeServices,
            actions: &mut actions,
            project: "appalachia",
        };
        confirm(&mut cx, "north");
        assert_eq!(SettingsStore.active_project(&settings), "north");
        let queued = actions.drain();
        let [Action::SetRoute(Route::Setup(state))] = queued.as_slice() else { panic!("expected setup route") };
        assert_eq!(state.project, "north");
    }
}
