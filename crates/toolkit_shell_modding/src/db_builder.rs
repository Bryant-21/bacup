//! Index rebuilds for first-run setup and the Indexes page; the heavy work sits behind [`IndexBackend`] so tests can fake it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use audio_native::voice_reference::{self, VoiceIndexBackend, VoiceReferenceRequest};
use crate::settings::indexes::IndexKey;

pub struct VoiceInputs<'a> {
    pub game: &'a str,
    pub data_dir: &'a Path,
    pub strings_dir: &'a Path,
    pub db_dir: &'a Path,
}

pub type Progress<'a> = &'a mut dyn FnMut(usize, usize, &str);

pub trait IndexBackend: Send + Sync {
    /// Writes `<db_dir>/<game>_swf_shapes.db`.
    fn build_swf(&self, game: &str, extracted_dir: Option<&Path>, db_dir: &Path, log: &dyn Fn(&str)) -> Result<(), String>;

    fn voice_cache_path(&self, inputs: &VoiceInputs) -> Result<Option<PathBuf>, String>;

    /// Returns the index's line count.
    fn build_voice_reference(&self, inputs: &VoiceInputs, force: bool, progress: Progress) -> Result<usize, String>;
}

/// The voice reference step needs a [`VoiceIndexBackend`] from [`NativeBackend::with_voice_backend`].
#[derive(Default)]
pub struct NativeBackend {
    voice: Option<Box<dyn VoiceIndexBackend + Send + Sync>>,
}

impl NativeBackend {
    pub fn with_voice_backend(voice: Box<dyn VoiceIndexBackend + Send + Sync>) -> Self {
        Self { voice: Some(voice) }
    }
}

impl IndexBackend for NativeBackend {
    fn build_swf(&self, game: &str, extracted_dir: Option<&Path>, db_dir: &Path, log: &dyn Fn(&str)) -> Result<(), String> {
        mk_index::swf::build_game_db(game, extracted_dir, db_dir, log).map(|_| ()).map_err(|e| e.to_string())
    }

    fn voice_cache_path(&self, inputs: &VoiceInputs) -> Result<Option<PathBuf>, String> {
        voice_reference::voice_reference_sqlite_cache_path(&voice_request(inputs))
    }

    fn build_voice_reference(&self, inputs: &VoiceInputs, force: bool, progress: Progress) -> Result<usize, String> {
        let backend = self.voice.as_deref().ok_or("no voice reference index backend is available")?;
        let index = voice_reference::build_voice_reference(&voice_request(inputs), backend, force, Some(progress))?;
        Ok(index.lines.len())
    }
}

fn voice_request<'a>(inputs: &'a VoiceInputs) -> VoiceReferenceRequest<'a> {
    let mut request = VoiceReferenceRequest::new(inputs.game, inputs.data_dir);
    request.strings_dir = Some(inputs.strings_dir);
    request.db_dir = Some(inputs.db_dir);
    request
}

#[derive(Clone)]
pub struct DbBuilderConfig {
    pub game: String,
    pub game_root: String,
    pub extracted_dir: String,
    pub db_dir: PathBuf,
    /// Indexes to build; they always run in [`IndexKey::ALL`] order.
    pub enabled: Vec<IndexKey>,
    pub force_rebuild: bool,
}

