// Indexes / Extraction section: the UI over the host's [`IndexHost`]. Hosts without index builders (BACUP) keep the
// rebuild defaults and use [`IndexesSection::extraction_only`].
use std::io;

use dear_app::imgui::{ChildFlags, StyleColor as C, Ui};
use mk_core::game_profiles::PROFILES;
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};

use ui_kit::settings::SettingsSection;
use ui_kit::widgets::{scaled, semantic_color};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexKey {
    Swf,
    VoiceReference,
}

impl IndexKey {
    pub const ALL: [IndexKey; 2] = [Self::Swf, Self::VoiceReference];

    /// Key of the saved enable flag.
    pub fn setting(self) -> &'static str {
        match self {
            Self::Swf => "swf",
            Self::VoiceReference => "voice_reference",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Swf => "SWF Shape Library",
            Self::VoiceReference => "Voice Reference",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Swf => "Pipboy icon shape library. Requires extracted game files.",
            Self::VoiceReference => "Dialogue voice-line index for the Voice Browser. Uses installed game Data archives.",
        }
    }
}

pub struct IndexStatus {
    pub built: bool,
    /// "12 MB", "Not built", "No game path"...
    pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct ExtractStatus {
    pub text: String,
    pub up_to_date: bool,
}

pub struct RebuildProgress {
    pub phase: String,
    pub progress: f32,
    pub status: String,
    pub done: bool,
    pub error: Option<String>,
}

/// Snapshot of the running (or last) archive extraction; the host updates it from worker threads.
#[derive(Clone, Debug, Default)]
pub struct ExtractRun {
    pub extracting: bool,
    pub status: String,
    pub progress: f32,
    pub total_archives: usize,
    pub completed_archives: usize,
    pub total_files: usize,
    pub error: String,
    pub log_lines: Vec<String>,
    pub output_dir: String,
    pub workers: usize,
}

fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub trait IndexHost {
    fn extract_status(&mut self, game: &str, settings: &ToolkitSettings) -> ExtractStatus;
    fn extract_snapshot(&self) -> ExtractRun;
    fn start_archive_extraction(&mut self, game: &str, settings: &ToolkitSettings, smart: bool, workers: usize);
    fn default_workers(&self) -> usize {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    }

    fn can_rebuild(&self) -> bool {
        false
    }
    fn index_status(&self, _game: &str, _key: IndexKey, _settings: &ToolkitSettings) -> IndexStatus {
        IndexStatus { built: false, detail: "Not built".into() }
    }
    /// `only` rebuilds one index; `None` rebuilds every index in `enabled`.
    fn start_rebuild(&mut self, _game: &str, _settings: &ToolkitSettings, _only: Option<IndexKey>, _enabled: &[IndexKey]) {}
    /// Present while a rebuild runs; the host drops it after the UI has seen `done`.
    fn rebuild_progress(&mut self) -> Option<RebuildProgress> {
        None
    }
}

pub struct IndexesSection<H: IndexHost> {
    host: H,
    extraction_only: bool,
    game: usize,
    enabled: [bool; 2],
    workers: usize,
    status: ExtractStatus,
    status_loaded: bool,
    was_extracting: bool,
}

impl<H: IndexHost> IndexesSection<H> {
    pub fn new(host: H) -> Self {
        let workers = host.default_workers();
        Self { host, extraction_only: false, game: 0, enabled: [true; 2], workers, status: ExtractStatus::default(), status_loaded: false, was_extracting: false }
    }

    pub fn extraction_only(host: H) -> Self {
        Self { extraction_only: true, ..Self::new(host) }
    }

    pub fn host(&mut self) -> &mut H {
        &mut self.host
    }

    fn game_id(&self) -> &'static str {
        PROFILES[self.game].id
    }

    fn refresh_status(&mut self, settings: &ToolkitSettings) {
        self.status = self.host.extract_status(self.game_id(), settings);
        self.status_loaded = true;
    }

    fn draw_game_selector(&mut self, ui: &Ui, settings: &ToolkitSettings) {
        ui.text("Game:");
        ui.same_line();
        let labels: Vec<&str> = PROFILES.iter().map(|p| p.display_name).collect();
        ui.set_next_item_width(scaled(ui, 140.0));
        if ui.combo_simple_string("##index_game", &mut self.game, &labels) {
            self.refresh_status(settings);
        }
        ui.spacing();
    }

