//! The run log over `ui_kit::crash`: `bacup-YYYYMMDD-HHMMSS-pid<pid>.log` in the logs dir gets every `log` record, panic and unhandled exception.

use std::path::{Path, PathBuf};

pub use ui_kit::crash::run_log_path;

/// Returns the log path, or `None` after a warning on stderr: the app continues without a log file.
pub fn install(log_dir: &Path) -> Option<PathBuf> {
    let path = ui_kit::crash::install(log_dir, "bacup")?;
    log::info!(target: "bacup.crash_diagnostics", "Fatal error logging enabled: {}", path.display());
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_log_records_and_panics_reach_the_run_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = install(dir.path()).expect("log file");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("bacup-") && name.contains("-pid") && name.ends_with(".log"), "{name}");

        log::warn!(target: "regen", "regen warning for logger test");
        let _ = std::panic::catch_unwind(|| panic!("boom for crash test"));
        let _ = std::panic::take_hook();

        let log = std::fs::read_to_string(&path).unwrap();
        assert!(log.contains("Fatal error logging enabled"));
        assert!(log.contains("WARNING  [regen] regen warning for logger test"), "{log}");
        assert!(log.contains("CRITICAL [unhandled] Unhandled exception in thread"));
        assert!(log.contains("boom for crash test"));
        assert!(log.contains("driver_log_records_and_panics_reach_the_run_log"));
    }

    #[test]
    fn unusable_log_dir_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(install(&file.join("logs")).is_none());
    }
}
