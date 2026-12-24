//! Texture Upgrader: one mod's materials, textures and meshes to BGSM v22+, shipped the way the mod ships.

use std::path::{Path, PathBuf};

use material_upgrade_native::mod_upgrade::{ModUpgradeReport, Placed, UPGRADED_DIR, upgrade_mod};
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};
use tool_window::{ToolWindow, chrome, job::BackgroundJob};
use ui_kit::dear_app::imgui::Ui;
use ui_kit::{dialogs, widgets};

const MAX_ERRORS_SHOWN: usize = 200;

/// Fallout 4's Data folder from Settings -> Paths, or "" when it is not set.
pub fn game_data_dir(settings: Option<&ToolkitSettings>) -> String {
    let root = settings
        .and_then(|s| s.get_game_paths("fo4").get("root_dir").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default();
    if root.is_empty() { String::new() } else { PathBuf::from(root).join("Data").to_string_lossy().into_owned() }
}

pub struct TextureUpgraderTool {
    pub mod_dir: String,
    pub data_dir: String,
    /// Empty: `<mod>/upgraded`.
    pub output_dir: String,
    pub replace: bool,
    /// `data_dir` came from Settings -> Paths, so the form does not ask for it.
    data_from_settings: bool,
    pub report: Option<ModUpgradeReport>,
    error: String,
    result: String,
    job: Option<BackgroundJob<ModUpgradeReport>>,
}

impl TextureUpgraderTool {
    pub fn new(settings: Option<&ToolkitSettings>) -> Self {
        let data_dir = game_data_dir(settings);
        Self {
            mod_dir: String::new(),
            data_from_settings: !data_dir.is_empty(),
            data_dir,
            output_dir: String::new(),
            replace: false,
            report: None,
            error: String::new(),
            result: String::new(),
            job: None,
        }
    }

    /// Settings reach the tool only through its constructor, so callers re-run this when settings may have changed.
    pub fn fill_data_dir_if_empty(&mut self, settings: Option<&ToolkitSettings>) {
        if self.data_dir.is_empty() {
            self.data_dir = game_data_dir(settings);
            self.data_from_settings = !self.data_dir.is_empty();
        }
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn result(&self) -> &str {
        &self.result
    }

    pub fn is_running(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.is_running())
    }

    pub fn show_report(&mut self, report: ModUpgradeReport) {
        self.result = result_message(&report);
        self.report = Some(report);
    }

    pub fn validate_and_start(&mut self) {
        if self.mod_dir.is_empty() || !Path::new(&self.mod_dir).is_dir() {
            self.error = "Select a mod folder.".into();
            return;
        }
        if self.data_dir.is_empty() || !Path::new(&self.data_dir).is_dir() {
            self.error = "Set Fallout 4's Data folder (Settings \u{2192} Paths, or pick it here).".into();
            self.data_from_settings = false;
            return;
        }
        self.error.clear();
        self.result.clear();
        self.report = None;
        let (mod_dir, data_dir) = (PathBuf::from(&self.mod_dir), PathBuf::from(&self.data_dir));
        let output_root = match self.output_dir.trim() {
            _ if self.replace => mod_dir.clone(),
            "" => mod_dir.join(UPGRADED_DIR),
            dir => PathBuf::from(dir),
        };
        self.job = Some(BackgroundJob::spawn("Texture upgrade", move |ctx| {
            upgrade_mod(&mod_dir, &data_dir, &output_root, None, &mut |done, total, message| {
                ctx.report(done as u64, total as u64, message);
                !ctx.is_cancelled()
            })
        }));
    }

    fn poll_job(&mut self) {
        if self.job.as_ref().is_some_and(|j| !j.is_running()) {
            match self.job.take().and_then(|mut j| j.take_result()) {
                Some(Ok(report)) => self.show_report(report),
                Some(Err(message)) => self.error = message,
                None => {}
            }
        }
    }

    fn draw_report(&self, ui: &Ui) {
        let Some(report) = &self.report else { return };
        ui.spacing();
        let loose = report.placed.as_ref().map_or(0, |p| p.loose);
        let archives = report.placed.as_ref().map_or(&[][..], |p| &p.archives[..]);
        ui.text(format!(
            "{} upgraded, {} skipped, {} loose files, {} BA2s repacked",
            report.summary.upgrade,
            report.summary.skipped,
            loose,
            archives.len()
        ));
        for name in archives {
            ui.bullet_text(name);
        }
        let errors = &report.result.errors;
        if !errors.is_empty() && ui.tree_node(format!("Errors ({})##errors", errors.len())).is_some() {
            for (path, message) in errors.iter().take(MAX_ERRORS_SHOWN) {
                ui.text_wrapped(format!("{path}: {message}"));
            }
        }
    }
}

fn result_message(report: &ModUpgradeReport) -> String {
    if report.result.cancelled {
        "Cancelled.".into()
    } else {
        format!("Upgraded {} into {}.", report.summary.upgrade, report.output_root.display())
    }
}

impl ToolWindow for TextureUpgraderTool {
    fn id(&self) -> &'static str {
        "texture_upgrader"
    }

    fn title(&self) -> &str {
        "Texture Upgrader"
    }

    fn default_size(&self) -> [f32; 2] {
        [750.0, 500.0]
    }

    fn draw_content(&mut self, ui: &Ui) {
        self.poll_job();
        ui.text_wrapped(
            "Select a mod folder (plugin with BA2s or loose files). Its materials, textures and meshes are \
             upgraded to BGSM v22+; loose files stay loose and BA2s are repacked.",
        );
        widgets::begin_form(ui, "##texture_upgrader", 120.0, || {
            if widgets::path_row(ui, "Mod folder", &mut self.mod_dir)
                && let Some(p) = dialogs::pick_folder("Select the mod folder", &self.mod_dir)
            {
                self.mod_dir = p.to_string_lossy().into_owned();
            }
            if !self.data_from_settings
                && widgets::path_row(ui, "Fallout 4 Data", &mut self.data_dir)
                && let Some(p) = dialogs::pick_folder("Select Fallout 4's Data folder", &self.data_dir)
            {
                self.data_dir = p.to_string_lossy().into_owned();
            }
            let _replacing = ui.begin_disabled_with_cond(self.replace);
            if widgets::path_row(ui, "Output folder", &mut self.output_dir)
                && let Some(p) = dialogs::pick_folder("Select the output folder", &self.output_dir)
            {
                self.output_dir = p.to_string_lossy().into_owned();
            }
        });
        if !self.replace && self.output_dir.trim().is_empty() {
            ui.text_disabled(format!("Empty output folder: <mod folder>/{UPGRADED_DIR}"));
        }
        ui.checkbox("Replace (update the mod's files and repack its BA2s)", &mut self.replace);
        ui.spacing();
        if !self.is_running() && ui.button_with_size("Upgrade", [widgets::scaled(ui, 120.0), 0.0]) {
            self.validate_and_start();
        }
        self.draw_report(ui);
    }

    fn draw_footer(&mut self, ui: &Ui) {
        chrome::draw_footer(ui, &mut self.error, &self.result, self.job.as_ref());
    }

    fn settings(&self) -> Value {
        json!({})
    }

    fn cleanup(&mut self) {
        self.job = None;
    }
}

