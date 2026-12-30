//! One project's run as the main view shows it: a reducer over [`RunEvent`].

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::time::Instant;

use bacup_driver::regen::chain::{chain_phase_name, split_chain_phase};
use bacup_driver::{FinalReport, LogEvent, LogLevel, PairId, PhaseProgress, PhaseStatus, PreflightResult, ResumePhase, RunEvent};

use super::progress_estimate::{LocalTime, ProgressEstimate, WeightOptions, chain_phase_key, estimated_phase_weights};

pub const LOG_CAP: usize = 5000;
const INITIAL_STATUS: &str = "Starting conversion";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunPhaseView {
    #[default]
    Idle,
    Running,
    Error,
    Cancelled,
    Completed,
    PreflightFailed,
}

/// `progress.phase_name` holds the normalized label.
#[derive(Clone, Debug, PartialEq)]
pub struct PhaseRow {
    pub key: String,
    pub progress: PhaseProgress,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PhaseBar {
    None,
    Complete,
    Determinate(f32),
    Indeterminate,
}

impl PhaseRow {
    pub fn label(&self) -> &str {
        &self.progress.phase_name
    }

    /// Batch phases run as one native call and never set item counts: a running one without a total sweeps, a completed one is full.
    pub fn bar(&self) -> PhaseBar {
        let phase = &self.progress;
        match phase.status {
            PhaseStatus::Completed => PhaseBar::Complete,
            PhaseStatus::Running if phase.total_items > 0 => {
                PhaseBar::Determinate((phase.completed_items as f32 / phase.total_items as f32).clamp(0.0, 1.0))
            }
            PhaseStatus::Running => PhaseBar::Indeterminate,
            _ => PhaseBar::None,
        }
    }

    pub fn status_word(&self) -> &'static str {
        match self.progress.status {
            PhaseStatus::Pending => "Pending",
            PhaseStatus::Running => "Running",
            PhaseStatus::Completed => "Completed",
            PhaseStatus::Error => "Error",
            PhaseStatus::Cancelled => "Cancelled",
            PhaseStatus::Skipped => "Skipped",
        }
    }

    /// `37/77`: the phase's place in the run, when the driver numbered it.
    pub fn position_text(&self) -> Option<String> {
        position_text(&self.progress)
    }

    /// `x / y`, or the status word when the phase has no total.
    pub fn count_text(&self) -> String {
        let phase = &self.progress;
        match (phase.status, phase.total_items) {
            (PhaseStatus::Completed, total) if total > 0 => format!("{} / {}", grouped(total), grouped(total)),
            (_, 0) => self.status_word().to_owned(),
            (_, total) => format!("{} / {}", grouped(phase.completed_items), grouped(total)),
        }
    }

