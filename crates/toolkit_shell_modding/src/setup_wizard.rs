//! First-run wizard (Welcome, Game selection, Game paths, Extract, Mod prefix, Build); [`SetupWizard::draw`]
//! returns the outcome when it ends.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dear_app::imgui::{ChildFlags, Condition, Ui, WindowFlags};
use mk_core::game_profiles::PROFILES;
use mk_core::path_detector::{detect_game_path, validate_game_path};
use mk_core::settings::ToolkitSettings;
use mk_index::extract_job::{self, ExtractHandle, ExtractJob};
use crate::settings::general::export_env_with;
use crate::settings::indexes::IndexKey;
use ui_kit::widgets::{action_button, heading, scaled, semantic_color, toggle};

use crate::db_builder::{DbBuilder, DbBuilderConfig, IndexBackend, NativeBackend, VoiceInputs};
use crate::index_host::voice_paths;

pub const STEP_WELCOME: usize = 0;
pub const STEP_GAME_SELECT: usize = 1;
pub const STEP_GAME_PATHS: usize = 2;
pub const STEP_EXTRACT: usize = 3;
pub const STEP_MOD_PREFIX: usize = 4;
pub const STEP_BUILD: usize = 5;
pub const STEP_COUNT: usize = 6;

pub const STEP_TITLES: [&str; STEP_COUNT] =
    ["Welcome", "Game Selection", "Game Paths & Data", "Extract Game Data", "Mod Prefix", "Build Indexes"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardOutcome {
    Completed,
    Cancelled,
}

pub struct WizardGame {
    pub id: &'static str,
    pub display_name: &'static str,
    executable: Option<&'static str>,
    pub selected: bool,
    pub path: String,
    pub valid: bool,
    pub auto: bool,
    pub extracted: String,
    pub extracted_valid: bool,
    pub extract: bool,
}

pub struct SetupWizard {
    step: usize,
    pub games: Vec<WizardGame>,
    pub skip_extract_confirmed: bool,
    extractor: Option<ExtractHandle>,
    pub mod_prefix: String,
    /// `(game, index, build it)` in display order.
    pub build_indexes: Vec<(&'static str, IndexKey, bool)>,
    build_queue: Vec<(&'static str, DbBuilder)>,
    build_index: usize,
    build_started: bool,
    pub build_skipped: bool,
    app_root: PathBuf,
    db_dir: PathBuf,
    env_path: Option<PathBuf>,
    backend: Arc<dyn IndexBackend>,
}

impl SetupWizard {
    /// `env_path` is the repo `.env` the choices are exported to.
    pub fn new(settings: &ToolkitSettings, app_root: impl Into<PathBuf>, db_dir: impl Into<PathBuf>, env_path: Option<PathBuf>) -> Self {
        Self::with_detector(settings, app_root, db_dir, env_path, Arc::new(NativeBackend::default()), detect_game_path)
    }

    pub fn with_detector(
        settings: &ToolkitSettings,
        app_root: impl Into<PathBuf>,
        db_dir: impl Into<PathBuf>,
        env_path: Option<PathBuf>,
        backend: Arc<dyn IndexBackend>,
        detect: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let games = PROFILES
            .iter()
            .filter(|p| p.is_moddable)
            .map(|p| {
                let detected = detect(p.id);
                let valid = detected.as_deref().is_some_and(|path| validate_game_path(p.id, path));
                WizardGame {
                    id: p.id,
                    display_name: p.display_name,
                    executable: p.executable_name,
                    // Detected games are preselected, and FO4 always is.
                    selected: valid || p.id == "fo4",
                    auto: detected.is_some(),
                    path: detected.unwrap_or_default(),
                    valid,
                    extracted: String::new(),
                    extracted_valid: false,
                    extract: false,
                }
            })
            .collect();
        Self {
            step: STEP_WELCOME,
            games,
            skip_extract_confirmed: false,
            extractor: None,
            mod_prefix: settings.mod_prefix.clone(),
            build_indexes: Vec::new(),
            build_queue: Vec::new(),
            build_index: 0,
            build_started: false,
            build_skipped: false,
            app_root: app_root.into(),
            db_dir: db_dir.into(),
            env_path,
            backend,
        }
    }

    pub fn step(&self) -> usize {
        self.step
    }

    /// Jumps to a step for screenshot fixtures, preparing it the way Next would.
    pub fn set_step(&mut self, step: usize, settings: &mut ToolkitSettings) {
        if step == STEP_EXTRACT {
            self.init_extract_state();
        }
        if step == STEP_BUILD {
            self.init_build_state(settings);
        }
        self.step = step.min(STEP_BUILD);
    }

    fn game_mut(&mut self, id: &str) -> Option<&mut WizardGame> {
        self.games.iter_mut().find(|g| g.id == id)
    }

    pub fn set_game_path(&mut self, id: &str, path: &str) {
        if let Some(game) = self.game_mut(id) {
            game.path = path.to_owned();
            game.valid = validate_game_path(id, path);
        }
    }

    pub fn set_extracted_dir(&mut self, id: &str, path: &str) {
        if let Some(game) = self.game_mut(id) {
            game.extracted = path.to_owned();
            game.extracted_valid = validate_extracted(path);
        }
    }

    pub fn can_advance(&self) -> bool {
        match self.step {
            STEP_GAME_SELECT => self.games.iter().any(|g| g.selected),
            STEP_GAME_PATHS => self.games.iter().any(|g| g.selected && g.valid),
            STEP_EXTRACT => self.extraction_done() || self.skip_extract_confirmed,
            _ => true,
        }
    }

    pub fn games_needing_extraction(&self) -> Vec<&'static str> {
        self.games
            .iter()
            .filter(|g| g.selected && g.valid && !g.extracted_valid)
            .map(|g| g.id)
            .collect()
    }

    pub fn next(&mut self, settings: &mut ToolkitSettings) {
        match self.step {
            STEP_GAME_PATHS if !self.games_needing_extraction().is_empty() => {
                self.init_extract_state();
                self.step = STEP_EXTRACT;
            }
            STEP_GAME_PATHS | STEP_EXTRACT => self.step = STEP_MOD_PREFIX,
            STEP_MOD_PREFIX => {
                self.apply_settings(settings);
                self.init_build_state(settings);
                self.step = STEP_BUILD;
            }
            STEP_BUILD => {}
            _ => self.step += 1,
        }
    }

    pub fn back(&mut self) {
        let previous = self.step.saturating_sub(1);
        self.step = if previous == STEP_EXTRACT && self.games_needing_extraction().is_empty() { STEP_GAME_PATHS } else { previous };
    }

    fn init_extract_state(&mut self) {
        let needs = self.games_needing_extraction();
        for game in &mut self.games {
            game.extract = needs.contains(&game.id);
        }
        self.skip_extract_confirmed = false;
        self.extractor = None;
    }

    fn extracting(&self) -> bool {
        self.extractor.as_ref().is_some_and(|h| !h.done())
    }

    fn extraction_done(&self) -> bool {
        self.extractor.as_ref().is_some_and(ExtractHandle::done)
    }

    pub fn start_extraction(&mut self) {
        let needs = self.games_needing_extraction();
        let jobs: Vec<ExtractJob> = self
            .games
            .iter()
            .filter(|g| g.extract && needs.contains(&g.id) && !g.path.is_empty())
            .map(|g| ExtractJob {
                game: g.id.to_owned(),
                root: PathBuf::from(&g.path),
                out_dir: self.app_root.join("extracted").join(g.id),
                smart: false,
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        match extract_job::extract_games(&jobs) {
            Ok(handle) => self.extractor = Some(handle),
            Err(error) => log::error!("Extraction could not start: {error}"),
        }
    }

    fn poll_extraction(&mut self) {
        let Some(results) = self.extractor.as_ref().filter(|h| h.done()).map(ExtractHandle::results) else { return };
        for result in results.into_iter().filter(|r| r.ok) {
            self.set_extracted_dir(&result.game, &result.out_dir.display().to_string());
        }
    }

    fn voice_index_exists(&self, game: &WizardGame) -> bool {
        let root = game.path.trim();
        if root.is_empty() {
            return false;
        }
        let Some((data_dir, strings_dir)) = voice_paths(Path::new(root), game.extracted.trim()) else { return false };
        let inputs = VoiceInputs { game: game.id, data_dir: &data_dir, strings_dir: &strings_dir, db_dir: &self.db_dir };
        matches!(self.backend.voice_cache_path(&inputs), Ok(Some(path)) if path.is_file())
    }

    fn init_build_state(&mut self, settings: &mut ToolkitSettings) {
        let mut rows = Vec::new();
        let mut first = None;
        for game in self.games.iter().filter(|g| g.selected && g.valid) {
            first.get_or_insert(game.id);
            rows.push((game.id, IndexKey::VoiceReference, !self.voice_index_exists(game)));
        }
        self.build_indexes = rows;
        if let Some(game) = first {
            settings.set_active_game(game);
        }
    }

    pub fn start_build(&mut self, settings: &mut ToolkitSettings) {
        self.apply_settings(settings);
        self.build_queue.clear();
        for game in &self.games {
            let enabled: Vec<IndexKey> =
                self.build_indexes.iter().filter(|(id, _, on)| *on && *id == game.id).map(|(_, key, _)| *key).collect();
            if enabled.is_empty() {
                continue;
            }
            let mut config = DbBuilderConfig::new(game.id, &self.db_dir);
            config.game_root = game.path.clone();
            config.extracted_dir = game.extracted.clone();
            config.enabled = enabled;
            self.build_queue.push((game.id, DbBuilder::new(config, self.backend.clone())));
        }
        if let Some((_, builder)) = self.build_queue.first_mut() {
            builder.start();
            self.build_index = 0;
            self.build_started = true;
        }
    }

    pub fn poll_build(&mut self) {
        let next = self.build_index + 1;
        if self.build_queue.get(self.build_index).is_some_and(|(_, b)| b.done()) && next < self.build_queue.len() {
            self.build_index = next;
            self.build_queue[next].1.start();
        }
    }

    pub fn build_done(&self) -> bool {
        let all_done = !self.build_queue.is_empty()
            && self.build_index + 1 >= self.build_queue.len()
            && self.build_queue[self.build_index].1.done();
        all_done || self.build_skipped
    }

    pub fn apply_settings(&mut self, settings: &mut ToolkitSettings) {
        for game in self.games.iter().filter(|g| g.selected) {
            let result = if game.valid { settings.set_game_root_dir(game.id, &game.path) } else { Ok(()) }
                .and_then(|()| if game.extracted.is_empty() { Ok(()) } else { settings.set_game_extracted_dir(game.id, &game.extracted) });
            if let Err(error) = result {
                log::error!("Failed to save {} paths: {error}", game.id);
            }
        }
        settings.mod_prefix = self.mod_prefix.clone();
        settings.setup_complete = true;
        if let Err(error) = settings.save() {
            log::error!("Failed to save settings: {error}");
        }
        if let Some(path) = &self.env_path {
            export_env_with(path, settings, true);
        }
    }

    pub fn draw(&mut self, ui: &Ui, settings: &mut ToolkitSettings) -> Option<WizardOutcome> {
        self.poll_extraction();
        self.poll_build();
        let viewport = ui.main_viewport();
        let mut outcome = None;
        ui.window("##wizard")
            .position(viewport.work_pos(), Condition::Always)
            .size(viewport.work_size(), Condition::Always)
            .flags(WindowFlags::NO_DECORATION | WindowFlags::NO_MOVE | WindowFlags::NO_RESIZE)
            .build(|| {
                heading(ui, "ModBox21 Setup", 24.0);
                ui.text_disabled(format!("Step {} of {STEP_COUNT} \u{b7} {}", self.step + 1, STEP_TITLES[self.step]));
                ui.progress_bar((self.step + 1) as f32 / STEP_COUNT as f32).size([-1.0, scaled(ui, 5.0)]).overlay_text("").build();
                ui.spacing();
                let height = scaled(ui, 80.0).max(ui.content_region_avail()[1] - scaled(ui, 64.0));
                ui.child_window("##step_content").size([0.0, height]).child_flags(ChildFlags::BORDERS).build(ui, || {
                    match self.step {
                        STEP_WELCOME => draw_welcome(ui),
                        STEP_GAME_SELECT => self.draw_game_select(ui),
                        STEP_GAME_PATHS => self.draw_game_paths(ui),
                        STEP_EXTRACT => self.draw_extract(ui),
                        STEP_MOD_PREFIX => self.draw_mod_prefix(ui),
                        _ => self.draw_build(ui, settings),
                    }
                });
                ui.spacing();
                outcome = self.draw_nav(ui, settings);
            });
        outcome
    }

    fn draw_nav(&mut self, ui: &Ui, settings: &mut ToolkitSettings) -> Option<WizardOutcome> {
        let width = scaled(ui, 120.0);
        let spacing = ui.clone_style().item_spacing()[0];
        let extracting = self.extracting();
        let avail = ui.content_region_avail()[0];
        if self.step == STEP_BUILD {
            ui.set_cursor_pos_x(ui.cursor_pos()[0] + (avail - width).max(0.0));
            return action_button(ui, "Done", true, width, 0.0, "", self.build_done()).then_some(WizardOutcome::Completed);
        }
        if extracting {
            return None;
        }
        if action_button(ui, "Cancel", false, width, 0.0, "", true) {
            return Some(WizardOutcome::Cancelled);
        }
        let show_back = self.step > STEP_WELCOME;
        let right = if show_back { width * 2.0 + spacing } else { width };
        ui.same_line_with_pos((avail - right).max(0.0));
        if show_back && action_button(ui, "Back", false, width, 0.0, "", true) {
            self.back();
        }
        if show_back {
            ui.same_line();
        }
        let label = if self.step < STEP_MOD_PREFIX { "Next" } else { "Finish" };
        if action_button(ui, label, true, width, 0.0, "", self.can_advance()) {
            self.next(settings);
        }
        None
    }

    fn draw_game_select(&mut self, ui: &Ui) {
        heading(ui, "Select Games to Configure", 17.0);
        ui.spacing();
        ui.text_wrapped("Choose which games you want to set up. You can add more games later from Settings.");
        ui.spacing();
        ui.spacing();
        for game in &mut self.games {
            toggle(ui, &format!("{}##{}", game.display_name, game.id), &mut game.selected);
            if game.auto && game.valid {
                ui.same_line();
                ui.text_colored(semantic_color(ui, "success"), "(auto-detected)");
            }
            ui.spacing();
        }
    }

    fn draw_game_paths(&mut self, ui: &Ui) {
        heading(ui, "Game Paths & Data", 17.0);
        ui.spacing();
        ui.text_wrapped(
            "Set the installation directory and (optionally) an extracted data folder for each game. Extracted folders \
             contain loose files (Meshes/, Textures/) and allow much faster indexing.",
        );
        ui.spacing();
        let mut picks: Vec<(&'static str, bool, String)> = Vec::new();
        for game in self.games.iter_mut().filter(|g| g.selected) {
            let _id = ui.push_id(game.id);
            ui.text(game.display_name);
            if game.auto {
                ui.same_line();
                ui.text_colored(semantic_color(ui, "success"), "(auto-detected)");
            }
            ui.text_disabled("Install Directory:");
            let mut path = game.path.clone();
            if browse_row(ui, "##path", "Browse##base", &mut path, &format!("Select {} Directory", game.display_name)) {
                picks.push((game.id, false, path));
            }
            if game.path.is_empty() {
                ui.text_disabled("Enter the installation path.");
            } else if game.valid {
                let exe = game.executable.unwrap_or("executable");
                ui.text_colored(semantic_color(ui, "success"), format!("Valid \u{2014} {exe} and Data/ found."));
            } else {
                ui.text_colored(semantic_color(ui, "error"), "Invalid \u{2014} executable or Data/ not found.");
            }
            if game.valid {
                ui.spacing();
                ui.text_disabled("Extracted Data Directory (optional):");
                let mut extracted = game.extracted.clone();
                if browse_row(ui, "##ext", "Browse##ext", &mut extracted, "Select Extracted Data Directory") {
                    picks.push((game.id, true, extracted));
                }
                if game.extracted_valid {
                    ui.text_colored(semantic_color(ui, "success"), "Valid \u{2014} Meshes/ directory found.");
                } else if !game.extracted.is_empty() {
                    ui.text_colored(semantic_color(ui, "warning"), "No Meshes/ directory found \u{2014} will check subdirectories.");
                }
            }
            ui.spacing();
            ui.separator();
            ui.spacing();
        }
        for (id, extracted, path) in picks {
            if extracted { self.set_extracted_dir(id, &path) } else { self.set_game_path(id, &path) }
        }
    }

    fn draw_extract(&mut self, ui: &Ui) {
        heading(ui, "Extract Game Data", 17.0);
        ui.spacing();
        ui.text("Extracted game data is required for enhanced features.");
        ui.text_wrapped(
            "The SWF shape library and asset search depend on loose extracted files. Without an \
             extracted data folder, these features will be disabled or unavailable.",
        );
        ui.spacing();
        if let Some(handle) = &self.extractor {
            ui.text("Extracting archives...");
            ui.spacing();
            ui.progress_bar(handle.progress()).size([-1.0, 0.0]).build();
            ui.spacing();
            ui.text_wrapped(handle.status());
            if handle.done() {
                ui.spacing();
                match handle.error() {
                    Some(error) => ui.text_colored(semantic_color(ui, "error"), format!("Extraction error: {error}")),
                    None => ui.text_colored(semantic_color(ui, "success"), "Extraction complete!"),
                }
                ui.spacing();
                ui.text_disabled("Click Next to continue.");
            }
            return;
        }
        let needs = self.games_needing_extraction();
        if needs.is_empty() {
            ui.text_colored(semantic_color(ui, "success"), "All selected games have extracted data directories.");
            self.skip_extract_confirmed = true;
            return;
        }
        ui.text_wrapped(
            "The following games do not have an extracted data folder. Extracting the game archives (BA2/BSA) into loose \
             files allows much faster indexing and asset loading.",
        );
        ui.spacing();
        ui.text_wrapped(
            "Without extracted data, the toolkit must parse archive files each time it needs to access game assets, which \
             is significantly slower.",
        );
        ui.spacing();
        ui.spacing();
        ui.text("Select games to extract:");
        ui.spacing();
        for game in self.games.iter_mut().filter(|g| needs.contains(&g.id)) {
            toggle(ui, &format!("{}##{}", game.display_name, game.id), &mut game.extract);
        }
        ui.spacing();
        ui.spacing();
        if self.games.iter().any(|g| g.extract && needs.contains(&g.id)) {
            self.skip_extract_confirmed = false;
            if action_button(ui, "Extract Now", true, scaled(ui, 140.0), 0.0, "", true) {
                self.start_extraction();
            }
            ui.same_line();
            ui.text_disabled("This may take a while depending on game size.");
        } else {
            ui.text_colored(semantic_color(ui, "warning"), "Warning:");
            ui.same_line();
            ui.text_wrapped(
                "Without extracted data, loading will be slower as the toolkit must parse BA2/BSA archive files each time \
                 it accesses game assets. SWF shape indexing will also take longer.",
            );
            ui.spacing();
            toggle(ui, "I understand \u{2014} continue without extracting", &mut self.skip_extract_confirmed);
        }
    }

    fn draw_mod_prefix(&mut self, ui: &Ui) {
        ui.text("Author Mod Prefix");
        ui.spacing();
        ui.text_wrapped(
            "Your mod prefix is used as a naming convention for all mods you create. It's prepended to mod names, \
             EditorIDs, and keywords to avoid conflicts. For example, if your prefix is 'ABC', mods will be named \
             'ABC_ModName'.",
        );
        ui.spacing();
        ui.text("Prefix:");
        ui.set_next_item_width(scaled(ui, 200.0));
        ui.input_text("##mod_prefix", &mut self.mod_prefix).build();
        ui.spacing();
        if self.mod_prefix.is_empty() {
            ui.text_disabled("Leave blank to set later in Settings.");
        } else {
            ui.text_disabled(format!("Example mod name: {}_MyWeapon", self.mod_prefix));
        }
    }

    fn draw_build(&mut self, ui: &Ui, settings: &mut ToolkitSettings) {
        heading(ui, "Build Indexes", 17.0);
        ui.spacing();
        ui.text_wrapped(
            "ModBox21 builds fast offline indexes from your game files, such as the Voice Browser's voice reference \
             index, without re-parsing archives.",
        );
        ui.spacing();
        ui.text("This step is optional.");
        ui.text_disabled("You can skip it and run it later from Settings > Indexes.");
        ui.separator();
        ui.spacing();
        if self.build_indexes.is_empty() {
            ui.text_disabled("No games with valid paths selected. Nothing to build.");
            self.build_skipped = true;
            ui.spacing();
            ui.text_disabled("Click Done to start the toolkit.");
            return;
        }
        if !self.build_started && !self.build_indexes.iter().any(|(_, _, on)| *on) && !self.build_skipped {
            ui.text_colored(semantic_color(ui, "success"), "All selected indexes already exist. No build needed.");
            self.build_skipped = true;
        }
        if self.build_skipped && !self.build_started {
            ui.spacing();
            ui.text_disabled("Click Done to start the toolkit.");
            return;
        }
        if !self.build_started {
            self.draw_build_choices(ui, settings);
            return;
        }
        let total = self.build_queue.len();
        let (game, builder) = &self.build_queue[self.build_index];
        let label = PROFILES.iter().find(|p| p.id == *game).map_or(*game, |p| p.display_name);
        ui.spacing();
        if total > 1 {
            ui.text(format!("Game {} of {total}: {label}", self.build_index + 1));
            ui.progress_bar(((self.build_index as f64 + builder.progress()) / total as f64) as f32).size([-1.0, 0.0]).build();
            ui.spacing();
        } else {
            ui.text(label);
        }
        ui.progress_bar(builder.progress() as f32).size([-1.0, 0.0]).build();
        ui.spacing();
        ui.text_wrapped(builder.status());
        if self.build_index + 1 >= total && builder.done() {
            ui.spacing();
            let error = builder.error();
            if error.is_empty() {
                ui.text_colored(semantic_color(ui, "success"), "Build complete!");
            } else {
                ui.text_colored(semantic_color(ui, "error"), format!("Build error: {error}"));
                ui.text_disabled("You can rebuild indexes later from Settings > Indexes.");
            }
            ui.spacing();
            ui.text_disabled("Click Done to start the toolkit.");
        }
    }

    fn draw_build_choices(&mut self, ui: &Ui, settings: &mut ToolkitSettings) {
        ui.text("Select what to build:");
        ui.spacing();
        for game in self.games.iter().filter(|g| g.selected && g.valid) {
            let rows: Vec<usize> = (0..self.build_indexes.len()).filter(|&i| self.build_indexes[i].0 == game.id).collect();
            if rows.is_empty() {
                continue;
            }
            ui.text(game.display_name);
            ui.indent_by(20.0);
            for row in rows {
                let (id, key, on) = &mut self.build_indexes[row];
                let text = match key {
                    IndexKey::Swf => "SWF Shape Library \u{2014} requires extracted files",
                    IndexKey::VoiceReference => "Voice Reference Index \u{2014} enables Voice Browser",
                };
                toggle(ui, &format!("{text}##{id}_{}", key.setting()), on);
            }
            ui.unindent_by(20.0);
            ui.spacing();
        }
        ui.spacing();
        if ui.button_with_size("Skip", [scaled(ui, 100.0), 0.0]) {
            self.build_indexes.iter_mut().for_each(|(_, _, on)| *on = false);
            self.build_skipped = true;
            return;
        }
        ui.same_line();
        let any = self.build_indexes.iter().any(|(_, _, on)| *on);
        if action_button(ui, "Build Now", true, scaled(ui, 140.0), 0.0, "", any) {
            self.start_build(settings);
        }
    }
}

fn draw_welcome(ui: &Ui) {
    ui.spacing();
    ui.spacing();
    heading(ui, "Welcome to the ModBox21!", 17.0);
    ui.spacing();
    ui.text_wrapped(
        "This wizard will help you set up the toolkit for one or more Bethesda games. You'll select which games to \
         configure, set up installation paths, configure your preferences, and build the search indexes needed for \
         the app to work.",
    );
    ui.spacing();
    ui.text_wrapped("You can change any of these settings later from the Settings menu.");
    ui.spacing();
    ui.spacing();
    ui.text_disabled("Click Next to begin.");
}

/// True when the value changed (typed or picked).
fn browse_row(ui: &Ui, input_id: &str, button: &str, value: &mut String, title: &str) -> bool {
    let style = ui.clone_style();
    let visible = button.split("##").next().unwrap_or(button);
    let button_width = scaled(ui, 80.0).max(ui.calc_text_size(visible)[0] + style.frame_padding()[0] * 2.0 + 16.0);
    ui.set_next_item_width((ui.content_region_avail()[0] - button_width - style.item_spacing()[0]).max(1.0));
    let mut changed = ui.input_text(input_id, value).build();
    ui.same_line();
    if ui.button_with_size(button, [button_width, 0.0])
        && let Some(path) = ui_kit::dialogs::pick_folder(title, value)
    {
        *value = path.display().to_string();
        changed = true;
    }
    changed
}

/// `Meshes/` at the top or under `Data/`.
pub fn validate_extracted(path: &str) -> bool {
    !path.is_empty() && (Path::new(path).join("Meshes").is_dir() || Path::new(path).join("Data").join("Meshes").is_dir())
}
