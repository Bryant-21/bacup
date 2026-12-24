//! BACUP's settings inside `toolkit_settings.json`: workspace id `appalachia`, per-project panel keys under
//! `conversion_projects[<id>]` (Tales keeps its keys at the top level), setup keys prefixed `<id>_` for every project but Tales.

use std::io;

use mk_core::settings::ToolkitSettings;
use serde_json::{Map, Value};

use crate::project::{DEFAULT_PROJECT, ProjectId, profile};

pub const WORKSPACE_ID: &str = "appalachia";
pub const ACTIVE_PROJECT_KEY: &str = "active_conversion_project";
pub const PENDING_PROJECT_SETUP_KEY: &str = "pending_project_setup";
pub const PROJECT_SETTINGS_KEY: &str = "conversion_projects";

pub fn project_key(base: &str, project: &str) -> String {
    if project == DEFAULT_PROJECT { base.to_owned() } else { format!("{project}_{base}") }
}

#[derive(Debug, Default)]
pub struct SettingsStore;

impl SettingsStore {
    pub fn get(&self, settings: &ToolkitSettings, key: &str) -> Option<Value> {
        settings.get_workspace_settings(WORKSPACE_ID).get(key).cloned()
    }

    /// In memory until [`SettingsStore::save`].
    pub fn set(&self, settings: &mut ToolkitSettings, key: &str, value: Value) {
        settings.set_workspace_settings(WORKSPACE_ID, Map::from_iter([(key.to_owned(), value)]));
    }

    pub fn save(&self, settings: &ToolkitSettings) -> io::Result<()> {
        settings.save()
    }

    pub fn setup_get(&self, settings: &ToolkitSettings, project: &str, base_key: &str) -> Option<Value> {
        self.get(settings, &project_key(base_key, project))
    }

    pub fn setup_set(&self, settings: &mut ToolkitSettings, project: &str, base_key: &str, value: Value) {
        self.set(settings, &project_key(base_key, project), value);
    }

    pub fn panel_get(&self, settings: &ToolkitSettings, project: &str, key: &str) -> Option<Value> {
        if project == DEFAULT_PROJECT {
            return self.get(settings, key);
        }
        self.get(settings, PROJECT_SETTINGS_KEY)?.get(project)?.get(key).cloned()
    }

    pub fn panel_set(&self, settings: &mut ToolkitSettings, project: &str, key: &str, value: Value) {
        if project == DEFAULT_PROJECT {
            return self.set(settings, key, value);
        }
        let mut projects = match self.get(settings, PROJECT_SETTINGS_KEY) {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        let mut values = match projects.remove(project) {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        values.insert(key.to_owned(), value);
        projects.insert(project.to_owned(), Value::Object(values));
        self.set(settings, PROJECT_SETTINGS_KEY, Value::Object(projects));
    }

    fn project_value(&self, settings: &ToolkitSettings, key: &str) -> Option<ProjectId> {
        let value = self.get(settings, key)?;
        profile(value.as_str()?).filter(|profile| !profile.coming_soon()).map(|profile| profile.id)
    }

    pub fn active_project(&self, settings: &ToolkitSettings) -> ProjectId {
        self.project_value(settings, ACTIVE_PROJECT_KEY).unwrap_or(DEFAULT_PROJECT)
    }

    pub fn set_active_project(&self, settings: &mut ToolkitSettings, project: ProjectId) -> io::Result<()> {
        self.set(settings, ACTIVE_PROJECT_KEY, project.into());
        self.save(settings)
    }

    pub fn pending_project_setup(&self, settings: &ToolkitSettings) -> Option<ProjectId> {
        self.project_value(settings, PENDING_PROJECT_SETUP_KEY)
    }

    pub fn request_project_setup(&self, settings: &mut ToolkitSettings, project: ProjectId) -> io::Result<()> {
        self.set(settings, PENDING_PROJECT_SETUP_KEY, project.into());
        self.set(settings, ACTIVE_PROJECT_KEY, project.into());
        self.save(settings)
    }

    pub fn clear_pending_project_setup(&self, settings: &mut ToolkitSettings) -> io::Result<()> {
        self.set(settings, PENDING_PROJECT_SETUP_KEY, "".into());
        self.save(settings)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn open(dir: &std::path::Path) -> ToolkitSettings {
        ToolkitSettings::from_path(dir.join("toolkit_settings.json"), dir.join("editor_settings.json"))
    }

    #[test]
    fn a_saved_project_that_is_coming_soon_falls_back_to_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = open(dir.path());
        let soon = crate::project::PROFILES.iter().find(|profile| profile.coming_soon()).unwrap();
        SettingsStore.request_project_setup(&mut settings, soon.id).unwrap();
        assert_eq!(SettingsStore.active_project(&settings), DEFAULT_PROJECT);
        assert_eq!(SettingsStore.pending_project_setup(&settings), None);
    }

    #[test]
    fn reads_and_round_trips_a_settings_file_written_by_the_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let baseline_file = json!({
            "setup_complete": true,
            "workspaces": {"appalachia": {
                "active_conversion_project": "north",
                "pending_project_setup": "",
                "alpha_v0_0_1_accepted": true,
                "north_alpha_v0_0_1_accepted": true,
                "conversion_projects": {"north": {"show_logs": true}},
                "show_logs": false,
            }},
        });
        std::fs::write(dir.path().join("toolkit_settings.json"), baseline_file.to_string()).unwrap();

        let store = SettingsStore;
        let mut settings = open(dir.path());
        assert_eq!(store.active_project(&settings), "north");
        assert_eq!(store.pending_project_setup(&settings), None);
        assert_eq!(store.panel_get(&settings, "north", "show_logs"), Some(json!(true)));
        assert_eq!(store.panel_get(&settings, "appalachia", "show_logs"), Some(json!(false)));
        assert_eq!(store.setup_get(&settings, "north", "alpha_v0_0_1_accepted"), Some(json!(true)));

        store.panel_set(&mut settings, "north", "workers", json!(6));
        store.panel_set(&mut settings, "appalachia", "workers", json!(4));
        store.request_project_setup(&mut settings, "stars").unwrap();

        let reloaded = open(dir.path());
        assert_eq!(store.panel_get(&reloaded, "north", "workers"), Some(json!(6)));
        assert_eq!(store.panel_get(&reloaded, "north", "show_logs"), Some(json!(true)));
        assert_eq!(store.panel_get(&reloaded, "appalachia", "workers"), Some(json!(4)));
        assert_eq!(store.pending_project_setup(&reloaded), Some("stars"));
        assert_eq!(store.active_project(&reloaded), "stars");
    }

    #[test]
    fn unknown_or_missing_projects_fall_back_to_tales() {
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore;
        let mut settings = open(dir.path());
        assert_eq!(store.active_project(&settings), "appalachia");
        store.set(&mut settings, ACTIVE_PROJECT_KEY, json!("nope"));
        assert_eq!(store.active_project(&settings), "appalachia");
        assert_eq!(project_key("x", "stars"), "stars_x");
        assert_eq!(project_key("x", "appalachia"), "x");
    }
}
