//! `IndexHost` for Preferences > Extraction. The host cannot see `Services`, so a start request is queued and `preferences::draw` runs it.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use bacup_driver::services::{ExtractHandle, ExtractResult};
use mk_core::game_profiles::get_profile;
use mk_core::settings::ToolkitSettings;
use serde_json::Value;
use toolkit_shell_modding::settings::indexes::{ExtractRun, ExtractStatus, IndexHost};

pub const MANIFEST_FILE: &str = ".ba2_manifest.json";
const NOT_EXTRACTED: &str = "Not extracted \u{2014} conversions read the game's archives.";
/// Steam updates always write a new mtime; the allowance only absorbs float and FAT32 rounding.
const MTIME_TOLERANCE_SECS: f64 = 2.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingExtract {
    pub game: String,
    pub root: PathBuf,
    pub smart: bool,
}

#[derive(Default)]
struct State {
    handle: Option<ExtractHandle>,
    pending: Vec<PendingExtract>,
    workers: usize,
    output_dir: String,
    start_error: String,
    results_applied: bool,
}

#[derive(Clone, Default)]
pub struct BacupHost(Rc<RefCell<State>>);

impl BacupHost {
    pub fn take_pending(&self) -> Vec<PendingExtract> {
        std::mem::take(&mut self.0.borrow_mut().pending)
    }

    pub fn begin(&self, handle: ExtractHandle, output_dir: &Path) {
        let mut state = self.0.borrow_mut();
        state.handle = Some(handle);
        state.output_dir = output_dir.display().to_string();
        state.start_error.clear();
        state.results_applied = false;
    }

    pub fn fail(&self, message: String) {
        self.0.borrow_mut().start_error = message;
    }

    /// The finished extraction's per-game results, once and only once.
    pub fn take_finished(&self) -> Option<Vec<ExtractResult>> {
        let mut state = self.0.borrow_mut();
        let results = state.handle.as_ref().filter(|h| h.done())?.results();
        if std::mem::replace(&mut state.results_applied, true) {
            return None;
        }
        Some(results)
    }
}

impl IndexHost for BacupHost {
    fn extract_status(&mut self, game: &str, settings: &ToolkitSettings) -> ExtractStatus {
        let paths = settings.get_game_paths(game);
        let text = |key: &str| paths.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        extraction_status(game, Path::new(&text("root_dir")), Path::new(&text("extracted_dir")))
    }

    fn extract_snapshot(&self) -> ExtractRun {
        let state = self.0.borrow();
        let workers = if state.workers == 0 { self.default_workers() } else { state.workers };
        let Some(handle) = &state.handle else {
            return ExtractRun { error: state.start_error.clone(), workers, ..ExtractRun::default() };
        };
        ExtractRun {
            extracting: !handle.done(),
            status: handle.status(),
            progress: handle.progress(),
            error: handle.error().unwrap_or_else(|| state.start_error.clone()),
            output_dir: state.output_dir.clone(),
            workers,
            ..ExtractRun::default()
        }
    }

    fn start_archive_extraction(&mut self, game: &str, settings: &ToolkitSettings, smart: bool, workers: usize) {
        let root = settings.get_game_paths(game).get("root_dir").and_then(Value::as_str).map(PathBuf::from);
        let mut state = self.0.borrow_mut();
        state.workers = workers;
        state.start_error.clear();
        if let Some(root) = root {
            state.pending.push(PendingExtract { game: game.to_owned(), root, smart });
        }
    }
}