impl DbBuilderConfig {
    pub fn new(game: &str, db_dir: impl Into<PathBuf>) -> Self {
        Self {
            game: game.to_string(),
            game_root: String::new(),
            extracted_dir: String::new(),
            db_dir: db_dir.into(),
            enabled: IndexKey::ALL.to_vec(),
            force_rebuild: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuildState {
    pub progress: f64,
    pub status: String,
    /// `idle`, a phase name (`swf`, `voice_reference`), `done` or `error`.
    pub phase: String,
    pub done: bool,
    pub error: String,
}

impl Default for BuildState {
    fn default() -> Self {
        Self { progress: 0.0, status: "Waiting...".into(), phase: "idle".into(), done: false, error: String::new() }
    }
}

fn phase_name(key: IndexKey) -> &'static str {
    match key {
        IndexKey::Swf => "swf",
        IndexKey::VoiceReference => "voice_reference",
    }
}

#[derive(Clone, Copy)]
struct Span {
    start: f64,
    end: f64,
}

impl Span {
    fn at(self, ratio: f64) -> f64 {
        self.start + ratio * (self.end - self.start)
    }
}

struct Shared {
    state: Mutex<BuildState>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, BuildState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set(&self, progress: Option<f64>, status: Option<&str>, phase: Option<&str>) {
        let mut state = self.lock();
        if let Some(p) = progress {
            state.progress = p;
        }
        if let Some(s) = status {
            state.status = s.to_string();
        }
        if let Some(p) = phase {
            state.phase = p.to_string();
        }
    }
}

pub struct DbBuilder {
    config: DbBuilderConfig,
    backend: Arc<dyn IndexBackend>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl DbBuilder {
    pub fn new(config: DbBuilderConfig, backend: Arc<dyn IndexBackend>) -> Self {
        Self { config, backend, shared: Arc::new(Shared { state: Mutex::new(BuildState::default()) }), thread: None }
    }

    pub fn native(config: DbBuilderConfig) -> Self {
        Self::new(config, Arc::new(NativeBackend::default()))
    }

    pub fn snapshot(&self) -> BuildState {
        self.shared.lock().clone()
    }

    pub fn progress(&self) -> f64 {
        self.shared.lock().progress
    }

    pub fn status(&self) -> String {
        self.shared.lock().status.clone()
    }

    pub fn phase(&self) -> String {
        self.shared.lock().phase.clone()
    }

    pub fn done(&self) -> bool {
        self.shared.lock().done
    }

    pub fn error(&self) -> String {
        self.shared.lock().error.clone()
    }

    pub fn start(&mut self) {
        let job = self.job();
        self.thread = Some(std::thread::spawn(move || job.run()));
    }

    pub fn run_blocking(&self) {
        self.job().run();
    }

    /// Skips the final done/error bookkeeping.
    pub fn run_phase(&self, key: IndexKey) -> Result<(), String> {
        self.job().phase(key, Span { start: 0.0, end: 1.0 })
    }

    pub fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn job(&self) -> Job {
        Job { config: self.config.clone(), backend: self.backend.clone(), shared: self.shared.clone() }
    }

    pub fn compute_progress_ranges(&self) -> Vec<(IndexKey, (f64, f64))> {
        progress_ranges(&self.config.enabled)
    }
}

pub fn progress_ranges(enabled: &[IndexKey]) -> Vec<(IndexKey, (f64, f64))> {
    let keys: Vec<IndexKey> = IndexKey::ALL.into_iter().filter(|k| enabled.contains(k)).collect();
    let n = keys.len() as f64;
    keys.into_iter().enumerate().map(|(i, k)| (k, (i as f64 / n, (i as f64 + 1.0) / n))).collect()
}

/// A 0..1 ratio from a build log line: `1,234/5,678` first, then `(42%)` or `42%`.
pub fn parse_line_ratio(line: &str) -> Option<f64> {
    if let Some(token) = line.split_whitespace().find(|t| t.contains('/')) {
        let ratio = token.split_once('/').and_then(|(num, den)| {
            let parse = |s: &str| s.replace(',', "").parse::<u64>().ok();
            let (num, den) = (parse(num)?, parse(den)?);
            (den != 0).then(|| num as f64 / den as f64)
        });
        if ratio.is_some() {
            return ratio;
        }
    }
    percent_in(line, true).or_else(|| percent_in(line, false)).map(|pct| pct as f64 / 100.0)
}

fn percent_in(line: &str, parenthesised: bool) -> Option<u64> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let before = start.checked_sub(1).map(|b| bytes[b]);
        let followed = bytes.get(i) == Some(&b'%');
        let ok = if parenthesised {
            before == Some(b'(') && bytes.get(i + 1) == Some(&b')')
        } else {
            before.is_none_or(|b| !(b.is_ascii_alphanumeric() || b == b'_'))
        };
        if followed && ok {
            return line[start..i].parse().ok();
        }
    }
    None
}

fn remove_if_file(path: &Path) {
    if path.is_file() {
        match fs::remove_file(path) {
            Ok(()) => log::info!("Deleted old {} for rebuild", path.display()),
            Err(e) => log::warn!("Could not delete {}: {e}", path.display()),
        }
    }
}

struct Job {
    config: DbBuilderConfig,
    backend: Arc<dyn IndexBackend>,
    shared: Arc<Shared>,
}

impl Job {
    fn run(&self) {
        let ranges = progress_ranges(&self.config.enabled);
        if ranges.is_empty() {
            let mut state = self.shared.lock();
            state.progress = 1.0;
            state.status = "No indexes selected.".into();
            state.phase = "done".into();
            state.done = true;
            return;
        }
        let mut failure = None;
        for (key, (start, end)) in ranges {
            if let Err(e) = self.phase(key, Span { start, end }) {
                log::error!("Database build failed: {e}");
                failure = Some(e);
                break;
            }
        }
        let mut state = self.shared.lock();
        state.done = true;
        match failure {
            Some(e) => {
                state.status = format!("Error: {e}");
                state.phase = "error".into();
                state.error = e;
            }
            None => {
                state.progress = 1.0;
                state.status = "All databases built successfully.".into();
                state.phase = "done".into();
            }
        }
    }