    fn draw_run_status(&self, ui: &Ui, run: &ExtractRun) {
        ui.text_wrapped(if run.status.is_empty() { "Extracting archives..." } else { &run.status });
        if run.total_archives > 0 {
            ui.progress_bar(run.progress).size([-1.0, 0.0]).build();
            ui.text_disabled(format!(
                "{}/{} archives | {} files | {} extraction worker(s)",
                run.completed_archives, run.total_archives, thousands(run.total_files), run.workers
            ));
        } else {
            let known = run.progress > 0.0;
            ui.progress_bar(if known { run.progress } else { -(ui.time() as f32) }).size([-1.0, 0.0]).build();
            ui.text_disabled(format!("{} extraction worker(s)", run.workers));
        }
        if !run.output_dir.is_empty() {
            ui.text_disabled(format!("Output: {}", run.output_dir));
        }
        if !run.error.is_empty() {
            let _color = ui.push_style_color(C::Text, semantic_color(ui, "error"));
            ui.text_wrapped(&run.error);
        }
        if !run.log_lines.is_empty() {
            ui.spacing();
            ui.text("Extraction log");
            ui.child_window("##archive_extract_log").size([-1.0, scaled(ui, 120.0)]).child_flags(ChildFlags::BORDERS).build(ui, || {
                run.log_lines.iter().for_each(|line| ui.text_wrapped(line));
            });
        }
    }

    fn draw_archive_extraction(&mut self, ui: &Ui, settings: &ToolkitSettings, show_heading: bool) {
        let game = self.game_id();
        let paths = settings.get_game_paths(game);
        let text = |key: &str| paths.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let (root, extracted) = (text("root_dir"), text("extracted_dir"));
        if show_heading {
            ui.separator();
            ui.spacing();
            ui.text("Source Data");
            ui.spacing();
        }
        if root.is_empty() {
            ui.text_disabled("Set the game install path in Paths tab to enable extraction.");
            return;
        }
        if extracted.is_empty() || !std::path::Path::new(&extracted).is_dir() {
            ui.text_colored(semantic_color(ui, "warning"), "\u{26a0} Loose files: not extracted");
            ui.text_disabled("  Extract the installed game archives to continue.");
        } else if self.status.up_to_date {
            ui.text_colored(semantic_color(ui, "success"), format!("\u{2713} Loose files: {}", self.status.text));
        } else if self.status.text == "Updates available" {
            ui.text_colored(semantic_color(ui, "warning"), format!("\u{26a0} Loose files: {}", self.status.text));
        } else {
            ui.text_disabled(format!("Loose files: {}", self.status.text));
        }
        ui.spacing();

        let run = self.host.extract_snapshot();
        if run.extracting {
            self.draw_run_status(ui, &run);
            return;
        }
        let mut workers = self.workers as i32;
        ui.set_next_item_width(scaled(ui, 120.0));
        if ui.input_int(format!("Extraction workers##archive_extract_workers_{game}"), &mut workers) {
            self.workers = workers.max(1) as usize;
        }
        ui.set_item_tooltip("Total extraction worker budget, shared across archives and large archive internals.");
        if ui.button_with_size(format!("Smart Extract##{game}"), [scaled(ui, 140.0), 0.0]) {
            self.host.start_archive_extraction(game, settings, true, self.workers);
        }
        ui.set_item_tooltip("Re-extract only if archives have changed since last run.");
        ui.same_line();
        if ui.button_with_size(format!("Full Extract##{game}"), [scaled(ui, 120.0), 0.0]) {
            self.host.start_archive_extraction(game, settings, false, self.workers);
        }
        ui.set_item_tooltip("Always re-extract all archives.");
        if !run.log_lines.is_empty() {
            ui.spacing();
            self.draw_run_status(ui, &run);
        }
    }