pub fn fixture_report() -> ModUpgradeReport {
    let mut report = ModUpgradeReport {
        summary: Default::default(),
        result: Default::default(),
        placed: Some(Placed { loose: 34, archives: vec!["Cool - Main.ba2".into(), "Cool - Textures.ba2".into()] }),
        output_root: PathBuf::from("C:/Mods/Cool/upgraded"),
    };
    report.summary.upgrade = 12;
    report.summary.skipped = 3;
    report.result.errors = vec![
        ("materials/cool/a.bgsm".into(), "missing base texture".into()),
        ("textures/cool/b_d.dds".into(), "unsupported format".into()),
    ];
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_is_filled_once_a_root_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("s.json"), dir.path().join("e.json"));
        let mut tool = TextureUpgraderTool::new(None);
        tool.fill_data_dir_if_empty(Some(&settings));
        assert_eq!(tool.data_dir, "");
        assert!(!tool.data_from_settings, "nothing in Settings: the form asks for it");
        settings.set_game_root_dir("fo4", "C:/Games/Fallout 4").unwrap();
        tool.fill_data_dir_if_empty(Some(&settings));
        assert_eq!(tool.data_dir.replace('\\', "/"), "C:/Games/Fallout 4/Data");
        assert!(tool.data_from_settings, "taken from Settings: the form hides it");
        tool.mod_dir = dir.path().to_string_lossy().into_owned();
        tool.data_dir = dir.path().join("Missing").to_string_lossy().into_owned();
        tool.validate_and_start();
        assert!(!tool.data_from_settings, "a Settings path that is not a folder brings the row back");
    }

    #[test]
    fn upgrade_refuses_without_a_mod_or_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_string_lossy().into_owned();
        let mut tool = TextureUpgraderTool::new(None);
        tool.data_dir = folder.clone();
        tool.validate_and_start();
        assert_eq!(tool.error(), "Select a mod folder.");
        assert!(!tool.is_running());

        let mut tool = TextureUpgraderTool::new(None);
        tool.mod_dir = folder;
        tool.validate_and_start();
        assert!(tool.error().starts_with("Set Fallout 4's Data folder"));
        assert!(!tool.is_running());
    }
}
