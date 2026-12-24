//! Settings window (`Settings##toolkit_settings`); its state lives while the window is open.

use std::io;
use std::path::{Path, PathBuf};

use bacup_driver::services::ExtractJob;
use dear_app::imgui::{Condition, Ui};
use mk_core::settings::ToolkitSettings;
use toolkit_shell_modding::settings::general::{GeneralSection, export_env_with, import_env};
use toolkit_shell_modding::settings::indexes::IndexesSection;
use toolkit_shell_modding::settings::paths::PathsSection;
use ui_kit::settings::{EnvAction, SettingsPanel};
use ui_kit::widgets::scaled;

use super::Slot;
use super::bacup_host::{self, BacupHost};
use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route, Section};
use crate::project;

pub struct PrefsState {
    pub panel: SettingsPanel,
    host: BacupHost,
    env_path: Option<PathBuf>,
}

/// The `.env` beside the exe (a release ships a filtered one); it is only ever rewritten if it already exists.
pub fn default_env_path() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|dir| dir.join(".env"))
}

pub fn section_index(section: Section) -> usize {
    match section {
        Section::General => 0,
        Section::Paths => 1,
        Section::Extraction => 2,
    }
}

pub fn new_state(settings: &ToolkitSettings, section: Section, env_path: Option<PathBuf>) -> PrefsState {
    let host = BacupHost::default();
    let mut panel = SettingsPanel::new(vec![
        Box::new(GeneralSection::new(env_path.clone())),
        Box::new(PathsSection::default()),
        Box::new(IndexesSection::extraction_only(host.clone())),
    ]);
    panel.env_handler = Some(Box::new(|action, settings| match action {
        EnvAction::Import(path) => {
            import_env(&path, settings);
        }
        EnvAction::Export(path) => {
            export_env_with(&path, settings, false);
        }
    }));
    panel.load_all(settings);
    panel.select(section_index(section));
    PrefsState { panel, host, env_path }
}

/// Runs on Close and the window's X. Never writes Gitea values or `MOD_PREFIX` to the `.env`.
fn save_and_export(panel: &mut SettingsPanel, settings: &mut ToolkitSettings, env_path: Option<&Path>) -> io::Result<()> {
    panel.save_all(settings)?;
    settings.save()?;
    if let Some(path) = env_path.filter(|p| p.is_file()) {
        export_env_with(path, settings, false);
    }
    Ok(())
}

fn start_pending_extractions(state: &PrefsState, cx: &Cx) {
    let pending = state.host.take_pending();
    if pending.is_empty() {
        return;
    }
    let jobs: Vec<ExtractJob> = pending
        .into_iter()
        .map(|p| ExtractJob { out_dir: cx.services.extracted_output_dir(&p.game), game: p.game, root: p.root, smart: p.smart })
        .collect();
    let out_dir = jobs[0].out_dir.clone();
    if let Err(error) = std::fs::create_dir_all(&out_dir) {
        return state.host.fail(format!("Cannot create {}: {error}", out_dir.display()));
    }
    match cx.services.extract_games(&jobs) {
        Ok(handle) => state.host.begin(handle, &out_dir),
        Err(error) => state.host.fail(error.to_string()),
    }
}

/// Unsaved edits are committed first so the reload keeps them.
fn apply_finished_extraction(state: &mut PrefsState, cx: &mut Cx) {
    let Some(results) = state.host.take_finished() else { return };
    if let Err(error) = state.panel.save_all(cx.settings) {
        eprintln!("cannot commit settings: {error}");
    }
    for result in results.iter().filter(|r| r.ok) {
        if let Err(error) = cx.settings.set_game_extracted_dir(&result.game, &result.out_dir.display().to_string()) {
            eprintln!("cannot save extracted dir: {error}");
        }
    }
    state.panel.load_all(cx.settings);
}

