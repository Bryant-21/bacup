//! The toolkit's [`IndexHost`]. Cloned handles share one state, so the settings window can apply a finished extraction.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use mk_core::settings::ToolkitSettings;
use mk_index::extract_job::{self, ExtractHandle, ExtractJob};
use serde_json::Value;
use toolkit_shell::settings_window::SettingsWindow;
use crate::settings::indexes::{ExtractRun, ExtractStatus, IndexHost, IndexKey, IndexStatus, RebuildProgress};
use crate::settings::indexes::IndexesSection;

use crate::db_builder::{DbBuilder, DbBuilderConfig, IndexBackend, NativeBackend, VoiceInputs};

struct State {
    app_root: PathBuf,
    db_dir: PathBuf,
    backend: Arc<dyn IndexBackend>,
    extract: Option<ExtractHandle>,
    results_applied: bool,
    output_dir: String,
    workers: usize,
    start_error: String,
    builder: Option<DbBuilder>,
}

#[derive(Clone)]
pub struct ToolkitIndexHost(Rc<RefCell<State>>);

impl ToolkitIndexHost {
    /// Extractions go to `<app_root>/extracted/<game>`.
    pub fn new(app_root: impl Into<PathBuf>, db_dir: impl Into<PathBuf>, backend: Arc<dyn IndexBackend>) -> Self {
        Self(Rc::new(RefCell::new(State {
            app_root: app_root.into(),
            db_dir: db_dir.into(),
            backend,
            extract: None,
            results_applied: false,
            output_dir: String::new(),
            workers: 0,
            start_error: String::new(),
            builder: None,
        })))
    }

    pub fn native(app_root: impl Into<PathBuf>, db_dir: impl Into<PathBuf>) -> Self {
        Self::new(app_root, db_dir, Arc::new(NativeBackend::default()))
    }

    pub fn extracted_output_dir(&self, game: &str) -> PathBuf {
        self.0.borrow().app_root.join("extracted").join(game)
    }

    /// Records each successful game's output as its extracted dir, once per extraction; true when applied.
    pub fn apply_finished(&self, settings: &mut ToolkitSettings) -> bool {
        let mut state = self.0.borrow_mut();
        let Some(results) = state.extract.as_ref().filter(|h| h.done()).map(ExtractHandle::results) else { return false };
        if std::mem::replace(&mut state.results_applied, true) {
            return false;
        }
        for result in results.iter().filter(|r| r.ok) {
            if let Err(error) = settings.set_game_extracted_dir(&result.game, &result.out_dir.display().to_string()) {
                log::error!("Failed to save the extracted dir for {}: {error}", result.game);
            }
        }
        true
    }

    pub fn voice_reference_status(&self, game: &str, settings: &ToolkitSettings) -> IndexStatus {
        let (root, extracted) = game_dirs(settings, game);
        if root.trim().is_empty() {
            return not_built("No game path");
        }
        let Some((data_dir, strings_dir)) = voice_paths(Path::new(root.trim()), extracted.trim()) else {
            return not_built("No Data folder");
        };
        let state = self.0.borrow();
        let inputs = VoiceInputs { game, data_dir: &data_dir, strings_dir: &strings_dir, db_dir: &state.db_dir };
        match state.backend.voice_cache_path(&inputs) {
            Ok(Some(path)) if path.is_file() => built(&path),
            _ => not_built("Not built"),
        }
    }

    fn start_builder(&self, game: &str, settings: &ToolkitSettings, enabled: Vec<IndexKey>) {
        let (root, extracted) = game_dirs(settings, game);
        let mut state = self.0.borrow_mut();
        let mut config = DbBuilderConfig::new(game, &state.db_dir);
        config.game_root = root;
        config.extracted_dir = extracted;
        config.enabled = enabled;
        config.force_rebuild = true;
        let mut builder = DbBuilder::new(config, state.backend.clone());
        builder.start();
        state.builder = Some(builder);
    }
}

fn game_dirs(settings: &ToolkitSettings, game: &str) -> (String, String) {
    let paths = settings.get_game_paths(game);
    let text = |key: &str| paths.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    (text("root_dir"), text("extracted_dir"))
}

