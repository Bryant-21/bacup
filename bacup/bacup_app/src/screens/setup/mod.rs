pub mod agreements;
pub mod extraction;
pub mod features;
pub mod paths;
pub mod storage;
pub mod welcome;

use std::fmt;

use dear_app::imgui::{ChildFlags, Condition, Ui, WindowFlags};
use ui_kit::widgets::{action_button, heading, scaled};

use crate::actions::Action;
use crate::app::{App, Cx, Route};
use crate::project::{self, ProjectId};

const STEP_LABELS: [&str; 6] = ["Welcome", "Agreements", "Features", "Storage", "Paths", "Extraction"];
const PRODUCT_NAME: &str = "B.A.C.U.P.";
const STEP_STORAGE: usize = 3;
const STEP_PATHS: usize = 4;

/// Steps 3 and 4 set `loading` to the mask's status text while their background preparation runs.
#[derive(Debug, Default)]
pub struct ShellState {
    pub loading: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Footer {
    pub label: String,
    /// Unscaled width override; 0 lets the shell size it as `max(180, label + 32)`.
    pub width: f32,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Stay,
    Next,
    Finish,
}

pub trait SetupStep {
    fn draw(&mut self, ui: &Ui, cx: &mut Cx, shell: &mut ShellState);
    fn footer(&self) -> Footer;
    fn on_primary(&mut self, cx: &mut Cx) -> StepOutcome;
}

/// Steps are built on first entry (they read settings then); a cloned route starts with none.
#[derive(Default)]
struct Steps(Vec<Option<Box<dyn SetupStep>>>);

impl Clone for Steps {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl fmt::Debug for Steps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Steps({})", self.0.iter().flatten().count())
    }
}

#[derive(Debug, Default)]
struct Shell(ShellState);

impl Clone for Shell {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Clone, Debug)]
pub struct SetupState {
    pub project: ProjectId,
    pub step: usize,
    shell: Shell,
    steps: Steps,
}

impl SetupState {
    pub fn new(project: ProjectId) -> Self {
        paths::reset_wizard();
        Self { project, step: 0, shell: Shell::default(), steps: Steps::default() }
    }

    fn current(&mut self, cx: &Cx) -> &mut dyn SetupStep {
        let index = self.step;
        if self.steps.0.len() <= index {
            self.steps.0.resize_with(index + 1, || None);
        }
        let project = self.project;
        self.steps.0[index].get_or_insert_with(|| make_step(index, project, cx)).as_mut()
    }
}

fn make_step(index: usize, project: ProjectId, cx: &Cx) -> Box<dyn SetupStep> {
    match index {
        0 => Box::new(welcome::Step::new(project)),
        1 => Box::new(agreements::Step::new(project, cx)),
        2 => Box::new(features::Step::new(project, cx)),
        STEP_STORAGE => Box::new(storage::Step),
        STEP_PATHS => Box::new(paths::Step),
        _ => Box::new(extraction::Step),
    }
}

pub(crate) fn section_title(ui: &Ui, title: &str, subtitle: &str) {
    heading(ui, title, 17.0);
    if !subtitle.is_empty() {
        ui.text_wrapped(subtitle);
    }
    ui.spacing();
}

/// Persists `setup_complete`, drops the pending-setup request and exits for the main app to relaunch.
/// Agreements, cleanup preferences and extraction results are written by their own steps' `on_primary`.
fn finish(cx: &mut Cx) {
    cx.settings.setup_complete = true;
    if let Err(error) = cx.store.clear_pending_project_setup(cx.settings) {
        eprintln!("cannot save setup completion: {error}");
    }
    cx.actions.push(Action::Relaunch);
}

const BARE_WINDOW: WindowFlags =
    WindowFlags::NO_TITLE_BAR.union(WindowFlags::NO_RESIZE).union(WindowFlags::NO_MOVE).union(WindowFlags::NO_COLLAPSE);

