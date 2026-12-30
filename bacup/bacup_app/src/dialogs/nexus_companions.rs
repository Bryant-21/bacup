//! Convert's gate for missing Nexus companion mods. The free-space check runs once they are installed or the player continues anyway.

use bacup_driver::{NexusCompanionStatus, RunRequest};
use dear_app::imgui::{
    ChildFlags, ItemHoveredFlags, StyleColor, TableColumnFlags, TableFlags, TableOptions, TableSizingPolicy, Ui, sys,
};
use ui_kit::widgets::{action_button, begin_form, form_row_label, scaled, semantic_color};

use super::space_warning::{begin_popup, open_wait};
use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};

const POPUP: &str = "Mods needed##appalachia_nexus_companions";
const NEXUS_BUTTON: &str = "Open on Nexus";
const ICON_REFRESH: &str = "\u{f021}";

/// A failed lookup (an unset game path) skips the gate: the run reports the path itself.
pub fn check_then_convert(cx: &mut Cx, request: RunRequest) {
    match cx.driver.nexus_companions(&request) {
        Ok(found) if found.iter().any(|companion| companion.installed_at.is_none()) => {
            let missing: Vec<_> = found.into_iter().filter(|companion| companion.installed_at.is_none()).collect();
            // No run has started yet, so a player's log would not show why nothing converts.
            let labels: Vec<&str> = missing.iter().map(|companion| companion.label.as_str()).collect();
            log::warn!(target: "bacup.run", "Convert asks for mods that were not found: {}", labels.join(", "));
            cx.actions.push(Action::OpenModal(Modal::NexusCompanions { request: Box::new(request), missing }));
        }
        Ok(_) => open_wait(cx, request),
        Err(error) => {
            eprintln!("cannot look for the Nexus companion mods: {error}");
            open_wait(cx, request);
        }
    }
}