/// shortcut: the manifest's `papyrus_source` snapshot is not compared, so a changed loose Papyrus source
/// folder alone does not flag "Updates available"; upgrade when the manifest carries it.
pub fn extraction_status(game: &str, root: &Path, extracted: &Path) -> ExtractStatus {
    let not_extracted = ExtractStatus { text: NOT_EXTRACTED.into(), up_to_date: false };
    if extracted.as_os_str().is_empty() || !extracted.is_dir() {
        return not_extracted;
    }
    let Some(manifest) = std::fs::read_to_string(extracted.join(MANIFEST_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return not_extracted;
    };
    let extracted_at = manifest.get("extracted_at").and_then(Value::as_str).unwrap_or_default();
    let date: String = extracted_at.chars().take(10).collect();
    let data_dir = root.join("Data");
    if !root.as_os_str().is_empty()
        && data_dir.is_dir()
        && get_profile(game).is_some()
    {
        if !manifest_matches(&manifest, &data_dir) {
            return ExtractStatus { text: "Updates available".into(), up_to_date: false };
        }
        let text = if date.is_empty() { "Up to date".to_owned() } else { format!("Up to date ({date})") };
        return ExtractStatus { text, up_to_date: true };
    }
    ExtractStatus { text: if date.is_empty() { "Extracted".into() } else { format!("Extracted ({date})") }, up_to_date: false }
}

fn manifest_matches(manifest: &Value, data_dir: &Path) -> bool {
    if manifest.get("source_dir").and_then(Value::as_str) != Some(&data_dir.display().to_string()) {
        return false;
    }
    let Some(stored) = manifest.get("archives").and_then(Value::as_object).filter(|a| !a.is_empty()) else {
        return false;
    };
    stored.iter().all(|(name, entry)| {
        let Ok(meta) = std::fs::metadata(data_dir.join(name)) else { return false };
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(-1.0, |d| d.as_secs_f64());
        entry.get("size").and_then(Value::as_u64) == Some(meta.len())
            && entry.get("mtime").and_then(Value::as_f64).is_some_and(|stored| (stored - mtime).abs() <= MTIME_TOLERANCE_SECS)
    })
}

pub fn write_manifest(extracted: &Path, data_dir: &Path, archives: &[&str], extracted_at: &str) -> std::io::Result<()> {
    let entries: serde_json::Map<String, Value> = archives
        .iter()
        .map(|name| {
            let meta = std::fs::metadata(data_dir.join(name))?;
            let mtime = meta.modified()?.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            Ok(((*name).to_owned(), serde_json::json!({"size": meta.len(), "mtime": mtime})))
        })
        .collect::<std::io::Result<_>>()?;
    let manifest = serde_json::json!({
        "source_dir": data_dir.display().to_string(),
        "extracted_at": extracted_at,
        "archives": entries,
    });
    std::fs::write(extracted.join(MANIFEST_FILE), manifest.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let (root, extracted) = (dir.join("fo4"), dir.join("extracted"));
        let data = root.join("Data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&extracted).unwrap();
        std::fs::write(data.join("Fallout4 - Main.ba2"), b"archive").unwrap();
        (root, extracted, data)
    }

    #[test]
    fn status_follows_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let (root, extracted, data) = install(dir.path());
        assert_eq!(extraction_status("fo4", &root, &dir.path().join("missing")).text, NOT_EXTRACTED);
        assert_eq!(extraction_status("fo4", &root, &extracted).text, NOT_EXTRACTED);

        write_manifest(&extracted, &data, &["Fallout4 - Main.ba2"], "2026-10-12T09:30:00").unwrap();
        let status = extraction_status("fo4", &root, &extracted);
        assert!(status.up_to_date);
        assert_eq!(status.text, "Up to date (2026-10-12)");

        std::fs::write(data.join("Fallout4 - Main.ba2"), b"archive updated by a patch").unwrap();
        let status = extraction_status("fo4", &root, &extracted);
        assert!(!status.up_to_date);
        assert_eq!(status.text, "Updates available");

        assert_eq!(extraction_status("fo4", Path::new(""), &extracted).text, "Extracted (2026-10-12)");
    }

    #[test]
    fn start_queues_a_job_and_snapshot_reports_the_handle() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("s.json"), dir.path().join("e.json"));
        settings.set_game_root_dir("fo4", "C:/Games/Fallout 4").unwrap();
        let mut host = BacupHost::default();
        host.start_archive_extraction("fo4", &settings, true, 4);
        let pending = host.take_pending();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].smart && pending[0].game == "fo4");
        assert!(host.take_pending().is_empty());

        let handle = ExtractHandle::default();
        handle.report(0.5, "halfway");
        host.begin(handle.clone(), Path::new("C:/out"));
        let run = host.extract_snapshot();
        assert!(run.extracting && run.progress == 0.5 && run.status == "halfway" && run.workers == 4);
        assert!(host.take_finished().is_none());
        handle.finish(Some("boom".into()), Vec::new());
        let run = host.extract_snapshot();
        assert!(!run.extracting && run.error == "boom");
        assert!(host.take_finished().is_some() && host.take_finished().is_none());
    }
}