    /// The current item's file name while running; the error text on error.
    pub fn detail(&self) -> String {
        match self.progress.status {
            PhaseStatus::Error => {
                self.progress.error.clone().filter(|error| !error.is_empty()).unwrap_or_else(|| "Phase failed".into())
            }
            PhaseStatus::Running => basename(&self.progress.current_item).to_owned(),
            _ => String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunError {
    pub message: String,
    pub details: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub mod_path: PathBuf,
    pub report: FinalReport,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Overall {
    pub fraction: f32,
    /// `Overall progress (estimated): 42%`; `(estimated)` while below 100%.
    pub label: String,
    /// Running phases joined by ` | `, `Conversion complete`, or `Conversion stopped before completion`.
    pub message: String,
    pub running: bool,
    /// `<phase>: <eta>` for each running phase with an ETA, only while running.
    pub etas: Vec<String>,
}

#[derive(Debug)]
pub struct RunState {
    pub view: RunPhaseView,
    /// The last `status` event (`Starting conversion` until one arrives).
    pub status: String,
    pub phases: Vec<PhaseRow>,
    /// The last run finished with exit code 0 and was not cancelled.
    pub succeeded: bool,
    /// Set by an `error` event; the error popup shows while it is `Some` (see [`RunState::dismiss_error`]).
    pub error: Option<RunError>,
    /// Set by `complete`; the completion popup shows while it is `Some`.
    pub completion: Option<Completion>,
    /// Set by `preflight_failed`; the preflight modal shows while it is `Some`.
    pub preflight: Option<PreflightResult>,
    /// Last [`LOG_CAP`] lines; `log_total` counts every line ever pushed so a view can sync incrementally.
    pub log: VecDeque<LogEvent>,
    pub log_total: u64,
    weights: BTreeMap<String, f64>,
    estimate: ProgressEstimate,
    clock: Instant,
}

impl Default for RunState {
    fn default() -> Self {
        let weights = estimated_phase_weights(&WeightOptions::new(PairId::Fo76Fo4));
        Self {
            view: RunPhaseView::Idle,
            status: INITIAL_STATUS.into(),
            phases: Vec::new(),
            succeeded: false,
            error: None,
            completion: None,
            preflight: None,
            log: VecDeque::new(),
            log_total: 0,
            estimate: ProgressEstimate::new(weights.clone()),
            weights,
            clock: Instant::now(),
        }
    }
}

impl RunState {
    /// Without this call the first event of a new run starts it with the previous budget (the default one for a fresh state).
    pub fn begin_run(&mut self, weights: BTreeMap<String, f64>) {
        self.weights = weights;
        self.reset();
    }

    fn reset(&mut self) {
        self.view = RunPhaseView::Running;
        self.status = INITIAL_STATUS.into();
        self.phases.clear();
        self.succeeded = false;
        self.error = None;
        self.completion = None;
        self.preflight = None;
        self.estimate = ProgressEstimate::new(self.weights.clone());
    }

    pub fn is_running(&self) -> bool {
        self.view == RunPhaseView::Running
    }

    pub fn dismiss_error(&mut self) {
        self.error = None;
    }

    pub fn dismiss_completion(&mut self) {
        self.completion = None;
    }

    pub fn dismiss_preflight(&mut self) {
        self.preflight = None;
    }

    /// Phases the status column lists: those that have started (pending and skipped are hidden).
    pub fn visible_phases(&self) -> impl Iterator<Item = &PhaseRow> {
        self.phases.iter().filter(|row| !matches!(row.progress.status, PhaseStatus::Pending | PhaseStatus::Skipped))
    }

    /// The first running phase that can be repeated from the files on disk: the plugin is written just before Build Precombines.
    pub fn resume_point(&self) -> Option<ResumePhase> {
        use ResumePhase::*;
        let running = |phase: &ResumePhase| self.phases.iter().any(|row| row.progress.status == PhaseStatus::Running && row.label() == phase.label());
        [Precombine, Previs, Animtext, Lodgen, Pack, Deploy].into_iter().find(running)
    }

    pub fn apply(&mut self, event: &RunEvent) {
        self.apply_at(event, self.clock.elapsed().as_secs_f64());
    }

    pub fn apply_at(&mut self, event: &RunEvent, now: f64) {
        if self.view != RunPhaseView::Running {
            self.reset();
        }
        match event {
            RunEvent::Status { message } => self.status = message.clone(),
            RunEvent::Log(line) => self.push_log(line.level, line.message.clone()),
            RunEvent::PhaseStart { data } => {
                self.push_log(LogLevel::Info, format!("Starting {}", log_phase_label(data)));
                self.apply_phase(data, now, true);
            }
            RunEvent::ItemProgress { data } => self.apply_phase(data, now, false),
            RunEvent::PhaseComplete { data } => {
                let level = if data.status == PhaseStatus::Error { LogLevel::Error } else { LogLevel::Info };
                self.push_log(level, phase_complete_message(data));
                self.apply_phase(data, now, true);
            }
            RunEvent::Error { message, details } => {
                self.error = Some(RunError { message: message.clone(), details: details.clone() });
                self.succeeded = false;
                self.status = "Conversion stopped".into();
                self.view = RunPhaseView::Error;
            }
            RunEvent::PreflightFailed(report) => {
                self.preflight = Some(report.clone());
                self.view = RunPhaseView::PreflightFailed;
            }
            RunEvent::Complete { mod_path, summary } => {
                self.succeeded = summary.exit_code == 0 && !summary.cancelled;
                self.completion = Some(Completion { mod_path: mod_path.clone(), report: summary.clone() });
                self.view = if summary.cancelled { RunPhaseView::Cancelled } else { RunPhaseView::Completed };
            }
        }
    }

    /// `lifecycle`: a start or complete event; plain item progress may not reopen a finished phase.
    fn apply_phase(&mut self, data: &PhaseProgress, now: f64, lifecycle: bool) {
        let (key, label) = phase_key_and_label(data);
        let mut progress = data.clone();
        progress.phase_name = label;
        match self.phases.iter_mut().find(|row| row.key == key) {
            Some(row) => {
                let finished =
                    matches!(row.progress.status, PhaseStatus::Completed | PhaseStatus::Error | PhaseStatus::Cancelled);
                if finished && !lifecycle {
                    return;
                }
                row.progress = progress;
            }
            None => self.phases.push(PhaseRow { key: key.clone(), progress }),
        }
        let row = self.phases.iter().find(|row| row.key == key).expect("row was just stored");
        self.estimate.update(&key, &row.progress, now);
    }

    fn push_log(&mut self, level: LogLevel, message: String) {
        // Run events reach the window directly, not through `log`; mirror them so the run log file has every line.
        let file_level = match level {
            LogLevel::Debug => log::Level::Debug,
            LogLevel::Info => log::Level::Info,
            LogLevel::Warn => log::Level::Warn,
            LogLevel::Error => log::Level::Error,
        };
        log::log!(target: "bacup.run", file_level, "{message}");
        self.log.push_back(LogEvent { level, message });
        self.log_total += 1;
        if self.log.len() > LOG_CAP {
            self.log.pop_front();
        }
    }

    /// `None` while there is nothing to show: not running, no phases, last run not succeeded.
    pub fn overall(&mut self, wall: LocalTime) -> Option<Overall> {
        self.overall_at(self.clock.elapsed().as_secs_f64(), wall)
    }

    pub fn overall_at(&mut self, now: f64, wall: LocalTime) -> Option<Overall> {
        let running = self.is_running();
        if !running && self.phases.is_empty() && !self.succeeded {
            return None;
        }
        let fraction = if self.succeeded { 1.0 } else { self.estimate.fraction(now, running) };
        let message = if running {
            let running_phases: Vec<String> = self
                .phases
                .iter()
                .filter(|row| row.progress.status == PhaseStatus::Running)
                .map(|row| {
                    let item = basename(&row.progress.current_item);
                    let label = match row.position_text() {
                        Some(position) => format!("[{position}] {}", row.label()),
                        None => row.label().to_owned(),
                    };
                    if item.is_empty() { label } else { format!("{label}: {item}") }
                })
                .collect();
            if running_phases.is_empty() { self.status.clone() } else { running_phases.join(" | ") }
        } else if self.succeeded {
            "Conversion complete".into()
        } else {
            "Conversion stopped before completion".into()
        };
        let etas = if running {
            self.estimate
                .phases()
                .filter_map(|(key, phase)| {
                    let eta = self.estimate.phase_eta(key, now, wall);
                    let name = if phase.phase_name.is_empty() { key } else { &phase.phase_name };
                    (!eta.is_empty()).then(|| format!("{name}: {eta}"))
                })
                .collect()
        } else {
            Vec::new()
        };
        Some(Overall {
            fraction: fraction as f32,
            label: format!(
                "Overall progress{}: {:.0}%",
                if fraction < 1.0 { " (estimated)" } else { "" },
                fraction * 100.0
            ),
            message,
            running,
            etas,
        })
    }
}

pub fn apply_event(state: &mut RunState, event: &RunEvent) {
    state.apply(event);
}

const PHASE_ALIASES: &[(&str, &str, &str)] = &[
    ("copy_sounds", "copy_sounds", "Copy Sounds"),
    ("convert_havok", "convert_havok", "Convert Havok"),
    ("convert_materials", "convert_materials", "Convert Materials"),
    ("convert_materials_v2", "convert_materials", "Convert Materials"),
    ("convert_nifs", "convert_nifs", "Convert NIFs"),
    ("convert_nifs_v2", "convert_nifs", "Convert NIFs"),
    ("convert_gamebryo_nifs", "convert_nifs", "Convert NIFs"),
    ("copy_materialized_facegen", "copy_materialized_facegen", "Copy FaceGen"),
    ("convert_terrain", "convert_terrain", "Convert Terrain"),
    ("convert_textures", "convert_textures", "Convert Textures"),
    ("convert_textures_v2", "convert_textures", "Convert Textures"),
    ("deploy_mod", "deploy", "Deploy Mod"),
    ("finalize_plugin_records", "finalize_plugin_records", "Regenerate MODT / Finalize Plugin"),
    ("generate_lod", "lodgen", "Generate LOD"),
    ("generate_animtextdata", "generate_anim_text_data", "Generate AnimTextData"),
    ("lod", "lodgen", "Generate LOD"),
    ("lodgen", "lodgen", "Generate LOD"),
    ("offsets", "rebuild_cell_offsets", "Rebuild Cell Offsets"),
    ("build_precombines", "build_precombines", "Build Precombines"),
    ("generate_previs", "generate_previs", "Generate Previs"),
    ("cell_offsets", "rebuild_cell_offsets", "Rebuild Cell Offsets"),
    ("pack_ba2", "pack", "Pack BA2"),
    ("postprocess_havok_assets", "postprocess_havok_assets", "Postprocess Havok Assets"),
    ("scaffold_mod", "scaffold_mod", "Scaffold Mod"),
    ("synthesize_drivers", "synthesize_drivers", "Synthesize Drivers"),
    ("translate_records", "translate_records", "Translate Records"),
    ("translate_records_rust", "translate_records", "Translate Records"),
];

fn phase_slug(text: &str) -> String {
    let lowered = text.trim().to_lowercase().replace("(rust)", "");
    let mut slug = String::new();
    let mut last_was_separator = false;
    for ch in lowered.chars() {
        if ch.is_alphanumeric() {
            slug.push(ch);
            last_was_separator = false;
        } else if !last_was_separator {
            slug.push('_');
            last_was_separator = true;
        }
    }
    slug.trim_matches('_').to_owned()
}

/// A chained run's phase (`FNV: Translate Records`) keys under its pair ([`chain_phase_key`]).
pub fn phase_key_and_label(phase: &PhaseProgress) -> (String, String) {
    if let Some((pair, name)) = split_chain_phase(&phase.phase_name) {
        let (key, label) = key_and_label(name, phase.phase);
        return (chain_phase_key(pair, &key), chain_phase_name(pair, &label));
    }
    key_and_label(&phase.phase_name, phase.phase)
}

fn key_and_label(name: &str, number: i32) -> (String, String) {
    let raw = if name.is_empty() && number != 0 { number.to_string() } else { name.to_owned() };
    let slug = phase_slug(&raw);
    if let Some((_, key, label)) = PHASE_ALIASES.iter().find(|(alias, ..)| *alias == slug) {
        return ((*key).to_owned(), (*label).to_owned());
    }
    let mut label = name.replace("(Rust)", "").trim().to_owned();
    if label.is_empty() {
        label = if raw.trim().is_empty() { "Unnamed phase".into() } else { raw.trim().to_owned() };
    }
    let key = if slug.is_empty() { format!("phase_{number}") } else { slug };
    (key, label)
}

fn position_text(phase: &PhaseProgress) -> Option<String> {
    (phase.phase != 0 && phase.phase_total != 0).then(|| format!("{}/{}", phase.phase, phase.phase_total))
}

fn log_phase_label(phase: &PhaseProgress) -> String {
    let name = if phase.phase_name.is_empty() { "Unnamed phase" } else { &phase.phase_name };
    match position_text(phase) {
        Some(position) => format!("phase {position}: {name}"),
        None if phase.phase != 0 => format!("phase {}: {name}", phase.phase),
        None => name.to_owned(),
    }
}

fn phase_complete_message(phase: &PhaseProgress) -> String {
    let label = log_phase_label(phase);
    let counts = format!(" ({}/{} items)", phase.completed_items, phase.total_items);
    let elapsed = phase.elapsed_seconds.map(|seconds| format!(" in {seconds:.3}s")).unwrap_or_default();
    if phase.status == PhaseStatus::Error {
        let error = phase.error.as_deref().filter(|error| !error.is_empty()).unwrap_or("unknown error");
        format!("Failed {label}: {error}{counts}{elapsed}")
    } else {
        format!("Completed {label}{counts}{elapsed}")
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use bacup_driver::{Driver, FakeDriver, MissingInput};

    use super::*;

    const WALL: LocalTime = LocalTime { year: 2026, month: 10, day: 13, hour: 14, minute: 38, second: 0 };

    fn replay(ndjson: &str) -> RunState {
        replay_n(ndjson, usize::MAX)
    }

    fn replay_n(ndjson: &str, count: usize) -> RunState {
        let driver = FakeDriver::from_ndjson(ndjson).expect("stream parses");
        let handle = driver.start_run(Default::default()).expect("starts");
        let mut state = RunState::default();
        for (index, event) in handle.events.iter().take(count).enumerate() {
            state.apply_at(&event, index as f64);
        }
        state
    }

    fn phase(name: &str, status: PhaseStatus, total: u64, completed: u64) -> PhaseProgress {
        PhaseProgress {
            phase: 1,
            phase_name: name.into(),
            status,
            total_items: total,
            completed_items: completed,
            ..Default::default()
        }
    }

    #[test]
    fn running_stream_shows_running_phases_and_estimate() {
        let mut state = replay(include_str!("../../../fixtures/run_running.ndjson"));
        assert_eq!(state.view, RunPhaseView::Running);
        assert!(state.is_running() && !state.succeeded);
        let rows: Vec<_> = state.visible_phases().map(|row| (row.key.as_str(), row.progress.status)).collect();
        assert_eq!(
            rows,
            [
                ("prepare_conversion", PhaseStatus::Completed),
                ("translate_records", PhaseStatus::Completed),
                ("convert_nifs", PhaseStatus::Running),
            ]
        );
        let overall = state.overall_at(100.0, WALL).unwrap();
        assert!(overall.running && overall.label.starts_with("Overall progress (estimated): "));
        assert_eq!(overall.message, "Convert NIFs: rock_01.nif");
        assert!(overall.fraction > 0.0 && overall.fraction < 1.0);
        assert!(state.log.iter().any(|line| line.message == "Starting phase 2: Translate Records"));
        assert!(
            state
                .log
                .iter()
                .any(|line| line.message.starts_with("Completed phase 2: Translate Records (120/120 items) in 12.500s"))
        );
    }

    #[test]
    fn error_stream_stops_with_popup_data() {
        let state = replay(include_str!("../../../fixtures/run_error.ndjson"));
        assert_eq!(state.view, RunPhaseView::Error);
        assert_eq!(state.status, "Conversion stopped");
        assert!(!state.succeeded);
        let error = state.error.as_ref().unwrap();
        assert_eq!(error.message, "NIF conversion failed");
        assert!(error.details.contains("Traceback"));
        assert!(state.visible_phases().any(|row| row.progress.status == PhaseStatus::Error));
        assert!(
            state
                .log
                .iter()
                .any(|line| line.level == LogLevel::Error && line.message.starts_with("Failed phase 3: Convert NIFs: "))
        );
    }

    #[test]
    fn cancelled_stream_ends_cancelled_without_success() {
        let mut state = replay(include_str!("../../../fixtures/run_cancelled.ndjson"));
        assert_eq!(state.view, RunPhaseView::Cancelled);
        assert!(!state.succeeded);
        assert!(state.completion.as_ref().unwrap().report.cancelled);
        let overall = state.overall_at(50.0, WALL).unwrap();
        assert_eq!(overall.message, "Conversion stopped before completion");
        assert!(overall.etas.is_empty() && !overall.running);
    }

    #[test]
    fn completed_stream_succeeds_at_100_percent() {
        let mut state = replay(include_str!("../../../fixtures/run_completed_deployed.ndjson"));
        assert_eq!(state.view, RunPhaseView::Completed);
        assert!(state.succeeded);
        let completion = state.completion.as_ref().unwrap();
        assert!(completion.report.deployed);
        assert_eq!(completion.mod_path, PathBuf::from(r"C:\BACUP\mods\SeventySix"));
        let overall = state.overall_at(0.0, WALL).unwrap();
        assert_eq!(overall.fraction, 1.0);
        assert_eq!(overall.label, "Overall progress: 100%");
        assert_eq!(overall.message, "Conversion complete");
    }

    #[test]
    fn nonzero_exit_completes_without_success() {
        let mut state = RunState::default();
        let summary = FinalReport { exit_code: 2, ..Default::default() };
        state.apply_at(&RunEvent::Complete { mod_path: PathBuf::new(), summary }, 0.0);
        assert_eq!(state.view, RunPhaseView::Completed);
        assert!(!state.succeeded);
        assert_eq!(state.overall_at(0.0, WALL), None, "nothing to show: no phases, not succeeded");
    }

    #[test]
    fn preflight_failure_is_its_own_state() {
        let mut state = RunState::default();
        let report = PreflightResult {
            required_missing: vec![MissingInput {
                label: "Fallout 4".into(),
                checked_path: "C:\\x".into(),
                fix_hint: "Set it".into(),
            }],
            ..Default::default()
        };
        state.apply_at(&RunEvent::PreflightFailed(report.clone()), 0.0);
        assert_eq!(state.view, RunPhaseView::PreflightFailed);
        assert_eq!(state.preflight, Some(report));
        assert!(state.error.is_none() && state.completion.is_none());
        state.dismiss_preflight();
        assert!(state.preflight.is_none());
    }

    #[test]
    fn first_event_of_a_new_run_clears_the_previous_one() {
        let mut state = replay(include_str!("../../../fixtures/run_error.ndjson"));
        state.apply_at(&RunEvent::Status { message: "Starting conversion".into() }, 0.0);
        assert!(state.is_running() && state.phases.is_empty() && state.error.is_none());
        assert!(!state.log.is_empty(), "the log survives across runs");
    }

    #[test]
    fn a_chained_run_keeps_each_pairs_phases_apart() {
        let mut state = RunState::default();
        state.begin_run(BTreeMap::from([("FNV/pack".to_owned(), 10.0), ("FO3/pack".to_owned(), 10.0)]));
        state.apply_at(&RunEvent::PhaseComplete { data: phase("FNV: Pack BA2", PhaseStatus::Completed, 0, 0) }, 0.0);
        assert_eq!(state.overall_at(0.0, WALL).unwrap().fraction, 0.5);
        state.apply_at(&RunEvent::PhaseStart { data: phase("FO3: pack_ba2", PhaseStatus::Running, 0, 0) }, 0.0);
        let rows: Vec<(&str, &str)> = state.phases.iter().map(|row| (row.key.as_str(), row.label())).collect();
        assert_eq!(rows, [("FNV/pack", "FNV: Pack BA2"), ("FO3/pack", "FO3: Pack BA2")]);
    }

    #[test]
    fn numbered_phases_show_their_place_in_the_run() {
        let mut state = RunState::default();
        let mut data = phase("Generate LOD", PhaseStatus::Running, 200, 50);
        data.phase = 37;
        data.phase_total = 77;
        data.current_item = "APPALACHIA: LOD8: generating 676 quads".into();
        state.apply_at(&RunEvent::PhaseStart { data }, 0.0);
        assert_eq!(state.phases[0].position_text().as_deref(), Some("37/77"));
        assert!(state.log.iter().any(|line| line.message == "Starting phase 37/77: Generate LOD"));
        assert_eq!(state.phases[0].count_text(), "50 / 200");
        let overall = state.overall_at(1.0, WALL).unwrap();
        assert!(overall.message.starts_with("[37/77] Generate LOD"), "{}", overall.message);
    }

    #[test]
    fn late_item_progress_does_not_reopen_a_finished_phase() {
        let mut state = RunState::default();
        state.apply_at(&RunEvent::PhaseComplete { data: phase("Convert NIFs", PhaseStatus::Completed, 10, 10) }, 0.0);
        state.apply_at(&RunEvent::ItemProgress { data: phase("Convert NIFs", PhaseStatus::Running, 10, 3) }, 1.0);
        assert_eq!(state.phases[0].progress.status, PhaseStatus::Completed);
        assert_eq!(state.phases.len(), 1);
    }

    #[test]
    fn aliases_collapse_to_one_row() {
        let mut state = RunState::default();
        state.apply_at(&RunEvent::PhaseStart { data: phase("Convert NIFs (Rust)", PhaseStatus::Running, 4, 0) }, 0.0);
        state.apply_at(&RunEvent::ItemProgress { data: phase("convert_nifs_v2", PhaseStatus::Running, 4, 2) }, 1.0);
        assert_eq!(state.phases.len(), 1);
        assert_eq!((state.phases[0].key.as_str(), state.phases[0].label()), ("convert_nifs", "Convert NIFs"));
        assert_eq!(state.phases[0].progress.completed_items, 2);
    }

    #[test]
    fn phase_key_and_label_fallbacks() {
        let key_label = |phase: i32, name: &str| {
            phase_key_and_label(&PhaseProgress { phase, phase_name: name.into(), ..Default::default() })
        };
        assert_eq!(key_label(5, "Brand New (Rust)"), ("brand_new".into(), "Brand New".into()));
        assert_eq!(key_label(7, ""), ("7".into(), "7".into()));
        assert_eq!(key_label(0, ""), ("phase_0".into(), "Unnamed phase".into()));
        assert_eq!(key_label(1, "Pack BA2"), ("pack".into(), "Pack BA2".into()));
        assert_eq!(key_label(1, "Deploy Mod"), ("deploy".into(), "Deploy Mod".into()));
        assert_eq!(key_label(1, "Generate LOD"), ("lodgen".into(), "Generate LOD".into()));
    }

    #[test]
    fn running_message_joins_phases_and_uses_file_names() {
        let mut state = RunState::default();
        let mut nifs = phase("Convert NIFs", PhaseStatus::Running, 10, 1);
        nifs.current_item = r"meshes\rocks\rock_01.nif".into();
        state.apply_at(&RunEvent::PhaseStart { data: nifs }, 0.0);
        state.apply_at(&RunEvent::PhaseStart { data: phase("Convert Textures", PhaseStatus::Running, 10, 1) }, 0.0);
        assert_eq!(state.overall_at(0.0, WALL).unwrap().message, "Convert NIFs: rock_01.nif | Convert Textures");
    }

    #[test]
    fn status_message_shows_when_no_phase_runs() {
        let mut state = RunState::default();
        state.apply_at(&RunEvent::Status { message: "Verifying game installations".into() }, 0.0);
        state.apply_at(&RunEvent::PhaseComplete { data: phase("Translate Records", PhaseStatus::Completed, 1, 1) }, 0.0);
        assert_eq!(state.overall_at(0.0, WALL).unwrap().message, "Verifying game installations");
    }

    #[test]
    fn etas_list_running_phases_with_samples() {
        let mut state = RunState::default();
        state.apply_at(&RunEvent::PhaseStart { data: phase("Build Precombines", PhaseStatus::Running, 100, 0) }, 0.0);
        let halfway = phase("Build Precombines", PhaseStatus::Running, 100, 50);
        state.apply_at(&RunEvent::ItemProgress { data: halfway }, 600.0);
        let overall = state.overall_at(600.0, WALL).unwrap();
        assert_eq!(overall.etas, ["Build Precombines: About 10 min left \u{b7} finishes ~2:48 PM"]);
    }

    #[test]
    fn log_feed_is_capped_and_counts_everything() {
        let mut state = RunState::default();
        for index in 0..LOG_CAP + 3 {
            state.apply_at(&RunEvent::Log(LogEvent { level: LogLevel::Warn, message: index.to_string() }), 0.0);
        }
        assert_eq!(state.log.len(), LOG_CAP);
        assert_eq!(state.log_total, LOG_CAP as u64 + 3);
        assert_eq!(state.log.front().unwrap().message, "3");
        assert_eq!(state.log.front().unwrap().level, LogLevel::Warn);
    }

    fn row(status: PhaseStatus, total: u64, completed: u64, item: &str) -> PhaseRow {
        PhaseRow {
            key: "k".into(),
            progress: PhaseProgress {
                status,
                total_items: total,
                completed_items: completed,
                current_item: item.into(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn phase_bar_state() {
        assert_eq!(row(PhaseStatus::Completed, 0, 0, "").bar(), PhaseBar::Complete);
        assert_eq!(row(PhaseStatus::Completed, 10, 7, "").bar(), PhaseBar::Complete);
        assert_eq!(row(PhaseStatus::Running, 0, 0, "").bar(), PhaseBar::Indeterminate);
        assert_eq!(row(PhaseStatus::Running, 4, 1, "").bar(), PhaseBar::Determinate(0.25));
        assert_eq!(row(PhaseStatus::Pending, 0, 0, "").bar(), PhaseBar::None);
    }

    #[test]
    fn phase_row_shows_counts_and_detail() {
        let running = row(PhaseStatus::Running, 45_564, 22_782, "Building precombined meshes");
        assert_eq!(running.count_text(), "22,782 / 45,564");
        assert_eq!(running.detail(), "Building precombined meshes");
        assert_eq!(row(PhaseStatus::Running, 5, 1, r"a\b/c.nif").detail(), "c.nif");
        let done = row(PhaseStatus::Completed, 45_564, 22_782, "x");
        assert_eq!((done.count_text().as_str(), done.detail().as_str()), ("45,564 / 45,564", ""));
        assert_eq!(row(PhaseStatus::Pending, 0, 0, "").count_text(), "Pending");
        assert_eq!(row(PhaseStatus::Error, 0, 0, "").detail(), "Phase failed");
        let mut failed = row(PhaseStatus::Error, 3, 1, "");
        failed.progress.error = Some("boom".into());
        assert_eq!(failed.detail(), "boom");
    }
}
