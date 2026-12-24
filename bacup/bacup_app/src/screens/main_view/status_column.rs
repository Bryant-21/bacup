use bacup_driver::PhaseStatus;
use dear_app::imgui::{ChildFlags, MouseCursor, StyleColor, Ui};
use ui_kit::widgets::{heading, scaled, semantic_color, status_indicator};

use super::log_view::LogView;
use super::progress_estimate::LocalTime;
use super::run_state::{PhaseBar, PhaseRow, RunState};

pub const DEFAULT_LOG_FRACTION: f32 = 0.35;
const MIN_LOG_HEIGHT: f32 = 200.0;
const MIN_LOG_SHARE: f32 = 0.60;
const MAX_LOG_SHARE: f32 = 0.75;

pub struct StatusView<'a> {
    pub run: &'a mut RunState,
    pub can_convert: bool,
    pub show_logs: bool,
    pub log: &'a mut LogView,
    pub log_fraction: &'a mut f32,
    pub phases_drawn: &'a mut usize,
    /// A line shown under the heading whatever the run state, e.g. the Fallout 76 download's progress.
    pub notice: Option<String>,
}

pub fn local_now() -> LocalTime {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    LocalTime { year: now.year(), month: now.month(), day: now.day(), hour: now.hour(), minute: now.minute(), second: now.second() }
}

/// The log region's height: `fraction` of the pane, never under 200px (or 60% of the pane).
pub fn log_height(fraction: f32, available: f32, min_height: f32) -> f32 {
    (fraction * available).max(min_height.min(available * MIN_LOG_SHARE))
}

pub fn draw(ui: &Ui, view: StatusView) {
    let StatusView { run, can_convert, show_logs, log, log_fraction, phases_drawn, notice } = view;
    draw_overall(ui, run);

    let available = ui.content_region_avail()[1];
    let splitter = scaled(ui, 6.0);
    let spacing = ui.clone_style().item_spacing()[1];
    let min_log = scaled(ui, MIN_LOG_HEIGHT).min(available * MIN_LOG_SHARE);
    let log_h = log_height(*log_fraction, available, min_log);
    let rows: Vec<&PhaseRow> = run.visible_phases().collect();
    // With no phases to list the card shrinks to its one line and the log takes the rest of the column.
    let idle = rows.is_empty();
    let top_h = if show_logs && !idle { scaled(ui, 80.0).max(available - log_h - splitter - 2.0 * spacing) } else { 0.0 };
    let flags = if idle { ChildFlags::BORDERS | ChildFlags::AUTO_RESIZE_Y } else { ChildFlags::BORDERS };

    ui.child_window("progress##appalachia").size([0.0, top_h]).child_flags(flags).build(ui, || {
        heading(ui, "Run status", 17.0);
        if let Some(notice) = &notice {
            ui.text_wrapped(notice);
        }
        if idle {
            let message = if run.is_running() { "Starting…" } else if can_convert { "Ready to convert" } else { "Complete setup to convert" };
            ui.text_disabled(message);
        } else {
            ui.separator();
        }
        for row in &rows {
            draw_phase_row(ui, row);
        }
        if rows.len() > *phases_drawn {
            ui.set_scroll_here_y(1.0);
        }
        *phases_drawn = rows.len();
    });

    if !show_logs {
        return;
    }
    if idle {
        ui.child_window("log##appalachia").child_flags(ChildFlags::BORDERS).build(ui, || {
            heading(ui, "Conversion log", 17.0);
            log.draw(ui);
        });
        return;
    }
    ui.invisible_button("status_splitter##appalachia", [-1.0, splitter]);
    if ui.is_item_active() && available > 0.0 {
        let moved = ui.io().mouse_delta()[1];
        *log_fraction = (log_h - moved).clamp(min_log, MAX_LOG_SHARE * available) / available;
    }
    if ui.is_item_hovered() {
        ui.set_mouse_cursor(Some(MouseCursor::ResizeNS));
    }
    ui.child_window("log##appalachia").size([0.0, log_h]).child_flags(ChildFlags::BORDERS).build(ui, || {
        heading(ui, "Conversion log", 17.0);
        log.draw(ui);
    });
}

fn draw_overall(ui: &Ui, run: &mut RunState) {
    let Some(overall) = run.overall(local_now()) else { return };
    ui.progress_bar(overall.fraction).size([-1.0, 0.0]).overlay_text(overall.label).build();
    if ui.is_item_hovered() {
        ui.set_tooltip(
            "Weighted by approximate phase durations. Parallel phases count independently; \
             100% means conversion and final cleanup succeeded.",
        );
    }
    if overall.running || run.succeeded {
        ui.text_wrapped(&overall.message);
    } else {
        ui.text_disabled(&overall.message);
    }
    for eta in &overall.etas {
        ui.text_disabled(eta);
    }
    ui.separator();
}

fn draw_phase_row(ui: &Ui, row: &PhaseRow) {
    let _id = ui.push_id(row.key.as_str());
    let role = match row.progress.status {
        PhaseStatus::Completed => "success",
        PhaseStatus::Error => "error",
        PhaseStatus::Running => "accent",
        _ => "muted",
    };
    status_indicator(ui, row.label(), role);
    let bar = match row.bar() {
        PhaseBar::None => None,
        PhaseBar::Complete => Some(1.0),
        PhaseBar::Determinate(fraction) => Some(fraction),
        PhaseBar::Indeterminate => Some(-(ui.time() as f32)),
    };
    if let Some(fraction) = bar {
        ui.progress_bar(fraction).size([-1.0, scaled(ui, 7.0)]).overlay_text("").build();
    }
    match row.position_text() {
        Some(position) => ui.text_disabled(format!("{}  -  phase {position}", row.count_text())),
        None => ui.text_disabled(row.count_text()),
    }
    let detail = row.detail();
    if !detail.is_empty() {
        let _muted = ui.push_style_color(StyleColor::Text, semantic_color(ui, "muted"));
        ui.text_wrapped(&detail);
        if !row.progress.current_item.is_empty() && ui.is_item_hovered() {
            ui.set_tooltip(&row.progress.current_item);
        }
    }
    ui.spacing();
}
