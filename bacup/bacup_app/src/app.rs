//! Screens and dialogs only see [`Cx`] and push [`Action`]s.

use std::path::{Path, PathBuf};

use std::sync::Arc;
use std::sync::mpsc::TryRecvError;

use bacup_driver::{
    Driver, FakeDriver, NexusCompanionStatus, PreflightResult, ResumePhase, RunEvent, RunHandle, RunMode, RunRequest, SpaceCheck,
};
use dear_app::imgui::{ConfigFlags, Context, OwnedTextureData, TextureFormat, Ui};
use mk_core::settings::ToolkitSettings;
use ui_kit::theme_editor::{ThemeEditor, overrides_from_settings};
use ui_kit::{fonts, theme};

use crate::actions::{Action, ActionQueue};
use crate::dialogs::space_warning::SpaceScan;
use crate::dialogs::{self, cleanup, completion, error_popup, preferences, tales_config};
use crate::project::{self, ProjectId};
use crate::screens::main_view::panel_settings::{Key, PanelSettings};
use crate::screens::main_view::header;
use crate::screens::main_view::progress_estimate::run_phase_weights;
use crate::screens::main_view::run_state::RunState;
use crate::screens::main_view::{self, Logo, MainScreen};
use crate::screens::picker;
use crate::screens::setup::{self, SetupState};
use crate::services::{FakeServices, Services};
use crate::settings_store::SettingsStore;
use crate::tools::ToolsHost;

