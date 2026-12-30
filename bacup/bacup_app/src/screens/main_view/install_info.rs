use bacup_driver::services::{InstallGame, InstallInformation};
use dear_app::imgui::{TableOptions, TableSizingPolicy, Ui};
use ui_kit::widgets::{begin_form, form_row_label, semantic_color};

use super::commonwealth::{game_folder, save_game_folder};
use super::conversion_settings::ColumnInputs;
use super::game_download;
use super::panel_settings::{DeployFormat, PanelSettings};
use crate::app::Cx;

pub fn store_name(game: &InstallGame) -> &'static str {
    if game.status.store.as_deref().is_some_and(|store| store.eq_ignore_ascii_case("gog")) { "GOG" } else { "Steam" }
}

/// The store a verified install came from; a BACUP Steam download names its build ("Steam download (build N, date)").
pub fn store_label(game: &InstallGame) -> &str {
    if game.status.message.starts_with("Steam download") { &game.status.message } else { store_name(game) }
}

pub fn deploy_folder_text(settings: &PanelSettings, install: &InstallInformation) -> String {
    if settings.install_folder_missing() {
        return "Choose an install folder".into();
    }
    install
        .deploy_folder
        .as_ref()
        .or(install.target_root.as_ref())
        .map_or_else(|| "?".into(), |path| path.display().to_string())
}

/// The warning row is hidden for INI-related warnings while the format is the standard one.
pub fn warning_to_show<'a>(settings: &PanelSettings, install: &'a InstallInformation) -> Option<&'a str> {
    install
        .warning
        .as_deref()
        .filter(|text| settings.deploy_format != DeployFormat::Standard || !text.to_lowercase().contains("ini"))
}

/// The extracted files when the player keeps some, else the install whose archives are read.
pub fn source_text<'a>(extracted: &'a str, source_folder: &'a str) -> &'a str {
    [extracted, source_folder].into_iter().find(|path| !path.is_empty()).unwrap_or("Not set")
}

pub fn draw(ui: &Ui, cx: &mut Cx, settings: &PanelSettings, inputs: &ColumnInputs) {
    let profile = settings.profile();
    let install = inputs.install;
    if !install.games.is_empty() {
        let options = TableOptions::new().sizing_policy(TableSizingPolicy::StretchSame);
        if let Some(_table) = ui.begin_table_with_flags("##install_summary", install.games.len(), options) {
            for game in &install.games {
                ui.table_next_column();
                ui.text_wrapped(&game.display_name);
                let (role, text) = if game.status.ok { ("success", "Verified") } else { ("error", "Setup required") };
                ui.text_colored(semantic_color(ui, role), text);
                if ui.is_item_hovered() && !game.status.ok {
                    ui.set_tooltip(&game.status.message);
                }
            }
        }
    }
    let sources: Vec<(&str, String)> = profile
        .source_games
        .iter()
        .map(|game| {
            let paths = cx.settings.get_game_paths(game);
            let extracted = paths.get("extracted_dir").and_then(serde_json::Value::as_str).unwrap_or_default();
            (*game, source_text(extracted, &game_folder(cx, game)).to_owned())
        })
        .collect();
    let mut browse = None;
    begin_form(ui, "##install_diag", 140.0, || {
        for (game, folder) in &sources {
            form_row_label(ui, &format!("{} source", game.to_uppercase()));
            ui.text_wrapped(folder);
        }
        form_row_label(ui, &format!("{} target", if settings.pair == bacup_driver::PairId::Fo4Starfield { "Starfield" } else { "FO4" }));
        ui.text_wrapped(install.target_root.as_ref().map_or_else(|| "?".into(), |p| p.display().to_string()));
        for game in &install.games {
            form_row_label(ui, &format!("{} store install", game.display_name));
            if game.status.ok {
                ui.text_colored(semantic_color(ui, "success"), format!("verified ({})", store_label(game)));
                if game.status.game == "fo76"
                    && let Some(warning) = game_download::old_source_warning()
                {
                    ui.text_colored(semantic_color(ui, "warning"), warning);
                }
            } else {
                ui.text_colored(semantic_color(ui, "error"), &game.status.message);
            }
            let _running = ui.begin_disabled_with_cond(inputs.run_active);
            if ui.small_button(format!("Browse…##install_{}", game.status.game)) {
                browse = Some(game);
            }
        }
        form_row_label(ui, "Deploy folder");
        ui.text_wrapped(deploy_folder_text(settings, install));
        if settings.deploy_format != DeployFormat::Standard {
            form_row_label(ui, "INI");
            ui.text(install.ini_path.as_ref().map_or_else(|| "(none)".into(), |p| p.display().to_string()));
        }
        if let Some(warning) = warning_to_show(settings, install) {
            form_row_label(ui, "Warning");
            ui.text_colored(semantic_color(ui, "warning"), warning);
        }
    });
    if let Some(game) = browse {
        let current = game_folder(cx, &game.status.game);
        if let Some(picked) = ui_kit::dialogs::pick_folder(&format!("Select the {} folder", game.display_name), &current) {
            save_game_folder(cx, &game.status.game, &picked.display().to_string());
        }
    }
    if settings.pair != bacup_driver::PairId::Fo4Starfield {
        xdi_row(ui, cx, inputs.run_active);
        let _running = ui.begin_disabled_with_cond(inputs.run_active);
        begin_form(ui, "##install_mods", 140.0, || {
            form_row_label(ui, "Mods folder");
            mods_folder_buttons(ui, cx);
        });
    }
    if settings.pair == bacup_driver::PairId::Fo76Fo4 {
        ui.separator();
        game_download::draw(ui, cx, inputs.run_active);
    }
}

