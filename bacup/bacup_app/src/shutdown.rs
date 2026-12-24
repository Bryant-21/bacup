use std::panic::{catch_unwind, AssertUnwindSafe};

use dear_app::imgui::Ui;

use crate::app::App;

/// Cancel, then cleanup, then save, in that order: cleanup must not race the worker and the save must see the final state.
pub fn exit_cleanup(cancel: impl FnOnce(), cleanup: impl FnOnce(), save: impl FnOnce() -> std::io::Result<()>) {
    cancel();
    cleanup();
    if let Err(error) = save() {
        eprintln!("cannot save settings on exit: {error}");
    }
}

pub fn on_exit(app: &mut App) {
    let running = app.running.as_ref();
    let catalog_settings = app.tools.catalog_settings();
    exit_cleanup(
        || {
            if let Some((_, handle)) = running {
                handle.cancel.cancel();
            }
        },
        || {
            crate::music::panel::end_all_sessions();
            app.tools.cleanup();
        },
        || {
            app.store.set(&mut app.settings, crate::tools::CATALOG_ID, catalog_settings);
            app.store.save(&app.settings)
        },
    );
}

/// Runs a screen's draw; a panic inside it becomes a red line instead of killing the window.
pub fn guard_draw(ui: &Ui, draw: impl FnOnce()) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(draw)) {
        let detail = payload.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| payload.downcast_ref::<String>().cloned());
        eprintln!("workspace panic: {}", detail.unwrap_or_default());
        ui.text_colored(ui_kit::widgets::semantic_color(ui, "error"), "Workspace error \u{2014} details are in the bacup log file");
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn exit_runs_cancel_then_cleanup_then_save() {
        let order = RefCell::new(Vec::new());
        exit_cleanup(
            || order.borrow_mut().push("cancel"),
            || order.borrow_mut().push("cleanup"),
            || {
                order.borrow_mut().push("save");
                Ok(())
            },
        );
        assert_eq!(*order.borrow(), ["cancel", "cleanup", "save"]);
    }

    #[test]
    fn failed_save_does_not_panic() {
        exit_cleanup(|| {}, || {}, || Err(std::io::Error::other("disk")));
    }
}
