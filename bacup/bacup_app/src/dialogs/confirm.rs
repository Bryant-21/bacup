use bacup_driver::RunMode;
use bacup_driver::model::source_pairs::{DEFAULT_PAIR_ID, get_pair};
use dear_app::imgui::{Condition, Ui};

use crate::actions::Action;
use crate::app::{App, ConfirmKind, Cx, DialogResult, Modal, Route};
use crate::project::{self, Profile};
use ui_kit::widgets::{scaled, semantic_color};

const RERUN_POPUP: &str = "Re-run Setup##appalachia";
const UNDEPLOY_POPUP: &str = "Undeploy mods##appalachia_undeploy";

pub fn draw(ui: &Ui, cx: &mut Cx, kind: ConfirmKind) -> DialogResult {
    let (popup, size) = match kind {
        ConfirmKind::RerunSetup => (RERUN_POPUP, [550.0, 240.0]),
        ConfirmKind::Undeploy => (UNDEPLOY_POPUP, [560.0, 220.0]),
    };
    ui.open_popup(popup);
    unsafe {
        dear_app::imgui::sys::igSetNextWindowSize([scaled(ui, size[0]), scaled(ui, size[1])].into(), Condition::Appearing as i32);
    }
    let Some(_popup) = ui.begin_modal_popup_config(popup).begin() else {
        return DialogResult::Closed;
    };
    let profile = project::profile(cx.project).expect("active project is known");
    let button = [scaled(ui, 120.0), 0.0];
    let confirmed = match kind {
        ConfirmKind::RerunSetup => {
            ui.text_colored(semantic_color(ui, "warning"), "Re-run project setup?");
            ui.text_wrapped(rerun_text(profile));
            ui.button_with_size("Continue", button)
        }
        ConfirmKind::Undeploy => {
            ui.text_wrapped(undeploy_text(profile));
            ui.button_with_size("Undeploy", button)
        }
    };
    ui.same_line();
    let cancelled = ui.button_with_size("Cancel", button);
    if !(confirmed || cancelled) {
        return DialogResult::Open;
    }
    ui.close_current_popup();
    finish(cx, kind, confirmed);
    DialogResult::Closed
}

fn finish(cx: &mut Cx, kind: ConfirmKind, confirmed: bool) {
    if !confirmed {
        return;
    }
    match kind {
        ConfirmKind::RerunSetup => rerun_setup(cx),
        ConfirmKind::Undeploy => cx.actions.push(Action::StartMode(cx.project, RunMode::Undeploy)),
    }
}

fn rerun_text(profile: &Profile) -> String {
    format!("This resets B.A.C.U.P.-owned extracted data for {} and restarts its setup.", profile.title)
}

fn undeploy_targets(profile: &Profile) -> String {
    let plugins: Vec<&str> = profile.pairs().into_iter().map(|pair| get_pair(pair).output_plugin_name()).collect();
    let plugins = plugins.join(" and ");
    if profile.pair == DEFAULT_PAIR_ID {
        format!("{plugins}, Tales From Appalachia, Fusion Map, Fusion Tools and Fusion Shaders")
    } else {
        plugins
    }
}

fn undeploy_text(profile: &Profile) -> String {
    format!(
        "Remove {} from the install folder? Their settings files (including Tales, Fusion Tools and Fusion Shaders .toml files) are \
         deleted too. The converted output folder is not touched, so if it still exists Deploy existing mod can reinstall it.",
        undeploy_targets(profile)
    )
}

fn rerun_setup(cx: &mut Cx) {
    let project = cx.project;
    if let Err(error) = cx.store.request_project_setup(cx.settings, project) {
        eprintln!("cannot record pending setup for {project}: {error}");
        return;
    }
    if let Err(error) = reset_extractions(cx, project) {
        eprintln!("cannot reset extractions for {project}: {error}");
        if let Err(error) = cx.store.clear_pending_project_setup(cx.settings) {
            eprintln!("cannot clear pending setup for {project}: {error}");
        }
        return;
    }
    cx.actions.push(Action::Relaunch);
}

/// After clearing owned extractions, every source game of the project loses its extracted dir, owned or not.
fn reset_extractions(cx: &mut Cx, project: &str) -> Result<(), Box<dyn std::error::Error>> {
    cx.services.reset_project_extractions(project, cx.settings)?;
    for pair in project::profile(project).ok_or("unknown project")?.pairs() {
        cx.settings.set_game_extracted_dir(get_pair(pair).source_game, "")?;
    }
    Ok(())
}

pub fn fixture(name: &str) -> Option<App> {
    let (project, kind) = match name {
        "confirm-rerun-setup" => ("appalachia", ConfirmKind::RerunSetup),
        "confirm-undeploy-tales" => ("appalachia", ConfirmKind::Undeploy),
        "confirm-undeploy-other" => ("wasteland", ConfirmKind::Undeploy),
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    app.active_project = project;
    let panel = project::PROFILES.iter().position(|p| p.id == project).unwrap_or(0);
    app.panels[panel].modals.push(Modal::Confirm(kind));
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::setup::test_support::Rig;
    use mk_core::settings::ToolkitSettings;

    #[test]
    fn rerun_continue_records_pending_setup_and_relaunches() {
        let mut rig = Rig::new();
        rerun_setup(&mut rig.cx("stars"));
        assert_eq!(rig.store.pending_project_setup(&rig.settings), Some("stars"));
        assert!(matches!(rig.actions.drain().as_slice(), [Action::Relaunch]));
    }

    #[test]
    fn rerun_blanks_extracted_dir_for_every_source_game() {
        let mut rig = Rig::new();
        for game in ["fnv", "fo3"] {
            rig.settings.set_game_extracted_dir(game, "D:/elsewhere").unwrap();
        }
        rerun_setup(&mut rig.cx("wasteland"));
        for game in ["fnv", "fo3"] {
            assert_eq!(rig.settings.get_game_paths(game).get("extracted_dir").and_then(|v| v.as_str()), Some(""), "{game}");
        }
    }

    #[test]
    fn failed_pending_save_pushes_no_relaunch() {
        let mut rig = Rig::new();
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "").unwrap();
        rig.settings = ToolkitSettings::from_path(blocker.join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
        rerun_setup(&mut rig.cx("stars"));
        assert!(rig.actions.drain().is_empty());
    }

    #[test]
    fn cancel_path_pushes_no_action() {
        let mut rig = Rig::new();
        finish(&mut rig.cx("appalachia"), ConfirmKind::Undeploy, false);
        finish(&mut rig.cx("appalachia"), ConfirmKind::RerunSetup, false);
        assert!(rig.actions.drain().is_empty());
        assert_eq!(rig.store.pending_project_setup(&rig.settings), None);
    }
}
