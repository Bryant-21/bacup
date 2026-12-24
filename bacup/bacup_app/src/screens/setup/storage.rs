use std::path::PathBuf;

use dear_app::imgui::Ui;
use ui_kit::widgets::{semantic_color, toggle};

use super::paths::{Prep, fixture_app, prepared, title, with_wizard};
use super::{Footer, SetupStep, ShellState, StepOutcome};
use crate::app::{App, Cx};
use crate::format::format_gb;

pub struct Step;

impl SetupStep for Step {
    fn draw(&mut self, ui: &Ui, cx: &mut Cx, shell: &mut ShellState) {
        with_wizard(cx, |w, cx| {
            title(ui, "Disk Use", "Review generated output size and cleanup behavior before conversion.");
            if w.advance_prep(cx, shell) {
                ui.spacing();
                ui.text_disabled("Checking game paths and current disk use...");
                return;
            }
            if let Some(error) = &w.prep_error {
                ui.spacing();
                ui.text_colored(semantic_color(ui, "warning"), format!("Setup check warning: {error}"));
            }
            let exe_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)).unwrap_or_default();
            let mod_outputs: Vec<String> =
                w.profile.generated_mod_names.iter().map(|name| exe_dir.join("mods").join(name).display().to_string()).collect();
            ui.spacing();
            ui.text(format!("Generated mod output: {}", mod_outputs.join(", ")));
            ui.text(format!("Current total mod output: {}", format_gb(w.usage.mod_output)));
            ui.text(format!("Current archives in mod output: {}", format_gb(w.usage.mod_ba2)));
            ui.spacing();
            toggle(ui, "Remove generated mod output after successful deploy", &mut w.cleanup_mod_output);
            if w.usage.extracted > 0 {
                ui.spacing();
                ui.text(format!("Current app-owned extracted dirs: {}", format_gb(w.usage.extracted)));
                toggle(ui, "Remove extracted dirs created by this app after successful deploy", &mut w.cleanup_extracted);
            }
        });
    }

    fn footer(&self) -> Footer {
        let preparing = super::paths::read_wizard(|w| w.is_none_or(|w| w.prep != Prep::Ready));
        Footer { label: "Continue".into(), width: 0.0, enabled: !preparing }
    }

    fn on_primary(&mut self, cx: &mut Cx) -> StepOutcome {
        with_wizard(cx, |w, cx| w.persist_cleanup(cx));
        StepOutcome::Next
    }
}

pub fn fixture(name: &str) -> Option<App> {
    Some(match name {
        "setup-3-storage-preparing" => fixture_app("appalachia", 3, |w| {
            w.prep = Prep::Pending;
            w.hold_prep = true;
        }),
        "setup-3-storage" => fixture_app("appalachia", 3, |w| {
            prepared(w);
            w.usage.extracted = 42 << 30;
            w.usage.mod_output = 18 << 30;
            w.usage.mod_ba2 = 6 << 30;
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::paths::tests::Rig;
    use super::super::paths::{CLEANUP_EXTRACTED_KEY, CLEANUP_MOD_OUTPUT_KEY};
    use super::*;

    #[test]
    fn toggles_default_true_false_and_persist_on_continue() {
        let mut rig = Rig::new();
        let mut cx = rig.cx("wasteland");
        let (mod_output, extracted) = with_wizard(&mut cx, |w, _| (w.cleanup_mod_output, w.cleanup_extracted));
        assert!(mod_output && !extracted);
        with_wizard(&mut cx, |w, _| {
            w.cleanup_mod_output = false;
            w.cleanup_extracted = true;
        });
        assert_eq!(Step.on_primary(&mut cx), StepOutcome::Next);
        assert_eq!(cx.store.setup_get(cx.settings, "wasteland", CLEANUP_MOD_OUTPUT_KEY), Some(json!(false)));
        assert_eq!(cx.store.setup_get(cx.settings, "wasteland", CLEANUP_EXTRACTED_KEY), Some(json!(true)));
    }

    #[test]
    fn footer_disabled_until_preparation_finishes() {
        let mut rig = Rig::new();
        let mut cx = rig.cx("north");
        with_wizard(&mut cx, |w, _| assert!(w.preparing()));
        assert!(!Step.footer().enabled);
        let mut shell = ShellState::default();
        with_wizard(&mut cx, |w, cx| {
            assert!(w.advance_prep(cx, &mut shell));
            assert!(shell.loading.is_some());
            assert!(!w.advance_prep(cx, &mut shell));
            assert!(shell.loading.is_none());
        });
        assert!(Step.footer().enabled);
    }
}
