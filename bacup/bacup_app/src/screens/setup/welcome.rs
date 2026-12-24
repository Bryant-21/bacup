use dear_app::imgui::Ui;

use super::{Footer, SetupStep, ShellState, StepOutcome};
use crate::app::{App, Cx};
use crate::project::{self, ProjectId};

pub struct Step {
    description: &'static str,
}

impl Step {
    pub fn new(project: ProjectId) -> Self {
        Self { description: project::profile(project).map_or("", |profile| profile.description) }
    }
}

impl SetupStep for Step {
    fn draw(&mut self, ui: &Ui, _cx: &mut Cx, _shell: &mut ShellState) {
        super::section_title(ui, "Welcome", self.description);
        ui.text_wrapped(
            "Bethesda Asset Converter Universal Platform requires Steam- or GOG-installed copies of \
             this project's games. Setup will verify the install folders and show disk use. \
             Game files are read straight from their archives, so nothing needs extracting first.",
        );
    }

    fn footer(&self) -> Footer {
        Footer { label: "Continue".into(), enabled: true, ..Footer::default() }
    }

    fn on_primary(&mut self, _cx: &mut Cx) -> StepOutcome {
        StepOutcome::Next
    }
}

pub fn fixture(name: &str) -> Option<App> {
    (name == "setup-0-welcome").then(|| super::fixture_app("appalachia", 0))
}
