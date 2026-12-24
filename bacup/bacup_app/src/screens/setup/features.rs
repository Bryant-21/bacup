use dear_app::imgui::Ui;
use ui_kit::widgets::status_indicator;

use super::{Footer, SetupStep, ShellState, StepOutcome};
use crate::app::{App, Cx};
use crate::project::{self, ProjectId};

const WORKS_BEST: [&str; 3] = [
    "Worldspace and terrain",
    "Static objects and environment assets",
    "Textures, materials, sounds, and LOD",
];
const CREATURES_AND_WEAPONS: [&str; 2] = ["Creatures", "Weapons"];

pub struct Step {
    tales: bool,
    release_label: String,
    notes: Vec<String>,
}

impl Step {
    pub fn new(project: ProjectId, cx: &Cx) -> Self {
        let pair = project::profile(project).map(|profile| profile.pair).unwrap_or_default();
        let notes = cx
            .services
            .changelog(pair)
            .ok()
            .and_then(|versions| versions.into_iter().find(|version| version.current))
            .map(|version| version.notes)
            .unwrap_or_default();
        Self { tales: project == project::DEFAULT_PROJECT, release_label: cx.services.release_label(pair), notes }
    }
}

fn bullets(ui: &Ui, items: &[&str]) {
    for item in items {
        ui.text_wrapped(format!("- {item}"));
    }
}

impl SetupStep for Step {
    fn draw(&mut self, ui: &Ui, _cx: &mut Cx, _shell: &mut ShellState) {
        let label = &self.release_label;
        let title = if self.tales { format!("{label} Status") } else { format!("{label} Status - Expect Random Crashes") };
        super::section_title(ui, &title, "");
        ui.spacing();
        ui.text_wrapped(if self.tales {
            "Fallout 76's world, creatures, weapons and gameplay systems all convert. What is left is \
             the quests: many of them are still incomplete."
        } else {
            "The converter passes through all major asset categories, but many things are still rough."
        });
        ui.spacing();
        status_indicator(ui, if self.tales { "Expected to work" } else { "Expected to work best" }, "success");
        bullets(ui, &WORKS_BEST);
        if self.tales {
            bullets(ui, &CREATURES_AND_WEAPONS);
            bullets(ui, &["Fallout 76's gameplay systems, with Tales from Appalachia"]);
        }
        ui.spacing();
        status_indicator(ui, if self.tales { "Still incomplete" } else { "Not a priority yet" }, "warning");
        if self.tales {
            bullets(ui, &["Quests: their scripts ran on Bethesda's servers, so many have to be rewritten by hand"]);
        } else {
            bullets(ui, &CREATURES_AND_WEAPONS);
            ui.spacing();
            ui.text_wrapped("Creatures and weapons may work, partially work, or not work at all.");
        }
        if !self.notes.is_empty() {
            ui.spacing();
            ui.separator();
            ui.spacing();
            status_indicator(ui, &format!("What's new in {label}"), "accent");
            for note in &self.notes {
                ui.bullet();
                ui.same_line();
                ui.text_wrapped(note);
            }
        }
    }

    fn footer(&self) -> Footer {
        Footer { label: "Continue".into(), enabled: true, ..Footer::default() }
    }

    fn on_primary(&mut self, _cx: &mut Cx) -> StepOutcome {
        StepOutcome::Next
    }
}

pub fn fixture(name: &str) -> Option<App> {
    match name {
        "setup-2-features-tales" => Some(super::fixture_app("appalachia", 2)),
        "setup-2-features-other" => Some(super::fixture_app("wasteland", 2)),
        _ => None,
    }
}
