use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use dear_app::imgui::Ui;
use mk_core::game_profiles::PROFILES;
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};

use ui_kit::settings::{EnvAction, SettingsSection};
use ui_kit::widgets::{begin_form, form_row_label, heading, scaled, status_indicator};

/// `(game id, root var, extracted var)`
const ENV_KEYS: [(&str, &str, &str); 6] = [
    ("fo4", "FO4_DIR", "FO4_EXTRACTED_DIR"),
    ("skyrimse", "SKYRIMSE_DIR", "SKYRIMSE_EXTRACTED_DIR"),
    ("starfield", "STARFIELD_DIR", "STARFIELD_EXTRACTED_DIR"),
    ("fo76", "FO76_DIR", "FO76_EXTRACTED_DIR"),
    ("fo3", "FO3_DIR", "FO3_EXTRACTED_DIR"),
    ("fnv", "FONV_DIR", "FONV_EXTRACTED_DIR"),
];

pub struct GeneralSection {
    env_path: Option<PathBuf>,
    gitea_url: String,
    gitea_username: String,
    gitea_token: String,
    gitea_orgs: BTreeMap<String, String>,
    pub env_sync_status: String,
    pub rerun_setup_requested: bool,
    env_action: Option<EnvAction>,
}

impl GeneralSection {
    pub fn new(env_path: Option<PathBuf>) -> Self {
        Self {
            env_path,
            gitea_url: String::new(),
            gitea_username: String::new(),
            gitea_token: String::new(),
            gitea_orgs: BTreeMap::new(),
            env_sync_status: String::new(),
            rerun_setup_requested: false,
            env_action: None,
        }
    }

    /// True once after the user pressed "Rerun Setup Wizard".
    pub fn take_rerun_setup(&mut self) -> bool {
        std::mem::take(&mut self.rerun_setup_requested)
    }
}

impl SettingsSection for GeneralSection {
    fn id(&self) -> &'static str {
        "general"
    }

    fn label(&self) -> &'static str {
        "General"
    }

    fn load(&mut self, settings: &ToolkitSettings) {
        let text = |key: &str| settings.gitea.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        self.gitea_url = text("url");
        self.gitea_username = text("username");
        self.gitea_token = text("token");
        self.gitea_orgs = settings
            .gitea
            .get("orgs")
            .and_then(Value::as_object)
            .map(|orgs| orgs.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
            .unwrap_or_default();
    }

    fn save(&mut self, settings: &mut ToolkitSettings) -> io::Result<()> {
        settings.gitea.insert("url".into(), json!(self.gitea_url));
        settings.gitea.insert("username".into(), json!(self.gitea_username));
        settings.gitea.insert("token".into(), json!(self.gitea_token));
        settings.gitea.insert("orgs".into(), json!(self.gitea_orgs));
        Ok(())
    }

    fn take_env_action(&mut self) -> Option<EnvAction> {
        self.env_action.take()
    }

    fn take_rerun_setup(&mut self) -> bool {
        GeneralSection::take_rerun_setup(self)
    }

    fn draw(&mut self, ui: &Ui, settings: &mut ToolkitSettings) {
        let divider = || {
            ui.spacing();
            ui.separator();
            ui.spacing();
        };
        let title = |text: &str| {
            heading(ui, text, 17.0);
            ui.separator();
            ui.spacing();
        };

        title("Default Game");
        let labels: Vec<&str> = PROFILES.iter().map(|p| p.display_name).collect();
        let mut index = PROFILES.iter().position(|p| p.id == settings.get_active_game()).unwrap_or(0);
        ui.set_next_item_width(scaled(ui, 200.0));
        if ui.combo_simple_string("##default_game", &mut index, &labels) {
            settings.set_active_game(PROFILES[index].id);
        }
        divider();

        title("AddonNode Index Range");
        let mut start = settings.addon_node_index_start as i32;
        ui.set_next_item_width(scaled(ui, 120.0));
        if ui.input_int("Start Index##addon_start", &mut start) {
            settings.addon_node_index_start = i64::from(start.max(1));
        }
        ui.set_item_tooltip(
            "Starting index for new AddonNode allocations.\nReserve a unique range to avoid collisions with other modders.\nYour current range starts at this value.",
        );
        ui.spacing();
        let mut conversion = settings.conversion_addon_node_index_start as i32;
        ui.set_next_item_width(scaled(ui, 120.0));
        if ui.input_int("Conversion Start Index##addon_conv_start", &mut conversion) {
            settings.conversion_addon_node_index_start = i64::from(conversion.max(1));
        }
        ui.set_item_tooltip(
            "Starting index for AddonNode allocations created by the conversion workspace.\nThis range is separate from regular mods.",
        );
        divider();

        title("Gitea Server");
        status_indicator(ui, "Auto-create a git repo on your Gitea server when setting up a new mod.", "muted");
        ui.spacing();
        begin_form(ui, "##gitea_account", 110.0, || {
            form_row_label(ui, "URL");
            ui.set_next_item_width(-1.0);
            ui.input_text("##gitea_url", &mut self.gitea_url).build();
            ui.set_item_tooltip("Gitea server URL, e.g. https://git.example.com");
            form_row_label(ui, "Username");
            ui.set_next_item_width(-1.0);
            ui.input_text("##gitea_username", &mut self.gitea_username).build();
            ui.set_item_tooltip("Your Gitea username \u{2014} used for authentication and fallback repo owner");
        });
        ui.spacing();
        status_indicator(ui, "Orgs (optional) \u{2014} repos are created under the org for that game, or your username if blank.", "muted");
        begin_form(ui, "##gitea_orgs", 110.0, || {
            for profile in PROFILES {
                form_row_label(ui, profile.display_name);
                ui.set_next_item_width(-1.0);
                let org = self.gitea_orgs.entry(profile.id.to_owned()).or_default();
                ui.input_text(format!("##gitea_org_{}", profile.id), org).build();
            }
        });
        ui.spacing();
        begin_form(ui, "##gitea_auth", 110.0, || {
            form_row_label(ui, "Token");
            ui.set_next_item_width(-1.0);
            ui.input_text("##gitea_token", &mut self.gitea_token).password(true).build();
            ui.set_item_tooltip("Optional API token \u{2014} fallback if push-to-create is not enabled");
        });
        divider();

        title("Setup");
        if ui.button_with_size("Rerun Setup Wizard", [scaled(ui, 200.0), 0.0]) {
            self.rerun_setup_requested = true;
        }
        ui.set_item_tooltip("Close settings and rerun the first-time setup wizard");
        divider();

        title(".env Sync");
        status_indicator(ui, "Sync settings with the .env file used by CLI scripts and MCP servers.", "muted");
        ui.spacing();
        if ui.button_with_size("Import from .env", [scaled(ui, 180.0), 0.0]) {
            match &self.env_path {
                Some(path) if path.is_file() => self.env_action = Some(EnvAction::Import(path.clone())),
                _ => self.env_sync_status = "No .env file found".into(),
            }
        }
        ui.set_item_tooltip("Load game paths, Gitea settings, and MOD_PREFIX from .env into the UI");
        ui.same_line();
        if ui.button_with_size("Export to .env", [scaled(ui, 160.0), 0.0]) {
            match &self.env_path {
                Some(path) if path.is_file() => self.env_action = Some(EnvAction::Export(path.clone())),
                _ => self.env_sync_status = "Export failed: .env not found".into(),
            }
        }
        ui.set_item_tooltip("Write current UI settings back to .env (also happens automatically on Save)");
        if !self.env_sync_status.is_empty() {
            ui.same_line();
            status_indicator(ui, &self.env_sync_status, "muted");
        }
    }
}

