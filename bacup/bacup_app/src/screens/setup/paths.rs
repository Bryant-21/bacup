//! Step 4 (game paths) and the state steps 3-5 share. The wizard's roots, extracted folders, cleanup toggles,
//! preparation and extraction handle live in one per-thread [`Wizard`]: the shell builds each step with no common owner.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bacup_driver::services::{ExtractHandle, ExtractJob};
use bacup_driver::{DiskUsage, StoreInstallStatus};
use dear_app::imgui::Ui;
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};
use ui_kit::dialogs::pick_folder;
use ui_kit::widgets::{heading, scaled, semantic_color, toggle};

use super::{Footer, SetupState, SetupStep, ShellState, StepOutcome};
use crate::app::{App, Cx, Route};
use crate::project::{self, Profile, ProjectId};
use crate::screens::main_view::panel_settings::CONVERT_FALLOUT3_KEY;
use crate::services::Services;
use crate::settings_store::SettingsStore;

pub const CLEANUP_MOD_OUTPUT_KEY: &str = "cleanup_mod_output_after_deploy";
pub const CLEANUP_EXTRACTED_KEY: &str = "cleanup_app_owned_extracted";
pub const READ_SOURCE_ARCHIVES_KEY: &str = "read_source_archives";

const VERIFIED_INSTALL_GAMES: [&str; 7] = ["fo4", "fo76", "fnv", "fo3", "skyrimse", "starfield", "oblivionremastered"];