// In PROFILES order.
const LOGOS: [&[u8]; project::PROFILES.len()] = [
    include_bytes!("../../../resource/bacup/projects/appalachia.png"),
    include_bytes!("../../../resource/bacup/projects/wasteland.png"),
    include_bytes!("../../../resource/bacup/projects/north.png"),
    include_bytes!("../../../resource/bacup/projects/stars.png"),
    include_bytes!("../../../resource/bacup/projects/imperialcity.png"),
    include_bytes!("../../../resource/bacup/projects/london.png"),
    // shortcut: reuses the To The Stars art until Tales of the Commonwealth has its own logo.
    include_bytes!("../../../resource/bacup/projects/stars.png"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    General,
    Paths,
    Extraction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    RerunSetup,
    Undeploy,
}

#[derive(Clone, Debug)]
pub enum Modal {
    /// Open request only: `App::apply_actions` turns it into `Settings` (or switches the open one's page).
    Preferences(Section),
    Settings(dialogs::Slot<preferences::PrefsState>),
    About,
    /// Open request only: `App::apply_actions` turns it into `ThemeEditor`.
    Theme,
    ThemeEditor(dialogs::Slot<ThemeEditor>),
    Changelog,
    KnownIssues,
    Credits,
    Confirm(ConfirmKind),
    Preflight(Box<PreflightResult>),
    NexusCompanions { request: Box<RunRequest>, missing: Vec<NexusCompanionStatus> },
    /// Opening this starts the scan (`App::apply_actions`); the dialog turns itself into `SpaceWarning`.
    SpaceWait { request: Box<RunRequest>, scan: SpaceScan },
    SpaceWarning { request: Box<RunRequest>, check: Box<SpaceCheck> },
    Cleanup(Box<cleanup::CleanupState>),
    Completion(Box<completion::CompletionState>),
    ErrorPopup(error_popup::ErrorState),
    TalesConfig(Box<tales_config::TalesConfigState>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogResult {
    Open,
    Closed,
}

#[derive(Clone, Debug)]
pub enum Route {
    Picker,
    Setup(SetupState),
    Main,
}

/// Per-project state; modals belong to the panel that opened them.
#[derive(Debug, Default)]
pub struct PanelState {
    pub modals: Vec<Modal>,
    pub run_state: RunState,
    pub settings: Option<PanelSettings>,
    pub run_request: Option<RunRequest>,
    completion_open: bool,
    error_open: bool,
    /// Bumped when a cleanup delete finishes; the storage section re-measures on change.
    pub usage_generation: u64,
}

impl PanelState {
    pub fn settings(&mut self, store: &SettingsStore, toolkit: &mut ToolkitSettings, project: ProjectId) -> &mut PanelSettings {
        let pair = project::profile(project).expect("known project").pair;
        let context = header::load_context(toolkit);
        self.settings.get_or_insert_with(|| PanelSettings::load(store, toolkit, project, pair, context))
    }
}

pub struct Cx<'a> {
    pub settings: &'a mut ToolkitSettings,
    pub store: &'a mut SettingsStore,
    pub driver: &'a Arc<dyn Driver>,
    pub services: &'a dyn Services,
    pub actions: &'a mut ActionQueue,
    pub project: ProjectId,
}

pub trait Screen {
    fn draw(&mut self, ui: &Ui, cx: &mut Cx);
}

pub trait Dialog {
    fn draw(&mut self, ui: &Ui, cx: &mut Cx) -> DialogResult;
}

pub fn select_route(settings: &ToolkitSettings, store: &SettingsStore) -> Route {
    if let Some(project) = store.pending_project_setup(settings) {
        return Route::Setup(SetupState::new(project));
    }
    if !settings.setup_complete {
        return Route::Picker;
    }
    let active = store.active_project(settings);
    let profile = project::profile(active).expect("active_project returns known ids");
    // A missing or deleted extraction of an archive-readable game is read from its archives (`resolve_source_archives`).
    if project::games_needing_extraction(settings, profile, true).is_empty() {
        Route::Main
    } else {
        Route::Setup(SetupState::new(active))
    }
}

pub struct App {
    pub settings: ToolkitSettings,
    pub store: SettingsStore,
    pub driver: Arc<dyn Driver>,
    pub services: Arc<dyn Services>,
    pub actions: ActionQueue,
    pub route: Route,
    pub active_project: ProjectId,
    pub panels: Vec<PanelState>,
    pub running: Option<(ProjectId, RunHandle)>,
    /// The "Convert your own" runs still to start after the current one completes.
    user_mods: std::collections::VecDeque<(ProjectId, bacup_driver::PairId, bacup_driver::model::user_mod::UserModSource, String)>,
    /// The run before the next of `user_mods`: the driver takes a new run once this stream closes.
    user_mod_done: Option<RunHandle>,
    pub main: Option<MainScreen>,
    pub tools: ToolsHost,
    pub quit: bool,
}

impl App {
    pub fn new(settings: ToolkitSettings, driver: Box<dyn Driver>, services: Box<dyn Services>) -> Self {
        let store = SettingsStore;
        let tools = ToolsHost::new(&settings, &store);
        let route = select_route(&settings, &store);
        let active_project = store.active_project(&settings);
        Self {
            settings,
            store,
            driver: Arc::from(driver),
            services: Arc::from(services),
            actions: ActionQueue::default(),
            route,
            active_project,
            panels: project::PROFILES.iter().map(|_| PanelState::default()).collect(),
            running: None,
            user_mods: Default::default(),
            user_mod_done: None,
            main: None,
            tools,
            quit: false,
        }
    }

    pub fn for_fixture(route: Route) -> Self {
        let dir = std::env::temp_dir().join(format!("bacup_app_fixture_{}", std::process::id()));
        let settings = ToolkitSettings::from_path(dir.join("toolkit_settings.json"), dir.join("editor_settings.json"));
        let driver = FakeDriver::from_ndjson("").expect("empty stream parses");
        let mut app = Self::new(settings, Box::new(driver), Box::new(FakeServices));
        app.route = route;
        app
    }

    /// `explicit_theme` is the `--theme` argument; without it the saved theme and its colour overrides apply.
    pub fn attach(&mut self, ctx: &mut Context, install_path: String, explicit_theme: Option<&str>, scale: f32) {
        ctx.set_ini_filename(None::<PathBuf>).expect("disable imgui.ini");
        fonts::install(ctx);
        let theme_id = self.theme_id(explicit_theme);
        let overrides = match explicit_theme {
            Some(_) => theme::ColorOverrides::new(),
            None => overrides_from_settings(&self.settings.theme_colors).remove(&theme_id).unwrap_or_default(),
        };
        theme::apply(ctx.style_mut(), &theme::get_theme(&theme_id), &overrides, scale);
        ctx.style_mut().set_font_scale_main(scale);
        let io = ctx.io_mut();
        io.set_config_flags(io.config_flags() | ConfigFlags::NAV_ENABLE_KEYBOARD);
        let logos = LOGOS.iter().map(|png| load_logo(ctx, png)).collect();
        self.main = Some(MainScreen::new(logos, install_path));
    }

    pub fn theme_id(&self, explicit_theme: Option<&str>) -> String {
        explicit_theme.map_or_else(|| theme::get_theme(&self.settings.theme).id.to_owned(), str::to_owned)
    }

    fn panel_index(&self) -> usize {
        project::PROFILES.iter().position(|p| p.id == self.active_project).unwrap_or(0)
    }

    pub fn draw(&mut self, ui: &Ui) {
        self.pump_run_events();
        let panel = self.panel_index();
        let mut cx = Cx {
            settings: &mut self.settings,
            store: &mut self.store,
            driver: &self.driver,
            services: &*self.services,
            actions: &mut self.actions,
            project: self.active_project,
        };
        crate::menu::draw(ui, &mut cx);
        crate::shutdown::guard_draw(ui, || match &mut self.route {
            Route::Picker => picker::draw(ui, &mut cx),
            Route::Setup(state) => setup::draw(ui, state, &mut cx),
            Route::Main => main_view::draw(ui, &mut self.main, &mut self.panels, &mut cx),
        });
        let tales_was_open = has_tales_config(&self.panels[panel].modals);
        dialogs::draw_all(ui, &mut self.panels[panel].modals, &mut cx);
        self.finish_modals(panel, tales_was_open);
        self.update_tools_output_root(panel);
        self.tools.draw(ui);
        self.apply_actions();
    }

    fn finish_modals(&mut self, panel: usize, tales_was_open: bool) {
        for state in &mut self.panels {
            if state.completion_open && !state.modals.iter().any(|m| matches!(m, Modal::Completion(_))) {
                state.completion_open = false;
                state.run_state.dismiss_completion();
            }
            if state.error_open && !state.modals.iter().any(|m| matches!(m, Modal::ErrorPopup(_))) {
                state.error_open = false;
                state.run_state.dismiss_error();
            }
            for modal in &mut state.modals {
                if let Modal::Cleanup(cleanup) = modal
                    && std::mem::take(&mut cleanup.delete_finished)
                {
                    state.usage_generation += 1;
                }
            }
        }
        if tales_was_open && !has_tales_config(&self.panels[panel].modals) {
            let profile = &project::PROFILES[panel];
            let context = header::load_context(&self.settings);
            let fresh = PanelSettings::load(&self.store, &mut self.settings, profile.id, profile.pair, context);
            if let Some(settings) = &mut self.panels[panel].settings {
                settings.tales_config_edits = fresh.tales_config_edits;
            }
        }
    }

    fn update_tools_output_root(&mut self, panel: usize) {
        if self.tools.wants_output_root() {
            let root = self.panels[panel].settings.as_ref().and_then(|s| s.build_request(RunMode::Full).install.path);
            self.tools.set_output_root(root);
        }
    }

    fn pump_run_events(&mut self) {
        if let Some(done) = &self.user_mod_done
            && matches!(done.events.try_recv(), Err(TryRecvError::Disconnected))
        {
            self.user_mod_done = None;
            self.start_next_user_mod();
        }
        let Some((project, handle)) = &self.running else { return };
        let project = *project;
        let mut events = Vec::new();
        loop {
            match handle.events.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !events.iter().any(RunEvent::is_terminal) {
                        events.push(RunEvent::Error {
                            message: "The conversion stopped unexpectedly.".into(),
                            details: "The run's event channel closed before it finished.".into(),
                        });
                    }
                    break;
                }
            }
        }
        let finished = events.iter().any(RunEvent::is_terminal);
        for event in &events {
            self.deliver_event(project, event);
        }
        if finished {
            let done = self.running.take().map(|(_, handle)| handle);
            crate::music::panel::end_session(project);
            // A failed or cancelled run stops the rest of a folder's plugins.
            let succeeded = |event: &RunEvent| matches!(event, RunEvent::Complete { summary, .. } if summary.exit_code == 0 && !summary.cancelled);
            if events.iter().any(succeeded) && !self.user_mods.is_empty() {
                self.user_mod_done = done;
            } else {
                self.user_mods.clear();
            }
        }
    }

    pub fn deliver_event(&mut self, project: ProjectId, event: &RunEvent) {
        if let Some(index) = project::PROFILES.iter().position(|p| p.id == project) {
            let panel = &mut self.panels[index];
            main_view::run_state::apply_event(&mut panel.run_state, event);
            dialogs::preflight::open_pending(&mut panel.run_state, &mut self.actions);
            // Saved now, because a crash or power cut leaves no later moment to do it.
            if matches!(event, RunEvent::PhaseStart { .. })
                && panel.run_request.as_ref().is_some_and(|run| run.mode == RunMode::Full && run.user_mod.is_none())
                && let Some(phase) = panel.run_state.resume_point()
            {
                let settings = panel.settings(&self.store, &mut self.settings, project);
                if settings.recovery_phase != phase {
                    settings.recovery_phase = phase;
                    if let Err(error) = settings.clone().persist(&self.store, &mut self.settings, Key::RecoveryPhase) {
                        log::warn!("cannot save where to resume: {error}");
                    }
                }
            }
            if let Some(done) = &panel.run_state.completion
                && !panel.completion_open
            {
                let request = panel.run_request.clone().unwrap_or_default();
                let state = completion::CompletionState::new(request, done.mod_path.clone(), done.report.clone());
                panel.modals.push(Modal::Completion(Box::new(state)));
                panel.completion_open = true;
            }
            if let Some(error) = &panel.run_state.error
                && !panel.error_open
            {
                let state = error_popup::ErrorState { message: error.message.clone(), details: error.details.clone() };
                panel.modals.push(Modal::ErrorPopup(state));
                panel.error_open = true;
            }
        }
    }

    fn apply_actions(&mut self) {
        for action in self.actions.drain() {
            match action {
                Action::OpenModal(mut modal) => {
                    if let Modal::SpaceWait { request, scan } = &modal {
                        scan.start(Arc::clone(&self.driver), (**request).clone());
                    }
                    if let Modal::Cleanup(state) = &mut modal {
                        state.start_scan(Arc::clone(&self.services), self.running.is_some());
                    }
                    let panel = self.panel_index();
                    let modals = &mut self.panels[panel].modals;
                    match modal {
                        Modal::Preferences(section) => {
                            let open = modals.iter().find_map(|m| if let Modal::Settings(slot) = m { Some(slot) } else { None });
                            match open {
                                Some(slot) => slot.0.borrow_mut().panel.select(preferences::section_index(section)),
                                None => modals.push(Modal::Settings(dialogs::Slot::new(preferences::new_state(
                                    &self.settings,
                                    section,
                                    preferences::default_env_path(),
                                )))),
                            }
                        }
                        Modal::Theme => {
                            if !modals.iter().any(|m| matches!(m, Modal::ThemeEditor(_))) {
                                modals.push(Modal::ThemeEditor(dialogs::Slot::new(ThemeEditor::default())));
                            }
                        }
                        other => modals.push(other),
                    }
                }
                Action::CloseModal => {
                    let panel = self.panel_index();
                    self.panels[panel].modals.pop();
                }
                Action::SetRoute(route) => self.route = route,
                Action::SwitchProject(id) => {
                    self.active_project = id;
                    if let Err(error) = self.store.set_active_project(&mut self.settings, id) {
                        eprintln!("cannot save active project: {error}");
                    }
                }
                Action::StartRun(project, request, start_phase) => self.start_run(project, *request, start_phase),
                Action::StartMode(project, mode) => {
                    let request = self.panel_settings(project).build_request(mode);
                    self.start_run(project, request, ResumePhase::Prepare);
                }
                Action::StartUserMods(project, pair, mods) => {
                    self.user_mods = mods.into_iter().map(|(source, name)| (project, pair, source, name)).collect();
                    self.start_next_user_mod();
                }
                Action::Cancel => {
                    if let Some((_, handle)) = &self.running {
                        handle.cancel.cancel();
                    }
                }
                Action::OpenTool(tool) => self.tools.open(tool, &self.settings),
                Action::Relaunch => {
                    if let Err(error) = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn()) {
                        eprintln!("cannot relaunch: {error}");
                    }
                    self.quit = true;
                }
                Action::Quit => self.quit = true,
            }
        }
    }

    fn start_next_user_mod(&mut self) {
        let Some((project, pair, source, mod_name)) = self.user_mods.pop_front() else { return };
        // A user mod converts through one pair of its base project, never a chain.
        let mut request = self.panel_settings(project).build_request(RunMode::Full);
        request.pair = pair;
        request.chain.clear();
        request.user_mod = Some(source);
        request.mod_name = Some(mod_name);
        self.locate_base_id_maps(&mut request);
        self.start_run(project, request, ResumePhase::Prepare);
        if self.running.is_none() {
            self.user_mods.clear();
        }
    }

    /// When the base's id maps cannot be found, the player is asked for the base mod's folder; cancelling converts by EditorID alone.
    fn locate_base_id_maps(&mut self, request: &mut RunRequest) {
        use bacup_driver::regen::user_mod::{BASE_MOD_DIR_KEY, id_map_file_name};
        let pair = bacup_driver::model::source_pairs::get_pair(request.pair);
        let saved = self.settings.get_game_paths(pair.source_install_game).get(BASE_MOD_DIR_KEY).and_then(serde_json::Value::as_str).map(str::to_owned);
        let Some(source) = request.user_mod.as_mut() else { return };
        source.maps_dir = saved.filter(|dir| !dir.trim().is_empty()).map(PathBuf::from);
        if !self.driver.missing_base_id_maps(request).unwrap_or(false) {
            return;
        }
        let file = id_map_file_name(pair.output_mod_name);
        let title = format!("Select your converted {} mod folder (it holds {file})", pair.output_mod_name);
        let Some(folder) = ui_kit::dialogs::pick_folder(&title, "") else { return };
        if !folder.join(&file).is_file() {
            eprintln!("{} has no {file}: the mod's references are mapped by EditorID only", folder.display());
            return;
        }
        if let Err(error) = self.settings.set_game_master_path(pair.source_install_game, BASE_MOD_DIR_KEY, &folder.display().to_string()) {
            eprintln!("cannot save the {} mod folder: {error}", pair.output_mod_name);
        }
        if let Some(source) = request.user_mod.as_mut() {
            source.maps_dir = Some(folder);
        }
    }

    fn panel_settings(&mut self, project: ProjectId) -> &mut PanelSettings {
        let index = project::PROFILES.iter().position(|p| p.id == project).unwrap_or(0);
        self.panels[index].settings(&self.store, &mut self.settings, project)
    }

    fn start_run(&mut self, project: ProjectId, request: RunRequest, start_phase: ResumePhase) {
        if self.running.is_some() {
            eprintln!("{}", bacup_driver::DriverError::Busy);
            return;
        }
        let converts = !matches!(
            request.mode,
            RunMode::DeployExisting
                | RunMode::Undeploy
                | RunMode::DeployCompanions
                | RunMode::RepairTalesFeatures
                | RunMode::ScriptsOnly
                | RunMode::UpgradeMaterialsOnly
                | RunMode::BakeLighting
                | RunMode::BakeWorld
        );
        let started_with = request.clone();
        match self.driver.start_run(request) {
            Ok(handle) => {
                let options = self.panel_settings(project).weight_options(start_phase);
                let weights = run_phase_weights(&options, &started_with.pairs());
                let index = project::PROFILES.iter().position(|p| p.id == project).unwrap_or(0);
                self.panels[index].run_state.begin_run(weights);
                self.panels[index].run_request = Some(started_with);
                self.running = Some((project, handle));
                if converts {
                    crate::music::panel::begin_session(project, &self.settings, &self.store);
                }
            }
            Err(error) => {
                log::error!(target: "bacup.run", "cannot start run: {error}");
                let index = project::PROFILES.iter().position(|p| p.id == project).unwrap_or(0);
                self.panels[index].run_state.apply(&RunEvent::Error { message: error.to_string(), details: String::new() });
            }
        }
    }
}

