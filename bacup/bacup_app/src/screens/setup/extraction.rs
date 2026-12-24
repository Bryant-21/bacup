use dear_app::imgui::Ui;
use ui_kit::widgets::semantic_color;

use super::paths::{fixture_app, prepared, read_wizard, title, with_wizard};
use super::{Footer, SetupStep, ShellState, StepOutcome};
use crate::app::{App, Cx};
use crate::services::{FakeServices, Services};

pub struct Step;

impl SetupStep for Step {
    fn draw(&mut self, ui: &Ui, cx: &mut Cx, _shell: &mut ShellState) {
        with_wizard(cx, |w, cx| {
            title(ui, "Extraction", "");
            let Some(extractor) = w.extractor.clone() else {
                ui.text("Nothing to extract - all source games already have extracted data.");
                return;
            };
            ui.progress_bar(extractor.progress()).size([-1.0, 0.0]).build();
            ui.text_wrapped(extractor.status());
            if extractor.done() {
                w.apply_results(cx);
                if let Some(error) = extractor.error() {
                    let _wrap = ui.push_text_wrap_pos(0.0);
                    ui.text_colored(semantic_color(ui, "error"), format!("Extraction error: {error}"));
                }
            }
        });
    }

    fn footer(&self) -> Footer {
        let enabled = read_wizard(|w| w.is_none_or(|w| w.extractor.as_ref().is_none_or(|e| e.done())));
        Footer { label: "Open Converter".into(), width: 0.0, enabled }
    }

    fn on_primary(&mut self, _cx: &mut Cx) -> StepOutcome {
        StepOutcome::Finish
    }
}

pub fn fixture(name: &str) -> Option<App> {
    Some(match name {
        "setup-5-extracting" => fixture_app("appalachia", 5, |w| {
            prepared(w);
            w.extractor = FakeServices.extract_games(&[]).ok();
        }),
        "setup-5-extraction-error" => fixture_app("appalachia", 5, |w| {
            prepared(w);
            let handle = FakeServices.extract_games(&[]).expect("fake extraction");
            handle.report(0.65, "Extracting Fallout 76 archives (65%)");
            handle.finish(Some("Not enough free disk space on C:".into()), Vec::new());
            w.extractor = Some(handle);
        }),
        "setup-5-nothing-to-extract" => fixture_app("appalachia", 5, prepared),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use bacup_driver::services::ExtractResult;
    use serde_json::Value;

    use super::super::paths::tests::Rig;
    use super::*;

    #[test]
    fn footer_enabled_when_nothing_started_or_done() {
        let mut rig = Rig::new();
        let mut cx = rig.cx("appalachia");
        with_wizard(&mut cx, |w, _| assert!(w.extractor.is_none()));
        assert!(Step.footer().enabled);
        let handle = FakeServices.extract_games(&[]).unwrap();
        with_wizard(&mut cx, |w, _| w.extractor = Some(handle.clone()));
        assert!(!Step.footer().enabled);
        handle.finish(None, Vec::new());
        assert!(Step.footer().enabled);
        assert_eq!(Step.footer().label, "Open Converter");
    }

    #[test]
    fn finished_results_set_the_extracted_dir() {
        let mut rig = Rig::new();
        let mut cx = rig.cx("appalachia");
        let handle = FakeServices.extract_games(&[]).unwrap();
        handle.finish(
            None,
            vec![ExtractResult { game: "fo76".into(), ok: true, out_dir: r"C:\BACUP\extracted\fo76".into(), message: String::new() }],
        );
        with_wizard(&mut cx, |w, cx| {
            w.extractor = Some(handle);
            w.apply_results(cx);
        });
        assert_eq!(
            cx.settings.get_game_paths("fo76").get("extracted_dir").and_then(Value::as_str),
            Some(r"C:\BACUP\extracted\fo76")
        );
        assert_eq!(Step.on_primary(&mut cx), StepOutcome::Finish);
    }
}