fn draw_window(ui: &Ui, cx: &mut Cx, state: &mut PrefsState) -> DialogResult {
    let mut open = true;
    let mut close_clicked = false;
    let size = [scaled(ui, 880.0), scaled(ui, 640.0)];
    let center = ui.main_viewport().work_center();
    let origin = [center[0] - size[0] / 2.0, center[1] - size[1] / 2.0];
    ui.window("Settings##toolkit_settings")
        .opened(&mut open)
        .size(size, Condition::FirstUseEver)
        .position(origin, Condition::Appearing)
        .build(|| {
            ui.child_window("##settings_content").size([0.0, -scaled(ui, 40.0)]).build(ui, || {
                state.panel.draw(ui, cx.settings);
            });
            ui.spacing();
            let width = scaled(ui, 80.0);
            ui.set_cursor_pos([ui.cursor_pos()[0] + ui.content_region_avail()[0] - width, ui.cursor_pos()[1]]);
            close_clicked = ui.button_with_size("Close", [width, 0.0]);
        });

    start_pending_extractions(state, cx);
    apply_finished_extraction(state, cx);

    let rerun = state.panel.take_rerun_setup();
    if !(rerun || close_clicked || !open) {
        return DialogResult::Open;
    }
    if let Err(error) = save_and_export(&mut state.panel, cx.settings, state.env_path.as_deref()) {
        eprintln!("cannot save settings: {error}");
    }
    if rerun {
        cx.settings.setup_complete = false;
        match cx.settings.save() {
            Ok(()) => cx.actions.push(Action::Relaunch),
            Err(error) => eprintln!("cannot save settings: {error}"),
        }
    }
    DialogResult::Closed
}

pub fn draw(ui: &Ui, cx: &mut Cx, state: &Slot<PrefsState>) -> DialogResult {
    draw_window(ui, cx, &mut state.0.borrow_mut())
}

struct Scenario {
    section: Section,
    /// `Paths` page: a game tab id or `script_sources`.
    page: Option<&'static str>,
    configure: fn(&mut ToolkitSettings, &Path),
    running: bool,
}

fn scenario(name: &str) -> Option<Scenario> {
    let plain = |section, page, configure| Some(Scenario { section, page, configure, running: false });
    match name {
        "prefs-general" => plain(Section::General, None, populate_general),
        "prefs-paths-fo4" => plain(Section::Paths, Some("fo4"), populate_paths),
        "prefs-paths-fo76-pts" => plain(Section::Paths, Some("fo76"), populate_paths),
        "prefs-paths-starfield" => plain(Section::Paths, Some("starfield"), populate_paths),
        "prefs-paths-script-sources" => plain(Section::Paths, Some("script_sources"), populate_paths),
        "prefs-extraction-no-root" => plain(Section::Extraction, None, |_, _| {}),
        "prefs-extraction-not-extracted" => plain(Section::Extraction, None, |s, dir| install(s, dir, false)),
        "prefs-extraction-up-to-date" => plain(Section::Extraction, None, |s, dir| install(s, dir, true)),
        "prefs-extraction-running" => {
            Some(Scenario { section: Section::Extraction, page: None, configure: |s, dir| install(s, dir, false), running: true })
        }
        _ => None,
    }
}

fn populate_general(settings: &mut ToolkitSettings, _: &Path) {
    settings.addon_node_index_start = 5000;
    settings.gitea.insert("url".into(), "https://git.example.org".into());
    settings.gitea.insert("username".into(), "bacup-user".into());
    settings.gitea.insert("token".into(), "not-a-real-token".into());
}

fn populate_paths(settings: &mut ToolkitSettings, dir: &Path) {
    let path = |name: &str| dir.join(name).display().to_string();
    for (game, root) in [("fo4", "Fallout 4"), ("fo76", "Fallout76"), ("starfield", "Starfield")] {
        settings.set_game_root_dir(game, &path(root)).ok();
        settings.set_game_extracted_dir(game, &path(&format!("extracted\\{game}"))).ok();
    }
    if let Some(serde_json::Value::Object(fo76)) = settings.paths.get_mut("fo76") {
        fo76.insert("pts_root_dir".into(), path("Fallout76 Playtest").into());
    }
    settings.set_script_source_paths(vec![path("psc\\base").into(), path("psc\\mods").into()]);
}

fn install(settings: &mut ToolkitSettings, dir: &Path, extracted: bool) {
    let (root, out) = (dir.join("Fallout 4"), dir.join("extracted").join("fo4"));
    let data = root.join("Data");
    std::fs::create_dir_all(&data).and_then(|_| std::fs::write(data.join("Fallout4 - Main.ba2"), b"archive")).ok();
    settings.set_game_root_dir("fo4", &root.display().to_string()).ok();
    if extracted {
        std::fs::create_dir_all(&out).ok();
        bacup_host::write_manifest(&out, &data, &["Fallout4 - Main.ba2"], "2026-10-12T09:30:00").ok();
        settings.set_game_extracted_dir("fo4", &out.display().to_string()).ok();
    }
}

