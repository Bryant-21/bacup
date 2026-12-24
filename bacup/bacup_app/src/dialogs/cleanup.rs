//! The scan and the delete both run on worker threads and fill a shared slot the dialog polls.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use bacup_driver::services::{CleanupContext, CleanupResult, CleanupTarget};
use bacup_driver::RunRequest;
use dear_app::imgui::{Condition, TableColumnFlags, TableFlags, TableOptions, Ui, WindowFlags};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use crate::format::format_gb;
use crate::services::{CannedServices, Services};
use ui_kit::widgets::{scaled, semantic_color};

const POPUP: &str = "Free up disk space##appalachia_cleanup";

pub type SharedServices = Arc<dyn Services>;

type Slot<T> = Arc<Mutex<Option<T>>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Scanning,
    Deleting,
}

#[derive(Clone, Default)]
pub struct CleanupState {
    pub request: RunRequest,
    pub project: String,
    pub status: Status,
    pub targets: Vec<CleanupTarget>,
    pub selected: HashSet<String>,
    /// A conversion is running: deleting stays disabled.
    pub run_active: bool,
    pub message: Option<String>,
    pub error: Option<String>,
    /// Set when a delete finished; `App` takes it to drop the storage disk-usage cache.
    pub delete_finished: bool,
    services: Option<SharedServices>,
    scan: Slot<Result<Vec<CleanupTarget>, String>>,
    delete: Slot<(Vec<CleanupTarget>, Result<CleanupResult, String>)>,
}

impl std::fmt::Debug for CleanupState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CleanupState").field("status", &self.status).field("targets", &self.targets.len()).finish()
    }
}

impl CleanupState {
    pub fn new(request: RunRequest, project: &str) -> Self {
        Self { request, project: project.to_owned(), ..Self::default() }
    }

    /// Starts the scan once; `App::apply_actions` calls this when a `Cleanup` modal opens.
    pub fn start_scan(&mut self, services: SharedServices, run_active: bool) {
        if self.services.is_some() {
            return;
        }
        self.run_active = run_active;
        self.status = Status::Scanning;
        let context = CleanupContext { project: self.project.clone(), request: self.request.clone() };
        let (worker_services, slot) = (Arc::clone(&services), Arc::clone(&self.scan));
        self.services = Some(services);
        std::thread::spawn(move || {
            let result = worker_services.cleanup_discover(&context).map_err(|error| error.to_string());
            *slot.lock().expect("cleanup scan slot") = Some(result);
        });
    }

    pub fn selected_bytes(&self) -> u64 {
        self.targets.iter().filter(|t| self.selected.contains(&t.key)).map(|t| t.bytes).sum()
    }

    pub fn can_delete(&self) -> bool {
        !self.selected.is_empty() && self.status == Status::Idle && !self.run_active
    }

    fn start_delete(&mut self) {
        let Some(services) = self.services.clone().filter(|_| self.can_delete()) else { return };
        let chosen: Vec<CleanupTarget> = self.targets.iter().filter(|t| self.selected.contains(&t.key)).cloned().collect();
        self.status = Status::Deleting;
        self.message = None;
        self.error = None;
        let slot = Arc::clone(&self.delete);
        std::thread::spawn(move || {
            let result = services.cleanup_delete(&chosen).map_err(|error| error.to_string());
            *slot.lock().expect("cleanup delete slot") = Some((chosen, result));
        });
    }

    /// `Some(cleared_fo4)` once a delete finished; true when it removed the FO4 extracted directory, so the caller must clear that setting.
    fn poll(&mut self) -> Option<bool> {
        if let Some(scan) = self.scan.lock().expect("cleanup scan slot").take() {
            match scan {
                Ok(targets) => self.targets = targets,
                Err(error) => self.error = Some(error),
            }
            self.status = Status::Idle;
        }
        let (_, result) = self.delete.lock().expect("cleanup delete slot").take()?;
        self.status = Status::Idle;
        self.delete_finished = true;
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                self.error = Some(error);
                return Some(false);
            }
        };
        let gone = result.deleted_keys;
        self.targets.retain(|t| !gone.contains(&t.key));
        self.selected.clear();
        self.message = Some(format!("Freed {} from {} path(s).", format_gb(result.freed_bytes), result.removed.len()));
        self.error = (!result.failures.is_empty()).then(|| result.failures.join("\n"));
        Some(gone.iter().any(|key| key == "fo4_extracted"))
    }
}