pub fn parse_env(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().trim_matches(['"', '\'']).to_owned()))
        .collect()
}

/// Rewrites existing `KEY=...` lines in place and appends missing keys, always quoting values.
pub fn update_env_text(text: &str, updates: &BTreeMap<String, String>) -> String {
    let mut written = std::collections::HashSet::new();
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| {
            let stripped = line.trim();
            if !stripped.is_empty() && !stripped.starts_with('#')
                && let Some((key, _)) = stripped.split_once('=')
                && let Some(value) = updates.get(key.trim())
            {
                written.insert(key.trim().to_owned());
                return format!("{}=\"{value}\"", key.trim());
            }
            line.to_owned()
        })
        .collect();
    lines.extend(updates.iter().filter(|(key, _)| !written.contains(*key)).map(|(key, value)| format!("{key}=\"{value}\"")));
    lines.join("\n") + "\n"
}

/// Returns the number of values imported.
pub fn import_env(path: &Path, settings: &mut ToolkitSettings) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else { return 0 };
    let env = parse_env(&text);
    let mut count = 0;
    for (game, root_key, extracted_key) in ENV_KEYS {
        for (field, key) in [("root_dir", root_key), ("extracted_dir", extracted_key)] {
            if let Some(value) = env.get(key).filter(|v| !v.is_empty())
                && let Some(Value::Object(paths)) = settings.paths.get_mut(game)
            {
                paths.insert(field.into(), json!(value));
                count += 1;
            }
        }
    }
    if let Some(game) = env.get("DEFAULT_GAME").filter(|v| !v.is_empty()) {
        settings.set_active_game(game);
        count += 1;
    }
    if let Some(prefix) = env.get("MOD_PREFIX").filter(|v| !v.is_empty()) {
        settings.mod_prefix = prefix.clone();
        count += 1;
    }
    for (key, target) in [
        ("ADDON_NODE_INDEX_START", &mut settings.addon_node_index_start),
        ("CONVERSION_ADDON_NODE_INDEX_START", &mut settings.conversion_addon_node_index_start),
    ] {
        if let Some(value) = env.get(key).and_then(|v| v.parse().ok()) {
            *target = value;
            count += 1;
        }
    }
    for (key, field) in [("GITEA_URL", "url"), ("GITEA_USER", "username"), ("GITEA_TOKEN", "token")] {
        if let Some(value) = env.get(key) {
            settings.gitea.insert(field.into(), json!(value));
            count += 1;
        }
    }
    let mut orgs = settings.gitea.get("orgs").and_then(Value::as_object).cloned().unwrap_or_default();
    for profile in PROFILES {
        if let Some(value) = env.get(&format!("GITEA_ORG_{}", profile.id.to_uppercase())) {
            orgs.insert(profile.id.into(), json!(value));
            count += 1;
        }
    }
    settings.gitea.insert("orgs".into(), Value::Object(orgs));
    count
}