pub fn game_label(game: &str) -> &str {
    match game {
        "fo4" => "Fallout 4",
        "fo76" => "Fallout 76",
        "fnv" => "Fallout: New Vegas",
        "fo3" => "Fallout 3",
        "skyrimse" => "Skyrim Special Edition",
        "starfield" => "Starfield",
        "oblivionremastered" => "Oblivion Remastered",
        "folon" => "Fallout: London",
        other => other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prep {
    Fresh,
    Pending,
    Ready,
}

pub struct Wizard {
    pub project: ProjectId,
    pub profile: &'static Profile,
    /// Fallout 3 beside New Vegas; only the wasteland project asks.
    pub convert_fallout3: bool,
    pub roots: Vec<String>,
    pub extracted: Vec<String>,
    pub usmaps: Vec<String>,
    pub cleanup_mod_output: bool,
    pub cleanup_extracted: bool,
    /// Convert from the games' BA2/BSA archives in place; no extraction for those games.
    pub read_source_archives: bool,
    pub prep: Prep,
    /// Fixtures keep the preparation mask up instead of finishing it.
    pub hold_prep: bool,
    pub prep_error: Option<String>,
    pub estimates: HashMap<String, f64>,
    pub usage: DiskUsage,
    pub paths_ok: bool,
    pub start_error: Option<String>,
    pub extractor: Option<ExtractHandle>,
    results_applied: bool,
    store_cache: HashMap<&'static str, (String, StoreInstallStatus)>,
    root_valid: HashMap<&'static str, ValueFor<bool>>,
    dir_probes: RefCell<HashMap<String, bool>>,
}

/// A value computed for one input text; reused until that text changes.
#[derive(Default)]
struct ValueFor<V> {
    input: String,
    value: Option<V>,
}

impl<V: Clone> ValueFor<V> {
    fn get(&mut self, input: &str, compute: impl FnOnce() -> V) -> V {
        if self.input != input || self.value.is_none() {
            self.input = input.to_owned();
            self.value = Some(compute());
        }
        self.value.clone().expect("just computed")
    }
}

thread_local! {
    static WIZARD: RefCell<Option<Wizard>> = const { RefCell::new(None) };
}

/// Drops the wizard so the next step draw rebuilds it from settings; every new [`SetupState`] starts clean.
pub fn reset_wizard() {
    WIZARD.with(|slot| *slot.borrow_mut() = None);
}

/// The wizard is taken out of its slot meanwhile so `f` can use `cx` mutably.
pub fn with_wizard<R>(cx: &mut Cx, f: impl FnOnce(&mut Wizard, &mut Cx) -> R) -> R {
    let existing = WIZARD.with(|slot| slot.borrow_mut().take()).filter(|w| w.project == cx.project);
    let mut wizard = existing.or_else(|| Wizard::new(cx.project, cx.settings, cx.store)).expect("known project");
    let result = f(&mut wizard, cx);
    install(wizard);
    result
}

fn install(wizard: Wizard) {
    WIZARD.with(|slot| *slot.borrow_mut() = Some(wizard));
}

pub fn read_wizard<R>(f: impl FnOnce(Option<&Wizard>) -> R) -> R {
    WIZARD.with(|slot| f(slot.borrow().as_ref()))
}

fn setting_text(settings: &ToolkitSettings, game: &str, key: &str) -> String {
    settings.get_game_paths(game).get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}


fn comparable(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn is_inside(path: &str, root: &str) -> bool {
    let (path, root) = (comparable(path), comparable(root));
    !root.is_empty() && (path == root || path.starts_with(&format!("{root}/")))
}

impl Wizard {
    fn new(project: ProjectId, settings: &ToolkitSettings, store: &SettingsStore) -> Option<Self> {
        let profile = project::profile(project)?;
        let convert_fallout3 =
            store.panel_get(settings, project, CONVERT_FALLOUT3_KEY).and_then(|v| v.as_bool()).unwrap_or(true);
        let flag = |key: &str, default: bool| store.setup_get(settings, project, key).and_then(|v| v.as_bool()).unwrap_or(default);
        Some(Self {
            project,
            profile: project::chosen_profile(project, convert_fallout3)?,
            convert_fallout3,
            roots: profile.games.iter().map(|g| setting_text(settings, g, "root_dir")).collect(),
            extracted: profile.games.iter().map(|g| setting_text(settings, g, "extracted_dir")).collect(),
            usmaps: profile.games.iter().map(|g| setting_text(settings, g, "usmap_path")).collect(),
            cleanup_mod_output: flag(CLEANUP_MOD_OUTPUT_KEY, true),
            cleanup_extracted: flag(CLEANUP_EXTRACTED_KEY, false),
            // Setup always reads archives; extraction is an advanced Settings option.
            read_source_archives: true,
            prep: Prep::Fresh,
            hold_prep: false,
            prep_error: None,
            estimates: HashMap::new(),
            usage: DiskUsage::default(),
            paths_ok: false,
            start_error: None,
            extractor: None,
            results_applied: false,
            store_cache: HashMap::new(),
            root_valid: HashMap::new(),
            dir_probes: RefCell::new(HashMap::new()),
        })
    }

    fn probe(&self, dir: &str) -> bool {
        *self.dir_probes.borrow_mut().entry(dir.to_owned()).or_insert_with(|| project::has_extracted(dir))
    }

    fn has_extracted(&self, dir: &str) -> bool {
        let dir = dir.trim();
        !dir.is_empty() && self.probe(dir)
    }

    /// With Fallout 3 switched off too: `roots` and `extracted` keep its folder for when it is switched on.
    fn all_games(&self) -> &'static [&'static str] {
        project::profile(self.project).map_or(&[][..], |profile| profile.games)
    }

    fn set_fallout3(&mut self, on: bool) {
        self.convert_fallout3 = on;
        self.profile = project::chosen_profile(self.project, on).expect("known project");
    }

    fn index(&self, game: &str) -> usize {
        self.all_games().iter().position(|g| *g == game).unwrap_or(0)
    }

    fn asks_for_fallout3(&self) -> bool {
        self.all_games().contains(&"fo3")
    }

    pub fn preparing(&self) -> bool {
        self.prep != Prep::Ready
    }

    /// Drives preparation one frame at a time so the shell's mask is drawn before the (blocking) call.
    /// Returns true while the step must show nothing but the waiting text.
    pub fn advance_prep(&mut self, cx: &Cx, shell: &mut ShellState) -> bool {
        match self.prep {
            Prep::Fresh => {
                self.prep = Prep::Pending;
                shell.loading = Some("Finding installed games...".into());
            }
            Prep::Pending if !self.hold_prep => {
                match cx.services.prepare_setup(self.project, cx.settings) {
                    Ok(prep) => {
                        for (game, root) in prep.game_roots {
                            let index = self.index(&game);
                            if self.all_games().contains(&game.as_str()) && self.roots[index].is_empty() {
                                self.roots[index] = root.display().to_string();
                            }
                        }
                        self.estimates = prep.estimated_extract_gb;
                        self.usage = prep.space_usage;
                    }
                    Err(error) => self.prep_error = Some(error.to_string()),
                }
                self.prep = Prep::Ready;
                shell.loading = None;
            }
            Prep::Pending => shell.loading = Some("Finding installed games...".into()),
            Prep::Ready => {}
        }
        self.preparing()
    }

    fn game_estimate_gb(&self, game: &str) -> Option<f64> {
        self.estimates.get(game).copied()
    }

    // Sum of the per-game estimates: unknown and zero estimates add nothing.
    pub fn estimate_total_gb<'a>(&self, games: impl IntoIterator<Item = &'a str>) -> f64 {
        games.into_iter().filter_map(|game| self.game_estimate_gb(game)).sum()
    }

    fn store_status(&mut self, services: &dyn Services, game: &'static str, root: &str) -> StoreInstallStatus {
        if let Some((cached_root, status)) = self.store_cache.get(game) {
            if cached_root == root {
                return status.clone();
            }
        }
        let status = services.validate_store_install(game, Path::new(root)).unwrap_or_else(|error| StoreInstallStatus {
            game: game.into(),
            ok: false,
            store: None,
            message: error.to_string(),
        });
        self.store_cache.insert(game, (root.to_owned(), status.clone()));
        status
    }

    /// (local check passed, overall ok, store failure reason)
    fn root_status(&mut self, services: &dyn Services, game: &'static str) -> (bool, bool, Option<String>) {
        let root = self.roots[self.index(game)].clone();
        let local_ok = !root.is_empty()
            && self.root_valid.entry(game).or_default().get(&root, || services.validate_game_path(game, Path::new(&root)).unwrap_or(false));
        if !local_ok || !VERIFIED_INSTALL_GAMES.contains(&game) {
            return (local_ok, local_ok, None);
        }
        let status = self.store_status(services, game, &root);
        (true, status.ok, (!status.ok).then_some(status.message))
    }

    pub fn extracted_error(&self, services: &dyn Services, settings: &ToolkitSettings) -> String {
        let mut roots: Vec<String> = Vec::new();
        for game in self.profile.source_games {
            roots.push(self.roots[self.index(game)].clone());
            roots.push(setting_text(settings, game, "pts_root_dir"));
        }
        for game in self.profile.source_games {
            let selected = self.extracted[self.index(game)].trim();
            let destination = if selected.is_empty() {
                services.extracted_output_dir(game).display().to_string()
            } else {
                selected.to_owned()
            };
            if roots.iter().any(|root| is_inside(&destination, root)) {
                return format!("Extracted folder must be outside the source game install folders: {destination}");
            }
        }
        String::new()
    }

    pub fn games_without_extracted(&self) -> Vec<&'static str> {
        self.profile
            .source_games
            .iter()
            .copied()
            .filter(|g| !(self.read_source_archives && project::archive_readable(g)))
            .filter(|g| !self.has_extracted(&self.extracted[self.index(g)]))
            .collect()
    }

    pub fn paths_footer_label(&self) -> String {
        match self.games_without_extracted().len() {
            0 => "Open Converter".into(),
            count => format!("Extract {count} game(s) / Continue"),
        }
    }

    pub fn persist_cleanup(&self, cx: &mut Cx) {
        cx.store.setup_set(cx.settings, self.project, CLEANUP_MOD_OUTPUT_KEY, json!(self.cleanup_mod_output));
        cx.store.setup_set(cx.settings, self.project, CLEANUP_EXTRACTED_KEY, json!(self.cleanup_extracted));
        cx.store.setup_set(cx.settings, self.project, READ_SOURCE_ARCHIVES_KEY, json!(self.read_source_archives));
        if let Err(error) = cx.store.save(cx.settings) {
            eprintln!("cannot save cleanup preferences: {error}");
        }
    }

    fn persist_paths(&self, cx: &mut Cx) {
        if self.asks_for_fallout3() {
            cx.store.panel_set(cx.settings, self.project, CONVERT_FALLOUT3_KEY, json!(self.convert_fallout3));
        }
        for (index, game) in self.profile.games.iter().enumerate() {
            if needs_usmap(game) {
                if let Err(error) = cx.settings.set_game_usmap_path(game, self.usmaps[index].trim()) {
                    eprintln!("cannot save {game} mapping file: {error}");
                }
            }
            let (root, extracted) = (&self.roots[index], self.extracted[index].trim());
            if !root.is_empty() {
                if let Err(error) = cx.settings.set_game_root_dir(game, root) {
                    eprintln!("cannot save {game} root: {error}");
                }
            }
            if !extracted.is_empty() {
                if let Err(error) = cx.settings.set_game_extracted_dir(game, extracted) {
                    eprintln!("cannot save {game} extracted folder: {error}");
                }
            }
        }
        self.persist_cleanup(cx);
    }

    /// Ok(true) when an extraction started, Ok(false) when every source game already has data.
    pub fn start_extraction(&mut self, cx: &mut Cx) -> Result<bool, String> {
        let error = self.extracted_error(cx.services, cx.settings);
        if !error.is_empty() {
            return Err(error);
        }
        self.persist_paths(cx);
        self.dir_probes.borrow_mut().clear();
        let jobs: Vec<ExtractJob> = self
            .games_without_extracted()
            .into_iter()
            .map(|game| {
                let index = self.index(game);
                let chosen = self.extracted[index].trim();
                let out_dir = if chosen.is_empty() { cx.services.extracted_output_dir(game) } else { PathBuf::from(chosen) };
                ExtractJob { game: game.into(), root: PathBuf::from(&self.roots[index]), out_dir, smart: false }
            })
            .collect();
        if jobs.is_empty() {
            return Ok(false);
        }
        self.extractor = Some(cx.services.extract_games(&jobs).map_err(|e| e.to_string())?);
        self.results_applied = false;
        Ok(true)
    }

    /// Once the extraction is done: finished games become their extracted folder and are recorded as app-owned.
    pub fn apply_results(&mut self, cx: &mut Cx) {
        let Some(extractor) = &self.extractor else { return };
        if self.results_applied || !extractor.done() {
            return;
        }
        self.results_applied = true;
        for result in extractor.results() {
            if !result.ok || !self.profile.source_games.contains(&result.game.as_str()) {
                continue;
            }
            if let Err(error) = cx.settings.set_game_extracted_dir(&result.game, &result.out_dir.display().to_string()) {
                eprintln!("cannot save {} extracted folder: {error}", result.game);
            }
            if let Err(error) =
                cx.services.record_app_owned_extraction(self.project, cx.settings, &result.game, &result.out_dir)
            {
                eprintln!("cannot record extraction of {}: {error}", result.game);
            }
        }
    }
}