pub fn draw(ui: &Ui, state: &mut SetupState, cx: &mut Cx) {
    cx.project = state.project;
    let Some(profile) = project::profile(state.project) else { return };
    let viewport = ui.main_viewport();
    ui.window("B.A.C.U.P. - Setup##setup")
        .position(viewport.work_pos(), Condition::Always)
        .size(viewport.work_size(), Condition::Always)
        .flags(BARE_WINDOW)
        .build(|| {
            heading(ui, profile.title, 24.0);
            let total = STEP_LABELS.len();
            // Setup reads archives, so the Extraction step is never reached and is left out of the count.
            let shown = STEP_PATHS + 1;
            ui.text_disabled(format!(
                "{PRODUCT_NAME} Setup  \u{b7}  Step {} of {shown}  \u{b7}  {}",
                (state.step + 1).min(shown),
                STEP_LABELS[state.step]
            ));
            ui.progress_bar(((state.step + 1) as f32 / shown as f32).min(1.0)).size([-1.0, scaled(ui, 5.0)]).overlay_text("").build();
            ui.spacing();

            let height = scaled(ui, 80.0).max(ui.content_region_avail()[1] - scaled(ui, 75.0));
            let mut shell = std::mem::take(&mut state.shell.0);
            ui.child_window("##appalachia_setup_content")
                .size([0.0, height])
                .child_flags(ChildFlags::BORDERS)
                .build(ui, || state.current(cx).draw(ui, cx, &mut shell));
            let footer = state.current(cx).footer();
            ui.spacing();
            let outcome = draw_footer(ui, &footer).then(|| state.current(cx).on_primary(cx));
            match outcome {
                Some(StepOutcome::Next) => state.step = (state.step + 1).min(total - 1),
                Some(StepOutcome::Finish) => finish(cx),
                _ => {}
            }
            if let (STEP_STORAGE | STEP_PATHS, Some(status)) = (state.step, &shell.loading) {
                draw_loading_mask(ui, status);
            }
            state.shell.0 = shell;
        });
}

fn draw_footer(ui: &Ui, footer: &Footer) -> bool {
    let avail = ui.content_region_avail()[0];
    let fitted = scaled(ui, 180.0).max(ui.calc_text_size(&footer.label)[0] + scaled(ui, 32.0));
    let width = if footer.width > 0.0 { scaled(ui, footer.width) } else { fitted }.min(avail);
    let [x, y] = ui.cursor_pos();
    ui.set_cursor_pos([x + avail - width, y]);
    action_button(ui, &footer.label, true, width, 0.0, "", footer.enabled)
}

fn draw_loading_mask(ui: &Ui, status: &str) {
    let viewport = ui.main_viewport();
    let [width, height] = [scaled(ui, 420.0), scaled(ui, 110.0)];
    let [x, y] = viewport.work_pos();
    let [view_width, view_height] = viewport.work_size();
    ui.window("##setup_loading")
        .position([x + (view_width - width) / 2.0, y + (view_height - height) / 2.0], Condition::Always)
        .size([width, height], Condition::Always)
        .flags(BARE_WINDOW)
        .build(|| {
            heading(ui, &format!("Preparing {PRODUCT_NAME}"), 17.0);
            ui.text_wrapped(status);
            ui.progress_bar(-(ui.time() as f32)).size([-1.0, 0.0]).build();
        });
}

pub(crate) fn fixture_app(project: ProjectId, step: usize) -> App {
    let mut state = SetupState::new(project);
    state.step = step;
    let mut app = App::for_fixture(Route::Setup(state));
    app.active_project = project;
    app
}

#[cfg(test)]
pub(crate) mod test_support {
    use bacup_driver::FakeDriver;
    use mk_core::settings::ToolkitSettings;

    use crate::actions::ActionQueue;
    use crate::app::Cx;
    use crate::project::ProjectId;
    use crate::services::FakeServices;
    use crate::settings_store::SettingsStore;

    pub struct Rig {
        _dir: tempfile::TempDir,
        pub settings: ToolkitSettings,
        pub store: SettingsStore,
        pub driver: std::sync::Arc<dyn bacup_driver::Driver>,
        pub actions: ActionQueue,
    }

    impl Rig {
        pub fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let settings = ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
            Self { _dir: dir, settings, store: SettingsStore, driver: std::sync::Arc::new(FakeDriver::from_ndjson("").unwrap()), actions: ActionQueue::default() }
        }

        pub fn cx(&mut self, project: ProjectId) -> Cx<'_> {
            Cx {
                settings: &mut self.settings,
                store: &mut self.store,
                driver: &self.driver,
                services: &FakeServices,
                actions: &mut self.actions,
                project,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::Rig;
    use super::*;

    #[test]
    fn finish_marks_setup_complete_and_relaunches() {
        let mut rig = Rig::new();
        rig.store.request_project_setup(&mut rig.settings, "stars").unwrap();
        let mut cx = rig.cx("stars");
        finish(&mut cx);
        assert!(rig.settings.setup_complete);
        assert_eq!(rig.store.pending_project_setup(&rig.settings), None);
        assert!(matches!(rig.actions.drain().as_slice(), [Action::Relaunch]));
    }
}
