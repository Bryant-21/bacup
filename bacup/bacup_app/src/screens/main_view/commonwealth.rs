//! Tales of the Commonwealth (fo4:starfield) inputs: the Fallout 4 source and Starfield target installs.

use dear_app::imgui::Ui;
use serde_json::Value;

use super::conversion_settings::ColumnInputs;
use super::panel_settings::PanelSettings;
use crate::app::Cx;

fn folder_row(ui: &Ui, label: &str, id: &str, current: &str, file: bool) -> Option<String> {
    ui.align_text_to_frame_padding();
    ui.text_disabled(label);
    ui.same_line();
    ui.text_wrapped(if current.trim().is_empty() { "Not set" } else { current });
    ui.same_line();
    if !ui.button(format!("Browse…##{id}_browse")) {
        return None;
    }
    let title = format!("Select {label}");
    let picked = if file {
        ui_kit::dialogs::pick_file(&title, &[("Executables", "*.exe")], current)
    } else {
        ui_kit::dialogs::pick_folder(&title, current)
    };
    picked.map(|picked| picked.display().to_string())
}

pub fn draw(ui: &Ui, cx: &mut Cx, _settings: &mut PanelSettings, inputs: &ColumnInputs) {
    game_folders(ui, cx, inputs, &[("fo4", "Fallout 4 folder"), ("starfield", "Starfield folder")]);
}

/// Install folder rows for a project whose games the setup wizard may never have asked about.
pub fn game_folders(ui: &Ui, cx: &mut Cx, inputs: &ColumnInputs, games: &[(&str, &str)]) {
    let _running = ui.begin_disabled_with_cond(inputs.run_active);
    for &(game, label) in games {
        if let Some(picked) = folder_row(ui, label, game, &game_folder(cx, game), false) {
            save_game_folder(cx, game, &picked);
        }
    }
}

pub fn game_folder(cx: &Cx, game: &str) -> String {
    cx.settings.get_game_paths(game).get("root_dir").and_then(Value::as_str).unwrap_or_default().to_owned()
}

pub fn save_game_folder(cx: &mut Cx, game: &str, folder: &str) {
    if let Err(error) = cx.settings.set_game_root_dir(game, folder) {
        eprintln!("cannot save the {game} folder: {error}");
    }
}