pub fn title(ui: &Ui, title: &str, subtitle: &str) {
    heading(ui, title, 17.0);
    if !subtitle.is_empty() {
        ui.text_wrapped(subtitle);
    }
    ui.spacing();
}

fn folder_field(ui: &Ui, id: &str, value: &mut String, pick_title: &str) {
    let style = ui.clone_style();
    let browse = format!("Browse...##{id}");
    let button_width = ui.calc_text_size("Browse...")[0] + style.frame_padding()[0] * 2.0;
    ui.set_next_item_width((ui.content_region_avail()[0] - button_width - style.item_spacing()[0]).max(scaled(ui, 90.0)));
    ui.input_text(format!("##{id}"), value).build();
    ui.same_line();
    if ui.button(&browse) {
        if let Some(picked) = pick_folder(pick_title, value) {
            *value = picked.display().to_string();
        }
    }
}

fn needs_usmap(game: &str) -> bool {
    mk_core::game_profiles::get_profile(game).is_some_and(|p| p.unreal_content_subpath.is_some())
}

pub struct Step;

impl SetupStep for Step {
    fn draw(&mut self, ui: &Ui, cx: &mut Cx, shell: &mut ShellState) {
        with_wizard(cx, |w, cx| {
            if w.advance_prep(cx, shell) {
                ui.text_disabled("Checking game paths...");
                return;
            }
            title(
                ui,
                "Game Paths",
                "Select this project's Steam or GOG install folders. Game files are read straight from their archives; \
                 extracted folders are an advanced option in Settings.",
            );
            let [success, warning, error] = ["success", "warning", "error"].map(|role| semantic_color(ui, role));
            let mut all_valid = true;
            if w.asks_for_fallout3() {
                let mut on = w.convert_fallout3;
                if toggle(ui, "Convert Fallout 3 as well", &mut on) {
                    w.set_fallout3(on);
                }
                ui.text_disabled("Off = New Vegas only; you do not need Fallout 3. You can add it later.");
                ui.separator();
            }
            for game in w.profile.games {
                let index = w.index(game);
                ui.text(game_label(game));
                ui.text_disabled("Install folder:");
                folder_field(ui, &format!("root_{game}"), &mut w.roots[index], &format!("Select {} install folder", game_label(game)));
                let (local_ok, ok, reason) = w.root_status(cx.services, game);
                all_valid &= ok;
                ui.text_colored(if ok { success } else { warning }, if ok { "OK" } else { "invalid" });
                if let (true, Some(reason)) = (local_ok, reason) {
                    ui.text_colored(warning, format!("Reason: {reason}"));
                }

                if needs_usmap(game) {
                    ui.text_disabled("Unreal mappings (.usmap), empty uses the one that comes with BACUP:");
                    ui.set_next_item_width((ui.content_region_avail()[0] - scaled(ui, 95.0)).max(scaled(ui, 90.0)));
                    ui.input_text(format!("##usmap_{game}"), &mut w.usmaps[index]).build();
                    ui.same_line();
                    if ui.button(format!("Browse...##usmap_browse_{game}")) {
                        if let Some(path) = ui_kit::dialogs::pick_file("Select Unreal mappings", &[("Unreal mappings", "*.usmap")], &w.usmaps[index]) {
                            w.usmaps[index] = path.display().to_string();
                        }
                    }
                    let usmap = w.usmaps[index].trim();
                    let valid = usmap.is_empty() || Path::new(usmap).is_file();
                    all_valid &= valid;
                    if !valid {
                        ui.text_colored(warning, "This file is gone. Pick another one, or leave this empty.");
                    }
                }

                ui.separator();
            }
            let to_extract = w.games_without_extracted();
            if !to_extract.is_empty() {
                let total_gb = w.estimate_total_gb(to_extract.iter().copied());
                let size_note = if total_gb > 0.0 { format!(" needing ~{total_gb:.0} GB of free disk space") } else { String::new() };
                ui.spacing();
                ui.text_colored(
                    warning,
                    format!(
                        "No extracted folder for {} game(s) - they will be extracted now next to the app{size_note}. \
                         This is a large, one-time step.",
                        to_extract.len()
                    ),
                );
                ui.spacing();
            }
            let path_error = w.extracted_error(cx.services, cx.settings);
            if !path_error.is_empty() {
                ui.text_colored(error, &path_error);
                ui.spacing();
            }
            if let Some(start_error) = &w.start_error {
                ui.text_colored(error, start_error);
            }
            w.paths_ok = all_valid && path_error.is_empty();
        });
    }

