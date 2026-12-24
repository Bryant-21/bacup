use std::collections::HashMap;
use std::io;

use dear_app::imgui::{ChildFlags, TabItemFlags, Ui};
use mk_core::fo4_version::detect_fo4_version;
use mk_core::settings::{Fo4Install, ToolkitSettings};
use serde_json::{Value, json};

use ui_kit::dialogs;
use ui_kit::settings::{SettingsSection, folder_row, normalize_path, pick_folder_string, shorten};
use ui_kit::widgets::scaled;

pub const GAME_TABS: [(&str, &str); 6] = [
    ("fo4", "Fallout 4"),
    ("skyrimse", "Skyrim SE"),
    ("fo76", "Fallout 76"),
    ("starfield", "Starfield"),
    ("fo3", "Fallout 3"),
    ("fnv", "Fallout: NV"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GamePaths {
    pub root: String,
    pub pts_root: String,
    pub extracted: String,
    pub additional: Vec<String>,
    pub content_resources_zip: String,
    pub scripts_user_dir: String,
    pub scripts_base_dir: String,
}

impl GamePaths {
    fn from_settings(settings: &ToolkitSettings, game: &str) -> Self {
        let saved = settings.get_game_paths(game);
        let text = |key: &str| saved.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self {
            root: text("root_dir"),
            pts_root: text("pts_root_dir"),
            extracted: text("extracted_dir"),
            additional: saved
                .get("additional_paths")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
            content_resources_zip: text("content_resources_zip"),
            scripts_user_dir: text("scripts_user_dir"),
            scripts_base_dir: text("scripts_base_dir"),
        }
    }

    fn write_to(&self, settings: &mut ToolkitSettings, game: &str) {
        let entry = settings.paths.entry(game.to_owned()).or_insert_with(|| json!({}));
        if let Value::Object(map) = entry {
            for (key, value) in [
                ("root_dir", json!(self.root)),
                ("pts_root_dir", json!(self.pts_root)),
                ("extracted_dir", json!(self.extracted)),
                ("additional_paths", json!(self.additional)),
                ("content_resources_zip", json!(self.content_resources_zip)),
                ("scripts_user_dir", json!(self.scripts_user_dir)),
                ("scripts_base_dir", json!(self.scripts_base_dir)),
            ] {
                map.insert(key.into(), value);
            }
        }
    }
}

#[derive(Default)]
pub struct PathsSection {
    games: HashMap<&'static str, GamePaths>,
    script_sources: Vec<String>,
    fo4_installs: Option<Vec<Fo4Install>>,
    requested_tab: Option<String>,
}

impl PathsSection {
    pub fn game(&self, game: &str) -> Option<&GamePaths> {
        self.games.get(game)
    }

    fn draw_game(&mut self, ui: &Ui, game: &'static str) {
        let gp = self.games.entry(game).or_default();
        let pick_dir = |title: &'static str| move |start: &str| pick_folder_string(title, start);
        folder_row(ui, &format!("root_{game}"), "Game Root", &mut gp.root, pick_dir("Select Game Root Directory"));
        if game == "fo76" {
            folder_row(ui, "pts_root_fo76", "Public Test Server Root (optional)", &mut gp.pts_root, pick_dir("Select Fallout 76 Playtest Directory"));
            ui.set_item_tooltip("Optional Fallout 76 Playtest install. The retail install above remains required for ownership verification.");
        }
        folder_row(ui, &format!("ext_{game}"), "Extracted Dir", &mut gp.extracted, pick_dir("Select Extracted Directory"));
        if game == "starfield" {
            folder_row(ui, &format!("cr_zip_{game}"), "ContentResources.zip", &mut gp.content_resources_zip, |start| {
                dialogs::pick_file("Select ContentResources.zip", &[("Zip files", "*.zip")], start).map(|p| p.display().to_string())
            });
        }

        ui.spacing();
        ui.text("Additional Paths");
        path_list(ui, &format!("##addl_{game}"), &mut gp.additional);
        if ui.button(format!("Add Path##addl_{game}"))
            && let Some(path) = pick_folder_string("Select Additional Path", "")
        {
            let path = normalize_path(&path);
            if !gp.additional.contains(&path) {
                gp.additional.push(path);
            }
        }

        folder_row(ui, &format!("scripts_user_{game}"), "Scripts User Dir", &mut gp.scripts_user_dir, |start| {
            pick_folder_string("Select Scripts User Source Directory", start).map(|p| normalize_path(&p))
        });
        ui.set_item_tooltip("Papyrus user script source directory (e.g. Data/Scripts/Source/User).\nUsed by the Papyrus LSP for script resolution.");
        folder_row(ui, &format!("scripts_base_{game}"), "Scripts Base Dir", &mut gp.scripts_base_dir, |start| {
            pick_folder_string("Select Scripts Base Source Directory", start).map(|p| normalize_path(&p))
        });
        ui.set_item_tooltip("Papyrus base/vanilla script source directory (e.g. Data/Scripts/Source/Base).\nUsed by the Papyrus LSP for script resolution.");
    }

    /// Extra FO4 installs are deploy targets and persist immediately.
    fn draw_fo4_installs(&mut self, ui: &Ui, settings: &mut ToolkitSettings) {
        let installs = self.fo4_installs.get_or_insert_with(|| settings.get_fo4_extra_installs());
        ui.spacing();
        ui.separator();
        ui.text("Additional Installs");
        ui.set_item_tooltip(
            "Extra Fallout 4 installs (e.g. different game versions).\nPick one as the deploy target on the Mod Builder's Deploy tab.\nGame Root above stays the primary install used everywhere else.",
        );
        ui.spacing();
        let mut remove = None;
        let mut commit = false;
        ui.child_window("##fo4_installs").size([0.0, scaled(ui, 120.0)]).child_flags(ChildFlags::BORDERS).build(ui, || {
            for (index, install) in installs.iter_mut().enumerate() {
                let _id = ui.push_id(index as i32);
                if ui.small_button("x") {
                    remove = Some(index);
                }
                ui.same_line();
                ui.set_next_item_width(scaled(ui, 220.0));
                ui.input_text("##label", &mut install.label).build();
                commit |= ui.is_item_deactivated_after_edit();
                ui.same_line();
                ui.text_disabled(shorten(&install.root_dir, 48));
                if install.root_dir.chars().count() > 48 {
                    ui.set_item_tooltip(&install.root_dir);
                }
            }
        });
        if let Some(index) = remove {
            installs.remove(index);
            commit = true;
        }
        if ui.button("Add Install##fo4_installs")
            && let Some(path) = pick_folder_string("Select Fallout 4 Install Directory", "")
        {
            let path = normalize_path(&path);
            if !installs.iter().any(|i| normalize_path(&i.root_dir) == path) {
                let label = match detect_fo4_version(&path) {
                    Some(version) => format!("Fallout 4 {version}"),
                    None => path.rsplit('\\').next().unwrap_or(&path).to_owned(),
                };
                installs.push(Fo4Install { label, root_dir: path });
                commit = true;
            }
        }
        if commit {
            let _ = settings.set_fo4_extra_installs(installs);
        }
    }

    fn draw_script_sources(&mut self, ui: &Ui) {
        ui.spacing();
        ui.text_disabled("Additional Papyrus .psc source directories (optional).\nThe active game's Data/Scripts/Source/User is loaded automatically.");
        ui.spacing();
        ui.text("Script Source Paths");
        path_list(ui, "##script_sources", &mut self.script_sources);
        if ui.button("Add Path##script_sources")
            && let Some(path) = pick_folder_string("Select Script Source Directory", "")
        {
            let path = normalize_path(&path);
            if !self.script_sources.contains(&path) {
                self.script_sources.push(path);
            }
        }
    }
}

fn path_list(ui: &Ui, id: &str, paths: &mut Vec<String>) {
    let mut remove = None;
    ui.child_window(id).size([0.0, scaled(ui, 120.0)]).child_flags(ChildFlags::BORDERS).build(ui, || {
        for (index, path) in paths.iter().enumerate() {
            let _id = ui.push_id(index as i32);
            if ui.small_button("x") {
                remove = Some(index);
            }
            ui.same_line();
            ui.text(shorten(path, 60));
            if path.chars().count() > 60 {
                ui.set_item_tooltip(path);
            }
        }
    });
    if let Some(index) = remove {
        paths.remove(index);
    }
}

impl SettingsSection for PathsSection {
    fn id(&self) -> &'static str {
        "paths"
    }

    fn label(&self) -> &'static str {
        "Paths"
    }

    fn load(&mut self, settings: &ToolkitSettings) {
        self.games = GAME_TABS.iter().map(|(game, _)| (*game, GamePaths::from_settings(settings, game))).collect();
        self.script_sources =
            settings.get_script_source_paths().iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        self.fo4_installs = None;
    }

    fn save(&mut self, settings: &mut ToolkitSettings) -> io::Result<()> {
        for (game, paths) in &self.games {
            paths.write_to(settings, game);
        }
        settings.set_script_source_paths(self.script_sources.iter().map(|p| json!(p)).collect());
        Ok(())
    }

    fn select_page(&mut self, page: &str) {
        self.requested_tab = Some(page.to_owned());
    }

    fn draw(&mut self, ui: &Ui, settings: &mut ToolkitSettings) {
        ui.spacing();
        ui.separator();
        ui.spacing();
        let Some(_tabs) = ui.tab_bar("##paths_tabs") else { return };
        let requested = self.requested_tab.take();
        let flags = |id: &str| {
            if requested.as_deref() == Some(id) { TabItemFlags::SET_SELECTED } else { TabItemFlags::NONE }
        };
        for (game, label) in GAME_TABS {
            if let Some(_tab) = ui.tab_item_with_flags(label, None, flags(game)) {
                self.draw_game(ui, game);
                if game == "fo4" {
                    self.draw_fo4_installs(ui, settings);
                }
            }
        }
        if let Some(_tab) = ui.tab_item_with_flags("Script Sources", None, flags("script_sources")) {
            self.draw_script_sources(ui);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_writes_every_field_into_the_canonical_store() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("v.json"), dir.path().join("e.json"));
        let mut section = PathsSection::default();
        section.load(&settings);
        let fo76 = section.games.get_mut("fo76").unwrap();
        fo76.root = "E:\\Fallout76".into();
        fo76.additional.push("F:\\extra".into());
        section.script_sources.push("G:\\psc".into());
        section.save(&mut settings).unwrap();
        let saved = settings.get_game_paths("fo76");
        assert_eq!(saved["root_dir"], "E:\\Fallout76");
        assert_eq!(saved["additional_paths"], json!(["F:\\extra"]));
        assert_eq!(settings.get_script_source_paths(), vec![json!("G:\\psc")]);
        let mut reloaded = PathsSection::default();
        reloaded.load(&settings);
        assert_eq!(reloaded.game("fo76").unwrap().root, "E:\\Fallout76");
    }
}