pub fn fixture(name: &str) -> Option<App> {
    let scenario = scenario(name)?;
    let dir = std::env::temp_dir().join(format!("bacup_prefs_fixture_{}_{name}", std::process::id()));
    let mut app = App::for_fixture(Route::Main);
    (scenario.configure)(&mut app.settings, &dir);
    let mut state = new_state(&app.settings, scenario.section, None);
    if let Some(page) = scenario.page {
        state.panel.select_page(1, page);
    }
    if scenario.running {
        let handle = app.services.extract_games(&[]).expect("fake services start an extraction");
        state.host.begin(handle, &app.services.extracted_output_dir("fo4"));
    }
    let panel = project::PROFILES.iter().position(|p| p.id == app.active_project).unwrap_or(0);
    app.panels[panel].modals.push(Modal::Settings(Slot::new(state)));
    Some(app)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use toolkit_shell_modding::settings::general::parse_env;

    use super::*;

    fn open(dir: &Path) -> ToolkitSettings {
        ToolkitSettings::from_path(dir.join("toolkit_settings.json"), dir.join("editor_settings.json"))
    }

    fn baseline_file() -> serde_json::Value {
        json!({
            "setup_complete": true,
            "active_game": "fo76",
            "addon_node_index_start": 777,
            "gitea": {"url": "https://git.example.org", "username": "me", "token": "tok", "orgs": {"fo4": "acme"}},
            "paths": {
                "fo4": {"root_dir": "E:\\Fallout 4", "extracted_dir": "E:\\ex\\fo4", "additional_paths": ["F:\\more"],
                        "scripts_user_dir": "E:\\psc"},
                "fo76": {"root_dir": "E:\\Fallout76", "pts_root_dir": "E:\\Playtest"},
            },
            "script_sources": ["G:\\psc"],
        })
    }

    #[test]
    fn close_round_trips_the_baseline_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("toolkit_settings.json"), baseline_file().to_string()).unwrap();
        let mut settings = open(dir.path());
        let before = (settings.paths.clone(), settings.get_script_source_paths());
        let mut state = new_state(&settings, Section::General, None);
        save_and_export(&mut state.panel, &mut settings, None).unwrap();

        let reloaded = open(dir.path());
        assert_eq!(reloaded.get_game_paths("fo4")["root_dir"], "E:\\Fallout 4");
        assert_eq!(reloaded.get_game_paths("fo4")["additional_paths"], json!(["F:\\more"]));
        assert_eq!(reloaded.get_game_paths("fo76")["pts_root_dir"], "E:\\Playtest");
        assert_eq!(reloaded.gitea["token"], "tok");
        assert_eq!(reloaded.gitea["orgs"]["fo4"], "acme");
        assert_eq!(reloaded.get_script_source_paths(), before.1);
        assert_eq!((reloaded.addon_node_index_start, reloaded.get_active_game()), (777, "fo76"));
        for game in ["fo4", "fo76"] {
            for (key, value) in before.0[game].as_object().unwrap() {
                assert_eq!(&reloaded.get_game_paths(game)[key], value, "{game}.{key}");
            }
        }
    }

    #[test]
    fn close_never_writes_credentials_or_mod_prefix_to_env() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("toolkit_settings.json"), baseline_file().to_string()).unwrap();
        let env = dir.path().join(".env");
        fs::write(&env, "FO4_DIR=\"C:\\old\"\nMOD_PREFIX=KEEP\n# note\n").unwrap();
        let mut settings = open(dir.path());
        settings.mod_prefix = "CHANGED".into();
        let mut state = new_state(&settings, Section::General, Some(env.clone()));
        save_and_export(&mut state.panel, &mut settings, Some(&env)).unwrap();

        let text = fs::read_to_string(&env).unwrap();
        let written = parse_env(&text);
        assert_eq!(written["FO4_DIR"], "E:\\Fallout 4");
        assert_eq!(written["MOD_PREFIX"], "KEEP");
        assert_eq!(written["DEFAULT_GAME"], "fo76");
        assert!(text.contains("# note"));
        assert!(!text.contains("GITEA") && !text.contains("tok") && !text.contains("CHANGED"));
    }

    #[test]
    fn close_does_not_create_a_missing_env() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        let mut settings = open(dir.path());
        let mut state = new_state(&settings, Section::Paths, None);
        save_and_export(&mut state.panel, &mut settings, Some(&env)).unwrap();
        assert!(!env.exists());
    }
}