pub fn draw(ui: &Ui, cx: &mut Cx, request: &RunRequest, missing: &mut Vec<NexusCompanionStatus>) -> DialogResult {
    let largest = ui.io().display_size().map(|side| side * 0.95);
    let smallest = [scaled(ui, 480.0).min(largest[0]), scaled(ui, 400.0).min(largest[1])];
    unsafe { sys::igSetNextWindowSizeConstraints(smallest.into(), largest.into(), None, std::ptr::null_mut()) };
    let Some(_popup) = begin_popup(ui, POPUP, [640.0, 580.0]) else {
        return DialogResult::Closed;
    };
    ui.text_wrapped(
        "This conversion needs these mods. Download them from Nexus, install them with your mod manager (or into \
         Fallout 4's Data folder), then press Check again. Already installed? Choose the folder your mod manager keeps its \
         mods in.",
    );
    let mut recheck = false;
    begin_form(ui, "##needed_mods_folder", 80.0, || {
        form_row_label(ui, "Looked in");
        recheck = crate::screens::main_view::install_info::mods_folder_buttons(ui, cx);
    });
    ui.separator();
    let blocked = missing.iter().any(|companion| companion.blocks_conversion);
    let mut locate = false;
    if blocked {
        ui.text_colored(semantic_color(ui, "warning"), "Required to convert");
        // The list below keeps room for its scrollbar, and its links line up with these.
        let width = ui.content_region_avail()[0] - ui.clone_style().scrollbar_size();
        ui.child_window("##needed_to_convert").size([width, 0.0]).child_flags(ChildFlags::AUTO_RESIZE_Y).build(ui, || {
            locate = rows(ui, missing.iter().filter(|companion| companion.blocks_conversion));
        });
        ui.spacing();
        ui.text_disabled("Needed to play");
    }
    let note = if blocked {
        "Continue anyway needs XDI.esm: the converted plugin cannot be made without it."
    } else {
        "Continue anyway converts without them; install them before you play."
    };
    let gap = ui.clone_style().item_spacing()[1];
    let button_height = scaled(ui, 32.0);
    let note_height = ui.calc_text_size_with_opts(note, false, ui.content_region_avail()[0])[1];
    ui.child_window("##needed_to_play").size([0.0, -(note_height + button_height + 4.0 * gap)]).build(ui, || {
        locate |= rows(ui, missing.iter().filter(|companion| !companion.blocks_conversion));
    });
    if locate && let Some(path) = crate::screens::main_view::install_info::pick_xdi("") {
        crate::screens::main_view::install_info::save_xdi(cx, &path);
        recheck = true;
    }
    ui.separator();
    {
        let _muted = ui.push_style_color(StyleColor::Text, ui.style_color(StyleColor::TextDisabled));
        ui.text_wrapped(note);
    }
    let button = |label: &str, primary: bool, icon: &str, enabled: bool| {
        action_button(ui, label, primary, scaled(ui, 150.0), button_height, icon, enabled)
    };
    if button("Check again", true, ICON_REFRESH, true) || recheck {
        match cx.driver.nexus_companions(request) {
            Ok(found) => *missing = found.into_iter().filter(|companion| companion.installed_at.is_none()).collect(),
            Err(error) => eprintln!("cannot look for the Nexus companion mods: {error}"),
        }
        if missing.is_empty() {
            ui.close_current_popup();
            open_wait(cx, request.clone());
            return DialogResult::Closed;
        }
    }
    ui.same_line();
    if button("Go back", false, "", true) {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    ui.same_line();
    align_right(ui, scaled(ui, 150.0));
    let continued = button("Continue anyway", false, "", !blocked);
    if blocked && ui.is_item_hovered_with_flags(ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
        ui.set_tooltip("The converted plugin needs XDI.esm as a master, so the conversion cannot run without it.");
    }
    if continued {
        ui.close_current_popup();
        open_wait(cx, request.clone());
        return DialogResult::Closed;
    }
    DialogResult::Open
}

/// One line per mod with its buttons at the right edge. True when the player wants to pick a mod's plugin by hand.
fn rows<'a>(ui: &Ui, companions: impl Iterator<Item = &'a NexusCompanionStatus>) -> bool {
    let options = TableOptions::new().flags(TableFlags::ROW_BG | TableFlags::PAD_OUTER_X).sizing_policy(TableSizingPolicy::FixedFit);
    let Some(_table) = ui.begin_table_with_flags("##needed_mods", 2, options) else { return false };
    ui.table_setup_column_stretch_weight("Mod", TableColumnFlags::NONE, 1.0);
    ui.table_setup_column_fixed_width("Links", TableColumnFlags::NONE, scaled(ui, 260.0));
    let style = ui.clone_style();
    let width = |text: &str| ui.calc_text_size(text)[0] + 2.0 * style.frame_padding()[0];
    let mut locate = false;
    for companion in companions {
        let _id = ui.push_id(companion.label.as_str());
        ui.table_next_row();
        ui.table_set_column_index(0);
        ui.align_text_to_frame_padding();
        ui.text_wrapped(&companion.label);
        ui.table_set_column_index(1);
        let select = companion.locate_file.as_ref().map(|file| format!("Select {file}…"));
        align_right(ui, width(NEXUS_BUTTON) + select.as_ref().map_or(0.0, |text| width(text) + style.item_spacing()[0]));
        if let Some(text) = &select {
            locate |= ui.button(text);
            ui.same_line();
        }
        if ui.button(NEXUS_BUTTON) {
            open_page(&companion.url);
        }
    }
    locate
}

fn align_right(ui: &Ui, width: f32) {
    ui.set_cursor_pos_x(ui.cursor_pos_x() + (ui.content_region_avail()[0] - width).max(0.0));
}

pub fn fixture(name: &str) -> Option<App> {
    if name != "nexus-companions" {
        return None;
    }
    let status = |label: &str, locate_file: Option<&str>| NexusCompanionStatus {
        label: label.into(),
        url: "https://www.nexusmods.com/fallout4/mods/111399".into(),
        installed_at: None,
        locate_file: locate_file.map(str::to_owned),
        blocks_conversion: locate_file.is_some(),
    };
    let mut missing = vec![status("Extended Dialogue Interface (XDI)", Some("XDI.esm"))];
    missing.extend(
        ["Fusion Framework", "Fusion Papyrus", "Fusion HUD", "Fusion Map", "Fusion Tools", "Tales from Appalachia", "Equipment Condition",
         "Drivable Vehicles", "Legendary Enemies and Gear", "Death and Respawn", "Companion Team", "Challenges", "Food Spoilage",
         "Item Levels", "Outfits over Armor", "Dual Wield", "Holstered Weapons", "Destructible World"]
            .map(|label| status(label, None)),
    );
    let mut app = App::for_fixture(Route::Main);
    app.actions.push(Action::OpenModal(Modal::NexusCompanions { request: Box::default(), missing }));
    Some(app)
}

// Windows (and Wine's explorer on the Steam Deck) hands a URL to the default browser.
fn open_page(url: &str) {
    if let Err(error) = std::process::Command::new("explorer").arg(url).spawn() {
        eprintln!("cannot open {url}: {error}");
    }
}