/// Returns the number of values written.
pub fn export_env(path: &Path, settings: &ToolkitSettings) -> Option<usize> {
    export_env_with(path, settings, true)
}

/// Without `include_credentials` the Gitea URL, user, token and `MOD_PREFIX` are left out of the file.
pub fn export_env_with(path: &Path, settings: &ToolkitSettings, include_credentials: bool) -> Option<usize> {
    let mut updates = BTreeMap::new();
    for (game, root_key, extracted_key) in ENV_KEYS {
        let paths = settings.get_game_paths(game);
        let text = |field: &str| paths.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
        updates.insert(root_key.to_owned(), text("root_dir"));
        updates.insert(extracted_key.to_owned(), text("extracted_dir"));
    }
    updates.insert("DEFAULT_GAME".into(), settings.get_active_game().to_owned());
    if include_credentials && !settings.mod_prefix.is_empty() {
        updates.insert("MOD_PREFIX".into(), settings.mod_prefix.clone());
    }
    updates.insert("ADDON_NODE_INDEX_START".into(), settings.addon_node_index_start.to_string());
    updates.insert("CONVERSION_ADDON_NODE_INDEX_START".into(), settings.conversion_addon_node_index_start.to_string());
    if include_credentials {
        let gitea = |key: &str| settings.gitea.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        updates.insert("GITEA_URL".into(), gitea("url"));
        updates.insert("GITEA_USER".into(), gitea("username"));
        updates.insert("GITEA_TOKEN".into(), gitea("token"));
        let orgs = settings.gitea.get("orgs").and_then(Value::as_object);
        for profile in PROFILES {
            let org = orgs.and_then(|o| o.get(profile.id)).and_then(Value::as_str).unwrap_or_default();
            updates.insert(format!("GITEA_ORG_{}", profile.id.to_uppercase()), org.to_owned());
        }
    }
    let text = std::fs::read_to_string(path).ok()?;
    std::fs::write(path, update_env_text(&text, &updates)).ok()?;
    Some(updates.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_text_round_trip_keeps_comments_and_quotes_values() {
        let before = "# keep me\nFO4_DIR=C:\\Games\nMOD_PREFIX='B21'\n";
        let env = parse_env(before);
        assert_eq!(env["FO4_DIR"], "C:\\Games");
        assert_eq!(env["MOD_PREFIX"], "B21");
        let updates = BTreeMap::from([("FO4_DIR".to_owned(), "D:\\FO4".to_owned()), ("NEW".to_owned(), "1".to_owned())]);
        let after = update_env_text(before, &updates);
        assert_eq!(after, "# keep me\nFO4_DIR=\"D:\\FO4\"\nMOD_PREFIX='B21'\nNEW=\"1\"\n");
    }

    #[test]
    fn import_and_export_move_values_through_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        std::fs::write(&env, "FO4_DIR=\"E:\\Fallout 4\"\nMOD_PREFIX=B21\nADDON_NODE_INDEX_START=500\nGITEA_ORG_FO4=acme\n").unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("variant.json"), dir.path().join("editor.json"));
        assert_eq!(import_env(&env, &mut settings), 4);
        assert_eq!(settings.mod_prefix, "B21");
        assert_eq!(settings.addon_node_index_start, 500);
        assert_eq!(settings.get_game_paths("fo4")["root_dir"], "E:\\Fallout 4");
        assert_eq!(export_env(&env, &settings), Some(ENV_KEYS.len() * 2 + 1 + 1 + 2 + 3 + PROFILES.len()));
        let written = parse_env(&std::fs::read_to_string(&env).unwrap());
        assert_eq!(written["GITEA_ORG_FO4"], "acme");
        assert_eq!(written["ADDON_NODE_INDEX_START"], "500");
    }
}
