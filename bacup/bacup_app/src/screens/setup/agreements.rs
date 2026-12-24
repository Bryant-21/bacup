use dear_app::imgui::Ui;
use serde_json::Value;
use ui_kit::widgets::{status_indicator, toggle};

use super::{Footer, SetupStep, ShellState, StepOutcome};
use crate::app::{App, Cx};
use crate::project::{self, ProjectId};

const ALPHA_KEY: &str = "alpha_v0_0_1_accepted";
const PERSONAL_USE_KEY: &str = "personal_use_only_accepted";
const STORE_OWNERSHIP_KEY: &str = "steam_owned_not_pirated_accepted";

const STORE_REQUIREMENT_TEXT: &str = "Steam or GOG copies are required for every game used by the selected \
    conversion project. Microsoft Store installs are not supported right now. \
    Fallout 76 has no GOG release, so projects that use it require Steam.";
const STORE_OWNERSHIP_LABEL: &str = "I verify that I own the selected project's games on Steam or GOG, have not \
    pirated them, and am using store-installed copies.";

pub struct Step {
    release_label: String,
    pub alpha: bool,
    pub personal_use: bool,
    pub store_ownership: bool,
}

impl Step {
    pub fn new(project: ProjectId, cx: &Cx) -> Self {
        let accepted = |key| cx.store.get(cx.settings, key).and_then(|value| value.as_bool()).unwrap_or(false);
        let pair = project::profile(project).map(|profile| profile.pair).unwrap_or_default();
        Self {
            release_label: cx.services.release_label(pair),
            alpha: accepted(ALPHA_KEY),
            personal_use: accepted(PERSONAL_USE_KEY),
            store_ownership: accepted(STORE_OWNERSHIP_KEY),
        }
    }

    fn complete(&self) -> bool {
        self.alpha && self.personal_use && self.store_ownership
    }
}

impl SetupStep for Step {
    fn draw(&mut self, ui: &Ui, _cx: &mut Cx, _shell: &mut ShellState) {
        super::section_title(ui, "Release Terms", "These acknowledgements are required before the converter can run.");
        status_indicator(ui, &self.release_label, "warning");
        ui.text_wrapped(
            "This is an early release. Bugs, crashes, failed conversions, incomplete converted content, \
             and long-running setup or conversion failures should be expected.",
        );
        ui.spacing();
        ui.text("Personal Use Only");
        ui.text_wrapped(
            "Personal use only: this app and any generated Fallout 4 mod/output are for your personal use only. \
             Do not redistribute the app, generated plugins, archives, extracted files, or converted output.",
        );
        ui.spacing();
        ui.text("Steam or GOG Installs Required");
        ui.text_wrapped(STORE_REQUIREMENT_TEXT);
        ui.separator();
        ui.spacing();
        let alpha = format!("I understand B.A.C.U.P. is {} and may contain bugs, crash, or fail.##alpha", self.release_label);
        toggle(ui, &alpha, &mut self.alpha);
        toggle(ui, "I agree the app and generated output are for personal use only.##personal", &mut self.personal_use);
        toggle(ui, &format!("{STORE_OWNERSHIP_LABEL}##store"), &mut self.store_ownership);
    }

    fn footer(&self) -> Footer {
        Footer { label: "Continue".into(), enabled: self.complete(), ..Footer::default() }
    }

    fn on_primary(&mut self, cx: &mut Cx) -> StepOutcome {
        if !self.complete() {
            return StepOutcome::Stay;
        }
        for (key, value) in [(ALPHA_KEY, self.alpha), (PERSONAL_USE_KEY, self.personal_use), (STORE_OWNERSHIP_KEY, self.store_ownership)] {
            cx.store.set(cx.settings, key, Value::Bool(value));
        }
        if let Err(error) = cx.store.save(cx.settings) {
            eprintln!("cannot save agreements: {error}");
        }
        StepOutcome::Next
    }
}

pub fn fixture(name: &str) -> Option<App> {
    let ready = match name {
        "setup-1-agreements" => false,
        "setup-1-agreements-ready" => true,
        _ => return None,
    };
    let mut app = super::fixture_app("appalachia", 1);
    for key in [ALPHA_KEY, PERSONAL_USE_KEY, STORE_OWNERSHIP_KEY] {
        app.store.set(&mut app.settings, key, Value::Bool(ready));
    }
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::Rig;
    use super::*;

    #[test]
    fn continue_persists_the_three_keys_and_advances() {
        let mut rig = Rig::new();
        let mut cx = rig.cx("appalachia");
        let mut step = Step::new("appalachia", &cx);
        assert_eq!(step.on_primary(&mut cx), StepOutcome::Stay);
        (step.alpha, step.personal_use, step.store_ownership) = (true, true, true);
        assert_eq!(step.on_primary(&mut cx), StepOutcome::Next);
        for key in [ALPHA_KEY, PERSONAL_USE_KEY, STORE_OWNERSHIP_KEY] {
            assert_eq!(rig.store.get(&rig.settings, key), Some(Value::Bool(true)));
        }
        assert!(Step::new("appalachia", &rig.cx("appalachia")).complete());
    }
}
