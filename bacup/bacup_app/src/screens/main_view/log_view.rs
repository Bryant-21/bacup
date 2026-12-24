use bacup_driver::LogLevel;
use dear_app::imgui::Ui;
use ui_kit::log_panel::{Level, LogPanel};

use super::run_state::RunState;

pub struct LogView {
    panel: LogPanel,
    synced: u64,
}

impl LogView {
    pub fn new(id: &str) -> Self {
        Self { panel: LogPanel::new(id), synced: 0 }
    }

    pub fn panel(&self) -> &LogPanel {
        &self.panel
    }

    pub fn sync(&mut self, run: &RunState) {
        let fresh = run.log_total.saturating_sub(self.synced) as usize;
        for line in run.log.iter().skip(run.log.len().saturating_sub(fresh)) {
            self.panel.push(level(line.level), line.message.clone());
        }
        self.synced = run.log_total;
    }

    pub fn draw(&mut self, ui: &Ui) {
        self.panel.draw(ui);
    }
}

fn level(level: LogLevel) -> Level {
    match level {
        LogLevel::Debug => Level::Debug,
        LogLevel::Info => Level::Info,
        LogLevel::Warn => Level::Warn,
        LogLevel::Error => Level::Error,
    }
}

#[cfg(test)]
mod tests {
    use bacup_driver::{LogEvent, RunEvent};

    use super::*;

    fn log(level: LogLevel, message: &str) -> RunEvent {
        RunEvent::Log(LogEvent { level, message: message.into() })
    }

    #[test]
    fn sync_is_incremental_and_keeps_levels() {
        let mut run = RunState::default();
        let mut view = LogView::new("t");
        run.apply(&log(LogLevel::Info, "one"));
        view.sync(&run);
        view.sync(&run);
        run.apply(&log(LogLevel::Error, "two"));
        view.sync(&run);
        assert_eq!(view.panel().text(), "[INFO] one\n[ERROR] two");
    }

    #[test]
    fn clear_survives_a_sync_without_new_lines() {
        let mut run = RunState::default();
        let mut view = LogView::new("t");
        run.apply(&log(LogLevel::Warn, "w"));
        view.sync(&run);
        view.panel.clear();
        view.sync(&run);
        assert!(view.panel().is_empty());
    }
}