    fn footer(&self) -> Footer {
        read_wizard(|w| match w {
            Some(w) => Footer { label: w.paths_footer_label(), width: 0.0, enabled: !w.preparing() && w.paths_ok },
            None => Footer { label: "Continue".into(), width: 0.0, enabled: false },
        })
    }

    fn on_primary(&mut self, cx: &mut Cx) -> StepOutcome {
        with_wizard(cx, |w, cx| match w.start_extraction(cx) {
            Ok(true) => {
                w.start_error = None;
                StepOutcome::Next
            }
            Ok(false) => {
                w.start_error = None;
                StepOutcome::Finish
            }
            Err(error) => {
                w.start_error = Some(error);
                StepOutcome::Stay
            }
        })
    }
}

pub fn fixture_app(project: ProjectId, step: usize, edit: impl FnOnce(&mut Wizard)) -> App {
    let mut state = SetupState::new(project);
    state.step = step;
    let mut app = App::for_fixture(Route::Setup(state));
    app.active_project = project;
    let mut wizard = Wizard::new(project, &app.settings, &app.store).expect("known project");
    edit(&mut wizard);
    install(wizard);
    app
}

/// Preparation finished, both Tales games found.
pub fn prepared(w: &mut Wizard) {
    w.prep = Prep::Ready;
    w.estimates = HashMap::from([("fo76".to_owned(), 90.0)]);
    w.roots = vec![r"C:\Games\Fallout 4".into(), r"C:\Games\Fallout 76".into()];
}