    fn draw_indexes(&mut self, ui: &Ui, settings: &ToolkitSettings) {
        let game = self.game_id();
        if let Some(progress) = self.host.rebuild_progress() {
            ui.text(format!("Rebuilding... ({})", progress.phase));
            ui.progress_bar(progress.progress).size([-1.0, 0.0]).build();
            ui.text_wrapped(&progress.status);
            if progress.done {
                match &progress.error {
                    Some(error) => ui.text_colored(semantic_color(ui, "error"), format!("Error: {error}")),
                    None => ui.text_colored(semantic_color(ui, "success"), "Rebuild complete."),
                }
            }
            return;
        }
        let can_rebuild = self.host.can_rebuild();
        for (slot, key) in IndexKey::ALL.into_iter().enumerate() {
            let status = self.host.index_status(game, key, settings);
            ui.checkbox(format!("##{}_enabled", key.setting()), &mut self.enabled[slot]);
            ui.same_line();
            ui.text(key.label());
            ui.same_line_with_pos(scaled(ui, 250.0));
            ui.text_colored(
                if status.built { semantic_color(ui, "success") } else { semantic_color(ui, "muted") },
                &status.detail,
            );
            ui.same_line_with_pos(scaled(ui, 350.0));
            let _disabled = ui.begin_disabled_with_cond(!can_rebuild);
            if ui.button(format!("Rebuild##{}", key.setting())) {
                self.host.start_rebuild(game, settings, Some(key), &[]);
            }
            drop(_disabled);
            ui.text_disabled(format!("  {}", key.description()));
            ui.spacing();
        }
        ui.separator();
        ui.spacing();
        let _disabled = ui.begin_disabled_with_cond(!can_rebuild);
        if ui.button_with_size("Rebuild All", [scaled(ui, 120.0), 0.0]) {
            let enabled: Vec<IndexKey> = IndexKey::ALL.into_iter().zip(self.enabled).filter(|(_, on)| *on).map(|(k, _)| k).collect();
            self.host.start_rebuild(game, settings, None, &enabled);
        }
        drop(_disabled);

        self.draw_archive_extraction(ui, settings, true);
    }
}

impl<H: IndexHost> SettingsSection for IndexesSection<H> {
    fn id(&self) -> &'static str {
        "indexes"
    }

    fn label(&self) -> &'static str {
        if self.extraction_only { "Extraction" } else { "Indexes" }
    }

    fn load(&mut self, settings: &ToolkitSettings) {
        let saved = settings.get_settings_section("indexes");
        for (slot, key) in IndexKey::ALL.into_iter().enumerate() {
            self.enabled[slot] = saved.get(key.setting()).and_then(Value::as_bool).unwrap_or(true);
        }
        self.workers = saved
            .get("extract_archive_workers")
            .and_then(Value::as_u64)
            .map_or_else(|| self.host.default_workers(), |n| n.max(1) as usize);
        self.status_loaded = false;
    }

    fn save(&mut self, settings: &mut ToolkitSettings) -> io::Result<()> {
        let mut saved = serde_json::Map::new();
        if !self.extraction_only {
            for (slot, key) in IndexKey::ALL.into_iter().enumerate() {
                saved.insert(key.setting().into(), json!(self.enabled[slot]));
            }
        }
        saved.insert("extract_archive_workers".into(), json!(self.workers));
        settings.set_settings_section("indexes", saved)
    }

    fn draw(&mut self, ui: &Ui, settings: &mut ToolkitSettings) {
        let extracting = self.host.extract_snapshot().extracting;
        if !self.status_loaded || (self.was_extracting && !extracting) {
            self.refresh_status(settings);
        }
        self.was_extracting = extracting;
        self.draw_game_selector(ui, settings);
        if self.extraction_only {
            self.draw_archive_extraction(ui, settings, true);
        } else {
            self.draw_indexes(ui, settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoHost;
    impl IndexHost for NoHost {
        fn extract_status(&mut self, _: &str, _: &ToolkitSettings) -> ExtractStatus {
            ExtractStatus::default()
        }
        fn extract_snapshot(&self) -> ExtractRun {
            ExtractRun::default()
        }
        fn start_archive_extraction(&mut self, _: &str, _: &ToolkitSettings, _: bool, _: usize) {}
    }

    #[test]
    fn flags_and_worker_count_round_trip_through_the_section_data() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("v.json"), dir.path().join("e.json"));
        let mut section = IndexesSection::new(NoHost);
        section.load(&settings);
        section.enabled[1] = false;
        section.workers = 3;
        section.save(&mut settings).unwrap();
        let mut again = IndexesSection::new(NoHost);
        again.load(&settings);
        assert_eq!((again.enabled[1], again.enabled[0], again.workers), (false, true, 3));
    }

    #[test]
    fn extraction_only_saves_just_the_worker_count() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("v.json"), dir.path().join("e.json"));
        let mut section = IndexesSection::extraction_only(NoHost);
        section.workers = 5;
        section.save(&mut settings).unwrap();
        let saved = settings.get_settings_section("indexes");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved["extract_archive_workers"], 5);
    }
}