/// Mirrors [`DbBuilder`]'s voice phase: `<root>/Data` (or `root` when it is `Data`); Strings from Data, else the extracted dir.
pub(crate) fn voice_paths(root: &Path, extracted: &str) -> Option<(PathBuf, PathBuf)> {
    let mut data_dir = root.join("Data");
    if !data_dir.is_dir() && root.file_name().is_some_and(|n| n.eq_ignore_ascii_case("data")) {
        data_dir = root.to_path_buf();
    }
    if !data_dir.is_dir() {
        return None;
    }
    let mut strings_dir = data_dir.join("Strings");
    if !strings_dir.is_dir() && !extracted.is_empty() {
        let extracted = Path::new(extracted);
        if let Some(found) = [extracted.join("Strings"), extracted.join("Data").join("Strings")].into_iter().find(|c| c.is_dir()) {
            strings_dir = found;
        }
    }
    Some((data_dir, strings_dir))
}

fn not_built(detail: &str) -> IndexStatus {
    IndexStatus { built: false, detail: detail.into() }
}

fn built(path: &Path) -> IndexStatus {
    let size_mb = std::fs::metadata(path).map_or(0, |m| m.len() / (1024 * 1024));
    IndexStatus { built: true, detail: format!("{size_mb} MB") }
}

impl IndexHost for ToolkitIndexHost {
    fn extract_status(&mut self, game: &str, settings: &ToolkitSettings) -> ExtractStatus {
        let (root, extracted) = game_dirs(settings, game);
        let status = extract_job::extraction_status(game, Path::new(&root), Path::new(&extracted));
        ExtractStatus { text: status.text, up_to_date: status.up_to_date }
    }

    fn extract_snapshot(&self) -> ExtractRun {
        let state = self.0.borrow();
        let workers = if state.workers == 0 { self.default_workers() } else { state.workers };
        let Some(handle) = &state.extract else {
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
        let (root, _) = game_dirs(settings, game);
        let out_dir = self.extracted_output_dir(game);
        let mut state = self.0.borrow_mut();
        state.workers = workers;
        state.start_error.clear();
        if root.is_empty() {
            state.start_error = "No game path set.".into();
            return;
        }
        if let Err(error) = std::fs::create_dir_all(&out_dir) {
            state.start_error = format!("Cannot create {}: {error}", out_dir.display());
            return;
        }
        let job = ExtractJob { game: game.to_owned(), root: PathBuf::from(root), out_dir: out_dir.clone(), smart };
        match extract_job::extract_games(&[job]) {
            Ok(handle) => {
                state.extract = Some(handle);
                state.results_applied = false;
                state.output_dir = out_dir.display().to_string();
            }
            Err(error) => state.start_error = error,
        }
    }

    fn can_rebuild(&self) -> bool {
        true
    }

    fn index_status(&self, game: &str, key: IndexKey, settings: &ToolkitSettings) -> IndexStatus {
        match key {
            IndexKey::VoiceReference => self.voice_reference_status(game, settings),
            IndexKey::Swf => {
                let path = self.0.borrow().db_dir.join(format!("{game}_swf_shapes.db"));
                if path.is_file() { built(&path) } else { not_built("Not built") }
            }
        }
    }

    fn start_rebuild(&mut self, game: &str, settings: &ToolkitSettings, only: Option<IndexKey>, enabled: &[IndexKey]) {
        let keys = only.map_or_else(|| enabled.to_vec(), |key| vec![key]);
        self.start_builder(game, settings, keys);
    }

    fn rebuild_progress(&mut self) -> Option<RebuildProgress> {
        let mut state = self.0.borrow_mut();
        let snapshot = state.builder.as_ref()?.snapshot();
        // The result shows for the one frame that sees `done`, then the index list returns.
        if snapshot.done
            && let Some(mut builder) = state.builder.take()
        {
            builder.join();
        }
        Some(RebuildProgress {
            phase: snapshot.phase,
            progress: snapshot.progress as f32,
            status: snapshot.status,
            done: snapshot.done,
            error: (!snapshot.error.is_empty()).then_some(snapshot.error),
        })
    }
}

pub fn settings_window_with_index_host(index_host: ToolkitIndexHost, env_path: Option<PathBuf>) -> SettingsWindow {
    let section = IndexesSection::new(index_host.clone());
    crate::settings::settings_window(Some(Box::new(section)), env_path).with_before_draw(move |settings| {
        index_host.apply_finished(settings);
    })
}
