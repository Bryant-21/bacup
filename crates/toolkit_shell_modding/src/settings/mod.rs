//! The ModBox21 settings sections (General, Paths, Indexes) over the generic `ui_kit::settings` panel.
pub mod general;
pub mod indexes;
pub mod paths;

use std::path::PathBuf;

use toolkit_shell::settings_window::SettingsWindow;
use ui_kit::settings::{EnvAction, SettingsSection};

use self::general::{GeneralSection, export_env_with, import_env};
use self::paths::PathsSection;

/// General and Paths, then `indexes` for variants that have an Indexes page. `env_path` is the repo `.env`,
/// synced by General's buttons and rewritten on save only when it exists.
pub fn settings_window(indexes: Option<Box<dyn SettingsSection>>, env_path: Option<PathBuf>) -> SettingsWindow {
    let mut sections: Vec<Box<dyn SettingsSection>> =
        vec![Box::new(GeneralSection::new(env_path.clone())), Box::new(PathsSection::default())];
    sections.extend(indexes);
    SettingsWindow::new(sections)
        .with_env_handler(|action, settings| match action {
            EnvAction::Import(path) => {
                import_env(&path, settings);
            }
            EnvAction::Export(path) => {
                export_env_with(&path, settings, true);
            }
        })
        .with_after_save(move |settings| {
            if let Some(path) = env_path.as_deref().filter(|path| path.is_file()) {
                export_env_with(path, settings, true);
            }
        })
}