pub fn fixture(name: &str) -> Option<App> {
    Some(match name {
        "setup-4-paths-valid" => fixture_app("appalachia", 4, prepared),
        "setup-4-paths-loading" => fixture_app("appalachia", 4, |w| {
            w.prep = Prep::Pending;
            w.hold_prep = true;
        }),
        "setup-4-paths-invalid" => fixture_app("appalachia", 4, |w| {
            prepared(w);
            w.roots[0] = String::new();
            w.extracted[1] = r"C:\Games\Fallout 76\extracted".into();
        }),
        _ => return None,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use bacup_driver::FakeDriver;

    use super::*;
    use crate::actions::ActionQueue;
    use crate::services::FakeServices;

    pub struct Rig {
        pub dir: tempfile::TempDir,
        pub settings: ToolkitSettings,
        pub store: SettingsStore,
        pub driver: std::sync::Arc<dyn bacup_driver::Driver>,
        pub actions: ActionQueue,
    }

    impl Rig {
        pub fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let settings =
                ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
            Self { dir, settings, store: SettingsStore, driver: std::sync::Arc::new(FakeDriver::from_ndjson("").unwrap()), actions: ActionQueue::default() }
        }

        pub fn cx(&mut self, project: ProjectId) -> Cx<'_> {
            Cx {
                settings: &mut self.settings,
                store: &mut self.store,
                driver: &self.driver,
                services: &FakeServices,
                actions: &mut self.actions,
                project,
            }
        }
    }

    pub fn wizard(rig: &Rig) -> Wizard {
        Wizard::new("appalachia", &rig.settings, &rig.store).unwrap()
    }

    #[test]
    fn footer_label_follows_missing_extractions() {
        let rig = Rig::new();
        let mut w = wizard(&rig);
        assert_eq!(w.paths_footer_label(), "Open Converter");
        w.read_source_archives = false;
        assert_eq!(w.paths_footer_label(), "Extract 1 game(s) / Continue");
        let full = rig.dir.path().join("fo76");
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("a.txt"), "x").unwrap();
        w.extracted[1] = full.display().to_string();
        assert_eq!(w.paths_footer_label(), "Open Converter");
    }

    #[test]
    fn extracted_folder_inside_source_root_is_an_error() {
        let rig = Rig::new();
        let mut w = wizard(&rig);
        w.roots[1] = r"C:\Games\Fallout 76".into();
        assert_eq!(w.extracted_error(&FakeServices, &rig.settings), "");
        w.extracted[1] = r"c:/games/fallout 76/extracted".into();
        assert!(w.extracted_error(&FakeServices, &rig.settings).contains("must be outside"));
        w.extracted[1] = r"C:\Games\Fallout 76 Extracted".into();
        assert_eq!(w.extracted_error(&FakeServices, &rig.settings), "");
    }

    #[test]
    fn without_fallout_3_setup_asks_for_new_vegas_only_and_keeps_the_fallout_3_folder() {
        let mut rig = Rig::new();
        let mut w = Wizard::new("wasteland", &rig.settings, &rig.store).unwrap();
        assert_eq!(w.profile.games, ["fo4", "fnv", "fo3"]);
        w.set_fallout3(false);
        assert_eq!(w.profile.games, ["fo4", "fnv"]);
        w.roots = vec![r"C:\Games\Fallout 4".into(), r"C:\Games\New Vegas".into(), r"C:\Games\Fallout 3".into()];
        w.persist_paths(&mut rig.cx("wasteland"));
        let mut reopened = Wizard::new("wasteland", &rig.settings, &rig.store).unwrap();
        assert_eq!((reopened.convert_fallout3, reopened.profile.source_games), (false, &["fnv"][..]));
        reopened.set_fallout3(true);
        assert_eq!(reopened.profile.games, ["fo4", "fnv", "fo3"]);
        assert_eq!(rig.settings.get_game_paths("fnv").get("root_dir").and_then(Value::as_str), Some(r"C:\Games\New Vegas"));
        assert!(rig.settings.get_game_paths("fo3").get("root_dir").and_then(Value::as_str).unwrap_or("").is_empty());
    }

    #[test]
    fn value_for_recomputes_only_when_input_changes() {
        let mut cache = ValueFor::<bool>::default();
        let mut calls = 0;
        for text in ["a", "a", "a", "b", "b", "a"] {
            cache.get(text, || {
                calls += 1;
                true
            });
        }
        assert_eq!(calls, 3);
    }

    #[test]
    fn primary_starts_extraction_persists_paths_and_blocks_bad_folder() {
        let mut rig = Rig::new();
        let mut w = wizard(&rig);
        w.roots = vec![r"C:\Games\Fallout 4".into(), r"C:\Games\Fallout 76".into()];
        w.cleanup_mod_output = false;
        let mut cx = rig.cx("appalachia");
        assert_eq!(w.start_extraction(&mut cx), Ok(false));
        w.read_source_archives = false;
        assert_eq!(w.start_extraction(&mut cx), Ok(true));
        assert!(w.extractor.is_some());
        assert_eq!(cx.settings.get_game_paths("fo76").get("root_dir").and_then(Value::as_str), Some(r"C:\Games\Fallout 76"));
        assert_eq!(cx.store.setup_get(cx.settings, "appalachia", CLEANUP_MOD_OUTPUT_KEY), Some(json!(false)));
        w.extracted[1] = r"C:\Games\Fallout 76\out".into();
        assert!(w.start_extraction(&mut cx).is_err());
    }
}