/// XDI.esm, which converted plugins master: found in the game's Data or a mod manager folder, or picked here.
fn xdi_row(ui: &Ui, cx: &mut Cx, run_active: bool) {
    use bacup_driver::real_driver::request_map::XDI_PATH_KEY;
    let _running = ui.begin_disabled_with_cond(run_active);
    let picked = cx.settings.get_game_paths("fo4").get(XDI_PATH_KEY).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let mut chosen = None;
    begin_form(ui, "##install_xdi", 140.0, || {
        form_row_label(ui, "XDI.esm");
        ui.text_wrapped(if picked.is_empty() { "Found automatically (Fallout 4 Data or your mod manager's mods)" } else { &picked });
        if ui.small_button("Browse…##xdi_browse") {
            chosen = pick_xdi(&picked);
        }
        if !picked.is_empty() {
            ui.same_line();
            if ui.small_button("Clear##xdi_clear") {
                chosen = Some(String::new());
            }
        }
    });
    if let Some(path) = chosen {
        save_xdi(cx, &path);
    }
}

/// The folder searched for the companion mods and XDI besides Fallout 4's Data and the folders beside the install folder.
/// True when it changed.
pub fn mods_folder_buttons(ui: &Ui, cx: &mut Cx) -> bool {
    use bacup_driver::real_driver::request_map::MODS_PATH_KEY;
    let current = cx.settings.get_game_paths("fo4").get(MODS_PATH_KEY).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    ui.text_wrapped(if current.is_empty() { "Beside the install folder, and Fallout 4 Data" } else { &current });
    let mut chosen = None;
    if ui.small_button("Choose mods folder…##mods_browse") {
        chosen = ui_kit::dialogs::pick_folder("Select the folder your mod manager keeps its mods in", &current).map(|path| path.display().to_string());
    }
    if !current.is_empty() {
        ui.same_line();
        if ui.small_button("Clear##mods_clear") {
            chosen = Some(String::new());
        }
    }
    let Some(path) = chosen else { return false };
    if let Err(error) = cx.settings.set_game_master_path("fo4", MODS_PATH_KEY, &path) {
        eprintln!("cannot save the mods folder: {error}");
    }
    true
}

/// The file dialog for XDI.esm; `None` when cancelled or another file was picked.
pub fn pick_xdi(current: &str) -> Option<String> {
    let path = ui_kit::dialogs::pick_file("Select XDI.esm", &[("Plugins", "*.esm")], current)?;
    // The search matches the file by name, so a renamed copy would never be used.
    if path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("XDI.esm")) {
        return Some(path.display().to_string());
    }
    eprintln!("{} is not XDI.esm", path.display());
    None
}

pub fn save_xdi(cx: &mut Cx, path: &str) {
    if let Err(error) = cx.settings.set_game_master_path("fo4", bacup_driver::real_driver::request_map::XDI_PATH_KEY, path) {
        eprintln!("cannot save the XDI.esm path: {error}");
    }
}

#[cfg(test)]
mod tests {
    use bacup_driver::PairId;

    use super::*;
    use crate::screens::main_view::panel_settings::LoadContext;

    fn settings() -> PanelSettings {
        let context = LoadContext { has_playtest_root: false, recommended_workers: 4, max_workers: 7 };
        PanelSettings::defaults("appalachia", PairId::Fo76Fo4, context)
    }

    #[test]
    fn deploy_folder_asks_for_a_folder_when_required_and_empty() {
        let install = InstallInformation { deploy_folder: Some(r"C:\Data".into()), ..Default::default() };
        let mut s = settings();
        s.install_path = String::new();
        assert_eq!(deploy_folder_text(&s, &install), "Choose an install folder");
        s.install_path = r"C:\mods\X".into();
        assert_eq!(deploy_folder_text(&s, &install), r"C:\Data");
        let none = InstallInformation { target_root: Some(r"C:\Game\Data".into()), ..Default::default() };
        assert_eq!(deploy_folder_text(&s, &none), r"C:\Game\Data");
    }

    #[test]
    fn source_row_names_the_folder_that_is_read() {
        assert_eq!(source_text("", ""), "Not set");
        assert_eq!(source_text("", r"D:\Skyrim"), r"D:\Skyrim");
        assert_eq!(source_text(r"D:\extracted", r"D:\Skyrim"), r"D:\extracted");
    }

    #[test]
    fn ini_warnings_hide_for_standard_format() {
        let install = InstallInformation { warning: Some("Custom INI not found".into()), ..Default::default() };
        let mut s = settings();
        assert_eq!(warning_to_show(&s, &install), None);
        s.deploy_format = DeployFormat::Loose;
        assert!(warning_to_show(&s, &install).is_some());
        let other = InstallInformation { warning: Some("Folder is inside the game".into()), ..Default::default() };
        s.deploy_format = DeployFormat::Standard;
        assert!(warning_to_show(&s, &other).is_some());
    }
}
