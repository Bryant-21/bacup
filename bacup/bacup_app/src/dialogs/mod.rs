pub mod about;
pub mod bacup_host;
pub mod changelog;
pub mod cleanup;
pub mod completion;
pub mod confirm;
pub mod credits;
pub mod error_popup;
pub mod known_issues;
pub mod nexus_companions;
pub mod preferences;
pub mod preflight;
pub mod space_warning;
pub mod tales_config;
pub mod theme;

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use dear_app::imgui::Ui;

use crate::app::{Cx, DialogResult, Modal};

/// A modal's own mutable state; `Modal` must be `Clone + Debug`, which the dialog states are not.
pub struct Slot<T>(pub Rc<RefCell<T>>);

impl<T> Slot<T> {
    pub fn new(value: T) -> Self {
        Self(Rc::new(RefCell::new(value)))
    }
}

impl<T> Clone for Slot<T> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<T> fmt::Debug for Slot<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Slot")
    }
}

pub fn draw_all(ui: &Ui, modals: &mut Vec<Modal>, cx: &mut Cx) {
    modals.retain_mut(|modal| {
        let result = match modal {
            Modal::Settings(state) => preferences::draw(ui, cx, state),
            Modal::Preferences(_) | Modal::Theme => DialogResult::Closed,
            Modal::About => about::draw(ui, cx),
            Modal::ThemeEditor(editor) => theme::draw(ui, cx, editor),
            Modal::Changelog => changelog::draw(ui, cx),
            Modal::KnownIssues => known_issues::draw(ui, cx),
            Modal::Credits => credits::draw(ui, cx),
            Modal::Confirm(kind) => confirm::draw(ui, cx, *kind),
            Modal::Preflight(report) => preflight::draw(ui, cx, report),
            Modal::NexusCompanions { request, missing } => nexus_companions::draw(ui, cx, request, missing),
            Modal::SpaceWait { request, scan } => space_warning::draw_wait(ui, cx, request, scan),
            Modal::SpaceWarning { request, check } => space_warning::draw_warning(ui, cx, request, check),
            Modal::Cleanup(state) => cleanup::draw(ui, cx, state),
            Modal::Completion(state) => completion::draw(ui, cx, state),
            Modal::ErrorPopup(error) => error_popup::draw(ui, cx, error),
            Modal::TalesConfig(state) => tales_config::draw(ui, cx, state),
        };
        result == DialogResult::Open
    });
}