pub fn draw(ui: &Ui, cx: &mut Cx, state: &mut CleanupState) -> DialogResult {
    if let Some(cleared_fo4) = state.poll() {
        if cleared_fo4 && let Err(error) = cx.settings.set_game_extracted_dir("fo4", "") {
            state.error = Some(error.to_string());
        }
        crate::music::panel::end_session(cx.project);
    }
    ui.open_popup(POPUP);
    let viewport = ui.main_viewport();
    let [x, y] = viewport.work_pos();
    let [w, h] = viewport.work_size();
    // SAFETY: plain ImGui calls during a frame; they apply to the next Begin (the popup below).
    unsafe {
        dear_app::imgui::sys::igSetNextWindowPos([x + w * 0.5, y + h * 0.5].into(), Condition::Appearing as i32, [0.5, 0.5].into());
        dear_app::imgui::sys::igSetNextWindowSize([scaled(ui, 720.0), scaled(ui, 430.0)].into(), Condition::Appearing as i32);
    }
    let flags = WindowFlags::NO_SCROLLBAR | WindowFlags::NO_SCROLL_WITH_MOUSE;
    let Some(_popup) = ui.begin_modal_popup_config(POPUP).flags(flags).begin() else {
        return DialogResult::Closed;
    };
    let busy = state.status != Status::Idle;
    let close;
    {
        let _disabled = ui.begin_disabled_with_cond(busy);
        ui.text_wrapped(
            "Select the cache categories to remove. Deleted extracted data must be recreated if it is needed later.",
        );
        ui.separator();
        if state.targets.is_empty() && !busy {
            ui.text_disabled("No safe BACUP cleanup targets were found.");
        }
        draw_grid(ui, state);
        {
            let _off = ui.begin_disabled_with_cond(!state.can_delete());
            if ui.button(format!("Delete selected ({})##cleanup_delete", format_gb(state.selected_bytes()))) {
                state.start_delete();
            }
        }
        ui.same_line();
        close = ui.button("Close##cleanup_close");
        ui.same_line();
        if ui.button("Open Windows Temp##cleanup_temp")
            && let Err(error) = std::process::Command::new("explorer").arg(std::env::temp_dir()).spawn()
        {
            state.error = Some(error.to_string());
        }
        if let Some(message) = &state.message {
            ui.text_colored(semantic_color(ui, "success"), message);
        }
        if let Some(error) = &state.error {
            ui.text_colored(semantic_color(ui, "error"), error);
        }
    }
    match state.status {
        Status::Scanning => overlay(ui, "Calculating cleanup space", "Measuring reclaimable data..."),
        Status::Deleting => overlay(ui, "Deleting selected data", "Removing cleanup categories..."),
        Status::Idle => {}
    }
    if close {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

fn draw_grid(ui: &Ui, state: &mut CleanupState) {
    let height = scaled(ui, 240.0).min((ui.content_region_avail()[1] - scaled(ui, 82.0)).max(scaled(ui, 120.0)));
    ui.child_window("##cleanup_scroll").size([0.0, height]).build(ui, || {
        let options = TableOptions::new().flags(TableFlags::BORDERS | TableFlags::ROW_BG);
        let Some(_table) = ui.begin_table_with_flags("##cleanup_grid", 3, options) else { return };
        ui.table_setup_column_fixed_width("", TableColumnFlags::NO_RESIZE, scaled(ui, 34.0));
        ui.table_setup_column_stretch_weight("Cleanup category", TableColumnFlags::NO_RESIZE, 1.0);
        ui.table_setup_column_fixed_width("Space saved", TableColumnFlags::NO_RESIZE, scaled(ui, 120.0));
        ui.table_headers_row();
        for target in &state.targets {
            ui.table_next_row();
            ui.table_set_column_index(0);
            let mut checked = state.selected.contains(&target.key);
            if ui.checkbox(format!("##cleanup_select_{}", target.key), &mut checked) {
                if checked {
                    state.selected.insert(target.key.clone());
                } else {
                    state.selected.remove(&target.key);
                }
            }
            ui.table_set_column_index(1);
            ui.text_wrapped(&target.label);
            ui.table_set_column_index(2);
            if target.bytes > 0 {
                ui.text_colored(semantic_color(ui, "success"), format_gb(target.bytes));
            } else {
                ui.text_disabled(format_gb(0));
            }
        }
    });
}

fn overlay(ui: &Ui, title: &str, detail: &str) {
    let [x, y] = ui.window_pos();
    let [w, h] = ui.window_size();
    let draw = ui.get_window_draw_list();
    draw.add_rect([x, y], [x + w, y + h], [0.0, 0.0, 0.0, 0.55]).filled(true).build();
    let mut top = y + h * 0.5 - scaled(ui, 20.0);
    for (line, role) in [(title, "text"), (detail, "muted")] {
        let width = ui.calc_text_size(line)[0];
        draw.add_text([x + (w - width) * 0.5, top], semantic_color(ui, role), line);
        top += ui.text_line_height_with_spacing();
    }
}

/// A scanned state on canned services; `scanning` leaves the targets out and the status busy.
fn demo_state(scanning: bool) -> CleanupState {
    let canned = CannedServices::default();
    let mut state = CleanupState { project: "appalachia".into(), ..CleanupState::default() };
    if scanning {
        state.status = Status::Scanning;
    } else {
        let context = CleanupContext { project: state.project.clone(), request: RunRequest::default() };
        state.targets = canned.cleanup_discover(&context).unwrap_or_default();
    }
    state.services = Some(Arc::new(canned));
    state
}

pub fn fixture(name: &str) -> Option<App> {
    let state = match name {
        "cleanup" => {
            let mut state = demo_state(false);
            state.selected = state.targets.iter().take(2).map(|t| t.key.clone()).collect();
            state
        }
        "cleanup-empty" => CleanupState::default(),
        "cleanup-scanning" => demo_state(true),
        "cleanup-deleting" => {
            let mut state = demo_state(false);
            state.selected = state.targets.iter().take(1).map(|t| t.key.clone()).collect();
            state.status = Status::Deleting;
            state
        }
        "cleanup-result-ok" => {
            let mut state = demo_state(false);
            state.targets.remove(0);
            state.message = Some("Freed 90.0 GB from 1 path(s).".into());
            state
        }
        "cleanup-scan-error" => {
            let mut state = CleanupState::default();
            state.error = Some("Could not measure C:\\BACUP: the volume is not ready.".into());
            state
        }
        "cleanup-result-failed" => {
            let mut state = demo_state(false);
            state.message = Some("Freed 0.0 GB from 0 path(s).".into());
            state.error = Some(r"Could not remove C:\BACUP\cache: access is denied".into());
            state
        }
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    app.actions.push(Action::OpenModal(Modal::Cleanup(Box::new(state))));
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanned() -> CleanupState {
        let mut state = CleanupState::default();
        state.start_scan(Arc::new(CannedServices::default()), false);
        while state.status != Status::Idle {
            state.poll();
            std::thread::yield_now();
        }
        state
    }

    #[test]
    fn delete_is_disabled_when_nothing_selected_busy_or_running() {
        let mut state = scanned();
        assert!(!state.can_delete());
        state.selected.insert("cache".into());
        assert!(state.can_delete());
        state.status = Status::Deleting;
        assert!(!state.can_delete());
        state.status = Status::Idle;
        state.run_active = true;
        assert!(!state.can_delete());
    }

    #[test]
    fn delete_removes_targets_and_reports_freed_space() {
        let mut state = scanned();
        state.selected.insert("cache".into());
        state.start_delete();
        assert_eq!(state.status, Status::Deleting);
        let cleared_fo4 = loop {
            if let Some(cleared) = state.poll() {
                break cleared;
            }
            std::thread::yield_now();
        };
        assert!(!cleared_fo4);
        assert_eq!(state.message.as_deref(), Some("Freed 12.0 GB from 1 path(s)."));
        assert_eq!(state.targets.len(), 2);
        assert!(state.selected.is_empty());
    }

    #[test]
    fn poll_prunes_by_deleted_keys_clears_fo4_and_counts_paths() {
        let mut state = scanned();
        let result = CleanupResult {
            freed_bytes: 3 << 30,
            deleted_keys: vec!["cache".into(), "fo4_extracted".into()],
            removed: vec!["a".into(), "b".into(), "c".into()],
            failures: Vec::new(),
        };
        *state.delete.lock().unwrap() = Some((Vec::new(), Ok(result)));
        assert_eq!(state.poll(), Some(true));
        assert_eq!(state.message.as_deref(), Some("Freed 3.0 GB from 3 path(s)."));
        assert!(state.targets.iter().all(|t| t.key != "cache"));
        assert_eq!(state.targets.len(), 2);
    }
}