    fn phase(&self, key: IndexKey, span: Span) -> Result<(), String> {
        match key {
            IndexKey::Swf => self.swf(span),
            IndexKey::VoiceReference => self.voice_reference(span),
        }
    }

    fn game(&self) -> &str {
        &self.config.game
    }

    fn game_root(&self) -> Option<PathBuf> {
        (!self.config.game_root.is_empty()).then(|| PathBuf::from(&self.config.game_root))
    }

    fn extracted_dir(&self) -> Option<PathBuf> {
        if !self.config.extracted_dir.is_empty() {
            return Some(PathBuf::from(&self.config.extracted_dir));
        }
        self.game_root().map(|root| root.join("Data"))
    }

    fn db_path(&self, suffix: &str) -> PathBuf {
        self.config.db_dir.join(format!("{}_{suffix}", self.game()))
    }

    fn skip(&self, span: Span, status: &str) -> Result<(), String> {
        self.shared.set(Some(span.end), Some(status), None);
        Ok(())
    }

    fn begin(&self, span: Span, status: &str, key: IndexKey) {
        self.shared.set(Some(span.start), Some(status), Some(phase_name(key)));
    }

    /// A failure goes into the status and the other indexes still build.
    fn swf(&self, span: Span) -> Result<(), String> {
        self.begin(span, "Building SWF shape library...", IndexKey::Swf);
        if self.config.force_rebuild {
            remove_if_file(&self.db_path("swf_shapes.db"));
        }
        let on_line = |line: &str| {
            let line = line.trim();
            if line.is_empty() {
                return;
            }
            self.shared.set(None, Some(line), None);
            if let Some(ratio) = parse_line_ratio(line) {
                self.shared.set(Some(span.at(ratio).min(span.end)), None, None);
            }
        };
        match self.backend.build_swf(self.game(), self.extracted_dir().as_deref(), &self.config.db_dir, &on_line) {
            Ok(()) => self.shared.set(Some(span.end), Some("swf build complete"), None),
            Err(e) => {
                log::warn!("swf build failed: {e}");
                self.shared.set(Some(span.end), Some(&format!("swf build failed: {e}")), None);
            }
        }
        Ok(())
    }

    fn voice_reference(&self, span: Span) -> Result<(), String> {
        self.begin(span, "Building voice reference index...", IndexKey::VoiceReference);
        let Some((data_dir, strings_dir)) = self.voice_paths() else {
            return self.skip(span, "No game Data folder found - skipping voice reference index.");
        };
        let inputs =
            VoiceInputs { game: self.game(), data_dir: &data_dir, strings_dir: &strings_dir, db_dir: &self.config.db_dir };
        let cached = self.backend.voice_cache_path(&inputs)?;
        if !self.config.force_rebuild && cached.is_some_and(|p| p.is_file()) {
            return self.skip(span, "Voice reference index already exists - skipping.");
        }
        let mut on_progress = |current: usize, total: usize, message: &str| {
            let ratio = current as f64 / (total as f64).max(1.0);
            self.shared.set(Some(span.at(ratio).min(span.end)), Some(message), Some("voice_reference"));
        };
        let lines = self.backend.build_voice_reference(&inputs, self.config.force_rebuild, &mut on_progress)?;
        self.shared.set(Some(span.end), Some(&format!("Voice reference index complete: {lines} voice line(s).")), None);
        Ok(())
    }

    fn voice_paths(&self) -> Option<(PathBuf, PathBuf)> {
        let root = self.game_root()?;
        let mut data_dir = root.join("Data");
        if !data_dir.is_dir() && root.file_name().is_some_and(|n| n.eq_ignore_ascii_case("data")) {
            data_dir = root;
        }
        if !data_dir.is_dir() {
            return None;
        }
        let mut strings_dir = data_dir.join("Strings");
        if !strings_dir.is_dir() && !self.config.extracted_dir.is_empty() {
            let extracted = Path::new(&self.config.extracted_dir);
            if let Some(found) =
                [extracted.join("Strings"), extracted.join("Data").join("Strings")].into_iter().find(|c| c.is_dir())
            {
                strings_dir = found;
            }
        }
        Some((data_dir, strings_dir))
    }
}