fn has_tales_config(modals: &[Modal]) -> bool {
    modals.iter().any(|m| matches!(m, Modal::TalesConfig(_)))
}

fn load_logo(ctx: &mut Context, png: &[u8]) -> Logo {
    let image = image::load_from_memory(png).expect("bundled logo decodes").into_rgba8();
    let (width, height) = image.dimensions();
    let baseline = image.pixels().map(|p| p[3]).min().unwrap_or(0);
    let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[3] > baseline {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    if x1 <= x0 || y1 <= y0 {
        (x0, y0, x1, y1) = (0, 0, width, height);
    }
    let texture = OwnedTextureData::from_pixels(TextureFormat::RGBA32, width, height, image.as_raw())
        .expect("logo pixels match their dimensions");
    Logo {
        texture: ctx.register_texture(texture),
        uv0: [x0 as f32 / width as f32, y0 as f32 / height as f32],
        uv1: [x1 as f32 / width as f32, y1 as f32 / height as f32],
        aspect: (x1 - x0) as f32 / (y1 - y0) as f32,
    }
}

/// Mirrors render_smoke's fixture path so both screenshots show the same install folder.
pub fn fixture_install_path(screenshot: Option<&Path>) -> String {
    let parent = screenshot.and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
    parent.join("fixture-output").join("A very long project folder name").display().to_string().replace('/', "\\")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn settings_in(dir: &Path, file: serde_json::Value) -> ToolkitSettings {
        std::fs::write(dir.join("toolkit_settings.json"), file.to_string()).unwrap();
        ToolkitSettings::from_path(dir.join("toolkit_settings.json"), dir.join("editor_settings.json"))
    }

    fn route_name(route: &Route) -> String {
        match route {
            Route::Picker => "picker".into(),
            Route::Setup(state) => format!("setup:{}", state.project),
            Route::Main => "main".into(),
        }
    }

    #[test]
    fn route_selection_follows_the_baseline_order() {
        let dir = tempfile::tempdir().unwrap();
        let extracted = dir.path().join("extracted");
        std::fs::create_dir_all(&extracted).unwrap();
        std::fs::write(extracted.join("a.txt"), "x").unwrap();
        let store = SettingsStore;
        let route = |file| route_name(&select_route(&settings_in(dir.path(), file), &store));

        assert_eq!(route(json!({})), "picker");
        let pending = json!({"workspaces": {"appalachia": {"pending_project_setup": "stars"}}});
        assert_eq!(route(pending), "setup:stars");
        let pending_beats_complete = json!({"setup_complete": true,
            "workspaces": {"appalachia": {"pending_project_setup": "north"}}});
        assert_eq!(route(pending_beats_complete), "setup:north");
        assert_eq!(route(json!({"setup_complete": true})), "main");

        // A missing extraction does not send the player to setup: every source game converts from its archives.
        let unextracted = json!({"setup_complete": true, "paths": {"fo76": {"root_dir": "C:/fo76"}}});
        assert_eq!(route(unextracted), "main");
        let extracted_paths = json!({"setup_complete": true, "paths": {"fo76": {
            "root_dir": "C:/fo76", "extracted_dir": extracted.display().to_string()}}});
        assert_eq!(route(extracted_paths), "main");
    }

    fn complete_event() -> RunEvent {
        RunEvent::Complete { mod_path: PathBuf::from("mods"), summary: bacup_driver::FinalReport::default() }
    }

    fn completion_modals(app: &App) -> usize {
        app.panels[0].modals.iter().filter(|m| matches!(m, Modal::Completion(_))).count()
    }

    #[test]
    fn completion_opens_once_per_run_and_dismiss_clears_it() {
        let mut app = App::for_fixture(Route::Main);
        app.panels[0].run_request = Some(RunRequest { deploy_loose: true, ..Default::default() });
        app.deliver_event("appalachia", &complete_event());
        app.deliver_event("appalachia", &complete_event());
        assert_eq!(completion_modals(&app), 1);
        let Some(Modal::Completion(state)) = app.panels[0].modals.first() else { panic!("completion modal") };
        assert!(state.request.deploy_loose, "the run's own request");

        app.finish_modals(0, false);
        assert!(app.panels[0].run_state.completion.is_some(), "still open");
        app.panels[0].modals.clear();
        app.finish_modals(0, false);
        assert!(app.panels[0].run_state.completion.is_none());
        app.finish_modals(0, false);
        assert_eq!(completion_modals(&app), 0);
    }

    #[test]
    fn a_stopped_conversion_offers_to_resume_from_the_step_it_was_in() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::for_fixture(Route::Main);
        app.settings = settings_in(dir.path(), json!({}));
        let start = |app: &mut App, name: &str| {
            let data = bacup_driver::PhaseProgress { phase_name: name.into(), status: bacup_driver::PhaseStatus::Running, ..Default::default() };
            app.deliver_event("appalachia", &RunEvent::PhaseStart { data });
            app.panel_settings("appalachia").recovery_phase
        };
        app.panels[0].run_request = Some(RunRequest::default());
        app.panels[0].run_state.begin_run(Default::default());
        assert_eq!(start(&mut app, "Convert NIFs"), ResumePhase::Lodgen, "the plugin is not written yet");
        assert_eq!(start(&mut app, "Build Precombines"), ResumePhase::Precombine);
        assert_eq!(app.store.get(&app.settings, "recovery_phase"), Some(json!("precombine")));

        let source = bacup_driver::model::user_mod::UserModSource::default();
        app.panels[0].run_request = Some(RunRequest { user_mod: Some(source), ..Default::default() });
        app.panels[0].run_state.begin_run(Default::default());
        assert_eq!(start(&mut app, "Pack BA2"), ResumePhase::Precombine, "resuming is for the whole game");
    }

    fn error_event() -> RunEvent {
        RunEvent::Error { message: "NIF conversion failed".into(), details: "Traceback".into() }
    }

    fn error_popups(app: &App) -> usize {
        app.panels[0].modals.iter().filter(|m| matches!(m, Modal::ErrorPopup(_))).count()
    }

    #[test]
    fn run_error_opens_one_conversion_failed_popup_and_close_dismisses_it() {
        let mut app = App::for_fixture(Route::Main);
        app.deliver_event("appalachia", &error_event());
        app.deliver_event("appalachia", &error_event());
        assert_eq!(error_popups(&app), 1);
        let Some(Modal::ErrorPopup(state)) = app.panels[0].modals.first() else { panic!("error popup") };
        assert_eq!((state.message.as_str(), state.details.as_str()), ("NIF conversion failed", "Traceback"));

        app.finish_modals(0, false);
        assert!(app.panels[0].run_state.error.is_some(), "still open");
        app.panels[0].modals.clear();
        app.finish_modals(0, false);
        assert!(app.panels[0].run_state.error.is_none());
        assert_eq!(error_popups(&app), 0);
    }

    #[test]
    fn a_folder_of_user_mods_runs_one_after_another_and_a_failure_stops_the_rest() {
        let complete = serde_json::to_string(&RunEvent::Complete { mod_path: PathBuf::new(), summary: Default::default() }).unwrap();
        let mut app = App::for_fixture(Route::Main);
        app.driver = Arc::new(FakeDriver::from_ndjson(&complete).unwrap());
        let source = |name: &str| bacup_driver::model::user_mod::UserModSource { plugin: name.into(), ..Default::default() };
        let mods = vec![(source("A.esp"), "A_FO4".to_owned()), (source("B.esp"), "B_FO4".to_owned())];
        app.actions.push(Action::StartUserMods("appalachia", bacup_driver::PairId::Fo76Fo4, mods));
        app.apply_actions();
        assert_eq!((app.running.is_some(), app.user_mods.len()), (true, 1));
        // The fake driver, like the real one, takes the next run once the finished run's stream closes.
        while app.user_mods.len() == 1 {
            app.pump_run_events();
            std::thread::yield_now();
        }
        assert_eq!((app.running.is_some(), app.user_mods.len()), (true, 0), "B starts once A completes");
        assert_eq!(app.panels[0].run_request.as_ref().and_then(|r| r.mod_name.as_deref()), Some("B_FO4"));

        app.user_mods.push_back(("appalachia", bacup_driver::PairId::Fo76Fo4, source("C.esp"), "C_FO4".to_owned()));
        let (sender, events) = std::sync::mpsc::channel();
        drop(sender);
        app.running = Some(("appalachia", RunHandle { events, cancel: Default::default() }));
        app.pump_run_events();
        assert_eq!((app.running.is_some(), app.user_mods.len()), (false, 0), "a failed run drops the rest");
    }

    #[test]
    fn dropped_run_channel_ends_the_run_with_an_error() {
        let mut app = App::for_fixture(Route::Main);
        let (sender, events) = std::sync::mpsc::channel();
        drop(sender);
        app.running = Some(("appalachia", RunHandle { events, cancel: Default::default() }));
        app.pump_run_events();
        assert!(app.running.is_none());
        assert_eq!(app.panels[0].run_state.view, main_view::run_state::RunPhaseView::Error);
        assert_eq!(error_popups(&app), 1);
    }

    #[test]
    fn opening_settings_twice_switches_the_page_instead_of_pushing() {
        let mut app = App::for_fixture(Route::Main);
        app.actions.push(Action::OpenModal(Modal::Preferences(Section::General)));
        app.actions.push(Action::OpenModal(Modal::Preferences(Section::Paths)));
        app.apply_actions();
        assert!(matches!(app.panels[0].modals.as_slice(), [Modal::Settings(_)]));
    }

    #[test]
    fn cleanup_modal_starts_its_scan_once_and_a_finished_delete_bumps_the_generation() {
        let mut app = App::for_fixture(Route::Main);
        app.actions.push(Action::OpenModal(Modal::Cleanup(Box::default())));
        app.apply_actions();
        let Some(Modal::Cleanup(state)) = app.panels[0].modals.first_mut() else { panic!("cleanup modal") };
        assert_eq!(state.status, cleanup::Status::Scanning);
        state.start_scan(Arc::clone(&app.services), false);
        state.delete_finished = true;
        app.finish_modals(0, false);
        assert_eq!(app.panels[0].usage_generation, 1);
        app.finish_modals(0, false);
        assert_eq!(app.panels[0].usage_generation, 1, "signalled once");
    }
}
